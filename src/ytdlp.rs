//! Site URLs through the `yt-dlp` binary (17.9): the argument vector, catt's format selectors,
//! the fixed `-y` table, the `-J` JSON model and a bounded runner. catt calls yt-dlp's Python
//! API in two stages (`catt/stream_info.py:237-257`); batt runs the binary instead: a first
//! `-J --flat-playlist` look and, for a playlist, a second `-J` run on the chosen entry.

use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// catt's `STANDARD_FORMAT` (`catt/stream_info.py:12-31`).
pub const STANDARD_FORMAT: &str = "best[width <=? 1920][height <=? 1080][fps <=? 50][format_id != 1080p60__source_][format_id != 720p60][format_id != aiff-lossless][format_id != alac]";
/// catt's `AUDIO_DEVICE_FORMAT`, for a device of type `audio` or `group`.
pub const AUDIO_FORMAT: &str = "bestaudio[format_id != dash-a1-x3][format_id !*= hls-6][format_id != aiff-lossless][format_id != alac]/best";
/// catt's `ULTRA_FORMAT`, for the 4K models.
pub const ULTRA_FORMAT: &str =
    "best[width <=? 3840][height <=? 2160][format_id != aiff-lossless][format_id != alac]";
/// A run longer than this is killed.
pub const DEADLINE: Duration = Duration::from_secs(120);
/// The content type of every resolved (not `direct`) result (`catt/controllers.py:598`).
pub const SITE_MIME: &str = "video/mp4";
const MAX_STDOUT: u64 = 32 << 20;
/// stderr is kept only for the format-error text; the rest is drained and dropped.
const MAX_STDERR: u64 = 1 << 20;
const FORMAT_UNAVAILABLE: &str = "Requested format is not available";

#[derive(Debug, thiserror::Error)]
pub enum YtdlpError {
    #[error("yt-dlp was not found; install it and put it on PATH")]
    NotFound,
    #[error("Remote resource not found")]
    RemoteNotFound,
    #[error("yt-dlp extractor failed")]
    ExtractorFailed,
    #[error("No suitable format was found")]
    NoFormat,
    #[error("yt-dlp timed out")]
    TimedOut,
    #[error("Playlist is empty")]
    EmptyPlaylist,
    #[error("Unsupported yt-dlp option \"{0}\"")]
    Unsupported(String),
    #[error("Invalid value for yt-dlp option \"{0}\"")]
    Invalid(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// A device's cast type from its model name, as pychromecast's `CAST_TYPES` gives it (batt's
/// discovery has the model, not the type): `audio`, `group`, else `cast`.
// ponytail: pychromecast's static model table only; an audio model missing from it gets the
// video selector. Read the device's capabilities if that ever matters.
pub fn cast_type(model: Option<&str>) -> &'static str {
    let model = model.unwrap_or_default().to_ascii_lowercase();
    match model.as_str() {
        "chromecast audio" | "google home" | "google home mini" | "google nest mini"
        | "nest audio" => "audio",
        "google cast group" => "group",
        _ => "cast",
    }
}

/// catt's format choice (`catt/stream_info.py:102-115`).
pub fn format_selector(cast_type: &str, model: Option<&str>) -> &'static str {
    match (cast_type, model) {
        ("audio" | "group", _) => AUDIO_FORMAT,
        (_, Some("Chromecast Ultra" | "MIBOX3")) => ULTRA_FORMAT,
        _ => STANDARD_FORMAT,
    }
}

