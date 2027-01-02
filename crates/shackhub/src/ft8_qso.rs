// SPDX-License-Identifier: GPL-3.0-or-later
//! Works stations in FT8 and FT4: sends the messages of `shackhub_core::ft8_qso`
//! on time. It runs here, not in the page, so a slow network delays nothing.
//!
//! It transmits only while a page of someone who may transmit is connected,
//! and every message goes through the same rules as any PTT (`mic::Players`).
//! With `auto` it also starts QSOs by itself, until nobody has touched it for
//! the time chosen in the panel (`Settings::alone`).

use crate::ft8_stream::{Decode, Decodes};
use crate::live_stream::Watching;
use crate::mic::{Line, Play, READY_RATE};
use crate::runtime::Event;
use crate::tx_level::Book;
use futures_util::future::BoxFuture;
use mfsk_core::encoder::Encoded;
use mfsk_core::prelude::{encode, Mode as Kind, TxAudio};
use serde::{Deserialize, Serialize};
use shackhub_core::config::Station;
use shackhub_core::engine::band_of;
use shackhub_core::ft8::Mode;
use shackhub_core::ft8_qso::{callers, is_call, is_report, Contact, Qso, CALLS, CONTESTS};
use shackhub_core::qso::NewQso;
use shackhub_core::state::Value;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::{broadcast, oneshot, watch};
use tokio::time::Instant;

/// QSOs at the same time.
const MOST: usize = 4;
/// A page answers pings more often than this.
const PRESENT: Duration = Duration::from_secs(7);
/// Automatic QSOs end so many minutes after the operator last did something,
/// unless the page asks for more.
const ALONE: u32 = 30;
/// The most it may ask for.
const ALONE_MOST: u32 = 240;
/// The most a message is sent without an answer.
const CALLS_MOST: u32 = 20;
/// A station that did not answer is left alone for so long.
const REST_MS: f64 = 10.0 * 60_000.0;
/// So many periods ago a station called that still gets an answer.
const CALLED: i64 = 4;
const NO_LOG: &str = "no logbook is set up for this radio, see Devices";
/// PTT stays on after the last tone, for sound still on its way.
const TAIL_MS: f64 = 150.0;
/// With signals this far off on average, the clock is wrong.
const CLOCK_S: f32 = 0.7;

/// How late a message may begin, and how far apart signals of one's own are.
fn limits(mode: Mode) -> (f64, f32) {
    match mode {
        Mode::Ft8 => (2_500.0, 60.0),
        Mode::Ft4 => (1_000.0, 100.0),
    }
}

/// Where a QSO is logged.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Target {
    pub endpoint: String,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub station: u32,
}

