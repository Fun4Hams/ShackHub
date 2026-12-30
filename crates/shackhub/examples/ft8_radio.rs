// SPDX-License-Identifier: GPL-3.0-or-later
//! A radio that is not there, with FT8 stations that answer: to try calling
//! and logging without transmitting.
//!
//! ```text
//! cargo run --example ft8_radio            # or: … ft8_radio -- ft4 50001
//! cargo run --example ft8_radio -- contest # they exchange locators
//! ```
//!
//! Then add a TCI radio with the address `ws://127.0.0.1:50991` to ShackHub.
//! It prints what it receives, with the time and level of each signal.

use futures_util::{SinkExt, StreamExt};
use mfsk_core::prelude::{encode, AnyDecoder, Mode as Kind, SlotInput, TxAudio};
use shackhub_core::config::Station;
use shackhub_core::ft8::{Heard, Mode};
use shackhub_core::ft8_qso::Qso;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::unbounded_channel;
use tokio_tungstenite::tungstenite::Message;

const RATE: usize = 48_000;
const BLOCK: usize = 2048;

struct Other {
    me: Station,
    hz: f32,
    snr: i32,
    /// The periods it sends in; for one that answers, set by who called.
    odd: i64,
    calls_cq: bool,
    qso: Option<Qso>,
}

struct Band {
    mode: Mode,
    /// What they call after CQ in a contest, or nothing.
    contest: &'static str,
    others: Vec<Other>,
    period: i64,
    sound: Vec<f32>,
    freq: String,
    on_air: bool,
}

fn now_ms() -> f64 {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    t.as_secs_f64() * 1000.0
}

fn kind(mode: Mode) -> Kind {
    match mode {
        Mode::Ft8 => Kind::Ft8,
        Mode::Ft4 => Kind::Ft4,
    }
}

impl Band {
    fn new(mode: Mode, contest: &'static str) -> Self {
        let other = |call: &str, grid: &str, hz, snr, odd, calls_cq| Other {
            me: Station {
                call: call.into(),
                grid: grid.into(),
            },
            hz,
            snr,
            odd,
            calls_cq,
            qso: None,
        };
        Band {
            mode,
            contest,
            others: vec![
                other("K1ABC", "FN42", 620.0, -9, 0, true),
                other("G4XYZ", "IO91", 1130.0, 3, 0, true),
                other("JA1QQQ", "PM95", 1910.0, -15, 0, true),
                other("EA8/DL5AA", "", 2350.0, -6, 0, true),
                other("OE3ZZZ", "JN78", 840.0, 1, 0, false),
                other("SM5YYY", "JO89", 2120.0, -4, 0, false),
            ],
            period: i64::MIN,
            sound: Vec::new(),
            freq: "14074000".into(),
            on_air: false,
        }
    }

