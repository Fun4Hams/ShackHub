// SPDX-License-Identifier: GPL-3.0-or-later
//! Recordings: puts the sound of the radio and of the microphone on one time
//! line, and reads and writes WAV files. What was recorded, where and when is
//! in the file itself, so a file can be moved or renamed.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom};

/// Sample rate of recordings: that of `audio::Packer`.
pub const RATE: u32 = 24_000;

/// Seconds kept in hand, to even out the network.
const LEAD: f64 = 0.3;
/// So far it may be off before the speed is changed.
const CALM: f64 = 0.1;
/// More than this is skipped after a hiccup.
const SPARE: f64 = 2.0;

/// One source on its way into a recording. Its clock is never quite that of
/// this computer, so it is played a touch faster or slower where needed.
pub struct Track {
    rate: u32,
    samples: VecDeque<f32>,
    /// Behind the second sample, 0..1.
    phase: f64,
    running: bool,
    /// Seconds in hand, smoothed.
    ahead: f64,
}

impl Default for Track {
    fn default() -> Self {
        Track {
            rate: RATE,
            samples: VecDeque::new(),
            phase: 0.0,
            running: false,
            ahead: LEAD,
        }
    }
}

impl Track {
    /// Add a packet of `audio::Packer`. Returns its loudest sample.
    pub fn push(&mut self, packet: &[u8]) -> f32 {
        let Some((head, data)) = packet.split_at_checked(4) else {
            return 0.0;
        };
        let rate = u32::from_le_bytes(head.try_into().unwrap());
        if !(4_000..=192_000).contains(&rate) {
            return 0.0;
        }
        if rate != self.rate {
            *self = Track {
                rate,
                ..Default::default()
            };
        }
        let mut top = 0f32;
        self.samples.extend(data.as_chunks::<2>().0.iter().map(|b| {
            let s = i16::from_le_bytes(*b) as f32 / 32_768.0;
            top = top.max(s.abs());
            s
        }));
        top
    }

    /// Seconds in hand.
    pub fn len(&self) -> f64 {
        self.samples.len() as f64 / self.rate as f64
    }

    pub fn is_empty(&self) -> bool {
        self.samples.len() < 4
    }

    /// The next samples at `RATE`; silence where there are none. `last`: no
    /// more comes, so there is nothing to wait for.
    pub fn fill(&mut self, out: &mut [f32], last: bool) {
        out.fill(0.0);
        let now = self.len();
        if !self.running {
            if now < LEAD && !last {
                return;
            }
            (self.running, self.ahead) = (true, now);
        }
        if now > LEAD + SPARE && !last {
            let skip = self.samples.len() - (LEAD * self.rate as f64) as usize;
            self.samples.drain(..skip);
            self.ahead = LEAD;
        }
        self.ahead += (now - self.ahead) * 0.1;
        let off = self.ahead - LEAD;
        let faster = if off.abs() < CALM || last {
            0.0
        } else {
            (off * 0.02).clamp(-0.005, 0.005)
        };
        let step = self.rate as f64 / RATE as f64 * (1.0 + faster);
        for o in out {
            if self.is_empty() {
                self.running = false;
                return;
            }
            let s = |i: usize| self.samples[i];
            *o = between([s(0), s(1), s(2), s(3)], self.phase as f32);
            self.phase += step;
            let whole = (self.phase as usize).min(self.samples.len());
            self.phase -= whole as f64;
            self.samples.drain(..whole);
        }
    }
}

/// A smooth curve through four samples, at `x` between the middle two.
fn between([a, b, c, d]: [f32; 4], x: f32) -> f32 {
    b + 0.5 * x * (c - a + x * (2.0 * a - 5.0 * b + 4.0 * c - d + x * (3.0 * (b - c) + d - a)))
}

/// Change the sample rate of a whole piece.
pub fn resample(from: u32, samples: &[f32], to: u32) -> Vec<f32> {
    let step = from as f64 / to.max(1) as f64;
    let at = |i: isize| {
        let i = usize::try_from(i).ok();
        i.and_then(|i| samples.get(i)).copied().unwrap_or(0.0)
    };
    (0..(samples.len() as f64 / step) as usize)
        .map(|n| {
            let x = n as f64 * step;
            let i = x as isize;
            let four = [at(i - 1), at(i), at(i + 1), at(i + 2)];
            between(four, (x - i as f64) as f32)
        })
        .collect()
}

