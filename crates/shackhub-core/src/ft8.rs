// SPDX-License-Identifier: GPL-3.0-or-later
//! FT8 and FT4 receive, without the decoder itself: cuts a receiver's sound
//! into the periods all stations share, and reads the messages.

use crate::dxcluster::is_call;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Samples a second the decoder wants.
pub const RATE: u32 = 12_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Ft8,
    Ft4,
}

impl Mode {
    /// Length of a period.
    pub fn period_ms(self) -> i64 {
        match self {
            Mode::Ft8 => 15_000,
            Mode::Ft4 => 7_500,
        }
    }

    /// The part that is listened to. Signals end before it, even of stations
    /// more than a second late, and an answer can still be sent in time.
    fn heard_ms(self) -> i64 {
        match self {
            Mode::Ft8 => 14_400,
            Mode::Ft4 => 6_600,
        }
    }
}

/// The sound of one period, at `RATE`.
#[derive(Debug, Clone, PartialEq)]
pub struct Period {
    /// Its number since 1970.
    pub index: i64,
    /// Unix time in ms.
    pub start: i64,
    /// All of it, or what was heard of it so far.
    pub samples: Vec<i16>,
    /// Whether it is over: there is one of these, after the early ones.
    pub whole: bool,
}

/// Sound that arrives this much later than the samples before it say was
/// interrupted.
const GAP_MS: f64 = 400.0;
/// If every packet for `LOST_AFTER_MS` comes more than this too late, the
/// sound in between is lost: radios leave some out when PTT switches.
const LOST_MS: f64 = 15.0;
/// A network that is slow for a moment catches up within this time.
const LOST_AFTER_MS: f64 = 1_000.0;
/// So much of a period may be missing.
const MISSING_MS: f64 = 2_000.0;

/// Cuts sound into periods by the clock of this computer.
///
/// Packets are often late, never early: the earliest ones tell when the
/// sound was taken.
pub struct Slicer {
    mode: Mode,
    resampler: Resampler,
    /// Time of the next sample at `RATE`, in ms.
    next: Option<f64>,
    /// Since when all packets were too late, and the smallest delay.
    late: Option<(f64, f64)>,
    index: i64,
    samples: Vec<i16>,
    /// Samples of this period that never came.
    missing: usize,
    done: bool,
    /// After so many samples it is handed out before it is over.
    early: &'static [usize],
}

impl Slicer {
    pub fn new(mode: Mode) -> Self {
        Slicer {
            mode,
            resampler: Resampler::new(RATE),
            next: None,
            late: None,
            index: i64::MIN,
            samples: Vec::new(),
            missing: 0,
            done: false,
            early: &[],
        }
    }

    /// Also hand out what was heard after so many samples of a period, for a
    /// decoder that begins before it is over.
    pub fn early(mut self, early: &'static [usize]) -> Self {
        self.early = early;
        self
    }

    /// Add a packet as `audio::Packer` makes them, which came at `now` (Unix
    /// time in ms). Returns a period when enough of it was heard.
    pub fn push(&mut self, packet: &[u8], now: f64) -> Option<Period> {
        let (head, data) = packet.split_at_checked(4)?;
        let rate = u32::from_le_bytes(head.try_into().unwrap());
        if !(4_000..=384_000).contains(&rate) {
            return None;
        }
        if rate != self.resampler.from {
            self.resampler = Resampler::new(rate);
        }
        let mut new = Vec::new();
        for b in data.as_chunks::<2>().0 {
            self.resampler
                .push(i16::from_le_bytes(*b) as f32, |s| new.push(s as i16));
        }
        let began = now - new.len() as f64 * 1000.0 / RATE as f64;
        let next = match self.next {
            Some(n) if (began - n).abs() <= GAP_MS => {
                // Clocks of radios run a little faster or slower.
                if began < n {
                    began
                } else {
                    n + (began - n) * 0.001
                }
            }
            _ => began,
        };
        let next = self.found_lost(began, next, now);
        // Not added up sample by sample: with so large numbers the rounding
        // errors make it lose a millisecond each second.
        let at = |i: usize| next + i as f64 * 1000.0 / RATE as f64;
        self.next = Some(at(new.len()));
        let mut out = None;
        for (i, s) in new.into_iter().enumerate() {
            out = self.add(s, at(i)).or(out);
        }
        out
    }

    /// Skip what was lost at once. Bit by bit, it would spoil the whole period.
    fn found_lost(&mut self, began: f64, next: f64, now: f64) -> f64 {
        let by = began - next;
        if by <= LOST_MS {
            self.late = None;
            return next;
        }
        let (since, least) = self.late.map_or((now, by), |(t, l)| (t, l.min(by)));
        if now - since < LOST_AFTER_MS {
            self.late = Some((since, least));
            return next;
        }
        self.late = None;
        next + least
    }

