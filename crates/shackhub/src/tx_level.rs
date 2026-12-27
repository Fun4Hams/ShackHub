// SPDX-License-Identifier: GPL-3.0-or-later
//! How loud the sound is that ShackHub makes for a radio (FT8, RTTY), for
//! each radio and band. It is kept in a file next to the profile.

use crate::mic::Gain;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

/// In dB of full scale, until someone sets it.
pub const LEVEL_DB: f32 = -6.0;
const LEVEL_MIN_DB: f32 = -50.0;

/// In dB, by band; "" is what was set last, for bands without a level.
pub type Levels = BTreeMap<String, f32>;

#[derive(Default)]
struct Radio {
    levels: Levels,
    /// Of what is on air, on this band.
    gain: Arc<Gain>,
    band: String,
}

#[derive(Clone)]
pub struct Book {
    file: PathBuf,
    radios: Arc<Mutex<BTreeMap<String, Radio>>>,
    changed: watch::Sender<()>,
}

impl Book {
    /// For the profile at `path`.
    pub fn new(path: &Path) -> Self {
        let file = path.with_extension("ft8.levels.json");
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let kept: BTreeMap<String, Levels> = serde_json::from_str(&text).unwrap_or_default();
        let radio = |levels| Radio {
            levels,
            ..Default::default()
        };
        let radios = kept.into_iter().map(|(r, l)| (r, radio(l))).collect();
        Book {
            file,
            radios: Arc::new(Mutex::new(radios)),
            changed: watch::channel(()).0,
        }
    }

    /// Told when any level is set.
    pub fn changes(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    pub fn of(&self, radio: &str) -> Levels {
        let all = self.radios.lock().unwrap();
        all.get(radio).map(|r| r.levels.clone()).unwrap_or_default()
    }

    /// The level for something that goes on air now. It follows what is set
    /// for this band in the meantime.
    pub fn gain(&self, radio: &str, band: &str) -> Arc<Gain> {
        let mut all = self.radios.lock().unwrap();
        let r = all.entry(radio.into()).or_default();
        r.band = band.into();
        let db = r.levels.get(band).or(r.levels.get(""));
        r.gain.set_db(*db.unwrap_or(&LEVEL_DB));
        r.gain.clone()
    }

    pub fn set(&self, radio: &str, band: &str, db: f32) -> std::io::Result<()> {
        if !db.is_finite() || band.len() > 8 {
            return Ok(());
        }
        let db = db.clamp(LEVEL_MIN_DB, 0.0);
        // Locked until it is written: the file always has the latest.
        let mut all = self.radios.lock().unwrap();
        let r = all.entry(radio.into()).or_default();
        if r.band == band {
            r.gain.set_db(db);
        }
        for b in ["", band] {
            r.levels.insert(b.into(), db);
        }
        self.changed.send_replace(());
        let kept: BTreeMap<&String, &Levels> = all.iter().map(|(n, r)| (n, &r.levels)).collect();
        let new = self.file.with_extension("new");
        std::fs::write(&new, serde_json::to_string_pretty(&kept)?)?;
        std::fs::rename(&new, &self.file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_level_for_each_band() {
        let path = std::env::temp_dir().join(format!("shackhub-level-{}.yaml", std::process::id()));
        let b = Book::new(&path);
        let level = |b: &Book, band: &str| b.gain("sdr", band).db().round();
        assert_eq!(level(&b, "20m"), LEVEL_DB);
        let on_air = b.gain("sdr", "20m");
        b.set("sdr", "20m", -12.0).unwrap();
        assert_eq!(on_air.db().round(), -12.0);
        b.set("sdr", "40m", 3.0).unwrap();
        assert_eq!(on_air.db().round(), -12.0);
        assert_eq!((level(&b, "20m"), level(&b, "40m")), (-12.0, 0.0));
        // Another band starts with the one set last, another radio does not.
        assert_eq!(level(&b, "10m"), 0.0);
        assert_eq!(b.gain("ftx1", "10m").db().round(), LEVEL_DB);
        assert_eq!(level(&Book::new(&path), "20m"), -12.0);
        std::fs::remove_file(path.with_extension("ft8.levels.json")).unwrap();
    }
}
