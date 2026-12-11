// SPDX-License-Identifier: MIT OR Apache-2.0

//! Media controls and volume (17.5): the binary run as `batt -d 127.0.0.1 <cmd>` against a
//! `FakeDmr` on loopback (`BATT_CAST_PORT`), and the controller library directly. Never the LAN.

mod support;

use batt::castv2::{NS_MEDIA, NS_RECEIVER};
use batt::controller::{
    BACKDROP_APP, Controller, FORCE_STOP_APP, MediaInfo, ReceiverInfo, Snapshot,
};
use batt::discovery::Device;
use serde_json::{Value, json};
use std::time::Duration;
use support::dmr::{DmrState, FakeDmr, app, media};

const DMR_APP: &str = "CC1AD845";
const GUARDED: &[&[&str]] = &[
    &["pause"],
    &["play"],
    &["play_toggle"],
    &["skip"],
    &["seek", "10"],
    &["ffwd"],
    &["rewind"],
];

fn running() -> Vec<Value> {
    vec![app(DMR_APP, "s-1", "t-1", &[NS_MEDIA])]
}

fn device(port: u16) -> Device {
    Device {
        host: "127.0.0.1".into(),
        port,
        uuid: None,
        model_name: None,
        friendly_name: "127.0.0.1".into(),
        manufacturer: None,
    }
}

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

async fn ok(dmr: &FakeDmr, args: &[&str]) {
    assert_eq!(
        batt(dmr.port(), args).await,
        (0, String::new(), String::new()),
        "{args:?}"
    );
}

async fn fails(dmr: &FakeDmr, args: &[&str], message: &str) {
    let want = (1, String::new(), format!("Error: {message}.\n"));
    assert_eq!(batt(dmr.port(), args).await, want, "{args:?}");
}

/// The `type`s sent on the receiver and media namespaces since the last call.
fn types(dmr: &FakeDmr) -> Vec<String> {
    let sent = dmr.take();
    sent.iter()
        .map(|(_, v)| v["type"].as_str().unwrap().to_owned())
        .collect()
}

/// The last message sent, which must be on `ns`.
fn last(dmr: &FakeDmr, ns: &str) -> Value {
    let (got_ns, v) = dmr.take().pop().unwrap();
    assert_eq!(got_ns, ns);
    v
}

async fn dmr_playing(state: &str) -> FakeDmr {
    FakeDmr::start(DmrState {
        apps: running(),
        media: Some(media(state, 100.0, Some(600.0), Some("BUFFERED"))),
        ..DmrState::default()
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac1_no_response() {
    // a closed port, through the library (the binary's TCP probe answers "No device found at" first)
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let e = Controller::connect(&device(port)).await.err().unwrap();
    assert_eq!(
        e.to_string(),
        "Device \"127.0.0.1\" did not respond within 30 seconds"
    );

    // accepts TCP and stays silent, through the short timeout seam
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = silent.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((s, _)) = silent.accept().await {
            held.push(s);
        }
    });
    let t = Duration::from_millis(300);
    let e = Controller::connect_with_timeout(&device(port), t)
        .await
        .err()
        .unwrap();
    assert_eq!(
        e.to_string(),
        "Device \"127.0.0.1\" did not respond within 30 seconds"
    );

    // the binary: the probe connects, then the device hangs up on the TLS handshake
    let hangup = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = hangup.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in hangup.incoming() {
            drop(s)
        }
    });
    let want = "Error: Device \"127.0.0.1\" did not respond within 30 seconds.\n";
    assert_eq!(
        batt(port, &["pause"]).await,
        (1, String::new(), want.to_owned())
    );
}

