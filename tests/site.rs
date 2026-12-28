// SPDX-License-Identifier: MIT OR Apache-2.0

//! cast_site (17.12): a web page on the TV through the DashCast app.
//!
//! Library-level tests drive `batt::site` against a `CastFake`; binary tests run
//! `batt -d 127.0.0.1 cast_site ...` against a scripted fake. Never the LAN.

mod support;

use batt::castv2::{self, CastClient, NS_CONNECTION, NS_RECEIVER, RECEIVER, SENDER};
use batt::site::{self, DASHCAST_APP, DASHCAST_NS};
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::net::TcpListener;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use support::fake_device::{CastFake, FakeConn};
use tokio::io::AsyncWriteExt;

/// Every test body is bounded by this: a test that takes longer is a hang, not a pass.
const T: Duration = Duration::from_secs(5);
/// How long the fake waits for the client's next message before failing the test.
const NO_PING: Duration = Duration::from_secs(60);
/// The injected ready wait for AC4: short so the test does not take 30 s.
const SHORT: Duration = Duration::from_millis(200);
const DASHCAST_SESSION: &str = "s-dash";
const DASHCAST_TRANSPORT: &str = "t-dash";

/// Runs `f`, failing the test instead of hanging if it takes longer than `T`.
async fn within(f: impl Future<Output = ()>) {
    tokio::time::timeout(T, f)
        .await
        .expect("test body exceeded its time bound")
}

/// A connected client and the fake's side, past the client's `CONNECT` to `receiver-0`.
async fn connected() -> (CastClient, FakeConn) {
    let fake = CastFake::start().await;
    let addr = fake.addr();
    let (client, mut dev) =
        tokio::join!(CastClient::connect_with(&addr, T, NO_PING), fake.accept(),);
    let (m, v) = dev.recv_on(NS_CONNECTION).await;
    assert_eq!(v["type"], "CONNECT");
    assert_eq!(
        (m.source_id.as_str(), m.destination_id.as_str()),
        (SENDER, RECEIVER)
    );
    (client.unwrap(), dev)
}

/// The port the fake is listening on.
fn port(fake: &Arc<CastFake>) -> u16 {
    fake.addr().rsplit_once(':').unwrap().1.parse().unwrap()
}

/// A DashCast app entry with the given status text.
fn dash_app(status_text: &str) -> Value {
    json!({
        "appId": DASHCAST_APP,
        "sessionId": DASHCAST_SESSION,
        "transportId": DASHCAST_TRANSPORT,
        "statusText": status_text,
    })
}

/// A `RECEIVER_STATUS` answering `request_id` that lists `apps`.
fn status_reply(request_id: &Value, apps: &[Value]) -> Value {
    json!({ "type": "RECEIVER_STATUS", "requestId": request_id, "status": { "applications": apps } })
}

/// Scripts one CastFake connection through a successful binary `cast_site` run: the
/// controller's `CONNECT` and status, `cast_site`'s `running()` and `launch()` `GET_STATUS`s,
/// the forced `LAUNCH`, the readiness push, and the dashcast load message.
async fn serve_success(mut conn: FakeConn, url: &str) -> FakeConn {
    // Controller::connect: `CONNECT` to receiver-0, then a `GET_STATUS` for its own
    // `receiver_status()`. `CONNECT` carries no `requestId`, so it gets no reply.
    let (m, v) = conn.recv_on(NS_CONNECTION).await;
    assert_eq!(v["type"], "CONNECT");
    assert_eq!(
        (m.source_id.as_str(), m.destination_id.as_str()),
        (SENDER, RECEIVER)
    );
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "GET_STATUS");
    conn.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
        .await;
    // cast_site: `running()` is not running DashCast yet
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "GET_STATUS");
    conn.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
        .await;
    // `launch()`: still not running, so it sends `LAUNCH`
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "GET_STATUS");
    conn.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
        .await;
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "LAUNCH");
    assert_eq!(v["appId"], DASHCAST_APP);
    conn.send(
        RECEIVER,
        NS_RECEIVER,
        &status_reply(&v["requestId"], &[dash_app("Application is starting")]),
    )
    .await;
    // readiness: an unsolicited `RECEIVER_STATUS` with statusText `Application ready`
    conn.send(
        RECEIVER,
        NS_RECEIVER,
        &status_reply(&json!(0), &[dash_app("Application ready")]),
    )
    .await;
    // the load message on DashCast's namespace, to its transport. The namespace is written out:
    // the constant would agree with itself, right or wrong.
    let (m, v) = conn.recv_on("urn:x-cast:com.madmod.dashcast").await;
    assert_eq!(m.destination_id, DASHCAST_TRANSPORT);
    assert_eq!(
        v,
        json!({ "url": url, "force": true, "reload": false, "reload_time": 0 })
    );
    conn
}

