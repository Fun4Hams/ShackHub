// SPDX-License-Identifier: GPL-3.0-or-later
//! Recordings of a radio's sound and of a page's microphone: WAV files in a
//! folder next to the profile (`profile.recordings`).

use crate::mic::READY_RATE;
use crate::opus::Reader;
use serde::Serialize;
use shackhub_core::audio::Packer;
use shackhub_core::recorder::{file_name, header, resample, Info, Side, Track, Wav, RATE};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// The longest recording.
pub const LONGEST: Duration = Duration::from_secs(4 * 3600);
/// The longest that goes on air.
const LONGEST_ON_AIR_S: f64 = 300.0;
/// Files that people may bring along: as much as the longest recording.
pub const LARGEST: u64 = 1_500_000_000;
/// The recording is this far behind, to have the sound of all sources.
const BEHIND: f64 = 0.35;

/// The folder. Files that are still written to are not in the list.
#[derive(Clone)]
pub struct Shelf {
    dir: PathBuf,
    busy: Arc<Mutex<BTreeSet<String>>>,
}

/// A recording, as pages see it. Its name is that of the file without
/// `.wav`.
#[derive(Debug, Serialize)]
pub struct Entry {
    pub name: String,
    pub seconds: f64,
    pub bytes: u64,
    #[serde(flatten)]
    pub info: Info,
}

fn not_there(name: &str) -> String {
    format!("There is no recording “{name}”")
}

impl Shelf {
    pub fn beside(profile: &Path) -> Self {
        Shelf {
            dir: profile.with_extension("recordings"),
            busy: Arc::default(),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn is_busy(&self, name: &str) -> bool {
        self.busy.lock().unwrap().contains(name)
    }

    /// The file of a recording. Only names that `file_name` makes: nothing
    /// outside the folder.
    pub fn path(&self, name: &str) -> Result<PathBuf, String> {
        if name.is_empty() || file_name(name) != format!("{name}.wav") {
            return Err(not_there(name));
        }
        Ok(self.dir.join(format!("{name}.wav")))
    }

    /// The latest first.
    pub fn all(&self) -> Result<Vec<Entry>, String> {
        let files = match std::fs::read_dir(&self.dir) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("cannot read {}: {e}", self.dir.display())),
        };
        let mut all: Vec<Entry> = files
            .flatten()
            .filter_map(|f| {
                let name = f.file_name().to_str()?.strip_suffix(".wav")?.to_string();
                // Files that came here by hand may have any name.
                if self.is_busy(&name) || self.path(&name).is_err() {
                    return None;
                }
                let mut file = File::open(f.path()).ok()?;
                let w = Wav::read(&mut file).ok()?;
                let mut info = w.info.clone().unwrap_or_default();
                if info.time == 0 {
                    let at = f.metadata().ok()?.modified().ok()?;
                    info.time = at.duration_since(UNIX_EPOCH).ok()?.as_secs();
                }
                Some(Entry {
                    name,
                    seconds: w.seconds(),
                    bytes: w.bytes,
                    info,
                })
            })
            .collect();
        all.sort_by(|a, b| (b.info.time, &a.name).cmp(&(a.info.time, &b.name)));
        Ok(all)
    }

