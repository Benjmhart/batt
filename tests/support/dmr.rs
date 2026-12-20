// SPDX-License-Identifier: MIT OR Apache-2.0

//! `FakeDmr`: a scripted Cast device over `CastFake` that answers every request itself (17.5).
//! Its state (running apps, a raw media status of any shape, the receiver volume) can be changed
//! between runs; every `(namespace, json)` it receives is recorded so tests assert on the wire.
//! Media requests are answered only on a running app's transport, so a request sent anywhere
//! else gets no reply. It serves any number of connections, one after another's handshake (the binary's TCP probe
//! of an IP device is one: its TLS accept fails inside its own task, which is ignored).

use super::fake_device::{CastFake, FakeConn};
use batt::castv2::{NS_CONNECTION, NS_HEARTBEAT, NS_MEDIA, NS_RECEIVER, RECEIVER};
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
    /// A `LOAD` gets a `LOAD_FAILED` reply with this `detailedErrorCode` (17.7).
    pub load_fails: Option<i64>,
    /// After answering a `LOAD` (17.7): `GET` its `contentId`, then these paths on the same
    /// host, one connection each, as a Cast device fetches media; replies go to `fetched`.
    pub fetch_on_load: Option<Vec<String>>,
    /// After answering a `LOAD` (and `fetch_on_load`) (17.8): `GET` each of its
    /// `media.tracks[].trackContentId`, one connection each; replies go to `fetched`.
    pub fetch_tracks: bool,
    /// After answering a `LOAD` (and fetching) (17.7): these `MEDIA_STATUS.status[0]` entries,
    /// each pushed in order as an unsolicited status (`requestId` 0).
    pub after_load: Vec<Value>,
    /// After the `after_load` pushes (17.7): push a `RECEIVER_STATUS` that still lists the apps
    /// (as on a volume change), wait this long, then end the app as `app_end` says.
    pub close_after_load: Option<std::time::Duration>,
    /// How `close_after_load` ends the app (17.7).
    pub app_end: AppEnd,
    /// What `fetch_on_load` got, in order: `None` for a refused connection.
    pub fetched: Vec<Option<(u16, Vec<u8>)>>,
    /// `QUEUE_ITEM_IDS.itemIds` (17.10); `None` leaves the key out.
    pub queue_ids: Option<Vec<i64>>,
    /// The queue items `QUEUE_GET_ITEMS` picks from by `itemId` (17.10).
    pub queue_items: Vec<Value>,
    /// Every `QUEUE_*` request gets a reply of this type (`INVALID_REQUEST`, `ERROR`) with this
    /// `reason` (17.10).
    pub queue_rejects: Option<(String, String)>,
}

