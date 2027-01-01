// SPDX-License-Identifier: GPL-3.0-or-later
//! Finds the CW stations in a radio's signal stream (TCI IQ) and who they
//! are. `cw.rs` reads the code of each one.

use crate::cw::{self, FRAMES};
use crate::cw_words::{clearly, split, Guess};
use crate::ft8::plausible;
use crate::skimmer::{
    end, usual, Band, Cut, Heard, Moved, Origin, Place, Reading, Skimmer, Station, Talk, FORGET_S,
};
use rustfft::num_complex::Complex32;
use std::collections::VecDeque;

/// Width of a slice of the band, in Hz.
const SLICE: f64 = 31.25;
/// Slices overlap: the window lets this much noise through, in Hz.
const NOISE_WIDTH: f32 = 54.0;
/// Most stations read at once.
const TRACKS: usize = 150;
/// Average strength, in multiples of the noise, that is worth a try.
const WORTH: f32 = 3.2;
/// Characters less sure than this are not taken.
const SURE: f32 = 1.0;

/// Where CW is sent, in kHz, all IARU regions together. On 40 m it goes up
/// further in contests.
pub const PARTS: &[(f64, f64)] = &[
    (1800.0, 1840.0),
    (3500.0, 3570.0),
    (5351.5, 5354.0),
    (7000.0, 7060.0),
    (10100.0, 10130.0),
    (14000.0, 14070.0),
    (18068.0, 18095.0),
    (21000.0, 21070.0),
    (24890.0, 24915.0),
    (28000.0, 28070.0),
    (50000.0, 50100.0),
    (70000.0, 70250.0),
    (144000.0, 144150.0),
    (432000.0, 432150.0),
];

/// Characters shown of a station, and of the one that is read along.
const SHOWN: usize = 80;
const ALONG: usize = 400;

/// So far from the tone of a tuned station it is read along, in Hz.
const NEAR: f64 = 200.0;

/// How strong the clicks of a station are beside it, and how many slices far,
/// in the sound of a receiver.
const CLICKS: f32 = 0.1;
const BESIDE: usize = 4;

/// So much better must another speed fit.
const MARGIN: f32 = 0.05;
/// Seconds of silence between two stations.
const PAUSE: f32 = 0.6;
/// Slices beside a station that tell the noise now, and over how many rows
/// before and after.
const SIDE: std::ops::RangeInclusive<usize> = 4..=7;
const AROUND: usize = 16;
/// A station that comes back is at most so far from where it was, in Hz.
const SAME: f64 = 35.0;
/// So many gaps tell how long someone makes them.
const GAPS: usize = 40;
/// The shortest gap between words while too few are known to tell, in dits.
const WORD: f32 = 4.65;
/// A gap this clear ends a word, whatever it is, see `clearly`.
const CLEAR: f32 = 1.4;
/// The gaps of someone who sends more evenly than this tell more than usual
/// words do, see `word_gap`.
const EVEN: f32 = 3.0;
/// Everyone forgets a gap at times: no gap is so short that there can't be the
/// end of a word.
const MISSED: f32 = 0.75;
/// With so many characters after it a word doesn't change any more.
const SETTLED: usize = 5;
/// Seconds that tell the speed of what follows.
const KEEP: f32 = 2.5;

/// One signal.
struct Track {
    /// Never used again for another signal, not even after a restart.
    id: u64,
    slice: usize,
    /// Average strength around the peak, for the exact frequency.
    hz: f64,
    /// Not read yet, in multiples of the noise.
    power: Vec<f32>,
    /// In receive sound: the noise beside it in each row of `power`, in the
    /// same unit. The AGC of a radio turns it up in every pause.
    beside: Vec<f32>,
    /// The last of what was read, since the last pause.
    before: Vec<f32>,
    /// Seconds without it.
    gone: u32,
    /// Frames of a dit, once known.
    dit: Option<f32>,
    /// The last gaps after characters, in dits.
    gaps: VecDeque<f32>,
    /// The last characters, which may still be split into words another way,
    /// and how clearly the gap after each ends a word.
    open: Vec<(char, f32)>,
    talk: Talk,
    snr: f32,
}

pub struct CwSkimmer {
    band: Band,
    tracks: Vec<Track>,
    /// Those that ended, and when: whoever sends there next is mostly the
    /// same station again.
    ended: Vec<(Track, f64)>,
    /// Of the next track.
    id: u64,
    heard: Heard,
    /// Only for receive sound.
    place: Option<Place>,
    /// Where the radio is tuned to, if it sends more than its sound.
    dial: Option<f64>,
    reading: Reading,
}

impl CwSkimmer {
    /// `mirror`: the radio sends the frequencies the wrong way round.
    pub fn new(rate: u32, mirror: bool) -> Self {
        Self::of(Band::new(Self::cut(), rate, mirror))
    }

    /// Reads only where the radio is tuned to.
    pub fn along(rate: u32, mirror: bool) -> Self {
        let cut = Cut {
            parts: &[],
            ..Self::cut()
        };
        Self::of(Band::new(cut, rate, mirror))
    }

    /// For the receive sound of a radio, see `push_sound`.
    pub fn sound(rate: u32) -> Self {
        Self::of(Band::audio(Self::cut(), rate))
    }

    fn cut() -> Cut {
        Cut {
            frames: FRAMES,
            window: 6,
            shape: |x| 0.42 - 0.5 * x.cos() + 0.08 * (2.0 * x).cos(),
            slice: SLICE,
            keep: 3.0,
            quiet: (3, 0.5),
            skirt: 0.0,
            parts: PARTS,
        }
    }

    fn of(band: Band) -> Self {
        CwSkimmer {
            band,
            tracks: Vec::new(),
            ended: Vec::new(),
            id: std::time::UNIX_EPOCH
                .elapsed()
                .map_or(0, |d| d.as_millis() as u64),
            heard: Heard::default(),
            place: None,
            dial: None,
            reading: Reading::default(),
        }
    }

    fn hz(&self, t: &Track) -> f64 {
        self.place.map_or(t.hz, |p| p.hz(t.hz))
    }

