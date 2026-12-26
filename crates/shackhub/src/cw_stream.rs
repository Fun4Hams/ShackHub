// SPDX-License-Identifier: GPL-3.0-or-later
//! Reads the CW stations in a radio's signal stream while a page shows them.

use crate::live_stream::{self, Watching};
use crate::spectrum_stream::{iq, IqUse, Tuned};
use serde::Serialize;
use shackhub_core::cw_skimmer::{Skimmer, Station};
use shackhub_core::spectrum::{Complex32, IqFrame};
use std::sync::{mpsc, Arc};

/// The address, the receiver, and whether left and right are swapped.
type Wanted = (String, u32, bool);
pub type Streams = live_stream::Streams<Wanted, Arc<Heard>>;

/// Sent about once a second.
#[derive(Debug, Clone, Serialize)]
pub struct Heard {
    pub stations: Vec<Station>,
    /// How many signals are read now, also those without a callsign yet.
    pub signals: usize,
}

const NO_CW: &str = "There is no CW band where the radio is tuned";
const SLOW: &str = "This computer is too slow to read all stations";

pub fn watch(
    streams: &Streams,
    url: &str,
    receiver: u32,
    mirror: bool,
    tuned: Tuned,
) -> Watching<Arc<Heard>> {
    let source = (url.to_string(), receiver);
    streams.watch((url.to_string(), receiver, mirror), 2, |feed| {
        tokio::spawn(iq(feed, source, tuned, move || Reader::new(mirror)));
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
    blocks: mpsc::SyncSender<Block>,
    news: mpsc::Receiver<Option<Heard>>,
    rate: Option<u32>,
    says: &'static str,
    /// Blocks until "too slow" is forgotten.
    slow: u32,
}

impl Reader {
    fn new(mirror: bool) -> Self {
        // About a second.
        let (blocks, from) = mpsc::sync_channel::<Block>(128);
        let (tx, news) = mpsc::channel();
        std::thread::spawn(move || {
            let mut s: Option<Skimmer> = None;
            // Ends with the reader.
            for b in from {
                let k = match &mut s {
                    Some(k) if k.rate() == b.rate => k,
                    _ => s.insert(Skimmer::new(b.rate, mirror)),
                };
                if k.push(b.samples.into_iter(), b.center) {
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
            None => NO_CW,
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
    fn listen(center: f64) -> (usize, &'static str) {
        let mut r = Reader::new(false);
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
    fn says_when_there_is_no_cw_band() {
        assert_eq!(listen(7_020_000.0), (0, ""));
        assert_eq!(listen(7_150_000.0), (0, NO_CW));
    }
}