/// What a channel of a recording has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Radio,
    Microphone,
}

/// What ShackHub knows about a recording.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Info {
    /// When it began, Unix time.
    pub time: u64,
    /// One for each channel. Empty: the file came from elsewhere.
    pub sides: Vec<Side>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub radio: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hz: Option<f64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mode: String,
}

impl Info {
    /// Such as `2026-12-31 0152Z ftx1 14250 kHz USB`.
    pub fn title(&self) -> String {
        let (day, time) = crate::qso::utc(self.time);
        let mut t = format!("{}-{}-{} {}Z", &day[..4], &day[4..6], &day[6..], &time[..4]);
        if !self.radio.is_empty() {
            t += &format!(" {}", self.radio);
        }
        if let Some(hz) = self.hz {
            t += &format!(" {} kHz", (hz / 10.0).round() / 100.0);
        }
        if !self.mode.is_empty() {
            t += &format!(" {}", self.mode);
        }
        t
    }
}

/// The characters every system takes in a file name.
pub fn file_name(title: &str) -> String {
    let ok = |c: char| c.is_alphanumeric() || " .-_+()&,'".contains(c);
    let t: String = title
        .chars()
        .map(|c| if ok(c) { c } else { '_' })
        .take(100)
        .collect();
    let t = t.trim_matches([' ', '.']);
    format!("{}.wav", if t.is_empty() { "Recording" } else { t })
}

/// Everything in front of the samples (16 bit) of a WAV file. Its length does
/// not depend on `bytes`, that of the samples.
pub fn header(rate: u32, channels: u16, info: &Info, bytes: u32) -> Vec<u8> {
    let mut list = b"INFO".to_vec();
    let note = serde_json::to_string(info).unwrap_or_default();
    for (id, text) in [(b"ISFT", "ShackHub"), (b"ICMT", note.as_str())] {
        let mut t = text.as_bytes().to_vec();
        t.push(0);
        list.extend(id);
        list.extend((t.len() as u32).to_le_bytes());
        t.resize(t.len().next_multiple_of(2), 0);
        list.extend(t);
    }
    let mut h = b"RIFF".to_vec();
    h.extend((4 + 24 + 8 + list.len() as u32 + 8 + bytes).to_le_bytes());
    h.extend(b"WAVEfmt ");
    h.extend(16u32.to_le_bytes());
    h.extend(1u16.to_le_bytes());
    h.extend(channels.to_le_bytes());
    h.extend(rate.to_le_bytes());
    h.extend((rate * channels as u32 * 2).to_le_bytes());
    h.extend((channels * 2).to_le_bytes());
    h.extend(16u16.to_le_bytes());
    h.extend(b"LIST");
    h.extend((list.len() as u32).to_le_bytes());
    h.extend(list);
    h.extend(b"data");
    h.extend(bytes.to_le_bytes());
    h
}

/// Where the samples of a WAV file are.
#[derive(Debug, Clone, PartialEq)]
pub struct Wav {
    pub rate: u32,
    pub channels: u16,
    pub start: u64,
    pub bytes: u64,
    pub info: Option<Info>,
}

impl Wav {
    /// The error says why ShackHub can't use the file.
    pub fn read(f: &mut (impl Read + Seek)) -> Result<Wav, String> {
        let gone = |e: io::Error| format!("The file can't be read: {e}");
        let end = f.seek(SeekFrom::End(0)).map_err(gone)?;
        f.rewind().map_err(gone)?;
        let mut head = [0; 12];
        let whole = f.read_exact(&mut head).is_ok();
        if !whole || &head[..4] != b"RIFF" || &head[8..] != b"WAVE" {
            return Err("This is no WAV file".into());
        }
        let (mut format, mut info) = (None, None);
        let mut at = 12;
        while at + 8 <= end {
            f.seek(SeekFrom::Start(at)).map_err(gone)?;
            let mut h = [0; 8];
            f.read_exact(&mut h).map_err(gone)?;
            let size = u32::from_le_bytes(h[4..].try_into().unwrap()) as u64;
            at += 8;
            let mut short = || -> Result<Vec<u8>, String> {
                let mut b = Vec::new();
                f.take(size.min(65_536)).read_to_end(&mut b).map_err(gone)?;
                Ok(b)
            };
            match &h[..4] {
                b"fmt " => format = Some(short()?),
                b"LIST" => info = info.or(note(&short()?)),
                b"data" => {
                    let b = format.ok_or("The WAV file is damaged")?;
                    let (rate, channels) =
                        pcm16(&b).ok_or("ShackHub needs WAV files with 16 bit, mono or stereo")?;
                    let frame = channels as u64 * 2;
                    let bytes = size.min(end - at) / frame * frame;
                    return Ok(Wav {
                        rate,
                        channels,
                        start: at,
                        bytes,
                        info,
                    });
                }
                _ => {}
            }
            at += size.next_multiple_of(2);
        }
        Err("The WAV file has no sound".into())
    }

