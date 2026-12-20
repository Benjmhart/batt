//! subs (17.8): list, choose or hide the subtitle tracks of what plays (`catt/cli.py:360-385`).

use super::{Global, UserError, select_device};
use crate::cli::SubsArgs;
use batt::castv2::{AppSession, MediaStatus, NS_MEDIA};
use batt::controller::{BACKDROP_APP, Controller, ControllerError};
use batt::discovery;
use std::io::Write;

pub fn run(global: &Global, args: &SubsArgs) -> Result<(), UserError> {
    let fail = |e: &dyn std::fmt::Display| UserError(e.to_string());
    let track = args.track_id.filter(|&t| t != 0);
    if track.is_none() && !args.off && !args.list {
        let _ = writeln!(std::io::stdout(), "Try 'batt subs --help' for help.");
        return Ok(());
    }
    let desc = select_device(global)?;
    let device = discovery::find_device(desc.as_deref()).map_err(|e| fail(&e))?;
    // main builds no runtime (17.1), so each run has its own.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| fail(&e))?;
    rt.block_on(subs(&device, args.off, args.list, track))
        .map_err(|e| fail(&e))
}

/// Off, then list, then select, as catt orders them.
async fn subs(
    device: &discovery::Device,
    off: bool,
    list: bool,
    track: Option<i64>,
) -> Result<(), ControllerError> {
    let c = Controller::connect(device).await?;
    let client = c.client();
    // the controller's guards are private (17.5's file): the same checks, through the client
    let app = client
        .receiver_status()
        .await?
        .apps
        .into_iter()
        .next()
        .filter(|a| a.session.app_id != BACKDROP_APP);
    let media = match &app {
        Some(a) if a.namespaces.iter().any(|n| n == NS_MEDIA) => {
            client.media_status(&a.session).await?
        }
        _ => None,
    };
    let playing = || -> Result<(&AppSession, i64), ControllerError> {
        let app = app.as_ref().ok_or(ControllerError::Inactive)?;
        match &media {
            Some(m) if !matches!(m.player_state.as_str(), "IDLE" | "UNKNOWN") => {
                Ok((&app.session, m.media_session_id))
            }
            _ => Err(ControllerError::NothingPlaying),
        }
    };
    if off {
        let (a, id) = playing()?;
        client.edit_tracks_info(a, id, &[]).await?;
    }
    if list {
        let tracks = media.iter().flat_map(|m: &MediaStatus| &m.tracks);
        let mut out = std::io::stdout().lock();
        for t in tracks.filter(|t| t.kind == "TEXT") {
            let name = t.name.as_deref().unwrap_or_default();
            // a closed stdout is no reason to fail the selection that follows
            let _ = writeln!(out, "{}\t{name}", t.track_id);
        }
    }
    if let Some(id) = track {
        let (a, session) = playing()?;
        client.edit_tracks_info(a, session, &[id]).await?;
    }
    Ok(())
}
