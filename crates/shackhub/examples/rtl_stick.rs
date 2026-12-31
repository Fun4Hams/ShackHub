// SPDX-License-Identifier: GPL-3.0-or-later
//! An RTL-SDR stick that is not there, with CW, RTTY and FT8 stations on
//! several bands and a broadcast station: to try a receiver without hardware.
//!
//! ```text
//! cargo run --release --example rtl_stick            # or: … rtl_stick -- 1235 loud
//! ```
//!
//! Then add an "RTL-SDR stick" with the address `127.0.0.1:1234` to ShackHub, or
//! a "HackRF One" with that address for a very wide signal.
//! `loud` turns the broadcast station up until the stick is overloaded. It
//! prints the commands it gets. Like the real `rtl_tcp` it takes one client.

use mfsk_core::prelude::{encode, Mode, TxAudio};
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
        (3_500_000.0, 1),
        (10_100_000.0, 2),
        (18_070_000.0, 3),
        (21_000_000.0, 0),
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
    println!("7320 kHz and others: broadcast stations");
    for (khz, db) in [
        (7320.0, if loud { 3.0 } else { -20.0 }),
        (5975.0, -38.0),
        (6070.0, -33.0),
        (9420.0, -42.0),
        (9650.0, -30.0),
        (11780.0, -36.0),
        (13630.0, -45.0),
        (15340.0, -40.0),
    ] {
        all.push(Station {
            hz: khz * 1000.0,
            level: 10f64.powf(db / 20.0),
            keys: vec![(0.0, true)],
            rtty: false,
        });
    }
    all
}

/// A station that sends FT8 in every second period.
struct Ft8 {
    hz: f64,
    odd: bool,
    /// 500 times a second, from the start of the period.
    wave: Vec<(f32, f32)>,
}

fn ft8() -> Vec<Ft8> {
    let mut all = Vec::new();
    for (dial, n) in [(7_074_000.0, 1), (14_074_000.0, 2), (28_074_000.0, 3)] {
        for (i, (text, hz)) in [
            ("CQ DL#ABC JN58", 700.0),
            ("K1ABC OK#XYZ -12", 1200.0),
            ("CQ DX JA#XYZ PM95", 2100.0),
        ]
        .iter()
        .enumerate()
        {
            let text = text.replace('#', &n.to_string());
            println!("{:.2} kHz, FT8: {text}", (dial + hz) / 1000.0);
            let tx = encode(Mode::Ft8, &text).unwrap();
            let sound = tx.synthesize_i16(&TxAudio::new(12_000, 1500.0), 20_000);
            let mut wave = vec![(0.0, 0.0); tx.tx_buffer_start(12_000) / 24];
            // The tone at 1500 Hz comes to 0, and its mirror goes out.
            wave.extend(sound.chunks(24).enumerate().map(|(at, part)| {
                let mut sum = (0f32, 0f32);
                for (k, s) in part.iter().enumerate() {
                    let (y, x) = (-TAU * ((at * 24 + k) as f64 / 8.0).fract()).sin_cos();
                    sum.0 += *s as f32 / 20_000.0 * x as f32 / 12.0;
                    sum.1 += *s as f32 / 20_000.0 * y as f32 / 12.0;
                }
                sum
            }));
            all.push(Ft8 {
                hz: dial + hz,
                odd: i == 1,
                wave,
            });
        }
    }
    all
}

fn random(seed: &mut u32) -> f32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    *seed as f32 / u32::MAX as f32 - 0.5
}

/// So many samples are made at once.
const STEP: usize = 64;

/// A carrier that keeps its phase. Fast enough for 19.2 MHz.
#[derive(Clone)]
struct Carrier {
    turn: (f64, f64),
    level: f32,
    hz: f64,
    table: [(f32, f32); STEP],
    step: (f64, f64),
}

impl Carrier {
    fn new() -> Self {
        Carrier {
            turn: (1.0, 0.0),
            level: 0.0,
            hz: f64::NAN,
            table: [(1.0, 0.0); STEP],
            step: (1.0, 0.0),
        }
    }

    /// `hz`: of a turn per sample.
    fn at(&mut self, hz: f64) {
        if self.hz == hz {
            return;
        }
        self.hz = hz;
        for (i, t) in self.table.iter_mut().enumerate() {
            let (y, x) = (TAU * hz * i as f64).sin_cos();
            *t = (x as f32, y as f32);
        }
        let (y, x) = (TAU * hz * STEP as f64).sin_cos();
        self.step = (x, y);
    }

