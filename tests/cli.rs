//! The command-line surface: every catt command and flag parses, argument types, exit codes.

use std::process::{Command, Output};

fn batt(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_batt"))
        .args(args)
        .output()
        .unwrap()
}

fn code(args: &[&str]) -> i32 {
    batt(args).status.code().unwrap()
}

/// Every stub command with every flag, long and short. All parse, so each reaches its stub.
/// `cast_site` moved to `IMPLEMENTED` by 17.12; `PARSES` holds only stub commands.
const PARSES: &[&[&str]] = &[];

/// Implemented commands with every flag: they parse, checked through `--help` (exit 0) so no run touches the LAN.
const IMPLEMENTED: &[&[&str]] = &[
    &["cast_site", "--help"],
    &[
        "cast",
        "http://h/a.mp4",
        "--subtitles",
        "s.srt",
        "--force-default",
        "--random-play",
        "--no-subs",
        "--no-playlist",
        "--ytdl-option",
        "a=1",
        "--seek-to",
        "1:30",
        "--title",
        "T",
        "--volume",
        "50",
        "--block",
        "--stream-type",
        "live",
    ],
    &[
        "cast",
        "http://h/a",
        "-s",
        "s.srt",
        "-f",
        "-r",
        "-n",
        "-y",
        "a=1",
        "-y",
        "b=2",
        "-t",
        "90",
        "-l",
        "T",
        "-v",
        "0",
        "-b",
    ],
    &["cast", "-", "--stream-type", "BUFFERED"],
    &["cast", "u", "-t", "-5"],
    &[
        "cast",
        "a.mp4",
        "--stream-type",
        "None",
        "-t",
        "1:01:30",
        "-v",
        "100",
    ],
    &["subs"],
    &["subs", "2"],
    &["subs", "-n"],
    &["subs", "--off"],
    &["subs", "-l"],
    &["subs", "--list"],
    &["scan"],
    &["scan", "-j"],
    &["scan", "--json-output"],
    &["write_config"],
    &["set_default"],
    &["del_default"],
    &["set_alias", "den"],
    &["del_alias"],
    &["-d", "Den TV", "set_default"],
    &["pause"],
    &["play"],
    &["play_toggle"],
    &["skip"],
    &["stop"],
    &["stop", "-f"],
    &["stop", "--force"],
    &["rewind"],
    &["rewind", "10"],
    &["ffwd"],
    &["ffwd", "1:00"],
    &["seek", "90"],
    &["seek", "1:30"],
    &["seek", "1:01:30"],
    &["volume", "0"],
    &["volume", "100"],
    &["volumeup"],
    &["volumeup", "1"],
    &["volumedown"],
    &["volumedown", "100"],
    &["volumemute"],
    &["volumemute", "off"],
    &["volumemute", "NO"],
    &["volumemute", "1"],
    &["-d", "Den TV", "pause"],
    &["--device", "192.168.1.68", "volume", "5"],
    &["status"],
    &["info"],
    &["info", "-j"],
    &["info", "--json-output"],
    &["-d", "Den TV", "info", "-j"],
    &["save"],
    &["save", "s.json"],
    &["restore"],
    &["restore", "s.json"],
    &["add", "http://h/a"],
    &["add", "http://h/a", "-n"],
    &["add", "http://h/a", "--play-next"],
    &["remove", "http://h/a"],
    &["clear"],
];

/// Every catt command name, for the compat-table check.
const COMMANDS: &[&str] = &[
    "cast",
    "cast_site",
    "add",
    "remove",
    "clear",
    "pause",
    "play",
    "play_toggle",
    "stop",
    "rewind",
    "ffwd",
    "seek",
    "skip",
    "volume",
    "volumeup",
    "volumedown",
    "volumemute",
    "status",
    "info",
    "scan",
    "save",
    "restore",
    "subs",
    "write_config",
    "set_default",
    "del_default",
    "set_alias",
    "del_alias",
];

#[test]
fn every_command_and_flag_parses_to_its_stub() {
    for args in PARSES {
        let out = batt(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "Error: not implemented yet.\n",
            "{args:?}"
        );
        assert!(out.stdout.is_empty(), "{args:?}");
    }
    for cmd in COMMANDS {
        assert!(
            PARSES.iter().chain(IMPLEMENTED).any(|a| a.contains(cmd)),
            "{cmd} missing from PARSES"
        );
    }
}

