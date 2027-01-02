// SPDX-License-Identifier: GPL-3.0-or-later
//! The bridge's own REST API.
//!
//! - `GET  /api/state`              all state values
//! - `GET  /api/state/{key}`        one value
//! - `PUT  /api/state/{key}`        set a value (JSON: number, bool or string)
//! - `POST /api/mappings/{name}`    run a mapping's action (`?pressed=false` to release)
//! - `GET  /api/profile`            the active profile (JSON)
//! - `GET  /api/profile/yaml`       the profile file as text
//! - `PUT  /api/profile/yaml`       replace the profile file (validated) and reload
//! - `POST /api/profile/check`      validate profile text without saving
//! - `POST /api/profile/reload`     load the profile file again
//! - `POST /api/mappings`           add a mapping (JSON), e.g. from MIDI-learn
//! - `PUT  /api/mappings/{name}`    replace a mapping (JSON), in place
//! - `DELETE /api/mappings/{name}`  remove a mapping
//! - `POST /api/feedback`           add a feedback rule (JSON)
//! - `GET  /api/status`             surfaces and endpoints: connected or not
//! - `GET  /api/midi/ports`         MIDI ports of this computer
//! - `GET  /api/serial/ports`       serial ports of this computer
//! - `GET  /api/host?to=IP`         this computer's address on the way to IP
//! - `PUT  /api/surfaces/{name}`    add or replace a surface (JSON)
//! - `DELETE /api/surfaces/{name}`  remove a surface
//! - `PUT  /api/endpoints/{name}`   add or replace an endpoint (JSON)
//! - `DELETE /api/endpoints/{name}` remove an endpoint
//! - `PUT  /api/devices/{name}/enabled` switch a surface or endpoint on or off (JSON bool)
//! - `PUT  /api/selectors/{name}`   add or replace a selector (JSON list of choices)
//! - `DELETE /api/selectors/{name}` remove a selector
//! - `POST /api/endpoints/test`     connect to an endpoint once and read the frequency
//! - `GET  /api/starters`           ready-made mappings (from the examples)
//! - `POST /api/starters/{id}`      add them for `{surface, endpoint}`
//! - `POST /api/qsos/{endpoint}`   log a QSO to Wavelog, or send it to the program of a logger
//!   endpoint (see `shackhub_core::qso::NewQso`)
//! - `GET  /api/qsos/{endpoint}/stations` the station locations of its accounts
//! - `GET  /api/qsos/{endpoint}/lookup?account=&radio=&mode=&call=&callbook=` what Wavelog knows
//! - `GET`, `PUT /api/contest`      the contest and its number: `{on, name, sent, count}`
//! - `GET  /api/qsos/{endpoint}/worked?account=&stations=1,2` the stations in the log of these station locations
//! - `GET  /api/qsos`               QSOs that are not in Wavelog yet
//! - `POST`, `DELETE /api/qsos/waiting/{id}` send one again now, or give it up
//! - `POST /api/spots/{cluster}`    send a spot to a DX cluster (see `shackhub_core::dxcluster::NewSpot`)
//! - `PUT  /api/psk_reporter`      set `{enabled, antenna, heard_by}`: tell PSK Reporter what FT8 and FT4 hear, and ask it who hears us
//! - `GET  /api/camera/{endpoint}?channel=` what a webcam can do; `…/picture?channel=&large=` its picture (`x-live: 1` from a stream); `…/cameras` all of a recorder (admins)
//! - `POST /api/camera/{endpoint}?channel=` `{move}` (`left`, … `stop`; again at least each second while it shall go on) or `{go}` to a position
//! - `GET  /api/heard_by`          the stations that hear us, if that is switched on
//! - `PUT  /api/station`           set `{call, grid}` for FT8 and FT4, or remove it (empty)
//! - `PUT  /api/qrz`               set `{username, password}` for QRZ.com, or remove it (empty)
//! - `PUT  /api/operators`         others who take turns: `[{call, grid}, …]`
//! - `PUT  /api/operator`          who operates now: `{call}`, one of them
//! - `GET  /api/callbook?call=`    name, locator and country of a station, from QRZ.com
//! - `GET  /api/recordings`         the recordings, and `/api/recordings/{name}` one as a WAV file
//! - `PUT  /api/recordings/{name}`  import a WAV file (16 bit)
//! - `POST /api/recordings/{name}`  rename it: `{name}`
//! - `DELETE /api/recordings/{name}` delete it
//! - `GET  /api/record/{endpoint}/{rx}?radio=&microphone=` record (WebSocket)
//! - `GET  /api/ws`                 WebSocket with live events (see `hub.rs`)
//! - `GET  /`                       the web UI

use crate::audio_stream::{For, Source};
use crate::auth::{self, Auth, Who};
use crate::endpoint_util::json_to_value;
use crate::ft8_qso::{Command, Env, Operators, Settings, Start};
use crate::heard_by::Ears;
use crate::hub::Hub;
use crate::listener::{Allowed, Seat, Seats};
use crate::opus::Compressor;
use crate::pskreporter_client::{Reporter, Setup};
use crate::recorder::{self, Recording, Shelf};
use crate::runtime::{Event, PanelMessage};
use crate::skimmer_stream::Kind;
use crate::spectrum_stream::{Source as Signal, Tuned};
use crate::tx_level::Book;
use crate::wavelog_client::{Answer, Ask};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::Response;
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::Extension;
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use shackhub_core::config::{
    Endpoint, Feedback, LogFormat, Mapping, Memory, Profile, PskReporter, Qrz, Role, Safety,
    Station, Surface, User,
};
use shackhub_core::cw_keyer;
use shackhub_core::dxcluster::NewSpot;
use shackhub_core::engine::PanelInput;
use shackhub_core::panel::Rights;
use shackhub_core::panel_edit::{self, PanelDoc};
use shackhub_core::profile_edit;
use shackhub_core::qso::{self, NewQso, Waiting};
use shackhub_core::recorder::{Info, Side};
use shackhub_core::state::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use tokio::sync::watch;

pub enum ApiRequest {
    GetState(oneshot::Sender<BTreeMap<String, Value>>),
    SetState {
        key: String,
        value: Value,
        /// The error says why the safety rules refused it.
        reply: oneshot::Sender<Result<(), String>>,
    },
    Trigger {
        name: String,
        pressed: bool,
        /// False: the mapping may not key the radio (the account has no
        /// TX right); keying and raw commands are then left out.
        allow_tx: bool,
        /// None: no mapping of that name; Some(false): refused (TX).
        reply: oneshot::Sender<Option<bool>>,
    },
    GetProfile(oneshot::Sender<serde_json::Value>),
    /// For a Wavelog endpoint. The answer goes back by itself; it never
    /// comes if there is no such endpoint.
    Wavelog {
        endpoint: String,
        ask: crate::wavelog_client::Ask,
    },
    /// For a webcam. As with `Wavelog`, no answer without the endpoint.
    Camera {
        endpoint: String,
        /// The camera on a recorder.
        channel: Option<u8>,
        /// False: only a camera that a panel shows.
        any: bool,
        ask: crate::camera_client::Ask,
    },
    /// For a DX cluster. As with `Wavelog`, no answer without the endpoint.
    Spot {
        cluster: String,
        ask: crate::dxcluster_client::Ask,
    },
    Reload(oneshot::Sender<Result<String, String>>),
}

#[derive(Clone)]
struct Api {
    events: UnboundedSender<Event>,
    hub: Hub,
    path: PathBuf,
    /// The web UI's address; a change moves the server to it.
    listen: std::sync::Arc<watch::Sender<String>>,
    /// The `--listen` given on the command line, which wins over the profile
    /// at the next start.
    flag: Option<String>,
    auth: Auth,
    streams: crate::spectrum_stream::Streams,
    sounds: crate::audio_stream::Streams,
    ft8: crate::ft8_stream::Streams,
    ft8_tx: Operators,
    skimmers: crate::skimmer_stream::Streams,
    levels: Book,
    shelf: Shelf,
    qrz: crate::qrz_client::Client,
    places: crate::place_client::Client,
    psk: Reporter,
    ears: Ears,
    contest: std::sync::Arc<crate::contest::Counter>,
    seats: Seats,
}

impl Api {
    async fn ask<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<T>) -> ApiRequest,
    ) -> Result<T, StatusCode> {
        let (tx, rx) = oneshot::channel();
        self.events
            .send(Event::Api(make(tx)))
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        rx.await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
    }
}

pub async fn serve(
    listen: String,
    flag: Option<String>,
    events: UnboundedSender<Event>,
    hub: Hub,
    path: PathBuf,
    levels: Book,
    shelf: Shelf,
) {
    let (listen_tx, mut listen_rx) = watch::channel(listen);
    let app = Router::new()
        .route("/", get(|| async { page(INDEX_HTML.to_string()) }))
        // What a browser needs to install the page as an app.
        .route(
            "/manifest.webmanifest",
            get(|| async { manifest("ShackHub", "") }),
        )
        .route(
            "/icons/{file}",
            get(|Path(f): Path<String>| async move { icon(&f) }),
        )
        // One panel alone, for a bookmark on a tablet or phone.
        .route(
            "/panel/{name}",
            get(|uri: Uri| async move { panel_page("../", &uri) }),
        )
        .route(
            "/panel/{name}/",
            get(|uri: Uri| async move { panel_page("../../", &uri) }),
        )
        .route(
            "/panel/{name}/manifest.webmanifest",
            get(|Path(n): Path<String>| async move { manifest(&n.replace('_', " "), "../../") }),
        )
        .route(
            "/app.js",
            get(|| async { static_file("text/javascript", APP_JS) }),
        )
        .route(
            "/panels.js",
            get(|| async { static_file("text/javascript", PANELS_JS) }),
        )
        .route(
            "/panel-editor.js",
            get(|| async { static_file("text/javascript", PANEL_EDITOR_JS) }),
        )
        .route(
            "/rules.js",
            get(|| async { static_file("text/javascript", RULES_JS) }),
        )
        .route(
            "/style.css",
            get(|| async { static_file("text/css", STYLE_CSS) }),
        )
        .route(
            "/commands.json",
            get(|| async { static_file("application/json", COMMANDS_JSON) }),
        )
        .route(
            "/bandplan.json",
            get(|| async { static_file("application/json", BANDPLAN_JSON) }),
        )
        .route(
            "/places.json",
            get(|| async { static_file("application/json", PLACES_JSON) }),
        )
        .route(
            "/prefixes.json",
            get(|| async { static_file("application/json", PREFIXES_JSON) }),
        )
        .route(
            "/coast.json",
            get(|| async { static_file("application/json", COAST_JSON) }),
        )
        .route("/api/state", get(all_state))
        .route("/api/state/{key}", get(one_state).put(set_state))
        .route("/api/mappings", post(add_mapping))
        .route("/api/feedback", post(add_feedback))
        .route(
            "/api/mappings/{name}",
            post(trigger).put(update_mapping).delete(delete_mapping),
        )
        .route("/api/profile", get(profile))
        .route(
            "/api/profile/yaml",
            get(profile_yaml).put(save_profile_yaml),
        )
        .route("/api/profile/check", post(check_profile))
        .route("/api/profile/reload", post(reload))
        .route("/api/status", get(status))
        .route("/api/midi/ports", get(midi_ports))
        .route("/api/serial/ports", get(serial_ports))
        .route("/api/sound-devices", get(sound_devices))
        .route("/api/host", get(host_address))
        .route("/api/server", get(get_server).put(put_server))
        .route("/api/region", axum::routing::put(put_region))
        .route("/api/safety", axum::routing::put(put_safety))
        .route("/api/rules/{section}", get(get_rules).post(add_rule))
        .route("/api/rules/{section}/{index}", axum::routing::put(put_rule))
        .route("/api/station", axum::routing::put(put_station))
        .route("/api/operators", axum::routing::put(put_operators))
        .route("/api/operator", axum::routing::put(put_operator))
        .route("/api/heard_by", get(heard_by))
        .route("/api/camera/{endpoint}", get(camera).post(move_camera))
        .route("/api/camera/{endpoint}/picture", get(camera_picture))
        .route("/api/camera/{endpoint}/cameras", get(cameras))
        .route("/api/psk_reporter", axum::routing::put(put_psk_reporter))
        .route("/api/qrz", axum::routing::put(put_qrz))
        .route("/api/callbook", get(callbook))
        .route("/api/places", get(places))
        .route(
            "/api/antenna-ports/{name}",
            axum::routing::put(put_antenna_port).delete(delete_antenna_port),
        )
        .route(
            "/api/memories/{name}",
            axum::routing::put(put_memory).delete(delete_memory),
        )
        .route(
            "/api/directions/{name}",
            axum::routing::put(put_direction).delete(delete_direction),
        )
        .route(
            "/api/surfaces/{name}",
            axum::routing::put(put_surface).delete(delete_surface),
        )
        .route("/api/panel-template", get(panel_template))
        .route("/api/panel-preview/{name}", post(panel_preview))
        .route(
            "/api/panels/{name}",
            get(get_panel).put(put_panel).delete(delete_panel),
        )
        .route(
            "/api/endpoints/{name}",
            axum::routing::put(put_endpoint).delete(delete_endpoint),
        )
        .route(
            "/api/selectors/{name}",
            axum::routing::put(put_selector).delete(delete_selector),
        )
        .route("/api/endpoints/test", post(test_endpoint))
        .route(
            "/api/devices/{name}/enabled",
            axum::routing::put(put_enabled),
        )
        .route("/api/spots/{cluster}", post(send_spot))
        .route("/api/contest", get(contest).put(set_contest))
        .route("/api/qsos", get(waiting_qsos))
        .route("/api/qsos/{endpoint}", post(log_qso))
        .route("/api/qsos/{endpoint}/stations", get(qso_stations))
        .route("/api/qsos/{endpoint}/lookup", get(qso_lookup))
        .route("/api/qsos/{endpoint}/worked", get(qsos_worked))
        .route("/api/qsos/waiting/{id}", post(retry_qso).delete(delete_qso))
        .route("/api/starters", get(starters))
        .route("/api/starters/{id}", post(apply_starter))
        .route("/api/ws", get(ws))
        .route("/api/spectrum/{endpoint}/{rx}", get(spectrum))
        .route("/api/audio/{endpoint}/{rx}", get(audio))
        .route("/api/record/{endpoint}/{rx}", get(record))
        .route("/api/recordings", get(recordings))
        .route(
            "/api/recordings/{name}",
            get(recording)
                .put(import_recording)
                .post(rename_recording)
                .delete(delete_recording),
        )
        .route("/api/ft8/{endpoint}/{rx}", get(ft8))
        .route("/api/cw/{endpoint}/{rx}", get(cw))
        .route("/api/rtty/{endpoint}/{rx}", get(rtty))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/visit", post(visit))
        .route("/api/me", get(me))
        .route("/api/users", get(list_users))
        .route(
            "/api/users/{name}",
            axum::routing::put(put_user).delete(delete_user),
        );
    let psk = {
        let (events, path) = (events.clone(), path.clone());
        Reporter::start(move |radio| psk_setup(events.clone(), path.clone(), radio))
    };
    let ears = {
        let path = path.clone();
        let mut seen = None;
        let mut last = None;
        let look = move || {
            let m = std::fs::metadata(&path).ok()?;
            let is = Some((m.modified().ok()?, m.len()));
            if is != seen {
                last = ears_setup(&path);
                seen = is;
            }
            last.clone()
        };
        Ears::start(look)
    };
    let api = Api {
        events: events.clone(),
        contest: std::sync::Arc::new(crate::contest::Counter::beside(&path, hub.clone())),
        auth: Auth::new(path.clone()),
        streams: Default::default(),
        sounds: crate::audio_stream::Streams::new(hub.signals()),
        hub,
        ft8: Default::default(),
        ft8_tx: Default::default(),
        skimmers: Default::default(),
        levels,
        shelf,
        seats: Default::default(),
        qrz: Default::default(),
        places: Default::default(),
        psk,
        ears,
        path,
        listen: std::sync::Arc::new(listen_tx),
        flag,
    };
    let app = app
        .layer(axum::middleware::from_fn_with_state(api.clone(), guard))
        .with_state(api);
    let mut current: Option<String> = None;
    loop {
        let wanted = listen_rx.borrow_and_update().clone();
        let listener = match tokio::net::TcpListener::bind(&wanted).await {
            Ok(l) => Some((wanted.clone(), l)),
            Err(e) => {
                let _ = events.send(Event::Log(format!(
                    "web server: cannot listen on {wanted}: {e}"
                )));
                // Go back to the address that worked, if there was one.
                match &current {
                    Some(old) => tokio::net::TcpListener::bind(old)
                        .await
                        .ok()
                        .map(|l| (old.clone(), l)),
                    None => None,
                }
            }
        };
        let Some((addr, l)) = listener else { return };
        let _ = events.send(Event::Log(format!("web UI on http://{addr}/")));
        current = Some(addr);
        let server = tokio::spawn(std::future::IntoFuture::into_future(axum::serve(
            l,
            app.clone(),
        )));
        if listen_rx.changed().await.is_err() {
            let _ = server.await;
            return;
        }
        // Let the answer to the change reach the page, then move. Aborting
        // also closes open WebSockets, which a graceful stop would wait for.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        server.abort();
        let _ = server.await;
    }
}