    /// Where the tuned station is: in the sound its tone.
    fn tuned_to(&self) -> Option<f64> {
        self.place.map_or(self.dial, |p| p.pitch)
    }

    /// The strongest signal close to the tone of a tuned station.
    fn read_along(&mut self) {
        let Some(pitch) = self.tuned_to() else {
            return;
        };
        let off = |t: &Track| (t.hz - pitch).abs();
        let near = |t: &&Track| off(t) < NEAR && t.talk.text.trim().len() > 1;
        // Whoever sent last; of several at a time the strong one, unless it
        // is further off: 10 dB for 200 Hz.
        let worth = |t: &Track| 10.0 * t.snr.max(1e-3).log10() - off(t) as f32 / 20.0;
        let all = || self.tracks.iter().filter(near);
        let last = all().map(|t| t.gone).min().unwrap_or(0);
        let best = all().filter(|t| t.gone <= last + 1);
        // On a whole band only those close by matter.
        let whole = self.place.is_none();
        let others = self.tracks.iter().filter(|t| !whole || off(t) < NEAR);
        if let Some(t) = best.max_by(|a, b| worth(a).total_cmp(&worth(b))) {
            self.reading = Reading {
                text: t.talk.text.clone(),
                wpm: t.speed(),
                reverse: None,
                unreadable: false,
                from: Some(Origin {
                    signal: t.id,
                    start: t.talk.dropped,
                    ends: others.map(|t| (t.id, t.talk.end())).collect(),
                }),
                snr: t.db(),
            };
        }
    }

    fn second(&mut self, second: u64) {
        if self.listens() && self.band.full() {
            self.find();
        }
        let now = self.band.now();
        // Receive sound has few signals: each is read every second, and so is
        // what the radio is tuned to.
        let (place, dial) = (self.place, self.dial);
        for (i, t) in self.tracks.iter_mut().enumerate() {
            let along = place.is_some() || dial.is_some_and(|hz| (t.hz - hz).abs() < NEAR);
            // Not all in the same second.
            if (along || (second + i as u64).is_multiple_of(2)) && t.read(along) && t.talk.news() {
                for (call, cq) in t.talk.senders() {
                    let s = Station {
                        call: call.clone(),
                        hz: place.map_or(t.hz, |p| p.hz(t.hz)),
                        wpm: t.speed(),
                        rtty: None,
                        snr: t.db(),
                        cq,
                        age: 0,
                        text: end(&t.talk.text, SHOWN).to_string(),
                        unreadable: false,
                    };
                    self.heard.add(s, now);
                }
            }
            t.talk.shorten(if along { ALONG } else { SHOWN });
        }
        self.read_along();
        self.heard.forget(now);
    }

    /// After tuning: the new slice of each signal, or none if the radio no
    /// longer hears it.
    fn end(&mut self, to: impl Fn(usize) -> Option<usize>) {
        let now = self.band.now();
        for mut t in std::mem::take(&mut self.tracks) {
            match to(t.slice) {
                Some(slice) => {
                    t.slice = slice;
                    self.tracks.push(t);
                }
                None => self.ended.push((t, now)),
            }
        }
    }

    /// Look for signals, and let go of those that ended.
    fn find(&mut self) {
        let mean = self.band.measure();
        let (n, noise) = (mean.len(), &self.band.noise);
        let around = |i: usize, r: usize| i.saturating_sub(r)..(i + r + 1).min(n);
        let peak = |i: usize| {
            mean[i] > WORTH * noise[i]
                && around(i, 2).all(|k| mean[k] < mean[i] || k == i)
                // Clicks of a strong station beside it.
                && around(i, 14).all(|k| mean[k] < mean[i] * 2000.0)
        };
        // A radio's sound has overtones of strong tones.
        let overtone = |i: usize| {
            self.place.is_some()
                && (2..=4).any(|k| {
                    let base = self.band.slices[i].0 / k as f64;
                    let at = ((base - self.band.slices[0].0) / SLICE).round();
                    at >= 0.0 && around(at as usize, 1).any(|j| mean[j] > mean[i] * 200.0)
                })
        };
        let mut peaks: Vec<usize> = (0..n).filter(|i| peak(*i) && !overtone(*i)).collect();
        for t in &mut self.tracks {
            let own = peaks
                .iter()
                .position(|p| p.abs_diff(t.slice) <= 1)
                .map(|i| peaks.swap_remove(i));
            match own {
                Some(p) => {
                    t.gone = 0;
                    t.slice = p;
                    t.hz = self.band.exact(&mean, p);
                }
                None => t.gone += 1,
            }
        }
        let now = self.band.now();
        self.ended.retain(|(_, at)| now - at < FORGET_S);
        for t in self.tracks.extract_if(.., |t| t.gone >= 20) {
            self.ended.push((t, now));
        }
        peaks.sort_by(|a, b| (mean[*b] / noise[*b]).total_cmp(&(mean[*a] / noise[*a])));
        for p in peaks {
            if self.tracks.len() >= TRACKS {
                break;
            }
            let hz = self.band.exact(&mean, p);
            let off = |e: &(Track, f64)| (e.0.hz - hz).abs();
            let same = (0..self.ended.len())
                .filter(|i| off(&self.ended[*i]) < SAME)
                .min_by(|a, b| off(&self.ended[*a]).total_cmp(&off(&self.ended[*b])));
            let old = same.map(|i| self.ended.swap_remove(i).0);
            let (id, dit, gaps, talk) = match old {
                Some(mut t) => {
                    t.settle(0);
                    t.talk.pause();
                    (t.id, t.dit, t.gaps, t.talk)
                }
                None => {
                    self.id += 1;
                    (self.id, None, VecDeque::new(), Talk::default())
                }
            };
            self.tracks.push(Track {
                id,
                slice: p,
                hz,
                power: self.band.rows.iter().map(|r| r[p] / noise[p]).collect(),
                beside: if self.place.is_some() {
                    let rows = self.band.rows.iter();
                    rows.map(|r| beside(r, p) / noise[p]).collect()
                } else {
                    Vec::new()
                },
                before: Vec::new(),
                gone: 0,
                dit,
                gaps,
                open: Vec::new(),
                talk,
                snr: 0.0,
            });
        }
    }
}

