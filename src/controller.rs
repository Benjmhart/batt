// SPDX-License-Identifier: MIT OR Apache-2.0

//! The controller over one Cast device (17.5): connect, the guards, transport, seeking, stop,
//! volume and a snapshot of the receiver and media state. Messages are catt's, without the final
//! period (the binary adds it).

use crate::castv2::{AppInfo, AppSession, CastClient, CastError, NS_MEDIA, ReceiverStatus};
use crate::discovery::Device;
use serde_json::Value;
use std::time::Duration;

/// How long a device has to connect and answer its first status (catt's 30 s).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// The idle backdrop app: running it counts as inactive.
pub const BACKDROP_APP: &str = "E8C28D3C";
/// The app `stop -f` launches before stopping.
pub const FORCE_STOP_APP: &str = "38579375";

#[derive(Debug, thiserror::Error)]
pub enum ControllerError {
    #[error("Device \"{0}\" did not respond within 30 seconds")]
    NoResponse(String),
    #[error("Chromecast is inactive")]
    Inactive,
    #[error("Nothing is currently playing")]
    NothingPlaying,
    #[error("Invalid or undefined state type")]
    InvalidState,
    #[error("Stream is not seekable")]
    NotSeekable,
    #[error("Stream is not skippable")]
    NotSkippable,
    #[error(transparent)]
    Cast(#[from] CastError),
}

/// The receiver and its first running app.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReceiverInfo {
    pub app_id: Option<String>,
    pub display_name: Option<String>,
    pub status_text: Option<String>,
    pub session_id: Option<String>,
    pub transport_id: Option<String>,
    pub namespaces: Vec<String>,
    pub icon_url: Option<String>,
    pub is_active_input: Option<bool>,
    pub is_stand_by: Option<bool>,
    pub volume_level: f64,
    pub volume_muted: bool,
}

/// The first media session of the running app, as its `MEDIA_STATUS` gives it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MediaInfo {
    pub media_session_id: Option<i64>,
    pub player_state: Option<String>,
    pub current_time: Option<f64>,
    pub duration: Option<f64>,
    pub idle_reason: Option<String>,
    pub content_id: Option<String>,
    pub content_type: Option<String>,
    pub stream_type: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_name: Option<String>,
    pub track: Option<i64>,
    pub series_title: Option<String>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub image_url: Option<String>,
    pub playback_rate: Option<f64>,
    pub supported_media_commands: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub receiver: ReceiverInfo,
    pub media: Option<MediaInfo>,
}

impl MediaInfo {
    /// From one `MEDIA_STATUS.status[]` entry; missing or mistyped fields are `None`.
    pub fn from_json(s: &Value) -> MediaInfo {
        let text = |v: &Value| v.as_str().map(str::to_owned);
        let (m, meta) = (&s["media"], &s["media"]["metadata"]);
        MediaInfo {
            media_session_id: s["mediaSessionId"].as_i64(),
            player_state: text(&s["playerState"]),
            current_time: s["currentTime"].as_f64(),
            duration: m["duration"].as_f64(),
            idle_reason: text(&s["idleReason"]),
            content_id: text(&m["contentId"]),
            content_type: text(&m["contentType"]),
            stream_type: text(&m["streamType"]),
            title: text(&meta["title"]),
            artist: text(&meta["artist"]),
            album_name: text(&meta["albumName"]),
            track: meta["trackNumber"].as_i64(),
            series_title: text(&meta["seriesTitle"]),
            season: meta["season"].as_i64(),
            episode: meta["episode"].as_i64(),
            image_url: text(&meta["images"][0]["url"]),
            playback_rate: s["playbackRate"].as_f64(),
            supported_media_commands: s["supportedMediaCommands"].as_i64(),
        }
    }

    /// The duration, when the stream is seekable (a duration above 0 and `BUFFERED`; catt
    /// tests the duration for truth, so 0 is not seekable).
    fn seekable(&self) -> Option<f64> {
        self.duration
            .filter(|d| *d > 0.0 && self.stream_type.as_deref() == Some("BUFFERED"))
    }
}

