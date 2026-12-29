// SPDX-License-Identifier: GPL-3.0-or-later
//! Reads RTTY: two tones, five bits a character. Nearly everyone uses 45.45
//! baud and 170 Hz between the tones, see `Setup` for the others.
//!
//! Like in `cw.rs`, all ways to divide a stretch of signal into characters
//! are weighed against each other, so that no start bit has to be found on
//! its own.

use crate::cw::ln_i0;
use crate::state::Value;
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::LazyLock;

/// Rows in one bit.
pub const BIT: usize = 6;
/// Bits a second, usually. `decode` does not care: it only knows rows.
pub const BAUD: f32 = 1000.0 / 22.0;
/// Strengths a second.
pub const FRAMES: f32 = BAUD * BIT as f32;
/// How far the tones are apart, in Hz.
pub const SHIFT: f64 = 170.0;
/// The tones in the sound of a radio in LSB: there the lower one is the
/// upper one on air (mark), which is on between characters.
pub const MARK: f64 = 2125.0;
/// What can be chosen. The usual comes first.
pub const SPEEDS: [f64; 3] = [45.45, 50.0, 75.0];
pub const SHIFTS: [f64; 5] = [170.0, 200.0, 425.0, 450.0, 850.0];
/// Lower tones fit through the filter with a wide shift too.
pub const TONES: [f64; 2] = [MARK, 1275.0];

/// How a station sends RTTY, or how it is sent to it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Setup {
    pub baud: f64,
    pub shift: f64,
    /// The tones are the wrong way round.
    pub reverse: bool,
    /// The lower one of the two tones in the sound of a radio in LSB.
    #[serde(skip)]
    pub tone: f64,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            baud: SPEEDS[0],
            shift: SHIFTS[0],
            reverse: false,
            tone: TONES[0],
        }
    }
}

impl Setup {
    /// What is set for a radio: `get` has the values of `radio.x.rtty.…`.
    pub fn of<'a>(get: impl Fn(&str) -> Option<&'a Value>) -> Self {
        let mut s = Setup::default();
        for name in ["baud", "shift", "tone", "reverse"] {
            if let Some(v) = get(name) {
                // Only what fits gets into the state.
                let _ = s.set(name, v);
            }
        }
        s
    }

    /// Change one of them. The error says what is possible.
    pub fn set(&mut self, name: &str, v: &Value) -> Result<(), String> {
        fn pick(all: &[f64], v: &Value) -> Result<f64, String> {
            let near = |x: &&f64| v.as_f64().is_some_and(|v| (*x - v).abs() < 0.1);
            all.iter().find(near).copied().ok_or_else(|| {
                let all: Vec<String> = all.iter().map(f64::to_string).collect();
                format!("one of these is possible: {}", all.join(", "))
            })
        }
        match name {
            "baud" => self.baud = pick(&SPEEDS, v)?,
            "shift" => self.shift = pick(&SHIFTS, v)?,
            "tone" => self.tone = pick(&TONES, v)?,
            "reverse" => self.reverse = v.as_bool(),
            _ => return Err(format!("there is no {name}")),
        }
        Ok(())
    }

    /// Bits a second, exactly.
    pub fn speed(&self) -> f32 {
        if self.baud == SPEEDS[0] {
            BAUD
        } else {
            self.baud as f32
        }
    }
}

/// The part after `rtty.` if this key is one of `Setup`.
pub fn setting(key: &str) -> Option<&str> {
    let (radio, name) = key.split_once(".rtty.")?;
    (radio.starts_with("radio.") && matches!(name, "baud" | "shift" | "tone" | "reverse"))
        .then_some(name)
}

/// Longest text that is sent at once.
pub const LONGEST: usize = 200;

const LETTERS: &[u8; 32] = b"\0E\nA SIU\rDRJNFCKTZLWHYPQOBG\0MXV\0";
const FIGURES: &[u8; 32] = b"\x003\n- \x0787\r$4',!:(5\")2#6019?&\0./;\0";
const TO_FIGURES: u8 = 27;
const TO_LETTERS: u8 = 31;
const SPACE: u8 = 4;

