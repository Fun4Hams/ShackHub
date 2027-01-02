// SPDX-License-Identifier: GPL-3.0-or-later
//! Cameras and recorders of most makes, by ONVIF (profile S): which cameras
//! there are, where their pictures come from, and turning them. SOAP with a
//! WS-Security login; see https://www.onvif.org/specs/.

use super::*;
use reqwest::Url;
use roxmltree::{Document, Node};
use sha1::{Digest as _, Sha1};
use shackhub_core::{dxcluster::days, qso::utc};
use std::time::{SystemTime, UNIX_EPOCH};

const DEVICE: &str = "http://www.onvif.org/ver10/device/wsdl";
const MEDIA: &str = "http://www.onvif.org/ver10/media/wsdl";
const PTZ: &str = "http://www.onvif.org/ver20/ptz/wsdl";

/// What the device said about itself.
#[derive(Debug, Clone, PartialEq)]
pub struct View {
    media: Url,
    ptz: Option<Url>,
    /// Its clock minus ours, in seconds: the login needs its time.
    clock: i64,
    cameras: Vec<One>,
}

/// A camera has a profile for each size.
#[derive(Debug, Clone, PartialEq)]
struct One {
    name: String,
    /// The token of its video source configuration.
    source: String,
    small: String,
    large: String,
    /// The profile that turns it, if the device says so.
    ptz: Option<String>,
    turns: bool,
    zooms: bool,
}

/// Where a picture comes from.
#[derive(Debug, Clone)]
pub enum Way {
    Snapshot(String),
    Rtsp(String),
}

impl Cam {
    /// An address the device gives, on the host we know: behind a router it
    /// knows only its own, and the login is for this host alone.
    fn here(&self, address: &str) -> Result<Url, String> {
        let wrong = |_| "The camera gives an address that is not right".to_string();
        let mut u = Url::parse(address.trim()).map_err(wrong)?;
        let own = Url::parse(&self.cfg.url).map_err(wrong)?;
        u.set_host(own.host_str()).map_err(wrong)?;
        Ok(u)
    }

    async fn onvif_ask(
        &self,
        at: &Url,
        clock: Option<i64>,
        service: &str,
        name: &str,
        args: &str,
    ) -> Result<String, String> {
        let user = self.cfg.username.as_deref().filter(|u| !u.is_empty());
        let password = self.cfg.password.as_deref().unwrap_or("");
        let body = || {
            let login = match (clock, user) {
                (Some(c), Some(user)) => login(user, password, c),
                _ => String::new(),
            };
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Header>{login}</s:Header><s:Body><{name} xmlns="{service}" xmlns:tt="http://www.onvif.org/ver10/schema">{args}</{name}></s:Body></s:Envelope>"#
            )
        };
        let kind = format!(r#"application/soap+xml; charset=utf-8; action="{service}/{name}""#);
        let r = self.send(at.as_str(), Some((&kind, &body))).await?;
        let status = r.status();
        let text = String::from_utf8_lossy(&whole(r).await?).into_owned();
        refused(&text, status)?;
        Ok(text)
    }

    /// Once, or again after an error.
    pub(super) async fn onvif_view(&self) -> Result<View, String> {
        let mut kept = self.view.lock().await;
        if let Some(v) = kept.as_ref() {
            return Ok(v.clone());
        }
        let none = || "No ONVIF camera answers there".to_string();
        let mut at = Url::parse(&self.cfg.url).map_err(|_| none())?;
        if at.path() == "/" {
            at.set_path("/onvif/device_service");
        }
        let time = self.onvif_ask(&at, None, DEVICE, "GetSystemDateAndTime", "");
        // Some don't tell it to strangers.
        let clock = match time.await {
            Ok(t) => device_time(&t).map_or(0, |t| t - now()),
            Err(e) if e == WRONG_LOGIN => 0,
            Err(e) => return Err(e),
        };
        let all = "<Category>All</Category>";
        let all = self.onvif_ask(&at, Some(clock), DEVICE, "GetCapabilities", all);
        let all = all.await?;
        let (media, ptz) = services(&all);
        let media = self.here(&media.ok_or_else(none)?)?;
        let ptz = ptz.and_then(|p| self.here(&p).ok());
        let all = self.onvif_ask(&media, Some(clock), MEDIA, "GetProfiles", "");
        let mut cameras = cameras(&all.await?);
        self.onvif_names(&media, clock, &mut cameras).await;
        if cameras.is_empty() {
            return Err("The ONVIF device has no camera".into());
        }
        let v = View {
            media,
            ptz,
            clock,
            cameras,
        };
        *kept = Some(v.clone());
        Ok(v)
    }

