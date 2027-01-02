// SPDX-License-Identifier: GPL-3.0-or-later
//! Who hears us: the live spots of PSK Reporter with our own callsign, from
//! mqtt.pskreporter.info, for the world map. Only if that is switched on,
//! because the service learns our callsign and address. One connection for
//! all pages.

use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const SERVER: &str = "mqtt.pskreporter.info:1883";
/// As long as the map can look back.
const KEEP_S: i64 = 3 * 3600;
const MOST: usize = 5000;
/// The service asks for patience after a failure, and more each time.
const PAUSE: Duration = Duration::from_secs(5);
const LONGEST_PAUSE: Duration = Duration::from_secs(120);
/// Look at the settings this often.
const LOOK: Duration = Duration::from_secs(2);

/// A station that heard us, the latest report for each band.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hearer {
    pub call: String,
    pub grid: String,
    pub band: String,
    pub mode: String,
    pub hz: f64,
    pub snr: Option<i32>,
    /// Unix time in seconds.
    pub at: i64,
}

/// What the pages get.
#[derive(Debug, Clone, Default, Serialize)]
pub struct HeardBy {
    pub on: bool,
    /// The callsign that is looked for.
    pub call: String,
    /// Why there is nothing.
    pub why: String,
    pub stations: Vec<Hearer>,
}

/// The callsign to look for, and the server as `host:port`.
#[derive(Debug, Clone, PartialEq)]
pub struct Setup {
    pub call: String,
    pub server: String,
}

#[derive(Default)]
struct Inner {
    setup: Option<Setup>,
    why: String,
    heard: HashMap<(String, String), Hearer>,
}

#[derive(Clone, Default)]
pub struct Ears(Arc<Mutex<Inner>>);

/// A spot as the service sends it.
#[derive(Deserialize)]
struct Spot {
    f: f64,
    md: String,
    rp: Option<i32>,
    t: i64,
    sc: String,
    rc: String,
    #[serde(default)]
    rl: String,
}

fn topic(call: &str) -> String {
    format!("pskr/filter/v2/+/+/{}/#", call.replace('/', "."))
}