/// Rows from one character to the next, and what is unusual about it: one,
/// one and a half, or two stop bits are.
const LONG: [(usize, f32); 7] = [
    (42, 1.0),
    (43, 1.0),
    (44, 0.2),
    (45, 0.0),
    (46, 0.2),
    (47, 0.7),
    (48, 0.2),
];

/// The code of a character.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Code {
    pub bits: u8,
    /// The row it began.
    pub start: usize,
    /// How sure the weakest bit is.
    pub sure: f32,
}

/// How strong a tone is when it is on, around each row: signals fade, and
/// each of the tones on its own.
fn levels(power: &[f32]) -> Vec<f32> {
    let step = 24;
    let half = (FRAMES * 0.5) as usize;
    let mut part = Vec::new();
    let level: Vec<f32> = (0..power.len().div_ceil(step))
        .map(|i| {
            let at = i * step;
            part.clear();
            part.extend_from_slice(&power[at.saturating_sub(half)..(at + half).min(power.len())]);
            // An idle station sends the lower tone only an eighth of the time.
            let k = part.len() * 23 / 25;
            *part.select_nth_unstable_by(k, f32::total_cmp).1
        })
        .collect();
    (0..power.len()).map(|i| level[i / step]).collect()
}

/// Makes the levels follow quick fading: one of the tones is always on, so
/// both together tell how strong the signal is just now.
fn follow(power: [&[f32]; 2], level: &mut [Vec<f32>; 2]) {
    /// Rows on each side: a bit at least, as it gets weak from one to the next.
    const AROUND: usize = 6;
    let n = power[0].len();
    // Summed up, to take averages quickly.
    let mut sum = Vec::with_capacity(n + 1);
    sum.push(0.0f64);
    for i in 0..n {
        let part = |k: usize| (power[k][i] / level[k][i].max(1.0)) as f64;
        sum.push(sum[i] + part(0) + part(1));
    }
    for i in 0..n {
        let (from, to) = (i.saturating_sub(AROUND), (i + AROUND + 1).min(n));
        let now = ((sum[to] - sum[from]) / (to - from) as f64) as f32;
        for l in level.iter_mut() {
            l[i] *= now.min(1.0);
        }
    }
}

/// How much each row speaks for the tone, against noise.
fn evidence(power: &[f32], level: &[f32]) -> Vec<f32> {
    /// Stronger signals need not match the model any better.
    const MOST: f32 = 16.0;
    let mut out: Vec<f32> = power
        .iter()
        .zip(level)
        .map(|(p, level)| {
            let s = (level - 1.0).max(3.0);
            let less = (MOST / s).min(1.0);
            let (s, p) = (s * less, p * less);
            ln_i0(2.0 * (s * p).sqrt()) - s
        })
        .collect();
    // The middle of a bit is between two rows.
    for i in 0..out.len().saturating_sub(1) {
        out[i] = 0.5 * (out[i] + out[i + 1]);
    }
    out
}

/// What was sent, and how much better that explains the signal than noise.
/// `mark` and `space` are the strengths of the two tones, in multiples of the
/// noise.
pub fn decode(mark: &[f32], space: &[f32]) -> (Vec<Code>, f32) {
    /// A way to explain the rows so far: how good it is, and its last code.
    type Way = (f32, Option<usize>);
    const NONE: Way = (f32::NEG_INFINITY, None);
    fn best(a: Way, b: Way) -> Way {
        if b.0 > a.0 {
            b
        } else {
            a
        }
    }
    let less = |w: Way, cost: f32| (w.0 - cost, w.1);
    let n = mark.len().min(space.len());
    let (mark, space) = (&mark[..n], &space[..n]);
    let mut level = [levels(mark), levels(space)];
    follow([mark, space], &mut level);
    let (m, s) = (evidence(mark, &level[0]), evidence(space, &level[1]));
    // Each code, and the one before it.
    let mut codes: Vec<(Code, Option<usize>)> = Vec::new();
    // A character has just ended, nobody sends, or only the upper tone.
    let mut ended = vec![NONE; n + 1];
    let mut quiet: Way = (0.0, None);
    let mut idle = NONE;
    for t in 0..n {
        let now = ended[t];
        let before = best(best(now, less(quiet, 3.0)), less(idle, 1.0));
        if t + 7 * BIT <= n {
            let middle = |bit: usize| t + bit * BIT + BIT / 2 - 1;
            let (first, last) = (middle(0), middle(6));
            let mut score = s[first] + m[last];
            let mut sure = (s[first] - m[first]).min(m[last] - s[last]);
            let mut bits = 0;
            for b in 0..5 {
                let k = middle(b + 1);
                score += m[k].max(s[k]) - std::f32::consts::LN_2;
                sure = sure.min((m[k] - s[k]).abs());
                bits |= ((m[k] > s[k]) as u8) << b;
            }
            let id = codes.len();
            let code = Code {
                bits,
                start: t,
                sure,
            };
            codes.push((code, before.1));
            for (long, cost) in LONG {
                if let Some(to) = ended.get_mut(t + long) {
                    *to = best(*to, (before.0 + score - cost, Some(id)));
                }
            }
        }
        quiet = best(quiet, less(now, 3.0));
        idle = best(idle, less(now, 1.0));
        idle.0 += m[t] / BIT as f32;
    }
    let end = best(best(ended[n], quiet), idle);
    let mut out = Vec::new();
    let mut at = end.1;
    while let Some((code, before)) = at.and_then(|i| codes.get(i)) {
        out.push(*code);
        at = *before;
    }
    out.reverse();
    (out, end.0)
}