/// The web UI's address: in use now, in the profile, and from `--listen`.
async fn get_server(State(api): State<Api>) -> Json<serde_json::Value> {
    let profile = api
        .read_profile()
        .ok()
        .and_then(|t| Profile::from_yaml(&t).ok())
        .and_then(|p| p.server.map(|s| s.listen));
    let in_use = api.listen.borrow().clone();
    let port = in_use.rsplit(':').next().unwrap_or("8737").to_string();
    let lan = crate::xctl_surface::local_address_towards("192.0.2.1")
        .map(|ip| format!("http://{ip}:{port}/"));
    Json(serde_json::json!({
        "in_use": in_use,
        "profile": profile,
        "flag": api.flag,
        "lan_url": lan,
    }))
}

#[derive(serde::Deserialize)]
struct ServerBody {
    listen: String,
}

/// Save a new address to the profile and move the web UI there now.
async fn put_server(State(api): State<Api>, Json(body): Json<ServerBody>) -> impl IntoResponse {
    let listen = body.listen.trim().to_string();
    // On another port the new address can be tried first, so a busy port
    // is reported instead of saved. (The same port is still taken by us.)
    let port = |a: &str| a.rsplit(':').next().map(str::to_string);
    let current = api.listen.borrow().clone();
    if profile_edit::check_listen(&listen).is_ok() && port(&listen) != port(&current) {
        if let Err(e) = tokio::net::TcpListener::bind(&listen).await {
            return outcome(Err(format!("cannot listen on {listen}: {e}")));
        }
    }
    let r = (|| {
        let text = api.read_profile()?;
        let new = profile_edit::set_server_listen(&text, &listen)?;
        api.write_profile(&new)?;
        let mut msg = format!("Saved. The web UI now listens on {listen}.");
        if let Some(f) = &api.flag {
            msg.push_str(&format!(
                " Note: the bridge was started with --listen {f}, which wins at the next start; remove it (or reinstall the autostart service) to keep this setting."
            ));
        }
        Ok(msg)
    })();
    if r.is_ok() {
        api.listen.send_replace(listen);
    }
    outcome(r)
}

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const PANELS_JS: &str = include_str!("../web/panels.js");
const RULES_JS: &str = include_str!("../web/rules.js");
const PANEL_EDITOR_JS: &str = include_str!("../web/panel-editor.js");
const STYLE_CSS: &str = include_str!("../web/style.css");
/// Command reference, built by tools/build_catalog.py.
const COMMANDS_JSON: &str = include_str!("../web/commands.json");

/// The IARU band plans for the band maps.
const BANDPLAN_JSON: &str = include_str!("../web/bandplan.json");

/// Countries and cities, built by tools/build_places.py.
const PLACES_JSON: &str = include_str!("../web/places.json");

/// Which country a callsign is from, built by tools/build_prefixes.py.
const PREFIXES_JSON: &str = include_str!("../web/prefixes.json");

/// Land and borders for the world map, built by tools/build_coast.py.
const COAST_JSON: &str = include_str!("../web/coast.json");

/// Ask again each time, so that an update never mixes old and new files.
const FRESH: (header::HeaderName, &str) = (header::CACHE_CONTROL, "no-cache");

fn page(html: String) -> Response {
    ([FRESH], Html(html)).into_response()
}

/// The page, with links relative to where it really is, and as an app of its
/// own.
fn panel_page(base: &str, uri: &Uri) -> Response {
    let name = uri.path().trim_end_matches('/').rsplit('/').next();
    // Still percent-encoded; these few may be in an address as they are.
    let name = name
        .unwrap_or_default()
        .replace('&', "%26")
        .replace('"', "%22")
        .replace('<', "%3C");
    let html = INDEX_HTML
        .replacen("<head>", &format!("<head>\n<base href=\"{base}\">"), 1)
        .replacen(
            "href=\"manifest.webmanifest\"",
            &format!("href=\"panel/{name}/manifest.webmanifest\""),
            1,
        );
    page(html)
}

fn static_file(mime: &'static str, body: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, mime), FRESH], body)
}

/// The web app manifest. All addresses are relative to the manifest's own, so
/// they also fit behind a reverse proxy on a subpath.
fn manifest(name: &str, root: &str) -> Response {
    let icon = |file: &str, size: &str, purpose: &str| {
        serde_json::json!({
            "src": format!("{root}icons/{file}"),
            "sizes": size,
            "type": "image/png",
            "purpose": purpose,
        })
    };
    let m = serde_json::json!({
        "name": name,
        "short_name": name,
        "start_url": "./",
        "scope": "./",
        "display": "standalone",
        "background_color": "#0f1216",
        "theme_color": "#171b21",
        "icons": [
            icon("icon-192.png", "192x192", "any"),
            icon("icon-512.png", "512x512", "any"),
            icon("maskable-512.png", "512x512", "maskable"),
        ],
    });
    (
        [(header::CONTENT_TYPE, "application/manifest+json"), FRESH],
        m.to_string(),
    )
        .into_response()
}

fn icon(file: &str) -> Response {
    let body: &'static [u8] = match file {
        "icon-192.png" => include_bytes!("../web/icons/icon-192.png"),
        "icon-512.png" => include_bytes!("../web/icons/icon-512.png"),
        "maskable-512.png" => include_bytes!("../web/icons/maskable-512.png"),
        "apple-touch-icon.png" => include_bytes!("../web/icons/apple-touch-icon.png"),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    ([(header::CONTENT_TYPE, "image/png"), FRESH], body).into_response()
}

#[derive(serde::Serialize)]
struct Outcome {
    ok: bool,
    message: String,
}

fn outcome(r: Result<String, String>) -> (StatusCode, Json<Outcome>) {
    match r {
        Ok(message) => (StatusCode::OK, Json(Outcome { ok: true, message })),
        Err(message) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(Outcome { ok: false, message }),
        ),
    }
}

impl Api {
    async fn reload(&self) -> Result<String, String> {
        let r = self.ask(ApiRequest::Reload).await;
        // Each callsign has its own number.
        self.contest.operator();
        r.map_err(|_| "the bridge is not running".to_string())?
    }

    fn read_profile(&self) -> Result<String, String> {
        std::fs::read_to_string(&self.path)
            .map_err(|e| format!("cannot read {}: {e}", self.path.display()))
    }

    /// Write the profile file; the previous version is kept as `.bak`.
    fn write_profile(&self, text: &str) -> Result<(), String> {
        let bak = self.path.with_extension("yaml.bak");
        let _ = std::fs::copy(&self.path, bak);
        std::fs::write(&self.path, text)
            .map_err(|e| format!("cannot write {}: {e}", self.path.display()))
    }

    async fn save_and_reload(&self, text: &str) -> Result<String, String> {
        Profile::from_yaml(text).map_err(|e| e.to_string())?;
        self.write_profile(text)?;
        self.reload().await
    }
}

async fn profile_yaml(State(api): State<Api>) -> Result<String, (StatusCode, String)> {
    api.read_profile()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn save_profile_yaml(State(api): State<Api>, body: String) -> impl IntoResponse {
    outcome(api.save_and_reload(&body).await)
}

async fn check_profile(body: String) -> impl IntoResponse {
    outcome(
        Profile::from_yaml(&body)
            .map(|p| {
                format!(
                    "OK: {} surfaces, {} endpoints, {} mappings, {} feedback rules",
                    p.surfaces.len(),
                    p.endpoints.len(),
                    p.mappings.len(),
                    p.feedback.len()
                )
            })
            .map_err(|e| e.to_string()),
    )
}

async fn reload(State(api): State<Api>) -> impl IntoResponse {
    outcome(api.reload().await)
}

async fn add_mapping(
    State(api): State<Api>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    let r = async {
        let m: Mapping = serde_json::from_value(body).map_err(|e| format!("mapping: {e}"))?;
        let text = api.read_profile()?;
        let new = profile_edit::insert_mapping(&text, &m)?;
        api.save_and_reload(&new).await
    }
    .await;
    outcome(r)
}

async fn add_feedback(
    State(api): State<Api>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    let r = async {
        let f: Feedback = serde_json::from_value(body).map_err(|e| format!("feedback: {e}"))?;
        let text = api.read_profile()?;
        let new = profile_edit::insert_feedback(&text, &f)?;
        api.save_and_reload(&new).await
    }
    .await;
    outcome(r)
}

async fn update_mapping(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    let r = async {
        let m: Mapping = serde_json::from_value(body).map_err(|e| format!("mapping: {e}"))?;
        let text = api.read_profile()?;
        let (new, moved) = profile_edit::replace_mapping_and_feedback(&text, &name, &m)?;
        let msg = api.save_and_reload(&new).await?;
        Ok(match moved {
            0 => msg,
            1 => format!("{msg}; its feedback now follows the new key too"),
            n => format!("{msg}; {n} feedback rules now follow the new key too"),
        })
    }
    .await;
    outcome(r)
}

async fn delete_mapping(State(api): State<Api>, Path(name): Path<String>) -> impl IntoResponse {
    let r = async {
        let text = api.read_profile()?;
        let new = profile_edit::remove_mapping(&text, &name)?;
        api.save_and_reload(&new).await
    }
    .await;
    outcome(r)
}

async fn status(State(api): State<Api>, Extension(who): Extension<Who>) -> Json<serde_json::Value> {
    if who.role == Role::Listener {
        return Json(serde_json::json!({}));
    }
    Json(serde_json::to_value(api.hub.status_snapshot()).unwrap_or_default())
}

async fn midi_ports() -> Json<serde_json::Value> {
    let (inputs, outputs) = tokio::task::spawn_blocking(crate::runtime::midi_ports)
        .await
        .unwrap_or_default();
    Json(serde_json::json!({ "inputs": inputs, "outputs": outputs }))
}

fn valid_name(name: &str) -> Result<(), String> {
    if !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        Ok(())
    } else {
        Err("use letters, digits, '_' and '-' for the name".into())
    }
}

async fn put_entry(
    api: &Api,
    section: &str,
    name: &str,
    body: serde_json::Value,
) -> Result<String, String> {
    valid_name(name)?;
    let mut body = body;
    let text = api.read_profile()?;
    // `enabled` is not part of the entry's shape. An edit that does not
    // mention it keeps a switched-off entry off.
    let enabled = match body.as_object_mut().and_then(|o| o.remove("enabled")) {
        Some(v) => v.as_bool(),
        None => Profile::from_yaml(&text).ok().map(|p| p.is_enabled(name)),
    };
    // Check the shape first, for a clear message.
    match section {
        "surfaces" => serde_json::from_value::<Surface>(body.clone()).map(|_| ()),
        "selectors" => serde_json::from_value::<Vec<String>>(body.clone()).map(|_| ()),
        _ => serde_json::from_value::<Endpoint>(body.clone()).map(|_| ()),
    }
    .map_err(|e| format!("{name}: {e}"))?;
    if enabled == Some(false) && section != "selectors" {
        if let Some(o) = body.as_object_mut() {
            o.insert("enabled".into(), false.into());
        }
    }
    let new = profile_edit::upsert_map_entry(&text, section, name, &body)?;
    api.save_and_reload(&new).await
}

async fn delete_entry(api: &Api, section: &str, name: &str) -> Result<String, String> {
    let text = api.read_profile()?;
    let new = profile_edit::remove_map_entry(&text, section, name).map_err(|e| {
        if e.contains("unknown") || e.contains("not defined") {
            format!("'{name}' is still used by mappings or feedback; remove those first ({e})")
        } else {
            e
        }
    })?;
    api.save_and_reload(&new).await
}

/// Switch a surface or endpoint on or off; it keeps its settings and mappings.
async fn put_enabled(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(on): Json<bool>,
) -> impl IntoResponse {
    let r = async {
        let p = Profile::from_yaml(&api.read_profile()?).map_err(|e| e.to_string())?;
        let (section, mut body) = if let Some(s) = p.surfaces.get(&name) {
            (
                "surfaces",
                serde_json::to_value(s).map_err(|e| e.to_string())?,
            )
        } else if let Some(e) = p.endpoints.get(&name) {
            (
                "endpoints",
                serde_json::to_value(e).map_err(|e| e.to_string())?,
            )
        } else {
            return Err(format!("no surface or endpoint called '{name}'"));
        };
        if let Some(o) = body.as_object_mut() {
            o.insert("enabled".into(), on.into());
        }
        put_entry(&api, section, &name, body).await
    }
    .await;
    outcome(r)
}

async fn put_surface(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    outcome(put_entry(&api, "surfaces", &name, body).await)
}

async fn delete_surface(State(api): State<Api>, Path(name): Path<String>) -> impl IntoResponse {
    outcome(delete_entry(&api, "surfaces", &name).await)
}

/// The ready-made panel, to start an own one from; null without a radio.
async fn panel_template(State(api): State<Api>) -> impl IntoResponse {
    let r = api
        .read_profile()
        .and_then(|t| Profile::from_yaml(&t).map_err(|e| e.to_string()));
    match r {
        Ok(p) => Json(serde_json::json!(panel_edit::template(&p))).into_response(),
        Err(e) => outcome(Err(e)).into_response(),
    }
}