/// What the page wants.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Audio frequency to transmit on.
    pub hz: f32,
    /// QSOs at the same time.
    pub most: usize,
    pub auto_cq: bool,
    pub auto_call: bool,
    /// Which periods a CQ is sent in: 0 the even ones, from the full minute
    /// on, 1 the odd ones; none: whichever comes first. An answer has to go
    /// into those the other station does not use.
    pub cq_slot: Option<u8>,
    /// Give up after sending a message so often without an answer; 0: the
    /// usual number.
    pub calls: u32,
    /// The automatic ones stop so many minutes after the last action; 0: the
    /// usual time.
    pub alone: u32,
    /// Log without asking.
    pub auto_log: bool,
    pub to: Vec<Target>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Command {
    /// Work the station that sent `text` in the period from `start`.
    Answer {
        text: String,
        snr: i32,
        start: i64,
    },
    Cq,
    /// New settings; also a sign that someone is there.
    Set {
        set: Settings,
    },
    /// The settings of a page that just opened, for what it starts later.
    /// They change nothing that runs: another page may have started it.
    Open {
        set: Settings,
    },
    /// Give up one station.
    Drop {
        call: String,
    },
    Halt,
    Log {
        id: u64,
        to: Vec<Target>,
        /// What the operator changed or added.
        #[serde(default)]
        edit: Option<Edit>,
    },
    Forget {
        id: u64,
    },
    /// How loud the sound for the radio is on a band, also while sending.
    Level {
        band: String,
        db: f32,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub struct Edit {
    pub grid: String,
    pub sent: i32,
    pub rcvd: i32,
    pub name: String,
    pub comment: String,
}

/// What pages show.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Status {
    /// Whether anything will be sent.
    pub active: bool,
    pub mode: Mode,
    /// What is on air now.
    pub sending: Vec<String>,
    /// The period of the last message sent, Unix time in ms.
    pub start: i64,
    pub auto_cq: bool,
    pub auto_call: bool,
    /// When the automatic ones stop, Unix time in ms; 0: none is on.
    pub until: i64,
    /// Which periods it sends in: 0 even, 1 odd.
    pub slot: Option<i64>,
    pub qsos: Vec<Shown>,
    /// Why it ended, or what is wrong.
    pub says: String,
    /// Since when, Unix time in ms.
    pub said: i64,
    /// Complete, but not logged yet.
    pub done: Vec<Done>,
    /// The last ones that were, since ShackHub started.
    pub logged: Vec<Logged>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Logged {
    pub id: u64,
    pub call: String,
    pub mode: Mode,
    pub began: i64,
    pub ended: i64,
    pub freq: u64,
    pub sent: i32,
    pub rcvd: i32,
    pub locators: bool,
    /// Such as "logged in Wavelog".
    pub says: String,
    /// Not if Wavelog refused it or does not have it yet.
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Shown {
    /// Empty: calling CQ.
    pub call: String,
    pub hz: f32,
    /// What is sent next, or now.
    pub text: String,
    pub tries: u32,
    pub of: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Done {
    pub id: u64,
    #[serde(flatten)]
    pub contact: Contact,
    pub mode: Mode,
    pub freq: u64,
    /// The contest it counts for.
    #[serde(default)]
    pub contest: String,
    /// Our locator, as it was sent for it.
    #[serde(default)]
    pub exch: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub comment: String,
    /// Endpoints that have it already.
    pub has: Vec<String>,
    /// Why it is not logged.
    pub why: String,
    /// On its way to the logbook now.
    #[serde(skip_deserializing)]
    pub busy: bool,
}

/// What became of it, such as "logged in Wavelog", and whether that is final
/// and good.
type Outcome = BoxFuture<'static, Result<(String, bool), String>>;

/// Contacts that are not logged yet, by radio, in a file next to the
/// profile: a restart must not lose them.
fn keep(file: &Path, radio: &str, done: Vec<Done>) -> Result<(), String> {
    static BUSY: Mutex<()> = Mutex::new(());
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = kept(file)?;
    if done.is_empty() {
        all.remove(radio);
    } else {
        all.insert(radio.into(), done);
    }
    let write = || {
        if all.is_empty() {
            return match std::fs::remove_file(file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        let new = file.with_extension("json.new");
        std::fs::write(&new, serde_json::to_string_pretty(&all)?)?;
        std::fs::rename(&new, file)
    };
    write().map_err(|e: std::io::Error| format!("cannot write {}: {e}", file.display()))
}

fn kept(file: &Path) -> Result<BTreeMap<String, Vec<Done>>, String> {
    let shown = file.display();
    match std::fs::read_to_string(file) {
        Ok(t) => serde_json::from_str(&t).map_err(|e| format!("{shown} is damaged: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(format!("cannot read {shown}: {e}")),
    }
}

/// What it needs from the rest of ShackHub.
#[derive(Clone)]
pub struct Env {
    /// Where contacts wait until they are logged.
    pub file: PathBuf,
    pub levels: Book,
    pub events: UnboundedSender<Event>,
    pub halts: broadcast::Sender<String>,
    /// Unix time in ms.
    pub clock: Arc<dyn Fn() -> f64 + Send + Sync>,
    pub log: Arc<dyn Fn(Target, NewQso) -> Outcome + Send + Sync>,
    /// Whether the logbook has a station on this band in this mode.
    /// The name of the contest, empty without one.
    pub contest: Arc<dyn Fn() -> String + Send + Sync>,
    pub worked: Arc<dyn Fn(Target, String, Mode) -> BoxFuture<'static, bool> + Send + Sync>,
}

/// The transmit side of one radio.
pub struct Operator {
    radio: String,
    env: Env,
    status: watch::Sender<Status>,
    seen: Mutex<Option<Instant>>,
    /// While something runs.
    commands: Mutex<Option<(Mode, UnboundedSender<Command>)>>,
    /// Call, band and mode, since ShackHub started.
    worked: Mutex<HashSet<(String, String, Mode)>>,
    last_id: Mutex<u64>,
}

/// One for each radio, as long as ShackHub runs.
#[derive(Clone, Default)]
pub struct Operators(Arc<Mutex<BTreeMap<String, Arc<Operator>>>>);

impl Operators {
    pub fn of(&self, radio: &str, env: impl FnOnce() -> Env) -> Arc<Operator> {
        let mut all = self.0.lock().unwrap();
        let new = || {
            let env = env();
            let mut status = Status::default();
            match kept(&env.file) {
                Ok(mut all) => status.done = all.remove(radio).unwrap_or_default(),
                Err(why) => status.says = why,
            }
            Arc::new(Operator {
                radio: radio.to_string(),
                env,
                last_id: Mutex::new(status.done.iter().map(|d| d.id).max().unwrap_or(0)),
                status: watch::channel(status).0,
                seen: Mutex::default(),
                commands: Mutex::default(),
                worked: Mutex::default(),
            })
        };
        all.entry(radio.to_string()).or_insert_with(new).clone()
    }

    /// What is still to be done under the callsign that is in use. `file` is
    /// that of `Env`: some may wait since before a restart.
    pub fn open(&self, file: &Path) -> Result<(), String> {
        let all = self.0.lock().unwrap();
        let busy = |o: &Arc<Operator>| {
            let s = o.status.borrow();
            s.active || s.auto_cq || s.auto_call || !s.qsos.is_empty()
        };
        if all.values().any(busy) {
            return Err("FT8 is running: click Halt TX first".into());
        }
        if let Some(d) = kept(file)?.into_values().flatten().next() {
            let call = d.contact.call;
            return Err(format!("Log or remove the FT8 QSO with {call} first"));
        }
        Ok(())
    }

    /// Someone else operates: what this one worked says nothing about them.
    pub fn forget(&self) {
        for o in self.0.lock().unwrap().values() {
            o.worked.lock().unwrap().clear();
        }
    }
}

/// What a page knows when it starts something.
pub struct Start {
    pub me: Result<Station, String>,
    pub mode: Mode,
    pub settings: Settings,
    pub decodes: Watching<Arc<Decodes>>,
    /// How late the signals were that this page got.
    pub late: VecDeque<f32>,
    /// The latest period, to call at once.
    pub last: Option<Arc<Decodes>>,
    /// The receiver that hears for the radio, if it is not the radio itself.
    pub ears: Option<String>,
}

impl Operator {
    pub fn status(&self) -> watch::Receiver<Status> {
        self.status.subscribe()
    }

    /// A page of someone who may transmit is there.
    pub fn seen(&self) {
        *self.seen.lock().unwrap() = Some(Instant::now());
    }

    fn present(&self) -> bool {
        self.seen
            .lock()
            .unwrap()
            .is_some_and(|t| t.elapsed() < PRESENT)
    }

    fn change(&self, f: impl FnOnce(&mut Status)) {
        self.status.send_modify(f);
    }

    /// Change the contacts that are not logged yet.
    fn change_done(&self, f: impl FnOnce(&mut Vec<Done>)) {
        self.change(|s| f(&mut s.done));
        let done = self.status.borrow().done.clone();
        if let Err(why) = keep(&self.env.file, &self.radio, done) {
            let _ = self.env.events.send(Event::Log(format!("FT8: {why}")));
            self.says(why);
        }
    }

    fn says(&self, s: impl Into<String>) {
        let s = s.into();
        let now = (self.env.clock)() as i64;
        self.change(|st| (st.says, st.said) = (s, now));
    }

    /// Stop everything, also a PTT that is on without a QSO.
    pub fn halt(&self) {
        let _ = self.env.events.send(Event::Halt(self.radio.clone()));
    }

    /// From a page of someone who may transmit. `start` is asked for what a
    /// new run needs.
    pub async fn command(self: &Arc<Self>, c: Command, start: impl FnOnce() -> Start) {
        self.seen();
        let c = match c {
            Command::Log { id, to, edit } => return self.log(id, to, edit).await,
            Command::Forget { id } => {
                return self.change_done(|l| l.retain(|d| d.id != id));
            }
            Command::Level { band, db } => {
                if let Err(e) = self.env.levels.set(&self.radio, &band, db) {
                    let text = format!("cannot keep the transmit level: {e}");
                    let _ = self.env.events.send(Event::Log(text));
                }
                return;
            }
            Command::Open { .. } => return,
            Command::Halt => {
                self.halt();
                c
            }
            c => c,
        };
        let begins = match &c {
            Command::Answer { .. } | Command::Cq => true,
            Command::Set { set } => set.auto_cq || set.auto_call,
            _ => false,
        };
        let mut running = self.commands.lock().unwrap();
        if running.as_ref().is_some_and(|(_, tx)| tx.is_closed()) {
            *running = None;
        }
        if running.is_none() && !begins {
            return;
        }
        let s = start();
        if let Some((mode, tx)) = &*running {
            if *mode != s.mode && begins {
                self.says("Halt the QSO in the other mode first");
            } else if tx.send(c.clone()).is_ok() {
                return;
            }
        }
        if running.as_ref().is_some_and(|(_, tx)| !tx.is_closed()) || !begins {
            return;
        }
        let me = match s.me {
            Ok(me) => me,
            Err(why) => return self.says(why),
        };
        let (tx, commands) = unbounded_channel();
        let _ = tx.send(c);
        *running = Some((s.mode, tx));
        let run = Run {
            now: self.env.clock.clone(),
            touched: (self.env.clock)(),
            op: self.clone(),
            me,
            mode: s.mode,
            // What is automatic comes with the command: then it begins at once.
            set: Settings {
                auto_cq: false,
                auto_call: false,
                ..s.settings
            },
            late: s.late,
            last: s.last,
            ears: s.ears,
            qsos: Vec::new(),
            odd: None,
            dial: None,
            heard: i64::MIN,
            slot: i64::MIN,
            missing: 0,
            first: true,
            resting: HashMap::new(),
            dropped: HashSet::new(),
            ended: Vec::new(),
            callers: Vec::new(),
            playing: None,
        };
        tokio::spawn(run.run(commands, s.decodes, self.env.halts.subscribe()));
    }

    async fn log(&self, id: u64, to: Vec<Target>, edit: Option<Edit>) {
        // Pressed twice, it must not be logged twice.
        let mut found = None;
        self.change(|s| {
            let d = s.done.iter_mut().find(|d| d.id == id && !d.busy);
            found = d.map(|d| {
                d.busy = true;
                if let Some(e) = edit {
                    let c = &mut d.contact;
                    (c.grid, c.sent, c.rcvd) = (e.grid, e.sent, e.rcvd);
                    (d.name, d.comment) = (e.name, e.comment);
                }
                d.clone()
            });
        });
        let Some(d) = found else { return };
        let tell = |why: String| {
            self.change_done(|l| {
                if let Some(d) = l.iter_mut().find(|d| d.id == id) {
                    d.why = why;
                    d.busy = false;
                }
            })
        };
        if to.is_empty() {
            return tell(NO_LOG.into());
        }
        let c = &d.contact;
        let (mut says, mut all_ok) = (Vec::new(), true);
        for t in to {
            if d.has.contains(&t.endpoint) {
                continue;
            }
            let ago = |ms: i64| ((self.env.clock)() - ms as f64) / 1000.0;
            let q = NewQso {
                radio: self.radio.clone(),
                account: t.account.clone(),
                station: t.station,
                call: c.call.clone(),
                rst_sent: format!("{:+03}", c.sent),
                rst_rcvd: if c.locators {
                    String::new()
                } else {
                    format!("{:+03}", c.rcvd)
                },
                exch_sent: d.exch.clone(),
                exch_rcvd: if d.contest.is_empty() {
                    String::new()
                } else {
                    c.grid.chars().take(4).collect()
                },
                contest: d.contest.clone(),
                grid: c.grid.clone(),
                name: d.name.clone(),
                comment: d.comment.clone(),
                mode: name(d.mode).into(),
                age_s: ago(c.began),
                ended_s: ago(c.ended),
                freq: d.freq,
                ..Default::default()
            };
            let endpoint = t.endpoint.clone();
            match (self.env.log)(t, q).await {
                Err(why) => return tell(format!("{endpoint}: {why}")),
                Ok((what, ok)) => {
                    says.push(what);
                    all_ok &= ok;
                }
            }
            self.change_done(|l| {
                if let Some(d) = l.iter_mut().find(|d| d.id == id) {
                    d.has.push(endpoint);
                }
            });
        }
        let says = says.join(", ");
        let now = (self.env.clock)() as i64;
        self.change_done(|l| l.retain(|d| d.id != id));
        self.change(|s| {
            s.says = format!("{}: {says}", c.call);
            s.said = now;
            s.logged.push(Logged {
                id,
                call: c.call.clone(),
                mode: d.mode,
                began: c.began,
                ended: c.ended,
                freq: d.freq,
                sent: c.sent,
                rcvd: c.rcvd,
                locators: c.locators,
                says,
                ok: all_ok,
            });
            let old = s.logged.len().saturating_sub(20);
            s.logged.drain(..old);
        });
    }
}

fn name(mode: Mode) -> &'static str {
    match mode {
        Mode::Ft8 => "FT8",
        Mode::Ft4 => "FT4",
    }
}

struct Active {
    qso: Qso,
    hz: f32,
}

/// Something on air.
struct OnAir {
    done: oneshot::Receiver<Result<(), String>>,
    /// Indexes would move: the frequencies of the QSOs it is for.
    hz: Vec<f32>,
    start: i64,
}

/// A run: from the first command until there is nothing more to send.
struct Run {
    op: Arc<Operator>,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    me: Station,
    mode: Mode,
    set: Settings,
    late: VecDeque<f32>,
    last: Option<Arc<Decodes>>,
    ears: Option<String>,
    qsos: Vec<Active>,
    /// Which periods are ours.
    odd: Option<i64>,
    /// Where the radio was when it began.
    dial: Option<f64>,
    /// The period heard last, and the one we last sent in.
    heard: i64,
    slot: i64,
    missing: u32,
    /// Nothing has to be heard before the first message.
    first: bool,
    /// Stations that did not answer, until when.
    resting: HashMap<String, f64>,
    /// Stations the operator gave up.
    dropped: HashSet<String>,
    /// QSOs that are over, and since when. Some go on later.
    ended: Vec<(Qso, f64)>,
    /// Stations that called while there was no room, and in which period.
    callers: Vec<(Decode, i64)>,
    playing: Option<OnAir>,
    /// When the operator last did something.
    touched: f64,
}

impl Run {
    async fn run(
        mut self,
        mut commands: UnboundedReceiver<Command>,
        mut decodes: Watching<Arc<Decodes>>,
        mut halts: broadcast::Receiver<String>,
    ) {
        self.op.says("");
        loop {
            // A first command may still wait.
            if self.idle() && commands.is_empty() {
                break;
            }
            self.show();
            let next = self.next_slot();
            let r = tokio::select! {
                biased;
                r = halts.recv() => match r {
                    Ok(radio) if radio != self.op.radio => Ok(()),
                    Err(RecvError::Closed) => return,
                    _ => Err("Halted".to_string()),
                },
                Some(c) = commands.recv() => self.command(c).await,
                r = over(&mut self.playing) => {
                    let p = self.playing.take().expect("it was on air");
                    r.map(|()| self.was_sent(&p))
                }
                d = decodes.items.recv() => match d {
                    Ok(d) => {
                        self.hear(&d).await;
                        Ok(())
                    }
                    Err(RecvError::Lagged(_)) => Ok(()),
                    Err(RecvError::Closed) => Err("The sound of the radio ended".into()),
                },
                _ = wait(next.map(|(_, at)| at - (self.now)())) => {
                    self.send(next.expect("it was waited for").0).await
                }
            };
            if let Err(why) = r {
                self.stop();
                let _ =
                    (self.op.env.events).send(Event::Log(format!("{}: {why}", name(self.mode))));
                self.op.says(why);
                break;
            }
        }
        drop(commands);
        self.stop();
        self.show();
    }

    fn idle(&self) -> bool {
        self.qsos.is_empty() && self.playing.is_none() && !self.set.auto_cq && !self.set.auto_call
    }

    fn stop(&mut self) {
        if self.playing.take().is_some() {
            let radio = self.op.radio.clone();
            let _ = self.op.env.events.send(Event::StopPlay(radio));
        }
        let now = (self.now)() as i64;
        for mut a in std::mem::take(&mut self.qsos) {
            if let Some(c) = a.qso.almost(now) {
                let why = "stopped before the RR73 was sent completely";
                self.complete(c, a.hz, why);
            }
        }
        self.set.auto_cq = false;
        self.set.auto_call = false;
    }

    fn show(&mut self) {
        let qsos: Vec<Shown> = self
            .qsos
            .iter_mut()
            .map(|a| {
                let (tries, of) = a.qso.tries();
                Shown {
                    call: a.qso.his().into(),
                    hz: a.hz,
                    text: a.qso.message().map(|t| t[0].clone()).unwrap_or_default(),
                    tries,
                    of,
                }
            })
            .collect();
        let active = !self.idle();
        let on_air = self.playing.is_some();
        let text = qsos
            .iter()
            .map(|q| if q.call.is_empty() { "CQ" } else { &q.call })
            .collect::<Vec<_>>()
            .join(", ");
        let (cq, call, mode) = (self.set.auto_cq, self.set.auto_call, self.mode);
        let until = if cq || call {
            (self.touched + self.alone() as f64 * 60_000.0) as i64
        } else {
            0
        };
        let slot = self.odd.filter(|_| !self.qsos.is_empty());
        self.op.change(|s| {
            s.active = active;
            s.until = until;
            s.slot = slot;
            s.mode = mode;
            s.auto_cq = cq;
            s.auto_call = call;
            if !on_air {
                s.sending.clear();
            }
            s.qsos = qsos;
        });
        for (key, value) in [
            ("active", Value::Bool(active)),
            ("status", Value::Text(text)),
        ] {
            let key = format!("radio.{}.ft8.{key}", self.op.radio);
            let _ = self.op.env.events.send(Event::State { key, value });
        }
    }

    /// The next period to send in, and when to do it (Unix time in ms).
    fn next_slot(&self) -> Option<(i64, f64)> {
        if self.playing.is_some() || self.qsos.is_empty() {
            return None;
        }
        let odd = self.odd?;
        let long = self.mode.period_ms() as f64;
        let late = limits(self.mode).0;
        // The first of ours that is not too far gone.
        let mut slot = (((self.now)() - late) / long).ceil() as i64;
        slot = slot.max(self.slot + 1);
        slot += (slot + odd).rem_euclid(2);
        let start = slot as f64 * long;
        // What was heard before may still be on its way.
        let known = self.first || self.heard >= slot - 1;
        Some((slot, if known { start } else { start + late - 50.0 }))
    }

    async fn command(&mut self, c: Command) -> Result<(), String> {
        self.touched = (self.now)();
        match c {
            Command::Halt => return Err("Halted".into()),
            Command::Set { set } => {
                let calls = set.auto_call && !self.set.auto_call;
                let begins = calls || (set.auto_cq && !self.set.auto_cq);
                for (text, was, is) in [
                    ("Auto CQ", self.set.auto_cq, set.auto_cq),
                    ("Auto call", self.set.auto_call, set.auto_call),
                ] {
                    if was != is {
                        let what = if is { "on" } else { "off" };
                        let text = format!("{}: {text} switched {what}", name(self.mode));
                        let _ = self.op.env.events.send(Event::Log(text));
                    }
                }
                self.set = set;
                self.obey();
                let calls = self.calls();
                for a in &mut self.qsos {
                    a.qso.send_at_most(calls);
                }
                // A CQ moves at once, a QSO stays where it is.
                if self.qsos.iter().all(|a| a.qso.his().is_empty()) {
                    self.odd = self.cq_slot().or(self.odd);
                }
                let last = self.last.take();
                let old = (self.now)() - 2.5 * self.mode.period_ms() as f64;
                if let Some(d) = last.filter(|d| begins && d.start as f64 > old) {
                    self.start_more(&d).await;
                }
            }
            Command::Drop { call } => {
                let at = self.touched + REST_MS;
                self.resting.insert(call.clone(), at);
                self.dropped.insert(call.clone());
                self.qsos.retain(|a| a.qso.his() != call);
                if self.qsos.is_empty() {
                    self.quiet();
                }
            }
            Command::Cq => {
                if self.qsos.iter().any(|a| a.qso.his().is_empty()) {
                    return Ok(());
                }
                if !self.room() {
                    self.op.says("Halt the QSO first, or allow more at once");
                    return Ok(());
                }
                if self.qsos.is_empty() {
                    self.odd = self.cq_slot().or(Some(self.soonest()));
                    self.first = true;
                } else if self.cq_slot().is_some_and(|s| self.odd != Some(s)) {
                    self.op
                        .says("Your QSOs use the other slot than your CQ. Finish them first");
                    return Ok(());
                }
                self.add(self.cq());
            }
            Command::Answer { text, snr, start } => {
                let long = self.mode.period_ms();
                let odd = (start.div_euclid(long) + 1).rem_euclid(2);
                let contest = self.contest();
                let q = match Qso::answer_contest(&self.me, contest, &text, snr, start) {
                    Ok(q) => q,
                    Err(why) => {
                        self.op.says(why);
                        return Ok(());
                    }
                };
                if self.qsos.iter().any(|a| a.qso.his() == q.his()) {
                    return Ok(());
                }
                if !carries(self.mode, &self.me, q.his()) {
                    let why = "can't work each other in this mode: both callsigns are long";
                    self.op.says(format!("You and {} {why}", q.his()));
                    return Ok(());
                }
                // One at a time: the new one takes over. A CQ always gives way.
                if self.most() == 1 {
                    self.qsos.clear();
                } else {
                    self.qsos.retain(|a| !a.qso.his().is_empty());
                }
                if self.qsos.is_empty() {
                    self.quiet();
                    self.odd = Some(odd);
                    self.first = true;
                } else if self.odd != Some(odd) {
                    let why = "transmits in the same periods as you. Finish the other QSOs first";
                    self.op.says(format!("{} {why}", q.his()));
                    return Ok(());
                }
                if !self.room() {
                    self.op.says("Halt a QSO first, or allow more at once");
                    return Ok(());
                }
                self.resting.remove(q.his());
                self.dropped.remove(q.his());
                self.op.says("");
                self.add(q);
            }
            Command::Open { .. }
            | Command::Log { .. }
            | Command::Forget { .. }
            | Command::Level { .. } => {}
        }
        Ok(())
    }

    /// End what is on air; the QSOs go on.
    fn quiet(&mut self) {
        if self.playing.take().is_some() {
            let radio = self.op.radio.clone();
            let _ = self.op.env.events.send(Event::StopPlay(radio));
        }
    }

    /// Minutes until the automatic ones stop, after the last action.
    fn alone(&self) -> u32 {
        match self.set.alone {
            0 => ALONE,
            n => n.min(ALONE_MOST),
        }
    }

    fn most(&self) -> usize {
        // One signal only: the rules of the contests say so.
        if !self.contest().is_empty() {
            return 1;
        }
        self.set.most.clamp(1, MOST)
    }

    /// What to call after CQ, in a contest with the locator as the exchange.
    fn contest(&self) -> &'static str {
        let name = (self.op.env.contest)();
        let known = CONTESTS.iter().find(|c| c.0 == name);
        known.map_or("", |c| c.1)
    }

    /// Contests want an operator who starts each QSO.
    fn obey(&mut self) {
        if (self.set.auto_cq || self.set.auto_call) && !self.contest().is_empty() {
            self.set.auto_cq = false;
            self.set.auto_call = false;
            self.op
                .says("Auto CQ and Auto call are off: the contest wants you to start each QSO");
        }
    }

    fn cq(&self) -> Qso {
        match self.contest() {
            "" => Qso::cq(&self.me),
            word => Qso::cq_contest(&self.me, word),
        }
    }

    fn room(&self) -> bool {
        self.qsos.len() < self.most()
    }

    fn cq_slot(&self) -> Option<i64> {
        self.set.cq_slot.map(|s| i64::from(s % 2))
    }

    /// The parity of the period that can be sent in first.
    fn soonest(&self) -> i64 {
        let long = self.mode.period_ms() as f64;
        let slot = (((self.now)() - limits(self.mode).0) / long).ceil() as i64;
        slot.rem_euclid(2)
    }

    fn calls(&self) -> u32 {
        match self.set.calls {
            0 => CALLS,
            n => n.min(CALLS_MOST),
        }
    }

    fn add(&mut self, mut qso: Qso) {
        qso.send_at_most(self.calls());
        let step = limits(self.mode).1;
        let base = self.set.hz.clamp(200.0, 2_900.0);
        // Upwards if there is room for all of them.
        let up = base + step * MOST as f32 <= 2_900.0;
        let at = |i: usize| base + if up { step } else { -step } * i as f32;
        let hz = (0..=MOST)
            .map(at)
            .find(|hz| self.qsos.iter().all(|a| (a.hz - hz).abs() >= step - 1.0))
            .unwrap_or(base);
        self.qsos.push(Active { qso, hz });
    }

    async fn hear(&mut self, d: &Arc<Decodes>) {
        self.late.extend(d.list.iter().map(|x| x.dt));
        while self.late.len() > 60 {
            self.late.pop_front();
        }
        let index = d.start.div_euclid(self.mode.period_ms());
        // One of ours, also if the QSO is over: whoever answers is heard in
        // the next one.
        let ours = !self.qsos.is_empty() && self.odd == Some(index.rem_euclid(2));
        if ours || self.slot == index {
            return;
        }
        self.heard = index;
        self.missing = 0;
        self.obey();
        let taken: Vec<String> = self.qsos.iter().map(|a| a.qso.his().into()).collect();
        let open = taken.iter().any(|c| c.is_empty()) || self.set.auto_cq || self.set.auto_call;
        for a in &mut self.qsos {
            // Another QSO of ours has them.
            let mine = |x: &&Decode| {
                let from = x.heard.call.as_deref().unwrap_or("");
                !a.qso.his().is_empty()
                    || !taken.iter().any(|t| t == from) && !self.dropped.contains(from)
            };
            let heard: Vec<_> = d.list.iter().filter(mine).map(plain).collect();
            a.qso.hear(heard.into_iter(), d.start);
        }
        self.tidy();
        if open {
            self.others_who_call(d);
            self.tidy();
        }
        self.start_more(d).await;
        self.last = Some(d.clone());
    }

    /// Take contacts, and end what is over.
    fn tidy(&mut self) {
        let now = (self.now)();
        let mut done = Vec::new();
        let mut says = None;
        let mut ended = Vec::new();
        self.qsos.retain_mut(|a| {
            if let Some(c) = a.qso.take_contact() {
                done.push((c, a.hz));
            }
            let Err(why) = a.qso.message() else {
                return true;
            };
            if !why.is_empty() {
                if !a.qso.his().is_empty() {
                    self.resting.insert(a.qso.his().into(), now + REST_MS);
                }
                says = Some(why);
            }
            if !a.qso.his().is_empty() {
                ended.push((std::mem::replace(&mut a.qso, Qso::cq(&self.me)), now));
            }
            false
        });
        self.ended.retain(|(_, at)| now - at < REST_MS);
        self.ended.extend(ended);
        if let Some(why) = says {
            self.op.says(why);
        }
        for (c, hz) in done {
            self.complete(c, hz, "");
        }
    }

    /// `why` it is for the operator to decide whether it counts.
    fn complete(&mut self, c: Contact, hz: f32, why: &str) {
        let dial = self.dial.unwrap_or(0.0);
        let key = (c.call.clone(), band_of(dial).to_string(), self.mode);
        self.op.worked.lock().unwrap().insert(key);
        let what = if c.locators {
            "locators exchanged".into()
        } else {
            format!("sent {:+03}, received {:+03}", c.sent, c.rcvd)
        };
        let (call, grid) = (&c.call, &c.grid);
        let text = format!(
            "{}: QSO with {call} {grid} complete, {what}",
            name(self.mode)
        );
        let _ = self.op.env.events.send(Event::Log(text));
        let id = {
            let mut last = self.op.last_id.lock().unwrap();
            *last += 1;
            *last
        };
        // Without a locator it counts for nothing.
        let (mut contest, mut exch) = (String::new(), String::new());
        if !c.grid.is_empty() && !self.contest().is_empty() {
            contest = (self.op.env.contest)();
            exch = self.me.grid.chars().take(4).collect();
        }
        let done = Done {
            id,
            contest,
            exch,
            contact: c,
            mode: self.mode,
            freq: (dial + hz as f64).round() as u64,
            name: String::new(),
            comment: String::new(),
            has: Vec::new(),
            why: why.into(),
            busy: false,
        };
        self.op.change_done(|l| l.push(done));
        if self.set.auto_log && why.is_empty() {
            let (op, to) = (self.op.clone(), self.set.to.clone());
            tokio::spawn(async move { op.log(id, to, None).await });
        }
    }

    /// Whoever calls us gets an answer: now, or as soon as there is room.
    fn others_who_call(&mut self, d: &Decodes) {
        let index = d.start.div_euclid(self.mode.period_ms());
        let mut calls: Vec<(Decode, i64)> = d
            .list
            .iter()
            .filter(|x| x.heard.to.as_deref() == Some(&self.me.call))
            .map(|x| (x.clone(), index))
            .collect();
        calls.sort_by_key(|(x, _)| -x.snr);
        // Then those who called shortly before, unless they do something else
        // now. They must listen when we send.
        for (x, i) in std::mem::take(&mut self.callers) {
            let from = |y: &Decode| y.heard.call == x.heard.call;
            if index - i <= CALLED && (index - i) % 2 == 0 && !d.list.iter().any(from) {
                calls.push((x, i));
            }
        }
        let contest = self.contest();
        for (x, i) in calls {
            let Some(his) = x.heard.call.clone() else {
                continue;
            };
            if self.dropped.contains(&his)
                || self.qsos.iter().any(|a| a.qso.his() == his)
                || !carries(self.mode, &self.me, &his)
            {
                continue;
            }
            let at = i * self.mode.period_ms();
            let before = self.ended.iter().rposition(|(q, _)| q.his() == his);
            // Another report after a QSO that is over starts no new one.
            let first = is_call(&x.text) || is_report(&x.text) && !self.worked_now(&his, d);
            if before.is_none() && !first {
                continue;
            }
            // A CQ gives way, and a station that only we have called.
            let gives = |a: &Active| a.qso.his().is_empty() || a.qso.may_wait();
            if self.qsos.iter().filter(|a| !gives(a)).count() >= self.most() {
                self.callers.push((x, i));
                continue;
            }
            let old = before.and_then(|b| {
                let q = &mut self.ended[b].0;
                q.resume(&x.text, x.snr, at).then(|| self.ended.remove(b).0)
            });
            let new = || {
                first
                    .then(|| Qso::answer_contest(&self.me, contest, &x.text, x.snr, at).ok())
                    .flatten()
            };
            let Some(q) = old.or_else(new) else { continue };
            if !self.room() {
                self.qsos.retain(|a| !a.qso.his().is_empty());
            }
            if !self.room() {
                let waits = self.qsos.iter().rposition(|a| a.qso.may_wait());
                let old = self.qsos.remove(waits.expect("counted above"));
                self.ended.push((old.qso, (self.now)()));
            }
            if self.qsos.is_empty() {
                self.odd = Some(self.after(d));
            }
            self.add(q);
        }
    }

    /// Whether there was a QSO since ShackHub started.
    fn worked_now(&self, call: &str, d: &Decodes) -> bool {
        let band = band_of(d.dial.or(self.dial).unwrap_or(0.0)).to_string();
        let key = (call.to_string(), band, self.mode);
        self.op.worked.lock().unwrap().contains(&key)
    }

    /// The periods after this one.
    fn after(&self, d: &Decodes) -> i64 {
        (d.start.div_euclid(self.mode.period_ms()) + 1).rem_euclid(2)
    }

    /// The automatic part.
    async fn start_more(&mut self, d: &Decodes) {
        let odd = self.after(d);
        if self.set.auto_call && (self.qsos.is_empty() || self.odd == Some(odd)) {
            let list = callers(&self.me, d.list.iter().map(plain));
            for (text, snr, call) in list {
                // A CQ gives way to a station that calls one.
                let real = self.qsos.iter().filter(|a| !a.qso.his().is_empty()).count();
                if real >= self.most() {
                    break;
                }
                if self.qsos.iter().any(|a| a.qso.his() == call)
                    || !carries(self.mode, &self.me, &call)
                    || self.leave(&call, d).await
                {
                    continue;
                }
                let Ok(q) = Qso::answer(&self.me, text, snr, d.start) else {
                    continue;
                };
                let q = q.automatic();
                if !self.room() {
                    self.qsos.retain(|a| !a.qso.his().is_empty());
                }
                if self.qsos.is_empty() {
                    self.odd = Some(odd);
                }
                self.add(q);
            }
        }
        let cq = self.qsos.iter().any(|a| a.qso.his().is_empty());
        if self.set.auto_cq && !cq && self.room() {
            let slot = self.cq_slot().unwrap_or(odd);
            if self.qsos.is_empty() {
                self.odd = Some(slot);
            }
            // While a QSO uses the other periods, the CQ waits.
            if self.cq_slot().is_none() || self.odd == Some(slot) {
                self.add(self.cq());
            }
        }
    }

    /// Whether not to call a station: it did not answer, or was worked.
    async fn leave(&mut self, call: &str, d: &Decodes) -> bool {
        let now = (self.now)();
        self.resting.retain(|_, until| *until > now);
        if self.resting.contains_key(call) {
            return true;
        }
        let band = band_of(d.dial.or(self.dial).unwrap_or(0.0)).to_string();
        let key = (call.to_string(), band, self.mode);
        if self.op.worked.lock().unwrap().contains(&key) {
            return true;
        }
        for t in self.set.to.clone().into_iter().filter(|t| t.station != 0) {
            let ask = (self.op.env.worked)(t, call.into(), self.mode);
            // Without an answer in time it counts as new.
            if tokio::time::timeout(Duration::from_millis(700), ask).await == Ok(true) {
                self.op.worked.lock().unwrap().insert(key);
                return true;
            }
        }
        false
    }

    /// Whether it may transmit now.
    async fn allowed(&mut self) -> Result<(), String> {
        if !self.op.present() {
            return Err("Stopped: the panel is not connected any more".into());
        }
        let auto = self.set.auto_cq || self.set.auto_call;
        let alone = self.alone();
        if auto && (self.now)() - self.touched > alone as f64 * 60_000.0 {
            let long = match alone {
                60 => "an hour".to_string(),
                n if n % 60 == 0 => format!("{} hours", n / 60),
                n => format!("{n} minutes"),
            };
            return Err(format!("Stopped: nobody has used this for {long}"));
        }
        let mut late: Vec<f32> = self.late.iter().copied().collect();
        late.sort_by(f32::total_cmp);
        if late.len() >= 5 && late[late.len() / 2].abs() >= CLOCK_S {
            return Err(
                "Not sent: the clock of the computer ShackHub runs on seems to be wrong".into(),
            );
        }
        let (tx, rx) = oneshot::channel();
        let ask = crate::api::ApiRequest::GetState(tx);
        let _ = self.op.env.events.send(Event::Api(ask));
        let state = rx.await.map_err(|_| "ShackHub is not running")?;
        let get = |k: &str| state.get(&format!("radio.{}.{k}", self.op.radio));
        let dial = get("rx1.vfo.a.freq").and_then(Value::as_f64);
        let dial = dial.ok_or("The radio has not reported its frequency yet")?;
        if *self.dial.get_or_insert(dial) != dial {
            return Err("Stopped: the radio was tuned".into());
        }
        // Elsewhere, the answer would not go where the station listens.
        if let Some(ears) = &self.ears {
            let get = |k: &str| state.get(&format!("radio.{ears}.{k}"));
            let radio = &self.op.radio;
            if !get("follow").is_some_and(Value::as_bool) {
                return Err(format!(
                    "Not sent: “{ears}” is on its own. Let it follow “{radio}” first"
                ));
            }
            if get("rx1.vfo.a.freq").and_then(Value::as_f64) != Some(dial) {
                return Err(format!(
                    "Not sent: “{ears}” and “{radio}” are not on the same frequency"
                ));
            }
        }
        if band_of(dial).is_empty() {
            return Err("The radio is outside the amateur bands".into());
        }
        let on = |k| get(k).is_some_and(Value::as_bool);
        if on("split") || on("rx1.split") {
            return Err("Switch split off first".into());
        }
        let mode = get("rx1.mode").map(|m| m.to_string().to_ascii_uppercase());
        let mode = mode.unwrap_or_default();
        if !matches!(
            mode.as_str(),
            "USB" | "DIGU" | "DATA-U" | "USB-D" | "PKTUSB"
        ) {
            return Err(format!("{} needs USB or DIGU", name(self.mode)));
        }
        Ok(())
    }

    async fn send(&mut self, slot: i64) -> Result<(), String> {
        self.slot = slot;
        if !self.first && self.heard < slot - 1 {
            // Without knowing what the others sent, better nothing.
            self.missing += 1;
            if self.missing >= 3 {
                return Err("Stopped: nothing can be decoded any more".into());
            }
            return Ok(());
        }
        self.first = false;
        self.allowed().await?;
        let mut texts = Vec::new();
        let mut sum: Vec<f32> = Vec::new();
        let mut offset = 0;
        let level = 1.0 / self.qsos.len() as f32;
        let band = band_of(self.dial.unwrap_or(0.0)).to_string();
        let gain = self.op.env.levels.gain(&self.op.radio, &band);
        for a in &mut self.qsos {
            let ways = a.qso.message()?;
            let (text, samples, from) = sound(self.mode, &ways, a.hz, level)?;
            sum.resize(sum.len().max(samples.len()), 0.0);
            sum.iter_mut().zip(&samples).for_each(|(s, x)| *s += x);
            offset = from;
            texts.push(text);
        }
        let start = slot * self.mode.period_ms();
        let ms = |samples: usize| samples as f64 * 1000.0 / READY_RATE as f64;
        let due = start as f64 + ms(offset) - (self.now)();
        let long = due + ms(sum.len()) + TAIL_MS;
        let now = std::time::Instant::now();
        let by = Duration::from_secs_f64(due.abs() / 1000.0);
        let at = if due < 0.0 {
            now.checked_sub(by).unwrap_or(now)
        } else {
            now + by
        };
        let (done, over) = oneshot::channel();
        let play = Play {
            radio: self.op.radio.clone(),
            line: Line::ready(sum, Some(at), gain),
            ms: long,
            tail: None,
            done,
        };
        self.playing = Some(OnAir {
            done: over,
            hz: self.qsos.iter().map(|a| a.hz).collect(),
            start,
        });
        let _ = self.op.env.events.send(Event::Play(play));
        self.op.change(|s| {
            s.sending = texts;
            s.start = start;
        });
        Ok(())
    }

    fn was_sent(&mut self, p: &OnAir) {
        for a in &mut self.qsos {
            if p.hz.contains(&a.hz) {
                a.qso.sent(p.start);
            }
        }
        self.tidy();
    }
}

fn plain(d: &Decode) -> (&str, i32) {
    (&d.text, d.snr)
}

/// When what is on air has ended.
async fn over(p: &mut Option<OnAir>) -> Result<(), String> {
    match p {
        Some(p) => (&mut p.done)
            .await
            .unwrap_or(Err("ShackHub is not running".into())),
        None => std::future::pending().await,
    }
}

async fn wait(ms: Option<f64>) {
    match ms {
        Some(ms) => tokio::time::sleep(Duration::from_secs_f64(ms.max(0.0) / 1000.0)).await,
        None => std::future::pending().await,
    }
}

/// Whether a report fits between two stations. Only one of them can have a
/// compound callsign.
fn carries(mode: Mode, me: &Station, his: &str) -> bool {
    let (me, ways) = (&me.call, |h: &str, m: &str| format!("{h} {m} -01"));
    let hidden = |c: &str| format!("<{c}>");
    let all = [
        ways(his, me),
        ways(&hidden(his), me),
        ways(his, &hidden(me)),
    ];
    text_for(mode, &all).is_some()
}

/// The signal of a message, and the samples to its usual start. Takes the
/// first way of writing it that the mode can carry.
fn sound(
    mode: Mode,
    ways: &[String],
    hz: f32,
    level: f32,
) -> Result<(String, Vec<f32>, usize), String> {
    let Some((text, e)) = text_for(mode, ways) else {
        let text = ways.first().map_or("", |w| w);
        return Err(format!("{} can't carry “{text}”", name(mode)));
    };
    let audio = TxAudio::new(READY_RATE, hz).amplitude(level);
    Ok((text, e.synthesize(&audio), e.tx_buffer_start(READY_RATE)))
}

fn text_for(mode: Mode, ways: &[String]) -> Option<(String, Encoded)> {
    let kind = match mode {
        Mode::Ft8 => Kind::Ft8,
        Mode::Ft4 => Kind::Ft4,
    };
    let bare = |t: &str| t.replace(['<', '>'], "");
    ways.iter().find_map(|w| {
        let e = encode(kind, w).ok()?;
        // Too long, and it would go out as a piece of plain text.
        (bare(e.text()) == bare(w)).then(|| (bare(w), e))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ApiRequest;
    use shackhub_core::ft8::Heard;

    /// The rest of ShackHub, a radio, and a band; time runs as fast as it can.
    struct World {
        op: Arc<Operator>,
        start: Instant,
        log: Arc<Mutex<Vec<NewQso>>>,
        state: Arc<Mutex<BTreeMap<String, Value>>>,
        /// Period and length in ms of what was sent.
        sent: Arc<Mutex<Vec<(i64, f64)>>>,
        band: broadcast::Sender<Arc<Decodes>>,
        halts: broadcast::Sender<String>,
        worked: Arc<Mutex<Vec<String>>>,
        contest: Arc<Mutex<String>>,
        ears: Option<String>,
    }

    const T0: i64 = 1_800_000_000_000;

    fn world() -> World {
        let start = Instant::now();
        let clock = move || T0 as f64 + start.elapsed().as_secs_f64() * 1000.0;
        let (events, mut rx) = unbounded_channel();
        let (halts, _) = broadcast::channel(4);
        let log = Arc::<Mutex<Vec<NewQso>>>::default();
        let worked = Arc::<Mutex<Vec<String>>>::default();
        let contest = Arc::<Mutex<String>>::default();
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let file = format!("shackhub-ft8-{}-{n}.json", std::process::id());
        let env = Env {
            levels: Book::new(&std::env::temp_dir().join(&file)),
            file: std::env::temp_dir().join(file),
            events,
            halts: halts.clone(),
            clock: Arc::new(clock),
            log: {
                let log = log.clone();
                Arc::new(move |_, q| {
                    let log = log.clone();
                    Box::pin(async move {
                        log.lock().unwrap().push(q);
                        Ok(("logged".into(), true))
                    })
                })
            },
            contest: {
                let contest = contest.clone();
                Arc::new(move || contest.lock().unwrap().clone())
            },
            worked: {
                let worked = worked.clone();
                Arc::new(move |_, call, _| {
                    let yes = worked.lock().unwrap().contains(&call);
                    Box::pin(async move { yes })
                })
            },
        };
        let state = Arc::new(Mutex::new(BTreeMap::from([
            (
                "radio.sdr.rx1.vfo.a.freq".to_string(),
                Value::Number(14_074_000.0),
            ),
            ("radio.sdr.rx1.mode".to_string(), Value::Text("DIGU".into())),
        ])));
        let sent = Arc::<Mutex<Vec<(i64, f64)>>>::default();
        {
            let (state, sent) = (state.clone(), sent.clone());
            tokio::spawn(async move {
                let mut on_air = None;
                while let Some(e) = rx.recv().await {
                    match e {
                        Event::Api(ApiRequest::GetState(r)) => {
                            let _ = r.send(state.lock().unwrap().clone());
                        }
                        Event::Play(p) => {
                            let period = (clock() / 15_000.0).floor() as i64;
                            sent.lock().unwrap().push((period, p.ms));
                            let (stop, stopped) = oneshot::channel::<()>();
                            on_air = Some(stop);
                            tokio::spawn(async move {
                                let end = tokio::time::sleep(Duration::from_millis(p.ms as u64));
                                tokio::select! {
                                    _ = end => { let _ = p.done.send(Ok(())); }
                                    _ = stopped => {}
                                }
                            });
                        }
                        Event::StopPlay(_) => on_air = None,
                        _ => {}
                    }
                }
                drop(on_air);
            });
        }
        World {
            op: Operators::default().of("sdr", || env),
            start,
            log,
            state,
            sent,
            band: broadcast::channel(8).0,
            halts,
            worked,
            contest,
            ears: None,
        }
    }

    fn settings() -> Settings {
        Settings {
            hz: 1500.0,
            most: 1,
            ..Default::default()
        }
    }

    impl World {
        async fn at(&self, ms: u64) {
            tokio::time::sleep_until(self.start + Duration::from_millis(ms)).await;
        }

        async fn command(&self, c: Command, settings: Settings) {
            let start = || Start {
                me: Ok(Station {
                    call: "DL1ABC".into(),
                    grid: "JN58".into(),
                }),
                mode: Mode::Ft8,
                settings,
                decodes: Watching {
                    items: self.band.subscribe(),
                    says: watch::channel("".into()).1,
                },
                late: VecDeque::new(),
                last: None,
                ears: self.ears.clone(),
            };
            self.op.command(c, start).await;
        }

        /// What is heard in a period, told near its end.
        async fn period(&self, i: u64, texts: &[&str]) {
            self.at(i * 15_000 + 14_600).await;
            self.op.seen();
            let list = texts.iter().map(|t| Decode {
                hz: 700.0,
                dt: 0.1,
                snr: -8,
                text: t.to_string(),
                heard: Heard::parse(t),
            });
            let _ = self.band.send(Arc::new(Decodes {
                mode: Mode::Ft8,
                start: T0 + i as i64 * 15_000,
                dial: Some(14_074_000.0),
                took_ms: 1,
                list: list.collect(),
            }));
        }

        /// What is on air in the middle of a period.
        async fn on_air(&self, i: u64) -> Vec<String> {
            self.at(i * 15_000 + 7_000).await;
            self.op.seen();
            self.op.status.borrow().sending.clone()
        }

        fn says(&self) -> String {
            self.op.status.borrow().says.clone()
        }
    }

    fn answer(text: &str, period: i64) -> Command {
        Command::Answer {
            text: text.into(),
            snr: -5,
            start: T0 + period * 15_000,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_whole_qso_with_logging() {
        let w = world();
        w.at(14_700).await;
        let set = Settings {
            auto_log: true,
            to: vec![Target {
                endpoint: "log".into(),
                account: "".into(),
                station: 0,
            }],
            ..settings()
        };
        w.command(answer("CQ K1XYZ FN42", 0), set).await;
        assert_eq!(w.on_air(1).await, ["K1XYZ DL1ABC JN58"]);
        w.period(2, &["DL1ABC K1XYZ -12"]).await;
        assert_eq!(w.on_air(3).await, ["K1XYZ DL1ABC R-08"]);
        w.period(4, &["DL1ABC K1XYZ RR73"]).await;
        assert_eq!(w.on_air(5).await, ["K1XYZ DL1ABC 73"]);
        assert!(w.on_air(7).await.is_empty());
        assert!(!w.op.status.borrow().active);
        let log = w.log.lock().unwrap();
        let q = &log[0];
        assert_eq!((q.call.as_str(), q.freq), ("K1XYZ", 14_075_500));
        assert_eq!((q.rst_sent.as_str(), q.rst_rcvd.as_str()), ("-08", "-12"));
        assert_eq!((q.mode.as_str(), q.grid.as_str()), ("FT8", "FN42"));
        assert!(q.age_s > q.ended_s && q.age_s < 65.0, "{q:?}");
        assert!(w.op.status.borrow().done.is_empty());
        // From the start of the period to the end of the signal.
        let sent = w.sent.lock().unwrap();
        assert_eq!(sent.len(), 3);
        for (p, ms) in sent.iter() {
            assert_eq!(p.rem_euclid(2), 1);
            assert!((13_100.0..13_500.0).contains(ms), "{ms}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_contest_with_locators() {
        let w = world();
        *w.contest.lock().unwrap() = "ARRL-DIGI".into();
        let set = Settings {
            auto_log: true,
            auto_cq: true,
            most: 3,
            to: vec![Target {
                endpoint: "log".into(),
                account: "".into(),
                station: 0,
            }],
            ..settings()
        };
        // Nothing runs by itself.
        w.at(100).await;
        w.command(Command::Set { set: set.clone() }, set.clone())
            .await;
        w.at(1_000).await;
        assert!(w.says().contains("the contest wants you"), "{}", w.says());
        assert!(!w.op.status.borrow().active);

        let set = Settings {
            auto_cq: false,
            ..set
        };
        w.at(14_700).await;
        w.command(Command::Cq, set.clone()).await;
        assert_eq!(w.on_air(1).await, ["CQ TEST DL1ABC JN58"]);
        // Two call: one gets an answer, the operator chooses when the other does.
        w.period(2, &["DL1ABC F5BB JN18", "DL1ABC K1XYZ FN42"])
            .await;
        let first = w.on_air(3).await;
        assert_eq!(first, ["K1XYZ DL1ABC R JN58"]);
        w.period(4, &["DL1ABC K1XYZ RR73"]).await;
        assert!(w.on_air(5).await.is_empty());
        w.period(6, &[]).await;
        w.at(7 * 15_000 - 300).await;
        w.command(answer("CQ TEST F5BB JN18", 6), set).await;
        assert_eq!(w.on_air(7).await, ["F5BB DL1ABC JN58"]);
        w.period(8, &["DL1ABC F5BB R JN18"]).await;
        assert_eq!(w.on_air(9).await, ["F5BB DL1ABC RR73"]);
        w.at(10 * 15_000).await;
        let log = w.log.lock().unwrap();
        assert_eq!(log.len(), 2);
        for (q, call, grid) in [(&log[0], "K1XYZ", "FN42"), (&log[1], "F5BB", "JN18")] {
            assert_eq!((&*q.call, &*q.contest), (call, "ARRL-DIGI"));
            assert_eq!((&*q.exch_sent, &*q.exch_rcvd), ("JN58", grid));
            assert_eq!((&*q.rst_sent, &*q.rst_rcvd, q.serial), ("-08", "", false));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn joins_a_period_that_has_begun_but_not_too_late() {
        let w = world();
        w.at(16_000).await;
        w.command(answer("CQ K1XYZ FN42", 0), settings()).await;
        w.at(16_100).await;
        assert_eq!(w.sent.lock().unwrap().len(), 1);
        assert!(w.sent.lock().unwrap()[0].1 < 12_500.0);
        w.command(Command::Halt, settings()).await;
        w.at(18_000).await;
        assert_eq!(w.says(), "Halted");
        w.command(answer("CQ K1XYZ FN42", 0), settings()).await;
        w.at(29_900).await;
        assert_eq!(w.sent.lock().unwrap().len(), 1);
        w.on_air(2).await;
        w.at(43_000).await;
        w.op.seen();
        assert_eq!(w.on_air(3).await.len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn stops_for_every_reason() {
        let begin = || async {
            let w = world();
            w.at(14_700).await;
            w.command(answer("CQ K1XYZ FN42", 0), settings()).await;
            assert_eq!(w.on_air(1).await.len(), 1);
            w
        };
        // The key for controllers, for this radio only.
        let w = begin().await;
        w.halts.send("other".into()).unwrap();
        assert!(!w.on_air(1).await.is_empty());
        w.halts.send("sdr".into()).unwrap();
        w.at(23_000).await;
        assert_eq!(w.says(), "Halted");
        assert!(w.op.status.borrow().sending.is_empty());
        // The page is gone: this message ends, but no other follows.
        let w = begin().await;
        w.at(43_900).await;
        let quiet = Arc::new(Decodes {
            mode: Mode::Ft8,
            start: T0 + 30_000,
            dial: None,
            took_ms: 1,
            list: Vec::new(),
        });
        w.band.send(quiet).unwrap();
        w.at(52_000).await;
        assert!(w.says().contains("not connected"), "{}", w.says());
        assert_eq!(w.sent.lock().unwrap().len(), 1);
        // The radio was tuned.
        let w = begin().await;
        let key = "radio.sdr.rx1.vfo.a.freq".to_string();
        w.state
            .lock()
            .unwrap()
            .insert(key, Value::Number(14_080_000.0));
        w.period(2, &[]).await;
        assert!(w.on_air(3).await.is_empty());
        assert!(w.says().contains("tuned"));
        // Nothing is heard any more.
        let w = begin().await;
        for i in 2..9 {
            w.on_air(i).await;
        }
        assert!(w.says().contains("decoded"), "{}", w.says());
        assert_eq!(w.sent.lock().unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn does_not_send_with_a_wrong_clock_or_mode() {
        let w = world();
        w.state
            .lock()
            .unwrap()
            .insert("radio.sdr.rx1.mode".into(), Value::Text("LSB".into()));
        w.at(14_700).await;
        w.command(answer("CQ K1XYZ FN42", 0), settings()).await;
        assert!(w.on_air(1).await.is_empty());
        assert!(w.says().contains("USB"));
        let start = || Start {
            me: Ok(Station {
                call: "DL1ABC".into(),
                grid: "JN58".into(),
            }),
            mode: Mode::Ft8,
            settings: settings(),
            decodes: Watching {
                items: w.band.subscribe(),
                says: watch::channel("".into()).1,
            },
            late: VecDeque::from([1.2; 9]),
            last: None,
            ears: None,
        };
        w.op.command(Command::Cq, start).await;
        w.at(29_000).await;
        w.op.seen();
        assert!(w.on_air(2).await.is_empty());
        assert!(w.says().contains("clock"));
        assert!(w.sent.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn answers_what_another_receiver_hears() {
        let mut w = world();
        w.ears = Some("stick".into());
        let set = |k: &str, v: Value| {
            let key = format!("radio.stick.{k}");
            w.state.lock().unwrap().insert(key, v);
        };
        set("rx1.vfo.a.freq", Value::Number(14_074_000.0));
        // On its own it may be anywhere in a moment.
        w.period(0, &["CQ K1XYZ FN42"]).await;
        w.command(answer("CQ K1XYZ FN42", 0), settings()).await;
        assert!(w.on_air(1).await.is_empty());
        assert!(w.says().contains("Let it follow “sdr”"), "{}", w.says());
        set("follow", Value::Bool(true));
        set("rx1.vfo.a.freq", Value::Number(7_074_000.0));
        w.period(2, &["CQ K1XYZ FN42"]).await;
        w.command(answer("CQ K1XYZ FN42", 2), settings()).await;
        assert!(w.on_air(3).await.is_empty());
        assert!(w.says().contains("not on the same"), "{}", w.says());
        set("rx1.vfo.a.freq", Value::Number(14_074_000.0));
        w.period(4, &["CQ K1XYZ FN42"]).await;
        w.command(answer("CQ K1XYZ FN42", 4), settings()).await;
        assert_eq!(w.on_air(5).await, ["K1XYZ DL1ABC JN58"]);
    }

    #[tokio::test(start_paused = true)]
    async fn several_at_once() {
        let w = world();
        let set = Settings {
            most: 3,
            ..settings()
        };
        w.at(14_700).await;
        w.command(Command::Cq, set).await;
        assert_eq!(w.on_air(1).await, ["CQ DL1ABC JN58"]);
        let calls = ["DL1ABC K1XYZ FN42", "DL1ABC G4AAA IO91", "K1XYZ W1AW -3"];
        w.period(2, &calls).await;
        let mut got = w.on_air(3).await;
        got.sort();
        assert_eq!(got, ["G4AAA DL1ABC -08", "K1XYZ DL1ABC -08"]);
        let hz: Vec<f32> = w.op.status.borrow().qsos.iter().map(|q| q.hz).collect();
        assert_eq!(hz, [1500.0, 1560.0]);
        // Each goes its own way.
        w.period(4, &["DL1ABC G4AAA R-01"]).await;
        let mut got = w.on_air(5).await;
        got.sort();
        assert_eq!(got, ["G4AAA DL1ABC RR73", "K1XYZ DL1ABC -08"]);
        w.period(6, &["DL1ABC K1XYZ R-02"]).await;
        assert_eq!(w.on_air(7).await, ["K1XYZ DL1ABC RR73"]);
        w.period(8, &[]).await;
        assert!(w.on_air(9).await.is_empty());
        assert_eq!(w.op.status.borrow().done.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn automatic_calls_and_cq() {
        let w = world();
        w.worked.lock().unwrap().push("G4AAA".into());
        let set = Settings {
            auto_cq: true,
            auto_call: true,
            to: vec![Target {
                endpoint: "log".into(),
                account: "a".into(),
                station: 1,
            }],
            ..settings()
        };
        w.at(1_000).await;
        w.command(Command::Set { set: set.clone() }, set.clone())
            .await;
        // Not the one in the log, nor a CQ for others.
        let cqs = ["CQ G4AAA IO91", "CQ DX JA1XX PM95", "CQ K1XYZ FN42"];
        w.period(0, &cqs).await;
        assert_eq!(w.on_air(1).await, ["K1XYZ DL1ABC JN58"]);
        w.period(2, &["DL1ABC K1XYZ -12"]).await;
        w.period(4, &["DL1ABC K1XYZ RR73"]).await;
        assert_eq!(w.on_air(5).await, ["K1XYZ DL1ABC 73"]);
        // It is worked now: a CQ instead.
        w.period(6, &["CQ K1XYZ FN42"]).await;
        assert_eq!(w.on_air(7).await, ["CQ DL1ABC JN58"]);
        // Someone new calls CQ: that is better than calling oneself.
        w.period(8, &["CQ F5BB JN18"]).await;
        assert_eq!(w.on_air(9).await, ["F5BB DL1ABC JN58"]);
        for i in (10..22).step_by(2) {
            w.period(i, &["CQ F5BB JN18"]).await;
        }
        // It never answered, and is left alone.
        assert_eq!(w.on_air(21).await, ["CQ DL1ABC JN58"]);
        // Nobody is there for half an hour.
        for i in (22..124).step_by(2) {
            w.period(i, &[]).await;
        }
        w.at(125 * 15_000).await;
        assert!(w.says().contains("30 minutes"), "{}", w.says());
        assert!(!w.op.status.borrow().active);
        assert_eq!((w.op.status.borrow().said - T0) / 60_000, 30);
        // Longer, if chosen.
        let mut set = set;
        (set.alone, set.auto_call) = (60, false);
        set.calls = 2;
        w.command(Command::Set { set: set.clone() }, set.clone())
            .await;
        let begins = T0 + 125 * 15_000;
        w.period(126, &[]).await;
        assert_eq!(w.op.status.borrow().until, begins + 60 * 60_000);
        // Two calls are enough, if chosen.
        set.auto_call = true;
        w.command(Command::Set { set: set.clone() }, set.clone())
            .await;
        let begins = (w.op.env.clock)() as i64;
        for (i, want) in [(128, "W1AW"), (130, "W1AW"), (132, "CQ")] {
            w.period(i, &["CQ W1AW FN31"]).await;
            assert!(w.on_air(i + 1).await[0].starts_with(want));
        }
        assert_eq!(w.op.status.borrow().until, begins + 60 * 60_000);
        for i in (134..364).step_by(2) {
            w.period(i, &[]).await;
        }
        assert!(w.op.status.borrow().active);
        for i in (364..368).step_by(2) {
            w.period(i, &[]).await;
        }
        w.at(369 * 15_000).await;
        assert!(w.says().contains("an hour"), "{}", w.says());
        assert_eq!(w.op.status.borrow().until, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_cq_in_the_chosen_periods() {
        // By hand: the next period would be the first one, an odd one.
        for (slot, first) in [(None, 1), (Some(1), 1), (Some(0), 2)] {
            let w = world();
            w.at(14_000).await;
            let set = Settings {
                cq_slot: slot,
                ..settings()
            };
            w.command(Command::Cq, set).await;
            for i in 1..5 {
                let sends = i % 2 == first % 2;
                assert_eq!(!w.on_air(i).await.is_empty(), sends, "{slot:?} {i}");
                if !sends {
                    w.period(i, &[]).await;
                }
            }
            assert_eq!(w.op.status.borrow().slot, Some(first as i64 % 2));
        }
        // Auto CQ too. An answer goes where it has to, and then it is back.
        let w = world();
        let mut set = Settings {
            auto_cq: true,
            cq_slot: Some(0),
            ..settings()
        };
        w.at(1_000).await;
        w.command(Command::Set { set: set.clone() }, set.clone())
            .await;
        w.period(0, &[]).await;
        assert!(w.on_air(1).await.is_empty());
        w.period(1, &[]).await;
        assert_eq!(w.on_air(2).await, ["CQ DL1ABC JN58"]);
        w.period(3, &[]).await;
        w.at(4 * 15_000 - 200).await;
        w.command(answer("CQ K1XYZ FN42", 2), set.clone()).await;
        assert!(w.on_air(4).await.is_empty());
        w.period(4, &[]).await;
        assert_eq!(w.on_air(5).await, ["K1XYZ DL1ABC JN58"]);
        w.period(6, &["DL1ABC K1XYZ -12"]).await;
        assert_eq!(w.on_air(7).await, ["K1XYZ DL1ABC R-08"]);
        w.period(8, &["DL1ABC K1XYZ RR73"]).await;
        assert_eq!(w.on_air(9).await, ["K1XYZ DL1ABC 73"]);
        w.period(10, &[]).await;
        w.period(11, &[]).await;
        assert_eq!(w.on_air(12).await, ["CQ DL1ABC JN58"]);
        // Chosen anew while it calls.
        set.cq_slot = Some(1);
        w.period(13, &[]).await;
        w.command(Command::Set { set: set.clone() }, set).await;
        w.period(14, &[]).await;
        assert_eq!(w.on_air(15).await, ["CQ DL1ABC JN58"]);
    }

    #[tokio::test(start_paused = true)]
    async fn another_page_changes_nothing_that_runs() {
        let w = world();
        let set = Settings {
            auto_cq: true,
            ..settings()
        };
        w.at(1_000).await;
        w.command(Command::Set { set: set.clone() }, set).await;
        w.period(0, &[]).await;
        assert_eq!(w.on_air(1).await, ["CQ DL1ABC JN58"]);
        let open = Command::Open { set: settings() };
        w.command(open, settings()).await;
        w.period(2, &[]).await;
        assert_eq!(w.on_air(3).await, ["CQ DL1ABC JN58"]);
        assert!(w.op.status.borrow().auto_cq);
        // Switched off, on whichever page: the CQ under way goes on.
        w.command(Command::Set { set: settings() }, settings())
            .await;
        w.at(3 * 15_000 + 8_000).await;
        assert!(!w.op.status.borrow().auto_cq);
        assert!(w.op.status.borrow().active);
    }

    #[tokio::test(start_paused = true)]
    async fn late_answers_and_a_pause_after_each_qso() {
        let w = world();
        let set = Settings {
            auto_cq: true,
            auto_call: true,
            ..settings()
        };
        w.at(1_000).await;
        w.command(Command::Set { set: set.clone() }, set.clone())
            .await;
        w.period(0, &["CQ K1XYZ FN42"]).await;
        assert_eq!(w.on_air(1).await, ["K1XYZ DL1ABC JN58"]);
        // It takes someone else first.
        w.period(2, &["F5BB K1XYZ -03", "CQ G4AAA IO91"]).await;
        assert_eq!(w.on_air(3).await, ["G4AAA DL1ABC JN58"]);
        // There is no room for it yet.
        let both = ["DL1ABC G4AAA -01", "DL1ABC K1XYZ -12"];
        w.period(4, &both).await;
        assert_eq!(w.on_air(5).await, ["G4AAA DL1ABC R-08"]);
        w.period(6, &["DL1ABC G4AAA RR73"]).await;
        assert_eq!(w.on_air(7).await, ["G4AAA DL1ABC 73"]);
        // What is heard while we send tells nothing.
        w.period(7, &[]).await;
        assert!(w.on_air(8).await.is_empty());
        // Now it gets its answer, though it was not heard again.
        w.period(8, &[]).await;
        assert_eq!(w.on_air(9).await, ["K1XYZ DL1ABC R-08"]);
        w.period(10, &["DL1ABC K1XYZ RR73"]).await;
        assert_eq!(w.on_air(11).await, ["K1XYZ DL1ABC 73"]);
        assert_eq!(w.op.status.borrow().done.len(), 2);
        // A report instead of a locator, from someone new.
        w.period(12, &["DL1ABC W1AW -05"]).await;
        assert_eq!(w.on_air(13).await, ["W1AW DL1ABC R-08"]);
        // Given up by the operator: it stays so.
        let drop = Command::Drop {
            call: "W1AW".into(),
        };
        w.command(drop, set).await;
        w.period(14, &["DL1ABC W1AW -05"]).await;
        assert_eq!(w.on_air(15).await, ["CQ DL1ABC JN58"]);
        // Nor is this a call, but a decoding error.
        w.period(16, &["DL1ABC JA1XX R PM95"]).await;
        assert_eq!(w.on_air(17).await, ["CQ DL1ABC JN58"]);
        // Someone calls while another one has not answered yet, and goes first.
        w.period(18, &["CQ OE1AA JN88"]).await;
        assert_eq!(w.on_air(19).await, ["OE1AA DL1ABC JN58"]);
        w.period(20, &["CQ OE1AA JN88", "DL1ABC S51AA -11"]).await;
        assert_eq!(w.on_air(21).await, ["S51AA DL1ABC R-08"]);
        w.period(22, &["DL1ABC S51AA RR73"]).await;
        assert_eq!(w.on_air(23).await, ["S51AA DL1ABC 73"]);
        // Nobody else hears the one that is called: three times are enough.
        w.period(24, &["CQ F5BB JN18"]).await;
        assert_eq!(w.on_air(25).await, ["F5BB DL1ABC JN58"]);
        w.period(26, &[]).await;
        w.period(28, &[]).await;
        assert_eq!(w.on_air(29).await, ["F5BB DL1ABC JN58"]);
        w.period(30, &[]).await;
        assert_eq!(w.on_air(31).await, ["CQ DL1ABC JN58"]);
    }

    #[tokio::test(start_paused = true)]
    async fn contacts_survive_a_restart_and_a_halt() {
        let w = world();
        w.at(14_700).await;
        w.command(answer("DL1ABC K1XYZ FN42", 0), settings()).await;
        assert_eq!(w.on_air(1).await, ["K1XYZ DL1ABC -05"]);
        w.period(2, &["DL1ABC K1XYZ R-12"]).await;
        assert_eq!(w.on_air(3).await, ["K1XYZ DL1ABC RR73"]);
        w.command(Command::Halt, settings()).await;
        w.at(54_000).await;
        let done = w.op.status.borrow().done.clone();
        assert_eq!(done.len(), 1);
        assert!(done[0].why.contains("RR73"));
        // ShackHub starts again.
        let again = Operators::default().of("sdr", || w.op.env.clone());
        assert_eq!(again.status.borrow().done[0].contact, done[0].contact);
        again.log(done[0].id, Vec::new(), None).await;
        assert_eq!(again.status.borrow().done[0].why, NO_LOG);
        let to = Target {
            endpoint: "log".into(),
            account: "".into(),
            station: 0,
        };
        let edit = Edit {
            grid: "FN42AB".into(),
            sent: -6,
            rcvd: -12,
            name: "Max".into(),
            comment: "100 W".into(),
        };
        // Pressed twice.
        tokio::join!(
            again.log(done[0].id, vec![to.clone()], Some(edit)),
            again.log(done[0].id, vec![to], None)
        );
        assert_eq!(w.log.lock().unwrap().len(), 1);
        let q = w.log.lock().unwrap()[0].clone();
        assert_eq!((q.grid.as_str(), q.rst_sent.as_str()), ("FN42AB", "-06"));
        assert_eq!((q.name.as_str(), q.comment.as_str()), ("Max", "100 W"));
        assert_eq!(again.status.borrow().says, "K1XYZ: logged");
        let logged = again.status.borrow().logged.clone();
        assert_eq!(logged.len(), 1);
        assert!(logged[0].ok && logged[0].id == done[0].id);
        assert_eq!((logged[0].sent, logged[0].says.as_str()), (-6, "logged"));
        assert!(!w.op.env.file.exists());
    }

    #[test]
    fn writes_every_callsign_the_mode_can_carry() {
        let me = |call: &str| Station {
            call: call.into(),
            grid: "JN58".into(),
        };
        let first = |me: &Station, text| {
            let q = Qso::answer(me, text, -8, 0).unwrap();
            sound(Mode::Ft8, &q.message().unwrap(), 1500.0, 0.5).map(|s| s.0)
        };
        let dl = me("DL1ABC");
        assert_eq!(
            first(&dl, "CQ K1XYZ/P FN42").unwrap(),
            "K1XYZ/P DL1ABC JN58"
        );
        let ea8 = "EA8/DL5AA DL1ABC";
        assert!(first(&dl, "CQ EA8/DL5AA").unwrap().starts_with(ea8));
        for (text, want) in [
            ("<DL1ABC> EA8/DL5AA", "EA8/DL5AA DL1ABC -08"),
            ("<DL1ABC> EA8/DL5AA -03", "EA8/DL5AA DL1ABC R-08"),
        ] {
            assert_eq!(first(&dl, text).unwrap(), want);
        }
        let away = me("EA8/DL1ABC");
        assert!(first(&away, "CQ K1XYZ FN42").is_ok());
        assert!(first(&away, "<EA8/DL1ABC> K1XYZ -03").is_ok());
        let cq = Qso::cq(&away).message().unwrap();
        let got = sound(Mode::Ft8, &cq, 1500.0, 0.5).unwrap();
        assert_eq!(got.0, "CQ EA8/DL1ABC");
        assert!(carries(Mode::Ft8, &away, "K1XYZ") && carries(Mode::Ft8, &dl, "OE/DL5AA"));
        assert!(!carries(Mode::Ft8, &away, "OE/DL5AA"));
    }
}
