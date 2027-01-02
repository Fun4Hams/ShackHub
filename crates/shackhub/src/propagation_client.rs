// SPDX-License-Identifier: GPL-3.0-or-later
//! Propagation: solar flux, K index and the storm scales of NOAA's Space
//! Weather Prediction Center, and the band conditions of N0NBH
//! (<https://www.hamqsl.com/solar.html>).
//!
//! Keys `propagation.<name>.`: `flux`, `sunspots`, `a`, `k`, `xray`,
//! `blackout`, `radiation`, `storm` (NOAA's scales R, S and G, 0 to 5) and
//! `band.80m-40m.day` … `Good`, `Fair` or `Poor`.

use crate::endpoint_util::Reporter;
use crate::runtime::{EndpointCmd, Event};
use crate::web_data::get;
use serde_json::Value as Json;
use shackhub_core::state::Value;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

pub const NOAA: &str = "https://services.swpc.noaa.gov";
pub const HAMQSL: &str = "https://www.hamqsl.com";
/// A radio blackout comes without notice.
const LOOK: Duration = Duration::from_secs(300);
/// The author asks for at most once an hour.
const BANDS: Duration = Duration::from_secs(3660);

/// NOAA's scales of now: R, S, G.
pub fn scales(j: &Json) -> Option<[f64; 3]> {
    let now = j.get("0")?;
    let one = |k: &str| {
        let s = &now[k]["Scale"];
        s.as_f64().or_else(|| s.as_str()?.trim().parse().ok())
    };
    Some([one("R")?, one("S")?, one("G")?])
}

/// The latest K index: a list of lists with a head, or of objects.
pub fn planetary_k(j: &Json) -> Option<f64> {
    let last = j.as_array()?.last()?;
    let k = last.get(1).or(last.get("Kp")).or(last.get("kp_index"))?;
    k.as_f64().or_else(|| k.as_str()?.trim().parse().ok())
}

/// What N0NBH says, as keys and values.
pub fn hamqsl(xml: &str) -> Option<Vec<(String, Value)>> {
    let d = roxmltree::Document::parse(xml).ok()?;
    let data = d.descendants().find(|n| n.has_tag_name("solardata"))?;
    let get = |t: &str| {
        let n = data.children().find(|n| n.has_tag_name(t))?;
        n.text().map(str::trim).filter(|t| !t.is_empty())
    };
    let mut all = Vec::new();
    for (tag, key) in [
        ("solarflux", "flux"),
        ("sunspots", "sunspots"),
        ("aindex", "a"),
        ("kindex", "k"),
    ] {
        if let Some(v) = get(tag).and_then(|t| t.parse().ok()) {
            all.push((key.into(), Value::Number(v)));
        }
    }
    for (tag, key) in [
        ("xray", "xray"),
        ("updated", "bands_from"),
        ("signalnoise", "noise"),
    ] {
        if let Some(t) = get(tag) {
            all.push((key.into(), Value::Text(t.into())));
        }
    }
    for b in d.descendants().filter(|n| n.has_tag_name("band")) {
        if let (Some(name), Some(time), Some(t)) =
            (b.attribute("name"), b.attribute("time"), b.text())
        {
            all.push((format!("band.{name}.{time}"), Value::Text(t.trim().into())));
        }
    }
    (!all.is_empty()).then_some(all)
}

pub struct Sources {
    noaa: String,
    hamqsl: String,
}

impl Sources {
    /// One other server for both is for tests.
    pub fn new(server: Option<&str>) -> Self {
        let or = |s: &str| server.unwrap_or(s).trim_end_matches('/').to_string();
        Sources {
            noaa: or(NOAA),
            hamqsl: or(HAMQSL),
        }
    }

    async fn noaa(&self, what: &str) -> Result<Json, String> {
        let t = get(&format!("{}/{what}", self.noaa), LOOK / 2).await?;
        serde_json::from_str(&t).map_err(|_| "NOAA sends something else than data".into())
    }

    pub async fn bands(&self) -> Result<Vec<(String, Value)>, String> {
        let t = get(&format!("{}/solarxml.php", self.hamqsl), BANDS).await?;
        hamqsl(&t).ok_or_else(|| "hamqsl.com sends something else than data".into())
    }

