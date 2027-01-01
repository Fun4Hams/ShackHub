// SPDX-License-Identifier: GPL-3.0-or-later
//! What the skimmers share: cutting a radio's signal stream (TCI IQ) into
//! narrow slices, and finding out from the text who is sending.
//! `cw_skimmer.rs` and `rtty_skimmer.rs` do the rest.

use crate::ft8::plausible;
use crate::rtty::Setup;
use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

/// A station is forgotten after this many seconds.
pub(crate) const FORGET_S: f64 = 180.0;

/// Finds the stations of one mode in a signal stream.
pub trait Skimmer: Send {
    fn rate(&self) -> u32;
    /// True about once a second: there may be news. `center` is the
    /// frequency in the middle of what the radio sends.
    fn push(&mut self, samples: Vec<Complex32>, center: f64) -> bool;
    /// Where the receiver is tuned to: that is always read, on every band.
    fn tuned(&mut self, dial: f64);
    /// Whether there is a part of a band for this mode in what the radio sends.
    fn listens(&self) -> bool;
    /// From where to where it looks for signals, in Hz. Empty for receive sound.
    fn covers(&self) -> Vec<(f64, f64)>;
    /// How many signals are read now.
    fn signals(&self) -> usize;
    /// Who was heard, by frequency.
    fn stations(&self) -> Vec<Station>;
    /// Signals that can be read but name nobody, by frequency. Their `call`
    /// is empty.
    fn unnamed(&self) -> Vec<Station> {
        Vec::new()
    }
    /// Like `push`, with the sound of a receiver at `place`, for a skimmer
    /// made for that.
    fn push_sound(&mut self, samples: &mut dyn Iterator<Item = f32>, place: Place) -> bool;
    /// What the station sends that the radio is tuned to; RTTY only from sound.
    fn reading(&self) -> Option<&Reading>;
    /// How the station sends RTTY that the radio is tuned to.
    fn set_up(&mut self, _: Setup) {}
}

/// How the sound of a receiver belongs to frequencies.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// What the radio shows.
    pub dial: f64,
    /// The tone of a station on the frequency the radio shows; None in SSB.
    pub pitch: Option<f64>,
    /// Higher frequencies are lower tones.
    pub lower: bool,
}

impl Place {
    /// In CW the dial is where the station sends, in SSB where the carrier
    /// would be.
    pub(crate) fn hz(&self, tone: f64) -> f64 {
        let off = tone - self.pitch.unwrap_or(0.0);
        self.dial + if self.lower { -off } else { off }
    }
}

/// The signal a radio is tuned to, read along.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Reading {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wpm: Option<u32>,
    pub snr: i32,
    /// RTTY with the tones the wrong way round.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reverse: Option<bool>,
    /// It sends like RTTY, but no text, see `Station`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unreadable: bool,
    /// Which signal `text` is of, if it can change between several.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<Origin>,
}

/// Lets a page hide what was sent before, also of signals that it does not
/// show now. Positions count all characters of a signal.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Origin {
    pub signal: u64,
    /// The position of the first character of the text.
    pub start: usize,
    /// Where the words of each signal end that are complete.
    pub ends: BTreeMap<u64, usize>,
}

/// A station that was heard.
#[derive(Debug, Clone, Serialize)]
pub struct Station {
    pub call: String,
    pub hz: f64,
    /// The speed of a CW station.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wpm: Option<u32>,
    /// How an RTTY station sends.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rtty: Option<Setup>,
    /// dB above the noise in 500 Hz.
    pub snr: i32,
    /// It called CQ, or for a contest.
    pub cq: bool,
    /// Seconds since it was last heard.
    pub age: u32,
    /// What it sent last.
    pub text: String,
    /// It sends like RTTY, but no text: encrypted, or with another speed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unreadable: bool,
}

/// Where a tone can be in a radio's receive sound, in Hz.
const AUDIO: std::ops::RangeInclusive<f64> = 150.0..=3600.0;