/// A panel with its mappings and feedback, as they are in the file.
async fn get_panel(State(api): State<Api>, Path(name): Path<String>) -> impl IntoResponse {
    match api.read_profile().and_then(|t| panel_edit::read(&t, &name)) {
        Ok(Some(p)) => Json(p).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => outcome(Err(e)).into_response(),
    }
}

/// What the panel in the editor would show, before it is saved.
async fn panel_preview(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(doc): Json<PanelDoc>,
) -> impl IntoResponse {
    let state = match api.ask(ApiRequest::GetState).await {
        Ok(s) => s,
        Err(code) => return code.into_response(),
    };
    match api
        .read_profile()
        .and_then(|t| panel_edit::preview(&t, &name, &doc, &state))
    {
        Ok(shows) => Json(shows).into_response(),
        Err(e) => outcome(Err(e)).into_response(),
    }
}

#[derive(serde::Deserialize)]
struct PutPanel {
    panel: PanelDoc,
    /// What the editor started from.
    was: Option<PanelDoc>,
}

async fn put_panel(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(body): Json<PutPanel>,
) -> impl IntoResponse {
    let r = async {
        let new = panel_edit::write(&api.read_profile()?, &name, &body.panel, body.was.as_ref())?;
        api.save_and_reload(&new).await
    }
    .await;
    outcome(r)
}

async fn delete_panel(State(api): State<Api>, Path(name): Path<String>) -> impl IntoResponse {
    let r = async {
        let new = panel_edit::remove(&api.read_profile()?, &name)?;
        api.save_and_reload(&new).await
    }
    .await;
    outcome(r)
}

async fn put_endpoint(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    outcome(put_entry(&api, "endpoints", &name, body).await)
}

async fn delete_endpoint(State(api): State<Api>, Path(name): Path<String>) -> impl IntoResponse {
    outcome(delete_entry(&api, "endpoints", &name).await)
}

/// A selector: the list of choices, e.g. `["thetis", "ftx1"]`.
async fn put_selector(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    outcome(put_entry(&api, "selectors", &name, body).await)
}

/// Which radio is connected to a port of an antenna switch, e.g.
/// `{"radio": "sdr", "key": "var.antenna_1"}`.
async fn put_antenna_port(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    let r = async {
        not_transmitting(&api).await?;
        // A name for people, like that of a memory.
        if name.trim().is_empty() || name.len() > 60 || name.contains(char::is_control) {
            return Err("the port needs a name of at most 60 characters".to_string());
        }
        let text = api.read_profile()?;
        let new = profile_edit::upsert_map_entry(&text, "antenna_ports", &name, &body)?;
        api.save_and_reload(&new).await
    };
    outcome(r.await)
}

async fn delete_antenna_port(
    State(api): State<Api>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let r = async {
        not_transmitting(&api).await?;
        delete_entry(&api, "antenna_ports", &name).await
    };
    outcome(r.await)
}

async fn put_region(State(api): State<Api>, Json(region): Json<u8>) -> impl IntoResponse {
    let r = async {
        let new = profile_edit::set_iaru_region(&api.read_profile()?, region)?;
        api.save_and_reload(&new).await
    };
    outcome(r.await)
}

/// Transmit limits; `{}` removes them.
async fn put_safety(State(api): State<Api>, Json(s): Json<Safety>) -> impl IntoResponse {
    let r = async {
        not_transmitting(&api).await?;
        let new = profile_edit::set_safety(&api.read_profile()?, &s)?;
        api.save_and_reload(&new).await
    };
    outcome(r.await)
}

/// The rules in `feedback`, `automations` or `sync`, as they are in the file.
async fn get_rules(State(api): State<Api>, Path(section): Path<String>) -> impl IntoResponse {
    match api
        .read_profile()
        .and_then(|t| profile_edit::rules(&t, &section))
    {
        Ok(list) => Json(list).into_response(),
        Err(e) => outcome(Err(e)).into_response(),
    }
}

async fn add_rule(
    State(api): State<Api>,
    Path(section): Path<String>,
    Json(rule): Json<serde_json::Value>,
) -> impl IntoResponse {
    let r = async {
        let new = profile_edit::insert_rule(&api.read_profile()?, &section, rule)?;
        api.save_and_reload(&new).await
    };
    outcome(r.await)
}

#[derive(serde::Deserialize)]
struct PutRule {
    /// What the page started from.
    was: serde_json::Value,
    /// Without a rule it is removed.
    rule: Option<serde_json::Value>,
}

async fn put_rule(
    State(api): State<Api>,
    Path((section, index)): Path<(String, usize)>,
    Json(body): Json<PutRule>,
) -> impl IntoResponse {
    let r = async {
        let text = api.read_profile()?;
        let new = profile_edit::replace_rule(&text, &section, index, &body.was, body.rule)?;
        api.save_and_reload(&new).await
    };
    outcome(r.await)
}

/// Callsign and locator for FT8 and FT4; an empty callsign removes them.
async fn put_station(State(api): State<Api>, Json(s): Json<Station>) -> impl IntoResponse {
    let r = async {
        not_transmitting(&api).await?;
        let new = match s.call.trim() {
            "" => None,
            _ => Some(s.checked()?),
        };
        let text = profile_edit::set_station(&api.read_profile()?, new.as_ref())?;
        api.save_and_reload(&text).await
    };
    outcome(r.await)
}

/// Others who take turns with the station's callsign.
async fn put_operators(State(api): State<Api>, Json(all): Json<Vec<Station>>) -> impl IntoResponse {
    let r = async {
        not_transmitting(&api).await?;
        let text = api.read_profile()?;
        let me = Profile::from_yaml(&text).ok().and_then(|p| p.station);
        let me = me.ok_or("Enter your callsign and locator first")?;
        let mut new: Vec<Station> = Vec::new();
        for s in &all {
            let s = s.checked()?;
            if s.call == me.call || new.iter().any(|o| o.call == s.call) {
                return Err(format!("{} is there already", s.call));
            }
            new.push(s);
        }
        let text = profile_edit::set_operators(&text, &new)?;
        api.save_and_reload(&text).await
    };
    outcome(r.await)
}

#[derive(serde::Deserialize)]
struct WhoOperates {
    call: String,
}

/// Another operator takes over: callsign, logbook and contest number.
async fn put_operator(State(api): State<Api>, Json(new): Json<WhoOperates>) -> impl IntoResponse {
    let r = async {
        not_transmitting(&api).await?;
        api.ft8_tx.open(&api.path.with_extension("ft8.json"))?;
        // A QSO on its way counts for the one who made it.
        let _none = api.contest.logging().await;
        let text = profile_edit::switch_operator(&api.read_profile()?, &new.call)?;
        api.save_and_reload(&text).await?;
        api.ft8_tx.forget();
        let me = station(&api)?.call;
        api.hub.log(&format!("{me} operates now"));
        Ok(format!("{me} operates now"))
    };
    outcome(r.await)
}

/// Whether PSK Reporter is told what was heard.
async fn put_psk_reporter(
    State(api): State<Api>,
    Json(new): Json<PskReporter>,
) -> impl IntoResponse {
    let r = async {
        not_transmitting(&api).await?;
        if new.enabled || new.heard_by {
            station(&api)?;
        }
        let text = api.read_profile()?;
        let old = Profile::from_yaml(&text).ok().and_then(|p| p.psk_reporter);
        let new = PskReporter {
            enabled: new.enabled,
            antenna: new.antenna.trim().chars().take(80).collect(),
            server: old.as_ref().and_then(|o| o.server.clone()),
            heard_by: new.heard_by,
            heard_by_server: old.and_then(|o| o.heard_by_server),
        };
        let keep = (new != PskReporter::default()).then_some(&new);
        let text = profile_edit::set_psk_reporter(&text, keep)?;
        api.save_and_reload(&text).await
    };
    outcome(r.await)
}

/// Saved only if QRZ.com takes the login. An empty password keeps the old one.
async fn put_qrz(State(api): State<Api>, Json(mut q): Json<Qrz>) -> impl IntoResponse {
    let r = async {
        not_transmitting(&api).await?;
        let text = api.read_profile()?;
        q.username = q.username.trim().into();
        if q.username.is_empty() {
            api.save_and_reload(&profile_edit::set_qrz(&text, None)?)
                .await?;
            return Ok("Removed".to_string());
        }
        if q.password.is_empty() {
            let old = Profile::from_yaml(&text).ok().and_then(|p| p.qrz);
            let old = old.filter(|o| o.username.eq_ignore_ascii_case(&q.username));
            q.password = old.ok_or("Enter the password")?.password;
        }
        // Someone may have changed the account there: ask again.
        api.qrz.forget().await;
        let found = api.qrz.lookup(&q, &q.username).await;
        // The user name may be an old call or none at all.
        if let Err(e) = found {
            if !e.contains("is not a callsign") {
                return Err(e);
            }
            api.qrz.lookup(&q, "AA7BQ").await?;
        }
        api.save_and_reload(&profile_edit::set_qrz(&text, Some(&q))?)
            .await?;
        Ok("Saved: QRZ.com accepts the login".into())
    };
    outcome(r.await)
}

#[derive(serde::Deserialize)]
struct CallbookQuery {
    call: String,
}

async fn callbook(State(api): State<Api>, Query(q): Query<CallbookQuery>) -> Response {
    let r = async {
        let profile = Profile::from_yaml(&api.read_profile()?).map_err(|e| e.to_string())?;
        let login = profile.qrz.ok_or("There is no login for QRZ.com yet")?;
        api.qrz.lookup(&login, &q.call).await
    };
    json_or_why(r.await)
}

#[derive(serde::Deserialize)]
struct PlacesQuery {
    q: String,
}

/// Where a place is, from OpenStreetMap.
async fn places(State(api): State<Api>, Query(q): Query<PlacesQuery>) -> Response {
    let r = async {
        let profile = Profile::from_yaml(&api.read_profile()?).map_err(|e| e.to_string())?;
        api.places.find(profile.place_search.as_deref(), &q.q).await
    };
    json_or_why(r.await)
}

#[derive(serde::Deserialize)]
struct PutMemory {
    #[serde(flatten)]
    memory: Memory,
    /// The name it had before; none for a new one.
    was: Option<String>,
}

#[derive(serde::Deserialize)]
struct PutDirection {
    /// Degrees.
    heading: f64,
    was: Option<String>,
}

/// Saving loads the profile again, which lets go of held buttons: not in
/// the middle of someone's transmission.
async fn not_transmitting(api: &Api) -> Result<(), String> {
    let state = api
        .ask(ApiRequest::GetState)
        .await
        .map_err(|_| "the bridge does not answer".to_string())?;
    let on = |(k, v): (&String, &Value)| shackhub_core::engine::is_tx_key(k) && v.as_bool();
    if state.iter().any(on) {
        return Err("not while transmitting".into());
    }
    Ok(())
}

async fn put_memory(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(body): Json<PutMemory>,
) -> impl IntoResponse {
    let r = async {
        not_transmitting(&api).await?;
        let text = api.read_profile()?;
        let new = profile_edit::set_memory(&text, body.was.as_deref(), &name, &body.memory)?;
        api.save_and_reload(&new).await
    };
    outcome(r.await)
}

async fn delete_memory(State(api): State<Api>, Path(name): Path<String>) -> impl IntoResponse {
    let r = async {
        not_transmitting(&api).await?;
        delete_entry(&api, "memories", &name).await
    };
    outcome(r.await)
}

async fn put_direction(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(body): Json<PutDirection>,
) -> impl IntoResponse {
    let r = async {
        not_transmitting(&api).await?;
        let text = api.read_profile()?;
        let new = profile_edit::set_direction(&text, body.was.as_deref(), &name, body.heading)?;
        api.save_and_reload(&new).await
    };
    outcome(r.await)
}

async fn delete_direction(State(api): State<Api>, Path(name): Path<String>) -> impl IntoResponse {
    let r = async {
        not_transmitting(&api).await?;
        delete_entry(&api, "directions", &name).await
    };
    outcome(r.await)
}

async fn delete_selector(State(api): State<Api>, Path(name): Path<String>) -> impl IntoResponse {
    outcome(delete_entry(&api, "selectors", &name).await)
}

fn station_grid(profile: &std::path::Path) -> Option<String> {
    let p = Profile::from_yaml(&std::fs::read_to_string(profile).ok()?).ok()?;
    Some(p.station?.grid)
}

async fn test_endpoint(
    State(api): State<Api>,
    Json(body): Json<serde_json::Value>,
) -> Json<crate::probe::ProbeResult> {
    let r = match serde_json::from_value::<Endpoint>(body) {
        Ok(Endpoint::Weather { grid: None, server }) => {
            let grid = station_grid(&api.path);
            crate::probe::probe(&Endpoint::Weather { grid, server }).await
        }
        Ok(ep) => crate::probe::probe(&ep).await,
        Err(e) => crate::probe::ProbeResult {
            ok: false,
            detail: format!("endpoint: {e}"),
            ..Default::default()
        },
    };
    Json(r)
}

impl Api {
    fn qsos(&self) -> crate::qso_store::Store {
        crate::qso_store::Store::beside(&self.path)
    }

    /// Ask a Wavelog endpoint.
    async fn wavelog<T>(
        &self,
        endpoint: &str,
        make: impl FnOnce(Answer<T>) -> Ask,
    ) -> Result<T, String> {
        let (tx, rx) = oneshot::channel();
        let (endpoint, ask) = (endpoint.to_string(), make(tx));
        let missing = format!("Wavelog (“{endpoint}”) is not set up, or it is switched off");
        self.events
            .send(Event::Api(ApiRequest::Wavelog { endpoint, ask }))
            .map_err(|_| "ShackHub is not running".to_string())?;
        rx.await.unwrap_or(Err(missing))
    }
}

impl Api {
    async fn camera<T>(
        &self,
        who: &Who,
        endpoint: &str,
        channel: Option<u8>,
        make: impl FnOnce(crate::camera_client::Answer<T>) -> crate::camera_client::Ask,
    ) -> Result<T, String> {
        let (tx, rx) = oneshot::channel();
        let (endpoint, ask) = (endpoint.to_string(), make(tx));
        let missing = format!(
            "The camera “{endpoint}” is not set up, it is switched off, or no panel shows it"
        );
        let any = who.role == Role::Admin;
        self.events
            .send(Event::Api(ApiRequest::Camera {
                endpoint,
                channel,
                any,
                ask,
            }))
            .map_err(|_| "ShackHub is not running".to_string())?;
        rx.await.unwrap_or(Err(missing))
    }
}

fn json_or_why<T: serde::Serialize>(r: Result<T, String>) -> Response {
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => outcome(Err(e)).into_response(),
    }
}

/// Into Wavelog, or to another logging program if the endpoint is a logger.
async fn log_qso(
    State(api): State<Api>,
    Path(endpoint): Path<String>,
    Json(q): Json<NewQso>,
) -> Response {
    json_or_why(log_to(&api, &endpoint, q).await)
}

async fn log_to(api: &Api, endpoint: &str, q: NewQso) -> Result<Waiting, String> {
    let log = |q| hand_over(api, endpoint, q);
    api.contest.log(endpoint, q, log).await
}

