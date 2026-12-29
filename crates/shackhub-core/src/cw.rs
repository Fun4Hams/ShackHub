// SPDX-License-Identifier: GPL-3.0-or-later
//! Reads the Morse code of many stations at once, from the strength of each
//! narrow slice of a band over time (`cw_skimmer.rs` makes the slices).
//!
//! `decode` weighs all ways to divide a stretch of signal into dits, dahs and
//! gaps, and takes the most likely one. Weak signals gain from that, as no
//! moment has to be judged on its own.

/// Strengths a second.
pub const FRAMES: f32 = 187.5;
/// Frames overlap: so much of each one is new.
const NEW: f32 = 0.45;
/// A single frame can speak only so strongly for or against a tone.
const MOST: f32 = 4.0;

const MORSE: &[(&str, char)] = &[
    (".-", 'A'),
    ("-...", 'B'),
    ("-.-.", 'C'),
    ("-..", 'D'),
    (".", 'E'),
    ("..-.", 'F'),
    ("--.", 'G'),
    ("....", 'H'),
    ("..", 'I'),
    (".---", 'J'),
    ("-.-", 'K'),
    (".-..", 'L'),
    ("--", 'M'),
    ("-.", 'N'),
    ("---", 'O'),
    (".--.", 'P'),
    ("--.-", 'Q'),
    (".-.", 'R'),
    ("...", 'S'),
    ("-", 'T'),
    ("..-", 'U'),
    ("...-", 'V'),
    (".--", 'W'),
    ("-..-", 'X'),
    ("-.--", 'Y'),
    ("--..", 'Z'),
    ("-----", '0'),
    (".----", '1'),
    ("..---", '2'),
    ("...--", '3'),
    ("....-", '4'),
    (".....", '5'),
    ("-....", '6'),
    ("--...", '7'),
    ("---..", '8'),
    ("----.", '9'),
    ("-..-.", '/'),
    ("..--..", '?'),
    (".-.-.-", '.'),
    ("--..--", ','),
    ("-...-", '='),
    (".-.-.", '+'),
];

/// Dits and dahs of a character.
pub fn morse(c: char) -> Option<&'static str> {
    let c = c.to_ascii_uppercase();
    MORSE.iter().find(|m| m.1 == c).map(|m| m.0)
}

fn letter(code: &str) -> char {
    MORSE.iter().find(|m| m.0 == code).map_or('*', |m| m.1)
}

/// ln I0(x), the shape of the strength of a tone in noise.
pub(crate) fn ln_i0(x: f32) -> f32 {
    if x < 3.75 {
        let t = (x / 3.75).powi(2);
        (1.0 + t
            * (3.515_623 + t * (3.089_943 + t * (1.206_749 + t * (0.265_973 + t * 0.036_077)))))
            .ln()
    } else {
        x - 0.5 * (std::f32::consts::TAU * x).ln() + (1.0 + 0.125 / x).ln()
    }
}

/// How much each frame speaks for a tone: above 0 for, below against.
/// `power` is in multiples of the noise. Nothing as weak as `quiet` is taken
/// for a tone, such as noise in the pauses of a loud station.
pub fn evidence(power: &[f32], quiet: f32) -> Vec<f32> {
    // The strength of the tone now, as signals fade: the loud part of about
    // a second around each frame.
    let step = 24;
    let half = (FRAMES * 0.6) as usize;
    let mut part = Vec::new();
    let level: Vec<f32> = (0..power.len().div_ceil(step))
        .map(|i| {
            let at = i * step;
            part.clear();
            part.extend_from_slice(&power[at.saturating_sub(half)..(at + half).min(power.len())]);
            let k = part.len() * 4 / 5;
            *part.select_nth_unstable_by(k, f32::total_cmp).1
        })
        .collect();
    let of = |i: usize| level[(i / step).min(level.len() - 1)];
    power
        .iter()
        .enumerate()
        .map(|(i, p)| {
            // Never so weak that noise looks like a tone.
            let s = (of(i) - 1.0).max(3.0).max(quiet);
            ((ln_i0(2.0 * (s * p).sqrt()) - s) * NEW).clamp(-MOST, MOST)
        })
        .collect()
}

/// A character and where it ended.
#[derive(Debug, Clone, PartialEq)]
pub struct Char {
    pub c: char,
    /// The frame after its last tone.
    pub end: usize,
    /// A word ends here.
    pub space: bool,
    /// Frames of silence after it, as far as it is known.
    pub gap: usize,
    /// How sure it is, per frame of its tones; about 1 and more is good.
    pub sure: f32,
}

