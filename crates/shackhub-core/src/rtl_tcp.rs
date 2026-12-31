// SPDX-License-Identifier: GPL-3.0-or-later
//! Receivers behind an `rtl_tcp` server: an RTL-SDR stick, on this computer or
//! another one. The server sends the signal around one frequency (IQ, 8 bit)
//! and takes commands of five bytes. The network side lives in the binary's
//! `rtl_tcp_client`.
//!
//! Keys of the endpoint (`radio.<endpoint>.…`):
//! - `rx1.vfo.a.freq`: where one listens, in Hz
//! - `rx1.mode`: how the sound is made (`demod.rs`)
//! - `rx1.filter.low`, `rx1.filter.high`: its filter, in Hz beside the
//!   frequency; a new mode brings its own
//! - `rx1.dds`: the middle of the signal (read only)
//! - `rx1.gain_db`: in dB, or `auto`; no effect with direct sampling
//! - `rx1.level`: the strongest moment lately, in dB below full scale (read
//!   only, while it is used); `rx1.overload`: too much for its 8 bits
//! - `follow`: whether it goes with the radio in `follow`
//! - `rx1.hold`: pause, on while that radio transmits

use crate::config::HfPath;
use crate::engine::band_edges;
use rustfft::num_complex::Complex32;

/// Sample rates a stick can do that ShackHub offers: multiples of
/// `piece::RATE`. Between 300 and 900 kHz it can do nothing.
pub const RATES: [u32; 5] = [240_000, 960_000, 1_200_000, 1_920_000, 2_400_000];
pub const DEFAULT_RATE: u32 = 2_400_000;
/// What the tuner starts at. Below it the stick has to sample directly.
const TUNER_FROM: f64 = 25e6;
/// A converter for HF moves everything below this.
const HF_TO: f64 = 30e6;
/// What can be tuned to, in Hz.
pub const LOWEST: f64 = 100e3;
pub const HIGHEST: f64 = 1.75e9;
/// The part of the signal, from its middle, that is not weakened at the edges.
const USABLE: f64 = 0.42;

/// The server's first bytes: `RTL0`, the tuner and how many gains it has.
pub const HELLO: usize = 12;

/// The name of the tuner. None: this is no rtl_tcp server.
pub fn hello(b: &[u8; HELLO]) -> Option<&'static str> {
    if &b[..4] != b"RTL0" {
        return None;
    }
    Some(match u32::from_be_bytes([b[4], b[5], b[6], b[7]]) {
        1 => "E4000",
        2 => "FC0012",
        3 => "FC0013",
        4 => "FC2580",
        5 => "R820T",
        6 => "R828D",
        // The simulated one: PSK Reporter must not hear of its stations.
        0xDE40 => "Demo",
        _ => "unknown tuner",
    })
}

fn command(what: u8, value: u32) -> [u8; 5] {
    let v = value.to_be_bytes();
    [what, v[0], v[1], v[2], v[3]]
}

/// The settings that stay as long as the profile does.
#[derive(Debug, Clone, PartialEq)]
pub struct Stick {
    pub rate: u32,
    /// How far the stick's clock is off, in millionths.
    pub ppm: f64,
    pub hf: HfPath,
    /// What a converter in front of it adds below 30 MHz, in Hz.
    pub converter: Option<f64>,
}

impl Stick {
    /// Its clock sets the frequency and the sample rate alike.
    fn clock(&self) -> f64 {
        1.0 + self.ppm / 1e6
    }

    /// Samples a second, as they really are.
    pub fn true_rate(&self) -> u32 {
        (self.rate as f64 * self.clock()).round() as u32
    }

    /// Right after the connection. The last client may have left anything.
    pub fn start(&self) -> Vec<u8> {
        [command(0x02, self.rate), command(0x05, 0), command(0x08, 0)].concat()
    }

    /// `None`: the tuner finds the gain itself.
    pub fn gain(db: Option<f64>) -> Vec<u8> {
        match db {
            None => command(0x03, 0).to_vec(),
            Some(db) => {
                let tenths = (db.clamp(0.0, 60.0) * 10.0).round() as u32;
                [command(0x03, 1), command(0x04, tenths)].concat()
            }
        }
    }

    /// Whether it samples directly to receive around `center`, without tuner.
    pub fn direct(&self, center: f64) -> bool {
        self.hf == HfPath::Direct && self.converter.is_none() && center < TUNER_FROM
    }

    /// Put `center` in the middle of the signal.
    pub fn tune(&self, center: f64) -> Vec<u8> {
        let up = self.converter.filter(|_| center < HF_TO).unwrap_or(0.0);
        let hz = ((center + up) / self.clock()).round().max(0.0) as u32;
        // 2: the input that these sticks have connected to the antenna.
        let direct = if self.direct(center) { 2 } else { 0 };
        [command(0x09, direct), command(0x01, hz)].concat()
    }

    /// The middle of the signal for a frequency: the old one as long as the
    /// frequency is well inside, so that the picture stays and the skimmers go
    /// on. Else the whole band, if it fits.
    pub fn center(&self, dial: f64, old: Option<f64>) -> f64 {
        let half = self.rate as f64 * USABLE;
        if let Some(old) = old.filter(|c| (dial - c).abs() <= half) {
            return old;
        }
        match band_edges(dial) {
            Some((a, b)) if b - a <= 2.0 * half => ((a + b) / 2.0).round(),
            _ => dial.round(),
        }
    }
}

/// Makes numbers of the server's bytes.
#[derive(Default)]
pub struct Samples {
    /// A constant part the stick adds, which would be a line in the middle.
    offset: Option<Complex32>,
    /// Half a sample of the last read.
    left: Option<u8>,
    peak: u8,
    clipped: usize,
    count: usize,
}

