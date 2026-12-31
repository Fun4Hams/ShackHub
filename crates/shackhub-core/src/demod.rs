// SPDX-License-Identifier: GPL-3.0-or-later
//! Makes sound from the signal of a receiver that has no sound of its own,
//! such as an RTL-SDR stick: SSB, CW, AM and FM.

use crate::audio::Packer;
use crate::noise::{Reduction, Squelch};
use crate::piece::{Cutter, RATE as PIECE};
use rustfft::num_complex::{Complex32, Complex64};
use std::collections::VecDeque;
use std::f64::consts::TAU;

/// All but broadcast FM is done at this rate.
const RATE: u32 = 24_000;
/// The tone of a CW station that is tuned to.
const PITCH: f64 = 700.0;
/// Of the filter. Its edges are about 240 Hz wide.
const TAPS: usize = 401;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Upper,
    Lower,
    Cw,
    Am,
    Fm,
    /// Broadcast stations.
    WideFm,
}

/// How to listen: the kind, and the filter in Hz beside the frequency.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Listen {
    pub kind: Kind,
    pub low: f64,
    pub high: f64,
    /// For programs: always the same loudness would harm weak stations beside
    /// strong ones, so it is changed only slowly.
    pub steady: bool,
    /// Less noise. Not for broadcast stations.
    pub nr: bool,
    /// Silence below so many dB over the noise of the band; 0: never.
    pub squelch: f32,
}

impl Listen {
    /// What fits a mode, by the names radios give them.
    pub fn new(mode: &str, dial: f64) -> Self {
        let mode = mode.to_ascii_uppercase();
        let has = |s: &str| mode.contains(s);
        let kind = match () {
            _ if mode.starts_with("CW") => Kind::Cw,
            _ if has("FM") && (87.5e6..=108e6).contains(&dial) => Kind::WideFm,
            _ if has("FM") => Kind::Fm,
            _ if has("AM") || has("DSB") => Kind::Am,
            _ if has("LSB") || matches!(&mode[..], "DIGL" | "DATA-L" | "RTTY" | "RTTYL") => {
                Kind::Lower
            }
            _ => Kind::Upper,
        };
        let (low, high) = match kind {
            Kind::Upper => (100.0, 2800.0),
            Kind::Lower => (-2800.0, -100.0),
            Kind::Cw => (-250.0, 250.0),
            Kind::Am => (-4500.0, 4500.0),
            Kind::Fm => (-7500.0, 7500.0),
            Kind::WideFm => (-95e3, 95e3),
        };
        Listen {
            kind,
            low,
            high,
            steady: false,
            nr: false,
            squelch: 0.0,
        }
    }

    /// For FT8 and FT4, whatever the mode is.
    pub fn digital() -> Self {
        Listen {
            kind: Kind::Upper,
            low: 50.0,
            high: 4800.0,
            steady: true,
            nr: false,
            squelch: 0.0,
        }
    }

    /// With other edges. None: they make no sense.
    pub fn with_edges(self, low: f64, high: f64) -> Option<Self> {
        let good = low >= -10e3 && high <= 10e3 && high - low >= 50.0;
        (good && self.kind != Kind::WideFm).then_some(Listen { low, high, ..self })
    }
}

/// Lets one part through, which may be on one side only.
struct Filter {
    taps: Vec<Complex32>,
    last: Vec<Complex32>,
}

impl Filter {
    fn new(low: f64, high: f64) -> Self {
        let (width, middle) = ((high - low) / RATE as f64, (high + low) / 2.0 / RATE as f64);
        let half = (TAPS - 1) as f64 / 2.0;
        let mut taps: Vec<Complex64> = (0..TAPS)
            .map(|i| {
                let t = i as f64 - half;
                let x = std::f64::consts::PI * width * t;
                let sinc = if t == 0.0 { 1.0 } else { x.sin() / x };
                let w = TAU * (i as f64 + 0.5) / TAPS as f64;
                let window = 0.35875 - 0.48829 * w.cos() + 0.14128 * (2.0 * w).cos()
                    - 0.01168 * (3.0 * w).cos();
                Complex64::from_polar(sinc * window * width, TAU * middle * t)
            })
            .collect();
        // So that it is applied without turning it round each time.
        taps.reverse();
        Filter {
            taps: taps
                .iter()
                .map(|t| Complex32::new(t.re as f32, t.im as f32))
                .collect(),
            last: vec![Complex32::default(); TAPS - 1],
        }
    }