/// A `-y` value as the command line typed it.
#[derive(Debug, Clone, Copy)]
pub enum Value<'a> {
    List(&'a [String]),
    Bool(bool),
    Str(&'a str),
}

/// One `-y key=value` as yt-dlp flags, through the fixed table (story 17.9 Dev Notes).
pub fn option_args(key: &str, value: Value<'_>) -> Result<Vec<String>, YtdlpError> {
    let invalid = || YtdlpError::Invalid(key.to_owned());
    let string = |flag: &str| match value {
        Value::Str(s) => Ok(vec![flag.to_owned(), s.to_owned()]),
        Value::List(l) => Ok(vec![flag.to_owned(), l.join(",")]),
        Value::Bool(_) => Err(invalid()),
    };
    let pair = |yes: &str, no: &str| match value {
        Value::Bool(b) => Ok(vec![if b { yes } else { no }.to_owned()]),
        _ => Err(invalid()),
    };
    match key {
        "format" => string("--format"),
        "noplaylist" => pair("--no-playlist", "--yes-playlist"),
        "username" => string("--username"),
        "password" => string("--password"),
        "cookiefile" => string("--cookies"),
        "cookiesfrombrowser" => string("--cookies-from-browser"),
        "proxy" => string("--proxy"),
        "source_address" => string("--source-address"),
        "geo_bypass" => pair("--geo-bypass", "--no-geo-bypass"),
        "geo_verification_proxy" => string("--geo-verification-proxy"),
        "nocheckcertificate" => match value {
            Value::Bool(true) => Ok(vec!["--no-check-certificates".to_owned()]),
            Value::Bool(false) => Ok(Vec::new()),
            _ => Err(invalid()),
        },
        "age_limit" => string("--age-limit"),
        "playlist_items" => string("--playlist-items"),
        "playliststart" => string("--playlist-start"),
        "playlistend" => string("--playlist-end"),
        "socket_timeout" => string("--socket-timeout"),
        "retries" => string("--retries"),
        // catt's defaults already (`DEFAULT_YTDL_OPTS`, `catt/stream_info.py:33`)
        "quiet" | "no_warnings" => Ok(Vec::new()),
        _ => Err(YtdlpError::Unsupported(key.to_owned())),
    }
}

/// All `-y` options checked: the `--format` they set (it replaces the selector; the last one
/// wins) and the other flags in order.
pub fn options<'a>(
    opts: impl IntoIterator<Item = (&'a str, Value<'a>)>,
) -> Result<(Option<String>, Vec<String>), YtdlpError> {
    let mut format = None;
    let mut flags = Vec::new();
    for (key, value) in opts {
        let mut args = option_args(key, value)?;
        if key == "format" {
            format = args.pop();
        } else {
            flags.append(&mut args);
        }
    }
    Ok((format, flags))
}

/// What to ask yt-dlp for.
#[derive(Debug, Clone)]
pub struct Request {
    pub url: String,
    /// `--format`: a selector, or `-y format=`.
    pub format: String,
    /// The mapped `-y` flags.
    pub flags: Vec<String>,
    /// `-n`: `--no-playlist` on the first run.
    pub no_playlist: bool,
    pub deadline: Duration,
}

/// The argument vector of one run: the first (`--flat-playlist`, `-n`) or a playlist entry's.
pub fn argv(req: &Request, url: &str, first: bool) -> Vec<String> {
    let mut a: Vec<String> = ["-J", "--quiet", "--no-warnings"].map(String::from).into();
    if first {
        a.push("--flat-playlist".into());
    }
    a.extend(["--format".into(), req.format.clone()]);
    a.extend(req.flags.iter().cloned());
    if first && req.no_playlist {
        a.push("--no-playlist".into());
    }
    // the URL is one element after `--`, whatever it starts with
    a.extend(["--".into(), url.to_owned()]);
    a
}

/// A text track from the JSON `subtitles`.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    /// 1-based position among all languages, skipped ones included.
    pub id: usize,
    pub lang: String,
    /// `[<lang>] <name>`.
    pub name: String,
    pub url: String,
}

/// A resolved site URL.
#[derive(Debug, Clone, PartialEq)]
pub struct Media {
    /// yt-dlp's video `id` (17.10 prints it), when the JSON has one.
    pub id: Option<String>,
    pub url: String,
    pub title: String,
    pub content_type: &'static str,
    /// `Some(true)`: `"duration": null`; `Some(false)`: a number; `None`: no `duration` key.
    pub live: Option<bool>,
    pub tracks: Vec<Track>,
    /// The URL was a playlist and its first entry was taken (no random pick): catt warns.
    pub first_of_playlist: bool,
}

