// SPDX-License-Identifier: MIT OR Apache-2.0

//! Subtitles for `cast` (17.8), as catt's `SubsInfo` and `guess_subs` (`catt/subs_info.py`,
//! `catt/util.py:86-98`): the `-s` checks, finding a local video's subtitles, reading a local
//! file (UTF-8, else ISO-8859-15), SRT to WebVTT, and the one fetch of a remote file.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// The largest remote subtitle file read.
pub const MAX_REMOTE: u64 = 5 * 1024 * 1024;
const EXTENSIONS: [&str; 3] = ["srt", "vtt", "ttml"];
const SUBRIP: &str = "application/x-subrip";

#[derive(Debug, thiserror::Error)]
pub enum SubsError {
    #[error(
        "Invalid subtitle format. Only srt, vtt, and ttml are supported.\n(Timing, bold/italics, and positioning are honored; other styling is dropped.)"
    )]
    Format,
    #[error("Subtitles file [{0}] does not exist")]
    Missing(String),
    #[error("Could not find the proper encoding of {0}. Please convert it to utf-8")]
    Encoding(String),
    #[error("Remote subtitles file not found")]
    RemoteNotFound,
    #[error("Remote subtitles file could not be fetched: {0}")]
    Fetch(String),
}

/// Where the subtitles come from.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Local(PathBuf),
    /// A URL (`://`), as given.
    Remote(String),
}

/// What goes into the `LOAD`'s text track.
#[derive(Debug, Clone, PartialEq)]
pub enum SubsInfo {
    /// WebVTT (or TTML) text as UTF-8, to serve from the local file server.
    Local(Vec<u8>),
    /// The original URL, put in the track as it is; nothing is served.
    Url(String),
}

/// `-s ARG` as catt checks it before casting (`catt/cli.py:111-122`): a URL (`://`) is taken as
/// it is; a local path needs a `.srt`, `.vtt` or `.ttml` extension (any case) and must be a file.
pub fn source(arg: &OsStr) -> Result<Source, SubsError> {
    let text = arg.to_string_lossy();
    if text.contains("://") {
        return Ok(Source::Remote(text.into_owned()));
    }
    let path = PathBuf::from(arg);
    if !has_subs_extension(&path) {
        return Err(SubsError::Format);
    }
    if !path.is_file() {
        return Err(SubsError::Missing(text.into_owned()));
    }
    Ok(Source::Local(path))
}

fn extension(path: &Path) -> String {
    let ext = path.extension().unwrap_or_default();
    ext.to_string_lossy().to_lowercase()
}

fn has_subs_extension(path: &Path) -> bool {
    EXTENSIONS.contains(&extension(path).as_str())
}

/// The subtitles next to a local video: in its directory, sorted by name, the first file (not a
/// directory, FIFO or dangling link: reading one would block or fail), whose lower-cased stem starts with the video's lower-cased stem and whose
/// extension is `.srt`, `.vtt` or `.ttml` (any case). `None` when there is none or the directory
/// cannot be read.
pub fn find(video: &Path) -> Option<PathBuf> {
    let stem = |p: &Path| {
        let s = p.file_stem().unwrap_or_default();
        s.to_string_lossy().to_lowercase()
    };
    let want = stem(video);
    let dir = match video.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let mut names: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    names.sort();
    names
        .into_iter()
        .find(|p| p.is_file() && stem(p).starts_with(&want) && has_subs_extension(p))
}

/// Reads and converts `source`: a local file always becomes `Local`; a remote one is fetched once
/// (bounded by `timeout` and `MAX_REMOTE`) and becomes `Local` only when its `Content-Type` is
/// SubRip (it is then converted), else `Url`. Blocking: inside a runtime, call it through
/// `spawn_blocking`.
pub fn load(source: &Source, timeout: Duration) -> Result<SubsInfo, SubsError> {
    match source {
        Source::Local(path) => load_local(path).map(SubsInfo::Local),
        Source::Remote(url) => fetch(url, timeout),
    }
}

/// A local file as UTF-8 WebVTT bytes (an `.srt` converted). A file that cannot be read gets
/// catt's encoding error (ISO-8859-15 decodes any bytes, so that is the only way to reach it).
pub fn load_local(path: &Path) -> Result<Vec<u8>, SubsError> {
    let bytes = std::fs::read(path)
        .map_err(|_| SubsError::Encoding(path.to_string_lossy().into_owned()))?;
    let text = decode(bytes);
    let text = match extension(path) == "srt" {
        true => srt_to_vtt(&text),
        false => text,
    };
    Ok(text.into_bytes())
}

/// UTF-8, else ISO-8859-15 (Latin-1 with eight code points changed, `€` among them).
pub fn decode(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => e.into_bytes().into_iter().map(latin9).collect(),
    }
}

fn latin9(b: u8) -> char {
    match b {
        0xA4 => '€',
        0xA6 => 'Š',
        0xA8 => 'š',
        0xB4 => 'Ž',
        0xB8 => 'ž',
        0xBC => 'Œ',
        0xBD => 'œ',
        0xBE => 'Ÿ',
        b => char::from(b),
    }
}

/// catt's `_convert_srt_to_webvtt`: every line holding ` --> ` has its `,` replaced by `.`, and
/// `WEBVTT` and a blank line go first.
pub fn srt_to_vtt(text: &str) -> String {
    let lines: Vec<String> = text
        .split('\n')
        .map(|l| match l.contains(" --> ") {
            true => l.replace(',', "."),
            false => l.to_owned(),
        })
        .collect();
    format!("WEBVTT\n\n{}", lines.join("\n"))
}

/// The one `GET` of a remote subtitle file. An HTTP status of 400 or more is `RemoteNotFound`;
/// the body is read (at most `MAX_REMOTE`) only when it is SubRip, to convert it.
// ring, deprecated by rustls 0.23.48: as castv2's `tls_config` (no aws-lc-rs C build)
#[allow(deprecated)]
fn fetch(url: &str, timeout: Duration) -> Result<SubsInfo, SubsError> {
    let fail = |e: ureq::Error| SubsError::Fetch(e.to_string());
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .tls_config(tls)
        .build()
        .into();
    let mut reply = agent.get(url).call().map_err(fail)?;
    if reply.status().as_u16() >= 400 {
        return Err(SubsError::RemoteNotFound);
    }
    let subrip = reply
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains(SUBRIP));
    if !subrip {
        return Ok(SubsInfo::Url(url.to_owned()));
    }
    let body = reply
        .body_mut()
        .with_config()
        .limit(MAX_REMOTE)
        .read_to_vec()
        .map_err(fail)?;
    Ok(SubsInfo::Local(srt_to_vtt(&decode(body)).into_bytes()))
}