#[test]
fn implemented_commands_parse_with_help() {
    for args in IMPLEMENTED {
        let out = batt(&[args, &["--help"][..]].concat());
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert!(!out.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn usage_errors_exit_2_on_stderr() {
    let cases: &[&[&str]] = &[
        &["cast_site"],
        &["-V"],
        &["pause", "-d", "X"],
        &["play-toggle"],
        &["help"],
        &["nosuch"],
        &["pause", "--nosuch"],
        &["seek"],
        &["seek", "1:60"],
        &["seek", "1:2:3:4"],
        &["seek", "x"],
        &["rewind", "60:00"],
        &["cast", "u", "-t", "1:60"],
        &["volume", "-1"],
        &["volume", "101"],
        &["cast", "u", "-v", "101"],
        &["volumeup", "0"],
        &["volumeup", "101"],
        &["volumedown", "0"],
        &["volumedown", "101"],
        &["volumemute", "maybe"],
        &["cast", "u", "--stream-type", "x"],
        &["cast", "u", "-y", "novalue"],
        &["cast"],
        &["set_alias"],
        &["subs", "x"],
        &["-d", "X"],
        &["--version", "nosuch"],
        &["scan", "--nosuch"],
        &["scan", "extra"],
    ];
    for args in cases {
        let out = batt(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        // clap's form (Dev Notes: `error:` or `Error:`); `Error:` alone is the exit-1 form.
        assert!(err.starts_with("error:"), "{args:?}: {err}");
        assert!(err.contains("Usage:"), "{args:?}: {err}");
    }
}

/// A file name that is not UTF-8 reaches the command (catt, in Python, plays it), not a usage error.
#[cfg(unix)]
#[test]
fn non_utf8_file_name_parses() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let name = OsStr::from_bytes(b"caf\xe9.mkv");
    for args in [
        [OsStr::new("cast"), name],
        [OsStr::new("cast"), OsStr::new("u")],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_batt"))
            .args(args)
            .args([OsStr::new("-s"), name])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}");
    }
}

#[test]
fn help_exits_0() {
    for args in [
        &["--help"][..],
        &["-h"],
        &["cast", "--help"],
        &["seek", "-h"],
    ] {
        let out = batt(args);
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert!(!out.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn no_command_lists_commands_and_exits_2() {
    let out = batt(&[]);
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    for cmd in ["cast", "play_toggle", "volumemute", "set_alias"] {
        assert!(err.contains(cmd), "{cmd} not listed: {err}");
    }
}

/// The usage line is the failing command's, even when `-d`'s value is another command's name.
#[test]
fn usage_line_names_the_command() {
    for (args, usage) in [
        (&["seek", "x"][..], "Usage: batt seek"),
        (&["-d", "play", "volume", "101"], "Usage: batt volume"),
        (&["--device", "info", "seek", "x"], "Usage: batt seek"),
    ] {
        let err = String::from_utf8_lossy(&batt(args).stderr).into_owned();
        assert!(err.contains(usage), "{args:?}: {err}");
    }
}

#[test]
fn version_shape() {
    let out = batt(&["--version"]);
    assert_eq!(code(&["--version"]), 0);
    assert_eq!(code(&["--version", "pause"]), 0);
    let line = String::from_utf8_lossy(&out.stdout);
    let line = line.trim_end();
    let prefix = concat!("batt v", env!("CARGO_PKG_VERSION"), ", ");
    assert!(line.starts_with(prefix), "{line}");
    assert!(line.ends_with('.'), "{line}");
    assert!(line.len() > prefix.len() + 1, "empty codename: {line}");
    assert_eq!(line.lines().count(), 1);
}

#[test]
fn compat_table_has_every_command() {
    // include_str!, not a path from CARGO_MANIFEST_DIR: fleet-run reuses test binaries across job directories.
    let doc = include_str!("../docs/catt-compat.md");
    for cmd in COMMANDS {
        // The name must end there (a backtick or a space), so `cast_site` does not stand in for `cast`.
        assert!(
            doc.contains(&format!("| `{cmd}`")) || doc.contains(&format!("| `{cmd} ")),
            "{cmd} has no row in docs/catt-compat.md"
        );
    }
}