/// `batt -d 127.0.0.1 <args>` against the device on `port`, with optional piped stdin.
async fn batt(port: u16, args: &[&str], stdin: Option<&str>) -> Run {
    let home = tempfile::tempdir().unwrap();
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_batt"));
    cmd.args(["-d", "127.0.0.1"])
        .args(args)
        .current_dir(home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .env("HOME", home.path())
        .env("APPDATA", home.path())
        .env("BATT_CAST_PORT", port.to_string());
    cmd.stdin(match stdin {
        Some(_) => Stdio::piped(),
        None => Stdio::null(),
    });
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    if let Some(text) = stdin {
        let mut writer = child.stdin.take().unwrap();
        writer.write_all(text.as_bytes()).await.unwrap();
        drop(writer); // EOF: the URL reader reaches the end of its input
    }
    let out = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
        .await
        .expect("batt did not end")
        .unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    Run {
        code: out.status.code().unwrap(),
        stdout: text(out.stdout),
        stderr: text(out.stderr),
    }
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

/// A port where nothing answers Cast, and a check that nobody connected to it.
struct Untouched(TcpListener);

impl Untouched {
    fn new() -> Untouched {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        Untouched(l)
    }
    fn port(&self) -> u16 {
        self.0.local_addr().unwrap().port()
    }
    fn assert_untouched(&self) {
        let e = self.0.accept().map(|_| ()).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::WouldBlock, "the device was contacted");
    }
}

/// Script one successful `cast_site` run on the controller's connection of a binary run:
/// the binary's TCP probe of 127.0.0.1 connects first and hangs up on the TLS handshake, so
/// its accept panics inside `CastFake::accept` and ends that task (harmless). Sacrifice one
/// accept to the probe, then script the controller's connection.
async fn controller_conn(fake: Arc<CastFake>, url: &str) -> FakeConn {
    let probe = tokio::spawn({
        let fake = Arc::clone(&fake);
        async move {
            let _ = fake.accept().await;
        }
    });
    let _ = probe.await;
    let conn = fake.accept().await;
    serve_success(conn, url).await
}

/// Script a binary run whose forced relaunch STOP is refused with `INVALID_COMMAND`.
async fn controller_conn_stop_error(fake: Arc<CastFake>) -> FakeConn {
    let probe = tokio::spawn({
        let fake = Arc::clone(&fake);
        async move {
            let _ = fake.accept().await;
        }
    });
    let _ = probe.await;
    let mut conn = fake.accept().await;
    // Controller::connect: `CONNECT` to receiver-0, then its `GET_STATUS`.
    let (_, v) = conn.recv_on(NS_CONNECTION).await;
    assert_eq!(v["type"], "CONNECT");
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "GET_STATUS");
    conn.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
        .await;
    // cast_site: `running()` sees DashCast already running.
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "GET_STATUS");
    conn.send(
        RECEIVER,
        NS_RECEIVER,
        &status_reply(&v["requestId"], &[dash_app("Application is starting")]),
    )
    .await;
    // STOP is refused for a reason other than the session already being gone.
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "STOP");
    conn.send(
        RECEIVER,
        NS_RECEIVER,
        &json!({
            "type": "INVALID_REQUEST",
            "requestId": v["requestId"],
            "reason": "INVALID_COMMAND",
        }),
    )
    .await;
    conn
}