#[derive(Debug, Deserialize)]
struct Info {
    /// Any JSON value: an extractor may give a number, which must not fail the whole parse; only
    /// a string or a number becomes `Media.id`.
    id: Option<serde_json::Value>,
    url: Option<String>,
    title: Option<String>,
    /// `Some(None)`: the key is there with `null`.
    #[serde(default, deserialize_with = "present")]
    duration: Option<Option<f64>>,
    /// An unavailable entry can be `null`.
    entries: Option<Vec<Option<Entry>>>,
    direct: Option<bool>,
    webpage_url_basename: Option<String>,
    subtitles: Option<Languages>,
}

#[derive(Debug, Deserialize)]
struct Entry {
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SubFormat {
    ext: Option<String>,
    url: Option<String>,
    name: Option<String>,
}

/// The `subtitles` object in document order (serde_json's map sorts its keys).
#[derive(Debug, Default)]
struct Languages(Vec<(String, Vec<SubFormat>)>);

impl<'de> Deserialize<'de> for Languages {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct InOrder;
        impl<'de> Visitor<'de> for InOrder {
            type Value = Languages;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a map of languages")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Languages, A::Error> {
                let mut v = Vec::new();
                while let Some(entry) = m.next_entry()? {
                    v.push(entry);
                }
                Ok(Languages(v))
            }
        }
        d.deserialize_map(InOrder)
    }
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// The WebVTT tracks: per language its first `vtt` format (`catt/stream_info.py:67-100`).
fn tracks(langs: &Languages) -> Vec<Track> {
    langs
        .0
        .iter()
        .enumerate()
        .filter_map(|(i, (lang, formats))| {
            let vtt = formats.iter().find(|f| f.ext.as_deref() == Some("vtt"))?;
            Some(Track {
                id: i + 1,
                lang: lang.clone(),
                name: format!("[{lang}] {}", vtt.name.as_deref().unwrap_or(lang)),
                url: vtt.url.clone()?,
            })
        })
        .collect()
}

fn media(info: Info, first_of_playlist: bool) -> Result<Media, YtdlpError> {
    let url = info.url.ok_or(YtdlpError::ExtractorFailed)?;
    let (title, content_type) = match (info.direct, &info.webpage_url_basename) {
        (Some(true), Some(base)) => {
            let stem = Path::new(base).file_stem().unwrap_or_default();
            (
                stem.to_string_lossy().into_owned(),
                crate::serve::guess_mime(base),
            )
        }
        _ => (info.title.unwrap_or_default(), SITE_MIME),
    };
    Ok(Media {
        id: info.id.and_then(|v| match v {
            serde_json::Value::String(s) => Some(s),
            serde_json::Value::Number(n) => Some(n.to_string()),
            _ => None,
        }),
        url,
        title,
        content_type,
        live: info.duration.map(|d| d.is_none()),
        tracks: info.subtitles.as_ref().map(tracks).unwrap_or_default(),
        first_of_playlist,
    })
}

struct Output {
    ok: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// One `yt-dlp` run: no shell, stdin closed, output captured (stdout capped), killed at the
/// deadline.
async fn run(args: &[String], deadline: Duration) -> Result<Output, YtdlpError> {
    let mut cmd = Command::new("yt-dlp");
    for a in args {
        cmd.arg(a);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => YtdlpError::NotFound,
        _ => std::io::Error::new(e.kind(), format!("yt-dlp could not be started: {e}")).into(),
    })?;
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(std::io::Error::other("yt-dlp pipes missing").into());
    };
    let read_out = async {
        let mut v = Vec::new();
        out.take(MAX_STDOUT + 1).read_to_end(&mut v).await?;
        // over the cap: fail now (the child is dropped, so killed), not at the deadline
        if v.len() as u64 > MAX_STDOUT {
            return Err(YtdlpError::ExtractorFailed);
        }
        Ok(v)
    };
    let read_err = async {
        let (mut err, mut v) = (err, Vec::new());
        (&mut err).take(MAX_STDERR).read_to_end(&mut v).await?;
        tokio::io::copy(&mut err, &mut tokio::io::sink()).await?;
        Ok::<_, YtdlpError>(v)
    };
    let work = async {
        let (stdout, stderr) = tokio::try_join!(read_out, read_err)?;
        let status = child.wait().await?;
        Ok(Output {
            ok: status.success(),
            stdout,
            stderr,
        })
    };
    // on a timeout the child is dropped, and so killed
    tokio::time::timeout(deadline, work)
        .await
        .map_err(|_| YtdlpError::TimedOut)?
}

