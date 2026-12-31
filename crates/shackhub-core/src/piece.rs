// SPDX-License-Identifier: GPL-3.0-or-later
//! Cuts a narrow piece out of a wide signal, for the skimmers and the
//! sound: they need a part of one band, and a stick sends 2.4 MHz.

use rustfft::num_complex::{Complex32, Complex64};

/// About so many samples a second come out.
pub const RATE: u32 = 240_000;
/// Up to here a signal needs no cutting.
const WIDE: u32 = 400_000;
/// The part of the piece, from its middle, that the filter leaves as it is.
const CLEAN: f64 = 0.4;
/// So much around the tuned frequency is wanted too, in Hz.
const AROUND: f64 = 12_000.0;

/// Whether a signal has to be cut first.
pub fn is_wide(rate: u32) -> bool {
    rate > WIDE
}

/// The middle of the piece: the part of a band (in kHz, from `parts`) next to
/// the tuned frequency, and that frequency too if both fit. `old` stays if it
/// is as good, as the skimmers begin again with a new one.
pub fn middle(
    (from, to): (f64, f64),
    parts: &[(f64, f64)],
    dial: Option<f64>,
    old: Option<f64>,
) -> f64 {
    let half = RATE as f64 * CLEAN;
    let near = dial.unwrap_or((from + to) / 2.0);
    let away = |(a, b): &(f64, f64)| (a - near).max(near - b).max(0.0);
    let part = parts
        .iter()
        .map(|(a, b)| ((a * 1000.0).max(from), (b * 1000.0).min(to)))
        .filter(|(a, b)| a < b)
        .min_by(|x, y| away(x).total_cmp(&away(y)));
    let Some((a, b)) = part else {
        // Only what one listens to.
        return match old {
            Some(c) if (near - c).abs() <= half - AROUND => c,
            _ => near,
        };
    };
    // Wider than the piece: the end next to the tuned frequency, or around it.
    let (a, b) = if b - a > 2.0 * half {
        let m = near.clamp(a + half, b - half);
        if let Some(c) = old.filter(|c| (a..=b).contains(c) && (near - c).abs() <= half - AROUND) {
            return c;
        }
        (m - half, m + half)
    } else {
        (a, b)
    };
    let (c, d) = (a.min(near - AROUND), b.max(near + AROUND));
    let (a, b) = if d - c <= 2.0 * half { (c, d) } else { (a, b) };
    match old {
        Some(o) if o - half <= a && b <= o + half => o,
        _ => (a + b) / 2.0,
    }
}

/// A signal wider than this is cut in two steps: the long filter on all of it
/// would be too much work.
const FIRST: u32 = 2_400_000;

/// Moves a frequency to the middle and leaves out all but every n-th sample.
pub struct Cutter {
    rate: u32,
    by: usize,
    taps: Vec<f32>,
    /// What the filter still needs.
    last: Vec<Complex32>,
    /// From the middle of the signal to that of the piece.
    shift: f64,
    turn: Complex64,
    /// The first step.
    first: Option<Box<Cutter>>,
}

impl Cutter {
    pub fn new(rate: u32) -> Self {
        if rate <= FIRST * 3 / 2 {
            return Self::to(rate, RATE);
        }
        // Only the middle has to stay clean in the first step.
        let first = Self::with(rate, FIRST, 10);
        Cutter {
            first: Some(Box::new(first)),
            ..Self::to(FIRST, RATE)
        }
    }

    /// To about `out` samples a second.
    pub fn to(rate: u32, out: u32) -> Self {
        // From 0.4 to 0.6 of the new rate; what is folded back by that stays
        // outside of the clean part. Blackman-Harris: 92 dB.
        Self::with(rate, out, 40)
    }