async fn contest(State(api): State<Api>) -> Json<crate::contest::Contest> {
    Json(api.contest.now())
}

async fn set_contest(State(api): State<Api>, Json(c): Json<crate::contest::Change>) -> Response {
    json_or_why(api.contest.set(c))
}

async fn hand_over(api: &Api, endpoint: &str, q: NewQso) -> Result<Waiting, String> {
    let p = Profile::from_yaml(&api.read_profile()?).map_err(|e| e.to_string())?;
    if let Some(Endpoint::Logger {
        send_to, send_as, ..
    }) = p.endpoints.get(endpoint)
    {
        let to = send_to.as_deref().filter(|_| p.is_enabled(endpoint));
        return send_to_logger(api, endpoint, to, *send_as, q).await;
    }
    api.wavelog(endpoint, |r| Ask::Log(Box::new(q), r)).await
}

async fn send_to_logger(
    api: &Api,
    name: &str,
    to: Option<&str>,
    format: LogFormat,
    q: NewQso,
) -> Result<Waiting, String> {
    let to = to.ok_or_else(|| format!("“{name}” has no address to send QSOs to, or is off"))?;
    let q = NewQso { station: 0, ..q };
    let state = api
        .ask(ApiRequest::GetState)
        .await
        .map_err(|_| "ShackHub is not running".to_string())?;
    let status = shackhub_core::wavelog::status_from(&q.radio, |k| state.get(k).cloned(), None)
        .ok_or_else(|| format!("“{}” has not reported its frequency yet", q.radio))?;
    let mode = state.get(&format!("radio.{}.rx1.mode", q.radio));
    let mode = mode.map(|m| m.to_string()).unwrap_or_default();
    let now = crate::wavelog_client::unix_now();
    let w = qso::build(
        &q,
        crate::qso_store::Store::new_id(),
        name,
        &status,
        &mode,
        now,
    )?;
    crate::logger_client::send_qso(to, &qso::datagram(format, &w)).await?;
    api.hub.log(&format!(
        "{name}: QSO sent to {to}: {} {} {}",
        w.call, w.band, w.mode
    ));
    Ok(w)
}

/// It goes out to the world under the station's call, so not without an
/// account, like working a radio from a panel.
async fn send_spot(
    State(api): State<Api>,
    Path(cluster): Path<String>,
    Extension(who): Extension<Who>,
    Json(new): Json<NewSpot>,
) -> Response {
    let r = async {
        let user = who.name.ok_or("Sending spots needs a login")?;
        let spot = new.clean()?;
        let (reply, answer) = oneshot::channel();
        let ask = crate::dxcluster_client::Ask { spot, user, reply };
        let missing = format!("“{cluster}” is not set up, or it is switched off");
        api.events
            .send(Event::Api(ApiRequest::Spot { cluster, ask }))
            .map_err(|_| "ShackHub is not running".to_string())?;
        answer.await.unwrap_or(Err(missing))
    };
    json_or_why(r.await)
}

async fn qso_stations(State(api): State<Api>, Path(endpoint): Path<String>) -> Response {
    json_or_why(api.wavelog(&endpoint, Ask::Stations).await)
}

#[derive(serde::Deserialize)]
struct LookupQuery {
    account: String,
    radio: String,
    #[serde(default)]
    mode: String,
    call: String,
    #[serde(default)]
    callbook: bool,
}

async fn qso_lookup(
    State(api): State<Api>,
    Path(endpoint): Path<String>,
    Query(q): Query<LookupQuery>,
) -> Response {
    let ask = |reply| Ask::Lookup {
        account: q.account,
        radio: q.radio,
        mode: q.mode,
        call: q.call,
        callbook: q.callbook,
        reply,
    };
    json_or_why(api.wavelog(&endpoint, ask).await)
}

#[derive(serde::Deserialize)]
struct WorkedQuery {
    account: String,
    stations: String,
}

async fn qsos_worked(
    State(api): State<Api>,
    Path(endpoint): Path<String>,
    Query(q): Query<WorkedQuery>,
) -> Response {
    let ids: Result<Vec<u32>, _> = q.stations.split(',').map(str::parse).collect();
    let Ok(mut stations) = ids else {
        return outcome(Err("`stations` are numbers such as 1,2".into())).into_response();
    };
    stations.sort_unstable();
    stations.dedup();
    let ask = |reply| Ask::Worked {
        account: q.account,
        stations,
        reply,
    };
    json_or_why(api.wavelog(&endpoint, ask).await)
}

/// Also those of a Wavelog entry that is gone: nothing else shows them.
async fn waiting_qsos(State(api): State<Api>) -> Response {
    json_or_why(api.qsos().all())
}

async fn retry_qso(State(api): State<Api>, Path(id): Path<String>) -> impl IntoResponse {
    let r = async {
        let all = api.qsos().all()?;
        let w = all.iter().find(|w| w.id == id);
        let endpoint = &w.ok_or("This QSO is no longer waiting")?.endpoint;
        api.wavelog(endpoint, |r| Ask::Retry(id.clone(), r)).await?;
        Ok("Sending".to_string())
    };
    outcome(r.await)
}

async fn delete_qso(State(api): State<Api>, Path(id): Path<String>) -> impl IntoResponse {
    let gone = api.qsos().change(|l| {
        let i = l.iter().position(|w| w.id == id)?;
        Some(l.remove(i))
    });
    outcome(match gone {
        Ok(Some(w)) => {
            api.hub.log(&format!(
                "QSO given up: {} {} {} {}",
                w.time, w.call, w.band, w.mode
            ));
            let (endpoint, ask) = (w.endpoint, Ask::Changed);
            let _ = api
                .events
                .send(Event::Api(ApiRequest::Wavelog { endpoint, ask }));
            Ok("Deleted".into())
        }
        Ok(None) => Err("This QSO is no longer waiting".into()),
        Err(e) => Err(e),
    })
}

async fn serial_ports() -> Json<serde_json::Value> {
    let ports = tokio::task::spawn_blocking(|| {
        tokio_serial::available_ports()
            .unwrap_or_default()
            .into_iter()
            .map(|p| {
                let desc = match p.port_type {
                    tokio_serial::SerialPortType::UsbPort(u) => [u.manufacturer, u.product]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" "),
                    tokio_serial::SerialPortType::BluetoothPort => "Bluetooth".into(),
                    _ => String::new(),
                };
                serde_json::json!({ "port": p.port_name, "description": desc })
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    Json(serde_json::json!({ "ports": ports }))
}

async fn sound_devices() -> Json<serde_json::Value> {
    use crate::audio_stream::{offers, Way};
    let (inputs, outputs) = tokio::task::spawn_blocking(|| (offers(Way::In), offers(Way::Out)))
        .await
        .unwrap_or_default();
    Json(serde_json::json!({ "inputs": inputs, "outputs": outputs }))
}

#[derive(serde::Deserialize)]
struct HostQuery {
    to: String,
}

async fn host_address(Query(q): Query<HostQuery>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "address": crate::xctl_surface::local_address_towards(&q.to) }))
}

/// The example profiles, offered as ready-made mappings.
const EXAMPLES: &[(&str, &str)] = &[
    (
        "rigctld-mackie-platform-m",
        include_str!("../../../examples/rigctld-mackie-platform-m.yaml"),
    ),
    (
        "logger-n1mm-rotator",
        include_str!("../../../examples/logger-n1mm-rotator.yaml"),
    ),
    (
        "rotctld-xtouch-one",
        include_str!("../../../examples/rotctld-xtouch-one.yaml"),
    ),
    (
        "rigctld-station",
        include_str!("../../../examples/rigctld-station.yaml"),
    ),
    (
        "tci-akai-apc-mini",
        include_str!("../../../examples/tci-akai-apc-mini.yaml"),
    ),
    (
        "tci-akai-midimix",
        include_str!("../../../examples/tci-akai-midimix.yaml"),
    ),
    (
        "tci-arturia-beatstep",
        include_str!("../../../examples/tci-arturia-beatstep.yaml"),
    ),
    (
        "tci-hercules-djcontrol",
        include_str!("../../../examples/tci-hercules-djcontrol.yaml"),
    ),
    (
        "tci-launch-control-xl",
        include_str!("../../../examples/tci-launch-control-xl.yaml"),
    ),
    (
        "tci-launchpad-mini-mk3",
        include_str!("../../../examples/tci-launchpad-mini-mk3.yaml"),
    ),
    (
        "tci-presonus-faderport",
        include_str!("../../../examples/tci-presonus-faderport.yaml"),
    ),
    (
        "tci-streamdeck",
        include_str!("../../../examples/tci-streamdeck.yaml"),
    ),
    (
        "tci-xtouch-mini",
        include_str!("../../../examples/tci-xtouch-mini.yaml"),
    ),
    (
        "thetis-xtouch-one",
        include_str!("../../../examples/thetis-xtouch-one.yaml"),
    ),
    (
        "thetis-xtouch-universal",
        include_str!("../../../examples/thetis-xtouch-universal.yaml"),
    ),
    (
        "icom-ic7300-xtouch-one",
        include_str!("../../../examples/icom-ic7300-xtouch-one.yaml"),
    ),
    (
        "yaesu-ftx1-xtouch-one",
        include_str!("../../../examples/yaesu-ftx1-xtouch-one.yaml"),
    ),
    // Additions to the others for these controllers.
    (
        "xtouch-one-messages",
        include_str!("../../../examples/xtouch-one-messages.yaml"),
    ),
    (
        "xtouch-universal-messages",
        include_str!("../../../examples/xtouch-universal-messages.yaml"),
    ),
];

fn templates() -> Vec<shackhub_core::starter::Template> {
    EXAMPLES
        .iter()
        .filter_map(|(id, text)| shackhub_core::starter::parse(id, text))
        .collect()
}

async fn starters() -> Json<serde_json::Value> {
    let list: Vec<_> = templates()
        .iter()
        .map(|t| {
            let (kind, dialect) = match &t.endpoint {
                Endpoint::Kenwood { dialect, .. } => {
                    ("kenwood", serde_json::to_value(dialect).unwrap_or_default())
                }
                e => (
                    match e {
                        Endpoint::Tci { .. } => "tci",
                        Endpoint::Rigctld { .. } => "rigctld",
                        Endpoint::Mqtt { .. } => "mqtt",
                        Endpoint::Icom { .. } => "icom",
                        Endpoint::Rotctld { .. } => "rotctld",
                        Endpoint::AntennaSwitch(_) => "antenna_switch",
                        Endpoint::Camera(_) => "camera",
                        Endpoint::Weather { .. } => "weather",
                        Endpoint::Propagation { .. } => "propagation",
                        Endpoint::AntennaGenius { .. } => "antenna_genius",
                        Endpoint::Logger { .. } => "logger",
                        Endpoint::DxCluster { .. } => "dx_cluster",
                        Endpoint::RtlTcp { .. } => "rtl_tcp",
                        Endpoint::Hackrf { .. } => "hackrf",
                        Endpoint::Wavelog { .. } => "wavelog",
                        Endpoint::RigctldServer { .. } => "rigctld_server",
                        _ => "http",
                    },
                    serde_json::Value::Null,
                ),
            };
            serde_json::json!({
                "id": t.id,
                "title": t.title,
                "notes": t.notes,
                "device": t.device(),
                "port": t.port(),
                "surface": serde_json::to_value(&t.surface).unwrap_or_default(),
                "endpoint_kind": kind,
                "dialect": dialect,
                "mappings": t.profile.mappings.len(),
            })
        })
        .collect();
    Json(serde_json::json!({ "starters": list }))
}

#[derive(serde::Deserialize)]
struct StarterTarget {
    surface: String,
    endpoint: String,
}

async fn apply_starter(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(to): Json<StarterTarget>,
) -> impl IntoResponse {
    let r = async {
        let t = templates()
            .into_iter()
            .find(|t| t.id == id)
            .ok_or_else(|| format!("no ready-made mappings named '{id}'"))?;
        let text = api.read_profile()?;
        let (new, n, k) = t.apply(&text, &to.surface, &to.endpoint)?;
        if n == 0 {
            return Ok("nothing added: these mappings are already in the profile".to_string());
        }
        api.save_and_reload(&new).await?;
        Ok(format!(
            "added {n} mappings and {k} feedback rules from “{}”",
            t.title
        ))
    }
    .await;
    outcome(r)
}

async fn ws(
    State(api): State<Api>,
    headers: axum::http::HeaderMap,
    upgrade: WebSocketUpgrade,
) -> impl IntoResponse {
    let page = PanelPage {
        client: NEXT_CLIENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        token: auth::token_of(&headers),
        api: api.clone(),
    };
    upgrade
        .max_message_size(16 * 1024)
        .on_upgrade(move |socket| ws_session(api, socket, page))
}

static NEXT_CLIENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Whether a request does not come from another web site. Any page open in
/// a browser can send requests here, and a browser on this computer (or in
/// the shack's network) would deliver them. Browsers say where they come
/// from; other programs send neither header and are not affected.
fn same_origin(headers: &axum::http::HeaderMap) -> bool {
    let text = |h: &str| headers.get(h).map(|v| v.to_str().unwrap_or("?"));
    // Right even behind a reverse proxy that changes `Host`, but only sent
    // over HTTPS and to localhost.
    if let Some(site) = text("sec-fetch-site") {
        return site == "same-origin" || site == "none";
    }
    let Some(origin) = text("origin") else {
        return true;
    };
    origin
        .split_once("://")
        .is_some_and(|(_, host)| text("host").is_some_and(|h| h.eq_ignore_ascii_case(host)))
}

/// Requests that another web site may not send: everything that changes or
/// presses something, and the live connection, which also reads everything.
fn foreign_refused(method: &axum::http::Method, path: &str) -> bool {
    // Browsers let every page open WebSockets anywhere.
    let socket = path == "/api/ws"
        || ["spectrum", "audio", "record", "ft8"]
            .iter()
            .any(|s| path.starts_with(&format!("/api/{s}/")));
    path.starts_with("/api/") && (!method.is_safe() || socket)
}

/// Tell a page why a control did nothing.
pub fn refusal(panel: &str, control: &str, why: &str) -> String {
    serde_json::json!({ "t": "refused", "panel": panel, "control": control, "message": why })
        .to_string()
}

/// What a page with web panels sends, e.g.
/// `{"t": "panel", "panel": "shack", "control": "ptt", "press": true}`.
/// A page that holds a button or transmits sends `{"t": "alive"}` at least
/// every second.
#[derive(serde::Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum PageMessage {
    Panel {
        panel: String,
        control: String,
        #[serde(flatten)]
        input: PageInput,
    },
    Alive,
    /// Switch the page's microphone on for a radio; without one, off. Its
    /// sound follows as binary messages, see `shackhub_core::audio::TxBuffer`.
    Mic {
        #[serde(default)]
        radio: Option<String>,
    },
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum PageInput {
    Press(bool),
    /// Position of a fader or knob, 0..1.
    Value(f64),
    /// Steps of a knob.
    Turn(i32),
    /// One digit of a number: ±10, ±1000 …
    Add(f64),
    /// One of a selector's choices.
    Choose(String),
}

/// One connected page. Dropping it (however the connection ended) releases
/// everything it holds.
struct PanelPage {
    client: u64,
    token: Option<String>,
    api: Api,
}