// AC1: launch DashCast, wait for `Application ready`, then send the load message. The recorded
// sequence is `CONNECT`, `LAUNCH 84912283`, `CONNECT` to the app transport, one dashcast
// message with the exact body.
#[tokio::test]
async fn ac1_cast_site_sends_load_after_ready() {
    within(async {
        let (client, mut dev) = connected().await;
        let url = "https://example.org/";
        let (result, ()) = tokio::join!(site::cast_site(&client, url, T), async {
            // `running()`: DashCast is not running yet
            let (_, v) = dev.recv_on(NS_RECEIVER).await;
            assert_eq!(v["type"], "GET_STATUS");
            dev.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
                .await;
            // `launch()`: still not running -> `LAUNCH`
            let (_, v) = dev.recv_on(NS_RECEIVER).await;
            assert_eq!(v["type"], "GET_STATUS");
            dev.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
                .await;
            let (_, v) = dev.recv_on(NS_RECEIVER).await;
            assert_eq!(v["type"], "LAUNCH");
            assert_eq!(v["appId"], DASHCAST_APP);
            dev.send(
                RECEIVER,
                NS_RECEIVER,
                &status_reply(&v["requestId"], &[dash_app("Application is starting")]),
            )
            .await;
            // readiness: an unsolicited `RECEIVER_STATUS` with statusText `Application ready`
            dev.send(
                RECEIVER,
                NS_RECEIVER,
                &status_reply(&json!(0), &[dash_app("Application ready")]),
            )
            .await;
            // the load message on DashCast's namespace, to its transport
            let (m, v) = dev.recv_on(DASHCAST_NS).await;
            assert_eq!(m.destination_id, DASHCAST_TRANSPORT);
            assert_eq!(m.source_id, SENDER);
            assert_eq!(
                v,
                json!({ "url": url, "force": true, "reload": false, "reload_time": 0 })
            );
        });
        result.unwrap();
        // AC6: no Default Media Receiver launch
        assert!(
            dev.sent.iter().all(|m| m
                .payload
                .as_deref()
                .unwrap_or("")
                .find("CC1AD845")
                .is_none()),
            "{:?}",
            dev.sent
        );
        // AC1 recorded sequence: one `LAUNCH` for DashCast, after the initial `CONNECT`
        let launches: Vec<&castv2::CastMessage> = dev
            .sent
            .iter()
            .filter(|m| m.namespace == NS_RECEIVER)
            .filter_map(|m| {
                let v: Value = serde_json::from_str(m.payload.as_deref().unwrap()).ok()?;
                (v["type"] == "LAUNCH").then_some(m)
            })
            .collect();
        assert_eq!(launches.len(), 1);
        assert_eq!(
            serde_json::from_str::<Value>(launches[0].payload.as_deref().unwrap()).unwrap()["appId"]
                .as_str(),
            Some(DASHCAST_APP)
        );
        // AC1 recorded sequence: `CONNECT`, `LAUNCH 84912283`, `CONNECT` to the app
        // transport, exactly one dashcast message with the exact body
        let kinds: Vec<(&str, Option<String>)> = dev
            .sent
            .iter()
            .map(|m| {
                let t = m
                    .payload
                    .as_deref()
                    .and_then(|p| serde_json::from_str::<Value>(p).ok())
                    .and_then(|v| v["type"].as_str().map(str::to_owned));
                (m.namespace.as_str(), t)
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                (NS_CONNECTION, Some("CONNECT".to_owned())), // the controller's `CONNECT` to receiver-0
                (NS_RECEIVER, Some("GET_STATUS".to_owned())), // `running()`: DashCast not running yet
                (NS_RECEIVER, Some("GET_STATUS".to_owned())), // `launch()`: still not running
                (NS_RECEIVER, Some("LAUNCH".to_owned())),     // the forced relaunch
                (NS_CONNECTION, Some("CONNECT".to_owned())),  // `send` joins the app transport
                (DASHCAST_NS, None),                          // the load message carries no `type`
            ]
        );
        assert_eq!(dev.sent[4].destination_id, DASHCAST_TRANSPORT); // the app transport
        assert_eq!(
            dev.sent
                .iter()
                .filter(|m| m.namespace == DASHCAST_NS)
                .count(),
            1,
            "exactly one dashcast message"
        );
    })
    .await;
}

/// Whether a sent message's JSON payload has the given `type`.
fn is_type(m: &castv2::CastMessage, kind: &str) -> bool {
    matches!(
        m.payload
            .as_deref()
            .and_then(|p| serde_json::from_str::<Value>(p).ok()),
        Some(payload) if payload["type"].as_str() == Some(kind)
    )
}