/// What a receiver hears is at most so far from the frequency it shows.
const HEARS: f64 = 3_500.0;
/// An extra part around it is so wide on both sides, so that tuning a little
/// does not begin a new one, in which all signals would be lost.
const EXTRA: f64 = 2.0 * HEARS;

/// How the signal is cut into slices.
pub(crate) struct Cut {
    /// Rows a second.
    pub frames: f32,
    /// Length of the window in rows.
    pub window: usize,
    pub shape: fn(f32) -> f32,
    /// Width of a slice in Hz. Narrower than the window can tell apart is fine.
    pub slice: f64,
    /// Seconds that are kept to notice new signals.
    pub keep: f32,
    /// In receive sound: so many slices around each one on both sides tell
    /// its noise, and which of them from the quietest to the loudest.
    pub quiet: (usize, f32),
    /// In receive sound: what is weaker than a signal nearby by this factor
    /// is part of it.
    pub skirt: f32,
    /// Where the mode is used, in kHz.
    pub parts: &'static [(f64, f64)],
}

/// What tuning the radio did to what was known.
pub(crate) enum Moved {
    No,
    /// Another part of the band: nothing of it is of use now.
    Away,
    /// The same signals are in other slices. The new slice of each old one.
    Within(Vec<Option<usize>>),
}

/// The band in slices over time.
pub(crate) struct Band {
    cut: Cut,
    pub rate: u32,
    mirror: bool,
    /// Receive sound instead of IQ: frequencies are those one hears.
    audio: bool,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    hop: usize,
    samples: Vec<Complex32>,
    /// The next row starts at this sample.
    at: usize,
    work: Vec<Complex32>,
    center: f64,
    /// The middle of a part of its own, where the receiver is tuned to.
    extra: Option<f64>,
    /// It changed.
    recut: bool,
    /// Frequency and line of the FFT of each slice.
    pub slices: Vec<(f64, usize)>,
    pub rows: VecDeque<Vec<f32>>,
    /// Of each slice, over some time.
    pub noise: Vec<f32>,
    frame: u64,
}

impl Band {
    /// `mirror`: the radio sends the frequencies the wrong way round.
    pub fn new(cut: Cut, rate: u32, mirror: bool) -> Self {
        let hop = (rate as f32 / cut.frames).round().max(1.0) as usize;
        let long = hop * cut.window;
        let window = (0..long)
            .map(|i| (cut.shape)(std::f32::consts::TAU * i as f32 / long as f32))
            .collect();
        let n = ((rate as f64 / cut.slice).round() as usize).max(long);
        Band {
            cut,
            rate,
            mirror,
            audio: false,
            fft: FftPlanner::new().plan_fft_forward(n),
            window,
            hop,
            samples: Vec::new(),
            at: 0,
            work: Vec::new(),
            center: f64::NAN,
            extra: None,
            recut: false,
            slices: Vec::new(),
            rows: VecDeque::new(),
            noise: Vec::new(),
            frame: 0,
        }
    }

    /// For receive sound, as real numbers.
    pub fn audio(cut: Cut, rate: u32) -> Self {
        Band {
            audio: true,
            ..Self::new(cut, rate, false)
        }
    }

    /// New samples, and whether the radio was tuned before them.
    pub fn feed(&mut self, samples: Vec<Complex32>, center: f64) -> Moved {
        self.samples.drain(..self.at.min(self.samples.len()));
        self.at = 0;
        let moved = if center != self.center || self.recut {
            self.tune(center)
        } else {
            Moved::No
        };
        self.samples.extend(samples);
        moved
    }

    /// The parts of the bands in what the radio sends, in Hz.
    pub fn covers(&self) -> Vec<(f64, f64)> {
        if self.audio {
            return Vec::new();
        }
        let near = |a: &(f64, usize), b: &(f64, usize)| b.0 - a.0 < 1000.0;
        let parts = self.slices.chunk_by(near);
        parts.map(|p| (p[0].0, p[p.len() - 1].0)).collect()
    }

