// SPDX-License-Identifier: GPL-3.0-or-later
//! Finds the RTTY stations in a radio's signal stream (TCI IQ) and who they
//! are. `rtty.rs` reads the characters of each one.

use crate::rtty::{self, Reader, Sense, Setup, BIT, FRAMES, SHIFT, SPEEDS};
use crate::skimmer::{end, Band, Cut, Heard, Moved, Place, Reading, Skimmer, Station, Talk};
use rustfft::num_complex::Complex32;

/// So many slices are between tones 170 Hz apart, at the usual speed.
const APART: usize = 12;
/// The window is one and a half bits long.
const WINDOW: usize = 9;
/// Most stations read at once with the usual speed and shift, and with each
/// of the others.
const TRACKS: usize = 120;
const OTHERS: usize = 30;
/// Average strength of both tones above the noise that is worth a try.
const WORTH: f32 = 0.6;
/// Characters less sure than this are not taken.
const SURE: f32 = 1.0;
/// Rows of a new signal that are read at once: 2.8 s at the usual speed.
const NEW: usize = (2.8 * FRAMES) as usize;
/// So much text is kept of a station in a list, and of the tuned one.
const SHOWN: usize = 80;
const ALONG: usize = 400;
/// A tuned station is at most so far off, in Hz.
const NEAR: f64 = 70.0;
/// Seconds until it shows whether a speed is right.
const TRY_S: u32 = 5;
/// So many characters, most of them sure, are a text worth showing although
/// nobody is named in it.
const TEXT: usize = 15;
/// Seconds that an unreadable signal stays in the list: there are moments in
/// which nothing is found in it.
const STAYS: f64 = 20.0;
/// The tones of an unreadable signal must both be so strong, in multiples of
/// the noise, and differ by no more than this: a CW station has only one tone,
/// and beside it are its clicks.
const THERE: f32 = 4.0;
const ALIKE: f32 = 8.0;
/// Shifts that are noticed: 200 and 450 Hz are close enough to these.
const NOTICED: [f64; 3] = [SHIFT, 425.0, 850.0];

/// Where RTTY is sent, in kHz: where contests take place, and up from there
/// to the end of the band, where all modes are allowed. All IARU regions
/// together.
pub const PARTS: &[(f64, f64)] = &[
    (1800.0, 2000.0),
    (3520.0, 4000.0),
    (7025.0, 7300.0),
    // Weather reports are sent on 10100.8 kHz.
    (10100.0, 10150.0),
    (14065.0, 14350.0),
    (18095.0, 18168.0),
    (21065.0, 21450.0),
    (24910.0, 24990.0),
    (28060.0, 29700.0),
    (50200.0, 50500.0),
    (70200.0, 70300.0),
    (144050.0, 144400.0),
    (432050.0, 432400.0),
];

/// One signal.
struct Track {
    /// The slice of the lower tone.
    slice: usize,
    /// The frequency of the lower tone.
    hz: f64,
    /// From the lower tone to the other one, in Hz and in slices.
    shift: f64,
    apart: usize,
    /// Both tones, the lower first, not read yet, in multiples of the noise.
    power: [Vec<f32>; 2],
    /// Seconds without it.
    gone: u32,
    /// Whether the lower tone is the mark, once known.
    swapped: Option<bool>,
    /// Times in a row that nothing could be read.
    bad: u32,
    reader: Reader,
    /// Whether it is text at all.
    sense: Sense,
    talk: Talk,
    snr: f32,
    /// How strong each tone was lately while it was on, the lower first.
    tones: [f32; 2],
    /// How well it was read lately.
    good: f32,
    /// There is news in `talk`.
    new: bool,
    /// Its text goes on after what was read of the tuned station before.
    joined: bool,
    /// Another one reads this signal better, with another speed or shift, or
    /// has not tried yet.
    wrong: bool,
    /// Seconds since it was found.
    age: u32,
    /// Only here to be compared.
    asked: bool,
}

/// Reads all stations with one speed.
struct Reads {
    band: Band,
    baud: f64,
    shifts: Vec<f64>,
    /// Only the station with its lower tone here.
    only: Option<f64>,
    tracks: Vec<Track>,
    /// Signals to try too: the lower tone and the shift.
    asked: Vec<(f64, f64)>,
}

pub struct RttySkimmer {
    /// One for each speed, the usual one first.
    all: Vec<Reads>,
    /// Reads the tuned station as it was set, only for receive sound.
    along: Option<Reads>,
    setup: Setup,
    heard: Heard,
    /// Signals without a callsign, and when they were there.
    unnamed: Vec<(Station, f64)>,
    place: Option<Place>,
    reading: Reading,
}

impl RttySkimmer {
    /// `mirror`: the radio sends the frequencies the wrong way round.
    /// `others`: also look for unusual speeds and shifts, which takes about
    /// three times as long.
    pub fn new(rate: u32, mirror: bool, others: bool) -> Self {
        Self::of(others, |cut| Band::new(cut, rate, mirror))
    }

    /// For the receive sound of a radio, see `push_sound`.
    pub fn sound(rate: u32, others: bool) -> Self {
        let mut s = Self::of(others, |cut| Band::audio(cut, rate));
        s.tune_along();
        s
    }

    fn of(others: bool, make: impl Fn(Cut) -> Band) -> Self {
        let setup = Setup::default();
        let kinds = if others { NOTICED.len() } else { 1 };
        let reads = |baud: &f64| {
            let baud = *baud;
            Reads::new(&Setup { baud, ..setup }, &NOTICED[..kinds], &make)
        };
        RttySkimmer {
            all: SPEEDS[..kinds].iter().map(reads).collect(),
            along: None,
            setup,
            heard: Heard::default(),
            unnamed: Vec::new(),
            place: None,
            reading: Reading::default(),
        }
    }

    fn tune_along(&mut self) {
        let rate = self.rate();
        let make = |cut| Band::audio(cut, rate);
        self.along = Some(Reads {
            only: Some(self.setup.tone),
            ..Reads::new(&self.setup, &[self.setup.shift], make)
        });
    }

