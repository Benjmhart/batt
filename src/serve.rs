// SPDX-License-Identifier: MIT OR Apache-2.0

//! The local file HTTP server (17.7): serves exactly the routes it is given (catt's
//! `http_server.py`), on the local address that faces the device, with byte ranges. A route is
//! a file read from its path at each request, or bytes in memory (17.8's subtitles). Every
//! other path is 404 and every method but `GET`/`HEAD` 405; nothing is ever listed.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};

/// Bytes read and written at a time (catt's `copy_byte_range`).
const CHUNK: usize = 16 * 1024;
/// The largest request head read; a longer one gets no answer.
const MAX_HEAD: usize = 16 * 1024;
/// How long a client has to send its request head.
const HEAD_TIMEOUT: Duration = Duration::from_secs(30);
/// catt's port range (`random.randrange(45000, 47000)`), so one firewall rule covers both.
const PORTS: std::ops::Range<u16> = 45000..47000;

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("Local IP-address could not be determined")]
    NoLocalAddress,
    #[error("cannot start the local file server: {0}")]
    Bind(std::io::Error),
}

#[derive(Debug, Clone)]
pub enum Body {
    /// Opened at each request; the file is the one at this path, nothing beside it.
    File(PathBuf),
    Bytes(Vec<u8>),
}

#[derive(Debug, Clone)]
pub struct Route {
    /// The exact request path, e.g. from `random_path`.
    pub path: String,
    pub body: Body,
    pub content_type: String,
}

pub struct Server {
    addr: SocketAddr,
    task: JoinHandle<()>,
}