/// Tells text from a signal with other bits, such as an encrypted one: there a
/// way to read characters is found too, but any character comes as often as
/// any other, and they do not follow one another evenly.
#[derive(Default)]
pub struct Sense {
    /// The last codes that were sure, each with the rows since the one before.
    codes: VecDeque<(u8, Option<usize>)>,
}

/// What is usually sent.
const USUAL: &str = "CQ CQ CQ DE DL1ABC DL1ABC K TEST K1XYZ 599 001 599 123 TU QRZ \
    THE NAME IS PETER AND MY QTH IS NEAR BERLIN, THANKS FOR THE REPORT, HW CPY? \
    WEATHER REPORT: NORTH SEA, SOUTHWEST 5 TO 6, LATER WEST 7, SHOWERS, SEA 3 METER. \
    DAS WETTER IST HEUTE GUT, WIND AUS NORDOST UM 4, ZEITWEISE REGEN 73 ES GL SK ";

impl Sense {
    /// So many codes tell enough.
    const LAST: usize = 100;
    const FEW: usize = 15;
    const ENOUGH: usize = 50;

    pub fn add(&mut self, code: &Code, before: Option<&Code>) {
        let since = before.map(|b| code.start.saturating_sub(b.start));
        self.codes.push_back((code.bits, since));
        if self.codes.len() > Self::LAST {
            self.codes.pop_front();
        }
    }

    /// How much more likely as text than by chance, for each code.
    fn likely(&self) -> f32 {
        static OFTEN: LazyLock<[f32; 32]> = LazyLock::new(|| {
            let codes = codes(USUAL, 0);
            let mut n = [0.5f32; 32];
            for c in &codes {
                n[*c as usize] += 1.0;
            }
            n.map(|n| (32.0 * n / (codes.len() as f32 + 16.0)).ln())
        });
        let sum: f32 = self
            .codes
            .iter()
            .map(|(c, _)| OFTEN[*c as usize & 31])
            .sum();
        sum / self.codes.len().max(1) as f32
    }

    /// How many follow the one before in the usual time of this station.
    fn even(&self) -> f32 {
        let all: Vec<usize> = self.codes.iter().filter_map(|(_, s)| *s).collect();
        let near = |x: usize| all.iter().filter(|y| y.abs_diff(x) <= 1).count();
        let most = (42..=48).map(near).max().unwrap_or(0);
        most as f32 / all.len().max(1) as f32
    }

    /// Whether it is text. None if that is not known yet.
    pub fn text(&self) -> Option<bool> {
        let n = self.codes.len();
        if n < Self::FEW {
            return None;
        }
        // The fewer there are, the more can be chance.
        let least = if n < Self::ENOUGH { 0.25 } else { 0.0 };
        if self.likely() > least || self.even() > 0.8 {
            return Some(true);
        }
        (n >= Self::ENOUGH).then_some(false)
    }
}