    /// Of several that read the same signal only one can be right.
    fn compare(&mut self) {
        let reads = self.all.iter().enumerate();
        let known: Vec<(usize, f64, f64, f32)> = reads
            .flat_map(|(k, r)| r.tracks.iter().map(move |t| (k, t)))
            .filter(|(_, t)| t.swapped.is_some())
            .map(|(k, t)| (k, t.hz, t.shift, t.good))
            .collect();
        // In doubt it is what nearly everyone uses.
        let favor = |k: usize| if k == 0 { 1.15 } else { 1.0 };
        // With 50 baud a strong signal of 45 can be read as well. So it counts
        // only if the usual speed was tried, and is worse.
        let usual = self.all[0].tracks.iter();
        let usual: Vec<(f64, f64, u32)> = usual.map(|t| (t.hz, t.shift, t.age)).collect();
        let mut ask = Vec::new();
        for (k, r) in self.all.iter_mut().enumerate() {
            for t in &mut r.tracks {
                let same = |u: &&(f64, f64, u32)| (u.0 - t.hz).abs() < 20.0 && u.1 == t.shift;
                let tried = usual.iter().find(same).map(|u| u.2);
                if k > 0 && t.swapped.is_some() && tried.is_none() {
                    ask.push((t.hz, t.shift));
                }
                let too_early = k > 0 && tried.is_none_or(|age| age < TRY_S);
                t.wrong = too_early
                    || known.iter().any(|(other, hz, shift, good)| {
                        let on = |x: f64| (x - hz).abs() < 40.0 || (x - hz - shift).abs() < 40.0;
                        (*other, *shift) != (k, t.shift)
                            && good * favor(*other) > t.good * favor(k)
                            && (on(t.hz) || on(t.hz + t.shift))
                    });
            }
        }
        self.all[0].asked = ask;
    }

    /// Note who is sending.
    fn listen(&mut self) {
        self.compare();
        let now = self.all[0].band.now();
        let place = self.place;
        for r in &mut self.all {
            for t in &mut r.tracks {
                if !std::mem::take(&mut t.new) || t.wrong || t.sense.text() == Some(false) {
                    continue;
                }
                t.talk.shorten(SHOWN);
                let hz = place.map_or(t.mark(), |p| p.hz(t.mark()));
                let snr = t.db(&r.band);
                for (call, cq) in t.talk.senders() {
                    // A strong station can be read a little beside it too.
                    let beside = self.heard.get(call).is_some_and(|(s, at)| {
                        let off = (s.hz - hz).abs();
                        now - at < 10.0 && s.snr > snr + 3 && (20.0..500.0).contains(&off)
                    });
                    if !beside {
                        let s = Station {
                            call: call.clone(),
                            hz,
                            wpm: None,
                            rtty: Some(t.setup(r.baud, place)),
                            snr,
                            cq,
                            age: 0,
                            text: end(&t.talk.text, SHOWN).to_string(),
                            unreadable: false,
                        };
                        self.heard.add(s, now);
                    }
                }
            }
        }
        self.heard.forget(now);
        self.note_unnamed(now);
    }

    /// Unreadable signals keep their frequency, and stay for a while.
    fn note_unnamed(&mut self, now: f64) {
        let mut new: Vec<(Station, f64)> =
            self.find_unnamed().into_iter().map(|s| (s, now)).collect();
        for (old, at) in std::mem::take(&mut self.unnamed) {
            if !old.unreadable || now - at > STAYS {
                continue;
            }
            let near = |hz: f64| (hz - old.hz).abs() < 900.0;
            let named = |s: &Station| near(s.hz) && s.age < 10;
            match new.iter_mut().find(|(s, _)| near(s.hz)) {
                Some((s, _)) if s.unreadable => s.hz = old.hz,
                Some(_) => {}
                None if self.heard.list(now).iter().any(named) => {}
                None => new.push((old, at)),
            }
        }
        new.sort_by(|a, b| a.0.hz.total_cmp(&b.0.hz));
        self.unnamed = new;
    }

    /// Signals that can be read now but name nobody.
    fn find_unnamed(&self) -> Vec<Station> {
        let named = self.stations();
        let mut all: Vec<Station> = Vec::new();
        for r in &self.all {
            for t in &r.tracks {
                let text = t.talk.text.trim();
                let sure = text.chars().filter(|c| !matches!(c, '*' | ' ')).count();
                let unsure = text.matches('*').count();
                let unreadable = match t.is_text() {
                    _ if t.swapped.is_none() || t.wrong => continue,
                    Some(true) if sure >= TEXT && unsure * 5 <= sure => false,
                    Some(false) => true,
                    _ => continue,
                };
                let hz = self.place.map_or(t.mark(), |p| p.hz(t.mark()));
                let snr = t.db(&r.band);
                // Of a station in the list, or a strong one read beside it.
                let known = |s: &Station| {
                    let off = (s.hz - hz).abs();
                    off < 40.0 || (s.snr > snr + 3 && off < 500.0 && s.age < 10)
                };
                if !named.iter().any(known) {
                    all.push(Station {
                        call: String::new(),
                        hz,
                        wpm: None,
                        rtty: Some(t.setup(r.baud, self.place)),
                        snr,
                        cq: false,
                        age: t.gone + 2 * t.bad,
                        text: if unreadable {
                            String::new()
                        } else {
                            end(text, SHOWN).to_string()
                        },
                        unreadable,
                    });
                }
            }
        }
        let twice = all.clone();
        all.retain(|s| {
            let better = |o: &Station| o.snr > s.snr + 3 && (o.hz - s.hz).abs() < 500.0;
            !twice.iter().any(better)
        });
        // The same signal is found several times if no shift fits.
        all.sort_by_key(|s| (s.unreadable, -s.snr));
        let mut kept: Vec<Station> = Vec::new();
        for s in all {
            let same = |o: &Station| (o.hz - s.hz).abs() < 900.0;
            if !s.unreadable || !kept.iter().any(same) {
                kept.push(s);
            }
        }
        let mut all = kept;
        all.sort_by(|a, b| a.hz.total_cmp(&b.hz));
        all
    }

    /// The strongest signal close to the tones that were set.
    fn read_along(&mut self) {
        let Some(r) = &mut self.along else { return };
        for t in &mut r.tracks {
            if !t.joined && !t.talk.text.is_empty() {
                t.joined = true;
                let new = std::mem::take(&mut t.talk.text);
                t.talk.text = self.reading.text.clone();
                t.talk.space();
                t.talk.text.push_str(&new);
            }
            t.talk.shorten(ALONG);
        }
        // CW is no text here, and nothing unreadable either.
        let known = |t: &&Track| {
            let cw = t.sense.text() == Some(false) && t.is_text().is_none();
            t.swapped.is_some() && !cw && !t.talk.text.trim().is_empty()
        };
        let best = r.tracks.iter().filter(known);
        if let Some(t) = best.max_by(|a, b| a.snr.total_cmp(&b.snr)) {
            let unreadable = t.is_text() == Some(false);
            self.reading = Reading {
                text: if unreadable {
                    String::new()
                } else {
                    t.talk.text.clone()
                },
                unreadable,
                wpm: None,
                snr: t.db(&r.band),
                reverse: Some(t.reverse(self.place)),
                from: None,
            };
        }
    }
}

