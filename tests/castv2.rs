// SPDX-License-Identifier: MIT OR Apache-2.0

//! The Cast v2 client against an in-process fake device (never a real one). Ported from
//! castiron's `story_8_7_cast_v2_client.rs` and the unit tests of its `castv2.rs`; each test
//! names the one it ports.

mod support;

use batt::castv2::{
    self, AppSession, CastClient, CastError, CastMessage, LoadRequest, MAX_FRAME, NS_CONNECTION,
    NS_HEARTBEAT, NS_MEDIA, NS_RECEIVER, RECEIVER, SENDER, TextTrack,
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use support::fake_device::{
    CastFake, DEFAULT_MEDIA_RECEIVER, FakeConn, error_reply, media_status, receiver_status,
};

const T: Duration = Duration::from_secs(5);
const NO_PING: Duration = Duration::from_secs(60);
const NS_TEST: &str = "urn:x-cast:example";

/// A connected client and the fake's side, past the client's `CONNECT` to `receiver-0`.
async fn connected(t: Duration, ping: Duration) -> (CastClient, FakeConn) {
    let fake = CastFake::start().await;
    let addr = fake.addr();
    let (client, mut dev) = tokio::join!(CastClient::connect_with(&addr, t, ping), fake.accept());
    let (m, v) = dev.recv_on(NS_CONNECTION).await;
    assert_eq!(v["type"], "CONNECT");
    assert_eq!(
        (m.source_id.as_str(), m.destination_id.as_str()),
        (SENDER, RECEIVER)
    );
    (client.unwrap(), dev)
}

fn app() -> AppSession {
    AppSession {
        app_id: "ABCDEF12".into(),
        session_id: "session-1".into(),
        transport_id: "transport-1".into(),
    }
}

/// The Default Media Receiver and the test app.
fn both(id: &Value) -> Value {
    receiver_status(
        id,
        &[
            (DEFAULT_MEDIA_RECEIVER, "s-dmr", "t-dmr"),
            ("ABCDEF12", "session-1", "transport-1"),
        ],
    )
}

fn dmr_only(id: &Value) -> Value {
    receiver_status(id, &[(DEFAULT_MEDIA_RECEIVER, "s-dmr", "t-dmr")])
}

fn media_reply(id: &Value, state: &str) -> Value {
    media_status(id, state, 12.5, 3600.0, None)
}

fn msg() -> CastMessage {
    CastMessage {
        source_id: "sender-0".into(),
        destination_id: "receiver-0".into(),
        namespace: NS_RECEIVER.into(),
        payload: Some(r#"{"type":"GET_STATUS","requestId":1}"#.into()),
    }
}

fn frame_of(m: &CastMessage) -> Vec<u8> {
    let body = castv2::encode(m);
    let mut frame = (body.len() as u32).to_be_bytes().to_vec();
    frame.extend(&body);
    frame
}

// ---- codec ----

// ports castv2.rs `a_message_round_trips_with_all_six_fields`
#[test]
fn a_message_round_trips_with_all_six_fields() {
    let b = castv2::encode(&msg());
    // protocol_version 0 and payload_type STRING are on the wire.
    assert_eq!(&b[..2], &[0x08, 0]);
    assert!(b.windows(2).any(|w| w == [0x28, 0]));
    assert_eq!(castv2::decode(&b).unwrap(), msg());
}

// ports castv2.rs `unknown_fields_are_skipped`
#[test]
fn unknown_fields_are_skipped() {
    let mut b = vec![0x78, 0x96, 0x01]; // field 15 varint 150
    b.extend([0x3a, 2, 0xde, 0xad]); // field 7 payload_binary
    b.extend([0x4d, 1, 2, 3, 4]); // field 9 fixed32
    b.extend([0x51, 1, 2, 3, 4, 5, 6, 7, 8]); // field 10 fixed64
    b.extend(castv2::encode(&msg()));
    assert_eq!(castv2::decode(&b).unwrap(), msg());
}

// ports castv2.rs `a_binary_payload_is_ignored`
#[test]
fn a_binary_payload_is_ignored() {
    let mut b = castv2::encode(&msg());
    b.extend([0x28, 1]); // payload_type BINARY (last value wins)
    assert_eq!(castv2::decode(&b).unwrap().payload, None);
}

// ports castv2.rs `truncated_input_and_bad_utf8_are_protocol_errors`
#[test]
fn truncated_input_and_bad_utf8_are_protocol_errors() {
    for bad in [
        &[0x08, 0x80][..],
        &[0x80],
        &[0x12, 5, b'a'],
        &[0x32, 1, 0xff],
    ] {
        assert!(
            matches!(castv2::decode(bad), Err(CastError::Protocol(_))),
            "{bad:?}"
        );
    }
}

// ports castv2.rs `a_length_prefix_over_64_kib_is_refused`
#[tokio::test]
async fn a_length_prefix_over_64_kib_is_refused() {
    // a whole, valid message over 64 KiB follows, so only the cap can refuse it
    let over = frame_of(&padded(MAX_FRAME));
    assert!(over.len() > MAX_FRAME + 4);
    let r = castv2::read_frame(&mut over.as_slice()).await;
    assert!(matches!(r, Err(CastError::Protocol(_))), "{r:?}");
    let frame = frame_of(&msg());
    assert_eq!(
        castv2::read_frame(&mut frame.as_slice()).await.unwrap(),
        msg()
    );
    let mut cut: &[u8] = &frame[..frame.len() - 1];
    assert!(matches!(
        castv2::read_frame(&mut cut).await,
        Err(CastError::Protocol(_))
    ));
}

fn padded(pad: usize) -> CastMessage {
    CastMessage {
        payload: Some("x".repeat(pad)),
        ..msg()
    }
}

// ports castv2.rs `a_frame_of_exactly_64_kib_is_accepted`
#[tokio::test]
async fn a_frame_of_exactly_64_kib_is_accepted() {
    let pad = (0..MAX_FRAME)
        .rev()
        .find(|p| castv2::encode(&padded(*p)).len() == MAX_FRAME)
        .unwrap();
    let m = padded(pad);
    let frame = frame_of(&m);
    assert_eq!(castv2::read_frame(&mut frame.as_slice()).await.unwrap(), m);
    let mut w = Vec::new();
    castv2::write_frame(&mut w, &m).await.unwrap();
    assert_eq!(w, frame);
}

// new (Testing AC1: encode refuses past the cap)
#[tokio::test]
async fn writing_a_frame_over_64_kib_is_refused() {
    let m = padded(MAX_FRAME);
    let mut w = Vec::new();
    let r = castv2::write_frame(&mut w, &m).await;
    assert!(matches!(r, Err(CastError::Protocol(_))), "{r:?}");
    assert!(w.is_empty(), "nothing written");
}

// ports castv2.rs `addresses_default_to_port_8009`
#[test]
fn addresses_default_to_port_8009() {
    let ok = |a: &str| castv2::split_address(a).unwrap();
    assert_eq!(ok("10.0.0.5"), ("10.0.0.5".into(), 8009));
    assert_eq!(ok("tv.local"), ("tv.local".into(), 8009));
    assert_eq!(ok("tv.local:1234"), ("tv.local".into(), 1234));
    assert_eq!(ok("[::1]:99"), ("::1".into(), 99));
    assert_eq!(ok("::1"), ("::1".into(), 8009));
    assert_eq!(ok("[::1]"), ("::1".into(), 8009));
    for bad in [
        "",
        "tv:",
        ":8009",
        "tv:x",
        "fe80::1%eth0",
        "[fe80::1%2]:8009",
        "[::1",
        "::1]",
        "tv]:8009",
        "tv:0",
        "10.0.0.1:0",
        "[::1]:0",
    ] {
        assert!(
            matches!(castv2::split_address(bad), Err(CastError::Connect(_))),
            "{bad:?}"
        );
    }
    let scoped = castv2::split_address("fe80::1%eth0")
        .unwrap_err()
        .to_string();
    assert!(scoped.contains("scope ids"), "{scoped}");
}

// ---- connect and heartbeat ----

// ports 8.7 `connect_sends_connect_and_a_device_ping_is_answered_with_pong`
#[tokio::test]
async fn connect_sends_connect_and_a_device_ping_is_answered_with_pong() {
    let (_client, mut dev) = connected(T, NO_PING).await;
    dev.send(RECEIVER, NS_HEARTBEAT, &json!({ "type": "PING" }))
        .await;
    let (m, v) = dev.recv_on(NS_HEARTBEAT).await;
    assert_eq!(v["type"], "PONG");
    assert_eq!(m.destination_id, RECEIVER);
    // the PONG goes back to the PING's source
    dev.send("transport-1", NS_HEARTBEAT, &json!({ "type": "PING" }))
        .await;
    let (m, v) = dev.recv_on(NS_HEARTBEAT).await;
    assert_eq!(
        (v["type"].as_str(), m.destination_id.as_str()),
        (Some("PONG"), "transport-1")
    );
}

// new (Testing AC1: PING answered with PONG while a request waits)
#[tokio::test]
async fn a_ping_is_answered_while_a_request_waits() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let (status, ()) = tokio::join!(client.status(), async {
        let (_, req) = dev.recv_on(NS_RECEIVER).await;
        dev.send(RECEIVER, NS_HEARTBEAT, &json!({ "type": "PING" }))
            .await;
        let (_, v) = dev.recv_on(NS_HEARTBEAT).await;
        assert_eq!(v["type"], "PONG");
        dev.send(RECEIVER, NS_RECEIVER, &both(&req["requestId"]))
            .await;
    });
    assert_eq!(status.unwrap().len(), 2);
}

// new (Testing mutation check: the PONG priority path). The fake stops reading until the
// client's writer is stuck in a write and its send queue is full; the PONG must still come
// ahead of that backlog (sent through the queue, it would be dropped or come last). Also: a
// `join` dropped while its `CONNECT` waits for the queue leaves the transport unmarked.
#[tokio::test]
async fn a_pong_overtakes_a_full_send_queue_and_a_dropped_join_unmarks() {
    let (client, mut dev) = connected(Duration::from_secs(30), NO_PING).await;
    let a = app();
    let other = AppSession {
        transport_id: "transport-2".into(),
        ..app()
    };
    let queued = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let blob = json!({ "type": "blob", "pad": "x".repeat(60 * 1024) });
    let flood = async {
        while !stop.load(Ordering::SeqCst) {
            client.send(&a, NS_TEST, &blob).await.unwrap();
            queued.fetch_add(1, Ordering::SeqCst);
        }
        let last = json!({ "type": "last" });
        client.send(&a, NS_TEST, &last).await.unwrap();
    };
    let device = async {
        // stalled: no send finished for 300 ms
        let mut seen = 0;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let now = queued.load(Ordering::SeqCst);
            if now == seen && now > 0 {
                break;
            }
            seen = now;
        }
        stop.store(true, Ordering::SeqCst);
        dev.send(RECEIVER, NS_HEARTBEAT, &json!({ "type": "PING" }))
            .await;
        let r = tokio::time::timeout(Duration::from_millis(300), client.media_status(&other));
        assert!(
            r.await.is_err(),
            "the CONNECT should wait for the full queue"
        );
        let (mut pong, mut after) = (false, 0);
        loop {
            let m = dev.recv().await.unwrap();
            let v: Value = serde_json::from_str(m.payload.as_deref().unwrap()).unwrap();
            if m.namespace == NS_HEARTBEAT && v["type"] == "PONG" {
                pong = true;
            } else if m.namespace == NS_TEST {
                after += usize::from(pong);
                if v["type"] == "last" {
                    break;
                }
            }
        }
        assert!(pong, "no PONG");
        assert!(
            after >= 32,
            "the PONG came after the backlog: {after} behind it"
        );
    };
    tokio::join!(flood, device);
    // the dropped call's transport is not marked: the next call CONNECTs first
    let (s, ()) = tokio::join!(client.media_status(&other), async {
        let m = dev.recv().await.unwrap();
        assert_eq!(
            (m.namespace.as_str(), m.destination_id.as_str()),
            (NS_CONNECTION, "transport-2"),
        );
        let (_, v) = dev.recv_on(NS_MEDIA).await;
        dev.send(
            "transport-2",
            NS_MEDIA,
            &media_reply(&v["requestId"], "PLAYING"),
        )
        .await;
    });
    s.unwrap();
}

