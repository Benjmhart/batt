//! cast_site: a web page on the TV through the DashCast app (17.12).
//!
//! The whole flow runs over [`batt::castv2`] public calls
//! ([`CastClient::connect`], [`CastClient::subscribe`], [`CastClient::launch`],
//! [`CastClient::send`]).
//!
//! DashCast (`84912283`) is the only non-Default Media Receiver app batt drives; every other
//! command uses the Default Media Receiver.
//!
//! catt's `cast_site` always relaunches DashCast (`prep_app` with `force_launch=True`) because
//! it stops answering after a page loads. [`CastClient::launch`] re-joins a running app without
//! sending `LAUNCH`, so [`cast_site`] stops a running DashCast first; `launch` then sends
//! `LAUNCH` again.
//!
//! Readiness is catt's `Application ready` status text: the device broadcasts unsolicited
//! `RECEIVER_STATUS` messages on the receiver namespace, which reach the subscriber started
//! before the launch. The DashCast load message is sent only once that status has arrived.

use crate::castv2::{CastClient, CastError, Incoming, NS_RECEIVER};
use serde_json::json;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// The DashCast app ID: the only non-DMR app batt drives.
pub const DASHCAST_APP: &str = "84912283";
/// DashCast's JSON namespace for the load message.
pub const DASHCAST_NS: &str = "urn:x-cast:es.offd.dashcast";
/// catt's `WAIT_TIMEOUT` (catt/controllers.py:33): the default wait for DashCast to become
/// ready, also named in the timeout message.
/// ponytail: 30 s, fixed to match catt; tests inject a shorter wait so they do not take 30 s.
pub const READY_TIMEOUT: Duration = Duration::from_secs(30);

/// Why `cast_site` cannot finish.
#[derive(Debug, thiserror::Error)]
pub enum SiteError {
    #[error(transparent)]
    Cast(#[from] CastError),
    #[error("Waiting for app \"{0}\" to become ready timed out after 30 seconds")]
    NotReady(String),
    #[error("The Dashcast app is not available for this device")]
    NotAvailable,
}

/// Launch DashCast on `client`'s device and show `url` on it once DashCast reports
/// `Application ready`. `ready_within` bounds the readiness wait (the default is
/// [`READY_TIMEOUT`]).
pub async fn cast_site(
    client: &CastClient,
    url: &str,
    ready_within: Duration,
) -> Result<(), SiteError> {
    let mut ready = client.subscribe(&[NS_RECEIVER]);
    // Forced relaunch (catt's `prep_app` with `force_launch=True`): `launch` re-joins a running
    // DashCast without sending `LAUNCH`, so stop it first when it already runs; `launch` then
    // sends `LAUNCH` again.
    if let Some(running) = client.running(DASHCAST_APP).await? {
        if let Err(err) = client.stop(&running.session_id).await {
            // A STOP is only harmless when the session was already gone; any other failure is
            // reported instead of being swallowed.
            if !stop_already_gone(&err) {
                return Err(SiteError::Cast(err));
            }
        }
    }
    let app = client.launch(DASHCAST_APP).await?;
    wait_for_ready(&mut ready, DASHCAST_APP, ready_within).await?;
    let body = json!({ "url": url, "force": true, "reload": false, "reload_time": 0 });
    client
        .send(&app, DASHCAST_NS, &body)
        .await
        .map_err(SiteError::Cast)?;
    Ok(())
}

/// Whether a failed receiver `STOP` only means the session was already gone: the device answered
/// `INVALID_SESSION_ID` (the reason means there is no such running session to stop).
fn stop_already_gone(err: &CastError) -> bool {
    let CastError::Protocol(text) = err else {
        return false;
    };
    let Some((kind, reason)) = text.split_once(" reply: ") else {
        return false;
    };
    matches!(kind, "INVALID_REQUEST" | "ERROR") && reason == "INVALID_SESSION_ID"
}

/// Waits for an unsolicited `RECEIVER_STATUS` whose `app_id` entry says `Application ready`.
/// The device broadcasts these; `subscribe`d before the launch, they arrive on `ready`.
/// Returns `NotReady` once `within` has elapsed without one.
async fn wait_for_ready(
    ready: &mut mpsc::Receiver<Incoming>,
    app_id: &str,
    within: Duration,
) -> Result<(), SiteError> {
    let deadline = Instant::now() + within;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(SiteError::NotReady(app_id.to_owned()));
        }
        let message = match tokio::time::timeout(left, ready.recv()).await {
            Ok(Some(message)) => message,
            _ => return Err(SiteError::NotReady(app_id.to_owned())),
        };
        if message.namespace == NS_RECEIVER && message.json["type"] == "RECEIVER_STATUS" {
            let is_ready = message.json["status"]["applications"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|app| {
                    app["appId"].as_str() == Some(app_id)
                        && app["statusText"].as_str() == Some("Application ready")
                });
            if is_ready {
                return Ok(());
            }
        }
    }
}
