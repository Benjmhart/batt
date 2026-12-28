// SPDX-License-Identifier: MIT OR Apache-2.0

//! A standalone pretend Cast device on one loopback address, for `tools/catt-diff` (17.13): Cast
//! v2 TLS on port 8009 and the setup API on 8008, so catt (pychromecast), whose ports are fixed,
//! can talk to it as well as batt. It only binds loopback addresses: nothing on the LAN sees it.
//!
//! `cargo run --example fake_device -- [--address 127.0.0.2] [--cast-port 8009]
//! [--http-port 8008] [--scenario idle|playing|paused|live|dashcast] [--log FILE] [--normalize]
//! [--play-for MS]`
//!
//! It prints `ready <cast address> <http address>` once both ports listen. Every message received
//! is one JSON line in the log, in order, `unhandled: true` when the fake does not know it.
//! `--normalize` replaces request, session and transport ids by `<n>`, `<sid>` and `<tid>`. A
//! `LOAD` is answered `PLAYING`; then, as a device does, the fake GETs the content and the
//! text tracks (loopback URLs only), one `fetch` line each. `/refused.mp4` gets `LOAD_FAILED`; `/broken.mp4` does after it
//! was `BUFFERING`. `--play-for` ends the media that long after those fetches (meant for one
//! `LOAD` a run). Positions do not move, so two runs give the same output.
//!
//! The listener is its own, not `tests/support`'s: that one binds an ephemeral port on 127.0.0.1,
//! panics on a silent client and leaves connection and heartbeat messages out of its record.

use batt::castv2::{
    self, CastMessage, NS_CONNECTION, NS_HEARTBEAT, NS_MEDIA, NS_RECEIVER, RECEIVER,
};
use serde_json::{Value, json};
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, WriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::{self, pki_types::pem::PemObject};
use tokio_rustls::server::TlsStream;

const DMR: &str = "CC1AD845";
const BACKDROP: &str = "E8C28D3C";
const DASHCAST: &str = "84912283";
/// The DashCast receiver's namespace, as pychromecast 14.1.1 (catt's library) addresses it.
const NS_DASHCAST: &str = "urn:x-cast:com.madmod.dashcast";
/// The name the setup API gives; catt prints it, also for `-d <address>`.
const NAME: &str = "Fake TV";
const UDN: &str = "0f5a1c1e-0000-4000-8000-00000000fa4e";
/// A `LOAD` of this file is refused with `LOAD_FAILED`.
const REFUSED: &str = "/refused.mp4";
/// A `LOAD` of this file is accepted, and fails a moment later.
const BROKEN: &str = "/broken.mp4";
/// How long an HTTP peer has to send a request or answer a fetch.
const HTTP_WAIT: Duration = Duration::from_secs(5);

pub struct Config {
    pub address: IpAddr,
    pub cast_port: u16,
    pub http_port: u16,
    pub scenario: String,
    pub log: Option<PathBuf>,
    pub normalize: bool,
    /// Milliseconds from a `LOAD`'s fetches to its media's end; `None`: it plays on.
    pub play_for: Option<u64>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            address: IpAddr::from([127, 0, 0, 2]),
            cast_port: castv2::PORT,
            http_port: 8008,
            scenario: "idle".into(),
            log: None,
            normalize: false,
            play_for: None,
        }
    }
}

/// What the pretend TV is doing.
struct Tv {
    /// `RECEIVER_STATUS.status.applications[0]`.
    app: Option<Value>,
    /// `MEDIA_STATUS.status[0]`.
    media: Option<Value>,
    volume: Value,
    /// The media queue's items, each with its `itemId`.
    queue: Vec<Value>,
    /// Apps started so far: each gets its own session and transport id.
    started: u32,
}

/// What happens after a message was answered.
#[derive(PartialEq)]
enum Then {
    Nothing,
    /// The message is unknown to the fake.
    Unhandled,
    /// DashCast has finished starting.
    Ready,
    /// The media that was loading failed.
    Broken,
    /// Fetch these URLs, then maybe end the media.
    Fetch(Vec<String>),
}

