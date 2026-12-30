// SPDX-License-Identifier: GPL-3.0-or-later
//! Reads the CW or RTTY stations in a radio's signal stream while a page shows
//! them, or in its receive sound (USB): then it is what the receive filter lets
//! through.

use crate::api::ApiRequest;
use crate::audio_stream::{self, Packet, Source};
use crate::live_stream::{self, Feed, Watching};
use crate::runtime::Event;
use crate::spectrum_stream::{self, iq, IqUse, Tuned};
use serde::Serialize;
use shackhub_core::cw_skimmer::CwSkimmer;
use shackhub_core::piece::{self, Cutter};
use shackhub_core::rtty;
use shackhub_core::rtty_skimmer::RttySkimmer;
use shackhub_core::skimmer::{Place, Reading, Skimmer, Station};
use shackhub_core::spectrum::Complex32;
use shackhub_core::state::Value;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Cw,
    /// Only the station that the radio is tuned to, from the signal stream.
    /// Not while the radio transmits.
    CwAlong,
    /// Whether to look for unusual speeds and shifts too.
    Rtty {
        others: bool,
    },
}

/// The address, the receiver, what to read, and whether left and right are swapped.
type Wanted = (spectrum_stream::Source, u32, Kind, bool);
pub type Streams = live_stream::Streams<Wanted, Arc<Heard>>;

/// Sent about once a second.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Heard {
    pub stations: Vec<Station>,
    /// Signals that are read now but without a callsign, only for RTTY.
    pub unnamed: Vec<Station>,
    /// From where to where it looks for signals, in Hz.
    pub parts: Vec<(f64, f64)>,
    /// How many signals are read now, also those without a callsign yet.
    pub signals: usize,
    /// What the tuned station sends; RTTY only from receive sound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading: Option<Reading>,
}

const SLOW: &str = "This computer is too slow to read all stations";

impl Kind {
    fn skimmer(self, rate: u32, mirror: bool) -> Box<dyn Skimmer> {
        match self {
            Self::Cw => Box::new(CwSkimmer::new(rate, mirror)),
            Self::CwAlong => Box::new(CwSkimmer::along(rate, mirror)),
            Self::Rtty { others } => Box::new(RttySkimmer::new(rate, mirror, others)),
        }
    }

    /// Where the bands have this mode, in kHz.
    fn parts(self) -> &'static [(f64, f64)] {
        match self {
            Self::Cw => shackhub_core::cw_skimmer::PARTS,
            Self::CwAlong => &[],
            Self::Rtty { .. } => shackhub_core::rtty_skimmer::PARTS,
        }
    }

    fn sound(self, rate: u32) -> Box<dyn Skimmer> {
        match self {
            Self::Cw | Self::CwAlong => Box::new(CwSkimmer::sound(rate)),
            Self::Rtty { others } => Box::new(RttySkimmer::sound(rate, others)),
        }
    }

    fn no_band(self) -> &'static str {
        match self {
            Self::Cw => "There is no CW band where the radio is tuned",
            Self::CwAlong => NO_DIAL,
            Self::Rtty { .. } => "There is no RTTY band where the radio is tuned",
        }
    }
}

pub fn watch(
    streams: &Streams,
    source: &spectrum_stream::Source,
    receiver: u32,
    kind: Kind,
    mirror: bool,
    tuned: Tuned,
) -> Watching<Arc<Heard>> {
    streams.watch((source.clone(), receiver, kind, mirror), 2, |feed| {
        tokio::spawn(iq(feed, source.clone(), tuned, move || {
            Reader::new(kind, mirror)
        }));
    })
}

