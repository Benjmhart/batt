// SPDX-License-Identifier: MIT OR Apache-2.0

//! status, info and info -j (17.6): the binary run as `batt -d 127.0.0.1 <cmd>` against a
//! `FakeDmr` on loopback (`BATT_CAST_PORT`). Never the LAN, never a browse.

mod support;

use batt::castv2::NS_MEDIA;
use batt::controller::BACKDROP_APP;
use serde_json::{Value, json};
use support::dmr::{DmrState, FakeDmr, app};

const DMR_APP: &str = "CC1AD845";

/// The `info` keys in catt's order (pychromecast 14.1.1 `MediaStatus` then `CastStatus`).
const INFO_KEYS: &[&str] = &[
    "current_time",
    "content_id",
    "content_type",
    "duration",
    "stream_type",
    "idle_reason",
    "media_session_id",
    "playback_rate",
    "player_state",
    "supported_media_commands",
    "volume_level",
    "volume_muted",
    "media_custom_data",
    "media_metadata",
    "subtitle_tracks",
    "current_subtitle_tracks",
    "last_updated",
    "is_active_input",
    "is_stand_by",
    "app_id",
    "display_name",
    "namespaces",
    "session_id",
    "transport_id",
    "status_text",
    "icon_url",
];

/// `batt -d 127.0.0.1 <args>` against the device on `port`: (exit code, stdout, stderr).
async fn batt(port: u16, args: &[&str]) -> (i32, String, String) {
    let home = tempfile::tempdir().unwrap();
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_batt"))
        .args(["-d", "127.0.0.1"])
        .args(args)
        .env("XDG_CONFIG_HOME", home.path())
        .env("HOME", home.path())
        .env("APPDATA", home.path())
        .env("BATT_CAST_PORT", port.to_string())
        .output()
        .await
        .unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    (
        out.status.code().unwrap(),
        text(out.stdout),
        text(out.stderr),
    )
}

/// A media status entry for session 42 with `media` merged into its `media` object.
fn entry(state: &str, current_time: f64, media: Value) -> Value {
    json!({ "mediaSessionId": 42, "playerState": state, "currentTime": current_time,
        "media": media })
}

fn mp4(title: &str) -> Value {
    json!({ "contentId": "http://h/a.mp4", "contentType": "video/mp4", "streamType": "BUFFERED",
        "duration": 3600.0, "metadata": { "title": title } })
}

async fn dmr(apps: Vec<Value>, media: Option<Value>, volume: f64) -> FakeDmr {
    FakeDmr::start(DmrState {
        apps,
        media,
        volume_level: volume,
        is_active_input: Some(true),
        ..DmrState::default()
    })
    .await
}

fn running() -> Vec<Value> {
    vec![app(DMR_APP, "s-1", "t-1", &[NS_MEDIA])]
}

