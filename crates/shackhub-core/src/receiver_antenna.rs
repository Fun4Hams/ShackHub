// SPDX-License-Identifier: GPL-3.0-or-later
//! The antenna of a receiver of its own, such as an RTL-SDR stick or a
//! HackRF, on a port of an antenna switch.
//!
//! It gets the antenna for its band, and none while a radio transmits: the
//! radio would destroy its input. A PTT that ShackHub sends waits until the
//! switch has taken it off. The PTT of the radio itself cannot wait, for that
//! the switch needs a PTT line of its own.
//!
//! The engine asks here, and does the switching.

use crate::antenna_lock::{ports, same, Lock};
use crate::config::{Endpoint, Profile};
use crate::state::{StateStore, Value};
use std::collections::{BTreeMap, HashMap};

/// Between two transmissions it stays off for so long.
const PAUSE_MS: f64 = 1000.0;
/// So long PTT waits for the switch.
pub const WAIT_MS: f64 = 6000.0;
/// A switch that did not do it is told again.
const AGAIN_MS: f64 = 2000.0;

type Sets = Vec<(String, Value)>;

#[derive(Debug, Clone, Default)]
struct Now {
    /// It is off because a radio transmits.
    off: bool,
    told: f64,
    /// Where it was before.
    back: Option<Value>,
    /// The antenna for the band, when it was last chosen.
    band: Option<u32>,
    /// To be connected once nobody else uses it.
    owed: Option<Value>,
}

#[derive(Debug)]
struct Receiver {
    name: String,
    /// The keys of its port: to set, and where it is.
    key: String,
    at: String,
    /// It is known where the port is, even before it is switched.
    reports: bool,
    by_band: BTreeMap<String, u32>,
    off_on_tx: bool,
    /// The keys of the other ports, if an antenna is for one port only.
    others: Vec<(String, String)>,
    now: Now,
}

#[derive(Debug, Default)]
pub struct ReceiverAntennas {
    all: Vec<Receiver>,
    /// Off until then, for a PTT that waits, or the pause after one.
    until: f64,
}

fn none(v: Option<&Value>) -> bool {
    v.is_some_and(|v| same(&v.to_string(), "0"))
}

impl Receiver {
    fn there<'a>(&self, state: &'a StateStore) -> Option<&'a Value> {
        state.get(&self.at).or(state.get(&self.key))
    }

    fn is_off(&self, state: &StateStore) -> bool {
        none(state.get(&self.key)) && none(state.get(&self.at))
    }

    fn free(&self, antenna: &Value, state: &StateStore) -> bool {
        let antenna = antenna.to_string();
        let on = |k: &str| state.get(k).is_some_and(|v| same(&v.to_string(), &antenna));
        same(&antenna, "0") || !self.others.iter().any(|(key, at)| on(key) || on(at))
    }

    fn for_band(&self, state: &StateStore) -> Option<u32> {
        let band = state.get(&format!("radio.{}.rx1.band", self.name))?;
        let one = self.by_band.get(&band.to_string());
        one.or(self.by_band.get("other")).copied()
    }

    /// Off now, if it is not yet.
    fn leave(&mut self, now: f64, state: &StateStore) -> Option<(String, Value)> {
        let there = self.there(state).cloned();
        if !self.now.off {
            self.now.off = true;
            self.now.back = self.now.owed.take().or(there);
            self.now.told = f64::MIN;
        }
        if self.is_off(state) || now - self.now.told < AGAIN_MS {
            return None;
        }
        self.now.told = now;
        Some((self.key.clone(), Value::Number(0.0)))
    }
}

