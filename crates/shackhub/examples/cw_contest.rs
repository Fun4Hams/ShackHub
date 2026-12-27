// SPDX-License-Identifier: GPL-3.0-or-later
//! A radio that is not there, in a CW contest whose exchange is the age: to
//! try CW sending and reading without transmitting.
//!
//! ```text
//! cargo run --release --example cw_contest
//! ```
//!
//! Then add a TCI radio with the address `ws://127.0.0.1:50995` to ShackHub.
//! DL5AB calls CQ and works whoever sends his callsign. SP9XYZ, 90 Hz beside
//! the frequency, answers a CQ. It has sound only: the skimmers for the whole
//! band and the spectrum need `cw_band`. It prints what it receives.

use futures_util::{SinkExt, StreamExt};
use shackhub_core::{cw, cw_keyer};
use std::collections::VecDeque;
use std::f64::consts::TAU;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

const RATE: usize = 48_000;
const BLOCK: usize = 2048;
const PITCH: f64 = 600.0;

/// What is on the frequency, the same for all connections: ShackHub gets the
/// received sound over one of its own.
#[derive(Default)]
struct Air {
    sound: VecDeque<f32>,
    until: Option<Instant>,
    /// Our own CQ is running: DL5AB is quiet.
    ours: bool,
}

/// What a station sends, after a pause.
fn says(who: &str, text: &str, hz: f64, wpm: f64, pause_s: f64) -> VecDeque<f32> {
    println!("{who} sends: {text}");
    let dit = 1.2 / wpm * RATE as f64;
    let keys = cw::keyed(text, || 0.0);
    let long = keys.last().map_or(0.0, |k| k.1 as f64) + 2.0;
    let mut out = vec![0.0f32; (pause_s * RATE as f64 + long * dit) as usize];
    let edge = 0.005 * RATE as f64;
    for (a, b) in keys {
        let from = pause_s * RATE as f64;
        let (a, b) = (from + a as f64 * dit, from + b as f64 * dit);
        for (i, o) in out.iter_mut().enumerate().take(b as usize).skip(a as usize) {
            let t = ((i as f64 - a).min(b - i as f64) / edge).clamp(0.0, 1.0);
            let ramp = 0.5 - 0.5 * (TAU / 2.0 * t).cos();
            *o = (0.05 * ramp * (TAU * hz * i as f64 / RATE as f64).sin()) as f32;
        }
    }
    out.into()
}

/// Who answers what we sent.
fn answer(air: &mut Air, text: &str) {
    let has = |w: &str| text.split_whitespace().any(|x| x == w);
    let dl = |t: &str| says("DL5AB", t, PITCH, 24.0, 1.0);
    let sp = |t: &str| says("SP9XYZ", t, PITCH + 90.0, 20.0, 1.0);
    if has("CQ") {
        air.ours = true;
        air.sound = sp("SP9XYZ SP9XYZ");
    } else if has("AGE?") || has("AGN?") {
        air.sound = if air.ours { sp("22 22") } else { dl("2T 2T") };
    } else if has("5NN") || has("599") {
        air.sound = if air.ours {
            sp("TU 5NN 22")
        } else {
            dl("TU DL5AB TEST")
        };
    } else if has("TU") {
        air.sound = VecDeque::new();
        air.ours = false;
    } else if let Some(call) = text.split_whitespace().next() {
        air.sound = dl(&format!("{call} 5NN 2T"));
    }
}

async fn client(socket: TcpStream, air: Arc<Mutex<Air>>) {
    let Ok(mut ws) = tokio_tungstenite::accept_async(socket).await else {
        return;
    };
    let hello = "protocol:Demo,1.9;device:Demo;trx_count:1;vfo:0,0,7012000;modulation:0,cwu;rx_filter_band:0,350,850;split_enable:0,false;trx:0,false;cw_macros_speed:25;start;ready;";
    if ws.send(Message::text(hello)).await.is_err() {
        return;
    }
    let mut tick = tokio::time::interval(Duration::from_secs_f64(BLOCK as f64 / RATE as f64));
    let (mut seed, mut audio, mut wpm, mut keyed) = (7u32, false, 25.0, None::<String>);
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let mut frame = Vec::new();
                let mut over = None;
                {
                    let mut air = air.lock().unwrap();
                    let sending = air.until.is_some_and(|t| Instant::now() < t);
                    if !sending {
                        over = keyed.take();
                        if let Some(text) = &over {
                            answer(&mut air, text);
                        }
                    }
                    if audio {
                        for w in [0, RATE as u32, 3, 0, 0, 2 * BLOCK as u32, 1, 2] {
                            frame.extend(w.to_le_bytes());
                        }
                        frame.resize(64, 0);
                        for _ in 0..BLOCK {
                            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                            let noise = (seed as f32 / u32::MAX as f32 - 0.5) * 0.02;
                            let heard = if sending { None } else { air.sound.pop_front() };
                            let s = heard.unwrap_or(0.0) + noise;
                            frame.extend(s.to_le_bytes());
                            frame.extend(s.to_le_bytes());
                        }
                        if air.sound.is_empty() && !air.ours && !sending {
                            air.sound = says("DL5AB", "CQ TEST DL5AB DL5AB", PITCH, 24.0, 6.0);
                        }
                    }
                }
                if over.is_some() && ws.send(Message::text("trx:0,false;")).await.is_err() {
                    return;
                }
                if !frame.is_empty() && ws.send(Message::binary(frame)).await.is_err() {
                    return;
                }
            }
            m = ws.next() => {
                let Some(Ok(m)) = m else { return };
                let Message::Text(t) = m else { continue };
                for c in t.to_ascii_lowercase().split(';') {
                    let (name, args) = c.split_once(':').unwrap_or((c, ""));
                    let answer = match name {
                        "audio_start" => { audio = true; continue }
                        "audio_stop" => { audio = false; continue }
                        "cw_macros_speed" => {
                            wpm = args.parse().unwrap_or(wpm);
                            format!("{c};")
                        }
                        "cw_macros" => {
                            let text = args.split_once(',').map_or("", |a| a.1).to_ascii_uppercase();
                            println!("received: {text}");
                            let long = cw_keyer::duration_ms(&text, wpm) / 1000.0;
                            air.lock().unwrap().until = Some(Instant::now() + Duration::from_secs_f64(long));
                            keyed = Some(text);
                            "trx:0,true;".into()
                        }
                        "cw_macros_stop" => {
                            println!("stopped");
                            keyed = None;
                            air.lock().unwrap().until = None;
                            "trx:0,false;".into()
                        }
                        "vfo" if args.split(',').count() == 3 => format!("{c};"),
                        "modulation" | "rx_filter_band" if args.contains(',') => format!("{c};"),
                        _ => continue,
                    };
                    if ws.send(Message::text(answer)).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

#[tokio::main]
async fn main() {
    let listener = TcpListener::bind("127.0.0.1:50995").await.unwrap();
    println!("simulated radio at ws://127.0.0.1:50995");
    let air = Arc::<Mutex<Air>>::default();
    while let Ok((socket, _)) = listener.accept().await {
        tokio::spawn(client(socket, air.clone()));
    }
}