impl Drop for PanelPage {
    fn drop(&mut self) {
        let _ = self.api.events.send(Event::Panel(PanelMessage::Gone {
            client: self.client,
        }));
    }
}

impl PanelPage {
    /// Handle a message from the page. False: its login ended.
    fn message(&self, text: &str, reply: &UnboundedSender<String>) -> bool {
        // Looked up every time: a logout or a changed role counts at once.
        let Some(who) = self.api.auth.who(self.token.as_deref()) else {
            return false;
        };
        // Without accounts there is no telling who presses.
        let named = who.name.is_some();
        let rights = Rights {
            operate: named && who.role >= Role::Operator,
            tx: named && who.tx,
        };
        let client = self.client;
        let m = match serde_json::from_str::<PageMessage>(text) {
            Ok(PageMessage::Alive) => PanelMessage::Alive { client, rights },
            Ok(PageMessage::Mic { radio }) => PanelMessage::Mic {
                client,
                may: rights.operate && rights.tx,
                radio,
                reply: reply.clone(),
            },
            Ok(PageMessage::Panel { panel, control, .. }) if who.name.is_none() => {
                let why = "panels need a login: add an account under Settings → Accounts";
                let _ = reply.send(refusal(&panel, &control, why));
                return true;
            }
            Ok(PageMessage::Panel {
                panel,
                control,
                input,
            }) => PanelMessage::Input {
                client,
                rights,
                panel,
                control,
                input: match input {
                    PageInput::Press(p) => PanelInput::Press(p),
                    PageInput::Value(v) => PanelInput::Value(v),
                    PageInput::Turn(n) => PanelInput::Turn(n.clamp(-50, 50)),
                    PageInput::Add(x) => PanelInput::Add(x),
                    PageInput::Choose(c) => PanelInput::Choose(c),
                },
                reply: reply.clone(),
            },
            Err(_) => return true, // not for us
        };
        let _ = self.api.events.send(Event::Panel(m));
        true
    }
}

impl PanelPage {
    /// Sound from the page's microphone. False: its login ended.
    fn sound(&self, packet: axum::body::Bytes) -> bool {
        let Some(who) = self.api.auth.who(self.token.as_deref()) else {
            return false;
        };
        let _ = self.api.events.send(Event::Panel(PanelMessage::Sound {
            client: self.client,
            may: who.name.is_some() && who.role >= Role::Operator && who.tx,
            packet,
        }));
        true
    }
}

/// Why a page gets nothing.
fn closed(why: &str) -> Message {
    let m = serde_json::json!({ "t": "closed", "message": why });
    Message::Text(m.to_string().into())
}

