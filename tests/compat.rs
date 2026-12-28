// SPDX-License-Identifier: MIT OR Apache-2.0

//! docs/catt-compat.md, checked (17.13): one test per row, named in its `Test` column, and a
//! meta-test that keeps the table, these functions and catt's surface in step. Each row runs the
//! binary as `batt -d 127.0.0.1 ...` against a `FakeDmr` on loopback (`BATT_CAST_PORT`), with a
//! temporary config folder and the stub `tests/fixtures/yt-dlp` first on `PATH`. The stories' own
//! tests go deeper. Never the LAN: `scan` always browses it, so its two rows go through
//! `batt::discovery::scan_to` with an injected device list, the binary only for what ends before.
// (batt keeps its config elsewhere on macOS, and a file name there is always UTF-8)
#![cfg(target_os = "linux")]

mod support;
#[allow(dead_code)] // its `main` and its command line
#[path = "../examples/fake_device.rs"]
mod tv;

use batt::castv2::{self, CastClient, LoadRequest, NS_MEDIA};
use batt::discovery::{self, Device, DiscoveryError};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::net::IpAddr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;
use support::dmr::{DmrState, FakeDmr, app, media};
use support::http;

// The table

const TABLE: &str = include_str!("../docs/catt-compat.md");
const SOURCE: &str = include_str!("compat.rs");

/// Tests here that are not a row's.
const NOT_ROWS: &[&str] = &[
    "table_is_complete",
    "table_check_finds_mutations",
    "catt_diff_names_rows",
    "standalone_fake_speaks_both_protocols",
];

/// catt 0.13.3's surface as (command, flag), from the brief's table (bmad course correction
/// 2026-12-09), kept by hand. No command: a global option. No flag: the command itself.
const SURFACE: &[(&str, &str)] = &[
    ("", "-d/--device"),
    ("", "-h/--help"),
    ("", "--version"),
    ("cast", ""),
    ("cast", "-s/--subtitles"),
    ("cast", "-f/--force-default"),
    ("cast", "-r/--random-play"),
    ("cast", "--no-subs"),
    ("cast", "-n/--no-playlist"),
    ("cast", "-y/--ytdl-option"),
    ("cast", "-t/--seek-to"),
    ("cast", "-l/--title"),
    ("cast", "-v/--volume"),
    ("cast", "-b/--block"),
    ("cast", "--stream-type"),
    ("cast_site", ""),
    ("add", ""),
    ("add", "-n/--play-next"),
    ("remove", ""),
    ("clear", ""),
    ("pause", ""),
    ("play", ""),
    ("play_toggle", ""),
    ("skip", ""),
    ("stop", ""),
    ("stop", "-f/--force"),
    ("rewind", ""),
    ("ffwd", ""),
    ("seek", ""),
    ("volume", ""),
    ("volumeup", ""),
    ("volumedown", ""),
    ("volumemute", ""),
    ("status", ""),
    ("info", ""),
    ("info", "-j/--json-output"),
    ("scan", ""),
    ("scan", "-j/--json-output"),
    ("save", ""),
    ("restore", ""),
    ("subs", ""),
    ("subs", "-n/--off"),
    ("subs", "-l/--list"),
    ("set_default", ""),
    ("del_default", ""),
    ("set_alias", ""),
    ("del_alias", ""),
    ("write_config", ""),
];

/// The table's rows: the seven cells of each line after a `|---|` line.
fn rows(doc: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut inside = false;
    for line in doc.lines() {
        match line.strip_prefix('|') {
            None => inside = false,
            Some(l) if l.starts_with("---") => inside = true,
            Some(l) if inside => {
                let l = l.replace("\\|", "\0");
                let cells = l.trim_end().trim_end_matches('|').split('|');
                rows.push(cells.map(|c| c.trim().replace('\0', "|")).collect());
            }
            Some(_) => {}
        }
    }
    rows
}

/// The test functions of a Rust source: the `fn` after each `#[test]` or `#[tokio::test...]`,
/// but not an `#[ignore]`d one, which proves nothing.
fn tests(source: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let (mut test, mut ignored) = (false, false);
    for line in source.lines() {
        test |= line == "#[test]" || line.starts_with("#[tokio::test");
        ignored |= line.starts_with("#[ignore");
        let name = line.split_once("fn ").filter(|_| test);
        if let Some((_, rest)) = name {
            if !ignored {
                found.push(rest.split('(').next().unwrap());
            }
            (test, ignored) = (false, false);
        }
    }
    found
}

/// What is wrong with the table `doc`, given the test source it names.
fn problems(doc: &str, source: &str) -> Vec<String> {
    let mut wrong = Vec::new();
    let (rows, tests) = (rows(doc), tests(source));
    let mut named: Vec<String> = Vec::new();
    let mut have: Vec<(String, String)> = Vec::new();
    for row in &rows {
        let [what, catt, batt, exit, story, test, status] = &row[..] else {
            wrong.push(format!("not seven cells: {row:?}"));
            continue;
        };
        if [catt, batt, exit, story].iter().any(|c| c.is_empty()) {
            wrong.push(format!("{what}: an empty cell"));
        }
        let test = test.trim_matches('`').to_owned();
        if test.is_empty() {
            wrong.push(format!("{what}: no test"));
        } else if !tests.contains(&test.as_str()) || NOT_ROWS.contains(&test.as_str()) {
            wrong.push(format!("{what}: no test function `{test}`"));
        } else if named.contains(&test) {
            wrong.push(format!("{what}: `{test}` is another row's test"));
        }
        named.push(test);
        let reason = status.strip_prefix("deviation: ").unwrap_or_default();
        if status != "same" && reason.is_empty() {
            wrong.push(format!("{what}: status `{status}`"));
        }
        // `cast -s/--subtitles SUB` as the whole first cell: a command, a flag. With more text
        // (`cast` site and YouTube URLs) it is a row about a part of it
        let code = what.strip_prefix('`').and_then(|w| w.strip_suffix('`'));
        let code = code.unwrap_or_default();
        let mut words = code.split(' ').peekable();
        let command = words.next_if(|w| !w.starts_with('-')).unwrap_or_default();
        let flag = words.next().filter(|w| w.starts_with('-'));
        have.push((command.into(), flag.unwrap_or_default().into()));
    }
    for test in tests {
        if !NOT_ROWS.contains(&test) && !named.iter().any(|n| n == test) {
            wrong.push(format!("`{test}` has no row"));
        }
    }
    for (command, flag) in SURFACE {
        if !have.iter().any(|(c, f)| c == command && f == flag) {
            wrong.push(format!("no row for `{command} {flag}`"));
        }
    }
    wrong
}

#[test]
fn table_is_complete() {
    assert_eq!(problems(TABLE, SOURCE), Vec::<String>::new());
    assert!(rows(TABLE).len() >= SURFACE.len());
}

#[test]
fn table_check_finds_mutations() {
    let finds = |doc: &str, source: &str, what: &str| {
        let wrong = problems(doc, source);
        assert!(wrong.iter().any(|w| w.contains(what)), "{what}: {wrong:?}");
    };
    // a row deleted
    let line = |test: &str| {
        let cell = format!("| `{test}` |");
        TABLE.lines().find(|l| l.contains(&cell)).unwrap()
    };
    let gone = TABLE.replace(&format!("{}\n", line("pause")), "");
    finds(&gone, SOURCE, "`pause` has no row");
    finds(&gone, SOURCE, "no row for `pause `");
    let gone = TABLE.replace(&format!("{}\n", line("subs_off")), "");
    finds(&gone, SOURCE, "no row for `subs -n/--off`");
    let gone = TABLE.replace(&format!("{}\n", line("cast")), "");
    finds(&gone, SOURCE, "no row for `cast `");
    // a test that never runs
    let ignored = SOURCE.replace("async fn pause()", "#[ignore]\nasync fn pause()");
    finds(TABLE, &ignored, "no test function `pause`");
    // a test renamed, in the table and in the source
    let renamed = TABLE.replace("| `pause` | same", "| `paused` | same");
    finds(&renamed, SOURCE, "no test function `paused`");
    let source = SOURCE.replace("async fn pause()", "async fn paused()");
    finds(TABLE, &source, "no test function `pause`");
    // a function without a row
    let source = format!("{SOURCE}\n#[test]\nfn extra() {{}}\n");
    finds(TABLE, &source, "`extra` has no row");
    // a row without a test, one with another row's, a status without a reason, a meta-test
    let unnamed = TABLE.replace("| `pause` | same", "| | same");
    finds(&unnamed, SOURCE, "no test");
    let twice = TABLE.replace("| `pause` | same", "| `play` | same");
    finds(&twice, SOURCE, "`play` is another row's test");
    let bare = TABLE.replace("| `pause` | same", "| `pause` | deviation");
    finds(&bare, SOURCE, "status `deviation`");
    let meta = TABLE.replace("| `pause` | same", "| `table_is_complete` | same");
    finds(&meta, SOURCE, "no test function `table_is_complete`");
}