impl std::fmt::Debug for Sense {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let n = self.codes.len();
        write!(
            f,
            "{n} codes, likely {:.2}, even {:.2}",
            self.likely(),
            self.even()
        )
    }
}

/// Turns codes into characters.
#[derive(Debug, Default)]
pub struct Reader {
    figures: bool,
}

impl Reader {
    /// None for a code that only shifts. A new line is a space.
    pub fn read(&mut self, bits: u8) -> Option<char> {
        match bits {
            TO_FIGURES => self.figures = true,
            // Most programs send letters again after a space.
            TO_LETTERS | SPACE => self.figures = false,
            _ => {}
        }
        let set = if self.figures { FIGURES } else { LETTERS };
        match set[(bits & 31) as usize] {
            0 => None,
            b'\r' | b'\n' => Some(' '),
            c => Some(c as char),
        }
    }
}

/// The text with only what can be sent: capital letters, single spaces.
pub fn clean(text: &str) -> String {
    let known: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .map(|c| c.to_ascii_uppercase())
        .filter(|c| *c == ' ' || (c.is_ascii_graphic() && code(*c as u8).is_some()))
        .collect();
    let words: Vec<&str> = known.split(' ').filter(|w| !w.is_empty()).collect();
    words.join(" ")
}

/// The code of a character among the letters, and among the figures.
fn code(c: u8) -> Option<(Option<u8>, Option<u8>)> {
    let find = |set: &[u8; 32]| set.iter().position(|x| *x == c).map(|i| i as u8);
    let both = (find(LETTERS), find(FIGURES));
    (both != (None, None)).then_some(both)
}

/// The codes of a text, after some idle characters. Figures are announced
/// again after each space, as many programs go back to letters there.
fn codes(text: &str, idle: usize) -> Vec<u8> {
    let mut codes = vec![TO_LETTERS; idle];
    let mut figures = false;
    for c in text.bytes() {
        let (code, other) = match code(c) {
            Some((Some(l), Some(_))) => (l, figures),
            Some((Some(l), None)) => (l, false),
            Some((None, Some(f))) => (f, true),
            _ => continue,
        };
        if other != figures {
            codes.push(if other { TO_FIGURES } else { TO_LETTERS });
            figures = other;
        }
        codes.push(code);
        figures &= code != SPACE;
    }
    codes
}

/// The bits of a text, each as long as half a bit: true is the upper tone.
/// It begins with a few idle characters.
pub fn keyed(text: &str) -> Vec<bool> {
    halves(&codes(text, 6))
}

/// With one and a half stop bits.
fn halves(codes: &[u8]) -> Vec<bool> {
    let mut out = Vec::new();
    for c in codes {
        out.extend([false; 2]);
        out.extend((0..5).flat_map(|b| [c >> b & 1 == 1; 2]));
        out.extend([true; 3]);
    }
    out
}

