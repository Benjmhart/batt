//! batt: a Rust drop-in replacement for catt (Cast All The Things), and the Cast v2 library
//! behind it.
//!
//! The library API is [`castv2`]: connect to a Cast device, launch or join an app (the Default
//! Media Receiver, or any app by ID), load media into it, control it, and talk to an app on its
//! own JSON namespaces. Use it through the `batt::castv2` path; the crate root adds only
//! [`launch_within`] (a launch under the caller's own deadline) and
//! [`DEFAULT_MEDIA_RECEIVER`]. The other modules serve the `batt` binary and are hidden from these
//! docs: they may change without notice.
//!
//! Every request to the device is bounded (the client's timeout, set at connect) and safe to
//! drop: a call cancelled midway leaves the client usable. Errors are [`castv2::CastError`]. The client
//! accepts any device certificate (Cast devices have no WebPKI one), so connect only to hosts the
//! user named or discovery found.
//!
//! Connect, launch, load, control:
//!
//! ```no_run
//! use batt::castv2::{CastClient, LoadRequest, NS_MEDIA, TextTrack};
//! use std::time::Duration;
//!
//! # async fn run() -> Result<(), batt::castv2::CastError> {
//! let client = CastClient::connect("192.168.1.68", Duration::from_secs(30)).await?;
//! // Joins a running Default Media Receiver session, else launches one.
//! let deadline = Duration::from_secs(10);
//! let dmr = batt::launch_within(&client, batt::DEFAULT_MEDIA_RECEIVER, deadline).await?;
//! // Statuses the device pushes on its own arrive here once a call (the load) has joined the
//! // app; the stream ends with the connection.
//! let mut pushed = client.subscribe(&[NS_MEDIA]);
//! let req = LoadRequest {
//!     content_id: "http://192.168.1.10:8010/movie.mp4".into(),
//!     content_type: "video/mp4".into(),
//!     title: "A movie".into(),
//!     current_time: 90.0,
//!     autoplay: true,
//!     tracks: vec![TextTrack {
//!         id: 1,
//!         url: "http://192.168.1.10:8010/movie.vtt".into(),
//!         name: "English".into(),
//!         language: "en".into(),
//!     }],
//!     active_track_ids: vec![1],
//!     ..LoadRequest::default()
//! };
//! if let Some(status) = client.load(&dmr, &req).await? {
//!     let id = status.media_session_id;
//!     client.pause(&dmr, id).await?;
//!     client.seek(&dmr, id, 120.0).await?;
//!     client.play(&dmr, id).await?;
//!     if let Some(now) = client.media_status(&dmr).await? {
//!         println!("{} at {} of {:?}", now.player_state, now.current_time, now.duration);
//!     }
//!     client.stop_media(&dmr, id).await?;
//! }
//! if let Ok(Some(message)) = tokio::time::timeout(deadline, pushed.recv()).await {
//!     println!("pushed: {}", message.json["status"][0]["playerState"]);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! The module layout is fixed here once (castiron Epic 17); each story owns its module file.

#![deny(missing_docs)]

use castv2::{AppSession, CastClient, CastError};
use std::time::Duration;

/// Cast v2 sender: TLS on 8009, the CastMessage framing, receiver and media namespaces (17.2).
pub mod castv2;
/// catt's config file (`catt.cfg`): default device and aliases (17.4).
#[doc(hidden)]
// Links in a hidden module's docs point at items rustdoc strips; those docs are never rendered.
#[allow(rustdoc::broken_intra_doc_links)]
pub mod config;
/// The Default Media Receiver controller: launch, load, controls, volume, status (17.5).
#[doc(hidden)]
pub mod controller;
/// Device discovery over mDNS and `-d NAME_OR_IP` resolution (17.3).
#[doc(hidden)]
// Links in a hidden module's docs point at items rustdoc strips; those docs are never rendered.
#[allow(rustdoc::broken_intra_doc_links)]
pub mod discovery;
/// The receiver's media queue: add, remove, clear (17.10).
#[doc(hidden)]
pub mod queue;
/// The local file HTTP server for casting files from disk (17.7).
#[doc(hidden)]
pub mod serve;
/// cast_site: a web page on the TV (17.12).
#[doc(hidden)]
pub mod site;
/// save / restore of a device's playback state (17.11).
#[doc(hidden)]
pub mod state;
/// Subtitles: SRT to WebVTT, finding a local file's subtitles, text tracks (17.8).
#[doc(hidden)]
pub mod subs;
/// Site URLs through the `yt-dlp` binary (17.9).
#[doc(hidden)]
pub mod ytdlp;

/// The Default Media Receiver's app ID.
pub const DEFAULT_MEDIA_RECEIVER: &str = state::DEFAULT_MEDIA_RECEIVER;

/// The version `batt --version` prints.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// [`CastClient::launch`] under the caller's own `deadline`, which can only shorten the client's
/// timeout (the shorter one applies): joins `app_id`'s running session without a `LAUNCH`, else launches it. Past the
/// deadline it returns [`CastError::Timeout`] and the client stays usable, though a `LAUNCH`
/// already sent may still start the app.
pub async fn launch_within(
    client: &CastClient,
    app_id: &str,
    deadline: Duration,
) -> Result<AppSession, CastError> {
    tokio::time::timeout(deadline, client.launch(app_id))
        .await
        .unwrap_or(Err(CastError::Timeout))
}