fn parse(out: &Output) -> Result<Info, YtdlpError> {
    serde_json::from_slice(&out.stdout).map_err(|_| YtdlpError::ExtractorFailed)
}

/// Resolves a site URL (`catt/cli.py:290-302`). A playlist takes entry 0, or `random(len)`'s
/// entry when given (`-r`), resolved by a second run.
pub async fn resolve(
    req: &Request,
    random: Option<&dyn Fn(usize) -> usize>,
) -> Result<Media, YtdlpError> {
    let first = run(&argv(req, &req.url, true), req.deadline).await?;
    // AC6 as written: any first-run failure, a format one included (`catt/stream_info.py:251`)
    if !first.ok {
        return Err(YtdlpError::RemoteNotFound);
    }
    let info = parse(&first)?;
    let Some(entries) = info.entries else {
        return media(info, false);
    };
    if entries.is_empty() {
        return Err(YtdlpError::EmptyPlaylist);
    }
    let i = random.map_or(0, |r| r(entries.len()));
    let url = entries
        .get(i)
        .and_then(|e| e.as_ref()?.url.as_deref())
        .ok_or(YtdlpError::ExtractorFailed)?;
    let second = run(&argv(req, url, false), req.deadline).await?;
    if !second.ok {
        let format = String::from_utf8_lossy(&second.stderr).contains(FORMAT_UNAVAILABLE);
        return Err(match format {
            true => YtdlpError::NoFormat,
            false => YtdlpError::ExtractorFailed,
        });
    }
    media(parse(&second)?, random.is_none())
}