async fn guards(state: DmrState, message: &str) {
    let dmr = FakeDmr::start(state).await;
    for args in GUARDED {
        fails(&dmr, args, message).await;
        assert!(types(&dmr).iter().all(|t| t == "GET_STATUS"), "{args:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac2_guard_no_app() {
    guards(DmrState::default(), "Chromecast is inactive").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac2_guard_backdrop() {
    let apps = vec![app(BACKDROP_APP, "s-b", "t-b", &[])];
    guards(
        DmrState {
            apps,
            ..DmrState::default()
        },
        "Chromecast is inactive",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac2_guard_idle() {
    let media = Some(media("IDLE", 0.0, Some(600.0), Some("BUFFERED")));
    let state = DmrState {
        apps: running(),
        media,
        ..DmrState::default()
    };
    guards(state, "Nothing is currently playing").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac2_guard_no_media() {
    let state = DmrState {
        apps: running(),
        ..DmrState::default()
    };
    guards(state, "Nothing is currently playing").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac3_transport() {
    let dmr = dmr_playing("PLAYING").await;
    // the command goes to whatever app runs, on its transport
    dmr.state().apps = vec![app("ABCDEF12", "s-2", "t-2", &[NS_MEDIA])];
    for (args, kind) in [("pause", "PAUSE"), ("play", "PLAY")] {
        ok(&dmr, &[args]).await;
        let v = last(&dmr, NS_MEDIA);
        assert_eq!(
            (v["type"].as_str(), v["mediaSessionId"].as_i64()),
            (Some(kind), Some(42))
        );
    }
    for (state, kind) in [
        ("PAUSED", "PLAY"),
        ("PLAYING", "PAUSE"),
        ("BUFFERING", "PAUSE"),
    ] {
        dmr.state().media = Some(media(state, 1.0, None, None));
        ok(&dmr, &["play_toggle"]).await;
        let v = last(&dmr, NS_MEDIA);
        assert_eq!(
            (v["type"].as_str(), v["mediaSessionId"].as_i64()),
            (Some(kind), Some(42))
        );
    }
    dmr.state().media = Some(media("LOADING", 1.0, None, None));
    fails(&dmr, &["play_toggle"], "Invalid or undefined state type").await;
    assert!(types(&dmr).iter().all(|t| t == "GET_STATUS"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac4_seeking() {
    let dmr = dmr_playing("PLAYING").await;
    for (args, to) in [
        (&["seek", "90"][..], 90.0),
        (&["ffwd"], 130.0),
        (&["ffwd", "1:30"], 190.0),
        (&["skip"], 600.0),
    ] {
        ok(&dmr, args).await;
        let v = last(&dmr, NS_MEDIA);
        assert_eq!(v["type"], "SEEK", "{args:?}");
        assert_eq!(v["mediaSessionId"], 42, "{args:?}");
        assert_eq!(v["currentTime"].as_f64(), Some(to), "{args:?}");
    }
    dmr.state().media = Some(media("PLAYING", 10.0, Some(600.0), Some("BUFFERED")));
    ok(&dmr, &["rewind"]).await;
    assert_eq!(last(&dmr, NS_MEDIA)["currentTime"].as_f64(), Some(0.0));

    for m in [
        media("PLAYING", 10.0, Some(600.0), Some("LIVE")),
        media("PLAYING", 10.0, None, Some("BUFFERED")),
    ] {
        dmr.state().media = Some(m);
        for args in [&["seek", "5"][..], &["ffwd"], &["rewind"]] {
            fails(&dmr, args, "Stream is not seekable").await;
        }
        fails(&dmr, &["skip"], "Stream is not skippable").await;
        assert!(types(&dmr).iter().all(|t| t == "GET_STATUS"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac5_stop() {
    let dmr = FakeDmr::start(DmrState {
        apps: running(),
        ..DmrState::default()
    })
    .await;
    ok(&dmr, &["stop"]).await;
    let v = last(&dmr, NS_RECEIVER);
    assert_eq!(
        (v["type"].as_str(), v["sessionId"].as_str()),
        (Some("STOP"), Some("s-1"))
    );

    // no app now: nothing to stop
    ok(&dmr, &["stop"]).await;
    assert!(!types(&dmr).contains(&"STOP".to_owned()));

    dmr.state().apps = running();
    dmr.state().launch_adds = true;
    ok(&dmr, &["stop", "-f"]).await;
    let sent = dmr.take();
    let launch = sent
        .iter()
        .position(|(_, v)| v["type"] == "LAUNCH")
        .unwrap();
    assert_eq!(sent[launch].1["appId"], FORCE_STOP_APP);
    let (_, stop) = sent.last().unwrap();
    assert_eq!(
        (stop["type"].as_str(), stop["sessionId"].as_str()),
        (Some("STOP"), Some("launched-s"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac5_stop_force_when_the_app_never_appears() {
    let dmr = FakeDmr::start(DmrState {
        apps: running(),
        ..DmrState::default()
    })
    .await;
    let t = Duration::from_millis(1200);
    let c = Controller::connect_with_timeout(&device(dmr.port()), t)
        .await
        .unwrap();
    c.stop(true).await.unwrap();
    let sent = dmr.take();
    assert!(sent.iter().any(|(_, v)| v["type"] == "LAUNCH"));
    let (_, stop) = sent.last().unwrap();
    assert_eq!(
        (stop["type"].as_str(), stop["sessionId"].as_str()),
        (Some("STOP"), Some("s-1"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac6_volume_while_idle() {
    let dmr = FakeDmr::start(DmrState::default()).await;
    for (from, args, level) in [
        (0.5, &["volume", "30"][..], 0.3),
        (0.5, &["volumeup"], 0.6),
        (0.5, &["volumeup", "70"], 1.0),
        (0.1, &["volumedown", "20"], 0.0),
    ] {
        dmr.state().volume_level = from;
        ok(&dmr, args).await;
        let v = last(&dmr, NS_RECEIVER);
        assert_eq!(v["type"], "SET_VOLUME", "{args:?}");
        let got = v["volume"]["level"].as_f64().unwrap();
        assert!((got - level).abs() < 1e-9, "{args:?}: {got}");
    }
    for (args, muted) in [(&["volumemute"][..], true), (&["volumemute", "no"], false)] {
        ok(&dmr, args).await;
        let v = last(&dmr, NS_RECEIVER);
        assert_eq!(v["type"], "SET_VOLUME", "{args:?}");
        assert_eq!(v["volume"], json!({ "muted": muted }), "{args:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac7_snapshot_and_library() {
    let mut a = app(DMR_APP, "s-1", "t-1", &[NS_MEDIA, "urn:x-cast:x"]);
    a["displayName"] = "Default Media Receiver".into();
    a["statusText"] = "Casting: T".into();
    a["iconUrl"] = "http://h/i.png".into();
    let m = json!({
        "mediaSessionId": 42, "playerState": "PLAYING", "currentTime": 12.5, "idleReason": "FINISHED",
        "playbackRate": 1.5, "supportedMediaCommands": 274447,
        "media": { "contentId": "http://h/a.mp4", "contentType": "video/mp4", "streamType": "BUFFERED",
            "duration": 600.0,
            "metadata": { "title": "T", "artist": "A", "albumName": "AL", "trackNumber": 3,
                "seriesTitle": "S", "season": 2, "episode": 5, "images": [{ "url": "http://h/c.jpg" }] } },
        "unknownField": { "kept": true },
    });
    let dmr = FakeDmr::start(DmrState {
        apps: vec![a],
        media: Some(m),
        volume_level: 0.25,
        volume_muted: true,
        is_active_input: Some(true),
        is_stand_by: Some(false),
        launch_adds: false,
    })
    .await;
    let c = Controller::connect(&device(dmr.port())).await.unwrap();
    let s = |v: &str| Some(v.to_owned());
    let want = Snapshot {
        receiver: ReceiverInfo {
            app_id: s(DMR_APP),
            display_name: s("Default Media Receiver"),
            status_text: s("Casting: T"),
            session_id: s("s-1"),
            transport_id: s("t-1"),
            namespaces: vec![NS_MEDIA.to_owned(), "urn:x-cast:x".to_owned()],
            icon_url: s("http://h/i.png"),
            is_active_input: Some(true),
            is_stand_by: Some(false),
            volume_level: 0.25,
            volume_muted: true,
        },
        media: Some(MediaInfo {
            media_session_id: Some(42),
            player_state: s("PLAYING"),
            current_time: Some(12.5),
            duration: Some(600.0),
            idle_reason: s("FINISHED"),
            content_id: s("http://h/a.mp4"),
            content_type: s("video/mp4"),
            stream_type: s("BUFFERED"),
            title: s("T"),
            artist: s("A"),
            album_name: s("AL"),
            track: Some(3),
            series_title: s("S"),
            season: Some(2),
            episode: Some(5),
            image_url: s("http://h/c.jpg"),
            playback_rate: Some(1.5),
            supported_media_commands: Some(274447),
        }),
    };
    assert_eq!(c.snapshot().await.unwrap(), want);

    // no app: no media, nothing asked of the media namespace
    dmr.state().apps.clear();
    dmr.take();
    let idle = c.snapshot().await.unwrap();
    assert_eq!((idle.receiver.app_id, idle.media), (None, None));
    assert!(dmr.take().iter().all(|(ns, _)| ns == NS_RECEIVER));

    let client = c.client();
    let r = client.set_volume(0.4).await.unwrap();
    assert_eq!((r.volume_level, r.volume_muted), (0.4, true));
    assert_eq!(last(&dmr, NS_RECEIVER)["volume"], json!({ "level": 0.4 }));
    let r = client.set_muted(false).await.unwrap();
    assert!(!r.volume_muted);
    dmr.state().apps = running();
    let r = client.receiver_status().await.unwrap();
    assert_eq!(r.apps.len(), 1);
    assert_eq!(r.apps[0].session.transport_id, "t-1");
    assert_eq!(r.apps[0].namespaces, vec![NS_MEDIA.to_owned()]);
    assert_eq!(r.volume_level, 0.4);
}