impl ReceiverAntennas {
    pub fn new(p: &Profile) -> Self {
        let all_ports = ports(p);
        let mut all = Vec::new();
        for (name, e) in &p.endpoints {
            let Some(r) = e.receiver().filter(|_| p.is_enabled(name)) else {
                continue;
            };
            let Some(port) = all_ports.iter().find(|q| q.radio == *name) else {
                continue;
            };
            let switch = port.key.split('.').nth(1).unwrap_or_default();
            if port.key.contains('$') || !p.is_enabled(switch) {
                continue;
            }
            let others = match p.endpoints.get(switch) {
                Some(Endpoint::AntennaSwitch(s)) if s.shared => Vec::new(),
                Some(Endpoint::AntennaSwitch(s)) => (1..=s.ports.len())
                    .map(|n| format!("radio.{switch}.port.{n}"))
                    .map(|k| (format!("{k}.ant"), format!("{k}.at")))
                    .filter(|(k, _)| *k != port.key)
                    .collect(),
                Some(Endpoint::AntennaGenius { .. }) => crate::antenna_genius::PORTS
                    .map(|n| format!("radio.{switch}.port.{n}"))
                    .into_iter()
                    .map(|k| (format!("{k}.ant"), format!("{k}.tx")))
                    .filter(|(k, _)| *k != port.key)
                    .collect(),
                _ => Vec::new(),
            };
            let reports = match p.endpoints.get(switch) {
                Some(Endpoint::AntennaSwitch(s)) => s.state.is_some(),
                _ => port.shows.is_some(),
            };
            all.push(Receiver {
                name: name.clone(),
                at: port.shows.clone().unwrap_or(port.key.clone()),
                key: port.key.clone(),
                reports,
                by_band: r.antennas.clone(),
                off_on_tx: r.antenna_off_on_tx,
                others,
                now: Now::default(),
            });
        }
        ReceiverAntennas { all, until: 0.0 }
    }

    pub fn continue_from(&mut self, old: &mut ReceiverAntennas) {
        self.until = old.until;
        let mut was: HashMap<String, Now> = old.all.drain(..).map(|r| (r.key, r.now)).collect();
        for r in &mut self.all {
            r.now = was.remove(&r.key).unwrap_or_default();
        }
    }

    /// Why PTT has to wait: a receiver is still on an antenna.
    pub fn in_danger(&self, now: f64, state: &StateStore, lock: &Lock) -> Option<&str> {
        let still = |r: &&Receiver| {
            let moving = lock.no_ptt(&format!("radio.{}", r.name), now, state);
            r.off_on_tx && (!r.is_off(state) || moving.is_some())
        };
        self.all.iter().find(still).map(|r| r.name.as_str())
    }

    /// Off with all of them, somebody wants to transmit.
    pub fn leave(&mut self, now: f64, state: &StateStore) -> Sets {
        self.until = now + WAIT_MS;
        let all = self.all.iter_mut().filter(|r| r.off_on_tx);
        all.filter_map(|r| r.leave(now, state)).collect()
    }

    /// Somebody else sets a key. The error is why it has to wait.
    pub fn chosen(&mut self, key: &str, value: &Value) -> Result<(), String> {
        for r in self.all.iter_mut().filter(|r| r.key == key) {
            r.now.owed = None;
            if r.now.off {
                r.now.back = Some(value.clone());
                if !none(Some(value)) {
                    return Err(format!(
                        "a radio transmits, {} gets its antenna afterwards",
                        r.name
                    ));
                }
            }
        }
        Ok(())
    }

    /// A radio gets an antenna: the receivers that have to go off it first.
    pub fn make_room(&mut self, key: &str, value: &Value, state: &StateStore) -> Sets {
        let mut sets = Vec::new();
        if none(Some(value)) {
            return sets;
        }
        for r in &mut self.all {
            let on = |k: &str| {
                let v = state.get(k);
                v.is_some_and(|v| same(&v.to_string(), &value.to_string()))
            };
            if (on(&r.key) || on(&r.at)) && r.others.iter().any(|(k, _)| k == key) {
                r.now.owed = Some(value.clone());
                sets.push((r.key.clone(), Value::Number(0.0)));
            }
        }
        sets
    }

