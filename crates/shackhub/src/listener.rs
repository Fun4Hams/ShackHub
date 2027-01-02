// SPDX-License-Identifier: GPL-3.0-or-later
//! What a listener account gets: one web panel, and nothing else.
//!
//! Such an account may be open to everyone, so the server decides and not the
//! page: only the panel's layout, the values of the radios on it, and the
//! signal and sound its own controls show. What isn't listed here stays away.

use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

/// Controls that send, log or record. They are left out.
const NOT_FOR_LISTENERS: [&str; 7] = [
    "microphone",
    "recorder",
    "cw_keyer",
    "rtty_keyer",
    "log_qso",
    "send_spot",
    // It tells where the station is.
    "weather",
];

/// The live connections under `/api/`, and the control each belongs to.
const STREAMS: [(&str, &str); 5] = [
    ("spectrum", "spectrum"),
    ("audio", "audio"),
    ("ft8", "ft8"),
    ("cw", "cw_skimmer"),
    ("rtty", "rtty_skimmer"),
];

/// Settings of a device that a page needs to draw a control.
const DEVICE: [&str; 6] = [
    "kind",
    "follow",
    "ports",
    "port_names",
    "antennas",
    "max_age_min",
];

/// Requests a listener may make at all. Which radio a stream is for is
/// checked when it starts, see `Allowed::stream`.
pub fn may_ask(method: &axum::http::Method, path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/api/") else {
        return false;
    };
    let first = rest.split('/').next().unwrap_or("");
    *method == axum::http::Method::GET
        && (matches!(rest, "ws" | "profile" | "status") || STREAMS.iter().any(|(s, _)| *s == first))
}

pub struct Allowed {
    panel: String,
    controls: BTreeSet<String>,
    radios: BTreeSet<String>,
    vars: BTreeSet<String>,
    /// Stream, radio and receiver (from 1).
    streams: BTreeSet<(&'static str, String, u32)>,
    spots: bool,
    /// Devices with solar data.
    suns: BTreeSet<String>,
    /// The profile as far as this panel needs it.
    pub profile: Value,
}

/// `radio.<name>.<rest>` with the names a selector can stand for.
fn radios_of(key: &str, selectors: &Value) -> Vec<String> {
    let Some(name) = key.strip_prefix("radio.").and_then(|k| k.split('.').next()) else {
        return Vec::new();
    };
    match name.strip_prefix('$') {
        None => vec![name.to_string()],
        Some(v) => (selectors[v].as_array().into_iter().flatten())
            .filter_map(|n| n.as_str().map(str::to_string))
            .collect(),
    }
}

/// The names of the variables in a text: `$radio`, `${radio}`, `var.radio`.
fn vars_of(text: &str, found: &mut BTreeSet<String>) {
    for mark in ["$", "${", "var."] {
        for (at, _) in text.match_indices(mark) {
            let name: String = text[at + mark.len()..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                found.insert(name);
            }
        }
    }
}

/// All keys of state an action or a feedback rule names.
fn keys_of(v: &Value, found: &mut Vec<String>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                match x.as_str() {
                    Some(s) if k == "key" || k == "toggle" => found.push(s.to_string()),
                    _ => keys_of(x, found),
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| keys_of(x, found)),
        _ => {}
    }
}

/// An action without what goes to other devices (addresses, topics).
fn plain_action(a: &Value) -> Value {
    let mut out = Map::new();
    for (k, v) in a.as_object().into_iter().flatten() {
        if matches!(k.as_str(), "set" | "step" | "cycle" | "toggle" | "select") {
            out.insert(k.clone(), v.clone());
        } else if k == "macro" {
            let all = v.as_array().into_iter().flatten().map(plain_action);
            out.insert(k.clone(), all.collect());
        }
    }
    Value::Object(out)
}

fn is_on(surface: &Value, panel: &str) -> bool {
    match surface {
        Value::Array(a) => a.iter().any(|s| s == panel),
        s => s == panel,
    }
}

