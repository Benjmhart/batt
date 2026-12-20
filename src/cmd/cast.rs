//! cast (17.7): a direct media URL or a local file in the Default Media Receiver, with catt's
//! output, waits and errors (`catt/cli.py:252-357`). Subtitles (17.8): `-s`, or found next to a
//! local video, go into the `LOAD` as one text track. Site URLs (17.9) are resolved by `yt-dlp`
//! (`batt::ytdlp`) before the device is touched, and play in the same receiver.

use super::{Global, UserError, select_device};
use crate::cli::{CastArgs, StreamType, YtdlValue};
use batt::castv2::{AppSession, CastError, Incoming, NS_CONNECTION, NS_MEDIA, NS_RECEIVER};
use batt::controller::{Controller, ControllerError};
use batt::discovery::{self, Device, DiscoveryError};
use batt::serve::{self, Body, Route, ServeError, Server};
use batt::subs::{self, Source, SubsError, SubsInfo};
use batt::ytdlp::{self, Media};
use serde_json::json;
use std::ffi::OsStr;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::mpsc;

const DEFAULT_MEDIA_RECEIVER: &str = "CC1AD845";
/// catt's `WAIT_PLAY_TIMEOUT` and `WAIT_TIMEOUT`.
const WAIT: Duration = Duration::from_secs(30);
/// Test seam: milliseconds that replace `WAIT`, so a test of a device that never plays is quick.
const WAIT_ENV: &str = "BATT_TEST_WAIT_MS";
/// The `requestId` of the `LOAD`. It is sent with `CastClient::send`, not `load`, so its reply
/// (a `MEDIA_STATUS`, or a `LOAD_FAILED` with its `detailedErrorCode`, which `load`'s error
/// drops) reaches the media subscription. The client numbers its own requests from 1, one per
/// request, so it never reaches this id in one run.
const LOAD_REQUEST_ID: u64 = 2_000_000_000;
/// The served subtitles' content type (catt's), whatever the source was.
const SUBS_MIME: &str = "text/vtt;charset=utf-8";
/// Test seam: milliseconds that replace `ytdlp::DEADLINE`.
const YTDLP_WAIT_ENV: &str = "BATT_TEST_YTDLP_MS";
/// Test seam: the playlist index `-r` takes, instead of a random one.
const RANDOM_ENV: &str = "BATT_TEST_RANDOM_INDEX";

