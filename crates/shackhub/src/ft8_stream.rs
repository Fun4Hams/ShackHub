// SPDX-License-Identifier: GPL-3.0-or-later
//! Decodes FT8 and FT4 from a receiver's sound while a page shows them. It
//! only listens; `ft8_qso.rs` transmits.

use crate::audio_stream::{self, Source};
use crate::live_stream::{self, Feed, Watching};
use mfsk_core::decoder::{ApMode, QsoContext, QsoProgress, Station};
use mfsk_core::prelude::{AnyDecoder, Mode as Kind, SlotInput};
use serde::Serialize;
use shackhub_core::ft8::{Heard, Mode, Period, Slicer};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::mpsc::Sender;

/// The sound, the mode, the key of the frequency, and our callsign.
type Wanted = (String, Mode, String, String);
pub type Streams = live_stream::Streams<Wanted, Arc<Decodes>>;

/// What was heard in one period.
#[derive(Debug, Clone, Serialize)]
pub struct Decodes {
    pub mode: Mode,
    /// When the period began, Unix time in ms.
    pub start: i64,
    /// The frequency the radio was on, in Hz.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dial: Option<f64>,
    /// How long decoding took.
    pub took_ms: u64,
    pub list: Vec<Decode>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Decode {
    /// Audio frequency in Hz.
    pub hz: f32,
    /// Seconds after the usual start.
    pub dt: f32,
    pub snr: i32,
    pub text: String,
    #[serde(flatten)]
    pub heard: Heard,
}

/// How loud a receiver's sound is, over a moment.
#[derive(Default)]
pub struct Loudness {
    squares: f64,
    peak: i32,
    count: usize,
}

/// What pages get.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Level {
    /// On the scale of WSJT-X: dB over one step of 16 bit, up to 90.
    pub db: f32,
    /// Sound is cut off because it is too loud.
    pub clips: bool,
}

impl Loudness {
    /// Add a packet as `audio::Packer` makes them. Returns the level a few
    /// times a second.
    pub fn push(&mut self, packet: &[u8]) -> Option<Level> {
        let (head, data) = packet.split_at_checked(4)?;
        let rate = u32::from_le_bytes(head.try_into().unwrap());
        for b in data.as_chunks::<2>().0 {
            let s = i16::from_le_bytes(*b) as i32;
            self.squares += (s * s) as f64;
            self.peak = self.peak.max(s.abs());
            self.count += 1;
        }
        if self.count < rate as usize / 4 || self.count == 0 {
            return None;
        }
        let done = std::mem::take(self);
        let mean = done.squares / done.count as f64;
        Some(Level {
            db: ((10.0 * mean.max(1.0).log10() * 10.0).round() / 10.0) as f32,
            clips: done.peak >= 32_400,
        })
    }
}

/// The frequency a receiver is on, and whether it stayed there.
pub struct Dial {
    key: String,
    hz: Option<f64>,
    changes: broadcast::Receiver<(String, f64)>,
}

impl Dial {
    pub fn new(key: String, hz: Option<f64>, changes: broadcast::Receiver<(String, f64)>) -> Self {
        Dial { key, hz, changes }
    }

    /// Whether the radio was tuned since the last call.
    fn moved(&mut self) -> bool {
        let before = self.hz;
        loop {
            match self.changes.try_recv() {
                Ok((key, hz)) if key == self.key => self.hz = Some(hz),
                Ok(_) | Err(TryRecvError::Lagged(_)) => {}
                Err(_) => return before.is_some() && self.hz != before,
            }
        }
    }
}

/// Whose messages are looked for closely.
pub struct Us {
    /// Our callsign, or nothing.
    pub mine: String,
    /// The station that is worked now, if any.
    pub partner: Box<dyn Fn() -> Option<String> + Send + Sync>,
}

/// Periods a page may be late.
const BACKLOG: usize = 8;