// new (review: a zero ping interval or a huge timeout must not panic)
#[tokio::test]
async fn a_zero_ping_interval_and_a_huge_timeout_do_not_panic() {
    // a zero interval pings at once (then misses its pongs and closes as `Gone`)
    let (_client, mut dev) = connected(T, Duration::ZERO).await;
    let (_, v) = dev.recv_on(NS_HEARTBEAT).await;
    assert_eq!(v["type"], "PING");
    let (client, mut dev) = connected(Duration::MAX, NO_PING).await;
    let (launched, ()) = tokio::join!(client.launch("ABCDEF12"), async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        dev.send(RECEIVER, NS_RECEIVER, &both(&v["requestId"]))
            .await;
    });
    assert_eq!(launched.unwrap(), app());
}

// ports 8.7 `three_unanswered_pings_close_the_connection_as_gone`
#[tokio::test]
async fn three_unanswered_pings_close_the_connection_as_gone() {
    let (client, mut dev) = connected(T, Duration::from_millis(100)).await;
    let mut pings = 0;
    let closed = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(m) = dev.recv().await {
            if m.namespace == NS_HEARTBEAT && m.payload.as_deref() == Some(r#"{"type":"PING"}"#) {
                pings += 1;
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "the client kept the connection open");
    assert_eq!(pings, 3);
    assert_eq!(client.status().await, Err(CastError::Gone));
}

// ports 8.7 `answered_pings_keep_the_connection`
#[tokio::test]
async fn answered_pings_keep_the_connection() {
    // 5 rounds at 400 ms: a missed round would need ~1.2 s of scheduler delay to close it
    let (client, mut dev) = connected(T, Duration::from_millis(400)).await;
    for _ in 0..5 {
        let (_, v) = dev.recv_on(NS_HEARTBEAT).await;
        assert_eq!(v["type"], "PING");
        dev.send(RECEIVER, NS_HEARTBEAT, &json!({ "type": "PONG" }))
            .await;
    }
    let (status, ()) = tokio::join!(client.status(), async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        dev.send(RECEIVER, NS_RECEIVER, &both(&v["requestId"]))
            .await;
    });
    assert_eq!(status.unwrap().len(), 2);
}

