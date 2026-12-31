// SPDX-License-Identifier: GPL-3.0-or-later
//! The microphone of a web page as a radio's transmit audio: over TCI, or
//! through a sound device on this computer (the USB port of a transceiver).
//!
//! A microphone that is on does nothing by itself. It goes on air only while
//! its own page or a controller in the shack holds PTT. Other programs that
//! key the radio (CAT proxy, MQTT, the API) keep the audio they bring. When
//! the page or its sound goes away on air, PTT is released.

use crate::opus::Reader;
use shackhub_core::audio::{TxBuffer, TxRequest};
use shackhub_core::config::{Endpoint, Profile};
use shackhub_core::engine::{Effect, Engine};
use shackhub_core::receiver_antenna::WAIT_MS;
use shackhub_core::state::{StateStore, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

/// A page sends sound or a sign of life several times a second. Without any
/// for this long, its microphone is off.
const SILENCE_MS: f64 = 1500.0;
/// How long a radio may still report "not transmitting" after PTT.
const KEYED_GRACE_MS: f64 = 1500.0;

/// So long after PTT the radio must have asked for sound.
const NOT_TAKEN_MS: f64 = 1000.0;
const NOT_TAKEN: &str = "The radio transmits, but takes no sound from ShackHub. Does its software support transmit audio over TCI, and does no other program use it?";

/// Why prepared sound ended when somebody released PTT.
pub const PTT_RELEASED: &str = "PTT was released";

/// Who pressed PTT.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum By {
    /// A page, by its connection.
    Page(u64),
    /// A MIDI controller, Stream Deck and the like.
    Controller,
    /// Anything else, for example another program.
    Other,
}

/// Where a radio takes its transmit audio.
#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    Tci,
    /// The name or ID of a sound device.
    Device(String),
}

impl Route {
    pub fn of(profile: &Profile, radio: &str) -> Result<Route, String> {
        let e = profile.endpoints.get(radio);
        match e.filter(|_| profile.is_enabled(radio)) {
            None => Err(format!(
                "There is no radio “{radio}”, or it is switched off"
            )),
            Some(Endpoint::Tci { .. }) => Ok(Route::Tci),
            Some(
                Endpoint::Rigctld {
                    audio_out: Some(d), ..
                }
                | Endpoint::Kenwood {
                    audio_out: Some(d), ..
                }
                | Endpoint::Icom {
                    audio_out: Some(d), ..
                },
            ) => Ok(Route::Device(d.clone())),
            Some(_) => Err(format!(
                "“{radio}” has no sound device for transmit audio yet. Choose one under Devices, with Edit"
            )),
        }
    }
}

/// The sound between a page and a radio.
#[derive(Clone, Default)]
pub struct Line(Arc<Mutex<LineState>>);

#[derive(Default)]
struct LineState {
    live: bool,
    closed: bool,
    sound: TxBuffer,
    reader: Reader,
    /// Whether the radio took anything since PTT.
    taken: bool,
    /// Sound that is known in advance, until the radio asks for it.
    ready: Option<Ready>,
    /// Only for prepared sound.
    gain: Option<Arc<Gain>>,
    /// Follows the gain without clicks.
    now: f32,
}

/// How loud prepared sound is. It can be changed while it is on air.
#[derive(Debug)]
pub struct Gain(AtomicU32);

impl Default for Gain {
    fn default() -> Self {
        Gain(AtomicU32::new(1f32.to_bits()))
    }
}