    /// Recorders often have only technical names, but the name of a camera is
    /// written into its picture.
    async fn onvif_names(&self, media: &Url, clock: i64, all: &mut [One]) {
        let ask = all.iter().map(|c| {
            let token = escape(&c.source);
            let args = format!("<ConfigurationToken>{token}</ConfigurationToken>");
            async move {
                let r = self.onvif_ask(media, Some(clock), MEDIA, "GetOSDs", &args);
                r.await.ok().and_then(|t| osd_name(&t))
            }
        });
        let found = futures_util::future::join_all(ask).await;
        for (i, name) in found.iter().enumerate() {
            let only = found.iter().filter(|n| *n == name).count() == 1;
            if let (Some(name), true) = (name, only) {
                all[i].name.clone_from(name);
            }
        }
    }

    async fn one(&self, channel: u8) -> Result<(View, One), String> {
        let v = self.onvif_view().await?;
        let one = v.cameras.get(usize::from(channel)).cloned();
        Ok((v, one.ok_or("The recorder has no such camera")?))
    }

    pub(super) async fn onvif_cameras(&self) -> Result<Vec<Channel>, String> {
        let v = self.onvif_view().await?;
        let all = (0..).zip(v.cameras).map(|(channel, c)| Channel {
            channel,
            name: c.name,
            online: true,
        });
        Ok(all.collect())
    }

    pub(super) async fn onvif_picture(&self, which: (u8, bool)) -> Result<Picture, String> {
        let known = self.ways.lock().await.get(&which).cloned();
        if let Some(way) = known {
            if let Ok(p) = self.by(&way, which).await {
                return Ok(p);
            }
            // The address may be good only for a while, and the camera may
            // have got other settings.
            self.ways.lock().await.remove(&which);
            *self.view.lock().await = None;
        }
        let (v, one) = self.one(which.0).await?;
        let profile = escape(if which.1 { &one.large } else { &one.small });
        let ask = |name: &'static str, more: &str| {
            let args = format!("{more}<ProfileToken>{profile}</ProfileToken>");
            let (at, clock) = (v.media.clone(), v.clock);
            async move {
                let r = self.onvif_ask(&at, Some(clock), MEDIA, name, &args).await?;
                let uri = text_of(&r, "Uri").ok_or("The camera gives no address")?;
                Ok::<_, String>(self.here(&uri)?.to_string())
            }
        };
        let why = match ask("GetSnapshotUri", "").await {
            Err(e) => e,
            Ok(u) => {
                let way = Way::Snapshot(u);
                match self.by(&way, which).await {
                    Err(e) => e,
                    Ok(p) => {
                        self.ways.lock().await.insert(which, way);
                        return Ok(p);
                    }
                }
            }
        };
        let tcp = "<StreamSetup><tt:Stream>RTP-Unicast</tt:Stream><tt:Transport><tt:Protocol>RTSP</tt:Protocol></tt:Transport></StreamSetup>";
        let way = Way::Rtsp(ask("GetStreamUri", tcp).await?);
        let p = self.by(&way, which).await;
        let p = p.map_err(|e| format!("{e}. It gives no still picture either: {why}"))?;
        let _ = self.no_still.set(why);
        self.ways.lock().await.insert(which, way);
        Ok(p)
    }

    async fn by(&self, way: &Way, which: (u8, bool)) -> Result<Picture, String> {
        match way {
            Way::Snapshot(u) => {
                let r = self.get(u).await?;
                image(content_type(&r), whole(r).await?)
            }
            Way::Rtsp(u) => {
                let program = Source::ffmpeg(&self.cfg, u).await?;
                self.open_stream(which, program, "ffmpeg").await
            }
        }
    }

    // ------------------------------------------------------------- turning

    pub(super) async fn onvif_able(&self, channel: u8) -> Result<Able, String> {
        let (v, one) = self.one(channel).await?;
        let Some(at) = &v.ptz else {
            return Ok(Able::default());
        };
        let profile = one.ptz.as_ref().unwrap_or(&one.small);
        let args = format!("<ProfileToken>{}</ProfileToken>", escape(profile));
        let all = self.onvif_ask(at, Some(v.clock), PTZ, "GetPresets", &args);
        // Not every one of them has positions.
        let ids = all.await.map(|t| presets(&t)).unwrap_or_default();
        // Some leave out that it turns, but have its positions.
        let silent = one.ptz.is_none() && !ids.is_empty();
        let can = |m: &&&str| match m.starts_with("zoom") {
            true => one.zooms || silent,
            false => one.turns || silent,
        };
        let about = About {
            moves: MOVES.iter().filter(can).map(|m| m.to_string()).collect(),
            steps: false,
            presets: ids.keys().cloned().collect(),
        };
        Ok((about, ids))
    }

    async fn onvif_order(&self, channel: u8, name: &str, args: &str) -> Result<(), String> {
        let (v, one) = self.one(channel).await?;
        let at = v.ptz.as_ref().ok_or(CANT)?;
        let profile = one.ptz.as_ref().unwrap_or(&one.small);
        let args = format!("<ProfileToken>{}</ProfileToken>{args}", escape(profile));
        let r = self.onvif_ask(at, Some(v.clock), PTZ, name, &args).await;
        r.map(|_| ())
    }

    pub(super) async fn onvif_start(&self, channel: u8, op: &str) -> Result<(), String> {
        let v = match op {
            "left" => r#"<tt:PanTilt x="-0.5" y="0"/>"#,
            "right" => r#"<tt:PanTilt x="0.5" y="0"/>"#,
            "up" => r#"<tt:PanTilt x="0" y="0.5"/>"#,
            "down" => r#"<tt:PanTilt x="0" y="-0.5"/>"#,
            "zoom_in" => r#"<tt:Zoom x="0.5"/>"#,
            _ => r#"<tt:Zoom x="-0.5"/>"#,
        };
        let v = format!("<Velocity>{v}</Velocity>");
        self.onvif_order(channel, "ContinuousMove", &v).await
    }

    pub(super) async fn onvif_stop(&self, channel: u8) -> Result<(), String> {
        let all = "<PanTilt>true</PanTilt><Zoom>true</Zoom>";
        self.onvif_order(channel, "Stop", all).await
    }

    pub(super) async fn onvif_go(&self, channel: u8, token: &str) -> Result<(), String> {
        let to = format!("<PresetToken>{}</PresetToken>", escape(token));
        self.onvif_order(channel, "GotoPreset", &to).await
    }
}