    /// A new file. Its name is `title`, with a number if there is one already.
    fn create(&self, title: &str) -> Result<(File, String), String> {
        let failed = |e| format!("cannot write to {}: {e}", self.dir.display());
        std::fs::create_dir_all(&self.dir).map_err(failed)?;
        for n in 1..1000 {
            let t = match n {
                1 => title.to_string(),
                n => format!("{} {n}", title.chars().take(90).collect::<String>()),
            };
            let file = file_name(&t);
            let r = File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(self.dir.join(&file));
            match r {
                Ok(f) => {
                    let name = file.trim_end_matches(".wav").to_string();
                    self.busy.lock().unwrap().insert(name.clone());
                    return Ok((f, name));
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(failed(e)),
            }
        }
        Err("There are too many recordings with this name".into())
    }

    pub fn remove(&self, name: &str) -> Result<(), String> {
        if self.is_busy(name) {
            return Err("This one is still being recorded".into());
        }
        std::fs::remove_file(self.path(name)?).map_err(|e| match e.kind() {
            ErrorKind::NotFound => not_there(name),
            _ => format!("“{name}” was not deleted: {e}"),
        })
    }

    /// Returns the name it has now.
    pub fn rename(&self, name: &str, to: &str) -> Result<String, String> {
        let from = self.path(name)?;
        if self.is_busy(name) {
            return Err("This one is still being recorded".into());
        }
        if to.trim().is_empty() {
            return Err("A recording needs a name".into());
        }
        let file = file_name(to.trim());
        let new = file.trim_end_matches(".wav").to_string();
        if new == name {
            return Ok(new);
        }
        let path = self.path(&new)?;
        // Another file, not the same one in other letters.
        let same = new.to_lowercase() == name.to_lowercase();
        if path.exists() && !same {
            return Err(format!("There is a recording “{new}” already"));
        }
        std::fs::rename(from, path).map_err(|e| match e.kind() {
            ErrorKind::NotFound => not_there(name),
            _ => format!("“{name}” was not renamed: {e}"),
        })?;
        Ok(new)
    }

    /// Everything of a recording, ready to be transmitted.
    pub fn for_air(&self, name: &str) -> Result<Vec<f32>, String> {
        let name = name.strip_suffix(".wav").unwrap_or(name);
        let mut f = File::open(self.path(name)?).map_err(|_| not_there(name))?;
        let w = Wav::read(&mut f)?;
        if w.seconds() > LONGEST_ON_AIR_S {
            let most = LONGEST_ON_AIR_S / 60.0;
            return Err(format!("Only up to {most} minutes can go on air at once"));
        }
        let failed = |e| format!("“{name}” can't be read: {e}");
        f.seek(SeekFrom::Start(w.start)).map_err(failed)?;
        let mut b = Vec::new();
        f.take(w.bytes).read_to_end(&mut b).map_err(failed)?;
        let samples = b.as_chunks::<2>().0.iter();
        let samples = samples.map(|b| i16::from_le_bytes(*b) as f32 / 32_768.0);
        // Mixes the channels, and lowers a high rate.
        let mut packer = Packer::new(w.rate, w.channels as usize);
        let (mut rate, mut mono, gain) = (w.rate, Vec::new(), w.gain());
        let rest = std::iter::repeat_n(0.0, w.rate as usize / 10 * w.channels as usize);
        packer.push(samples.chain(rest), |p| {
            rate = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
            let s = p[4..].as_chunks::<2>().0.iter();
            mono.extend(s.map(|b| {
                let s = i16::from_le_bytes(*b) as f32 / 32_768.0;
                (s * gain).clamp(-1.0, 1.0)
            }));
        });
        if mono.is_empty() {
            return Err(format!("“{name}” is empty"));
        }
        Ok(resample(rate, &mono, READY_RATE))
    }

    /// A file that somebody brings along. Drop it, or `keep` it.
    pub fn import(&self, title: &str) -> Result<Import, String> {
        let title = title.trim();
        let title = title
            .get(..title.len().saturating_sub(4))
            .filter(|t| title[t.len()..].eq_ignore_ascii_case(".wav"))
            .unwrap_or(title);
        let (file, name) = self.create(title)?;
        Ok(Import {
            shelf: self.clone(),
            file,
            name,
            bytes: 0,
            kept: false,
        })
    }
}

pub struct Import {
    shelf: Shelf,
    file: File,
    name: String,
    bytes: u64,
    kept: bool,
}

impl Import {
    pub fn write(&mut self, part: &[u8]) -> Result<(), String> {
        self.bytes += part.len() as u64;
        if self.bytes > LARGEST {
            return Err("The file is too large".into());
        }
        let r = self.file.write_all(part);
        r.map_err(|e| format!("The file can't be saved: {e}"))
    }

    /// Returns its name, if it is a file that ShackHub can use.
    pub fn keep(mut self) -> Result<String, String> {
        let w = Wav::read(&mut self.file)?;
        if w.bytes == 0 {
            return Err("The file has no sound".into());
        }
        self.kept = true;
        Ok(self.name.clone())
    }
}

impl Drop for Import {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_file(self.shelf.dir.join(format!("{}.wav", self.name)));
        }
        self.shelf.busy.lock().unwrap().remove(&self.name);
    }
}

/// What a page shows while it records.
#[derive(Debug, Serialize, Default, PartialEq)]
pub struct Progress {
    pub seconds: f64,
    /// The loudest since the last time.
    pub radio: f32,
    pub microphone: f32,
}

