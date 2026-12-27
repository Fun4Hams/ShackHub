// SPDX-License-Identifier: GPL-3.0-or-later
//! Finds the CW stations in a radio's signal stream (TCI IQ) and who they
//! are. `cw.rs` reads the code of each one.

use crate::cw::{self, FRAMES};
use crate::skimmer::{Band, Cut, Heard, Skimmer, Station, Talk};
use rustfft::num_complex::Complex32;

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
    talk: Talk,
    snr: f32,
}

pub struct CwSkimmer {
    band: Band,
    tracks: Vec<Track>,
    heard: Heard,
}

impl CwSkimmer {
    /// `mirror`: the radio sends the frequencies the wrong way round.
    pub fn new(rate: u32, mirror: bool) -> Self {
        let cut = Cut {
            frames: FRAMES,
            window: 6,
            shape: |x| 0.42 - 0.5 * x.cos() + 0.08 * (2.0 * x).cos(),
            slice: SLICE,
            keep: 3.0,
            parts: PARTS,
        };
        CwSkimmer {
            band: Band::new(cut, rate, mirror),
            tracks: Vec::new(),
            heard: Heard::default(),
        }
    }

    fn second(&mut self, second: u64) {
        if self.listens() && self.band.full() {
            self.find();
        }
        let now = self.band.now();
        for (i, t) in self.tracks.iter_mut().enumerate() {
            // Not all in the same second.
            if (second + i as u64).is_multiple_of(2) && t.read() {
                for (call, cq) in t.talk.senders() {
                    let s = Station {
                        call: call.clone(),
                        hz: t.hz,
                        wpm: t.dit.map(|d| cw::wpm(d).round() as u32),
                        snr: (10.0 * (t.snr * NOISE_WIDTH / 500.0).max(1e-3).log10()).round()
                            as i32,
                        cq,
                        age: 0,
                        text: t.talk.text.clone(),
                    };
                    self.heard.add(s, now);
                }
            }
        }
        self.heard.forget(now);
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
                    t.hz = self.band.exact(&mean, p);
                }
                None => t.gone += 1,
            }
        }
        self.tracks.retain(|t| t.gone < 20);
        peaks.sort_by(|a, b| (mean[*b] / noise[*b]).total_cmp(&(mean[*a] / noise[*a])));
        for p in peaks {
            if self.tracks.len() >= TRACKS {
                break;
            }
            self.tracks.push(Track {
                slice: p,
                hz: self.band.exact(&mean, p),
                power: self.band.rows.iter().map(|r| r[p] / noise[p]).collect(),
                gone: 0,
                dit: None,
                talk: Talk::default(),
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
        if self.band.feed(samples, center) {
            self.tracks.clear();
        }
        let mut news = false;
        while self.band.next() {
            if let Some(row) = self.band.rows.back() {
                for t in &mut self.tracks {
                    t.power.push(row[t.slice] / self.band.noise[t.slice]);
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
        !self.band.slices.is_empty()
    }

    fn signals(&self) -> usize {
        self.tracks.len()
    }

    fn stations(&self) -> Vec<Station> {
        self.heard.list(self.band.now())
    }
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
                self.talk.space();
            }
            return false;
        };
        let mut loud = self.power.clone();
        let k = loud.len() * 4 / 5;
        self.snr = *loud.select_nth_unstable_by(k, f32::total_cmp).1;
        for c in &d.chars[..done] {
            self.talk.text.push(if c.sure < SURE { '*' } else { c.c });
            if c.space {
                self.talk.space();
            }
        }
        self.power.drain(..d.chars[last].end + d.dit as usize);
        self.talk.shorten();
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

    #[test]
    fn noise_alone_is_nobody() {
        let s = band(48_000, 7_020_000.0, 60, &[]);
        let mut k = CwSkimmer::new(48_000, false);
        k.push(s, 7_020_000.0);
        assert!(k.stations().is_empty(), "{:?}", k.stations());
        println!("{} signals", k.signals());
    }
}
