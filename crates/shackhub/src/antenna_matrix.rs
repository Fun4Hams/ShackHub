// SPDX-License-Identifier: GPL-3.0-or-later
//! Finds out how an antenna matrix (github.com/Fun4Hams/antenna-matrix) is
//! set up, to fill in the form of an antenna switch: it describes itself in
//! JSON, over HTTP at `/status`, over MQTT retained at `<topic>/json`.

use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS};
use serde::{Deserialize, Serialize};
use shackhub_core::config::AntennaSwitch;
use std::time::Duration;

/// What to enter for the switch, named as in `AntennaSwitch`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Found {
    pub antennas: Vec<String>,
    /// The switch's own names for its ports.
    pub port_names: Vec<String>,
    pub set: String,
    pub payload: String,
    pub state: String,
    pub json: String,
    /// The relay modules answer.
    pub online: bool,
}

#[derive(Deserialize)]
struct Status {
    online: bool,
    radios: Vec<String>,
    antennas: Vec<String>,
}

fn status(text: &str) -> Option<Status> {
    let s: Status = serde_json::from_str(text).ok()?;
    let named = |l: &[String], most| {
        !l.is_empty() && l.len() <= most && l.iter().all(|n| !n.trim().is_empty())
    };
    (named(&s.radios, 16) && named(&s.antennas, 32)).then_some(s)
}

/// The answer to GET `/status`.
pub fn over_http(text: &str) -> Option<Found> {
    let s = status(text)?;
    Some(Found {
        antennas: s.antennas,
        port_names: s.radios,
        set: "/set".into(),
        payload: "port={port}&antenna={antenna}".into(),
        state: "/status".into(),
        json: "/ports/{port}".into(),
        online: s.online,
    })
}

/// A message on `topic`.
fn over_mqtt(topic: &str, text: &str) -> Option<Found> {
    let base = topic.strip_suffix("/json")?;
    let s = status(text)?;
    Some(Found {
        antennas: s.antennas,
        port_names: s.radios,
        set: format!("{base}/{{port}}/set"),
        payload: String::new(),
        state: format!("{base}/{{port}}/state"),
        json: String::new(),
        online: s.online,
    })
}

/// Looks for a matrix on the broker. The one whose topic is entered already is
/// preferred. An error is one of the connection.
pub async fn on_broker(cfg: &AntennaSwitch) -> Result<Option<Found>, String> {
    let (host, port) = crate::mqtt_client::host_port(&cfg.url);
    let id = format!("shackhub-{}-find", std::process::id());
    let mut opts = MqttOptions::new(id, host, port);
    if let (Some(u), Some(p)) = (&cfg.username, &cfg.password) {
        opts.set_credentials(u, p);
    }
    let (client, mut events) = AsyncClient::new(opts, 10);
    let mut found: Vec<Found> = Vec::new();
    let look = async {
        loop {
            match events.poll().await {
                Ok(Event::Incoming(Packet::ConnAck(_))) => {
                    // The topic of a matrix has mostly one to three levels.
                    for t in ["+/json", "+/+/json", "+/+/+/json"] {
                        client
                            .try_subscribe(t, QoS::AtMostOnce)
                            .map_err(|e| e.to_string())?;
                    }
                }
                Ok(Event::Incoming(Packet::Publish(p))) => {
                    let text = String::from_utf8_lossy(&p.payload);
                    if let Some(f) = over_mqtt(&p.topic, &text) {
                        let wanted = f.set == cfg.set;
                        found.push(f);
                        if wanted {
                            return Ok(());
                        }
                    }
                }
                Ok(_) => {}
                Err(e) => return Err(format!("cannot connect to {}: {e}", cfg.url)),
            }
        }
    };
    // Retained messages come at once.
    if let Ok(r) = tokio::time::timeout(Duration::from_millis(1500), look).await {
        r?;
    }
    let at = found.iter().position(|f| f.set == cfg.set).unwrap_or(0);
    Ok((at < found.len()).then(|| found.swap_remove(at)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = r#"{"online":true,"ports":{"1":0,"2":3},"ptt":[false,false],
        "radios":["FTX-1","HackRF"],"antennas":["Beam","Dipole","Loop"],"info":{"uptime":3}}"#;

    #[test]
    fn reads_how_the_matrix_is_set_up() {
        let f = over_http(STATUS).unwrap();
        assert_eq!(f.port_names, ["FTX-1", "HackRF"]);
        assert_eq!(f.antennas, ["Beam", "Dipole", "Loop"]);
        assert_eq!((f.set.as_str(), f.json.as_str()), ("/set", "/ports/{port}"));
        let f = over_mqtt("shack/ant/json", STATUS).unwrap();
        assert_eq!(f.set, "shack/ant/{port}/set");
        assert_eq!(f.state, "shack/ant/{port}/state");
        // Something else with a similar address.
        assert_eq!(over_mqtt("shack/ant/state", STATUS), None);
        assert_eq!(over_mqtt("shack/lamp/json", r#"{"online":true}"#), None);
        assert_eq!(over_http("<html>"), None);
    }
}