/// `tools/catt-diff`'s cases and expected differences are keyed by rows of the table; a row it
/// excuses a difference with is a deviation.
#[test]
fn catt_diff_names_rows() {
    let rows = rows(TABLE);
    let status = |test: &str| {
        let row = rows.iter().find(|r| r[5].trim_matches('`') == test);
        row.unwrap_or_else(|| panic!("no row `{test}`"))[6].clone()
    };
    let lines = |text: &'static str| {
        text.lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
    };
    let mut cases = Vec::new();
    for case in lines(include_str!("../tools/catt-diff.cases")) {
        let fields: Vec<&str> = case.split('|').collect();
        assert_eq!(fields.len(), 5, "{case}");
        status(fields[0].split('.').next().unwrap());
        // `scan` would search the real network
        assert!(!fields[4].contains("scan"), "{case}");
        cases.push(fields[0]);
    }
    for line in lines(include_str!("../tools/catt-diff.expected")) {
        // the line itself may hold tabs
        let fields: Vec<&str> = line.splitn(3, '\t').collect();
        assert_eq!(fields.len(), 3, "{line}");
        assert!(cases.contains(&fields[0]), "{line}");
        assert!(status(fields[1]).starts_with("deviation: "), "{line}");
        assert!(fields[2].starts_with(['+', '-']), "{line}");
    }
}

// Running batt

const DMR: &str = "CC1AD845";
const URL: &str = "http://h/clip.mp4";
const SITE: &str = "https://site.invalid/watch?v=1";
/// What `cast clip.mp4` prints.
const SERVED: &str = "Casting local file clip.mp4...\nPlaying \"clip\" on \"127.0.0.1\"...\n\
                      Serving local file(s).\n";

/// A device, and the folder batt runs in (its config folder too).
struct Tv {
    dmr: FakeDmr,
    home: tempfile::TempDir,
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
    /// What the device was told, without its request ids and the status and queue reads.
    sent: Vec<Value>,
}

impl Run {
    fn of(out: Output, sent: Vec<Value>) -> Run {
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        Run {
            code: out.status.code().unwrap(),
            stdout: text(out.stdout),
            stderr: text(out.stderr),
            sent,
        }
    }

    /// Exit 0 with this output and nothing on stderr; returns what was sent.
    #[track_caller]
    fn ok(self, stdout: &str) -> Vec<Value> {
        assert_eq!((self.stdout.as_str(), self.stderr.as_str()), (stdout, ""));
        assert_eq!(self.code, 0);
        self.sent
    }

    /// `Error: <message>.`, exit 1, no output and nothing sent.
    #[track_caller]
    fn error(self, message: &str) {
        let stderr = format!("Error: {message}.\n");
        assert_eq!((self.stdout, self.stderr), (String::new(), stderr));
        assert_eq!(self.code, 1);
        assert_eq!(self.sent, Vec::<Value>::new());
    }
}

async fn device(state: DmrState) -> Tv {
    let home = tempfile::tempdir().unwrap();
    for (name, text) in [
        ("video.json", include_str!("fixtures/video.json")),
        ("playlist.json", include_str!("fixtures/playlist.json")),
    ] {
        std::fs::write(home.path().join(name), text).unwrap();
    }
    // a link, not a copy: while this process holds a file open for writing, a child that another
    // test starts does too, and running the file then fails with "Text file busy". (cargo runs
    // tests in the package's folder; the compiled-in one may be another job's, long gone)
    let stub = std::fs::canonicalize("tests/fixtures/yt-dlp").unwrap();
    std::os::unix::fs::symlink(stub, home.path().join("yt-dlp")).unwrap();
    Tv {
        dmr: FakeDmr::start(state).await,
        home,
    }
}

/// The DMR running `media`, at volume 0.5.
fn dmr_state(media: Value) -> DmrState {
    DmrState {
        apps: vec![app(DMR, "s-1", "t-1", &[NS_MEDIA])],
        media: Some(media),
        volume_level: 0.5,
        ..DmrState::default()
    }
}

/// A film at 0:50 of 10:00 in media session 42.
fn film(state: &str) -> Value {
    let mut m = media(state, 50.0, Some(600.0), Some("BUFFERED"));
    m["media"]["contentType"] = "video/mp4".into();
    m["media"]["metadata"] = json!({ "title": "Big" });
    m["media"]["tracks"] = json!([{ "trackId": 1, "type": "AUDIO", "name": "Sound" },
        { "trackId": 2, "type": "TEXT", "name": "English" }]);
    m
}

const FILM_STATUS: &str = "Title: Big\nTime: 00:00:50 / 00:10:00 (8%)\n\
                           Remaining time: 00:09:10\nState: PLAYING\nVolume: 50\nVolume muted: False\n";

async fn playing() -> Tv {
    device(dmr_state(film("PLAYING"))).await
}

/// The film, then `after` pushed once a `LOAD` came and its content was fetched.
async fn loads(after: &[&str]) -> Tv {
    device(DmrState {
        after_load: after.iter().map(|s| film(s)).collect(),
        fetch_on_load: Some(Vec::new()),
        fetch_tracks: true,
        ..dmr_state(film("BUFFERING"))
    })
    .await
}

impl Tv {
    /// `batt -d 127.0.0.1 <args>`.
    async fn batt(&self, args: &[&str]) -> Run {
        self.batt_with(args, &[], "").await
    }

    /// The same with more environment and this standard input.
    async fn batt_with(&self, args: &[&str], env: &[(&str, &str)], stdin: &str) -> Run {
        self.run(&[&["-d", "127.0.0.1"], args].concat(), env, stdin)
            .await
    }

    /// `batt <args>`: the caller names the device.
    async fn run<A: AsRef<OsStr>>(&self, args: &[A], env: &[(&str, &str)], stdin: &str) -> Run {
        let home = self.home.path();
        let path = std::env::var("PATH").unwrap_or_default();
        let input = home.join("stdin");
        std::fs::write(&input, stdin).unwrap();
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_batt"));
        cmd.args(args)
            .current_dir(home)
            .env("XDG_CONFIG_HOME", home)
            .env("HOME", home)
            .env("PATH", format!("{}:{path}", home.display()))
            .env("STUB_LOG", home.join("stub.log"))
            .env("STUB_JSON", home.join("video.json"))
            .env("BATT_CAST_PORT", self.dmr.port().to_string())
            .env("BATT_TEST_WAIT_MS", "2000")
            .envs(env.iter().copied())
            .stdin(std::fs::File::open(&input).unwrap())
            .kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
            .await
            .expect("batt did not end")
            .unwrap();
        let mut sent = Vec::new();
        for (_, mut v) in self.dmr.take() {
            let kind = v["type"].as_str().unwrap_or_default().to_owned();
            v.as_object_mut().unwrap().remove("requestId");
            if kind != "GET_STATUS" && !kind.starts_with("QUEUE_GET_") {
                sent.push(v);
            }
        }
        Run::of(out, sent)
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.home.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.home.path().join(name)).unwrap_or_default()
    }

    /// The arguments of every yt-dlp run so far, one a line.
    fn ytdlp(&self) -> String {
        self.read("stub.log")
    }
}