/// Whether to ask the app for its media status: it lists the media namespace (catt's
/// `_supports_google_media_namespace`; an app listing none is not asked).
fn has_media(app: &AppInfo) -> bool {
    app.namespaces.iter().any(|n| n == NS_MEDIA)
}

pub struct Controller {
    client: CastClient,
}

impl Controller {
    /// Connects and reads the receiver status, all within `CONNECT_TIMEOUT`.
    pub async fn connect(device: &Device) -> Result<Controller, ControllerError> {
        Self::connect_with_timeout(device, CONNECT_TIMEOUT).await
    }

    /// `connect` with another timeout, which then also bounds every request (a test seam).
    #[doc(hidden)]
    pub async fn connect_with_timeout(
        device: &Device,
        t: Duration,
    ) -> Result<Controller, ControllerError> {
        let host = &device.host;
        let addr = if host.contains(':') {
            format!("[{host}]:{}", device.port)
        } else {
            format!("{host}:{}", device.port)
        };
        let up = tokio::time::timeout(t, async {
            let client = CastClient::connect(&addr, t).await?;
            client.receiver_status().await?;
            Ok::<_, CastError>(client)
        });
        match up.await {
            Ok(Ok(client)) => Ok(Controller { client }),
            _ => Err(ControllerError::NoResponse(device.friendly_name.clone())),
        }
    }

    /// The Cast client, for calls the controller does not wrap.
    pub fn client(&self) -> &CastClient {
        &self.client
    }

    /// The first running app, unless there is none or it is the backdrop.
    async fn active_app(&self) -> Result<AppInfo, ControllerError> {
        let status = self.client.receiver_status().await?;
        status
            .apps
            .into_iter()
            .next()
            .filter(|a| a.session.app_id != BACKDROP_APP)
            .ok_or(ControllerError::Inactive)
    }

    /// The active app's transport, its media session id and media, in a state other than
    /// IDLE or UNKNOWN.
    async fn playing(&self) -> Result<(AppSession, i64, MediaInfo), ControllerError> {
        let app = self.active_app().await?;
        let media = match has_media(&app) {
            true => self.client.media_status_json(&app.session).await?,
            false => None,
        };
        let m = media
            .as_ref()
            .map(MediaInfo::from_json)
            .ok_or(ControllerError::NothingPlaying)?;
        let idle = matches!(m.player_state.as_deref(), None | Some("IDLE" | "UNKNOWN"));
        match m.media_session_id {
            Some(id) if !idle => Ok((app.session, id, m)),
            _ => Err(ControllerError::NothingPlaying),
        }
    }

    pub async fn pause(&self) -> Result<(), ControllerError> {
        let (app, id, _) = self.playing().await?;
        self.client.pause(&app, id).await?;
        Ok(())
    }

    pub async fn play(&self) -> Result<(), ControllerError> {
        let (app, id, _) = self.playing().await?;
        self.client.play(&app, id).await?;
        Ok(())
    }

    pub async fn play_toggle(&self) -> Result<(), ControllerError> {
        let (app, id, m) = self.playing().await?;
        match m.player_state.as_deref() {
            Some("PAUSED") => self.client.play(&app, id).await?,
            Some("PLAYING" | "BUFFERING") => self.client.pause(&app, id).await?,
            _ => return Err(ControllerError::InvalidState),
        };
        Ok(())
    }

    /// Seeks to `to(current_time, duration)` when the stream is seekable (`None`: sends nothing).
    /// Like pychromecast, the `SEEK` asks for `resumeState: PLAYBACK_START`, so a paused item
    /// plays on (17.2's `CastClient::seek` sends no `resumeState`).
    async fn seek_with(
        &self,
        not_seekable: ControllerError,
        to: impl Fn(f64, f64) -> Option<f64>,
    ) -> Result<(), ControllerError> {
        let (app, id, m) = self.playing().await?;
        let duration = m.seekable().ok_or(not_seekable)?;
        if let Some(at) = to(m.current_time.unwrap_or_default(), duration) {
            let body = serde_json::json!({ "type": "SEEK", "mediaSessionId": id,
                "currentTime": at, "resumeState": "PLAYBACK_START" });
            self.client.media_json(&app, body).await?;
        }
        Ok(())
    }