    /// The receiver is tuned to this frequency. What it hears is always read.
    pub fn include(&mut self, dial: f64) {
        let mut parts = self.cut.parts.iter();
        let inside = parts.any(|(a, b)| a * 1000.0 <= dial - HEARS && dial + HEARS <= b * 1000.0);
        let near = |x: f64| (dial - x).abs() <= EXTRA - HEARS;
        if !inside && !self.extra.is_some_and(near) {
            self.extra = Some(dial);
            self.recut = true;
        }
    }

    /// What comes next is from another frequency.
    pub fn retune(&mut self) {
        self.center = f64::NAN;
    }

    fn tune(&mut self, center: f64) -> Moved {
        let (old, was) = (std::mem::take(&mut self.slices), self.center);
        self.center = center;
        self.recut = false;
        self.cut_slices();
        match self.keep(&old, was) {
            Some(to) => Moved::Within(to),
            None => {
                self.samples.clear();
                self.rows.clear();
                self.noise = vec![0.0; self.slices.len()];
                Moved::Away
            }
        }
    }

    /// Without CTUN a radio moves its whole signal with every turn of the
    /// dial. Most of what was there still is, in other slices. None: too
    /// little of it is left.
    fn keep(&mut self, old: &[(f64, usize)], was: f64) -> Option<Vec<Option<usize>>> {
        if self.audio || was.is_nan() || old.is_empty() || self.slices.is_empty() {
            return None;
        }
        let half = self.width() / 2.0;
        let nearest = |all: &[(f64, usize)], hz: f64| {
            let i = all.partition_point(|(x, _)| *x < hz - half);
            all.get(i).filter(|(x, _)| *x <= hz + half).map(|_| i)
        };
        let from: Vec<Option<usize>> = self.slices.iter().map(|s| nearest(old, s.0)).collect();
        if from.iter().flatten().count() * 2 < self.slices.len() {
            return None;
        }
        // What is new has the noise of its surroundings until it was heard.
        let mut noise: Vec<f32> = (from.iter())
            .map(|i| i.map_or(0.0, |i| self.noise[i]))
            .collect();
        for i in 1..noise.len() {
            if from[i].is_none() {
                noise[i] = noise[i - 1];
            }
        }
        for i in (1..noise.len()).rev() {
            if from[i - 1].is_none() && noise[i - 1] == 0.0 {
                noise[i - 1] = noise[i];
            }
        }
        for row in &mut self.rows {
            let new = from.iter().zip(&noise);
            *row = new.map(|(i, n)| i.map_or(*n, |i| row[i])).collect();
        }
        self.noise = noise;
        // The samples that wait, as if they had come from the new center.
        let way = if self.mirror { -1.0 } else { 1.0 };
        let turn = way * std::f64::consts::TAU * (was - self.center) / self.rate as f64;
        let n = self.samples.len() as f64;
        for (i, s) in self.samples.iter_mut().enumerate() {
            let p = (turn * (i as f64 - n)) % std::f64::consts::TAU;
            *s *= Complex32::from_polar(1.0, p as f32);
        }
        Some(old.iter().map(|s| nearest(&self.slices, s.0)).collect())
    }

    fn cut_slices(&mut self) {
        let center = self.center;
        let n = self.fft.len() as i64;
        let width = self.rate as f64 / n as f64;
        if self.audio {
            self.slices = (0..n / 2)
                .map(|i| (i as f64 * width, i as usize))
                .filter(|(hz, _)| AUDIO.contains(hz))
                .collect();
            return;
        }
        // The edges are weak and may be of the other side.
        let half = (n as f64 * 0.46) as i64;
        self.slices = (-half..=half)
            .map(|i| (center + i as f64 * width, if self.mirror { -i } else { i }))
            .filter(|(hz, _)| {
                let mut parts = self.cut.parts.iter();
                parts.any(|(a, b)| (a * 1000.0..=b * 1000.0).contains(hz))
                    || self.extra.is_some_and(|x| (hz - x).abs() <= EXTRA)
            })
            .map(|(hz, i)| (hz, i.rem_euclid(n) as usize))
            .collect();
    }

