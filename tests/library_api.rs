// SPDX-License-Identifier: MIT OR Apache-2.0

//! The library API castiron builds on (17.14), against the in-process fake device: every call
//! goes through public `batt::` paths (`batt::castv2`, `batt::launch_within`), as a caller outside
//! the crate would make it. One test per acceptance criterion.

mod support;

use batt::castv2::{
    AppSession, CastClient, CastError, LoadRequest, NS_CONNECTION, NS_MEDIA, NS_RECEIVER, TextTrack,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use support::fake_device::{CastFake, FakeConn, error_reply, media_status, receiver_status};

const T: Duration = Duration::from_secs(5);
const DMR: &str = batt::DEFAULT_MEDIA_RECEIVER;
const NS_CASTIRON: &str = "urn:x-cast:castiron";

/// A client connected through the public `connect`, and the fake's side past its `CONNECT`.
async fn connected() -> (CastClient, FakeConn) {
    let fake = CastFake::start().await;
    let addr = fake.addr();
    let (client, mut dev) = tokio::join!(CastClient::connect(&addr, T), fake.accept());
    assert_eq!(dev.recv_on(NS_CONNECTION).await.1["type"], "CONNECT");
    (client.unwrap(), dev)
}

fn dmr(id: &Value) -> Value {
    receiver_status(id, &[(DMR, "s-dmr", "t-dmr")])
}

/// Reads the next media request, checks its type and media session (7, the fake's), and
/// answers it with `state`.
async fn answer_media(dev: &mut FakeConn, kind: &str, state: &str) -> Value {
    let (m, v) = dev.recv_on(NS_MEDIA).await;
    assert_eq!(
        (v["type"].as_str(), m.destination_id.as_str()),
        (Some(kind), "t-dmr")
    );
    assert_eq!(v["mediaSessionId"], 7, "{kind}");
    let reply = media_status(&v["requestId"], state, 30.0, 3600.0, None);
    dev.send("t-dmr", NS_MEDIA, &reply).await;
    v
}

fn launches(dev: &FakeConn) -> usize {
    let sent = dev.sent.iter().filter(|m| m.namespace == NS_RECEIVER);
    sent.filter(|m| {
        m.payload
            .as_deref()
            .unwrap_or_default()
            .contains(r#""LAUNCH""#)
    })
    .count()
}

#[tokio::test]
async fn ac2_launch_or_join_load_control_and_read_status() {
    let (client, mut dev) = connected().await;
    // not running: one LAUNCH of the Default Media Receiver
    let device = async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        assert_eq!(v["type"], "GET_STATUS");
        dev.send(
            "receiver-0",
            NS_RECEIVER,
            &receiver_status(&v["requestId"], &[]),
        )
        .await;
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        assert_eq!(
            (v["type"].as_str(), v["appId"].as_str()),
            (Some("LAUNCH"), Some(DMR))
        );
        dev.send("receiver-0", NS_RECEIVER, &dmr(&v["requestId"]))
            .await;
    };
    let (app, ()) = tokio::join!(batt::launch_within(&client, DMR, T), device);
    let app = app.unwrap();
    assert_eq!(
        (app.session_id.as_str(), app.transport_id.as_str()),
        ("s-dmr", "t-dmr")
    );
    assert_eq!(launches(&dev), 1);

    // running: joined, no second LAUNCH
    let device = async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        assert_eq!(v["type"], "GET_STATUS");
        dev.send("receiver-0", NS_RECEIVER, &dmr(&v["requestId"]))
            .await;
    };
    let (joined, ()) = tokio::join!(batt::launch_within(&client, DMR, T), device);
    assert_eq!(joined.unwrap(), app);
    assert_eq!(launches(&dev), 1);

    let req = LoadRequest {
        content_id: "http://192.0.2.1:8010/movie.mp4".into(),
        content_type: "video/mp4".into(),
        title: "A movie".into(),
        current_time: 90.0,
        autoplay: true,
        tracks: vec![TextTrack {
            id: 1,
            url: "http://192.0.2.1:8010/movie.vtt".into(),
            name: "English".into(),
            language: "en".into(),
        }],
        active_track_ids: vec![1],
        ..LoadRequest::default()
    };
    let device = async {
        let (_, v) = dev.recv_on(NS_MEDIA).await;
        assert_eq!(v["type"], "LOAD");
        let media = &v["media"];
        assert_eq!(media["contentId"], "http://192.0.2.1:8010/movie.mp4");
        assert_eq!(media["metadata"]["title"], "A movie");
        assert_eq!(v["currentTime"], 90.0);
        assert_eq!(media["tracks"].as_array().map(Vec::len), Some(1));
        assert_eq!(
            media["tracks"][0]["trackContentId"],
            "http://192.0.2.1:8010/movie.vtt"
        );
        assert_eq!(v["activeTrackIds"], json!([1]));
        let reply = media_status(&v["requestId"], "PLAYING", 90.0, 3600.0, None);
        dev.send("t-dmr", NS_MEDIA, &reply).await;
    };
    let (loaded, ()) = tokio::join!(client.load(&app, &req), device);
    let id = loaded.unwrap().unwrap().media_session_id;
    assert_eq!(id, 7);

    let (r, _) = tokio::join!(
        client.pause(&app, id),
        answer_media(&mut dev, "PAUSE", "PAUSED")
    );
    assert_eq!(r.unwrap().unwrap().player_state, "PAUSED");
    let (r, _) = tokio::join!(
        client.play(&app, id),
        answer_media(&mut dev, "PLAY", "PLAYING")
    );
    assert_eq!(r.unwrap().unwrap().player_state, "PLAYING");
    let (r, v) = tokio::join!(
        client.seek(&app, id, 300.0),
        answer_media(&mut dev, "SEEK", "PLAYING")
    );
    assert!(r.unwrap().is_some());
    assert_eq!(v["currentTime"], 300.0);

    // the media ended: status reports IDLE / FINISHED
    let device = async {
        let (_, v) = dev.recv_on(NS_MEDIA).await;
        assert_eq!(v["type"], "GET_STATUS");
        let reply = media_status(&v["requestId"], "IDLE", 3600.0, 3600.0, Some("FINISHED"));
        dev.send("t-dmr", NS_MEDIA, &reply).await;
    };
    let (status, ()) = tokio::join!(client.media_status(&app), device);
    let status = status.unwrap().unwrap();
    assert_eq!(status.player_state, "IDLE");
    assert_eq!(status.idle_reason.as_deref(), Some("FINISHED"));
    assert_eq!(
        (status.current_time, status.duration),
        (3600.0, Some(3600.0))
    );

    let (r, _) = tokio::join!(
        client.stop_media(&app, id),
        answer_media(&mut dev, "STOP", "IDLE")
    );
    assert!(r.is_ok());
    assert_eq!(launches(&dev), 1);
}