impl Tv {
    /// `None` for an unknown scenario name.
    fn new(scenario: &str) -> Option<Tv> {
        let mut tv = Tv {
            app: None,
            media: None,
            volume: json!({ "controlType": "attenuation", "level": 0.5, "muted": false,
                "stepInterval": 0.05 }),
            queue: Vec::new(),
            started: 0,
        };
        // no `volume`, which a device may send: catt's `info` then prints it or the receiver's,
        // whichever comes last
        let film = |state: &str| {
            json!({ "mediaSessionId": 1, "playerState": state, "currentTime": 125.0,
                "playbackRate": 1, "supportedMediaCommands": 12303, "currentItemId": 1,
                "activeTrackIds": [],
                "media": { "contentId": "http://films.invalid/big.mp4",
                    "contentType": "video/mp4", "streamType": "BUFFERED", "duration": 3600.5,
                    "metadata": { "metadataType": 1, "title": "Big", "seriesTitle": "Show",
                        "season": 2, "episode": 3, "trackNumber": 4,
                        "images": [{ "url": "http://films.invalid/big.jpg" }] },
                    "tracks": [
                        { "trackId": 1, "type": "AUDIO", "name": "Sound" },
                        { "trackId": 2, "type": "TEXT", "name": "English" },
                        { "trackId": 3, "type": "TEXT", "name": "Español" }] } })
        };
        match scenario {
            "idle" => tv.start_app(BACKDROP),
            "playing" | "paused" => {
                tv.start_app(DMR);
                let media = film(&scenario.to_uppercase());
                let next = json!({ "contentId": "http://films.invalid/next.mp4" });
                tv.queue = vec![
                    json!({ "itemId": 1, "media": media["media"] }),
                    json!({ "itemId": 2, "media": next }),
                ];
                tv.media = Some(media);
            }
            "live" => {
                tv.start_app(DMR);
                let mut media = film("PLAYING");
                media["media"]["streamType"] = "LIVE".into();
                media["media"]["duration"] = Value::Null;
                tv.media = Some(media);
            }
            "dashcast" => {
                tv.start_app(DASHCAST);
                tv.dashcast_ready();
            }
            _ => return None,
        }
        Some(tv)
    }

    fn start_app(&mut self, id: &str) {
        self.started += 1;
        let (name, text, ns) = match id {
            BACKDROP => ("Backdrop", "", "urn:x-cast:com.google.cast.sse"),
            DASHCAST => ("DashCast", "Application is starting", NS_DASHCAST),
            _ => ("Default Media Receiver", "", NS_MEDIA),
        };
        self.media = None;
        self.queue.clear();
        self.app = Some(
            json!({ "appId": id, "displayName": name, "statusText": text,
            "isIdleScreen": id == BACKDROP, "namespaces": [{ "name": ns }],
            "sessionId": format!("fake-session-{}", self.started),
            "transportId": format!("fake-transport-{}", self.started) }),
        );
    }

    fn dashcast_ready(&mut self) {
        if let Some(app) = &mut self.app {
            app["statusText"] = "Application ready".into();
        }
    }

    fn receiver_status(&self, id: &Value) -> Value {
        let mut status =
            json!({ "volume": self.volume, "isActiveInput": true, "isStandBy": false });
        // a device with nothing running leaves `applications` out
        if let Some(app) = &self.app {
            status["applications"] = json!([app]);
        }
        json!({ "type": "RECEIVER_STATUS", "requestId": id, "status": status })
    }

    fn media_status(&self, id: &Value) -> Value {
        let status: Vec<&Value> = self.media.iter().collect();
        json!({ "type": "MEDIA_STATUS", "requestId": id, "status": status })
    }

    /// Whether `transport` is the running app's and that app lists `ns`.
    fn has(&self, transport: &str, ns: &str) -> bool {
        self.app
            .as_ref()
            .is_some_and(|a| a["transportId"] == transport && a["namespaces"][0]["name"] == ns)
    }