impl Skimmer for CwSkimmer {
    fn rate(&self) -> u32 {
        self.band.rate
    }

    fn push(&mut self, samples: Vec<Complex32>, center: f64) -> bool {
        match self.band.feed(samples, center) {
            Moved::No => {}
            // They may be there again when it comes back.
            Moved::Away if self.place.is_none() => self.end(|_| None),
            Moved::Away => {
                self.tracks.clear();
                self.ended.clear();
            }
            Moved::Within(to) => self.end(|slice| to[slice]),
        }
        let mut news = false;
        while self.band.next() {
            if let Some(row) = self.band.rows.back() {
                for t in &mut self.tracks {
                    // Between its own signs, the clicks of a station beside it
                    // would be read as if they were code.
                    let clicks = if self.place.is_some() {
                        let side = t.slice.saturating_sub(BESIDE)..row.len().min(t.slice + BESIDE);
                        row[side].iter().copied().fold(0.0, f32::max) * CLICKS
                    } else {
                        0.0
                    };
                    let power = (row[t.slice] - clicks).max(0.0);
                    if self.place.is_some() {
                        let side = beside(row, t.slice) / self.band.noise[t.slice];
                        t.beside.push(side);
                    }
                    t.power.push(power / self.band.noise[t.slice]);
                }
            }
            if let Some(second) = self.band.second() {
                self.second(second);
                news = true;
            }
        }
        news
    }

    fn tuned(&mut self, dial: f64) {
        self.band.include(dial);
        // Following a station a little keeps its text.
        if self.dial.is_none_or(|old| (old - dial).abs() > 50.0) {
            self.dial = Some(dial);
            self.reading = Reading::default();
        }
    }

    fn listens(&self) -> bool {
        !self.band.slices.is_empty()
    }

    fn covers(&self) -> Vec<(f64, f64)> {
        self.band.covers()
    }

    fn signals(&self) -> usize {
        self.tracks.len()
    }

    fn stations(&self) -> Vec<Station> {
        self.heard.list(self.band.now())
    }

    fn unnamed(&self) -> Vec<Station> {
        let named = self.stations();
        let known = |t: &Track| named.iter().any(|s| (s.hz - self.hz(t)).abs() < 40.0);
        let mut all: Vec<Station> = self
            .tracks
            .iter()
            .filter(|t| t.is_text() && !known(t))
            .map(|t| Station {
                call: String::new(),
                hz: self.hz(t),
                wpm: t.speed(),
                rtty: None,
                snr: t.db(),
                cq: false,
                age: t.gone,
                text: end(&t.talk.text, SHOWN).to_string(),
                unreadable: false,
            })
            .collect();
        all.sort_by(|a, b| a.hz.total_cmp(&b.hz));
        all
    }

    fn push_sound(&mut self, samples: &mut dyn Iterator<Item = f32>, place: Place) -> bool {
        if self.place != Some(place) {
            self.place = Some(place);
            self.reading = Reading::default();
            // Whatever was read was somewhere else.
            self.band.retune();
        }
        self.push(samples.map(|s| Complex32::new(s, 0.0)).collect(), 0.0)
    }

    fn reading(&self) -> Option<&Reading> {
        self.tuned_to().map(|_| &self.reading)
    }
}

/// How much a word looks like a callsign, also one of a station on the move.
fn call(word: &str) -> Guess {
    // The next character is unreadable, but this one is whole.
    let word = word.strip_suffix('*').unwrap_or(word);
    let call = match word.split_once('/') {
        None => word,
        Some((call, "P" | "M" | "A" | "MM" | "QRP")) => call,
        Some((place, call)) if (1..=4).contains(&place.len()) => call,
        _ => return Guess::No,
    };
    // `TU 5NN` and a report without a gap.
    if call.starts_with("TU5N") || call.ends_with("5NN") {
        Guess::No
    } else if usual(call) && !call.ends_with("5N") {
        Guess::Yes
    } else if plausible(call) {
        // `YO0YOTA`, or `DL1ABC` and a letter of the next word. `I5N` is mostly
        // a part of 5NN.
        Guess::Maybe
    } else {
        Guess::No
    }
}

/// The noise around a slice in one row: what most slices there have.
fn beside(row: &[f32], slice: usize) -> f32 {
    let below = SIDE.filter_map(|k| slice.checked_sub(k));
    let mut part: Vec<f32> = below
        .chain(SIDE.map(|k| slice + k))
        .filter_map(|i| row.get(i).copied())
        .collect();
    let k = part.len() / 2;
    // The median of noise is below its mean.
    *part.select_nth_unstable_by(k, f32::total_cmp).1 / 0.7
}

impl Track {
    /// Not read yet, in multiples of the noise at that moment.
    fn quieted(&self) -> Vec<f32> {
        if self.beside.is_empty() {
            return self.power.clone();
        }
        let n = self.beside.len();
        let mut sums = vec![0.0f32; n + 1];
        for (i, b) in self.beside.iter().enumerate() {
            sums[i + 1] = sums[i] + b;
        }
        let power = self.power.iter().enumerate();
        power
            .map(|(i, p)| {
                let (from, to) = (i.saturating_sub(AROUND), (i + AROUND + 1).min(n));
                p / ((sums[to] - sums[from]) / (to - from) as f32).max(1.0)
            })
            .collect()
    }

    fn speed(&self) -> Option<u32> {
        self.dit.map(|d| cw::wpm(d).round() as u32)
    }

    /// Above the noise in 500 Hz.
    fn db(&self) -> i32 {
        (10.0 * (self.snr * NOISE_WIDTH / 500.0).max(1e-3).log10()).round() as i32
    }

    /// Whether it has sent something that looks like text.
    fn is_text(&self) -> bool {
        // Other signals are read as short characters.
        let all = self.talk.text.chars().filter(|c| *c != ' ');
        let short = all.clone().filter(|c| "ETIMNA*".contains(*c)).count();
        if short * 10 > all.count() * 7 {
            return false;
        }
        let words = self.talk.text.split_whitespace();
        let good = |w: &&str| {
            w.len() > 1 && !w.contains('*') && !w.trim_matches(['E', 'T', 'I']).is_empty()
        };
        self.dit.is_some() && words.filter(good).count() >= 2
    }

