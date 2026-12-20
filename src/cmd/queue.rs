//! add, remove, clear (17.10): the Default Media Receiver's queue, for any URL (catt: YouTube
//! only, `catt/cli.py:402-446`). Argument errors, then the URL's resolution, then the device
//! state, then the queue messages.

use super::{Global, UserError, select_device};
use crate::cli::QueueCommand;
use batt::controller::Controller;
use batt::discovery::{self, Device};
use batt::queue;
use batt::serve;
use batt::ytdlp::{self, YtdlpError};
use std::io::{IsTerminal, Read, Write};
use std::path::Path;

/// A URL argument, resolved: what `add` inserts and what both commands print.
#[derive(Debug, PartialEq)]
struct Target {
    /// The argument (or stdin's URL): the item's `batt_source`.
    url: String,
    /// yt-dlp's `id` (its title when it has none), or the file-name stem of a direct URL.
    id: String,
    title: String,
    content_id: String,
    content_type: &'static str,
}

pub fn run(global: &Global, args: &QueueCommand) -> Result<(), UserError> {
    let fail = |e: &dyn std::fmt::Display| UserError(e.to_string());
    let (arg, verb) = match args {
        QueueCommand::Add { video_url, .. } => (Some(video_url), "added to"),
        QueueCommand::Remove { video_url } => (Some(video_url), "removed from"),
        QueueCommand::Clear => (None, ""),
    };
    let stdin = std::io::stdin();
    let terminal = stdin.is_terminal();
    let read = || from_stdin(stdin.lock(), terminal);
    let url = arg.map(|a| url_arg(a, read)).transpose()?;
    let desc = select_device(global)?;
    let find = || discovery::find_device(desc.as_deref()).map_err(|e| fail(&e));
    // main builds no runtime (17.1), so each run has its own.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| fail(&e))?;
    // as `cast`: a device found by name gives its model to the format choice; an IP device's
    // probe connects, so a site URL is resolved before it
    let site = url.as_deref().is_some_and(|u| direct_type(u).is_none());
    let ip_given = desc.as_deref().is_some_and(discovery::is_ip_address);
    let device = match site && ip_given {
        true => None,
        false => Some(find()?),
    };
    let target = match url {
        Some(u) => Some(rt.block_on(resolve(u, device.as_ref(), verb))?),
        None => None,
    };
    let device = match device {
        Some(d) => d,
        None => find()?,
    };
    rt.block_on(async {
        let c = Controller::connect(&device).await.map_err(|e| fail(&e))?;
        let client = c.client();
        let s = queue::session(client).await.map_err(|e| fail(&e))?;
        let done = match (args, &target) {
            (QueueCommand::Add { play_next, .. }, Some(t)) => {
                say(&format!("Adding video id \"{}\" to the queue.", t.id))?;
                let item = queue::item(&t.content_id, t.content_type, &t.title, &t.url);
                queue::add(client, &s, item, *play_next).await
            }
            (QueueCommand::Remove { .. }, Some(t)) => {
                say(&format!("Removing video id \"{}\" from the queue.", t.id))?;
                queue::remove(client, &s, &t.url).await
            }
            _ => queue::clear(client, &s).await,
        };
        done.map_err(|e| fail(&e))
    })
}

fn say(line: &str) -> Result<(), UserError> {
    writeln!(std::io::stdout(), "{line}").map_err(|e| UserError(e.to_string()))
}

/// catt's `process_url` for every command but `cast` (`catt/cli.py:89-101`): `-` reads stdin;
/// anything without `://` is a local path, which is refused.
fn url_arg(
    arg: &str,
    stdin: impl FnOnce() -> Result<String, UserError>,
) -> Result<String, UserError> {
    let url = match arg == "-" {
        true => stdin()?,
        false => arg.to_owned(),
    };
    if !url.contains("://") {
        return Err(UserError(
            "Local file not allowed as argument to this command".into(),
        ));
    }
    Ok(url)
}

/// `-` as catt reads it: stdin trimmed, unless stdin is a terminal (as `cmd/cast.rs`).
fn from_stdin(mut stdin: impl Read, terminal: bool) -> Result<String, UserError> {
    if terminal {
        return Err(UserError("No input received from stdin".into()));
    }
    let mut bytes = Vec::new();
    stdin
        .read_to_end(&mut bytes)
        .map_err(|e| UserError(e.to_string()))?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
}