    fn push(&mut self, new: &[Complex32]) -> Vec<Complex32> {
        self.last.extend_from_slice(new);
        let out = self
            .last
            .windows(TAPS)
            .map(|w| {
                let mut sum = [Complex32::default(); 4];
                for (w, t) in w.chunks(4).zip(self.taps.chunks(4)) {
                    for ((s, w), t) in sum.iter_mut().zip(w).zip(t) {
                        *s += w * t;
                    }
                }
                sum.iter().sum()
            })
            .collect();
        self.last.drain(..new.len());
        out
    }
}

/// Makes weak and strong stations about as loud.
struct Loudness {
    steady: bool,
    level: f32,
    gain: f32,
    /// It hears a little ahead, so that nothing begins too loud.
    ahead: VecDeque<f32>,
    /// Samples so far, up to `SETTLED`.
    heard: usize,
}

const AHEAD: usize = 72;
/// Until then the steady one finds its level.
const SETTLED: usize = RATE as usize / 2;
const LOUD: f32 = 0.3;
/// Of a steady one on average: there is room for a strong station.
const STEADY: f32 = 0.03;
/// For a receiver that is as good as deaf.
const MOST: f32 = 30_000.0;

impl Loudness {
    fn new(steady: bool) -> Self {
        Loudness {
            steady,
            level: 0.0,
            gain: 0.0,
            ahead: std::iter::repeat_n(0.0, AHEAD).collect(),
            heard: 0,
        }
    }

    fn push(&mut self, s: f32) -> f32 {
        if self.steady {
            // The average power, over half a minute.
            self.heard = (self.heard + 1).min(SETTLED * 60);
            self.level += (s * s - self.level) / self.heard as f32;
            let want = (STEADY / self.level.sqrt().max(1e-9)).min(MOST);
            // Never cut off.
            self.gain = want.min(0.9 / s.abs().max(1e-9));
            return s * self.gain;
        }
        self.level = s.abs().max(self.level * (1.0 - 1.5 / RATE as f32));
        let want = (LOUD / self.level.max(1e-9)).min(MOST);
        self.gain += (want - self.gain) * if want < self.gain { 0.08 } else { 0.002 };
        self.ahead.push_back(s);
        self.ahead.pop_front().unwrap_or(0.0) * self.gain
    }
}

/// The sound of one frequency in a wide signal.
pub struct Demod {
    listen: Listen,
    wide: Cutter,
    narrow: Cutter,
    filter: Filter,
    loud: Loudness,
    less_noise: Option<Reduction>,
    squelch: Squelch,
    packer: Packer,
    before: Complex32,
    /// The carrier (AM), or the sound so far (FM).
    slow: f32,
    tone: Complex64,
}

impl Demod {
    pub fn new(rate: u32, listen: Listen) -> Self {
        let wide = Cutter::new(rate);
        let narrow = Cutter::to(wide.narrow(), RATE);
        let out = if listen.kind == Kind::WideFm {
            wide.narrow()
        } else {
            narrow.narrow()
        };
        Demod {
            listen,
            wide,
            narrow,
            filter: Filter::new(listen.low, listen.high),
            loud: Loudness::new(listen.steady),
            less_noise: listen.nr.then(Reduction::default),
            squelch: Squelch::default(),
            packer: Packer::new(out, 1),
            before: Complex32::default(),
            slow: 0.0,
            tone: Complex64::new(1.0, 0.0),
        }
    }

    pub fn rate(&self) -> u32 {
        self.wide.rate()
    }

    /// Change the kind or the filter.
    pub fn listen(&mut self, listen: Listen) {
        let old = self.listen;
        let same = Listen {
            nr: listen.nr,
            squelch: listen.squelch,
            ..old
        };
        if listen != same {
            *self = Self::new(self.rate(), listen);
        } else if listen != old {
            self.listen = listen;
            if listen.nr != old.nr {
                self.less_noise = listen.nr.then(Reduction::default);
            }
        }
    }