#[tokio::test]
async fn ac3_pushed_media_status_arrives_without_polling_and_ends_with_the_connection() {
    let (client, mut dev) = connected().await;
    let mut pushed = client.subscribe(&[NS_MEDIA]);
    let push = media_status(&json!(0), "PLAYING", 12.0, 3600.0, None);
    dev.send("t-dmr", NS_MEDIA, &push).await;
    let got = tokio::time::timeout(T, pushed.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (got.namespace.as_str(), got.source_id.as_str()),
        (NS_MEDIA, "t-dmr")
    );
    assert_eq!(got.json["type"], "MEDIA_STATUS");
    assert_eq!(got.json["status"][0]["playerState"], "PLAYING");

    drop(dev); // the device hangs up
    let end = tokio::time::timeout(T, pushed.recv()).await.unwrap();
    assert!(end.is_none(), "the stream ends when the connection closes");
}

#[tokio::test]
async fn ac4_any_app_by_id_and_a_custom_namespace_through_castv2() {
    let (client, mut dev) = connected().await;
    let device = async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        dev.send(
            "receiver-0",
            NS_RECEIVER,
            &receiver_status(&v["requestId"], &[]),
        )
        .await;
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        assert_eq!(
            (v["type"].as_str(), v["appId"].as_str()),
            (Some("LAUNCH"), Some("ABCDEF12"))
        );
        let listed = receiver_status(&v["requestId"], &[("ABCDEF12", "s-app", "t-app")]);
        dev.send("receiver-0", NS_RECEIVER, &listed).await;
    };
    let (app, ()) = tokio::join!(client.launch("ABCDEF12"), device);
    let app = app.unwrap();
    assert_eq!(app.transport_id, "t-app");

    let mut incoming = client.subscribe(&[NS_CASTIRON]);
    client
        .send(&app, NS_CASTIRON, &json!({ "type": "HELLO", "n": 1 }))
        .await
        .unwrap();
    let (m, v) = dev.recv_on(NS_CASTIRON).await;
    assert_eq!(m.destination_id, "t-app");
    assert_eq!(v, json!({ "type": "HELLO", "n": 1 }));

    dev.send("t-app", NS_CASTIRON, &json!({ "type": "SKIP_INTRO" }))
        .await;
    let got = tokio::time::timeout(T, incoming.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (got.namespace.as_str(), got.source_id.as_str()),
        (NS_CASTIRON, "t-app")
    );
    assert_eq!(got.json["type"], "SKIP_INTRO");
}