impl Gain {
    pub fn set_db(&self, db: f32) {
        let v = 10f32.powf(db / 20.0);
        self.0.store(v.to_bits(), Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn db(&self) -> f32 {
        20.0 * self.get().log10()
    }

    fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
}

/// Prepared sound, at `READY_RATE`, and when its first sample is due. If no
/// time is given, that is when the radio asks for it.
struct Ready {
    samples: Vec<f32>,
    due: Option<Instant>,
}

/// Sample rate of prepared sound: what radios over TCI ask for.
pub const READY_RATE: u32 = 48_000;

impl LineState {
    /// The next sample; silence unless on air.
    fn next(&mut self, rate: u32) -> f32 {
        if !self.live {
            return 0.0;
        }
        let s = self.sound.next(rate);
        let Some(gain) = &self.gain else { return s };
        // Within a few hundredths of a second.
        self.now += (gain.get() - self.now) * 100.0 / rate.max(100) as f32;
        s * self.now
    }

    /// Before the radio takes sound.
    fn take(&mut self) {
        self.taken = true;
        let Some(r) = self.ready.take() else { return };
        self.now = self.gain.as_ref().map_or(1.0, |g| g.get());
        // By the clock, no matter how long the radio took to ask: too early
        // gives silence, too late leaves out the beginning.
        let at = |d: std::time::Duration| (d.as_secs_f64() * READY_RATE as f64) as usize;
        let now = Instant::now();
        let due = r.due.unwrap_or(now);
        let wait = at(due.saturating_duration_since(now));
        let gone = at(now.saturating_duration_since(due)).min(r.samples.len());
        let mut sound: VecDeque<f32> = std::iter::repeat_n(0.0, wait).collect();
        let fade = READY_RATE as usize / 200;
        sound.extend(r.samples[gone..].iter().enumerate().map(|(i, s)| {
            if gone > 0 && i < fade {
                s * i as f32 / fade as f32
            } else {
                *s
            }
        }));
        self.sound = TxBuffer::whole(READY_RATE, sound);
    }
}

impl std::fmt::Debug for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Line")
    }
}

impl Line {
    /// For sound that is known in advance, on air at once.
    pub fn ready(samples: Vec<f32>, due: Option<Instant>, gain: Arc<Gain>) -> Self {
        Line(Arc::new(Mutex::new(LineState {
            live: true,
            ready: Some(Ready { samples, due }),
            gain: Some(gain),
            ..Default::default()
        })))
    }

    /// The next sample; silence unless on air.
    pub fn fill(&self, rate: u32, count: usize, mut put: impl FnMut(f32)) {
        let mut l = self.0.lock().unwrap();
        l.take();
        for _ in 0..count {
            put(l.next(rate));
        }
    }

    /// The frame for a TCI radio's request.
    pub fn answer(&self, r: &TxRequest) -> Vec<u8> {
        let mut l = self.0.lock().unwrap();
        l.take();
        r.answer(|| l.next(r.rate))
    }

    /// Whether the radio took all of the prepared sound.
    fn played(&self) -> bool {
        let l = self.0.lock().unwrap();
        l.taken && l.ready.is_none() && l.sound.is_over()
    }

    pub fn closed(&self) -> bool {
        self.0.lock().unwrap().closed
    }

    fn live(&self, on: bool) {
        let mut l = self.0.lock().unwrap();
        l.live = on;
        l.taken = false;
        // Nothing said before may go on air.
        l.ready = None;
        l.sound = TxBuffer::default();
        l.reader = Reader::default();
    }

    fn close(&self) {
        self.live(false);
        self.0.lock().unwrap().closed = true;
    }
}

struct Mic {
    client: u64,
    reply: UnboundedSender<String>,
    route: Route,
    line: Line,
    heard: f64,
    /// On air since.
    live: Option<f64>,
    /// Whether the radio transmits, no matter why.
    tx: bool,
    /// Told that the radio takes no sound.
    warned: bool,
}

impl Mic {
    fn tell(&self, radio: &str, on: bool, why: &str) {
        let live = on && self.live.is_some();
        let _ = self.reply.send(status(radio, on, live, why));
    }
}

/// What a page gets to know about its microphone.
fn status(radio: &str, on: bool, live: bool, why: &str) -> String {
    serde_json::json!({ "t": "mic", "radio": radio, "on": on, "live": live, "message": why })
        .to_string()
}

/// The microphones that are on, by radio.
#[derive(Default)]
pub struct Mics(BTreeMap<String, Mic>);

/// Transmit keys to switch off.
pub type Release = Vec<String>;

