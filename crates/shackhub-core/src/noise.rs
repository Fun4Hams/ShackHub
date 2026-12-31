// SPDX-License-Identifier: GPL-3.0-or-later
//! Noise reduction and squelch for the sound of a receiver (`demod.rs`).

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::collections::VecDeque;
use std::sync::Arc;

/// Samples that are looked at together: 21 ms at 24 kHz.
const SIZE: usize = 512;
const HOP: usize = SIZE / 4;
/// The noise of a tone is its lowest level within so many parts of so many
/// hops: about 1.5 s. Speech and keying pause more often than that.
const PARTS: usize = 6;
const PART: usize = 47;
/// The lowest of many is less than the average.
const LOWEST_IS: f32 = 1.8;
/// Nothing gets quieter than this (15 dB): silence would sound unnatural.
const LEAST: f32 = 0.18;

/// Makes steady noise quieter.
pub struct Reduction {
    fft: Arc<dyn Fft<f32>>,
    back: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    heard: Vec<f32>,
    out: VecDeque<f32>,
    /// Halves of the sound that the next hops complete.
    sum: Vec<f32>,
    power: Vec<f32>,
    /// The lowest of the parts, the present one last.
    low: VecDeque<Vec<f32>>,
    hops: usize,
    /// What was left of each tone last time, against the noise.
    clean: Vec<f32>,
}

impl Default for Reduction {
    fn default() -> Self {
        let mut plan = FftPlanner::new();
        let turn = std::f32::consts::TAU / SIZE as f32;
        Reduction {
            fft: plan.plan_fft_forward(SIZE),
            back: plan.plan_fft_inverse(SIZE),
            // Twice, before and after, four times over each other: 1.
            window: (0..SIZE)
                .map(|i| (0.5 - 0.5 * (turn * i as f32).cos()) / 1.5f32.sqrt())
                .collect(),
            heard: vec![0.0; SIZE - HOP],
            out: VecDeque::new(),
            sum: vec![0.0; SIZE],
            power: Vec::new(),
            low: VecDeque::new(),
            hops: 0,
            clean: vec![1.0; SIZE / 2 + 1],
        }
    }
}

impl Reduction {
    /// As many samples come out as go in, 21 ms later.
    pub fn push(&mut self, sound: &[f32]) -> Vec<f32> {
        self.heard.extend_from_slice(sound);
        let mut at = 0;
        while let Some(part) = self.heard.get(at..at + SIZE) {
            let part: Vec<Complex32> = part
                .iter()
                .zip(&self.window)
                .map(|(s, w)| Complex32::new(s * w, 0.0))
                .collect();
            self.hop(part);
            at += HOP;
        }
        self.heard.drain(..at);
        let missing = sound.len().saturating_sub(self.out.len());
        let mut all = vec![0.0; missing];
        all.extend(self.out.drain(..sound.len() - missing));
        all
    }

    fn hop(&mut self, mut z: Vec<Complex32>) {
        self.fft.process(&mut z);
        let half = SIZE / 2 + 1;
        if self.power.is_empty() {
            self.power = z[..half].iter().map(|c| c.norm_sqr()).collect();
        }
        if self.hops.is_multiple_of(PART) {
            self.low.push_back(vec![f32::MAX; half]);
            if self.low.len() > PARTS {
                self.low.pop_front();
            }
        }
        self.hops += 1;
        for k in 0..half {
            let now = z[k].norm_sqr();
            self.power[k] += (now - self.power[k]) * 0.15;
            let low = self.low.back_mut().expect("just added");
            low[k] = low[k].min(self.power[k]);
            let least = self.low.iter().map(|l| l[k]).fold(f32::MAX, f32::min);
            let noise = (least * LOWEST_IS).max(1e-20);
            // Mostly what it was a moment ago: noise that comes and goes
            // would sound like bells.
            let over = (now / noise - 1.0).max(0.0);
            let signal = 0.96 * self.clean[k] + 0.04 * over;
            let gain = signal / (1.0 + signal);
            self.clean[k] = (gain * gain * now / noise).min(1e6);
            let gain = gain.max(LEAST);
            z[k] *= gain;
            if k > 0 && k < SIZE / 2 {
                z[SIZE - k] *= gain;
            }
        }
        self.back.process(&mut z);
        for ((s, z), w) in self.sum.iter_mut().zip(&z).zip(&self.window) {
            *s += z.re * w / SIZE as f32;
        }
        self.out.extend(self.sum.drain(..HOP));
        self.sum.resize(SIZE, 0.0);
    }
}

