// SPDX-License-Identifier: GPL-3.0-or-later
//! Reports for PSK Reporter: which stations were heard, in the IPFIX packets
//! described at <https://pskreporter.info/pskdev.html>.

use crate::ft8::Mode;
use std::collections::HashMap;

pub const SERVER: &str = "report.pskreporter.info:4739";
/// Between two packets, unless one is full before.
pub const INTERVAL_S: i64 = 300;
/// A station that is still heard the same way is reported again after this.
const AGAIN_S: i64 = 3600;
/// Of a packet, so that it goes over every network in one piece.
const LARGEST: usize = 950;
/// Kept while there is no network.
const MOST: usize = 2000;

/// Who listens.
#[derive(Debug, Clone, PartialEq)]
pub struct Receiver {
    pub call: String,
    pub grid: String,
    pub software: String,
    pub antenna: String,
}

/// One station that was heard.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub call: String,
    pub grid: Option<String>,
    pub hz: u32,
    pub snr: i32,
    pub mode: Mode,
    /// When it began to send, Unix time in seconds.
    pub at: i64,
}

/// What waits to be sent, and what was reported before.
pub struct Reports {
    /// Tells the programs apart that report at the same time.
    session: u32,
    /// Reports sent so far.
    count: u32,
    waiting: Vec<Report>,
    last: HashMap<String, Report>,
}

impl Reports {
    pub fn new(session: u32) -> Self {
        Reports {
            session,
            count: 0,
            waiting: Vec::new(),
            last: HashMap::new(),
        }
    }

    pub fn waiting(&self) -> usize {
        self.waiting.len()
    }

    /// Stations sent so far.
    pub fn sent(&self) -> u32 {
        self.count
    }

    /// Forget what waits, such as when the callsign has changed.
    pub fn clear(&mut self) {
        self.waiting.clear();
        self.last.clear();
    }

    /// False if the station was reported not long ago.
    pub fn add(&mut self, r: Report) -> bool {
        self.last.retain(|_, l| r.at - l.at < AGAIN_S);
        if let Some(l) = self.last.get(&r.call) {
            let band = |r: &Report| crate::engine::band_of(r.hz as f64);
            let same =
                band(l) == band(&r) && l.mode == r.mode && (r.grid.is_none() || l.grid.is_some());
            if same || r.at - l.at < INTERVAL_S {
                return false;
            }
        }
        self.last.insert(r.call.clone(), r.clone());
        self.waiting.push(r);
        if self.waiting.len() > MOST {
            self.waiting.remove(0);
        }
        true
    }

    /// The next packet, how many reports are in it, and whether it is full.
    /// `describe` adds how it is to be read, which the server has to know.
    pub fn packet(&self, by: &Receiver, describe: bool, now: i64) -> (Vec<u8>, usize, bool) {
        let mut out = Vec::new();
        out.extend(10u16.to_be_bytes());
        out.extend([0; 2]); // the length
        out.extend((now as u32).to_be_bytes());
        out.extend(self.count.to_be_bytes());
        out.extend(self.session.to_be_bytes());
        if describe {
            out.extend(fields(3, RECEIVER, &[2, 4, 8, 9]));
            out.extend(fields(2, SENDER, &[1, 5, 6, 10, 11, 3, TIME]));
        }
        let mut who = Vec::new();
        for s in [&by.call, &by.grid, &by.software, &by.antenna] {
            text(&mut who, s);
        }
        out.extend(set(RECEIVER, &who));
        let (mut heard, mut n) = (Vec::new(), 0);
        for r in &self.waiting {
            let one = record(r);
            // With the head of the set and the padding.
            if out.len() + heard.len() + one.len() + 8 > LARGEST {
                break;
            }
            heard.extend(one);
            n += 1;
        }
        if n > 0 {
            out.extend(set(SENDER, &heard));
        }
        let len = out.len() as u16;
        out[2..4].copy_from_slice(&len.to_be_bytes());
        (out, n, n < self.waiting.len())
    }

    /// The first `n` are on their way.
    pub fn done(&mut self, n: usize) {
        self.waiting.drain(..n);
        self.count = self.count.wrapping_add(n as u32);
    }
}

// Numbers of our own for the two kinds of records.
const RECEIVER: u16 = 0x9992;
const SENDER: u16 = 0x9993;
/// The one field that is not PSK Reporter's own.
const TIME: u16 = 150;
const PSK_REPORTER: u32 = 30351;

/// Describes the fields of a kind of record.
fn fields(kind: u16, id: u16, all: &[u16]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(id.to_be_bytes());
    b.extend((all.len() as u16).to_be_bytes());
    if kind == 3 {
        b.extend(1u16.to_be_bytes()); // the callsign tells receivers apart
    }
    for f in all {
        let len: u16 = match *f {
            TIME | 5 => 4,
            6 | 11 => 1,
            _ => 0xffff, // text
        };
        if *f == TIME {
            b.extend(f.to_be_bytes());
            b.extend(len.to_be_bytes());
        } else {
            b.extend((0x8000 | f).to_be_bytes());
            b.extend(len.to_be_bytes());
            b.extend(PSK_REPORTER.to_be_bytes());
        }
    }
    set(kind, &b)
}

