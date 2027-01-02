// SPDX-License-Identifier: GPL-3.0-or-later
//! The weather at the station, for the antennas: the official warnings of the
//! Deutscher Wetterdienst with wind and gusts, through Bright Sky
//! (<https://brightsky.dev>). Only if there is such a device, because the
//! service learns where the station is.
//!
//! Keys `weather.<name>.`: `warning.level` (0 none … 4 extreme),
//! `warning.thunderstorm`, `warning.storm`, `warning.event`, `warning.from`,
//! `warning.until`, `wind`, `gust`, `gust_next` (the strongest of the next
//! 24 hours), `direction`, `temperature`, and `known`: whether the warnings
//! are fresh. No data is not an all-clear, so old warnings stay until they end.

use crate::endpoint_util::Reporter;
use crate::runtime::{EndpointCmd, Event};
use crate::web_data::{get, iso, time};
use serde::Serialize;
use serde_json::Value as Json;
use shackhub_core::logger::locator_to_latlon;
use shackhub_core::state::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

pub const SERVER: &str = "https://api.brightsky.dev";
const LOOK: Duration = Duration::from_secs(300);
/// After a failure.
const AGAIN: Duration = Duration::from_secs(60);
/// Where the DWD has no warnings, that does not change soon.
const ELSEWHERE: Duration = Duration::from_secs(3600);
const NOT_THERE: &str = "the DWD has no warnings for this place. It covers Germany only";
/// Warnings older than this are not fresh.
const FRESH_S: i64 = 20 * 60;
/// Wind measured longer ago is not shown as the present one.
const MEASURED_S: i64 = 2 * 3600;

/// From this level on a warning of wind counts as a storm: level 1 is often
/// only a fresh breeze.
const STORM: u8 = 2;

/// The last warnings of each place. A change of the profile starts the device
/// anew, and if the internet fails just then, they must not vanish.
#[derive(Debug, Clone, Default)]
struct Kept {
    place: String,
    all: Vec<Warning>,
    /// 0: never.
    read: i64,
}

fn kept() -> std::sync::MutexGuard<'static, HashMap<String, Kept>> {
    static KEPT: OnceLock<Mutex<HashMap<String, Kept>>> = OnceLock::new();
    let k = KEPT.get_or_init(Default::default);
    k.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Warning {
    pub id: String,
    /// 1 minor … 4 extreme, as the DWD colors them.
    pub level: u8,
    pub event: String,
    pub thunderstorm: bool,
    pub storm: bool,
    pub from: i64,
    /// Not every warning has an end yet.
    pub until: Option<i64>,
    pub text: String,
    pub advice: String,
}

/// The place, and its warnings, the worst first. `None`: not such an answer.
pub fn warnings(j: &Json) -> Option<(String, Vec<Warning>)> {
    let text = |a: &Json, k: &str| {
        let t = |lang| a[format!("{k}_{lang}")].as_str().map(str::trim);
        let t = t("en").filter(|t| !t.is_empty()).or(t("de"));
        t.unwrap_or("").to_string()
    };
    let mut all = Vec::new();
    for a in j["alerts"].as_array()? {
        // A test of the DWD, or the end of a danger.
        if a["status"] == "test" || a["response_type"] == "allclear" {
            continue;
        }
        let level = match a["severity"].as_str().unwrap_or("") {
            "extreme" => 4,
            "severe" => 3,
            "moderate" => 2,
            _ => 1,
        };
        let german = a["event_de"].as_str().unwrap_or("").to_uppercase();
        let event = text(a, "event");
        let english = event.to_lowercase();
        let calm = english.replace("thunderstorm", "");
        let has = |t: &str, all: &[&str]| all.iter().any(|w| t.contains(w));
        let thunderstorm = german.contains("GEWITTER") || calm != english;
        let wind = has(&german, &["BÖEN", "STURM", "ORKAN"])
            || has(&calm, &["gust", "gale", "storm", "hurricane"]);
        // A number in some answers.
        let id = a["alert_id"].as_str().map(String::from);
        all.push(Warning {
            id: id.unwrap_or_else(|| a["id"].to_string()),
            level,
            event,
            thunderstorm,
            storm: wind && level >= STORM,
            from: ["onset", "effective"]
                .iter()
                .find_map(|k| time(a[k].as_str()?))
                .unwrap_or(0),
            until: a["expires"].as_str().and_then(time),
            text: text(a, "description"),
            advice: text(a, "instruction"),
        });
    }
    all.sort_by_key(|w| (std::cmp::Reverse(w.level), w.from));
    let l = &j["location"];
    let place = l["name_short"].as_str().or(l["name"].as_str());
    Some((place.unwrap_or("").to_string(), all))
}