    fn drop_rows(&mut self, n: usize) {
        self.power.drain(..n);
        self.beside.drain(..n.min(self.beside.len()));
    }

    /// Splits the last characters into words. Those with at least `after`
    /// characters behind them stay as they are.
    fn settle(&mut self, after: usize) {
        let words = split(&self.open, call);
        let mut left = self.open.len();
        let done = words
            .iter()
            .take_while(|w| {
                let rest = left - w.chars().count();
                let ended = rest >= after;
                if ended {
                    left = rest;
                }
                ended
            })
            .count();
        self.open.drain(..self.open.len() - left);
        self.talk.split(&words[..done], &words[done..]);
    }

    /// Read on. True if there are new words. `careful`: look for another speed
    /// not only after pauses.
    fn read(&mut self, careful: bool) -> bool {
        let late = (FRAMES * 1.2) as usize;
        if self.power.len() < 2 * late {
            return false;
        }
        let power = self.quieted();
        let quiet = self.snr * 0.03;
        let e = cw::evidence(&power, quiet);
        // After a pause it may be someone else.
        let begins = e.windows(3).position(|w| w.iter().all(|x| *x > 1.0));
        if begins.is_none_or(|i| i > (FRAMES * PAUSE) as usize) {
            self.before.clear();
        }
        let good = |d: &cw::Decoded| {
            let sure = |c: &&cw::Char| c.sure >= SURE && c.c != '*';
            d.chars.iter().filter(sure).count()
        };
        // The speed is found with what came just before. Dits of a slow station
        // can be the dahs of a fast one: that fits, but not as well.
        let more = [&self.before[..], &power[..]].concat();
        let more = cw::evidence(&more, quiet);
        let near = |dit: f32| [dit * 0.93, dit, dit * 1.075];
        let last = self.dit.map(|dit| cw::decode(&more, &near(dit)));
        let speed = match last {
            // On a whole band this saves most of the work.
            Some(last) if !careful && !self.before.is_empty() && last.fit > 1.5 => last.dit,
            last => {
                let any = cw::decode(&more, &cw::speeds());
                if self.before.is_empty() && good(&any) < 4 {
                    // Few characters can be read with several speeds: wait
                    // for more.
                    let over = any.chars.last().is_none_or(|c| {
                        c.end + (10.0 * any.dit) as usize + late <= self.power.len()
                    });
                    if !over && self.power.len() < (FRAMES * 6.0) as usize {
                        return false;
                    }
                }
                // Most keep about the same speed, and some words of a memory
                // keyer are faster than others.
                last.filter(|last| {
                    let much = any.dit > last.dit * 1.5 || last.dit > any.dit * 1.5;
                    if much {
                        any.fit <= last.fit + MARGIN
                    } else {
                        last.fit > 1.5 || any.fit <= last.fit + 0.1
                    }
                })
                .map_or(any.dit, |last| last.dit)
            }
        };
        let mut d = cw::decode(&e, &near(speed));
        // A single word can be faster: `TEST` from the memory of a keyer.
        if d.fit < 1.5 {
            let new = cw::decode(&e, &cw::speeds());
            if new.fit > d.fit + 0.1 {
                d = new;
            }
        }
        let good = good(&d);
        if good >= 4 && good * 4 >= d.chars.len() * 3 {
            self.dit = Some(d.dit);
        }
        // What came last may still change.
        let limit = self.power.len() - late;
        let done = d
            .chars
            .iter()
            .enumerate()
            .take_while(|(i, c)| {
                // The last one stays open longer: more may belong to it.
                let last = i + 1 == d.chars.len();
                let wait = if last { 10.0 } else { 3.0 };
                c.end + (wait * d.dit) as usize <= limit
            })
            .count();
        let Some(last) = done.checked_sub(1) else {
            // Nothing for long, or something that is no code.
            if self.power.len() > (FRAMES * 9.0) as usize {
                self.drop_rows(self.power.len() - 2 * late);
                self.settle(0);
            }
            return false;
        };
        // Without the silence after it.
        let mut loud = power[..(d.chars[last].end + 1).min(power.len())].to_vec();
        let k = loud.len() * 4 / 5;
        self.snr = *loud.select_nth_unstable_by(k, f32::total_cmp).1;
        // A longer silence is no gap that someone is used to.
        let usual = |c: &&cw::Char| c.gap > 0 && (c.gap as f32) < 14.0 * d.dit && c.sure >= SURE;
        let new = d.chars[..done].iter().filter(usual);
        self.gaps.extend(new.map(|c| c.gap as f32 / d.dit));
        while self.gaps.len() > GAPS {
            self.gaps.pop_front();
        }
        let (word, apart) = cw::word_gap(self.gaps.iter().copied()).unwrap_or((WORD, 0.0));
        for c in &d.chars[..done] {
            let clear = match c.gap {
                0 if c.space => CLEAR + 0.1,
                0 => -1.0,
                gap => clearly(gap as f32 / d.dit, word),
            };
            let c = if c.sure < SURE { '*' } else { c.c };
            // The more even someone sends, the more the gaps tell.
            let tells = clear * (apart / EVEN).clamp(1.0, 4.0);
            self.open.push((c, tells.max(-MISSED)));
            if clear > CLEAR {
                self.settle(0);
            }
        }
        self.settle(SETTLED);
        let end = d.chars[last].end + d.dit as usize;
        self.before.extend(&power[..end]);
        self.drop_rows(end);
        let old = self.before.len().saturating_sub((FRAMES * KEEP) as usize);
        self.before.drain(..old);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skimmer::noise;

    struct Sender {
        text: String,
        hz: f64,
        wpm: f32,
        /// In 500 Hz.
        snr: f32,
        after: f32,
        /// How much longer than usual the gaps between letters are, and those
        /// between words.
        wide: (f32, f32),
    }

    fn sender(text: &str, hz: f64, wpm: f32, snr: f32) -> Sender {
        Sender {
            text: text.into(),
            hz,
            wpm,
            snr,
            after: 0.7,
            wide: (1.0, 1.0),
        }
    }

    /// A band with stations that repeat their text, around `center`.
    fn band(rate: u32, center: f64, seconds: usize, all: &[Sender]) -> Vec<Complex32> {
        let n = rate as usize * seconds;
        let (mut seed, mut hand) = (77, 99);
        let mut out: Vec<Complex32> = (0..n)
            .map(|_| Complex32::new(noise(&mut seed), noise(&mut seed)) * 0.001)
            .collect();
        for s in all {
            let mut keys = cw::keyed(&s.text, || 0.06 * noise(&mut hand));
            let gaps: Vec<f32> = keys.windows(2).map(|k| k[1].0 - k[0].1).collect();
            let mut more = 0.0;
            for (k, gap) in keys[1..].iter_mut().zip(gaps) {
                more += match gap {
                    ..2.0 => 0.0,
                    ..5.0 => 3.0 * (s.wide.0 - 1.0),
                    _ => 7.0 * (s.wide.1 - 1.0),
                };
                *k = (k.0 + more, k.1 + more);
            }
            let dit = 1.2 / s.wpm * rate as f32;
            let long = (keys.last().unwrap().1 + 20.0) * dit;
            // Noise has 2e-6 over the whole rate.
            let a = (2e-6 * 500.0 / rate as f32 * 10f32.powf(s.snr / 10.0)).sqrt();
            let turn = std::f64::consts::TAU * (s.hz - center) / rate as f64;
            let edge = 0.005 * rate as f32;
            let mut from = s.after * rate as f32;
            while from < n as f32 {
                for (x, y) in &keys {
                    let (x, y) = (from + x * dit, from + y * dit);
                    let first = x as usize;
                    let end = (y as usize).min(n);
                    for (k, o) in out[first.min(end)..end].iter_mut().enumerate() {
                        let i = first + k;
                        let t = (i as f32 - x).min(y - i as f32) / edge;
                        let ramp = 0.5 - 0.5 * (std::f32::consts::PI * t.clamp(0.0, 1.0)).cos();
                        let p = (turn * i as f64) % std::f64::consts::TAU;
                        // Fades by 9 dB every 11 s.
                        let fade = 0.68 + 0.32 * (i as f32 / rate as f32 * 0.57 + s.wpm).sin();
                        *o += Complex32::from_polar(a * ramp * fade, p as f32);
                    }
                }
                from += long;
            }
        }
        out
    }

    /// Sends each text once, one after the other, with silence after it.
    fn along(gap: u32, all: &[(&str, f64, f32, f32)]) -> Vec<String> {
        let rate = 12_000;
        let mut k = CwSkimmer::sound(rate);
        let place = Place {
            dial: 7e6,
            pitch: Some(600.0),
            lower: false,
        };
        let mut seed = 5;
        all.iter()
            .enumerate()
            .map(|(i, (text, hz, wpm, snr))| {
                let mut one = sender(text, *hz, *wpm, *snr);
                one.after = 1.0;
                let long = cw::keyed(text, || 0.0).last().unwrap().1 * 1.2 / wpm;
                let mut s = band(rate, 0.0, 30, &[one]);
                // Until the pause before it is sent again.
                s.truncate(((1.0 + long + 0.4) * rate as f32) as usize);
                s.extend(
                    (0..rate * if i + 1 == all.len() { 6 } else { gap })
                        .map(|_| Complex32::new(noise(&mut seed), noise(&mut seed)) * 0.001),
                );
                k.push_sound(&mut s.iter().map(|x| x.re * 1.4), place);
                k.reading().unwrap().text.trim().to_string()
            })
            .collect()
    }

    /// A callsign counts twice even if there was a long silence in between.
    #[test]
    fn a_station_that_comes_back() {
        let rate = 12_000;
        let mut k = CwSkimmer::new(rate, false);
        for i in 0..3 {
            let mut one = sender("CQ DE DJ4GX K", 7_002e3 + 8.0 * i as f64, 25.0, 25.0);
            one.after = 1.0;
            let mut s = band(rate, 7_002e3, 40, &[one]);
            // Only once.
            let quiet = band(rate, 7_002e3, 30, &[]);
            let n = s.len();
            s[10 * rate as usize..].copy_from_slice(&quiet[..n - 10 * rate as usize]);
            k.push(s, 7_002e3);
            assert_eq!(k.stations().len(), (i > 0) as usize, "{i}");
        }
    }

    /// Without CTUN the radio sends its signal from another center with every
    /// turn of the dial.
    #[test]
    fn reads_on_while_the_radio_is_tuned() {
        let rate = 12_000;
        let all = [
            sender("CQ CQ DE DJ4GX DJ4GX K", 7_003e3, 25.0, 25.0),
            sender("TEST OK2ABC OK2ABC TEST", 7_004e3, 30.0, 25.0),
        ];
        let whole = band(rate, 7_004e3, 40, &all);
        for mirror in [false, true] {
            let mut k = CwSkimmer::new(rate, mirror);
            let (mut center, mut phase, mut least) = (7_004e3, 0.0f64, usize::MAX);
            for (i, part) in whole.chunks(rate as usize / 5).enumerate() {
                // Back and forth, by 10 to 90 Hz five times a second.
                let step = 10.0 * (1 + i * 7 % 9) as f64;
                center += if i / 25 % 2 == 0 { step } else { -step };
                let turn = std::f64::consts::TAU * (7_004e3 - center) / rate as f64;
                let moved = part.iter().map(|s| {
                    phase = (phase + turn) % std::f64::consts::TAU;
                    let s = s * Complex32::from_polar(1.0, phase as f32);
                    if mirror {
                        s.conj()
                    } else {
                        s
                    }
                });
                k.push(moved.collect(), center);
                if i > 150 {
                    least = least.min(k.stations().len());
                }
            }
            let calls: Vec<String> = k.stations().into_iter().map(|s| s.call).collect();
            assert_eq!(calls, ["DJ4GX", "OK2ABC"], "mirror {mirror}");
            assert_eq!(least, 2);
            for (s, hz) in k.stations().iter().zip([7_003e3, 7_004e3]) {
                assert!((s.hz - hz).abs() < 25.0, "{}", s.hz);
                assert!(!s.text[20..].contains('*'), "{}", s.text);
            }
        }
    }

    /// By hand, letters are often further apart than they should be.
    #[test]
    fn gaps_as_people_make_them() {
        let text = "GM DR HANS TNX FER CALL UR RST 579 579 NAME IS PETER QTH NR MUNICH";
        let words: Vec<&str> = text.split(' ').collect();
        for (wide, right) in [
            ((1.0, 1.0), 9),
            ((1.3, 1.0), 9),
            ((1.5, 1.3), 8),
            ((0.9, 0.7), 9),
        ] {
            let rate = 12_000;
            let all = [(18.0, 7_001e3), (25.0, 7_002e3), (32.0, 7_003e3)];
            let all = all.map(|(wpm, hz)| Sender {
                wide,
                ..sender(text, hz, wpm, 15.0)
            });
            let mut k = CwSkimmer::new(rate, false);
            k.push(band(rate, 7_002e3, 45, &all), 7_002e3);
            for s in k.unnamed() {
                let got: Vec<&str> = s.text.trim().split(' ').skip(1).collect();
                let good = got.iter().filter(|w| words.contains(w)).count();
                println!("{wide:?} {:?}: {good} of {}: {}", s.wpm, got.len(), s.text);
                // The first words tell how long the gaps are.
                let (n, wpm) = (got.len(), s.wpm.unwrap());
                assert!(wpm < 22 || good * 10 >= n * right, "{wide:?} {}", s.text);
            }
        }
    }

    /// The end of an exchange is what counts in a contest.
    #[test]
    fn reads_the_last_character() {
        for text in ["5NN 22", "TU 5NN 2T", "DL1ABC 599 17", "SP9XYZ"] {
            for wpm in [18.0, 25.0, 32.0] {
                assert_eq!(along(6, &[(text, 600.0, wpm, 25.0)]), [text], "{wpm}");
            }
        }
    }

    /// Whoever answers a CQ is not exactly on its frequency.
    #[test]
    fn reads_whoever_sends_last() {
        let all = [
            ("CQ TEST DL1ABC", 600.0, 25.0, 30.0),
            ("SP9XYZ", 720.0, 28.0, 15.0),
            ("F5AB F5AB", 450.0, 22.0, 20.0),
        ];
        assert_eq!(along(6, &all), ["CQ TEST DL1ABC", "SP9XYZ", "F5AB F5AB"]);
    }

    /// Two signals take turns. A page that hides what both had sent does not
    /// show the old text of the other one again.
    #[test]
    fn old_text_can_be_hidden() {
        let rate = 12_000;
        let place = Place {
            dial: 7e6,
            pitch: Some(600.0),
            lower: false,
        };
        let mut one = sender("CQ TEST DL1ABC", 600.0, 25.0, 25.0);
        let mut two = sender("SP9XYZ 5NN 22", 720.0, 25.0, 25.0);
        (one.after, two.after) = (2.0, 11.0);
        let mut k = CwSkimmer::sound(rate);
        let mut hear = |all: &[Sender]| {
            let s = band(rate, 0.0, 9, all);
            k.push_sound(&mut s.iter().map(|x| x.re * 1.4), place);
            k.reading().unwrap().clone()
        };
        let first = |s: &Sender| sender(&s.text, s.hz, s.wpm, s.snr);
        hear(&[first(&one)]);
        let r = hear(&[first(&two)]);
        assert!(r.text.contains("SP9XYZ"), "{r:?}");
        let hidden = r.from.unwrap().ends;
        let r = hear(&[first(&one)]);
        let from = r.from.unwrap();
        let old = hidden[&from.signal].saturating_sub(from.start);
        assert!(r.text[..old].contains("DL1ABC"), "{}", r.text);
        assert!(r.text.contains("DL1ABC"), "{}", r.text);
        assert!(r.text[old..].len() < r.text.len(), "{}", r.text);
    }

    /// Stations that take turns on one frequency, each with a speed of its own.
    #[test]
    fn speeds_that_change() {
        let mut wrong = 0;
        for (a, b) in [
            (14.0, 28.0),
            (12.0, 36.0),
            (18.0, 35.0),
            (16.0, 24.0),
            (20.0, 26.0),
            (15.0, 40.0),
        ] {
            for (a, b) in [(a, b), (b, a)] {
                for (gap, snr) in [(6, 12.0), (6, 30.0), (1, 12.0), (1, 30.0)] {
                    let all = [
                        ("CQ TEST DE DL5AB DL5AB", 600.0, a, snr),
                        ("DE SP9XYZ SP9XYZ", 600.0, b, snr),
                        ("SP9XYZ 5NN 22", 600.0, a, snr),
                        ("TU 5NN 17", 600.0, b, snr),
                    ];
                    let r = along(gap, &all);
                    let want = all.map(|x| x.0).join(" ");
                    if r[3] != want {
                        println!("{a} and {b} WPM, {gap} s between them, {snr} dB: {}", r[3]);
                        wrong += 1;
                    }
                }
            }
        }
        assert!(wrong <= 10, "{wrong} of 48");
    }

    /// The pauses of one station are not filled with the clicks of the other.
    #[test]
    fn stations_side_by_side() {
        let rate = 24_000;
        let place = Place {
            dial: 7e6,
            pitch: Some(600.0),
            lower: false,
        };
        for off in [90.0, 130.0, 200.0] {
            let one = |text, hz, after| Sender {
                after,
                ..sender(text, hz, 30.0, 29.0)
            };
            let mut k = CwSkimmer::sound(rate);
            for i in 0..3 {
                let all = [
                    one("CQ TEST DE DL5AB DL5AB", 600.0, 1.0),
                    one("DE SP9XYZ SP9XYZ UR 5NN", 600.0 + off, 1.0),
                ];
                let s = band(rate, 0.0, 11, &all[i % 2..=i % 2]);
                k.push_sound(&mut s.iter().map(|x| x.re * 1.4), place);
            }
            let mut text: Vec<&str> = k.tracks.iter().map(|t| t.talk.text.trim()).collect();
            text.sort();
            // The first one was cut off once.
            let cq = "CQ TEST DE DL5AB DL5AB";
            let right = [format!("{cq} CQ TE {cq}"), "DE SP9XYZ SP9XYZ UR 5NN".into()];
            assert_eq!(text, right, "{off}");
        }
    }

    #[test]
    fn finds_who_sends_on_a_band() {
        let rate = 96_000;
        let center = 14_040_000.0;
        let all = [
            sender("CQ CQ DE DL1ABC DL1ABC K", 14_012_345.0, 22.0, 20.0),
            sender("CQ TEST K1XYZ", 14_025_020.0, 34.0, 8.0),
            sender("CQ TEST G4XYZ/P", 14_025_330.0, 28.0, 35.0),
            sender(
                "JA1QQQ JA1QQQ DE EA8/DL5AA EA8/DL5AA KN",
                14_055_500.0,
                18.0,
                12.0,
            ),
            // Not a band part for CW.
            sender("CQ CQ DE PA3AAA PA3AAA", 14_078_000.0, 22.0, 20.0),
        ];
        let s = band(rate, center, 40, &all);
        let mut k = CwSkimmer::new(rate, false);
        let began = std::time::Instant::now();
        for c in s.chunks(1024) {
            k.push(c.to_vec(), center);
        }
        let took = began.elapsed().as_secs_f32();
        for x in k.stations() {
            println!("{x:?}");
        }
        for t in &k.tracks {
            println!("{:.0} {} {:?}", t.hz, t.talk.text, t.dit);
        }
        println!("{took:.2} s for 40 s");
        let found: Vec<_> = k.stations();
        let calls: Vec<&str> = found.iter().map(|x| x.call.as_str()).collect();
        assert_eq!(calls, ["DL1ABC", "K1XYZ", "G4XYZ/P", "EA8/DL5AA"]);
        for (x, y) in found.iter().zip(&all) {
            assert!((x.hz - y.hz).abs() < 10.0, "{x:?}");
            assert!((x.wpm.unwrap() as f32 - y.wpm).abs() < 4.0, "{x:?}");
            assert!((x.snr as f32 - y.snr).abs() < 10.0, "{x:?}");
        }
        assert!(found[0].cq && found[1].cq && !found[3].cq);
    }

    /// Hand keys, fading, and stations everywhere: most are found, and
    /// hardly any that do not exist.
    #[test]
    fn a_busy_band() {
        let mut seed = 4242u64;
        let (rate, center) = (192_000, 14_035_000.0);
        let mut pick = |n: usize| (noise(&mut seed).abs() * 1e4) as usize % n;
        let letters = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let count = 60;
        let all: Vec<Sender> = (0..count)
            .map(|i| {
                let start = ["DL", "K", "G", "JA", "UA", "SP", "OK", "I", "F", "W"][pick(10)];
                let end: String = (0..2 + pick(2))
                    .map(|_| letters[pick(26)] as char)
                    .collect();
                let call = format!("{start}{}{end}", pick(10));
                let text = match pick(3) {
                    0 => format!("CQ CQ DE {call} {call} {call} K"),
                    1 => format!("CQ TEST {call} {call}"),
                    _ => format!("TU {call} TEST {call}"),
                };
                let hz = 14_002_000.0 + i as f64 * 1_100.0 + pick(600) as f64;
                sender(&text, hz, 16.0 + pick(22) as f32, 3.0 + pick(30) as f32)
            })
            .collect();
        let s = band(rate, center, 45, &all);
        let mut k = CwSkimmer::new(rate, false);
        let began = std::time::Instant::now();
        for c in s.chunks(2048) {
            k.push(c.to_vec(), center);
        }
        let took = began.elapsed().as_secs_f32();
        let found = k.stations();
        let right = |x: &Station| {
            all.iter()
                .any(|a| a.text.contains(&x.call) && (a.hz - x.hz).abs() < 20.0)
        };
        let wrong: Vec<_> = found.iter().filter(|x| !right(x)).collect();
        for a in &all {
            if !found
                .iter()
                .any(|x| (a.hz - x.hz).abs() < 20.0 && a.text.contains(&x.call))
            {
                let t = k.tracks.iter().find(|t| (t.hz - a.hz).abs() < 50.0);
                println!(
                    "missed {} {} dB {} wpm: {:?}",
                    a.text,
                    a.snr,
                    a.wpm,
                    t.map(|t| &t.talk.text)
                );
            }
        }
        println!(
            "{} of {count}, wrong {wrong:?}, {took:.2} s",
            found.len() - wrong.len()
        );
        assert!(found.len() - wrong.len() >= count * 9 / 10);
        assert!(wrong.len() <= 1, "{wrong:?}");
    }

    fn heard_through(low: f64, high: f64, seconds: usize, all: &[Sender]) -> Vec<f32> {
        crate::skimmer::filtered(low, high, 24_000, band(24_000, 0.0, seconds, all))
    }

    fn listen(place: Place, sound: &[f32]) -> CwSkimmer {
        let mut k = CwSkimmer::sound(24_000);
        for c in sound.chunks(600) {
            k.push_sound(&mut c.iter().copied(), place);
        }
        for s in k.stations() {
            println!("{s:?}");
        }
        println!("{:?}, {} signals", k.reading(), k.signals());
        k
    }

    #[test]
    fn reads_the_sound_of_a_radio() {
        let wide = [
            sender("CQ CQ DE DL1ABC DL1ABC K", 700.0, 22.0, 20.0),
            sender("CQ TEST K1XYZ", 1460.0, 30.0, 10.0),
            sender("CQ TEST G4XYZ", 2300.0, 26.0, 25.0),
        ];
        let calls = |k: &CwSkimmer| -> Vec<(String, i64)> {
            let all = k.stations();
            all.iter()
                .map(|s| (s.call.clone(), (s.hz / 20.0).round() as i64 * 20))
                .collect()
        };
        let named = |all: &[(&str, i64)]| -> Vec<(String, i64)> {
            all.iter().map(|(c, h)| (c.to_string(), *h)).collect()
        };
        // CW with a wide filter: the dial is where the tuned station sends.
        let sound = heard_through(200.0, 3200.0, 40, &wide);
        let cw = Place {
            dial: 14_020_000.0,
            pitch: Some(700.0),
            lower: false,
        };
        let k = listen(cw, &sound);
        let right = [
            ("DL1ABC", 14_020_000),
            ("K1XYZ", 14_020_760),
            ("G4XYZ", 14_021_600),
        ];
        assert_eq!(calls(&k), named(&right));
        assert!(k
            .reading()
            .map_or("", |r| &r.text)
            .contains("CQ CQ DE DL1ABC"));
        // LSB: the other way round, and nobody is tuned in.
        let lsb = Place {
            dial: 7_020_000.0,
            pitch: None,
            lower: true,
        };
        let k = listen(lsb, &sound);
        let right = [
            ("G4XYZ", 7_017_700),
            ("K1XYZ", 7_018_540),
            ("DL1ABC", 7_019_300),
        ];
        assert_eq!(calls(&k), named(&right));
        assert_eq!(k.reading().map_or("", |r| &r.text), "");
        // A narrow filter, and a text without a callsign.
        let one = [sender("UR 599 599 NAME PETER HW", 680.0, 24.0, 12.0)];
        let k = listen(cw, &heard_through(450.0, 950.0, 25, &one));
        assert!(k
            .reading()
            .map_or("", |r| &r.text)
            .contains("NAME PETER HW"));
        assert!(k.stations().is_empty());
        // Tuned away: that text belongs to nobody any more.
        let mut k = k;
        k.push_sound(
            &mut std::iter::repeat_n(0.0, 600),
            Place { dial: 1.0, ..cw },
        );
        assert_eq!(k.reading().map_or("", |r| &r.text), "");
    }

    /// Where the radio is tuned to it is read on every frequency, and shown
    /// without a callsign too.
    #[test]
    fn reads_the_tuned_frequency_everywhere() {
        let all = [
            sender("UR RST 599 NAME PETER HW? ", 14_200_000.0, 24.0, 15.0),
            sender("CQ CQ DE DL1ABC DL1ABC K ", 14_202_000.0, 20.0, 15.0),
        ];
        let s = band(48_000, 14_195_000.0, 30, &all);
        let hear = |dial: Option<f64>| {
            let mut k = CwSkimmer::new(48_000, false);
            for c in s.chunks(2048) {
                if let Some(hz) = dial {
                    k.tuned(hz);
                }
                k.push(c.to_vec(), 14_195_000.0);
            }
            k
        };
        assert!(!hear(None).listens());
        assert_eq!(hear(None).reading(), None);
        let mut k = hear(Some(14_200_020.0));
        assert_eq!(k.stations().len(), 1);
        let r = k.reading().unwrap();
        println!("{r:?}");
        assert!(r.text.contains("NAME PETER HW"));
        assert_eq!(r.from.as_ref().unwrap().ends.len(), 1);
        // Tuned away.
        k.tuned(14_201_000.0);
        assert_eq!(k.reading().unwrap().text, "");
    }

    /// A radio turns its sound up as soon as the station pauses, and the noise
    /// with it.
    #[test]
    fn noise_in_pauses_is_no_code() {
        let rate = 24_000;
        let cw = Place {
            dial: 7e6,
            pitch: Some(600.0),
            lower: false,
        };
        for (low, high) in [(350.0, 850.0), (200.0, 3000.0)] {
            for decay_s in [0.1, 0.25, 0.5] {
                for snr in [6.0, 12.0, 20.0, 33.0] {
                    let mut s = band(
                        rate,
                        0.0,
                        14,
                        &[sender("CQ DE SP9XYZ SP9XYZ", 600.0, 28.0, snr)],
                    );
                    s.extend(band(rate, 0.0, 8, &[]));
                    s.extend(band(rate, 0.0, 9, &[sender("UP 5NN TU", 600.0, 24.0, snr)]));
                    s.extend(band(rate, 0.0, 12, &[]));
                    let raw = crate::skimmer::passed(low, high, rate, s);
                    let loud = raw.iter().fold(0.0f32, |a, x| a.max(x.abs()));
                    let (up, fall) = (1.0 / (0.002 * rate as f32), 1.0 / (decay_s * rate as f32));
                    let mut level = loud * 1e-3;
                    let sound = raw.iter().map(|x| {
                        let to = x.abs().max(loud * 1e-3);
                        level += (to - level) * if to > level { up } else { fall };
                        (x / level * 0.15).clamp(-1.0, 1.0)
                    });
                    let mut k = CwSkimmer::sound(rate);
                    let sound: Vec<f32> = sound.collect();
                    let mut text = String::new();
                    for c in sound.chunks(600) {
                        k.push_sound(&mut c.iter().copied(), cw);
                        if let Some(r) = k.reading() {
                            text = r.text.clone();
                        }
                    }
                    println!("{low}-{high} Hz, {decay_s} s, {snr} dB: {text}");
                    assert!(text.contains("SP9XYZ"));
                    assert!(text.trim_end().ends_with("UP 5NN TU"), "noise at the end");
                    // The beginning is cut off, and so is what comes before
                    // the pause.
                    let words = "NQ CQ DE SP9XYZ SA UP 5NN TU";
                    let new = |w: &&str| !words.split(' ').any(|x| x == *w);
                    assert!(text.split_whitespace().filter(new).count() <= 2);
                }
            }
        }
    }

    #[test]
    fn noise_in_a_filter_is_nobody() {
        let place = Place {
            dial: 7_020_000.0,
            pitch: Some(700.0),
            lower: false,
        };
        for (low, high) in [(450.0, 950.0), (200.0, 3200.0)] {
            let k = listen(place, &heard_through(low, high, 60, &[]));
            assert!(k.stations().is_empty());
            let text = &k.reading().map_or("", |r| &r.text);
            assert!(text.replace(['*', ' ', 'E'], "").len() < 12, "{text}");
        }
    }

    #[test]
    fn noise_alone_is_nobody() {
        let s = band(48_000, 7_020_000.0, 60, &[]);
        let mut k = CwSkimmer::new(48_000, false);
        k.push(s, 7_020_000.0);
        assert!(k.stations().is_empty(), "{:?}", k.stations());
        println!("{} signals", k.signals());
    }
}