fn set(id: u16, data: &[u8]) -> Vec<u8> {
    let len = (4 + data.len()).next_multiple_of(4);
    let mut b = Vec::with_capacity(len);
    b.extend(id.to_be_bytes());
    b.extend((len as u16).to_be_bytes());
    b.extend(data);
    b.resize(len, 0);
    b
}

fn record(r: &Report) -> Vec<u8> {
    let mut b = Vec::new();
    text(&mut b, &r.call);
    b.extend(r.hz.to_be_bytes());
    b.push(r.snr.clamp(-128, 127) as i8 as u8);
    text(
        &mut b,
        match r.mode {
            Mode::Ft8 => "FT8",
            Mode::Ft4 => "FT4",
        },
    );
    b.push(1); // decoded by a program
    text(&mut b, r.grid.as_deref().unwrap_or(""));
    b.extend((r.at as u32).to_be_bytes());
    b
}

/// With its length in front, at most 100 bytes.
fn text(b: &mut Vec<u8>, s: &str) {
    let end = (0..=s.len().min(100))
        .rev()
        .find(|i| s.is_char_boundary(*i))
        .unwrap_or(0);
    b.push(end as u8);
    b.extend(&s.as_bytes()[..end]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(call: &str, at: i64) -> Report {
        Report {
            call: call.into(),
            grid: None,
            hz: 14_075_234,
            snr: -12,
            mode: Mode::Ft8,
            at,
        }
    }

    fn me() -> Receiver {
        Receiver {
            call: "DL1ABC".into(),
            grid: "JN58".into(),
            software: "ShackHub 1".into(),
            antenna: "Dipole".into(),
        }
    }

    #[test]
    fn a_packet_is_as_the_server_wants_it() {
        let mut all = Reports::new(0x01020304);
        all.add(Report {
            grid: Some("FN42".into()),
            ..heard("K1XYZ", 1_800_000_000)
        });
        let (p, n, full) = all.packet(&me(), true, 1_800_000_100);
        assert_eq!((n, full), (1, false));
        // As on the page of PSK Reporter, for a receiver with an antenna.
        let receiver = [
            0x00, 0x03, 0x00, 0x2C, 0x99, 0x92, 0x00, 0x04, 0x00, 0x01, 0x80, 0x02, 0xFF, 0xFF,
            0x00, 0x00, 0x76, 0x8F, 0x80, 0x04, 0xFF, 0xFF, 0x00, 0x00, 0x76, 0x8F, 0x80, 0x08,
            0xFF, 0xFF, 0x00, 0x00, 0x76, 0x8F, 0x80, 0x09, 0xFF, 0xFF, 0x00, 0x00, 0x76, 0x8F,
            0x00, 0x00,
        ];
        assert_eq!(p[16..60], receiver);
        assert_eq!(p[..2], [0, 10]);
        assert_eq!(p[2..4], (p.len() as u16).to_be_bytes());
        assert_eq!(p[4..8], 1_800_000_100u32.to_be_bytes());
        assert_eq!(p[8..16], [0, 0, 0, 0, 1, 2, 3, 4]);
        assert_eq!(p.len() % 4, 0);
        let mut one = b"\x05K1XYZ".to_vec();
        one.extend(14_075_234u32.to_be_bytes());
        one.push(0xF4);
        one.extend(b"\x03FT8\x01\x04FN42");
        one.extend(1_800_000_000u32.to_be_bytes());
        assert!(p.windows(one.len()).any(|w| w == one));

        // The number in the head counts reports.
        all.done(n);
        assert_eq!((all.waiting(), all.sent()), (0, 1));
        let (p, n, _) = all.packet(&me(), false, 1_800_000_400);
        assert_eq!((n, &p[8..12]), (0, &[0u8, 0, 0, 1][..]));
    }

    #[test]
    fn a_station_is_not_reported_again_and_again() {
        let mut all = Reports::new(1);
        assert!(all.add(heard("K1XYZ", 0)));
        assert!(!all.add(heard("K1XYZ", 15)));
        assert!(!all.add(heard("K1XYZ", 1800)));
        // Something new, but not at once.
        let on_40 = |at| Report {
            hz: 7_075_000,
            ..heard("K1XYZ", at)
        };
        assert!(!all.add(on_40(200)));
        assert!(all.add(on_40(400)));
        let with_grid = Report {
            grid: Some("FN42".into()),
            ..on_40(800)
        };
        assert!(all.add(with_grid.clone()));
        assert!(!all.add(on_40(1200)));
        assert!(all.add(Report {
            at: 800 + 3600,
            ..with_grid
        }));
    }

    #[test]
    fn a_full_packet_leaves_the_rest_for_the_next() {
        let mut all = Reports::new(1);
        for i in 0..100 {
            all.add(heard(&format!("K{}X{}", i % 10, i), 0));
        }
        let mut seen = 0;
        while all.waiting() > 0 {
            let (p, n, full) = all.packet(&me(), true, 0);
            assert!(p.len() <= LARGEST && n > 0);
            assert_eq!(full, n < all.waiting());
            all.done(n);
            seen += n;
        }
        assert_eq!(seen, 100);
        let long = Receiver {
            antenna: "ü".repeat(200),
            ..me()
        };
        assert!(all.packet(&long, true, 0).0.len() < 400);
    }
}
