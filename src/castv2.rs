// SPDX-License-Identifier: MIT OR Apache-2.0

//! A minimal Cast v2 sender: TLS on port 8009, the `CastMessage` protobuf encoded by hand,
//! connection and heartbeat, the receiver namespace (launch an app by ID), the media namespace
//! and custom JSON namespaces such as `urn:x-cast:example`. A client only: batt's controller and
//! commands build on it. It prints and logs nothing (a payload can carry a token).

use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, MissedTickBehavior, timeout};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls;

/// The Cast v2 TLS port.
pub const PORT: u16 = 8009;
/// The largest frame accepted or sent (Cast's own limit).
pub const MAX_FRAME: usize = 64 * 1024;
/// How often the client pings the device.
pub const PING_INTERVAL: Duration = Duration::from_secs(5);
/// Unanswered pings before the connection is `Gone`.
const MAX_MISSED: u32 = 3;
/// Outgoing messages queued for the writer, and incoming ones per subscriber.
const QUEUE: usize = 64;
/// Control replies (PONG) queued ahead of everything else.
const CONTROL_QUEUE: usize = 4;
/// How often `launch` re-reads the status while the app is starting.
const LAUNCH_POLL: Duration = Duration::from_millis(500);
/// The longest timeout or ping interval used: `Instant` arithmetic overflows past it.
const MAX_WAIT: Duration = Duration::from_secs(365 * 24 * 3600);

/// The sender's source id on every message batt sends.
pub const SENDER: &str = "sender-0";
/// The device's platform receiver: the destination of receiver-namespace requests.
pub const RECEIVER: &str = "receiver-0";
/// The virtual-connection namespace (`CONNECT`, `CLOSE`).
pub const NS_CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
/// The heartbeat namespace (`PING`, `PONG`).
pub const NS_HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
/// The receiver namespace: status, `LAUNCH`, `STOP`, volume.
pub const NS_RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
/// The media namespace: `LOAD`, `PAUSE`, `PLAY`, `SEEK`, `STOP`, `MEDIA_STATUS`.
pub const NS_MEDIA: &str = "urn:x-cast:com.google.cast.media";

/// Why a Cast call failed. After `Gone` (or a `Protocol` error that closed the connection)
/// every later call on the client fails too: connect again.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CastError {
    /// The TCP connection failed or timed out, or the address is malformed.
    #[error("cannot connect to the Cast device: {0}")]
    Connect(String),
    /// The TLS handshake failed or timed out.
    #[error("TLS with the Cast device failed: {0}")]
    Tls(String),
    /// A bad frame (closes the connection), or an unexpected or error reply such as
    /// `LOAD_FAILED` (does not).
    #[error("Cast protocol error: {0}")]
    Protocol(String),
    /// No reply within the call's deadline (the client's timeout, or the caller's own). The
    /// connection stays usable.
    #[error("the Cast device did not answer in time")]
    Timeout,
    /// The device refused a `LAUNCH` (its reason, e.g. `NOT_FOUND`).
    #[error("the Cast app failed to launch: {0}")]
    Launch(String),
    /// The connection is closed: unanswered pings, the device hung up, or the client dropped.
    #[error("the Cast device is gone")]
    Gone,
}

/// One `CastMessage`. `payload` is `None` for a binary (or absent) payload.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CastMessage {
    /// Who sent it (`sender-0`, `receiver-0` or an app's transport id).
    pub source_id: String,
    /// Who it is for.
    pub destination_id: String,
    /// Its namespace, e.g. `urn:x-cast:com.google.cast.media`.
    pub namespace: String,
    /// The JSON text.
    pub payload: Option<String>,
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_str(out: &mut Vec<u8>, field: u8, s: &str) {
    out.push(field << 3 | 2);
    put_varint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

/// The protobuf body: `protocol_version` (1) = CASTV2_1_0, `source_id` (2), `destination_id`
/// (3), `namespace` (4), `payload_type` (5) = STRING, `payload_utf8` (6).
pub fn encode(m: &CastMessage) -> Vec<u8> {
    let mut b = vec![1 << 3, 0];
    put_str(&mut b, 2, &m.source_id);
    put_str(&mut b, 3, &m.destination_id);
    put_str(&mut b, 4, &m.namespace);
    b.extend([5 << 3, 0]);
    if let Some(p) = &m.payload {
        put_str(&mut b, 6, p);
    }
    b
}

fn protocol(what: &str) -> CastError {
    CastError::Protocol(what.to_owned())
}

fn take<'a>(b: &mut &'a [u8], n: u64) -> Result<&'a [u8], CastError> {
    let n = usize::try_from(n)
        .ok()
        .filter(|n| *n <= b.len())
        .ok_or_else(|| protocol("truncated field"))?;
    let (v, rest) = b.split_at(n);
    *b = rest;
    Ok(v)
}