/// Lines of the spectrum that the noise of the band is taken from.
const LINES: usize = 1024;

/// Silence unless a station is there: the power on the frequency against
/// that of an empty one nearby.
pub struct Squelch {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    power: Vec<f32>,
    /// Of one Hz.
    noise: f32,
    level: f32,
    /// How long it stays open, in seconds.
    left: f32,
    gain: f32,
}

/// It stays open so long: between words and syllables.
const HANG: f32 = 0.7;

impl Default for Squelch {
    fn default() -> Self {
        let turn = std::f32::consts::TAU / LINES as f32;
        let window: Vec<f32> = (0..LINES)
            .map(|i| 0.5 - 0.5 * (turn * i as f32).cos())
            .collect();
        Squelch {
            fft: FftPlanner::new().plan_fft_forward(LINES),
            window,
            power: Vec::new(),
            noise: 0.0,
            level: 0.0,
            left: 0.0,
            gain: 0.0,
        }
    }
}

impl Squelch {
    /// A piece of the band, `rate` samples a second, of which the middle is
    /// as it was received.
    pub fn band(&mut self, piece: &[Complex32], rate: f32) {
        for part in piece.as_chunks::<LINES>().0.iter().take(4) {
            let mut z: Vec<Complex32> = part.iter().zip(&self.window).map(|(z, w)| z * w).collect();
            self.fft.process(&mut z);
            z.rotate_left(LINES / 2);
            let clean = &z[LINES / 8..LINES * 7 / 8];
            if self.power.is_empty() {
                self.power = clean.iter().map(|z| z.norm_sqr()).collect();
            }
            for (p, z) in self.power.iter_mut().zip(clean) {
                *p += (z.norm_sqr() - *p) * 0.03;
            }
        }
        if self.power.is_empty() {
            return;
        }
        // Most of a band is empty, even in a contest.
        let mut all = self.power.clone();
        let at = all.len() * 2 / 5;
        let empty = *all.select_nth_unstable_by(at, f32::total_cmp).1;
        let window: f32 = self.window.iter().map(|w| w * w).sum();
        self.noise = empty / window / rate;
    }