    pub fn seconds(&self) -> f64 {
        self.bytes as f64 / (self.rate as f64 * self.channels as f64 * 2.0)
    }

    /// Radio and microphone are both to be heard at full level, while the two
    /// sides of any other stereo sound are nearly the same.
    pub fn gain(&self) -> f32 {
        match &self.info {
            Some(i) if i.sides.len() == 2 => 2.0,
            _ => 1.0,
        }
    }
}

/// Rate and channels, if it is a format ShackHub reads.
fn pcm16(b: &[u8]) -> Option<(u32, u16)> {
    let word = |i: usize| Some(u16::from_le_bytes([*b.get(i)?, *b.get(i + 1)?]));
    let kind = match word(0)? {
        0xFFFE => word(24)?, // the longer form of the header
        k => k,
    };
    let rate = word(4)? as u32 | (word(6)? as u32) << 16;
    let channels = word(2)?;
    let ok = kind == 1
        && word(14)? == 16
        && (1..=2).contains(&channels)
        && (4_000..=192_000).contains(&rate);
    ok.then_some((rate, channels))
}

fn note(list: &[u8]) -> Option<Info> {
    let mut rest = list.strip_prefix(b"INFO")?;
    while let Some((h, more)) = rest.split_at_checked(8) {
        let size = u32::from_le_bytes(h[4..].try_into().unwrap()) as usize;
        let text = more.get(..size)?;
        if &h[..4] == b"ICMT" {
            let end = text.iter().position(|b| *b == 0).unwrap_or(size);
            return serde_json::from_slice(&text[..end]).ok();
        }
        rest = more.get(size.next_multiple_of(2)..)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn packet(rate: u32, from: usize, count: usize) -> Vec<u8> {
        let mut p = rate.to_le_bytes().to_vec();
        for i in from..from + count {
            let s = (i as f64 * 1000.0 / rate as f64 * std::f64::consts::TAU).sin();
            p.extend(((s * 16_000.0) as i16).to_le_bytes());
        }
        p
    }

    /// `real` is the rate the source really has.
    fn run(rate: u32, real: f64, seconds: usize) -> Vec<f32> {
        let (mut t, mut sent, mut out) = (Track::default(), 0, Vec::new());
        for tick in 1..=seconds * 10 {
            let due = (tick as f64 * real / 10.0) as usize;
            t.push(&packet(rate, sent, due - sent));
            sent = due;
            if tick > 3 {
                let mut b = [0.0; RATE as usize / 10];
                t.fill(&mut b, false);
                out.extend(b);
            }
        }
        out
    }

    fn rises(s: &[f32]) -> usize {
        s.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count()
    }

    #[test]
    fn a_track_has_no_gaps_whatever_the_clocks_do() {
        for (rate, real) in [
            (24_000, 24_000.0),
            (24_000, 24_010.0),
            (24_000, 23_990.0),
            (44_100, 44_100.0),
            (8_000, 8_003.0),
        ] {
            let out = run(rate, real, 600);
            let hz = rises(&out) as f64 / (out.len() as f64 / RATE as f64);
            assert!((hz - 1000.0).abs() < 1.5, "{rate} {real}: {hz}");
            // A gap or a jump would be a silence or a step.
            let quiet = out.windows(24).any(|w| w.iter().all(|s| s.abs() < 0.2));
            assert!(!quiet, "{rate} {real}");
            let step = out.windows(2).map(|w| (w[1] - w[0]).abs());
            let step = step.fold(0.0, f32::max);
            assert!(step < 0.15, "{rate} {real}: {step}");
        }
    }

    #[test]
    fn a_track_is_silent_when_nothing_comes_and_goes_on() {
        let mut t = Track::default();
        let mut b = [1.0; 2400];
        t.fill(&mut b, false);
        assert_eq!(b, [0.0; 2400]);
        t.push(&packet(24_000, 0, 4800));
        t.fill(&mut b, false);
        assert_eq!(b, [0.0; 2400]); // not enough in hand
        t.push(&packet(24_000, 4800, 4800));
        t.fill(&mut b, false);
        assert!(b[100..].iter().any(|s| *s > 0.4));
        // The end: all of it.
        let mut rest = vec![0.0; 24_000];
        t.fill(&mut rest, true);
        let n = rest.iter().rposition(|s| *s != 0.0).unwrap();
        assert!((7_190..7_200).contains(&n), "{n}");
        // Far too much after a hiccup.
        t.push(&packet(24_000, 0, 24_000 * 5));
        t.fill(&mut b, false);
        assert!(t.len() < 0.4);
        assert_eq!(t.push(&[1, 2]), 0.0);
        assert_eq!(t.push(&[0; 40]), 0.0);
    }

    #[test]
    fn a_whole_piece_changes_its_rate() {
        let s: Vec<f32> = (0..24_000)
            .map(|i| (i as f32 / 24.0 * std::f32::consts::TAU).sin())
            .collect();
        let out = resample(24_000, &s, 48_000);
        assert_eq!(out.len(), 48_000);
        assert!((998..=1001).contains(&rises(&out)));
        assert!(resample(24_000, &[], 48_000).is_empty());
    }

    fn info() -> Info {
        Info {
            time: 1_798_681_872,
            sides: vec![Side::Radio, Side::Microphone],
            radio: "ftx1".into(),
            hz: Some(14_250_000.0),
            mode: "USB".into(),
        }
    }

    #[test]
    fn files_say_what_they_are() {
        let mut f = header(24_000, 2, &info(), 400);
        let start = f.len() as u64;
        f.resize(f.len() + 400, 7);
        assert_eq!(
            u32::from_le_bytes(f[4..8].try_into().unwrap()) as usize,
            f.len() - 8
        );
        let w = Wav::read(&mut Cursor::new(&f)).unwrap();
        assert_eq!(
            (w.rate, w.channels, w.start, w.bytes),
            (24_000, 2, start, 400)
        );
        assert_eq!(w.info, Some(info()));
        assert_eq!(w.gain(), 2.0);
        // Cut off in the middle of a frame.
        f.truncate(f.len() - 101);
        let w = Wav::read(&mut Cursor::new(&f)).unwrap();
        assert_eq!(w.bytes, 296);
        for n in 0..start as usize {
            assert!(Wav::read(&mut Cursor::new(&f[..n])).is_err(), "{n}");
        }
    }

    #[test]
    fn other_wav_files_are_read_too() {
        let mut f = header(48_000, 1, &Info::default(), 0);
        f[24..28].copy_from_slice(&44_100u32.to_le_bytes());
        f.extend([1; 10]);
        let read = |f: &[u8]| Wav::read(&mut Cursor::new(f));
        // The length was never written: there is no sound.
        assert_eq!(read(&f).unwrap().bytes, 0);
        assert_eq!(read(&f).unwrap().rate, 44_100);
        f[34] = 24;
        assert!(read(&f).unwrap_err().contains("16 bit"));
        assert!(read(b"ID3 something else").unwrap_err().contains("no WAV"));
        assert!(note(b"INFOICMT\xff\xff\xff\xffabc").is_none());
    }

    #[test]
    fn names_are_safe() {
        assert_eq!(
            file_name(&info().title()),
            "2026-12-31 0151Z ftx1 14250 kHz USB.wav"
        );
        assert_eq!(file_name("../../etc/passwd"), "_.._etc_passwd.wav");
        assert_eq!(file_name(" .. "), "Recording.wav");
        assert_eq!(file_name("Grüße: QSO?"), "Grüße_ QSO_.wav");
    }
}