    /// The reply to one message, if any, and what follows it.
    fn answer(&mut self, m: &CastMessage, v: &Value) -> (Option<Value>, Then) {
        let kind = v["type"].as_str().unwrap_or_default();
        let id = &v["requestId"];
        match (m.namespace.as_str(), kind) {
            (NS_CONNECTION, "CONNECT" | "CLOSE") | (NS_HEARTBEAT, "PONG") => {}
            (NS_HEARTBEAT, "PING") => return (Some(json!({ "type": "PONG" })), Then::Nothing),
            (NS_RECEIVER, _) if m.destination_id == RECEIVER => {
                let mut then = Then::Nothing;
                match kind {
                    "GET_STATUS" => {}
                    "SET_VOLUME" => {
                        for key in ["level", "muted"] {
                            if let Some(new) = v["volume"].get(key) {
                                self.volume[key] = new.clone();
                            }
                        }
                    }
                    "LAUNCH" => {
                        let app = v["appId"].as_str().unwrap_or_default();
                        self.start_app(app);
                        if app == DASHCAST {
                            then = Then::Ready;
                        }
                    }
                    "STOP" => {
                        self.app = None;
                        self.media = None;
                    }
                    _ => return (None, Then::Unhandled),
                }
                return (Some(self.receiver_status(id)), then);
            }
            (NS_MEDIA, _) if self.has(&m.destination_id, NS_MEDIA) => {
                return self.answer_media(kind, v);
            }
            (NS_DASHCAST, _) if self.has(&m.destination_id, NS_DASHCAST) => {}
            _ => return (None, Then::Unhandled),
        }
        (None, Then::Nothing)
    }

    fn answer_media(&mut self, kind: &str, v: &Value) -> (Option<Value>, Then) {
        let id = &v["requestId"];
        let mut then = Then::Nothing;
        let loads =
            |file: &str| (v["media"]["contentId"].as_str()).is_some_and(|u| u.ends_with(file));
        let mut set = |key: &str, to: Value| {
            if let Some(media) = &mut self.media {
                media[key] = to;
            }
        };
        match kind {
            "GET_STATUS" => {}
            "PLAY" => set("playerState", "PLAYING".into()),
            "PAUSE" => set("playerState", "PAUSED".into()),
            "SEEK" => {
                set("currentTime", v["currentTime"].clone());
                if v["resumeState"] == "PLAYBACK_START" {
                    set("playerState", "PLAYING".into());
                }
            }
            "EDIT_TRACKS_INFO" => set("activeTrackIds", v["activeTrackIds"].clone()),
            "STOP" => self.media = None,
            "LOAD" if !v["media"].is_object() => return (None, Then::Unhandled),
            "LOAD" if loads(REFUSED) => return (Some(load_failed(id)), then),
            "LOAD" => {
                let mut media = v["media"].clone();
                if media["streamType"] != "LIVE" && media["duration"].is_null() {
                    media["duration"] = 600.0.into();
                }
                let url = |v: &Value| v.as_str().map(str::to_owned);
                let tracks = media["tracks"].as_array().into_iter().flatten();
                let urls = std::iter::once(url(&media["contentId"]))
                    .chain(tracks.map(|t| url(&t["trackContentId"])));
                then = Then::Fetch(urls.flatten().collect());
                self.queue = vec![json!({ "itemId": 1, "media": media })];
                let at = v["currentTime"].as_f64().unwrap_or_default();
                self.media = Some(json!({ "mediaSessionId": 1, "playerState": "PLAYING",
                    "currentTime": at, "playbackRate": 1, "supportedMediaCommands": 12303,
                    "currentItemId": 1, "media": media }));
                if loads(BROKEN) {
                    then = Then::Broken;
                    if let Some(media) = &mut self.media {
                        media["playerState"] = "BUFFERING".into();
                    }
                }
            }
            "QUEUE_GET_ITEM_IDS" => {
                let ids: Vec<&Value> = self.queue.iter().map(|i| &i["itemId"]).collect();
                let reply = json!({ "type": "QUEUE_ITEM_IDS", "requestId": id, "itemIds": ids });
                return (Some(reply), then);
            }
            "QUEUE_GET_ITEMS" => {
                let wanted = v["itemIds"].as_array().cloned().unwrap_or_default();
                let items: Vec<&Value> = (self.queue.iter())
                    .filter(|i| wanted.contains(&i["itemId"]))
                    .collect();
                let reply = json!({ "type": "QUEUE_ITEMS", "requestId": id, "items": items });
                return (Some(reply), then);
            }
            "QUEUE_INSERT" => {
                let mut items = v["items"].as_array().cloned().unwrap_or_default();
                if !items.iter().all(Value::is_object) {
                    return (None, Then::Unhandled);
                }
                let ids = self.queue.iter().filter_map(|i| i["itemId"].as_i64());
                let next = ids.max().unwrap_or_default() + 1;
                for (id, item) in (next..).zip(&mut items) {
                    item["itemId"] = id.into();
                }
                let before = (self.queue.iter()).position(|i| i["itemId"] == v["insertBefore"]);
                let at = before.unwrap_or(self.queue.len());
                self.queue.splice(at..at, items);
            }
            "QUEUE_REMOVE" => {
                let gone = v["itemIds"].as_array().cloned().unwrap_or_default();
                self.queue.retain(|i| !gone.contains(&i["itemId"]));
            }
            _ => return (None, Then::Unhandled),
        }
        (Some(self.media_status(id)), then)
    }
}