/// `batt <args>` where no device is ever looked for: help, version, usage errors.
fn plain(args: &[&str]) -> Run {
    let home = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_batt"))
        .args(args)
        .env("XDG_CONFIG_HOME", home.path())
        .env("HOME", home.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    Run::of(out, Vec::new())
}

/// A usage error of `command`: exit 2, its usage line and `error:` on stderr, no output.
#[track_caller]
fn usage_error(command: &str, args: &[&str]) {
    let r = plain(&[&["-d", "127.0.0.1", command], args].concat());
    assert_eq!((r.code, r.stdout.as_str()), (2, ""), "{command} {args:?}");
    assert!(r.stderr.starts_with("error: "), "{args:?}: {}", r.stderr);
    let usage = format!("Usage: batt {command}");
    assert!(r.stderr.contains(&usage), "{args:?}: {}", r.stderr);
}

/// The one `LOAD` in `sent`.
#[track_caller]
fn load(sent: &[Value]) -> &Value {
    let loads: Vec<&Value> = sent.iter().filter(|v| v["type"] == "LOAD").collect();
    assert_eq!(loads.len(), 1, "{sent:?}");
    loads[0]
}

/// What `cast <URL>` prints with this title.
fn casting(url: &str, title: &str) -> String {
    format!("Casting remote file {url}...\nPlaying \"{title}\" on \"127.0.0.1\"...\n")
}

fn dev(name: &str, host: &str) -> Device {
    Device {
        host: host.into(),
        port: 8009,
        uuid: Some("01234567-89ab-cdef-0123-456789abcdef".into()),
        model_name: Some("Chromecast".into()),
        friendly_name: name.into(),
        manufacturer: Some("Google Inc.".into()),
    }
}

/// `scan` over an injected device list: what it writes and how it ends.
fn scan_of(json: bool, devices: Vec<Device>) -> (String, Result<(), DiscoveryError>) {
    let mut out = Vec::new();
    let end = discovery::scan_to(json, || Ok(devices), &mut out);
    (String::from_utf8(out).unwrap(), end)
}

// Global options and argument types

#[tokio::test]
async fn opt_device() {
    let tv = playing().await;
    tv.batt(&["status"]).await.ok(FILM_STATUS);
    // an alias (any case) and the default from catt.cfg, to an address: resolved here first, so
    // that a broken one fails before the binary could look a name up on the network
    let cfg = "[aliases]\nden = 127.0.0.1\n\n[options]\ndevice = 127.0.0.1\n";
    let config = batt::config::Config::parse(cfg).unwrap();
    for device in [Some("DEN"), None] {
        let resolved = batt::config::resolve(device, &config);
        assert_eq!(resolved.as_deref(), Some("127.0.0.1"), "{device:?}");
    }
    tv.write("catt/catt.cfg", cfg);
    let r = tv.run(&["--device", "DEN", "status"], &[], "").await;
    r.ok(FILM_STATUS);
    tv.run(&["status"], &[], "").await.ok(FILM_STATUS);
    // nothing listens there: exit 1, whatever the command
    for args in [
        "pause",
        "play_toggle",
        "stop",
        "stop -f",
        "clear",
        "subs -n",
        "subs -l",
        "volume 5",
        "volumemute",
        "add -n http://h/clip.mp4",
        "cast -r http://h/clip.mp4",
        "cast -n http://h/clip.mp4",
    ] {
        let args: Vec<&str> = args.split(' ').collect();
        let r = tv.batt_with(&args, &[("BATT_CAST_PORT", "1")], "");
        r.await.error("No device found at 127.0.0.1");
    }
    // after the command it is unknown; a scoped IPv6 address is a name to batt
    usage_error("pause", &["-d", "127.0.0.1"]);
    assert!(discovery::is_ip_address("fe80::1"));
    assert!(!discovery::is_ip_address("fe80::1%eth0"));
}

#[test]
fn opt_help() {
    for (flag, command) in [
        ("-h", ""),
        ("--help", ""),
        ("-h", "cast"),
        ("--help", "seek"),
    ] {
        let args: Vec<&str> = [command, flag]
            .into_iter()
            .filter(|a| !a.is_empty())
            .collect();
        let r = plain(&args);
        assert_eq!((r.code, r.stderr.as_str()), (0, ""), "{args:?}");
        let usage = format!("Usage: batt {command}");
        assert!(r.stdout.contains(&usage), "{args:?}: {}", r.stdout);
    }
}

#[test]
fn opt_version() {
    let line = plain(&["--version"]);
    assert_eq!((line.code, line.stderr.as_str()), (0, ""));
    let version = concat!("batt v", env!("CARGO_PKG_VERSION"), ", ");
    assert!(line.stdout.starts_with(version), "{}", line.stdout);
    assert!(line.stdout.ends_with(".\n") && line.stdout.lines().count() == 1);
    assert_eq!(plain(&["--version", "pause"]).ok(&line.stdout).len(), 0);
    for bad in [&["-V"][..], &["--version", "nosuch"]] {
        assert_eq!(plain(bad).code, 2, "{bad:?}");
    }
}

#[test]
fn no_command() {
    let r = plain(&[]);
    assert_eq!((r.code, r.stdout.as_str()), (2, ""));
    assert!(r.stderr.contains("volumemute"), "{}", r.stderr);
    let r = plain(&["-d", "127.0.0.1"]);
    assert_eq!((r.code, r.stdout.as_str()), (2, ""));
    assert!(r.stderr.contains("missing command"), "{}", r.stderr);
}

#[tokio::test]
async fn type_time() {
    let tv = playing().await;
    for (time, seconds) in [
        ("90", 90.0),
        ("1:30", 90.0),
        ("0:01:30", 90.0),
        ("1:-5", 55.0),
    ] {
        let sent = tv.batt(&["seek", time]).await.ok("");
        assert_eq!(sent[0]["currentTime"], seconds, "{time}");
    }
    for bad in ["1:60", "1:2:3:4", "x", "\u{663}"] {
        usage_error("seek", &[bad]);
    }
}

#[tokio::test]
async fn type_lvl() {
    let tv = playing().await;
    for (level, sent) in [("0", 0.0), ("100", 1.0)] {
        let got = tv.batt(&["volume", level]).await.ok("");
        assert_eq!(
            got,
            [json!({ "type": "SET_VOLUME", "volume": { "level": sent } })]
        );
    }
    for bad in ["-1", "101", "x", "\u{663}"] {
        usage_error("volume", &[bad]);
    }
}

#[tokio::test]
async fn type_delta() {
    let tv = playing().await;
    for (delta, level) in [("1", 0.51), ("100", 1.0)] {
        tv.dmr.state().volume_level = 0.5;
        let sent = tv.batt(&["volumeup", delta]).await.ok("");
        assert_eq!(
            sent,
            [json!({ "type": "SET_VOLUME", "volume": { "level": level } })]
        );
    }
    for bad in ["0", "101", "x", "\u{663}"] {
        usage_error("volumeup", &[bad]);
        usage_error("volumedown", &[bad]);
    }
}

#[tokio::test]
async fn type_muted() {
    let tv = playing().await;
    for (words, muted) in [
        (["true", "1", "YES", "y", "t", "on"], true),
        (["false", "0", "no", "N", "f", "off"], false),
    ] {
        for word in words {
            let sent = tv.batt(&["volumemute", word]).await.ok("");
            assert_eq!(sent[0]["volume"], json!({ "muted": muted }), "{word}");
        }
    }
    usage_error("volumemute", &["maybe"]);
}

// Commands

#[tokio::test]
async fn cast() {
    // idle: the DMR is launched; `-` reads the URL from stdin
    let idle = || DmrState {
        apps: Vec::new(),
        launch_adds: true,
        ..dmr_state(film("PLAYING"))
    };
    for (arg, stdin) in [(URL, ""), ("-", "http://h/clip.mp4\n")] {
        let tv = device(idle()).await;
        let sent = tv.batt_with(&["cast", arg], &[], stdin).await;
        let want = json!({ "type": "LOAD", "sessionId": "launched-s", "autoplay": true,
            "media": { "contentId": URL, "contentType": "video/mp4", "streamType": "BUFFERED",
                "metadata": { "metadataType": 0, "title": "clip" } } });
        let launch = json!({ "type": "LAUNCH", "appId": DMR });
        assert_eq!(sent.ok(&casting(URL, "clip")), [launch, want]);
    }
    // a local file is served until it ends
    let tv = loads(&["PLAYING", "IDLE"]).await;
    tv.write("clip.mp4", "film");
    tv.batt(&["cast", "clip.mp4"]).await.ok(SERVED);
    assert_eq!(tv.dmr.state().fetched, [Some((200, b"film".to_vec()))]);
    let r = tv.batt(&["cast", "nosuch.mp4"]).await;
    r.error("The chosen file does not exist");
    usage_error("cast", &[]);
}

#[tokio::test]
async fn cast_ytdlp_urls() {
    let tv = playing().await;
    let video = tv.read("video.json");
    let thumbnail = video.replacen('{', r#"{"thumbnail": "https://cdn.invalid/v1.jpg", "#, 1);
    tv.write("video.json", &thumbnail);
    let sent = tv.batt(&["cast", SITE]).await.ok(&casting(SITE, "A Video"));
    // in the DMR, whatever the site
    assert_eq!(
        load(&sent)["media"]["contentId"],
        "https://cdn.invalid/v1.mp4"
    );
    // no thumbnail, though yt-dlp gives one
    let metadata = json!({ "metadataType": 0, "title": "A Video" });
    assert_eq!(load(&sent)["media"]["metadata"], metadata);
    assert!(
        tv.ytdlp().ends_with(&format!("\n--\n{SITE}\n")),
        "{}",
        tv.ytdlp()
    );
    let r = tv
        .batt_with(
            &["cast", SITE],
            &[("STUB_EXIT", "1"), ("STUB_ERR", "ERROR: x")],
            "",
        )
        .await;
    r.error("Remote resource not found");
    // no one URL to play, as with `-y format=a+b`; a playlist whose entry fails
    tv.write("merged.json", r#"{"id": "v1", "title": "A Video"}"#);
    let path = |name: &str| tv.home.path().join(name).to_str().unwrap().to_owned();
    for (json, code) in [("merged.json", "0"), ("playlist.json", "1")] {
        let _ = std::fs::remove_file(tv.home.path().join("stub.log.count"));
        let json = path(json);
        let env = [("STUB_JSON", json.as_str()), ("STUB_EXIT_2", code)];
        let r = tv.batt_with(&["cast", SITE], &env, "").await;
        r.error("yt-dlp extractor failed");
    }
}

#[tokio::test]
async fn cast_subtitles() {
    let tv = loads(&["PLAYING", "IDLE"]).await;
    tv.write("clip.mp4", "film");
    tv.write("a.srt", "1\n00:00:01,000 --> 00:00:02,500\nHello\n");
    let r = tv.batt(&["cast", "clip.mp4", "--subtitles", "a.srt"]).await;
    let sent = r.ok(SERVED);
    let load = load(&sent);
    assert_eq!(load["activeTrackIds"], json!([1]));
    let track = &load["media"]["tracks"][0];
    assert_eq!(
        (&track["type"], &track["name"]),
        (&json!("TEXT"), &json!("a"))
    );
    assert_eq!(track["trackContentType"], "text/vtt");
    assert!(load["media"].get("textTrackStyle").is_none());
    let vtt = b"WEBVTT\n\n1\n00:00:01.000 --> 00:00:02.500\nHello\n".to_vec();
    // the fake records a fetch after it read it to the end, which is after batt has gone
    for _ in 0..250 {
        if tv.dmr.state().fetched.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(tv.dmr.state().fetched[1], Some((200, vtt)));
    // the standalone fake logs the type it was served, and has a subtitle URL
    let (cast, http, log) = standalone(tv.home.path(), "idle").await;
    let env = [("BATT_CAST_PORT", cast.rsplit_once(':').unwrap().1)];
    let r = tv.batt_with(&["cast", URL, "-s", "a.srt"], &env, "").await;
    r.ok(&format!("{}Serving local file(s).\n", casting(URL, "clip")));
    let lines = logged(&log, "WEBVTT").await;
    let served = lines.iter().find(|l| l["text"].is_string()).unwrap();
    assert_eq!(served["contentType"], "text/vtt;charset=utf-8");
    let url = format!("http://{http}/sub.vtt");
    let sent = tv.batt(&["cast", URL, "-s", &url]).await;
    let sent = sent.ok(&casting(URL, "clip"));
    let track = &sent.last().unwrap()["media"]["tracks"][0];
    assert_eq!(track["trackContentId"], url.as_str());
    let r = tv.batt(&["cast", "clip.mp4", "-s", "nosuch.srt"]).await;
    r.error("Subtitles file [nosuch.srt] does not exist");
    let r = tv.batt(&["cast", "clip.mp4", "-s", "clip.mp4"]).await;
    assert_eq!(r.code, 1);
    let message = "Error: Invalid subtitle format. Only srt, vtt, and ttml are supported.";
    assert!(r.stderr.starts_with(message), "{}", r.stderr);
}

#[tokio::test]
async fn cast_force_default() {
    let tv = playing().await;
    let without = tv.batt(&["cast", URL]).await.ok(&casting(URL, "clip"));
    for flag in ["-f", "--force-default"] {
        let with = tv
            .batt(&["cast", flag, URL])
            .await
            .ok(&casting(URL, "clip"));
        assert_eq!(with, without);
    }
}

#[tokio::test]
async fn cast_random_play() {
    let tv = playing().await;
    let list = tv.home.path().join("playlist.json");
    let video = tv.home.path().join("video.json");
    let env = [
        ("STUB_JSON", list.to_str().unwrap()),
        ("STUB_JSON_2", video.to_str().unwrap()),
        ("BATT_TEST_RANDOM_INDEX", "2"),
    ];
    let r = tv.batt_with(&["cast", "-r", SITE], &env, "").await;
    let sent = r.ok(&casting(SITE, "A Video"));
    assert_eq!(
        load(&sent)["media"]["contentId"],
        "https://cdn.invalid/v1.mp4"
    );
    let picked = "\n--\nhttps://site.invalid/watch?v=e2\n";
    assert!(tv.ytdlp().ends_with(picked), "{}", tv.ytdlp());
    // without it the first entry plays, with catt's warning
    std::fs::remove_file(tv.home.path().join("stub.log.count")).unwrap();
    let r = tv.batt_with(&["cast", SITE], &env[..2], "").await;
    let warning = "Warning: Playlist playback not possible, playing first video.\n";
    assert_eq!((r.code, r.stderr.as_str()), (0, warning));
    let first = "\n--\nhttps://site.invalid/watch?v=e0\n";
    assert!(tv.ytdlp().ends_with(first), "{}", tv.ytdlp());
    // at random when the test does not choose: 30 runs that all take the same of the three
    // entries are no accident
    let mut picked = std::collections::BTreeSet::new();
    for _ in 0..30 {
        std::fs::remove_file(tv.home.path().join("stub.log.count")).unwrap();
        let r = tv.batt_with(&["cast", "-r", SITE], &env[..2], "").await;
        r.ok(&casting(SITE, "A Video"));
        picked.insert(tv.ytdlp().lines().last().unwrap().to_owned());
        if picked.len() > 1 {
            break;
        }
    }
    assert!(picked.len() > 1, "always {picked:?}");
}

#[tokio::test]
async fn cast_no_subs() {
    let tv = loads(&["PLAYING", "IDLE"]).await;
    tv.write("clip.mp4", "film");
    tv.write("clip.vtt", "WEBVTT\n");
    for (args, tracks) in [
        (&["cast", "clip.mp4"][..], true),
        (&["cast", "--no-subs", "clip.mp4"], false),
    ] {
        let sent = tv.batt(args).await.ok(SERVED);
        assert_eq!(load(&sent)["media"].get("tracks").is_some(), tracks);
    }
}

#[tokio::test]
async fn cast_no_playlist() {
    let tv = playing().await;
    let r = tv.batt(&["cast", SITE]).await;
    r.ok(&casting(SITE, "A Video"));
    assert!(!tv.ytdlp().contains("--no-playlist\n"), "{}", tv.ytdlp());
    let r = tv.batt(&["cast", "-n", SITE]).await;
    let sent = r.ok(&casting(SITE, "A Video"));
    assert_eq!(
        load(&sent)["media"]["contentId"],
        "https://cdn.invalid/v1.mp4"
    );
    assert!(tv.ytdlp().contains("--no-playlist\n"), "{}", tv.ytdlp());
}

#[tokio::test]
async fn cast_ytdl_option() {
    let tv = playing().await;
    let args = [
        "cast",
        SITE,
        "-y",
        "retries=3",
        "--ytdl-option",
        "format=best",
        "-y",
        "playlist_items=[1, 3]",
        "-y",
        "noplaylist=TRUE",
        "-y",
        "geo_bypass=false",
    ];
    let sent = tv.batt(&args).await.ok(&casting(SITE, "A Video"));
    assert_eq!(
        load(&sent)["media"]["contentId"],
        "https://cdn.invalid/v1.mp4"
    );
    for flags in [
        "--playlist-items\n1,3\n",
        "--no-playlist\n",
        "--no-geo-bypass\n",
    ] {
        assert!(tv.ytdlp().contains(flags), "{flags}: {}", tv.ytdlp());
    }
    assert!(tv.ytdlp().contains("--retries\n3\n"), "{}", tv.ytdlp());
    assert!(tv.ytdlp().contains("--format\nbest\n"), "{}", tv.ytdlp());
    let r = tv.batt(&["cast", SITE, "-y", "bogus=1"]).await;
    r.error("Unsupported yt-dlp option \"bogus\"");
    let r = tv.batt(&["cast", SITE, "-y", "password=true"]).await;
    r.error("Invalid value for yt-dlp option \"password\"");
    // a direct URL needs no yt-dlp: the option is not even read
    let r = tv.batt(&["cast", URL, "-y", "bogus=1"]).await;
    assert_eq!(
        load(&r.ok(&casting(URL, "clip")))["media"]["contentId"],
        URL
    );
    usage_error("cast", &["u", "-y", "novalue"]);
}

#[tokio::test]
async fn cast_seek_to() {
    let tv = playing().await;
    for (flag, time) in [("-t", "90"), ("--seek-to", "1:30")] {
        let sent = tv.batt(&["cast", URL, flag, time]).await;
        assert_eq!(load(&sent.ok(&casting(URL, "clip")))["currentTime"], 90);
    }
    usage_error("cast", &["u", "-t", "1:60"]);
}

#[tokio::test]
async fn cast_title() {
    let tv = playing().await;
    for flag in ["-l", "--title"] {
        let sent = tv.batt(&["cast", URL, flag, "My Film"]).await;
        let sent = sent.ok(&casting(URL, "My Film"));
        assert_eq!(load(&sent)["media"]["metadata"]["title"], "My Film");
    }
}

#[tokio::test]
async fn cast_volume() {
    let tv = playing().await;
    for flag in ["-v", "--volume"] {
        let sent = tv.batt(&["cast", URL, flag, "40"]).await;
        let sent = sent.ok(&casting(URL, "clip"));
        let volume = json!({ "type": "SET_VOLUME", "volume": { "level": 0.4 } });
        assert_eq!(sent[0], volume, "before the LOAD");
        load(&sent[1..]);
    }
    usage_error("cast", &["u", "-v", "101"]);
}

#[tokio::test]
async fn cast_block() {
    let tv = loads(&["PLAYING", "IDLE"]).await;
    // the content cannot be fetched (nothing listens there), which the fake does not mind
    let url = "http://127.0.0.1:1/clip.mp4";
    for flag in ["-b", "--block"] {
        let r = tv.batt(&["cast", url, flag]).await;
        let sent = r.ok(&casting(url, "clip"));
        assert_eq!(load(&sent)["media"]["contentId"], url);
    }
    // it plays and does not end: batt stays with -b (3 s, more than its 2 s wait for PLAYING
    // here, so it is not that wait), and goes without
    let tv = loads(&["PLAYING"]).await;
    let args = ["cast", url, "-b"];
    let blocked = tv.batt(&args);
    let blocked = tokio::time::timeout(Duration::from_secs(3), blocked).await;
    assert!(blocked.is_err(), "-b ended while the media played");
    let got = tv.dmr.take();
    assert!(got.iter().any(|(_, v)| v["type"] == "LOAD"), "{got:?}");
    tv.batt(&["cast", url]).await.ok(&casting(url, "clip"));
    let tv = loads(&[]).await;
    let r = tv.batt(&["cast", url, "-b"]).await;
    let failed = "Error: Playback of remote file has failed.\n";
    assert_eq!((r.code, r.stderr.as_str()), (1, failed));
}

#[tokio::test]
async fn cast_stream_type() {
    let tv = playing().await;
    for (word, sent) in [("live", "LIVE"), ("NONE", "NONE"), ("Buffered", "BUFFERED")] {
        let r = tv.batt(&["cast", URL, "--stream-type", word]).await;
        let r = r.ok(&casting(URL, "clip"));
        assert_eq!(load(&r)["media"]["streamType"], sent);
    }
    usage_error("cast", &["u", "--stream-type", "x"]);
}

/// The standalone fake in this process, on ephemeral ports: its Cast and HTTP addresses, and its
/// log file in `dir`.
async fn standalone(dir: &Path, scenario: &str) -> (String, String, std::path::PathBuf) {
    let log = dir.join(format!("{scenario}.log"));
    let config = tv::Config {
        address: IpAddr::from([127, 0, 0, 1]),
        cast_port: 0,
        http_port: 0,
        scenario: scenario.into(),
        log: Some(log.clone()),
        normalize: true,
        play_for: None,
    };
    let (cast, http) = tv::start(config).await.unwrap();
    (cast.to_string(), http.to_string(), log)
}

/// The log's lines once one contains `last` (the sender may be gone before it is read). A line
/// still being written, without its newline, is left for the next look.
async fn logged(log: &Path, last: &str) -> Vec<Value> {
    let mut text = String::new();
    for _ in 0..250 {
        text = String::from_utf8_lossy(&std::fs::read(log).unwrap()).into_owned();
        text.truncate(text.rfind('\n').map_or(0, |end| end + 1));
        if text.contains(last) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(text.contains(last), "{text}");
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[tokio::test]
async fn cast_site() {
    // the standalone fake: it has a DashCast that says when it is ready, which FakeDmr has not
    let tv = playing().await;
    let page = "http://page.invalid/";
    for (scenario, before) in [("idle", &["LAUNCH"][..]), ("dashcast", &["STOP", "LAUNCH"])] {
        let (cast, _, log) = standalone(tv.home.path(), scenario).await;
        let port = cast.rsplit_once(':').unwrap().1;
        let env = [("BATT_CAST_PORT", port)];
        // `-` reads the URL from stdin
        let (arg, stdin) = match scenario {
            "idle" => (page, ""),
            _ => ("-", "http://page.invalid/\n"),
        };
        let r = tv.batt_with(&["cast_site", arg], &env, stdin).await;
        r.ok(&format!("Casting {page} on \"127.0.0.1\"...\n"));
        let mut sent = logged(&log, page).await;
        sent.retain(|l| {
            let kind = l["payload"]["type"].as_str().unwrap_or_default();
            !["CONNECT", "CLOSE", "PING", "GET_STATUS"].contains(&kind)
        });
        let shown = sent.pop().unwrap();
        // the literal, not batt's constant: any other namespace never reaches DashCast
        assert_eq!(shown["ns"], "urn:x-cast:com.madmod.dashcast");
        assert_eq!(shown.get("unhandled"), None);
        let body = json!({ "url": page, "force": true, "reload": false, "reload_time": 0 });
        assert_eq!(shown["payload"], body);
        let kinds: Vec<&Value> = sent.iter().map(|l| &l["payload"]["type"]).collect();
        assert_eq!(kinds, before, "{scenario}");
        assert_eq!(
            sent.last().unwrap()["payload"]["appId"],
            batt::site::DASHCAST_APP
        );
    }
    let r = tv.batt(&["cast_site", "page.html"]).await;
    r.error("Local file not allowed as argument to this command");
    let group = [("BATT_CAST_TYPE", "group")];
    let r = tv.batt_with(&["cast_site", page], &group, "").await;
    r.error("The Dashcast app is not available for this device");
    usage_error("cast_site", &[]);
}

/// The film as the queue's item 1, `other` as item 2.
async fn queue() -> Tv {
    let mut now = film("PLAYING");
    now["currentItemId"] = 1.into();
    let item = |id: i64, url: &str| {
        json!({ "itemId": id, "media": { "contentId": url },
            "customData": { "batt_source": url } })
    };
    device(DmrState {
        queue_ids: Some(vec![1, 2]),
        queue_items: vec![item(1, "http://h/a.mp4"), item(2, URL)],
        ..dmr_state(now)
    })
    .await
}

#[tokio::test]
async fn add() {
    let tv = queue().await;
    let sent = tv.batt(&["add", URL]).await;
    let sent = sent.ok("Adding video id \"clip\" to the queue.\n");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["type"], "QUEUE_INSERT");
    assert_eq!(sent[0]["mediaSessionId"], 42);
    assert!(sent[0].get("insertBefore").is_none());
    assert_eq!(sent[0]["items"][0]["media"]["contentId"], URL);
    let piped = tv.batt_with(&["add", "-"], &[], "http://h/clip.mp4\n");
    let piped = piped.await.ok("Adding video id \"clip\" to the queue.\n");
    assert_eq!(piped, sent);
    let r = tv.batt(&["add", "clip.mp4"]).await;
    r.error("Local file not allowed as argument to this command");
    let tv = device(DmrState::default()).await;
    let r = tv.batt(&["add", URL]).await;
    r.error("Chromecast is inactive");
    usage_error("add", &[]);
}

#[tokio::test]
async fn add_play_next() {
    let tv = queue().await;
    for flag in ["-n", "--play-next"] {
        let sent = tv.batt(&["add", flag, URL]).await;
        let sent = sent.ok("Adding video id \"clip\" to the queue.\n");
        assert_eq!(
            sent[0]["insertBefore"], 2,
            "before the item after the current one"
        );
    }
}

#[tokio::test]
async fn remove() {
    let tv = queue().await;
    for (arg, stdin) in [(URL, ""), ("-", "http://h/clip.mp4\n")] {
        let sent = tv.batt_with(&["remove", arg], &[], stdin).await;
        let sent = sent.ok("Removing video id \"clip\" from the queue.\n");
        let want = json!({ "type": "QUEUE_REMOVE", "mediaSessionId": 42, "itemIds": [2] });
        assert_eq!(sent, [want], "{arg}");
    }
    let r = tv.batt(&["remove", "http://h/other.mp4"]).await;
    let none = "Error: This url is not in the queue.\n";
    assert_eq!((r.code, r.stderr.as_str()), (1, none));
    // said before it is looked for, as catt does
    assert_eq!(r.stdout, "Removing video id \"other\" from the queue.\n");
    assert_eq!(r.sent, Vec::<Value>::new());
    let r = tv.batt(&["remove", "clip.mp4"]).await;
    r.error("Local file not allowed as argument to this command");
}

#[tokio::test]
async fn clear() {
    let tv = queue().await;
    let want = json!({ "type": "QUEUE_REMOVE", "mediaSessionId": 42, "itemIds": [1, 2] });
    assert_eq!(tv.batt(&["clear"]).await.ok(""), [want]);
}

/// A media request of session 42, as sent.
fn request(kind: &str) -> Value {
    json!({ "type": kind, "mediaSessionId": 42 })
}

#[tokio::test]
async fn pause() {
    let tv = playing().await;
    assert_eq!(tv.batt(&["pause"]).await.ok(""), [request("PAUSE")]);
    let tv = device(dmr_state(film("IDLE"))).await;
    let r = tv.batt(&["pause"]).await;
    r.error("Nothing is currently playing");
    let tv = device(DmrState::default()).await;
    let r = tv.batt(&["pause"]).await;
    r.error("Chromecast is inactive");
}

#[tokio::test]
async fn play() {
    let tv = device(dmr_state(film("PAUSED"))).await;
    assert_eq!(tv.batt(&["play"]).await.ok(""), [request("PLAY")]);
    let tv = device(DmrState::default()).await;
    let r = tv.batt(&["play"]).await;
    r.error("Chromecast is inactive");
}

#[tokio::test]
async fn play_toggle() {
    for (state, kind) in [
        ("PLAYING", "PAUSE"),
        ("BUFFERING", "PAUSE"),
        ("PAUSED", "PLAY"),
    ] {
        let tv = device(dmr_state(film(state))).await;
        assert_eq!(tv.batt(&["play_toggle"]).await.ok(""), [request(kind)]);
    }
}

#[tokio::test]
async fn stop() {
    let tv = playing().await;
    let stop = json!({ "type": "STOP", "sessionId": "s-1" });
    assert_eq!(tv.batt(&["stop"]).await.ok(""), [stop]);
}

#[tokio::test]
async fn stop_force() {
    for flag in ["-f", "--force"] {
        let tv = device(DmrState {
            launch_adds: true,
            ..dmr_state(film("PLAYING"))
        })
        .await;
        let launch = json!({ "type": "LAUNCH", "appId": "38579375" });
        let stop = json!({ "type": "STOP", "sessionId": "launched-s" });
        assert_eq!(tv.batt(&["stop", flag]).await.ok(""), [launch, stop]);
    }
}

/// Each `(arguments, position)` seeks the film (at 0:50 of 10:00) there.
async fn seeks(cases: &[(&[&str], f64)]) {
    let tv = playing().await;
    for (args, to) in cases {
        let sent = tv.batt(args).await.ok("");
        let mut want = request("SEEK");
        want["currentTime"] = json!(to);
        want["resumeState"] = "PLAYBACK_START".into();
        assert_eq!(sent, [want], "{args:?}");
    }
}

/// `args` on a live stream fails with `message`.
async fn live_fails(args: &[&str], message: &str) {
    let live = media("PLAYING", 50.0, None, Some("LIVE"));
    let tv = device(dmr_state(live)).await;
    tv.batt(args).await.error(message);
}

#[tokio::test]
async fn rewind() {
    // past the start: 0, where catt sends -10
    seeks(&[
        (&["rewind"], 20.0),
        (&["rewind", "10"], 40.0),
        (&["rewind", "1:00"], 0.0),
    ])
    .await;
    live_fails(&["rewind"], "Stream is not seekable").await;
    usage_error("rewind", &["60:00"]);
}

#[tokio::test]
async fn ffwd() {
    // a negative time past the start: 0, where catt sends -10
    seeks(&[
        (&["ffwd"], 80.0),
        (&["ffwd", "1:00"], 110.0),
        (&["ffwd", "--", "-60"], 0.0),
    ])
    .await;
    live_fails(&["ffwd"], "Stream is not seekable").await;
    usage_error("ffwd", &["x"]);
}

#[tokio::test]
async fn seek() {
    seeks(&[(&["seek", "0"], 0.0), (&["seek", "1:01:30"], 3690.0)]).await;
    live_fails(&["seek", "9"], "Stream is not seekable").await;
    usage_error("seek", &[]);
}

#[tokio::test]
async fn skip() {
    seeks(&[(&["skip"], 595.0)]).await;
    live_fails(&["skip"], "Stream is not skippable").await;
}

/// `args` from volume 0.5 sends just `volume`, also with nothing running.
async fn sets_volume(args: &[&str], volume: Value) {
    let tv = device(DmrState {
        volume_level: 0.5,
        ..DmrState::default()
    })
    .await;
    let sent = tv.batt(args).await.ok("");
    assert_eq!(sent, [json!({ "type": "SET_VOLUME", "volume": volume })]);
}

#[tokio::test]
async fn volume() {
    sets_volume(&["volume", "30"], json!({ "level": 0.3 })).await;
    usage_error("volume", &["101"]);
}

#[tokio::test]
async fn volumeup() {
    sets_volume(&["volumeup"], json!({ "level": 0.6 })).await;
    sets_volume(&["volumeup", "70"], json!({ "level": 1.0 })).await;
}

#[tokio::test]
async fn volumedown() {
    sets_volume(&["volumedown"], json!({ "level": 0.4 })).await;
    sets_volume(&["volumedown", "70"], json!({ "level": 0.0 })).await;
}

#[tokio::test]
async fn volumemute() {
    sets_volume(&["volumemute"], json!({ "muted": true })).await;
    sets_volume(&["volumemute", "off"], json!({ "muted": false })).await;
}

#[tokio::test]
async fn status() {
    let mut now = film("PLAYING");
    now["media"]["metadata"] = json!({ "title": "Big", "artist": "Band", "albumName": "Disc",
        "trackNumber": 4, "seriesTitle": "Show", "season": 2, "episode": 3 });
    let tv = device(dmr_state(now)).await;
    let more = "Title: Big\nArtist: Band\nAlbum: Disc\nTrack: 4\nSeries: Show\nSeason: 2\n\
                Episode: 3\n";
    let want = FILM_STATUS.replace("Title: Big\n", more);
    tv.batt(&["status"]).await.ok(&want);
    let tv = device(DmrState::default()).await;
    let r = tv.batt(&["status"]).await;
    r.ok("Volume: 0\nVolume muted: False\n");
    // what only `extendedStatus` describes: no title here, though `info` has it
    let tv = device(dmr_state(extended())).await;
    let r = tv.batt(&["status"]).await;
    r.ok("Volume: 50\nVolume muted: False\n");
}

/// The film, described only in `extendedStatus`.
fn extended() -> Value {
    let mut now = film("PLAYING");
    now["extendedStatus"] = json!({ "media": now["media"].take() });
    now
}

#[tokio::test]
async fn info() {
    let tv = playing().await;
    let r = tv.batt(&["info"]).await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    for line in [
        "current_time: 50.0",
        "content_id: http://h/a.mp4",
        "player_state: PLAYING",
        "idle_reason: None",
        "volume_level: 0.5",
        "volume_muted: False",
        "app_id: CC1AD845",
        "is_stand_by: None", // the device does not say; catt: True
        "media_metadata: {\"title\":\"Big\"}", // JSON, where catt prints Python's form
    ] {
        assert!(r.stdout.lines().any(|l| l == line), "{line}: {}", r.stdout);
    }
    // catt's keys in its order, but the last, volume_control_type
    let keys = r.stdout.lines().map(|l| l.split(": ").next().unwrap());
    assert_eq!(
        keys.collect::<Vec<_>>(),
        [
            "current_time",
            "content_id",
            "content_type",
            "duration",
            "stream_type",
            "idle_reason",
            "media_session_id",
            "playback_rate",
            "player_state",
            "supported_media_commands",
            "volume_level",
            "volume_muted",
            "media_custom_data",
            "media_metadata",
            "subtitle_tracks",
            "current_subtitle_tracks",
            "last_updated",
            "is_active_input",
            "is_stand_by",
            "app_id",
            "display_name",
            "namespaces",
            "session_id",
            "transport_id",
            "status_text",
            "icon_url",
        ]
    );
    let lines = async |state: DmrState, want: &[&str]| {
        let r = device(state).await.batt(&["info"]).await;
        for line in want {
            assert!(r.stdout.lines().any(|l| l == *line), "{line}: {}", r.stdout);
        }
    };
    lines(dmr_state(extended()), &["content_id: http://h/a.mp4"]).await;
    // a whole volume is still a fraction; an app without its ids is none
    let mut nameless = app(DMR, "s-1", "t-1", &[NS_MEDIA]);
    nameless.as_object_mut().unwrap().remove("transportId");
    let state = DmrState {
        apps: vec![nameless],
        volume_level: 1.0,
        ..DmrState::default()
    };
    lines(state, &["volume_level: 1.0", "app_id: None"]).await;
    let r = tv.batt_with(&["info"], &[("BATT_CAST_PORT", "1")], "");
    r.await.error("No device found at 127.0.0.1");
}

#[tokio::test]
async fn info_json() {
    let tv = playing().await;
    for flag in ["-j", "--json-output"] {
        let r = tv.batt(&["info", flag]).await;
        assert_eq!((r.code, r.stderr.as_str()), (0, ""));
        assert!(r.stdout.starts_with("{\n    \"current_time\": 50.0,\n"));
        let v: Value = serde_json::from_str(&r.stdout).unwrap();
        assert_eq!(v["player_state"], "PLAYING");
        assert_eq!(v["volume_level"], 0.5);
        assert_eq!(v["media_metadata"], json!({ "title": "Big" }));
        // catt's 27 keys but volume_control_type
        assert_eq!(v.as_object().unwrap().len(), 26);
    }
    // nothing plays: still every key
    let idle = device(DmrState::default()).await;
    let r = idle.batt(&["info", "-j"]).await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v["player_state"], "UNKNOWN");
    assert_eq!(v.as_object().unwrap().len(), 26);
    // no device there
    let r = tv.batt_with(&["info", "-j"], &[("BATT_CAST_PORT", "1")], "");
    r.await.ok("{}\n");
}

#[test]
fn scan() {
    // the binary only where it ends before the browse
    let r = plain(&["scan", "--help"]);
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    usage_error("scan", &["extra"]);
    usage_error("scan", &["--nosuch"]);
    // an injected list: the lines, and the error with nothing found
    let devices = vec![dev("Den", "10.0.0.2"), dev("Hall", "10.0.0.3")];
    let (out, end) = scan_of(false, devices);
    assert!(end.is_ok());
    let want = "Scanning Chromecasts...\n10.0.0.2 - Den - Google Inc. Chromecast\n\
                10.0.0.3 - Hall - Google Inc. Chromecast\n";
    assert_eq!(out, want);
    let (out, end) = scan_of(false, Vec::new());
    assert_eq!(out, "Scanning Chromecasts...\n");
    assert_eq!(end.unwrap_err().to_string(), "No devices found");
    // what a device announces: one without a name is left out; only Google's makers are known
    let id = ("id", "0123456789abcdef0123456789abcdef");
    let found = |txt: &[(&str, &str)]| {
        discovery::device_from_service(&[IpAddr::from([10, 0, 0, 2])], 8009, txt)
    };
    assert_eq!(found(&[id, ("fn", ""), ("md", "Chromecast")]), None);
    let speaker = found(&[id, ("fn", "Den"), ("md", "JBL Link 10")]).unwrap();
    let maker = speaker.manufacturer.as_deref();
    assert_eq!(maker, Some("Unknown manufacturer"));
}

#[test]
fn scan_json() {
    for flag in ["-j", "--json-output"] {
        assert_eq!(plain(&["scan", flag, "--help"]).code, 0);
        usage_error("scan", &[flag, "extra"]);
    }
    let (out, end) = scan_of(true, vec![dev("Den", "10.0.0.2")]);
    assert!(end.is_ok());
    let uuid = "01234567-89ab-cdef-0123-456789abcdef";
    let want = json!({ "Den": { "host": "10.0.0.2", "port": 8009, "uuid": uuid,
        "model_name": "Chromecast", "friendly_name": "Den", "manufacturer": "Google Inc." } });
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), want);
    // nothing found is an empty object, not an error
    let (out, end) = scan_of(true, Vec::new());
    assert_eq!((out.as_str(), end.is_ok()), ("{}\n", true));
}

#[tokio::test]
async fn save() {
    let mut now = film("PLAYING");
    now["media"]["metadata"]["trackNumber"] = 4.into();
    let tv = device(dmr_state(now)).await;
    let shown = FILM_STATUS.replace("Title: Big\n", "Title: Big\nTrack: 4\n");
    let out = format!("{shown}Saving...\n");
    tv.batt(&["save"]).await.ok(&out);
    let state: Value = serde_json::from_str(&tv.read("catt/state.json")).unwrap();
    let saved = &state["127.0.0.1"];
    assert_eq!(saved["controller"], "default");
    let data = json!({ "album_name": null, "artist": null, "content_id": "http://h/a.mp4",
        "current_time": 50.0, "duration": 600.0, "episode": null, "player_state": "PLAYING",
        "progress": 8, "remaining": 550.0, "season": null, "series_title": null, "thumb": null,
        "title": "Big", "track": 4, "volume_level": "50", "volume_muted": false });
    assert_eq!(saved["data"], data);
    // a PATH: another key, and a question before it is overwritten
    tv.batt(&["save", "s.json"]).await.ok(&out);
    let state: Value = serde_json::from_str(&tv.read("s.json")).unwrap();
    assert_eq!(&state["*"], saved);
    let r = tv.batt_with(&["save", "s.json"], &[], "n\n").await;
    assert_eq!((r.code, r.stderr.as_str()), (1, "Aborted!\n"));
    let asked = "File already exists. Overwrite? [y/N]: ";
    let r = tv.batt_with(&["save", "s.json"], &[], "y\n").await;
    r.ok(&format!("{shown}{asked}Saving...\n"));
    let r = tv.batt(&["save", "no/s.json"]).await;
    r.error("The specified path is invalid");
    // an existing file that cannot be written: exit 1, where catt exits 2
    let path = tv.home.path().join("s.json");
    let read_only = std::os::unix::fs::PermissionsExt::from_mode(0o444);
    std::fs::set_permissions(&path, read_only).unwrap();
    // (root writes it all the same)
    if std::fs::OpenOptions::new().write(true).open(&path).is_err() {
        let r = tv.batt_with(&["save", "s.json"], &[], "y\n").await;
        assert_eq!(r.code, 1);
        assert!(r.stderr.starts_with("Error: "), "{}", r.stderr);
    }
    live_fails(
        &["save"],
        "Saving state of this kind of content is not supported",
    )
    .await;
}

#[tokio::test]
async fn restore() {
    let mut now = film("PLAYING");
    now["media"]["metadata"]["images"] = json!([{ "url": "http://h/a.jpg" }]);
    let tv = device(dmr_state(now)).await;
    let r = tv.batt(&["restore"]).await;
    r.error("Save file in config dir has not been created");
    tv.batt(&["save"]).await;
    tv.batt(&["save", "s.json"]).await;
    assert!(tv.read("s.json").contains("http://h/a.jpg"));
    for args in [&["restore"][..], &["restore", "s.json"]] {
        let sent = tv.batt(args).await;
        let sent = sent.ok(&format!("{FILM_STATUS}Restoring...\n"));
        assert_eq!(load(&sent)["media"]["contentId"], "http://h/a.mp4");
        assert_eq!(load(&sent)["currentTime"], 50.0);
        // the saved image is not sent
        assert!(!load(&sent).to_string().contains("a.jpg"), "{sent:?}");
    }
    // refused by the device: at once, with what catt says after its 30 s
    tv.dmr.state().load_fails = Some(104);
    let r = tv.batt(&["restore", "s.json"]).await;
    let refused =
        "Error: Waiting for the media session to become active timed out after 30 seconds.\n";
    assert_eq!((r.code, r.stderr.as_str()), (1, refused));
    load(&r.sent);
    tv.dmr.state().load_fails = None;
    tv.write("bad.json", "{}");
    let r = tv.batt(&["restore", "bad.json"]).await;
    r.error("The chosen file is not a valid save file");
    usage_error("restore", &["/no/such/s.json"]);
}

#[tokio::test]
async fn subs() {
    let tv = playing().await;
    let mut want = request("EDIT_TRACKS_INFO");
    want["activeTrackIds"] = json!([2]);
    assert_eq!(tv.batt(&["subs", "2"]).await.ok(""), [want.clone()]);
    // together: hidden, listed, chosen
    let mut off = want.clone();
    off["activeTrackIds"] = json!([]);
    let sent = tv.batt(&["subs", "2", "-l", "-n"]).await;
    assert_eq!(sent.ok("2\tEnglish\n"), [off, want]);
    let hint = "Try 'batt subs --help' for help.\n";
    tv.batt(&["subs"]).await.ok(hint);
    usage_error("subs", &["x"]);
}

#[tokio::test]
async fn subs_off() {
    let tv = playing().await;
    let mut want = request("EDIT_TRACKS_INFO");
    want["activeTrackIds"] = json!([]);
    for flag in ["-n", "--off"] {
        assert_eq!(tv.batt(&["subs", flag]).await.ok(""), [want.clone()]);
    }
}

#[tokio::test]
async fn subs_list() {
    let tv = playing().await;
    for flag in ["-l", "--list"] {
        let sent = tv.batt(&["subs", flag]).await.ok("2\tEnglish\n");
        assert_eq!(sent, Vec::<Value>::new());
    }
}

const NO_DEVICE: &str = "No device specified. Use: batt -d <device> <command>";

#[tokio::test]
async fn write_config() {
    let tv = playing().await;
    let r = tv.batt(&["write_config"]).await;
    r.error("DEPRECATED: Please use \"set_default\"");
    assert_eq!(tv.read("catt/catt.cfg"), "");
}

#[tokio::test]
async fn set_default() {
    let tv = playing().await;
    tv.batt(&["set_default"]).await.ok("");
    let cfg = "[options]\ndevice = 127.0.0.1\n\n[aliases]\n\n";
    assert_eq!(tv.read("catt/catt.cfg"), cfg);
    // no -d: refused before any lookup, a default or not
    tv.run(&["set_default"], &[], "").await.error(NO_DEVICE);
    let r = tv.batt_with(&["set_default"], &[("BATT_CAST_PORT", "1")], "");
    r.await.error("No device found at 127.0.0.1");
}

#[tokio::test]
async fn del_default() {
    let tv = playing().await;
    tv.write("catt/catt.cfg", "[options]\ndevice = 127.0.0.1\n");
    tv.batt(&["del_default"]).await.ok("");
    assert!(!tv.read("catt/catt.cfg").contains("device"));
    let r = tv.batt(&["del_default"]).await;
    r.error("No default device is set, so none deleted");
}

#[tokio::test]
async fn set_alias() {
    let tv = playing().await;
    for (name, line) in [("Den", "den = 127.0.0.1\n"), ("Sofa", "sofa = 127.0.0.1\n")] {
        tv.batt(&["set_alias", name]).await.ok("");
        let cfg = tv.read("catt/catt.cfg");
        assert!(cfg.contains(line), "{cfg}");
        assert_eq!(cfg.matches("127.0.0.1").count(), 1, "one alias a device");
    }
    let r = tv.run(&["set_alias", "den"], &[], "").await;
    r.error(NO_DEVICE);
    usage_error("set_alias", &[]);
}

#[tokio::test]
async fn del_alias() {
    let tv = playing().await;
    tv.write("catt/catt.cfg", "[aliases]\nden = 127.0.0.1\n");
    tv.batt(&["del_alias"]).await.ok("");
    assert!(!tv.read("catt/catt.cfg").contains("den"));
    let r = tv.batt(&["del_alias"]).await;
    r.error("No alias exists for \"127.0.0.1\", so none deleted");
    tv.run(&["del_alias"], &[], "").await.error(NO_DEVICE);
}

// Differences that no one flag has

const NOT_UTF8: &str = "error: invalid UTF-8 was detected in one or more arguments";

#[tokio::test]
async fn non_utf8_arguments() {
    let tv = loads(&["PLAYING", "IDLE"]).await;
    let run = async |args: &[&[u8]]| {
        let mut all = vec![OsStr::new("-d"), OsStr::new("127.0.0.1")];
        all.extend(args.iter().map(|a| OsStr::from_bytes(a)));
        tv.run(&all, &[], "").await
    };
    // text: a usage error
    let text: [&[&[u8]]; 5] = [
        &[b"set_alias", b"caf\xe9"],
        &[b"cast", b"http://h/a.mp4", b"-l", b"caf\xe9"],
        &[b"cast_site", b"http://h/caf\xe9"],
        &[b"add", b"http://h/caf\xe9"],
        &[b"remove", b"http://h/caf\xe9"],
    ];
    for args in text {
        let r = run(args).await;
        assert_eq!((r.code, r.stdout.as_str()), (2, ""), "{args:?}");
        assert!(r.stderr.starts_with(NOT_UTF8), "{args:?}: {}", r.stderr);
    }
    // one -d only: a second is an error of its own
    let args = [&b"-d"[..], b"caf\xe9", b"pause"].map(OsStr::from_bytes);
    let r = tv.run(&args, &[], "").await;
    assert_eq!((r.code, r.stdout.as_str()), (2, ""));
    assert!(r.stderr.starts_with(NOT_UTF8), "{}", r.stderr);
    // file names: taken as they are, so found
    let file = |name: &[u8]| tv.home.path().join(OsStr::from_bytes(name));
    std::fs::write(file(b"caf\xe9.mp4"), "film").unwrap();
    std::fs::write(file(b"caf\xe9.vtt"), "WEBVTT\n").unwrap();
    let r = run(&[b"cast", b"caf\xe9.mp4", b"-s", b"caf\xe9.vtt"]).await;
    let sent = r.ok(&SERVED.replace("clip", "caf\u{fffd}"));
    assert_eq!(load(&sent)["activeTrackIds"], json!([1]));
    assert_eq!(tv.dmr.state().fetched[0], Some((200, b"film".to_vec())));
}

#[tokio::test]
async fn ip_device_name() {
    // batt prints and saves the address. (That it asks no setup API cannot be seen here, the port
    // being fixed; tools/catt-diff's fake has a name to give there, and lists what batt prints.)
    let tv = playing().await;
    tv.batt(&["cast", URL]).await.ok(&casting(URL, "clip"));
    tv.batt(&["save"])
        .await
        .ok(&format!("{FILM_STATUS}Saving...\n"));
    assert!(tv.read("catt/state.json").starts_with("{\"127.0.0.1\":"));
}

#[tokio::test]
async fn media_messages() {
    let tv = playing().await;
    // catt adds the app's sessionId to every media request, and customData to a LOAD
    let sent = tv.batt(&["pause"]).await.ok("");
    assert!(sent[0].get("sessionId").is_none());
    let sent = tv.batt(&["cast", URL]).await.ok(&casting(URL, "clip"));
    assert!(load(&sent).get("customData").is_none());
    // null from catt when neither yt-dlp nor --stream-type says
    assert_eq!(load(&sent)["media"]["streamType"], "BUFFERED");
}

#[tokio::test]
async fn local_file_server() {
    let tv = loads(&["PLAYING", "IDLE"]).await;
    tv.write("clip.mp4", "film");
    tv.write("clip.vtt", "WEBVTT\n");
    let mut paths = Vec::new();
    for _ in 0..2 {
        let r = tv.batt(&["cast", "clip.mp4"]).await;
        // no request log on stderr
        assert_eq!((r.code, r.stderr.as_str()), (0, ""));
        let url = load(&r.sent)["media"]["contentId"].as_str().unwrap();
        let (server, path) = http::split(url);
        // the subtitles come from the same server
        let subs = &load(&r.sent)["media"]["tracks"][0]["trackContentId"];
        assert_eq!(http::split(subs.as_str().unwrap()).0, server);
        let random = path[1..].bytes().all(|b| b.is_ascii_hexdigit());
        assert!(random && path.len() == 17, "{path}");
        paths.push(path.to_owned());
    }
    assert_ne!(paths[0], paths[1]);
}

#[tokio::test]
async fn image_never_fetched() {
    let tv = playing().await;
    tv.write("a.png", "photo");
    let r = tv.batt(&["cast", "a.png"]).await; // the wait is 2 s here
    let failed = "Error: Playback of local file has failed.\n";
    assert_eq!((r.code, r.stderr.as_str()), (1, failed));
    assert!(r.stdout.contains("Showing \"a\" on"), "{}", r.stdout);
    assert_eq!(load(&r.sent)["media"]["contentType"], "image/png");
}

#[tokio::test]
async fn load_failed() {
    let tv = device(DmrState {
        load_fails: Some(104),
        ..dmr_state(film("PLAYING"))
    })
    .await;
    // not -b: catt has already gone when the refusal comes, or waits for a session
    let r = tv.batt(&["cast", URL]).await;
    let failed = "Error: Chromecast failed to load media (error code 104). \
                  The media format or codec may not be supported by this device.\n";
    assert_eq!((r.code, r.stderr.as_str()), (1, failed));
    assert_eq!(load(&r.sent)["media"]["contentId"], URL);
    // after the LOAD was accepted and is BUFFERING
    let (cast, http, _) = standalone(tv.home.path(), "idle").await;
    let url = format!("http://{http}/broken.mp4");
    let env = [("BATT_CAST_PORT", cast.rsplit_once(':').unwrap().1)];
    let r = tv.batt_with(&["cast", "-b", &url], &env, "").await;
    assert_eq!((r.code, r.stderr.as_str()), (1, failed));
}

#[tokio::test]
async fn webp_type() {
    let tv = playing().await;
    let r = tv.batt(&["cast", "http://h/a.webp"]).await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert_eq!(load(&r.sent)["media"]["contentType"], "image/webp");
}

#[tokio::test]
async fn direct_url_title() {
    let tv = playing().await;
    let url = "http://h/my%20clip.mp4";
    let sent = tv.batt(&["cast", url]).await;
    let sent = sent.ok(&casting(url, "my%20clip"));
    assert_eq!(load(&sent)["media"]["metadata"]["title"], "my%20clip");
}

#[tokio::test]
async fn app_without_media() {
    let tv = device(DmrState {
        apps: vec![app(
            batt::site::DASHCAST_APP,
            "s-1",
            "t-1",
            &["urn:x-cast:x"],
        )],
        ..DmrState::default()
    })
    .await;
    for args in [&["pause"][..], &["seek", "9"], &["subs", "2"]] {
        let r = tv.batt(args).await;
        r.error("Nothing is currently playing");
    }
}

#[tokio::test]
async fn restore_other_app() {
    let tv = playing().await;
    let youtube = r#"{"*": {"controller": "youtube", "data": {"content_id": "x"}}}"#;
    tv.write("s.json", youtube);
    let r = tv.batt(&["restore", "s.json"]).await;
    r.error("This save file was made by the youtube app, which batt does not use");
}

// examples/fake_device.rs, in this process

#[tokio::test]
async fn standalone_fake_speaks_both_protocols() {
    let dir = tempfile::tempdir().unwrap();
    let (cast, http, log) = standalone(dir.path(), "idle").await;
    let url = format!("http://{http}/setup/eureka_info?params=device_info,name");
    let reply = http::request("GET", &url, "").await.unwrap();
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("Content-Type"), Some("application/json"));
    let info: Value = serde_json::from_slice(&reply.body).unwrap();
    assert_eq!(info["name"], "Fake TV");
    assert_eq!(info["device_info"]["model_name"], "Chromecast");
    let udn = info["device_info"]["ssdp_udn"].as_str().unwrap();
    assert_eq!(udn.replace('-', "").len(), 32);
    let missing = http::request("GET", &format!("http://{http}/nosuch"), "").await;
    assert_eq!(missing.unwrap().status, 404);

    let client = CastClient::connect(&cast, Duration::from_secs(5))
        .await
        .unwrap();
    let app = client.launch(DMR).await.unwrap();
    let content = format!("http://{http}/clip.mp4");
    let req = LoadRequest {
        content_id: content.clone(),
        content_type: "video/mp4".into(),
        ..LoadRequest::default()
    };
    let status = client.load(&app, &req).await.unwrap().unwrap();
    assert_eq!(status.player_state, "PLAYING");
    client.pause(&app, status.media_session_id).await.unwrap();
    let status = client.media_status(&app).await.unwrap().unwrap();
    assert_eq!(status.player_state, "PAUSED");
    client
        .send(&app, "urn:x-cast:nosuch", &json!({ "a": 1 }))
        .await
        .unwrap();

    let lines = logged(&log, "urn:x-cast:nosuch").await;
    // everything received, connection included, its ids replaced
    assert_eq!(lines[0]["ns"], castv2::NS_CONNECTION);
    let pause = lines
        .iter()
        .find(|l| l["payload"]["type"] == "PAUSE")
        .unwrap();
    assert_eq!(
        (&pause["to"], &pause["payload"]["requestId"]),
        (&json!("<tid>"), &json!("<n>"))
    );
    let load = lines
        .iter()
        .find(|l| l["payload"]["type"] == "LOAD")
        .unwrap();
    assert_eq!(load["payload"]["sessionId"], "<sid>");
    // it fetched the content, as a device does
    let lines = logged(&log, "\"fetch\"").await;
    let fetch = lines
        .iter()
        .find(|l| l["fetch"] == content.as_str())
        .unwrap();
    assert_eq!(fetch["status"], "200");
    // only what it does not know is marked
    let unknown: Vec<&Value> = lines.iter().filter(|l| l["unhandled"] == true).collect();
    assert_eq!(unknown.len(), 1);
    assert_eq!(unknown[0]["ns"], "urn:x-cast:nosuch");

    // a refused LOAD; it never reaches out (192.0.2.1 is nobody's)
    let mut req = req;
    req.content_id = format!("http://{http}/refused.mp4");
    let e = client.load(&app, &req).await.unwrap_err().to_string();
    assert!(e.contains("LOAD_FAILED"), "{e}");
    req.content_id = "http://192.0.2.1:80/clip.mp4".into();
    let status = client.load(&app, &req).await.unwrap().unwrap();
    let lines = logged(&log, "not a loopback address").await;
    let refused = lines.iter().find(|l| l["error"].is_string()).unwrap();
    assert_eq!(refused["fetch"], req.content_id.as_str());
    // queue ids are never given twice, and `insertBefore` is a place
    let id = status.media_session_id;
    let item = |name: &str| json!({ "media": { "contentId": name } });
    let two = [item("b"), item("c")];
    client.queue_insert(&app, id, &two, None).await.unwrap();
    client.queue_remove(&app, id, &[2]).await.unwrap();
    let first = [item("a")];
    client
        .queue_insert(&app, id, &first, Some(3))
        .await
        .unwrap();
    let ids = client.queue_item_ids(&app, id).await.unwrap();
    assert_eq!(ids, [1, 4, 3]);

    // every scenario, a wrong one, a taken port, an address on the network
    for (scenario, app, state) in [
        ("playing", DMR, Some(("PLAYING", Some(3600.5)))),
        ("paused", DMR, Some(("PAUSED", Some(3600.5)))),
        ("live", DMR, Some(("PLAYING", None))),
        ("dashcast", "84912283", None),
    ] {
        let (cast, _, _) = standalone(dir.path(), scenario).await;
        let client = CastClient::connect(&cast, Duration::from_secs(5))
            .await
            .unwrap();
        let running = &client.status().await.unwrap()[0];
        assert_eq!(running.app_id, app, "{scenario}");
        if let Some((state, duration)) = state {
            let media = client.media_status(running).await.unwrap().unwrap();
            let got = (media.player_state.as_str(), media.duration);
            assert_eq!(got, (state, duration), "{scenario}");
        }
    }
    let fails = |address: [u8; 4], cast_port: u16, scenario: &str| {
        let config = tv::Config {
            address: address.into(),
            cast_port,
            http_port: 0,
            scenario: scenario.into(),
            ..tv::Config::default()
        };
        async { tv::start(config).await.unwrap_err().to_string() }
    };
    let taken = cast.rsplit_once(':').unwrap().1.parse().unwrap();
    let e = fails([127, 0, 0, 1], taken, "idle").await;
    assert!(e.starts_with(&format!("cannot listen on {cast}: ")), "{e}");
    assert_eq!(fails([127, 0, 0, 1], 0, "x").await, "unknown scenario `x`");
    let e = fails([192, 0, 2, 1], 0, "idle").await;
    assert_eq!(e, "192.0.2.1 is not a loopback address");
}