fn now() -> i64 {
    let t = SystemTime::now().duration_since(UNIX_EPOCH);
    t.map_or(0, |t| t.as_secs() as i64)
}

/// The WS-Security header, for the time of the device.
fn login(user: &str, password: &str, clock: i64) -> String {
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).expect("random numbers");
    let (d, t) = utc(u64::try_from(now() + clock).unwrap_or(0));
    let created = format!(
        "{}-{}-{}T{}:{}:{}Z",
        &d[..4],
        &d[4..6],
        &d[6..],
        &t[..2],
        &t[2..4],
        &t[4..]
    );
    let (user, nonce, digest) = (
        escape(user),
        base64(&nonce),
        proof(&nonce, &created, password),
    );
    format!(
        r#"<Security s:mustUnderstand="1" xmlns="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd"><UsernameToken><Username>{user}</Username><Password Type="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-username-token-profile-1.0#PasswordDigest">{digest}</Password><Nonce EncodingType="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-soap-message-security-1.0#Base64Binary">{nonce}</Nonce><Created xmlns="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd">{created}</Created></UsernameToken></Security>"#
    )
}

fn proof(nonce: &[u8], created: &str, password: &str) -> String {
    let h = Sha1::new().chain_update(nonce);
    let h = h.chain_update(created).chain_update(password);
    base64(&h.finalize())
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// ----------------------------------------------------------------- answers

/// By its name alone: every make has prefixes of its own.
fn child<'a>(n: Node<'a, 'a>, name: &str) -> Option<Node<'a, 'a>> {
    n.children().find(|c| c.tag_name().name() == name)
}

fn inside<'a>(n: Node<'a, 'a>, path: &[&str]) -> Option<&'a str> {
    let n = path.iter().try_fold(n, |n, name| child(n, name))?;
    n.text().map(str::trim).filter(|t| !t.is_empty())
}