// ports 8.7 `connect_and_tls_failures_are_typed`
#[tokio::test]
async fn connect_and_tls_failures_are_typed() {
    let gone = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = gone.local_addr().unwrap().to_string();
    drop(gone);
    let r = CastClient::connect(&addr, T).await;
    assert!(matches!(r, Err(CastError::Connect(_))), "{:?}", r.err());

    // a listener that speaks no TLS: it hangs up
    let plain = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = plain.local_addr().unwrap().to_string();
    let hang_up = tokio::spawn(async move { drop(plain.accept().await) });
    let r = CastClient::connect(&addr, T).await;
    assert!(matches!(r, Err(CastError::Tls(_))), "{:?}", r.err());
    hang_up.await.unwrap();
}

// new (Testing AC2: a device hang-up is `Gone`)
#[tokio::test]
async fn a_device_hang_up_is_gone() {
    let (client, dev) = connected(T, NO_PING).await;
    drop(dev);
    assert_eq!(client.status().await, Err(CastError::Gone));
}

// ---- framing on the wire ----

// ports 8.7 `a_70_kib_frame_is_a_protocol_error_and_closes_the_connection`
#[tokio::test]
async fn a_70_kib_frame_is_a_protocol_error_and_closes_the_connection() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let (status, ()) = tokio::join!(client.status(), async {
        dev.recv_on(NS_RECEIVER).await;
        let mut frame = (70 * 1024u32).to_be_bytes().to_vec();
        frame.extend([0u8; 64]);
        dev.send_raw(&frame).await;
    });
    assert!(matches!(status, Err(CastError::Protocol(_))), "{status:?}");
    assert_eq!(dev.recv().await, None, "the connection is closed");
}

