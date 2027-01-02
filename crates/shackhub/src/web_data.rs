// SPDX-License-Identifier: GPL-3.0-or-later
//! Public data from the internet, such as weather and propagation: fetched
//! once for all pages, and not again after every change of the profile.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(20);
/// More than any of the answers needs.
const MOST: usize = 2_000_000;

/// The answer of an address, at most so old.
pub async fn get(url: &str, age: Duration) -> Result<String, String> {
    static KEPT: OnceLock<Mutex<HashMap<String, (Instant, String)>>> = OnceLock::new();
    let kept = || {
        let k = KEPT.get_or_init(Default::default);
        k.lock().unwrap_or_else(|e| e.into_inner())
    };
    if let Some((at, text)) = kept().get(url) {
        if at.elapsed() < age {
            return Ok(text.clone());
        }
    }
    crate::endpoint_util::ensure_tls();
    let host = reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(String::from))
        .ok_or("The address is not right")?;
    let failed = |e: reqwest::Error| match e.is_timeout() {
        true => format!("{host} does not answer"),
        false => format!("{host} can't be reached"),
    };
    let client = reqwest::Client::builder()
        .timeout(PATIENCE)
        .user_agent(concat!("ShackHub/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(failed)?;
    let mut r = client.get(url).send().await.map_err(failed)?;
    if !r.status().is_success() {
        return Err(format!("{host} answers with {}", r.status()));
    }
    let mut all = Vec::new();
    while let Some(piece) = r.chunk().await.map_err(failed)? {
        all.extend_from_slice(&piece);
        if all.len() > MOST {
            return Err(format!("{host} sends too much"));
        }
    }
    let text = String::from_utf8_lossy(&all).into_owned();
    let mut k = kept();
    k.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(7200));
    k.insert(url.to_string(), (Instant::now(), text.clone()));
    Ok(text)
}

/// Seconds since 1970 of `2027-01-02T18:00:00+01:00`, also with a space, with
/// `Z`, or without a zone (UTC).
pub fn time(t: &str) -> Option<i64> {
    let n = |a: usize, b: usize| t.get(a..b)?.parse::<u64>().ok();
    let day = shackhub_core::dxcluster::days(n(0, 4)?, n(5, 7)?, n(8, 10)?)?;
    let s = day * 86400 + n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19).unwrap_or(0);
    let rest = t.get(16..).unwrap_or("");
    let zone = match rest.find(['+', '-']) {
        None => 0,
        Some(i) => {
            let z = &rest[i + 1..];
            let m = |a, b| z.get(a..b).and_then(|x: &str| x.parse::<i64>().ok());
            let s = m(0, 2)? * 3600 + m(3, 5).or(m(2, 4)).unwrap_or(0) * 60;
            if rest[i..].starts_with('-') {
                -s
            } else {
                s
            }
        }
    };
    Some(s as i64 - zone)
}

/// The same way back, in UTC.
pub fn iso(t: i64) -> String {
    let (day, clock) = shackhub_core::qso::utc(t.max(0) as u64);
    let p = |s: &str, a: usize, b: usize| s.get(a..b).unwrap_or("").to_string();
    format!(
        "{}-{}-{}T{}:{}Z",
        p(&day, 0, 4),
        p(&day, 4, 6),
        p(&day, 6, 8),
        p(&clock, 0, 2),
        p(&clock, 2, 4)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        let t = time("2027-01-02T18:00:00+01:00").unwrap();
        assert_eq!(iso(t), "2027-01-02T17:00Z");
        for same in [
            "2027-01-02T17:00:00Z",
            "2027-01-02 17:00:00.000",
            "2027-01-02T17:00",
        ] {
            assert_eq!(time(same), Some(t), "{same}");
        }
        assert_eq!(time("2027-01-02T12:30:00-04:30"), Some(t));
        assert_eq!(time("soon"), None);
    }
}
