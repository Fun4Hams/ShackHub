// SPDX-License-Identifier: GPL-3.0-or-later
//! A radio that is not there, on a band full of CW or RTTY stations: to try
//! the skimmers without an antenna.
//!
//! ```text
//! cargo run --release --example cw_band    # or: … cw_band -- rtty 40 50001
//! ```
//!
//! Then add a TCI radio with the address `ws://127.0.0.1:50992` to ShackHub.
//! The first number is how many stations there are. CW text that ShackHub
//! sends is printed, and the radio says that it transmits for as long as it
//! would take. Switch CTUN off and the middle of the picture
//! follows the frequency.

use futures_util::{SinkExt, StreamExt};
use shackhub_core::{cw, cw_keyer, rtty};
use std::f64::consts::TAU;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::Relaxed};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

const RATE: usize = 192_000;
const BLOCK: usize = 2048;
const CENTER: f64 = 14_050_000.0;
/// Of the simulated noise, as a power over the whole rate.
const NOISE: f64 = 2e-6 / 3.0;

struct Station {
    /// Key down from and to, in samples, and when it starts again.
    keys: Vec<(f64, f64)>,
    long: f64,
    turn: f64,
    amplitude: f64,
}

/// Random numbers from 0 to 1.
fn random(seed: &mut u64) -> f64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    (*seed >> 11) as f64 / (1u64 << 53) as f64
}

fn stations(count: usize) -> Vec<Station> {
    let mut seed = 20_261_226;
    (0..count)
        .map(|i| {
            let mut r = |n: usize| (random(&mut seed) * n as f64) as usize;
            let start = ["DL", "K", "G", "JA", "UA", "SP", "OK", "I", "F", "W"][r(10)];
            let end: String = (0..3).map(|_| (b'A' + r(26) as u8) as char).collect();
            let call = format!("{start}{}{end}", r(10));
            let text = match r(3) {
                0 => format!("CQ CQ DE {call} {call} K"),
                1 => format!("CQ TEST {call} {call}"),
                _ => format!("K1ABC DE {call} {call} KN"),
            };
            let (wpm, db) = (16 + r(20), 5 + r(30));
            let hz = 14_002_000 + i * 66_000 / count + r(300);
            println!("{:.2} kHz, {wpm} wpm, {db} dB: {text}", hz as f64 / 1000.0);
            let dit = 1.2 / wpm as f64 * RATE as f64;
            let keys: Vec<(f64, f64)> =
                cw::keyed(&text, || 0.05 * (random(&mut seed) as f32 - 0.5))
                    .into_iter()
                    .map(|(a, b)| (a as f64 * dit, b as f64 * dit))
                    .collect();
            let noise = NOISE * 500.0 / RATE as f64;
            Station {
                long: keys.last().map_or(0.0, |k| k.1) + 25.0 * dit,
                keys,
                turn: TAU * (hz as f64 - CENTER) / RATE as f64,
                amplitude: (noise * 10f64.powf(db as f64 / 10.0)).sqrt(),
            }
        })
        .collect()
}

fn noise(seconds: usize) -> Vec<f32> {
    let mut seed = 7;
    (0..2 * seconds * RATE)
        .map(|_| (random(&mut seed) as f32 * 2.0 - 1.0) * 0.001)
        .collect()
}