    pub async fn now(&self) -> Result<[f64; 3], String> {
        let j = self.noaa("products/noaa-scales.json").await?;
        scales(&j).ok_or_else(|| "NOAA sends no scales".into())
    }

    async fn k(&self) -> Option<f64> {
        let j = self.noaa("products/noaa-planetary-k-index.json").await;
        planetary_k(&j.ok()?)
    }
}

pub async fn run(
    name: String,
    server: Option<String>,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let rep = Reporter::new(&name, "propagation", events);
    let from = Sources::new(server.as_deref());
    let mut tick = tokio::time::interval(LOOK);
    let mut last = None;
    loop {
        tokio::select! {
            c = cmds.recv() => match c {
                Some(_) => continue,
                None => return,
            },
            _ = tick.tick() => {}
        }
        let (bands, now, k) = tokio::join!(from.bands(), from.now(), from.k());
        let mut problems = Vec::new();
        match bands {
            Ok(all) => {
                for (key, v) in all {
                    // NOAA's own is newer.
                    if key != "k" || k.is_none() {
                        rep.state(&key, v);
                    }
                }
            }
            Err(e) => problems.push(e),
        }
        match now {
            Ok(all) => {
                for (key, v) in ["blackout", "radiation", "storm"].iter().zip(all) {
                    rep.state(key, Value::Number(v));
                }
                rep.state(
                    "read",
                    Value::Number(crate::wavelog_client::unix_now() as f64),
                );
            }
            Err(e) => problems.push(e),
        }
        if let Some(k) = k {
            rep.state("k", Value::Number(k));
        }
        let problem = problems.join(", ");
        if last.as_ref() != Some(&problem) {
            match problem.as_str() {
                "" => rep.log("connected: propagation from NOAA and hamqsl.com"),
                p => rep.log(format!("disconnected: {p}")),
            }
            last = Some(problem);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn noaa() {
        let j = json!({
            "-1": { "R": { "Scale": "5" } },
            "0": { "R": { "Scale": "2", "Text": "moderate" }, "S": { "Scale": "0" }, "G": { "Scale": "1" } },
            "1": { "R": { "Scale": null }, "S": { "Scale": null }, "G": { "Scale": "0" } }
        });
        assert_eq!(scales(&j), Some([2.0, 0.0, 1.0]));
        assert_eq!(scales(&json!({ "0": { "R": { "Scale": null } } })), None);
        let now = json!([{ "time_tag": "2027-01-02T09:00:00", "Kp": 2.0 }, { "time_tag": "2027-01-02T12:00:00", "Kp": 1.67 }]);
        assert_eq!(planetary_k(&now), Some(1.67));
        // As it was until 2026.
        let old = json!([["time_tag", "Kp"], ["2026-01-02 12:00:00.000", "1.33"]]);
        assert_eq!(planetary_k(&old), Some(1.33));
    }

    #[test]
    fn n0nbh() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" ?>
<solar><solardata><source url="http://www.hamqsl.com/solar.html">N0NBH</source>
<updated> 02 Jan 2027 1533 GMT</updated><solarflux>112</solarflux><aindex> 14</aindex><kindex> 1</kindex>
<xray>B8.7</xray><sunspots>54</sunspots><signalnoise>S0-S1</signalnoise><fof2></fof2><muf>NoRpt</muf>
<calculatedconditions><band name="80m-40m" time="day">Fair</band><band name="12m-10m" time="night">Poor</band></calculatedconditions>
</solardata></solar>"#;
        let all = hamqsl(xml).unwrap();
        let get = |k: &str| all.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone());
        assert_eq!(get("flux"), Some(Value::Number(112.0)));
        assert_eq!(get("a"), Some(Value::Number(14.0)));
        assert_eq!(get("band.80m-40m.day"), Some(Value::Text("Fair".into())));
        assert_eq!(get("band.12m-10m.night"), Some(Value::Text("Poor".into())));
        assert_eq!(get("noise"), Some(Value::Text("S0-S1".into())));
        assert_eq!(hamqsl("<html>busy</html>"), None);
    }
}