#[derive(Debug, Default, PartialEq)]
pub struct Wind {
    pub wind: Option<f64>,
    pub gust: Option<f64>,
    pub direction: Option<f64>,
    pub temperature: Option<f64>,
    pub station: String,
    pub km: Option<f64>,
}

/// What the nearest stations measured last, in km/h.
pub fn wind(j: &Json, now: i64) -> Option<Wind> {
    let w = j["weather"].as_object()?;
    let at = w.get("timestamp").and_then(|t| time(t.as_str()?))?;
    if now - at > MEASURED_S {
        return None;
    }
    let first = |all: &[&str]| all.iter().find_map(|k| w.get(*k)?.as_f64());
    let sources = j["sources"].as_array();
    let from = sources.and_then(|s| {
        let own = s.iter().find(|s| s["id"] == w["source_id"]);
        own.or(s.first())
    });
    Some(Wind {
        wind: first(&["wind_speed_10", "wind_speed_30", "wind_speed_60"]),
        gust: first(&[
            "wind_gust_speed_10",
            "wind_gust_speed_30",
            "wind_gust_speed_60",
        ]),
        direction: first(&[
            "wind_direction_10",
            "wind_direction_30",
            "wind_direction_60",
        ]),
        temperature: first(&["temperature"]),
        station: from
            .and_then(|s| s["station_name"].as_str())
            .unwrap_or("")
            .into(),
        km: from
            .and_then(|s| s["distance"].as_f64())
            .map(|m| (m / 1000.0).round()),
    })
}

/// The strongest gust that is expected from now on, and when.
pub fn next_gust(j: &Json, now: i64) -> Option<(f64, i64)> {
    let all = j["weather"].as_array()?.iter().filter_map(|h| {
        let at = time(h["timestamp"].as_str()?)?;
        (at > now && at <= now + 86400).then_some((h["wind_gust_speed"].as_f64()?, at))
    });
    all.reduce(|a, b| if b.0 > a.0 { b } else { a })
}

pub struct Place {
    server: String,
    /// The middle of the square, then points near its corners: at the coast
    /// and the border the middle can be outside of Germany.
    points: Vec<String>,
}

impl Place {
    /// The middle of the locator's square, about 5 km wide. Warnings are for
    /// municipalities, so four characters are not enough.
    pub fn new(server: Option<&str>, grid: Option<&str>) -> Result<Self, String> {
        let grid = grid.unwrap_or("").trim();
        if grid.is_empty() {
            return Err("Enter your locator under Settings → Your station".into());
        }
        if grid.chars().count() < 6 {
            return Err("The weather needs a locator with six characters, such as JN58td".into());
        }
        let six: String = grid.chars().take(6).collect();
        let (lat, lon) = locator_to_latlon(&six).ok_or("The locator is not right")?;
        Ok(Place {
            server: server.unwrap_or(SERVER).trim_end_matches('/').into(),
            points: [(0, 0), (1, 1), (1, -1), (-1, 1), (-1, -1)]
                .map(|(n, e)| {
                    let (lat, lon) = (lat + 0.016 * n as f64, lon + 0.033 * e as f64);
                    format!("lat={lat:.2}&lon={lon:.2}")
                })
                .into(),
        })
    }

    async fn ask(&self, what: &str, more: &str, age: Duration) -> Result<Json, String> {
        self.ask_at(&self.points[0], what, more, age).await
    }

    async fn ask_at(
        &self,
        at: &str,
        what: &str,
        more: &str,
        age: Duration,
    ) -> Result<Json, String> {
        let t = get(&format!("{}/{what}?{at}{more}", self.server), age).await?;
        serde_json::from_str(&t).map_err(|_| "Bright Sky sends something else than data".into())
    }

    pub async fn warnings(&self) -> Result<(String, Vec<Warning>), String> {
        for at in &self.points {
            match self.ask_at(at, "alerts", "", AGAIN).await {
                // Not a municipality of Germany.
                Err(e) if e.ends_with("404 Not Found") => continue,
                Err(e) => return Err(e),
                Ok(j) => return warnings(&j).ok_or("Bright Sky sends no warnings".into()),
            }
        }
        Err(NOT_THERE.into())
    }
}

fn now() -> i64 {
    crate::wavelog_client::unix_now() as i64
}