    /// What to switch now. `on_air`: a radio transmits.
    pub fn tick(&mut self, now: f64, on_air: bool, state: &StateStore) -> Sets {
        if on_air {
            self.until = now + PAUSE_MS;
        }
        let mut sets = Vec::new();
        for r in &mut self.all {
            let band = r.for_band(state);
            if band.is_some() && band != r.now.band {
                r.now.band = band;
                let to = band.map(|n| Value::Number(n.into()));
                if r.now.off {
                    r.now.back = to;
                } else {
                    r.now.owed = to;
                }
            }
            if r.off_on_tx && now < self.until {
                sets.extend(r.leave(now, state));
                continue;
            }
            if std::mem::take(&mut r.now.off) {
                r.now.owed = r.now.back.take();
            }
            // Before the switch says where it is, it is not connected.
            if r.reports && state.get(&r.at).is_none() {
                continue;
            }
            let there = r.there(state);
            let Some(to) = r.now.owed.clone().filter(|to| r.free(to, state)) else {
                continue;
            };
            r.now.owed = None;
            if there.is_none_or(|v| !same(&v.to_string(), &to.to_string())) {
                sets.push((r.key.clone(), to));
            }
        }
        sets
    }

    /// PTT that waited is over: the receivers may come back soon.
    pub fn calm(&mut self, now: f64) {
        self.until = self.until.min(now + PAUSE_MS);
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Profile;
    use crate::engine::{Effect, Engine};
    use crate::state::Value;

    const RX: &str = "radio.sw.port.2.ant";
    const PTT: &str = "radio.rig.tx.ptt";

    struct Shack {
        e: Engine,
        now: f64,
        /// The switch does what it is told.
        works: bool,
        sets: Vec<(String, String)>,
        log: String,
    }

    impl Shack {
        fn new(more: &str) -> Self {
            let y = format!(
                r#"
endpoints:
  rig: {{ kind: tci, url: "ws://x" }}
  stick: {{ kind: rtl_tcp, address: "x:1234", antennas: {{ 20m: 3, 40m: 2, other: 1 }}{more} }}
  sw: {{ kind: antenna_switch, url: "http://x", antennas: [A, B, C], ports: [rig, stick], set: "/{{port}}/{{antenna}}", state: "/s", json: "/{{port}}" }}
"#
            );
            let p = Profile::from_yaml(&y).unwrap();
            p.validate().unwrap();
            let mut s = Shack {
                e: Engine::new(p),
                now: 1000.0,
                works: true,
                sets: Vec::new(),
                log: String::new(),
            };
            s.state("radio.sw.port.1.at", 1.0);
            s.state("radio.sw.port.2.at", 0.0);
            s
        }

        fn done(&mut self, fx: Vec<Effect>) {
            for f in fx {
                match f {
                    Effect::Set { key, value, .. } => {
                        if self.works && key.ends_with(".ant") {
                            let at = key.replace(".ant", ".at");
                            let fx = self.e.handle_state(&at, value.clone(), self.now);
                            self.done(fx);
                        }
                        self.sets.push((key, value.to_string()));
                    }
                    Effect::Log(l) => self.log += &l,
                    _ => {}
                }
            }
        }

        fn state(&mut self, key: &str, v: f64) {
            let fx = self.e.handle_state(key, Value::Number(v), self.now);
            self.done(fx);
        }

        fn set(&mut self, key: &str, v: Value) {
            let fx = self.e.set_external(key, v, self.now);
            self.done(fx);
        }

        fn wait(&mut self, ms: u32) {
            for _ in 0..ms / 20 {
                self.now += 20.0;
                let fx = self.e.tick(self.now);
                self.done(fx);
            }
        }

        fn tune(&mut self, hz: f64) {
            self.state("radio.stick.rx1.vfo.a.freq", hz);
            self.wait(1000);
        }

        fn at(&self) -> String {
            self.e
                .state()
                .get("radio.sw.port.2.at")
                .unwrap()
                .to_string()
        }

        fn on_air(&self) -> bool {
            self.e.state().get(PTT).is_some_and(Value::as_bool)
        }
    }

    #[test]
    fn gets_the_antenna_for_the_band() {
        let mut s = Shack::new("");
        s.tune(14.1e6);
        assert_eq!(s.at(), "3");
        s.tune(7.1e6);
        assert_eq!(s.at(), "2");
        // Chosen by hand: it stays until the band changes.
        s.set(RX, Value::Number(3.0));
        s.tune(7.05e6);
        assert_eq!(s.at(), "3");
        // The radio is on antenna 1.
        s.tune(21.1e6);
        assert_eq!(s.at(), "3");
        s.set("radio.sw.port.1.ant", Value::Number(0.0));
        s.wait(1000);
        assert_eq!(s.at(), "1");
    }

    #[test]
    fn ptt_waits_until_it_is_off() {
        let mut s = Shack::new("");
        s.tune(14.1e6);
        s.sets.clear();
        s.set(PTT, Value::Bool(true));
        assert!(!s.on_air());
        assert_eq!(s.sets, [(RX.to_string(), "0".to_string())]);
        s.wait(400);
        assert!(!s.on_air(), "the relay needs a moment");
        s.wait(200);
        assert!(s.on_air());
        assert_eq!(s.at(), "0");
        // Nobody puts it back meanwhile.
        s.set(RX, Value::Number(2.0));
        s.wait(3000);
        assert_eq!(s.at(), "0");
        s.set(PTT, Value::Bool(false));
        s.wait(800);
        assert_eq!(s.at(), "0");
        // The next one goes on at once.
        s.set(PTT, Value::Bool(true));
        assert!(s.on_air());
        s.set(PTT, Value::Bool(false));
        s.wait(1200);
        assert_eq!(s.at(), "2");
    }

    #[test]
    fn a_ptt_that_was_let_go_does_not_come() {
        let mut s = Shack::new("");
        s.tune(14.1e6);
        s.set(PTT, Value::Bool(true));
        s.wait(100);
        s.set(PTT, Value::Bool(false));
        s.wait(2000);
        assert!(
            !s.sets.iter().any(|(k, v)| k == PTT && v == "ON"),
            "{:?}",
            s.sets
        );
        assert_eq!(s.at(), "3");
    }

    #[test]
    fn no_ptt_if_the_switch_does_nothing() {
        let mut s = Shack::new("");
        s.tune(14.1e6);
        s.works = false;
        s.set(PTT, Value::Bool(true));
        s.wait(8000);
        assert!(!s.on_air());
        assert!(s.log.contains("does not take stick off"), "{}", s.log);
    }

    #[test]
    fn off_as_soon_as_the_radio_itself_transmits() {
        let mut s = Shack::new("");
        s.tune(14.1e6);
        let fx = s.e.handle_state(PTT, Value::Bool(true), s.now);
        s.done(fx);
        s.wait(20);
        assert_eq!(s.at(), "0");
    }

    #[test]
    fn makes_room_for_the_radio() {
        let mut s = Shack::new("");
        s.tune(14.1e6);
        s.sets.clear();
        s.set("radio.sw.port.1.ant", Value::Number(3.0));
        assert_eq!(s.sets[0], (RX.to_string(), "0".to_string()));
        s.wait(1000);
        assert_eq!(s.at(), "0");
        s.set("radio.sw.port.1.ant", Value::Number(1.0));
        s.wait(1000);
        assert_eq!(s.at(), "3");
    }

    #[test]
    fn may_stay_on_if_wanted() {
        let mut s = Shack::new(", antenna_off_on_tx: false");
        s.tune(14.1e6);
        s.set(PTT, Value::Bool(true));
        assert!(s.on_air());
        s.wait(1000);
        assert_eq!(s.at(), "3");
    }

    #[test]
    fn a_cw_text_waits_too() {
        let mut s = Shack::new("");
        s.tune(14.1e6);
        let fx =
            s.e.handle_state("radio.rig.rx1.mode", Value::Text("CW".into()), s.now);
        s.done(fx);
        s.sets.clear();
        s.set("radio.rig.cw.send", Value::Text("CQ TEST".into()));
        let sent = |s: &Shack| {
            s.sets
                .iter()
                .filter(|(k, _)| k.ends_with("cw.send"))
                .count()
        };
        assert_eq!(sent(&s), 0);
        s.wait(700);
        assert_eq!(sent(&s), 1, "{:?} {}", s.sets, s.log);
        assert_eq!(s.at(), "0");
    }
}