impl Skimmer for RttySkimmer {
    fn rate(&self) -> u32 {
        self.all[0].band.rate
    }

    fn push(&mut self, samples: Vec<Complex32>, center: f64) -> bool {
        for r in &mut self.all[1..] {
            r.push(samples.clone(), center);
        }
        if self
            .along
            .as_mut()
            .is_some_and(|r| r.push(samples.clone(), center))
        {
            self.read_along();
        }
        let news = self.all[0].push(samples, center);
        if news {
            self.listen();
        }
        news
    }

    fn tuned(&mut self, dial: f64) {
        for r in &mut self.all {
            r.band.include(dial);
        }
    }

    fn listens(&self) -> bool {
        self.all[0].band.slices.len() > APART
    }

    fn signals(&self) -> usize {
        let all = self.all.iter().flat_map(|r| &r.tracks);
        all.filter(|t| t.swapped.is_some() && !t.wrong).count()
    }

    fn stations(&self) -> Vec<Station> {
        self.heard.list(self.all[0].band.now())
    }

    fn covers(&self) -> Vec<(f64, f64)> {
        self.all[0].band.covers()
    }

    fn unnamed(&self) -> Vec<Station> {
        let now = self.all[0].band.now();
        let aged = |(s, at): &(Station, f64)| Station {
            age: s.age + (now - at) as u32,
            ..s.clone()
        };
        self.unnamed.iter().map(aged).collect()
    }

    fn push_sound(&mut self, samples: &mut dyn Iterator<Item = f32>, place: Place) -> bool {
        if self.place != Some(place) {
            self.place = Some(place);
            self.reading = Reading::default();
            self.unnamed.clear();
            for r in self.all.iter_mut().chain(&mut self.along) {
                r.band.retune();
            }
        }
        self.push(samples.map(|s| Complex32::new(s, 0.0)).collect(), 0.0)
    }

    fn reading(&self) -> Option<&Reading> {
        self.place.map(|_| &self.reading)
    }

    fn set_up(&mut self, setup: Setup) {
        if self.setup != setup {
            self.setup = setup;
            if self.along.is_some() {
                self.tune_along();
            }
        }
    }
}

impl Reads {
    fn new(setup: &Setup, shifts: &[f64], make: impl Fn(Cut) -> Band) -> Self {
        let frames = setup.speed() * BIT as f32;
        let cut = Cut {
            frames,
            window: WINDOW,
            shape: |x| 0.5 - 0.5 * x.cos(),
            // The faster, the wider.
            slice: SHIFT / APART as f64 * (frames / FRAMES) as f64,
            keep: 2.5,
            quiet: (8, 0.25),
            skirt: 1e-4,
            parts: PARTS,
        };
        Reads {
            band: make(cut),
            baud: setup.baud,
            shifts: shifts.to_vec(),
            only: None,
            tracks: Vec::new(),
            asked: Vec::new(),
        }
    }

    /// True about once a second: there may be news.
    fn push(&mut self, samples: Vec<Complex32>, center: f64) -> bool {
        match self.band.feed(samples, center) {
            Moved::No => {}
            Moved::Away => self.tracks.clear(),
            // Both tones have to be there still.
            Moved::Within(to) => self.tracks.retain_mut(|t| {
                let both = (to[t.slice], to.get(t.slice + t.apart).copied().flatten());
                let (Some(a), Some(b)) = both else {
                    return false;
                };
                t.slice = a;
                b == a + t.apart
            }),
        }
        let mut news = false;
        while self.band.next() {
            if let Some(row) = self.band.rows.back() {
                for t in &mut self.tracks {
                    for (i, power) in [t.slice, t.slice + t.apart].into_iter().zip(&mut t.power) {
                        power.push(row[i] / self.band.noise[i]);
                    }
                }
            }
            if let Some(second) = self.band.second() {
                if self.band.full() && !self.band.slices.is_empty() {
                    self.find();
                }
                // Receive sound has few signals: each is read every second.
                let each = self.band.is_audio();
                for (i, t) in self.tracks.iter_mut().enumerate() {
                    // Not all in the same second.
                    if each || (second + i as u64).is_multiple_of(2) {
                        t.new |= t.read();
                    }
                }
                news = true;
            }
        }
        news
    }

    /// Look for signals, and let go of those that ended.
    fn find(&mut self) {
        let mean = self.band.measure();
        let above: Vec<f32> = mean
            .iter()
            .zip(&self.band.noise)
            .map(|(m, n)| (m / n - 1.0).max(0.0))
            .collect();
        for i in 0..self.shifts.len() {
            self.find_shift(&above, self.shifts[i]);
        }
    }