// ports 8.7 `invalid_utf8_is_a_protocol_error`
#[tokio::test]
async fn invalid_utf8_is_a_protocol_error() {
    let (client, mut dev) = connected(T, NO_PING).await;
    // namespace (4) = "x", payload_utf8 (6) = 0xff
    let body = [0x22, 1, b'x', 0x32, 1, 0xff];
    let mut frame = (body.len() as u32).to_be_bytes().to_vec();
    frame.extend(body);
    dev.send_raw(&frame).await;
    assert_eq!(dev.recv().await, None, "the connection is closed");
    assert!(matches!(client.status().await, Err(CastError::Protocol(_))));
}

// ---- requests ----

// ports castv2.rs `replies_go_to_the_request_with_their_request_id`
#[tokio::test]
async fn replies_go_to_the_request_with_their_request_id() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let mut rx = client.subscribe(&[NS_RECEIVER]);
    let (first, second, ()) = tokio::join!(client.running("ABCDEF12"), client.status(), async {
        let (_, a) = dev.recv_on(NS_RECEIVER).await;
        let (_, b) = dev.recv_on(NS_RECEIVER).await;
        // id 0 (a broadcast) and an unknown id answer nobody: they go to subscribers
        dev.send(RECEIVER, NS_RECEIVER, &dmr_only(&json!(0))).await;
        dev.send(RECEIVER, NS_RECEIVER, &dmr_only(&json!(99))).await;
        // answered in reverse order; `a` carries both apps, `b` only the receiver
        dev.send(RECEIVER, NS_RECEIVER, &dmr_only(&b["requestId"]))
            .await;
        dev.send(RECEIVER, NS_RECEIVER, &both(&a["requestId"]))
            .await;
    });
    assert_eq!(first.unwrap(), Some(app()));
    assert_eq!(second.unwrap().len(), 1);
    assert_eq!(rx.recv().await.unwrap().json["requestId"], 0);
    assert_eq!(rx.recv().await.unwrap().json["requestId"], 99);
}

// ports 8.7 `no_reply_is_a_timeout`
#[tokio::test]
async fn no_reply_is_a_timeout() {
    // 2 s: the first request waits it out; the second, answered at once, has slack under load
    let (client, mut dev) = connected(Duration::from_secs(2), NO_PING).await;
    let (status, ()) = tokio::join!(client.status(), async {
        dev.recv_on(NS_RECEIVER).await;
    });
    assert_eq!(status, Err(CastError::Timeout));
    // a late reply to the timed-out request is dropped; the connection still works
    dev.send(RECEIVER, NS_RECEIVER, &both(&json!(1))).await;
    let (status, ()) = tokio::join!(client.status(), async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        dev.send(RECEIVER, NS_RECEIVER, &both(&v["requestId"]))
            .await;
    });
    assert_eq!(status.unwrap().len(), 2);
}

// ports 8.7 `a_dropped_or_timed_out_request_leaves_no_waiter`
#[tokio::test]
async fn a_dropped_or_timed_out_request_leaves_no_waiter() {
    let (client, mut dev) = connected(Duration::from_secs(1), NO_PING).await;
    let dropped = tokio::time::timeout(Duration::from_millis(50), client.status()).await;
    assert!(dropped.is_err(), "the outer timeout dropped the request");
    assert_eq!(client.pending_requests(), 0);
    let (_, v) = dev.recv_on(NS_RECEIVER).await;
    assert_eq!(v["requestId"], 1, "the dropped request went out");
    let (status, ()) = tokio::join!(client.status(), async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        assert_eq!(v["requestId"], 2);
    });
    assert_eq!(status, Err(CastError::Timeout));
    assert_eq!(client.pending_requests(), 0);
}

// ports 8.7 `a_colliding_request_id_on_another_namespace_goes_to_subscribers`
#[tokio::test]
async fn a_colliding_request_id_on_another_namespace_goes_to_subscribers() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let mut rx = client.subscribe(&[NS_TEST]);
    let (status, ()) = tokio::join!(client.status(), async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        let collide = json!({ "type": "ready", "requestId": v["requestId"] });
        dev.send("transport-1", NS_TEST, &collide).await;
        dev.send(RECEIVER, NS_RECEIVER, &both(&v["requestId"]))
            .await;
    });
    assert_eq!(status.unwrap().len(), 2);
    assert_eq!(rx.recv().await.unwrap().json["type"], "ready");
}

// ---- receiver namespace ----

