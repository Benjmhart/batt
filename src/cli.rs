//! The command line: catt's commands, flags and argument types, as clap derive types.
//!
//! Only parsing lives here; `main.rs` dispatches and `cmd/` does the work. Later stories are not meant
//! to edit this file, so every flag a command will need is parsed now; rules between parsed values
//! (such as `-y` implying `-f`) belong to the command's `cmd/` file.
//!
//! Integers are read as Python's `int()` reads them (catt's types are click's, over `int()`).
// The `#[allow(dead_code)]`s below: commands read these fields as their stories land (17.3-17.12).

use std::ffi::OsString;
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
    #[arg(short, long, value_name = "NAME_OR_IP", allow_hyphen_values = true)]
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

#[allow(dead_code)] // stub until 17.x
#[derive(Debug, Args)]
pub struct CastArgs {
    /// URL or local file to play (`-` reads it from stdin). An `OsString`: a file name need not be UTF-8.
    pub video_url: OsString,
    /// Subtitles file or URL.
    #[arg(short, long, value_name = "SUB", allow_hyphen_values = true)]
    pub subtitles: Option<OsString>,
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
    #[arg(short, long = "ytdl-option", value_name = "OPT", value_parser = parse_ytdl_option, allow_hyphen_values = true)]
    pub ytdl_option: Vec<YtdlOption>,
    /// Start at this position.
    #[arg(short = 't', long, value_name = "TIME", value_parser = parse_time, allow_hyphen_values = true)]
    pub seek_to: Option<i64>,
    /// Title shown on the device.
    #[arg(short = 'l', long, value_name = "TITLE", allow_hyphen_values = true)]
    pub title: Option<String>,
    /// Volume, 0-100.
    #[arg(short, long, value_name = "LVL", value_parser = parse_lvl)]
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

#[allow(dead_code)] // stub until 17.x
#[derive(Debug, Args)]
pub struct SiteArgs {
    /// The page's URL.
    pub url: String,
}

// clap's `rename_all` on a subcommand enum also renames its variants' flags, so two-word flags in
// struct variants spell their `long` out.
#[allow(dead_code)] // stub until 17.x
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

#[allow(dead_code)] // stub until 17.x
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
        time: i64,
    },
    /// Go forward by TIME (default 30 seconds).
    Ffwd {
        #[arg(value_name = "TIME", value_parser = parse_time, default_value = "30")]
        time: i64,
    },
    /// Jump to position TIME.
    Seek {
        #[arg(value_name = "TIME", value_parser = parse_time)]
        time: i64,
    },
    /// Set the volume to LVL (0-100).
    Volume {
        #[arg(value_name = "LVL", value_parser = parse_lvl)]
        level: u8,
    },
    /// Raise the volume by DELTA (1-100, default 10).
    Volumeup {
        #[arg(value_name = "DELTA", value_parser = parse_delta, default_value = "10")]
        delta: u8,
    },
    /// Lower the volume by DELTA (1-100, default 10).
    Volumedown {
        #[arg(value_name = "DELTA", value_parser = parse_delta, default_value = "10")]
        delta: u8,
    },
    /// Mute (default) or unmute.
    Volumemute {
        #[arg(value_name = "MUTED", action = clap::ArgAction::Set, value_parser = parse_bool, default_value = "true")]
        muted: bool,
    },
}

#[allow(dead_code)] // stub until 17.x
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

#[allow(dead_code)] // stub until 17.x
#[derive(Debug, Args)]
pub struct ScanArgs {
    /// Print JSON.
    #[arg(short, long)]
    pub json_output: bool,
}

#[allow(dead_code)] // stub until 17.x
#[derive(Debug, Subcommand)]
#[command(rename_all = "snake_case")]
pub enum StateCommand {
    /// Save what the device is playing, to PATH or the config folder.
    Save { path: Option<PathBuf> },
    /// Play again what `save` stored.
    Restore { path: Option<PathBuf> },
}

#[allow(dead_code)] // stub until 17.x
#[derive(Debug, Args)]
pub struct SubsArgs {
    /// Show this subtitle track.
    #[arg(value_parser = parse_int)]
    pub track_id: Option<i64>,
    /// Hide subtitles.
    #[arg(short = 'n', long)]
    pub off: bool,
    /// List the subtitle tracks.
    #[arg(short, long)]
    pub list: bool,
}

#[allow(dead_code)] // stub until 17.x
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
#[allow(dead_code)] // stub until 17.x
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YtdlOption {
    pub key: String,
    pub value: YtdlValue,
}

#[allow(dead_code)] // stub until 17.x
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YtdlValue {
    List(Vec<String>),
    Bool(bool),
    Str(String),
}

