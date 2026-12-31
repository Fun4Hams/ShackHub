// SPDX-License-Identifier: GPL-3.0-or-later
//! An RTL-SDR stick that is not there, with CW and RTTY stations on several
//! bands and a broadcast station: to try a receiver without hardware.
//!
//! ```text
//! cargo run --release --example rtl_stick            # or: … rtl_stick -- 1235 loud
//! ```
//!
//! Then add an "RTL-SDR stick" with the address `127.0.0.1:1234` to ShackHub.
//! `loud` turns the broadcast station up until the stick is overloaded. It
//! prints the commands it gets. Like the real `rtl_tcp` it takes one client.

use shackhub_core::{cw, rtty};
use std::f64::consts::TAU;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Instant;

/// Seconds after which all of it begins again.
const LONG: f64 = 30.0;

struct Station {
    hz: f64,
    /// Of 1.
    level: f64,
    /// On or off (CW), or the higher or lower tone (RTTY), from when on.
    keys: Vec<(f64, bool)>,
    rtty: bool,
}

fn stations(loud: bool) -> Vec<Station> {
    let mut all = Vec::new();
    let mut cw = |hz: f64, db: f64, wpm: f64, text: &str| {
        let dit = 1.2 / wpm;
        let keyed = cw::keyed(text, || 0.0);
        let long = keyed.last().map_or(0.0, |k| k.1 as f64) * dit + 1.5;
        let mut keys = Vec::new();
        let mut from = (hz / 1000.0).fract() * 3.0;
        while from + long < LONG {
            for (a, b) in &keyed {
                keys.push((from + *a as f64 * dit, true));
                keys.push((from + *b as f64 * dit, false));
            }
            from += long;
        }
        let level = 10f64.powf(db / 20.0);
        println!("{:.2} kHz, CW {wpm} wpm: {text}", hz / 1000.0);
        all.push(Station {
            hz,
            level,
            keys,
            rtty: false,
        });
    };
    for (band, n) in [
        (7_000_000.0, 0),
        (14_000_000.0, 1),
        (28_000_000.0, 2),
        (432_000_000.0, 3),
    ] {
        for (i, call) in ["DL1ABC", "OK2XYZ", "F5NNN", "SP9AA"].iter().enumerate() {
            let call = format!("{call}{}", ["", "/P", "/M", "/QRP"][n]);
            let at = band + 8_300.0 + 9_410.0 * i as f64;
            let text = format!("CQ CQ DE {call} {call} K");
            cw(at, -52.0 + 3.0 * i as f64, 18.0 + 3.0 * i as f64, &text);
        }
    }
    for (hz, call) in [
        (7_043_000.0, "G4TTY"),
        (14_085_000.0, "EA3TTY"),
        (14_091_000.0, "I2TTY"),
    ] {
        let text = format!("CQ TEST {call} {call} CQ ");
        let half = 1.0 / rtty::BAUD as f64 / 2.0;
        let bits = rtty::keyed(&text);
        let long = (bits.len() + 30) as f64 * half;
        let mut keys = Vec::new();
        let mut from = 0.0;
        while from + long < LONG {
            keys.extend(
                bits.iter()
                    .enumerate()
                    .map(|(i, b)| (from + i as f64 * half, *b)),
            );
            keys.push((from + bits.len() as f64 * half, true));
            from += long;
        }
        println!("{:.2} kHz, RTTY: {text}", hz / 1000.0);
        all.push(Station {
            hz,
            level: 0.006,
            keys,
            rtty: true,
        });
    }
    // Always on.
    let level = if loud { 1.4 } else { 0.1 };
    println!("7320 kHz: a broadcast station");
    all.push(Station {
        hz: 7_320_000.0,
        level,
        keys: vec![(0.0, true)],
        rtty: false,
    });
    all
}

fn random(seed: &mut u32) -> f32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    *seed as f32 / u32::MAX as f32 - 0.5
}

/// The state of one station while it is sent.
#[derive(Clone, Copy)]
struct Voice {
    turn: (f32, f32),
    level: f32,
}

async fn client(mut socket: TcpStream, all: &[Station]) -> std::io::Result<()> {
    socket.write_all(b"RTL0\0\0\0\x05\0\0\0\x1d").await?;
    let (mut r, mut w) = socket.into_split();
    let (tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
    let reader = tokio::spawn(async move {
        let mut b = [0u8; 5];
        while r.read_exact(&mut b).await.is_ok() {
            let _ = tx.send((b[0], u32::from_be_bytes([b[1], b[2], b[3], b[4]])));
        }
    });
    let (mut rate, mut center) = (2_048_000.0f64, 100e6f64);
    let (mut at, mut seed) = (0.0f64, 1u32);
    let mut voices = vec![
        Voice {
            turn: (1.0, 0.0),
            level: 0.0
        };
        all.len()
    ];
    let (mut began, mut sent) = (Instant::now(), 0.0f64);
    while !reader.is_finished() {
        while let Ok((what, value)) = commands.try_recv() {
            println!("command {what}: {value}");
            match what {
                1 => center = value as f64,
                2 => {
                    rate = value as f64;
                    (began, sent) = (Instant::now(), 0.0);
                }
                _ => {}
            }
        }
        let n = (rate / 100.0) as usize;
        let mut sum = vec![(0f32, 0f32); n];
        for s in &mut sum {
            *s = (random(&mut seed) * 0.02 + 0.01, random(&mut seed) * 0.02);
        }
        for (s, v) in all.iter().zip(&mut voices) {
            if (s.hz - center).abs() > rate * 0.49 {
                continue;
            }
            let t = at % LONG;
            // Five times a block is often enough.
            for part in 0..5 {
                let now = t + part as f64 * 0.002;
                let k = s.keys.partition_point(|k| k.0 <= now);
                let on = k > 0 && s.keys[k - 1].1;
                let hz = s.hz - center - if s.rtty && !on { rtty::SHIFT } else { 0.0 };
                let goal = if s.rtty || on { s.level as f32 } else { 0.0 };
                let (y, x) = (TAU * hz / rate).sin_cos();
                let (x, y) = (x as f32, y as f32);
                let (from, to) = (part * n / 5, (part + 1) * n / 5);
                for out in &mut sum[from..to] {
                    v.level += (goal - v.level) * (500.0 / rate as f32);
                    let (a, b) = v.turn;
                    v.turn = (a * x - b * y, a * y + b * x);
                    out.0 += v.turn.0 * v.level;
                    out.1 += v.turn.1 * v.level;
                }
                let size = v.turn.0.hypot(v.turn.1);
                v.turn = (v.turn.0 / size, v.turn.1 / size);
            }
        }
        let bytes: Vec<u8> = sum
            .iter()
            .flat_map(|(a, b)| [*a, *b])
            .map(|x| (x * 128.0 + 127.5).round().clamp(0.0, 255.0) as u8)
            .collect();
        at += 0.01;
        sent += 0.01;
        tokio::time::sleep_until(began + Duration::from_secs_f64(sent)).await;
        w.write_all(&bytes).await?;
    }
    Ok(())
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let port = args.iter().find_map(|a| a.parse().ok()).unwrap_or(1234u16);
    let all = stations(args.iter().any(|a| a == "loud"));
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    println!("simulated stick at 127.0.0.1:{port}");
    while let Ok((socket, _)) = listener.accept().await {
        println!("connected");
        let _ = client(socket, &all).await;
        println!("disconnected");
    }
}