    /// Makes the next row. False if there are not enough samples.
    pub fn next(&mut self) -> bool {
        let Some(part) = self.samples.get(self.at..self.at + self.window.len()) else {
            return false;
        };
        self.frame += 1;
        self.at += self.hop;
        if self.slices.is_empty() {
            return true;
        }
        self.work.clear();
        self.work
            .extend(part.iter().zip(&self.window).map(|(s, w)| s * w));
        self.work.resize(self.fft.len(), Complex32::default());
        self.fft.process(&mut self.work);
        let mut row = if self.full() {
            self.rows.pop_front().unwrap_or_default()
        } else {
            Vec::new()
        };
        row.clear();
        row.extend(self.slices.iter().map(|(_, i)| self.work[*i].norm_sqr()));
        self.rows.push_back(row);
        true
    }

    /// Whether there is enough to look for signals.
    pub fn full(&self) -> bool {
        self.rows.len() >= (self.cut.frames * self.cut.keep) as usize
    }

    /// Whether a second is over with this row.
    pub fn second(&self) -> Option<u64> {
        let long = self.cut.frames as u64;
        self.frame.is_multiple_of(long).then(|| self.frame / long)
    }

    pub fn now(&self) -> f64 {
        self.frame as f64 / self.cut.frames as f64
    }

    /// The average strength of each slice. Also measures the noise.
    pub fn measure(&mut self) -> Vec<f32> {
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
        if self.audio {
            self.measure_audio(&mean);
            return mean;
        }
        // The noise is what most slices around have, even on a busy band.
        let step = (500.0 / self.cut.slice) as usize;
        let side = (1750.0 / self.cut.slice) as usize;
        let mut part = Vec::new();
        for from in (0..n).step_by(step) {
            let to = (from + step).min(n);
            part.clear();
            part.extend_from_slice(&mean[from.saturating_sub(side)..(to + side).min(n)]);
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
        mean
    }

    /// A receive filter lets only some slices through, so each one is
    /// measured by itself: between dits and dahs there is only noise. A tone
    /// of RTTY is hardly ever off, but there is noise right beside it.
    fn measure_audio(&mut self, mean: &[f32]) {
        let n = self.slices.len();
        let quiet: Vec<f32> = (0..n)
            .map(|i| {
                let mut all: Vec<f32> = self.rows.iter().map(|r| r[i]).collect();
                let k = all.len() / 4;
                // A quarter of noise is below 0.288 of its mean.
                *all.select_nth_unstable_by(k, f32::total_cmp).1 / 0.288
            })
            .collect();
        let around = |i: usize| {
            let (side, which) = self.cut.quiet;
            let mut part = quiet[i.saturating_sub(side)..(i + side + 1).min(n)].to_vec();
            let k = (part.len() as f32 * which) as usize;
            *part.select_nth_unstable_by(k, f32::total_cmp).1
        };
        let new: Vec<f32> = (0..n).map(around).collect();
        // Outside the filter there is nothing but what leaks and distortion.
        let mut sorted = new.clone();
        sorted.sort_by(f32::total_cmp);
        let least = sorted[n * 9 / 10] * 0.03;
        for (i, (x, new)) in self.noise.iter_mut().zip(new).enumerate() {
            let near = &mean[i.saturating_sub(24)..(i + 25).min(n)];
            let loud = near.iter().fold(0.0f32, |a, m| a.max(*m));
            let new = new.max(least).max(loud * self.cut.skirt).max(1e-12);
            *x = if *x == 0.0 { new } else { *x * 0.8 + new * 0.2 };
        }
    }

    pub fn is_audio(&self) -> bool {
        self.audio
    }

    /// Rows a second.
    pub fn frames(&self) -> f32 {
        self.cut.frames
    }

    /// Of a slice, in Hz.
    pub fn width(&self) -> f64 {
        self.rate as f64 / self.fft.len() as f64
    }

    /// The frequency of a peak between the slices.
    pub fn exact(&self, mean: &[f32], i: usize) -> f64 {
        if i == 0 || i + 1 >= mean.len() {
            return self.slices[i].0;
        }
        let l = |k: usize| mean[k].max(f32::MIN_POSITIVE).ln() as f64;
        let (a, b, c) = (l(i - 1), l(i), l(i + 1));
        let off = 0.5 * (a - c) / (a - 2.0 * b + c).min(-1e-9);
        self.slices[i].0 + off.clamp(-0.5, 0.5) * self.width()
    }
}

/// The last characters.
pub(crate) fn end(text: &str, count: usize) -> &str {
    let from = text.char_indices().rev().nth(count - 1);
    from.map_or(text, |(i, _)| &text[i..])
}

/// Who was heard, and when.
#[derive(Default)]
pub(crate) struct Heard(HashMap<String, (Station, f64)>);

impl Heard {
    /// Of a callsign that was also read in part, such as EA4A for EA4AOC,
    /// only all of it is kept.
    pub fn add(&mut self, s: Station, now: f64) {
        let near = |o: &Station| (o.hz - s.hz).abs() < 40.0;
        let longer = |o: &(Station, f64)| {
            near(&o.0) && o.0.call.len() > s.call.len() && o.0.call.contains(&s.call)
        };
        if self.0.values().any(longer) {
            return;
        }
        self.0
            .retain(|call, o| *call == s.call || !near(&o.0) || !s.call.contains(call.as_str()));
        self.0.insert(s.call.clone(), (s, now));
    }

