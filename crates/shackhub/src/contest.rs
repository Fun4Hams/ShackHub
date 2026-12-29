// SPDX-License-Identifier: GPL-3.0-or-later
//! The contest and its number, the same for every page and one for each
//! callsign of the station, in a file next to the profile
//! (`profile.contest.json`). The number goes up here, with the QSO, so
//! neither a page that closes nor a restart can lose or repeat one.

use crate::hub::Hub;
use serde::{Deserialize, Serialize};
use shackhub_core::config::Profile;
use shackhub_core::qso::{NewQso, Waiting};
use std::collections::BTreeMap;
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Contest {
    /// The fields for a contest are open.
    pub on: bool,
    /// ADIF's name, such as `ARRL-RTTY`.
    pub name: String,
    /// The exchange for the next QSO.
    pub sent: String,
    /// It is a number that counts up.
    pub count: bool,
}

impl Default for Contest {
    fn default() -> Self {
        Contest {
            on: false,
            name: String::new(),
            sent: "001".into(),
            count: true,
        }
    }
}

/// What a page changes; the rest stays.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Change {
    pub on: Option<bool>,
    pub name: Option<String>,
    pub sent: Option<String>,
    pub count: Option<bool>,
}

/// A QSO that was logged, in case the page did not hear of it and asks again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Logged {
    id: String,
    /// Where to, and what: something may be corrected before the next try.
    what: Vec<(String, Waiting)>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    #[serde(flatten)]
    now: Contest,
    /// Whose it is.
    call: String,
    /// Those of the others who take turns here.
    others: BTreeMap<String, Contest>,
    logged: Vec<Logged>,
}

impl Kept {
    fn switch(&mut self, call: String) {
        if self.call == call {
            return;
        }
        let was = std::mem::replace(&mut self.call, call);
        if was.is_empty() {
            return;
        }
        // Someone new begins at 001 in the same contest.
        let new = self.others.remove(&self.call).unwrap_or_else(|| Contest {
            on: self.now.on,
            name: self.now.name.clone(),
            ..Default::default()
        });
        self.others
            .insert(was, std::mem::replace(&mut self.now, new));
    }
}

/// QSOs a page may ask for again.
const REMEMBERED: usize = 20;

pub struct Counter {
    path: PathBuf,
    profile: PathBuf,
    hub: Hub,
    kept: Mutex<Kept>,
    /// One QSO after the other.
    logging: tokio::sync::Mutex<()>,
}