    fn find_shift(&mut self, above: &[f32], shift: f64) {
        let apart = (shift / self.band.width()).round() as usize;
        // Both tones have to be there.
        let pair: Vec<f32> = above
            .iter()
            .zip(above.iter().skip(apart))
            .map(|(a, b)| (a * b).sqrt())
            .collect();
        let n = pair.len();
        let around = |i: usize, r: usize| i.saturating_sub(r)..(i + r + 1).min(n);
        // Not a station: right beside a much stronger one, or one of its tones
        // together with something weak.
        let ghost = |i: usize| {
            let Some(own) = pair.get(i) else { return true };
            let (a, b) = (above[i], above[i + apart]);
            let one = a.max(b) > 12.0 * a.min(b);
            let r = if one { apart + 3 } else { apart - 3 };
            around(i, r).any(|k| pair[k] > own * 6.0)
        };
        let peak = |i: usize| {
            pair[i] > WORTH && around(i, 3).all(|k| pair[k] < pair[i] || k == i) && !ghost(i)
        };
        let mut peaks: Vec<usize> = (0..n).filter(|i| peak(*i)).collect();
        for t in self.tracks.iter_mut().filter(|t| t.shift == shift) {
            let own = peaks
                .iter()
                .position(|p| p.abs_diff(t.slice) <= 2)
                .map(|i| peaks.swap_remove(i));
            match own {
                Some(p) => {
                    t.gone = 0;
                    t.slice = p;
                    t.hz = self.band.exact(&pair, p);
                }
                None => t.gone += 1,
            }
            t.age += 1;
        }
        self.tracks.retain(|t| {
            t.shift != shift || (t.gone < 20 && (t.gone == 0 || t.asked || !ghost(t.slice)))
        });
        peaks.sort_by(|a, b| pair[*b].total_cmp(&pair[*a]));
        let usual = (self.baud, shift) == (SPEEDS[0], SHIFT);
        let most = if usual { TRACKS } else { OTHERS };
        let mut count = self.tracks.iter().filter(|t| t.shift == shift).count();
        let asked = std::mem::take(&mut self.asked);
        let (mine, later) = asked.into_iter().partition(|(_, s)| *s == shift);
        self.asked = later;
        let slice = |(hz, _): (f64, f64)| {
            let i = self.band.slices.partition_point(|(x, _)| *x < hz);
            (i < n).then_some((i, true))
        };
        let mine: Vec<(f64, f64)> = mine;
        let asked = mine.into_iter().filter_map(slice);
        for (p, asked) in peaks.into_iter().map(|p| (p, false)).chain(asked) {
            let hz = self.band.exact(&pair, p);
            if self.only.is_some_and(|tone| (hz - tone).abs() > NEAR) {
                continue;
            }
            if count >= most {
                break;
            }
            count += 1;
            let (rows, noise) = (&self.band.rows, &self.band.noise);
            let of = |i: usize| rows.iter().map(|r| r[i] / noise[i]).collect();
            self.tracks.push(Track {
                slice: p,
                hz,
                shift,
                apart,
                power: [of(p), of(p + apart)],
                gone: 0,
                swapped: None,
                bad: 0,
                reader: Reader::default(),
                sense: Sense::default(),
                talk: Talk::default(),
                snr: 0.0,
                tones: [0.0; 2],
                good: 0.0,
                new: false,
                joined: false,
                wrong: false,
                age: 0,
                asked,
            });
        }
    }
}

impl Track {
    /// Above the noise in 500 Hz.
    fn db(&self, band: &Band) -> i32 {
        // The window lets this much noise through.
        let width = 1.5 * band.frames() / WINDOW as f32;
        (10.0 * (self.snr * width / 500.0).max(1e-3).log10()).round() as i32
    }

    /// The frequency of the tone that is on between characters, which is what
    /// RTTY frequencies are about.
    fn mark(&self) -> f64 {
        self.hz
            + if self.swapped == Some(true) {
                0.0
            } else {
                self.shift
            }
    }

    fn setup(&self, baud: f64, place: Option<Place>) -> Setup {
        Setup {
            baud,
            shift: self.shift,
            reverse: self.reverse(place),
            ..Setup::default()
        }
    }

    /// Whether the tones are the wrong way round: usually the upper one on air
    /// is the mark, which is the lower one in the sound of a radio in LSB.
    fn reverse(&self, place: Option<Place>) -> bool {
        self.swapped == Some(!place.is_some_and(|p| p.lower))
    }

    /// Whether it is text. None if that is not known, or if it isn't RTTY at
    /// all.
    fn is_text(&self) -> Option<bool> {
        let [a, b] = self.tones;
        let both = a.min(b) > THERE && a.max(b) < ALIKE * a.min(b);
        self.sense.text().filter(|text| *text || both)
    }