impl Ears {
    /// `setup` tells what is in the settings: nothing if it is switched off.
    pub fn start(setup: impl FnMut() -> Option<Setup> + Send + 'static) -> Self {
        let ears = Ears::default();
        tokio::spawn(run(ears.clone(), setup));
        ears
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn now(&self) -> HeardBy {
        let mut i = self.inner();
        let from = crate::wavelog_client::unix_now() as i64 - KEEP_S;
        i.heard.retain(|_, h| h.at > from);
        HeardBy {
            on: i.setup.is_some(),
            call: i.setup.as_ref().map(|s| s.call.clone()).unwrap_or_default(),
            why: i.why.clone(),
            stations: i.heard.values().cloned().collect(),
        }
    }

    fn take(&self, call: &str, payload: &[u8]) {
        let Ok(s) = serde_json::from_slice::<Spot>(payload) else {
            return;
        };
        let now = crate::wavelog_client::unix_now() as i64;
        // Our own receiver hears us too. The clock of others may be wrong.
        if !s.sc.eq_ignore_ascii_case(call) || s.rc.eq_ignore_ascii_case(call) {
            return;
        }
        let h = Hearer {
            call: s.rc.to_ascii_uppercase(),
            grid: s.rl.to_ascii_uppercase(),
            band: shackhub_core::engine::band_of(s.f).into(),
            mode: s.md,
            hz: s.f,
            snr: s.rp,
            at: s.t.min(now),
        };
        let mut i = self.inner();
        let k = (h.call.clone(), h.band.clone());
        let newer = i.heard.get(&k).is_none_or(|o| h.at >= o.at);
        if newer && (i.heard.len() < MOST || i.heard.contains_key(&k)) {
            i.heard.insert(k, h);
        }
    }
}

/// Two connections with the same name would throw each other out.
fn client_id() -> String {
    let mut b = [0; 4];
    getrandom::fill(&mut b).expect("random numbers");
    format!("ShackHub-{:08x}", u32::from_be_bytes(b))
}

async fn run(ears: Ears, mut setup: impl FnMut() -> Option<Setup>) {
    let mut look = tokio::time::interval(LOOK);
    let mut pause = PAUSE;
    loop {
        look.tick().await;
        let new = setup();
        {
            let mut i = ears.inner();
            if i.setup != new {
                // Another operator: these reports are not theirs.
                *i = Inner {
                    setup: new.clone(),
                    ..Default::default()
                };
                pause = PAUSE;
            }
        }
        let Some(s) = new else { continue };
        let (host, port) = crate::mqtt_client::host_port(&s.server);
        let id = client_id();
        let mut opts = MqttOptions::new(id, host, port);
        opts.set_keep_alive(Duration::from_secs(60));
        let (client, mut events) = AsyncClient::new(opts, 10);
        let why = loop {
            tokio::select! {
                e = events.poll() => match e {
                    Ok(Event::Incoming(Packet::ConnAck(_))) => {
                        let _ = client.try_subscribe(topic(&s.call), QoS::AtMostOnce);
                        ears.inner().why.clear();
                    }
                    Ok(Event::Incoming(Packet::Publish(p))) => {
                        pause = PAUSE;
                        ears.take(&s.call, &p.payload);
                    }
                    Ok(_) => {}
                    Err(e) => break Some(e.to_string()),
                },
                _ = look.tick() => if setup().as_ref() != Some(&s) { break None },
            }
        };
        if let Some(why) = why {
            ears.inner().why = format!("PSK Reporter can't be reached: {why}");
            // A change of the settings does not wait.
            let until = tokio::time::Instant::now() + pause;
            while tokio::time::Instant::now() < until && setup().as_ref() == Some(&s) {
                look.tick().await;
            }
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Just enough of an MQTT server: tells the topic that was asked for and
    /// sends these messages.
    async fn service(messages: Vec<String>) -> (String, tokio::sync::oneshot::Receiver<String>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap().to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut b = [0; 1024];
            assert!(s.read(&mut b).await.unwrap() > 0);
            s.write_all(&[0x20, 2, 0, 0]).await.unwrap();
            let n = s.read(&mut b).await.unwrap();
            let _ = tx.send(String::from_utf8_lossy(&b[6..n - 1]).into());
            s.write_all(&[0x90, 3, b[2], b[3], 0]).await.unwrap();
            for m in messages {
                let n = m.len() + 3;
                let head = [0x30, (n % 128) as u8 | 0x80, (n / 128) as u8, 0, 1, b't'];
                s.write_all(&head).await.unwrap();
                s.write_all(m.as_bytes()).await.unwrap();
            }
            std::future::pending::<()>().await;
        });
        (at, rx)
    }

    fn spot(from: &str, by: &str, hz: u32, snr: i32, ago: i64) -> String {
        let t = crate::wavelog_client::unix_now() as i64 - ago;
        format!(
            r#"{{"sq":1,"f":{hz},"md":"FT8","rp":{snr},"t":{t},"t_tx":{t},"sc":"{from}","sl":"JN58","rc":"{by}","rl":"FN42ab","sa":230,"ra":291,"b":"20m"}}"#
        )
    }

    #[tokio::test]
    async fn the_latest_report_of_each_station_and_band() {
        let (server, asked) = service(vec![
            spot("DL1ABC/P", "K1NO", 14_074_900, -7, 60),
            spot("DL1ABC/P", "K1NO", 14_074_900, -19, 600),
            spot("DL1ABC/P", "K1NO", 7_074_900, 3, 60),
            spot("DL1ABC/P", "G0OLD", 7_074_900, 3, 4 * 3600),
            spot("DL1ABC/P", "DL1ABC/P", 7_074_900, 3, 10),
            spot("DL9XYZ", "G0NO", 7_074_900, 3, 10),
            "nonsense".into(),
            spot("DL1ABC/P", "W1LAST", 7_074_900, 3, 10),
        ])
        .await;
        let s = Setup {
            call: "DL1ABC/P".into(),
            server,
        };
        let on = Arc::new(Mutex::new(Some(s)));
        let from = on.clone();
        let ears = Ears::start(move || from.lock().unwrap().clone());
        assert_eq!(asked.await.unwrap(), "pskr/filter/v2/+/+/DL1ABC.P/#");
        let until = |what: fn(&HeardBy) -> bool| {
            let ears = ears.clone();
            async move {
                for _ in 0..500 {
                    if what(&ears.now()) {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                panic!("{:?}", ears.now());
            }
        };
        until(|h| h.stations.iter().any(|s| s.call == "W1LAST")).await;
        let h = ears.now();
        assert!(h.on && h.why.is_empty());
        let mut all: Vec<_> = h
            .stations
            .iter()
            .map(|s| (&*s.call, &*s.band, s.snr))
            .collect();
        all.sort();
        let want = [
            ("K1NO", "20m", Some(-7)),
            ("K1NO", "40m", Some(3)),
            ("W1LAST", "40m", Some(3)),
        ];
        assert_eq!(all, want);
        *on.lock().unwrap() = None;
        until(|h| !h.on && h.stations.is_empty()).await;
    }
}