fn ptt(radio: &str) -> String {
    format!("radio.{radio}.tx.ptt")
}

impl Mics {
    /// Switch a page's microphone on for a radio. The line is where its
    /// sound comes out. Switch it off for another radio before.
    pub fn on(
        &mut self,
        radio: &str,
        client: u64,
        route: Result<Route, String>,
        state: &StateStore,
        reply: UnboundedSender<String>,
        now: f64,
    ) -> Option<(Route, Line)> {
        let route = match route {
            Ok(_) if self.0.contains_key(radio) => {
                Err("Another page's microphone is on for this radio".into())
            }
            r => r,
        };
        let route = match route {
            Ok(r) => r,
            Err(why) => {
                let _ = reply.send(status(radio, false, false, &why));
                return None;
            }
        };
        let m = Mic {
            client,
            reply,
            route: route.clone(),
            line: Line::default(),
            heard: now,
            live: None,
            tx: state.get(&ptt(radio)).is_some_and(|v| v.as_bool()),
            warned: false,
        };
        m.tell(radio, true, "");
        let line = m.line.clone();
        self.0.insert(radio.to_string(), m);
        Some((route, line))
    }

    fn end(&mut self, why: &str, which: impl Fn(&str, &Mic) -> bool) -> Release {
        let mut release = Vec::new();
        self.0.retain(|radio, m| {
            if !which(radio, m) {
                return true;
            }
            m.line.close();
            m.tell(radio, false, why);
            if m.live.is_some() {
                release.push(ptt(radio));
            }
            false
        });
        release
    }

    /// The page switched its microphone off, or is gone.
    pub fn off(&mut self, client: u64, why: &str) -> Release {
        self.end(why, |_, m| m.client == client)
    }

    /// The sound device of a line failed.
    pub fn failed(&mut self, line: &Line, why: &str) -> Release {
        self.end(why, |_, m| Arc::ptr_eq(&m.line.0, &line.0))
    }

    /// All off, for example because the connections start again.
    pub fn all_off(&mut self, why: &str) -> Release {
        self.end(why, |_, _| true)
    }

    /// Sound from a page; an empty packet is a sign of life.
    pub fn sound(&mut self, client: u64, packet: &[u8], now: f64) {
        for m in self.0.values_mut().filter(|m| m.client == client) {
            let l = &mut *m.line.0.lock().unwrap();
            // On air only sound counts: without it the radio would transmit
            // nothing.
            if m.live.is_none() || (l.live && l.reader.read(packet, &mut l.sound)) {
                m.heard = now;
            }
        }
    }

    /// Look at what is about to go to the radios. Returns the lines that go
    /// on air over TCI: the radio has to know before PTT.
    pub fn keying(&mut self, fx: &[Effect], by: By, now: f64) -> Vec<(String, Line)> {
        let mut talk = Vec::new();
        for e in fx {
            let Effect::Set {
                endpoint,
                key,
                value,
            } = e
            else {
                continue;
            };
            let Some(m) = self.0.get_mut(endpoint) else {
                continue;
            };
            if *key != ptt(endpoint) {
                continue;
            }
            let was = std::mem::replace(&mut m.tx, value.as_bool());
            if !value.as_bool() {
                if m.live.take().is_some() {
                    m.line.live(false);
                    m.tell(endpoint, true, "");
                }
                continue;
            }
            let mine = match by {
                By::Page(client) => client == m.client,
                By::Controller => true,
                By::Other => false,
            };
            // Never into a transmission that somebody else started.
            if !mine || was {
                continue;
            }
            m.live = Some(now);
            m.warned = false;
            m.heard = now;
            m.line.live(true);
            m.tell(endpoint, true, "");
            if m.route == Route::Tci {
                talk.push((endpoint.clone(), m.line.clone()));
            }
        }
        talk
    }