    fn add(&mut self, out: &mut [(f32, f32)], (p, q): (f32, f32)) {
        let (c, d) = (self.turn.0 as f32, self.turn.1 as f32);
        let (a, b) = (p * c - q * d, p * d + q * c);
        for (o, (x, y)) in out.iter_mut().zip(&self.table) {
            o.0 += a * x - b * y;
            o.1 += a * y + b * x;
        }
        let ((c, d), (x, y)) = (self.turn, self.step);
        let turn = (c * x - d * y, c * y + d * x);
        let size = turn.0.hypot(turn.1);
        self.turn = (turn.0 / size, turn.1 / size);
    }
}

/// Seconds since 1970.
fn clock() -> f64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.unwrap().as_secs_f64()
}

async fn client(mut socket: TcpStream, all: &[Station], ft8: &[Ft8]) -> std::io::Result<()> {
    socket.write_all(b"RTL0\0\0\xDE\x40\0\0\0\x1d").await?;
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
    let mut voices = vec![Carrier::new(); all.len()];
    let mut turns = vec![Carrier::new(); ft8.len()];
    let noise: Vec<(f32, f32)> = (0..1 << 20)
        .map(|_| (random(&mut seed) * 0.02 + 0.01, random(&mut seed) * 0.02))
        .collect();
    let (mut began, mut began_at, mut sent) = (Instant::now(), clock(), 0.0f64);
    while !reader.is_finished() {
        while let Ok((what, value)) = commands.try_recv() {
            println!("command {what}: {value}");
            match what {
                1 => center = value as f64,
                2 => {
                    rate = value as f64;
                    (began, began_at, sent) = (Instant::now(), clock(), 0.0);
                }
                _ => {}
            }
        }
        let n = (rate / 100.0) as usize / STEP * STEP;
        let from = (random(&mut seed) + 0.5) as f64 * (noise.len() - n) as f64;
        let mut sum = noise[from as usize..][..n].to_vec();
        for (s, v) in all.iter().zip(&mut voices) {
            if (s.hz - center).abs() > rate * 0.49 {
                continue;
            }
            let t = at % LONG;
            // Often enough: every quarter of a millisecond.
            let blocks = (rate / 4000.0 / STEP as f64).ceil() as usize * STEP;
            for (i, part) in sum.chunks_mut(blocks).enumerate() {
                let now = t + (i * blocks) as f64 / rate;
                let k = s.keys.partition_point(|k| k.0 <= now);
                let on = k > 0 && s.keys[k - 1].1;
                let hz = s.hz - center - if s.rtty && !on { rtty::SHIFT } else { 0.0 };
                let goal = if s.rtty || on { s.level as f32 } else { 0.0 };
                v.at(hz / rate);
                for out in part.chunks_mut(STEP) {
                    v.level += (goal - v.level) * (500.0 * STEP as f32 / rate as f32);
                    if goal == 0.0 && v.level < 1e-6 {
                        continue;
                    }
                    let level = v.level;
                    v.add(out, (level, 0.0));
                }
            }
        }
        // Not the clock itself: that would jump a little with every block.
        let now = began_at + sent;
        for (s, turn) in ft8.iter().zip(&mut turns) {
            let sends = (now / 15.0) as u64 % 2 == s.odd as u64;
            if !sends || (s.hz - center).abs() > rate * 0.49 {
                continue;
            }
            turn.at((s.hz - center) / rate);
            let from = (now % 15.0) * 500.0;
            for (i, out) in sum.chunks_mut(STEP).enumerate() {
                let at = from + (i * STEP) as f64 * 500.0 / rate;
                let (k, part) = (at as usize, at.fract() as f32);
                let (Some(a), Some(b)) = (s.wave.get(k), s.wave.get(k + 1)) else {
                    break;
                };
                let (p, q) = (a.0 + (b.0 - a.0) * part, a.1 + (b.1 - a.1) * part);
                turn.add(out, (p * 0.004, q * 0.004));
            }
        }
        let mut bytes = vec![0u8; n * 2];
        for (b, (x, y)) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(&sum) {
            // Rounds, and stays within a byte.
            b[0] = (x * 128.0 + 128.0) as u8;
            b[1] = (y * 128.0 + 128.0) as u8;
        }
        at += n as f64 / rate;
        sent += n as f64 / rate;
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
    let ft8 = ft8();
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    println!("simulated stick at 127.0.0.1:{port}");
    while let Ok((socket, _)) = listener.accept().await {
        println!("connected");
        let _ = client(socket, &all, &ft8).await;
        println!("disconnected");
    }
}
