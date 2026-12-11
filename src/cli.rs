//! The command line: catt's commands, flags and argument types, as clap derive types.
//!
//! Only parsing lives here; `main.rs` dispatches and `cmd/` does the work. Later stories never edit
//! this file, so every flag a command will need is parsed now.
// Commands read these fields as their stories land (17.3-17.12); until then most are unread.
#![allow(dead_code)]

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// The release codename `batt --version` prints after the version.
pub const CODENAME: &str = "Quiet Signal";

/// The `--version` line, in catt's shape: `batt v<version>, <codename>.`
pub fn version_line() -> String {
    format!("batt v{}, {CODENAME}.", batt::VERSION)
}

#[derive(Debug, Parser)]
#[command(
    name = "batt",
    about = "Cast videos, files and web pages to Chromecast devices (a catt replacement).",
    disable_version_flag = true,
    disable_help_subcommand = true,
    arg_required_else_help = true
)]
pub struct Cli {
    /// The Chromecast to use: its name, an alias or its IP address.
    #[arg(short, long, value_name = "NAME_OR_IP")]
    pub device: Option<String>,

    /// Print the version and exit.
    #[arg(long)]
    pub version: bool,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
#[command(rename_all = "snake_case")]
pub enum Command {
    /// Play a video, audio file or image (a URL or a local file).
    Cast(CastArgs),
    /// Show a web page on the device.
    CastSite(SiteArgs),
    #[command(flatten)]
    Queue(QueueCommand),
    #[command(flatten)]
    Control(ControlCommand),
    #[command(flatten)]
    Info(InfoCommand),
    /// List the Chromecasts on the local network.
    Scan(ScanArgs),
    #[command(flatten)]
    State(StateCommand),
    /// List, choose or hide subtitle tracks.
    Subs(SubsArgs),
    #[command(flatten)]
    Config(ConfigCommand),
}

#[derive(Debug, Args)]
pub struct CastArgs {
    /// URL or local file to play (`-` reads it from stdin).
    pub video_url: String,
    /// Subtitles file or URL.
    #[arg(short, long, value_name = "SUB")]
    pub subtitles: Option<String>,
    /// Use the default media receiver (batt always does; accepted for compatibility).
    #[arg(short, long)]
    pub force_default: bool,
    /// For a playlist, play one entry picked at random.
    #[arg(short, long)]
    pub random_play: bool,
    /// Do not look for subtitles next to a local file.
    #[arg(long)]
    pub no_subs: bool,
    /// For a URL naming a video and a playlist, play only the video.
    #[arg(short, long)]
    pub no_playlist: bool,
    /// A yt-dlp option as key=value; repeatable.
    #[arg(short, long = "ytdl-option", value_name = "OPT", value_parser = parse_ytdl_option)]
    pub ytdl_option: Vec<YtdlOption>,
    /// Start at this position.
    #[arg(short = 't', long, value_name = "TIME", value_parser = parse_time)]
    pub seek_to: Option<u64>,
    /// Title shown on the device.
    #[arg(short = 'l', long, value_name = "TITLE")]
    pub title: Option<String>,
    /// Volume, 0-100.
    #[arg(short, long, value_name = "LVL", value_parser = clap::value_parser!(u8).range(0..=100))]
    pub volume: Option<u8>,
    /// Wait until playback ends before exiting.
    #[arg(short, long)]
    pub block: bool,
    /// Force the stream type (for debugging).
    #[arg(long, value_enum, ignore_case = true)]
    pub stream_type: Option<StreamType>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum StreamType {
    #[value(name = "NONE")]
    None,
    #[value(name = "BUFFERED")]
    Buffered,
    #[value(name = "LIVE")]
    Live,
}

#[derive(Debug, Args)]
pub struct SiteArgs {
    /// The page's URL.
    pub url: String,
}

// clap's `rename_all` on a subcommand enum also renames its variants' flags, so two-word flags in
// struct variants spell their `long` out.
#[derive(Debug, Subcommand)]
#[command(rename_all = "snake_case")]
pub enum QueueCommand {
    /// Add a video to the device's queue.
    Add {
        video_url: String,
        /// Put it right after the current item.
        #[arg(short = 'n', long = "play-next")]
        play_next: bool,
    },
    /// Remove a video from the queue.
    Remove { video_url: String },
    /// Empty the queue.
    Clear,
}

#[derive(Debug, Subcommand)]
#[command(rename_all = "snake_case")]
pub enum ControlCommand {
    /// Pause playback.
    Pause,
    /// Resume playback.
    Play,
    /// Pause if playing, play if paused.
    PlayToggle,
    /// Skip to the end of the current item.
    Skip,
    /// Stop playback and close the receiver app.
    Stop {
        /// Launch another app first, for devices that ignore a plain stop.
        #[arg(short, long)]
        force: bool,
    },
    /// Go back by TIME (default 30 seconds).
    Rewind {
        #[arg(value_name = "TIME", value_parser = parse_time, default_value = "30")]
        time: u64,
    },
    /// Go forward by TIME (default 30 seconds).
    Ffwd {
        #[arg(value_name = "TIME", value_parser = parse_time, default_value = "30")]
        time: u64,
    },
    /// Jump to position TIME.
    Seek {
        #[arg(value_name = "TIME", value_parser = parse_time)]
        time: u64,
    },
    /// Set the volume to LVL (0-100).
    Volume {
        #[arg(value_name = "LVL", value_parser = clap::value_parser!(u8).range(0..=100))]
        level: u8,
    },
    /// Raise the volume by DELTA (1-100, default 10).
    Volumeup {
        #[arg(value_name = "DELTA", value_parser = clap::value_parser!(u8).range(1..=100), default_value_t = 10)]
        delta: u8,
    },
    /// Lower the volume by DELTA (1-100, default 10).
    Volumedown {
        #[arg(value_name = "DELTA", value_parser = clap::value_parser!(u8).range(1..=100), default_value_t = 10)]
        delta: u8,
    },
    /// Mute (default) or unmute.
    Volumemute {
        #[arg(value_name = "MUTED", action = clap::ArgAction::Set, value_parser = parse_bool, default_value = "true")]
        muted: bool,
    },
}

#[derive(Debug, Subcommand)]
#[command(rename_all = "snake_case")]
pub enum InfoCommand {
    /// Show what is playing.
    Status,
    /// Show everything the device reports about what is playing.
    Info {
        /// Print JSON.
        #[arg(short, long = "json-output")]
        json_output: bool,
    },
}

#[derive(Debug, Args)]
pub struct ScanArgs {
    /// Print JSON.
    #[arg(short, long)]
    pub json_output: bool,
}

#[derive(Debug, Subcommand)]
#[command(rename_all = "snake_case")]
pub enum StateCommand {
    /// Save what the device is playing, to PATH or the config folder.
    Save { path: Option<PathBuf> },
    /// Play again what `save` stored.
    Restore { path: Option<PathBuf> },
}

#[derive(Debug, Args)]
pub struct SubsArgs {
    /// Show this subtitle track.
    pub track_id: Option<i64>,
    /// Hide subtitles.
    #[arg(short = 'n', long)]
    pub off: bool,
    /// List the subtitle tracks.
    #[arg(short, long)]
    pub list: bool,
}

#[derive(Debug, Subcommand)]
#[command(rename_all = "snake_case")]
pub enum ConfigCommand {
    /// Deprecated: use set_default.
    WriteConfig,
    /// Make the device given with -d the default.
    SetDefault,
    /// Forget the default device.
    DelDefault,
    /// Give the device given with -d the alias NAME.
    SetAlias { name: String },
    /// Remove the alias of the device given with -d.
    DelAlias,
}

/// A `-y key=value` option. The value is a list (`[a, b]`, `[]`), a boolean (`true`/`false`, any
/// case) or else the string as given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YtdlOption {
    pub key: String,
    pub value: YtdlValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YtdlValue {
    List(Vec<String>),
    Bool(bool),
    Str(String),
}

/// TIME: `S`, `M:S` or `H:M:S` of whole numbers; with more than one part none may exceed 59.
/// Returns seconds.
pub fn parse_time(s: &str) -> Result<u64, String> {
    let bad = || format!("`{s}` is not a time (S, M:S or H:M:S)");
    let parts = s
        .split(':')
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| bad())?;
    if parts.len() > 3 || (parts.len() > 1 && parts.iter().any(|&p| p > 59)) {
        return Err(bad());
    }
    parts
        .iter()
        .try_fold(0u64, |acc, &p| acc.checked_mul(60)?.checked_add(p))
        .ok_or_else(bad)
}

/// click's BOOL words, case-insensitive.
pub fn parse_bool(s: &str) -> Result<bool, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "t" | "yes" | "y" | "on" => Ok(true),
        "0" | "false" | "f" | "no" | "n" | "off" => Ok(false),
        _ => Err(format!("`{s}` is not a boolean")),
    }
}