/// A uniformly random index in `0..len` without a crate.
// ponytail: `RandomState`'s per-process keys over the clock; the modulo bias is nil for playlist
// sizes. Use a real RNG if anything needs cryptographic or exactly uniform picks.
pub fn random_index(len: usize) -> usize {
    use std::hash::BuildHasher;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    (std::hash::RandomState::new().hash_one(nanos) % len.max(1) as u64) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(json: &str) -> Info {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn selectors_by_type_and_model() {
        assert_eq!(format_selector("cast", None), STANDARD_FORMAT);
        assert_eq!(format_selector("audio", None), AUDIO_FORMAT);
        assert_eq!(
            format_selector("group", Some("Chromecast Ultra")),
            AUDIO_FORMAT
        );
        assert_eq!(
            format_selector("cast", Some("Chromecast Ultra")),
            ULTRA_FORMAT
        );
        assert_eq!(format_selector("cast", Some("MIBOX3")), ULTRA_FORMAT);
        assert_eq!(format_selector("cast", Some("Chromecast")), STANDARD_FORMAT);
        assert_eq!(cast_type(Some("Chromecast Audio")), "audio");
        assert_eq!(cast_type(Some("Google Cast Group")), "group");
        assert_eq!(cast_type(Some("Chromecast Ultra")), "cast");
        assert_eq!(cast_type(None), "cast");
    }

    // AC3: the selector reaches the argv, standard, audio and Ultra
    #[test]
    fn argv_places_the_selector_flags_and_url() {
        for (kind, model, selector) in [
            ("cast", None, STANDARD_FORMAT),
            ("audio", None, AUDIO_FORMAT),
            ("cast", Some("Chromecast Ultra"), ULTRA_FORMAT),
        ] {
            let req = Request {
                url: "-J".into(),
                format: format_selector(kind, model).into(),
                flags: vec!["--proxy".into(), "p".into()],
                no_playlist: true,
                deadline: DEADLINE,
            };
            assert_eq!(
                argv(&req, &req.url, true),
                [
                    "-J",
                    "--quiet",
                    "--no-warnings",
                    "--flat-playlist",
                    "--format",
                    selector,
                    "--proxy",
                    "p",
                    "--no-playlist",
                    "--",
                    "-J"
                ]
            );
            assert_eq!(
                argv(&req, "u", false),
                [
                    "-J",
                    "--quiet",
                    "--no-warnings",
                    "--format",
                    selector,
                    "--proxy",
                    "p",
                    "--",
                    "u"
                ]
            );
        }
    }

    #[test]
    fn option_kinds() {
        let list = ["1".to_owned(), "3".to_owned()];
        let (format, flags) = options([
            ("format", Value::Str("worst")),
            ("playlist_items", Value::List(&list)),
            ("noplaylist", Value::Bool(false)),
            ("nocheckcertificate", Value::Bool(false)),
            ("quiet", Value::Bool(true)),
            ("format", Value::Str("bestaudio")),
        ])
        .unwrap();
        assert_eq!(format.as_deref(), Some("bestaudio"));
        assert_eq!(flags, ["--playlist-items", "1,3", "--yes-playlist"]);
        for (key, value) in [
            ("noplaylist", Value::Str("maybe")),
            ("proxy", Value::Bool(true)),
            ("nocheckcertificate", Value::List(&list)),
        ] {
            let e = option_args(key, value).unwrap_err().to_string();
            assert_eq!(e, format!("Invalid value for yt-dlp option \"{key}\""));
        }
        for key in ["bogus", "", " format", "Format"] {
            let e = option_args(key, Value::Str("1")).unwrap_err().to_string();
            assert_eq!(e, format!("Unsupported yt-dlp option \"{key}\""));
        }
    }

    #[test]
    fn json_model() {
        let m = media(info(r#"{"url":"u","title":"T","duration":null}"#), false).unwrap();
        assert_eq!(
            (m.live, m.title.as_str(), m.content_type),
            (Some(true), "T", SITE_MIME)
        );
        let m = media(info(r#"{"url":"u","duration":12.5}"#), false).unwrap();
        assert_eq!((m.live, m.id), (Some(false), None));
        let m = media(info(r#"{"id":"v1","url":"u"}"#), false).unwrap();
        assert_eq!(m.id.as_deref(), Some("v1"));
        let m = media(info(r#"{"id":123,"url":"u"}"#), false).unwrap();
        assert_eq!(m.id.as_deref(), Some("123"));
        let m = media(info(r#"{"id":true,"url":"u"}"#), false).unwrap();
        assert_eq!(m.id, None);
        assert_eq!(media(info(r#"{"url":"u"}"#), false).unwrap().live, None);
        let direct = r#"{"url":"u","title":"x","direct":true,"webpage_url_basename":"a.b.mkv"}"#;
        let m = media(info(direct), false).unwrap();
        assert_eq!(
            (m.title.as_str(), m.content_type),
            ("a.b", "video/x-matroska")
        );
        let list = info(r#"{"entries":[null,{"url":"e1"}]}"#).entries.unwrap();
        assert!(list[0].is_none() && list[1].is_some());
        assert!(matches!(
            media(info(r#"{"title":"no url"}"#), false),
            Err(YtdlpError::ExtractorFailed)
        ));
    }

    #[test]
    fn subtitle_tracks_keep_document_order() {
        let i = info(
            r#"{"url":"u","subtitles":{
                "zh":[{"ext":"srt","url":"s"},{"ext":"vtt","url":"z.vtt","name":"Chinese"}],
                "en":[{"ext":"ttml","url":"t"}],
                "af":[],
                "de":[{"ext":"vtt","url":"d.vtt"}]}}"#,
        );
        let t = media(i, false).unwrap().tracks;
        let got: Vec<_> = t
            .iter()
            .map(|t| (t.id, t.name.as_str(), t.url.as_str()))
            .collect();
        assert_eq!(got, [(1, "[zh] Chinese", "z.vtt"), (4, "[de] de", "d.vtt")]);
    }

    #[test]
    fn random_index_stays_in_range() {
        for len in 1..50 {
            assert!(random_index(len) < len);
        }
    }
}