/// 20 seconds of a band with RTTY stations. Every fifth sends in its own way.
fn rtty_band(count: usize) -> Vec<f32> {
    let mut out = noise(20);
    let mut seed = 20_261_227;
    for i in 0..count {
        let mut r = |n: usize| (random(&mut seed) * n as f64) as usize;
        let start = ["DL", "K", "G", "JA", "UA", "SP", "OK", "I", "F", "W"][r(10)];
        let end: String = (0..3).map(|_| (b'A' + r(26) as u8) as char).collect();
        let call = format!("{start}{}{end}", r(10));
        let text = match r(3) {
            0 => format!("CQ CQ DE {call} {call} K "),
            1 => format!("CQ TEST {call} {call} CQ "),
            _ => format!("K1ABC 599 001 TU {call} CQ "),
        };
        let text = match i % 20 {
            9 => "WEATHER NORTH SEA SOUTHWEST 6, GUSTS 8, SHOWERS, GOOD ".into(),
            _ => text,
        };
        let db = 5 + r(28);
        let hz = 14_071_000 + i * 24_000 / count + r(100);
        let (baud, shift, reverse) = match i % 20 {
            2 => (75.0, 170.0, false),
            7 => (rtty::BAUD, 170.0, true),
            12 => (50.0, 425.0, false),
            17 => (rtty::BAUD, 850.0, false),
            _ => (rtty::BAUD, 170.0, false),
        };
        let turned = if reverse { ", reversed" } else { "" };
        println!(
            "{:.2} kHz, RTTY {baud:.0} baud {shift} Hz{turned}, {db} dB: {text}",
            hz as f64 / 1000.0
        );
        // One is encrypted.
        let bits = if i % 20 == 14 {
            (0..1500).flat_map(|_| [r(2) == 1; 2]).collect()
        } else {
            rtty::keyed(&text)
        };
        let half = RATE as f64 / baud as f64 / 2.0;
        let space = if reverse { shift } else { -shift };
        let long = bits.len() + 180 + r(200);
        let after = r(long);
        let a = (NOISE * 500.0 / RATE as f64 * 10f64.powf(db as f64 / 10.0)).sqrt();
        let mut phase = 0.0f64;
        for k in 0..out.len() / 2 {
            let Some(mark) = bits.get(((k as f64 / half) as usize + after) % long) else {
                continue;
            };
            let tone = hz as f64 - CENTER + if *mark { 0.0 } else { space };
            phase = (phase + TAU * tone / RATE as f64) % TAU;
            out[2 * k] += (a * phase.cos()) as f32;
            out[2 * k + 1] += (a * phase.sin()) as f32;
        }
    }
    out
}

/// 20 seconds of a band with CW stations.
fn cw_band(count: usize) -> Vec<f32> {
    let n = 20 * RATE;
    let mut seed = 7;
    let mut out = noise(20);
    let edge = 0.005 * RATE as f64;
    for s in stations(count) {
        let mut from = random(&mut seed) * s.long;
        while from < n as f64 {
            for (a, b) in &s.keys {
                let (a, b) = (from + a, from + b);
                for i in a as usize..(b as usize).min(n) {
                    let t = ((i as f64 - a).min(b - i as f64) / edge).clamp(0.0, 1.0);
                    let v = s.amplitude * (0.5 - 0.5 * (TAU / 2.0 * t).cos());
                    let (y, x) = (s.turn * i as f64).sin_cos();
                    out[2 * i] += (v * x) as f32;
                    out[2 * i + 1] += (v * y) as f32;
                }
            }
            from += s.long;
        }
    }
    out
}

/// What all connections share, as there is one radio.
struct Radio {
    /// The middle of the picture. With CTUN it stays, and the radio only
    /// tunes in it.
    middle: AtomicI64,
    vfo: AtomicI64,
    ctun: AtomicBool,
}