async fn ws_session(api: Api, mut socket: WebSocket, page: PanelPage) {
    let (reply_tx, mut replies) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mut rx = api.hub.subscribe();
    let state = api.ask(ApiRequest::GetState).await.unwrap_or_default();
    let mut profile = api.ask(ApiRequest::GetProfile).await.unwrap_or_default();
    // As for `/api/profile`.
    let who = api.auth.who(page.token.as_deref());
    if who.as_ref().is_none_or(|w| w.role < Role::Admin) {
        hide_secrets(&mut profile);
    }
    let mut allowed = match &who {
        None => return,
        Some(w) => match api.listener(w).await {
            None => None,
            Some(Ok(a)) => Some(a),
            Some(Err(why)) => {
                let _ = socket.send(closed(why)).await;
                return;
            }
        },
    };
    let account = who.as_ref().and_then(|w| w.name.clone());
    let _seat = match &allowed {
        None => None,
        Some(_) => match api.seats.page(account.as_deref().unwrap_or("")) {
            Some(s) => Some(s),
            None => {
                let why = "All places for listeners are taken at the moment";
                let _ = socket.send(closed(why)).await;
                return;
            }
        },
    };
    let hello = serde_json::json!({
        "t": "hello",
        "version": env!("CARGO_PKG_VERSION"),
        "path": api.path.display().to_string(),
        "state": state,
        "status": api.hub.status_snapshot(),
        "profile": profile,
        "logs": api.hub.recent_logs(),
        "panels": api.hub.panels(),
        "spots": api.hub.spots_snapshot(),
        "contest": api.contest.now(),
    });
    let hello = match &allowed {
        Some(a) => a.hello(hello),
        None => hello,
    };
    let mut check = tokio::time::interval(std::time::Duration::from_secs(3));
    if socket
        .send(Message::Text(hello.to_string().into()))
        .await
        .is_err()
    {
        return;
    }
    loop {
        tokio::select! {
            ev = rx.recv() => {
                let text: String = match ev {
                    Ok(t) => t.to_string(),
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        format!("{{\"t\":\"lagged\",\"skipped\":{n}}}")
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                let text = match &allowed {
                    None => text,
                    Some(a) => match a.event(&text) {
                        Some(t) => t,
                        None => continue,
                    },
                };
                if socket.send(Message::Text(text.into())).await.is_err() {
                    return;
                }
            }
            // The login may have ended or have other rights, and a listener's
            // panel have changed.
            _ = check.tick() => {
                let now = api.auth.who(page.token.as_deref());
                if now != who {
                    return;
                }
                if let (Some(w), true) = (now, allowed.is_some()) {
                    match api.listener(&w).await {
                        Some(Ok(a)) => allowed = Some(a),
                        _ => return,
                    }
                }
            }
            Some(text) = replies.recv() => {
                if socket.send(Message::Text(text.into())).await.is_err() {
                    return;
                }
            }
            msg = socket.recv() => match msg {
                // Nothing a listener sends does anything.
                Some(Ok(Message::Text(_) | Message::Binary(_))) if allowed.is_some() => {}
                Some(Ok(Message::Text(t))) => {
                    if !page.message(&t, &reply_tx) {
                        return;
                    }
                }
                Some(Ok(Message::Binary(b))) => {
                    if !page.sound(b) {
                        return;
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => {}
            },
        }
    }
}

/// The part of a receiver's signal a page shows, e.g.
/// `{"center": 14074000, "span": 24000, "bins": 800}`.
#[derive(serde::Deserialize, Default)]
struct SpectrumView {
    #[serde(default)]
    center: f64,
    /// 0: everything the radio sends.
    #[serde(default)]
    span: f64,
    bins: usize,
    #[serde(default)]
    mirror: bool,
}

/// Rows for a spectrum. The page says what it shows and gets binary
/// messages: four little-endian doubles (from and to in Hz, then the limits
/// of what the radio sends) and a byte for each bin, see
/// `shackhub_core::spectrum`. Text says why nothing comes.
async fn spectrum(
    State(api): State<Api>,
    Path((endpoint, rx)): Path<(String, u32)>,
    headers: axum::http::HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    if !(1..=8).contains(&rx) {
        return Err(StatusCode::NOT_FOUND);
    }
    let token = auth::token_of(&headers);
    Ok(upgrade
        .max_message_size(1024)
        .on_upgrade(move |socket| spectrum_session(api, socket, token, endpoint, rx - 1)))
}

impl Api {
    /// What a listener may have; None for the other accounts.
    async fn listener(&self, who: &Who) -> Option<Result<Allowed, &'static str>> {
        if who.role != Role::Listener {
            return None;
        }
        let p = self.ask(ApiRequest::GetProfile).await.unwrap_or_default();
        let a = who.panel.as_deref().and_then(|n| Allowed::new(&p, n));
        Some(a.ok_or("This panel is not there any more"))
    }

    /// Whether a page may still have a receiver's signal or sound: its login
    /// may have ended, and a listener gets only what is on the panel.
    async fn may_hear(
        &self,
        token: &Option<String>,
        what: &str,
        endpoint: &str,
        receiver: u32,
    ) -> bool {
        let Some(who) = self.auth.who(token.as_deref()) else {
            return false;
        };
        match self.listener(&who).await {
            None => true,
            Some(a) => a.is_ok_and(|a| a.stream(what, endpoint, receiver + 1)),
        }
    }

    /// The same at the start, with one of the places for listeners.
    async fn seat(
        &self,
        token: &Option<String>,
        what: &str,
        endpoint: &str,
        receiver: u32,
    ) -> Option<Option<Seat>> {
        if !self.may_hear(token, what, endpoint, receiver).await {
            return None;
        }
        if self.auth.who(token.as_deref())?.role == Role::Listener {
            return self.seats.stream().map(Some);
        }
        Some(None)
    }
}

/// A radio's settings in the profile, if it is in use.
async fn radio_config(api: &Api, endpoint: &str) -> Result<serde_json::Value, String> {
    let mut p = api.ask(ApiRequest::GetProfile).await.unwrap_or_default();
    let off = p["disabled"]
        .as_array()
        .is_some_and(|d| d.iter().any(|n| n == endpoint));
    let e = p["endpoints"][endpoint].take();
    if e.is_null() || off {
        return Err(format!(
            "There is no radio “{endpoint}”, or it is switched off"
        ));
    }
    Ok(e)
}

/// Where a radio's signal comes from, or why it has no spectrum.
async fn signal_source(api: &Api, endpoint: &str, receiver: u32) -> Result<Signal, String> {
    let e = radio_config(api, endpoint).await?;
    match (e["kind"].as_str(), e["url"].as_str()) {
        (Some("tci"), Some(url)) => Ok(Signal::Tci((url.to_string(), receiver))),
        (Some("rtl_tcp" | "hackrf"), _) => Ok(Signal::Stick(endpoint.to_string())),
        _ => Err(format!(
            "Only radios connected over TCI and RTL-SDR sticks have a spectrum, not “{endpoint}”"
        )),
    }
}

/// Where a radio's sound comes from, or why there is none.
async fn audio_source(api: &Api, endpoint: &str, receiver: u32) -> Result<Source, String> {
    let e = radio_config(api, endpoint).await?;
    match (e["kind"].as_str(), e["url"].as_str(), e["audio"].as_str()) {
        (Some("tci"), Some(url), _) => Ok(Source::Tci((url.to_string(), receiver))),
        (_, _, Some(device)) => Ok(Source::Device(device.to_string())),
        (Some("rtl_tcp" | "hackrf"), ..) => Ok(Source::Stick(endpoint.to_string(), For::Ears)),
        _ => Err(format!(
            "“{endpoint}” has no sound device yet. Choose one under Devices, with Edit"
        )),
    }
}

#[derive(serde::Deserialize)]
struct AudioQuery {
    #[serde(default)]
    codec: String,
}

/// A receiver's audio: binary messages with the sample rate and 16 bit
/// samples, see `shackhub_core::audio::Packer`, or with `?codec=opus` as in
/// `opus.rs`. Text says why nothing comes.
async fn audio(
    State(api): State<Api>,
    Path((endpoint, rx)): Path<(String, u32)>,
    Query(q): Query<AudioQuery>,
    headers: axum::http::HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    if !(1..=8).contains(&rx) {
        return Err(StatusCode::NOT_FOUND);
    }
    let opus = (q.codec == "opus").then(Compressor::new).flatten();
    let token = auth::token_of(&headers);
    Ok(upgrade
        .max_message_size(1024)
        .on_upgrade(move |socket| audio_session(api, socket, token, endpoint, rx - 1, opus)))
}

async fn audio_session(
    api: Api,
    mut socket: WebSocket,
    token: Option<String>,
    endpoint: String,
    receiver: u32,
    mut opus: Option<Compressor>,
) {
    let Some(_seat) = api.seat(&token, "audio", &endpoint, receiver).await else {
        return;
    };
    let source = match audio_source(&api, &endpoint, receiver).await {
        Ok(s) => s,
        Err(why) => {
            let _ = socket.send(Message::Text(why.into())).await;
            return;
        }
    };
    let mut watching = api.sounds.watch(&source);
    watching.says.mark_changed();
    let mut check = tokio::time::interval(std::time::Duration::from_secs(2));
    loop {
        let message = tokio::select! {
            packet = watching.items.recv() => match packet {
                Ok(p) => match &mut opus {
                    None => Message::Binary(p.to_vec().into()),
                    Some(c) => {
                        let mut all = Vec::new();
                        c.push(&p, |m| all.push(m));
                        for m in all {
                            if socket.send(Message::Binary(m.into())).await.is_err() {
                                return;
                            }
                        }
                        continue;
                    }
                },
                Err(broadcast::error::RecvError::Closed) => return,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
            },
            Ok(()) = watching.says.changed() => {
                let says = watching.says.borrow_and_update().to_string();
                Message::Text(says.into())
            }
            // The login may have ended, or the sound come from elsewhere.
            _ = check.tick() => {
                if !api.may_hear(&token, "audio", &endpoint, receiver).await
                    || audio_source(&api, &endpoint, receiver).await.as_ref() != Ok(&source)
                {
                    return;
                }
                continue;
            }
            msg = socket.recv() => match msg {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => continue,
            },
        };
        if socket.send(message).await.is_err() {
            return;
        }
    }
}

#[derive(serde::Deserialize)]
struct RecordQuery {
    #[serde(default)]
    radio: bool,
    #[serde(default)]
    microphone: bool,
}

/// Record a receiver, the page's microphone or both, until the page sends
/// `stop` or is gone. The microphone comes as binary messages, as in
/// `opus.rs`. The page gets `recorder::Progress` several times a second,
/// `{"says"}` with the reason when the radio sends nothing, and at the end
/// `{"done", "why"}`: the name, if anything was recorded.
async fn record(
    State(api): State<Api>,
    Path((endpoint, rx)): Path<(String, u32)>,
    Query(q): Query<RecordQuery>,
    headers: axum::http::HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    if !(1..=8).contains(&rx) || !(q.radio || q.microphone) {
        return Err(StatusCode::NOT_FOUND);
    }
    let token = auth::token_of(&headers);
    Ok(upgrade
        .max_message_size(16 * 1024)
        .on_upgrade(move |socket| record_session(api, socket, token, endpoint, rx - 1, q)))
}

/// What goes into the file besides the sound.
async fn recording_info(api: &Api, radio: &str, receiver: u32, q: &RecordQuery) -> Info {
    let state = api.ask(ApiRequest::GetState).await.unwrap_or_default();
    let get = |k: &str| state.get(&format!("radio.{radio}.rx{}.{k}", receiver + 1));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let mut sides = Vec::new();
    if q.radio {
        sides.push(Side::Radio);
    }
    if q.microphone {
        sides.push(Side::Microphone);
    }
    Info {
        time: now.map_or(0, |d| d.as_secs()),
        sides,
        radio: radio.into(),
        hz: get("vfo.a.freq")
            .and_then(Value::as_f64)
            .filter(|hz| *hz > 0.0),
        mode: get("mode").map(|m| m.to_string()).unwrap_or_default(),
    }
}

async fn record_session(
    api: Api,
    socket: WebSocket,
    token: Option<String>,
    endpoint: String,
    receiver: u32,
    q: RecordQuery,
) {
    /// Without a sign of life from the page for so long, it is gone. Until
    /// then a gap in the network does not end the recording.
    const GONE: Duration = Duration::from_secs(60);
    let (mut out, mut page) = socket.split();
    // A slow network must not hold up the recording.
    let (tell, mut told) = tokio::sync::mpsc::channel::<Message>(16);
    let sender = tokio::spawn(async move {
        while let Some(m) = told.recv().await {
            if out.send(m).await.is_err() {
                return;
            }
        }
        let _ = out.close().await;
    });
    let say = |v: serde_json::Value| {
        let _ = tell.try_send(Message::Text(v.to_string().into()));
    };
    let mut done = serde_json::Value::Null;
    let why = async {
        let mut watching = match q.radio {
            false => None,
            true => {
                let source = audio_source(&api, &endpoint, receiver).await?;
                let mut w = api.sounds.watch(&source);
                w.says.mark_changed();
                Some((source, w))
            }
        };
        let info = recording_info(&api, &endpoint, receiver, &q).await;
        let mut rec = Recording::start(&api.shelf, info)?;
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        let (mut n, mut heard) = (0u32, Instant::now());
        let why = loop {
            // Never ready without a radio.
            let radio = async {
                match &mut watching {
                    None => std::future::pending().await,
                    Some((_, w)) => tokio::select! {
                        p = w.items.recv() => Ok(p),
                        Ok(()) = w.says.changed() => {
                            Err(w.says.borrow_and_update().to_string())
                        }
                    },
                }
            };
            tokio::select! {
                r = radio => match r {
                    Ok(Ok(p)) => rec.radio(&p, Instant::now()),
                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
                    Ok(Err(broadcast::error::RecvError::Closed)) => {
                        break "The radio's sound ended".into();
                    }
                    Err(says) => say(serde_json::json!({ "says": says })),
                },
                m = page.next() => {
                    heard = Instant::now();
                    match m {
                        Some(Ok(Message::Binary(b))) => rec.microphone(&b, heard),
                        Some(Ok(Message::Text(t))) if t.as_str() == "stop" => break String::new(),
                        Some(Ok(Message::Close(_)) | Err(_)) | None => break String::new(),
                        Some(Ok(_)) => {}
                    }
                }
                _ = tick.tick() => {
                    if let Err(why) = rec.write(Instant::now()) {
                        break why;
                    }
                    n += 1;
                    if n % 2 == 0 {
                        say(serde_json::json!(rec.progress()));
                    }
                    if rec.seconds() > recorder::LONGEST.as_secs_f64() {
                        let hours = recorder::LONGEST.as_secs() / 3600;
                        break format!("A recording ends after {hours} hours");
                    }
                    if heard.elapsed() > GONE {
                        break String::new();
                    }
                    if n % 20 != 0 {
                        continue;
                    }
                    let _ = tell.try_send(Message::Ping(Default::default()));
                    let who = api.auth.who(token.as_deref());
                    if who.is_none_or(|w| w.role < Role::Operator) {
                        break "The login ended".into();
                    }
                    if let Some((source, _)) = &watching {
                        let now = audio_source(&api, &endpoint, receiver).await;
                        if now.as_ref() != Ok(source) {
                            break "The radio's settings were changed".into();
                        }
                    }
                }
            }
        };
        if !rec.is_empty() {
            done = rec.name().into();
        }
        Err::<(), String>(why)
    }
    .await
    .unwrap_err();
    if !done.is_null() {
        api.hub.recordings();
    }
    let last = serde_json::json!({ "done": done, "why": why });
    let _ = tell
        .send_timeout(Message::Text(last.to_string().into()), SOON)
        .await;
    drop(tell);
    let _ = tokio::time::timeout(SOON, sender).await;
}

/// For the last words to a page that may be gone.
const SOON: Duration = Duration::from_secs(5);

/// Work with files, away from everything that must not wait.
async fn files<T: Send + 'static>(
    api: &Api,
    f: impl FnOnce(Shelf) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let shelf = api.shelf.clone();
    let r = tokio::task::spawn_blocking(move || f(shelf)).await;
    r.unwrap_or_else(|_| Err("The recordings can't be read".into()))
}

async fn recordings(State(api): State<Api>) -> Response {
    match files(&api, |s| s.all()).await {
        Ok(all) => {
            let folder = api.shelf.dir().display().to_string();
            Json(serde_json::json!({ "recordings": all, "folder": folder })).into_response()
        }
        Err(e) => outcome(Err(e)).into_response(),
    }
}

/// A recording, or the part that a player asks for.
async fn recording(
    State(api): State<Api>,
    Path(name): Path<String>,
    headers: axum::http::HeaderMap,
) -> Response {
    use std::io::{Read, Seek, SeekFrom};
    const PART: u64 = 256 * 1024;
    let Ok(path) = api.shelf.path(&name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let opened = tokio::task::spawn_blocking(move || {
        let f = std::fs::File::open(path)?;
        let size = f.metadata()?.len();
        std::io::Result::Ok((f, size))
    });
    let Ok(Ok((mut file, size))) = opened.await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let asked = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let part = asked.map(|a| recorder::range(a, size));
    let (from, to) = match part {
        Some(None) => {
            let all = [(header::CONTENT_RANGE, format!("bytes */{size}"))];
            return (StatusCode::RANGE_NOT_SATISFIABLE, all).into_response();
        }
        Some(Some(p)) => p,
        None => (0, size.saturating_sub(1)),
    };
    let length = if size == 0 { 0 } else { to - from + 1 };
    if file.seek(SeekFrom::Start(from)).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let parts = futures_util::stream::unfold((file, length), |(mut file, left)| async move {
        if left == 0 {
            return None;
        }
        let read = tokio::task::spawn_blocking(move || {
            let mut b = vec![0; left.min(PART) as usize];
            let r = file.read_exact(&mut b);
            (file, r.map(|()| b))
        });
        let (file, b) = read.await.ok()?;
        let left = b.as_ref().map_or(0, |b| left - b.len() as u64);
        Some((b, (file, left)))
    });
    let head = [
        (header::CONTENT_TYPE, "audio/wav".to_string()),
        (header::ACCEPT_RANGES, "bytes".to_string()),
        (header::CONTENT_LENGTH, length.to_string()),
        (header::CACHE_CONTROL, "no-cache".to_string()),
    ];
    let body = axum::body::Body::from_stream(parts);
    let mut r = (head, body).into_response();
    if part.is_some() {
        *r.status_mut() = StatusCode::PARTIAL_CONTENT;
        if let Ok(v) = format!("bytes {from}-{to}/{size}").parse() {
            r.headers_mut().insert(header::CONTENT_RANGE, v);
        }
    }
    r
}

async fn import_recording(
    State(api): State<Api>,
    Path(name): Path<String>,
    body: axum::body::Body,
) -> impl IntoResponse {
    let r = async {
        let mut file = files(&api, move |s| s.import(&name)).await?;
        let mut parts = body.into_data_stream();
        while let Some(p) = parts.next().await {
            let p = p.map_err(|_| "The file did not arrive completely")?;
            let write = move || file.write(&p).map(|()| file);
            let r = tokio::task::spawn_blocking(write).await;
            file = r.map_err(|_| "The file can't be saved")??;
        }
        files(&api, move |_| file.keep()).await
    }
    .await;
    if r.is_ok() {
        api.hub.recordings();
    }
    outcome(r)
}

#[derive(serde::Deserialize)]
struct NewName {
    name: String,
}

async fn rename_recording(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(new): Json<NewName>,
) -> impl IntoResponse {
    let r = files(&api, move |s| s.rename(&name, &new.name)).await;
    if r.is_ok() {
        api.hub.recordings();
    }
    outcome(r)
}

async fn delete_recording(State(api): State<Api>, Path(name): Path<String>) -> impl IntoResponse {
    let r = files(&api, move |s| s.remove(&name)).await;
    if r.is_ok() {
        api.hub.recordings();
    }
    outcome(r.map(|()| "deleted".into()))
}

#[derive(serde::Deserialize)]
struct Ft8Query {
    #[serde(default)]
    mode: shackhub_core::ft8::Mode,
}

/// What a receiver hears in FT8, or with `?mode=ft4` in FT4: a JSON message
/// for every period, see `ft8_stream::Decodes`, and `{"says": …}` with the
/// reason when nothing can be decoded. It decodes while a page is connected.
///
/// `{"psk": …}` is what went to PSK Reporter (`pskreporter_client::Status`).
///
/// `{"qso": …}` is the transmit side of the radio (`ft8_qso::Status`), on
/// the first receiver. Whoever may transmit sends `ft8_qso::Command`s. For a
/// receiver of its own it is that of the radio it goes along with.
async fn ft8(
    State(api): State<Api>,
    Path((endpoint, rx)): Path<(String, u32)>,
    Query(q): Query<Ft8Query>,
    headers: axum::http::HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    if !(1..=8).contains(&rx) {
        return Err(StatusCode::NOT_FOUND);
    }
    let token = auth::token_of(&headers);
    Ok(upgrade
        .max_message_size(8192)
        .on_upgrade(move |socket| ft8_session(api, socket, token, endpoint, rx - 1, q.mode)))
}

async fn ft8_session(
    api: Api,
    mut socket: WebSocket,
    token: Option<String>,
    endpoint: String,
    receiver: u32,
    mode: shackhub_core::ft8::Mode,
) {
    let Some(_seat) = api.seat(&token, "ft8", &endpoint, receiver).await else {
        return;
    };
    let says = |s: &str| Message::Text(serde_json::json!({ "says": s }).to_string().into());
    let source = match audio_source(&api, &endpoint, receiver).await {
        Ok(s) => s.for_ft8(),
        Err(why) => {
            let _ = socket.send(says(&why)).await;
            return;
        }
    };
    let dial = format!("radio.{endpoint}.rx{}.vfo.a.freq", receiver + 1);
    let state = api.ask(ApiRequest::GetState).await.unwrap_or_default();
    // The radio transmits on its first receiver's frequency.
    let own = matches!(source, Source::Stick(..));
    let radio = ft8_radio(&api, &endpoint, receiver).await;
    // The operator's QSOs and reports are not for listeners.
    let who = api.auth.who(token.as_deref());
    let listens = who.is_none_or(|w| w.role == Role::Listener);
    let operator = (radio.as_ref().filter(|_| !listens))
        .map(|radio| api.ft8_tx.of(radio, || ft8_env(&api, radio)));
    let watch = |state: &BTreeMap<String, Value>| {
        let hz = match state.get(&dial) {
            Some(Value::Number(hz)) => Some(*hz),
            _ => None,
        };
        let mine = station(&api).map(|s| s.call).unwrap_or_default();
        let qso = operator.as_ref().map(|o| o.status());
        let us = crate::ft8_stream::Us {
            mine,
            partner: Box::new(move || {
                let s = qso.as_ref()?.borrow();
                let mut calls = s.qsos.iter().map(|q| &q.call);
                calls.find(|c| !c.is_empty()).cloned()
            }),
        };
        crate::ft8_stream::watch(
            &api.ft8,
            &api.sounds,
            &source,
            mode,
            us,
            crate::ft8_stream::Dial::new(dial.clone(), hz, api.hub.tuned().subscribe()),
            {
                let (psk, radio) = (api.psk.clone(), endpoint.clone());
                move |d| psk.heard(&radio, d)
            },
        )
    };
    let mut watching = watch(&state);
    watching.says.mark_changed();
    let mut qso = operator.as_ref().map(|o| o.status());
    if let Some(q) = &mut qso {
        q.mark_changed();
    }
    let mut levels = api.levels.changes();
    let mut psk = api.psk.status();
    psk.mark_changed();
    // As on panels: without accounts there is no telling who transmits.
    let operates = || {
        let who = api.auth.who(token.as_deref());
        who.filter(|w| w.role >= Role::Operator)
    };
    let may = || operates().is_some_and(|w| w.name.is_some() && w.tx);
    let mut settings = Settings::default();
    let mut late = std::collections::VecDeque::new();
    let mut last = None;
    let mut check = tokio::time::interval(std::time::Duration::from_secs(2));
    // The same sound that is decoded.
    let mut sound = api.sounds.watch(&source).items;
    let mut loud = crate::ft8_stream::Loudness::default();
    loop {
        let changed = async {
            match &mut qso {
                Some(q) => tokio::select! {
                    r = q.changed() => r,
                    // Also set in the RTTY control.
                    r = levels.changed() => r,
                },
                None => std::future::pending().await,
            }
        };
        let message = tokio::select! {
            period = watching.items.recv() => match period {
                Ok(p) => {
                    late.extend(p.list.iter().map(|d| d.dt));
                    while late.len() > 60 {
                        late.pop_front();
                    }
                    let m = Message::Text(serde_json::json!(*p).to_string().into());
                    last = Some(p);
                    m
                }
                Err(broadcast::error::RecvError::Closed) => return,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
            },
            packet = sound.recv() => match packet {
                Ok(p) => match loud.push(&p) {
                    Some(l) => Message::Text(serde_json::json!({ "level": l }).to_string().into()),
                    None => continue,
                },
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            },
            Ok(()) = watching.says.changed() => {
                let s = watching.says.borrow_and_update().to_string();
                says(&s)
            }
            Ok(()) = changed => {
                let s = qso.as_mut().expect("it changed").borrow_and_update().clone();
                let mut m = serde_json::json!({ "qso": &s });
                // The clock of the page may be wrong.
                let left = (s.until as f64 - crate::ft8_stream::unix_ms()).max(0.0);
                m["qso"]["left"] = serde_json::json!(left);
                m["qso"]["levels"] = serde_json::json!(api.levels.of(radio.as_deref().unwrap_or_default()));
                Message::Text(m.to_string().into())
            }
            Ok(()) = psk.changed(), if !listens => {
                let s = psk.borrow_and_update().clone();
                Message::Text(serde_json::json!({ "psk": s }).to_string().into())
            }
            // The login may have ended, or the sound come from elsewhere.
            _ = check.tick() => {
                if !api.may_hear(&token, "ft8", &endpoint, receiver).await
                    || audio_source(&api, &endpoint, receiver).await.map(Source::for_ft8).as_ref() != Ok(&source)
                    || ft8_radio(&api, &endpoint, receiver).await != radio
                {
                    return;
                }
                // The browser answers by itself: that shows it is still there.
                Message::Ping(Default::default())
            }
            msg = socket.recv() => match msg {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                Some(Ok(Message::Pong(_))) => {
                    if let Some(o) = operator.as_ref().filter(|_| may()) {
                        o.seen();
                    }
                    continue;
                }
                Some(Ok(Message::Text(t))) => {
                    let Ok(c) = serde_json::from_str::<Command>(&t) else { continue };
                    let Some(o) = &operator else { continue };
                    // Halting needs no right to transmit.
                    if !may() {
                        if matches!(c, Command::Halt) && operates().is_some() {
                            o.halt();
                        }
                        continue;
                    }
                    if let Command::Set { set } | Command::Open { set } = &c {
                        settings = set.clone();
                    }
                    let state = api.ask(ApiRequest::GetState).await.unwrap_or_default();
                    o.command(c, || Start {
                        me: station(&api),
                        mode,
                        settings: settings.clone(),
                        decodes: watch(&state),
                        late: late.clone(),
                        last: last.clone(),
                        ears: own.then(|| endpoint.clone()),
                    })
                    .await;
                    continue;
                }
                _ => continue,
            },
        };
        if socket.send(message).await.is_err() {
            return;
        }
    }
}

/// The radio that answers what this receiver hears: itself, or the one it
/// goes along with.
async fn ft8_radio(api: &Api, endpoint: &str, receiver: u32) -> Option<String> {
    let e = radio_config(api, endpoint).await.ok()?;
    if receiver != 0 {
        return None;
    }
    if !matches!(e["kind"].as_str(), Some("rtl_tcp" | "hackrf")) {
        return Some(endpoint.to_string());
    }
    let radio = e["follow"].as_str()?;
    radio_config(api, radio).await.ok()?;
    Some(radio.to_string())
}

/// Whether what this radio hears goes to PSK Reporter, and under which name.
async fn psk_setup(
    events: UnboundedSender<Event>,
    path: PathBuf,
    radio: String,
) -> Result<Option<Setup>, String> {
    let text = std::fs::read_to_string(&path);
    let p = Profile::from_yaml(&text.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let Some(psk) = p.psk_reporter.filter(|x| x.enabled) else {
        return Ok(None);
    };
    let me = p.station.ok_or("no callsign under Settings")?.checked()?;
    // The stations of the simulated radio (examples/ft8_radio.rs) do not
    // exist: nobody else may be told about them.
    if psk.server.is_none() {
        let (tx, rx) = oneshot::channel();
        let _ = events.send(Event::Api(ApiRequest::GetState(tx)));
        let state = rx.await.map_err(|_| "ShackHub is not running")?;
        let device = state.get(&format!("radio.{radio}.info.device"));
        if device.is_some_and(|d| d.to_string() == "Demo") {
            return Err("a simulated radio is not reported".into());
        }
    }
    Ok(Some(Setup {
        me,
        antenna: psk.antenna,
        server: psk.server,
    }))
}

#[derive(serde::Deserialize)]
struct PictureQuery {
    channel: Option<u8>,
    #[serde(default)]
    large: bool,
}

async fn camera_picture(
    State(api): State<Api>,
    Extension(who): Extension<Who>,
    Path(endpoint): Path<String>,
    Query(q): Query<PictureQuery>,
) -> Response {
    let ask = |reply| crate::camera_client::Ask::Picture {
        large: q.large,
        reply,
    };
    match api.camera(&who, &endpoint, q.channel, ask).await {
        Ok(p) => {
            let live = if p.live { "1" } else { "0" };
            let head = [
                (header::CONTENT_TYPE, p.kind.as_str()),
                (header::CACHE_CONTROL, "no-store"),
                (header::HeaderName::from_static("x-live"), live),
            ];
            (head, p.data).into_response()
        }
        Err(e) => outcome(Err(e)).into_response(),
    }
}

async fn camera(
    State(api): State<Api>,
    Extension(who): Extension<Who>,
    Path(endpoint): Path<String>,
    Query(q): Query<PictureQuery>,
) -> Response {
    let ask = crate::camera_client::Ask::About;
    json_or_why(api.camera(&who, &endpoint, q.channel, ask).await)
}

/// For the panel editor: every camera of a recorder.
async fn cameras(
    State(api): State<Api>,
    Extension(who): Extension<Who>,
    Path(endpoint): Path<String>,
) -> Response {
    let ask = crate::camera_client::Ask::Cameras;
    json_or_why(api.camera(&who, &endpoint, None, ask).await)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
enum MoveCamera {
    Move(String),
    Go(String),
}

async fn move_camera(
    State(api): State<Api>,
    Extension(who): Extension<Who>,
    Path(endpoint): Path<String>,
    Query(q): Query<PictureQuery>,
    Json(m): Json<MoveCamera>,
) -> impl IntoResponse {
    use crate::camera_client::Ask;
    let ask = |reply| match m {
        MoveCamera::Move(op) => Ask::Move(op, reply),
        MoveCamera::Go(to) => Ask::Go(to, reply),
    };
    let r = api.camera(&who, &endpoint, q.channel, ask).await;
    outcome(r.map(|_| "Done".into()))
}

/// Whether to ask who hears us, and with which callsign.
fn ears_setup(profile: &std::path::Path) -> Option<crate::heard_by::Setup> {
    let p = Profile::from_yaml(&std::fs::read_to_string(profile).ok()?).ok()?;
    let psk = p.psk_reporter.filter(|x| x.heard_by)?;
    let server = psk.heard_by_server;
    Some(crate::heard_by::Setup {
        call: p.station?.checked().ok()?.call,
        server: server.unwrap_or_else(|| crate::heard_by::SERVER.into()),
    })
}

async fn heard_by(State(api): State<Api>) -> Json<crate::heard_by::HeardBy> {
    Json(api.ears.now())
}

/// Who transmits here.
fn station(api: &Api) -> Result<Station, String> {
    let p = Profile::from_yaml(&api.read_profile()?).map_err(|e| e.to_string())?;
    let s = p
        .station
        .ok_or("Enter your callsign and locator under Settings first")?;
    s.checked()
}

/// A QSO in the waiting list is safe, but not in Wavelog yet.
async fn what_wavelog_did(api: &Api, id: &str) -> (String, bool) {
    let mut why = String::new();
    for _ in 0..20 {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let Ok(all) = api.qsos().all() else { continue };
        match all.into_iter().find(|w| w.id == id) {
            None => return ("logged in Wavelog".into(), true),
            Some(w) if w.refused => return (format!("Wavelog refused it: {}", w.why), false),
            Some(w) if !w.why.is_empty() => why = format!(": {}", w.why),
            Some(_) => {}
        }
    }
    (format!("saved, waiting for Wavelog{why}"), false)
}

fn ft8_env(api: &Api, radio: &str) -> Env {
    let (log, worked, radio) = (api.clone(), api.clone(), radio.to_string());
    Env {
        file: api.path.with_extension("ft8.json"),
        levels: api.levels.clone(),
        events: api.events.clone(),
        halts: api.hub.halts(),
        clock: std::sync::Arc::new(crate::ft8_stream::unix_ms),
        log: std::sync::Arc::new(move |t, q| {
            let api = log.clone();
            Box::pin(async move {
                let w = log_to(&api, &t.endpoint, q).await?;
                if t.station == 0 {
                    return Ok((format!("sent to {}", t.endpoint), true));
                }
                Ok(what_wavelog_did(&api, &w.id).await)
            })
        }),
        contest: {
            let counter = api.contest.clone();
            std::sync::Arc::new(move || {
                let c = counter.now();
                if c.on {
                    c.name
                } else {
                    String::new()
                }
            })
        },
        worked: std::sync::Arc::new(move |t, call, mode| {
            let (api, radio) = (worked.clone(), radio.clone());
            Box::pin(async move {
                let ask = |reply| Ask::Lookup {
                    account: t.account,
                    radio,
                    mode: format!("{mode:?}").to_uppercase(),
                    call,
                    callbook: false,
                    reply,
                };
                let known = api.wavelog(&t.endpoint, ask).await;
                known.is_ok_and(|k| k.worked_band_mode)
            })
        }),
    }
}

async fn spectrum_session(
    api: Api,
    mut socket: WebSocket,
    token: Option<String>,
    endpoint: String,
    receiver: u32,
) {
    let Some(_seat) = api.seat(&token, "spectrum", &endpoint, receiver).await else {
        return;
    };
    let source = match signal_source(&api, &endpoint, receiver).await {
        Ok(s) => s,
        Err(why) => {
            let _ = socket.send(Message::Text(why.into())).await;
            return;
        }
    };
    let mut watching = crate::spectrum_stream::watch(
        &api.streams,
        &source,
        Tuned::new(&api.hub, &endpoint, receiver),
    );
    watching.says.mark_changed();
    let mut view: Option<SpectrumView> = None;
    let mut check = tokio::time::interval(std::time::Duration::from_secs(2));
    loop {
        let message = tokio::select! {
            row = watching.items.recv() => match (row, &view) {
                (Ok(row), Some(v)) => {
                    let part = row.view(v.center, v.span, v.bins, v.mirror);
                    let mut b = Vec::with_capacity(32 + part.bins.len());
                    for hz in [part.from, part.to, row.from(), row.to()] {
                        b.extend(hz.to_le_bytes());
                    }
                    b.extend(part.bins);
                    Message::Binary(b.into())
                }
                (Err(broadcast::error::RecvError::Closed), _) => return,
                _ => continue, // missed some, or nothing asked for yet
            },
            Ok(()) = watching.says.changed() => {
                let says = watching.says.borrow_and_update().to_string();
                Message::Text(says.into())
            }
            // The login may have ended, or the radio have another address.
            _ = check.tick() => {
                if !api.may_hear(&token, "spectrum", &endpoint, receiver).await
                    || signal_source(&api, &endpoint, receiver).await.as_ref() != Ok(&source)
                {
                    return;
                }
                continue;
            }
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(t))) => {
                    view = serde_json::from_str::<SpectrumView>(&t).ok().map(|v| SpectrumView {
                        bins: v.bins.clamp(16, 2048),
                        ..v
                    });
                    continue;
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => continue,
            },
        };
        if socket.send(message).await.is_err() {
            return;
        }
    }
}

#[derive(serde::Deserialize)]
struct SkimmerQuery {
    #[serde(default)]
    mirror: bool,
    /// RTTY: look for unusual speeds and shifts too.
    #[serde(default)]
    others: bool,
    /// To read along what the tuned station sends: RTTY from the receive
    /// sound, CW from the signal stream if there is one.
    #[serde(default)]
    sound: bool,
}

/// The CW stations around a receiver, about once a second, see
/// `skimmer_stream::Heard`; `{"says"}` tells why there are none.
async fn cw(
    State(api): State<Api>,
    Path((endpoint, rx)): Path<(String, u32)>,
    Query(q): Query<SkimmerQuery>,
    headers: axum::http::HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    skimmer(api, Kind::Cw, endpoint, rx, q, headers, upgrade)
}

/// The same for RTTY.
async fn rtty(
    State(api): State<Api>,
    Path((endpoint, rx)): Path<(String, u32)>,
    Query(q): Query<SkimmerQuery>,
    headers: axum::http::HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    let kind = Kind::Rtty { others: q.others };
    skimmer(api, kind, endpoint, rx, q, headers, upgrade)
}

fn skimmer(
    api: Api,
    kind: Kind,
    endpoint: String,
    rx: u32,
    q: SkimmerQuery,
    headers: axum::http::HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    if !(1..=8).contains(&rx) {
        return Err(StatusCode::NOT_FOUND);
    }
    let token = auth::token_of(&headers);
    Ok(upgrade
        .max_message_size(1024)
        .on_upgrade(move |socket| skimmer_session(api, socket, token, endpoint, rx - 1, kind, q)))
}

/// How loud the sound for the radio is on a band, also while sending.
#[derive(serde::Deserialize)]
struct SetLevel {
    band: String,
    db: f32,
}

async fn skimmer_session(
    api: Api,
    mut socket: WebSocket,
    token: Option<String>,
    endpoint: String,
    receiver: u32,
    kind: Kind,
    q: SkimmerQuery,
) {
    let what = match kind {
        Kind::Cw | Kind::CwAlong => "cw",
        Kind::Rtty { .. } => "rtty",
    };
    let Some(_seat) = api.seat(&token, what, &endpoint, receiver).await else {
        return;
    };
    let says = |s: &str| Message::Text(serde_json::json!({ "says": s }).to_string().into());
    // Reading along belongs to sending.
    let listens = |w: Who| w.role == Role::Listener;
    let q = SkimmerQuery {
        sound: q.sound && !api.auth.who(token.as_deref()).is_none_or(listens),
        ..q
    };
    let source = audio_source(&api, &endpoint, receiver).await;
    let signal = signal_source(&api, &endpoint, receiver).await;
    let sound = |source: &Source| {
        crate::skimmer_stream::watch_sound(
            &api.skimmers,
            &api.sounds,
            source,
            &endpoint,
            receiver,
            kind,
            api.events.clone(),
        )
    };
    // The sound does it too if no signal data comes.
    let mut or_sound = false;
    let tuned = Tuned::new(&api.hub, &endpoint, receiver);
    let mut watching = match (&signal, &source) {
        (Ok(signal), _) if !q.sound => {
            crate::skimmer_stream::watch(&api.skimmers, signal, receiver, kind, q.mirror, tuned)
        }
        (Ok(signal), _) if kind == Kind::Cw => {
            or_sound = source.is_ok();
            crate::skimmer_stream::watch_along(
                &api.skimmers,
                signal,
                &endpoint,
                receiver,
                q.mirror,
                tuned,
                api.events.clone(),
            )
        }
        (_, Ok(source)) => sound(source),
        (_, Err(why)) => {
            let _ = socket.send(says(why)).await;
            return;
        }
    };
    watching.says.mark_changed();
    let mut levels = api.levels.changes();
    levels.mark_changed();
    let mut check = tokio::time::interval(std::time::Duration::from_secs(2));
    loop {
        let message = tokio::select! {
            heard = watching.items.recv() => match heard {
                Ok(h) => Message::Text(serde_json::json!(*h).to_string().into()),
                Err(broadcast::error::RecvError::Closed) => return,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
            },
            Ok(()) = watching.says.changed() => {
                let s = watching.says.borrow_and_update().to_string();
                let missing = or_sound && crate::spectrum_stream::is_missing(&s);
                if let (true, Ok(source)) = (missing, &source) {
                    or_sound = false;
                    watching = sound(source);
                    watching.says.mark_changed();
                    continue;
                }
                says(&s)
            }
            // How loud RTTY is sent.
            Ok(()) = levels.changed(), if q.sound => {
                let l = api.levels.of(&endpoint);
                Message::Text(serde_json::json!({ "levels": l }).to_string().into())
            }
            // The login may have ended, or the radio have another address.
            _ = check.tick() => {
                if !api.may_hear(&token, what, &endpoint, receiver).await
                    || audio_source(&api, &endpoint, receiver).await != source
                    || signal_source(&api, &endpoint, receiver).await != signal
                {
                    return;
                }
                continue;
            }
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(t))) => {
                    let who = api.auth.who(token.as_deref());
                    let may = who.is_some_and(|w| w.role >= Role::Operator && w.tx);
                    if let (true, Ok(l)) = (may, serde_json::from_str::<SetLevel>(&t)) {
                        if let Err(e) = api.levels.set(&endpoint, &l.band, l.db) {
                            let text = format!("cannot keep the transmit level: {e}");
                            let _ = api.events.send(Event::Log(text));
                        }
                    }
                    continue;
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => continue,
            },
        };
        if socket.send(message).await.is_err() {
            return;
        }
    }
}

