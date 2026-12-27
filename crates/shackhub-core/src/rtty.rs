// SPDX-License-Identifier: GPL-3.0-or-later
//! Reads RTTY: 45.45 baud, two tones 170 Hz apart, five bits a character.
//!
//! Like in `cw.rs`, all ways to divide a stretch of signal into characters
//! are weighed against each other, so that no start bit has to be found on
//! its own.

use crate::cw::ln_i0;

/// Rows in one bit.
pub const BIT: usize = 6;
/// Bits a second.
pub const BAUD: f32 = 1000.0 / 22.0;
/// Strengths a second.
pub const FRAMES: f32 = BAUD * BIT as f32;
/// How far the tones are apart, in Hz.
pub const SHIFT: f64 = 170.0;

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

/// How much each row speaks for the tone, against noise.
fn evidence(power: &[f32]) -> Vec<f32> {
    /// Stronger signals need not match the model any better.
    const MOST: f32 = 16.0;
    let mut out: Vec<f32> = power
        .iter()
        .zip(levels(power))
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
    let (m, s) = (evidence(&mark[..n]), evidence(&space[..n]));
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

/// The bits of a text, each as long as half a bit: true is the upper tone.
/// It begins with a few idle characters.
pub fn keyed(text: &str) -> Vec<bool> {
    let mut codes = vec![TO_LETTERS; 6];
    let mut figures = false;
    for c in text.bytes() {
        let find = |set: &[u8; 32]| set.iter().position(|x| *x == c).map(|i| i as u8);
        let (code, other) = match (find(LETTERS), find(FIGURES)) {
            (Some(l), Some(_)) => (l, figures),
            (Some(l), None) => (l, false),
            (None, Some(f)) => (f, true),
            _ => continue,
        };
        if other != figures {
            codes.push(if other { TO_FIGURES } else { TO_LETTERS });
            figures = other;
        }
        codes.push(code);
        figures &= code != SPACE;
    }
    let mut out = Vec::new();
    for c in codes {
        out.extend([false; 2]);
        out.extend((0..5).flat_map(|b| [c >> b & 1 == 1; 2]));
        out.extend([true; 3]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
