// SPDX-License-Identifier: GPL-3.0-or-later
//! The stations in a Wavelog log, for the world map: what to ask Wavelog for,
//! and its ADIF answer. A log can be long, so it is read in pieces, and after
//! that only what was added. Each callsign is kept once.

use crate::wavelog::{api_base, is_v2};
use serde::Serialize;
use serde_json::{json, Value as Json};
use std::collections::HashMap;

/// QSOs in one answer: as many as API v2 gives. API v1 sends all at once.
const PIECE: u32 = 5000;

/// A station, and its latest QSO.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Worked {
    pub call: String,
    /// The latest locator that was logged; empty if none was.
    pub grid: String,
    pub band: String,
    pub mode: String,
    /// UTC, such as `202612261750`.
    pub time: String,
    pub qsos: u32,
    /// Every band and mode it was worked in.
    pub on: Vec<(String, String)>,
}

/// What is known of the log of some station locations.
#[derive(Debug, Default)]
pub struct Log {
    pub stations: HashMap<String, Worked>,
    /// The last QSO that was read, as Wavelog counts them.
    pub last: u64,
}

/// Address and body to ask for the QSOs after `since`.
pub fn request(url: &str, token: &str, stations: &[u32], since: u64) -> (String, Option<Json>) {
    let base = api_base(url);
    if is_v2(token) {
        let ids: Vec<String> = stations.iter().map(u32::to_string).collect();
        let station = ids.join(",");
        let q = format!("format=adif&station_id={station}&since_id={since}&per_page={PIECE}");
        (format!("{base}/api/v2/qso?{q}"), None)
    } else {
        // Older ones take a single number only.
        let station = match stations {
            [one] => json!(one),
            all => json!(all),
        };
        let body = json!({ "key": token, "station_id": station, "fetchfromid": since });
        (format!("{base}/api/get_contacts_adif"), Some(body))
    }
}

impl Log {
    /// Take an answer in. True: there may be more. `None`: not such an answer.
    pub fn add(&mut self, token: &str, body: &Json) -> Option<bool> {
        let v2 = is_v2(token);
        let (d, count) = if v2 {
            (&body["data"], "exported")
        } else {
            (body, "exported_qsos")
        };
        let number = |v: &Json| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok());
        let count = number(&d[count])?;
        if count == 0 {
            return Some(false);
        }
        let last = number(&d["lastfetchedid"])?;
        for q in records(d["adif"].as_str()?) {
            self.take(q);
        }
        // The same answer again would never end.
        let more = v2 && count >= u64::from(PIECE) && last > self.last;
        self.last = self.last.max(last);
        Some(more)
    }

    fn take(&mut self, q: Worked) {
        if q.call.is_empty() {
            return;
        }
        let w = self.stations.entry(q.call.clone()).or_default();
        let grid = match (q.time >= w.time, q.grid.is_empty(), w.grid.is_empty()) {
            (true, false, _) | (_, false, true) => q.grid.clone(),
            _ => std::mem::take(&mut w.grid),
        };
        let qsos = w.qsos + 1;
        let mut on = std::mem::take(&mut w.on);
        let this = (q.band.clone(), q.mode.clone());
        if !on.contains(&this) {
            on.push(this);
        }
        if q.time >= w.time {
            *w = q;
        }
        w.grid = grid;
        w.qsos = qsos;
        w.on = on;
    }
}