fn load_failed(id: &Value) -> Value {
    json!({ "type": "LOAD_FAILED", "requestId": id, "itemId": 1, "detailedErrorCode": 104 })
}

struct Device {
    tv: Mutex<Tv>,
    log: Mutex<Option<std::fs::File>>,
    normalize: bool,
    play_for: Option<u64>,
}

impl Device {
    fn tv(&self) -> MutexGuard<'_, Tv> {
        self.tv.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn log(&self, mut line: Value) {
        if self.normalize {
            normalize(&mut line);
        }
        let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(file) = log.as_mut() {
            // one write a line: `writeln!` would make one per JSON token, and a reader (or a kill)
            // could come between them
            if let Err(e) = file.write_all(format!("{line}\n").as_bytes()) {
                eprintln!("fake_device: the log cannot be written: {e}");
            }
        }
    }
}

/// Replaces the ids that change between tools and runs.
fn normalize(v: &mut Value) {
    match v {
        Value::Object(o) => {
            for (key, v) in o.iter_mut() {
                match key.as_str() {
                    "requestId" => *v = "<n>".into(),
                    _ => normalize(v),
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(normalize),
        Value::String(s) if s.starts_with("fake-session-") => *s = "<sid>".into(),
        Value::String(s) if s.starts_with("fake-transport-") => *s = "<tid>".into(),
        _ => {}
    }
}

type Writer = Arc<tokio::sync::Mutex<WriteHalf<TlsStream<TcpStream>>>>;

/// Sends from `source`; a sender that has gone is not an error.
async fn send(w: &Writer, source: &str, to: &str, ns: &str, v: &Value) {
    let m = CastMessage {
        source_id: source.to_owned(),
        destination_id: to.to_owned(),
        namespace: ns.to_owned(),
        payload: Some(v.to_string()),
    };
    let _ = castv2::write_frame(&mut *w.lock().await, &m).await;
}

async fn serve_cast(tcp: TcpStream, tls: TlsAcceptor, device: Arc<Device>) {
    // batt first probes the port with a bare TCP connection: no handshake, nothing to log
    let Ok(stream) = tls.accept(tcp).await else {
        return;
    };
    let (mut r, w) = tokio::io::split(stream);
    let w: Writer = Arc::new(tokio::sync::Mutex::new(w));
    while let Ok(m) = castv2::read_frame(&mut r).await {
        let payload = m.payload.as_deref().unwrap_or_default();
        let v = serde_json::from_str(payload).unwrap_or(Value::Null);
        let (reply, then) = device.tv().answer(&m, &v);
        let mut line = json!({ "to": m.destination_id, "ns": m.namespace, "payload": v });
        if then == Then::Unhandled {
            line["unhandled"] = true.into();
        }
        device.log(line);
        if let Some(reply) = reply {
            send(&w, &m.destination_id, &m.source_id, &m.namespace, &reply).await;
        }
        let (device, w) = (Arc::clone(&device), Arc::clone(&w));
        match then {
            Then::Nothing | Then::Unhandled => {}
            Then::Ready => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let status = {
                    let mut tv = device.tv();
                    tv.dashcast_ready();
                    tv.receiver_status(&0.into())
                };
                send(&w, RECEIVER, &m.source_id, NS_RECEIVER, &status).await;
            }
            Then::Broken => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let failed = load_failed(&v["requestId"]);
                send(&w, &m.destination_id, &m.source_id, NS_MEDIA, &failed).await;
            }
            // beside the connection: the sender goes on talking meanwhile
            Then::Fetch(urls) => {
                tokio::spawn(async move {
                    for url in urls {
                        fetch(&device, &url).await;
                    }
                    let Some(ms) = device.play_for else { return };
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    let status = {
                        let mut tv = device.tv();
                        if let Some(media) = &mut tv.media {
                            media["playerState"] = "IDLE".into();
                            media["idleReason"] = "FINISHED".into();
                        }
                        tv.media_status(&0.into())
                    };
                    send(&w, &m.destination_id, &m.source_id, NS_MEDIA, &status).await;
                });
            }
        }
    }
}

/// GETs `url` as a device fetches media, and logs what came. Only from a loopback address: the
/// fake never reaches out.
async fn fetch(device: &Device, url: &str) {
    let rest = url.strip_prefix("http://").unwrap_or_default();
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let Ok(addr) = host.parse::<SocketAddr>() else {
        return;
    };
    if !addr.ip().is_loopback() {
        return device.log(json!({ "fetch": url, "error": "not a loopback address" }));
    }
    let get = async {
        let mut tcp = TcpStream::connect(addr).await?;
        let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        tcp.write_all(request.as_bytes()).await?;
        let mut reply = Vec::new();
        tcp.read_to_end(&mut reply).await?;
        io::Result::Ok(reply)
    };
    let reply = match tokio::time::timeout(HTTP_WAIT, get).await {
        Ok(Ok(reply)) => reply,
        Ok(Err(e)) => return device.log(json!({ "fetch": url, "error": e.to_string() })),
        Err(_) => return device.log(json!({ "fetch": url, "error": "timed out" })),
    };
    let end = reply.windows(4).position(|w| w == b"\r\n\r\n");
    let (head, body) = reply.split_at(end.map_or(reply.len(), |i| i + 4));
    let head = String::from_utf8_lossy(head).into_owned();
    let header = |name: &str| {
        (head.lines().skip(1).filter_map(|l| l.split_once(':')))
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim().to_owned())
    };
    let status = head.split(' ').nth(1).unwrap_or_default();
    let mut line = json!({ "fetch": url, "status": status, "bytes": body.len(),
        "contentType": header("Content-Type") });
    // subtitles: the text itself, to compare a conversion
    if body.starts_with(b"WEBVTT") {
        line["text"] = String::from_utf8_lossy(body).into();
    }
    device.log(line);
}