impl Counter {
    pub fn beside(profile: &Path, hub: Hub) -> Self {
        let path = profile.with_extension("contest.json");
        let kept = match std::fs::read_to_string(&path) {
            Ok(t) => serde_json::from_str(&t).unwrap_or_else(|e| {
                let aside = path.with_extension("json.damaged");
                let _ = std::fs::rename(&path, &aside);
                hub.log(&format!(
                    "The contest number starts again, check it: {} was damaged ({e}), it is now {}",
                    path.display(),
                    aside.display()
                ));
                Kept::default()
            }),
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    hub.log(&format!(
                        "The contest number starts again, check it: cannot read {}: {e}",
                        path.display()
                    ));
                }
                Kept::default()
            }
        };
        let new = Counter {
            path,
            profile: profile.into(),
            hub,
            kept: Mutex::new(kept),
            logging: tokio::sync::Mutex::new(()),
        };
        new.operator();
        new
    }

    /// As long as this is held no QSO is logged.
    pub async fn logging(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.logging.lock().await
    }

    /// The callsign of the station may be another one now.
    pub fn operator(&self) {
        let text = std::fs::read_to_string(&self.profile).unwrap_or_default();
        let station = Profile::from_yaml(&text).ok().and_then(|p| p.station);
        let Some(call) = station.map(|s| s.call.to_uppercase()) else {
            return;
        };
        let kept = self.change(|k| k.switch(call));
        if let Err(e) = kept {
            self.hub.log(&format!("The contest number: {e}"));
        }
    }

    pub fn now(&self) -> Contest {
        self.lock().now.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set(&self, c: Change) -> Result<Contest, String> {
        let clean = |t: String, most: usize| {
            let t = t.trim().to_uppercase();
            if t.chars().count() > most || t.chars().any(char::is_control) {
                return Err(format!("At most {most} characters"));
            }
            Ok(t)
        };
        let name = c.name.map(|t| clean(t, 40)).transpose()?;
        let sent = c.sent.map(|t| clean(t, 30)).transpose()?;
        self.change(|k| {
            let n = &mut k.now;
            n.on = c.on.unwrap_or(n.on);
            n.count = c.count.unwrap_or(n.count);
            n.name = name.unwrap_or(std::mem::take(&mut n.name));
            n.sent = sent.unwrap_or(std::mem::take(&mut n.sent));
        })?;
        Ok(self.now())
    }

    /// Every page hears of it. If it can't be written it still counts, until
    /// ShackHub ends.
    fn change(&self, f: impl FnOnce(&mut Kept)) -> Result<(), String> {
        let mut kept = self.lock();
        let old = kept.clone();
        f(&mut kept);
        if *kept == old {
            return Ok(());
        }
        if kept.now != old.now {
            self.hub.contest(&kept.now);
        }
        self.write(&kept)
            .map_err(|e| format!("cannot write {}: {e}", self.path.display()))
    }

    fn write(&self, kept: &Kept) -> std::io::Result<()> {
        let tmp = self.path.with_extension("json.new");
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(kept)?)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, &self.path)
    }

    /// Log a QSO with `log`, and count. A page logs one QSO to several places
    /// with the same id: it counts once, and none gets it twice.
    pub async fn log<F: Future<Output = Result<Waiting, String>>>(
        &self,
        endpoint: &str,
        q: NewQso,
        log: impl FnOnce(NewQso) -> F,
    ) -> Result<Waiting, String> {
        if q.id.is_empty() && !q.serial {
            return log(q).await;
        }
        let _one = self.logging.lock().await;
        let same = NewQso {
            age_s: 0.0,
            ended_s: 0.0,
            ..q.clone()
        };
        let what = format!("{endpoint} {same:?}");
        let (id, serial, sent) = (q.id.clone(), q.serial, q.exch_sent.clone());
        let known = |k: &Kept| {
            let same = |l: &Logged| !id.is_empty() && l.id == id;
            k.logged.iter().position(same)
        };
        {
            let k = self.lock();
            let done = known(&k).and_then(|i| k.logged[i].what.iter().find(|w| w.0 == what));
            if let Some((_, w)) = done {
                return Ok(w.clone());
            }
        }
        let w = log(q).await?;
        let kept = self.change(|k| {
            let done = (what, w.clone());
            if let Some(i) = known(k) {
                k.logged[i].what.push(done);
                return;
            }
            if serial {
                if let Some(next) = after(&sent, &k.now.sent) {
                    k.now.sent = next;
                }
            }
            if !id.is_empty() {
                let what = vec![done];
                let id = id.clone();
                k.logged.push(Logged { id, what });
                let old = k.logged.len().saturating_sub(REMEMBERED);
                k.logged.drain(..old);
            }
        });
        if let Err(e) = kept {
            // The QSO itself is logged.
            self.hub.log(&format!("The contest number: {e}"));
        }
        Ok(w)
    }
}