#[derive(Debug, Clone, Default)]
pub struct Decoded {
    pub chars: Vec<Char>,
    /// Frames of a dit.
    pub dit: f32,
    /// How well it all fits, per frame. Noise is near 0.
    pub fit: f32,
}

impl Decoded {
    pub fn text(&self) -> String {
        let mut s = String::new();
        for c in &self.chars {
            s.push(c.c);
            if c.space {
                s.push(' ');
            }
        }
        s
    }
}

/// How much worse, per frame, something is that is no text.
const UNLIKELY: f32 = 1.0;

/// How many frames are no text. Slow code, read as if it was three times as
/// fast, fits: its dits are dahs, and its dahs mostly too. But hardly any text
/// has several letters without a dit, only `T`, `M`, `O` and `0`.
fn no_text(parts: &Pieces) -> usize {
    let mut bad = 0;
    // The letters without a dit until now: how many, their dahs, and where.
    let (mut letters, mut dahs, mut from, mut to) = (0, 0, 0, 0);
    let (mut sign, mut dit) = (0, false);
    let ends = parts.last().map(|p| (Kind::Word, p.2, p.2));
    for (kind, at, end) in parts.iter().copied().chain(ends) {
        match kind {
            Kind::Dit => dit = true,
            Kind::Dah => sign += 1,
            Kind::Inside => {}
            Kind::Letter | Kind::Word => {
                if !dit && sign > 0 {
                    (letters, dahs, to) = (letters + 1, dahs + sign, at);
                }
                // Something else came, or this is the end.
                if dit || end == at {
                    if letters >= 3 && dahs >= 5 {
                        bad += to - from;
                    }
                    (letters, dahs, from) = (0, 0, end);
                }
                (sign, dit) = (0, false);
            }
        }
    }
    bad
}

pub fn wpm(dit: f32) -> f32 {
    1.2 * FRAMES / dit
}

/// Dits, in frames, that are tried when the speed is not known: 11 to 48
/// words a minute.
pub fn speeds() -> Vec<f32> {
    let first = 1.2 * FRAMES / 48.0;
    (0..15).map(|i| first * 1.11f32.powi(i)).collect()
}

/// The most likely message, at the best of these speeds.
pub fn decode(evidence: &[f32], dits: &[f32]) -> Decoded {
    let mut sums = Vec::with_capacity(evidence.len() + 1);
    let mut sum = 0.0f32;
    sums.push(0.0);
    for e in evidence {
        sum += e;
        sums.push(sum);
    }
    let best = dits
        .iter()
        .map(|d| {
            let (score, parts) = path(&sums, *d);
            let score = score - UNLIKELY * no_text(&parts) as f32;
            ((score, parts), *d)
        })
        .max_by(|a, b| a.0 .0.total_cmp(&b.0 .0));
    let Some(((score, parts), dit)) = best else {
        return Decoded::default();
    };
    let mut out = read(&sums, &parts);
    out.dit = dit;
    out.fit = score / evidence.len().max(1) as f32;
    out
}

/// What a stretch of signal can be: a tone or not, dits long, how much that
/// varies by hand, and how often it comes (as a logarithm).
struct Part {
    tone: bool,
    dits: f32,
    spread: f32,
    often: f32,
    kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Dit,
    Dah,
    Inside,
    Letter,
    Word,
}

const PARTS: [Part; 5] = [
    Part {
        tone: true,
        dits: 1.0,
        spread: 0.2,
        often: -0.7,
        kind: Kind::Dit,
    },
    Part {
        tone: true,
        dits: 3.0,
        spread: 0.14,
        often: -0.7,
        kind: Kind::Dah,
    },
    Part {
        tone: false,
        dits: 1.0,
        spread: 0.24,
        often: -0.5,
        kind: Kind::Inside,
    },
    Part {
        tone: false,
        dits: 3.1,
        spread: 0.2,
        often: -1.2,
        kind: Kind::Letter,
    },
    Part {
        tone: false,
        dits: 7.0,
        spread: 0.3,
        often: -2.5,
        kind: Kind::Word,
    },
];

type Pieces = Vec<(Kind, usize, usize)>;