// ports 8.7 `launch_returns_the_session_and_transport_from_the_status`
#[tokio::test]
async fn launch_returns_the_session_and_transport_from_the_status() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let (launched, first_id) = tokio::join!(client.launch("ABCDEF12"), async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        assert_eq!(v["type"], "GET_STATUS");
        dev.send(RECEIVER, NS_RECEIVER, &dmr_only(&v["requestId"]))
            .await;
        let (m, v) = dev.recv_on(NS_RECEIVER).await;
        assert_eq!(m.destination_id, RECEIVER);
        assert_eq!(
            (v["type"].as_str(), v["appId"].as_str()),
            (Some("LAUNCH"), Some("ABCDEF12"))
        );
        dev.send(RECEIVER, NS_RECEIVER, &both(&v["requestId"]))
            .await;
        v["requestId"].as_u64().unwrap()
    });
    assert_eq!(launched.unwrap(), app());

    let (running, ()) = tokio::join!(client.running(DEFAULT_MEDIA_RECEIVER), async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        assert_eq!(v["type"], "GET_STATUS");
        assert!(
            v["requestId"].as_u64().unwrap() > first_id,
            "requestIds increase"
        );
        dev.send(RECEIVER, NS_RECEIVER, &both(&v["requestId"]))
            .await;
    });
    assert_eq!(running.unwrap().unwrap().transport_id, "t-dmr");

    let (stopped, ()) = tokio::join!(client.stop("session-1"), async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        assert_eq!(
            (v["type"].as_str(), v["sessionId"].as_str()),
            (Some("STOP"), Some("session-1"))
        );
        let empty = json!({ "type": "RECEIVER_STATUS", "requestId": v["requestId"], "status": {} });
        dev.send(RECEIVER, NS_RECEIVER, &empty).await;
    });
    stopped.unwrap();
}

// new (Testing AC1: `launch` of a running app returns it without LAUNCH)
#[tokio::test]
async fn launching_a_running_app_sends_no_launch() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let (launched, ()) = tokio::join!(client.launch(DEFAULT_MEDIA_RECEIVER), async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        assert_eq!(v["type"], "GET_STATUS");
        dev.send(RECEIVER, NS_RECEIVER, &dmr_only(&v["requestId"]))
            .await;
    });
    assert_eq!(launched.unwrap().session_id, "s-dmr");
    // a later round trip: had a LAUNCH been sent, it would be recorded before this
    let (status, ()) = tokio::join!(client.status(), async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        dev.send(RECEIVER, NS_RECEIVER, &both(&v["requestId"]))
            .await;
    });
    status.unwrap();
    let launches = dev
        .sent
        .iter()
        .filter(|m| m.payload.as_deref().unwrap_or("").contains("LAUNCH"))
        .count();
    assert_eq!(launches, 0);
}

// ports 8.7 `launch_error_is_a_launch_failure`
#[tokio::test]
async fn launch_error_is_a_launch_failure() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let (launched, ()) = tokio::join!(client.launch("ABCDEF12"), async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        dev.send(RECEIVER, NS_RECEIVER, &dmr_only(&v["requestId"]))
            .await;
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        let err =
            json!({ "type": "LAUNCH_ERROR", "requestId": v["requestId"], "reason": "NOT_FOUND" });
        dev.send(RECEIVER, NS_RECEIVER, &err).await;
    });
    assert_eq!(launched, Err(CastError::Launch("NOT_FOUND".into())));
}

// ports 8.7 `a_launch_error_without_a_reason_names_its_type`
#[tokio::test]
async fn a_launch_error_without_a_reason_names_its_type() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let (launched, ()) = tokio::join!(client.launch("ABCDEF12"), async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        dev.send(RECEIVER, NS_RECEIVER, &dmr_only(&v["requestId"]))
            .await;
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        dev.send(
            RECEIVER,
            NS_RECEIVER,
            &error_reply(&v["requestId"], "LAUNCH_ERROR"),
        )
        .await;
    });
    assert_eq!(launched, Err(CastError::Launch("LAUNCH_ERROR".into())));
}

// ports 8.7 `launch_polls_the_status_until_the_app_is_listed`
#[tokio::test]
async fn launch_polls_the_status_until_the_app_is_listed() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let (launched, ()) = tokio::join!(client.launch("ABCDEF12"), async {
        for kind in ["GET_STATUS", "LAUNCH"] {
            let (_, v) = dev.recv_on(NS_RECEIVER).await;
            assert_eq!(v["type"], kind);
            dev.send(RECEIVER, NS_RECEIVER, &dmr_only(&v["requestId"]))
                .await;
        }
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        assert_eq!(v["type"], "GET_STATUS");
        dev.send(RECEIVER, NS_RECEIVER, &both(&v["requestId"]))
            .await;
    });
    assert_eq!(launched.unwrap(), app());
}

// ports 8.7 `an_app_never_listed_times_out_within_one_deadline`
#[tokio::test]
async fn an_app_never_listed_times_out_within_one_deadline() {
    let t = Duration::from_secs(1);
    let (client, mut dev) = connected(t, NO_PING).await;
    let started = std::time::Instant::now();
    let device = async {
        loop {
            let (_, v) = dev.recv_on(NS_RECEIVER).await;
            assert!(v["type"] == "LAUNCH" || v["type"] == "GET_STATUS", "{v}");
            dev.send(RECEIVER, NS_RECEIVER, &dmr_only(&v["requestId"]))
                .await;
        }
    };
    let launched = tokio::select! {
        r = client.launch("ABCDEF12") => r,
        () = device => unreachable!(),
    };
    assert_eq!(launched, Err(CastError::Timeout));
    // one deadline: t, plus scheduling slack (each poll used to get its own t)
    assert!(
        started.elapsed() < t + Duration::from_millis(900),
        "{:?}",
        started.elapsed()
    );
}

// ports 8.7 `close_from_the_platform_receiver_is_gone`
#[tokio::test]
async fn close_from_the_platform_receiver_is_gone() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let (status, ()) = tokio::join!(client.status(), async {
        dev.recv_on(NS_RECEIVER).await;
        dev.send(RECEIVER, NS_CONNECTION, &json!({ "type": "CLOSE" }))
            .await;
    });
    assert_eq!(status, Err(CastError::Gone));
    assert_eq!(dev.recv().await, None, "the connection is closed");
}

