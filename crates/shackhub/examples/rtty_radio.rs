// SPDX-License-Identifier: GPL-3.0-or-later
//! A radio that is not there, with an RTTY station that answers: to try
//! sending without transmitting.
//!
//! ```text
//! cargo run --release --example rtty_radio    # or: … rtty_radio -- 50001
//! ```
//!
//! Then add a TCI radio with the address `ws://127.0.0.1:50994` to ShackHub.
//! It prints what it receives. K1XYZ usually sends as nearly everyone does;
//! `rtty_radio 75 850 reverse` has 75 baud, 850 Hz and the tones the wrong way
//! round, and also expects that.
//! K1XYZ calls CQ, and answers whoever sends its
//! callsign. It has sound only: the skimmers and the spectrum need `cw_band`.

use futures_util::{SinkExt, StreamExt};
use shackhub_core::rtty::{self, Setup};
use shackhub_core::rtty_skimmer::RttySkimmer;
use shackhub_core::skimmer::{Place, Skimmer};
use shackhub_core::state::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;

const RATE: u32 = 48_000;
const BLOCK: usize = 2048;
const CALL: &str = "K1XYZ";

/// How K1XYZ sends, from the command line.
fn setup() -> Setup {
    let mut s = Setup::default();
    for a in std::env::args().skip(1) {
        let v = Value::Number(a.parse().unwrap_or(0.0));
        if a == "reverse" {
            s.reverse = true;
        } else if s.set("baud", &v).is_err() {
            let _ = s.set("shift", &v);
        }
    }
    s
}

fn frame(kind: u32, length: usize, samples: &[f32]) -> Message {
    let mut f = Vec::new();
    for w in [0, RATE, 3, 0, 0, length as u32, kind, 2] {
        f.extend(w.to_le_bytes());
    }
    f.resize(64, 0);
    f.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    Message::binary(f)
}

/// What was transmitted, as text.
fn read(sound: &[f32]) -> String {
    let mut k = RttySkimmer::sound(RATE, false);
    k.set_up(setup());
    let place = Place {
        dial: 14_085_000.0,
        pitch: None,
        lower: true,
    };
    let quiet = vec![0.0; RATE as usize * 3 / 2];
    let mut seed = 1u32;
    let mut all = [&quiet[..], sound, &quiet[..]]
        .concat()
        .into_iter()
        .map(|s| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            s + (seed as f32 / u32::MAX as f32 - 0.5) * 0.001
        });
    k.push_sound(&mut all, place);
    k.reading()
        .map(|r| r.text.trim().into())
        .unwrap_or_default()
}

/// What K1XYZ sends next, after a pause.
fn says(text: &str, pause_s: f32) -> VecDeque<f32> {
    println!("{CALL} sends: {text}");
    let pause = std::iter::repeat_n(0.0, (pause_s * RATE as f32) as usize);
    let sound = rtty::sound(text, &setup(), RATE);
    pause.chain(sound.into_iter().map(|s| s * 0.05)).collect()
}

/// What K1XYZ sends and whether we transmit: the same for all connections.
/// ShackHub gets the received sound over one of its own.
#[derive(Default)]
struct Air {
    station: VecDeque<f32>,
    transmitting: bool,
}

async fn client(socket: TcpStream, air: Arc<Mutex<Air>>) {
    let Ok(mut ws) = tokio_tungstenite::accept_async(socket).await else {
        return;
    };
    let hello = "protocol:Demo,1.9;device:Demo;trx_count:1;vfo:0,0,14085000;modulation:0,digl;rx_filter_band:0,-3100,-100;split_enable:0,false;trx:0,false;start;ready;";
    if ws.send(Message::text(hello)).await.is_err() {
        return;
    }
    let cq = format!("CQ CQ DE {CALL} {CALL} {CALL} K");
    let mut tick = tokio::time::interval(Duration::from_secs_f64(BLOCK as f64 / RATE as f64));
    let mut seed = 7u32;
    let mut audio = false;
    let mut sent: Option<Vec<f32>> = None;
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let m = if sent.is_some() {
                    frame(3, 2 * BLOCK, &[])
                } else if audio {
                    let mut air = air.lock().unwrap();
                    let mut samples = Vec::with_capacity(2 * BLOCK);
                    for _ in 0..BLOCK {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let noise = (seed as f32 / u32::MAX as f32 - 0.5) * 0.05;
                        let heard = if air.transmitting {
                            None
                        } else {
                            air.station.pop_front()
                        };
                        let s = heard.unwrap_or(0.0) + noise;
                        samples.extend([s, s]);
                    }
                    if air.station.is_empty() {
                        air.station = says(&cq, 6.0);
                    }
                    frame(1, samples.len(), &samples)
                } else {
                    continue;
                };
                if ws.send(m).await.is_err() {
                    return;
                }
            }
            m = ws.next() => {
                let Some(Ok(m)) = m else { return };
                let text = match m {
                    Message::Binary(b) => {
                        if let (Some(all), Some((_, data))) = (&mut sent, b.split_at_checked(64)) {
                            let left = data.as_chunks::<4>().0.iter().step_by(2);
                            all.extend(left.map(|s| f32::from_le_bytes(*s)));
                        }
                        continue;
                    }
                    Message::Text(t) => t.to_ascii_lowercase(),
                    _ => continue,
                };
                for c in text.split(';') {
                    let (name, args) = c.split_once(':').unwrap_or((c, ""));
                    let answer = match name {
                        "audio_start" => { audio = true; continue }
                        "audio_stop" => { audio = false; continue }
                        "vfo" if args.split(',').count() == 3 => format!("{c};"),
                        "modulation" if args.contains(',') => format!("{c};"),
                        "trx" if args.starts_with("0,true") => {
                            if args.ends_with("tci") {
                                sent = Some(Vec::new());
                                air.lock().unwrap().transmitting = true;
                            }
                            println!("PTT on");
                            "trx:0,true;".into()
                        }
                        "trx" if args.starts_with("0,false") => {
                            if let Some(sound) = sent.take() {
                                let peak = sound.iter().fold(0f32, |a, s| a.max(s.abs()));
                                let long = sound.len() as f32 / RATE as f32;
                                let text = read(&sound);
                                println!("PTT off after {long:.1} s, level {peak:.2}, received: {text}");
                                let mut air = air.lock().unwrap();
                                air.transmitting = false;
                                if text.contains(CALL) {
                                    air.station = says(&format!("DE {CALL} UR 599 123 123 {CALL} K"), 1.0);
                                }
                            }
                            "trx:0,false;".into()
                        }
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
    let port: u16 = std::env::args()
        .filter_map(|a| a.parse().ok())
        .find(|port| *port > 1000)
        .unwrap_or(50_994);
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    println!("simulated radio at ws://127.0.0.1:{port}");
    let air = Arc::<Mutex<Air>>::default();
    while let Ok((socket, _)) = listener.accept().await {
        tokio::spawn(client(socket, air.clone()));
    }
}