/// `also` gets each period once, however many pages watch.
pub fn watch(
    streams: &Streams,
    sounds: &audio_stream::Streams,
    source: &Source,
    mode: Mode,
    us: Us,
    dial: Dial,
    also: impl Fn(Arc<Decodes>) + Send + Sync + 'static,
) -> Watching<Arc<Decodes>> {
    let sound = match source {
        Source::Tci((url, receiver)) => format!("{url} {receiver}"),
        Source::Device(name) => name.clone(),
        Source::Stick(name, _) => format!("stick {name}"),
    };
    streams.watch(
        (sound, mode, dial.key.clone(), us.mine.clone()),
        BACKLOG,
        |feed| {
            tokio::spawn(run(
                feed,
                sounds.watch(source),
                mode,
                us,
                dial,
                unix_ms,
                also,
            ));
        },
    )
}

pub fn unix_ms() -> f64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

async fn run(
    feed: Feed<Wanted, Arc<Decodes>>,
    mut sound: Watching<audio_stream::Packet>,
    mode: Mode,
    us: Us,
    mut dial: Dial,
    clock: impl Fn() -> f64,
    also: impl Fn(Arc<Decodes>),
) {
    // Knows the callsigns heard so far, so it is kept for the next period.
    let mut decoder = Decoder::new(mode);
    // Compound calls are sent as a hash: it has to know its own.
    decoder.inner.learn_callsign(&us.mine);
    decoder.expect(&us.mine);
    // Most of the work is done before the period is over, so that an answer
    // can go out at the beginning of the next one.
    let mut slicer = Slicer::new(mode).early(decoder.inner.prefix_points());
    let mut decoder = Some(decoder);
    // One that is over, while the decoder still has the beginning of it.
    let mut waiting: Option<(Period, Option<f64>)> = None;
    // Whether what it decodes now is a whole period.
    let mut whole = false;
    let (done_tx, mut done) = tokio::sync::mpsc::channel(1);
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(500));
    let mut moved = false;
    let mut period = i64::MIN;
    loop {
        tokio::select! {
            packet = sound.items.recv() => {
                let packet = match packet {
                    Ok(p) => p,
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return,
                };
                let now = clock();
                // Two frequencies in one period: nobody could say where a
                // station is.
                let current = (now / mode.period_ms() as f64).floor() as i64;
                moved = dial.moved() || (moved && current == period);
                period = current;
                let Some(p) = slicer.push(&packet, now) else { continue };
                if moved {
                    continue;
                }
                let Some(mut d) = decoder.take() else {
                    if p.whole && !whole && waiting.is_none() {
                        waiting = Some((p, dial.hz));
                    } else if p.whole {
                        // Too slow a computer leaves periods out.
                        feed.say(SLOW);
                    }
                    continue;
                };
                whole = p.whole;
                d.works((us.partner)());
                d.start(p, dial.hz, done_tx.clone());
            }
            Some((mut d, out)) = done.recv() => {
                match waiting.take() {
                    Some((p, hz)) => {
                        whole = true;
                        d.works((us.partner)());
                        d.start(p, hz, done_tx.clone());
                    }
                    None => decoder = Some(d),
                }
                let Some(out) = out else { continue };
                feed.say("");
                let out = Arc::new(out);
                also(out.clone());
                feed.send(out);
            }
            Ok(()) = sound.says.changed() => {
                let s = sound.says.borrow_and_update().clone();
                feed.say(s);
            }
            _ = tick.tick() => {
                if feed.unwatched() {
                    return;
                }
            }
        }
    }
}

/// FT8 stations are looked for from here up: some send below the usual 200 Hz.
/// The search for FT4 begins there anyway.
const LOWEST_HZ: f32 = 100.0;

const SLOW: &str = "This computer is too slow to decode every period";

struct Decoder {
    mode: Mode,
    inner: AnyDecoder,
    /// Where each station was heard, in Hz.
    places: HashMap<String, f32>,
}

impl Decoder {
    fn new(mode: Mode) -> Self {
        let kind = match mode {
            Mode::Ft8 => Kind::Ft8,
            Mode::Ft4 => Kind::Ft4,
        };
        let mut inner = AnyDecoder::with_defaults(kind);
        if mode == Mode::Ft8 {
            inner.params_mut().band_hz.0 = LOWEST_HZ;
        }
        Decoder {
            mode,
            inner,
            places: HashMap::new(),
        }
    }

