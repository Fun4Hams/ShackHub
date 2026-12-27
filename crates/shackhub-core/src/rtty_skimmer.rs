// SPDX-License-Identifier: GPL-3.0-or-later
//! Finds the RTTY stations in a radio's signal stream (TCI IQ) and who they
//! are. `rtty.rs` reads the characters of each one.

use crate::rtty::{self, Reader, BAUD, FRAMES, MARK, SHIFT};
use crate::skimmer::{end, Band, Cut, Heard, Place, Reading, Skimmer, Station, Talk};
use rustfft::num_complex::Complex32;

/// So many slices are between the two tones.
const APART: usize = 12;
/// The window is one and a half bits long, and lets this much noise through.
const WINDOW: usize = 9;
const NOISE_WIDTH: f32 = 1.5 * FRAMES / WINDOW as f32;
/// Most stations read at once.
const TRACKS: usize = 120;
/// Average strength of both tones above the noise that is worth a try.
const WORTH: f32 = 0.6;
/// Characters less sure than this are not taken.
const SURE: f32 = 1.0;
/// Seconds of a new signal that are read at once.
const NEW_S: f32 = 2.8;
/// So much text is kept of a station in a list, and in receive sound.
const SHOWN: usize = 80;
const ALONG: usize = 400;
/// A tuned station is at most so far off, in Hz.
const NEAR: f64 = 70.0;

/// Where RTTY is sent, in kHz, in contests too, all IARU regions together.
const PARTS: &[(f64, f64)] = &[
    (1800.0, 1845.0),
    (3520.0, 3630.0),
    (7025.0, 7130.0),
    (10130.0, 10150.0),
    (14065.0, 14150.0),
    (18095.0, 18112.0),
    (21065.0, 21150.0),
    (24910.0, 24932.0),
    (28060.0, 28190.0),
    (50200.0, 50330.0),
    (70200.0, 70300.0),
    (144050.0, 144180.0),
    (432050.0, 432180.0),
];

/// One signal.
struct Track {
    /// The slice of the lower tone.
    slice: usize,
    /// The frequency of the lower tone.
    hz: f64,
    /// Both tones, the lower first, not read yet, in multiples of the noise.
    power: [Vec<f32>; 2],
    /// Seconds without it.
    gone: u32,
    /// Whether the tones are the wrong way round, once known.
    swapped: Option<bool>,
    /// Times in a row that nothing could be read.
    bad: u32,
    reader: Reader,
    talk: Talk,
    snr: f32,
}

pub struct RttySkimmer {
    band: Band,
    tracks: Vec<Track>,
    heard: Heard,
    /// Only for receive sound.
    place: Option<Place>,
    reading: Reading,
}

impl RttySkimmer {
    /// `mirror`: the radio sends the frequencies the wrong way round.
    pub fn new(rate: u32, mirror: bool) -> Self {
        Self::of(Band::new(Self::cut(), rate, mirror))
    }

    /// For the receive sound of a radio, see `push_sound`.
    pub fn sound(rate: u32) -> Self {
        Self::of(Band::audio(Self::cut(), rate))
    }

    fn cut() -> Cut {
        Cut {
            frames: FRAMES,
            window: WINDOW,
            shape: |x| 0.5 - 0.5 * x.cos(),
            slice: SHIFT / APART as f64,
            keep: 2.5,
            quiet: (8, 0.25),
            skirt: 1e-4,
            parts: PARTS,
        }
    }

    fn of(band: Band) -> Self {
        RttySkimmer {
            band,
            tracks: Vec::new(),
            heard: Heard::default(),
            place: None,
            reading: Reading::default(),
        }
    }

    /// The strongest signal close to the usual tones.
    fn read_along(&mut self) {
        let near = |t: &&Track| {
            t.swapped.is_some() && (t.hz - MARK).abs() < NEAR && !t.talk.text.trim().is_empty()
        };
        let best = self.tracks.iter().filter(near);
        if let Some(t) = best.max_by(|a, b| a.snr.total_cmp(&b.snr)) {
            self.reading = Reading {
                text: t.talk.text.clone(),
                wpm: None,
                snr: t.db(),
            };
        }
    }

    fn second(&mut self, second: u64) {
        if self.listens() && self.band.full() {
            self.find();
        }
        let now = self.band.now();
        // Receive sound has few signals: each is read every second.
        let (place, along) = (self.place, self.place.is_some());
        for (i, t) in self.tracks.iter_mut().enumerate() {
            // Not all in the same second.
            if !(along || (second + i as u64).is_multiple_of(2)) || !t.read() {
                continue;
            }
            t.talk.shorten(if along { ALONG } else { SHOWN });
            let hz = place.map_or(t.mark(), |p| p.hz(t.mark()));
            let snr = t.db();
            for (call, cq) in t.talk.senders() {
                // A strong station can be read a little beside it too.
                let beside = self.heard.get(call).is_some_and(|(s, at)| {
                    now - at < 10.0 && s.snr > snr + 3 && (20.0..500.0).contains(&(s.hz - hz).abs())
                });
                if !beside {
                    let s = Station {
                        call: call.clone(),
                        hz,
                        wpm: None,
                        snr,
                        cq,
                        age: 0,
                        text: end(&t.talk.text, SHOWN).to_string(),
                    };
                    self.heard.add(s, now);
                }
            }
        }
        if along {
            self.read_along();
        }
        self.heard.forget(now);
    }