    /// Everyone's signals of a period, with some noise.
    fn next(&mut self, period: i64) {
        self.period = period;
        let mut seed = 0x9E37_79B9_7F4A_7C15u64 ^ (period as u64);
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f32 / (1u64 << 53) as f32 - 0.5
        };
        let len = self.mode.period_ms() as usize * RATE / 1000;
        self.sound = (0..len).map(|_| random() * 0.05).collect();
        // Noise power in 2500 of 24000 Hz.
        let noise = 0.05f32.powi(2) / 12.0 * 2500.0 / 24_000.0;
        for o in &mut self.others {
            if o.odd != period.rem_euclid(2) {
                continue;
            }
            if o.qso.as_ref().is_some_and(|q| q.message().is_err()) {
                o.qso = None;
            }
            if o.calls_cq && o.qso.is_none() {
                o.qso = Some(match self.contest {
                    "" => Qso::cq(&o.me),
                    word => Qso::cq_contest(&o.me, word),
                });
            }
            let Some(q) = &mut o.qso else { continue };
            let bare = |t: &str| t.replace(['<', '>'], "");
            let ways = q.message().unwrap_or_default();
            let sent = ways.iter().find_map(|w| {
                let e = encode(kind(self.mode), w.trim()).ok()?;
                (bare(e.text()) == bare(w.trim())).then_some(e)
            });
            let Some(e) = sent else { continue };
            let level = (2.0 * noise * 10f32.powf(o.snr as f32 / 10.0)).sqrt();
            let s = e.synthesize(&TxAudio::new(RATE as u32, o.hz).amplitude(level));
            let at = e.tx_buffer_start(RATE as u32);
            for (to, s) in self.sound[at..].iter_mut().zip(&s) {
                *to += s;
            }
            q.sent(period * self.mode.period_ms());
        }
    }

    /// What ShackHub transmitted in a period.
    fn hear(&mut self, period: i64, sound: &[f32]) {
        let peak = sound.iter().fold(0f32, |a, s| a.max(s.abs()));
        let low: Vec<i16> = sound
            .chunks(RATE / 12_000)
            .map(|c| (c.iter().sum::<f32>() / c.len() as f32 * 20_000.0) as i16)
            .collect();
        let mut decoder = AnyDecoder::with_defaults(kind(self.mode));
        for o in &self.others {
            decoder.learn_callsign(&o.me.call);
        }
        let found = decoder.decode(&SlotInput::i16(&low).period(period));
        let list: Vec<(String, i32)> = found
            .rows
            .iter()
            .map(|r| {
                let d = &r.decoded;
                println!(
                    "received {:+.2} s, {:4.0} Hz, level {peak:.2}: {}",
                    d.dt_sec, d.freq_hz, d.text
                );
                (d.text.clone(), -7)
            })
            .collect();
        if list.is_empty() {
            println!("received nothing that can be decoded, level {peak:.2}");
        }
        let start = period * self.mode.period_ms();
        for o in &mut self.others {
            if o.calls_cq && o.odd == period.rem_euclid(2) {
                continue; // it was sending
            }
            if let Some(q) = &mut o.qso {
                q.hear(list.iter().map(|(t, n)| (t.as_str(), *n)), start);
            } else if let Some((t, n)) = list.iter().find(|(t, _)| Heard::parse(t).cq) {
                o.odd = (period + 1).rem_euclid(2);
                o.qso = Qso::answer_contest(&o.me, self.contest, t, *n, start).ok();
            }
        }
    }
}

fn frame(kind: u32, length: usize, samples: &[f32]) -> Message {
    let mut f = Vec::new();
    for w in [0, RATE as u32, 3, 0, 0, length as u32, kind, 2] {
        f.extend(w.to_le_bytes());
    }
    f.resize(64, 0);
    f.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    Message::binary(f)
}