// ---- media namespace ----

// ports 8.7 `load_sends_the_fields_and_parses_the_media_status`
#[tokio::test]
async fn load_sends_the_fields_and_parses_the_media_status() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let a = app();
    let req = LoadRequest {
        content_id: "http://10.0.0.2:8080/hls/1/index.m3u8".into(),
        content_type: "application/x-mpegURL".into(),
        title: "A film".into(),
        current_time: 42.0,
        autoplay: true,
        hls_segment_format: Some("fmp4".into()),
        hls_video_segment_format: Some("fmp4".into()),
        tracks: vec![TextTrack {
            id: 1,
            url: "http://10.0.0.2:8080/subs/1.vtt".into(),
            name: "English".into(),
            language: "en".into(),
        }],
        active_track_ids: vec![1],
    };
    let (loaded, ()) = tokio::join!(client.load(&a, &req), async {
        let (m, v) = dev.recv_on(NS_CONNECTION).await;
        assert_eq!(
            (m.destination_id.as_str(), v["type"].as_str()),
            ("transport-1", Some("CONNECT"))
        );
        let (m, v) = dev.recv_on(NS_MEDIA).await;
        assert_eq!(m.destination_id, "transport-1");
        assert_eq!(v["type"], "LOAD");
        assert_eq!(v["sessionId"], "session-1");
        assert_eq!(v["currentTime"], 42.0);
        assert_eq!(v["autoplay"], true);
        assert_eq!(v["activeTrackIds"], json!([1]));
        let media = &v["media"];
        assert_eq!(media["contentId"], "http://10.0.0.2:8080/hls/1/index.m3u8");
        assert_eq!(media["contentType"], "application/x-mpegURL");
        assert_eq!(media["streamType"], "BUFFERED");
        assert_eq!(media["metadata"]["title"], "A film");
        assert_eq!(media["hlsSegmentFormat"], "fmp4");
        assert_eq!(media["hlsVideoSegmentFormat"], "fmp4");
        let track = &media["tracks"][0];
        assert_eq!(
            (track["trackId"].as_u64(), track["type"].as_str()),
            (Some(1), Some("TEXT"))
        );
        assert_eq!(track["trackContentType"], "text/vtt");
        assert_eq!(track["trackContentId"], "http://10.0.0.2:8080/subs/1.vtt");
        assert_eq!(
            (track["name"].as_str(), track["language"].as_str()),
            (Some("English"), Some("en"))
        );
        dev.send(
            "transport-1",
            NS_MEDIA,
            &media_reply(&v["requestId"], "PLAYING"),
        )
        .await;
    });
    let s = loaded.unwrap().unwrap();
    assert_eq!(
        (
            s.media_session_id,
            s.player_state.as_str(),
            s.current_time,
            s.duration
        ),
        (7, "PLAYING", 12.5, Some(3600.0))
    );

    // unset: no HLS fields; the transport is already connected
    let plain = LoadRequest {
        content_id: "http://10.0.0.2:8080/x.mp4".into(),
        content_type: "video/mp4".into(),
        ..LoadRequest::default()
    };
    let (loaded, ()) = tokio::join!(client.load(&a, &plain), async {
        let m = dev.recv().await.unwrap();
        assert_eq!(m.namespace, NS_MEDIA, "no second CONNECT");
        let v: Value = serde_json::from_str(m.payload.as_deref().unwrap()).unwrap();
        assert!(v["media"].get("hlsSegmentFormat").is_none());
        assert!(v["media"].get("hlsVideoSegmentFormat").is_none());
        assert!(v["media"].get("tracks").is_none());
        assert!(v.get("activeTrackIds").is_none());
        dev.send(
            "transport-1",
            NS_MEDIA,
            &media_reply(&v["requestId"], "BUFFERING"),
        )
        .await;
    });
    assert_eq!(loaded.unwrap().unwrap().player_state, "BUFFERING");
}

// new (Testing AC2: a `LOAD_FAILED` reply is `Protocol` and the client stays usable)
#[tokio::test]
async fn load_failed_is_a_protocol_error_and_the_client_stays_usable() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let a = app();
    let req = LoadRequest {
        content_id: "http://10.0.0.2:8080/x.mp4".into(),
        content_type: "video/mp4".into(),
        ..LoadRequest::default()
    };
    let (loaded, ()) = tokio::join!(client.load(&a, &req), async {
        let (_, v) = dev.recv_on(NS_MEDIA).await;
        dev.send(
            "transport-1",
            NS_MEDIA,
            &error_reply(&v["requestId"], "LOAD_FAILED"),
        )
        .await;
    });
    match loaded {
        Err(CastError::Protocol(why)) => assert!(why.contains("LOAD_FAILED"), "{why}"),
        other => panic!("{other:?}"),
    }
    let (status, ()) = tokio::join!(client.status(), async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        dev.send(RECEIVER, NS_RECEIVER, &both(&v["requestId"]))
            .await;
    });
    assert_eq!(status.unwrap().len(), 2);
}