/// What is not over yet, in the keys.
fn report(rep: &Reporter, all: &[Warning], read: i64) {
    let now = now();
    let all: Vec<&Warning> = all
        .iter()
        .filter(|w| w.until.is_none_or(|t| t > now))
        .collect();
    let worst = all.first();
    let text = |t: Option<i64>| Value::Text(t.map(iso).unwrap_or_default());
    let known = now - read < FRESH_S;
    // Without fresh data nothing may look like an all-clear: then empty.
    let unless_unknown = |v: Value, warns: bool| match known || warns {
        true => v,
        false => Value::Text(String::new()),
    };
    rep.state("known", Value::Bool(known));
    let level = worst.map_or(0, |w| w.level);
    rep.state(
        "warning.level",
        unless_unknown(Value::Number(level.into()), level > 0),
    );
    let any = |f: fn(&Warning) -> bool| {
        let warns = all.iter().any(|w| f(w));
        unless_unknown(Value::Bool(warns), warns)
    };
    rep.state("warning.thunderstorm", any(|w| w.thunderstorm));
    rep.state("warning.storm", any(|w| w.storm));
    rep.state(
        "warning.event",
        Value::Text(worst.map_or(String::new(), |w| w.event.clone())),
    );
    rep.state("warning.from", text(worst.map(|w| w.from)));
    rep.state("warning.until", text(worst.and_then(|w| w.until)));
    let list = serde_json::to_string(&all).unwrap_or_default();
    rep.state("warnings", Value::Text(list));
}