    /// Call regularly.
    pub fn tick(&mut self, state: &StateStore, now: f64) -> Release {
        for (radio, m) in &mut self.0 {
            let tx = state.get(&ptt(radio)).is_some_and(|v| v.as_bool());
            match m.live {
                Some(since) if !tx && now - since > KEYED_GRACE_MS => {
                    m.live = None;
                    m.line.live(false);
                    m.tx = false;
                    m.tell(radio, true, "");
                }
                Some(since) => {
                    let taken = m.line.0.lock().unwrap().taken;
                    if !taken && !m.warned && now - since > NOT_TAKEN_MS {
                        m.warned = true;
                        m.tell(radio, true, NOT_TAKEN);
                    }
                }
                None => m.tx = tx,
            }
        }
        self.end("No sound comes from the microphone any more", |_, m| {
            now - m.heard > SILENCE_MS
        })
    }
}

/// Prepared sound to transmit, such as an FT8 message.
pub struct Play {
    pub radio: String,
    pub line: Line,
    /// How long the radio transmits at most, in ms.
    pub ms: f64,
    /// End this many ms after the radio took all of the sound.
    pub tail: Option<f64>,
    /// Told when it is over, or why it ended early.
    pub done: oneshot::Sender<Result<(), String>>,
}

struct Playing {
    line: Line,
    since: f64,
    ms: f64,
    tail: Option<f64>,
    /// When the radio had taken all of it.
    played: Option<f64>,
    done: oneshot::Sender<Result<(), String>>,
}

/// The radios that transmit prepared sound.
#[derive(Default)]
pub struct Players {
    on: BTreeMap<String, Playing>,
    /// Wait until the receivers are off their antennas, since when.
    waiting: Vec<(Play, f64)>,
}

impl Players {
    /// Switches PTT on through the safety rules. The answer to a refusal
    /// goes back by itself.
    pub fn start(
        &mut self,
        p: Play,
        engine: &mut Engine,
        now: f64,
    ) -> (Vec<Effect>, Option<Route>) {
        let key = ptt(&p.radio);
        let on = |e: &Engine| e.state().get(&key).is_some_and(|v| v.as_bool());
        let route = match Route::of(engine.profile(), &p.radio) {
            _ if on(engine) => Err("The radio transmits already".into()),
            r => r,
        };
        let route = match route {
            Ok(r) => r,
            Err(why) => {
                let _ = p.done.send(Err(why));
                return (Vec::new(), None);
            }
        };
        engine.take_refusal(); // of somebody else
        let fx = engine.set_external(&key, Value::Bool(true), now);
        if engine.take_waiting(&key) {
            self.waiting.push((p, now));
            return (fx, None);
        }
        if let (false, why) = (on(engine), engine.take_refusal()) {
            let why = why.unwrap_or_else(|| "The radio may not transmit now".into());
            let _ = p.done.send(Err(why));
            return (fx, None);
        }
        self.keyed(p, now);
        (fx, Some(route))
    }