fn varint(b: &mut &[u8]) -> Result<u64, CastError> {
    let mut v = 0u64;
    for i in 0..10 {
        let (&byte, rest) = b
            .split_first()
            .ok_or_else(|| protocol("truncated varint"))?;
        *b = rest;
        v |= u64::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err(protocol("varint too long"))
}

fn utf8(v: &[u8]) -> Result<String, CastError> {
    String::from_utf8(v.to_vec()).map_err(|_| protocol("invalid UTF-8"))
}

/// Decodes a protobuf body; unknown fields are skipped.
pub fn decode(mut b: &[u8]) -> Result<CastMessage, CastError> {
    let mut m = CastMessage::default();
    let (mut binary, mut text) = (false, None);
    while !b.is_empty() {
        let key = varint(&mut b)?;
        let field = key >> 3;
        match key & 7 {
            0 => {
                let v = varint(&mut b)?;
                if field == 5 {
                    binary = v != 0;
                }
            }
            1 => {
                take(&mut b, 8)?;
            }
            2 => {
                let n = varint(&mut b)?;
                let v = take(&mut b, n)?;
                match field {
                    2 => m.source_id = utf8(v)?,
                    3 => m.destination_id = utf8(v)?,
                    4 => m.namespace = utf8(v)?,
                    6 => text = Some(v),
                    _ => {}
                }
            }
            5 => {
                take(&mut b, 4)?;
            }
            w => return Err(CastError::Protocol(format!("wire type {w}"))),
        }
    }
    if !binary {
        m.payload = text.map(utf8).transpose()?;
    }
    Ok(m)
}

/// Reads one frame: a 4-byte big-endian length, then the body. The end of the stream before
/// the body (inside the length too) is `Gone`; one cut inside the body is `Protocol`.
pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> Result<CastMessage, CastError> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await.map_err(|_| CastError::Gone)?;
    let n = u32::from_be_bytes(len) as usize;
    if n > MAX_FRAME {
        return Err(CastError::Protocol(format!(
            "a frame of {n} bytes is over 64 KiB"
        )));
    }
    let mut body = vec![0; n];
    r.read_exact(&mut body)
        .await
        .map_err(|_| protocol("truncated frame"))?;
    decode(&body)
}

/// Writes one frame: a 4-byte big-endian length, then the body. A body over `MAX_FRAME` is
/// refused; a failed write is `Gone`.
pub async fn write_frame<W: AsyncWrite + Unpin>(
    w: &mut W,
    m: &CastMessage,
) -> Result<(), CastError> {
    let body = encode(m);
    if body.len() > MAX_FRAME {
        return Err(protocol("outgoing frame over 64 KiB"));
    }
    let mut frame = (body.len() as u32).to_be_bytes().to_vec();
    frame.extend(body);
    w.write_all(&frame).await.map_err(|_| CastError::Gone)?;
    w.flush().await.map_err(|_| CastError::Gone)
}

/// A running app (`RECEIVER_STATUS.status.applications[]`).
#[derive(Debug, Clone, PartialEq)]
pub struct AppSession {
    /// The app ID, e.g. `CC1AD845` for the Default Media Receiver.
    pub app_id: String,
    /// The session, for the receiver's `STOP` and the media `LOAD`.
    pub session_id: String,
    /// Where the app's own messages (media, custom namespaces) go.
    pub transport_id: String,
}

/// One WebVTT text track of a `LOAD`.
#[derive(Debug, Clone, PartialEq)]
pub struct TextTrack {
    /// The `trackId`, listed in `LoadRequest::active_track_ids` to show it.
    pub id: u32,
    /// Where the device fetches the WebVTT file.
    pub url: String,
    /// The track's name as the receiver shows it.
    pub name: String,
    /// Its language tag, e.g. `en`.
    pub language: String,
}

/// What `CastClient::load` sends (a buffered stream; `tracks` are WebVTT subtitles). The
/// encoded message must fit `MAX_FRAME`: a larger one is refused with `Protocol` and the
/// connection stays open.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoadRequest {
    /// The media URL the device fetches.
    pub content_id: String,
    /// Its MIME type, e.g. `video/mp4` or `application/x-mpegURL`.
    pub content_type: String,
    /// The title the receiver shows (`metadata.title`).
    pub title: String,
    /// Where playback starts, in seconds (must be finite).
    pub current_time: f64,
    /// Start playing once loaded.
    pub autoplay: bool,
    /// e.g. `fmp4` or `ts`; omitted when `None`.
    pub hls_segment_format: Option<String>,
    /// e.g. `fmp4` or `mpeg2_ts`; omitted when `None`.
    pub hls_video_segment_format: Option<String>,
    /// The text tracks offered (`media.tracks`); none when empty.
    pub tracks: Vec<TextTrack>,
    /// The track ids shown from the start (`activeTrackIds`); omitted when empty.
    pub active_track_ids: Vec<u32>,
}

/// The first entry of a `MEDIA_STATUS`.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaStatus {
    /// The id every later media command carries.
    pub media_session_id: i64,
    /// `IDLE`, `PLAYING`, `PAUSED` or `BUFFERING`.
    pub player_state: String,
    /// The position in seconds (0 when absent).
    pub current_time: f64,
    /// The media's length in seconds, when the device knows it.
    pub duration: Option<f64>,
    /// Why it is `IDLE`: `FINISHED`, `CANCELLED`, `INTERRUPTED` or `ERROR`. An `IDLE`
    /// without one is a session not started yet, not an end.
    pub idle_reason: Option<String>,
    /// `media.tracks` (17.8); entries without a `trackId` or `type` are left out.
    pub tracks: Vec<MediaTrack>,
}

/// One entry of a media status's `media.tracks` (17.8).
#[derive(Debug, Clone, PartialEq)]
pub struct MediaTrack {
    /// Its `trackId`.
    pub track_id: i64,
    /// `TEXT`, `AUDIO` or `VIDEO`.
    pub kind: String,
    /// Its name, when given.
    pub name: Option<String>,
}