    /// `offset`: from the middle of the signal to the frequency, in Hz. The
    /// sound comes in packets as from `Packer`.
    pub fn push(&mut self, samples: &[Complex32], offset: f64, send: impl FnMut(Vec<u8>)) {
        let piece = self.wide.cut(samples, offset);
        let (listen, width) = (self.listen, self.listen.high - self.listen.low);
        if listen.squelch > 0.0 {
            self.squelch.band(&piece, PIECE as f32);
        }
        if self.listen.kind == Kind::WideFm {
            // De-emphasis of 50 µs.
            let mut sound = self.swing(&piece, PIECE as f32, 75e3, 50e-6);
            if listen.squelch > 0.0 {
                let gate = &mut self.squelch;
                gate.gate(
                    &mut sound,
                    &piece,
                    width as f32,
                    listen.squelch,
                    PIECE as f32,
                );
            }
            return self.packer.push(sound.into_iter(), send);
        }
        let near = self.narrow.cut(&piece, 0.0);
        let near = self.filter.push(&near);
        let mut sound: Vec<f32> = match listen.kind {
            Kind::Upper | Kind::Lower => near.iter().map(|z| z.re).collect(),
            Kind::Cw => {
                let step = Complex64::from_polar(1.0, TAU * PITCH / RATE as f64);
                let all = near
                    .iter()
                    .map(|z| {
                        self.tone *= step;
                        z.re * self.tone.re as f32 - z.im * self.tone.im as f32
                    })
                    .collect();
                self.tone /= self.tone.norm();
                all
            }
            Kind::Am => near
                .iter()
                .map(|z| {
                    let s = z.norm();
                    self.slow += (s - self.slow) * 0.001;
                    s - self.slow
                })
                .collect(),
            Kind::Fm | Kind::WideFm => self.swing(&near, RATE as f32, 5e3, 300e-6),
        };
        // FM is always as loud as it was sent.
        if listen.kind != Kind::Fm {
            sound.iter_mut().for_each(|s| *s = self.loud.push(*s));
        }
        // After that, or an empty band would be made as loud as before.
        if let Some(r) = &mut self.less_noise {
            sound = r.push(&sound);
        }
        if listen.squelch > 0.0 {
            let gate = &mut self.squelch;
            gate.gate(&mut sound, &near, width as f32, listen.squelch, RATE as f32);
        }
        self.packer.push(sound.into_iter(), send);
    }