    /// Let `sound` through, or not. `near`: what it was made of, `width` Hz of
    /// the band; `rate`: samples of `sound` a second.
    pub fn gate(
        &mut self,
        sound: &mut [f32],
        near: &[Complex32],
        width: f32,
        over_db: f32,
        rate: f32,
    ) {
        if near.is_empty() || sound.is_empty() {
            return;
        }
        // In steps of 5 ms, or the beginning of a word would be missing.
        let steps = (sound.len() as f32 / rate / 0.005).ceil().max(1.0) as usize;
        let (a, b) = (sound.len().div_ceil(steps), near.len().div_ceil(steps));
        let long = a as f32 / rate;
        let noise = self.noise * width;
        for (sound, near) in sound.chunks_mut(a).zip(near.chunks(b)) {
            let now = near.iter().map(|z| z.norm_sqr()).sum::<f32>() / near.len() as f32;
            self.level += (now - self.level) * (long / 0.02).min(1.0);
            // It closes a little lower than it opens.
            let want = if self.left > 0.0 {
                over_db - 1.5
            } else {
                over_db
            };
            if self.level > noise * 10f32.powf(want / 10.0) {
                self.left = HANG;
            } else {
                self.left -= long;
            }
            let goal = if self.left > 0.0 { 1.0 } else { 0.0 };
            let step = 1.0 / (0.005 * rate);
            for s in sound {
                self.gain += (goal - self.gain).clamp(-step, step);
                *s *= self.gain;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 24_000.0;

    fn noise(n: usize, seed: &mut u32) -> Vec<f32> {
        let mut one = || {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 17;
            *seed ^= *seed << 5;
            *seed as f32 / u32::MAX as f32 - 0.5
        };
        (0..n).map(|_| (0..6).map(|_| one()).sum::<f32>()).collect()
    }

    fn power(s: &[f32]) -> f32 {
        10.0 * (s.iter().map(|s| s * s).sum::<f32>() / s.len() as f32).log10()
    }

    /// Strength of a tone, in dB.
    fn tone(s: &[f32], hz: f32) -> f32 {
        let turn = std::f32::consts::TAU * hz / RATE;
        let z: Complex32 = (s.iter().enumerate())
            .map(|(i, s)| Complex32::from_polar(*s, -turn * i as f32))
            .sum();
        20.0 * (z.norm() / s.len() as f32).log10()
    }

    /// Four seconds of a keyed tone in noise, and where it is on.
    fn keyed(level: f32) -> Vec<f32> {
        let mut seed = 7;
        let mut all = noise(4 * RATE as usize, &mut seed);
        for (i, s) in all.iter_mut().enumerate() {
            if (i / 6_000) % 2 == 1 {
                *s += level * (std::f32::consts::TAU * 700.0 * i as f32 / RATE).sin();
            }
        }
        all
    }

    #[test]
    fn noise_gets_quieter_and_a_signal_does_not() {
        let dirty = keyed(0.5);
        let mut r = Reduction::default();
        // In uneven pieces.
        let mut clean = Vec::new();
        for (i, part) in dirty.chunks(500).enumerate() {
            let (a, b) = part.split_at((i * 37) % part.len());
            clean.extend(r.push(a));
            clean.extend(r.push(b));
        }
        assert_eq!(clean.len(), dirty.len());
        let late = SIZE;
        // Off in the 12th quarter of a second, on in the 13th.
        let (off, on) = (
            12 * 6_000 + 1_500..13 * 6_000,
            13 * 6_000 + 1_500..14 * 6_000,
        );
        let shift = |r: &std::ops::Range<usize>| r.start + late..r.end;
        let quieter = power(&dirty[shift(&off)]) - power(&clean[shift(&off)]);
        assert!(quieter > 8.0, "{quieter}");
        let lost = tone(&dirty[shift(&on)], 700.0) - tone(&clean[shift(&on)], 700.0);
        assert!(lost.abs() < 1.5, "{lost}");
    }

    #[test]
    fn a_clean_signal_stays_as_it_is() {
        let speech: Vec<f32> = keyed(0.5)
            .iter()
            .zip(noise(4 * RATE as usize, &mut 7))
            .map(|(a, b)| a - b)
            .collect();
        let out = Reduction::default().push(&speech);
        let late = SIZE - HOP;
        let part = 13 * 6_000 + 1_000..13 * 6_000 + 5_000;
        let wrong: Vec<f32> = part.clone().map(|i| out[i + late] - speech[i]).collect();
        assert!(
            power(&wrong) < power(&speech[part]) - 25.0,
            "{}",
            power(&wrong)
        );
    }

    #[test]
    fn squelch_opens_for_a_station_only() {
        const WIDE: f32 = 240_000.0;
        let mut seed = 3;
        let mut s = Squelch::default();
        let mut heard = Vec::new();
        // The part on the frequency is 2,400 Hz wide: a hundredth.
        for i in 0..160 {
            let mut both = |n| -> Vec<Complex32> {
                let (a, b) = (noise(n, &mut seed), noise(n, &mut seed));
                a.iter()
                    .zip(b)
                    .map(|(a, b)| Complex32::new(*a, b))
                    .collect()
            };
            let mut piece = both(6_000);
            // Strong ones elsewhere do not matter.
            for (n, z) in piece.iter_mut().enumerate() {
                *z += Complex32::from_polar(30.0, 0.7 * n as f32);
            }
            s.band(&piece, WIDE);
            let on = (80..100).contains(&i);
            let near: Vec<Complex32> = both(600)
                .iter()
                .map(|z| {
                    z * 0.1
                        + if on {
                            Complex32::new(0.2, 0.0)
                        } else {
                            Complex32::default()
                        }
                })
                .collect();
            let mut sound = vec![1.0; 600];
            s.gate(&mut sound, &near, 2_400.0, 5.0, RATE);
            heard.push(sound.iter().sum::<f32>() / 600.0);
        }
        assert!(heard[20..80].iter().all(|h| *h == 0.0), "{heard:?}");
        assert!(
            heard[80] > 0.3 && heard[81..125].iter().all(|h| *h == 1.0),
            "{heard:?}"
        );
        assert!(heard[132..].iter().all(|h| *h == 0.0), "{heard:?}");
    }
}