/// A JSON message from the device on a subscribed namespace.
#[derive(Debug, Clone, PartialEq)]
pub struct Incoming {
    /// The namespace it came on.
    pub namespace: String,
    /// Who sent it (`receiver-0` or an app's transport id).
    pub source_id: String,
    /// The parsed payload.
    pub json: Value,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

type Subscriber = (Vec<String>, mpsc::Sender<Incoming>);
/// `requestId` → (the request's namespace, its waiter).
type Pending = HashMap<u64, (String, oneshot::Sender<Value>)>;

/// State shared by the client and its reader and writer tasks.
struct Shared {
    pending: Mutex<Pending>,
    subs: Mutex<Vec<Subscriber>>,
    /// Transports a virtual-connection `CONNECT` was sent to.
    transports: Mutex<HashSet<String>>,
    closed: Mutex<Option<CastError>>,
    missed: AtomicU32,
    /// `true` once closed: the reader and writer tasks stop.
    cancel: watch::Sender<bool>,
}

impl Shared {
    fn new() -> Shared {
        Shared {
            pending: Mutex::default(),
            subs: Mutex::default(),
            transports: Mutex::default(),
            closed: Mutex::default(),
            missed: AtomicU32::new(0),
            cancel: watch::Sender::new(false),
        }
    }

    fn closed(&self) -> Option<CastError> {
        lock(&self.closed).clone()
    }

    fn reason(&self) -> CastError {
        self.closed().unwrap_or(CastError::Gone)
    }

    /// Closes once: the tasks stop and drop the socket, waiters and subscribers see the end.
    fn close(&self, e: CastError) {
        {
            let mut c = lock(&self.closed);
            if c.is_some() {
                return;
            }
            *c = Some(e.clone());
        }
        self.cancel.send_replace(true);
        lock(&self.pending).clear();
        lock(&self.subs).clear();
    }

    /// Routes one incoming message: heartbeat, a reply to a waiting request (its `requestId`
    /// on the request's namespace), else the subscribers of its namespace. PONGs go on `ctl`,
    /// which the writer drains first.
    fn dispatch(&self, m: CastMessage, ctl: &mpsc::Sender<CastMessage>) {
        let Some(text) = m.payload else {
            return; // binary payloads are ignored
        };
        let Ok(json) = serde_json::from_str::<Value>(&text) else {
            return; // malformed JSON is dropped
        };
        let kind = json["type"].as_str().unwrap_or_default();
        if m.namespace == NS_HEARTBEAT {
            match kind {
                "PING" => {
                    let pong = CastMessage {
                        source_id: SENDER.to_owned(),
                        destination_id: m.source_id,
                        namespace: NS_HEARTBEAT.to_owned(),
                        payload: Some(json!({ "type": "PONG" }).to_string()),
                    };
                    let _ = ctl.try_send(pong); // a full control queue drops the PONG
                }
                "PONG" => self.missed.store(0, Ordering::SeqCst),
                _ => {}
            }
            return;
        }
        if m.namespace == NS_CONNECTION && kind == "CLOSE" {
            if m.source_id == RECEIVER {
                // the platform's own virtual connection: nothing on this socket works any more
                return self.close(CastError::Gone);
            }
            lock(&self.transports).remove(&m.source_id);
        }
        let id = json["requestId"].as_u64().filter(|id| *id != 0);
        let waiter = id.and_then(|id| {
            let mut pending = lock(&self.pending);
            match pending.get(&id) {
                Some((ns, _)) if *ns == m.namespace => pending.remove(&id),
                _ => None,
            }
        });
        if let Some((_, tx)) = waiter {
            let _ = tx.send(json); // the waiter may have given up
            return;
        }
        let mut subs = lock(&self.subs);
        subs.retain(|(_, tx)| !tx.is_closed());
        for (namespaces, tx) in subs.iter() {
            if namespaces.contains(&m.namespace) {
                let msg = Incoming {
                    namespace: m.namespace.clone(),
                    source_id: m.source_id.clone(),
                    json: json.clone(),
                };
                let _ = tx.try_send(msg); // a full subscriber loses the message
            }
        }
    }
}

/// `host`, `host:port`, `ip`, `[v6]` or `[v6]:port`; the port defaults to 8009. An empty
/// host or port and an IPv6 scope id (`%eth0`) are refused. Public only as a test seam.
#[doc(hidden)]
pub fn split_address(a: &str) -> Result<(String, u16), CastError> {
    let bad = |why: &str| Err(CastError::Connect(format!("{a:?}: {why}")));
    if a.contains('%') {
        return bad("IPv6 scope ids are not supported");
    }
    let bare = a.strip_prefix('[').and_then(|r| r.strip_suffix(']'));
    let (host, port) = if let Ok(s) = a.parse::<SocketAddr>() {
        (s.ip().to_string(), s.port())
    } else if let Ok(ip) = bare.unwrap_or(a).parse::<IpAddr>() {
        (ip.to_string(), PORT)
    } else if a.contains(['[', ']']) {
        return bad("unbalanced or misplaced brackets");
    } else {
        match a.rsplit_once(':') {
            Some((h, p)) => match p.parse() {
                Ok(p) if !h.is_empty() && !h.contains(':') => (h.to_owned(), p),
                _ => return bad("expected host or host:port"),
            },
            None if !a.is_empty() => (a.to_owned(), PORT),
            None => return bad("empty address"),
        }
    };
    if port == 0 {
        return bad("port 0");
    }
    Ok((host, port))
}

/// Accepts any device certificate: this authenticates NOTHING. Cast devices present
/// self-signed or Google-Cast-rooted certificates, never WebPKI ones, so normal verification
/// always fails. TLS here only keeps a passive sniffer out; anyone on the LAN who answers on
/// the address is trusted (the LAN is the trust zone). Callers must only connect to hosts the
/// user named or discovery found, since what they send (a token, say) reaches them. The
/// handshake signature is checked, which proves only that the peer holds its own key.
/// ponytail: no device authentication; verify the chain against Google's Cast root CA (and the
/// `deviceauth` challenge) if the LAN stops being the trust zone.
#[derive(Debug)]
struct AnyCert(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCert {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        let algs = &self.0.signature_verification_algorithms;
        rustls::crypto::verify_tls12_signature(message, cert, dss, algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        let algs = &self.0.signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, cert, dss, algs)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

// ponytail: rustls 0.23.48 deprecates the ring provider (no post-quantum key exchange), and its
// only replacement is aws-lc-rs, a C build; Cast devices offer no post-quantum groups anyway.
// Move to aws-lc-rs when batt's dependency set does.
#[allow(deprecated)]
fn tls_config() -> Result<Arc<rustls::ClientConfig>, CastError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| CastError::Tls(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCert(provider)))
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

/// One TLS connection to one Cast device. Dropping it closes the connection once the writer
/// has sent what is already queued (a `send` that returned `Ok` is not lost). `Ok` means
/// queued, not delivered: if the connection closes meanwhile (the device hangs up, a bad
/// frame), a queued message is dropped.
pub struct CastClient {
    shared: Arc<Shared>,
    out: mpsc::Sender<CastMessage>,
    timeout: Duration,
    next_id: AtomicU64,
    /// One `join` at a time, so no message overtakes a transport's `CONNECT`.
    joining: tokio::sync::Mutex<()>,
}

/// Unmarks a transport whose `CONNECT` was not queued.
struct Unjoin<'a>(&'a Shared, Option<&'a str>);

impl Drop for Unjoin<'_> {
    fn drop(&mut self) {
        if let Some(t) = self.1 {
            lock(&self.0.transports).remove(t);
        }
    }
}

/// `f`, or `Timeout` once `d` has passed.
async fn bounded<T>(
    d: Duration,
    f: impl Future<Output = Result<T, CastError>>,
) -> Result<T, CastError> {
    timeout(d, f).await.unwrap_or(Err(CastError::Timeout))
}

/// Removes a request's waiter however the request ends (reply, timeout, failure, drop).
struct Waiting<'a> {
    shared: &'a Shared,
    id: u64,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        lock(&self.shared.pending).remove(&self.id);
    }
}