// ports 8.7 `media_commands_return_the_parsed_status`
#[tokio::test]
async fn media_commands_return_the_parsed_status() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let a = app();
    let (s, ()) = tokio::join!(client.media_status(&a), async {
        dev.recv_on(NS_CONNECTION).await;
        let (_, v) = dev.recv_on(NS_MEDIA).await;
        assert_eq!(v["type"], "GET_STATUS");
        dev.send(
            "transport-1",
            NS_MEDIA,
            &media_reply(&v["requestId"], "PLAYING"),
        )
        .await;
    });
    assert_eq!(s.unwrap().unwrap().current_time, 12.5);

    let (s, ()) = tokio::join!(client.seek(&a, 7, 99.5), async {
        let (_, v) = dev.recv_on(NS_MEDIA).await;
        assert_eq!(
            (v["type"].as_str(), v["mediaSessionId"].as_i64()),
            (Some("SEEK"), Some(7))
        );
        assert_eq!(v["currentTime"], 99.5);
        dev.send(
            "transport-1",
            NS_MEDIA,
            &media_reply(&v["requestId"], "BUFFERING"),
        )
        .await;
    });
    assert_eq!(s.unwrap().unwrap().player_state, "BUFFERING");

    for (kind, state) in [("PAUSE", "PAUSED"), ("PLAY", "PLAYING"), ("STOP", "IDLE")] {
        let call = async {
            match kind {
                "PAUSE" => client.pause(&a, 7).await,
                "PLAY" => client.play(&a, 7).await,
                _ => client.stop_media(&a, 7).await,
            }
        };
        let (s, ()) = tokio::join!(call, async {
            let (m, v) = dev.recv_on(NS_MEDIA).await;
            assert_eq!(m.destination_id, "transport-1");
            assert_eq!(
                (v["type"].as_str(), v["mediaSessionId"].as_i64()),
                (Some(kind), Some(7))
            );
            let idle = (state == "IDLE").then_some("CANCELLED");
            let r = media_status(&v["requestId"], state, 12.5, 3600.0, idle);
            dev.send("transport-1", NS_MEDIA, &r).await;
        });
        let s = s.unwrap().unwrap();
        assert_eq!(s.player_state, state);
        if state == "IDLE" {
            assert_eq!(s.idle_reason.as_deref(), Some("CANCELLED"));
        }
    }

    let (s, ()) = tokio::join!(client.media_status(&a), async {
        let (_, v) = dev.recv_on(NS_MEDIA).await;
        let failed = json!({ "type": "INVALID_REQUEST", "requestId": v["requestId"], "reason": "INVALID_COMMAND" });
        dev.send("transport-1", NS_MEDIA, &failed).await;
    });
    assert!(matches!(s, Err(CastError::Protocol(_))), "{s:?}");
}

// ports 8.7 `concurrent_media_calls_send_one_connect_first`
#[tokio::test]
async fn concurrent_media_calls_send_one_connect_first() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let a = app();
    let (s1, s2, ()) = tokio::join!(client.media_status(&a), client.media_status(&a), async {
        let m = dev.recv().await.unwrap();
        assert_eq!(
            (m.namespace.as_str(), m.destination_id.as_str()),
            (NS_CONNECTION, "transport-1")
        );
        for _ in 0..2 {
            let m = dev.recv().await.unwrap();
            assert_eq!(m.namespace, NS_MEDIA, "only one CONNECT, before both");
            let v: Value = serde_json::from_str(m.payload.as_deref().unwrap()).unwrap();
            dev.send(
                "transport-1",
                NS_MEDIA,
                &media_reply(&v["requestId"], "PLAYING"),
            )
            .await;
        }
    });
    assert!(s1.unwrap().is_some() && s2.unwrap().is_some());
}

// ports 8.7 `a_close_from_an_app_transport_makes_the_next_call_connect_again`
#[tokio::test]
async fn a_close_from_an_app_transport_makes_the_next_call_connect_again() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let a = app();
    for round in 0..2 {
        let (s, ()) = tokio::join!(client.media_status(&a), async {
            let m = dev.recv().await.unwrap();
            assert_eq!(
                (m.namespace.as_str(), m.destination_id.as_str()),
                (NS_CONNECTION, "transport-1"),
                "round {round}: CONNECT first"
            );
            let (_, v) = dev.recv_on(NS_MEDIA).await;
            dev.send(
                "transport-1",
                NS_MEDIA,
                &media_reply(&v["requestId"], "PLAYING"),
            )
            .await;
        });
        s.unwrap();
        dev.send("transport-1", NS_CONNECTION, &json!({ "type": "CLOSE" }))
            .await;
        // a round trip after the CLOSE: the reader has handled it once this answers
        let (st, ()) = tokio::join!(client.status(), async {
            let (_, v) = dev.recv_on(NS_RECEIVER).await;
            dev.send(RECEIVER, NS_RECEIVER, &both(&v["requestId"]))
                .await;
        });
        st.unwrap();
    }
}

// ---- subscriptions ----