/// So many of a thousand samples at the limit are too many.
const CLIPPED: usize = 1;

impl Samples {
    pub fn read(&mut self, bytes: &[u8]) -> Vec<Complex32> {
        let first = self.left.take();
        let mut all = first.into_iter().chain(bytes.iter().copied());
        let n = usize::from(first.is_some()) + bytes.len();
        let mut out = Vec::with_capacity(n / 2);
        let offset = self.offset.unwrap_or_default();
        let mut sum = Complex32::default();
        for _ in 0..n / 2 {
            let (Some(i), Some(q)) = (all.next(), all.next()) else {
                break;
            };
            for x in [i, q] {
                self.peak = self.peak.max(x.abs_diff(127).max(x.abs_diff(128)));
                self.clipped += usize::from(x == 0 || x == 255);
            }
            let c = Complex32::new(i as f32 - 127.5, q as f32 - 127.5) / 128.0;
            sum += c;
            out.push(c - offset);
        }
        self.left = all.next();
        self.count += out.len();
        if !out.is_empty() {
            // Slowly, or a strong carrier in the middle would come and go.
            let mean = sum / out.len() as f32;
            let now = self.offset.map_or(mean, |old| old + (mean - old) * 0.05);
            self.offset = Some(now);
        }
        out
    }

    /// The strongest since the last time, in dB below full scale, and
    /// whether that was too much. None: nothing came.
    pub fn level(&mut self) -> Option<(f64, bool)> {
        let n = std::mem::take(&mut self.count);
        let peak = std::mem::take(&mut self.peak);
        let clipped = std::mem::take(&mut self.clipped);
        let db = 20.0 * (peak.max(1) as f64 / 128.0).log10();
        (n > 0).then_some(((db * 10.0).round() / 10.0, clipped * 1000 > n * 2 * CLIPPED))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stick() -> Stick {
        Stick {
            rate: DEFAULT_RATE,
            ppm: 0.0,
            hf: HfPath::Direct,
            converter: None,
        }
    }

    /// The commands as (what, value).
    fn read(b: &[u8]) -> Vec<(u8, u32)> {
        assert_eq!(b.len() % 5, 0);
        b.chunks(5)
            .map(|c| (c[0], u32::from_be_bytes([c[1], c[2], c[3], c[4]])))
            .collect()
    }

    #[test]
    fn knows_the_server() {
        assert_eq!(hello(b"RTL0\0\0\0\x05\0\0\0\x1d"), Some("R820T"));
        assert_eq!(hello(b"HTTP/1.1 400"), None);
    }

    #[test]
    fn hf_goes_the_way_that_was_chosen() {
        let s = stick();
        assert_eq!(read(&s.tune(7.1e6)), [(9, 2), (1, 7_100_000)]);
        assert_eq!(read(&s.tune(28.85e6)), [(9, 0), (1, 28_850_000)]);
        let driver = Stick {
            hf: HfPath::Tuner,
            ..stick()
        };
        assert_eq!(read(&driver.tune(7.1e6)), [(9, 0), (1, 7_100_000)]);
        let up = Stick {
            converter: Some(125e6),
            ..stick()
        };
        assert_eq!(read(&up.tune(7.1e6)), [(9, 0), (1, 132_100_000)]);
        assert_eq!(read(&up.tune(145e6)), [(9, 0), (1, 145_000_000)]);
        assert!(!up.direct(7.1e6));
    }

    #[test]
    fn corrects_its_clock() {
        // A clock that is 10 millionths too fast makes everything higher.
        let s = Stick {
            ppm: 10.0,
            ..stick()
        };
        assert_eq!(read(&s.tune(145e6))[1], (1, 144_998_550));
        assert_eq!(s.true_rate(), 2_400_024);
        assert_eq!(read(&s.start())[0], (2, 2_400_000));
    }

    #[test]
    fn gain() {
        assert_eq!(read(&Stick::gain(None)), [(3, 0)]);
        assert_eq!(read(&Stick::gain(Some(28.04))), [(3, 1), (4, 280)]);
    }

    #[test]
    fn the_middle_stays_as_long_as_possible() {
        let s = stick();
        // All of a band.
        let c = s.center(7.03e6, None);
        assert_eq!(c, 7.15e6);
        assert_eq!(s.center(7.2e6, Some(c)), c);
        assert_eq!(s.center(14.2e6, Some(c)), 14.175e6);
        // 2 m is wider than what can be used, and this is no band.
        assert_eq!(s.center(145.5e6, Some(c)), 145.5e6);
        assert_eq!(s.center(9.5e6, None), 9.5e6);
        let narrow = Stick {
            rate: 240_000,
            ..stick()
        };
        assert_eq!(narrow.center(7.03e6, None), 7.03e6);
        assert_eq!(narrow.center(10.12e6, None), 10.125e6);
    }

    #[test]
    fn samples() {
        let mut s = Samples::default();
        assert_eq!(s.level(), None);
        // In odd pieces, as they come from the network.
        assert_eq!(s.read(&[255]).len(), 0);
        let a = s.read(&[0, 128, 127, 200]);
        assert_eq!(a.len(), 2);
        assert!((a[0] - Complex32::new(0.996, -0.996)).norm() < 0.001);
        assert_eq!(s.level(), Some((0.0, true)));
        let mut s = Samples::default();
        s.read(&[127; 4000]);
        let (db, over) = s.level().unwrap();
        assert!(db < -15.0 && !over);
    }

    #[test]
    fn takes_the_constant_part_away() {
        let mut s = Samples::default();
        let mut last = Vec::new();
        for _ in 0..200 {
            last = s.read(&[140; 1000]);
        }
        assert!(last[0].norm() < 0.01, "{}", last[0]);
    }
}