impl CastClient {
    /// Connects to `address` (port 8009 unless given). `timeout` bounds the connect, the TLS
    /// handshake, every write and every request.
    pub async fn connect(address: &str, timeout: Duration) -> Result<CastClient, CastError> {
        Self::connect_with(address, timeout, PING_INTERVAL).await
    }

    /// `connect` with another ping interval (a test seam; production uses `PING_INTERVAL`).
    #[doc(hidden)]
    pub async fn connect_with(
        address: &str,
        t: Duration,
        ping_every: Duration,
    ) -> Result<CastClient, CastError> {
        // a zero ping interval panics in `interval_at`; a huge wait overflows `Instant`
        let t = t.min(MAX_WAIT);
        let ping_every = ping_every.clamp(Duration::from_millis(1), MAX_WAIT);
        let (host, port) = split_address(address)?;
        let tcp = timeout(t, TcpStream::connect((host.as_str(), port)))
            .await
            .map_err(|_| CastError::Connect(format!("{address}: timed out")))?
            .map_err(|e| CastError::Connect(format!("{address}: {e}")))?;
        let name = rustls::pki_types::ServerName::try_from(host)
            .map_err(|e| CastError::Tls(e.to_string()))?;
        let tls = timeout(t, TlsConnector::from(tls_config()?).connect(name, tcp))
            .await
            .map_err(|_| CastError::Tls("handshake timed out".to_owned()))?
            .map_err(|e| CastError::Tls(e.to_string()))?;
        let (rd, wr) = tokio::io::split(tls);
        let (out, rx) = mpsc::channel(QUEUE);
        let (ctl, ctl_rx) = mpsc::channel(CONTROL_QUEUE);
        let shared = Arc::new(Shared::new());
        tokio::spawn(read_loop(Arc::clone(&shared), rd, ctl));
        let queues = (ctl_rx, rx);
        tokio::spawn(write_loop(Arc::clone(&shared), wr, queues, ping_every, t));
        let client = CastClient {
            shared,
            out,
            timeout: t,
            next_id: AtomicU64::new(1),
            joining: tokio::sync::Mutex::new(()),
        };
        client
            .post(RECEIVER, NS_CONNECTION, &json!({ "type": "CONNECT" }))
            .await?;
        Ok(client)
    }

    async fn post(&self, dest: &str, ns: &str, body: &Value) -> Result<(), CastError> {
        if let Some(e) = self.shared.closed() {
            return Err(e);
        }
        let msg = CastMessage {
            source_id: SENDER.to_owned(),
            destination_id: dest.to_owned(),
            namespace: ns.to_owned(),
            payload: Some(body.to_string()),
        };
        // refused here, so only this call fails; the writer would close the connection
        if encode(&msg).len() > MAX_FRAME {
            return Err(protocol("an outgoing message over 64 KiB"));
        }
        self.out.send(msg).await.map_err(|_| self.shared.reason())
    }

    /// Requests waiting for a reply (a test hook for the waiter cleanup).
    #[doc(hidden)]
    pub fn pending_requests(&self) -> usize {
        lock(&self.shared.pending).len()
    }

    async fn request(&self, dest: &str, ns: &str, body: Value) -> Result<Value, CastError> {
        self.request_within(dest, ns, body, self.timeout).await
    }

    /// `exchange` with everything (queueing included) bounded by `within`.
    async fn request_within(
        &self,
        dest: &str,
        ns: &str,
        body: Value,
        within: Duration,
    ) -> Result<Value, CastError> {
        bounded(within, self.exchange(dest, ns, body)).await
    }

