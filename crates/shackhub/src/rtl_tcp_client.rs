// SPDX-License-Identifier: GPL-3.0-or-later
//! Receives from an `rtl_tcp` server. Such a server takes one client only, so
//! everything that wants the signal gets it from here. It is connected only
//! while something does: 5 MB a second would be a lot for nothing, and other
//! programs can have the stick meanwhile. A HackRF on this computer looks like
//! such a server too (`hackrf.rs`). Keys are listed in
//! `shackhub_core::rtl_tcp`.

use crate::endpoint_util::{drain, Batch, Reporter};
use crate::live_stream::{Feed, Says, CONNECTING};
use crate::runtime::{EndpointCmd, Event};
use crate::spectrum_stream::IqUse;
use shackhub_core::demod::Listen;
use shackhub_core::rtl_tcp::{hello, Samples, Stick, HELLO};
use shackhub_core::spectrum::Complex32;
use shackhub_core::state::Value;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::{broadcast, watch, Notify};
use tokio::time::{timeout, Instant};

/// Blocks a second.
const BLOCKS: usize = 40;
/// What comes so soon after tuning is still from before.
const SETTLE: Duration = Duration::from_millis(250);
/// So long the connection stays when nobody needs it any more, e.g. while a
/// page is loaded again.
const LINGER: Duration = Duration::from_secs(5);
const START: f64 = 7_100_000.0;
const MOST_SQUELCH: f64 = 40.0;

/// A moment of the signal.
pub struct Block {
    pub rate: u32,
    pub center: f64,
    pub dial: f64,
    pub samples: Vec<Complex32>,
}

struct Signal {
    blocks: broadcast::Sender<Arc<Block>>,
    /// Why there is nothing; empty while it comes.
    says: watch::Sender<Says>,
    wanted: Notify,
    /// Kept when the profile is loaded again: then the engine knows what is
    /// tuned to and does not tell it again.
    dial: Mutex<Option<f64>>,
    mode: Mutex<Option<String>>,
    /// How its sound is made.
    listen: Mutex<Listen>,
}

/// The signals of all receivers, by the name of the endpoint.
#[derive(Clone, Default)]
pub struct Signals(Arc<Mutex<HashMap<String, Arc<Signal>>>>);

impl Signals {
    fn of(&self, name: &str) -> Arc<Signal> {
        let mut all = self.0.lock().unwrap();
        let new = || {
            Arc::new(Signal {
                blocks: broadcast::channel(BLOCKS).0,
                says: watch::channel(CONNECTING.into()).0,
                wanted: Notify::new(),
                dial: Mutex::new(None),
                mode: Mutex::new(None),
                listen: Mutex::new(Listen::new("", 0.0)),
            })
        };
        all.entry(name.to_string()).or_insert_with(new).clone()
    }

    /// How the sound of the receiver `name` is made now.
    pub fn listening(&self, name: &str) -> impl Fn() -> Listen + Send + 'static {
        let signal = self.of(name);
        move || *signal.listen.lock().unwrap()
    }
}