/// The best way through, and how good it is.
fn path(sums: &[f32], dit: f32) -> (f32, Pieces) {
    let n = sums.len() - 1;
    // Lengths of each part with their price, in frames.
    let lengths: Vec<Vec<(usize, f32)>> = PARTS
        .iter()
        .map(|p| {
            let mid = p.dits * dit;
            let (lo, hi) = (mid * (-2.4 * p.spread).exp(), mid * (2.4 * p.spread).exp());
            // A longer pause is found by waiting.
            let step = match p.kind {
                Kind::Word => ((mid / 12.0) as usize).max(1),
                _ => 1,
            };
            ((lo.ceil() as usize).max(1)..=hi as usize)
                .step_by(step)
                .map(|d| {
                    let off = (d as f32 / mid).ln() / p.spread;
                    (d, p.often - 0.5 * off * off)
                })
                .collect()
        })
        .collect();
    // The best score of all ways that end here with a tone, or without.
    const NONE: f32 = f32::MIN / 4.0;
    let mut best = [vec![NONE; n + 1], vec![NONE; n + 1]];
    let mut from = [vec![(0u8, 0u32); n + 1], vec![(0u8, 0u32); n + 1]];
    // Silence is worth what it says against a tone, a tone what it says for.
    best[0][0] = 0.0;
    best[1][0] = 0.0;
    for t in 1..=n {
        // A pause as long as it takes, for the price of a word gap.
        let wait = best[0][t - 1] - (sums[t] - sums[t - 1]);
        let going = from[0][t - 1].0 == 4 || t == 1 || best[0][t - 1] == NONE;
        if going && wait > best[0][t] {
            best[0][t] = wait;
            from[0][t] = if t == 1 { (4, 0) } else { from[0][t - 1] };
        }
        for (k, p) in PARTS.iter().enumerate() {
            let me = p.tone as usize;
            for (d, price) in &lengths[k] {
                // At the beginning it may already be going on.
                let Some(at) = t.checked_sub(*d) else { break };
                let was = best[1 - me][at];
                if was <= NONE / 2.0 {
                    continue;
                }
                let e = sums[t] - sums[at];
                let s = was + price + if p.tone { e } else { -e };
                if s > best[me][t] {
                    best[me][t] = s;
                    from[me][t] = (k as u8, at as u32);
                }
            }
        }
    }
    let mut me = (best[1][n] > best[0][n]) as usize;
    let score = best[me][n];
    let mut parts = Vec::new();
    let mut t = n;
    while t > 0 {
        let (k, at) = from[me][t];
        let at = at as usize;
        parts.push((PARTS[k as usize].kind, at, t));
        if at >= t {
            break;
        }
        t = at;
        me = 1 - me;
    }
    parts.reverse();
    (score, parts)
}

fn read(sums: &[f32], parts: &Pieces) -> Decoded {
    let mut out = Decoded::default();
    let (mut code, mut sure, mut len, mut end) = (String::new(), 0.0, 0, 0);
    let mut finish = |code: &mut String, sure: &mut f32, len: &mut usize, end, space, gap| {
        if !code.is_empty() {
            out.chars.push(Char {
                c: letter(code),
                end,
                space,
                gap,
                sure: *sure / (*len).max(1) as f32,
            });
        }
        code.clear();
        (*sure, *len) = (0.0, 0);
    };
    for (kind, from, to) in parts {
        let e = sums[*to] - sums[*from];
        match kind {
            Kind::Dit | Kind::Dah => {
                code.push(if *kind == Kind::Dit { '.' } else { '-' });
                (sure, len, end) = (sure + e, len + to - from, *to);
            }
            Kind::Inside => (sure, len) = (sure - e, len + to - from),
            Kind::Letter => finish(&mut code, &mut sure, &mut len, end, false, to - from),
            Kind::Word => finish(&mut code, &mut sure, &mut len, end, true, to - from),
        }
    }
    finish(&mut code, &mut sure, &mut len, end, false, 0);
    out
}

/// The shortest gap between two words, in dits, for someone who sends with
/// these gaps between letters and words: by hand they are often longer than
/// they should be. Also how far apart both kinds are, against how much each of
/// them varies. None if that can't be told.
pub fn word_gap(gaps: impl Iterator<Item = f32>) -> Option<(f32, f32)> {
    let mut all: Vec<f32> = gaps.map(f32::ln).collect();
    let n = all.len();
    if n < 12 {
        return None;
    }
    all.sort_by(f32::total_cmp);
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
    // Where the two groups are furthest apart. Words have two letters or more
    // on average.
    let at = |i: usize| {
        let (a, b) = (mean(&all[..i]), mean(&all[i..]));
        (i as f32 * (n - i) as f32 * (b - a).powi(2), a, b, i)
    };
    let best = (n / 2..n).map(at).max_by(|x, y| x.0.total_cmp(&y.0))?;
    let (_, a, b, i) = best;
    let vary = |v: &[f32], mean: f32| v.iter().map(|x| (x - mean).powi(2)).sum::<f32>();
    let vary = ((vary(&all[..i], a) + vary(&all[i..], b)) / n as f32).max(0.01);
    let gap = ((a + b) / 2.0).exp().clamp(4.2, 9.0);
    (b - a > 0.45).then(|| (gap, (b - a) / vary.sqrt()))
}