    /// Look for signals, and let go of those that ended.
    fn find(&mut self) {
        let mean = self.band.measure();
        let noise = &self.band.noise;
        let above: Vec<f32> = mean
            .iter()
            .zip(noise)
            .map(|(m, n)| (m / n - 1.0).max(0.0))
            .collect();
        // Both tones have to be there.
        let pair: Vec<f32> = above
            .iter()
            .zip(above.iter().skip(APART))
            .map(|(a, b)| (a * b).sqrt())
            .collect();
        let n = pair.len();
        let around = |i: usize, r: usize| i.saturating_sub(r)..(i + r + 1).min(n);
        // Not a station: right beside a much stronger one, or one of its tones
        // together with something weak.
        let ghost = |i: usize| {
            let Some(own) = pair.get(i) else { return true };
            let (a, b) = (above[i], above[i + APART]);
            let one = a.max(b) > 12.0 * a.min(b);
            let r = if one { APART + 3 } else { APART - 3 };
            around(i, r).any(|k| pair[k] > own * 6.0)
        };
        let peak = |i: usize| {
            pair[i] > WORTH && around(i, 3).all(|k| pair[k] < pair[i] || k == i) && !ghost(i)
        };
        let mut peaks: Vec<usize> = (0..n).filter(|i| peak(*i)).collect();
        for t in &mut self.tracks {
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
        }
        self.tracks
            .retain(|t| t.gone < 20 && (t.gone == 0 || !ghost(t.slice)));
        peaks.sort_by(|a, b| pair[*b].total_cmp(&pair[*a]));
        for p in peaks {
            if self.tracks.len() >= TRACKS {
                break;
            }
            let of = |i: usize| self.band.rows.iter().map(|r| r[i] / noise[i]).collect();
            let hz = self.band.exact(&pair, p);
            let mut talk = Talk::default();
            // On the tuned frequency it goes on after what was read there.
            if self.place.is_some() && (hz - MARK).abs() < NEAR {
                talk.text = self.reading.text.clone();
                talk.space();
            }
            self.tracks.push(Track {
                slice: p,
                hz,
                power: [of(p), of(p + APART)],
                gone: 0,
                swapped: None,
                bad: 0,
                reader: Reader::default(),
                talk,
                snr: 0.0,
            });
        }
    }
}

impl Skimmer for RttySkimmer {
    fn rate(&self) -> u32 {
        self.band.rate
    }

    fn push(&mut self, samples: Vec<Complex32>, center: f64) -> bool {
        if self.band.feed(samples, center) {
            self.tracks.clear();
        }
        let mut news = false;
        while self.band.next() {
            if let Some(row) = self.band.rows.back() {
                for t in &mut self.tracks {
                    for (i, power) in [t.slice, t.slice + APART].into_iter().zip(&mut t.power) {
                        power.push(row[i] / self.band.noise[i]);
                    }
                }
            }
            if let Some(second) = self.band.second() {
                self.second(second);
                news = true;
            }
        }
        news
    }

    fn listens(&self) -> bool {
        self.band.slices.len() > APART
    }

    fn signals(&self) -> usize {
        self.tracks.iter().filter(|t| t.swapped.is_some()).count()
    }

    fn stations(&self) -> Vec<Station> {
        self.heard.list(self.band.now())
    }

    fn push_sound(&mut self, samples: &mut dyn Iterator<Item = f32>, place: Place) -> bool {
        if self.place != Some(place) {
            self.place = Some(place);
            self.reading = Reading::default();
            self.band.retune();
        }
        self.push(samples.map(|s| Complex32::new(s, 0.0)).collect(), 0.0)
    }

    fn reading(&self) -> Option<&Reading> {
        self.place.map(|_| &self.reading)
    }
}

impl Track {
    /// Above the noise in 500 Hz.
    fn db(&self) -> i32 {
        (10.0 * (self.snr * NOISE_WIDTH / 500.0).max(1e-3).log10()).round() as i32
    }

    /// The frequency of the tone that is on between characters, which is what
    /// RTTY frequencies are about.
    fn mark(&self) -> f64 {
        self.hz
            + if self.swapped == Some(true) {
                0.0
            } else {
                SHIFT
            }
    }