/// A direct media URL's content type: its path's extension is a known video, audio or image
/// type (as `cmd/cast.rs`); `None` is a site URL, for yt-dlp.
fn direct_type(url: &str) -> Option<&'static str> {
    serve::known_mime(url_basename(url)).filter(|m| {
        ["video/", "audio/", "image/"]
            .iter()
            .any(|k| m.starts_with(k))
    })
}

/// The last segment of the URL's path, without query or fragment (yt-dlp's `url_basename`, as
/// `cmd/cast.rs`).
fn url_basename(url: &str) -> &str {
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

/// A direct URL as it is; a site URL through `yt-dlp --no-playlist`, where a playlist (one
/// without an active entry) is refused (`catt/cli.py:415-418,436-438`). `verb`: `added to` or
/// `removed from`.
async fn resolve(url: String, device: Option<&Device>, verb: &str) -> Result<Target, UserError> {
    if let Some(content_type) = direct_type(&url) {
        let stem = Path::new(url_basename(&url))
            .file_stem()
            .unwrap_or_default();
        let stem = stem.to_string_lossy().into_owned();
        return Ok(Target {
            id: stem.clone(),
            title: stem,
            content_id: url.clone(),
            content_type,
            url,
        });
    }
    let model = device.and_then(|d| d.model_name.as_deref());
    let req = ytdlp::Request {
        url: url.clone(),
        format: ytdlp::format_selector(ytdlp::cast_type(model), model).to_owned(),
        flags: Vec::new(),
        no_playlist: true,
        deadline: ytdlp::DEADLINE,
    };
    let playlist = || UserError(format!("This url cannot be {verb} the queue"));
    let media = match ytdlp::resolve(&req, None).await {
        Ok(m) if m.first_of_playlist => return Err(playlist()),
        Ok(m) => m,
        Err(YtdlpError::EmptyPlaylist) => return Err(playlist()),
        Err(e) => return Err(UserError(e.to_string())),
    };
    Ok(Target {
        url,
        // no yt-dlp id: the title, so the line never shows `""`
        id: media
            .id
            .filter(|i| !i.is_empty())
            .unwrap_or_else(|| media.title.clone()),
        title: media.title,
        content_id: media.url,
        content_type: media.content_type,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_stdin() -> Result<String, UserError> {
        panic!("stdin read")
    }

    // AC5: checked before any device is looked up or contacted (`run` calls these first)
    #[test]
    fn argument_errors() {
        let local = "Local file not allowed as argument to this command";
        for arg in ["/tmp/a.mp4", "a.mp4", "C:\\v\\a.mp4"] {
            assert_eq!(url_arg(arg, no_stdin).unwrap_err().to_string(), local);
        }
        let from_terminal = || from_stdin(&b"http://h/a.mp4"[..], true);
        assert_eq!(
            url_arg("-", from_terminal).unwrap_err().to_string(),
            "No input received from stdin"
        );
        let piped = || from_stdin(&b"  http://h/a.mp4 \n"[..], false);
        assert_eq!(url_arg("-", piped).unwrap(), "http://h/a.mp4");
        let piped_path = || from_stdin(&b"/tmp/a.mp4\n"[..], false);
        assert_eq!(url_arg("-", piped_path).unwrap_err().to_string(), local);
        assert_eq!(
            url_arg("https://h/w?v=1", no_stdin).unwrap(),
            "https://h/w?v=1"
        );
    }

    #[test]
    fn direct_urls_resolve_without_ytdlp() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let t = rt
            .block_on(resolve("https://h/a/b.mp4?x=1".into(), None, "added to"))
            .unwrap();
        assert_eq!(
            t,
            Target {
                url: "https://h/a/b.mp4?x=1".into(),
                id: "b".into(),
                title: "b".into(),
                content_id: "https://h/a/b.mp4?x=1".into(),
                content_type: "video/mp4",
            }
        );
        assert_eq!(direct_type("https://h/s.srt"), None);
        assert_eq!(direct_type("https://h/watch?v=1"), None);
    }
}