#[derive(Debug, thiserror::Error)]
enum CastCmdError {
    #[error(transparent)]
    Find(#[from] DiscoveryError),
    #[error(transparent)]
    Control(#[from] ControllerError),
    #[error(transparent)]
    Cast(#[from] CastError),
    #[error(transparent)]
    Serve(#[from] ServeError),
    #[error(transparent)]
    Subs(#[from] SubsError),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error(
        "Chromecast failed to load media (error code {0}). The media format or codec may not be supported by this device"
    )]
    LoadFailed(i64),
    #[error("Waiting for the media session to become active timed out after 30 seconds")]
    NoSession,
    #[error("Playback of {0} file has failed")]
    PlaybackFailed(&'static str),
}

/// What to cast, decided before any device is looked up.
#[derive(Debug, PartialEq)]
struct Plan {
    /// The argument as printed (`Casting ... file <shown>...`).
    shown: String,
    /// A local file to serve; `None`: `shown` is the URL itself.
    local: Option<PathBuf>,
    content_type: &'static str,
    title: String,
    /// A site URL, for `yt-dlp` (17.9).
    site: bool,
    /// The site URL as `yt-dlp` resolved it.
    resolved: Option<Media>,
}

pub fn run(global: &Global, args: &CastArgs) -> Result<(), UserError> {
    let fail = |e: &dyn std::fmt::Display| UserError(e.to_string());
    let stdin = std::io::stdin();
    let terminal = stdin.is_terminal();
    let mut plan = plan(&args.video_url, args.title.as_deref(), || {
        from_stdin(stdin.lock(), terminal)
    })?;
    // `-y` is checked before anything runs or any device is asked; a direct URL ignores it (17.7 AC4)
    let ytdl = match plan.site {
        true => Some(ytdl_options(args).map_err(|e| fail(&e))?),
        false => None,
    };
    // `-s` wins over the search; a remote video is never searched (`catt/cli.py:309-310`)
    let subs = match (&args.subtitles, &plan.local) {
        (Some(s), _) => Some(subs::source(s).map_err(|e| UserError(e.to_string()))?),
        (None, Some(video)) if !args.no_subs => subs::find(video).map(Source::Local),
        _ => None,
    };
    let desc = select_device(global)?;
    let find = || discovery::find_device(desc.as_deref()).map_err(|e| fail(&e));
    let wait = env_ms(WAIT_ENV).unwrap_or(WAIT);
    // main builds no runtime (17.1), so each run has its own.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| fail(&e))?;
    // an IP device's probe connects, and its model is unknown anyway: resolve before it. A
    // device found by name (mDNS, no connection) gives its model to the format choice.
    let ip_given = desc.as_deref().is_some_and(discovery::is_ip_address);
    let device = match plan.site && ip_given {
        true => None,
        false => Some(find()?),
    };
    if let Some((format, flags)) = ytdl {
        let req = ytdlp::Request {
            url: plan.shown.clone(),
            format: selector(format, device.as_ref()),
            flags,
            no_playlist: args.no_playlist,
            deadline: env_ms(YTDLP_WAIT_ENV).unwrap_or(ytdlp::DEADLINE),
        };
        // ponytail: the test seam replaces the random pick; an index past the end is an
        // extractor failure, as a missing entry is
        let random = |len: usize| match std::env::var(RANDOM_ENV).map(|v| v.parse()) {
            Ok(Ok(i)) => i,
            _ => ytdlp::random_index(len),
        };
        let pick: Option<&dyn Fn(usize) -> usize> = args.random_play.then_some(&random);
        let media = rt
            .block_on(ytdlp::resolve(&req, pick))
            .map_err(|e| fail(&e))?;
        if media.first_of_playlist {
            let _ = writeln!(
                std::io::stderr(),
                "Warning: Playlist playback not possible, playing first video."
            );
        }
        if args.title.is_none() {
            plan.title = media.title.clone();
        }
        plan.content_type = media.content_type;
        plan.resolved = Some(media);
    }
    let device = match device {
        Some(d) => d,
        None => find()?,
    };
    rt.block_on(cast(&device, &plan, subs, args, wait))
        .map_err(|e| fail(&e))
}

/// `-y format=`, else catt's selector for the device's model (`None`: an IP device, standard).
fn selector(format: Option<String>, device: Option<&Device>) -> String {
    let model = device.and_then(|d| d.model_name.as_deref());
    format.unwrap_or_else(|| ytdlp::format_selector(ytdlp::cast_type(model), model).to_owned())
}

/// A test seam's milliseconds from the environment.
fn env_ms(name: &str) -> Option<Duration> {
    let ms = std::env::var(name).ok()?.parse().ok()?;
    Some(Duration::from_millis(ms))
}

/// The `-y` options as `yt-dlp` flags: the `--format` they set and the rest.
fn ytdl_options(args: &CastArgs) -> Result<(Option<String>, Vec<String>), ytdlp::YtdlpError> {
    ytdlp::options(args.ytdl_option.iter().map(|o| {
        let value = match &o.value {
            YtdlValue::List(l) => ytdlp::Value::List(l),
            YtdlValue::Bool(b) => ytdlp::Value::Bool(*b),
            YtdlValue::Str(s) => ytdlp::Value::Str(s),
        };
        (o.key.as_str(), value)
    }))
}

/// `-` as catt reads it: stdin trimmed, unless stdin is a terminal (`catt/cli.py:90-95`).
pub(crate) fn from_stdin(mut stdin: impl Read, terminal: bool) -> Result<String, UserError> {
    if terminal {
        return Err(UserError("No input received from stdin".into()));
    }
    let mut bytes = Vec::new();
    stdin
        .read_to_end(&mut bytes)
        .map_err(|e| UserError(e.to_string()))?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
}

/// catt's URL argument checks (`catt/cli.py:89-101`) and the split between a direct media URL
/// (its path's extension is a known media or image type) and a site URL (for `yt-dlp`).
fn plan(
    arg: &OsStr,
    title: Option<&str>,
    stdin: impl FnOnce() -> Result<String, UserError>,
) -> Result<Plan, UserError> {
    let arg = match arg == "-" {
        true => stdin()?.into(),
        false => arg.to_owned(),
    };
    let text = arg.to_string_lossy().into_owned();
    let title = |name: &Path| match title {
        Some(t) => t.to_owned(),
        None => name
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into(),
    };
    if text.contains("://") {
        let base = url_basename(&text);
        let direct = direct_type(&text);
        return Ok(Plan {
            title: title(Path::new(base)),
            shown: text,
            local: None,
            content_type: direct.unwrap_or(ytdlp::SITE_MIME),
            site: direct.is_none(),
            resolved: None,
        });
    }
    let path = PathBuf::from(&arg);
    if !path.is_file() {
        return Err(UserError("The chosen file does not exist".into()));
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    Ok(Plan {
        content_type: serve::guess_mime(&name),
        title: title(&path),
        shown: text,
        local: Some(path),
        site: false,
        resolved: None,
    })
}

/// A direct media URL's content type: its path's extension is a known video, audio or image
/// type; `None` is a site URL, for yt-dlp (shared with `cmd/queue.rs`, 17.10).
pub(crate) fn direct_type(url: &str) -> Option<&'static str> {
    serve::known_mime(url_basename(url)).filter(|m| {
        ["video/", "audio/", "image/"]
            .iter()
            .any(|k| m.starts_with(k))
    })
}

/// The last segment of the URL's path, without query or fragment (yt-dlp's
/// `url_basename`): `http://h/dir/clip.mkv?x=1` is `clip.mkv`.
pub(crate) fn url_basename(url: &str) -> &str {
    let after_scheme = url.split_once("://").map_or(url, |(_, r)| r);
    // the authority ends at the first `/`, `?` or `#`; only a `/` starts a path
    let path = match after_scheme.find(['/', '?', '#']) {
        Some(i) if after_scheme[i..].starts_with('/') => &after_scheme[i..],
        _ => "",
    };
    let path = path.split(['?', '#']).next().unwrap_or_default();
    path.trim_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default()
}

fn say(line: &str) -> Result<(), CastCmdError> {
    Ok(writeln!(std::io::stdout(), "{line}")?)
}

/// The track's `name`: the subtitle file's stem.
fn track_name(source: &Source) -> String {
    let name = match source {
        Source::Local(p) => p.as_path(),
        Source::Remote(url) => Path::new(url_basename(url)),
    };
    name.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into()
}

async fn cast(
    device: &Device,
    plan: &Plan,
    source: Option<Source>,
    args: &CastArgs,
    wait: Duration,
) -> Result<(), CastCmdError> {
    // read (or fetched) before the device is asked anything, off the runtime's thread
    let sub = match &source {
        None => None,
        Some(s) => {
            let s = s.clone();
            let loaded = tokio::task::spawn_blocking(move || subs::load(&s, wait)).await;
            Some(loaded.map_err(std::io::Error::other)??)
        }
    };
    let c = Controller::connect(device).await?;
    let client = c.client();
    let app = client.launch(DEFAULT_MEDIA_RECEIVER).await?;
    let image = plan.content_type.starts_with("image/");
    let kind = match plan.local {
        Some(_) => "local",
        None => "remote",
    };
    let local_ip = || {
        let ip = device.host.parse().map_err(|_| ServeError::NoLocalAddress);
        ip.and_then(serve::local_ip)
    };
    let sub_path = serve::random_path();
    let mut track = None;
    let mut sub_routes = Vec::new();
    match sub {
        Some(SubsInfo::Url(url)) => track = Some(url),
        Some(SubsInfo::Local(bytes)) => sub_routes.push(Route {
            path: sub_path.clone(),
            body: Body::Bytes(bytes),
            content_type: SUBS_MIME.to_owned(),
        }),
        None => {}
    }
    let mut server = None;
    let content_id = match &plan.local {
        None => plan
            .resolved
            .as_ref()
            .map_or_else(|| plan.shown.clone(), |m| m.url.clone()),
        Some(file) => {
            let path = serve::random_path();
            let mut routes = vec![Route {
                path: path.clone(),
                body: Body::File(file.clone()),
                content_type: plan.content_type.to_owned(),
            }];
            // the video's server serves the subtitles too, unless it takes one request (an image)
            let shared = !image && !sub_routes.is_empty();
            if shared {
                routes.append(&mut sub_routes);
            }
            let s = Server::start(local_ip()?, routes, image).await?;
            let url = s.url(&path);
            if shared {
                track = Some(s.url(&sub_path));
            }
            server = Some(s);
            url
        }
    };
    // a remote video's (or an image's) subtitles: a server of their own, for one request
    let mut sub_server = None;
    if !sub_routes.is_empty() {
        let s = Server::start(local_ip()?, sub_routes, true).await?;
        track = Some(s.url(&sub_path));
        sub_server = Some(s);
    }
    say(&format!("Casting {kind} file {}...", plan.shown))?;
    let verb = if image { "Showing" } else { "Playing" };
    let name = &device.friendly_name;
    say(&format!("{verb} \"{}\" on \"{name}\"...", plan.title))?;
    if let Some(level) = args.volume {
        c.volume(level).await?;
    }
    let live = plan.resolved.as_ref().and_then(|m| m.live);
    let stream_type = match (args.stream_type, live) {
        (Some(StreamType::None), _) => "NONE",
        (Some(StreamType::Live), _) | (None, Some(true)) => "LIVE",
        (Some(StreamType::Buffered), _) | (None, Some(false) | None) => "BUFFERED",
    };
    let mut load = json!({
        "type": "LOAD",
        "requestId": LOAD_REQUEST_ID,
        "sessionId": app.session_id,
        "media": {
            "contentId": content_id,
            "contentType": plan.content_type,
            "streamType": stream_type,
            "metadata": { "metadataType": 0, "title": plan.title },
        },
        "autoplay": true,
    });
    // as pychromecast: no `currentTime` unless `-t` gives one
    if let Some(t) = args.seek_to {
        load["currentTime"] = t.into();
    }
    // as castv2::load and pychromecast's defaults: one WebVTT track, shown
    if let (Some(url), Some(source)) = (&track, &source) {
        load["media"]["tracks"] = json!([{
            "trackId": 1, "type": "TEXT", "subtype": "SUBTITLES",
            "trackContentId": url, "trackContentType": "text/vtt",
            "name": track_name(source), "language": "en-US",
        }]);
        load["activeTrackIds"] = json!([1]);
    } else if let Some(m) = plan.resolved.as_ref().filter(|m| !m.tracks.is_empty()) {
        // a site's own WebVTT tracks, none shown (`catt/stream_info.py:67-100`); `-s` replaces them
        let tracks: Vec<_> = m
            .tracks
            .iter()
            .map(|t| {
                json!({
                    "trackId": t.id, "type": "TEXT", "subtype": "SUBTITLES",
                    "trackContentId": t.url, "trackContentType": "text/vtt",
                    "name": t.name, "language": t.lang,
                })
            })
            .collect();
        load["media"]["tracks"] = tracks.into();
    }
    let mut watch = Watch {
        rx: client.subscribe(&[NS_MEDIA, NS_RECEIVER, NS_CONNECTION]),
        app: app.clone(),
        replied: false,
        session: None,
        state: None,
        idle_reason: false,
    };
    client.send(&app, NS_MEDIA, &load).await?;
    // catt's block_until_active (catt/controllers.py:610-619)
    match tokio::time::timeout(wait, watch.until(|w| w.session.is_some())).await {
        Ok(r) => r?,
        Err(_) => return Err(CastCmdError::NoSession),
    }
    if server.is_some() || sub_server.is_some() {
        say("Serving local file(s).")?;
    }
    if !image && (plan.local.is_some() || args.block) {
        let playing = |w: &Watch| w.state.as_deref() == Some("PLAYING");
        match tokio::time::timeout(wait, watch.until(playing)).await {
            // a dropped connection never plays: catt's wait just runs out
            Ok(Err(CastCmdError::Cast(_))) | Err(_) => {
                return Err(CastCmdError::PlaybackFailed(kind));
            }
            Ok(r) => r?,
        }
        let ended = |w: &Watch| matches!(w.state.as_deref(), Some("IDLE" | "UNKNOWN"));
        match watch.until(ended).await {
            // the TV switched off or the network gone while playing: pychromecast's UNKNOWN
            Err(CastCmdError::Cast(CastError::Gone)) => {}
            r => r?,
        }
    } else if let Some(s) = server.as_mut().filter(|_| image) {
        // a device that never fetches the image must not hold batt forever (catt waits on).
        // ponytail: the wait covers the whole fetch, so an image still being sent after 30 s
        // fails; time only the accept if large images on slow links matter.
        if tokio::time::timeout(wait, s.finished()).await.is_err() {
            return Err(CastCmdError::PlaybackFailed(kind));
        }
    }
    // a remote video: stay until the device fetched its subtitles once (catt joins the
    // server's thread); its media ending first, or the device going, ends the wait too. An
    // IDLE without an `idleReason` is a session that has not started yet (Cast media spec),
    // not an end: the device may still fetch.
    if let Some(s) = sub_server
        .as_mut()
        .filter(|_| plan.local.is_none() && !args.block)
    {
        let ended = |w: &Watch| match w.state.as_deref() {
            Some("IDLE") => w.idle_reason,
            s => s == Some("UNKNOWN"),
        };
        tokio::select! {
            () = s.finished() => {}
            r = watch.until(ended) => match r {
                Err(CastCmdError::Cast(CastError::Gone)) => {}
                r => r?,
            },
        }
    }
    Ok(())
}

/// This `LOAD`'s media session as the device's messages give it (catt's `MediaStatusListener`:
/// the state so far counts, `catt/controllers.py:261-283`). Statuses of other media sessions
/// are ignored. The app going away (its transport's `CLOSE`, or a `RECEIVER_STATUS` without its
/// session) is `UNKNOWN`, as pychromecast resets the media status when the app's channel closes.
struct Watch {
    rx: mpsc::Receiver<Incoming>,
    app: AppSession,
    /// The device has answered the `LOAD` (a status with its `requestId`).
    replied: bool,
    /// The media session the `LOAD` started: the first one a status names from its reply on.
    session: Option<i64>,
    state: Option<String>,
    /// The last status of the session carried an `idleReason` (an IDLE that is an end).
    idle_reason: bool,
}

impl Watch {
    /// Reads messages until `done` holds. The `LOAD`'s `LOAD_FAILED` with an error code ends it
    /// (one without is ignored, as pychromecast does); so does a closed connection (`Gone`).
    async fn until(&mut self, done: impl Fn(&Watch) -> bool) -> Result<(), CastCmdError> {
        while !done(self) {
            let Some(m) = self.rx.recv().await else {
                return Err(CastError::Gone.into());
            };
            let v = &m.json;
            let ours = v["requestId"] == LOAD_REQUEST_ID;
            match (m.namespace.as_str(), v["type"].as_str()) {
                (NS_MEDIA, Some("LOAD_FAILED")) if ours => {
                    if let Some(code) = v["detailedErrorCode"].as_i64() {
                        return Err(CastCmdError::LoadFailed(code));
                    }
                }
                (NS_MEDIA, Some("MEDIA_STATUS")) => {
                    self.replied |= ours;
                    // an empty status list changes nothing (pychromecast's MediaStatus.update)
                    for s in v["status"].as_array().into_iter().flatten() {
                        let id = s["mediaSessionId"].as_i64();
                        if self.replied && self.session.is_none() {
                            self.session = id;
                        }
                        if id.is_none() || id != self.session {
                            continue;
                        }
                        if let Some(p) = s["playerState"].as_str() {
                            self.state = Some(p.to_owned());
                            self.idle_reason = s["idleReason"].is_string();
                        }
                    }
                }
                (NS_CONNECTION, Some("CLOSE")) if m.source_id == self.app.transport_id => {
                    self.state = Some("UNKNOWN".into());
                }
                (NS_RECEIVER, Some("RECEIVER_STATUS")) => {
                    let apps = v["status"]["applications"].as_array();
                    let running = apps
                        .into_iter()
                        .flatten()
                        .any(|a| a["sessionId"] == self.app.session_id.as_str());
                    if !running {
                        self.state = Some("UNKNOWN".into());
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_stdin() -> Result<String, UserError> {
        panic!("stdin read")
    }

    #[test]
    fn stdin_is_trimmed_unless_a_terminal() {
        let url = from_stdin(&b"  http://h/a.mp4 \n"[..], false).unwrap();
        assert_eq!(url, "http://h/a.mp4");
        let err = from_stdin(&b"http://h/a.mp4"[..], true).unwrap_err();
        assert_eq!(err.to_string(), "No input received from stdin");
        let p = plan(OsStr::new("-"), None, || Ok("http://h/x/clip.webm".into())).unwrap();
        assert_eq!(
            (p.shown.as_str(), p.title.as_str()),
            ("http://h/x/clip.webm", "clip")
        );
    }

    // AC3: the found device record's model picks the selector; `-y format=` replaces it
    #[test]
    fn selector_from_the_device_record() {
        let device = |model: &str| Device {
            host: "10.0.0.2".into(),
            port: 8009,
            uuid: None,
            model_name: Some(model.into()),
            friendly_name: "TV".into(),
            manufacturer: None,
        };
        for (model, want) in [
            ("Chromecast", ytdlp::STANDARD_FORMAT),
            ("Chromecast Audio", ytdlp::AUDIO_FORMAT),
            ("Google Cast Group", ytdlp::AUDIO_FORMAT),
            ("Chromecast Ultra", ytdlp::ULTRA_FORMAT),
        ] {
            assert_eq!(selector(None, Some(&device(model))), want, "{model}");
        }
        assert_eq!(selector(None, None), ytdlp::STANDARD_FORMAT);
        let ultra = device("Chromecast Ultra");
        assert_eq!(selector(Some("worst".into()), Some(&ultra)), "worst");
    }

    #[test]
    fn urls_split_into_direct_and_site() {
        let p = plan(OsStr::new("https://h/d/clip.mkv?t=1#x"), None, no_stdin).unwrap();
        assert_eq!(
            p,
            Plan {
                shown: "https://h/d/clip.mkv?t=1#x".into(),
                local: None,
                content_type: "video/x-matroska",
                title: "clip".into(),
                site: false,
                resolved: None,
            }
        );
        let p = plan(OsStr::new("http://h/a.JPG"), Some("T"), no_stdin).unwrap();
        assert_eq!((p.content_type, p.title.as_str()), ("image/jpeg", "T"));
        for site in [
            "https://host/watch?v=1",
            "http://h/a.m4v",
            "http://h/s.srt",
            "http://h/",
            "http://h",
            "https://h?f=/v.mp4",
            "https://h#/a.mp4",
        ] {
            let p = plan(OsStr::new(site), None, no_stdin).unwrap();
            assert!(p.site, "{site}");
            assert_eq!((p.shown.as_str(), p.local), (site, None), "{site}");
        }
        assert_eq!(url_basename("http://h/dir/"), "dir");
    }

    #[test]
    fn a_missing_file_or_a_folder_is_an_error() {
        let err = plan(OsStr::new("/no/such/file.mp4"), None, no_stdin).unwrap_err();
        assert_eq!(err.to_string(), "The chosen file does not exist");
        let dir = tempfile::tempdir().unwrap();
        let err = plan(dir.path().as_os_str(), None, no_stdin).unwrap_err();
        assert_eq!(err.to_string(), "The chosen file does not exist");
    }

    #[test]
    fn error_texts() {
        assert_eq!(
            CastCmdError::LoadFailed(104).to_string(),
            "Chromecast failed to load media (error code 104). The media format or codec may not be supported by this device"
        );
        assert_eq!(
            CastCmdError::from(ServeError::NoLocalAddress).to_string(),
            "Local IP-address could not be determined"
        );
    }
}