    /// Seeks to `seconds` as given: catt sends a negative or past-the-end time as it is, and the
    /// device decides.
    pub async fn seek(&self, seconds: i64) -> Result<(), ControllerError> {
        self.seek_with(ControllerError::NotSeekable, |_, _| Some(seconds as f64))
            .await
    }

    /// Seeks `seconds` forward, never before 0 (a negative `seconds` goes back; catt does not
    /// clamp).
    pub async fn ffwd(&self, seconds: i64) -> Result<(), ControllerError> {
        let to = |now: f64, _| Some((now + seconds as f64).max(0.0));
        self.seek_with(ControllerError::NotSeekable, to).await
    }

    /// Seeks `seconds` back, clamped at 0 (catt does not clamp).
    pub async fn rewind(&self, seconds: i64) -> Result<(), ControllerError> {
        let to = |now: f64, _| Some((now - seconds as f64).max(0.0));
        self.seek_with(ControllerError::NotSeekable, to).await
    }

    /// Skips to 5 s before the end (whole seconds), as pychromecast's `skip` (catt's); an item
    /// shorter than 5 s is left alone, without an error.
    pub async fn skip(&self) -> Result<(), ControllerError> {
        let to = |_, end: f64| (end >= 5.0).then(|| end.trunc() - 5.0);
        self.seek_with(ControllerError::NotSkippable, to).await
    }

    /// Stops the running app; nothing when none runs. `force` first launches `FORCE_STOP_APP`
    /// and waits for it, up to the client timeout (30 s in the binary, as catt), for devices that
    /// ignore a plain stop; then it stops whatever runs, whatever the launch gave.
    pub async fn stop(&self, force: bool) -> Result<(), ControllerError> {
        if force {
            let _ = self.client.launch(FORCE_STOP_APP).await;
        }
        let status = self.client.receiver_status().await?;
        if let Some(app) = status.apps.first() {
            self.client.stop(&app.session.session_id).await?;
        }
        Ok(())
    }

    /// Sets the volume to `percent` (0-100).
    pub async fn volume(&self, percent: u8) -> Result<(), ControllerError> {
        self.client.set_volume(f64::from(percent) / 100.0).await?;
        Ok(())
    }

    /// Changes the volume by `delta` percent (negative lowers it), clamped to 0..=100%.
    pub async fn volume_by(&self, delta: i16) -> Result<(), ControllerError> {
        let now = self.client.receiver_status().await?.volume_level;
        let level = (now + f64::from(delta) / 100.0).clamp(0.0, 1.0);
        self.client.set_volume(level).await?;
        Ok(())
    }

    pub async fn mute(&self, muted: bool) -> Result<(), ControllerError> {
        self.client.set_muted(muted).await?;
        Ok(())
    }

    /// The receiver and its first app's media session (`None` with no app, no session, or a
    /// media status the app fails to give: the receiver half is still returned).
    pub async fn snapshot(&self) -> Result<Snapshot, ControllerError> {
        let ReceiverStatus {
            apps,
            volume_level,
            volume_muted,
            is_active_input,
            is_stand_by,
        } = self.client.receiver_status().await?;
        let app = apps.into_iter().next();
        let media = match &app {
            Some(a) if has_media(a) => self
                .client
                .media_status_json(&a.session)
                .await
                .ok()
                .flatten(),
            _ => None,
        };
        let mut receiver = ReceiverInfo {
            is_active_input,
            is_stand_by,
            volume_level,
            volume_muted,
            ..ReceiverInfo::default()
        };
        if let Some(a) = app {
            receiver.app_id = Some(a.session.app_id);
            receiver.session_id = Some(a.session.session_id);
            receiver.transport_id = Some(a.session.transport_id);
            receiver.display_name = a.display_name;
            receiver.status_text = a.status_text;
            receiver.icon_url = a.icon_url;
            receiver.namespaces = a.namespaces;
        }
        Ok(Snapshot {
            receiver,
            media: media.as_ref().map(MediaInfo::from_json),
        })
    }
}