// AC1 (binary): stdout is exactly the `Casting ...` line, exit 0, no DMR launch, no STOP
// (DashCast was not running, so nothing to stop).
#[tokio::test]
async fn ac1_stdout_is_the_casting_line() {
    within(async {
        let fake = Arc::new(CastFake::start().await);
        let serve = tokio::spawn(controller_conn(Arc::clone(&fake), "https://example.org/"));
        let run = batt(port(&fake), &["cast_site", "https://example.org/"], None).await;

        let conn = serve.await.unwrap();
        assert_eq!(run.code, 0, "{}", run.stderr);
        assert_eq!(
            run.stdout, "Casting https://example.org/ on \"127.0.0.1\"...\n",
            "{}",
            run.stderr
        );
        assert!(
            conn.sent.iter().all(|m| !is_type(m, "STOP")),
            "no STOP when DashCast was not running: {:?}",
            conn.sent
        );
        assert!(
            conn.sent.iter().all(|m| m
                .payload
                .as_deref()
                .unwrap_or("")
                .find("CC1AD845")
                .is_none()),
            "{:?}",
            conn.sent
        );
        let launches: Vec<&castv2::CastMessage> = conn
            .sent
            .iter()
            .filter(|m| m.namespace == NS_RECEIVER)
            .filter_map(|m| {
                let v: Value = serde_json::from_str(m.payload.as_deref().unwrap()).ok()?;
                (v["type"] == "LAUNCH").then_some(m)
            })
            .collect();
        assert_eq!(launches.len(), 1);
        assert_eq!(
            serde_json::from_str::<Value>(launches[0].payload.as_deref().unwrap()).unwrap()["appId"]
                .as_str(),
            Some(DASHCAST_APP)
        );
    })
    .await;
}

// AC2: the URL message is sent only after the `Application ready` status; a fake that sends
// `Application is starting` first sees no DashCast message until the ready status. Asserted on
// message order in the fake's log, not wall time. Mutation: sending without waiting would put a
// DashCast message in the log before the ready push.
#[tokio::test]
async fn ac2_url_sent_after_ready() {
    within(async {
        let (client, mut dev) = connected().await;
        let url = "https://example.org/";
        let starting = dash_app("Application is starting");
        let (result, ()) = tokio::join!(site::cast_site(&client, url, T), async {
            // DashCast is running but not ready: `running()` sees it
            let (_, v) = dev.recv_on(NS_RECEIVER).await;
            assert_eq!(v["type"], "GET_STATUS");
            dev.send(
                RECEIVER,
                NS_RECEIVER,
                &status_reply(&v["requestId"], std::slice::from_ref(&starting)),
            )
            .await;
            // the forced relaunch: stop it, then launch
            let (_, v) = dev.recv_on(NS_RECEIVER).await;
            assert_eq!(v["type"], "STOP");
            assert_eq!(v["sessionId"], DASHCAST_SESSION);
            dev.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
                .await;
            let (_, v) = dev.recv_on(NS_RECEIVER).await;
            assert_eq!(v["type"], "GET_STATUS");
            dev.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
                .await;
            let (_, v) = dev.recv_on(NS_RECEIVER).await;
            assert_eq!(v["type"], "LAUNCH");
            assert_eq!(v["appId"], DASHCAST_APP);
            dev.send(
                RECEIVER,
                NS_RECEIVER,
                &status_reply(&v["requestId"], &[starting]),
            )
            .await;
            // the fake delays `Application ready` by 300 ms: no DashCast message yet
            tokio::time::sleep(Duration::from_millis(300)).await;
            // an early send would already be on the wire and readable now: it must not be there
            assert!(
                tokio::time::timeout(Duration::from_millis(100), dev.recv_on(DASHCAST_NS))
                    .await
                    .is_err(),
                "the URL message was sent before the app was ready: {:?}",
                dev.sent
            );
            // the device becomes ready: now the load message is sent
            dev.send(
                RECEIVER,
                NS_RECEIVER,
                &status_reply(&json!(0), &[dash_app("Application ready")]),
            )
            .await;
            let (m, v) = dev.recv_on(DASHCAST_NS).await;
            assert_eq!(m.destination_id, DASHCAST_TRANSPORT);
            assert_eq!(
                v,
                json!({ "url": url, "force": true, "reload": false, "reload_time": 0 })
            );
        });
        result.unwrap();
        let dashcast: Vec<&castv2::CastMessage> = dev
            .sent
            .iter()
            .filter(|m| m.namespace == DASHCAST_NS)
            .collect();
        assert_eq!(dashcast.len(), 1);
    })
    .await;
}

