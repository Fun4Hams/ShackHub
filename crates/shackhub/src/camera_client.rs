// SPDX-License-Identifier: GPL-3.0-or-later
//! Webcams (`kind: camera`), to look at antennas. ShackHub asks the camera
//! and the pages ask ShackHub, so no page needs the camera's password.
//! Pictures: a JPEG address, an MJPEG stream (its latest picture), RTSP
//! (an installed FFmpeg makes an MJPEG stream of it), or a
//! Reolink camera or recorder, or any other with ONVIF. A recorder has a channel for each camera, all
//! with one login. A camera that turns is moved only while a page keeps
//! asking for it.

mod onvif;

use crate::endpoint_util::Reporter;
use crate::runtime::{EndpointCmd, Event};
use axum::body::Bytes;
use md5::Digest;
use reqwest::{header, StatusCode};
use serde::Serialize;
use serde_json::{json, Value as Json};
use shackhub_core::config::{Camera, CameraMake};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::{oneshot, watch, Mutex};

const PATIENCE: Duration = Duration::from_secs(10);
/// FFmpeg can start only with a whole picture, and some cameras send one
/// rarely.
const START: Duration = Duration::from_secs(20);
/// Several pages share a picture that is not older.
const SHARE: Duration = Duration::from_millis(400);
/// A stream nobody looks at any more is closed.
const IDLE: Duration = Duration::from_secs(10);
/// A camera stops if nobody asks it to go on.
const MOVE: Duration = Duration::from_millis(1500);
/// So long a good picture of one camera speaks for the whole recorder.
const ALONE: Duration = Duration::from_secs(30);
/// So long no picture is asked for after a wrong password: many cameras lock
/// an account after some tries.
const LOCKED: Duration = Duration::from_secs(60);
const LARGEST: usize = 16 << 20;
/// What a camera can be told to do while a button is held.
pub const MOVES: [&str; 6] = ["left", "right", "up", "down", "zoom_in", "zoom_out"];

pub type Answer<T> = oneshot::Sender<Result<T, String>>;

#[derive(Debug)]
pub enum Ask {
    Picture {
        large: bool,
        reply: Answer<Picture>,
    },
    /// What the camera can do.
    About(Answer<About>),
    /// The cameras of a recorder.
    Cameras(Answer<Vec<Channel>>),
    /// One of `MOVES`, again and again while it shall move; or `stop`.
    Move(String, Answer<()>),
    /// Go to a stored position.
    Go(String, Answer<()>),
}

#[derive(Debug, Clone)]
pub struct Picture {
    pub kind: String,
    pub data: Bytes,
    /// From a stream: worth asking often.
    pub live: bool,
}

/// One camera of a recorder.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Channel {
    pub channel: u8,
    pub name: String,
    pub online: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct About {
    pub moves: Vec<String>,
    /// A press is one step, holding does nothing more.
    pub steps: bool,
    pub presets: Vec<String>,
}

pub async fn run(
    name: String,
    cfg: Camera,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let rep = Reporter::new(&name, "camera", events);
    let cam = match Cam::new(cfg) {
        Ok(c) => Arc::new(c),
        Err(e) => return rep.log(e),
    };
    let (go, moves) = unbounded_channel();
    let _moving = crate::endpoint_util::AbortOnDrop(tokio::spawn(steer(cam.clone(), moves)));
    let (said, mut says) = unbounded_channel::<(u8, Option<String>)>();
    // Look once, so that the overview knows whether it answers.
    let (first, tx) = (cam.clone(), said.clone());
    tokio::spawn(async move {
        let r = first.first_picture().await;
        let _ = tx.send((0, r.err()));
    });
    let mut last: Option<Option<String>> = None;
    let mut good: Option<(u8, Instant)> = None;
    loop {
        tokio::select! {
            c = cmds.recv() => match c {
                None => return,
                Some(EndpointCmd::Camera(channel, ask)) => { let ch = channel.unwrap_or(cam.cfg.channel); match ask {
                    Ask::Picture { large, reply } => {
                        let (cam, said) = (cam.clone(), said.clone());
                        tokio::spawn(async move {
                            let r = cam.picture(ch, large).await;
                            let _ = said.send((ch, r.as_ref().err().cloned()));
                            let _ = reply.send(r);
                        });
                    }
                    Ask::About(reply) => {
                        let cam = cam.clone();
                        tokio::spawn(async move {
                            let _ = reply.send(cam.about(ch).await);
                        });
                    }
                    Ask::Cameras(reply) => {
                        let cam = cam.clone();
                        tokio::spawn(async move {
                            let _ = reply.send(cam.cameras().await);
                        });
                    }
                    Ask::Move(op, reply) => { let _ = go.send((ch, Steer::Move(op), reply)); }
                    Ask::Go(to, reply) => { let _ = go.send((ch, Steer::Go(to), reply)); }
                } }
                Some(_) => {}
            },
            Some((ch, now)) = says.recv() => {
                // One camera of a recorder can be off while the others work.
                match (&now, good) {
                    (None, _) => good = Some((ch, Instant::now())),
                    (Some(_), Some((other, at))) if other != ch && at.elapsed() < ALONE => continue,
                    _ => {}
                }
                if last.as_ref() == Some(&now) {
                    continue;
                }
                match &now {
                    None => match cam.no_still.get() {
                        Some(why) => rep.log(format!(
                            "connected: the camera sends video through FFmpeg, no still pictures: {why}"
                        )),
                        None => rep.log("connected: the camera sends pictures"),
                    },
                    Some(e) => rep.log(format!("no picture: {e}")),
                }
                last = Some(now);
            },
        }
    }
}

enum Steer {
    Move(String),
    Go(String),
}