/// What the tuned station sends, from the signal stream: there the AGC and
/// the noise reduction of the radio do no harm.
pub fn watch_along(
    streams: &Streams,
    source: &spectrum_stream::Source,
    radio: &str,
    receiver: u32,
    mirror: bool,
    tuned: Tuned,
    events: UnboundedSender<Event>,
) -> Watching<Arc<Heard>> {
    let source = source.clone();
    let kind = Kind::CwAlong;
    let wanted = (source.clone(), receiver, kind, mirror);
    let receiver = format!("radio.{radio}.rx{}", receiver + 1);
    let radio = format!("radio.{radio}");
    streams.watch(wanted, 2, |feed| {
        let now = Arc::new(Mutex::new(Err(NO_DIAL)));
        let reads = now.clone();
        // Ends with the reading.
        let look = async move {
            let mut look = tokio::time::interval(Duration::from_millis(100));
            loop {
                look.tick().await;
                let (tx, rx) = oneshot::channel();
                let _ = events.send(Event::Api(ApiRequest::GetState(tx)));
                let Ok(state) = rx.await else { return };
                let place = place(Kind::Cw, &state, &radio, &receiver);
                *now.lock().unwrap() = match place {
                    // Only in CW it is known where the tuned station is.
                    Ok(Some(p)) if p.pitch.is_none() => Err(ONLY_CW),
                    p => p.map(|p| p.is_some()),
                };
            }
        };
        tokio::spawn(async move {
            let make = move || Reader {
                listens: Some(reads.clone()),
                ..Reader::new(kind, mirror)
            };
            tokio::select! {
                () = iq(feed, source, tuned, make) => {}
                () = look => {}
            }
        });
    })
}

struct Block {
    rate: u32,
    center: f64,
    dial: Option<f64>,
    samples: Vec<Complex32>,
}

/// A signal much wider than a band.
struct Wide {
    kind: Kind,
    mirror: bool,
    cutter: Option<Cutter>,
    middle: Option<f64>,
}

impl Wide {
    fn new(kind: Kind, mirror: bool) -> Self {
        Wide {
            kind,
            mirror,
            cutter: None,
            middle: None,
        }
    }

    /// The piece of it that is read.
    fn cut(&mut self, b: Block) -> Block {
        let cutter = match &mut self.cutter {
            Some(c) if c.rate() == b.rate => c,
            c => c.insert(Cutter::new(b.rate)),
        };
        let half = b.rate as f64 / 2.0;
        let all = (b.center - half, b.center + half);
        let middle = piece::middle(all, self.kind.parts(), b.dial, self.middle);
        self.middle = Some(middle);
        let up = middle - b.center;
        Block {
            rate: cutter.narrow(),
            center: middle,
            dial: b.dial,
            samples: cutter.cut(&b.samples, if self.mirror { -up } else { up }),
        }
    }
}

/// Hands the signal to a thread of its own, so that it never takes more than
/// one processor core, and nothing else has to wait for it.
struct Reader {
    kind: Kind,
    blocks: mpsc::Sender<Block>,
    /// Samples that wait to be read.
    waiting: Arc<AtomicUsize>,
    news: mpsc::Receiver<Option<Heard>>,
    rate: Option<u32>,
    says: &'static str,
    /// Blocks until "too slow" is forgotten.
    slow: u32,
    /// Whether it listens now, or why it can't.
    listens: Option<Arc<Mutex<Result<bool, &'static str>>>>,
}