fn named<'a>(d: &'a Document<'a>, name: &'static str) -> impl Iterator<Item = Node<'a, 'a>> {
    d.descendants().filter(move |n| n.tag_name().name() == name)
}

fn text_of(xml: &str, name: &'static str) -> Option<String> {
    let d = Document::parse(xml).ok()?;
    let t = named(&d, name).find_map(|n| n.text())?.trim().to_string();
    Some(t)
}

fn refused(xml: &str, status: StatusCode) -> Result<(), String> {
    if status == StatusCode::UNAUTHORIZED {
        return Err(WRONG_LOGIN.into());
    }
    let d = Document::parse(xml).map_err(|_| "No ONVIF camera answers there".to_string())?;
    let Some(f) = named(&d, "Fault").next() else {
        return match status.is_success() {
            true => Ok(()),
            false => Err(format!("The camera answered with {status}")),
        };
    };
    let all: Vec<_> = f.descendants().filter_map(|n| n.text()).collect();
    let has = |w: &str| all.iter().any(|t| t.contains(w));
    if has("NotAuthorized") || has("FailedAuthentication") || has("not authorized") {
        return Err(WRONG_LOGIN.into());
    }
    if has("NotSupported") {
        return Err(CANT.into());
    }
    let why = child(f, "Reason").and_then(|r| inside(r, &["Text"]));
    Err(format!(
        "The camera refused: {}",
        why.unwrap_or("no reason")
    ))
}

fn device_time(xml: &str) -> Option<i64> {
    let d = Document::parse(xml).ok()?;
    let t = named(&d, "UTCDateTime").next()?;
    let n = |path: [&str; 2]| inside(t, &path)?.parse::<u64>().ok();
    let day = days(
        n(["Date", "Year"])?,
        n(["Date", "Month"])?,
        n(["Date", "Day"])?,
    )?;
    let s = n(["Time", "Hour"])? * 3600 + n(["Time", "Minute"])? * 60 + n(["Time", "Second"])?;
    i64::try_from(day * 86_400 + s).ok()
}

/// The addresses for pictures and for turning.
fn services(xml: &str) -> (Option<String>, Option<String>) {
    let Ok(d) = Document::parse(xml) else {
        return (None, None);
    };
    let at = |name| {
        let all = named(&d, name).find_map(|n| inside(n, &["XAddr"]));
        all.map(String::from)
    };
    (at("Media"), at("PTZ"))
}

fn cameras(xml: &str) -> Vec<One> {
    let Ok(d) = Document::parse(xml) else {
        return Vec::new();
    };
    // One after the other as the device has them, by where the video is from.
    let mut all: Vec<(&str, u32, u32, One)> = Vec::new();
    for p in named(&d, "Profiles") {
        let (Some(token), Some(from)) = (
            p.attribute("token"),
            inside(p, &["VideoSourceConfiguration", "SourceToken"]),
        ) else {
            continue;
        };
        let size = ["VideoEncoderConfiguration", "Resolution", "Width"];
        let width = inside(p, &size).and_then(|w| w.parse().ok()).unwrap_or(0);
        let ptz = child(p, "PTZConfiguration");
        let has = |name| ptz.is_some_and(|z| child(z, name).is_some());
        let (turns, zooms) = (
            has("DefaultContinuousPanTiltVelocitySpace"),
            has("DefaultContinuousZoomVelocitySpace"),
        );
        // Some leave both out and can do it all the same.
        let both = ptz.is_some() && !turns && !zooms;
        let one = One {
            name: inside(p, &["VideoSourceConfiguration", "Name"])
                .unwrap_or("")
                .into(),
            source: child(p, "VideoSourceConfiguration")
                .and_then(|n| n.attribute("token"))
                .unwrap_or("")
                .into(),
            small: token.into(),
            large: token.into(),
            ptz: ptz.map(|_| token.into()),
            turns: turns || both,
            zooms: zooms || both,
        };
        match all.iter_mut().find(|(f, ..)| *f == from) {
            None => all.push((from, width, width, one)),
            Some((_, least, most, known)) => {
                if width < *least {
                    (*least, known.small) = (width, one.small);
                }
                if width > *most {
                    (*most, known.large) = (width, one.large);
                }
                if known.ptz.is_none() {
                    (known.ptz, known.turns, known.zooms) = (one.ptz, one.turns, one.zooms);
                }
            }
        }
    }
    let mut all: Vec<_> = all.into_iter().map(|(.., one)| one).collect();
    let names: Vec<_> = all.iter().map(|c| c.name.clone()).collect();
    for (i, c) in all.iter_mut().enumerate() {
        // Many call every camera the same.
        if c.name.is_empty() || names.iter().filter(|n| **n == c.name).count() > 1 {
            c.name = format!("Camera {}", i + 1);
        }
    }
    all
}