/// The sound of a text for a radio in LSB. The upper tone alone comes first
/// and last, so that nothing is lost while the radio switches.
pub fn sound(text: &str, setup: &Setup, rate: u32) -> Vec<f32> {
    const BEFORE_S: f64 = 0.3;
    const AFTER_S: f64 = 0.4;
    /// The tones change over this part of a bit, to need less bandwidth.
    const GLIDE: f64 = 0.18;
    const FADE_S: f64 = 0.005;
    // On a line of its own, and with a space before what comes next.
    let bits = halves(&codes(&format!("\r\n{text} "), 2));
    let rate = rate as f64;
    let half = 0.5 / setup.speed() as f64;
    let long = BEFORE_S + bits.len() as f64 * half + AFTER_S;
    let n = (long * rate) as usize;
    let mark = |t: f64| {
        let at = (t - BEFORE_S) / half;
        at < 0.0 || bits.get(at as usize).is_none_or(|b| *b)
    };
    // 0 is the lower tone, 1 the higher one.
    let (mut tone, mut phase) = (f64::from(setup.reverse), 0.0f64);
    let step = 1.0 / (GLIDE * 2.0 * half * rate);
    (0..n)
        .map(|i| {
            let t = i as f64 / rate;
            let to = f64::from(mark(t) == setup.reverse);
            tone += (to - tone).clamp(-step, step);
            let soft = 0.5 - 0.5 * (std::f64::consts::PI * tone).cos();
            phase = (phase + (setup.tone + setup.shift * soft) / rate).fract();
            let edge = (t.min(long - t) / FADE_S).clamp(0.0, 1.0);
            (edge * (std::f64::consts::TAU * phase).sin()) as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_can_be_sent() {
        assert_eq!(clean(" cq  cq de dl1abc/p\nk "), "CQ CQ DE DL1ABC/P K");
        assert_eq!(clean("Tnx 599; ö*<73>"), "TNX 599; 73");
        assert_eq!(clean("\u{7}*"), "");
    }

    #[test]
    fn sound_stays_in_its_place() {
        let rate = 48_000;
        let s = sound("CQ TEST DL1ABC", &Setup::default(), rate);
        // 2 idle ones, a new line, 14 characters, 2 shifts and a space.
        let long = 0.7 + (2 + 2 + 14 + 2 + 1) as f64 * 7.5 / BAUD as f64;
        assert!((s.len() as f64 / rate as f64 - long).abs() < 0.01);
        assert!(s.iter().all(|x| x.abs() <= 1.0));
        // Power around a frequency, over the whole text.
        let power = |hz: f64| {
            let turn = std::f64::consts::TAU * hz / rate as f64;
            let part = 4800;
            let one = |c: &[f32]| {
                let (mut a, mut b) = (0.0, 0.0);
                for (i, x) in c.iter().enumerate() {
                    let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / part as f64).cos();
                    a += *x as f64 * w * (turn * i as f64).cos();
                    b += *x as f64 * w * (turn * i as f64).sin();
                }
                a * a + b * b
            };
            s.chunks_exact(part).map(one).sum::<f64>()
        };
        let mark = power(MARK);
        assert!(power(MARK + SHIFT) > mark * 0.05);
        for hz in [1600.0, 1800.0, 2620.0, 2820.0] {
            assert!(power(hz) < mark * 1e-4, "{hz}: {}", power(hz) / mark);
        }
    }

    #[test]
    fn quick_fading_loses_nothing() {
        let text = "CQ TEST DL1ABC DL1ABC CQ OK2XYZ 599 123 123 OK2XYZ";
        let bits = keyed(text);
        // Strong, and twice a second for a moment 16 dB weaker.
        let row = |on: bool| {
            let quiet = std::iter::repeat_n(0.7, 31);
            let sent = bits.iter().flat_map(|b| [*b == on; 3]).enumerate();
            let sent = sent.map(|(i, on)| {
                let turn = std::f32::consts::TAU * i as f32 / 68.0;
                let dip = 16.0 * (0.5 + 0.5 * turn.cos()).powi(3);
                if on {
                    300.0 * 10f32.powf(-dip / 10.0)
                } else {
                    0.7
                }
            });
            quiet.clone().chain(sent).chain(quiet).collect::<Vec<f32>>()
        };
        let mut r = Reader::default();
        let (codes, _) = decode(&row(true), &row(false));
        let got: String = codes.iter().filter_map(|c| r.read(c.bits)).collect();
        assert_eq!(got, text);
    }

    #[test]
    fn a_text_comes_back() {
        let text = "RYRY CQ TEST DL1ABC/P DL1ABC 599 001 001 K";
        let bits = keyed(text);
        // Not at the beginning of a row, and much weaker on one tone.
        let row = |on: bool, a: f32| {
            let quiet = std::iter::repeat_n(0.5, 31);
            let sent = bits
                .iter()
                .flat_map(move |b| [if *b == on { a } else { 0.7 }; 3]);
            quiet.clone().chain(sent).chain(quiet).collect::<Vec<f32>>()
        };
        let (codes, _) = decode(&row(true, 40.0), &row(false, 12.0));
        let mut r = Reader::default();
        let got: String = codes.iter().filter_map(|c| r.read(c.bits)).collect();
        assert_eq!(got, text);
        assert!(codes.iter().all(|c| c.sure > 3.0));
        // The other way round there is no sense in it.
        let (right, wrong) = (
            decode(&row(true, 40.0), &row(false, 12.0)).1,
            decode(&row(false, 12.0), &row(true, 40.0)).1,
        );
        assert!(right > wrong + 50.0, "{right} {wrong}");
    }
}
