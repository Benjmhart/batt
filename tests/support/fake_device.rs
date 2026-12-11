// SPDX-License-Identifier: MIT OR Apache-2.0

//! An in-process fake Cast device: a TLS listener on 127.0.0.1 (an ephemeral port) with the
//! committed test-only certificate (`cast_test_cert.pem`/`cast_test_key.pem`, self-signed, CN
//! `cast-fake`). It answers nothing by itself: the test reads what the client sent (every
//! message read is also kept in `sent`) and scripts each reply, so a test can also stay silent
//! (timeouts, unanswered pings). The functions at the end build the common replies.

use batt::castv2::{self, CastMessage};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::{self, pki_types::pem::PemObject};
use tokio_rustls::server::TlsStream;

/// How long the fake waits for the client's next message before failing the test.
const WAIT: Duration = Duration::from_secs(20);

/// The Default Media Receiver's app ID.
pub const DEFAULT_MEDIA_RECEIVER: &str = "CC1AD845";

pub struct CastFake {
    listener: TcpListener,
    acceptor: TlsAcceptor,
}

impl CastFake {
    #[allow(deprecated)] // the ring provider, as in src/castv2.rs
    pub async fn start() -> CastFake {
        // include_bytes!, not a CARGO_MANIFEST_DIR path: fleet-run reuses test binaries across
        // job directories, where that path is gone.
        let certs =
            rustls::pki_types::CertificateDer::pem_slice_iter(include_bytes!("cast_test_cert.pem"))
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
        let key =
            rustls::pki_types::PrivateKeyDer::from_pem_slice(include_bytes!("cast_test_key.pem"))
                .unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap();
        CastFake {
            listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
            acceptor: TlsAcceptor::from(Arc::new(cfg)),
        }
    }

    /// `127.0.0.1:<port>`.
    pub fn addr(&self) -> String {
        self.listener.local_addr().unwrap().to_string()
    }

    pub async fn accept(&self) -> FakeConn {
        let (tcp, _) = self.listener.accept().await.unwrap();
        FakeConn {
            stream: self.acceptor.accept(tcp).await.unwrap(),
            sent: Vec::new(),
        }
    }
}

pub struct FakeConn {
    stream: TlsStream<TcpStream>,
    /// Every message read so far (by `recv`), in order, pings included.
    pub sent: Vec<CastMessage>,
}

impl FakeConn {
    /// The client's next message; `None` once the client closed the connection.
    pub async fn recv(&mut self) -> Option<CastMessage> {
        let m = tokio::time::timeout(WAIT, castv2::read_frame(&mut self.stream))
            .await
            .expect("the client sent nothing");
        // only a hang-up is "closed": a malformed client frame fails the test
        let m = match m {
            Err(castv2::CastError::Gone) => return None,
            r => r.expect("the client sent a malformed frame"),
        };
        self.sent.push(m.clone());
        Some(m)
    }

    /// The next message on `ns` (others, such as the client's pings, are skipped) and its JSON.
    pub async fn recv_on(&mut self, ns: &str) -> (CastMessage, Value) {
        loop {
            let m = self.recv().await.expect("the client closed the connection");
            if m.namespace == ns {
                let v = serde_json::from_str(m.payload.as_deref().unwrap()).unwrap();
                return (m, v);
            }
        }
    }

    pub async fn send(&mut self, source: &str, ns: &str, json: &Value) {
        self.send_payload(source, ns, &json.to_string()).await;
    }

    pub async fn send_payload(&mut self, source: &str, ns: &str, payload: &str) {
        let m = CastMessage {
            source_id: source.to_owned(),
            destination_id: castv2::SENDER.to_owned(),
            namespace: ns.to_owned(),
            payload: Some(payload.to_owned()),
        };
        castv2::write_frame(&mut self.stream, &m).await.unwrap();
    }

    /// Bytes as they are, for malformed frames.
    pub async fn send_raw(&mut self, bytes: &[u8]) {
        self.stream.write_all(bytes).await.unwrap();
        self.stream.flush().await.unwrap();
    }
}

/// A `RECEIVER_STATUS` answering `request_id` (`0` for an unsolicited one) that lists `apps`
/// as (app ID, session ID, transport ID).
pub fn receiver_status(request_id: &Value, apps: &[(&str, &str, &str)]) -> Value {
    let apps: Vec<Value> = apps
        .iter()
        .map(|(app, session, transport)| {
            json!({ "appId": app, "sessionId": session, "transportId": transport })
        })
        .collect();
    json!({ "type": "RECEIVER_STATUS", "requestId": request_id,
            "status": { "applications": apps } })
}

/// A `MEDIA_STATUS` for media session 7; `idle_reason` only when given.
pub fn media_status(
    request_id: &Value,
    player_state: &str,
    current_time: f64,
    duration: f64,
    idle_reason: Option<&str>,
) -> Value {
    let mut s = json!({ "mediaSessionId": 7, "playerState": player_state,
        "currentTime": current_time, "media": { "duration": duration } });
    if let Some(r) = idle_reason {
        s["idleReason"] = r.into();
    }
    json!({ "type": "MEDIA_STATUS", "requestId": request_id, "status": [s] })
}

/// An error reply such as `LOAD_FAILED` to `request_id`.
pub fn error_reply(request_id: &Value, kind: &str) -> Value {
    json!({ "type": kind, "requestId": request_id })
}