    /// Those that waited and may start now.
    pub fn ready(&mut self, engine: &Engine, now: f64) -> Vec<Play> {
        if self.waiting.is_empty() {
            return Vec::new();
        }
        let Some(receiver) = engine.receiver_in_danger(now) else {
            return self.waiting.drain(..).map(|(p, _)| p).collect();
        };
        let why = format!("The antenna switch does not take {receiver} off its antenna");
        let (late, wait) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|(_, since)| now - since >= WAIT_MS);
        self.waiting = wait;
        let late: Vec<(Play, f64)> = late;
        for (p, _) in late {
            let _ = p.done.send(Err(why.clone()));
        }
        Vec::new()
    }

    fn forget(&mut self, radio: &str, why: &str) {
        let (gone, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|(p, _)| p.radio == radio);
        self.waiting = wait;
        for (p, _) in gone {
            let _ = p.done.send(Err(why.into()));
        }
    }

    /// PTT goes on for this now.
    pub fn keyed(&mut self, p: Play, now: f64) {
        let playing = Playing {
            line: p.line,
            since: now,
            ms: p.ms,
            tail: p.tail,
            played: None,
            done: p.done,
        };
        self.on.insert(p.radio, playing);
    }

    /// The line of a radio, if it transmits prepared sound.
    pub fn line(&self, radio: &str) -> Option<Line> {
        self.on.get(radio).map(|p| p.line.clone())
    }

    fn end(&mut self, radio: &str, why: Result<(), String>) -> Release {
        let Some(p) = self.on.remove(radio) else {
            return Vec::new();
        };
        p.line.close();
        let _ = p.done.send(why);
        vec![ptt(radio)]
    }

    pub fn stop(&mut self, radio: &str, why: &str) -> Release {
        self.forget(radio, why);
        self.end(radio, Err(why.into()))
    }

    pub fn failed(&mut self, line: &Line, why: &str) -> Release {
        let radio = self
            .on
            .iter()
            .find(|(_, p)| Arc::ptr_eq(&p.line.0, &line.0));
        let radio = radio.map(|(r, _)| r.clone());
        radio.map_or(Vec::new(), |r| self.stop(&r, why))
    }

    pub fn all_off(&mut self, why: &str) -> Release {
        let waiting = self.waiting.iter().map(|(p, _)| p.radio.clone());
        let radios: Vec<String> = self.on.keys().cloned().chain(waiting).collect();
        radios.iter().flat_map(|r| self.stop(r, why)).collect()
    }

    /// Look at what goes to the radios: whoever releases PTT ends it.
    pub fn watch(&mut self, fx: &[Effect]) {
        for e in fx {
            if let Effect::Set {
                endpoint,
                key,
                value,
            } = e
            {
                if !value.as_bool() && *key == ptt(endpoint) {
                    self.stop(endpoint, PTT_RELEASED);
                }
            }
        }
    }

    /// Call regularly.
    pub fn tick(&mut self, state: &StateStore, now: f64) -> Release {
        let mut over = Vec::new();
        for (radio, p) in &mut self.on {
            let after = now - p.since;
            if p.tail.is_some() && p.played.is_none() && p.line.played() {
                p.played = Some(now);
            }
            let end = p.played.zip(p.tail).map(|(at, tail)| at + tail);
            if after >= p.ms || end.is_some_and(|end| now >= end) {
                over.push((radio.clone(), Ok(())));
            } else if after > KEYED_GRACE_MS && !state.get(&ptt(radio)).is_some_and(|v| v.as_bool())
            {
                over.push((radio.clone(), Err("The radio stopped transmitting".into())));
            } else if after > NOT_TAKEN_MS && !p.line.0.lock().unwrap().taken {
                over.push((radio.clone(), Err(NOT_TAKEN.into())));
            }
        }
        over.into_iter()
            .flat_map(|(radio, why)| self.end(&radio, why))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

    fn set(radio: &str, on: bool) -> Vec<Effect> {
        vec![Effect::Set {
            endpoint: radio.into(),
            key: ptt(radio),
            value: Value::Bool(on),
        }]
    }

    fn state(on: bool) -> StateStore {
        let mut s = StateStore::default();
        s.set("radio.a.tx.ptt", Value::Bool(on));
        s
    }

    fn sound() -> Vec<u8> {
        let mut p = 48_000u32.to_le_bytes().to_vec();
        p.extend(8000i16.to_le_bytes().repeat(9600));
        p
    }

    /// Page 1 has its microphone on for radio a.
    fn armed(tx: bool) -> (Mics, Line, UnboundedReceiver<String>) {
        let mut m = Mics::default();
        let (reply, got) = unbounded_channel();
        let (_, line) = m
            .on("a", 1, Ok(Route::Tci), &state(tx), reply, 0.0)
            .unwrap();
        (m, line, got)
    }

    fn heard(line: &Line) -> bool {
        let mut any = false;
        line.fill(48_000, 100, |s| any |= s != 0.0);
        any
    }

    #[test]
    fn on_air_only_while_its_own_ptt_is_held() {
        let (mut m, line, mut got) = armed(false);
        assert!(got.try_recv().unwrap().contains(r#""live":false"#));
        m.sound(1, &sound(), 10.0);
        assert!(!heard(&line));
        // Another page, or another program: not this microphone.
        assert!(m.keying(&set("a", true), By::Page(2), 20.0).is_empty());
        m.keying(&set("a", false), By::Page(2), 30.0);
        assert!(m.keying(&set("a", true), By::Other, 40.0).is_empty());
        // Nor into the transmission of that program.
        assert!(m.keying(&set("a", true), By::Page(1), 45.0).is_empty());
        m.keying(&set("a", false), By::Other, 50.0);
        assert!(got.try_recv().is_err());
        for by in [By::Page(1), By::Controller] {
            assert_eq!(m.keying(&set("a", true), by, 60.0).len(), 1);
            assert!(got.try_recv().unwrap().contains(r#""live":true"#));
            // What was said before PTT stays private.
            assert!(!heard(&line));
            m.sound(1, &sound(), 70.0);
            assert!(heard(&line));
            m.keying(&set("a", false), by, 80.0);
            assert!(!heard(&line));
            assert!(got.try_recv().unwrap().contains(r#""live":false"#));
        }
    }

    #[test]
    fn a_lost_microphone_releases_ptt() {
        // The page is gone.
        let (mut m, line, _got) = armed(false);
        m.keying(&set("a", true), By::Page(1), 0.0);
        assert!(m.off(2, "").is_empty());
        assert_eq!(m.off(1, ""), ["radio.a.tx.ptt"]);
        assert!(line.closed());
        // Only signs of life, but no sound.
        let (mut m, _line, _got) = armed(false);
        m.keying(&set("a", true), By::Page(1), 0.0);
        m.sound(1, &sound(), 1000.0);
        assert!(m.tick(&state(true), 2400.0).is_empty());
        m.sound(1, &[], 2450.0);
        assert_eq!(m.tick(&state(true), 2600.0), ["radio.a.tx.ptt"]);
        // Not on air: it is switched off, but nothing is released.
        let (mut m, line, mut got) = armed(true);
        m.sound(1, &[], 1000.0);
        assert!(m.tick(&state(true), 2000.0).is_empty() && !line.closed());
        assert!(m.tick(&state(true), 3000.0).is_empty() && line.closed());
        got.try_recv().unwrap();
        assert!(got.try_recv().unwrap().contains("No sound"));
    }

    #[test]
    fn ends_with_the_transmission() {
        let (mut m, line, _got) = armed(false);
        m.keying(&set("a", true), By::Page(1), 0.0);
        // A slow radio still reports the old state.
        m.sound(1, &sound(), 1000.0);
        m.tick(&state(false), 1000.0);
        assert!(heard(&line));
        // It stopped by itself.
        m.sound(1, &sound(), 1600.0);
        assert!(m.tick(&state(false), 1600.0).is_empty());
        assert!(!heard(&line) && !line.closed());
        // Then another program transmits.
        m.tick(&state(true), 1700.0);
        assert!(m.keying(&set("a", true), By::Page(1), 1800.0).is_empty());
    }

    #[test]
    fn tells_when_the_radio_takes_no_sound() {
        let (mut m, line, mut got) = armed(false);
        m.keying(&set("a", true), By::Page(1), 0.0);
        m.sound(1, &sound(), 900.0);
        m.tick(&state(true), 900.0);
        got.try_recv().unwrap();
        got.try_recv().unwrap();
        assert!(got.try_recv().is_err());
        m.tick(&state(true), 1100.0);
        m.tick(&state(true), 1200.0);
        assert!(got.try_recv().unwrap().contains("takes no sound"));
        assert!(got.try_recv().is_err());
        m.keying(&set("a", false), By::Page(1), 1300.0);
        m.keying(&set("a", true), By::Page(1), 1400.0);
        heard(&line);
        got.try_recv().unwrap();
        got.try_recv().unwrap();
        m.sound(1, &sound(), 2500.0);
        m.tick(&state(true), 2500.0);
        assert!(got.try_recv().is_err());
    }

    #[test]
    fn one_microphone_for_each_radio() {
        let (mut m, _line, _got) = armed(false);
        let (reply, mut got) = unbounded_channel();
        let r = m.on("a", 2, Ok(Route::Tci), &state(false), reply, 0.0);
        assert!(r.is_none());
        assert!(got.try_recv().unwrap().contains("Another page"));
    }

    fn engine(more: &str) -> Engine {
        let text = format!(
            "version: 1\nendpoints:\n  a: {{ kind: tci, url: 'ws://x' }}\n  b: {{ kind: tci, url: 'ws://y' }}\n{more}"
        );
        Engine::new(Profile::from_yaml(&text).unwrap())
    }

    fn play(due: Instant) -> (Play, oneshot::Receiver<Result<(), String>>) {
        let (done, over) = oneshot::channel();
        let p = Play {
            radio: "a".into(),
            line: Line::ready(vec![0.5; 48_000], Some(due), Arc::default()),
            ms: 2000.0,
            tail: None,
            done,
        };
        (p, over)
    }

    #[test]
    fn prepared_sound_waits_for_a_receiver() {
        let y = r#"
endpoints:
  a: { kind: tci, url: "ws://x" }
  stick: { kind: rtl_tcp, address: "x:1" }
  sw: { kind: antenna_switch, url: "http://x", antennas: [A], ports: [stick], set: "/{antenna}" }
"#;
        let at = |e: &mut Engine, n: f64| {
            e.handle_state("radio.sw.port.1.at", Value::Number(n), 0.0);
        };
        let mut e = Engine::new(Profile::from_yaml(y).unwrap());
        at(&mut e, 1.0);
        let mut all = Players::default();
        let (p, mut over) = play(Instant::now());
        let (_, route) = all.start(p, &mut e, 0.0);
        assert!(route.is_none() && over.try_recv().is_err());
        assert_eq!(e.waiting_tx().count(), 0, "it asks again itself");
        assert!(all.ready(&e, 100.0).is_empty());
        at(&mut e, 0.0);
        e.tick(600.0);
        let p = all.ready(&e, 600.0).pop().unwrap();
        let (_, route) = all.start(p, &mut e, 600.0);
        assert!(route.is_some());
        // Halted while it waits, and a switch that does nothing.
        let mut e = Engine::new(Profile::from_yaml(y).unwrap());
        at(&mut e, 1.0);
        let mut all = Players::default();
        let (p, mut over) = play(Instant::now());
        all.start(p, &mut e, 0.0);
        all.stop("a", "Halted");
        assert_eq!(over.try_recv().unwrap(), Err("Halted".into()));
        let (p, mut over) = play(Instant::now());
        all.start(p, &mut e, 0.0);
        assert!(all.ready(&e, 7000.0).is_empty());
        assert!(over.try_recv().unwrap().unwrap_err().contains("stick"));
    }

    #[test]
    fn prepared_sound_keeps_to_the_clock() {
        let first = |due| {
            let line = Line::ready(vec![0.5; 48_000], Some(due), Arc::default());
            let mut all = Vec::new();
            line.fill(48_000, 96_000, |s| all.push(s));
            let on = all.iter().position(|s| *s > 0.4).unwrap() as f64 / 48.0;
            let len = all.iter().filter(|s| **s > 0.0).count() as f64 / 48.0;
            (on, len)
        };
        let now = Instant::now();
        let ms = std::time::Duration::from_millis;
        let (on, len) = first(now + ms(300));
        assert!((250.0..=300.0).contains(&on) && len > 990.0, "{on} {len}");
        let (on, len) = first(now - ms(400));
        assert!(on < 6.0 && (400.0..=601.0).contains(&len), "{on} {len}");
    }

    #[test]
    fn prepared_sound_goes_through_the_safety_rules() {
        let mut e = engine("safety: { interlock: true }\n");
        let mut all = Players::default();
        let (p, mut over) = play(Instant::now());
        let line = p.line.clone();
        let (fx, route) = all.start(p, &mut e, 0.0);
        assert_eq!(route, Some(Route::Tci));
        assert!(matches!(&fx[..], [Effect::Set { key, .. }] if key == "radio.a.tx.ptt"));
        line.fill(48_000, 10, |_| {});
        assert!(all.tick(e.state(), 1900.0).is_empty());
        assert!(over.try_recv().is_err());
        assert_eq!(all.tick(e.state(), 2000.0), ["radio.a.tx.ptt"]);
        assert_eq!(over.try_recv(), Ok(Ok(())));
        assert!(line.closed());

        // Transmitting already, and another radio transmitting.
        let (p, mut over) = play(Instant::now());
        assert!(all.start(p, &mut e, 0.0).1.is_none());
        assert!(over.try_recv().unwrap().unwrap_err().contains("already"));
        e.set_external("radio.a.tx.ptt", Value::Bool(false), 0.0);
        e.set_external("radio.b.tx.ptt", Value::Bool(true), 0.0);
        let (p, mut over) = play(Instant::now());
        assert!(all.start(p, &mut e, 0.0).1.is_none());
        assert!(over.try_recv().unwrap().unwrap_err().contains("interlock"));
        assert!(all.tick(e.state(), 9000.0).is_empty());
    }

    #[test]
    fn prepared_sound_follows_its_level() {
        let gain = Arc::new(Gain::default());
        gain.set_db(-6.0206);
        let line = Line::ready(vec![1.0; 48_000], None, gain.clone());
        let last = |n| {
            let mut last = 0.0;
            line.fill(48_000, n, |s| last = s);
            last
        };
        // From the start, apart from the short fade in.
        assert!((last(4800) - 0.5).abs() < 0.01);
        gain.set_db(-20.0);
        // No click, but soon there.
        assert!((last(1) - 0.5).abs() < 0.01);
        assert!((last(4800) - 0.1).abs() < 0.01);
    }

    /// A radio that takes a while to ask still gets all of it.
    #[test]
    fn prepared_sound_without_a_time_is_sent_completely() {
        let mut all = Players::default();
        let (done, mut over) = oneshot::channel();
        let line = Line::ready(vec![0.5; 48_000], None, Arc::default());
        let p = Play {
            radio: "a".into(),
            line: line.clone(),
            ms: 9000.0,
            tail: Some(150.0),
            done,
        };
        all.keyed(p, 0.0);
        assert!(all.tick(&state(true), 800.0).is_empty());
        let mut on = 0;
        line.fill(48_000, 47_000, |s| on += (s > 0.4) as u32);
        assert!(all.tick(&state(true), 1800.0).is_empty());
        line.fill(48_000, 9_000, |s| on += (s > 0.4) as u32);
        assert!(on > 47_990, "{on}");
        assert!(all.tick(&state(true), 2000.0).is_empty());
        assert!(all.tick(&state(true), 2140.0).is_empty());
        assert_eq!(all.tick(&state(true), 2150.0), ["radio.a.tx.ptt"]);
        assert_eq!(over.try_recv(), Ok(Ok(())));
    }

    #[test]
    fn prepared_sound_ends_with_ptt() {
        let mut all = Players::default();
        // Somebody releases PTT.
        let (p, mut over) = play(Instant::now());
        all.start(p, &mut engine(""), 0.0);
        all.watch(&set("a", false));
        assert!(over.try_recv().unwrap().is_err());
        // The radio takes no sound.
        let (p, mut over) = play(Instant::now());
        all.start(p, &mut engine(""), 0.0);
        assert_eq!(all.tick(&state(true), 1100.0), ["radio.a.tx.ptt"]);
        assert!(over.try_recv().unwrap().unwrap_err().contains("no sound"));
        // It stops by itself, for example at the PTT limit.
        let (p, mut over) = play(Instant::now());
        let line = p.line.clone();
        all.start(p, &mut engine(""), 0.0);
        line.fill(48_000, 10, |_| {});
        assert_eq!(all.tick(&state(false), 1600.0), ["radio.a.tx.ptt"]);
        assert!(over.try_recv().unwrap().unwrap_err().contains("stopped"));
    }
}