async fn client(socket: TcpStream, band: &'static [f32], radio: &'static Radio) {
    let Ok(mut ws) = tokio_tungstenite::accept_async(socket).await else {
        return;
    };
    let hello = format!(
        "protocol:Demo,1.9;device:Demo;trx_count:1;dds:0,{};vfo:0,0,{};\
         modulation:0,cwu;rx_filter_band:0,350,850;rx_ctun_ex:0,{};split_enable:0,false;trx:0,false;\
         cw_macros_speed:25;start;ready;",
        radio.middle.load(Relaxed),
        radio.vfo.load(Relaxed),
        radio.ctun.load(Relaxed),
    );
    if ws.send(Message::text(hello)).await.is_err() {
        return;
    }
    let mut tick = tokio::time::interval(Duration::from_secs_f64(BLOCK as f64 / RATE as f64));
    let (mut on, mut at) = (false, 0);
    // How far the middle of the picture has turned.
    let mut turned = 0.0f64;
    let now = || radio.middle.load(Relaxed) as f64;
    // Until when it transmits, and how fast.
    let (mut until, mut wpm) = (None::<Instant>, 25.0);
    loop {
        tokio::select! {
            _ = tick.tick(), if on => {
                let mut f = Vec::with_capacity(64 + 8 * BLOCK);
                for w in [0, RATE as u32, 3, 0, 0, 2 * BLOCK as u32, 0, 2] {
                    f.extend(w.to_le_bytes());
                }
                f.resize(64, 0);
                let step = TAU * (CENTER - now()) / RATE as f64;
                for i in (0..2 * BLOCK).step_by(2) {
                    let at = |i| band[(at + i) % band.len()];
                    let (a, b) = (at(i), at(i + 1));
                    let (s, c) = turned.sin_cos();
                    let (s, c) = (s as f32, c as f32);
                    f.extend((a * c - b * s).to_le_bytes());
                    f.extend((b * c + a * s).to_le_bytes());
                    turned = (turned + step) % TAU;
                }
                at = (at + 2 * BLOCK) % band.len();
                if ws.send(Message::binary(f)).await.is_err() {
                    return;
                }
            }
            _ = tokio::time::sleep_until(until.unwrap_or_else(Instant::now)), if until.is_some() => {
                until = None;
                println!("CW: done");
                if ws.send(Message::text("trx:0,false;")).await.is_err() {
                    return;
                }
            }
            m = ws.next() => {
                let Some(Ok(m)) = m else { return };
                let Message::Text(t) = m else { continue };
                for c in t.to_ascii_lowercase().split(';') {
                    let (name, args) = c.split_once(':').unwrap_or((c, ""));
                    let answer = match name {
                        "iq_start" => { on = true; tick.reset(); continue }
                        "iq_stop" => { on = false; continue }
                        "cw_macros_speed" => {
                            println!("CW: speed {args}");
                            wpm = args.parse().unwrap_or(wpm);
                            format!("{c};")
                        }
                        "cw_macros" => {
                            let text = args.split_once(',').map_or("", |a| a.1);
                            println!("CW: {}", text.to_ascii_uppercase());
                            let long = cw_keyer::duration_ms(text, wpm) / 1000.0;
                            let from = until.unwrap_or_else(Instant::now);
                            until = Some(from + Duration::from_secs_f64(long));
                            "trx:0,true;".into()
                        }
                        "cw_macros_stop" => {
                            println!("CW: stop");
                            until = None;
                            "trx:0,false;".into()
                        }
                        "dds" => format!("dds:0,{};", now()),
                        "vfo" if args.split(',').count() == 3 => {
                            let hz = args.rsplit(',').next().and_then(|a| a.parse().ok());
                            if let Some(hz) = hz {
                                radio.vfo.store(hz, Relaxed);
                                if !radio.ctun.load(Relaxed) {
                                    radio.middle.store(hz, Relaxed);
                                }
                            }
                            format!("{c};dds:0,{};", now())
                        }
                        "rx_ctun_ex" if args.contains(',') => {
                            let on = args.ends_with("true");
                            radio.ctun.store(on, Relaxed);
                            if !on {
                                radio.middle.store(radio.vfo.load(Relaxed), Relaxed);
                            }
                            format!("{c};dds:0,{};", now())
                        }
                        // Like Thetis: the filter around the tone of 600 Hz.
                        "modulation" if args.contains(',') => {
                            let filter = match args.to_ascii_lowercase().rsplit(',').next() {
                                Some("cwu") => "350,850",
                                Some("cwl") => "-850,-350",
                                Some("lsb" | "digl") => "-2800,-200",
                                _ => "200,2800",
                            };
                            format!("{c};rx_filter_band:0,{filter};")
                        }
                        "rx_filter_band" if args.contains(',') => format!("{c};"),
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
    let rtty = std::env::args().any(|a| a == "rtty");
    let mut args = std::env::args().skip(1).filter_map(|a| a.parse().ok());
    let count = args.next().unwrap_or(25usize).clamp(1, 200);
    let port = args.next().unwrap_or(50992);
    let band: &'static [f32] = if rtty {
        rtty_band(count)
    } else {
        cw_band(count)
    }
    .leak();
    let radio: &'static Radio = Box::leak(Box::new(Radio {
        middle: AtomicI64::new(CENTER as i64),
        vfo: AtomicI64::new(14_030_000),
        ctun: AtomicBool::new(true),
    }));
    let listener = TcpListener::bind(("127.0.0.1", port as u16)).await.unwrap();
    println!("simulated band at ws://127.0.0.1:{port}");
    while let Ok((socket, _)) = listener.accept().await {
        tokio::spawn(client(socket, band, radio));
    }
}