// AC3: DashCast is launched even when it is already the running app; the fake records a LAUNCH.
#[tokio::test]
async fn ac3_forced_relaunch_when_already_running() {
    within(async {
        let (client, mut dev) = connected().await;
        let running = dash_app("Application is starting");
        let (result, ()) = tokio::join!(
            site::cast_site(&client, "https://example.org/", T),
            async {
                // DashCast is already running
                let (_, v) = dev.recv_on(NS_RECEIVER).await;
                assert_eq!(v["type"], "GET_STATUS"); // `running()`
                dev.send(
                    RECEIVER,
                    NS_RECEIVER,
                    &status_reply(&v["requestId"], std::slice::from_ref(&running)),
                )
                .await;
                let (_, v) = dev.recv_on(NS_RECEIVER).await;
                assert_eq!(v["type"], "STOP"); // stop the running DashCast
                assert_eq!(v["sessionId"], DASHCAST_SESSION);
                dev.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[])).await;
                // `launch()`: not running now -> `LAUNCH`
                let (_, v) = dev.recv_on(NS_RECEIVER).await;
                assert_eq!(v["type"], "GET_STATUS");
                dev.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[])).await;
                let (_, v) = dev.recv_on(NS_RECEIVER).await;
                assert_eq!(v["type"], "LAUNCH");
                assert_eq!(v["appId"], DASHCAST_APP);
                dev.send(
                    RECEIVER,
                    NS_RECEIVER,
                    &status_reply(&v["requestId"], &[running]),
                )
                .await;
                // readiness
                dev.send(
                    RECEIVER,
                    NS_RECEIVER,
                    &status_reply(&json!(0), &[dash_app("Application ready")]),
                )
                .await;
                // the load message
                let (m, v) = dev.recv_on(DASHCAST_NS).await;
                assert_eq!(m.destination_id, DASHCAST_TRANSPORT);
                assert_eq!(
                    v,
                    json!({ "url": "https://example.org/", "force": true, "reload": false, "reload_time": 0 })
                );
            }
        );
        result.unwrap();
        let launches: Vec<&castv2::CastMessage> = dev
            .sent
            .iter()
            .filter(|m| m.namespace == NS_RECEIVER)
            .filter_map(|m| {
                let v: Value = serde_json::from_str(m.payload.as_deref().unwrap()).ok()?;
                (v["type"] == "LAUNCH").then_some(m)
            })
            .collect();
        assert_eq!(launches.len(), 1, "a fresh LAUNCH even though DashCast was already running");
        assert_eq!(
            serde_json::from_str::<Value>(launches[0].payload.as_deref().unwrap()).unwrap()["appId"]
                .as_str(),
            Some(DASHCAST_APP)
        );
    }).await;
}

// AC3: a failed STOP must not be swallowed; the run fails with the STOP error and never launches.
#[tokio::test]
async fn ac3_stop_failure_is_an_error() {
    within(async {
        let (client, mut dev) = connected().await;
        let running = dash_app("Application is starting");
        let (result, ()) =
            tokio::join!(site::cast_site(&client, "https://example.org/", T), async {
                // `running()` sees DashCast
                let (_, v) = dev.recv_on(NS_RECEIVER).await;
                assert_eq!(v["type"], "GET_STATUS");
                dev.send(
                    RECEIVER,
                    NS_RECEIVER,
                    &status_reply(&v["requestId"], &[running]),
                )
                .await;
                // the forced relaunch sends STOP, which the device rejects for a reason other
                // than the session already being gone
                let (_, v) = dev.recv_on(NS_RECEIVER).await;
                assert_eq!(v["type"], "STOP");
                dev.send(
                    RECEIVER,
                    NS_RECEIVER,
                    &json!({
                        "type": "INVALID_REQUEST",
                        "requestId": v["requestId"],
                        "reason": "INVALID_COMMAND",
                    }),
                )
                .await;
                // the error must end the run before `launch()` sends anything
                assert!(
                    tokio::time::timeout(Duration::from_millis(200), dev.recv_on(NS_RECEIVER))
                        .await
                        .is_err(),
                    "cast_site continued after a failed STOP: {:?}",
                    dev.sent
                );
            });
        let err = result.unwrap_err();
        assert!(
            matches!(err, site::SiteError::Cast(castv2::CastError::Protocol(_))),
            "{err:?}"
        );
        assert_eq!(
            err.to_string(),
            "Cast protocol error: INVALID_REQUEST reply: INVALID_COMMAND"
        );
    })
    .await;
}

