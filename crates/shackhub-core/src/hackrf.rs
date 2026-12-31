// SPDX-License-Identifier: GPL-3.0-or-later
//! The HackRF One as a receiver: what it is asked for over USB. ShackHub makes
//! it look like an `rtl_tcp` server (`rtl_tcp.rs` has the keys and the client
//! side), so the commands here are those of that protocol.
//!
//! It only ever receives. No request here switches its transmitter, its
//! amplifier or the voltage at its antenna socket on.

/// USB ids: HackRF One and its relatives Jawbreaker and rad1o.
pub const VENDOR: u16 = 0x1d50;
pub const PRODUCTS: [u16; 3] = [0x6089, 0x604b, 0xcc15];
/// Where the samples come from: signed bytes, I and Q in turn.
pub const SAMPLES: u8 = 0x81;

/// Sample rates that ShackHub offers: multiples of `piece::RATE`.
pub const RATES: [u32; 5] = [2_400_000, 4_800_000, 9_600_000, 14_400_000, 19_200_000];
pub const DEFAULT_RATE: u32 = 19_200_000;
/// It can't find the gain itself. Careful, as shortwave stations are strong.
pub const DEFAULT_GAIN: f64 = 24.0;
pub const MOST_GAIN: f64 = 102.0;
/// What can be tuned to, in Hz. `rtl_tcp` sends the frequency in 32 bits.
pub const LOWEST: f64 = 1e6;
pub const HIGHEST: f64 = 4.29e9;

/// The widths its filter can do, in Hz.
const FILTERS: [u32; 16] = [
    1_750_000, 2_500_000, 3_500_000, 5_000_000, 5_500_000, 6_000_000, 7_000_000, 8_000_000,
    9_000_000, 10_000_000, 12_000_000, 14_000_000, 15_000_000, 20_000_000, 24_000_000, 28_000_000,
];

/// One request to the device.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub data: Vec<u8>,
    /// It answers with one byte, 0 if it refuses.
    pub answers: bool,
}

fn ask(request: u8, value: u16, index: u16) -> Request {
    Request {
        request,
        value,
        index,
        data: Vec::new(),
        answers: false,
    }
}

fn two(a: u32, b: u32) -> Vec<u8> {
    [a.to_le_bytes(), b.to_le_bytes()].concat()
}

/// Stops, and switches off what an antenna or the input could suffer from.
pub fn quiet() -> Vec<Request> {
    vec![ask(1, 0, 0), ask(17, 0, 0), ask(23, 0, 0)]
}

/// Begins to receive.
pub fn receive() -> Request {
    ask(1, 1, 0)
}

/// The filter for a sample rate: what lies beyond the edges would be folded in.
pub fn filter(rate: u32) -> u32 {
    let most = (rate as f64 * 0.8) as u32;
    let fits = FILTERS.iter().rev().find(|f| **f <= most);
    *fits.unwrap_or(&FILTERS[0])
}

/// Gain of the first stage (steps of 8 dB, up to 40) and of the last one
/// (2 dB, up to 62). The first gets the bigger half: that adds less noise.
pub fn gains(db: f64) -> (u16, u16) {
    let db = db.clamp(0.0, MOST_GAIN);
    let first = ((db / 16.0).round() * 8.0).min(40.0);
    let last = ((db - first) / 2.0).round() * 2.0;
    (first as u16, last.clamp(0.0, 62.0) as u16)
}

/// What a command of `rtl_tcp` means for it.
pub fn requests(what: u8, value: u32) -> Vec<Request> {
    match what {
        1 => {
            let mut r = ask(16, 0, 0);
            r.data = two(value / 1_000_000, value % 1_000_000);
            vec![r]
        }
        2 => {
            let mut r = ask(6, 0, 0);
            r.data = two(value, 1);
            let f = filter(value);
            vec![r, ask(7, f as u16, (f >> 16) as u16)]
        }
        4 => {
            let (first, last) = gains(value as f64 / 10.0);
            [(19, first), (20, last)]
                .map(|(r, db)| Request {
                    answers: true,
                    ..ask(r, 0, db)
                })
                .to_vec()
        }
        // It has no automatic gain, and only one way to receive.
        _ => Vec::new(),
    }
}

/// `rtl_tcp` sends bytes without a sign.
pub fn unsigned(samples: &mut [u8]) {
    for s in samples {
        *s ^= 0x80;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_become_requests() {
        let r = requests(1, 14_074_000);
        assert_eq!((r.len(), r[0].request), (1, 16));
        assert_eq!(r[0].data, [14, 0, 0, 0, 0x10, 0x21, 1, 0]);
        let r = requests(2, 9_600_000);
        assert_eq!(r[0].data, [0, 0x7c, 0x92, 0, 1, 0, 0, 0]);
        // 7 MHz in two halves.
        assert_eq!((r[1].request, r[1].value, r[1].index), (7, 0xcfc0, 0x6a));
        let r = requests(4, 240);
        assert_eq!((r[0].request, r[0].index, r[0].answers), (19, 16, true));
        assert_eq!((r[1].request, r[1].index, r[1].answers), (20, 8, true));
        assert!(requests(9, 2).is_empty());
    }

    #[test]
    fn it_never_transmits() {
        let mut all = quiet();
        all.push(receive());
        for what in 0..=255 {
            for value in [0, 1, 2, 0xffff_ffff] {
                all.extend(requests(what, value));
            }
        }
        for r in all {
            match r.request {
                1 => assert!(r.value <= 1, "{r:?}"),
                17 | 23 => assert_eq!(r.value, 0, "{r:?}"),
                r => assert!([6, 7, 16, 19, 20].contains(&r), "{r}"),
            }
        }
    }

    #[test]
    fn gain_and_filter_fit_the_device() {
        assert_eq!(gains(0.0), (0, 0));
        assert_eq!(gains(40.0), (24, 16));
        assert_eq!(gains(500.0), (40, 62));
        for db in 0..=102 {
            let (a, b) = gains(db as f64);
            assert!(a % 8 == 0 && a <= 40 && b % 2 == 0 && b <= 62);
            assert!(
                (a as i32 + b as i32 - db).abs() <= 1 || db < 8,
                "{db}: {a} {b}"
            );
        }
        for (rate, want) in RATES.iter().zip([1.75e6, 3.5e6, 7e6, 10e6, 15e6]) {
            assert_eq!(filter(*rate) as f64, want);
        }
    }

    #[test]
    fn bytes_lose_their_sign() {
        let mut b = [0x80, 0xff, 0, 0x7f];
        unsigned(&mut b);
        assert_eq!(b, [0, 0x7f, 0x80, 0xff]);
    }
}