    /// `long`: the length of the filter, in samples that come out.
    fn with(rate: u32, out: u32, long: usize) -> Self {
        let by = (rate as f64 / out as f64).round().max(1.0) as usize;
        let n = long * by + 1;
        let cut = 0.5 / by as f32;
        let mut taps: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 - (n - 1) as f32 / 2.0;
                let x = std::f32::consts::PI * 2.0 * cut * t;
                let sinc = if t == 0.0 { 1.0 } else { x.sin() / x };
                let w = std::f32::consts::TAU * (i as f32 + 0.5) / n as f32;
                sinc * (0.35875 - 0.48829 * w.cos() + 0.14128 * (2.0 * w).cos()
                    - 0.01168 * (3.0 * w).cos())
            })
            .collect();
        let sum: f32 = taps.iter().sum();
        taps.iter_mut().for_each(|t| *t /= sum);
        Cutter {
            rate,
            by,
            taps,
            last: Vec::new(),
            shift: 0.0,
            turn: Complex64::new(1.0, 0.0),
            first: None,
        }
    }

    pub fn rate(&self) -> u32 {
        self.first.as_ref().map_or(self.rate, |f| f.rate)
    }

    /// Samples a second that come out.
    pub fn narrow(&self) -> u32 {
        let rate = match &self.first {
            Some(f) => f.rate as f64 / f.by as f64,
            None => self.rate as f64,
        };
        (rate / self.by as f64).round() as u32
    }

    /// `shift`: from the middle of the signal to that of the piece, in Hz.
    pub fn cut(&mut self, samples: &[Complex32], shift: f64) -> Vec<Complex32> {
        if let Some(mut first) = self.first.take() {
            let part = first.cut(samples, shift);
            let out = self.cut(&part, 0.0);
            self.first = Some(first);
            return out;
        }
        if shift != self.shift {
            self.shift = shift;
            self.last.clear();
        }
        let step = Complex64::from_polar(1.0, -std::f64::consts::TAU * shift / self.rate as f64);
        self.last.reserve(samples.len());
        for s in samples {
            let t = Complex32::new(self.turn.re as f32, self.turn.im as f32);
            self.last.push(s * t);
            self.turn *= step;
        }
        // Rounding would let it grow or fade.
        self.turn /= self.turn.norm();
        let n = self.taps.len();
        let mut out = Vec::with_capacity(self.last.len() / self.by + 1);
        let mut at = 0;
        while let Some(part) = self.last.get(at..at + n) {
            // In four sums, which the compiler can work out at once.
            let mut sum = [Complex32::default(); 4];
            for (p, t) in part.chunks(4).zip(self.taps.chunks(4)) {
                for ((s, p), t) in sum.iter_mut().zip(p).zip(t) {
                    *s += p * t;
                }
            }
            out.push(sum.iter().sum());
            at += self.by;
        }
        self.last.drain(..at.min(self.last.len()));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE_RATE: u32 = 2_400_000;

    fn tone(rate: u32, hz: f64, from: usize, n: usize) -> Vec<Complex32> {
        (from..from + n)
            .map(|i| {
                let a = (hz * i as f64 / rate as f64).fract() * std::f64::consts::TAU;
                Complex32::new(a.cos() as f32, a.sin() as f32)
            })
            .collect()
    }

    /// Strength of a tone after cutting, and its frequency there.
    fn after(rate: u32, hz: f64, shift: f64) -> (f32, f64) {
        let mut c = Cutter::new(rate);
        let mut out = Vec::new();
        // In uneven blocks: no seams.
        let mut at = 0;
        for n in [9_999, 40_001, 7, 50_000, 60_000] {
            out.extend(c.cut(&tone(rate, hz, at, n), shift));
            at += n;
        }
        let power = out.iter().map(|c| c.norm_sqr()).sum::<f32>() / out.len() as f32;
        let exact = |c: Complex32| Complex64::new(c.re as f64, c.im as f64);
        let turn: Complex64 = out.windows(2).map(|w| exact(w[1] * w[0].conj())).sum();
        let hz = turn.arg() / std::f64::consts::TAU * c.narrow() as f64;
        (10.0 * power.max(1e-20).log10(), hz)
    }

    #[test]
    fn keeps_the_piece_and_nothing_else() {
        assert_eq!(Cutter::new(WIDE_RATE).narrow(), 240_000);
        assert_eq!(Cutter::new(2_400_120).narrow(), 240_012);
        for hz in [400_000.0, 330_000.0, 495_000.0] {
            let (db, there) = after(WIDE_RATE, hz, 400_000.0);
            assert!(db.abs() < 0.1, "{hz}: {db}");
            assert!((there - (hz - 400_000.0)).abs() < 1.0, "{hz}: {there}");
        }
        // These would land in the clean part.
        for hz in [545_000.0, 640_000.0, 160_000.0, -400_000.0, 1_100_000.0] {
            let (db, _) = after(WIDE_RATE, hz, 400_000.0);
            assert!(db < -75.0, "{hz}: {db}");
        }
    }

    #[test]
    fn very_wide_signals_are_cut_in_two_steps() {
        for rate in crate::hackrf::RATES {
            assert_eq!(Cutter::new(rate).narrow(), 240_000);
            assert_eq!(Cutter::new(rate).rate(), rate);
        }
        assert_eq!(Cutter::new(19_200_960).narrow(), 240_012);
        let rate = 19_200_000;
        let shift = -5e6;
        let (db, there) = after(rate, shift + 90e3, shift);
        assert!(db.abs() < 0.1 && (there - 90e3).abs() < 1.0, "{db} {there}");
        // Folded into the clean part by the first or by the second step.
        for up in [150e3, 240e3, 1.2e6, 2.4e6, 2.31e6, -4.8e6, 7.2e6, 9.6e6] {
            let (db, _) = after(rate, shift + up, shift);
            assert!(db < -75.0, "{up}: {db}");
        }
    }

    #[test]
    fn finds_the_part_of_the_band() {
        let parts = [(7000.0, 7060.0), (7100.0, 7900.0)];
        let all = (5.95e6, 8.35e6);
        let cw = &parts[..1];
        // With the tuned frequency if it is near.
        assert_eq!(middle(all, cw, Some(7.03e6), None), 7.03e6);
        let m = middle(all, cw, Some(7.12e6), None);
        assert!(m - 96e3 <= 7.0e6 && m + 96e3 >= 7.12e6, "{m}");
        // The part alone if it is not.
        assert_eq!(middle(all, cw, Some(7.25e6), None), 7.03e6);
        // The old one stays.
        assert_eq!(middle(all, cw, Some(7.05e6), Some(7.04e6)), 7.04e6);
        assert_eq!(middle(all, cw, None, Some(9e6)), 7.081e6);
        // Another band, or none.
        let up = (13e6, 15.4e6);
        assert_eq!(middle(up, cw, Some(14.2e6), Some(7.03e6)), 14.2e6);
        assert_eq!(middle(up, cw, Some(14.25e6), Some(14.2e6)), 14.2e6);
        // A part wider than the piece.
        let wide = &parts[1..];
        assert_eq!(middle(all, wide, Some(7.5e6), None), 7.5e6);
        assert_eq!(middle(all, wide, Some(7.55e6), Some(7.5e6)), 7.5e6);
        assert_eq!(middle(all, wide, Some(7.05e6), None), 7.196e6);
    }
}
