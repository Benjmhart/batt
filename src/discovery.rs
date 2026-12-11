// SPDX-License-Identifier: MIT OR Apache-2.0

//! Finding Chromecasts: an mDNS browse for `scan`, and `-d NAME_OR_IP` resolved to one device.
//!
//! Everything a test needs is a pure function over injected values; only [`browse`] and
//! [`find_device`] touch the network.

use std::fmt::Write as _;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};

/// How long a browse listens for answers.
pub const BROWSE_WAIT: Duration = Duration::from_secs(5);
/// The Cast port, and the port an IP given with `-d` is probed on unless `BATT_CAST_PORT` says otherwise.
pub const CAST_PORT: u16 = 8009;
/// How long the TCP probe of an IP given with `-d` waits.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// The line `scan` prints before it browses (not with `-j`).
pub const SCAN_BANNER: &str = "Scanning Chromecasts...";

const SERVICE_TYPE: &str = "_googlecast._tcp.local.";

/// One Cast device. `uuid`, `model_name` and `manufacturer` are unknown (`None`) for a device given by IP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub host: String,
    pub port: u16,
    pub uuid: Option<String>,
    pub model_name: Option<String>,
    pub friendly_name: String,
    pub manufacturer: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    #[error("No devices found")]
    NoDevices,
    #[error("Specified device \"{0}\" not found")]
    NotFound(String),
    #[error("No device found at {0}")]
    NoDeviceAt(String),
    #[error("mDNS browse failed: {0}")]
    Mdns(#[from] mdns_sd::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Builds a device from one resolved mDNS service: TXT `id` (32 hex digits) is the uuid, `fn` the
/// name, `md` the model. `None` without a (non-empty) name, a valid id (the dedupe key) or an address. The
/// address preferred: IPv4, then global IPv6, then link-local IPv4, then link-local IPv6 (which
/// needs a scope id the Cast client refuses).
pub fn device_from_service(addrs: &[IpAddr], port: u16, txt: &[(&str, &str)]) -> Option<Device> {
    let get = |key: &str| txt.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
    let friendly_name = get("fn").filter(|n| !n.is_empty())?.to_owned();
    let uuid = hyphenated_uuid(get("id")?)?;
    let host = addrs
        .iter()
        .min_by_key(|a| {
            let apipa = matches!(a, IpAddr::V4(v4) if v4.is_link_local());
            (needs_scope(a), apipa, a.is_ipv6(), **a)
        })?
        .to_string();
    let model_name = get("md").map(str::to_owned);
    Some(Device {
        host,
        port,
        manufacturer: Some(manufacturer(model_name.as_deref()).to_owned()),
        uuid: Some(uuid),
        model_name,
        friendly_name,
    })
}

/// A link-local IPv6 address: reachable only with a scope id.
fn needs_scope(a: &IpAddr) -> bool {
    matches!(a, IpAddr::V6(v6) if v6.segments()[0] & 0xffc0 == 0xfe80)
}

/// `0123…` (32 hex digits, hyphens allowed) as a lowercase 8-4-4-4-12 uuid, as Python's `str(UUID(..))`.
fn hyphenated_uuid(id: &str) -> Option<String> {
    let hex: String = id
        .chars()
        .filter(|c| *c != '-')
        .collect::<String>()
        .to_ascii_lowercase();
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// The device maker, from its model name.
// ponytail: a small table of Google models; the rest is "Unknown manufacturer". 17.13's
// differential run against catt says whether it needs more rows.
pub fn manufacturer(model: Option<&str>) -> &'static str {
    const GOOGLE: &[&str] = &[
        "chromecast",
        "chromecast audio",
        "chromecast hd",
        "chromecast ultra",
        "eureka dongle",
        "google cast group",
        "google home",
        "google home mini",
        "google nest hub",
        "google nest hub max",
        "google nest mini",
        "google tv streamer",
        "nest audio",
        "nest wifi point",
    ];
    match model {
        Some(m) if GOOGLE.contains(&m.to_lowercase().as_str()) => "Google Inc.",
        _ => "Unknown manufacturer",
    }
}

/// The devices a browse saw: one per uuid (the latest answer wins, in the first one's place),
/// sorted by name; equal names keep the order they were first seen in, as Python's stable sort.
pub fn collect(seen: impl IntoIterator<Item = Device>) -> Vec<Device> {
    let mut devices: Vec<Device> = Vec::new();
    for d in seen {
        match devices.iter_mut().find(|x| x.uuid == d.uuid) {
            Some(slot) => *slot = d,
            None => devices.push(d),
        }
    }
    // Byte order of UTF-8 is code point order, as Python's `sorted`.
    devices.sort_by(|a, b| a.friendly_name.cmp(&b.friendly_name));
    devices
}

/// Browses `_googlecast._tcp.local.` for `wait` and returns the devices sorted by name.
pub fn browse(wait: Duration) -> Result<Vec<Device>, DiscoveryError> {
    browse_until(wait, |_| false)
}

/// As [`browse`], stopping early once `done` holds for a device.
fn browse_until(
    wait: Duration,
    done: impl Fn(&Device) -> bool,
) -> Result<Vec<Device>, DiscoveryError> {
    let daemon = ServiceDaemon::new()?;
    let events = daemon.browse(SERVICE_TYPE)?;
    let deadline = Instant::now() + wait;
    // A disconnected channel (daemon gone) ends the wait like the deadline does.
    let answers = std::iter::from_fn(|| events.recv_deadline(deadline).ok()).filter_map(|event| {
        let ServiceEvent::ServiceResolved(svc) = event else {
            return None;
        };
        let addrs = svc.addresses.iter().map(|a| a.to_ip_addr()).collect();
        let txt = svc
            .txt_properties
            .iter()
            .map(|p| (p.key().to_owned(), p.val_str().to_owned()))
            .collect();
        Some((addrs, svc.port, txt))
    });
    let devices = gather(answers, done);
    // Best effort: the daemon thread ends with the process anyway.
    let _ = daemon.shutdown();
    Ok(devices)
}

/// One resolved mDNS service: its addresses, port and TXT pairs.
pub type Answer = (Vec<IpAddr>, u16, Vec<(String, String)>);

/// The devices in a stream of answers, as [`collect`], stopping after the first device `done`
/// holds for, unless its address is not a routable IPv4 one (mdns-sd answers as soon as one
/// address is known; a later answer may bring the IPv4 address `scan` would show).
pub fn gather(
    answers: impl IntoIterator<Item = Answer>,
    done: impl Fn(&Device) -> bool,
) -> Vec<Device> {
    let mut seen = Vec::new();
    for (addrs, port, txt) in answers {
        let txt: Vec<(&str, &str)> = txt.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let Some(d) = device_from_service(&addrs, port, &txt) else {
            continue;
        };
        let stop = done(&d)
            && matches!(d.host.parse::<IpAddr>(), Ok(IpAddr::V4(v4)) if !v4.is_link_local());
        seen.push(d);
        if stop {
            break;
        }
    }
    collect(seen)
}

/// `scan`: the banner (not with `-j`; before the wait, so the user sees something happen), then
/// what `browse` finds, as [`scan_output`].
pub fn scan_to(
    json: bool,
    browse: impl FnOnce() -> Result<Vec<Device>, DiscoveryError>,
    out: &mut impl std::io::Write,
) -> Result<(), DiscoveryError> {
    if !json {
        writeln!(out, "{SCAN_BANNER}")?;
        out.flush()?;
    }
    let text = scan_output(json, &browse()?)?;
    out.write_all(text.as_bytes())?;
    Ok(())
}

/// What `scan` prints after its banner: the `-j` object (`{}` when empty) or the text lines.
pub fn scan_output(json: bool, devices: &[Device]) -> Result<String, DiscoveryError> {
    if json {
        Ok(scan_json(devices) + "\n")
    } else if devices.is_empty() {
        Err(DiscoveryError::NoDevices)
    } else {
        Ok(format_scan_text(devices))
    }
}

/// The `scan` lines, one per device: `<host> - <name> - <manufacturer> <model>`.
pub fn format_scan_text(devices: &[Device]) -> String {
    let mut out = String::new();
    for d in devices {
        let _ = writeln!(
            out,
            "{} - {} - {} {}",
            d.host,
            d.friendly_name,
            or_none(&d.manufacturer),
            or_none(&d.model_name)
        );
    }
    out
}

/// Python prints a missing value as `None`.
fn or_none(v: &Option<String>) -> &str {
    v.as_deref().unwrap_or("None")
}

/// `scan -j`: one object keyed by name, formatted as Python's `json.dumps(indent=4)`.
pub fn scan_json(devices: &[Device]) -> String {
    let mut obj: Vec<(String, Json)> = Vec::new();
    for d in devices {
        let value = device_json(d);
        // A dict keeps a repeated key's first position and its last value.
        match obj.iter_mut().find(|(k, _)| *k == d.friendly_name) {
            Some(entry) => entry.1 = value,
            None => obj.push((d.friendly_name.clone(), value)),
        }
    }
    json_pretty(&Json::Obj(obj))
}

/// A device as catt's JSON object, in its key order.
pub fn device_json(d: &Device) -> Json {
    let opt = |v: &Option<String>| v.clone().map_or(Json::Null, Json::Str);
    Json::Obj(vec![
        ("host".into(), Json::Str(d.host.clone())),
        ("port".into(), Json::Int(d.port.into())),
        ("uuid".into(), opt(&d.uuid)),
        ("model_name".into(), opt(&d.model_name)),
        ("friendly_name".into(), Json::Str(d.friendly_name.clone())),
        ("manufacturer".into(), opt(&d.manufacturer)),
    ])
}

/// A JSON value whose objects keep their key order.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

/// Formats as Python's `json.dumps(value, indent=4)`: 4-space indent, `": "`, non-ASCII escaped.
pub fn json_pretty(value: &Json) -> String {
    let mut out = String::new();
    write_json(&mut out, value, 0);
    out
}

fn write_json(out: &mut String, value: &Json, depth: usize) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Int(i) => out.push_str(&i.to_string()),
        Json::Float(f) if f.is_nan() => out.push_str("NaN"),
        Json::Float(f) if f.is_infinite() => {
            out.push_str(if *f > 0.0 { "Infinity" } else { "-Infinity" })
        }
        // `{:?}` turns to exponent form where Python's `repr` does; Python writes `1e+16`, `1e-07`.
        Json::Float(f) => {
            let s = format!("{f:?}");
            match s.split_once('e') {
                Some((m, e)) => {
                    let (sign, digits) = e.strip_prefix('-').map_or(("+", e), |d| ("-", d));
                    let _ = write!(out, "{m}e{sign}{digits:0>2}");
                }
                None => out.push_str(&s),
            }
        }
        Json::Str(s) => write_str(out, s),
        Json::List(items) if items.is_empty() => out.push_str("[]"),
        Json::Obj(fields) if fields.is_empty() => out.push_str("{}"),
        Json::List(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                item_start(out, i, depth + 1);
                write_json(out, item, depth + 1);
            }
            indent(out, depth);
            out.push(']');
        }
        Json::Obj(fields) => {
            out.push('{');
            for (i, (k, v)) in fields.iter().enumerate() {
                item_start(out, i, depth + 1);
                write_str(out, k);
                out.push_str(": ");
                write_json(out, v, depth + 1);
            }
            indent(out, depth);
            out.push('}');
        }
    }
}