#[tokio::test]
async fn ac5_a_launch_past_its_deadline_times_out_and_the_client_stays_usable() {
    let (client, mut dev) = connected().await;
    let deadline = Duration::from_secs(1);
    // the status listing the app comes only after the caller's deadline
    let device = async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        dev.send(
            "receiver-0",
            NS_RECEIVER,
            &receiver_status(&v["requestId"], &[]),
        )
        .await;
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        assert_eq!(v["type"], "LAUNCH");
        tokio::time::sleep(Duration::from_secs(3)).await; // well past the deadline
        dev.send("receiver-0", NS_RECEIVER, &dmr(&v["requestId"]))
            .await;
    };
    let started = Instant::now();
    let launch = async {
        let r = batt::launch_within(&client, DMR, deadline).await;
        (r, started.elapsed())
    };
    let ((r, took), ()) = tokio::join!(launch, device);
    assert_eq!(r, Err(CastError::Timeout));
    assert!(took < Duration::from_millis(2500), "no hang: {took:?}");

    // the next call on the same client works
    let device = async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        assert_eq!(v["type"], "GET_STATUS");
        dev.send("receiver-0", NS_RECEIVER, &dmr(&v["requestId"]))
            .await;
    };
    let (app, ()) = tokio::join!(batt::launch_within(&client, DMR, T), device);
    let app = app.unwrap();

    // a call the caller drops midway, then the same call again
    let device = async {
        let (_, v) = dev.recv_on(NS_MEDIA).await;
        assert_eq!(v["type"], "GET_STATUS"); // left unanswered
    };
    let dropped = tokio::time::timeout(Duration::from_secs(1), client.media_status(&app));
    let (r, ()) = tokio::join!(dropped, device);
    assert!(r.is_err(), "the call was dropped");
    let device = async {
        let (_, v) = dev.recv_on(NS_MEDIA).await;
        let reply = media_status(&v["requestId"], "PLAYING", 1.0, 10.0, None);
        dev.send("t-dmr", NS_MEDIA, &reply).await;
    };
    let (r, ()) = tokio::join!(client.media_status(&app), device);
    assert_eq!(r.unwrap().unwrap().player_state, "PLAYING");
}

#[tokio::test]
async fn ac5_launch_within_cannot_outlast_the_client_timeout() {
    let fake = CastFake::start().await;
    let addr = fake.addr();
    let short = Duration::from_millis(300);
    let (client, _dev) = tokio::join!(CastClient::connect(&addr, short), fake.accept());
    let client = client.unwrap();
    let started = Instant::now();
    // the device never answers: the client's 300 ms applies, not the caller's 5 s
    let r = batt::launch_within(&client, DMR, T).await;
    assert_eq!(r, Err(CastError::Timeout));
    assert!(started.elapsed() < T / 2, "{:?}", started.elapsed());
}

#[test]
fn ac6_the_version_is_0_1_0() {
    let manifest = include_str!("../Cargo.toml");
    assert!(manifest.lines().any(|l| l == r#"version = "0.1.0""#));
    assert_eq!(batt::VERSION, "0.1.0");
}

#[tokio::test]
async fn edge_load_failed_is_an_error_and_a_closed_connection_is_typed() {
    let (client, mut dev) = connected().await;
    let app = AppSession {
        app_id: DMR.into(),
        session_id: "s-dmr".into(),
        transport_id: "t-dmr".into(),
    };
    let req = LoadRequest {
        content_id: "http://192.0.2.1/x.mp4".into(),
        ..LoadRequest::default()
    };
    let device = async {
        let (_, v) = dev.recv_on(NS_MEDIA).await;
        dev.send(
            "t-dmr",
            NS_MEDIA,
            &error_reply(&v["requestId"], "LOAD_FAILED"),
        )
        .await;
    };
    let (r, ()) = tokio::join!(client.load(&app, &req), device);
    assert!(matches!(r, Err(CastError::Protocol(_))), "{r:?}");
    // still usable
    let (r, _) = tokio::join!(
        client.pause(&app, 7),
        answer_media(&mut dev, "PAUSE", "PAUSED")
    );
    assert!(r.unwrap().is_some());

    // the device hangs up while a call waits
    let device = async move {
        dev.recv_on(NS_RECEIVER).await;
        drop(dev);
    };
    let (r, ()) = tokio::join!(client.status(), device);
    assert_eq!(r, Err(CastError::Gone));
    // and every later call fails the same way, without waiting
    assert_eq!(client.status().await, Err(CastError::Gone));
}
