// SPDX-License-Identifier: GPL-3.0-or-later
//! Sends what FT8 and FT4 hear to PSK Reporter, if that is switched on.

use crate::ft8_stream::{unix_ms, Decodes};
use serde::Serialize;
use shackhub_core::config::Station;
use shackhub_core::engine::band_of;
use shackhub_core::ft8::plausible;
use shackhub_core::pskreporter::{Receiver, Report, Reports, INTERVAL_S, SERVER};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};

/// What the pages show.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Status {
    pub on: bool,
    /// Stations sent since ShackHub started.
    pub sent: u32,
    pub waiting: usize,
    /// Why nothing can be sent.
    pub why: String,
}

/// From the profile, each time something was heard.
#[derive(Debug, Clone)]
pub struct Setup {
    pub me: Station,
    pub antenna: String,
    /// Another server, for tests.
    pub server: Option<String>,
}

#[derive(Clone)]
pub struct Reporter {
    heard: mpsc::UnboundedSender<(String, Arc<Decodes>)>,
    status: watch::Receiver<Status>,
}

impl Reporter {
    /// `setup` is asked for each period of a radio; without an answer it is
    /// not reported.
    pub fn start<F>(setup: impl Fn(String) -> F + Send + 'static) -> Self
    where
        F: Future<Output = Result<Option<Setup>, String>> + Send + 'static,
    {
        let (heard, from) = mpsc::unbounded_channel();
        let (tx, status) = watch::channel(Status::default());
        tokio::spawn(run(from, tx, setup, || (unix_ms() / 1000.0) as i64));
        Reporter { heard, status }
    }

    pub fn heard(&self, radio: &str, d: Arc<Decodes>) {
        let _ = self.heard.send((radio.to_string(), d));
    }

    pub fn status(&self) -> watch::Receiver<Status> {
        self.status.clone()
    }
}

/// The stations of a period that can be reported.
fn reports(d: &Decodes, me: &str) -> Vec<Report> {
    let Some(dial) = d.dial else {
        return Vec::new();
    };
    let one = |x: &crate::ft8_stream::Decode| {
        let call = x.heard.call.clone()?;
        let hz = dial + x.hz as f64;
        // In brackets it was sent as a short number, which can also be that
        // of another station.
        let sure = plausible(&call) && !x.text.contains(&format!("<{call}>"));
        (sure && call != me && !band_of(hz).is_empty()).then(|| Report {
            call,
            grid: x.heard.grid.clone(),
            hz: hz.round() as u32,
            snr: x.snr,
            mode: d.mode,
            at: d.start / 1000,
        })
    };
    d.list.iter().filter_map(one).collect()
}

fn random() -> u32 {
    let mut b = [0; 4];
    // Without random numbers, the clock is as good as anything here.
    match getrandom::fill(&mut b) {
        Ok(()) => u32::from_le_bytes(b),
        Err(_) => unix_ms() as i64 as u32,
    }
}

async fn run<F>(
    mut heard: mpsc::UnboundedReceiver<(String, Arc<Decodes>)>,
    status: watch::Sender<Status>,
    setup: impl Fn(String) -> F,
    clock: impl Fn() -> i64,
) where
    F: Future<Output = Result<Option<Setup>, String>>,
{
    let mut all = Reports::new(random());
    // Who listens, for which server, and the radio last heard.
    let mut by: Option<(Receiver, String)> = None;
    let mut radio = String::new();
    // The server wants all packets from the same port.
    let mut socket = None;
    let (mut packets, mut described, mut last) = (0u32, 0i64, i64::MIN / 2);
    // When to send what waits, and not before when.
    let (mut due, mut pause) = (None, i64::MIN);
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut why = String::new();
    loop {
        let news = tokio::select! {
            h = heard.recv() => match h {
                Some(h) => Some(h),
                None => return,
            },
            _ = tick.tick() => None,
        };
        let now = clock();
        let ready = by.as_ref().is_some_and(|(me, _)| {
            let (_, n, full) = all.packet(me, true, now);
            n > 0 && now >= pause && (full || due.is_some_and(|d| d <= now))
        });
        if let Some((r, _)) = &news {
            radio.clone_from(r);
        }
        // It may have been switched off since the last period.
        if news.is_some() || ready {
            let new = match setup(radio.clone()).await {
                Ok(s) => {
                    why.clear();
                    s.map(|s| {
                        let me = Receiver {
                            call: s.me.call,
                            grid: s.me.grid,
                            software: format!("ShackHub {}", env!("CARGO_PKG_VERSION")),
                            antenna: s.antenna,
                        };
                        (me, s.server.unwrap_or_else(|| SERVER.into()))
                    })
                }
                Err(e) => {
                    why = e;
                    None
                }
            };
            if by != new {
                // Heard under another callsign or elsewhere.
                all.clear();
                (by, due) = (new, None);
            }
        }
        if let (Some((_, d)), Some((me, _))) = (&news, &by) {
            for r in reports(d, &me.call) {
                all.add(r);
            }
        }
        if let Some((me, server)) = &by {
            if due.is_none() && all.waiting() > 0 {
                // Not all stations of the world at the same second.
                due = Some(now.max(last + INTERVAL_S) + 10 + (random() % 50) as i64);
            }
            while now >= pause {
                let describe = packets < 3 || now - described >= 3600;
                let (p, n, full) = all.packet(me, describe, now);
                if n == 0 || !(full || due.is_some_and(|d| d <= now)) {
                    break;
                }
                if let Err(e) = send(&mut socket, server, &p).await {
                    (why, pause) = (e, now + 60);
                    break;
                }
                why.clear();
                all.done(n);
                packets += 1;
                (last, due) = (now, None);
                if describe {
                    described = now;
                }
            }
        }
        let new = Status {
            on: by.is_some(),
            sent: all.sent(),
            waiting: all.waiting(),
            why: why.clone(),
        };
        status.send_if_modified(|s| {
            let changed = *s != new;
            *s = new;
            changed
        });
    }
}

async fn send(socket: &mut Option<UdpSocket>, server: &str, p: &[u8]) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("can't reach {server}: {e}");
    let look = tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host(server));
    let to = look
        .await
        .map_err(|_| format!("can't reach {server}: no answer from the name server"))?
        .map_err(failed)?
        .find(|a| a.is_ipv4())
        .ok_or_else(|| format!("{server} is not known"))?;
    if socket.is_none() {
        *socket = Some(UdpSocket::bind("0.0.0.0:0").await.map_err(failed)?);
    }
    let s = socket.as_ref().expect("just made");
    s.send_to(p, to).await.map_err(failed)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ft8_stream::Decode;
    use shackhub_core::ft8::{Heard, Mode};
    use std::sync::Mutex;

    fn period(start_s: i64, texts: &[&str]) -> Arc<Decodes> {
        let list = texts.iter().map(|t| Decode {
            hz: 1000.4,
            dt: 0.1,
            snr: -10,
            text: t.to_string(),
            heard: Heard::parse(t),
        });
        Arc::new(Decodes {
            mode: Mode::Ft8,
            start: start_s * 1000,
            dial: Some(14_074_000.0),
            took_ms: 1,
            list: list.collect(),
        })
    }

    #[test]
    fn reports_only_what_is_sure() {
        let d = period(
            30,
            &[
                "CQ K1XYZ FN42",
                "DL1ABC G4XYZ -12",
                "K1XYZ <PJ4/K1ABC> 73",
                "K1XYZ DL1ABC R-07",
                "CQ 0Q7ZZZ AA00",
                "TNX BOB 73 GL",
            ],
        );
        let all = reports(&d, "DL1ABC");
        let calls: Vec<_> = all.iter().map(|r| r.call.as_str()).collect();
        assert_eq!(calls, ["K1XYZ", "G4XYZ"]);
        assert_eq!((all[0].hz, all[0].at), (14_075_000, 30));
        assert_eq!(all[0].grid.as_deref(), Some("FN42"));
        let elsewhere = Decodes {
            dial: Some(13_000_000.0),
            ..(*d).clone()
        };
        assert!(reports(&elsewhere, "DL1ABC").is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn sends_every_five_minutes_and_stops_when_switched_off() {
        let server = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let to = server.local_addr().unwrap().to_string();
        let on = Arc::new(Mutex::new(true));
        let setup = {
            let on = on.clone();
            move |_| {
                let s = on.lock().unwrap().then(|| Setup {
                    me: Station {
                        call: "DL1ABC".into(),
                        grid: "JN58".into(),
                    },
                    antenna: String::new(),
                    server: Some(to.clone()),
                });
                async move { Ok(s) }
            }
        };
        let (heard, from) = mpsc::unbounded_channel();
        let (tx, status) = watch::channel(Status::default());
        let began = tokio::time::Instant::now();
        let clock = move || began.elapsed().as_secs() as i64;
        tokio::spawn(run(from, tx, setup, clock));
        let pass = |s| tokio::time::sleep(Duration::from_secs(s));
        let got = || {
            let mut b = [0; 2000];
            server.recv(&mut b).ok().map(|n| b[..n].to_vec())
        };
        let has = |p: &[u8], call: &str| p.windows(call.len()).any(|w| w == call.as_bytes());

        heard
            .send(("a".into(), period(0, &["CQ K1XYZ FN42"])))
            .unwrap();
        pass(5).await;
        assert!(got().is_none());
        assert_eq!(status.borrow().waiting, 1);
        pass(60).await;
        assert!(has(&got().unwrap(), "K1XYZ"));
        assert_eq!(status.borrow().sent, 1);
        heard
            .send(("a".into(), period(60, &["CQ G4XYZ IO91"])))
            .unwrap();
        pass(200).await;
        assert!(got().is_none());
        pass(200).await;
        assert!(has(&got().unwrap(), "G4XYZ"));
        // Nothing new, nothing to send.
        pass(1000).await;
        assert!(got().is_none());

        heard
            .send(("a".into(), period(1400, &["CQ JA1QQQ PM95"])))
            .unwrap();
        pass(2).await;
        *on.lock().unwrap() = false;
        pass(400).await;
        assert!(got().is_none());
        assert!(!status.borrow().on);
    }
}