async fn status(d: &FakeDmr) -> String {
    let (code, out, err) = batt(d.port(), &["status"]).await;
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac1_status_playing() {
    let d = dmr(running(), Some(entry("PLAYING", 125.0, mp4("Big"))), 0.5).await;
    assert_eq!(
        status(&d).await,
        "Title: Big\nTime: 00:02:05 / 01:00:00 (3%)\nRemaining time: 00:57:55\n\
         State: PLAYING\nVolume: 50\nVolume muted: False\n"
    );

    // every metadata line, in catt's order whatever the device's. No track: pychromecast reads
    // `track`, 17.5's MediaInfo `trackNumber` (deviation, forwarded to 17.13).
    let mut m = mp4("Ep");
    m["metadata"] = json!({ "episode": 3, "season": 2, "seriesTitle": "Show",
        "albumName": "Alb", "artist": "Art", "title": "Ep" });
    d.state().media = Some(entry("PAUSED", 0.0, m));
    d.state().volume_muted = true;
    assert_eq!(
        status(&d).await,
        "Title: Ep\nArtist: Art\nAlbum: Alb\nSeries: Show\nSeason: 2\nEpisode: 3\n\
         State: PAUSED\nVolume: 50\nVolume muted: True\n"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac2_number_rules() {
    // round(0.29, 2) * 100 is 28.999...: 28
    let d = dmr(running(), Some(entry("PLAYING", 125.0, mp4("T"))), 0.29).await;
    assert!(
        status(&d)
            .await
            .ends_with("Volume: 28\nVolume muted: False\n")
    );

    // round(0.296, 2) is 0.3: 30, where truncating level * 100 alone gives 29
    d.state().volume_level = 0.296;
    assert!(
        status(&d)
            .await
            .ends_with("Volume: 30\nVolume muted: False\n")
    );
    // round(0.125, 2) is 0.12 (an exact half rounds to even): 12, where `.round()` gives 13
    d.state().volume_level = 0.125;
    assert!(
        status(&d)
            .await
            .ends_with("Volume: 12\nVolume muted: False\n")
    );
    d.state().volume_level = 0.29;

    // progress truncated, not rounded (66.67%); an empty title and episode 0 print nothing
    let mut m = mp4("");
    m["metadata"]["episode"] = json!(0);
    d.state().media = Some(entry("PLAYING", 2400.0, m));
    assert_eq!(
        status(&d).await,
        "Time: 00:40:00 / 01:00:00 (66%)\nRemaining time: 00:20:00\n\
         State: PLAYING\nVolume: 28\nVolume muted: False\n"
    );

    // whole seconds modulo a day
    let mut m = mp4("T");
    m["duration"] = json!(100_000.0);
    d.state().media = Some(entry("PLAYING", 90_000.9, m));
    let out = status(&d).await;
    assert!(
        out.contains("Time: 01:00:00 / 03:46:40 (90%)\nRemaining time: 02:46:39\n"),
        "{out}"
    );

    // an image has no State line
    let mut m = mp4("Pic");
    m["contentType"] = json!("image/png");
    d.state().media = Some(entry("PLAYING", 0.0, m));
    assert_eq!(
        status(&d).await,
        "Title: Pic\nVolume: 28\nVolume muted: False\n"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac3_status_idle() {
    let volume_only = "Volume: 50\nVolume muted: False\n";
    let playing = Some(entry("PLAYING", 125.0, mp4("Big")));
    // no app
    let d = dmr(Vec::new(), playing.clone(), 0.5).await;
    assert_eq!(status(&d).await, volume_only);
    // the backdrop, even one answering with media
    d.state().apps = vec![app(BACKDROP_APP, "s-b", "t-b", &[NS_MEDIA])];
    assert_eq!(status(&d).await, volume_only);
    // an idle or unknown player, and no media session at all
    d.state().apps = running();
    for state in ["IDLE", "UNKNOWN"] {
        d.state().media = Some(entry(state, 125.0, mp4("Big")));
        assert_eq!(status(&d).await, volume_only, "{state}");
    }
    d.state().media = None;
    assert_eq!(status(&d).await, volume_only);

    // a live stream: no Time line
    let mut m = mp4("News");
    m["streamType"] = json!("LIVE");
    d.state().media = Some(entry("PLAYING", 125.0, m));
    assert_eq!(
        status(&d).await,
        format!("Title: News\nState: PLAYING\n{volume_only}")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac4_info_lines() {
    let d = dmr(running(), Some(entry("PLAYING", 125.0, mp4("Big"))), 0.5).await;
    let (code, out, err) = batt(d.port(), &["info"]).await;
    assert_eq!((code, err.as_str()), (0, ""));
    let lines: Vec<(&str, &str)> = out.lines().map(|l| l.split_once(": ").unwrap()).collect();
    let keys: Vec<&str> = lines.iter().map(|(k, _)| *k).collect();
    assert_eq!(keys, INFO_KEYS);
    let value = |k: &str| lines.iter().find(|(key, _)| *key == k).unwrap().1;
    assert_eq!(value("current_time"), "125.0");
    assert_eq!(value("duration"), "3600.0");
    assert_eq!(value("media_session_id"), "42");
    assert_eq!(value("player_state"), "PLAYING");
    assert_eq!(value("volume_level"), "0.5"); // the receiver's, once
    assert_eq!(value("volume_muted"), "False");
    assert_eq!(value("idle_reason"), "None");
    assert_eq!(value("is_active_input"), "True");
    assert_eq!(value("is_stand_by"), "None");
    assert_eq!(value("playback_rate"), "1.0"); // pychromecast's default
    assert_eq!(value("app_id"), DMR_APP);
    assert_eq!(value("namespaces"), format!("[\"{NS_MEDIA}\"]"));
    assert_eq!(value("status_text"), "");
    assert!(value("last_updated").ends_with("+00:00"));

    // nothing running: pychromecast's media defaults
    d.state().apps.clear();
    let (code, out, _) = batt(d.port(), &["info"]).await;
    assert_eq!(code, 0);
    for line in [
        "current_time: 0.0",
        "stream_type: UNKNOWN",
        "player_state: UNKNOWN",
        "supported_media_commands: 0",
        "last_updated: None",
        "app_id: None",
        "media_metadata: {}",
    ] {
        assert!(out.lines().any(|l| l == line), "{line}\n{out}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac5_info_json() {
    let d = dmr(running(), Some(entry("PLAYING", 125.0, mp4("Café"))), 0.5).await;
    let (code, out, err) = batt(d.port(), &["info", "-j"]).await;
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(
        out.starts_with("{\n    \"current_time\": 125.0,\n"),
        "{out}"
    );
    assert!(out.contains("Caf\\u00e9"), "{out}");
    assert!(out.is_ascii());
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["media_metadata"]["title"], "Café");
    assert_eq!(v["volume_level"], 0.5);
    assert_eq!(v["media_session_id"], 42);
    assert_eq!(v["is_active_input"], true);
    assert_eq!(v["idle_reason"], Value::Null);
    assert_eq!(v.as_object().unwrap().len(), INFO_KEYS.len());
}

/// A port that accepts TCP (so 17.3's probe passes) and hangs up on the TLS handshake.
fn hangup_port() -> u16 {
    let hangup = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = hangup.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in hangup.incoming() {
            drop(s)
        }
    });
    port
}

fn closed_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac5_info_json_unreachable_is_empty() {
    let empty = (0, "{}\n".to_owned(), String::new());
    assert_eq!(batt(hangup_port(), &["info", "-j"]).await, empty);
    assert_eq!(batt(closed_port(), &["info", "--json-output"]).await, empty);
    let no_response = "Error: Device \"127.0.0.1\" did not respond within 30 seconds.\n";
    assert_eq!(
        batt(hangup_port(), &["info"]).await,
        (1, String::new(), no_response.to_owned())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac6_status_failures() {
    assert_eq!(
        batt(closed_port(), &["status"]).await,
        (
            1,
            String::new(),
            "Error: No device found at 127.0.0.1.\n".to_owned()
        )
    );
    let no_response = "Error: Device \"127.0.0.1\" did not respond within 30 seconds.\n";
    assert_eq!(
        batt(hangup_port(), &["status"]).await,
        (1, String::new(), no_response.to_owned())
    );
}

/// An app that never answers the media GET_STATUS: catt's `status` and `info` fail after 30 s
/// with its own text (catt/controllers.py:47-49, 350-365); `info -j` prints `{}`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn media_status_silent() {
    let d = FakeDmr::start(DmrState {
        apps: running(),
        media: Some(entry("PLAYING", 1.0, mp4("T"))),
        media_silent: true,
        ..DmrState::default()
    })
    .await;
    let timed_out = "Error: Waiting for media status timed out after 30 seconds.\n";
    let failed = (1, String::new(), timed_out.to_owned());
    let (status, info, json) = tokio::join!(
        batt(d.port(), &["status"]),
        batt(d.port(), &["info"]),
        batt(d.port(), &["info", "-j"])
    );
    assert_eq!(status, failed);
    assert_eq!(info, failed);
    assert_eq!(json, (0, "{}\n".to_owned(), String::new()));
}