impl Allowed {
    /// None: there is no such panel (any more), or it is switched off.
    pub fn new(profile: &Value, panel: &str) -> Option<Self> {
        let off = |name: &str| {
            let all = profile["disabled"].as_array();
            all.is_some_and(|d| d.iter().any(|n| n == name))
        };
        let mut surface = profile["surfaces"].get(panel)?.clone();
        if surface["kind"] != "web" || off(panel) {
            return None;
        }
        let keep = |c: &Value| {
            let kind = c["type"].as_str();
            kind.is_some_and(|t| !NOT_FOR_LISTENERS.contains(&t))
        };
        if let Some(all) = surface["controls"].as_object_mut() {
            all.retain(|_, c| keep(c));
        }
        let kinds: BTreeMap<String, String> = (surface["controls"].as_object().into_iter())
            .flatten()
            .map(|(id, c)| (id.clone(), c["type"].as_str().unwrap_or("").to_string()))
            .collect();

        let mut shown = Vec::new(); // control and key
        let mut mappings = Vec::new();
        for m in profile["mappings"].as_array().into_iter().flatten() {
            let id = m["input"]["control"].as_str().unwrap_or("");
            if !is_on(&m["input"]["surface"], panel) || !kinds.contains_key(id) {
                continue;
            }
            let action = plain_action(&m["action"]);
            let mut keys = Vec::new();
            keys_of(&action, &mut keys);
            shown.extend(keys.into_iter().map(|k| (id.to_string(), k)));
            mappings.push(json!({
                "input": { "surface": panel, "control": id },
                "control": m["control"],
                "action": action,
            }));
        }
        let mut feedback = Vec::new();
        for f in profile["feedback"].as_array().into_iter().flatten() {
            let id = f["output"]["control"].as_str().unwrap_or("");
            if !is_on(&f["output"]["surface"], panel) || !kinds.contains_key(id) {
                continue;
            }
            if let Some(k) = f["key"].as_str() {
                shown.push((id.to_string(), k.to_string()));
            }
            let mut output = f["output"].clone();
            output["surface"] = json!(panel);
            feedback.push(json!({ "key": f["key"], "output": output }));
        }

        let (mut radios, mut vars, mut streams) =
            (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        for (id, key) in &shown {
            vars_of(key, &mut vars);
            let receiver = (key.split('.').nth(2))
                .and_then(|r| r.strip_prefix("rx"))
                .and_then(|n| n.parse().ok());
            for name in radios_of(key, &profile["selectors"]) {
                if let Some(rx) = receiver {
                    let kind = &kinds[id];
                    let mine = STREAMS.iter().filter(|(_, control)| control == kind);
                    streams.extend(mine.map(|(s, _)| (*s, name.clone(), rx)));
                }
                radios.insert(name);
            }
        }

        let has = |kind: &str| kinds.values().any(|k| k == kind);
        let spots = has("band_map") || has("spectrum") || has("world_map");
        let (mut endpoints, mut suns) = (Map::new(), BTreeSet::new());
        for (name, e) in profile["endpoints"].as_object().into_iter().flatten() {
            let sun = e["kind"] == "propagation" && has("propagation");
            if sun && !off(name) {
                suns.insert(name.clone());
            }
            if off(name) || !(sun || radios.contains(name) || (spots && e["kind"] == "dx_cluster"))
            {
                continue;
            }
            let fields = DEVICE.iter().filter_map(|k| Some((*k, e.get(*k)?)));
            endpoints.insert(name.clone(), json!(fields.collect::<BTreeMap<_, _>>()));
        }
        let mut small = json!({
            "endpoints": endpoints,
            "surfaces": { panel: surface },
            "mappings": mappings,
            "feedback": feedback,
            "iaru_region": profile["iaru_region"],
        });
        if let Some(call) = profile["station"]["call"].as_str() {
            small["station"] = json!({ "call": call });
        }
        for (control, section) in [("memories", "memories"), ("rotator", "directions")] {
            if has(control) && profile[section].is_object() {
                small[section] = profile[section].clone();
            }
        }
        Some(Allowed {
            panel: panel.to_string(),
            controls: kinds.into_keys().collect(),
            radios,
            vars,
            streams,
            spots,
            suns,
            profile: small,
        })
    }

    pub fn state(&self, key: &str) -> bool {
        if let Some(v) = key.strip_prefix("var.") {
            return self.vars.contains(v);
        }
        let mut parts = key.splitn(3, '.');
        let (Some(what), Some(name), Some(rest)) = (parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        if what != "radio" {
            return what == "propagation" && self.suns.contains(name);
        }
        // Addresses of the programs connected to the radio.
        self.radios.contains(name) && rest != "client_list"
    }

    pub fn stream(&self, what: &str, endpoint: &str, receiver: u32) -> bool {
        let mut all = self.streams.iter();
        all.any(|(s, e, r)| *s == what && e == endpoint && *r == receiver)
    }

    /// The first message of the live connection.
    pub fn hello(&self, mut hello: Value) -> Value {
        if let Some(s) = hello["state"].as_object_mut() {
            s.retain(|k, _| self.state(k));
        }
        let mut shows = hello["panels"][&self.panel].take();
        if let Some(s) = shows.as_object_mut() {
            s.retain(|c, _| self.controls.contains(c));
        }
        let spots = if self.spots {
            hello["spots"].take()
        } else {
            json!([])
        };
        json!({
            "t": "hello",
            "version": hello["version"],
            "state": hello["state"],
            "profile": self.profile,
            "panels": { &self.panel: shows },
            "spots": spots,
        })
    }

    /// A later one, as far as it is for listeners.
    pub fn event(&self, text: &str) -> Option<String> {
        let ev: Value = serde_json::from_str(text).ok()?;
        let as_str = |k: &str| ev[k].as_str().unwrap_or("");
        match as_str("t") {
            "state" => self.state(as_str("key")),
            "panel" => as_str("panel") == self.panel && self.controls.contains(as_str("control")),
            "spots" => self.spots,
            // Without the message: it can name files and devices.
            "profile" => {
                return Some(json!({ "t": "profile", "ok": ev["ok"], "message": "" }).to_string())
            }
            _ => false,
        }
        .then(|| text.to_string())
    }
}

/// So many listeners at once; more would take the radio's computer and its
/// internet connection away from the operator.
pub const PAGES: usize = 20;
const STREAMS_OPEN: usize = 5 * PAGES;

/// Who listens now: pages by account, and streams.
#[derive(Clone, Default)]
pub struct Seats(Arc<Mutex<(HashMap<String, usize>, usize)>>);

/// A place that is free again when this goes.
pub struct Seat {
    seats: Seats,
    /// The account of a page; None for a stream.
    page: Option<String>,
}

impl Seats {
    pub fn page(&self, account: &str) -> Option<Seat> {
        let mut g = self.0.lock().unwrap();
        if g.0.values().sum::<usize>() >= PAGES {
            return None;
        }
        *g.0.entry(account.to_string()).or_default() += 1;
        let page = Some(account.to_string());
        let seats = self.clone();
        Some(Seat { seats, page })
    }

    pub fn stream(&self) -> Option<Seat> {
        let mut g = self.0.lock().unwrap();
        if g.1 >= STREAMS_OPEN {
            return None;
        }
        g.1 += 1;
        let (seats, page) = (self.clone(), None);
        Some(Seat { seats, page })
    }

    /// How many pages of an account are open.
    pub fn of(&self, account: &str) -> usize {
        let g = self.0.lock().unwrap();
        g.0.get(account).copied().unwrap_or(0)
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut g = self.seats.0.lock().unwrap();
        match &self.page {
            Some(account) => {
                if let Some(n) = g.0.get_mut(account) {
                    *n = n.saturating_sub(1);
                }
            }
            None => g.1 = g.1.saturating_sub(1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> Value {
        json!({
            "endpoints": {
                "a": { "kind": "tci", "url": "ws://10.0.0.5:50001" },
                "b": { "kind": "tci", "url": "ws://10.0.0.6:50001" },
                "stick": { "kind": "rtl_tcp", "host": "10.0.0.7" },
                "log": { "kind": "wavelog", "url": "https://log", "accounts": { "x": { "token": "***" } } },
                "dx": { "kind": "dx_cluster", "host": "dx", "login": "me", "max_age_min": 20 },
            },
            "selectors": { "radio": ["a", "b"] },
            "users": { "op": { "password": "***", "role": "admin" } },
            "station": { "call": "DL0ABC", "grid": "JN58" },
            "surfaces": {
                "swl": { "kind": "web", "title": "SWL", "controls": {
                    "wf": { "type": "spectrum", "at": [0, 0] },
                    "snd": { "type": "audio", "at": [0, 1] },
                    "ptt": { "type": "button", "at": [0, 2] },
                    "mic": { "type": "microphone", "at": [0, 3] },
                } },
                "shack": { "kind": "web", "controls": { "f": { "type": "frequency" } } },
            },
            "mappings": [
                { "name": "secret name", "input": { "surface": "swl", "control": "ptt" }, "control": "button",
                  "action": { "macro": [ { "mqtt_publish": { "endpoint": "mq", "topic": "home/tx" } }, { "set": { "key": "var.light", "value": true } } ] } },
                { "input": { "surface": "shack", "control": "f" }, "control": "knob", "action": { "set": { "key": "radio.stick.gain" } } },
            ],
            "feedback": [
                { "key": "radio.$radio.rx1.vfo.a.freq", "output": { "surface": ["swl", "shack"], "control": "wf" } },
                { "key": "radio.a.rx2.vfo.a.freq", "output": { "surface": "swl", "control": "snd" } },
                { "key": "radio.stick.rx1.vfo.a.freq", "output": { "surface": "swl", "control": "mic" } },
            ],
        })
    }

    #[test]
    fn only_the_panel_is_left_of_the_profile() {
        let a = Allowed::new(&profile(), "swl").unwrap();
        let text = a.profile.to_string();
        for secret in [
            "10.0.0",
            "wavelog",
            "token",
            "users",
            "password",
            "home/tx",
            "secret name",
            "shack",
            "stick",
            "JN58",
            "microphone",
            "\"me\"",
        ] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
        assert_eq!(a.profile["endpoints"]["a"], json!({ "kind": "tci" }));
        assert_eq!(a.profile["endpoints"]["dx"]["max_age_min"], 20);
        assert!(Allowed::new(&profile(), "gone").is_none());
        let mut off = profile();
        off["disabled"] = json!(["swl"]);
        assert!(Allowed::new(&off, "swl").is_none());
    }

    #[test]
    fn only_its_radios_and_receivers_are_heard() {
        let a = Allowed::new(&profile(), "swl").unwrap();
        assert!(a.stream("spectrum", "a", 1) && a.stream("spectrum", "b", 1));
        assert!(a.stream("audio", "a", 2));
        assert!(!a.stream("audio", "a", 1), "another receiver");
        assert!(!a.stream("audio", "b", 2), "another radio");
        assert!(!a.stream("audio", "stick", 1), "only on the microphone");
        assert!(!a.stream("ft8", "a", 1) && !a.stream("record", "a", 1));
        assert!(a.state("radio.a.rx1.mode") && a.state("var.radio") && a.state("var.light"));
        for k in [
            "radio.a.client_list",
            "radio.log.assign.a",
            "radio.stick.gain",
            "var.x",
            "midi",
        ] {
            assert!(!a.state(k), "{k}");
        }
    }

    #[test]
    fn only_its_events_arrive() {
        let a = Allowed::new(&profile(), "swl").unwrap();
        let ok = |v: Value| a.event(&v.to_string()).is_some();
        assert!(ok(
            json!({ "t": "state", "key": "radio.b.rx1.smeter", "value": 1 })
        ));
        assert!(ok(
            json!({ "t": "panel", "panel": "swl", "control": "wf", "show": {} })
        ));
        assert!(ok(json!({ "t": "spots", "spots": [] })));
        for v in [
            json!({ "t": "panel", "panel": "swl", "control": "mic", "show": {} }),
            json!({ "t": "panel", "panel": "shack", "control": "f", "show": {} }),
            json!({ "t": "log", "text": "x" }),
            json!({ "t": "traffic", "text": "x" }),
            json!({ "t": "midi" }),
            json!({ "t": "status", "name": "a" }),
            json!({ "t": "contest" }),
        ] {
            assert!(!ok(v.clone()), "{v}");
        }
        let p = json!({ "t": "profile", "ok": false, "message": "C:\\secret" });
        assert!(!a.event(&p.to_string()).unwrap().contains("secret"));
        let h = a.hello(json!({
            "version": "1", "path": "C:\\x", "logs": ["l"], "status": { "a": 1 }, "contest": {},
            "state": { "radio.a.rx1.mode": "CW", "radio.log.up": true },
            "panels": { "swl": { "wf": {}, "mic": {} }, "shack": {} }, "spots": [],
        }));
        let keys: Vec<_> = h.as_object().unwrap().keys().cloned().collect();
        let all = ["panels", "profile", "spots", "state", "t", "version"];
        assert_eq!(
            BTreeSet::from_iter(keys.iter().map(String::as_str)),
            BTreeSet::from(all)
        );
        assert_eq!(h["state"], json!({ "radio.a.rx1.mode": "CW" }));
        assert_eq!(h["panels"], json!({ "swl": { "wf": {} } }));
    }

    #[test]
    fn what_may_be_asked() {
        use axum::http::Method;
        for p in ["/api/ws", "/api/profile", "/api/audio/a/1", "/api/cw/a/1"] {
            assert!(may_ask(&Method::GET, p), "{p}");
            assert!(!may_ask(&Method::PUT, p), "{p}");
        }
        for p in [
            "/api/state",
            "/api/profile/yaml",
            "/api/record/a/1",
            "/api/recordings",
            "/api/host",
            "/api/contest",
            "/api/users",
            "/api/qsos",
            "/api/callbook",
            "/api/spots/dx",
        ] {
            assert!(!may_ask(&Method::GET, p), "{p}");
        }
    }

    #[test]
    fn places_are_limited_and_come_back() {
        let s = Seats::default();
        let mut all: Vec<_> = (0..PAGES).map(|_| s.page("swl").unwrap()).collect();
        assert!(s.page("other").is_none());
        assert_eq!(s.of("swl"), PAGES);
        all.pop();
        assert!(s.page("other").is_some());
        assert!(s.stream().is_some());
    }
}
