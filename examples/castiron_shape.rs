// SPDX-License-Identifier: MIT OR Apache-2.0

//! castiron's `playback::Backend` shape over batt's library API: `play`, `pause`, `resume`,
//! `seek`, `stop`, `position` and `state`, with local stand-ins for castiron's `MediaSource`,
//! `BackendState` and `PositionReport` (no castiron dependency). Documentation that compiles,
//! not a test suite.
//!
//! `cargo run --example castiron_shape -- <device address> <media URL> [WebVTT URL]`

use batt::castv2::{AppSession, CastClient, CastError, LoadRequest, MediaStatus, TextTrack};
use std::time::Duration;
use tokio::sync::Mutex;

/// castiron's `PLAY_TIMEOUT`: the Default Media Receiver gets this long to start.
const PLAY_TIMEOUT: Duration = Duration::from_secs(30);

/// Stand-in for castiron's `MediaSource` (the fields a Cast backend reads).
struct MediaSource {
    url: String,
    subtitle_url: Option<String>,
    title: Option<String>,
}

/// castiron's `BackendState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendState {
    Starting,
    Playing,
    Paused,
    Ended,
}

/// Stand-in for castiron's `PositionReport`: seconds on the player's timeline.
#[derive(Debug)]
#[allow(dead_code)] // read through Debug only
struct PositionReport {
    position: f64,
    duration: Option<f64>,
}

/// One Default Media Receiver on one device.
struct CastBackend {
    client: CastClient,
    /// The app session and media session of the last `play`.
    playing: Mutex<Option<(AppSession, i64)>>,
}

impl CastBackend {
    async fn connect(address: &str) -> Result<CastBackend, CastError> {
        let client = CastClient::connect(address, Duration::from_secs(10)).await?;
        let playing = Mutex::new(None);
        Ok(CastBackend { client, playing })
    }

    /// Cancel-safe: dropping it midway leaves the client usable (castiron then calls `stop`).
    async fn play(&self, source: MediaSource, start_seconds: f64) -> Result<(), CastError> {
        let dmr = batt::DEFAULT_MEDIA_RECEIVER;
        let app = batt::launch_within(&self.client, dmr, PLAY_TIMEOUT).await?;
        let tracks: Vec<TextTrack> = (source.subtitle_url.into_iter())
            .map(|url| TextTrack {
                id: 1,
                url,
                name: "Subtitles".into(),
                language: "und".into(),
            })
            .collect();
        let req = LoadRequest {
            content_id: source.url,
            content_type: "video/mp4".into(),
            title: source.title.unwrap_or_default(),
            current_time: start_seconds,
            autoplay: true,
            active_track_ids: tracks.iter().map(|t| t.id).collect(),
            tracks,
            ..LoadRequest::default()
        };
        let status = self.client.load(&app, &req).await?;
        let session = status.map(|s| (app, s.media_session_id));
        *self.playing.lock().await = session;
        Ok(())
    }

    async fn current(&self) -> Result<(AppSession, i64), CastError> {
        let playing = self.playing.lock().await.clone();
        playing.ok_or_else(|| CastError::Protocol("nothing is playing".into()))
    }

    async fn pause(&self) -> Result<(), CastError> {
        let (app, id) = self.current().await?;
        self.client.pause(&app, id).await.map(drop)
    }

    async fn resume(&self) -> Result<(), CastError> {
        let (app, id) = self.current().await?;
        self.client.play(&app, id).await.map(drop)
    }

    async fn seek(&self, seconds: f64) -> Result<(), CastError> {
        let (app, id) = self.current().await?;
        self.client.seek(&app, id, seconds).await.map(drop)
    }

    async fn stop(&self) -> Result<(), CastError> {
        let Some((app, id)) = self.playing.lock().await.take() else {
            return Ok(());
        };
        self.client.stop_media(&app, id).await.map(drop)
    }

    async fn status(&self) -> Option<MediaStatus> {
        let (app, _) = self.current().await.ok()?;
        self.client.media_status(&app).await.ok().flatten()
    }

    /// `None` when the device cannot tell now.
    async fn position(&self) -> Option<PositionReport> {
        let s = self.status().await?;
        Some(PositionReport {
            position: s.current_time,
            duration: s.duration,
        })
    }

    async fn state(&self) -> BackendState {
        let Some(s) = self.status().await else {
            return BackendState::Ended; // the app or its media went away
        };
        match (s.player_state.as_str(), s.idle_reason.as_deref()) {
            ("PLAYING", _) => BackendState::Playing,
            ("PAUSED", _) => BackendState::Paused,
            // an IDLE without a reason is a session not started yet
            ("IDLE", Some(_)) => BackendState::Ended,
            _ => BackendState::Starting,
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(address), Some(url)) = (args.next(), args.next()) else {
        return Err("usage: castiron_shape <device address> <media URL> [WebVTT URL]".into());
    };
    let backend = CastBackend::connect(&address).await?;
    let source = MediaSource {
        url,
        subtitle_url: args.next(),
        title: Some("batt castiron_shape".into()),
    };
    backend.play(source, 0.0).await?;
    tokio::time::sleep(Duration::from_secs(5)).await;
    backend.pause().await?;
    println!(
        "{:?} at {:?}",
        backend.state().await,
        backend.position().await
    );
    backend.seek(30.0).await?;
    backend.resume().await?;
    tokio::time::sleep(Duration::from_secs(5)).await;
    println!(
        "{:?} at {:?}",
        backend.state().await,
        backend.position().await
    );
    backend.stop().await?;
    Ok(())
}