/// A recording that is going on. It ends when it is dropped.
pub struct Recording {
    shelf: Shelf,
    file: File,
    name: String,
    info: Info,
    /// For each of `info.sides`.
    tracks: Vec<(Track, f32)>,
    reader: Reader,
    packer: Option<(u32, Packer)>,
    /// When the first sound came.
    start: Option<Instant>,
    /// Samples written, of each channel.
    written: u64,
    /// So many when the length was written into the file.
    noted: u64,
    failed: bool,
}

impl Recording {
    pub fn start(shelf: &Shelf, info: Info) -> Result<Self, String> {
        let (mut file, name) = shelf.create(&info.title())?;
        let sides = info.sides.len();
        let r = file.write_all(&header(RATE, sides as u16, &info, 0));
        let r = r.map_err(|e| format!("The recording can't be saved: {e}"));
        let me = Recording {
            shelf: shelf.clone(),
            file,
            name,
            info,
            tracks: (0..sides).map(|_| (Track::default(), 0.0)).collect(),
            reader: Reader::default(),
            packer: None,
            start: None,
            written: 0,
            noted: 0,
            failed: r.is_err(),
        };
        r.map(|()| me)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    fn add(&mut self, side: Side, packet: &[u8], now: Instant) {
        let at = self.info.sides.iter().position(|s| *s == side);
        if let Some((track, top)) = at.map(|i| &mut self.tracks[i]) {
            *top = top.max(track.push(packet));
            self.start.get_or_insert(now);
        }
    }

    /// A packet of `audio_stream`.
    pub fn radio(&mut self, packet: &[u8], now: Instant) {
        self.add(Side::Radio, packet, now);
    }

    /// A message with sound from a page, see `opus.rs`.
    pub fn microphone(&mut self, message: &[u8], now: Instant) {
        let Some((rate, samples)) = self.reader.samples(message) else {
            return;
        };
        if self.packer.as_ref().is_none_or(|(r, _)| *r != rate) {
            self.packer = Some((rate, Packer::new(rate, 1)));
        }
        let mut packets = Vec::new();
        if let Some((_, p)) = &mut self.packer {
            p.push(samples.into_iter(), |b| packets.push(b));
        }
        for p in packets {
            self.add(Side::Microphone, &p, now);
        }
    }

    pub fn seconds(&self) -> f64 {
        self.written as f64 / RATE as f64
    }

    pub fn progress(&mut self) -> Progress {
        let mut p = Progress {
            seconds: self.seconds(),
            ..Default::default()
        };
        for (side, (_, top)) in self.info.sides.iter().zip(&mut self.tracks) {
            let top = std::mem::take(top);
            match side {
                Side::Radio => p.radio = top,
                Side::Microphone => p.microphone = top,
            }
        }
        p
    }

    /// Write what is due. Call it several times a second.
    pub fn write(&mut self, now: Instant) -> Result<(), String> {
        let Some(start) = self.start else {
            return Ok(());
        };
        let due = now.saturating_duration_since(start).as_secs_f64() - BEHIND;
        let due = (due.max(0.0) * RATE as f64) as u64;
        let r = self.write_until(due, false);
        r.map_err(|e| {
            self.failed = true;
            format!("The recording ended, it can't be saved: {e}")
        })
    }

    fn write_until(&mut self, due: u64, last: bool) -> std::io::Result<()> {
        while self.written < due {
            let n = (due - self.written).min(RATE as u64) as usize;
            let mut sides = Vec::new();
            for (track, _) in &mut self.tracks {
                let mut b = vec![0.0; n];
                track.fill(&mut b, last);
                sides.push(b);
            }
            let mut out = Vec::with_capacity(n * sides.len() * 2);
            for i in 0..n {
                for s in &sides {
                    let v = (s[i].clamp(-1.0, 1.0) * 32_767.0) as i16;
                    out.extend(v.to_le_bytes());
                }
            }
            self.file.write_all(&out)?;
            self.written += n as u64;
        }
        // Now and then, so that a crash leaves a file that can be played.
        if self.written >= self.noted + 2 * RATE as u64 || last {
            let bytes = self.written * self.tracks.len() as u64 * 2;
            let h = header(RATE, self.tracks.len() as u16, &self.info, bytes as u32);
            self.file.rewind()?;
            self.file.write_all(&h)?;
            self.file.seek(SeekFrom::End(0))?;
            self.noted = self.written;
        }
        Ok(())
    }

    /// Whether there is anything in it.
    pub fn is_empty(&self) -> bool {
        self.start.is_none()
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if !self.failed && !self.is_empty() {
            let rest = self.tracks.iter().map(|(t, _)| t.len()).fold(0.0, f64::max);
            let due = self.written + (rest * RATE as f64) as u64;
            let _ = self.write_until(due, true);
        }
        if self.written == 0 {
            let _ = std::fs::remove_file(self.shelf.dir.join(format!("{}.wav", self.name)));
        }
        self.shelf.busy.lock().unwrap().remove(&self.name);
    }
}

/// `bytes=a-b` of a file with `size` bytes: the first and the last one.
/// None: no such part.
pub fn range(asked: &str, size: u64) -> Option<(u64, u64)> {
    let (a, b) = asked.trim().strip_prefix("bytes=")?.split_once('-')?;
    let last = size.checked_sub(1)?;
    let (from, to) = match (a.trim(), b.trim()) {
        ("", n) => (size.saturating_sub(n.parse().ok()?), last),
        (a, "") => (a.parse().ok()?, last),
        (a, b) => (a.parse().ok()?, b.parse::<u64>().ok()?.min(last)),
    };
    (from <= to).then_some((from, to))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shelf(name: &str) -> Shelf {
        let dir = std::env::temp_dir().join(format!("shackhub-rec-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Shelf::beside(&dir.join("profile.yaml"))
    }

    fn tone(rate: u32, hz: f64, from: usize, count: usize) -> Vec<u8> {
        let mut p = rate.to_le_bytes().to_vec();
        for i in from..from + count {
            let s = (i as f64 * hz / rate as f64 * std::f64::consts::TAU).sin();
            p.extend(((s * 16_000.0) as i16).to_le_bytes());
        }
        p
    }

    fn info(sides: &[Side]) -> Info {
        Info {
            time: 1_798_681_872,
            sides: sides.to_vec(),
            radio: "ftx1".into(),
            hz: Some(7_150_000.0),
            mode: "LSB".into(),
        }
    }

    /// Two seconds: the radio with 1000 Hz, the microphone with 440 Hz.
    fn record(s: &Shelf, sides: &[Side]) -> String {
        let mut r = Recording::start(s, info(sides)).unwrap();
        assert!(s.all().unwrap().is_empty());
        assert!(s.remove(r.name()).is_err());
        let start = Instant::now();
        for k in 0..100 {
            let now = start + Duration::from_millis(k as u64 * 20);
            r.radio(&tone(24_000, 1000.0, k * 480, 480), now);
            r.microphone(&tone(48_000, 440.0, k * 960, 960), now);
            r.write(now).unwrap();
        }
        let p = r.progress();
        assert!(p.seconds > 1.5, "{p:?}");
        assert_eq!(p.radio > 0.4, sides.contains(&Side::Radio));
        assert_eq!(p.microphone > 0.4, sides.contains(&Side::Microphone));
        assert_eq!(r.progress().radio, 0.0);
        r.name().to_string()
    }

    fn channels(s: &Shelf, name: &str) -> Vec<Vec<f32>> {
        let mut f = File::open(s.path(name).unwrap()).unwrap();
        let w = Wav::read(&mut f).unwrap();
        let mut b = Vec::new();
        f.seek(SeekFrom::Start(w.start)).unwrap();
        f.read_to_end(&mut b).unwrap();
        assert_eq!(b.len() as u64, w.bytes);
        let all: Vec<f32> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b) as f32 / 32_768.0)
            .collect();
        let n = w.channels as usize;
        (0..n)
            .map(|c| all.iter().skip(c).step_by(n).copied().collect())
            .collect()
    }

    fn hz(s: &[f32], rate: usize) -> usize {
        let s = &s[rate / 2..rate * 3 / 2];
        s.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count()
    }

    #[test]
    fn records_one_side_or_both() {
        use Side::*;
        let s = shelf("sides");
        for (sides, want) in [
            (vec![Radio], vec![1000]),
            (vec![Microphone], vec![440]),
            (vec![Radio, Microphone], vec![1000, 440]),
        ] {
            let name = record(&s, &sides);
            assert_eq!(name, "2026-12-31 0151Z ftx1 7150 kHz LSB");
            let all = s.all().unwrap();
            assert_eq!((all.len(), &all[0].info), (1, &info(&sides)));
            assert!((all[0].seconds - 2.0).abs() < 0.06, "{}", all[0].seconds);
            let got = channels(&s, &name);
            assert_eq!(got.len(), want.len());
            for (c, want) in got.iter().zip(want) {
                assert!(hz(c, 24_000).abs_diff(want) <= 2);
            }
            s.remove(&name).unwrap();
        }
    }

    #[test]
    fn nothing_heard_leaves_no_file() {
        let s = shelf("empty");
        let mut r = Recording::start(&s, info(&[Side::Radio])).unwrap();
        r.write(Instant::now()).unwrap();
        r.microphone(&tone(48_000, 440.0, 0, 960), Instant::now());
        drop(r);
        assert_eq!(std::fs::read_dir(s.dir()).unwrap().count(), 0);
    }

    #[test]
    fn a_crash_leaves_a_file_that_can_be_played() {
        let s = shelf("crash");
        let mut r = Recording::start(&s, info(&[Side::Radio])).unwrap();
        let start = Instant::now();
        for k in 0..250 {
            let now = start + Duration::from_millis(k as u64 * 20);
            r.radio(&tone(24_000, 1000.0, k * 480, 480), now);
            r.write(now).unwrap();
        }
        let mut f = File::open(s.path(r.name()).unwrap()).unwrap();
        assert!(Wav::read(&mut f).unwrap().seconds() > 2.0);
        std::mem::forget(r);
    }

    #[test]
    fn goes_on_air_with_both_sides_at_full_level() {
        let s = shelf("air");
        let name = record(&s, &[Side::Radio, Side::Microphone]);
        for name in [name.clone(), format!("{name}.wav")] {
            let sound = s.for_air(&name).unwrap();
            let seconds = sound.len() as f64 / READY_RATE as f64;
            assert!((seconds - 2.1).abs() < 0.1, "{seconds}");
            let top = sound.iter().fold(0f32, |t, v| t.max(v.abs()));
            assert!(top > 0.9, "{top}");
        }
        assert!(s.for_air("CQ").unwrap_err().contains("no recording “CQ”"));
        let mut long = s.import("long").unwrap();
        long.write(&header(4_000, 1, &Info::default(), 2_404_000))
            .unwrap();
        long.write(&vec![0; 2_404_000]).unwrap();
        long.keep().unwrap();
        assert!(s.for_air("long").unwrap_err().contains("5 minutes"));
    }

    #[test]
    fn files_are_imported_renamed_and_kept_apart() {
        let s = shelf("import");
        let put = |title: &str, bytes: &[u8]| {
            let mut i = s.import(title)?;
            i.write(bytes)?;
            i.keep()
        };
        let mut wav = header(44_100, 2, &Info::default(), 40);
        wav.extend([1; 40]);
        assert_eq!(put("CQ 40m.WAV", &wav).unwrap(), "CQ 40m");
        assert_eq!(put("CQ 40m.wav", &wav).unwrap(), "CQ 40m 2");
        assert!(put("x.mp3", b"ID3").is_err());
        assert!(put("é", &wav[..60]).is_err());
        assert_eq!(s.all().unwrap().len(), 2);
        assert!(s.all().unwrap()[0].info.time > 1_700_000_000);
        assert!(s
            .rename("CQ 40m 2", "CQ 40m")
            .unwrap_err()
            .contains("already"));
        assert_eq!(s.rename("CQ 40m 2", " a/b ").unwrap(), "a_b");
        assert!(s.rename("a_b", "").is_err());
        // Nothing outside the folder.
        for bad in ["../profile", "..", "", "a/b", "/etc/x", ".x"] {
            assert!(s.path(bad).is_err(), "{bad}");
            assert!(s.remove(bad).is_err() && s.rename(bad, "x").is_err());
        }
        s.remove("a_b").unwrap();
        assert!(s.remove("a_b").unwrap_err().contains("no recording"));
    }

    #[test]
    fn parts_of_a_file() {
        assert_eq!(range("bytes=0-1", 100), Some((0, 1)));
        assert_eq!(range("bytes=50-", 100), Some((50, 99)));
        assert_eq!(range("bytes=-10", 100), Some((90, 99)));
        assert_eq!(range("bytes=0-999", 100), Some((0, 99)));
        assert_eq!(range("bytes=100-", 100), None);
        assert_eq!(range("bytes=5-2", 100), None);
        assert_eq!(range("bytes=0-", 0), None);
        assert_eq!(range("nonsense", 100), None);
    }
}