impl Server {
    /// Binds `ip` on a free port (a random one in catt's 45000-46999, else any) and serves
    /// `routes`. `single_request`: one connection (one request) is served and the listener
    /// closes as it is accepted (catt's `single_req`, for images). Must be called inside a tokio
    /// runtime; dropping the server stops it and every connection it is serving.
    pub async fn start(
        ip: IpAddr,
        routes: Vec<Route>,
        single_request: bool,
    ) -> Result<Server, ServeError> {
        let mut listener = None;
        for _ in 0..8 {
            let port = PORTS.start + (random() % u64::from(PORTS.end - PORTS.start)) as u16;
            if let Ok(l) = TcpListener::bind((ip, port)).await {
                listener = Some(l);
                break;
            }
        }
        let listener = match listener {
            Some(l) => l,
            None => TcpListener::bind((ip, 0)).await.map_err(ServeError::Bind)?,
        };
        let addr = listener.local_addr().map_err(ServeError::Bind)?;
        let routes = Arc::new(routes);
        let started = SystemTime::now();
        let task = tokio::spawn(async move {
            if single_request {
                if let Ok((tcp, _)) = listener.accept().await {
                    drop(listener);
                    handle(tcp, &routes, started).await;
                }
                return;
            }
            // owned by this task: aborting it (`Drop`) aborts every connection too
            let mut conns = JoinSet::new();
            loop {
                while conns.try_join_next().is_some() {}
                match listener.accept().await {
                    Ok((tcp, _)) => {
                        let routes = Arc::clone(&routes);
                        conns.spawn(async move { handle(tcp, &routes, started).await });
                    }
                    // e.g. out of file descriptors: wait instead of spinning
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        });
        Ok(Server { addr, task })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// `http://<addr><path>` (an IPv6 address in brackets).
    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    /// Waits until the server stops by itself (after its one request, when `single_request`).
    pub async fn finished(&mut self) {
        // a JoinHandle polled again after it completed panics
        if !self.task.is_finished() {
            let _ = (&mut self.task).await;
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A new path for each cast, `/<16 hex digits>`, so a later cast never serves an earlier file.
/// ponytail: std's per-process random hash keys mixed with the clock, a counter and the pid; a
/// real CSPRNG (a new crate) if paths must resist more than guessing on a LAN.
pub fn random_path() -> String {
    format!("/{:016x}", random())
}

fn random() -> u64 {
    use std::hash::{BuildHasher, RandomState};
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    RandomState::new().hash_one((nanos, n, std::process::id()))
}

/// catt's content type table (`catt/util.py:60-82`), by the name's extension, any case; `None`
/// for an extension not in it. One deliberate difference: `.webp` is `image/webp`, where catt
/// has the typo `image/web`.
pub fn known_mime(name: &str) -> Option<&'static str> {
    let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "mp3" => "audio/mp3",
        "mpa" => "audio/mpeg",
        "mp4" => "video/mp4",
        "oga" | "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "bmp" => "image/bmp",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "png" => "image/png",
        "webp" => "image/webp",
        "srt" => "application/x-subrip",
        "ttml" => "application/ttml+xml",
        "vtt" => "text/vtt",
        _ => return None,
    })
}

/// `known_mime`, else `video/mp4` (catt's `guess_mime`).
pub fn guess_mime(name: &str) -> &'static str {
    known_mime(name).unwrap_or("video/mp4")
}

/// The local address facing `device`: an interface on the device's subnet (catt's
/// `get_local_ip`), else the source address the OS picks for it (a UDP `connect`, no packet
/// sent).
pub fn local_ip(device: IpAddr) -> Result<IpAddr, ServeError> {
    let on_subnet = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .map(|i| i.addr)
        .find(|a| same_network(a, device));
    if let Some(a) = on_subnet {
        return Ok(a.ip());
    }
    let any: IpAddr = match device {
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let routed = UdpSocket::bind((any, 0))
        .and_then(|s| s.connect((device, 9)).and_then(|()| s.local_addr()))
        .map(|a| a.ip());
    match routed {
        Ok(ip) if !ip.is_unspecified() => Ok(ip),
        _ => Err(ServeError::NoLocalAddress),
    }
}

/// Whether `device` is on the interface address's network.
#[doc(hidden)]
pub fn same_network(a: &if_addrs::IfAddr, device: IpAddr) -> bool {
    match (a, device) {
        (if_addrs::IfAddr::V4(a), IpAddr::V4(d)) => {
            let m = u32::from(a.netmask);
            u32::from(a.ip) & m == u32::from(d) & m
        }
        (if_addrs::IfAddr::V6(a), IpAddr::V6(d)) => {
            let m = u128::from(a.netmask);
            u128::from(a.ip) & m == u128::from(d) & m
        }
        _ => false,
    }
}

/// One request on one connection, then the connection closes (`Connection: close`). Write
/// errors mean the client went away (a Cast device does that when it seeks): ignored.
async fn handle(mut tcp: TcpStream, routes: &[Route], started: SystemTime) {
    let head = tokio::time::timeout(HEAD_TIMEOUT, read_head(&mut tcp)).await;
    if let Ok(Some(head)) = head {
        let _ = respond(&mut tcp, &head, routes, started).await;
    }
    let _ = tcp.shutdown().await;
}

/// The request head as text, up to its blank line; `None` when the client stops early or the
/// head is too long.
async fn read_head(tcp: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = tcp.read(&mut chunk).await.ok()?;
        if n == 0 || buf.len() + n > MAX_HEAD {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// catt's byte range form, `bytes=FIRST-[LAST]` (`catt/http_server.py:13,37-52`); `None` for
/// any other form or a `LAST` before `FIRST`.
fn parse_range(v: &str) -> Option<(u64, Option<u64>)> {
    let digits = |s: &str| match !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
        true => s.parse::<u64>().ok(),
        false => None,
    };
    let (first, last) = v.trim().strip_prefix("bytes=")?.split_once('-')?;
    let first = digits(first)?;
    let last = match last {
        "" => None,
        l => Some(digits(l)?),
    };
    match last {
        Some(l) if l < first => None,
        _ => Some((first, last)),
    }
}

async fn status_only(tcp: &mut TcpStream, status: &str, extra: &str) -> std::io::Result<()> {
    let r = format!("HTTP/1.1 {status}\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n");
    tcp.write_all(r.as_bytes()).await
}

async fn respond(
    tcp: &mut TcpStream,
    head: &str,
    routes: &[Route],
    started: SystemTime,
) -> std::io::Result<()> {
    let mut lines = head.split("\r\n");
    let mut request = lines.next().unwrap_or_default().split(' ');
    let (method, target) = (request.next().unwrap_or_default(), request.next());
    let range = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("range"))
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty());
    if method != "GET" && method != "HEAD" {
        return status_only(tcp, "405 Method Not Allowed", "Allow: GET, HEAD\r\n").await;
    }
    let Some(route) = routes.iter().find(|r| Some(r.path.as_str()) == target) else {
        return status_only(tcp, "404 Not Found", "").await;
    };
    let mut file = None;
    let (len, modified) = match &route.body {
        Body::Bytes(b) => (b.len() as u64, started),
        Body::File(path) => {
            let opened = async {
                let f = tokio::fs::File::open(path).await?;
                let meta = f.metadata().await?;
                Ok::<_, std::io::Error>((f, meta))
            };
            match opened.await {
                Ok((f, meta)) if meta.is_file() => {
                    file = Some(f);
                    (meta.len(), meta.modified().unwrap_or(started))
                }
                _ => return status_only(tcp, "404 Not Found", "").await,
            }
        }
    };
    let (status, first, end) = match range.map(parse_range) {
        None => ("200 OK", 0, len),
        Some(None) => return status_only(tcp, "400 Bad Request", "").await,
        Some(Some((first, _))) if first >= len => {
            let unsatisfied = format!("Content-Range: bytes */{len}\r\n");
            return status_only(tcp, "416 Range Not Satisfiable", &unsatisfied).await;
        }
        // a LAST past the end is clamped to the end
        Some(Some((first, last))) => {
            let end = last.map_or(len, |l| l.saturating_add(1).min(len));
            ("206 Partial Content", first, end)
        }
    };
    let mut h = format!("HTTP/1.1 {status}\r\n");
    if status.starts_with("206") {
        h += &format!("Content-Range: bytes {first}-{}/{len}\r\n", end - 1);
    }
    h += &format!(
        "Accept-Ranges: bytes\r\nContent-Type: {}\r\nContent-Length: {}\r\n\
         Access-Control-Allow-Origin: *\r\nLast-Modified: {}\r\nConnection: close\r\n\r\n",
        route.content_type,
        end - first,
        http_date(modified),
    );
    tcp.write_all(h.as_bytes()).await?;
    if method == "HEAD" {
        return Ok(());
    }
    match (&route.body, file) {
        (Body::Bytes(b), _) => {
            let part = b.get(first as usize..end as usize).unwrap_or_default();
            tcp.write_all(part).await
        }
        (Body::File(_), Some(mut f)) => {
            f.seek(std::io::SeekFrom::Start(first)).await?;
            let mut left = end - first;
            let mut buf = vec![0u8; CHUNK];
            while left > 0 {
                let want = usize::try_from(left).map_or(CHUNK, |l| l.min(CHUNK));
                let n = f.read(&mut buf[..want]).await?;
                if n == 0 {
                    break; // the file shrank: the client sees a short body
                }
                tcp.write_all(&buf[..n]).await?;
                left -= n as u64;
            }
            Ok(())
        }
        (Body::File(_), None) => Ok(()),
    }
}

/// An HTTP date, `Sun, 06 Nov 1994 08:49:37 GMT` (catt sends local time labelled GMT).
#[doc(hidden)]
pub fn http_date(t: SystemTime) -> String {
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let secs = t
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // civil from days (Howard Hinnant's algorithm); days since 1970-01-01, which was a Thursday
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{}, {day:02} {} {year} {:02}:{:02}:{:02} GMT",
        WEEKDAYS[(days % 7) as usize],
        MONTHS[(month - 1) as usize],
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
    )
}
