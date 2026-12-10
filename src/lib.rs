//! batt: a Rust drop-in replacement for catt (Cast All The Things).
//!
//! The module layout is fixed here once (castiron Epic 17); each story owns its module file.

/// Cast v2 sender: TLS on 8009, the CastMessage framing, receiver and media namespaces (17.2).
pub mod castv2;
/// catt's config file (`catt.cfg`): default device and aliases (17.4).
pub mod config;
/// The Default Media Receiver controller: launch, load, controls, volume, status (17.5).
pub mod controller;
/// Device discovery over mDNS and `-d NAME_OR_IP` resolution (17.3).
pub mod discovery;
/// The receiver's media queue: add, remove, clear (17.10).
pub mod queue;
/// The local file HTTP server for casting files from disk (17.7).
pub mod serve;
/// cast_site: a web page on the TV (17.12).
pub mod site;
/// save / restore of a device's playback state (17.11).
pub mod state;
/// Subtitles: SRT to WebVTT, finding a local file's subtitles, text tracks (17.8).
pub mod subs;
/// Site URLs through the `yt-dlp` binary (17.9).
pub mod ytdlp;

/// The version `batt --version` prints.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