    /// Sends `body` with the next `requestId` and waits for the reply carrying it on `ns`.
    async fn exchange(&self, dest: &str, ns: &str, mut body: Value) -> Result<Value, CastError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        if let Value::Object(o) = &mut body {
            o.insert("requestId".to_owned(), id.into());
        }
        let (tx, rx) = oneshot::channel();
        lock(&self.shared.pending).insert(id, (ns.to_owned(), tx));
        let _waiting = Waiting {
            shared: &self.shared,
            id,
        };
        self.post(dest, ns, &body).await?;
        rx.await.map_err(|_| self.shared.reason())
    }

    /// Opens the virtual connection to an app's transport once. The transport is marked
    /// before its `CONNECT` is queued (so a `CLOSE` read meanwhile unmarks it) and unmarked
    /// again if the call fails or is dropped first.
    async fn join(&self, transport: &str) -> Result<(), CastError> {
        let _one_at_a_time = self.joining.lock().await;
        if !lock(&self.shared.transports).insert(transport.to_owned()) {
            return Ok(());
        }
        let mut unmark = Unjoin(&self.shared, Some(transport));
        let connect = json!({ "type": "CONNECT" });
        self.post(transport, NS_CONNECTION, &connect).await?;
        unmark.1 = None;
        Ok(())
    }

    /// The running apps (`GET_STATUS`).
    pub async fn status(&self) -> Result<Vec<AppSession>, CastError> {
        let v = self
            .request(RECEIVER, NS_RECEIVER, json!({ "type": "GET_STATUS" }))
            .await?;
        expect(&v, "RECEIVER_STATUS")?;
        Ok(apps(&v))
    }

    /// The running session of `app_id`, if any (`GET_STATUS`, no `LAUNCH`).
    pub async fn running(&self, app_id: &str) -> Result<Option<AppSession>, CastError> {
        Ok(self
            .status()
            .await?
            .into_iter()
            .find(|a| a.app_id == app_id))
    }

    /// Returns `app_id`'s session: the running one without a `LAUNCH`, else launches it and
    /// waits until a `RECEIVER_STATUS` lists it. One deadline (the client's timeout) bounds the
    /// first status, the `LAUNCH` and every poll. Callers serialize `launch` of one app: two
    /// overlapping calls would both send `LAUNCH`. A `Timeout` does not mean nothing happened:
    /// the `LAUNCH` may have gone out and the app may still start.
    pub async fn launch(&self, app_id: &str) -> Result<AppSession, CastError> {
        let deadline = Instant::now() + self.timeout;
        let left = || deadline.saturating_duration_since(Instant::now());
        let get = json!({ "type": "GET_STATUS" });
        let v = self
            .request_within(RECEIVER, NS_RECEIVER, get, left())
            .await?;
        expect(&v, "RECEIVER_STATUS")?;
        if let Some(running) = apps(&v).into_iter().find(|a| a.app_id == app_id) {
            return Ok(running);
        }
        if left().is_zero() {
            return Err(CastError::Timeout); // no LAUNCH the caller would never hear about
        }
        let launch = json!({ "type": "LAUNCH", "appId": app_id });
        let v = self
            .request_within(RECEIVER, NS_RECEIVER, launch, left())
            .await?;
        if v["type"] != "RECEIVER_STATUS" {
            let reason = v["reason"].as_str().or(v["type"].as_str());
            return Err(CastError::Launch(reason.unwrap_or("unknown").to_owned()));
        }
        let mut found = apps(&v).into_iter().find(|a| a.app_id == app_id);
        // ponytail: polls GET_STATUS while the app starts; watch the device's unsolicited
        // RECEIVER_STATUS instead if a real device needs it.
        while found.is_none() {
            tokio::time::sleep(LAUNCH_POLL.min(left())).await;
            let left = left();
            if left.is_zero() {
                return Err(CastError::Timeout);
            }
            let get = json!({ "type": "GET_STATUS" });
            let v = self
                .request_within(RECEIVER, NS_RECEIVER, get, left)
                .await?;
            expect(&v, "RECEIVER_STATUS")?;
            found = apps(&v).into_iter().find(|a| a.app_id == app_id);
        }
        found.ok_or(CastError::Timeout)
    }

    /// Stops the app session `session_id`.
    pub async fn stop(&self, session_id: &str) -> Result<(), CastError> {
        let stop = json!({ "type": "STOP", "sessionId": session_id });
        let v = self.request(RECEIVER, NS_RECEIVER, stop).await?;
        expect(&v, "RECEIVER_STATUS")
    }

    async fn media(&self, app: &AppSession, body: Value) -> Result<Option<MediaStatus>, CastError> {
        let t = &app.transport_id;
        let v = bounded(self.timeout, async {
            self.join(t).await?;
            self.exchange(t, NS_MEDIA, body).await
        })
        .await?;
        expect(&v, "MEDIA_STATUS")?;
        Ok(media_status(&v))
    }

    /// Loads `req` into the app; `None` when the reply lists no media session. A `Timeout`
    /// does not mean the `LOAD` was not sent: retrying it may load twice.
    pub async fn load(
        &self,
        app: &AppSession,
        req: &LoadRequest,
    ) -> Result<Option<MediaStatus>, CastError> {
        finite(req.current_time)?;
        let tracks: Vec<Value> = req
            .tracks
            .iter()
            .map(|t| {
                json!({
                    "trackId": t.id, "type": "TEXT", "subtype": "SUBTITLES",
                    "trackContentId": t.url, "trackContentType": "text/vtt",
                    "name": t.name, "language": t.language,
                })
            })
            .collect();
        let mut media = json!({
            "contentId": req.content_id,
            "contentType": req.content_type,
            "streamType": "BUFFERED",
            "metadata": { "metadataType": 0, "title": req.title },
        });
        if let Value::Object(m) = &mut media {
            if !tracks.is_empty() {
                m.insert("tracks".to_owned(), tracks.into());
            }
            if let Some(f) = &req.hls_segment_format {
                m.insert("hlsSegmentFormat".to_owned(), f.as_str().into());
            }
            if let Some(f) = &req.hls_video_segment_format {
                m.insert("hlsVideoSegmentFormat".to_owned(), f.as_str().into());
            }
        }
        let mut body = json!({
            "type": "LOAD",
            "sessionId": app.session_id,
            "media": media,
            "currentTime": req.current_time,
            "autoplay": req.autoplay,
        });
        if let Value::Object(b) = &mut body {
            if !req.active_track_ids.is_empty() {
                b.insert(
                    "activeTrackIds".to_owned(),
                    req.active_track_ids.clone().into(),
                );
            }
        }
        self.media(app, body).await
    }

    /// The app's media status (the media `GET_STATUS`); `None` when nothing is loaded.
    pub async fn media_status(&self, app: &AppSession) -> Result<Option<MediaStatus>, CastError> {
        self.media(app, json!({ "type": "GET_STATUS" })).await
    }

    /// Pauses media session `media_session_id` (`PAUSE`).
    pub async fn pause(
        &self,
        app: &AppSession,
        media_session_id: i64,
    ) -> Result<Option<MediaStatus>, CastError> {
        let body = json!({ "type": "PAUSE", "mediaSessionId": media_session_id });
        self.media(app, body).await
    }

    /// Resumes media session `media_session_id` (`PLAY`).
    pub async fn play(
        &self,
        app: &AppSession,
        media_session_id: i64,
    ) -> Result<Option<MediaStatus>, CastError> {
        let body = json!({ "type": "PLAY", "mediaSessionId": media_session_id });
        self.media(app, body).await
    }

    /// Seeks media session `media_session_id` to `seconds` (`SEEK`; must be finite).
    pub async fn seek(
        &self,
        app: &AppSession,
        media_session_id: i64,
        seconds: f64,
    ) -> Result<Option<MediaStatus>, CastError> {
        finite(seconds)?;
        let body =
            json!({ "type": "SEEK", "mediaSessionId": media_session_id, "currentTime": seconds });
        self.media(app, body).await
    }

    /// The media namespace's `STOP` (the receiver's is `stop`).
    pub async fn stop_media(
        &self,
        app: &AppSession,
        media_session_id: i64,
    ) -> Result<Option<MediaStatus>, CastError> {
        let body = json!({ "type": "STOP", "mediaSessionId": media_session_id });
        self.media(app, body).await
    }

    /// Shows the text tracks `active_track_ids` (`[]` hides them all) (`EDIT_TRACKS_INFO`, 17.8).
    pub async fn edit_tracks_info(
        &self,
        app: &AppSession,
        media_session_id: i64,
        active_track_ids: &[i64],
    ) -> Result<Option<MediaStatus>, CastError> {
        let body = json!({ "type": "EDIT_TRACKS_INFO", "mediaSessionId": media_session_id,
            "activeTrackIds": active_track_ids });
        self.media(app, body).await
    }

    /// Sends `json` on a custom namespace (e.g. `urn:x-cast:example`) to the app.
    pub async fn send(
        &self,
        app: &AppSession,
        namespace: &str,
        json: &Value,
    ) -> Result<(), CastError> {
        bounded(self.timeout, async {
            self.join(&app.transport_id).await?;
            self.post(&app.transport_id, namespace, json).await
        })
        .await
    }

    /// Incoming JSON messages on `namespaces` that answer no waiting request (a reply that
    /// comes after its request timed out or was dropped arrives here too). The stream ends when
    /// the connection closes; a subscriber that falls `QUEUE` messages behind loses messages.
    /// It does not connect to an app's transport: a device pushes an app's messages only after
    /// a call on that app (`load`, `media_status`, `send`) has connected to it, and stops
    /// when the app closes that connection, until another call reconnects.
    pub fn subscribe(&self, namespaces: &[&str]) -> mpsc::Receiver<Incoming> {
        let (tx, rx) = mpsc::channel(QUEUE);
        // under the subs lock: a `close` either sees this subscriber or happened before it
        let mut subs = lock(&self.shared.subs);
        if self.shared.closed().is_none() {
            let ns = namespaces.iter().map(|n| (*n).to_owned()).collect();
            subs.push((ns, tx));
        }
        rx
    }
}