async fn client(socket: TcpStream, band: Arc<Mutex<Band>>) {
    let Ok(ws) = tokio_tungstenite::accept_async(socket).await else {
        return;
    };
    let (mut out, mut from) = ws.split();
    let (tx, mut rx) = unbounded_channel::<Message>();
    tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if out.send(m).await.is_err() {
                return;
            }
        }
    });
    let hello = format!(
        "protocol:Demo,1.9;device:Demo;trx_count:1;vfo:0,0,{};modulation:0,digu;rx_filter_band:0,100,3100;split_enable:0,false;trx:0,false;start;ready;",
        band.lock().unwrap().freq
    );
    let _ = tx.send(Message::text(hello));
    let long = band.lock().unwrap().mode.period_ms();
    let on: Arc<Mutex<HashSet<&str>>> = Arc::default();
    // What is transmitted now: the period, and its sound by the clock.
    let mut sending: Option<(i64, Vec<f32>)> = None;
    while let Some(Ok(m)) = from.next().await {
        let text = match m {
            Message::Binary(b) => {
                if let (Some((_, all)), Some((_, data))) = (&mut sending, b.split_at_checked(64)) {
                    let all_samples = data.as_chunks::<4>().0;
                    all.extend(
                        all_samples
                            .iter()
                            .step_by(2)
                            .map(|s| f32::from_le_bytes(*s)),
                    );
                }
                continue;
            }
            Message::Text(t) => t.to_ascii_lowercase(),
            _ => continue,
        };
        for c in text.split(';') {
            let (name, args) = c.split_once(':').unwrap_or((c, ""));
            match name {
                "audio_start" if on.lock().unwrap().insert("audio") => {
                    let (tx, on, band) = (tx.clone(), on.clone(), band.clone());
                    tokio::spawn(async move {
                        let mut at = (now_ms() * RATE as f64 / 1000.0) as i64;
                        while on.lock().unwrap().contains("audio") {
                            at += BLOCK as i64;
                            let wait = at as f64 * 1000.0 / RATE as f64 - now_ms();
                            tokio::time::sleep(Duration::from_secs_f64(wait.max(0.0) / 1000.0))
                                .await;
                            let mut samples = Vec::with_capacity(2 * BLOCK);
                            {
                                let mut b = band.lock().unwrap();
                                let len = long * RATE as i64 / 1000;
                                for i in at - BLOCK as i64..at {
                                    if i.div_euclid(len) != b.period {
                                        b.next(i.div_euclid(len));
                                    }
                                    let s = if b.on_air {
                                        0.0
                                    } else {
                                        b.sound[i.rem_euclid(len) as usize]
                                    };
                                    samples.extend([s, s]);
                                }
                            }
                            if tx.send(frame(1, samples.len(), &samples)).is_err() {
                                return;
                            }
                        }
                    });
                }
                "audio_stop" => {
                    on.lock().unwrap().remove("audio");
                }
                "modulation" if args.contains(",") => {
                    let _ = tx.send(Message::text(format!("{c};")));
                }
                "vfo" if args.split(',').count() == 3 => {
                    band.lock().unwrap().freq = args.rsplit(',').next().unwrap_or("").into();
                    let _ = tx.send(Message::text(format!("{c};")));
                }
                "trx" if args.starts_with("0,true") => {
                    band.lock().unwrap().on_air = true;
                    let _ = tx.send(Message::text("trx:0,true;"));
                    if !args.ends_with("tci") {
                        println!("PTT without sound");
                        continue;
                    }
                    let start = now_ms() as i64;
                    let gone = start.rem_euclid(long) as usize * RATE / 1000;
                    sending = Some((start.div_euclid(long), vec![0.0; gone]));
                    on.lock().unwrap().insert("tx");
                    let (tx, on) = (tx.clone(), on.clone());
                    tokio::spawn(async move {
                        let mut tick = tokio::time::interval(Duration::from_secs_f64(
                            BLOCK as f64 / RATE as f64,
                        ));
                        while on.lock().unwrap().contains("tx") {
                            tick.tick().await;
                            if tx.send(frame(3, 2 * BLOCK, &[])).is_err() {
                                return;
                            }
                        }
                    });
                }
                "trx" if args.starts_with("0,false") => {
                    on.lock().unwrap().remove("tx");
                    let mut b = band.lock().unwrap();
                    b.on_air = false;
                    let _ = tx.send(Message::text("trx:0,false;"));
                    if let Some((period, mut sound)) = sending.take() {
                        sound.resize(long as usize * RATE / 1000, 0.0);
                        b.hear(period, &sound);
                    }
                }
                _ => {}
            }
        }
    }
    on.lock().unwrap().clear();
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = if args.iter().any(|a| a == "ft4") {
        Mode::Ft4
    } else {
        Mode::Ft8
    };
    let contest = if args.iter().any(|a| a == "contest") {
        "TEST"
    } else {
        ""
    };
    let port: u16 = args.iter().find_map(|a| a.parse().ok()).unwrap_or(50_991);
    let band = Arc::new(Mutex::new(Band::new(mode, contest)));
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    println!("simulated {mode:?} radio at ws://127.0.0.1:{port}");
    while let Ok((socket, _)) = listener.accept().await {
        tokio::spawn(client(socket, band.clone()));
    }
}