    /// Read on. True if there is something new.
    fn read(&mut self) -> bool {
        let [low, high] = &self.power;
        let n = low.len();
        // To know whether it is RTTY at all takes a few characters more.
        let enough = if self.swapped.is_some() {
            (1.5 * FRAMES) as usize
        } else {
            NEW
        };
        if n < enough {
            return false;
        }
        let right = |swapped: bool| match swapped {
            false => rtty::decode(high, low),
            true => rtty::decode(low, high),
        };
        let (swapped, codes) = match self.swapped {
            Some(x) => (x, right(x).0),
            None => {
                let (a, b) = (right(false), right(true));
                if a.1 >= b.1 {
                    (false, a.0)
                } else {
                    (true, b.0)
                }
            }
        };
        // What came last may still change.
        let limit = n - (0.4 * FRAMES) as usize;
        let long = 15 * BIT / 2;
        let done = codes.iter().take_while(|c| c.start + long <= limit).count();
        let codes = &codes[..done];
        let good = codes.iter().filter(|c| c.sure >= SURE).count();
        // The end of a transmission may be a few characters only.
        let least = if self.swapped.is_some() { 1 } else { 6 };
        let ok = good >= least && good * 4 >= done * 3;
        // It ended: noise follows on its last characters, which go on right
        // where those before them stopped.
        let mut end = 0;
        let sent = codes.iter().take_while(|c| {
            let goes_on = c.sure >= SURE && c.start <= end + long / 2;
            end = c.start + long;
            goes_on
        });
        let sent = sent.count();
        let ended = !ok && self.swapped.is_some() && self.bad == 0 && sent > 0;
        if ok || ended {
            self.bad = if good >= 6 { 0 } else { self.bad + 1 };
            self.swapped = Some(swapped);
            // Much noise is no reason to be sure of anything.
            let sure: f32 = codes.iter().map(|c| c.sure.clamp(-5.0, 20.0)).sum();
            let sure = sure / done as f32;
            self.good = if self.good == 0.0 {
                sure
            } else {
                0.85 * self.good + 0.15 * sure
            };
            for (tone, power) in self.tones.iter_mut().zip([low, high]) {
                let mut power = power.clone();
                let k = power.len() * 9 / 10;
                let now = *power.select_nth_unstable_by(k, f32::total_cmp).1;
                *tone = if *tone == 0.0 {
                    now
                } else {
                    0.8 * *tone + 0.2 * now
                };
            }
            if good >= 6 {
                let mut both: Vec<f32> = low.iter().zip(high).map(|(a, b)| a.max(*b)).collect();
                let k = both.len() * 3 / 4;
                self.snr = *both.select_nth_unstable_by(k, f32::total_cmp).1;
            }
            let mut last = 0;
            let mut before = None;
            for c in if ended { &codes[..sent] } else { codes } {
                // It was away for a moment.
                if c.start > last + 3 * long {
                    self.talk.pause();
                    self.reader = Reader::default();
                }
                last = c.start;
                if c.sure < SURE {
                    self.talk.text.push('*');
                    before = None;
                    continue;
                }
                self.sense.add(c, before);
                before = Some(c);
                match self.reader.read(c.bits) {
                    Some(' ') => self.talk.space(),
                    Some(x) => self.talk.text.push(x),
                    None => {}
                }
            }
        }
        if !ok {
            self.bad += 1;
            self.talk.pause();
        }
        if self.bad > 4 {
            self.swapped = None;
            self.tones = [0.0; 2];
            self.sense = Sense::default();
        }
        let mut cut = codes.last().map_or(limit - long, |c| c.start + long - 2);
        if !ok && self.swapped.is_none() {
            // It may just have begun.
            cut = n.saturating_sub(NEW * 7 / 10);
        }
        for p in &mut self.power {
            p.drain(..cut);
        }
        ok || ended
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtty::BAUD;
    use crate::skimmer::noise;
    use crate::state::Value;

    struct Sender {
        text: String,
        /// Of the mark.
        hz: f64,
        /// In 500 Hz.
        snr: f32,
        setup: Setup,
    }

    fn sender(text: &str, hz: f64, snr: f32) -> Sender {
        Sender {
            text: text.into(),
            hz,
            snr,
            setup: Setup::default(),
        }
    }

    /// A band with stations that repeat their text, around `center`.
    fn band(rate: u32, center: f64, seconds: usize, all: &[Sender]) -> Vec<Complex32> {
        let all: Vec<_> = all.iter().map(|s| (s, rtty::keyed(&s.text))).collect();
        band_of(rate, center, seconds, &all)
    }

    /// With any bits, each as long as half a bit.
    fn band_of(
        rate: u32,
        center: f64,
        seconds: usize,
        all: &[(&Sender, Vec<bool>)],
    ) -> Vec<Complex32> {
        let n = rate as usize * seconds;
        let mut seed = 77;
        let mut out: Vec<Complex32> = (0..n)
            .map(|_| Complex32::new(noise(&mut seed), noise(&mut seed)) * 0.001)
            .collect();
        for (k, (s, bits)) in all.iter().enumerate() {
            let half = rate as f64 / s.setup.speed() as f64 / 2.0;
            // Noise has 2e-6 over the whole rate.
            let a = (2e-6 * 500.0 / rate as f32 * 10f32.powf(s.snr / 10.0)).sqrt();
            let shift = if s.setup.reverse {
                s.setup.shift
            } else {
                -s.setup.shift
            };
            // Every one begins at another time, and pauses for 2.5 s.
            let from = 0.37 * k as f64 % 3.0 * rate as f64;
            let long = bits.len() + (5.0 * BAUD) as usize;
            let mut phase = 0.0f64;
            for (i, o) in out.iter_mut().enumerate().skip(from as usize) {
                let at = ((i as f64 - from) / half) as usize % long;
                let Some(mark) = bits.get(at) else { continue };
                let hz = s.hz - center + if *mark { 0.0 } else { shift };
                phase = (phase + std::f64::consts::TAU * hz / rate as f64) % std::f64::consts::TAU;
                // Each tone fades on its own, by 9 dB.
                let t = i as f32 / rate as f32 * 0.57 + k as f32 + if *mark { 0.0 } else { 1.0 };
                *o += Complex32::from_polar(a * (0.68 + 0.32 * t.sin()), phase as f32);
            }
        }
        out
    }

    fn listen(rate: u32, center: f64, seconds: usize, all: &[Sender]) -> RttySkimmer {
        listen_for(true, rate, center, seconds, all)
    }

    fn listen_for(
        others: bool,
        rate: u32,
        center: f64,
        seconds: usize,
        all: &[Sender],
    ) -> RttySkimmer {
        let s = band(rate, center, seconds, all);
        let mut k = RttySkimmer::new(rate, false, others);
        let began = std::time::Instant::now();
        for c in s.chunks(2048) {
            k.push(c.to_vec(), center);
        }
        println!("{:.2} s for {seconds} s", began.elapsed().as_secs_f32());
        k
    }

    #[test]
    fn finds_who_sends_on_a_band() {
        let mut all = [
            sender("CQ TEST DL1ABC DL1ABC CQ ", 14_081_234.0, 20.0),
            sender("CQ CQ DE K1XYZ K1XYZ K1XYZ K ", 14_085_020.0, 5.0),
            sender("K1AA 599 001 001 K1AA ", 14_087_000.0, 15.0),
            sender("G4XYZ/P DE EA8/DL5AA EA8/DL5AA KN ", 14_090_500.0, 12.0),
            // No part of the band for RTTY.
            sender("CQ TEST PA3AAA PA3AAA CQ ", 14_055_000.0, 20.0),
        ];
        all[1].setup.reverse = true;
        let k = listen(96_000, 14_090_000.0, 40, &all);
        for t in &k.all[0].tracks {
            println!("{:.0} {:?} {}", t.hz, t.swapped, t.talk.text);
        }
        let found = k.stations();
        let calls: Vec<&str> = found.iter().map(|x| x.call.as_str()).collect();
        assert_eq!(calls, ["DL1ABC", "K1XYZ", "EA8/DL5AA"]);
        for (x, y) in found.iter().zip([&all[0], &all[1], &all[3]]) {
            assert!((x.hz - y.hz).abs() < 8.0, "{x:?}");
            assert_eq!(x.rtty, Some(y.setup), "{x:?}");
            // It fades by 9 dB.
            let off = x.snr as f32 - y.snr;
            assert!(off > -10.0 && off < 5.0, "{x:?}");
        }
        assert!(found[0].cq && found[1].cq && !found[2].cq);
        assert!(k.all[0]
            .tracks
            .iter()
            .any(|t| t.talk.text.contains("599 001 001")));
    }

    /// Fading, and stations close together: most are found, and hardly any
    /// that do not exist.
    #[test]
    fn a_busy_band() {
        let mut seed = 4242u64;
        let mut pick = |n: usize| (noise(&mut seed).abs() * 1e4) as usize % n;
        let count = 50;
        let all: Vec<Sender> = (0..count)
            .map(|i| {
                let start = ["DL", "K", "G", "JA", "UA", "SP", "OK", "I", "F", "W"][pick(10)];
                let end: String = (0..2 + pick(2))
                    .map(|_| (b'A' + pick(26) as u8) as char)
                    .collect();
                let call = format!("{start}{}{end}", pick(10));
                let text = match pick(4) {
                    0 => format!("CQ CQ DE {call} {call} {call} K "),
                    1 => format!("CQ TEST {call} {call} CQ "),
                    2 => format!("K1ABC 599 001 001 TU {call} CQ "),
                    _ => format!("TU {call} CQ "),
                };
                let hz = 14_071_000.0 + i as f64 * 480.0 + pick(120) as f64;
                sender(&text, hz, 1.0 + pick(28) as f32)
            })
            .collect();
        let k = listen(192_000, 14_090_000.0, 40, &all);
        let found = k.stations();
        let same = |a: &Sender, x: &Station| a.text.contains(&x.call) && (a.hz - x.hz).abs() < 20.0;
        let wrong: Vec<_> = found
            .iter()
            .filter(|x| !all.iter().any(|a| same(a, x)))
            .collect();
        for a in &all {
            if !found.iter().any(|x| same(a, x)) {
                let t = k.all[0]
                    .tracks
                    .iter()
                    .find(|t| (t.mark() - a.hz).abs() < 50.0);
                println!(
                    "missed {} {} dB: {:?}",
                    a.text,
                    a.snr,
                    t.map(|t| &t.talk.text)
                );
            }
        }
        println!("{} of {count}, wrong {wrong:?}", found.len() - wrong.len());
        assert!(found.len() - wrong.len() >= count * 9 / 10);
        assert!(wrong.len() <= 1, "{wrong:?}");
        // A click on a station takes over how it sends.
        let usual = Some(Setup::default());
        let odd: Vec<_> = found.iter().filter(|x| x.rtty != usual).collect();
        assert!(odd.is_empty(), "{odd:?}");
    }

    /// Without CTUN the radio sends its signal from another center with every
    /// turn of the dial.
    #[test]
    fn reads_on_while_the_radio_is_tuned() {
        let rate = 48_000;
        let all = [
            sender("CQ TEST DL1ABC DL1ABC CQ ", 14_081_234.0, 20.0),
            sender("CQ CQ DE K1XYZ K1XYZ K1XYZ K ", 14_085_020.0, 15.0),
        ];
        let first = 14_090e3;
        let whole = band(rate, first, 30, &all);
        let mut k = RttySkimmer::new(rate, false, false);
        let (mut center, mut phase) = (first, 0.0f64);
        for (i, part) in whole.chunks(rate as usize / 2).enumerate() {
            // Back and forth, by 10 to 90 Hz twice a second.
            let step = 10.0 * (1 + i * 7 % 9) as f64;
            center += if i / 10 % 2 == 0 { step } else { -step };
            let turn = std::f64::consts::TAU * (first - center) / rate as f64;
            let moved = part.iter().map(|s| {
                phase = (phase + turn) % std::f64::consts::TAU;
                s * Complex32::from_polar(1.0, phase as f32)
            });
            k.push(moved.collect(), center);
        }
        let calls: Vec<String> = k.stations().into_iter().map(|s| s.call).collect();
        assert_eq!(calls, ["DL1ABC", "K1XYZ"]);
    }

    #[test]
    fn noise_alone_is_nobody() {
        let k = listen(48_000, 14_085_000.0, 60, &[]);
        println!("{} of {} signals", k.signals(), k.all[0].tracks.len());
        assert!(k.stations().is_empty(), "{:?}", k.stations());
        assert!(k.unnamed().is_empty(), "{:?}", k.unnamed());
        assert!(k.signals() <= 2);
    }

    /// Where the radio is tuned to RTTY is read on every frequency.
    #[test]
    fn reads_the_tuned_frequency_everywhere() {
        let text = "CQ CQ DE DL1ABC DL1ABC K ";
        let all = [sender(text, 7_010_000.0, 15.0)];
        let s = band(48_000, 7_000_000.0, 40, &all);
        for (dial, found) in [(None, 0), (Some(7_012_125.0), 1)] {
            let mut k = RttySkimmer::new(48_000, false, false);
            for (i, c) in s.chunks(2048).enumerate() {
                // Tuning a little keeps what is known.
                let little = if i % 40 < 20 { 0.0 } else { 1000.0 };
                if let Some(hz) = dial {
                    k.tuned(hz + little);
                }
                k.push(c.to_vec(), 7_000_000.0);
            }
            assert_eq!(k.stations().len(), found);
            assert_eq!(k.listens(), found > 0);
        }
    }

    /// Encrypted signals sound like RTTY, and letters can be found in any bits.
    #[test]
    fn knows_what_is_no_text() {
        let mut seed = 5;
        let mut any = |n: usize| {
            (0..n)
                .map(|_| noise(&mut seed) > 0.0)
                .collect::<Vec<bool>>()
        };
        let secret: Vec<bool> = any(50 * 60).iter().flat_map(|b| [*b; 2]).collect();
        // By hand: each character by itself, with pauses in between.
        let slow: Vec<bool> = rtty::keyed(&"THANKS FOR THE NICE REPORT PETER ".repeat(3))
            .chunks(15)
            .zip(any(1000).chunks(7))
            .flat_map(|(c, r)| {
                let more = r.iter().filter(|x| **x).count() * 4;
                c.iter().copied().chain(std::iter::repeat_n(true, more))
            })
            .collect();
        for (snr, baud, shift, bits, text) in [
            (22.0, 50.0, 500.0, &secret, false),
            (8.0, 50.0, 450.0, &secret, false),
            (15.0, 45.45, 170.0, &secret, false),
            (15.0, 75.0, 170.0, &secret, false),
            (15.0, 45.45, 170.0, &slow, true),
            (6.0, 45.45, 170.0, &slow, true),
        ] {
            let one = Sender {
                setup: setup(baud, shift, false),
                ..sender("", 14_081_000.0, snr)
            };
            for others in [false, true] {
                let s = band_of(48_000, 14_085_000.0, 50, &[(&one, bits.clone())]);
                let mut k = RttySkimmer::new(48_000, false, others);
                for (i, c) in s.chunks(48_000).enumerate() {
                    k.push(c.to_vec(), 14_085_000.0);
                    for x in k.unnamed() {
                        assert!(text || x.unreadable || i < 1, "{i} s: {x:?}");
                        assert!(!text || !x.unreadable, "{i} s: {x:?}");
                    }
                }
                let found = k.unnamed();
                println!("{snr} dB, {baud} baud, {shift} Hz, {others}: {found:?}");
                for t in k.all.iter().flat_map(|r| &r.tracks) {
                    println!("  {:.0} {:?} {:?}", t.hz, t.swapped, t.sense);
                }
                assert!(found.len() <= 1);
                // With another speed or shift not everything is noticed.
                if text || baud == 45.45 || (others && snr > 10.0) {
                    assert_eq!(found.len(), 1);
                }
                assert!(k.stations().is_empty());
            }
        }
    }

    /// CW is no RTTY, not even two stations at the distance of its tones.
    #[test]
    fn cw_is_no_rtty() {
        let rate = 48_000;
        let mut seed = 3;
        let text = "CQ CQ DE DL1ABC DL1ABC PSE K UR RST 599 599 NAME IS PETER ".repeat(3);
        for (all, snr) in [
            (&[(0.0, 25.0f32)][..], 35.0f32),
            (&[(0.0, 25.0)], 55.0),
            (&[(0.0, 25.0), (170.0, 25.0)], 25.0),
            (&[(0.0, 22.0), (170.0, 33.0)], 25.0),
            (&[(0.0, 28.0), (170.0, 18.0), (340.0, 30.0)], 20.0),
            (&[(0.0, 27.0), (40.0, 24.0)], 30.0),
        ] {
            let mut s: Vec<Complex32> = (0..rate * 50)
                .map(|_| Complex32::new(noise(&mut seed), noise(&mut seed)) * 0.001)
                .collect();
            let a = (2e-6 * 500.0 / rate as f32 * 10f32.powf(snr / 10.0)).sqrt();
            for (off, wpm) in all {
                let dit = 1.2 / wpm * rate as f32;
                for (x, y) in crate::cw::keyed(&text, || 0.05 * noise(&mut seed)) {
                    let (x, y) = ((x * dit) as usize, (y * dit) as usize);
                    let edge = 0.004 * rate as f32;
                    for i in x..y.min(s.len()) {
                        let ramp = ((i - x).min(y - i) as f32 / edge).min(1.0);
                        let p = std::f64::consts::TAU * (off - 1000.0) * i as f64 / rate as f64;
                        s[i] += Complex32::from_polar(a * ramp, (p % std::f64::consts::TAU) as f32);
                    }
                }
            }
            let mut k = RttySkimmer::new(rate as u32, false, false);
            k.tuned(7_024e3);
            let mut seen = 0;
            for c in s.chunks(rate) {
                k.push(c.to_vec(), 7_025e3);
                seen += k.unnamed().len();
            }
            println!("{all:?} {snr} dB: {seen}");
            assert_eq!(seen, 0, "{all:?} {snr} dB: {:?}", k.unnamed());
        }
    }

    /// Texts without a callsign are shown too: a weather report that never
    /// pauses, a part of a QSO, and beside them a station with a callsign.
    #[test]
    fn shows_texts_without_a_callsign() {
        let report = "WEATHER REPORT NORTH SEA SOUTHWEST 6 TO 7, GUSTS 8, SEA 3 METER, \
                      GERMAN BIGHT WEST 5, LATER 6, SHOWERS, GOOD ";
        let all = [
            Sender {
                setup: setup(50.0, 450.0, false),
                ..sender(&report.repeat(6), 10_101_000.0, 20.0)
            },
            sender("UR 599 599 NAME PETER HW ", 10_140_000.0, 10.0),
            sender("CQ CQ DE DL1ABC DL1ABC K ", 10_143_000.0, 10.0),
        ];
        let k = listen(96_000, 10_120_000.0, 40, &all);
        let found = k.unnamed();
        for x in &found {
            println!("{:.0} {:?} {} dB {}", x.hz, x.rtty, x.snr, x.text);
        }
        assert_eq!(found.len(), 2);
        assert!((found[0].hz - all[0].hz).abs() < 30.0);
        assert_eq!(found[0].rtty.unwrap().baud, 50.0);
        assert!(found[1].text.contains("NAME PETER HW"));
        assert_eq!(k.stations().len(), 1);
    }

    fn hear(place: Place, sound: &[f32]) -> RttySkimmer {
        let mut k = RttySkimmer::sound(24_000, true);
        for c in sound.chunks(600) {
            k.push_sound(&mut c.iter().copied(), place);
        }
        for t in &k.all[0].tracks {
            println!(
                "{:.0} {:?} {} dB {}",
                t.hz,
                t.swapped,
                t.db(&k.all[0].band),
                t.talk.text
            );
        }
        k
    }

    const LSB: Place = Place {
        dial: 14_085_000.0,
        pitch: None,
        lower: true,
    };

    #[test]
    fn reads_the_sound_of_a_radio() {
        // In LSB the mark is the lower tone.
        let heard = |text: &str, mark: f64, snr: f32| Sender {
            setup: setup(45.45, 170.0, true),
            ..sender(text, mark, snr)
        };
        let all = [
            heard("CQ TEST DL1ABC DL1ABC CQ ", 2125.0, 20.0),
            heard("CQ CQ DE K1XYZ K1XYZ K1XYZ K ", 1200.0, 8.0),
            heard("CQ TEST G4XYZ G4XYZ CQ ", 2500.0, 25.0),
        ];
        let through = |low, high, seconds, all: &[Sender]| {
            crate::skimmer::filtered(low, high, 24_000, band(24_000, 0.0, seconds, all))
        };
        let k = hear(LSB, &through(200.0, 3200.0, 40, &all));
        let found: Vec<(String, i64)> = k
            .stations()
            .iter()
            .map(|s| (s.call.clone(), (s.hz / 20.0).round() as i64 * 20))
            .collect();
        let right = [
            ("G4XYZ".to_string(), 14_082_500),
            ("DL1ABC".to_string(), 14_082_880),
            ("K1XYZ".to_string(), 14_083_800),
        ];
        assert_eq!(found, right);
        assert!(k.reading().unwrap().text.contains("CQ TEST DL1ABC"));
        // A narrow filter, a weak station, and a text without a callsign.
        let one = [heard("UR 599 599 NAME PETER HW ", 2135.0, 7.0)];
        let mut k = hear(LSB, &through(1950.0, 2470.0, 30, &one));
        assert!(k.reading().unwrap().text.contains("NAME PETER HW"));
        assert!(k.stations().is_empty());
        // Tuned away: that text belongs to nobody any more.
        k.push_sound(
            &mut std::iter::repeat_n(0.0, 600),
            Place { dial: 1.0, ..LSB },
        );
        assert_eq!(k.reading().unwrap().text, "");
        // Noise alone.
        for (low, high) in [(1950.0, 2470.0), (200.0, 3200.0)] {
            let k = hear(LSB, &through(low, high, 60, &[]));
            assert!(k.stations().is_empty());
            let text = &k.reading().unwrap().text;
            assert!(text.len() < 12, "{text}");
        }
    }

    /// What ShackHub sends can be read, and stands on the frequency that the
    /// station was tuned to.
    #[test]
    fn reads_what_is_sent() {
        let text = "K1XYZ DE DL1ABC DL1ABC UR 599 001 001, 73 DE DL1ABC DL1ABC K";
        let mut sound = vec![0.0; 72_000];
        sound.extend(
            rtty::sound(text, &Setup::default(), 24_000)
                .iter()
                .map(|s| s * 0.3),
        );
        // Again after a long pause, and a short text after another one.
        for (pause, text) in [(9, text), (12, "DE K1XYZ 599 123 123 K")] {
            sound.resize(sound.len() + 24_000 * pause, 0.0);
            sound.extend(
                rtty::sound(text, &Setup::default(), 24_000)
                    .iter()
                    .map(|s| s * 0.3),
            );
        }
        sound.resize(sound.len() + 72_000, 0.0);
        let mut seed = 5;
        sound
            .iter_mut()
            .for_each(|s| *s += noise(&mut seed) * 0.001);
        let k = hear(LSB, &sound);
        let got = &k.reading().unwrap().text;
        assert_eq!(got.matches(text).count(), 2, "{got}");
        assert!(got.contains("DE K1XYZ 599 123 123 K"), "{got}");
        assert!((k.stations()[0].hz - 14_082_875.0).abs() < 12.0);
    }

    /// Whenever a transmission ends, its last character is read, too.
    #[test]
    fn reads_the_last_character() {
        let mut lost = Vec::new();
        for i in 0..16 {
            let mut seed = 5 + i as u64;
            let mut sound = vec![0.0; 36_000 + i * 1_500];
            sound.extend(
                rtty::sound("CQ DE K1XYZ K1XYZ K", &Setup::default(), 24_000)
                    .iter()
                    .map(|s| s * 0.05),
            );
            sound.extend(vec![0.0; 4 * 24_000]);
            sound
                .iter_mut()
                .for_each(|s| *s += noise(&mut seed) * 0.025);
            let k = hear(LSB, &sound);
            let got = k.reading().unwrap().text.trim().to_string();
            if !got.contains("CQ DE K1XYZ K1XYZ K") {
                lost.push(got);
            }
        }
        assert!(lost.is_empty(), "{lost:#?}");
    }

    fn setup(baud: f64, shift: f64, reverse: bool) -> Setup {
        Setup {
            baud,
            shift,
            reverse,
            ..Setup::default()
        }
    }

    #[test]
    fn notices_how_a_station_sends() {
        let kinds = [
            (75.0, 170.0, false),
            (50.0, 170.0, true),
            (45.45, 850.0, false),
            (45.45, 170.0, false),
            (50.0, 425.0, false),
            (75.0, 850.0, true),
            (45.45, 425.0, true),
        ];
        let calls = [
            "DL1ABC", "K1XYZ", "G4XYZ", "PA3AAA", "OK9WZ", "UA8IR", "W2FMW",
        ];
        let all: Vec<Sender> = (0..kinds.len())
            .map(|i| {
                let (baud, shift, reverse) = kinds[i];
                let text = format!("CQ CQ DE {0} {0} {0} K ", calls[i]);
                let hz = 14_081_000.0 + 2_100.0 * i as f64;
                Sender {
                    setup: setup(baud, shift, reverse),
                    ..sender(&text, hz, 15.0)
                }
            })
            .collect();
        let k = listen(96_000, 14_090_000.0, 45, &all);
        let found = k.stations();
        for x in &found {
            println!("{} {:.0} {:?}", x.call, x.hz, x.rtty);
        }
        assert_eq!(found.len(), all.len());
        for (x, (y, call)) in found.iter().zip(all.iter().zip(calls)) {
            assert_eq!((x.call.as_str(), x.rtty), (call, Some(y.setup)));
            assert!((x.hz - y.hz).abs() < 15.0, "{x:?}");
        }
        assert!(k.signals() >= all.len());
        // Without the others, shift and speed are not told apart.
        let k = listen_for(false, 96_000, 14_090_000.0, 45, &all);
        let usual = |x: &Station| x.rtty.is_some_and(|s| (s.baud, s.shift) == (45.45, 170.0));
        assert!(k.stations().iter().any(|x| x.call == "PA3AAA"));
        assert!(k.stations().iter().all(usual));
    }

    /// The tuned station is read as it was set, whatever that is.
    #[test]
    fn reads_along_with_every_setup() {
        let text = "K1XYZ DE DL1ABC UR 599 001 K";
        for (i, baud) in rtty::SPEEDS.into_iter().enumerate() {
            for shift in rtty::SHIFTS {
                let how = Setup {
                    tone: rtty::TONES[i % 2],
                    ..setup(baud, shift, i == 1)
                };
                let mut sound = vec![0.0; 36_000];
                sound.extend(rtty::sound(text, &how, 24_000).iter().map(|s| s * 0.05));
                sound.resize(sound.len() + 60_000, 0.0);
                let mut seed = 5;
                sound.iter_mut().for_each(|s| *s += noise(&mut seed) * 0.02);
                let mut k = RttySkimmer::sound(24_000, true);
                k.set_up(how);
                for c in sound.chunks(600) {
                    k.push_sound(&mut c.iter().copied(), LSB);
                }
                let got = k.reading().unwrap();
                assert!(got.text.contains(text), "{how:?}: {}", got.text);
                assert_eq!(got.reverse, Some(how.reverse));
            }
        }
    }

    #[test]
    fn only_what_is_possible_can_be_set() {
        let mut s = Setup::default();
        assert!(s.set("baud", &Value::Number(75.0)).is_ok());
        assert!(s.set("reverse", &Value::Bool(true)).is_ok());
        let why = s.set("shift", &Value::Number(300.0)).unwrap_err();
        assert_eq!(why, "one of these is possible: 170, 200, 425, 450, 850");
        assert_eq!(s, setup(75.0, 170.0, true));
        assert_eq!(rtty::setting("radio.a.rtty.baud"), Some("baud"));
        assert_eq!(rtty::setting("radio.a.rtty.send"), None);
    }
}