    pub fn get(&self, call: &str) -> Option<&(Station, f64)> {
        self.0.get(call)
    }

    pub fn forget(&mut self, now: f64) {
        self.0.retain(|_, (_, at)| now - *at < FORGET_S);
    }

    pub fn list(&self, now: f64) -> Vec<Station> {
        let mut all: Vec<Station> = self
            .0
            .values()
            .map(|(s, at)| Station {
                age: (now - at) as u32,
                ..s.clone()
            })
            .collect();
        all.sort_by(|a, b| a.hz.total_cmp(&b.hz));
        all
    }
}

/// What one signal has sent, and who that may be.
#[derive(Default)]
pub(crate) struct Talk {
    pub text: String,
    /// The last words, the newest last.
    words: VecDeque<String>,
    calls: HashMap<String, Call>,
    /// The points that the last word brought.
    gained: u32,
    /// So much at the end of the text may still be split into other words.
    open: usize,
    /// Characters that `shorten` took away.
    pub dropped: usize,
    /// Words came since `news` was asked.
    fresh: bool,
    /// Who sends, if it takes more than whole words to tell, and whether it
    /// is a CQ.
    glued: Option<(String, bool)>,
}

/// Longer than this it is no word that is still going on, but something that
/// is read without gaps.
const LONG_WORD: usize = 15;

#[derive(Default)]
struct Call {
    points: u32,
    /// It came after DE, CQ and the like: this one is sending.
    sends: bool,
    cq: bool,
}

impl Talk {
    /// The callsigns that are sending, and whether they call CQ.
    pub fn senders(&self) -> impl Iterator<Item = (&String, bool)> {
        let words = self.words.iter().rev().filter(|w| !w.is_empty());
        let recent: Vec<&String> = words.take(4).collect();
        self.calls
            .iter()
            .filter(move |(call, c)| c.sends && c.points >= 3 && recent.contains(call))
            .map(|(call, c)| (call, c.cq))
            .chain(self.glued.as_ref().map(|(call, cq)| (call, *cq)))
    }

    /// Only the end is shown.
    pub fn shorten(&mut self, to: usize) {
        if let Some((cut, _)) = self.text.char_indices().rev().nth(to - 1) {
            self.text.drain(..cut);
            self.dropped += cut;
        }
    }