/// The setup API, and a few files so that a run needs no other server and no network.
fn page(path: &str) -> Option<(&'static str, String)> {
    let path = path.split('?').next().unwrap_or_default();
    Some(match path {
        "/setup/eureka_info" => {
            let info = json!({ "name": NAME, "ssdp_udn": UDN, "device_info": {
                "model_name": "Chromecast", "manufacturer": "Google Inc.", "ssdp_udn": UDN,
                "capabilities": { "display_supported": true, "multizone_supported": true } } });
            ("application/json", info.to_string())
        }
        "/clip.mp4" | "/next.mp4" | "/my%20clip.mp4" | REFUSED | BROKEN => {
            ("video/mp4", "not really a film".into())
        }
        "/photo.png" => ("image/png", "not really a photo".into()),
        "/photo.webp" => ("image/webp", "not really a photo".into()),
        "/sub.vtt" => (
            "text/vtt",
            "WEBVTT\n\n00:01.000 --> 00:02.000\nhello\n".into(),
        ),
        // a playlist with one entry, as yt-dlp's generic extractor reads it
        "/feed.xml" => (
            "application/rss+xml",
            "<?xml version=\"1.0\"?><rss version=\"2.0\"><channel><title>Feed</title><item>\
             <title>Clip</title><link>/clip.mp4</link>\
             <enclosure url=\"http://HOST/clip.mp4\" type=\"video/mp4\"/></item></channel></rss>"
                .into(),
        ),
        // two entries, so that `-y playlist_items=2` shows
        "/two.xml" => (
            "application/rss+xml",
            "<?xml version=\"1.0\"?><rss version=\"2.0\"><channel><title>Two</title><item>\
             <title>Clip</title><link>/clip.mp4</link>\
             <enclosure url=\"http://HOST/clip.mp4\" type=\"video/mp4\"/></item><item>\
             <title>Next</title><link>/next.mp4</link>\
             <enclosure url=\"http://HOST/next.mp4\" type=\"video/mp4\"/></item></channel></rss>"
                .into(),
        ),
        _ => return None,
    })
}