pub async fn run(
    name: String,
    server: Option<String>,
    grid: Option<String>,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let rep = Reporter::new(&name, "weather", events);
    let place = match Place::new(server.as_deref(), grid.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            rep.log(format!("cannot start: {e}"));
            while cmds.recv().await.is_some() {}
            return;
        }
    };
    let here = place.server.clone() + &place.points[0];
    let about = |k: &Kept| {
        rep.state("place", Value::Text(k.place.clone()));
        rep.state(
            "read",
            match k.read {
                0 => Value::Text(String::new()),
                t => Value::Number(t as f64),
            },
        );
    };
    let mut now_known = kept().get(&here).cloned().unwrap_or_default();
    about(&now_known);
    report(&rep, &now_known.all, now_known.read);
    let mut last = None;
    let mut due = tokio::time::Instant::now();
    let mut tick = tokio::time::interval(Duration::from_secs(20));
    loop {
        tokio::select! {
            c = cmds.recv() => match c {
                Some(_) => continue,
                None => return,
            },
            _ = tick.tick() => {}
        }
        if tokio::time::Instant::now() >= due {
            let r = place.warnings().await;
            let problem = r.as_ref().err().cloned();
            due = tokio::time::Instant::now()
                + match &r {
                    Ok(_) => LOOK,
                    Err(e) if e == NOT_THERE => ELSEWHERE,
                    Err(_) => AGAIN,
                };
            if let Ok((place, all)) = r {
                now_known = Kept {
                    place,
                    all,
                    read: now(),
                };
                about(&now_known);
                kept().insert(here.clone(), now_known.clone());
            }
            if last.as_ref() != Some(&problem) {
                match &problem {
                    None => rep.log("connected: weather warnings of the DWD, through Bright Sky"),
                    Some(e) => rep.log(format!("disconnected: no weather warnings: {e}")),
                }
                last = Some(problem);
            }
            // The wind is nice to have: its failures are not shown.
            let number = |k: &str, v: Option<f64>| {
                rep.state(k, v.map_or(Value::Text(String::new()), Value::Number));
            };
            let j = place.ask("current_weather", "", AGAIN).await.ok();
            let w = j.and_then(|j| wind(&j, now())).unwrap_or_default();
            number("wind", w.wind);
            number("gust", w.gust);
            number("direction", w.direction);
            number("temperature", w.temperature);
            rep.state("station", Value::Text(w.station));
            number("station_km", w.km);
            let day = |t: i64| iso(t)[..10].to_string();
            let span = format!("&date={}&last_date={}", day(now()), day(now() + 2 * 86400));
            let j = place.ask("weather", &span, 2 * LOOK).await.ok();
            let next = j.and_then(|j| next_gust(&j, now()));
            number("gust_next", next.map(|n| n.0));
            rep.state(
                "gust_next_at",
                Value::Text(next.map(|n| iso(n.1)).unwrap_or_default()),
            );
        }
        report(&rep, &now_known.all, now_known.read);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn alert(severity: &str, en: &str, de: &str, onset: &str) -> Json {
        json!({
            "id": 7, "alert_id": format!("2.49.{en}"), "status": "actual", "response_type": "prepare",
            "effective": "2027-01-02T14:33:00+00:00", "onset": onset, "expires": "2027-01-03T11:00:00+00:00",
            "severity": severity, "event_en": en, "event_de": de,
            "description_en": "There is a risk.", "description_de": "Es besteht Gefahr.",
            "instruction_en": "", "instruction_de": "Gegenstände sichern"
        })
    }

    #[test]
    fn warnings_of_the_dwd() {
        let soon = "2027-01-02T18:00:00+00:00";
        let mut test = alert("extreme", "hurricane", "ORKAN", soon);
        test["status"] = json!("test");
        let mut over = alert("severe", "thunderstorm", "GEWITTER", soon);
        over["response_type"] = json!("allclear");
        let mut sea = alert("minor", "near gale", "BÖEN", soon);
        sea["expires"] = Json::Null;
        sea["alert_id"] = json!(7);
        let j = json!({
            "alerts": [
                alert("minor", "wind gusts", "WINDBÖEN", soon),
                alert("moderate", "strong thunderstorm", "STARKES GEWITTER", soon),
                alert("severe", "violent storm", "ORKANARTIGE BÖEN", soon),
                alert("moderate", "snowfall", "SCHNEEFALL", soon), test, over, sea
            ],
            "location": { "name": "Gemeinde Helgoland", "name_short": "Helgoland" }
        });
        let (place, all) = warnings(&j).unwrap();
        assert_eq!(place, "Helgoland");
        let short = |w: &Warning| (w.level, w.thunderstorm, w.storm);
        let short: Vec<_> = all.iter().map(short).collect();
        let (t, f) = (true, false);
        // A thunderstorm alone is no storm, nor are gusts of level 1.
        assert_eq!(
            short,
            [(3, f, t), (2, t, f), (2, f, f), (1, f, f), (1, f, f)]
        );
        assert_eq!(iso(all[0].from), "2027-01-02T18:00Z");
        assert_eq!(all[0].advice, "Gegenstände sichern");
        assert_eq!((all[4].id.as_str(), all[4].until), ("7", None));
        assert_eq!(warnings(&json!({ "title": "Not found" })), None);
        let none = json!({ "alerts": [], "location": { "name_short": "B.-Mitte" } });
        assert_eq!(warnings(&none), Some(("B.-Mitte".into(), vec![])));
    }

    #[test]
    fn wind_now_and_next() {
        let j = json!({
            "weather": { "source_id": 2, "timestamp": "2027-01-02T15:00:00+00:00", "temperature": 6.4,
                "wind_speed_10": null, "wind_speed_30": 23.4, "wind_gust_speed_10": 33.1, "wind_direction_10": 260 },
            "sources": [{ "id": 1, "station_name": "Far", "distance": 9000 },
                { "id": 2, "station_name": "Helgoland", "distance": 572 }]
        });
        let at = time("2027-01-02T15:33:00Z").unwrap();
        let w = wind(&j, at).unwrap();
        assert_eq!(
            (w.wind, w.gust, w.direction),
            (Some(23.4), Some(33.1), Some(260.0))
        );
        assert_eq!((w.station.as_str(), w.km), ("Helgoland", Some(1.0)));
        assert_eq!(wind(&j, at + 3 * 3600), None);
        let hour = |t: &str, g: Json| json!({ "timestamp": t, "wind_gust_speed": g });
        let j = json!({ "weather": [
            hour("2027-01-02T14:00:00+00:00", json!(90)), hour("2027-01-02T20:00:00+00:00", json!(42.6)),
            hour("2027-01-02T21:00:00+00:00", Json::Null), hour("2027-01-02T22:00:00+00:00", json!(40)),
            hour("2027-01-04T01:00:00+00:00", json!(99))
        ] });
        let when = time("2027-01-02T20:00:00Z").unwrap();
        assert_eq!(next_gust(&j, at), Some((42.6, when)));
    }

    #[test]
    fn a_place_needs_six_characters() {
        let at = |g| Place::new(None, g).map(|p| p.points[0].clone());
        assert_eq!(at(Some("JO62qm33")).unwrap(), "lat=52.52&lon=13.38");
        let sea = Place::new(None, Some("JO34wd")).unwrap().points;
        assert_eq!(sea[..2], ["lat=54.15&lon=7.88", "lat=54.16&lon=7.91"]);
        for bad in [None, Some(""), Some("JO62"), Some("ZZ99zz")] {
            assert!(at(bad).is_err(), "{bad:?}");
        }
    }
}
