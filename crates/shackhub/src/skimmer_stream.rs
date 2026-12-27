// SPDX-License-Identifier: GPL-3.0-or-later
//! Reads the CW or RTTY stations in a radio's signal stream while a page shows them.

use crate::live_stream::{self, Watching};
use crate::spectrum_stream::{iq, IqUse, Tuned};
use serde::Serialize;
use shackhub_core::cw_skimmer::CwSkimmer;
use shackhub_core::rtty_skimmer::RttySkimmer;
use shackhub_core::skimmer::{Skimmer, Station};
use shackhub_core::spectrum::{Complex32, IqFrame};
use std::sync::{mpsc, Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Cw,
    Rtty,
}

/// The address, the receiver, what to read, and whether left and right are swapped.
type Wanted = (String, u32, Kind, bool);
pub type Streams = live_stream::Streams<Wanted, Arc<Heard>>;

/// Sent about once a second.
#[derive(Debug, Clone, Serialize)]
pub struct Heard {
    pub stations: Vec<Station>,
    /// How many signals are read now, also those without a callsign yet.
    pub signals: usize,
}

const SLOW: &str = "This computer is too slow to read all stations";

impl Kind {
    fn skimmer(self, rate: u32, mirror: bool) -> Box<dyn Skimmer> {
        match self {
            Self::Cw => Box::new(CwSkimmer::new(rate, mirror)),
            Self::Rtty => Box::new(RttySkimmer::new(rate, mirror)),
        }
    }

    fn no_band(self) -> &'static str {
        match self {
            Self::Cw => "There is no CW band where the radio is tuned",
            Self::Rtty => "There is no RTTY band where the radio is tuned",
        }
    }
}

pub fn watch(
    streams: &Streams,
    url: &str,
    receiver: u32,
    kind: Kind,
    mirror: bool,
    tuned: Tuned,
) -> Watching<Arc<Heard>> {
    let source = (url.to_string(), receiver);
    streams.watch((url.to_string(), receiver, kind, mirror), 2, |feed| {
        tokio::spawn(iq(feed, source, tuned, move || Reader::new(kind, mirror)));
    })
}

struct Block {
    rate: u32,
    center: f64,
    samples: Vec<Complex32>,
}

/// Hands the signal to a thread of its own, so that it never takes more than
/// one processor core, and nothing else has to wait for it.
struct Reader {
    kind: Kind,
    blocks: mpsc::SyncSender<Block>,
    news: mpsc::Receiver<Option<Heard>>,
    rate: Option<u32>,
    says: &'static str,
    /// Blocks until "too slow" is forgotten.
    slow: u32,
}

impl Reader {
    fn new(kind: Kind, mirror: bool) -> Self {
        // About a second.
        let (blocks, from) = mpsc::sync_channel::<Block>(128);
        let (tx, news) = mpsc::channel();
        std::thread::spawn(move || {
            let mut s: Option<Box<dyn Skimmer>> = None;
            // Ends with the reader.
            for b in from {
                let k = match &mut s {
                    Some(k) if k.rate() == b.rate => k,
                    _ => s.insert(kind.skimmer(b.rate, mirror)),
                };
                if k.push(b.samples, b.center) {
                    let heard = k.listens().then(|| Heard {
                        stations: k.stations(),
                        signals: k.signals(),
                    });
                    if tx.send(heard).is_err() {
                        return;
                    }
                }
            }
        });
        Reader {
            kind,
            blocks,
            news,
            rate: None,
            says: "",
            slow: 0,
        }
    }
}

impl IqUse<Arc<Heard>> for Reader {
    fn rate(&self) -> Option<u32> {
        self.rate
    }

    fn push(&mut self, f: &IqFrame, center: f64) -> Option<Arc<Heard>> {
        self.rate = Some(f.rate);
        let b = Block {
            rate: f.rate,
            center,
            samples: f.samples().collect(),
        };
        self.slow = match self.blocks.try_send(b) {
            Ok(()) => self.slow.saturating_sub(1),
            Err(_) => 1000,
        };
        let new = self.news.try_iter().last()?;
        self.says = match &new {
            None => self.kind.no_band(),
            Some(_) if self.slow > 0 => SLOW,
            Some(_) => "",
        };
        Some(Arc::new(new.unwrap_or(Heard {
            stations: Vec::new(),
            signals: 0,
        })))
    }

    fn says(&self) -> &'static str {
        self.says
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second of noise.
    fn listen(kind: Kind, center: f64) -> (usize, &'static str) {
        let mut r = Reader::new(kind, false);
        let mut f = Vec::new();
        for w in [0u32, 48_000, 3, 0, 0, 2 * 1024, 0, 2] {
            f.extend(w.to_le_bytes());
        }
        f.resize(64, 0);
        f.extend((0..2048u32).flat_map(|i| {
            let x = (i.wrapping_mul(2_654_435_761) >> 16) as f32 / 65_536.0 - 0.5;
            (x * 0.001).to_le_bytes()
        }));
        for _ in 0..500 {
            let f = IqFrame::parse(&f).unwrap();
            if let Some(h) = r.push(&f, center) {
                return (h.stations.len(), r.says());
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("nothing came");
    }

    #[test]
    fn says_when_there_is_no_band() {
        for (kind, there, not) in [
            (Kind::Cw, 7_005_000.0, 7_150_000.0),
            (Kind::Rtty, 7_080_000.0, 7_190_000.0),
        ] {
            assert_eq!(listen(kind, there), (0, ""));
            assert_eq!(listen(kind, not), (0, kind.no_band()));
        }
    }
}