    /// Whether words came since the last time. Noise makes none.
    pub fn news(&mut self) -> bool {
        std::mem::take(&mut self.fresh)
    }

    /// The position after the last word, without one that is still going on.
    pub fn end(&self) -> usize {
        let word = self.text.rfind(' ').map_or(0, |i| i + 1);
        let done = if self.text.len() - word > LONG_WORD {
            self.text.len()
        } else {
            word
        };
        self.dropped + done
    }

    /// Adds words that have ended, and then shows `open`: words that may still
    /// change.
    pub fn split(&mut self, ended: &[String], open: &[String]) {
        self.text.truncate(self.text.len() - self.open);
        for w in ended {
            self.text.push_str(w);
            self.space();
        }
        let from = self.text.len();
        for (i, w) in open.iter().enumerate() {
            let last = i + 1 == open.len();
            if last || !is_noise(w) {
                self.text.push_str(w);
                self.text.push_str(if last { "" } else { " " });
            }
        }
        self.open = self.text.len() - from;
    }

    /// A word has ended.
    pub fn space(&mut self) {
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

    /// The transmission has ended. Whoever is named next may be someone else.
    pub fn pause(&mut self) {
        self.space();
        if self.words.back().is_some_and(|w| !w.is_empty()) {
            self.words.push_back(String::new());
        }
    }

    fn words(&mut self, words: Vec<String>) {
        self.fresh |= !words.is_empty();
        for w in words {
            let gained = std::mem::take(&mut self.gained);
            if gained > 0 && is_report(&w) {
                // `TEST DL1ABC 599`: this one is being answered.
                if let Some(call) = self.words.back() {
                    if let Some(c) = self.calls.get_mut(call) {
                        c.points = c.points.saturating_sub(gained);
                        if c.points == 0 {
                            self.calls.remove(call);
                        }
                    }
                }
            }
            if plausible(&w) && w.len() <= 12 {
                let mut before = self.words.iter().rev().skip_while(|x| **x == w);
                let first = before.next().map_or("", |x| x);
                let second = before.next().map_or("", |x| x);
                // `CQ DX`, `CQ TEST`, `CQ UP`.
                let sends =
                    BEFORE.contains(&first) || (second == "CQ" && (1..=4).contains(&first.len()));
                let cq = sends
                    && self
                        .words
                        .iter()
                        .rev()
                        .take(6)
                        .any(|x| matches!(x.as_str(), "CQ" | "TEST" | "QRZ"));
                let again = self.words.back() == Some(&w);
                let c = self.calls.entry(w.clone()).or_default();
                self.gained = if sends { 2 } else { again as u32 };
                c.points += self.gained;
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
            if self.words.len() > 16 {
                self.words.pop_front();
            }
        }
        self.glued = None;
        if let Some((call, cq)) = self.glued() {
            // `EA4A OC`: whole words tell only a part of it.
            let part = |c: &String| *c != call && call.contains(c.as_str());
            if self.senders().all(|(c, _)| part(c)) {
                self.calls.retain(|c, _| !part(c));
                self.glued = Some((call, cq));
            }
        }
    }

    /// Finds `DEI1G IS I1 GIS` and `EIZ0ABC IZ0ABC`: a callsign that comes at
    /// least twice in the last words, wherever the gaps are, first after DE,
    /// CQ and the like.
    fn glued(&self) -> Option<(String, bool)> {
        // Of each callsign: how often, the fewest gaps in it, whether it
        // sends, how many characters ago it came last, and how often a word
        // ended with it.
        let mut all: BTreeMap<&str, (usize, usize, bool, usize, usize)> = BTreeMap::new();
        // No callsign goes on after a pause.
        let words: Vec<&str> = self.words.iter().map(|w| w.as_str()).collect();
        let parts: Vec<(String, Vec<usize>)> = words
            .split(|w| w.is_empty())
            .map(|part| {
                let mut at = 0;
                let ends = part.iter().map(|w| {
                    at += w.len();
                    at
                });
                (part.concat(), ends.collect())
            })
            .collect();
        let mut after: usize = parts.iter().map(|p| p.0.len()).sum();
        for (text, ends) in &parts {
            let mut from = 0;
            while from < text.len() {
                for to in from + 4..=(from + 6).min(text.len()) {
                    let call = &text[from..to];
                    if !usual(call) {
                        continue;
                    }
                    let gaps = ends.iter().filter(|e| (from + 1..to).contains(*e)).count();
                    // `DE I1GIS` is not EI1GIS.
                    let before = &text[..from];
                    if call.starts_with('E') && before.ends_with('D') {
                        continue;
                    }
                    // `EA4A OC` may be a longer one, and `LY7T L` that one and a
                    // scrap: only if it was also read in one piece it counts.
                    let whole = |w: &str| self.words.iter().any(|x| x.contains(w));
                    let mut inside = ends.iter().filter(|e| (from + 1..to).contains(*e));
                    if inside.any(|e| usual(&text[from..*e])) && !whole(call) {
                        continue;
                    }
                    let next = ends.iter().position(|e| *e == to).and_then(|i| {
                        let end = *ends.get(i + 1)?;
                        Some(&text[from..end])
                    });
                    if next.is_some_and(|all| usual(all) && whole(all)) {
                        continue;
                    }
                    // One wrong character before it, if that is not its first.
                    let stray = from.checked_sub(1).filter(|i| !usual(&text[*i..to]));
                    let sends = BEFORE[..4].iter().any(|w| before.ends_with(w))
                        || stray.is_some_and(|i| text[..i].ends_with("DE"));
                    let asked = ["5NN", "599"].iter().any(|r| text[to..].starts_with(r));
                    let c = all.entry(call).or_insert((0, gaps, false, 0, 0));
                    c.0 += !asked as usize;
                    c.1 = c.1.min(gaps);
                    c.2 |= sends;
                    c.3 = after - to;
                    c.4 += ends.contains(&to) as usize;
                }
                from += 1;
            }
            after -= text.len();
        }
        let (call, _) = all
            .into_iter()
            .filter(|(_, (count, _, sends, ago, whole))| {
                *count >= 2 && *sends && *ago < 24 && whole * 2 >= *count
            })
            // A part of a callsign comes at least as often as all of it.
            .max_by_key(|(call, (count, gaps, ..))| 10 * count + 11 * call.len() - 12 * gaps)?;
        let cq = ["CQ", "TEST", "QRZ"];
        let cq = parts.iter().any(|(t, _)| cq.iter().any(|w| t.contains(w)));
        Some((call.to_string(), cq))
    }
}

/// Whether it looks like most callsigns: up to three letters at the end.
pub(crate) fn usual(call: &str) -> bool {
    let last = call.rfind(|c: char| c.is_ascii_digit());
    let letters = |s: &str| s.bytes().all(|b| b.is_ascii_uppercase());
    last.is_some_and(|i| (1..=3).contains(&(call.len() - i - 1)) && letters(&call[i + 1..]))
        && call.is_ascii()
        && !call.ends_with("5NN")
        && plausible(call)
}

/// Words before the callsign of the one who sends.
const BEFORE: [&str; 5] = ["DE", "CQ", "TEST", "QRZ", "TU"];

/// A report or a serial number.
fn is_report(word: &str) -> bool {
    word == "5NN" || (word.len() >= 3 && word.as_bytes()[0].is_ascii_digit() && !plausible(word))
}

/// Single dits and the like, as noise in a pause makes them, or a word that
/// is mostly unreadable.
fn is_noise(word: &str) -> bool {
    if word.matches('*').count() * 2 > word.len() {
        return true;
    }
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

/// Random numbers with a normal distribution.
#[cfg(test)]
pub(crate) fn noise(seed: &mut u64) -> f32 {
    let mut u = || {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 11) as f32 / (1u64 << 53) as f32
    };
    let (a, b) = (u().max(1e-9), u());
    (-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos()
}

/// What a radio with a filter from `low` to `high` lets one hear, with
/// AGC, a little distortion, and 16 bit.
#[cfg(test)]
pub(crate) fn passed(low: f64, high: f64, rate: u32, s: Vec<Complex32>) -> Vec<f32> {
    let n = s.len().next_power_of_two();
    let mut planner = rustfft::FftPlanner::new();
    let mut x = s;
    let len = x.len();
    x.resize(n, Complex32::default());
    planner.plan_fft_forward(n).process(&mut x);
    for (i, v) in x.iter_mut().enumerate() {
        let hz = i as f64 * rate as f64 / n as f64;
        if !(low..=high).contains(&hz) {
            *v = Complex32::default();
        }
    }
    planner.plan_fft_inverse(n).process(&mut x);
    x[..len].iter().map(|v| v.re / n as f32).collect()
}

/// As a radio sends it: not louder than it can be, and not quite clean.
#[cfg(test)]
pub(crate) fn filtered(low: f64, high: f64, rate: u32, s: Vec<Complex32>) -> Vec<f32> {
    let mut level = 0.0f32;
    passed(low, high, rate, s)
        .into_iter()
        .map(|v| {
            level = (level * 0.99995).max(v.abs()).max(1e-4);
            let v = v / level * 0.3;
            let v = v + 0.01 * v * v;
            (v * 32_767.0).round() / 32_768.0
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn who_is_sending() {
        // `|` is a pause.
        let who = |text: &str| {
            let mut t = Talk::default();
            for _ in 0..3 {
                for w in text.split(' ') {
                    if w == "|" {
                        t.pause();
                    } else {
                        t.text.push_str(w);
                        t.space();
                    }
                }
            }
            let mut who: Vec<String> = t.senders().map(|(c, _)| c.clone()).collect();
            who.sort();
            who.join(" ")
        };
        assert_eq!(who("CQ TEST R8WX TEST UC5D 292 53N55O TU R8WX"), "R8WX");
        assert_eq!(who("K1ABC 599 001 | TU W2TME CQ |"), "W2TME");
        assert_eq!(who("K1ABC 5NN 001 TU W2TME CQ"), "W2TME");
        assert_eq!(who("TU W2TME CQ | K1ABC K1ABC |"), "W2TME");
        assert_eq!(who("W2TME | K1ABC |"), "");
        // As real stations were read.
        for (text, call) in [
            ("CQ DEI1G IS I1 GIS CQ CQ CQ DEI1 GIS I1 GIS +", "I1GIS"),
            ("CQ CQ DE EIZ0LKW IIZ0L KW IZ0LKW PSE K |", "IZ0LKW"),
            ("CQCQADEEA3FM EA3FM TEA3FME EEUTK", "EA3FM"),
            ("CQ EQDE HB9GCE B9GCE HB9GCE PSE K |", "HB9GCE"),
            ("D*QDE DH2UAI DH2UAI K |", "DH2UAI"),
            ("CQ DE I1 GIS I1 GIS CQ", "I1GIS"),
            ("CQ DE EA4A OC EA4AOC EA4A OC K |", "EA4AOC"),
            ("TEST LY7T LY7T L TEST LY7T LD |", "LY7T"),
            ("CQ DE HA7I HA7I H K |", "HA7I"),
            ("CQ DE DL1 AB DL1 AB K |", "DL1AB"),
            ("CQ OK2PSC DE OK2 PSC K2PSC K |", "OK2PSC"),
            ("TEST SM5X 5NN |", ""),
            ("OK1ZEP OEK1ZEP | UR 5NN 5NN", ""),
            ("DR DE HANS UR RST 599 5NN NAME HANS", ""),
        ] {
            assert_eq!(who(text), call, "{text}");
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