    /// A sample that was taken at `t`.
    fn add(&mut self, s: i16, t: f64) -> Option<Period> {
        let long = self.mode.period_ms();
        let index = (t / long as f64).floor() as i64;
        if index != self.index {
            self.index = index;
            self.samples.clear();
            self.missing = 0;
            self.done = false;
        }
        if self.done {
            return None;
        }
        let at = ((t - (index * long) as f64) * RATE as f64 / 1000.0).round() as usize;
        // Off by a few samples is only the clock.
        if at > self.samples.len() + 60 {
            self.missing += at - self.samples.len();
            self.samples.resize(at, 0);
        }
        self.samples.push(s);
        if self.early.contains(&self.samples.len()) {
            return Some(Period {
                index,
                start: index * long,
                samples: self.samples.clone(),
                whole: false,
            });
        }
        if at < (self.mode.heard_ms() * RATE as i64 / 1000) as usize {
            return None;
        }
        self.done = true;
        if self.missing as f64 * 1000.0 / RATE as f64 > MISSING_MS {
            return None;
        }
        let mut samples = std::mem::take(&mut self.samples);
        samples.resize((long * RATE as i64 / 1000) as usize, 0);
        Some(Period {
            index,
            start: index * long,
            samples,
            whole: true,
        })
    }
}

/// From any sample rate to another, for sound up to about 5 kHz.
struct Resampler {
    from: u32,
    /// Input samples for each one that comes out.
    step: f64,
    /// Cutoff as a part of the input rate.
    cut: f64,
    last: VecDeque<f32>,
    /// Input samples until the next one comes out.
    wait: f64,
}

/// Input samples used on each side of an output sample, at least.
const HALF: usize = 24;

impl Resampler {
    fn new(from: u32) -> Self {
        Self::between(from, RATE)
    }

    fn between(from: u32, to: u32) -> Self {
        let half = HALF * (from as usize).div_ceil(2 * to as usize).max(1);
        Resampler {
            from,
            step: from as f64 / to as f64,
            cut: 0.46 * from.min(to) as f64 / from as f64,
            last: std::iter::repeat_n(0.0, 2 * half).collect(),
            wait: 1.0,
        }
    }

    fn push(&mut self, s: f32, mut out: impl FnMut(f32)) {
        self.last.pop_front();
        self.last.push_back(s);
        self.wait -= 1.0;
        let half = self.last.len() as f64 / 2.0;
        while self.wait <= 0.0 {
            // Between the two samples in the middle, 0..1 before the later.
            let back = -self.wait;
            let v: f64 = self
                .last
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let x = i as f64 - half + back;
                    *s as f64 * kernel(x, self.cut, half)
                })
                .sum();
            out(v.clamp(-32_768.0, 32_767.0) as f32);
            self.wait += self.step;
        }
    }
}

/// A low-pass (sinc with a Hann window) around 0.
fn kernel(x: f64, cut: f64, half: f64) -> f64 {
    use std::f64::consts::PI;
    if x.abs() >= half {
        return 0.0;
    }
    let sinc = if x.abs() < 1e-9 {
        2.0 * cut
    } else {
        (2.0 * PI * cut * x).sin() / (PI * x)
    };
    sinc * (0.5 + 0.5 * (PI * x / half).cos())
}

/// Who says what in a message.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct Heard {
    pub cq: bool,
    /// The station that sends.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call: Option<String>,
    /// The station it calls.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grid: Option<String>,
}

impl Heard {
    /// Reads `CQ DX DL1ABC JN58`, `K1ABC DL1ABC -12` and the like. Free text
    /// and telemetry give nothing.
    pub fn parse(text: &str) -> Self {
        // Calls that are sent short are written `<PJ4/K1ABC>`, and `<...>`
        // while nobody knows the whole call.
        let call = |w: &str| {
            let bare = w.trim_start_matches('<').trim_end_matches('>');
            is_call(bare).then(|| bare.to_string())
        };
        let words: Vec<&str> = text.split_whitespace().collect();
        let grid = words.last().filter(|w| is_grid(w)).map(|g| g.to_string());
        match words.as_slice() {
            ["CQ", rest @ ..] => {
                // `CQ DX`, `CQ POTA` or `CQ 145` may come before the call.
                let from = rest.iter().take(2).find_map(|w| call(w));
                Heard {
                    cq: from.is_some(),
                    grid: grid.filter(|_| from.is_some()),
                    call: from,
                    to: None,
                }
            }
            [to, from, ..] if to.starts_with('<') || call(to).is_some() => {
                let from = call(from);
                Heard {
                    cq: false,
                    to: from.as_ref().and_then(|_| call(to)),
                    grid: grid.filter(|_| from.is_some()),
                    call: from,
                }
            }
            _ => Heard::default(),
        }
    }
}