/// The number after `sent`, unless `now` is already further: two may have
/// given the same one at the same time.
fn after(sent: &str, now: &str) -> Option<String> {
    let number = |t: &str| {
        let digits = !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| t.parse::<u64>().ok()).flatten()
    };
    let next = number(sent)?.checked_add(1)?;
    if number(now).is_some_and(|n| n >= next) {
        return None;
    }
    Some(format!("{next:0width$}", width = sent.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qso_store::tests::waiting;

    fn profile(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("shackhub-contest-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("profile.yaml")
    }

    fn qso(id: &str, call: &str, sent: &str) -> NewQso {
        NewQso {
            id: id.into(),
            call: call.into(),
            exch_sent: sent.into(),
            serial: true,
            ..Default::default()
        }
    }

    #[test]
    fn what_comes_after() {
        assert_eq!(after("001", "001").as_deref(), Some("002"));
        assert_eq!(after("999", "999").as_deref(), Some("1000"));
        assert_eq!(after("7", "3").as_deref(), Some("8"));
        assert_eq!(after("005", "007"), None);
        assert_eq!(after("BY", "001"), None);
        assert_eq!(after("", "001"), None);
    }

    #[tokio::test]
    async fn counts_each_qso_once_and_survives_a_restart() {
        let p = profile("counts");
        let c = Counter::beside(&p, Hub::new());
        let ok = |_| async { Ok(waiting("1", "wl")) };
        c.log("n1mm", qso("a", "DL1ABC", "001"), ok).await.unwrap();
        // The same QSO to the next place, which refuses it at first.
        let no = |_| async { Err("no".to_string()) };
        assert!(c.log("wl", qso("a", "DL1ABC", "001"), no).await.is_err());
        c.log("wl", qso("a", "DL1ABC", "001"), ok).await.unwrap();
        assert_eq!(c.now().sent, "002");
        // One that is not logged does not count.
        assert!(c.log("wl", qso("b", "DL2ABC", "002"), no).await.is_err());
        assert_eq!(c.now().sent, "002");
        c.log("wl", qso("b", "DL2ABC", "002"), ok).await.unwrap();

        // The page did not hear of it, and ShackHub was restarted.
        let c = Counter::beside(&p, Hub::new());
        assert_eq!(c.now().sent, "003");
        let twice = |_| async { panic!("logged twice") };
        c.log("wl", qso("b", "DL2ABC", "002"), twice).await.unwrap();
        // Something was corrected: logged, but it is the same QSO.
        c.log("wl", qso("b", "DL2ABD", "002"), ok).await.unwrap();
        assert_eq!(c.now().sent, "003");
    }

    #[test]
    fn each_callsign_has_its_own_number() {
        let p = profile("turns");
        let me = |call: &str| {
            let text = format!("name: t\nstation: {{ call: {call}, grid: JN58 }}\n");
            std::fs::write(&p, text).unwrap();
        };
        let c = Counter::beside(&p, Hub::new());
        let set = |sent: &str| {
            c.set(Change {
                name: Some("ARRL-RTTY".into()),
                sent: Some(sent.into()),
                ..Default::default()
            })
        };
        set("017").unwrap();
        me("DL1ABC"); // it was entered later
        c.operator();
        assert_eq!(c.now().sent, "017");
        me("DL2XYZ");
        c.operator();
        assert_eq!((&*c.now().name, &*c.now().sent), ("ARRL-RTTY", "001"));
        set("005").unwrap();
        me("DL1ABC");
        let c = Counter::beside(&p, Hub::new());
        assert_eq!(c.now().sent, "017");
        me("DL2XYZ");
        c.operator();
        assert_eq!(c.now().sent, "005");
    }

    #[tokio::test]
    async fn an_age_stays_and_a_damaged_file_is_kept() {
        let p = profile("stays");
        let c = Counter::beside(&p, Hub::new());
        let set = |sent: &str| Change {
            sent: Some(sent.into()),
            ..Default::default()
        };
        assert_eq!(c.set(set(" 25 ")).unwrap().sent, "25");
        let q = NewQso {
            serial: false,
            ..qso("a", "DL1ABC", "25")
        };
        let ok = |_| async { Ok(waiting("1", "wl")) };
        c.log("wl", q, ok).await.unwrap();
        assert_eq!(c.now().sent, "25");
        assert!(c.set(set(&"1".repeat(31))).is_err());

        let file = p.with_extension("contest.json");
        std::fs::write(&file, "{\"sent\": 1").unwrap();
        assert_eq!(Counter::beside(&p, Hub::new()).now(), Contest::default());
        let aside = std::fs::read_to_string(file.with_extension("json.damaged"));
        assert_eq!(aside.unwrap(), "{\"sent\": 1");
    }
}
