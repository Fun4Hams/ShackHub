// SPDX-License-Identifier: GPL-3.0-or-later
//! Finds the CW stations in a radio's signal stream (TCI IQ) and who they
//! are. `cw.rs` reads the code of each one.

use crate::cw::{self, FRAMES};
use crate::ft8::plausible;
use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

/// Width of a slice of the band, in Hz.
const SLICE: f64 = 31.25;
/// Slices overlap: the window lets this much noise through, in Hz.
const NOISE_WIDTH: f32 = 54.0;
/// Rows that are kept to notice new stations: 3 s.
const ROWS: usize = (FRAMES * 3.0) as usize;
/// Most stations read at once.
const TRACKS: usize = 150;
/// Average strength, in multiples of the noise, that is worth a try.
const WORTH: f32 = 3.2;
/// Characters less sure than this are not taken.
const SURE: f32 = 1.0;
/// A station is forgotten after this many seconds.
const FORGET_S: f64 = 180.0;

/// Where CW is sent, in kHz, all IARU regions together.
const PARTS: &[(f64, f64)] = &[
    (1800.0, 1840.0),
    (3500.0, 3570.0),
    (5351.5, 5354.0),
    (7000.0, 7040.0),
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

/// A station that was heard.
#[derive(Debug, Clone, Serialize)]
pub struct Station {
    pub call: String,
    pub hz: f64,
    pub wpm: u32,
    /// dB above the noise in 500 Hz.
    pub snr: i32,
    /// It called CQ, or for a contest.
    pub cq: bool,
    /// Seconds since it was last heard.
    pub age: u32,
    /// What it sent last.
    pub text: String,
}

/// One signal.
struct Track {
    slice: usize,
    /// Average strength around the peak, for the exact frequency.
    hz: f64,
    /// Not read yet, in multiples of the noise.
    power: Vec<f32>,
    /// Seconds without it.
    gone: u32,
    /// Frames of a dit, once known.
    dit: Option<f32>,
    text: String,
    /// The last words, the newest last.
    words: VecDeque<String>,
    calls: HashMap<String, Call>,
    snr: f32,
}

#[derive(Default)]
struct Call {
    points: u32,
    /// It came after DE, CQ and the like: this one is sending.
    sends: bool,
    cq: bool,
}

pub struct Skimmer {
    rate: u32,
    mirror: bool,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    hop: usize,
    samples: Vec<Complex32>,
    work: Vec<Complex32>,
    center: f64,
    /// Frequency and line of the FFT of each slice.
    slices: Vec<(f64, usize)>,
    rows: VecDeque<Vec<f32>>,
    /// Of each slice, over some time.
    noise: Vec<f32>,
    tracks: Vec<Track>,
    frame: u64,
    stations: HashMap<String, (Station, f64)>,
}

impl Skimmer {
    /// `mirror`: the radio sends the frequencies the wrong way round.
    pub fn new(rate: u32, mirror: bool) -> Self {
        let hop = (rate as f32 / FRAMES).round().max(1.0) as usize;
        let n = hop * 6;
        let window: Vec<f32> = (0..n)
            .map(|i| {
                let x = std::f32::consts::TAU * i as f32 / n as f32;
                0.42 - 0.5 * x.cos() + 0.08 * (2.0 * x).cos()
            })
            .collect();
        Skimmer {
            rate,
            mirror,
            fft: FftPlanner::new().plan_fft_forward(n),
            window,
            hop,
            samples: Vec::new(),
            work: Vec::new(),
            center: f64::NAN,
            slices: Vec::new(),
            rows: VecDeque::new(),
            noise: Vec::new(),
            tracks: Vec::new(),
            frame: 0,
            stations: HashMap::new(),
        }
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Whether there is a part of a band for CW in what the radio sends.
    pub fn listens(&self) -> bool {
        !self.slices.is_empty()
    }

    /// How many signals are read now.
    pub fn signals(&self) -> usize {
        self.tracks.len()
    }

    /// True about once a second: there may be news.
    pub fn push(&mut self, samples: impl Iterator<Item = Complex32>, center: f64) -> bool {
        if center != self.center {
            self.tune(center);
        }
        self.samples.extend(samples);
        let n = self.window.len();
        let (mut at, mut news) = (0, false);
        while self.samples.len() - at >= n {
            if self.listens() {
                self.row(at);
            }
            at += self.hop;
            self.frame += 1;
            if self.frame.is_multiple_of(FRAMES as u64) {
                self.second();
                news = true;
            }
        }
        self.samples.drain(..at);
        news
    }

    fn tune(&mut self, center: f64) {
        self.center = center;
        self.samples.clear();
        self.rows.clear();
        self.tracks.clear();
        let n = self.window.len() as i64;
        let width = self.rate as f64 / n as f64;
        // The edges are weak and may be of the other side.
        let half = (n as f64 * 0.46) as i64;
        self.slices = (-half..=half)
            .map(|i| (center + i as f64 * width, if self.mirror { -i } else { i }))
            .filter(|(hz, _)| {
                PARTS
                    .iter()
                    .any(|(a, b)| (a * 1000.0..=b * 1000.0).contains(hz))
            })
            .map(|(hz, i)| (hz, i.rem_euclid(n) as usize))
            .collect();
        self.noise = vec![0.0; self.slices.len()];
    }

    fn row(&mut self, at: usize) {
        self.work.clear();
        let part = &self.samples[at..at + self.window.len()];
        self.work
            .extend(part.iter().zip(&self.window).map(|(s, w)| s * w));
        self.fft.process(&mut self.work);
        let mut row = if self.rows.len() >= ROWS {
            self.rows.pop_front().unwrap_or_default()
        } else {
            Vec::new()
        };
        row.clear();
        row.extend(self.slices.iter().map(|(_, i)| self.work[*i].norm_sqr()));
        for t in &mut self.tracks {
            t.power.push(row[t.slice] / self.noise[t.slice]);
        }
        self.rows.push_back(row);
    }

    fn now(&self) -> f64 {
        self.frame as f64 / FRAMES as f64
    }

    fn second(&mut self) {
        if self.listens() && self.rows.len() >= ROWS {
            self.find();
        }
        let (now, frame) = (self.now(), self.frame / FRAMES as u64);
        for (i, t) in self.tracks.iter_mut().enumerate() {
            // Not all in the same second.
            if (frame + i as u64).is_multiple_of(2) && t.read() {
                for (call, c) in &t.calls {
                    if !c.sends || c.points < 3 || t.words.iter().rev().take(4).all(|w| w != call) {
                        continue;
                    }
                    let s = Station {
                        call: call.clone(),
                        hz: t.hz,
                        wpm: t.dit.map_or(0, |d| cw::wpm(d).round() as u32),
                        snr: (10.0 * (t.snr * NOISE_WIDTH / 500.0).max(1e-3).log10()).round()
                            as i32,
                        cq: c.cq,
                        age: 0,
                        text: t.text.clone(),
                    };
                    self.stations.insert(call.clone(), (s, now));
                }
            }
        }
        self.stations.retain(|_, (_, at)| now - *at < FORGET_S);
    }

    /// Who was heard, by frequency.
    pub fn stations(&self) -> Vec<Station> {
        let now = self.now();
        let mut all: Vec<Station> = self
            .stations
            .values()
            .map(|(s, at)| Station {
                age: (now - at) as u32,
                ..s.clone()
            })
            .collect();
        all.sort_by(|a, b| a.hz.total_cmp(&b.hz));
        all
    }

    /// Look for signals, and let go of those that ended.
    fn find(&mut self) {
        let n = self.slices.len();
        let mut mean = vec![0.0f32; n];
        for row in &self.rows {
            for (m, p) in mean.iter_mut().zip(row) {
                *m += p;
            }
        }
        for m in &mut mean {
            *m = (*m / self.rows.len() as f32).max(f32::MIN_POSITIVE);
        }
        // The noise is what most slices around have, even on a busy band.
        let mut part = Vec::new();
        for from in (0..n).step_by(16) {
            let to = (from + 16).min(n);
            part.clear();
            part.extend_from_slice(&mean[from.saturating_sub(56)..(to + 56).min(n)]);
            let k = part.len() * 3 / 10;
            let floor = *part.select_nth_unstable_by(k, f32::total_cmp).1 * 1.05;
            for x in &mut self.noise[from..to] {
                *x = if *x == 0.0 {
                    floor
                } else {
                    *x * 0.8 + floor * 0.2
                };
            }
        }
        let around = |i: usize, r: usize| i.saturating_sub(r)..(i + r + 1).min(n);
        let peak = |i: usize| {
            mean[i] > WORTH * self.noise[i]
                && around(i, 2).all(|k| mean[k] < mean[i] || k == i)
                // Clicks of a strong station beside it.
                && around(i, 14).all(|k| mean[k] < mean[i] * 2000.0)
        };
        let mut peaks: Vec<usize> = (0..n).filter(|i| peak(*i)).collect();
        for t in &mut self.tracks {
            let own = peaks
                .iter()
                .position(|p| p.abs_diff(t.slice) <= 1)
                .map(|i| peaks.swap_remove(i));
            match own {
                Some(p) => {
                    t.gone = 0;
                    t.slice = p;
                    t.hz = exact(&mean, &self.slices, p);
                }
                None => t.gone += 1,
            }
        }
        self.tracks.retain(|t| t.gone < 20);
        peaks.sort_by(|a, b| (mean[*b] / self.noise[*b]).total_cmp(&(mean[*a] / self.noise[*a])));
        for p in peaks {
            if self.tracks.len() >= TRACKS {
                break;
            }
            self.tracks.push(Track {
                slice: p,
                hz: exact(&mean, &self.slices, p),
                power: self.rows.iter().map(|r| r[p] / self.noise[p]).collect(),
                gone: 0,
                dit: None,
                text: String::new(),
                words: VecDeque::new(),
                calls: HashMap::new(),
                snr: 0.0,
            });
        }
    }
}

/// The frequency of a peak between the slices.
fn exact(mean: &[f32], slices: &[(f64, usize)], i: usize) -> f64 {
    if i == 0 || i + 1 >= mean.len() {
        return slices[i].0;
    }
    let l = |k: usize| mean[k].ln() as f64;
    let (a, b, c) = (l(i - 1), l(i), l(i + 1));
    let off = 0.5 * (a - c) / (a - 2.0 * b + c);
    slices[i].0 + off.clamp(-0.5, 0.5) * SLICE
}

impl Track {
    /// Read on. True if there are new words.
    fn read(&mut self) -> bool {
        let late = (FRAMES * 1.2) as usize;
        if self.power.len() < 2 * late {
            return false;
        }
        let e = cw::evidence(&self.power, self.snr * 0.03);
        let mut d = match self.dit {
            Some(dit) => cw::decode(&e, &[dit * 0.93, dit, dit * 1.075]),
            None => cw::decode(&e, &cw::speeds()),
        };
        // Someone else, or the first guess was wrong.
        if self.dit.is_some() && d.fit < 1.5 {
            let new = cw::decode(&e, &cw::speeds());
            if new.fit > d.fit + 0.1 {
                d = new;
            }
        }
        let good = d
            .chars
            .iter()
            .filter(|c| c.sure >= SURE && c.c != '*')
            .count();
        if good >= 4 && good * 4 >= d.chars.len() * 3 {
            self.dit = Some(d.dit);
        }
        // What came last may still change.
        let limit = self.power.len() - late;
        let done = d
            .chars
            .iter()
            .take(d.chars.len().saturating_sub(1))
            .take_while(|c| c.end + (3.0 * d.dit) as usize <= limit)
            .count();
        let Some(last) = done.checked_sub(1) else {
            // Nothing for long, or something that is no code.
            if self.power.len() > (FRAMES * 9.0) as usize {
                self.power.drain(..self.power.len() - 2 * late);
                self.space();
            }
            return false;
        };
        let mut loud = self.power.clone();
        let k = loud.len() * 4 / 5;
        self.snr = *loud.select_nth_unstable_by(k, f32::total_cmp).1;
        let before = self.words.len() as u64 + self.text.len() as u64;
        for c in &d.chars[..done] {
            self.text.push(if c.sure < SURE { '*' } else { c.c });
            if c.space {
                self.space();
            }
        }
        self.power.drain(..d.chars[last].end + d.dit as usize);
        // Only the end is shown.
        if let Some((cut, _)) = self.text.char_indices().rev().nth(79) {
            self.text.drain(..cut);
        }
        before != 0 || done > 0
    }

    /// A word has ended.
    fn space(&mut self) {
        if self.text.is_empty() || self.text.ends_with(' ') {
            return;
        }
        let at = self.text.rfind(' ').map_or(0, |i| i + 1);
        let word = self.text.split_off(at);
        if is_noise(&word) {
            return;
        }
        let words = apart(&word).unwrap_or_else(|| vec![word]);
        for w in &words {
            self.text.push_str(w);
            self.text.push(' ');
        }
        self.words(words);
    }

    fn words(&mut self, words: Vec<String>) {
        for w in words {
            if plausible(&w) && w.len() <= 12 {
                let mut before = self.words.iter().rev().skip_while(|x| **x == w);
                let first = before.next().map_or("", |x| x);
                let second = before.next().map_or("", |x| x);
                // `CQ DX`, `CQ TEST`, `CQ UP`.
                let sends = BEFORE.contains(&first) || (second == "CQ" && first.len() <= 4);
                let cq = sends
                    && self
                        .words
                        .iter()
                        .rev()
                        .take(6)
                        .any(|x| matches!(x.as_str(), "CQ" | "TEST" | "QRZ"));
                let again = self.words.back() == Some(&w);
                let c = self.calls.entry(w.clone()).or_default();
                c.points += if sends { 2 } else { again as u32 };
                c.sends |= sends;
                c.cq |= cq;
                // One wrong character makes another callsign: the one heard
                // more often is right.
                let points = c.points;
                self.calls
                    .retain(|o, c| *o == w || c.points > points || !alike(o, &w));
                if self
                    .calls
                    .iter()
                    .any(|(o, c)| *o != w && c.points > points && alike(o, &w))
                {
                    self.calls.remove(&w);
                }
            }
            self.words.push_back(w);
            if self.words.len() > 12 {
                self.words.pop_front();
            }
        }
    }
}

/// Words before the callsign of the one who sends.
const BEFORE: [&str; 5] = ["DE", "CQ", "TEST", "QRZ", "TU"];

/// Single dits and the like, as noise in a pause makes them.
fn is_noise(word: &str) -> bool {
    let w = word.trim_matches('*');
    w.chars().all(|c| matches!(c, 'E' | '*')) || matches!(w, "T" | "I")
}

/// Words that were sent without a gap: `TESTDL1ABC`. None if there is
/// anything in it that is neither a usual word nor a callsign.
fn apart(word: &str) -> Option<Vec<String>> {
    if plausible(word) || BEFORE.contains(&word) {
        return Some(vec![word.to_string()]);
    }
    let first = BEFORE.iter().find_map(|b| {
        let mut rest = apart(word.strip_prefix(b)?)?;
        rest.insert(0, b.to_string());
        Some(rest)
    });
    first.or_else(|| {
        let call = word.strip_suffix("TEST").filter(|c| plausible(c))?;
        Some(vec![call.to_string(), "TEST".to_string()])
    })
}

/// Whether two callsigns differ by one character.
fn alike(a: &str, b: &str) -> bool {
    let (a, b) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    match b.len() - a.len() {
        0 => a[same..].get(1..) == b[same..].get(1..),
        1 => a[same..] == b[same + 1..],
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sender {
        text: String,
        hz: f64,
        wpm: f32,
        /// In 500 Hz.
        snr: f32,
        after: f32,
    }

    fn sender(text: &str, hz: f64, wpm: f32, snr: f32) -> Sender {
        Sender {
            text: text.into(),
            hz,
            wpm,
            snr,
            after: 0.7,
        }
    }

    fn noise(seed: &mut u64) -> f32 {
        let mut u = || {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            (*seed >> 11) as f32 / (1u64 << 53) as f32
        };
        let (a, b) = (u().max(1e-9), u());
        (-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos()
    }

    /// A band with stations that repeat their text, around `center`.
    fn band(rate: u32, center: f64, seconds: usize, all: &[Sender]) -> Vec<Complex32> {
        let n = rate as usize * seconds;
        let (mut seed, mut hand) = (77, 99);
        let mut out: Vec<Complex32> = (0..n)
            .map(|_| Complex32::new(noise(&mut seed), noise(&mut seed)) * 0.001)
            .collect();
        for s in all {
            let keys = cw::keyed(&s.text, || 0.06 * noise(&mut hand));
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
        let mut k = Skimmer::new(rate, false);
        let began = std::time::Instant::now();
        for c in s.chunks(1024) {
            k.push(c.iter().copied(), center);
        }
        let took = began.elapsed().as_secs_f32();
        for x in k.stations() {
            println!("{x:?}");
        }
        for t in &k.tracks {
            println!("{:.0} {} {:?}", t.hz, t.text, t.dit);
        }
        println!("{took:.2} s for 40 s");
        let found: Vec<_> = k.stations();
        let calls: Vec<&str> = found.iter().map(|x| x.call.as_str()).collect();
        assert_eq!(calls, ["DL1ABC", "K1XYZ", "G4XYZ/P", "EA8/DL5AA"]);
        for (x, y) in found.iter().zip(&all) {
            assert!((x.hz - y.hz).abs() < 10.0, "{x:?}");
            assert!((x.wpm as f32 - y.wpm).abs() < 4.0, "{x:?}");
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
        let mut k = Skimmer::new(rate, false);
        let began = std::time::Instant::now();
        for c in s.chunks(2048) {
            k.push(c.iter().copied(), center);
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
                    t.map(|t| &t.text)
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

    #[test]
    fn noise_alone_is_nobody() {
        let s = band(48_000, 7_020_000.0, 60, &[]);
        let mut k = Skimmer::new(48_000, false);
        k.push(s.into_iter(), 7_020_000.0);
        assert!(k.stations().is_empty(), "{:?}", k.stations());
        println!("{} signals", k.signals());
    }

    #[test]
    fn joined_words_and_noise() {
        let apart = |w: &str| apart(w).map(|w| w.join(" "));
        for (joined, right) in [
            ("TESTR4BD", "TEST R4BD"),
            ("CQR7TD", "CQ R7TD"),
            ("TUR6CC", "TU R6CC"),
            ("R8WXTEST", "R8WX TEST"),
            ("CQDEDL1ABC", "CQ DE DL1ABC"),
            ("CQCQ", "CQ CQ"),
            ("CQ7ABC", "CQ7ABC"),
            ("TEST", "TEST"),
        ] {
            assert_eq!(apart(joined).as_deref(), Some(right));
        }
        for w in ["TUESDAY", "DEAR", "54N41O", "TESTRB CC", ""] {
            assert_eq!(apart(w), None);
        }
        for w in ["E", "*", "EE", "*****T*", "E*", "I"] {
            assert!(is_noise(w), "{w}");
        }
        for w in ["TU", "ES", "5NN", "R", "K", "*R8WX"] {
            assert!(!is_noise(w), "{w}");
        }
    }

    #[test]
    fn callsigns_that_differ_by_one_character() {
        assert!(alike("DL1ABC", "DL1ABD"));
        assert!(alike("DL1ABC", "DL1AB"));
        assert!(alike("DL1ABC", "L1ABC"));
        assert!(!alike("DL1ABC", "DL1ACB"));
        assert!(!alike("DL1ABC", "K1ABC"));
    }
}