/// The comma before every item but the first, then its line and indent.
fn item_start(out: &mut String, i: usize, depth: usize) {
    if i > 0 {
        out.push(',');
    }
    indent(out, depth);
}

fn indent(out: &mut String, depth: usize) {
    out.push('\n');
    out.push_str(&"    ".repeat(depth));
}

/// A JSON string with Python's `ensure_ascii` escapes: anything outside `' '..='~'` as `\uXXXX`
/// (lowercase hex; a surrogate pair above U+FFFF).
fn write_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{u:04x}");
                }
            }
        }
    }
    out.push('"');
}

/// Whether `s` is an IPv4 or IPv6 address literal.
pub fn is_ip_address(s: &str) -> bool {
    s.parse::<IpAddr>().is_ok()
}

/// Chooses from browsed devices: by exact name, or the first by name when `desc` is `None`.
pub fn pick(desc: Option<&str>, devices: &[Device]) -> Result<Device, DiscoveryError> {
    match desc {
        Some(name) => devices
            .iter()
            .find(|d| d.friendly_name == name)
            .cloned()
            .ok_or_else(|| DiscoveryError::NotFound(name.to_owned())),
        None => devices
            .iter()
            .min_by(|a, b| a.friendly_name.cmp(&b.friendly_name))
            .cloned()
            .ok_or(DiscoveryError::NoDevices),
    }
}