/// How the app goes away after `close_after_load`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum AppEnd {
    /// `CLOSE` from the app's transport, as when another app replaces it.
    #[default]
    Close,
    /// A `RECEIVER_STATUS` without the app.
    Status,
    /// `CLOSE` from `receiver-0`: the whole connection goes, as when the TV is switched off.
    Platform,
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
            (NS_MEDIA, "LOAD") if scripted_load(&state, &m.destination_id) => {
                on_load(&mut conn, &m.destination_id, &v, &state).await;
                continue;
            }
            (NS_MEDIA, kind) if kind.starts_with("QUEUE_") => {
                let s = state.lock().unwrap();
                if s.media_silent
                    || !s
                        .apps
                        .iter()
                        .any(|a| a["transportId"] == m.destination_id.as_str())
                {
                    continue;
                }
                queue_reply(id, kind, &v, &s)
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

/// The reply to a `QUEUE_*` request (17.10): the scripted rejection, else `QUEUE_ITEM_IDS`,
/// `QUEUE_ITEMS` (the scripted items with a requested `itemId`) or the `MEDIA_STATUS`.
fn queue_reply(id: &Value, kind: &str, v: &Value, s: &DmrState) -> Value {
    if let Some((reply, reason)) = &s.queue_rejects {
        return json!({ "type": reply, "requestId": id, "reason": reason });
    }
    match kind {
        "QUEUE_GET_ITEM_IDS" => match &s.queue_ids {
            Some(ids) => json!({ "type": "QUEUE_ITEM_IDS", "requestId": id, "itemIds": ids }),
            None => json!({ "type": "QUEUE_ITEM_IDS", "requestId": id }),
        },
        "QUEUE_GET_ITEMS" => {
            let wanted = v["itemIds"].as_array().cloned().unwrap_or_default();
            let items: Vec<&Value> = (s.queue_items.iter())
                .filter(|i| wanted.contains(&i["itemId"]))
                .collect();
            json!({ "type": "QUEUE_ITEMS", "requestId": id, "items": items })
        }
        _ => {
            let media: Vec<Value> = s.media.iter().cloned().collect();
            json!({ "type": "MEDIA_STATUS", "requestId": id, "status": media })
        }
    }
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

/// Whether a `LOAD` to `transport` is scripted (`load_fails`, `fetch_on_load`, `after_load`)
/// and would be answered at all (a running app's transport, not `media_silent`).
fn scripted_load(state: &Mutex<DmrState>, transport: &str) -> bool {
    let s = state.lock().unwrap();
    let scripted = s.load_fails.is_some()
        || s.fetch_on_load.is_some()
        || s.fetch_tracks
        || !s.after_load.is_empty();
    scripted && !s.media_silent && s.apps.iter().any(|a| a["transportId"] == transport)
}

/// A scripted `LOAD`: the reply, then the fetches, then the pushed statuses.
async fn on_load(conn: &mut FakeConn, transport: &str, load: &Value, state: &Mutex<DmrState>) {
    let id = &load["requestId"];
    let (fails, media, fetch, after, close, end, tracks) = {
        let s = state.lock().unwrap();
        (
            s.load_fails,
            s.media.clone(),
            s.fetch_on_load.clone(),
            s.after_load.clone(),
            s.close_after_load,
            s.app_end,
            s.fetch_tracks,
        )
    };
    if let Some(code) = fails {
        let reply = json!({ "type": "LOAD_FAILED", "requestId": id, "itemId": 1,
            "detailedErrorCode": code });
        return conn.send(transport, NS_MEDIA, &reply).await;
    }
    let status: Vec<Value> = media.into_iter().collect();
    let reply = json!({ "type": "MEDIA_STATUS", "requestId": id, "status": status });
    conn.send(transport, NS_MEDIA, &reply).await;
    if let Some(paths) = fetch {
        let url = load["media"]["contentId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let (addr, _) = super::http::split(&url);
        let mut urls = vec![url.clone()];
        urls.extend(paths.iter().map(|p| format!("http://{addr}{p}")));
        for u in urls {
            let got = super::http::request("GET", &u, "").await;
            let got = got.map(|r| (r.status, r.body));
            state.lock().unwrap().fetched.push(got);
        }
    }
    let track_urls = load["media"]["tracks"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for t in track_urls.iter().filter(|_| tracks) {
        let url = t["trackContentId"].as_str().unwrap_or_default();
        let got = super::http::request("GET", url, "").await;
        state
            .lock()
            .unwrap()
            .fetched
            .push(got.map(|r| (r.status, r.body)));
    }
    for s in after {
        let push = json!({ "type": "MEDIA_STATUS", "requestId": 0, "status": [s] });
        conn.send(transport, NS_MEDIA, &push).await;
    }
    if let Some(d) = close {
        let listed = receiver_status(&0.into(), &state.lock().unwrap());
        conn.send(RECEIVER, NS_RECEIVER, &listed).await;
        tokio::time::sleep(d).await;
        let close = json!({ "type": "CLOSE" });
        match end {
            AppEnd::Close => conn.send(transport, NS_CONNECTION, &close).await,
            AppEnd::Platform => conn.send(RECEIVER, NS_CONNECTION, &close).await,
            AppEnd::Status => {
                let gone = {
                    let mut s = state.lock().unwrap();
                    s.apps.clear();
                    receiver_status(&0.into(), &s)
                };
                conn.send(RECEIVER, NS_RECEIVER, &gone).await;
            }
        }
    }
}
