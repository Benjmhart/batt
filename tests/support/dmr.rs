// SPDX-License-Identifier: MIT OR Apache-2.0

//! `FakeDmr`: a scripted Cast device over `CastFake` that answers every request itself (17.5).
//! Its state (running apps, a raw media status of any shape, the receiver volume) can be changed
//! between runs; every `(namespace, json)` it receives is recorded so tests assert on the wire.
//! Media requests are answered only on a running app's transport, so a request sent anywhere
//! else gets no reply. It serves any number of connections, one after another's handshake (the binary's TCP probe
//! of an IP device is one: its TLS accept fails inside its own task, which is ignored).

use super::fake_device::{CastFake, FakeConn};
use batt::castv2::{NS_CONNECTION, NS_HEARTBEAT, NS_MEDIA, NS_RECEIVER};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Debug, Clone, Default)]
pub struct DmrState {
    /// `RECEIVER_STATUS.status.applications`, as sent (see `app`).
    pub apps: Vec<Value>,
    /// `MEDIA_STATUS.status[0]`, as sent (see `media`); `None` sends an empty list.
    pub media: Option<Value>,
    pub volume_level: f64,
    pub volume_muted: bool,
    pub is_active_input: Option<bool>,
    pub is_stand_by: Option<bool>,
    /// `LAUNCH` replaces the running apps with the launched one (else it never appears).
    pub launch_adds: bool,
    /// `LAUNCH` gets a `LAUNCH_ERROR` reply.
    pub launch_fails: bool,
    /// Media requests get no reply at all.
    pub media_silent: bool,
    /// `RECEIVER_STATUS` leaves out `volume.level`.
    pub no_volume_level: bool,
}

type Received = Arc<Mutex<Vec<(String, Value)>>>;

pub struct FakeDmr {
    port: u16,
    state: Arc<Mutex<DmrState>>,
    received: Received,
}

impl FakeDmr {
    pub async fn start(state: DmrState) -> FakeDmr {
        let fake = Arc::new(CastFake::start().await);
        let addr = fake.addr();
        let port = addr.rsplit_once(':').unwrap().1.parse().unwrap();
        let dmr = FakeDmr {
            port,
            state: Arc::new(Mutex::new(state)),
            received: Received::default(),
        };
        let (state, received) = (Arc::clone(&dmr.state), Arc::clone(&dmr.received));
        tokio::spawn(async move {
            loop {
                let f = Arc::clone(&fake);
                // a connection that fails its handshake panics in `accept`: only that task ends
                match tokio::spawn(async move { f.accept().await }).await {
                    Ok(conn) => {
                        tokio::spawn(serve(conn, Arc::clone(&state), Arc::clone(&received)));
                    }
                    // a broken listener would fail every accept: never spin
                    Err(_) => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
                }
            }
        });
        dmr
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn state(&self) -> MutexGuard<'_, DmrState> {
        self.state.lock().unwrap()
    }

    /// Takes everything received on the receiver and media namespaces since the last call.
    pub fn take(&self) -> Vec<(String, Value)> {
        let mut r = self.received.lock().unwrap();
        r.drain(..)
            .filter(|(ns, _)| ns != NS_CONNECTION && ns != NS_HEARTBEAT)
            .collect()
    }
}

async fn serve(mut conn: FakeConn, state: Arc<Mutex<DmrState>>, received: Received) {
    while let Some(m) = conn.recv().await {
        let Some(v) = m
            .payload
            .as_deref()
            .and_then(|p| serde_json::from_str::<Value>(p).ok())
        else {
            continue;
        };
        received
            .lock()
            .unwrap()
            .push((m.namespace.clone(), v.clone()));
        let id = &v["requestId"];
        let reply = match (m.namespace.as_str(), v["type"].as_str().unwrap_or_default()) {
            (NS_HEARTBEAT, "PING") => json!({ "type": "PONG" }),
            (NS_RECEIVER, "LAUNCH") if state.lock().unwrap().launch_fails => {
                json!({ "type": "LAUNCH_ERROR", "requestId": id, "reason": "NOT_FOUND" })
            }
            (NS_RECEIVER, kind) => {
                let mut s = state.lock().unwrap();
                match kind {
                    "SET_VOLUME" => {
                        if let Some(l) = v["volume"]["level"].as_f64() {
                            s.volume_level = l;
                        }
                        if let Some(b) = v["volume"]["muted"].as_bool() {
                            s.volume_muted = b;
                        }
                    }
                    "LAUNCH" if s.launch_adds => {
                        let launched = v["appId"].as_str().unwrap_or_default();
                        s.apps = vec![app(launched, "launched-s", "launched-t", &[])];
                    }
                    "STOP" => s.apps.retain(|a| a["sessionId"] != v["sessionId"]),
                    _ => {}
                }
                receiver_status(id, &s)
            }
            (NS_MEDIA, _) => {
                let s = state.lock().unwrap();
                // only a running app answers, on its own transport (else no reply at all)
                if s.media_silent
                    || !s
                        .apps
                        .iter()
                        .any(|a| a["transportId"] == m.destination_id.as_str())
                {
                    continue;
                }
                let media: Vec<Value> = s.media.iter().cloned().collect();
                json!({ "type": "MEDIA_STATUS", "requestId": id, "status": media })
            }
            _ => continue,
        };
        conn.send(&m.destination_id, &m.namespace, &reply).await;
    }
}

fn receiver_status(id: &Value, s: &DmrState) -> Value {
    let mut status = json!({
        "applications": s.apps,
        "volume": { "level": s.volume_level, "muted": s.volume_muted },
    });
    if s.no_volume_level {
        status["volume"].as_object_mut().unwrap().remove("level");
    }
    if let Some(b) = s.is_active_input {
        status["isActiveInput"] = b.into();
    }
    if let Some(b) = s.is_stand_by {
        status["isStandBy"] = b.into();
    }
    json!({ "type": "RECEIVER_STATUS", "requestId": id, "status": status })
}

/// One running app.
pub fn app(app_id: &str, session: &str, transport: &str, namespaces: &[&str]) -> Value {
    let ns: Vec<Value> = namespaces.iter().map(|n| json!({ "name": n })).collect();
    json!({ "appId": app_id, "sessionId": session, "transportId": transport, "namespaces": ns })
}

/// A media status entry for media session 42; `duration` and `streamType` only when given.
pub fn media(state: &str, current_time: f64, duration: Option<f64>, stream: Option<&str>) -> Value {
    let mut s = json!({ "mediaSessionId": 42, "playerState": state, "currentTime": current_time,
        "media": { "contentId": "http://h/a.mp4" } });
    if let Some(d) = duration {
        s["media"]["duration"] = d.into();
    }
    if let Some(t) = stream {
        s["media"]["streamType"] = t.into();
    }
    s
}