impl Reader {
    fn new(kind: Kind, mirror: bool) -> Self {
        let (blocks, from) = mpsc::channel::<Block>();
        let waiting = Arc::new(AtomicUsize::new(0));
        let taken = waiting.clone();
        let (tx, news) = mpsc::channel();
        std::thread::spawn(move || {
            let mut s: Option<Box<dyn Skimmer>> = None;
            // Ends with the reader.
            let mut wide = Wide::new(kind, mirror);
            for mut b in from {
                taken.fetch_sub(b.samples.len(), Ordering::Relaxed);
                if piece::is_wide(b.rate) {
                    b = wide.cut(b);
                }
                let k = match &mut s {
                    Some(k) if k.rate() == b.rate => k,
                    _ => s.insert(kind.skimmer(b.rate, mirror)),
                };
                if let Some(hz) = b.dial {
                    k.tuned(hz);
                }
                if k.push(b.samples, b.center) {
                    let heard = k.listens().then(|| Heard {
                        stations: k.stations(),
                        unnamed: k.unnamed(),
                        parts: k.covers(),
                        signals: k.signals(),
                        reading: k.reading().cloned(),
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
            waiting,
            news,
            rate: None,
            says: "",
            slow: 0,
            listens: None,
        }
    }
}

impl IqUse<Arc<Heard>> for Reader {
    fn rate(&self) -> Option<u32> {
        self.rate
    }

    fn push(
        &mut self,
        rate: u32,
        samples: &[Complex32],
        center: f64,
        dial: Option<f64>,
    ) -> Option<Arc<Heard>> {
        self.rate = Some(rate);
        let listens = self.listens.as_ref().map(|l| *l.lock().unwrap());
        match listens {
            Some(Ok(false)) => return None,
            Some(Err(why)) => {
                // Said once.
                if self.says == why {
                    return None;
                }
                self.says = why;
                return Some(Arc::new(Heard::default()));
            }
            _ => {}
        }
        let b = Block {
            rate,
            center,
            dial,
            samples: samples.to_vec(),
        };
        // Reading comes in bursts, once a second. How long a block is depends
        // on the radio.
        self.slow = if self.waiting.load(Ordering::Relaxed) > 2 * rate as usize {
            1000
        } else {
            self.waiting.fetch_add(b.samples.len(), Ordering::Relaxed);
            let _ = self.blocks.send(b);
            self.slow.saturating_sub(1)
        };
        let new = self.news.try_iter().last()?;
        self.says = match &new {
            None => self.kind.no_band(),
            Some(_) if self.slow > 0 => SLOW,
            Some(_) => "",
        };
        Some(Arc::new(new.unwrap_or(Heard {
            stations: Vec::new(),
            unnamed: Vec::new(),
            parts: Vec::new(),
            signals: 0,
            reading: None,
        })))
    }

    fn says(&self) -> &'static str {
        self.says
    }
}

/// The stations in the sound of a radio.
pub fn watch_sound(
    streams: &Streams,
    sounds: &audio_stream::Streams,
    source: &Source,
    radio: &str,
    receiver: u32,
    kind: Kind,
    events: UnboundedSender<Event>,
) -> Watching<Arc<Heard>> {
    let name = spectrum_stream::Source::Tci((format!("sound of {radio}"), receiver));
    let wanted = (name, receiver, kind, false);
    streams.watch(wanted, 2, |feed| {
        let receiver = format!("radio.{radio}.rx{}", receiver + 1);
        let radio = format!("radio.{radio}");
        tokio::spawn(read_sound(
            feed,
            sounds.watch(source),
            radio,
            receiver,
            kind,
            events,
        ));
    })
}

/// Tone of a tuned station if the radio does not tell it.
const PITCH: f64 = 700.0;
const NO_CW: &str = "To hear CW stations, switch the radio to CW, USB or LSB";
const ONLY_CW: &str = "To read what a station sends, switch the radio to CW";
const NO_RTTY: &str = "To hear RTTY stations, switch the radio to DIGL or LSB";
const NO_DIAL: &str = "The radio has not reported its frequency yet";

/// Where the sound belongs to. None while the radio transmits.
fn place(
    kind: Kind,
    state: &BTreeMap<String, Value>,
    radio: &str,
    receiver: &str,
) -> Result<Option<Place>, &'static str> {
    let get = |k: String| state.get(&k);
    let on = |k: &str| get(format!("{radio}.tx.{k}")).map(Value::as_bool);
    // `cw` stays on a while after the text, when others answer already: only
    // for radios that do not report that they transmit.
    if on("ptt").or(on("cw")) == Some(true) || on("tune") == Some(true) {
        return Ok(None);
    }
    let dial = get(format!("{receiver}.vfo.a.freq")).and_then(Value::as_f64);
    let dial = dial.filter(|hz| *hz > 0.0).ok_or(NO_DIAL)?;
    let mode = get(format!("{receiver}.mode")).map(|m| m.to_string().to_ascii_uppercase());
    let mode = mode.unwrap_or_default();
    let number = |k: String| get(k).and_then(Value::as_f64);
    // Thetis does not tell the tone, but has it in the middle of its filter.
    let middle = || {
        let edge = |k: &str| number(format!("{receiver}.filter.{k}"));
        let hz = ((edge("low")? + edge("high")?) / 2.0).abs();
        (300.0..=1200.0).contains(&hz).then_some(hz)
    };
    let pitch = number(format!("{radio}.cw.pitch")).or_else(middle);
    let lower = match mode.as_str() {
        "CW" | "CWU" | "CW-U" | "USB" | "DIGU" | "DATA-U" | "USB-D" | "PKTUSB" => false,
        "CWL" | "CW-L" | "CWR" | "CW-R" | "LSB" | "DIGL" | "DATA-L" | "LSB-D" | "PKTLSB" => true,
        "RTTYL" if kind != Kind::Cw => true,
        "RTTYU" if kind != Kind::Cw => false,
        _ => {
            return Err(match kind {
                Kind::Cw | Kind::CwAlong => NO_CW,
                Kind::Rtty { .. } => NO_RTTY,
            })
        }
    };
    // In CW and RTTY the radio shows where the tuned station sends.
    let pitch = match &mode[..2] {
        "CW" => Some(pitch.unwrap_or(PITCH)),
        "RT" => Some(rtty::MARK),
        _ => None,
    };
    if kind != Kind::Cw && mode.starts_with("CW") {
        return Err(NO_RTTY);
    }
    Ok(Some(Place { dial, pitch, lower }))
}

async fn read_sound(
    feed: Feed<Wanted, Arc<Heard>>,
    mut sound: Watching<Packet>,
    radio: String,
    receiver: String,
    kind: Kind,
    events: UnboundedSender<Event>,
) {
    // Reading takes a few ms a second, but not in one of the threads that
    // everything else runs in.
    let (blocks, from) = mpsc::sync_channel::<(Packet, Place, rtty::Setup)>(100);
    let out = Arc::new(feed);
    let to = out.clone();
    std::thread::spawn(move || {
        let mut skimmer: Option<Box<dyn Skimmer>> = None;
        for (packet, place, setup) in from {
            let Some((head, data)) = packet.split_at_checked(4) else {
                continue;
            };
            let rate = u32::from_le_bytes(head.try_into().unwrap());
            if !(8_000..=192_000).contains(&rate) {
                continue;
            }
            let k = match &mut skimmer {
                Some(k) if k.rate() == rate => k,
                s => s.insert(kind.sound(rate)),
            };
            let samples = data.as_chunks::<2>().0.iter();
            let mut samples = samples.map(|b| i16::from_le_bytes(*b) as f32 / 32_768.0);
            k.set_up(setup);
            if k.push_sound(&mut samples, place) {
                to.send(Arc::new(Heard {
                    stations: k.stations(),
                    unnamed: k.unnamed(),
                    parts: k.covers(),
                    signals: k.signals(),
                    reading: k.reading().cloned(),
                }));
            }
        }
    });
    let mut look = tokio::time::interval(Duration::from_millis(250));
    let mut now: Result<Option<Place>, &'static str> = Err(NO_DIAL);
    let mut setup = rtty::Setup::default();
    loop {
        tokio::select! {
            packet = sound.items.recv() => match packet {
                Ok(p) => {
                    if let Ok(Some(place)) = now {
                        let _ = blocks.try_send((p, place, setup));
                    }
                }
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            },
            _ = look.tick() => {
                if out.unwatched() {
                    return;
                }
                let (tx, rx) = oneshot::channel();
                let _ = events.send(Event::Api(ApiRequest::GetState(tx)));
                let Ok(state) = rx.await else { return };
                now = place(kind, &state, &radio, &receiver);
                setup = rtty::Setup::of(|k| state.get(&format!("{radio}.rtty.{k}")));
                let why = sound.says.borrow().clone();
                match now {
                    Err(why) => out.say(why),
                    Ok(_) => out.say(why),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_the_sound_belongs_to() {
        let mut state = BTreeMap::new();
        let mut at = |k: &str, v: Value| {
            state.insert(format!("radio.x.{k}"), v);
            place(Kind::Cw, &state, "radio.x", "radio.x.rx1")
        };
        assert_eq!(at("rx1.mode", Value::Text("CWU".into())), Err(NO_DIAL));
        let cw = Place {
            dial: 7_010_000.0,
            pitch: Some(PITCH),
            lower: false,
        };
        assert_eq!(
            at("rx1.vfo.a.freq", Value::Number(7_010_000.0)),
            Ok(Some(cw))
        );
        assert!(at("rx1.filter.low", Value::Number(350.0)).is_ok());
        let thetis = Place {
            pitch: Some(600.0),
            ..cw
        };
        let high = at("rx1.filter.high", Value::Number(850.0));
        assert_eq!(high, Ok(Some(thetis)));
        let pitch = Some(650.0);
        let cw = Place { pitch, ..cw };
        assert_eq!(at("cw.pitch", Value::Number(650.0)), Ok(Some(cw)));
        let cwl = Place { lower: true, ..cw };
        assert_eq!(at("rx1.mode", Value::Text("CWL".into())), Ok(Some(cwl)));
        let usb = Place { pitch: None, ..cw };
        assert_eq!(at("rx1.mode", Value::Text("USB".into())), Ok(Some(usb)));
        assert_eq!(at("rx1.mode", Value::Text("FM".into())), Err(NO_CW));
        assert!(at("rx1.mode", Value::Text("USB".into())).is_ok());
        assert_eq!(at("tx.cw", Value::Bool(true)), Ok(None));
        assert_eq!(at("tx.ptt", Value::Bool(true)), Ok(None));
        assert_eq!(at("tx.ptt", Value::Bool(false)), Ok(Some(usb)));
        let mut rtty = |mode: &str| {
            state.insert("radio.x.rx1.mode".into(), Value::Text(mode.into()));
            place(
                Kind::Rtty { others: false },
                &state,
                "radio.x",
                "radio.x.rx1",
            )
        };
        let digl = Place { lower: true, ..usb };
        assert_eq!(rtty("DIGL"), Ok(Some(digl)));
        let pitch = Some(2125.0);
        assert_eq!(rtty("RTTYL"), Ok(Some(Place { pitch, ..digl })));
        assert_eq!(rtty("CWU"), Err(NO_RTTY));
    }

    /// A second of noise.
    fn listen(kind: Kind, rate: u32, center: f64, dial: Option<f64>) -> (usize, &'static str) {
        let mut r = Reader::new(kind, false);
        let noise = |i: u32| {
            let x = (i.wrapping_mul(2_654_435_761) >> 16) as f32 / 65_536.0 - 0.5;
            x * 0.001
        };
        let block: Vec<Complex32> = (0..1024 * rate / 48_000)
            .map(|i| Complex32::new(noise(2 * i), noise(2 * i + 1)))
            .collect();
        for _ in 0..500 {
            if let Some(h) = r.push(rate, &block, center, dial) {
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
            (Kind::Rtty { others: false }, 7_080_000.0, 7_000_000.0),
        ] {
            assert_eq!(listen(kind, 48_000, there, None), (0, ""));
            assert_eq!(listen(kind, 48_000, not, None), (0, kind.no_band()));
        }
        // Where the radio is tuned is always read, wherever that is.
        let dial = Some(7_646_000.0);
        for kind in [Kind::Cw, Kind::Rtty { others: false }] {
            assert_eq!(listen(kind, 48_000, 7_650_000.0, dial), (0, ""));
            // A stick has the band somewhere in its signal.
            assert_eq!(listen(kind, 2_400_000, 8e6, Some(7.2e6)), (0, ""));
        }
    }

    /// Reading along waits while the radio transmits, and says why it can't.
    #[test]
    fn reads_along_only_in_cw() {
        let block = [Complex32::default(); 1024];
        let now = Arc::new(Mutex::new(Ok(false)));
        let mut r = Reader {
            listens: Some(now.clone()),
            ..Reader::new(Kind::CwAlong, false)
        };
        let push = |r: &mut Reader| r.push(48_000, &block, 7e6, Some(7e6));
        assert!(push(&mut r).is_none());
        *now.lock().unwrap() = Err(ONLY_CW);
        assert!(push(&mut r).is_some_and(|h| h.reading.is_none()));
        assert_eq!(r.says(), ONLY_CW);
        assert!(push(&mut r).is_none(), "said once");
        *now.lock().unwrap() = Ok(true);
        for _ in 0..2000 {
            if push(&mut r).is_some_and(|h| h.reading.is_some()) {
                assert_eq!(r.says(), "");
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("nothing came");
    }
}