/// Hand the signal of the receiver `name` to `user` while someone watches.
pub async fn stream<S, T, U>(feed: Feed<S, T>, signals: Signals, name: String, mut user: U)
where
    S: Clone + Eq + Hash,
    T: Clone,
    U: IqUse<T>,
{
    let signal = signals.of(&name);
    let mut blocks = signal.blocks.subscribe();
    let mut says = signal.says.subscribe();
    signal.wanted.notify_one();
    says.mark_changed();
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    loop {
        tokio::select! {
            b = blocks.recv() => match b {
                Ok(b) => {
                    if let Some(item) = user.push(b.rate, &b.samples, b.center, Some(b.dial)) {
                        feed.say(user.says());
                        feed.send(item);
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            },
            Ok(()) = says.changed() => {
                let s = says.borrow_and_update().clone();
                if !s.is_empty() {
                    feed.say(s);
                }
            }
            _ = tick.tick() => {
                if feed.unwatched() {
                    return;
                }
            }
        }
    }
}

pub struct Config {
    /// None: a HackRF at the USB of this computer.
    pub address: Option<String>,
    pub stick: Stick,
    pub gain_db: Option<f64>,
    pub follow: bool,
}

struct Client {
    cfg: Config,
    rep: Reporter,
    signal: Arc<Signal>,
    dial: Option<f64>,
    center: Option<f64>,
    gain: Option<f64>,
    listen: Option<Listen>,
    hold: bool,
}

/// What a change means for the stick.
#[derive(Default)]
struct Todo {
    tune: bool,
    gain: bool,
}

impl Client {
    fn tune(&mut self, hz: f64) -> bool {
        let (from, to) = self.cfg.stick.limits();
        let hz = hz.clamp(from, to).round();
        self.dial = Some(hz);
        *self.signal.dial.lock().unwrap() = self.dial;
        let c = self.cfg.stick.center(hz, self.center);
        let moved = self.center.replace(c) != Some(c);
        self.rep.state("rx1.vfo.a.freq", Value::Number(hz));
        self.fit();
        if moved {
            self.rep.state("rx1.dds", Value::Number(c));
        }
        moved
    }

    fn mode(&mut self, mode: String) {
        self.rep.state("rx1.mode", Value::Text(mode.clone()));
        *self.signal.mode.lock().unwrap() = Some(mode);
        self.fit();
    }

    /// Another kind of sound brings its own filter.
    fn fit(&mut self) {
        let Some(mode) = self.signal.mode.lock().unwrap().clone() else {
            return;
        };
        let now = *self.signal.listen.lock().unwrap();
        let new = Listen {
            nr: now.nr,
            squelch: now.squelch,
            ..Listen::new(&mode, self.dial.unwrap_or_default())
        };
        if self.listen.map(|l| l.kind) != Some(new.kind) {
            self.hear(new);
        }
    }

    fn hear(&mut self, l: Listen) {
        self.listen = Some(l);
        *self.signal.listen.lock().unwrap() = l;
        self.rep.state("rx1.filter.low", Value::Number(l.low));
        self.rep.state("rx1.filter.high", Value::Number(l.high));
    }

    fn show_sound(&self) {
        let l = *self.signal.listen.lock().unwrap();
        self.rep.state("rx1.nr", Value::Bool(l.nr));
        self.rep
            .state("rx1.squelch", Value::Number(l.squelch.into()));
    }

    fn show_gain(&self) {
        let v = self.gain.map_or(Value::Text("auto".into()), Value::Number);
        self.rep.state("rx1.gain_db", v);
    }

    fn take(&mut self, batch: Batch) -> Todo {
        let mut todo = Todo::default();
        for (key, value) in batch.sets {
            let Some(suffix) = self.rep.suffix(&key).map(str::to_string) else {
                continue;
            };
            match suffix.as_str() {
                "rx1.vfo.a.freq" => {
                    if let Some(hz) = value.as_f64().filter(|hz| hz.is_finite()) {
                        todo.tune |= self.tune(hz);
                    }
                }
                "rx1.gain_db" => {
                    let db = match &value {
                        Value::Text(t) if t.eq_ignore_ascii_case("auto") => None,
                        v => v.as_f64(),
                    };
                    self.gain = self.cfg.stick.set_gain(db);
                    self.show_gain();
                    todo.gain = true;
                }
                "rx1.hold" => {
                    self.hold = value.as_bool();
                    self.rep.state(&suffix, value);
                }
                "follow" => {
                    // Nobody says when that radio stops transmitting.
                    if !value.as_bool() {
                        self.hold = false;
                        self.rep.state("rx1.hold", Value::Bool(false));
                    }
                    self.rep.state(&suffix, value);
                }
                "rx1.mode" => self.mode(value.to_string()),
                "rx1.nr" => {
                    self.signal.listen.lock().unwrap().nr = value.as_bool();
                    self.show_sound();
                }
                "rx1.squelch" => {
                    let db = value.as_f64().filter(|db| db.is_finite()).unwrap_or(0.0);
                    let db = db.clamp(0.0, MOST_SQUELCH).round() as f32;
                    self.signal.listen.lock().unwrap().squelch = db;
                    self.show_sound();
                }
                "rx1.filter.low" | "rx1.filter.high" => {
                    let now = self.listen.map(|_| *self.signal.listen.lock().unwrap());
                    let now = now.zip(value.as_f64());
                    let new = now.and_then(|(l, hz)| match suffix.ends_with("low") {
                        true => l.with_edges(hz, l.high),
                        false => l.with_edges(l.low, hz),
                    });
                    if let Some(l) = new {
                        self.hear(l);
                    }
                }
                _ => {}
            }
        }
        todo
    }

    fn wanted(&self) -> bool {
        self.signal.blocks.receiver_count() > 0
    }

    fn say(&self, s: impl Into<Says>) {
        let s = s.into();
        self.signal.says.send_if_modified(|now| {
            let new = *now != s;
            *now = s;
            new
        });
    }

    async fn connect(&self) -> Result<(Stream, &'static str), String> {
        open(self.cfg.address.as_deref()).await
    }

    async fn wait(&mut self, cmds: &mut UnboundedReceiver<EndpointCmd>, long: Duration) -> bool {
        tokio::select! {
            c = cmds.recv() => {
                let Some(c) = c else { return false };
                let batch = drain(Some(c), cmds);
                self.take(batch);
            }
            _ = self.signal.wanted.notified() => {}
            _ = tokio::time::sleep(long) => {}
        }
        true
    }

    /// Until nobody needs it any more.
    async fn session(
        &mut self,
        stream: Stream,
        cmds: &mut UnboundedReceiver<EndpointCmd>,
    ) -> std::io::Result<()> {
        let stick = self.cfg.stick.clone();
        let (mut r, mut w) = tokio::io::split(stream);
        w.write_all(&stick.start()).await?;
        w.write_all(&stick.gain(self.gain)).await?;
        if let Some(c) = self.center {
            w.write_all(&stick.tune(c)).await?;
        }
        let mut quiet_until = Instant::now() + SETTLE;
        let mut samples = Samples::default();
        let mut buf = vec![0u8; stick.rate as usize * 2 / BLOCKS];
        let mut filled = 0;
        let mut needed = Instant::now();
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        let mut heard = Instant::now();
        loop {
            tokio::select! {
                n = r.read(&mut buf[filled..]) => {
                    let n = n?;
                    if n == 0 {
                        return Err(std::io::ErrorKind::UnexpectedEof.into());
                    }
                    heard = Instant::now();
                    filled += n;
                    if filled < buf.len() {
                        continue;
                    }
                    filled = 0;
                    let all = samples.read(&buf);
                    let (Some(center), Some(dial)) = (self.center, self.dial) else {
                        self.say("The receiver has no frequency yet");
                        continue;
                    };
                    if self.hold {
                        self.say("Paused while the radio transmits");
                        continue;
                    }
                    if Instant::now() < quiet_until {
                        continue;
                    }
                    self.say("");
                    let _ = self.signal.blocks.send(Arc::new(Block {
                        rate: stick.true_rate(),
                        center,
                        dial,
                        samples: all,
                    }));
                }
                c = cmds.recv() => {
                    let Some(c) = c else { return Ok(()) };
                    let batch = drain(Some(c), cmds);
                    let todo = self.take(batch);
                    if let (true, Some(c)) = (todo.tune, self.center) {
                        w.write_all(&stick.tune(c)).await?;
                        quiet_until = Instant::now() + SETTLE;
                    }
                    if todo.gain {
                        w.write_all(&stick.gain(self.gain)).await?;
                    }
                }
                _ = tick.tick() => {
                    if let Some((db, over)) = samples.level() {
                        self.rep.state("rx1.level", Value::Number(db));
                        self.rep.state("rx1.overload", Value::Bool(over));
                    }
                    if heard.elapsed() > Duration::from_secs(5) {
                        return Err(std::io::Error::other("it sends nothing"));
                    }
                    if self.wanted() {
                        needed = Instant::now();
                    } else if needed.elapsed() > LINGER {
                        return Ok(());
                    }
                }
            }
        }
    }
}

pub trait Duplex: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Duplex for T {}
pub type Stream = Box<dyn Duplex>;

/// Connect, and check that it is an rtl_tcp server. Also gives its tuner.
/// Without an address: to the HackRF at this computer.
pub async fn open(address: Option<&str>) -> Result<(Stream, &'static str), String> {
    let Some(address) = address else {
        let s = crate::hackrf::local().await?;
        return greet(Box::new(s), "the HackRF").await;
    };
    let s = timeout(Duration::from_secs(5), TcpStream::connect(address))
        .await
        .map_err(|_| format!("cannot connect to rtl_tcp at {address}: no answer"))?
        .map_err(|e| {
            let hint = crate::probe::hint(&e);
            format!("cannot connect to rtl_tcp at {address}: {e}{hint}")
        })?;
    let _ = s.set_nodelay(true);
    greet(Box::new(s), &format!("rtl_tcp at {address}")).await
}

async fn greet(mut s: Stream, what: &str) -> Result<(Stream, &'static str), String> {
    let mut b = [0; HELLO];
    match timeout(Duration::from_secs(3), s.read_exact(&mut b)).await {
        // It lets a second client connect, and says nothing.
        Err(_) => Err(format!(
            "cannot use {what}: it does not answer. Does another program use the receiver?"
        )),
        Ok(Err(e)) => Err(format!("cannot use {what}: {e}")),
        Ok(Ok(_)) => match hello(&b) {
            Some(tuner) => Ok((s, tuner)),
            None => Err(format!("cannot use {what}: this is no rtl_tcp server")),
        },
    }
}

pub async fn run(
    name: String,
    cfg: Config,
    signals: Signals,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let signal = signals.of(&name);
    let dial = *signal.dial.lock().unwrap();
    let mut c = Client {
        rep: Reporter::new(&name, "radio", events),
        gain: cfg.stick.set_gain(cfg.gain_db),
        cfg,
        signal,
        dial: None,
        center: None,
        listen: None,
        hold: false,
    };
    c.say(CONNECTING);
    // A radio it goes along with says where to listen. A frequency of its own
    // would tune that radio.
    match dial {
        Some(hz) => {
            c.tune(hz);
        }
        None if !c.cfg.follow => {
            c.tune(START);
            c.mode("LSB".into());
        }
        None => {}
    }
    let mode = c.signal.mode.lock().unwrap().clone();
    if let (Some(mode), None) = (mode, c.listen) {
        c.mode(mode);
    }
    c.show_gain();
    c.show_sound();
    c.rep.state("rx1.hold", Value::Bool(false));
    if c.cfg.follow {
        c.rep.state("follow", Value::Bool(true));
    }
    // Once at the start, to see whether it is there.
    let mut look = true;
    let mut last = String::new();
    loop {
        if !look && !c.wanted() {
            if !c.wait(&mut cmds, Duration::from_secs(3600)).await {
                return;
            }
            continue;
        }
        look = false;
        match c.connect().await {
            Err(why) => {
                // Said once, not every few seconds.
                if why != last {
                    c.rep.log(&why);
                }
                let text = why[..1].to_uppercase() + &why[1..];
                c.say(text);
                last = why;
                let again = Instant::now() + Duration::from_secs(3);
                while Instant::now() < again {
                    if !c.wait(&mut cmds, again - Instant::now()).await {
                        return;
                    }
                }
                look = true;
            }
            Ok((stream, tuner)) => {
                last.clear();
                let to = match &c.cfg.address {
                    Some(a) => format!("rtl_tcp at {a}"),
                    None => "USB".into(),
                };
                // PSK Reporter leaves out what is only simulated.
                c.rep.state("info.device", Value::Text(tuner.into()));
                c.rep.log(format!("connected to {to} ({tuner})"));
                if !c.wanted() {
                    drop(stream);
                    c.rep.log("ready, connects when a panel needs it");
                    continue;
                }
                let end = c.session(stream, &mut cmds).await;
                if cmds.is_closed() {
                    return;
                }
                c.say(CONNECTING);
                match end {
                    Ok(()) => c.rep.log("ready, connects when a panel needs it"),
                    Err(e) => {
                        c.rep.log(format!("disconnected: {e}"));
                        c.say("The connection to the receiver was lost");
                        look = true;
                        if !c.wait(&mut cmds, Duration::from_secs(1)).await {
                            return;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Hub;
    use crate::spectrum_stream::{watch, Source, Streams, Tuned};
    use shackhub_core::config::HfPath;
    use tokio::net::TcpListener;
    use tokio::sync::mpsc::unbounded_channel;

    const RATE: u32 = 240_000;

    /// A server that sends a tone 30 kHz above the middle, and passes on the
    /// commands it gets. A 0 is for a new connection.
    async fn server() -> (String, UnboundedReceiver<(u8, u32)>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (tx, rx) = unbounded_channel();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let _ = tx.send((0, 0));
                s.write_all(b"RTL0\0\0\0\x05\0\0\0\x1d").await.unwrap();
                let (mut r, mut w) = s.into_split();
                let heard = tx.clone();
                tokio::spawn(async move {
                    let mut b = [0u8; 5];
                    while r.read_exact(&mut b).await.is_ok() {
                        let v = u32::from_be_bytes([b[1], b[2], b[3], b[4]]);
                        let _ = heard.send((b[0], v));
                    }
                });
                let tone: Vec<u8> = (0..2400)
                    .flat_map(|i| {
                        let a = std::f64::consts::TAU * i as f64 / 8.0;
                        [a.cos(), a.sin()].map(|x| (x * 64.0 + 127.5) as u8)
                    })
                    .collect();
                while w.write_all(&tone).await.is_ok() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        });
        (address, rx)
    }

    fn config(address: String, follow: bool) -> Config {
        Config {
            address: Some(address),
            stick: Stick {
                rate: RATE,
                ppm: 0.0,
                hf: HfPath::Direct,
                converter: None,
                hackrf: false,
            },
            gain_db: Some(20.0),
            follow,
        }
    }

    async fn next<T>(rx: &mut UnboundedReceiver<T>) -> T {
        let t = timeout(Duration::from_secs(10), rx.recv()).await;
        t.expect("in time").expect("open")
    }

    fn set(key: &str, value: Value) -> EndpointCmd {
        EndpointCmd::Set {
            key: format!("radio.stick.{key}"),
            value,
        }
    }

    #[tokio::test]
    async fn connects_only_while_someone_watches() {
        let (address, mut asked) = server().await;
        let hub = Hub::new();
        let (cmd, cmds) = unbounded_channel();
        let (ev, mut events) = unbounded_channel();
        let cfg = config(address, false);
        tokio::spawn(run("stick".into(), cfg, hub.signals(), cmds, ev));
        // It looks whether the stick is there, and leaves it alone.
        assert_eq!(next(&mut asked).await, (0, 0));
        let mut log = Vec::new();
        while log.len() < 2 {
            if let Event::Log(l) = next(&mut events).await {
                log.push(l);
            }
        }
        assert!(log[0].contains("connected to rtl_tcp"), "{log:?}");
        assert!(log[1].contains("ready"), "{log:?}");
        assert!(asked.try_recv().is_err());

        let streams = Streams::default();
        let tuned = Tuned::new(&hub, "stick", 0);
        let mut w = watch(&streams, &Source::Stick("stick".into()), tuned);
        let row = timeout(Duration::from_secs(10), w.items.recv()).await;
        assert_eq!(row.unwrap().unwrap().center, 7_100_000.0);
        let mut first = Vec::new();
        while let Ok(c) = asked.try_recv() {
            first.push(c);
        }
        assert_eq!(
            first,
            [
                (0, 0),
                (2, RATE),
                (5, 0),
                (8, 0),
                (3, 1),
                (4, 200),
                (9, 2),
                (1, 7_100_000)
            ]
        );
        // Inside of the signal nothing has to be tuned.
        cmd.send(set("rx1.vfo.a.freq", Value::Number(7_150_000.0)))
            .unwrap();
        cmd.send(set("rx1.gain_db", Value::Text("auto".into())))
            .unwrap();
        assert_eq!(next(&mut asked).await, (3, 0));
        cmd.send(set("rx1.vfo.a.freq", Value::Number(145_500_000.0)))
            .unwrap();
        assert_eq!(next(&mut asked).await, (9, 0));
        assert_eq!(next(&mut asked).await, (1, 145_500_000));
        loop {
            let row = timeout(Duration::from_secs(10), w.items.recv()).await;
            if row.unwrap().is_ok_and(|r| r.center == 145_500_000.0) {
                break;
            }
        }
        // Nothing while the radio beside it transmits.
        cmd.send(set("rx1.hold", Value::Bool(true))).unwrap();
        let paused = w.says.wait_for(|s| s.contains("transmits"));
        assert!(timeout(Duration::from_secs(5), paused).await.is_ok());
        cmd.send(set("rx1.hold", Value::Bool(false))).unwrap();
        let on = w.says.wait_for(|s| s.is_empty());
        assert!(timeout(Duration::from_secs(5), on).await.is_ok());
        drop(w);
        loop {
            if let Event::Log(l) = next(&mut events).await {
                assert!(l.contains("connected") || l.contains("ready"), "{l}");
                if l.contains("ready") {
                    break;
                }
            }
        }
        assert!(streams.is_empty());
    }

    /// It must not tune the radio it goes along with, not even at the start.
    #[tokio::test]
    async fn has_no_frequency_of_its_own_when_it_follows() {
        let (address, _asked) = server().await;
        let signals = Signals::default();
        for (known, wait) in [(None, true), (Some(14_074_000.0), false)] {
            let (cmd, cmds) = unbounded_channel();
            let (ev, mut events) = unbounded_channel();
            let cfg = config(address.clone(), true);
            let task = tokio::spawn(run("stick".into(), cfg, signals.clone(), cmds, ev));
            let mut hz = None;
            loop {
                match next(&mut events).await {
                    Event::State { key, value } if key.ends_with("vfo.a.freq") => {
                        hz = value.as_f64()
                    }
                    Event::State { key, .. } => assert!(!key.ends_with(".mode")),
                    Event::Log(l) if l.contains("ready") => break,
                    _ => {}
                }
            }
            assert_eq!(hz, known);
            // Known again after the profile was loaded again.
            if wait {
                cmd.send(set("rx1.vfo.a.freq", Value::Number(14_074_000.0)))
                    .unwrap();
                while !matches!(next(&mut events).await, Event::State { key, .. } if key.ends_with("dds"))
                {
                }
            }
            task.abort();
        }
    }
}