/// JSON would send a NaN or infinite time as `null`.
fn finite(seconds: f64) -> Result<(), CastError> {
    if seconds.is_finite() {
        return Ok(());
    }
    Err(CastError::Protocol(format!("time {seconds} is not finite")))
}

/// A reply of another type is `Protocol` (e.g. `LOAD_FAILED`, `INVALID_REQUEST`).
fn expect(v: &Value, kind: &str) -> Result<(), CastError> {
    if v["type"] == kind {
        return Ok(());
    }
    let reason = v["reason"].as_str().unwrap_or_default();
    Err(CastError::Protocol(format!(
        "{} reply: {reason}",
        v["type"].as_str().unwrap_or("untyped")
    )))
}

fn apps(v: &Value) -> Vec<AppSession> {
    let list = v["status"]["applications"].as_array();
    list.into_iter()
        .flatten()
        .filter_map(|a| {
            Some(AppSession {
                app_id: a["appId"].as_str()?.to_owned(),
                session_id: a["sessionId"].as_str()?.to_owned(),
                transport_id: a["transportId"].as_str()?.to_owned(),
            })
        })
        .collect()
}

fn media_status(v: &Value) -> Option<MediaStatus> {
    let s = v["status"].as_array()?.first()?;
    Some(MediaStatus {
        media_session_id: s["mediaSessionId"].as_i64()?,
        player_state: s["playerState"].as_str()?.to_owned(),
        current_time: s["currentTime"].as_f64().unwrap_or_default(),
        duration: s["media"]["duration"].as_f64(),
        idle_reason: s["idleReason"].as_str().map(str::to_owned),
        tracks: (s["media"]["tracks"].as_array().into_iter().flatten())
            .filter_map(|t| {
                Some(MediaTrack {
                    track_id: t["trackId"].as_i64()?,
                    kind: t["type"].as_str()?.to_owned(),
                    name: t["name"].as_str().map(str::to_owned),
                })
            })
            .collect(),
    })
}

