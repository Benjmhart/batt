//! save, restore (17.11): catt's `save [PATH]` and `restore [PATH]` (`catt/cli.py:615-662`),
//! in catt's order, with its messages.

use super::info::format_status;
use super::{Global, UserError, select_device};
use crate::cli::{Cli, StateCommand};
use batt::castv2::{CastError, LoadRequest};
use batt::controller::{
    BACKDROP_APP, Controller, ControllerError, MediaInfo, ReceiverInfo, Snapshot,
};
use batt::discovery::{self, DiscoveryError};
use batt::state::{self, DEFAULT_MEDIA_RECEIVER, StateError};
use clap::CommandFactory;
use clap::error::ErrorKind;
use serde_json::Value;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error(transparent)]
    Find(#[from] DiscoveryError),
    #[error(transparent)]
    Control(#[from] ControllerError),
    #[error(transparent)]
    Cast(#[from] CastError),
    #[error(transparent)]
    State(#[from] StateError),
    #[error(transparent)]
    User(#[from] UserError),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("Saving state of this kind of content is not supported")]
    NotSupported,
    #[error("Waiting for the media session to become active timed out after 30 seconds")]
    NoSession,
    /// The overwrite question was answered no: click's `Aborted!`, not an `Error:` line.
    #[error("Aborted!")]
    Aborted,
}

pub fn run(global: &Global, args: &StateCommand) -> Result<(), UserError> {
    let result = match args {
        StateCommand::Save { path } => save(global, path.as_deref()),
        StateCommand::Restore { path } => restore(global, path.as_deref()),
    };
    match result {
        Err(Failure::Aborted) => {
            let _ = writeln!(std::io::stderr(), "Aborted!");
            std::process::exit(1)
        }
        r => r.map_err(|e| UserError(e.to_string())),
    }
}

/// catt's `process_path`: a folder, or a file in a folder that does not exist, is refused before
/// any device is asked (`catt/cli.py:104-108`).
fn check_path(path: &Path) -> Result<(), UserError> {
    // Python's `Path("s.json").parent` is `.`
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    if path.is_dir() || !parent.exists() {
        return Err(UserError("The specified path is invalid".into()));
    }
    Ok(())
}

fn state_file() -> Result<PathBuf, UserError> {
    let dir = batt::config::config_dir().map_err(|e| UserError(e.to_string()))?;
    Ok(dir.join(state::FILE_NAME))
}

fn runtime() -> Result<tokio::runtime::Runtime, Failure> {
    // main builds no runtime (17.1), so each run has its own.
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

fn say(text: &str) -> Result<(), Failure> {
    Ok(writeln!(std::io::stdout(), "{text}")?)
}

fn save(global: &Global, path: Option<&Path>) -> Result<(), Failure> {
    if let Some(p) = path {
        check_path(p)?;
    }
    let desc = select_device(global)?;
    let device = discovery::find_device(desc.as_deref())?;
    let snap = runtime()?.block_on(async {
        let c = Controller::connect(&device).await?;
        // lenient: a media status the app fails to give is no media, so "Nothing is playing"
        c.snapshot().await
    })?;
    // catt's prep "control" (catt/controllers.py:147-149, :343-345)
    let r = &snap.receiver;
    if r.app_id.as_deref().is_none_or(|a| a == BACKDROP_APP) {
        return Err(ControllerError::Inactive.into());
    }
    let playing = snap.media.as_ref().is_some_and(|m| {
        m.media_session_id.is_some()
            && !matches!(m.player_state.as_deref(), None | Some("IDLE" | "UNKNOWN"))
    });
    if !playing {
        return Err(ControllerError::NothingPlaying.into());
    }
    let content_id = snap.media.as_ref().and_then(|m| m.content_id.as_deref());
    let local = content_id.is_some_and(|c| state::served_here(c, &state::local_addresses()));
    if !state::can_save(&snap) || local {
        return Err(Failure::NotSupported);
    }
    say(&format_status(&snap))?;
    if path.is_some_and(Path::is_file) {
        confirm()?;
    }
    say("Saving...")?;
    let data = state::cast_info(&snap);
    match path {
        Some(p) => state::write(p, state::ARBITRARY_KEY, data, true)?,
        None => {
            let file = state_file()?;
            if let Some(dir) = file.parent() {
                // catt's mkdir without parents fails on a fresh machine; batt makes them all
                std::fs::create_dir_all(dir)?;
            }
            state::write(&file, &device.friendly_name, data, false)?;
        }
    }
    Ok(())
}

/// click's `confirm(..., abort=True)`: `y` or `yes` (any case) goes on; `n`, `no`, an empty line
/// or no input aborts; anything else prints `Error: invalid input` and asks again.
fn confirm() -> Result<(), Failure> {
    let mut out = std::io::stdout();
    let mut input = std::io::stdin().lock();
    loop {
        write!(out, "File already exists. Overwrite? [y/N]: ")?;
        out.flush()?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            // click prints the newline the user never typed
            writeln!(out)?;
            return Err(Failure::Aborted);
        }
        match line.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => return Ok(()),
            "" | "n" | "no" => return Err(Failure::Aborted),
            _ => writeln!(out, "Error: invalid input")?,
        }
    }
}

fn restore(global: &Global, path: Option<&Path>) -> Result<(), Failure> {
    if let Some(p) = path {
        if !p.exists() {
            usage_error(p);
        }
        check_path(p)?;
    }
    let file = match path {
        Some(p) => p.to_owned(),
        None => {
            let f = state_file()?;
            if !f.is_file() {
                let msg = "Save file in config dir has not been created";
                return Err(UserError(msg.into()).into());
            }
            f
        }
    };
    let desc = select_device(global)?;
    let device = discovery::find_device(desc.as_deref())?;
    // one `block_on` for the whole run: the connection's tasks are polled while the file is read
    runtime()?.block_on(async {
        // device errors come before file errors (catt/cli.py:648-655)
        let c = Controller::connect(&device).await?;
        let key = path.is_none().then_some(device.friendly_name.as_str());
        let data = state::read(&file, key)?;
        // catt fails on a missing `content_id` (a KeyError); batt never sends a LOAD without one
        let content_id = text(&data, "content_id").ok_or(StateError::Invalid)?;
        say(&saved_status(&data))?;
        say("Restoring...")?;
        let req = LoadRequest {
            content_id,
            // catt's default content type; no subtitles (catt/controllers.py:598, :621-627)
            content_type: "video/mp4".into(),
            title: text(&data, "title").unwrap_or_default(),
            current_time: data["current_time"].as_f64().unwrap_or_default(),
            autoplay: true,
            ..LoadRequest::default()
        };
        let app = c.client().launch(DEFAULT_MEDIA_RECEIVER).await?;
        // a refused LOAD (`LOAD_FAILED`, `INVALID_REQUEST`) starts no session: catt waits out its
        // 30 s for one and says so.
        // ponytail: the LOAD reply is taken as final, no 30 s poll for a session it lacks
        match c.client().load(&app, &req).await {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(Failure::NoSession),
            Err(CastError::Protocol(m)) if refused(&m) => Err(Failure::NoSession),
            Err(e) => Err(e.into()),
        }
    })
}

/// `load`'s error for a LOAD the device answered with a refusal (castv2 `expect`).
fn refused(msg: &str) -> bool {
    ["LOAD_FAILED ", "LOAD_CANCELLED ", "INVALID_REQUEST "]
        .iter()
        .any(|t| msg.starts_with(t))
}

/// click's `Path(exists=True)` check: a usage error, exit 2.
fn usage_error(path: &Path) -> ! {
    let mut batt = Cli::command();
    batt.build();
    let msg = format!(
        "Invalid value for '[PATH]': Path '{}' does not exist.",
        path.display()
    );
    match batt.find_subcommand_mut("restore") {
        Some(cmd) => cmd.error(ErrorKind::ValueValidation, msg).exit(),
        None => batt.error(ErrorKind::ValueValidation, msg).exit(),
    }
}

fn text(data: &Value, key: &str) -> Option<String> {
    data[key].as_str().map(str::to_owned)
}

/// The status block of a saved `data` map, through `status`'s printer. The volume line is the
/// saved text itself: catt saved it already rounded, and a level rebuilt from it would not
/// always round back.
fn saved_status(data: &Value) -> String {
    let num = |k: &str| data[k].as_i64();
    let state = text(data, "player_state");
    let media = MediaInfo {
        // `cast_info` keeps `player_state` only for audio or video, so its absence is an image
        // (no State line); either way the saved item counts as playing
        content_type: Some(match state {
            Some(_) => "video/mp4".into(),
            None => "image/jpeg".into(),
        }),
        player_state: state.or(Some("PLAYING".into())),
        current_time: data["current_time"].as_f64(),
        duration: data["duration"].as_f64(),
        stream_type: Some("BUFFERED".into()),
        title: text(data, "title"),
        artist: text(data, "artist"),
        album_name: text(data, "album_name"),
        track: num("track"),
        series_title: text(data, "series_title"),
        season: num("season"),
        episode: num("episode"),
        ..MediaInfo::default()
    };
    let snap = Snapshot {
        receiver: ReceiverInfo {
            app_id: Some(DEFAULT_MEDIA_RECEIVER.into()),
            volume_muted: data["volume_muted"].as_bool().unwrap_or_default(),
            ..ReceiverInfo::default()
        },
        media: Some(media),
    };
    let volume = match &data["volume_level"] {
        Value::String(s) => s.clone(),
        v => v.to_string(),
    };
    format_status(&snap)
        .lines()
        .map(|l| match l.starts_with("Volume: ") {
            true => format!("Volume: {volume}"),
            false => l.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn saved_status_prints_the_saved_values() {
        let data = json!({ "volume_level": "29", "volume_muted": true, "title": "T",
            "current_time": 30.0, "duration": 120.0, "remaining": 90.0, "progress": 25,
            "player_state": "PAUSED", "season": 2 });
        assert_eq!(
            saved_status(&data),
            "Title: T\nSeason: 2\nTime: 00:00:30 / 00:02:00 (25%)\nRemaining time: 00:01:30\n\
             State: PAUSED\nVolume: 29\nVolume muted: True"
        );
        // no `player_state`: an image, no State line
        let image = saved_status(&json!({ "volume_level": "28", "title": "I" }));
        assert!(!image.contains("State:"), "{image}");
        assert!(
            image.ends_with("Volume: 28\nVolume muted: False"),
            "{image}"
        );
    }

    #[test]
    fn only_a_refusal_is_a_missing_session() {
        assert!(refused("LOAD_FAILED reply: "));
        assert!(refused("INVALID_REQUEST reply: INVALID_MEDIA_SESSION_ID"));
        assert!(!refused("wire type 7"));
        assert!(!refused("time NaN is not finite"));
    }

    #[test]
    fn path_checks() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check_path(dir.path()).is_err());
        assert!(check_path(&dir.path().join("no/s.json")).is_err());
        assert!(check_path(&dir.path().join("s.json")).is_ok());
        assert!(check_path(Path::new("s.json")).is_ok());
    }
}