// AC3 through the binary: a failed STOP is `Error: <message>.` and exit 1.
#[tokio::test]
async fn ac3_binary_stop_failure_exits_1() {
    within(async {
        let fake = Arc::new(CastFake::start().await);
        let serve = tokio::spawn(controller_conn_stop_error(Arc::clone(&fake)));
        let run = batt(port(&fake), &["cast_site", "https://example.org/"], None).await;

        let _conn = serve.await.unwrap();
        assert_eq!(run.code, 1, "{}", run.stderr);
        assert_eq!(
            run.stdout,
            "Casting https://example.org/ on \"127.0.0.1\"...\n"
        );
        assert_eq!(
            run.stderr,
            "Error: Cast protocol error: INVALID_REQUEST reply: INVALID_COMMAND.\n"
        );
    })
    .await;
}

/// Script one binary run where DashCast is already running: `running()` sees it, `cast_site`
/// stops it (STOP acknowledged), then `launch()` relaunches it, and the load message is sent
/// once `Application ready` is pushed. Verifies the load body and destination.
async fn controller_conn_running(fake: Arc<CastFake>, url: &str) -> FakeConn {
    let probe = tokio::spawn({
        let fake = Arc::clone(&fake);
        async move {
            let _ = fake.accept().await;
        }
    });
    let _ = probe.await;
    let mut conn = fake.accept().await;
    // Controller::connect: `CONNECT` to receiver-0, then its `GET_STATUS`.
    let (_, v) = conn.recv_on(NS_CONNECTION).await;
    assert_eq!(v["type"], "CONNECT");
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "GET_STATUS");
    conn.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
        .await;
    // `running()`: DashCast is running
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "GET_STATUS");
    conn.send(
        RECEIVER,
        NS_RECEIVER,
        &status_reply(&v["requestId"], &[dash_app("Application is starting")]),
    )
    .await;
    // STOP is acknowledged: the running session stops
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "STOP");
    conn.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
        .await;
    // `launch()`: not running now -> `LAUNCH`
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "GET_STATUS");
    conn.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
        .await;
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "LAUNCH");
    assert_eq!(v["appId"], DASHCAST_APP);
    conn.send(
        RECEIVER,
        NS_RECEIVER,
        &status_reply(&v["requestId"], &[dash_app("Application is starting")]),
    )
    .await;
    // readiness: an unsolicited `RECEIVER_STATUS` with statusText `Application ready`
    conn.send(
        RECEIVER,
        NS_RECEIVER,
        &status_reply(&json!(0), &[dash_app("Application ready")]),
    )
    .await;
    // the load message on DashCast's namespace, to its transport
    let (m, v) = conn.recv_on(DASHCAST_NS).await;
    assert_eq!(m.destination_id, DASHCAST_TRANSPORT);
    assert_eq!(
        v,
        json!({ "url": url, "force": true, "reload": false, "reload_time": 0 })
    );
    conn
}

// AC3 (binary): DashCast already running -> STOP then LAUNCH, exit 0.
#[tokio::test]
async fn ac3_binary_running_stop_then_launch() {
    within(async {
        let fake = Arc::new(CastFake::start().await);
        let serve = tokio::spawn(controller_conn_running(
            Arc::clone(&fake),
            "https://example.org/",
        ));
        let run = batt(port(&fake), &["cast_site", "https://example.org/"], None).await;

        let conn = serve.await.unwrap();
        assert_eq!(run.code, 0, "{}", run.stderr);
        assert_eq!(
            run.stdout, "Casting https://example.org/ on \"127.0.0.1\"...\n",
            "{}",
            run.stderr
        );
        let stops: Vec<&castv2::CastMessage> =
            conn.sent.iter().filter(|m| is_type(m, "STOP")).collect();
        let launches: Vec<&castv2::CastMessage> =
            conn.sent.iter().filter(|m| is_type(m, "LAUNCH")).collect();
        assert_eq!(stops.len(), 1, "exactly one STOP: {:?}", conn.sent);
        assert_eq!(launches.len(), 1, "exactly one LAUNCH: {:?}", conn.sent);
        let stop_pos = conn.sent.iter().position(|m| is_type(m, "STOP")).unwrap();
        let launch_pos = conn.sent.iter().position(|m| is_type(m, "LAUNCH")).unwrap();
        assert!(
            stop_pos < launch_pos,
            "STOP must precede LAUNCH: {:?}",
            conn.sent
        );
    })
    .await;
}