/// An IP given with `-d`: a device if a TCP connect to `port` succeeds within `timeout`.
pub fn probe_ip(ip: &str, port: u16, timeout: Duration) -> Result<Device, DiscoveryError> {
    let not_found = || DiscoveryError::NoDeviceAt(ip.to_owned());
    let addr: IpAddr = ip.parse().map_err(|_| not_found())?;
    TcpStream::connect_timeout(&SocketAddr::new(addr, port), timeout).map_err(|_| not_found())?;
    Ok(Device {
        host: ip.to_owned(),
        port,
        uuid: None,
        model_name: None,
        friendly_name: ip.to_owned(),
        manufacturer: None,
    })
}

/// The port an IP device is probed on: `BATT_CAST_PORT` when it is a port number, else 8009.
pub fn port_from_env(value: Option<&str>) -> u16 {
    value
        .and_then(|v| v.parse().ok())
        .filter(|p| *p != 0)
        .unwrap_or(CAST_PORT)
}

/// Resolves `-d NAME_OR_IP` (or no `-d`: the first device by name) to a device.
pub fn find_device(desc: Option<&str>) -> Result<Device, DiscoveryError> {
    match desc {
        Some(ip) if is_ip_address(ip) => {
            let port = port_from_env(std::env::var("BATT_CAST_PORT").ok().as_deref());
            probe_ip(ip, port, PROBE_TIMEOUT)
        }
        Some(name) => pick(
            desc,
            &browse_until(BROWSE_WAIT, |d| d.friendly_name == name)?,
        ),
        None => pick(None, &browse(BROWSE_WAIT)?),
    }
}