    /// FM: how fast the signal turns, with its high tones as they were
    /// before the transmitter raised them.
    fn swing(&mut self, z: &[Complex32], rate: f32, most: f32, seconds: f32) -> Vec<f32> {
        let scale = rate / std::f32::consts::TAU / most * 0.5;
        let soft = 1.0 - (-1.0 / (rate * seconds)).exp();
        z.iter()
            .map(|z| {
                let turn = (z * self.before.conj()).arg();
                self.before = *z;
                self.slow += (turn * scale - self.slow) * soft;
                self.slow
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: u32 = 960_000;
    const DIAL: f64 = 100_000.0;

    /// The sound of a signal, after it has settled, at 24 kHz.
    fn sound(listen: Listen, signal: impl Fn(f64) -> Complex64) -> Vec<f32> {
        let mut d = Demod::new(WIDE, listen);
        let mut all = Vec::new();
        for block in 0..40 {
            let samples: Vec<Complex32> = (0..WIDE as usize / 40)
                .map(|i| {
                    let t = (block * WIDE as usize / 40 + i) as f64 / WIDE as f64;
                    let z = signal(t) * Complex64::from_polar(0.01, TAU * (DIAL * t).fract());
                    Complex32::new(z.re as f32, z.im as f32)
                })
                .collect();
            d.push(&samples, DIAL, |p| {
                assert_eq!(p[..4], RATE.to_le_bytes());
                all.extend(
                    p[4..]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|b| i16::from_le_bytes(*b) as f32 / 32_768.0),
                );
            });
        }
        // Whole waves of all tones.
        all.split_off(all.len() - 9_600)
    }

    fn level(sound: &[f32], hz: f64) -> f64 {
        let sum: Complex64 = sound
            .iter()
            .enumerate()
            .map(|(i, s)| Complex64::from_polar(*s as f64, -TAU * hz * i as f64 / RATE as f64))
            .sum();
        2.0 * sum.norm() / sound.len() as f64
    }

    fn at(hz: f64) -> impl Fn(f64) -> Complex64 {
        move |t| Complex64::from_polar(1.0, TAU * hz * t)
    }

    #[test]
    fn modes_by_their_names() {
        let kind = |m, hz| Listen::new(m, hz).kind;
        assert_eq!(kind("CWU", 7e6), Kind::Cw);
        assert_eq!(kind("DIGL", 7e6), Kind::Lower);
        assert_eq!(kind("PKTLSB", 7e6), Kind::Lower);
        assert_eq!(kind("DIGU", 7e6), Kind::Upper);
        assert_eq!(kind("AMN", 7e6), Kind::Am);
        assert_eq!(kind("NFM", 145e6), Kind::Fm);
        assert_eq!(kind("FM", 100e6), Kind::WideFm);
    }

    #[test]
    fn a_sideband_and_not_the_other() {
        for (mode, side) in [("USB", 1.0), ("LSB", -1.0)] {
            let l = Listen::new(mode, 7e6);
            let s = sound(l, |t| at(1000.0 * side)(t) + at(-1500.0 * side)(t) * 3.0);
            let (good, bad) = (level(&s, 1000.0), level(&s, 1500.0));
            assert!(good > 0.2, "{mode} {good}");
            assert!(bad < good / 1000.0, "{mode} {bad}");
        }
    }

    #[test]
    fn a_tuned_cw_station_has_its_tone() {
        let s = sound(Listen::new("CWU", 7e6), |t| at(0.0)(t) + at(600.0)(t));
        assert!(level(&s, 700.0) > 0.2);
        assert!(level(&s, 1300.0) < 0.001);
    }

    #[test]
    fn am_and_fm() {
        let tone = |t: f64| (TAU * 1000.0 * t).sin();
        let s = sound(Listen::new("AM", 6e6), |t| {
            at(0.0)(t) * (1.0 + 0.5 * tone(t))
        });
        assert!(level(&s, 1000.0) > 0.2 && level(&s, 2000.0) < 0.02);
        // The phase is the sum of the frequency.
        let fm = |swing: f64| {
            move |t: f64| Complex64::from_polar(1.0, -swing / 1000.0 * (TAU * 1000.0 * t).cos())
        };
        for (hz, swing) in [(145e6, 3000.0), (100e6, 50_000.0)] {
            let s = sound(Listen::new("FM", hz), fm(swing));
            let (good, bad) = (level(&s, 1000.0), level(&s, 3000.0));
            assert!(good > 0.1 && bad < good / 30.0, "{hz}: {good} {bad}");
        }
    }

    /// Weak stations keep their distance to a strong one.
    #[test]
    fn a_steady_level_for_programs() {
        let s = sound(Listen::digital(), |t| at(900.0)(t) + at(2500.0)(t) * 0.01);
        let (a, b) = (level(&s, 900.0), level(&s, 2500.0));
        assert!((a / b / 100.0 - 1.0).abs() < 0.02, "{a} {b}");
        assert!((0.03..0.06).contains(&a), "{a}");
    }

    #[test]
    fn squelch_and_noise_reduction_keep_a_station() {
        for (nr, squelch) in [(true, 0.0), (false, 10.0), (true, 10.0)] {
            let l = Listen {
                nr,
                squelch,
                ..Listen::new("CWU", 7e6)
            };
            // Keyed: a tone that never stops is noise.
            let s = sound(l, |t| {
                if (t * 8.0) as u64 % 2 == 1 {
                    at(0.0)(t)
                } else {
                    Complex64::default()
                }
            });
            assert!(
                level(&s, 700.0) > 0.05,
                "{nr} {squelch}: {}",
                level(&s, 700.0)
            );
        }
    }

    #[test]
    fn edges() {
        let l = Listen::new("USB", 7e6);
        assert!(l.with_edges(200.0, 2000.0).is_some());
        assert!(l.with_edges(2000.0, 200.0).is_none());
        assert!(l.with_edges(0.0, 1e6).is_none());
    }
}