// AC4: no `Application ready` within the wait; the exact error. The wait is injected short so
// the test does not take 30 s.
#[tokio::test]
async fn ac4_never_ready_times_out() {
    within(async {
        let (client, mut dev) = connected().await;
        let (result, ()) = tokio::join!(
            site::cast_site(&client, "https://example.org/", SHORT),
            async {
                // `running()` and `launch()` proceed, but the device never becomes ready
                let (_, v) = dev.recv_on(NS_RECEIVER).await;
                assert_eq!(v["type"], "GET_STATUS");
                dev.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
                    .await;
                let (_, v) = dev.recv_on(NS_RECEIVER).await;
                assert_eq!(v["type"], "GET_STATUS");
                dev.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
                    .await;
                let (_, v) = dev.recv_on(NS_RECEIVER).await;
                assert_eq!(v["type"], "LAUNCH");
                dev.send(
                    RECEIVER,
                    NS_RECEIVER,
                    &status_reply(&v["requestId"], &[dash_app("Application is starting")]),
                )
                .await;
                // never sends `Application ready`
            }
        );
        let err = result.unwrap_err();
        assert!(matches!(err, site::SiteError::NotReady(_)));
        assert_eq!(
            err.to_string(),
            "Waiting for app \"84912283\" to become ready timed out after 30 seconds"
        );
    })
    .await;
}

// AC4 through the binary: the ready wait is the CLI default (30 s, not injectable), so the
// never-ready case stays the library test above. What the binary can do is fail fast before
// any Cast contact: `-d 127.0.0.1` with nothing on the probe port.
#[tokio::test]
async fn ac4_binary_no_device_at_port() {
    within(async {
        // bind and drop so the TCP probe is refused immediately instead of timing out
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let home = tempfile::tempdir().unwrap();
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_batt"));
        cmd.args(["-d", "127.0.0.1", "cast_site", "https://example.org/"])
            .current_dir(home.path())
            .env("XDG_CONFIG_HOME", home.path())
            .env("HOME", home.path())
            .env("APPDATA", home.path())
            .env("BATT_CAST_PORT", port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = cmd.spawn().unwrap();
        let out = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
            .await
            .expect("batt did not end")
            .unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        assert_eq!(out.status.code().unwrap(), 1);
        assert_eq!(text(out.stdout), "");
        assert_eq!(text(out.stderr), "Error: No device found at 127.0.0.1.\n");
    })
    .await;
}

/// Script one binary run where DashCast is launched but never becomes ready: `running()` and
/// `launch()` succeed, but no `Application ready` is ever pushed.
async fn controller_conn_never_ready(fake: Arc<CastFake>) -> FakeConn {
    let probe = tokio::spawn({
        let fake = Arc::clone(&fake);
        async move {
            let _ = fake.accept().await;
        }
    });
    let _ = probe.await;
    let mut conn = fake.accept().await;
    // Controller::connect: `CONNECT` to receiver-0, then its `GET_STATUS`.
    let (_, v) = conn.recv_on(NS_CONNECTION).await;
    assert_eq!(v["type"], "CONNECT");
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "GET_STATUS");
    conn.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
        .await;
    // `running()`: DashCast is not running
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "GET_STATUS");
    conn.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
        .await;
    // `launch()`: not running -> `LAUNCH`, then the app is listed as starting
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "GET_STATUS");
    conn.send(RECEIVER, NS_RECEIVER, &status_reply(&v["requestId"], &[]))
        .await;
    let (_, v) = conn.recv_on(NS_RECEIVER).await;
    assert_eq!(v["type"], "LAUNCH");
    assert_eq!(v["appId"], DASHCAST_APP);
    conn.send(
        RECEIVER,
        NS_RECEIVER,
        &status_reply(&v["requestId"], &[dash_app("Application is starting")]),
    )
    .await;
    // never sends `Application ready`
    conn
}