/// A running app as `RECEIVER_STATUS` describes it (17.5).
#[derive(Debug, Clone, PartialEq)]
pub struct AppInfo {
    /// Its session and transport.
    pub session: AppSession,
    /// The name it shows, e.g. `Default Media Receiver`.
    pub display_name: Option<String>,
    /// What it says it is doing.
    pub status_text: Option<String>,
    /// Its icon.
    pub icon_url: Option<String>,
    /// The namespaces the app speaks, e.g. `urn:x-cast:com.google.cast.media`.
    pub namespaces: Vec<String>,
}

/// A whole `RECEIVER_STATUS` (17.5): the running apps, first one first, and the volume.
#[derive(Debug, Clone, PartialEq)]
pub struct ReceiverStatus {
    /// The running apps, the first one first.
    pub apps: Vec<AppInfo>,
    /// The volume, 0 to 1 (1.0 when the device leaves it out).
    pub volume_level: f64,
    /// Whether it is muted.
    pub volume_muted: bool,
    /// Whether the TV's input is the Cast device, when it says.
    pub is_active_input: Option<bool>,
    /// Whether the TV is on standby, when it says.
    pub is_stand_by: Option<bool>,
}

impl CastClient {
    /// The receiver's status: apps and volume (`GET_STATUS`).
    pub async fn receiver_status(&self) -> Result<ReceiverStatus, CastError> {
        self.receiver(json!({ "type": "GET_STATUS" })).await
    }

    /// Sets the receiver volume, `level` clamped to 0..=1 (`SET_VOLUME`).
    pub async fn set_volume(&self, level: f64) -> Result<ReceiverStatus, CastError> {
        finite(level)?;
        let level = level.clamp(0.0, 1.0);
        self.receiver(json!({ "type": "SET_VOLUME", "volume": { "level": level } }))
            .await
    }

    /// Mutes or unmutes the receiver (`SET_VOLUME`).
    pub async fn set_muted(&self, muted: bool) -> Result<ReceiverStatus, CastError> {
        self.receiver(json!({ "type": "SET_VOLUME", "volume": { "muted": muted } }))
            .await
    }

    /// The first entry of the app's `MEDIA_STATUS` with every field as sent; `None` when it lists
    /// no media session.
    pub async fn media_status_json(&self, app: &AppSession) -> Result<Option<Value>, CastError> {
        self.media_json(app, json!({ "type": "GET_STATUS" })).await
    }

    /// Sends `body` on the app's media namespace and returns the reply's first `MEDIA_STATUS`
    /// entry as sent, for media requests the typed calls do not cover (17.5's `SEEK` with
    /// `resumeState`).
    pub async fn media_json(
        &self,
        app: &AppSession,
        body: Value,
    ) -> Result<Option<Value>, CastError> {
        let t = &app.transport_id;
        let v = bounded(self.timeout, async {
            self.join(t).await?;
            self.exchange(t, NS_MEDIA, body).await
        })
        .await?;
        expect(&v, "MEDIA_STATUS")?;
        Ok(v["status"].as_array().and_then(|s| s.first()).cloned())
    }

    async fn receiver(&self, body: Value) -> Result<ReceiverStatus, CastError> {
        let v = self.request(RECEIVER, NS_RECEIVER, body).await?;
        expect(&v, "RECEIVER_STATUS")?;
        Ok(receiver_status(&v))
    }
}

fn receiver_status(v: &Value) -> ReceiverStatus {
    let s = &v["status"];
    let text = |a: &Value, k: &str| a[k].as_str().map(str::to_owned);
    let apps = s["applications"].as_array().into_iter().flatten();
    ReceiverStatus {
        apps: apps
            .filter_map(|a| {
                Some(AppInfo {
                    session: AppSession {
                        app_id: a["appId"].as_str()?.to_owned(),
                        session_id: a["sessionId"].as_str()?.to_owned(),
                        transport_id: a["transportId"].as_str()?.to_owned(),
                    },
                    display_name: text(a, "displayName"),
                    status_text: text(a, "statusText"),
                    icon_url: text(a, "iconUrl"),
                    namespaces: (a["namespaces"].as_array().into_iter().flatten())
                        .filter_map(|n| n["name"].as_str().map(str::to_owned))
                        .collect(),
                })
            })
            .collect(),
        // a status without a level reads as 1.0, as pychromecast does
        volume_level: s["volume"]["level"].as_f64().unwrap_or(1.0),
        volume_muted: s["volume"]["muted"].as_bool().unwrap_or_default(),
        is_active_input: s["isActiveInput"].as_bool(),
        is_stand_by: s["isStandBy"].as_bool(),
    }
}

