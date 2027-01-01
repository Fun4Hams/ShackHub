// SPDX-License-Identifier: GPL-3.0-or-later
//! Looks places up at OpenStreetMap, for the bearing of a rotator. The list
//! built into the page knows countries and cities, this one villages too.
//!
//! Its rules (<https://operations.osmfoundation.org/policies/nominatim/>):
//! at most one request a second, only when someone asks and not while typing,
//! a name of our own, answers are kept, and the page says where they are from.

use shackhub_core::switch_box::encode as urlencode;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

const URL: &str = "https://nominatim.openstreetmap.org/search";
/// Between two requests.
const PAUSE: Duration = Duration::from_millis(1100);
/// Answers kept in memory.
const KEEP: usize = 500;
/// Longest question, in characters.
const LONG: usize = 100;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Place {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Default)]
struct Known {
    answers: HashMap<String, Vec<Place>>,
    last: Option<Instant>,
}

#[derive(Clone, Default)]
pub struct Client {
    known: Arc<Mutex<Known>>,
}

impl Client {
    /// `url`: another server than OpenStreetMap's own.
    pub async fn find(&self, url: Option<&str>, text: &str) -> Result<Vec<Place>, String> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let text = words.join(" ").to_lowercase();
        if text.is_empty() || text.chars().count() > LONG {
            return Err("Type the name of a place".into());
        }
        let key = format!("{} {text}", url.unwrap_or_default());
        // One at a time, whoever asks.
        let mut k = self.known.lock().await;
        if let Some(a) = k.answers.get(&key) {
            return Ok(a.clone());
        }
        if let Some(at) = k.last {
            tokio::time::sleep_until(at + PAUSE).await;
        }
        let found = ask(url.unwrap_or(URL), &text).await;
        k.last = Some(Instant::now());
        let found = found?;
        if k.answers.len() >= KEEP {
            k.answers.clear();
        }
        k.answers.insert(key, found.clone());
        Ok(found)
    }
}

async fn ask(url: &str, text: &str) -> Result<Vec<Place>, String> {
    crate::endpoint_util::ensure_tls();
    let failed = |e: reqwest::Error| {
        if e.is_timeout() {
            "OpenStreetMap does not answer".to_string()
        } else {
            "OpenStreetMap can't be reached".to_string()
        }
    };
    let answer = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(concat!("ShackHub/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(failed)?
        .get(format!(
            "{}?q={}&format=jsonv2&limit=5&accept-language=en",
            url,
            urlencode(text)
        ))
        .send()
        .await
        .map_err(failed)?;
    let code = answer.status();
    if !code.is_success() {
        return Err(format!("OpenStreetMap refuses to answer now ({code})"));
    }
    let text = answer.text().await.map_err(failed)?;
    places(&text).ok_or("OpenStreetMap gave an answer ShackHub does not understand".into())
}

fn places(json: &str) -> Option<Vec<Place>> {
    let all: Vec<serde_json::Value> = serde_json::from_str(json).ok()?;
    let number = |v: &serde_json::Value| v.as_str()?.parse::<f64>().ok().filter(|x| x.is_finite());
    all.iter()
        .map(|p| {
            Some(Place {
                name: p["display_name"].as_str()?.to_string(),
                lat: number(&p["lat"])?,
                lon: number(&p["lon"])?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::RawQuery, http::HeaderMap, http::StatusCode, routing::get, Router};

    #[tokio::test]
    async fn asks_once_and_not_too_often() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        let answer = move |RawQuery(q): RawQuery, h: HeaderMap| async move {
            let q = q.unwrap();
            let who = h["user-agent"].to_str().unwrap().to_string();
            assert!(
                who.starts_with("ShackHub/") && !q.contains("lat"),
                "{who} {q}"
            );
            log.lock().unwrap().push((Instant::now(), q.clone()));
            if q.contains("busy") {
                return Err(StatusCode::TOO_MANY_REQUESTS);
            }
            Ok(
                r#"[{"place_id":1,"lat":"47.5576","lon":"10.7498","category":"historic","display_name":"Neuschwanstein, Schwangau, Germany","boundingbox":["47.5","47.6","10.7","10.8"]}]"#,
            )
        };
        let app = Router::new().route("/", get(answer));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await });
        let (c, at) = (Client::default(), Some(url.as_str()));
        let a = c.find(at, " Schloß  Neuschwanstein").await.unwrap();
        assert_eq!((a[0].lat, a[0].lon), (47.5576, 10.7498));
        assert_eq!(c.find(at, "schloß neuschwanstein ").await.unwrap(), a);
        assert!(c.find(at, "busy").await.unwrap_err().contains("429"));
        assert!(c.find(at, "  ").await.is_err() && c.find(at, &"x".repeat(101)).await.is_err());
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(
            seen[0].1.starts_with("q=schlo%C3%9F%20neuschwanstein&"),
            "{}",
            seen[0].1
        );
        assert!(seen[1].0 - seen[0].0 >= Duration::from_secs(1));
    }

    #[test]
    fn understands_the_answer() {
        assert_eq!(places("[]"), Some(vec![]));
        assert_eq!(places("<html>"), None);
        assert_eq!(
            places(r#"[{"lat":"x","lon":"1","display_name":"a"}]"#),
            None
        );
    }
}