// AC4 (binary): never ready -> `NotReady` end to end, through the injectable `BATT_READY_TIMEOUT`
// wait instead of the 30 s CLI default.
#[tokio::test]
async fn ac4_binary_never_ready_not_ready() {
    within(async {
        let fake = Arc::new(CastFake::start().await);
        let serve = tokio::spawn(controller_conn_never_ready(Arc::clone(&fake)));
        let home = tempfile::tempdir().unwrap();
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_batt"));
        cmd.args(["-d", "127.0.0.1", "cast_site", "https://example.org/"])
            .current_dir(home.path())
            .env("XDG_CONFIG_HOME", home.path())
            .env("HOME", home.path())
            .env("APPDATA", home.path())
            .env("BATT_CAST_PORT", port(&fake).to_string())
            .env("BATT_READY_TIMEOUT", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = cmd.spawn().unwrap();
        let out = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
            .await
            .expect("batt did not end")
            .unwrap();
        let conn = serve.await.unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        assert_eq!(out.status.code().unwrap(), 1, "{}", text(out.stderr));
        assert_eq!(
            text(out.stdout),
            "Casting https://example.org/ on \"127.0.0.1\"...\n"
        );
        assert_eq!(
            text(out.stderr),
            "Error: Waiting for app \"84912283\" to become ready timed out after 30 seconds.\n"
        );
        // no dashcast load message was ever sent
        assert!(
            conn.sent.iter().all(|m| m.namespace != DASHCAST_NS),
            "{:?}",
            conn.sent
        );
    })
    .await;
}

// AC5: a URL without `://` is refused before any device is contacted.
#[tokio::test]
async fn ac5_local_url_refused() {
    within(async {
        let device = Untouched::new();
        let run = batt(device.port(), &["cast_site", "/tmp/a.html"], None).await;
        assert_eq!(run.code, 1, "{}", run.stderr);
        assert_eq!(run.stdout, "");
        assert_eq!(
            run.stderr,
            "Error: Local file not allowed as argument to this command.\n"
        );
        device.assert_untouched();
    })
    .await;
}

// AC5: `-` reads the URL from piped stdin.
#[tokio::test]
async fn ac5_stdin_piped() {
    within(async {
        let fake = Arc::new(CastFake::start().await);
        let url = "https://piped.invalid/";
        let input = format!("{url}\n");
        let serve = tokio::spawn(controller_conn(Arc::clone(&fake), url));
        let run = batt(port(&fake), &["cast_site", "-"], Some(&input)).await;
        let conn = serve.await.unwrap();
        assert_eq!(run.code, 0, "{}", run.stderr);
        assert_eq!(
            run.stdout,
            format!("Casting {url} on \"127.0.0.1\"...\n"),
            "{}",
            run.stderr
        );
        let _ = conn;
    })
    .await;
}

// AC5 (binary): a speaker group is refused before any Cast contact. `BATT_CAST_TYPE=group` forces
// the group cast type so the not-available path is exercised through the binary without mDNS or a
// real group device; the probe port listener lets discovery find the device.
#[tokio::test]
async fn ac5_binary_group_device_not_available() {
    within(async {
        // a listener so the TCP probe of 127.0.0.1 succeeds (a device is found)
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let home = tempfile::tempdir().unwrap();
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_batt"));
        cmd.args(["-d", "127.0.0.1", "cast_site", "https://example.org/"])
            .current_dir(home.path())
            .env("XDG_CONFIG_HOME", home.path())
            .env("HOME", home.path())
            .env("APPDATA", home.path())
            .env("BATT_CAST_PORT", port.to_string())
            .env("BATT_CAST_TYPE", "group")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = cmd.spawn().unwrap();
        // the probe's TCP handshake completes on the listen socket; the binary never opens a
        // Cast session, so nothing to accept here
        let out = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
            .await
            .expect("batt did not end")
            .unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        assert_eq!(out.status.code().unwrap(), 1, "{}", text(out.stderr));
        assert_eq!(text(out.stdout), "");
        assert_eq!(
            text(out.stderr),
            "Error: The Dashcast app is not available for this device.\n"
        );
    })
    .await;
}

// AC6: a `cast_site` run leaves no Default Media Receiver launch in the log.
#[tokio::test]
async fn ac6_no_default_media_receiver_launch() {
    within(async {
        let fake = Arc::new(CastFake::start().await);
        let serve = tokio::spawn(controller_conn(Arc::clone(&fake), "https://example.org/"));
        let run = batt(port(&fake), &["cast_site", "https://example.org/"], None).await;

        let conn = serve.await.unwrap();
        assert_eq!(run.code, 0, "{}", run.stderr);
        assert!(
            conn.sent.iter().all(|m| m
                .payload
                .as_deref()
                .unwrap_or("")
                .find("CC1AD845")
                .is_none()),
            "{:?}",
            conn.sent
        );
        let dmr_launches: Vec<&castv2::CastMessage> = conn
            .sent
            .iter()
            .filter(|m| m.namespace == NS_RECEIVER)
            .filter_map(|m| {
                let v: Value = serde_json::from_str(m.payload.as_deref().unwrap()).ok()?;
                (v["type"] == "LAUNCH" && v["appId"] == "CC1AD845").then_some(m)
            })
            .collect();
        assert!(dmr_launches.is_empty(), "{:?}", conn.sent);
    })
    .await;
}