/// An integer as Python's `int()` reads it: surrounding whitespace, an optional sign, `_` between
/// digits. Beyond `i64` it fails (Python has no limit; no catt value comes near it).
fn py_int(s: &str) -> Option<i64> {
    let t = s.trim();
    let digits = t.strip_prefix(['+', '-']).unwrap_or(t);
    let groups_ok = digits
        .split('_')
        .all(|g| !g.is_empty() && g.bytes().all(|b| b.is_ascii_digit()));
    if !groups_ok {
        return None;
    }
    t.replace('_', "").parse().ok()
}

/// click's INT.
pub fn parse_int(s: &str) -> Result<i64, String> {
    py_int(s).ok_or_else(|| format!("`{s}` is not an integer"))
}

fn int_in(s: &str, lo: u8, hi: u8) -> Result<u8, String> {
    py_int(s)
        .and_then(|v| u8::try_from(v).ok())
        .filter(|v| (lo..=hi).contains(v))
        .ok_or_else(|| format!("`{s}` is not an integer from {lo} to {hi}"))
}

/// LVL: 0-100.
pub fn parse_lvl(s: &str) -> Result<u8, String> {
    int_in(s, 0, 100)
}

/// DELTA: 1-100.
pub fn parse_delta(s: &str) -> Result<u8, String> {
    int_in(s, 1, 100)
}

/// TIME: `S`, `M:S` or `H:M:S` of integers; with more than one part none may exceed 59. Returns
/// seconds. As in catt a part may be negative (`1:-5` is 55), so the result can be too.
pub fn parse_time(s: &str) -> Result<i64, String> {
    let bad = || format!("`{s}` is not a time (S, M:S or H:M:S)");
    let parts = s
        .split(':')
        .map(py_int)
        .collect::<Option<Vec<_>>>()
        .ok_or_else(bad)?;
    if parts.len() > 3 || (parts.len() > 1 && parts.iter().any(|&p| p > 59)) {
        return Err(bad());
    }
    parts
        .iter()
        .try_fold(0i64, |acc, &p| acc.checked_mul(60)?.checked_add(p))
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
        // Python int() forms, as catt takes them.
        assert_eq!(parse_time("1:-5"), Ok(55));
        assert_eq!(parse_time("-5"), Ok(-5));
        assert_eq!(parse_time(" 1: 30 "), Ok(90));
        assert_eq!(parse_time("+1_0"), Ok(10));
        for bad in [
            "1:60", "60:00", "1:2:3:4", "x", "", "1:", "1__0", "_1", "1_", "+-1", "- 1",
        ] {
            assert!(parse_time(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ints_and_ranges() {
        assert_eq!(parse_lvl(" 0"), Ok(0));
        assert_eq!(parse_lvl("1_00"), Ok(100));
        assert_eq!(parse_delta("+1"), Ok(1));
        assert_eq!(parse_int("-2"), Ok(-2));
        for bad in ["101", "-1", "256", "x", ""] {
            assert!(parse_lvl(bad).is_err(), "{bad}");
        }
        assert!(parse_delta("0").is_err());
    }

    #[test]
    fn defaults_and_repeats() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from([&["batt"], args].concat())
                .ok()
                .and_then(|c| c.command)
        };
        let control = |args: &[&str]| match parse(args) {
            Some(Command::Control(c)) => Some(c),
            _ => None,
        };
        assert!(matches!(
            control(&["rewind"]),
            Some(ControlCommand::Rewind { time: 30 })
        ));
        assert!(matches!(
            control(&["ffwd"]),
            Some(ControlCommand::Ffwd { time: 30 })
        ));
        assert!(matches!(
            control(&["volumeup"]),
            Some(ControlCommand::Volumeup { delta: 10 })
        ));
        assert!(matches!(
            control(&["volumedown"]),
            Some(ControlCommand::Volumedown { delta: 10 })
        ));
        assert!(matches!(
            control(&["volumemute"]),
            Some(ControlCommand::Volumemute { muted: true })
        ));
        let Some(Command::Cast(cast)) = parse(&[
            "cast", "u", "-t", "1:30", "-y", "a=1", "-y", "b=2", "-l", "-Live-",
        ]) else {
            panic!("cast did not parse");
        };
        assert_eq!(cast.seek_to, Some(90));
        assert_eq!(cast.ytdl_option.len(), 2);
        assert_eq!(cast.title.as_deref(), Some("-Live-"));
        let cli = Cli::try_parse_from(["batt", "-d", "-den", "pause"]).ok();
        assert_eq!(cli.and_then(|c| c.device).as_deref(), Some("-den"));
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