/// Whether a country could have given out this callsign. Noise sometimes
/// decodes as a message; what looks wrong here must not be answered.
pub fn plausible(call: &str) -> bool {
    let Ok(base) = crate::qso::base_call(call) else {
        return false;
    };
    let b = base.as_bytes();
    let Some(last) = b.iter().rposition(|c| c.is_ascii_digit()) else {
        return false;
    };
    let digit = |i: usize| b.get(i).is_some_and(|c| c.is_ascii_digit());
    let start = match (b[0], b[1]) {
        (b'Q' | b'0', _) => false,
        // The Order of Malta, and Spratly.
        (b'1', c) => matches!(c, b'A' | b'S') && digit(2),
        (b'2'..=b'9', c) => {
            c.is_ascii_alphabetic() && (digit(2) || (base.starts_with("3DA") && digit(3)))
        }
        (b'B' | b'F' | b'G' | b'I' | b'K' | b'M' | b'N' | b'R' | b'W', b'0'..=b'9') => true,
        _ => digit(2),
    };
    start && (1..=4).contains(&(b.len() - last - 1))
}

/// A locator with four characters. RR73 looks like one, but says good-bye.
pub(crate) fn is_grid(s: &str) -> bool {
    matches!(s.as_bytes(), [a, b, c, d]
        if [a, b].iter().all(|x| (b'A'..=b'R').contains(x))
            && [c, d].iter().all(|x| x.is_ascii_digit()))
        && s != "RR73"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    /// 25 ms of a tone at `rate`, from sample `n` on.
    fn packet(rate: u32, n: usize, hz: f64) -> Vec<u8> {
        let mut p = rate.to_le_bytes().to_vec();
        for i in n..n + rate as usize / 40 {
            let v = 8000.0 * (TAU * hz * i as f64 / rate as f64).sin();
            p.extend((v as i16).to_le_bytes());
        }
        p
    }

    /// Everything heard from `from` ms on, each packet as late as `late` says.
    fn listen(
        s: &mut Slicer,
        rate: u32,
        from: f64,
        seconds: usize,
        late: impl Fn(usize) -> f64,
    ) -> Vec<Period> {
        let size = rate as usize / 40;
        (0..seconds * 40)
            .filter_map(|k| {
                s.push(
                    &packet(rate, k * size, 1000.0),
                    from + (k + 1) as f64 * 25.0 + late(k),
                )
            })
            .collect()
    }

    #[test]
    fn periods_follow_the_clock() {
        // 5 s into a period: the first one is not complete.
        let start = 1_800_000_005_000.0;
        let mut s = Slicer::new(Mode::Ft8);
        let p = listen(&mut s, 24_000, start, 41, |k| (k * 7 % 5) as f64 * 9.0);
        let starts: Vec<i64> = p.iter().map(|p| p.start).collect();
        assert_eq!(starts, [1_800_000_015_000, 1_800_000_030_000]);
        assert_eq!(p[0].index, 120_000_001);
        assert!(p.iter().all(|p| p.samples.len() == 180_000));

        let mut s = Slicer::new(Mode::Ft4);
        let p = listen(&mut s, 24_000, start, 20, |_| 0.0);
        let starts: Vec<i64> = p.iter().map(|p| p.start).collect();
        assert_eq!(starts, [1_800_000_007_500, 1_800_000_015_000]);
        assert!(p.iter().all(|p| p.samples.len() == 90_000));
    }

    #[test]
    fn the_beginning_comes_early() {
        let mut s = Slicer::new(Mode::Ft8).early(&[60_000, 120_000]);
        let p = listen(&mut s, 24_000, 1_800_000_000_000.0, 30, |_| 0.0);
        let got: Vec<_> = p.iter().map(|p| (p.samples.len(), p.whole)).collect();
        let one = [(60_000, false), (120_000, false), (180_000, true)];
        assert_eq!(got, [one, one].concat());
        assert_eq!(p[0].samples, p[2].samples[..60_000]);
    }

    #[test]
    fn a_period_with_a_hole_is_left_out() {
        let t = 1_800_000_000_000.0;
        let mut s = Slicer::new(Mode::Ft8);
        assert!(listen(&mut s, 24_000, t, 6, |_| 0.0).is_empty());
        // Four seconds of transmitting.
        let p = listen(&mut s, 24_000, t + 10_000.0, 21, |_| 0.0);
        let starts: Vec<i64> = p.iter().map(|p| p.start).collect();
        assert_eq!(starts, [1_800_000_015_000]);

        // Half a second lost does not matter, and what follows stays in place.
        let mut s = Slicer::new(Mode::Ft8);
        assert!(listen(&mut s, 24_000, t, 6, |_| 0.0).is_empty());
        let p = listen(&mut s, 24_000, t + 6_500.0, 9, |_| 0.0);
        assert_eq!(p.len(), 1);
        let x = &p[0].samples;
        assert!(x[72_400..77_600].iter().all(|v| *v == 0));
        assert!(x[78_500..79_500].iter().any(|v| *v > 7000));
    }

    #[test]
    fn sound_lost_while_switching_ptt_does_not_spoil_the_next_period() {
        // How many silent samples are within the signals of each period.
        let holes = |late: &dyn Fn(usize) -> f64| -> Vec<usize> {
            let mut s = Slicer::new(Mode::Ft8);
            let p = listen(&mut s, 24_000, 1_800_000_000_000.0, 45, late);
            assert_eq!(p.len(), 3);
            let quiet = |p: &Period| {
                let pairs = p.samples[6_000..160_000].windows(4);
                pairs.filter(|w| w.iter().all(|v| *v == 0)).count()
            };
            p.iter().map(quiet).collect()
        };
        let jitter = |k: usize| (k * 7 % 5) as f64 * 9.0;
        // PTT on at 0 s and off at 13.7 s: 66 ms are gone each time.
        let ptt = |k: usize| 66.0 * ((k > 4) as u8 + (k > 548) as u8) as f64;
        assert_eq!(holes(&ptt)[1..], [0, 0]);
        assert_eq!(holes(&|k| ptt(k) + jitter(k))[1..], [0, 0]);
        // Late for 0.8 s, then all of it comes: nothing was lost.
        let slow = |k: usize| if (700..732).contains(&k) { 90.0 } else { 0.0 };
        assert_eq!(holes(&|k| slow(k) + jitter(k)), [0, 0, 0]);
    }

    #[test]
    fn a_tone_survives_every_rate_and_high_ones_do_not_fold_back() {
        for rate in [8_000, 12_000, 24_000, 44_100, 48_000] {
            let level = |hz: f64| {
                let mut r = Resampler::new(rate);
                let mut out = Vec::new();
                for i in 0..rate as usize {
                    let v = 8000.0 * (TAU * hz * i as f64 / rate as f64).sin();
                    r.push(v as f32, |s| out.push(s));
                }
                assert!(out.len().abs_diff(12_000) <= 1, "{rate}: {}", out.len());
                let mid = &out[2_000..10_000];
                (mid.iter().map(|v| (v * v) as f64).sum::<f64>() / 8_000.0).sqrt()
            };
            let want = 8000.0 / 2f64.sqrt();
            for hz in [300.0, 1500.0, 3000.0] {
                assert!((level(hz) / want - 1.0).abs() < 0.03, "{rate} Hz: {hz}");
            }
            if rate > 20_000 {
                assert!(level(9_000.0) < want / 100.0, "{rate}");
            }
        }
    }

    #[test]
    fn messages_are_read() {
        let show = |t: &str| {
            let h = Heard::parse(t);
            let s = |o: Option<String>| o.unwrap_or("-".into());
            format!(
                "{}{} {} {}",
                if h.cq { "CQ " } else { "" },
                s(h.call),
                s(h.to),
                s(h.grid)
            )
        };
        for (text, want) in [
            ("CQ DL1ABC JN58", "CQ DL1ABC - JN58"),
            ("CQ DX K1ABC FN42", "CQ K1ABC - FN42"),
            ("CQ POTA W1AW/P", "CQ W1AW/P - -"),
            ("CQ PJ4/K1ABC", "CQ PJ4/K1ABC - -"),
            ("K1ABC DL1ABC JN58", "DL1ABC K1ABC JN58"),
            ("K1ABC DL1ABC R-12", "DL1ABC K1ABC -"),
            ("K1ABC DL1ABC RR73", "DL1ABC K1ABC -"),
            ("<PJ4/K1ABC> DL1ABC 73", "DL1ABC PJ4/K1ABC -"),
            ("<...> DL1ABC +03", "DL1ABC - -"),
            ("K1ABC <...> RR73", "- - -"),
            ("TNX BOB 73 GL", "- - -"),
            ("CQ", "- - -"),
            ("", "- - -"),
        ] {
            assert_eq!(show(text), want, "{text}");
        }
    }

    #[test]
    fn knows_calls_that_cannot_be() {
        for c in [
            "DL1ABC",
            "K1A",
            "EA8/DL1ABC",
            "S57ABC",
            "E51ABC",
            "3DA0RS",
            "9A1A",
            "DL65DARC",
            "2E0ABC",
            "OE3XYZ/P",
            "R9FT",
            "1A0KM",
            "4X4AA",
            "A41AB",
        ] {
            assert!(plausible(c), "{c}");
        }
        for c in [
            "0F1ZYI/P", "QA1ABC", "1B2CD", "D1", "DLABC", "DL1", "DL1ABCDE", "33A1B",
        ] {
            assert!(!plausible(c), "{c}");
        }
    }
}