/// Reads frames until the connection ends. No read timeout of its own: the heartbeat closes a
/// device that goes silent (3 unanswered pings), mid-frame or not.
async fn read_loop(
    shared: Arc<Shared>,
    mut rd: ReadHalf<TlsStream<TcpStream>>,
    ctl: mpsc::Sender<CastMessage>,
) {
    let mut cancel = shared.cancel.subscribe();
    loop {
        let r = tokio::select! {
            _ = cancel.wait_for(|c| *c) => return,
            r = read_frame(&mut rd) => r,
        };
        match r {
            Ok(m) => shared.dispatch(m, &ctl),
            Err(e) => return shared.close(e),
        }
    }
}

/// Writes control replies first, then pings every `every`, then queued messages; closes with
/// `Gone` after `MAX_MISSED` unanswered pings or a write that takes longer than `t`.
async fn write_loop(
    shared: Arc<Shared>,
    mut wr: WriteHalf<TlsStream<TcpStream>>,
    (mut ctl, mut rx): (mpsc::Receiver<CastMessage>, mpsc::Receiver<CastMessage>),
    every: Duration,
    t: Duration,
) {
    let mut tick = tokio::time::interval_at(Instant::now() + every, every);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut cancel = shared.cancel.subscribe();
    loop {
        let msg = tokio::select! {
            biased;
            _ = cancel.wait_for(|c| *c) => return,
            Some(m) = ctl.recv() => m,
            _ = tick.tick() => {
                if shared.missed.fetch_add(1, Ordering::SeqCst) >= MAX_MISSED {
                    return shared.close(CastError::Gone);
                }
                CastMessage {
                    source_id: SENDER.to_owned(),
                    destination_id: RECEIVER.to_owned(),
                    namespace: NS_HEARTBEAT.to_owned(),
                    payload: Some(json!({ "type": "PING" }).to_string()),
                }
            }
            // the client was dropped and everything it queued is written
            m = rx.recv() => match m {
                Some(m) => m,
                None => return shared.close(CastError::Gone),
            },
        };
        match timeout(t, write_frame(&mut wr, &msg)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return shared.close(e),
            Err(_) => return shared.close(CastError::Gone),
        }
    }
}

/// The most item ids [`CastClient::queue_item_ids`] returns (17.10).
pub const MAX_QUEUE_IDS: usize = 10_000;

/// The media queue (17.10). A device `INVALID_REQUEST` or `ERROR` reply is
/// `CastError::Protocol("<TYPE> reply: <reason>")`.
impl CastClient {
    /// Inserts `items` (Cast `QueueItem` objects: `media`, `autoplay`, `customData`, ...) into
    /// media session `media_session_id`'s queue before item `insert_before`, at the end when
    /// `None` (`QUEUE_INSERT`).
    pub async fn queue_insert(
        &self,
        app: &AppSession,
        media_session_id: i64,
        items: &[Value],
        insert_before: Option<i64>,
    ) -> Result<Option<MediaStatus>, CastError> {
        let mut body =
            json!({ "type": "QUEUE_INSERT", "mediaSessionId": media_session_id, "items": items });
        if let (Value::Object(b), Some(id)) = (&mut body, insert_before) {
            b.insert("insertBefore".to_owned(), id.into());
        }
        self.media(app, body).await
    }

    /// Removes the items `item_ids` from media session `media_session_id`'s queue
    /// (`QUEUE_REMOVE`).
    pub async fn queue_remove(
        &self,
        app: &AppSession,
        media_session_id: i64,
        item_ids: &[i64],
    ) -> Result<Option<MediaStatus>, CastError> {
        let body = json!({ "type": "QUEUE_REMOVE", "mediaSessionId": media_session_id,
            "itemIds": item_ids });
        self.media(app, body).await
    }

    /// The queue's item ids in order (`QUEUE_GET_ITEM_IDS`, answered by `QUEUE_ITEM_IDS`): empty
    /// when the reply has none, the first [`MAX_QUEUE_IDS`] of a longer list.
    pub async fn queue_item_ids(
        &self,
        app: &AppSession,
        media_session_id: i64,
    ) -> Result<Vec<i64>, CastError> {
        let body = json!({ "type": "QUEUE_GET_ITEM_IDS", "mediaSessionId": media_session_id });
        let v = self.media_reply(app, body, "QUEUE_ITEM_IDS").await?;
        let ids = v["itemIds"].as_array().into_iter().flatten();
        Ok(ids.filter_map(Value::as_i64).take(MAX_QUEUE_IDS).collect())
    }

    /// The queue items `item_ids` as sent (`QUEUE_GET_ITEMS`, answered by `QUEUE_ITEMS`); each
    /// has its `itemId`, `media` and any `customData`.
    pub async fn queue_items(
        &self,
        app: &AppSession,
        media_session_id: i64,
        item_ids: &[i64],
    ) -> Result<Vec<Value>, CastError> {
        let body = json!({ "type": "QUEUE_GET_ITEMS", "mediaSessionId": media_session_id,
            "itemIds": item_ids });
        let v = self.media_reply(app, body, "QUEUE_ITEMS").await?;
        Ok(v["items"].as_array().cloned().unwrap_or_default())
    }

    /// Sends `body` on the app's media namespace; the reply, which must be of type `kind`.
    async fn media_reply(
        &self,
        app: &AppSession,
        body: Value,
        kind: &str,
    ) -> Result<Value, CastError> {
        let t = &app.transport_id;
        let v = bounded(self.timeout, async {
            self.join(t).await?;
            self.exchange(t, NS_MEDIA, body).await
        })
        .await?;
        expect(&v, kind)?;
        Ok(v)
    }
}