pub fn parse_ytdl_option(s: &str) -> Result<YtdlOption, String> {
    let Some((key, raw)) = s.split_once('=') else {
        return Err(format!("`{s}` is not key=value"));
    };
    let trimmed = raw.trim();
    let value = if let Some(inner) = trimmed.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
        let inner = inner.trim();
        if inner.is_empty() {
            YtdlValue::List(Vec::new())
        } else {
            YtdlValue::List(inner.split(',').map(|i| i.trim().to_string()).collect())
        }
    } else if trimmed.eq_ignore_ascii_case("true") {
        YtdlValue::Bool(true)
    } else if trimmed.eq_ignore_ascii_case("false") {
        YtdlValue::Bool(false)
    } else {
        YtdlValue::Str(raw.to_string())
    };
    Ok(YtdlOption {
        key: key.to_string(),
        value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn clap_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn time_to_seconds() {
        assert_eq!(parse_time("90"), Ok(90));
        assert_eq!(parse_time("1:30"), Ok(90));
        assert_eq!(parse_time("1:01:30"), Ok(3690));
        assert_eq!(parse_time("0:59:59"), Ok(3599));
        for bad in ["1:60", "60:00", "1:2:3:4", "x", "", "1:", "-5", "1:-5"] {
            assert!(parse_time(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn bool_words() {
        for t in ["1", "TRUE", "t", "Yes", "y", "on"] {
            assert_eq!(parse_bool(t), Ok(true), "{t}");
        }
        for f in ["0", "false", "F", "no", "N", "OFF"] {
            assert_eq!(parse_bool(f), Ok(false), "{f}");
        }
        assert!(parse_bool("maybe").is_err());
    }

    #[test]
    fn ytdl_values() {
        let v = |s| parse_ytdl_option(s).map(|o| (o.key, o.value));
        let s = |x: &str| x.to_string();
        assert_eq!(
            v("fmt=[a, b ,c]"),
            Ok((s("fmt"), YtdlValue::List(vec![s("a"), s("b"), s("c")])))
        );
        assert_eq!(v("fmt=[ ]"), Ok((s("fmt"), YtdlValue::List(vec![]))));
        assert_eq!(v("x=TRUE"), Ok((s("x"), YtdlValue::Bool(true))));
        assert_eq!(v("x= false "), Ok((s("x"), YtdlValue::Bool(false))));
        assert_eq!(v("q=a=b"), Ok((s("q"), YtdlValue::Str(s("a=b")))));
        assert_eq!(v("q= a "), Ok((s("q"), YtdlValue::Str(s(" a ")))));
        assert!(parse_ytdl_option("novalue").is_err());
    }
}
