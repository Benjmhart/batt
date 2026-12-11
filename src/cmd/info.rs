//! status, info (17.6): catt's `status` and `info [-j]` output, line for line.

use super::{Global, UserError, select_device};
use crate::cli::InfoCommand;
use batt::castv2::{NS_MEDIA, ReceiverStatus};
use batt::controller::{
    BACKDROP_APP, Controller, ControllerError, MediaInfo, ReceiverInfo, Snapshot,
};
use batt::discovery::{self, DiscoveryError, Json, json_pretty};
use serde_json::{Value, json};
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn run(global: &Global, args: &InfoCommand) -> Result<(), UserError> {
    let desc = select_device(global)?;
    let text = match (fetch(desc.as_deref(), args), args) {
        (Ok(text), _) => text,
        // catt's `info -j` prints `{}` for a device it cannot find or reach (catt/cli.py:565-574)
        (Err(e), InfoCommand::Info { json_output: true }) if e.is_cast() => {
            json_pretty(&Json::Obj(Vec::new()))
        }
        (Err(e), _) => return Err(UserError(e.to_string())),
    };
    writeln!(std::io::stdout(), "{text}").map_err(|e| UserError(e.to_string()))
}

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error(transparent)]
    Find(#[from] DiscoveryError),
    #[error(transparent)]
    Control(#[from] ControllerError),
    #[error(transparent)]
    Runtime(std::io::Error),
    /// Any media status failure: pychromecast just never hears one (catt/controllers.py:47-49).
    #[error("Waiting for media status timed out after 30 seconds")]
    MediaStatus,
}

impl Failure {
    /// catt's `CastError`: the device cannot be found, connected to or answer in time
    /// (catt/error.py:58-61, catt/controllers.py:47-49). A dropped or garbled connection ends
    /// in catt's 30 s wait too. An mDNS or socket failure is not one (zeroconf raises its own).
    fn is_cast(&self) -> bool {
        use DiscoveryError::{NoDeviceAt, NoDevices, NotFound};
        matches!(
            self,
            Failure::Find(NoDevices | NotFound(_) | NoDeviceAt(_))
                | Failure::Control(ControllerError::NoResponse(_) | ControllerError::Cast(_))
                | Failure::MediaStatus
        )
    }
}

fn fetch(desc: Option<&str>, args: &InfoCommand) -> Result<String, Failure> {
    let device = discovery::find_device(desc)?;
    // main builds no runtime (17.1), so each run has its own.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::Runtime)?;
    rt.block_on(async {
        let c = Controller::connect(&device).await?;
        // catt's `status` and `info` both wait for the app's media status and fail when none
        // arrives (catt/controllers.py:350-365); an app without the media namespace is not asked.
        let r = c
            .client()
            .receiver_status()
            .await
            .map_err(ControllerError::Cast)?;
        let media = match r.apps.first() {
            Some(a) if a.namespaces.iter().any(|n| n == NS_MEDIA) => c
                .client()
                .media_status_json(&a.session)
                .await
                .map_err(|_| Failure::MediaStatus)?,
            _ => None,
        };
        let json_output = match args {
            InfoCommand::Status => return Ok(format_status(&snapshot(r, media.as_ref()))),
            InfoCommand::Info { json_output } => *json_output,
        };
        let pairs = info_pairs(&r, media.as_ref());
        Ok(match json_output {
            true => json_pretty(&Json::Obj(
                pairs
                    .iter()
                    .map(|(k, v)| (k.to_string(), to_json(v)))
                    .collect(),
            )),
            false => {
                let lines: Vec<String> = pairs
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", py(v)))
                    .collect();
                lines.join("\n")
            }
        })
    })
}

/// `Controller::snapshot`'s value from statuses already read (`snapshot` itself drops a failed
/// media status, which `status` must not; `save`, 17.11, keeps it lenient).
fn snapshot(r: ReceiverStatus, media: Option<&Value>) -> Snapshot {
    let mut receiver = ReceiverInfo {
        is_active_input: r.is_active_input,
        is_stand_by: r.is_stand_by,
        volume_level: r.volume_level,
        volume_muted: r.volume_muted,
        ..ReceiverInfo::default()
    };
    if let Some(a) = r.apps.into_iter().next() {
        receiver.app_id = Some(a.session.app_id);
        receiver.session_id = Some(a.session.session_id);
        receiver.transport_id = Some(a.session.transport_id);
        receiver.display_name = a.display_name;
        receiver.status_text = a.status_text;
        receiver.icon_url = a.icon_url;
        receiver.namespaces = a.namespaces;
    }
    Snapshot {
        receiver,
        media: media.map(MediaInfo::from_json),
    }
}

/// catt's `status` text, without the final newline (catt/controllers.py:398-422 printed by
/// catt/util.py:21-54). `save` (17.11) prints it too.
pub fn format_status(s: &Snapshot) -> String {
    let r = &s.receiver;
    // idle: no app, the backdrop, or an IDLE/UNKNOWN player (catt/controllers.py:448-462); an app
    // without the media namespace has no media status, so it prints the same as idle
    let active = r.app_id.as_deref().is_some_and(|a| a != BACKDROP_APP);
    let playing = |m: &&MediaInfo| {
        active && !matches!(m.player_state.as_deref(), None | Some("IDLE" | "UNKNOWN"))
    };
    let mut lines = Vec::new();
    if let Some(m) = s.media.as_ref().filter(playing) {
        // Python truthiness: an empty text or a 0 is left out
        let text = |v: &Option<String>| v.clone().filter(|v| !v.is_empty());
        let num = |v: Option<i64>| v.filter(|n| *n != 0).map(|n| n.to_string());
        let fields = [
            ("Title", text(&m.title)),
            ("Artist", text(&m.artist)),
            ("Album", text(&m.album_name)),
            ("Track", num(m.track)),
            ("Series", text(&m.series_title)),
            ("Season", num(m.season)),
            ("Episode", num(m.episode)),
        ];
        for (label, v) in fields {
            if let Some(v) = v {
                lines.push(format!("{label}: {v}"));
            }
        }
        // only a seekable stream has a time: catt sets it to None otherwise (:388)
        let seekable = m
            .duration
            .filter(|d| *d != 0.0 && m.stream_type.as_deref() == Some("BUFFERED"));
        let now = m.current_time.unwrap_or_default();
        if let (Some(d), true) = (seekable, now != 0.0) {
            let progress = (now / d * 100.0) as i64;
            lines.push(format!("Time: {} / {} ({progress}%)", hms(now), hms(d)));
            lines.push(format!("Remaining time: {}", hms(d - now)));
        }
        let kind = m.content_type.as_deref().and_then(|t| t.split('/').next());
        if kind.is_some_and(|k| !k.is_empty() && k != "image") {
            if let Some(state) = text(&m.player_state) {
                lines.push(format!("State: {state}"));
            }
        }
    }
    // `int(round(level, 2) * 100)`: 0.29 stays 0.29, times 100 is 28.999..., so 28.
    // ponytail: Python rounds the exact decimal half to even; ties_even on level*100 matches it
    // except where float error alone puts level*100 on a half.
    let volume = ((r.volume_level * 100.0).round_ties_even() / 100.0 * 100.0) as i64;
    lines.push(format!("Volume: {volume}"));
    lines.push(format!("Volume muted: {}", py(&r.volume_muted.into())));
    lines.join("\n")
}

/// `time.strftime("%H:%M:%S", time.gmtime(seconds))`: whole seconds (floored) modulo one day.
fn hms(seconds: f64) -> String {
    let s = (seconds.floor() as i64).rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// `INFO_KEYS` with their values: catt's `info` is pychromecast 14.1.1's `MediaStatus.__dict__`
/// (controllers/media.py:125-142, filled by `update`, :313-347) updated with `CastStatus`'s
/// (controllers/receiver.py:43-57, filled by `_parse_status`, :290-303), so the receiver's
/// `volume_level`/`volume_muted` take the media status's places (catt/controllers.py:373-380).
/// Read from the pychromecast source, not catt's; 17.13's differential run against catt checks
/// it. `volume_control_type` (CastStatus's last field) is left out: batt's `ReceiverStatus` does
/// not read `volume.controlType`. pychromecast's `is_stand_by` defaults to True on a video device
/// that leaves it out; batt prints None.
fn info_pairs(r: &ReceiverStatus, media: Option<&Value>) -> Vec<(&'static str, Value)> {
    let app = r.apps.first();
    let s = media.unwrap_or(&Value::Null);
    let m = match &s["media"] {
        Value::Object(o) if !o.is_empty() => &s["media"],
        _ => &s["extendedStatus"]["media"],
    };
    let get = |v: &Value, k: &str, default: Value| v.get(k).cloned().unwrap_or(default);
    vec![
        ("current_time", get(s, "currentTime", json!(0.0))),
        ("content_id", get(m, "contentId", Value::Null)),
        ("content_type", get(m, "contentType", Value::Null)),
        ("duration", get(m, "duration", Value::Null)),
        ("stream_type", get(m, "streamType", json!("UNKNOWN"))),
        ("idle_reason", get(s, "idleReason", Value::Null)),
        ("media_session_id", get(s, "mediaSessionId", Value::Null)),
        ("playback_rate", get(s, "playbackRate", json!(1.0))),
        ("player_state", get(s, "playerState", json!("UNKNOWN"))),
        (
            "supported_media_commands",
            get(s, "supportedMediaCommands", json!(0)),
        ),
        ("volume_level", json!(r.volume_level)),
        ("volume_muted", json!(r.volume_muted)),
        ("media_custom_data", get(m, "customData", json!({}))),
        ("media_metadata", get(m, "metadata", json!({}))),
        ("subtitle_tracks", get(m, "tracks", json!({}))),
        (
            "current_subtitle_tracks",
            get(s, "activeTrackIds", json!([])),
        ),
        (
            "last_updated",
            media.map_or(Value::Null, |_| utc_now().into()),
        ),
        ("is_active_input", json!(r.is_active_input)),
        ("is_stand_by", json!(r.is_stand_by)),
        ("app_id", json!(app.map(|a| &a.session.app_id))),
        (
            "display_name",
            json!(app.and_then(|a| a.display_name.as_ref())),
        ),
        (
            "namespaces",
            json!(app.map_or(&[][..], |a| &a.namespaces[..])),
        ),
        ("session_id", json!(app.map(|a| &a.session.session_id))),
        ("transport_id", json!(app.map(|a| &a.session.transport_id))),
        (
            "status_text",
            json!(
                app.and_then(|a| a.status_text.as_deref())
                    .unwrap_or_default()
            ),
        ),
        ("icon_url", json!(app.and_then(|a| a.icon_url.as_ref()))),
    ]
}

/// A value as Python's `str()` prints it. Lists and dicts print as compact JSON, not Python's
/// repr (noted for 17.13).
fn py(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        // Python's float repr, as `info -j` writes it (`3.0`, `1e+16`)
        Value::Number(n) if n.is_f64() => json_pretty(&Json::Float(n.as_f64().unwrap_or_default())),
        Value::String(s) => s.clone(),
        _ => v.to_string(),
    }
}

/// serde's value as `discovery::Json`, ints and floats kept apart as Python keeps them. Nested
/// objects come in serde_json's key order (sorted), not the device's.
fn to_json(v: &Value) -> Json {
    match v {
        Value::Null => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Number(n) => match n.as_i64().filter(|_| !n.is_f64()) {
            Some(i) => Json::Int(i),
            None => Json::Float(n.as_f64().unwrap_or_default()),
        },
        Value::String(s) => Json::Str(s.clone()),
        Value::Array(a) => Json::List(a.iter().map(to_json).collect()),
        Value::Object(o) => Json::Obj(o.iter().map(|(k, v)| (k.clone(), to_json(v))).collect()),
    }
}

/// `str(datetime.now(timezone.utc))`, pychromecast's `last_updated`:
/// `YYYY-MM-DD HH:MM:SS[.ffffff]+00:00`.
fn utc_now() -> String {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let (days, secs) = ((t.as_secs() / 86_400) as i64, t.as_secs() % 86_400);
    let (year, month, day) = civil_from_days(days);
    let frac = match t.subsec_micros() {
        0 => String::new(),
        us => format!(".{us:06}"),
    };
    let (h, mi, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    format!("{year:04}-{month:02}-{day:02} {h:02}:{mi:02}:{s:02}{frac}+00:00")
}

/// Days since 1970-01-01 to (year, month, day) (H. Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    #[test]
    fn civil_from_days_known_dates() {
        for (days, date) in [
            (0, (1970, 1, 1)),
            (-1, (1969, 12, 31)),
            (59, (1970, 3, 1)),
            (11_016, (2000, 2, 29)),
            (20_798, (2026, 12, 11)),
            (47_541, (2100, 3, 1)),
        ] {
            assert_eq!(super::civil_from_days(days), date, "{days}");
        }
    }
}