async fn serve_http(mut tcp: TcpStream) -> io::Result<()> {
    let host = tcp.local_addr()?;
    let mut request = Vec::new();
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        let mut buf = [0; 1024];
        let n = tcp.read(&mut buf).await?;
        if n == 0 || request.len() > 16 * 1024 {
            return Ok(());
        }
        request.extend_from_slice(&buf[..n]);
    }
    let request = String::from_utf8_lossy(&request);
    let mut words = request.split(' ');
    let (method, path) = (words.next(), words.next().unwrap_or_default());
    let (status, kind, body) = match page(path) {
        Some((kind, body)) => ("200 OK", kind, body.replace("HOST", &host.to_string())),
        None => ("404 Not Found", "text/plain", "not found".into()),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    tcp.write_all(head.as_bytes()).await?;
    if method != Some("HEAD") {
        tcp.write_all(body.as_bytes()).await?;
    }
    tcp.shutdown().await
}

#[allow(deprecated)] // the ring provider, as in src/castv2.rs
fn acceptor() -> Result<TlsAcceptor, Box<dyn std::error::Error>> {
    let cert = include_bytes!("../tests/support/cast_test_cert.pem");
    let key = include_bytes!("../tests/support/cast_test_key.pem");
    let certs =
        rustls::pki_types::CertificateDer::pem_slice_iter(cert).collect::<Result<Vec<_>, _>>()?;
    let key = rustls::pki_types::PrivateKeyDer::from_pem_slice(key)?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

async fn listen(address: IpAddr, port: u16) -> Result<TcpListener, String> {
    let at = SocketAddr::new(address, port);
    (TcpListener::bind(at).await).map_err(|e| format!("cannot listen on {at}: {e}"))
}

/// Accepts for ever, one task per connection.
async fn accept<F: Future + Send + 'static>(
    listener: TcpListener,
    serve: impl Fn(TcpStream) -> F + Send + 'static,
) where
    F::Output: Send,
{
    loop {
        match listener.accept().await {
            Ok((tcp, _)) => drop(tokio::spawn(serve(tcp))),
            // out of file descriptors, say: never spin
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
}

/// Starts the device on the running tokio runtime; returns its Cast and HTTP addresses.
pub async fn start(c: Config) -> Result<(SocketAddr, SocketAddr), Box<dyn std::error::Error>> {
    if !c.address.is_loopback() {
        return Err(format!("{} is not a loopback address", c.address).into());
    }
    let tv = Tv::new(&c.scenario).ok_or_else(|| format!("unknown scenario `{}`", c.scenario))?;
    let tls = acceptor()?;
    let cast = listen(c.address, c.cast_port).await?;
    let http = listen(c.address, c.http_port).await?;
    let at = (cast.local_addr()?, http.local_addr()?);
    let device = Arc::new(Device {
        tv: Mutex::new(tv),
        log: Mutex::new(c.log.map(std::fs::File::create).transpose()?),
        normalize: c.normalize,
        play_for: c.play_for,
    });
    tokio::spawn(accept(cast, move |tcp| {
        serve_cast(tcp, tls.clone(), Arc::clone(&device))
    }));
    tokio::spawn(accept(http, |tcp| {
        tokio::time::timeout(HTTP_WAIT, serve_http(tcp))
    }));
    Ok(at)
}

fn arguments() -> Result<Config, Box<dyn std::error::Error>> {
    let mut c = Config::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--normalize" {
            c.normalize = true;
            continue;
        }
        let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
        match arg.as_str() {
            "--address" => c.address = value.parse()?,
            "--cast-port" => c.cast_port = value.parse()?,
            "--http-port" => c.http_port = value.parse()?,
            "--scenario" => c.scenario = value,
            "--log" => c.log = Some(value.into()),
            "--play-for" => c.play_for = Some(value.parse()?),
            _ => return Err(format!("unknown option {arg}").into()),
        }
    }
    Ok(c)
}

#[tokio::main]
async fn main() -> ExitCode {
    let started = match arguments() {
        Ok(c) => start(c).await,
        Err(e) => Err(e),
    };
    match started {
        Ok((cast, http)) => {
            println!("ready {cast} {http}");
            // until it is killed
            std::future::pending().await
        }
        Err(e) => {
            eprintln!("Error: {e}.");
            ExitCode::FAILURE
        }
    }
}