async fn all_state(State(api): State<Api>) -> Result<Json<BTreeMap<String, Value>>, StatusCode> {
    api.ask(ApiRequest::GetState).await.map(Json)
}

async fn one_state(
    State(api): State<Api>,
    Path(key): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    let all = api.ask(ApiRequest::GetState).await?;
    all.get(&key)
        .cloned()
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

async fn set_state(
    State(api): State<Api>,
    Extension(who): Extension<Who>,
    Path(key): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, StatusCode> {
    let value = match &body {
        // As it is: a serial number keeps its zeros.
        serde_json::Value::String(s) if cw_keyer::takes_text(&key) => Value::Text(s.clone()),
        _ => json_to_value(&body).ok_or(StatusCode::BAD_REQUEST)?,
    };
    // Letting go of PTT is always allowed; keying needs the TX right.
    if cw_keyer::would_transmit(&key, &value) && !who.tx {
        return Err(StatusCode::FORBIDDEN);
    }
    let done = api
        .ask(|reply| ApiRequest::SetState { key, value, reply })
        .await?;
    Ok(match done {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(message) => {
            let ok = false;
            (StatusCode::CONFLICT, Json(Outcome { ok, message })).into_response()
        }
    })
}

#[derive(serde::Deserialize)]
struct TriggerQuery {
    pressed: Option<bool>,
}

async fn trigger(
    State(api): State<Api>,
    Extension(who): Extension<Who>,
    Path(name): Path<String>,
    Query(q): Query<TriggerQuery>,
) -> Result<StatusCode, StatusCode> {
    let pressed = q.pressed.unwrap_or(true);
    let found = api
        .ask(|reply| ApiRequest::Trigger {
            name,
            pressed,
            allow_tx: who.tx,
            reply,
        })
        .await?;
    Ok(match found {
        Some(true) => StatusCode::NO_CONTENT,
        Some(false) => StatusCode::FORBIDDEN,
        None => StatusCode::NOT_FOUND,
    })
}

/// Every request passes here: without accounts in the profile everything is
/// open; with accounts, `/api/` needs a session with a role high enough.
async fn guard(State(api): State<Api>, mut req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    if foreign_refused(req.method(), &path) && !same_origin(req.headers()) {
        return (
            StatusCode::FORBIDDEN,
            Json(Outcome {
                ok: false,
                message: "refused: the request came from another web site (behind a reverse proxy, pass on the Host header)".into(),
            }),
        )
            .into_response();
    }
    let token = auth::token_of(req.headers());
    let who = api.auth.who(token.as_deref());
    if auth::is_public(&path) {
        if let Some(w) = who {
            req.extensions_mut().insert(w);
        }
        return next.run(req).await;
    }
    let Some(who) = who else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(Outcome {
                ok: false,
                message: "please log in".into(),
            }),
        )
            .into_response();
    };
    let needed = auth::needed_role(req.method(), &path);
    let listens = who.role == Role::Listener && crate::listener::may_ask(req.method(), &path);
    if who.role < needed && !listens {
        let what = match needed {
            Role::Admin => "an admin",
            Role::Viewer => "a viewer, operator or admin",
            _ => "an operator or admin",
        };
        return (
            StatusCode::FORBIDDEN,
            Json(Outcome {
                ok: false,
                message: format!("only {what} may do this"),
            }),
        )
            .into_response();
    }
    req.extensions_mut().insert(who);
    next.run(req).await
}