/// When the key is down: from and to, in dits. `loose` moves the edges as a
/// hand does.
pub fn keyed(text: &str, mut loose: impl FnMut() -> f32) -> Vec<(f32, f32)> {
    let mut at = 0.0;
    let mut out = Vec::new();
    for word in text.split_whitespace() {
        for c in word.chars().filter_map(morse) {
            for e in c.chars() {
                let len = if e == '.' { 1.0 } else { 3.0 } * (1.0 + loose());
                out.push((at, at + len));
                at += len + 1.0 + loose();
            }
            at += 2.0 * (1.0 + loose());
        }
        at += 4.0 * (1.0 + loose());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Normal random numbers.
    pub fn noise(mut seed: u64) -> impl FnMut() -> f32 {
        move || {
            let mut u = || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 11) as f32 / (1u64 << 53) as f32
            };
            let (a, b) = (u().max(1e-9), u());
            (-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos()
        }
    }

    /// Strengths of a message, smoothed as frames that overlap are.
    fn heard(text: &str, wpm: f32, db: f32, hand: f32, seed: u64) -> Vec<f32> {
        let dit = 1.2 * FRAMES / wpm;
        let mut r = noise(seed);
        let keys = keyed(text, || hand * r());
        let n = ((keys.last().unwrap().1 + 12.0) * dit) as usize;
        let a = 10f32.powf(db / 20.0);
        let mut re: Vec<f32> = vec![0.0; n];
        let mut im = vec![0.0; n];
        for (from, to) in keys {
            for v in &mut re[((from + 5.0) * dit) as usize..((to + 5.0) * dit) as usize] {
                *v = a;
            }
        }
        // Noise of power 1 after the smoothing.
        let w = [0.35f32, 0.75, 1.0, 0.75, 0.35];
        let (sum, sq): (f32, f32) = (w.iter().sum(), w.iter().map(|x| x * x).sum());
        let s = sum / sq.sqrt() / 2f32.sqrt();
        for i in 0..n {
            re[i] += s * r();
            im[i] += s * r();
        }
        let smooth = |v: &[f32], i: usize| -> f32 {
            (0..5)
                .map(|k| w[k] * v[(i + k).saturating_sub(2).min(n - 1)])
                .sum::<f32>()
                / sum
        };
        (0..n)
            .map(|i| smooth(&re, i).powi(2) + smooth(&im, i).powi(2))
            .collect()
    }

    fn errors(a: &str, b: &str) -> usize {
        let b: Vec<char> = b.trim().chars().collect();
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, x) in a.trim().chars().enumerate() {
            let mut last = row[0];
            row[0] = i + 1;
            for (j, y) in b.iter().enumerate() {
                let new = (last + (x != *y) as usize)
                    .min(row[j] + 1)
                    .min(row[j + 1] + 1);
                last = row[j + 1];
                row[j + 1] = new;
            }
        }
        row[b.len()]
    }

    #[test]
    fn reads_clean_and_noisy_code_at_all_speeds() {
        let text = "CQ CQ DE DL1ABC DL1ABC PSE K";
        for (db, hand, allowed) in [(30.0, 0.0, 0), (15.0, 0.08, 1), (10.0, 0.05, 3)] {
            for wpm in [12.0, 18.0, 25.0, 32.0, 40.0] {
                let d = decode(&evidence(&heard(text, wpm, db, hand, 5), 0.0), &speeds());
                let e = errors(&d.text(), text);
                println!(
                    "{db} dB {wpm} wpm: {} ({e}) fit {:.2} {:.1}",
                    d.text(),
                    d.fit,
                    super::wpm(d.dit)
                );
                assert!(e <= allowed, "{db} dB, {wpm} wpm: {}", d.text());
                assert!((super::wpm(d.dit) / wpm - 1.0).abs() < 0.15);
            }
        }
    }

    #[test]
    fn noise_fits_nothing() {
        let mut r = noise(3);
        let p: Vec<f32> = (0..2000)
            .map(|_| (r().powi(2) + r().powi(2)) / 2.0)
            .collect();
        let d = decode(&evidence(&p, 0.0), &speeds());
        println!("{} {:.2}", d.text(), d.fit);
    }
}