/// The QSOs of an ADIF file, as far as they are needed here.
fn records(adif: &str) -> Vec<Worked> {
    let mut all = Vec::new();
    let (mut q, mut date, mut time) = (Worked::default(), String::new(), String::new());
    let mut sub = String::new();
    let mut rest = adif;
    while let Some(i) = rest.find('<') {
        rest = &rest[i + 1..];
        let Some(end) = rest.find('>') else { break };
        let mut tag = rest[..end].split(':');
        let name = tag.next().unwrap_or("").to_ascii_uppercase();
        let long = tag.next().and_then(|n| n.parse::<usize>().ok());
        if long.is_none() && name != "EOR" && name != "EOH" {
            continue; // A "<" in a text.
        }
        rest = &rest[end + 1..];
        // Characters for some programs, bytes for others: the shorter of the
        // two, and on to the next "<".
        let long = long.unwrap_or(0).min(rest.len());
        let long = (0..=long).rev().find(|n| rest.is_char_boundary(*n));
        let (value, after) = rest.split_at(long.unwrap_or(0));
        let value = value.trim();
        rest = after;
        match name.as_str() {
            "CALL" => q.call = value.to_ascii_uppercase(),
            "GRIDSQUARE" => q.grid = value.to_ascii_uppercase(),
            "BAND" => q.band = value.to_ascii_lowercase(),
            "MODE" => q.mode = value.into(),
            "SUBMODE" => sub = value.into(),
            "QSO_DATE" => date = value.into(),
            "TIME_ON" => time = value.chars().take(4).collect(),
            "EOH" | "EOR" => {
                let mut done = std::mem::take(&mut q);
                // FT4 is a submode of MFSK; nobody calls it that.
                if done.mode == "MFSK" && !sub.is_empty() {
                    done.mode = std::mem::take(&mut sub);
                }
                sub.clear();
                done.time = std::mem::take(&mut date) + &std::mem::take(&mut time);
                if name == "EOR" {
                    all.push(done);
                }
            }
            _ => {}
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADIF: &str = "Wavelog <ADIF_VER:5>3.1.4 <EOH>\n\
        <CALL:6>dl1abc<BAND:3>20M<MODE:4>MFSK<SUBMODE:3>FT4<GRIDSQUARE:6>JN58td<QSO_DATE:8>20260102<TIME_ON:6>101500<EOR>\n\
        <CALL:5>K1NO1<NAME:5>Jörg <QTH:9>a <b> <x:y<BAND:3>40m<MODE:2>CW<QSO_DATE:8>20260103<TIME_ON:4>0815<eor>\n\
        <CALL:6>DL1ABC<BAND:3>15m<MODE:3>SSB<QSO_DATE:8>20260105<TIME_ON:6>120000<EOR>\n\
        <CALL:6>DL1ABC<BAND:3>10m<MODE:3>SSB<GRIDSQUARE:4>JN57<QSO_DATE:8>20250105<TIME_ON:6>120000<EOR>";

    #[test]
    fn each_station_once_with_its_latest_qso() {
        let mut log = Log::default();
        let a = json!({ "exported_qsos": 4, "lastfetchedid": "77", "adif": ADIF });
        assert_eq!(log.add("key", &a), Some(false));
        assert_eq!((log.last, log.stations.len()), (77, 2));
        let w = &log.stations["DL1ABC"];
        assert_eq!(
            (w.band.as_str(), w.mode.as_str(), w.qsos),
            ("15m", "SSB", 3)
        );
        // The latest QSO had no locator, and the old one is no better.
        assert_eq!(
            (w.grid.as_str(), w.time.as_str()),
            ("JN58TD", "202601051200")
        );
        let on: Vec<_> = w.on.iter().map(|(b, m)| (&**b, &**m)).collect();
        assert_eq!(on, [("20m", "FT4"), ("15m", "SSB"), ("10m", "SSB")]);
        let k = &log.stations["K1NO1"];
        assert_eq!((k.band.as_str(), k.mode.as_str()), ("40m", "CW"));
        // Nothing new: Wavelog starts again at 0.
        let none = json!({ "exported_qsos": 0, "lastfetchedid": 0, "adif": null });
        assert_eq!(log.add("key", &none), Some(false));
        assert_eq!(log.last, 77);
        assert_eq!(log.add("key", &json!({ "status": "failed" })), None);
    }

    #[test]
    fn both_apis_are_asked_in_their_own_way() {
        let (url, body) = request("https://log.example", "wl2_x", &[3, 5], 12);
        assert!(url.ends_with(
            "/index.php/api/v2/qso?format=adif&station_id=3,5&since_id=12&per_page=5000"
        ));
        assert!(body.is_none());
        let (url, body) = request("https://log.example", "key", &[3], 12);
        assert!(url.ends_with("/index.php/api/get_contacts_adif"));
        let body = body.unwrap();
        assert_eq!(
            (&body["fetchfromid"], &body["station_id"]),
            (&json!(12), &json!(3))
        );
        let (_, body) = request("https://log.example", "key", &[3, 5], 12);
        assert_eq!(body.unwrap()["station_id"], json!([3, 5]));

        let mut log = Log::default();
        let full = json!({ "data": { "exported": 5000, "lastfetchedid": 9000, "adif": ADIF } });
        assert_eq!(log.add("wl2_x", &full), Some(true));
        assert_eq!(log.add("wl2_x", &full), Some(false), "no end");
    }
}