// ports 8.7 `custom_messages_are_sent_and_subscribed_and_malformed_json_is_dropped`
#[tokio::test]
async fn custom_messages_are_sent_and_subscribed_and_malformed_json_is_dropped() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let a = app();
    let mut rx = client.subscribe(&[NS_TEST]);

    client
        .send(&a, NS_TEST, &json!({ "type": "key", "key": "abc" }))
        .await
        .unwrap();
    let m = dev.recv().await.unwrap();
    assert_eq!(
        (m.namespace.as_str(), m.destination_id.as_str()),
        (NS_CONNECTION, "transport-1")
    );
    let (m, v) = dev.recv_on(NS_TEST).await;
    assert_eq!(m.destination_id, "transport-1");
    assert_eq!(v, json!({ "type": "key", "key": "abc" }));

    dev.send("transport-1", NS_TEST, &json!({ "type": "ready" }))
        .await;
    dev.send_payload("transport-1", NS_TEST, "{not json").await;
    dev.send(
        "transport-1",
        "urn:x-cast:other",
        &json!({ "type": "unsubscribed" }),
    )
    .await;
    dev.send("transport-1", NS_TEST, &json!({ "type": "ended" }))
        .await;
    let first = rx.recv().await.unwrap();
    assert_eq!(
        (first.namespace.as_str(), first.source_id.as_str()),
        (NS_TEST, "transport-1")
    );
    assert_eq!(first.json["type"], "ready");
    assert_eq!(rx.recv().await.unwrap().json["type"], "ended");

    drop(client);
    assert_eq!(rx.recv().await, None, "the stream ends with the connection");
}

// new (AC3: unsolicited MEDIA_STATUS and RECEIVER_STATUS reach their subscribers)
#[tokio::test]
async fn unsolicited_statuses_reach_media_and_receiver_subscribers() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let mut media = client.subscribe(&[NS_MEDIA]);
    let mut receiver = client.subscribe(&[NS_RECEIVER]);
    let finished = media_status(&json!(0), "IDLE", 0.0, 3600.0, Some("FINISHED"));
    dev.send("transport-1", NS_MEDIA, &finished).await;
    dev.send(RECEIVER, NS_RECEIVER, &dmr_only(&json!(0))).await;
    let m = media.recv().await.unwrap();
    assert_eq!(
        (m.namespace.as_str(), m.source_id.as_str()),
        (NS_MEDIA, "transport-1")
    );
    assert_eq!(m.json["status"][0]["idleReason"], "FINISHED");
    let r = receiver.recv().await.unwrap();
    assert_eq!(r.namespace, NS_RECEIVER);
    assert_eq!(
        r.json["status"]["applications"][0]["appId"],
        DEFAULT_MEDIA_RECEIVER
    );
    // each sees only its own namespace
    assert!(media.try_recv().is_err() && receiver.try_recv().is_err());
}

// new (review: a `send` that returned Ok is written even if the client is dropped at once)
#[tokio::test]
async fn a_send_right_before_the_drop_reaches_the_device() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let bye = json!({ "type": "bye" });
    client.send(&app(), NS_TEST, &bye).await.unwrap();
    drop(client);
    let (_, v) = dev.recv_on(NS_TEST).await;
    assert_eq!(v, bye);
    assert_eq!(
        dev.recv().await,
        None,
        "dropping the client closes the connection"
    );
}

// new (review: JSON would send a NaN time as `null`)
#[tokio::test]
async fn non_finite_times_are_refused_before_sending() {
    let (client, _dev) = connected(T, NO_PING).await;
    let a = app();
    let r = client.seek(&a, 7, f64::NAN).await;
    assert!(matches!(r, Err(CastError::Protocol(_))), "{r:?}");
    let req = LoadRequest {
        current_time: f64::INFINITY,
        ..LoadRequest::default()
    };
    let r = client.load(&a, &req).await;
    assert!(matches!(r, Err(CastError::Protocol(_))), "{r:?}");
}

// ports 8.7 `an_oversized_send_fails_alone_and_the_connection_stays_up`
#[tokio::test]
async fn an_oversized_send_fails_alone_and_the_connection_stays_up() {
    let (client, mut dev) = connected(T, NO_PING).await;
    let a = app();
    let big = json!({ "type": "blob", "pad": "x".repeat(70 * 1024) });
    let r = client.send(&a, NS_TEST, &big).await;
    assert!(matches!(r, Err(CastError::Protocol(_))), "{r:?}");
    let (status, ()) = tokio::join!(client.status(), async {
        let (_, v) = dev.recv_on(NS_RECEIVER).await;
        dev.send(RECEIVER, NS_RECEIVER, &both(&v["requestId"]))
            .await;
    });
    assert_eq!(status.unwrap().len(), 2);
}

// ports 8.7 `subscribing_after_close_ends_at_once`
#[tokio::test]
async fn subscribing_after_close_ends_at_once() {
    let (client, mut dev) = connected(T, NO_PING).await;
    dev.send(RECEIVER, NS_CONNECTION, &json!({ "type": "CLOSE" }))
        .await;
    assert_eq!(dev.recv().await, None);
    assert_eq!(client.status().await, Err(CastError::Gone));
    let mut rx = client.subscribe(&[NS_TEST]);
    assert_eq!(rx.recv().await, None);
}

// ---- AC6 ----

// new (AC6: the module prints nothing and names no castiron item)
#[test]
fn the_module_prints_nothing_and_is_not_castiron_specific() {
    let src = include_str!("../src/castv2.rs");
    for banned in ["println!", "print!", "dbg!", "tracing", "log::"] {
        assert!(!src.contains(banned), "src/castv2.rs uses {banned}");
    }
    assert!(
        !src.to_lowercase().contains("castiron"),
        "src/castv2.rs names castiron"
    );
}

#[test]
fn the_production_ping_interval_is_5_s() {
    // AC1: "a ping every 5 s"; every other test pings through `connect_with`
    assert_eq!(castv2::PING_INTERVAL, Duration::from_secs(5));
}