    /// Read on. True if there is something new.
    fn read(&mut self) -> bool {
        let [low, high] = &self.power;
        let n = low.len();
        // To know whether it is RTTY at all takes a few characters more.
        let enough = if self.swapped.is_some() { 1.5 } else { NEW_S };
        if n < (enough * FRAMES) as usize {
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
        let long = (7.5 * FRAMES / BAUD) as usize;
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
            if good >= 6 {
                let mut both: Vec<f32> = low.iter().zip(high).map(|(a, b)| a.max(*b)).collect();
                let k = both.len() * 3 / 4;
                self.snr = *both.select_nth_unstable_by(k, f32::total_cmp).1;
            }
            let mut last = 0;
            for c in if ended { &codes[..sent] } else { codes } {
                // It was away for a moment.
                if c.start > last + 3 * long {
                    self.talk.pause();
                    self.reader = Reader::default();
                }
                last = c.start;
                if c.sure < SURE {
                    self.talk.text.push('*');
                    continue;
                }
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
        }
        let mut cut = codes.last().map_or(limit - long, |c| c.start + long - 2);
        if !ok && self.swapped.is_none() {
            // It may just have begun.
            cut = n.saturating_sub((NEW_S * 0.7 * FRAMES) as usize);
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
    use crate::skimmer::noise;

    struct Sender {
        text: String,
        /// Of the mark.
        hz: f64,
        /// In 500 Hz.
        snr: f32,
        swapped: bool,
    }

    fn sender(text: &str, hz: f64, snr: f32) -> Sender {
        Sender {
            text: text.into(),
            hz,
            snr,
            swapped: false,
        }
    }

    /// A band with stations that repeat their text, around `center`.
    fn band(rate: u32, center: f64, seconds: usize, all: &[Sender]) -> Vec<Complex32> {
        let n = rate as usize * seconds;
        let mut seed = 77;
        let mut out: Vec<Complex32> = (0..n)
            .map(|_| Complex32::new(noise(&mut seed), noise(&mut seed)) * 0.001)
            .collect();
        for (k, s) in all.iter().enumerate() {
            let bits = rtty::keyed(&s.text);
            let half = rate as f64 / BAUD as f64 / 2.0;
            // Noise has 2e-6 over the whole rate.
            let a = (2e-6 * 500.0 / rate as f32 * 10f32.powf(s.snr / 10.0)).sqrt();
            let shift = if s.swapped { SHIFT } else { -SHIFT };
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
        let s = band(rate, center, seconds, all);
        let mut k = RttySkimmer::new(rate, false);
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
        all[1].swapped = true;
        let k = listen(96_000, 14_090_000.0, 40, &all);
        for t in &k.tracks {
            println!("{:.0} {:?} {}", t.hz, t.swapped, t.talk.text);
        }
        let found = k.stations();
        let calls: Vec<&str> = found.iter().map(|x| x.call.as_str()).collect();
        assert_eq!(calls, ["DL1ABC", "K1XYZ", "EA8/DL5AA"]);
        for (x, y) in found.iter().zip([&all[0], &all[1], &all[3]]) {
            assert!((x.hz - y.hz).abs() < 8.0, "{x:?}");
            assert!((x.snr as f32 - y.snr).abs() < 5.0, "{x:?}");
        }
        assert!(found[0].cq && found[1].cq && !found[2].cq);
        assert!(k.tracks.iter().any(|t| t.talk.text.contains("599 001 001")));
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
                let t = k.tracks.iter().find(|t| (t.mark() - a.hz).abs() < 50.0);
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
    }

    #[test]
    fn noise_alone_is_nobody() {
        let k = listen(48_000, 14_085_000.0, 60, &[]);
        println!("{} of {} signals", k.signals(), k.tracks.len());
        assert!(k.stations().is_empty(), "{:?}", k.stations());
        assert!(k.signals() <= 2);
    }

    fn hear(place: Place, sound: &[f32]) -> RttySkimmer {
        let mut k = RttySkimmer::sound(24_000);
        for c in sound.chunks(600) {
            k.push_sound(&mut c.iter().copied(), place);
        }
        for t in &k.tracks {
            println!("{:.0} {:?} {} dB {}", t.hz, t.swapped, t.db(), t.talk.text);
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
            swapped: true,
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
        sound.extend(rtty::sound(text, 24_000).iter().map(|s| s * 0.3));
        // Again after a long pause, and a short text after another one.
        for (pause, text) in [(9, text), (12, "DE K1XYZ 599 123 123 K")] {
            sound.resize(sound.len() + 24_000 * pause, 0.0);
            sound.extend(rtty::sound(text, 24_000).iter().map(|s| s * 0.3));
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
                rtty::sound("CQ DE K1XYZ K1XYZ K", 24_000)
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
}