/// One after the other, so that no stop is overtaken.
async fn steer(cam: Arc<Cam>, mut asks: UnboundedReceiver<(u8, Steer, Answer<()>)>) {
    let mut moving: BTreeMap<u8, (String, Instant)> = BTreeMap::new();
    loop {
        let next = moving.iter().map(|(ch, (_, t))| (*t + MOVE, *ch)).min();
        let late = async {
            match next {
                Some((t, _)) => tokio::time::sleep_until(t.into()).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            a = asks.recv() => {
                let Some((ch, what, reply)) = a else { return };
                let r = match what {
                    Steer::Move(op) if op == "stop" => {
                        moving.remove(&ch);
                        cam.stop(ch).await
                    }
                    Steer::Move(op) if !MOVES.contains(&op.as_str()) => Err(format!("A camera does not know “{op}”")),
                    Steer::Move(op) => match moving.get_mut(&ch) {
                        Some((now, at)) if *now == op => {
                            *at = Instant::now();
                            Ok(())
                        }
                        _ => {
                            let r = cam.start(ch, &op).await;
                            moving.remove(&ch);
                            if r.is_ok() && !cam.steps() {
                                moving.insert(ch, (op, Instant::now()));
                            }
                            r
                        }
                    },
                    Steer::Go(to) => {
                        moving.remove(&ch);
                        cam.go(ch, &to).await
                    }
                };
                let _ = reply.send(r);
            }
            _ = late => {
                if let Some((_, ch)) = next {
                    moving.remove(&ch);
                    let _ = cam.stop(ch).await;
                }
            }
        }
    }
}

/// The latest picture of a stream, and when someone asked for it.
struct Stream {
    latest: watch::Receiver<Option<Result<Picture, String>>>,
    wanted: Arc<StdMutex<Instant>>,
}

type Kept = Arc<Mutex<Option<(Instant, Picture)>>>;
/// What a camera can do, and the numbers of its positions.
type Able = (About, BTreeMap<String, String>);

pub struct Cam {
    cfg: Camera,
    client: reqwest::Client,
    /// By channel, small and large.
    kept: StdMutex<BTreeMap<(u8, bool), Kept>>,
    streams: Mutex<BTreeMap<(u8, bool), Stream>>,
    /// Reolink: where it is, if it sends http on to https.
    moved: OnceLock<String>,
    /// Reolink: the token, and until when it is good.
    token: Mutex<Option<(String, Instant)>>,
    about: Mutex<BTreeMap<u8, Able>>,
    refused: StdMutex<Option<Instant>>,
    /// ONVIF: what the device has, and where its pictures are.
    view: Mutex<Option<onvif::View>>,
    ways: Mutex<BTreeMap<(u8, bool), onvif::Way>>,
    /// Why the video is needed.
    no_still: OnceLock<String>,
}

impl Drop for Cam {
    /// A Reolink camera has room for only a few logins.
    fn drop(&mut self) {
        let Some((t, _)) = self.token.get_mut().take() else {
            return;
        };
        let (client, url) = (
            self.client.clone(),
            self.api(&[("cmd", "Logout"), ("token", &t)]),
        );
        if let (Ok(rt), Ok(url)) = (tokio::runtime::Handle::try_current(), url) {
            let body = json!([{ "cmd": "Logout", "action": 0, "param": {} }]).to_string();
            rt.spawn(async move { client.post(url).body(body).send().await });
        }
    }
}

impl Cam {
    pub fn new(cfg: Camera) -> Result<Self, String> {
        crate::endpoint_util::ensure_tls();
        reqwest::Url::parse(&cfg.url).map_err(|e| format!("The address is not right: {e}"))?;
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .read_timeout(PATIENCE)
            // The login goes to the camera and to nobody else.
            .redirect(reqwest::redirect::Policy::custom(|a| {
                let same = a.previous().first().and_then(|u| u.host_str()) == a.url().host_str();
                if same && a.previous().len() < 5 {
                    a.follow()
                } else {
                    a.stop()
                }
            }))
            .user_agent(concat!("ShackHub/", env!("CARGO_PKG_VERSION")))
            // They have only certificates of their own making.
            .danger_accept_invalid_certs(cfg.insecure || cfg.make != CameraMake::Other)
            .build()
            .map_err(|e| format!("HTTP client: {e}"))?;
        Ok(Cam {
            cfg,
            client,
            kept: Default::default(),
            streams: Default::default(),
            refused: Default::default(),
            view: Default::default(),
            ways: Default::default(),
            no_still: Default::default(),
            moved: Default::default(),
            token: Default::default(),
            about: Default::default(),
        })
    }

    fn reolink(&self) -> bool {
        self.cfg.make == CameraMake::Reolink
    }

    fn onvif(&self) -> bool {
        self.cfg.make == CameraMake::Onvif
    }

    pub async fn picture(&self, channel: u8, large: bool) -> Result<Picture, String> {
        let refused = || self.refused.lock().unwrap_or_else(|e| e.into_inner());
        if refused().is_some_and(|at| at.elapsed() < LOCKED) {
            return Err(WRONG_LOGIN.into());
        }
        let r = self.new_picture(channel, large).await;
        let wrong = r.as_ref().is_err_and(|e| e == WRONG_LOGIN);
        *refused() = wrong.then(Instant::now);
        r
    }

    async fn new_picture(&self, channel: u8, large: bool) -> Result<Picture, String> {
        // Only Reolink has two sizes at one address.
        let which = if self.cfg.make != CameraMake::Other {
            (channel, large)
        } else {
            (0, false)
        };
        let kept = {
            let mut all = self.kept.lock().unwrap_or_else(|e| e.into_inner());
            all.entry(which).or_default().clone()
        };
        let mut kept = kept.lock().await;
        if let Some((_, p)) = kept.as_ref().filter(|(at, _)| at.elapsed() < SHARE) {
            return Ok(p.clone());
        }
        let p = if self.reolink() {
            self.reolink_picture(channel, large).await?
        } else if let Some(r) = self.stream_picture(which).await {
            return r;
        } else if self.onvif() {
            self.onvif_picture(which).await?
        } else {
            self.other_picture(which).await?
        };
        // A stream has newer ones.
        if !p.live {
            *kept = Some((Instant::now(), p.clone()));
        }
        Ok(p)
    }

    async fn other_picture(&self, which: (u8, bool)) -> Result<Picture, String> {
        if rtsp(&self.cfg.url) {
            let program = Source::ffmpeg(&self.cfg, &self.cfg.url).await?;
            return self.open_stream(which, program, "ffmpeg").await;
        }
        let r = self.get(&self.cfg.url).await?;
        let kind = content_type(&r);
        if kind.starts_with("multipart/") {
            let b = kind
                .split(';')
                .find_map(|p| p.trim().strip_prefix("boundary="));
            let b = b.unwrap_or("").trim_matches('"').trim_start_matches("--");
            return self.open_stream(which, Source::Http(r), b).await;
        }
        image(kind, whole(r).await?)
    }

    /// GET, or POST with a type and a body, with the login as the camera wants
    /// it: basic or digest.
    async fn send(
        &self,
        url: &str,
        post: Option<(&str, &(dyn Fn() -> String + Sync))>,
    ) -> Result<reqwest::Response, String> {
        let login = self.cfg.username.as_ref().filter(|u| !u.is_empty());
        let password = self.cfg.password.clone().unwrap_or_default();
        let method = if post.is_some() { "POST" } else { "GET" };
        let ask = |url: String, auth: Option<String>| {
            let mut q = match post {
                None => self.client.get(&url),
                Some((kind, body)) => {
                    let q = self.client.post(&url).header(header::CONTENT_TYPE, kind);
                    q.body(body())
                }
            };
            if let Some(a) = auth {
                q = q.header(header::AUTHORIZATION, a);
            }
            async { q.send().await.map_err(failed) }
        };
        let mut r = ask(url.into(), None).await?;
        let mut url = url.to_string();
        if post.is_none() {
            // The login has to go to where the camera sent us.
            if let Some(there) = elsewhere(&url, r.url()) {
                url = there;
                if url != r.url().as_str() {
                    r = ask(url.clone(), None).await?;
                }
            }
        }
        if let (StatusCode::UNAUTHORIZED, Some(user)) = (r.status(), login) {
            let wants: Vec<String> = r
                .headers()
                .get_all(header::WWW_AUTHENTICATE)
                .iter()
                .filter_map(|v| v.to_str().ok().map(String::from))
                .collect();
            let digest = wants.iter().find_map(|w| {
                let u = reqwest::Url::parse(&url).ok()?;
                let path = match u.query() {
                    Some(q) => format!("{}?{q}", u.path()),
                    None => u.path().to_string(),
                };
                digest(w, user, &password, method, &path, &random())
            });
            let basic = || {
                let t = base64(format!("{user}:{password}").as_bytes());
                format!("Basic {t}")
            };
            // A camera that names no way has the login in the body.
            if !wants.is_empty() || post.is_none() {
                r = ask(url, Some(digest.unwrap_or_else(basic))).await?;
            }
        }
        Ok(r)
    }

    async fn get(&self, url: &str) -> Result<reqwest::Response, String> {
        let r = self.send(url, None).await?;
        match r.status() {
            s if s.is_success() => Ok(r),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(WRONG_LOGIN.into()),
            StatusCode::NOT_FOUND => Err("The camera has nothing at this address".into()),
            s => Err(format!("The camera answered with {s}")),
        }
    }

    // ------------------------------------------------------------- streams

    async fn stream_picture(&self, which: (u8, bool)) -> Option<Result<Picture, String>> {
        let mut latest = {
            let s = self.streams.lock().await;
            let s = s.get(&which).filter(|s| s.latest.has_changed().is_ok())?;
            *s.wanted.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
            s.latest.clone()
        };
        let r = tokio::time::timeout(START, latest.wait_for(Option::is_some)).await;
        let r = r.ok()?.ok()?.clone();
        r.filter(Result::is_ok)
    }

    async fn open_stream(
        &self,
        which: (u8, bool),
        from: Source,
        boundary: &str,
    ) -> Result<Picture, String> {
        let (tx, latest) = watch::channel(None);
        let wanted = Arc::new(StdMutex::new(Instant::now()));
        let mut mine = latest.clone();
        let stream = Stream {
            latest,
            wanted: wanted.clone(),
        };
        self.streams.lock().await.insert(which, stream);
        tokio::spawn(read_stream(from, Parts::new(boundary), tx, wanted));
        let first = tokio::time::timeout(START, mine.wait_for(Option::is_some)).await;
        match first {
            Ok(Ok(p)) => p.clone().unwrap_or(Err("No picture".into())),
            Ok(Err(_)) => Err("The camera's stream ended without a picture".into()),
            Err(_) => Err("The camera's stream has no pictures".into()),
        }
    }

    // ------------------------------------------------------------- Reolink

    fn api(&self, query: &[(&str, &str)]) -> Result<reqwest::Url, String> {
        let base = self.moved.get().unwrap_or(&self.cfg.url);
        let base = base.trim().trim_end_matches('/');
        let base = base.trim_end_matches("/cgi-bin/api.cgi");
        reqwest::Url::parse_with_params(&format!("{base}/cgi-bin/api.cgi"), query)
            .map_err(|e| format!("The address is not right: {e}"))
    }

    async fn log_in(&self) -> Result<String, String> {
        let mut token = self.token.lock().await;
        if let Some((t, until)) = token.as_ref() {
            if Instant::now() < *until {
                return Ok(t.clone());
            }
        }
        // A login sent there would arrive empty, so look first.
        if self.moved.get().is_none() {
            let asked = self.api(&[])?;
            let r = self.client.get(asked.clone()).send().await;
            let now = r.map_err(failed)?.url().origin();
            if now != asked.origin() {
                let _ = self.moved.set(now.ascii_serialization());
            }
        }
        let c = &self.cfg;
        let user = json!({
            "userName": c.username.as_deref().unwrap_or("admin"),
            "password": c.password.as_deref().unwrap_or("")
        });
        let body = json!([{ "cmd": "Login", "action": 0, "param": { "User": user } }]);
        let r = self.client.post(self.api(&[("cmd", "Login")])?);
        let r = r.body(body.to_string()).send().await.map_err(failed)?;
        let v = reolink_value(&whole(r).await?)?;
        let t = v["Token"]["name"]
            .as_str()
            .ok_or("No Reolink camera or recorder answers there")?;
        let lease = v["Token"]["leaseTime"].as_u64().unwrap_or(3600);
        let until = Instant::now() + Duration::from_secs(lease.saturating_sub(300).max(60));
        *token = Some((t.into(), until));
        Ok(t.into())
    }

    /// Ask with the token, and with a new one if it is no longer good.
    async fn reolink_ask(&self, cmd: &str, param: Json) -> Result<Json, String> {
        for last in [false, true] {
            let t = self.log_in().await?;
            let body = json!([{ "cmd": cmd, "action": 0, "param": param }]).to_string();
            let url = self.api(&[("cmd", cmd), ("token", &t)])?;
            let r = self.client.post(url).body(body).send().await;
            match reolink_value(&whole(r.map_err(failed)?).await?) {
                Err(e) if e == LOGIN_AGAIN && !last => *self.token.lock().await = None,
                r => return r,
            }
        }
        unreachable!()
    }

    async fn reolink_picture(&self, channel: u8, large: bool) -> Result<Picture, String> {
        let (channel, rs) = (channel.to_string(), random());
        let size = if large { "main" } else { "sub" };
        for last in [false, true] {
            let t = self.log_in().await?;
            let url = self.api(&[
                ("cmd", "Snap"),
                ("channel", &channel),
                ("snapType", size),
                ("rs", &rs),
                ("token", &t),
            ])?;
            let r = self.client.get(url).send().await.map_err(failed)?;
            let kind = content_type(&r);
            let data = whole(r).await?;
            if let Ok(p) = image(kind, data.clone()) {
                return Ok(p);
            }
            match reolink_value(&data) {
                Err(e) if e == LOGIN_AGAIN && !last => *self.token.lock().await = None,
                Err(e) => return Err(e),
                Ok(_) => break,
            }
        }
        Err(format!("The camera on channel {channel} sends no picture"))
    }

    // ------------------------------------------------------------- turning

    fn steps(&self) -> bool {
        self.cfg.make == CameraMake::Other && !self.cfg.ptz.contains_key("stop")
    }

    async fn about_all(&self, channel: u8) -> Result<Able, String> {
        if self.cfg.make == CameraMake::Other {
            let moves = MOVES.iter().filter(|m| self.cfg.ptz.contains_key(**m));
            let about = About {
                moves: moves.map(|m| m.to_string()).collect(),
                steps: self.steps(),
                presets: self.cfg.presets.keys().cloned().collect(),
            };
            return Ok((about, BTreeMap::new()));
        }
        let mut kept = self.about.lock().await;
        if let Some(k) = kept.get(&channel) {
            return Ok(k.clone());
        }
        if self.onvif() {
            let a = self.onvif_able(channel).await?;
            kept.insert(channel, a.clone());
            return Ok(a);
        }
        let user = self.cfg.username.as_deref().unwrap_or("admin");
        let a = self.reolink_ask("GetAbility", json!({ "User": { "userName": user } }));
        let a = a.await?;
        let a = &a["Ability"]["abilityChn"][usize::from(channel)]["ptzType"]["ver"];
        // 1: zoom only, 2 and 5: turns and zooms, 3: turns.
        let (turns, zooms) = match a.as_i64().unwrap_or(0) {
            1 => (false, true),
            2 | 5 => (true, true),
            0 => (false, false),
            _ => (true, false),
        };
        let mut ids = BTreeMap::new();
        if turns {
            let p = json!({ "channel": channel });
            // Not every one of them has positions.
            let p = self
                .reolink_ask("GetPtzPreset", p)
                .await
                .unwrap_or_default();
            for p in p["PtzPreset"].as_array().into_iter().flatten() {
                if let (Some(1), Some(id), Some(n)) =
                    (p["enable"].as_i64(), p["id"].as_i64(), p["name"].as_str())
                {
                    ids.insert(n.to_string(), id.to_string());
                }
            }
        }
        let moves = MOVES
            .iter()
            .filter(|m| if m.starts_with("zoom") { zooms } else { turns });
        let about = About {
            moves: moves.map(|m| m.to_string()).collect(),
            steps: false,
            presets: ids.keys().cloned().collect(),
        };
        kept.insert(channel, (about.clone(), ids.clone()));
        Ok((about, ids))
    }

    async fn about(&self, channel: u8) -> Result<About, String> {
        // The positions may have been changed in the camera's own app.
        self.about.lock().await.remove(&channel);
        Ok(self.about_all(channel).await?.0)
    }

    async fn order(&self, channel: u8, op: &str, preset: Option<&str>) -> Result<(), String> {
        let mut p = json!({ "channel": channel, "op": op });
        if let Some(id) = preset.and_then(|id| id.parse::<i64>().ok()) {
            p["id"] = id.into();
        }
        if op != "Stop" {
            p["speed"] = 24.into();
        }
        self.reolink_ask("PtzCtrl", p).await.map(|_| ())
    }

    async fn start(&self, channel: u8, op: &str) -> Result<(), String> {
        if self.onvif() {
            return self.onvif_start(channel, op).await;
        }
        if self.reolink() {
            let op = match op {
                "left" => "Left",
                "right" => "Right",
                "up" => "Up",
                "down" => "Down",
                "zoom_in" => "ZoomInc",
                _ => "ZoomDec",
            };
            return self.order(channel, op, None).await;
        }
        match self.cfg.ptz.get(op) {
            Some(url) => self.get(url).await.map(|_| ()),
            None => Err(format!("No address for “{op}”")),
        }
    }

    async fn stop(&self, channel: u8) -> Result<(), String> {
        if self.onvif() {
            return self.onvif_stop(channel).await;
        }
        if self.reolink() {
            return self.order(channel, "Stop", None).await;
        }
        match self.cfg.ptz.get("stop") {
            Some(url) => self.get(url).await.map(|_| ()),
            None => Ok(()),
        }
    }

    async fn go(&self, channel: u8, to: &str) -> Result<(), String> {
        let gone = || format!("The camera has no position “{to}”");
        if self.cfg.make != CameraMake::Other {
            let (_, ids) = self.about_all(channel).await?;
            let id = ids.get(to).ok_or_else(gone)?;
            return match self.onvif() {
                true => self.onvif_go(channel, id).await,
                false => self.order(channel, "ToPos", Some(id)).await,
            };
        }
        let url = self.cfg.presets.get(to).ok_or_else(gone)?;
        self.get(url).await.map(|_| ())
    }

    /// The cameras of a recorder; none if it is a single camera.
    async fn cameras(&self) -> Result<Vec<Channel>, String> {
        if self.onvif() {
            return self.onvif_cameras().await;
        }
        if !self.reolink() {
            return Ok(Vec::new());
        }
        self.log_in().await?;
        let v = match self.reolink_ask("GetChannelstatus", json!({})).await {
            Ok(v) => v,
            // A single camera does not know the question.
            Err(e) if e == CANT => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let all = v["status"].as_array().into_iter().flatten();
        let all = all.filter_map(|c| {
            let channel = c["channel"].as_u64()?.try_into().ok()?;
            let name = c["name"].as_str().unwrap_or("").trim().to_string();
            let online = c["online"].as_i64() == Some(1);
            // Not a place without a camera.
            (online || !name.is_empty()).then(|| Channel {
                channel,
                name: if name.is_empty() {
                    format!("Camera {channel}")
                } else {
                    name
                },
                online,
            })
        });
        Ok(all.collect())
    }

    /// From the first camera that is there, and all cameras of a recorder.
    async fn first_picture(&self) -> Result<(Picture, u8, Vec<Channel>), String> {
        let all = self.cameras().await?;
        let there = all.iter().find(|c| c.online);
        if there.is_none() && !all.is_empty() {
            return Err("None of the recorder's cameras is online".into());
        }
        let channel = there.map_or(self.cfg.channel, |c| c.channel);
        Ok((self.picture(channel, false).await?, channel, all))
    }

    /// For "Test connection".
    pub async fn test(&self) -> Result<String, String> {
        let (p, channel, all) = self.first_picture().await?;
        let size = p.data.len().div_ceil(1024);
        if all.len() > 1 {
            let names = all.iter().map(|c| match c.online {
                true => c.name.clone(),
                false => format!("{} (offline)", c.name),
            });
            let names: Vec<_> = names.collect();
            return Ok(format!(
                "The recorder sends pictures ({size} kB). Its cameras: {}",
                names.join(", ")
            ));
        }
        let a = self.about(channel).await.unwrap_or_default();
        let mut s = format!("The camera sends pictures ({size} kB)");
        if p.live {
            s += ", as a stream";
        }
        if a.moves.iter().any(|m| m == "left") {
            s += &format!(". It turns, with {} stored positions", a.presets.len());
        }
        Ok(s)
    }
}

/// Without the address: it can hold a password.
fn failed(e: reqwest::Error) -> String {
    let e = e.without_url();
    if e.is_timeout() {
        return "The camera does not answer".into();
    }
    let mut why: &dyn std::error::Error = &e;
    while let Some(inner) = why.source() {
        why = inner;
    }
    format!("The camera can't be reached: {why}")
}

fn content_type(r: &reqwest::Response) -> String {
    let t = r.headers().get(header::CONTENT_TYPE);
    t.and_then(|t| t.to_str().ok()).unwrap_or("").to_string()
}

async fn whole(mut r: reqwest::Response) -> Result<Bytes, String> {
    let mut all = Vec::new();
    while let Some(c) = r.chunk().await.map_err(failed)? {
        all.extend_from_slice(&c);
        if all.len() > LARGEST {
            return Err("The camera sends too much for a picture".into());
        }
    }
    Ok(all.into())
}

/// By its first bytes: cameras are careless with the type.
fn image(kind: String, data: Bytes) -> Result<Picture, String> {
    let is = match &data[..data.len().min(12)] {
        [0xff, 0xd8, ..] => "image/jpeg",
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [b'G', b'I', b'F', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P'] => "image/webp",
        _ if kind.starts_with("text/html") => {
            return Err("This address gives a web page, not a picture".into())
        }
        _ if kind.starts_with("video/") => {
            return Err(
                "This address gives a video. Use its address for a JPEG picture or MJPEG".into(),
            )
        }
        _ => return Err("This address gives no picture".into()),
    };
    Ok(Picture {
        kind: is.into(),
        data,
        live: false,
    })
}

fn rtsp(url: &str) -> bool {
    url.starts_with("rtsp://") || url.starts_with("rtsps://")
}

/// What FFmpeg is to play. It reads this from its input, because everybody
/// on the computer can see the arguments of a program.
fn playlist(cfg: &Camera, url: &str) -> Result<String, String> {
    let wrong = || "The address is not right".to_string();
    let mut u = reqwest::Url::parse(url.trim()).map_err(|_| wrong())?;
    if let (Some(user), "") = (
        cfg.username.as_ref().filter(|u| !u.is_empty()),
        u.username(),
    ) {
        u.set_username(user).map_err(|_| wrong())?;
        u.set_password(cfg.password.as_deref())
            .map_err(|_| wrong())?;
    }
    let u = u.to_string().replace('\'', "%27");
    if u.chars().any(char::is_control) {
        return Err(wrong());
    }
    Ok(format!(
        "ffconcat version 1.0\nfile '{u}'\noption rtsp_transport tcp\n"
    ))
}

/// Why FFmpeg gave up, without the address: it can hold a password. Words,
/// not numbers, which are also in the memory addresses it writes.
fn ffmpeg_says(text: &str) -> String {
    let has = |all: &[&str]| all.iter().any(|w| text.contains(w));
    if has(&["Unauthorized", "authorization failed", "Forbidden"]) {
        "The camera does not accept the user name and password"
    } else if has(&["Not Found", "Not found"]) {
        "The camera has nothing at this address"
    } else if has(&["refused", "timed out", "No route", "unreachable", "resolve"]) {
        "The camera can't be reached"
    } else {
        "FFmpeg can't read the camera's stream"
    }
    .into()
}

/// Where the pieces of an MJPEG stream come from.
enum Source {
    Http(reqwest::Response),
    Ffmpeg {
        /// Ends with it.
        _program: Box<tokio::process::Child>,
        pictures: Box<tokio::process::ChildStdout>,
        errors: Box<tokio::process::ChildStderr>,
    },
}

impl Source {
    async fn ffmpeg(cfg: &Camera, url: &str) -> Result<Self, String> {
        let list = playlist(cfg, url)?;
        let name = format!("ffmpeg{}", std::env::consts::EXE_SUFFIX);
        // Beside ShackHub, or where the system finds it.
        let beside = std::env::current_exe()
            .ok()
            .map(|p| p.with_file_name(&name));
        let program = beside.filter(|p| p.is_file()).unwrap_or(name.into());
        let mut c = tokio::process::Command::new(program);
        c.args(["-hide_banner", "-loglevel", "error", "-f", "concat"])
            .args(["-safe", "0", "-protocol_whitelist"])
            .arg("pipe,rtsp,rtsps,tcp,tls,rtp,udp,crypto")
            .args(["-i", "pipe:0", "-an", "-vf"])
            .arg("fps=5,scale='min(1920,iw)':-2")
            .args(["-q:v", "5", "-f", "mpjpeg", "pipe:1"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        c.creation_flags(0x0800_0000); // no window
        let mut p = c.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "RTSP needs the program FFmpeg on the computer ShackHub runs on. Install it and start ShackHub again".to_string(),
            _ => format!("FFmpeg does not start: {e}"),
        })?;
        let (Some(mut say), Some(pictures), Some(errors)) =
            (p.stdin.take(), p.stdout.take(), p.stderr.take())
        else {
            return Err("FFmpeg does not start".into());
        };
        // If it is gone already, its errors say why.
        let _ = say.write_all(list.as_bytes()).await;
        Ok(Source::Ffmpeg {
            _program: p.into(),
            pictures: pictures.into(),
            errors: errors.into(),
        })
    }

    /// The next piece, or why there is none.
    async fn chunk(&mut self, wait: Duration) -> Result<Bytes, Option<String>> {
        match self {
            // It has a time limit of its own.
            Source::Http(r) => r.chunk().await.ok().flatten().ok_or(None),
            Source::Ffmpeg {
                pictures, errors, ..
            } => {
                let mut b = vec![0; 64 << 10];
                let mut said = Vec::new();
                let end = tokio::time::Instant::now() + wait;
                loop {
                    let mut e = [0; 1024];
                    tokio::select! {
                        biased;
                        n = pictures.read(&mut b) => match n {
                            Ok(n) if n > 0 => {
                                b.truncate(n);
                                return Ok(b.into());
                            }
                            _ => {
                                let mut rest = errors.take(8 << 10);
                                let rest = rest.read_to_end(&mut said);
                                let _ = tokio::time::timeout(Duration::from_secs(1), rest).await;
                                return Err(Some(ffmpeg_says(&String::from_utf8_lossy(&said))));
                            }
                        },
                        // Read on, or it would stop when the pipe is full.
                        Ok(n) = errors.read(&mut e) => {
                            said.extend_from_slice(&e[..n]);
                            said.drain(..said.len().saturating_sub(8 << 10));
                            if n == 0 {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        }
                        _ = tokio::time::sleep_until(end) => {
                            return Err(Some("The camera's stream has stopped".into()));
                        }
                    }
                }
            }
        }
    }
}

async fn read_stream(
    mut from: Source,
    mut parts: Parts,
    tx: watch::Sender<Option<Result<Picture, String>>>,
    wanted: Arc<StdMutex<Instant>>,
) {
    let mut wait = START;
    loop {
        let idle = wanted.lock().unwrap_or_else(|e| e.into_inner()).elapsed();
        if idle > IDLE.max(wait) {
            return;
        }
        match from.chunk(wait).await {
            Ok(c) => {
                if let Some(p) = parts.add(&c) {
                    wait = PATIENCE;
                    let p = image(String::new(), p).map(|p| Picture { live: true, ..p });
                    let _ = tx.send(Some(p));
                }
                if parts.buf.len() > LARGEST {
                    return;
                }
            }
            Err(why) => {
                if let Some(why) = why {
                    let _ = tx.send(Some(Err(why)));
                }
                return;
            }
        }
    }
}

/// Cuts a multipart stream into its parts.
struct Parts {
    boundary: Vec<u8>,
    buf: Vec<u8>,
}

fn find(b: &[u8], what: &[u8]) -> Option<usize> {
    b.windows(what.len()).position(|w| w == what)
}

impl Parts {
    fn new(boundary: &str) -> Self {
        Parts {
            boundary: format!("--{boundary}").into_bytes(),
            buf: Vec::new(),
        }
    }

    /// The last whole part after these bytes, if there is a new one.
    fn add(&mut self, more: &[u8]) -> Option<Bytes> {
        self.buf.extend_from_slice(more);
        let mut last = None;
        while let Some(p) = self.next() {
            last = Some(p);
        }
        last
    }

    fn next(&mut self) -> Option<Bytes> {
        let b = find(&self.buf, &self.boundary)?;
        let head = b + self.boundary.len();
        let body = head + find(&self.buf[head..], b"\r\n\r\n")? + 4;
        let text = String::from_utf8_lossy(&self.buf[head..body]).to_ascii_lowercase();
        let long = text.lines().find_map(|l| l.strip_prefix("content-length:"));
        let end = match long.and_then(|l| l.trim().parse::<usize>().ok()) {
            Some(n) if n <= LARGEST => body + n,
            _ => {
                let n = find(&self.buf[body..], &self.boundary)?;
                body + n.saturating_sub(2)
            }
        };
        if self.buf.len() < end {
            return None;
        }
        let part = Bytes::copy_from_slice(&self.buf[body..end]);
        self.buf.drain(..end);
        Some(part)
    }
}

const WRONG_LOGIN: &str = "The camera does not accept the user name and password";
const CANT: &str = "The camera can't do that";
const LOGIN_AGAIN: &str = "The camera wants a new login";

/// The value of a Reolink answer, or what is wrong in words.
fn reolink_value(data: &[u8]) -> Result<Json, String> {
    let j: Json = serde_json::from_slice(data)
        .map_err(|_| "No Reolink camera or recorder answers there".to_string())?;
    let a = &j[0];
    if a["code"].as_i64() == Some(0) {
        return Ok(a["value"].clone());
    }
    let detail = a["error"]["detail"].as_str().unwrap_or("no reason");
    Err(match a["error"]["rspCode"].as_i64().unwrap_or(0) {
        -6 => LOGIN_AGAIN.into(),
        -7 | -27 => "The camera does not accept the user name and password".into(),
        -5 => "The camera has too many logins; try again in a while".into(),
        -9 => CANT.into(),
        code => format!("The camera refused: {detail} ({code})"),
    })
}

fn random() -> String {
    let mut b = [0; 8];
    getrandom::fill(&mut b).expect("random numbers");
    hex(&b)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn base64(b: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = c.iter().fold(0u32, |n, x| n << 8 | u32::from(*x)) << (8 * (3 - c.len()));
        for i in 0..4 {
            let letter = A[(n >> (18 - 6 * i)) as usize & 63] as char;
            s.push(if i <= c.len() { letter } else { '=' });
        }
    }
    s
}

/// The answer to `WWW-Authenticate: Digest …` (RFC 7616), for MD5 and SHA-256.
fn digest(
    wants: &str,
    user: &str,
    password: &str,
    method: &str,
    path: &str,
    cnonce: &str,
) -> Option<String> {
    let (scheme, rest) = wants.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("digest") {
        return None;
    }
    // Commas can be within quotes: qop="auth,auth-int".
    let (mut fields, mut quoted, mut one) = (BTreeMap::new(), false, String::new());
    for c in rest.chars().chain([',']) {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                if let Some((k, v)) = one.split_once('=') {
                    fields.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                }
                one.clear();
            }
            c => one.push(c),
        }
    }
    let field = |k: &str| fields.get(k).map(String::as_str);
    let (realm, nonce) = (field("realm")?, field("nonce")?);
    let algorithm = field("algorithm").unwrap_or("MD5");
    let hash = |s: String| match algorithm.to_ascii_uppercase().as_str() {
        "MD5" => Some(hex(&md5::Md5::digest(s))),
        "SHA-256" => Some(hex(&sha2::Sha256::digest(s))),
        _ => None,
    };
    let a1 = hash(format!("{user}:{realm}:{password}"))?;
    let a2 = hash(format!("{method}:{path}"))?;
    let qop = field("qop").is_some_and(|q| q.split(',').any(|q| q.trim() == "auth"));
    let response = if qop {
        hash(format!("{a1}:{nonce}:00000001:{cnonce}:auth:{a2}"))?
    } else {
        hash(format!("{a1}:{nonce}:{a2}"))?
    };
    let mut s = format!(
        r#"Digest username="{user}", realm="{realm}", nonce="{nonce}", uri="{path}", response="{response}", algorithm={algorithm}"#
    );
    if qop {
        s += &format!(r#", qop=auth, nc=00000001, cnonce="{cnonce}""#);
    }
    if let Some(o) = field("opaque") {
        s += &format!(r#", opaque="{o}""#);
    }
    Some(s)
}

/// Where to ask instead after a redirect. Some recorders send http on to the
/// start page of https and forget what was asked for.
fn elsewhere(asked: &str, now: &reqwest::Url) -> Option<String> {
    let asked = reqwest::Url::parse(asked).ok()?;
    if asked == *now {
        return None;
    }
    let mut there = now.clone();
    if now.path() == "/" && now.query().is_none() {
        there.set_path(asked.path());
        there.set_query(asked.query());
    }
    Some(there.into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_redirect_that_forgets_the_path() {
        let go = |to: &str| {
            let to = reqwest::Url::parse(to).unwrap();
            super::elsewhere("http://cam/snap.jpg?channel=1", &to)
        };
        let lost = Some("https://cam/snap.jpg?channel=1".to_string());
        assert_eq!(go("https://cam/"), lost);
        assert_eq!(go("https://cam/snap.jpg?channel=1"), lost);
        assert_eq!(
            go("https://cam/new.jpg").as_deref(),
            Some("https://cam/new.jpg")
        );
        assert_eq!(go("http://cam/snap.jpg?channel=1"), None);
    }

    use super::*;
    use axum::extract::{Query, State};
    use axum::http::HeaderMap;
    use axum::response::{IntoResponse, Response};
    use axum::routing::{any, get};
    use std::collections::HashMap;

    const JPEG: &[u8] = b"\xff\xd8 a picture \xff\xd9";

    #[test]
    fn what_ffmpeg_gets_and_says() {
        let list = |y: &str| match endpoint(&format!("kind: camera\n{y}")) {
            shackhub_core::config::Endpoint::Camera(c) => playlist(&c, &c.url).unwrap(),
            _ => unreachable!(),
        };
        let got = list("url: \"rtsp://10.0.0.5:554/h264Preview_01_sub\"\nusername: me\npassword: \"a'b@c/d\"\n");
        let want = "file 'rtsp://me:a%27b%40c%2Fd@10.0.0.5:554/h264Preview_01_sub'\n";
        assert!(got.contains(want), "{got}");
        // A login in the address stays.
        let got = list("url: \"rtsp://x:y@cam/1\"\nusername: me\n");
        assert!(got.contains("'rtsp://x:y@cam/1'"), "{got}");
        let e = ffmpeg_says("[tcp @ 0x55404401] Connection refused");
        assert!(e.contains("reached"), "{e}");
        let e = ffmpeg_says(
            "Impossible to open 'rtsp://me:secret@cam/1'\nServer returned 401 Unauthorized",
        );
        assert!(e.contains("password") && !e.contains("secret"));
    }

    #[test]
    fn logins() {
        assert_eq!(base64(b"admin:pass"), "YWRtaW46cGFzcw==");
        assert_eq!(base64(b"abc"), "YWJj");
        // The examples of RFC 7616, 3.9.1.
        for (algorithm, want) in [
            ("MD5", "8ca523f5e9506fed4657c9700eebdbec"),
            (
                "SHA-256",
                "753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1",
            ),
        ] {
            let w = format!(
                r#"Digest realm="http-auth@example.org", qop="auth, auth-int", algorithm={algorithm}, nonce="7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v", opaque="FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS""#
            );
            let cnonce = "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ";
            let a = digest(
                &w,
                "Mufasa",
                "Circle of Life",
                "GET",
                "/dir/index.html",
                cnonce,
            );
            assert!(a.unwrap().contains(want), "{algorithm}");
        }
        assert_eq!(digest("Basic realm=\"x\"", "a", "b", "GET", "/", "c"), None);
    }

    #[test]
    fn streams_are_cut_into_pictures() {
        for long in [true, false] {
            let mut all = Vec::new();
            for i in 0..3u8 {
                all.extend(b"--b\r\nContent-Type: image/jpeg\r\n");
                let body = [&[0xff, 0xd8, i][..], &[7; 50]].concat();
                if long {
                    all.extend(format!("Content-Length: {}\r\n", body.len()).bytes());
                }
                all.extend(b"\r\n");
                all.extend(body);
                all.extend(b"\r\n");
            }
            let mut p = Parts::new("b");
            let got: Vec<_> = all.chunks(7).filter_map(|c| p.add(c)).collect();
            let which: Vec<u8> = got.iter().map(|g| g[2]).collect();
            // Without a length the next one shows where it ends.
            assert_eq!(which, if long { vec![0, 1, 2] } else { vec![0, 1] });
            assert!(got.iter().all(|g| g.len() == 53));
        }
    }

    type Seen = Arc<StdMutex<Vec<String>>>;

    /// A camera with everything at addresses of its own.
    async fn camera() -> (String, Seen) {
        let seen = Seen::default();
        async fn still(h: HeaderMap) -> Response {
            match h.get("authorization").and_then(|a| a.to_str().ok()) {
                Some(a) if a.starts_with("Digest username=\"me\"") => JPEG.into_response(),
                _ => {
                    let w = r#"Digest realm="cam", nonce="n1", qop="auth""#;
                    (StatusCode::UNAUTHORIZED, [("www-authenticate", w)]).into_response()
                }
            }
        }
        async fn stream() -> Response {
            let part = [
                b"--b\r\nContent-Type: image/jpeg\r\n\r\n",
                JPEG,
                b"\r\n--b\r\n",
            ]
            .concat();
            let kind = "multipart/x-mixed-replace; boundary=b";
            ([("content-type", kind)], part).into_response()
        }
        async fn reolink(
            State(seen): State<Seen>,
            Query(q): Query<HashMap<String, String>>,
            body: String,
        ) -> Response {
            let bad = |n: i64| {
                format!(r#"[{{"cmd":"x","code":1,"error":{{"detail":"no","rspCode":{n}}}}}]"#)
            };
            let good = |v: &str| format!(r#"[{{"cmd":"x","code":0,"value":{v}}}]"#);
            let logins = seen
                .lock()
                .unwrap()
                .iter()
                .filter(|s| *s == "Login")
                .count();
            let j: Json = serde_json::from_str(&body).unwrap_or_default();
            let p = &j[0]["param"];
            let Some(mut say) = q.get("cmd").cloned() else {
                return bad(-1).into_response();
            };
            if say == "PtzCtrl" {
                say = format!(
                    "{} {} on {}",
                    p["op"].as_str().unwrap(),
                    p["id"],
                    p["channel"]
                );
            }
            seen.lock().unwrap().push(say);
            if q["cmd"] == "Login" {
                let ok = p["User"]["password"] == "secret";
                let t = format!(
                    r#"{{"Token":{{"leaseTime":3600,"name":"t{}"}}}}"#,
                    logins + 1
                );
                return if ok { good(&t) } else { bad(-7) }.into_response();
            }
            // The first token is good for nothing.
            if q["token"] != "t2" {
                return bad(-6).into_response();
            }
            match q["cmd"].as_str() {
                "Snap" if q["channel"] == "1" => JPEG.into_response(),
                "GetAbility" => good(r#"{"Ability":{"abilityChn":[{"ptzType":{"ver":0}},{"ptzType":{"ver":2}}]}}"#).into_response(),
                "GetPtzPreset" => good(r#"{"PtzPreset":[{"enable":1,"id":3,"name":"Mast"},{"enable":0,"id":4,"name":"pos4"}]}"#).into_response(),
                "GetChannelstatus" => good(r#"{"count":3,"status":[{"channel":0,"name":"Gate","online":0},{"channel":1,"name":"Mast","online":1},{"channel":2,"name":"","online":0}]}"#).into_response(),
                "PtzCtrl" => good(r#"{"rspCode":200}"#).into_response(),
                _ => bad(-9).into_response(),
            }
        }
        let app = axum::Router::new()
            .route("/still", get(still))
            .route("/stream", get(stream))
            .route("/page", get(|| async { axum::response::Html("<p>hi") }))
            .route("/cgi-bin/api.cgi", any(reolink))
            .with_state(seen.clone());
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await });
        (url, seen)
    }

    fn cam(url: String, more: &str) -> Cam {
        let y = format!("kind: camera\nurl: \"{url}\"\n{more}");
        match endpoint(&y) {
            shackhub_core::config::Endpoint::Camera(c) => Cam::new(c).unwrap(),
            _ => unreachable!(),
        }
    }

    fn endpoint(y: &str) -> shackhub_core::config::Endpoint {
        let body: String = y.lines().map(|l| format!("    {l}\n")).collect();
        let text = format!("version: 1\nname: x\nendpoints:\n  c:\n{body}");
        let p = shackhub_core::config::Profile::from_yaml(&text).unwrap();
        p.endpoints["c"].clone()
    }

    #[tokio::test]
    async fn pictures_and_streams() {
        let (url, _) = camera().await;
        let c = cam(format!("{url}/still"), "username: me\npassword: x\n");
        let p = c.picture(0, false).await.unwrap();
        assert_eq!((&p.data[..], p.live), (JPEG, false));
        let c = cam(format!("{url}/still"), "");
        assert!(c.picture(0, false).await.unwrap_err().contains("password"));
        let c = cam(format!("{url}/stream"), "");
        let p = c.picture(0, true).await.unwrap();
        assert_eq!((&p.data[..], p.live), (JPEG, true));
        let c = cam(format!("{url}/page"), "");
        assert!(c.picture(0, false).await.unwrap_err().contains("web page"));
    }

    #[tokio::test]
    async fn a_reolink_recorder_with_a_camera_that_turns() {
        let (url, seen) = camera().await;
        let c = cam(url.clone(), "make: reolink\nusername: a\npassword: wrong\n");
        assert!(c.picture(1, false).await.unwrap_err().contains("password"));
        assert!(c.picture(1, false).await.unwrap_err().contains("password"));
        // It could lock the account.
        assert_eq!(*seen.lock().unwrap(), ["Login"], "asked again at once");
        seen.lock().unwrap().clear();
        let c = Arc::new(cam(
            url.clone(),
            "make: reolink\nusername: a\npassword: secret\n",
        ));
        assert_eq!(&c.picture(1, false).await.unwrap().data[..], JPEG);
        assert_eq!(*seen.lock().unwrap(), ["Login", "Snap", "Login", "Snap"]);
        let a = c.about(1).await.unwrap();
        assert_eq!((a.moves.len(), a.steps), (6, false));
        assert_eq!(a.presets, ["Mast"]);
        let all = c.cameras().await.unwrap();
        let said: Vec<_> = all
            .iter()
            .map(|c| (c.channel, &*c.name, c.online))
            .collect();
        assert_eq!(said, [(0, "Gate", false), (1, "Mast", true)]);
        let said = c.test().await.unwrap();
        assert!(
            said.ends_with("Its cameras: Gate (offline), Mast"),
            "{said}"
        );
        seen.lock().unwrap().clear();
        let (go, asks) = unbounded_channel();
        tokio::spawn(steer(c, asks));
        let ask_on = |ch: u8, s: Steer| {
            let (tx, rx) = oneshot::channel();
            let _ = go.send((ch, s, tx));
            async { rx.await.unwrap() }
        };
        let ask = |s: Steer| ask_on(1, s);
        for _ in 0..3 {
            ask(Steer::Move("left".into())).await.unwrap();
        }
        // Nobody holds it any more: it stops by itself.
        tokio::time::sleep(MOVE + Duration::from_millis(300)).await;
        assert_eq!(*seen.lock().unwrap(), ["Left null on 1", "Stop null on 1"]);
        // Two cameras of one recorder don't stop each other.
        seen.lock().unwrap().clear();
        ask(Steer::Move("left".into())).await.unwrap();
        ask_on(0, Steer::Move("up".into())).await.unwrap();
        ask(Steer::Move("stop".into())).await.unwrap();
        tokio::time::sleep(MOVE + Duration::from_millis(300)).await;
        let want = [
            "Left null on 1",
            "Up null on 0",
            "Stop null on 1",
            "Stop null on 0",
        ];
        assert_eq!(*seen.lock().unwrap(), want);
        ask(Steer::Go("Mast".into())).await.unwrap();
        assert!(ask(Steer::Go("pos4".into())).await.is_err());
        assert!(ask(Steer::Move("explode".into())).await.is_err());
        assert_eq!(seen.lock().unwrap().last().unwrap(), "ToPos 3 on 1");
        // Recorders send http on to https; the login must not get lost.
        seen.lock().unwrap().clear();
        let to = axum::response::Redirect::to(&url);
        let door = axum::Router::new().fallback(move || async { to });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, door).await });
        let c = cam(at, "make: reolink\nusername: a\npassword: secret\n");
        assert_eq!(&c.picture(1, false).await.unwrap().data[..], JPEG);
    }
}