    /// Look for messages to this callsign as well that are too weak to be
    /// read without knowing whom they are for ("AP" in WSJT-X).
    fn expect(&mut self, mine: &str) {
        if !mine.is_empty() {
            let p = self.inner.params_mut();
            p.station = Station::new(mine, "");
            p.ap = ApMode::Full;
        }
    }

    /// Look closely where the station is that is worked now.
    fn works(&mut self, call: Option<String>) {
        let known = call.and_then(|c| Some((self.places.get(&c).copied()?, c)));
        let p = self.inner.params_mut();
        p.rx_freq_hz = known.as_ref().map(|(hz, _)| *hz);
        // Without its grid square it is left out to try whole messages one
        // by one: that finds a wrong report now and then.
        p.qso = known.map_or(QsoContext::default(), |(_, c)| {
            QsoContext::new(&c, "", QsoProgress::RogerReport)
        });
    }

    /// Decode on a thread of its own, and hand itself back.
    fn start(mut self, p: Period, dial: Option<f64>, done: Sender<(Self, Option<Decodes>)>) {
        tokio::task::spawn_blocking(move || {
            let out = self.decode(&p, dial);
            let _ = done.blocking_send((self, out));
        });
    }

    /// Nothing for a period that is not over: it only remembers what it found.
    fn decode(&mut self, p: &Period, dial: Option<f64>) -> Option<Decodes> {
        let began = Instant::now();
        let slot = SlotInput::i16(&p.samples).period(p.index);
        let mut list: Vec<Decode> = Vec::new();
        let found = self.inner.decode_prefix(&slot);
        if !p.whole {
            return None;
        }
        for row in &found.rows {
            let d = &row.decoded;
            // The same signal can be found twice.
            if list.iter().any(|o| o.text == d.text) {
                continue;
            }
            list.push(Decode {
                hz: d.freq_hz,
                dt: d.dt_sec,
                snr: d.snr_db.round() as i32,
                heard: Heard::parse(&d.text),
                text: d.text.clone(),
            });
        }
        list.sort_by(|a, b| a.hz.total_cmp(&b.hz));
        for d in &list {
            if let Some(call) = &d.heard.call {
                self.places.insert(call.clone(), d.hz);
            }
        }
        Some(Decodes {
            mode: self.mode,
            start: p.start,
            dial,
            took_ms: began.elapsed().as_millis() as u64,
            list,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mfsk_core::prelude::{encode, TxAudio};
    use std::sync::Mutex;

    #[test]
    fn loudness_as_in_wsjtx() {
        let packet = |s: i16| {
            let mut p = 24_000u32.to_le_bytes().to_vec();
            (0..600).for_each(|i| p.extend((if i % 2 == 0 { s } else { -s }).to_le_bytes()));
            p
        };
        let level = |s: i16| {
            let mut l = Loudness::default();
            let all: Vec<Level> = (0..10).filter_map(|_| l.push(&packet(s))).collect();
            assert_eq!(all.len(), 1);
            all[0]
        };
        let (quiet, loud) = (level(32), level(32_767));
        assert_eq!((quiet.db, quiet.clips), (30.1, false));
        assert_eq!((loud.db, loud.clips), (90.3, true));
        assert_eq!(level(0).db, 0.0);
    }
    use std::time::Duration;
    use tokio::time::timeout;

    /// Noise with some stations in it, for a whole period at 12 kHz: message,
    /// audio frequency and strength in dB.
    fn band(mode: Mode, stations: &[(&str, f32, f32)]) -> Vec<i16> {
        let (kind, len) = match mode {
            Mode::Ft8 => (Kind::Ft8, 180_000),
            Mode::Ft4 => (Kind::Ft4, 90_000),
        };
        let mut seed = 1u64;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f32 / (1u64 << 53) as f32
        };
        let mut all: Vec<f32> = (0..len)
            .map(|_| {
                let (u, v) = (random().max(1e-9), random());
                500.0 * (-2.0 * u.ln()).sqrt() * (std::f32::consts::TAU * v).cos()
            })
            .collect();
        for (text, hz, snr) in stations {
            // Noise power in 2500 of 6000 Hz.
            let power = 500f32.powi(2) * 2500.0 / 6000.0 * 10f32.powf(snr / 10.0);
            let tx = encode(kind, text).unwrap();
            let s = tx.synthesize_i16(&TxAudio::new(12_000, *hz), 20_000);
            let at = tx.tx_buffer_start(12_000);
            for (to, s) in all[at..].iter_mut().zip(&s) {
                *to += *s as f32 / 20_000.0 * (2.0 * power).sqrt();
            }
        }
        all.iter().map(|v| *v as i16).collect()
    }

    fn texts(d: &Decodes) -> Vec<&str> {
        d.list.iter().map(|x| x.text.as_str()).collect()
    }

    #[test]
    fn stations_are_found_in_noise() {
        for mode in [Mode::Ft8, Mode::Ft4] {
            let samples = band(
                mode,
                &[
                    ("CQ DL1ABC JN58", 700.0, -5.0),
                    ("K1ABC DL2XYZ -12", 1500.0, -10.0),
                    ("CQ DX JA1XYZ PM95", 2300.0, 3.0),
                ],
            );
            let p = Period {
                index: 7,
                start: 7 * mode.period_ms(),
                samples,
                whole: true,
            };
            let mut decoder = Decoder::new(mode);
            let d = decoder.decode(&p, Some(14_074_000.0)).unwrap();
            assert_eq!(
                texts(&d),
                ["CQ DL1ABC JN58", "K1ABC DL2XYZ -12", "CQ DX JA1XYZ PM95"],
                "{mode:?}"
            );
            let first = &d.list[0];
            assert!((first.hz - 700.0).abs() < 5.0, "{first:?}");
            assert!(first.dt.abs() < 0.2, "{first:?}");
            assert!((first.snr + 5).abs() <= 3, "{first:?}");
            assert_eq!(first.heard.call.as_deref(), Some("DL1ABC"));
            assert_eq!(first.heard.grid.as_deref(), Some("JN58"));
        }
    }

    #[test]
    fn noise_is_no_station() {
        let p = Period {
            index: 1,
            start: 15_000,
            samples: band(Mode::Ft8, &[]),
            whole: true,
        };
        let d = Decoder::new(Mode::Ft8).decode(&p, None).unwrap();
        assert!(d.list.is_empty());
    }

    #[test]
    fn weak_answers_to_us_are_found() {
        let count = |mine: &str| {
            let calls: Vec<(String, f32, f32)> = (0..12)
                .map(|i| {
                    let c = (b'A' + i) as char;
                    let text = format!("DL1XYZ K{}{c}BC -12", i % 10);
                    (text, 400.0 + 180.0 * i as f32, -21.5)
                })
                .collect();
            let calls: Vec<_> = calls.iter().map(|(t, h, s)| (t.as_str(), *h, *s)).collect();
            let p = Period {
                index: 1,
                start: 15_000,
                samples: band(Mode::Ft8, &calls),
                whole: true,
            };
            let mut d = Decoder::new(Mode::Ft8);
            d.expect(mine);
            let d = d.decode(&p, None).unwrap();
            assert!(texts(&d).iter().all(|t| calls.iter().any(|c| c.0 == *t)));
            d.list.len()
        };
        let (without, with) = (count(""), count("DL1XYZ"));
        assert!(with >= without + 2, "{without} {with}");
    }

    #[test]
    fn weak_answers_in_a_qso_are_found() {
        let count = |partner: Option<&str>| {
            let mut d = Decoder::new(Mode::Ft8);
            d.expect("DL1XYZ");
            let strong = ("CQ K1ABC FN42", 1500.0, 0.0);
            let weak = ("DL1XYZ K1ABC RR73", 1500.0, -22.5);
            let mut found = 0;
            for i in 0..8 {
                let one = if i == 0 {
                    strong
                } else {
                    (weak.0, 1500.0 + i as f32 * 1.7, weak.2)
                };
                let p = Period {
                    index: i,
                    start: i * 15_000,
                    samples: band(Mode::Ft8, &[one]),
                    whole: true,
                };
                d.works(partner.map(String::from));
                let out = d.decode(&p, None).unwrap();
                assert!(texts(&out).iter().all(|t| *t == one.0), "{:?}", texts(&out));
                found += (i > 0) as usize * out.list.len();
            }
            found
        };
        let (without, with) = (count(None), count(Some("K1ABC")));
        assert!(with > without + 2, "{without} {with}");
    }

    #[test]
    fn the_lowest_stations_are_found() {
        let p = Period {
            index: 1,
            start: 0,
            samples: band(Mode::Ft8, &[("CQ DL1ABC JN58", 112.0, -5.0)]),
            whole: true,
        };
        let got = Decoder::new(Mode::Ft8).decode(&p, None).unwrap();
        assert_eq!(texts(&got), ["CQ DL1ABC JN58"]);
    }

    #[test]
    fn beginning_early_finds_the_same() {
        let calls: Vec<(String, f32, f32)> = (0..24)
            .map(|i| {
                let c = (b'A' + i) as char;
                let text = format!("CQ DL{}{c}X JN58", i % 10);
                (text, 300.0 + 100.0 * i as f32, i as f32 - 20.0)
            })
            .collect();
        let calls: Vec<_> = calls.iter().map(|(t, h, s)| (t.as_str(), *h, *s)).collect();
        let samples = band(Mode::Ft8, &calls);
        let part = |index, n: usize, whole| Period {
            index,
            start: index * 15_000,
            samples: samples[..n].to_vec(),
            whole,
        };
        let mut d = Decoder::new(Mode::Ft8);
        let once = d.decode(&part(1, samples.len(), true), None).unwrap();
        assert!(once.list.len() > 12, "{}", once.list.len());
        for n in d.inner.prefix_points() {
            assert!(d.decode(&part(2, *n, false), None).is_none());
        }
        let steps = d.decode(&part(2, samples.len(), true), None).unwrap();
        assert_eq!(texts(&steps), texts(&once));
    }

    /// From packets of sound to the messages, with a clock of its own.
    #[tokio::test]
    async fn decodes_while_someone_watches_and_not_while_tuning() {
        let (packets, items) = broadcast::channel(8);
        let (_says_tx, says) = tokio::sync::watch::channel("".into());
        let (tune, changes) = broadcast::channel(8);
        let time = Arc::new(Mutex::new(1_800_000_000_000.0));
        let clock = {
            let time = time.clone();
            move || *time.lock().unwrap()
        };
        let streams = Streams::default();
        let key = "radio.sdr.rx1.vfo.a.freq".to_string();
        let mut w = streams.watch(
            ("x".into(), Mode::Ft4, key.clone(), "".into()),
            BACKLOG,
            |feed| {
                let dial = Dial::new(key.clone(), Some(14_080_000.0), changes);
                let sound = Watching { items, says };
                let us = Us {
                    mine: "".into(),
                    partner: Box::new(|| None),
                };
                tokio::spawn(run(feed, sound, Mode::Ft4, us, dial, clock, |_| {}));
            },
        );
        let sound = band(Mode::Ft4, &[("CQ DL1ABC JN58", 900.0, 0.0)]);
        for period in 0..3 {
            for (i, c) in sound.chunks(300).enumerate() {
                if (period, i) == (1, 100) {
                    tune.send((key.clone(), 7_047_500.0)).unwrap();
                }
                let mut p = 12_000u32.to_le_bytes().to_vec();
                p.extend(c.iter().flat_map(|s| s.to_le_bytes()));
                *time.lock().unwrap() += 25.0;
                packets.send(Arc::new(p)).unwrap();
                while !packets.is_empty() {
                    tokio::task::yield_now().await;
                }
            }
            if period != 1 {
                let d = timeout(Duration::from_secs(20), w.items.recv()).await;
                let d = d.unwrap().unwrap();
                assert_eq!(texts(&d), ["CQ DL1ABC JN58"]);
                assert_eq!(d.start, 1_800_000_000_000 + 7_500 * period);
                let dial = if period == 0 {
                    14_080_000.0
                } else {
                    7_047_500.0
                };
                assert_eq!(d.dial, Some(dial));
                assert!(d.list[0].dt.abs() < 0.2);
            }
        }
        assert!(w.items.is_empty());
        drop(w);
        timeout(Duration::from_secs(3), async {
            while !streams.is_empty() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
    }
}