#[derive(serde::Deserialize)]
struct LoginBody {
    user: String,
    password: String,
}

async fn login(State(api): State<Api>, Json(b): Json<LoginBody>) -> Response {
    let auth = api.auth.clone();
    let user = b.user.trim().to_string();
    let token = tokio::task::spawn_blocking(move || auth.login(&user, &b.password))
        .await
        .ok()
        .flatten();
    match token {
        Some(t) => (
            [(header::SET_COOKIE, auth::session_cookie(&t))],
            Json(Outcome {
                ok: true,
                message: "logged in".into(),
            }),
        )
            .into_response(),
        None => {
            // Slow down guessing.
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            (
                StatusCode::UNAUTHORIZED,
                Json(Outcome {
                    ok: false,
                    message: "wrong name or password".into(),
                }),
            )
                .into_response()
        }
    }
}

#[derive(serde::Deserialize)]
struct VisitBody {
    panel: String,
}

/// Open a panel that is there for everyone.
async fn visit(State(api): State<Api>, Json(b): Json<VisitBody>) -> Response {
    match api.auth.visit(&b.panel) {
        Some(t) => (
            [(header::SET_COOKIE, auth::session_cookie(&t))],
            StatusCode::NO_CONTENT,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn logout(State(api): State<Api>, headers: axum::http::HeaderMap) -> Response {
    if let Some(t) = auth::token_of(&headers) {
        // The others who visit an open panel stay.
        if !api.auth.who(Some(&t)).is_some_and(|w| w.open) {
            api.auth.logout(&t);
        }
    }
    (
        [(header::SET_COOKIE, auth::clear_cookie())],
        StatusCode::NO_CONTENT,
    )
        .into_response()
}

/// Who is logged in: `{auth, user, role, tx}`; `auth` false means the web UI
/// has no accounts and is open.
async fn me(State(api): State<Api>, who: Option<Extension<Who>>) -> Json<serde_json::Value> {
    let enabled = api.auth.enabled();
    Json(match who {
        Some(Extension(w)) => serde_json::json!({
            "auth": enabled,
            "user": w.name,
            "role": w.role,
            "tx": w.tx,
            "panel": w.panel,
            "open": w.open,
        }),
        None => serde_json::json!({ "auth": enabled, "user": null }),
    })
}

fn accounts(api: &Api) -> Result<(String, BTreeMap<String, User>), String> {
    let text = api.read_profile()?;
    let p = Profile::from_yaml(&text).map_err(|e| e.to_string())?;
    Ok((text, p.users))
}

async fn list_users(
    State(api): State<Api>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let (_, users) = accounts(&api).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(serde_json::Value::Array(
        users
            .into_iter()
            .map(|(n, u)| {
                serde_json::json!({
                    "name": n, "role": u.role, "tx": u.tx, "panel": u.panel, "open": u.open,
                    "listening": api.seats.of(&n),
                })
            })
            .collect(),
    )))
}

#[derive(serde::Deserialize)]
struct UserBody {
    #[serde(default)]
    password: Option<String>,
    role: Role,
    #[serde(default)]
    tx: bool,
    #[serde(default)]
    panel: Option<String>,
    #[serde(default)]
    open: bool,
}

/// Add an account or change one; a password left out keeps the old one.
async fn put_user(
    State(api): State<Api>,
    Extension(who): Extension<Who>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Json(b): Json<UserBody>,
) -> Response {
    let r: Result<(String, Option<String>), String> = async {
        let (text, mut users) = accounts(&api)?;
        let first = users.is_empty();
        let password = match b.password.as_deref().filter(|p| !p.is_empty()) {
            Some(p) if p.chars().count() < auth::MIN_PASSWORD => {
                return Err(format!(
                    "the password needs at least {} characters",
                    auth::MIN_PASSWORD
                ))
            }
            Some(p) => {
                let p = p.to_string();
                Some(
                    tokio::task::spawn_blocking(move || auth::hash(&p))
                        .await
                        .map_err(|e| e.to_string())??,
                )
            }
            None => None,
        };
        let listener = b.role == Role::Listener;
        let panel = b.panel.filter(|p| listener && !p.is_empty());
        if let Some(n) = &panel {
            let p = api.ask(ApiRequest::GetProfile).await.unwrap_or_default();
            if Allowed::new(&p, n).is_none() {
                return Err(format!("there is no panel “{n}”, or it is switched off"));
            }
        }
        // Nobody needs the password of a panel that is open to everyone.
        let password = match password {
            None if listener && b.open && !users.contains_key(&name) => Some("-".to_string()),
            p => p,
        };
        // Listeners start again with what they may have now.
        let changed_password = password.is_some() || listener;
        let hash = match (password, users.get(&name)) {
            (Some(h), _) => h,
            (None, Some(u)) => u.password.clone(),
            (None, None) => return Err("a new account needs a password".into()),
        };
        let user = User {
            password: hash,
            role: b.role,
            tx: b.tx && !listener,
            panel,
            open: b.open && listener,
        };
        users.insert(name.clone(), user.clone());
        auth::check_accounts(&users)?;
        let new = profile_edit::upsert_map_entry(
            &text,
            "users",
            &name,
            &serde_json::to_value(&user).map_err(|e| e.to_string())?,
        )?;
        api.save_and_reload(&new).await?;
        let mine = auth::token_of(&headers);
        if changed_password {
            api.auth.end_sessions_of(&name, mine.as_deref());
        }
        // The first account: log its maker in, or the page would lock them out.
        let session = (first && who.name.is_none()).then(|| api.auth.start_session(&name));
        Ok((
            if first {
                format!("account '{name}' added: the web UI now asks for a login")
            } else {
                format!("account '{name}' saved")
            },
            session,
        ))
    }
    .await;
    match r {
        Ok((message, Some(t))) => (
            [(header::SET_COOKIE, auth::session_cookie(&t))],
            Json(Outcome { ok: true, message }),
        )
            .into_response(),
        Ok((message, None)) => outcome(Ok(message)).into_response(),
        Err(e) => outcome(Err(e)).into_response(),
    }
}

async fn delete_user(State(api): State<Api>, Path(name): Path<String>) -> impl IntoResponse {
    outcome(
        async {
            let (text, mut users) = accounts(&api)?;
            if users.remove(&name).is_none() {
                return Err(format!("no account named '{name}'"));
            }
            auth::check_accounts(&users)?;
            let new = profile_edit::remove_map_entry(&text, "users", &name)?;
            api.save_and_reload(&new).await?;
            api.auth.end_sessions_of(&name, None);
            Ok(if users.is_empty() {
                format!("account '{name}' removed: the web UI is open again")
            } else {
                format!("account '{name}' removed")
            })
        }
        .await,
    )
}

async fn profile(
    State(api): State<Api>,
    Extension(who): Extension<Who>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if let Some(a) = api.listener(&who).await {
        return a
            .map(|a| Json(a.profile))
            .map_err(|_| StatusCode::NOT_FOUND);
    }
    let mut p = api.ask(ApiRequest::GetProfile).await?;
    if who.role < Role::Admin {
        hide_secrets(&mut p);
    }
    Ok(Json(p))
}

/// Blank out tokens and passwords (Wavelog, MQTT) for non-admins.
fn hide_secrets(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(o) => {
            // Many cameras have the password in the address.
            if o.get("kind").is_some_and(|k| k == "camera") {
                o.retain(|k, _| matches!(k.as_str(), "kind" | "make"));
            }
            for (k, x) in o.iter_mut() {
                if matches!(k.as_str(), "token" | "password" | "qsy_secret") && x.is_string() {
                    *x = serde_json::Value::String("***".into());
                } else {
                    hide_secrets(x);
                }
            }
        }
        serde_json::Value::Array(a) => a.iter_mut().for_each(hide_secrets),
        _ => {}
    }
}

#[cfg(test)]
mod starter_tests {
    use super::*;

    #[test]
    fn requests_from_other_web_sites_are_told_apart() {
        let ok = |list: &[(&'static str, &str)]| {
            let mut m = axum::http::HeaderMap::new();
            m.insert("host", "shack:8737".parse().unwrap());
            for (k, v) in list {
                m.insert(*k, v.parse().unwrap());
            }
            same_origin(&m)
        };
        // Not a browser, our page, our page behind a proxy.
        assert!(ok(&[]));
        assert!(ok(&[("origin", "http://shack:8737")]));
        assert!(ok(&[
            ("origin", "https://shack.example"),
            ("sec-fetch-site", "same-origin")
        ]));
        for o in ["http://evil.example", "http://shack:8080", "null"] {
            assert!(!ok(&[("origin", o)]), "{o}");
        }
        for site in ["cross-site", "same-site"] {
            assert!(!ok(&[("sec-fetch-site", site)]), "{site}");
        }
    }

    #[test]
    fn other_web_sites_cannot_change_or_listen() {
        use axum::http::Method;
        assert!(foreign_refused(&Method::POST, "/api/mappings/PTT"));
        assert!(foreign_refused(&Method::PUT, "/api/state/x"));
        assert!(foreign_refused(&Method::GET, "/api/ws"));
        assert!(foreign_refused(&Method::GET, "/api/spectrum/sdr/1"));
        assert!(foreign_refused(&Method::GET, "/api/audio/sdr/1"));
        assert!(foreign_refused(&Method::GET, "/api/ft8/sdr/1"));
        assert!(!foreign_refused(&Method::GET, "/api/state"));
        assert!(!foreign_refused(&Method::GET, "/"));
    }

    #[test]
    fn page_messages_parse() {
        for (text, ok) in [
            (r#"{"t":"alive"}"#, true),
            (
                r#"{"t":"panel","panel":"p","control":"c","press":true}"#,
                true,
            ),
            (
                r#"{"t":"panel","panel":"p","control":"c","value":0.5}"#,
                true,
            ),
            (r#"{"t":"panel","panel":"p","control":"c","turn":-3}"#, true),
            (
                r#"{"t":"panel","panel":"p","control":"c","add":1000}"#,
                true,
            ),
            (r#"{"t":"panel","panel":"p","control":"c"}"#, false),
        ] {
            assert_eq!(
                serde_json::from_str::<PageMessage>(text).is_ok(),
                ok,
                "{text}"
            );
        }
    }

    /// Every single-radio example can be applied to a fresh profile.
    #[test]
    fn all_examples_apply() {
        let ts = templates();
        assert!(ts.len() >= 10, "{}", ts.len());
        for t in ts {
            let s = serde_json::to_value(&t.surface).unwrap();
            let e = serde_json::to_value(&t.endpoint).unwrap();
            let text = "name: t\nsurfaces: {}\nendpoints: {}\nmappings: []\nfeedback: []\n";
            let text = profile_edit::upsert_map_entry(text, "surfaces", "ctl", &s).unwrap();
            let text = profile_edit::upsert_map_entry(&text, "endpoints", "rig", &e).unwrap();
            let (_, n, _) = t
                .apply(&text, "ctl", "rig")
                .unwrap_or_else(|e| panic!("{}: {e}", t.id));
            assert!(n > 0, "{}", t.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panel_links_its_own_app() {
        let links = |path: &str| {
            let r = panel_page("../../", &path.parse().unwrap());
            let body = axum::body::to_bytes(r.into_body(), usize::MAX);
            let html = futures_util::FutureExt::now_or_never(body)
                .unwrap()
                .unwrap();
            String::from_utf8(html.to_vec()).unwrap()
        };
        assert!(links("/panel/My%20FT8/").contains("href=\"panel/My%20FT8/manifest.webmanifest\""));
        assert!(links("/panel/a\"b&c/").contains("href=\"panel/a%22b%26c/manifest.webmanifest\""));
    }

    #[test]
    fn band_plans_are_in_order() {
        let plan: serde_json::Value = serde_json::from_str(BANDPLAN_JSON).unwrap();
        for region in ["1", "2", "3"] {
            let bands = plan["regions"][region]["bands"].as_object().unwrap();
            assert!(bands.len() >= 13);
            for (band, segments) in bands {
                let mut end = 0.0;
                for s in segments.as_array().unwrap() {
                    let (lo, hi) = (s[0].as_f64().unwrap(), s[1].as_f64().unwrap());
                    assert!(lo >= end && hi > lo, "region {region}, {band}: {s}");
                    end = hi;
                    for khz in [lo, hi] {
                        let of = shackhub_core::engine::band_of(khz * 1000.0);
                        assert_eq!(of, band, "region {region}: {khz} kHz");
                    }
                    let uses = ["cw", "digital", "all", "beacon", "satellite", "fm"];
                    assert!(uses.contains(&s[2].as_str().unwrap()));
                }
            }
        }
    }
}