/// The text in the picture that is not the date or the time.
fn osd_name(xml: &str) -> Option<String> {
    let d = Document::parse(xml).ok()?;
    let plain = |n: Node| {
        let kind = inside(n, &["Type"])?.to_string();
        let text = inside(n, &["PlainText"])?.to_string();
        (kind == "Plain").then_some(text)
    };
    let name = named(&d, "TextString").find_map(plain);
    name.filter(|t| t.chars().count() <= 40)
}

/// Name → token.
fn presets(xml: &str) -> BTreeMap<String, String> {
    let Ok(d) = Document::parse(xml) else {
        return BTreeMap::new();
    };
    let one = |p: Node| {
        let token = p.attribute("token")?;
        let name = child(p, "Name").and_then(|n| n.text()).unwrap_or("").trim();
        let name = if name.is_empty() { token } else { name };
        Some((name.to_string(), token.to_string()))
    };
    named(&d, "Preset").filter_map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_login_is_as_in_onvifs_own_example() {
        // ONVIF Application Programmer's Guide, 6.1.1.3.
        let nonce = b"\x2c\xaa\x88\xe8\x6f\xc0\x8a\x42\x82\x42\xb3\x74\xce\xa6\x45\x96";
        assert_eq!(base64(nonce), "LKqI6G/AikKCQrN0zqZFlg==");
        let p = proof(nonce, "2010-09-16T07:50:45Z", "userpassword");
        assert_eq!(p, "tuOSpGlFlIXsozq4HFNeeGeFLEI=");
        assert_eq!(escape("a<b>&\"c"), "a&lt;b&gt;&amp;&quot;c");
    }

    #[test]
    fn answers() {
        let t = device_time(
            "<x:UTCDateTime xmlns:x='y'><x:Time><x:Hour>7</x:Hour><x:Minute>50</x:Minute><x:Second>45</x:Second></x:Time><x:Date><x:Year>2010</x:Year><x:Month>9</x:Month><x:Day>16</x:Day></x:Date></x:UTCDateTime>",
        );
        assert_eq!(t, Some(1_284_623_445));
        // Two cameras, the first with two sizes, both called the same.
        let p = |token: &str, from: &str, w: u32, more: &str| {
            format!("<Profiles token='{token}'><VideoSourceConfiguration token='v'><Name>V</Name><SourceToken>{from}</SourceToken></VideoSourceConfiguration><VideoEncoderConfiguration><Resolution><Width>{w}</Width></Resolution></VideoEncoderConfiguration>{more}</Profiles>")
        };
        let turns = "<PTZConfiguration><DefaultContinuousPanTiltVelocitySpace>u</DefaultContinuousPanTiltVelocitySpace></PTZConfiguration>";
        let all = [
            p("a", "1", 2560, ""),
            p("b", "1", 640, turns),
            p("c", "2", 1920, ""),
        ];
        let all = cameras(&format!("<r>{}</r>", all.concat()));
        assert_eq!(all.len(), 2);
        let c = &all[0];
        assert_eq!((&*c.name, &*c.small, &*c.large), ("Camera 1", "b", "a"));
        assert_eq!(
            (c.ptz.as_deref(), c.turns, c.zooms),
            (Some("b"), true, false)
        );
        assert_eq!((&*all[1].small, &all[1].ptz), ("c", &None));
        let osd = |kind: &str, text: &str| {
            format!("<OSDs><TextString><Type>{kind}</Type>{text}</TextString></OSDs>")
        };
        let all = osd("DateAndTime", "") + &osd("Plain", "<PlainText>CAM-Tower</PlainText>");
        assert_eq!(
            osd_name(&format!("<r>{all}</r>")).as_deref(),
            Some("CAM-Tower")
        );
        let f = "<e><Fault><Code><Subcode><Value>ter:NotAuthorized</Value></Subcode></Code></Fault></e>";
        assert_eq!(refused(f, StatusCode::BAD_REQUEST), Err(WRONG_LOGIN.into()));
    }
}
