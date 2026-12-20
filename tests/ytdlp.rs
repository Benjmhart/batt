// SPDX-License-Identifier: MIT OR Apache-2.0

//! cast of site URLs through yt-dlp (17.9): the binary run as `batt -d 127.0.0.1 cast ...` with
//! the stub `tests/fixtures/yt-dlp` first on `PATH` and a `FakeDmr` on loopback. The stub logs
//! its argv and prints a JSON fixture; nothing reaches the network.
#![cfg(unix)]

mod support;

use batt::castv2::NS_MEDIA;
use batt::ytdlp::{AUDIO_FORMAT, STANDARD_FORMAT, ULTRA_FORMAT};
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use support::dmr::{DmrState, FakeDmr, app, media};
use tokio::io::AsyncWriteExt;

const DMR_APP: &str = "CC1AD845";
const WAIT_MS: u64 = 2000;
const URL: &str = "https://site.invalid/watch?v=1";
const WARNING: &str = "Warning: Playlist playback not possible, playing first video.\n";

/// The stub and the JSON fixtures, written once (fleet-run reuses test binaries across job
/// directories, so they come in through `include_str!`, never a source path).
fn fixtures() -> &'static Path {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in [
            ("yt-dlp", include_str!("fixtures/yt-dlp")),
            ("video.json", include_str!("fixtures/video.json")),
            ("live.json", include_str!("fixtures/live.json")),
            ("direct.json", include_str!("fixtures/direct.json")),
            ("playlist.json", include_str!("fixtures/playlist.json")),
            (
                "empty_playlist.json",
                include_str!("fixtures/empty_playlist.json"),
            ),
            ("subs.json", include_str!("fixtures/subs.json")),
            ("garbage.json", "this is not { json"),
        ] {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let stub = dir.path().join("yt-dlp");
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        dir
    })
    .path()
}

fn fixture(name: &str) -> String {
    fixtures().join(name).to_str().unwrap().to_owned()
}

async fn dmr(fetch_tracks: bool) -> FakeDmr {
    FakeDmr::start(DmrState {
        apps: vec![app(DMR_APP, "s-1", "t-1", &[NS_MEDIA])],
        media: Some(media("PLAYING", 0.0, None, None)),
        fetch_tracks,
        ..DmrState::default()
    })
    .await
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
    /// The stub's runs, each its argv.
    runs: Vec<Vec<String>>,
    /// The directory batt ran in.
    cwd: tempfile::TempDir,
}

/// `batt -d 127.0.0.1 cast <args>` against `port` with the stub on `PATH` (unless `env` sets
/// `PATH`) and `env` added; `stdin` piped in.
async fn cast(port: u16, args: &[&str], env: &[(&str, &str)], stdin: Option<&str>) -> Run {
    let cwd = tempfile::tempdir().unwrap();
    let log = cwd.path().join("stub.log");
    let path = format!(
        "{}:{}",
        fixtures().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_batt"));
    cmd.args(["-d", "127.0.0.1", "cast"])
        .args(args)
        .current_dir(cwd.path())
        .env("XDG_CONFIG_HOME", cwd.path())
        .env("HOME", cwd.path())
        .env("BATT_CAST_PORT", port.to_string())
        .env("BATT_TEST_WAIT_MS", WAIT_MS.to_string())
        .env("PATH", path)
        .env("STUB_LOG", &log)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    let mut pipe = child.stdin.take().unwrap();
    if let Some(text) = stdin {
        pipe.write_all(text.as_bytes()).await.unwrap();
    }
    drop(pipe);
    let out = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
        .await
        .expect("batt cast did not end")
        .unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    Run {
        code: out.status.code().unwrap(),
        stdout: text(out.stdout),
        stderr: text(out.stderr),
        runs: runs(&log),
        cwd,
    }
}

fn runs(log: &Path) -> Vec<Vec<String>> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let mut runs: Vec<Vec<String>> = Vec::new();
    for line in text.lines() {
        match line.starts_with("== run ") {
            true => runs.push(Vec::new()),
            false => runs.last_mut().unwrap().push(line.to_owned()),
        }
    }
    runs
}

/// The first run's argv for `url` with `extra` between the selector and `--`.
fn first_argv(format: &str, extra: &[&str], url: &str) -> Vec<String> {
    let mut a = vec![
        "-J",
        "--quiet",
        "--no-warnings",
        "--flat-playlist",
        "--format",
        format,
    ];
    a.extend(extra);
    a.extend(["--", url]);
    a.into_iter().map(String::from).collect()
}

fn the_load(dmr: &FakeDmr) -> Value {
    let loads: Vec<Value> = (dmr.take().into_iter())
        .filter(|(ns, v)| ns == NS_MEDIA && v["type"] == "LOAD")
        .map(|(_, v)| v)
        .collect();
    assert_eq!(loads.len(), 1, "{loads:?}");
    loads[0].clone()
}

/// A port where nothing answers Cast, and a check that nobody connected to it.
struct Untouched(TcpListener);

impl Untouched {
    fn new() -> Untouched {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        Untouched(l)
    }
    fn port(&self) -> u16 {
        self.0.local_addr().unwrap().port()
    }
    fn assert_untouched(&self) {
        let e = self.0.accept().map(|_| ()).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::WouldBlock, "the device was contacted");
    }
}

/// A failure before any device contact: `Error: <msg>.`, exit 1, no connection at all.
async fn fails_untouched(
    args: &[&str],
    env: &[(&str, &str)],
    stdin: Option<&str>,
    msg: &str,
) -> Run {
    let device = Untouched::new();
    let r = cast(device.port(), args, env, stdin).await;
    assert_eq!(
        (r.code, r.stdout.as_str(), r.stderr.as_str()),
        (1, "", format!("Error: {msg}.\n").as_str()),
        "{args:?} {env:?}"
    );
    device.assert_untouched();
    r
}

// AC1: one run, the exact argv, the output lines and the LOAD
#[tokio::test]
async fn ac1_resolve_and_play() {
    let dmr = dmr(false).await;
    let json = fixture("video.json");
    let r = cast(dmr.port(), &[URL], &[("STUB_JSON", &json)], None).await;
    assert_eq!(
        (r.code, r.stdout.as_str(), r.stderr.as_str()),
        (
            0,
            "Casting remote file https://site.invalid/watch?v=1...\n\
             Playing \"A Video\" on \"127.0.0.1\"...\n",
            ""
        )
    );
    assert_eq!(r.runs, [first_argv(STANDARD_FORMAT, &[], URL)]);
    let load = the_load(&dmr);
    let m = &load["media"];
    assert_eq!(m["contentId"], "https://cdn.invalid/v1.mp4");
    assert_eq!(m["contentType"], "video/mp4");
    assert_eq!(m["metadata"]["title"], "A Video");
    assert_eq!(m["streamType"], "BUFFERED");
    assert!(m.get("tracks").is_none(), "{load}");
    assert!(load.get("currentTime").is_none(), "{load}");
}

// AC1: -l and -t as in 17.7
#[tokio::test]
async fn ac1_title_and_seek_flags() {
    let dmr = dmr(false).await;
    let json = fixture("video.json");
    let args = [URL, "-l", "Mine", "-t", "1:30"];
    let r = cast(dmr.port(), &args, &[("STUB_JSON", &json)], None).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stdout.contains("Playing \"Mine\" on"), "{}", r.stdout);
    let load = the_load(&dmr);
    assert_eq!(load["media"]["metadata"]["title"], "Mine");
    assert_eq!(load["currentTime"], 90);
}

// AC1: hostile URLs stay one argv element after `--`, nothing runs them, and a failed
// resolution leaves the device unconnected
#[tokio::test]
async fn ac1_hostile_urls_are_one_element() {
    for url in [
        "https://h.invalid/a b",
        "https://h.invalid/x;touch f",
        "https://h.invalid/$(touch f)",
        "-J://h.invalid/v",
    ] {
        // stdin (`-`) carries the leading-dash one past the argument parser
        let r = fails_untouched(
            &["-"],
            &[("STUB_EXIT", "1")],
            Some(url),
            "Remote resource not found",
        )
        .await;
        assert_eq!(r.runs, [first_argv(STANDARD_FORMAT, &[], url)], "{url}");
        assert!(!r.cwd.path().join("f").exists(), "{url}");
    }
}

// AC2: stream type from `duration`, and `--stream-type` wins
#[tokio::test]
async fn ac2_stream_type() {
    for (file, flag, want) in [
        ("live.json", None, "LIVE"),
        ("video.json", None, "BUFFERED"),
        ("direct.json", None, "BUFFERED"),
        ("live.json", Some("buffered"), "BUFFERED"),
        ("video.json", Some("live"), "LIVE"),
    ] {
        let dmr = dmr(false).await;
        let json = fixture(file);
        let mut args = vec![URL];
        if let Some(f) = flag {
            args.extend(["--stream-type", f]);
        }
        let r = cast(dmr.port(), &args, &[("STUB_JSON", &json)], None).await;
        assert_eq!(r.code, 0, "{file} {flag:?}: {}", r.stderr);
        assert_eq!(
            the_load(&dmr)["media"]["streamType"],
            want,
            "{file} {flag:?}"
        );
    }
}

// AC2: a `direct` result: its url, the basename's stem and type
#[tokio::test]
async fn ac2_direct_result() {
    let dmr = dmr(false).await;
    let json = fixture("direct.json");
    let r = cast(dmr.port(), &[URL], &[("STUB_JSON", &json)], None).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stdout.contains("Playing \"clip\" on"), "{}", r.stdout);
    let m = &the_load(&dmr)["media"];
    assert_eq!(m["contentId"], "https://files.invalid/media/clip.webm");
    assert_eq!(m["contentType"], "video/webm");
    assert_eq!(m["metadata"]["title"], "clip");
}

// AC3: the selector by device record reaches the argv (an IP device has no model: standard);
// `-y format=` replaces it
#[tokio::test]
async fn ac3_format_choice() {
    use batt::ytdlp::{Request, argv, cast_type, format_selector};
    for (model, want) in [
        (None, STANDARD_FORMAT),
        (Some("Chromecast"), STANDARD_FORMAT),
        (Some("Chromecast Audio"), AUDIO_FORMAT),
        (Some("Google Cast Group"), AUDIO_FORMAT),
        (Some("Chromecast Ultra"), ULTRA_FORMAT),
        (Some("MIBOX3"), ULTRA_FORMAT),
    ] {
        let req = Request {
            url: URL.into(),
            format: format_selector(cast_type(model), model).into(),
            flags: Vec::new(),
            no_playlist: false,
            deadline: Duration::from_secs(1),
        };
        assert_eq!(
            argv(&req, URL, true),
            first_argv(want, &[], URL),
            "{model:?}"
        );
    }
    let r = fails_untouched(
        &[URL, "-y", "format=worst"],
        &[("STUB_EXIT", "1")],
        None,
        "Remote resource not found",
    )
    .await;
    assert_eq!(r.runs, [first_argv("worst", &[], URL)]);
}

// AC4: every row of the `-y` table, list and bool forms
#[tokio::test]
async fn ac4_ytdl_option_table() {
    for (opt, flags) in [
        ("noplaylist=true", &["--no-playlist"][..]),
        ("noplaylist=False", &["--yes-playlist"]),
        ("username=u", &["--username", "u"]),
        ("password=p w", &["--password", "p w"]),
        ("cookiefile=/c.txt", &["--cookies", "/c.txt"]),
        (
            "cookiesfrombrowser=firefox",
            &["--cookies-from-browser", "firefox"],
        ),
        ("proxy=socks5://p:1", &["--proxy", "socks5://p:1"]),
        ("source_address=10.0.0.1", &["--source-address", "10.0.0.1"]),
        ("geo_bypass=true", &["--geo-bypass"]),
        ("geo_bypass=false", &["--no-geo-bypass"]),
        (
            "geo_verification_proxy=http://g",
            &["--geo-verification-proxy", "http://g"],
        ),
        ("nocheckcertificate=true", &["--no-check-certificates"]),
        ("nocheckcertificate=false", &[]),
        ("age_limit=18", &["--age-limit", "18"]),
        ("playlist_items=[1, 3,5]", &["--playlist-items", "1,3,5"]),
        ("playliststart=2", &["--playlist-start", "2"]),
        ("playlistend=4", &["--playlist-end", "4"]),
        ("socket_timeout=9", &["--socket-timeout", "9"]),
        ("retries=-1", &["--retries", "-1"]),
        ("quiet=true", &[]),
        ("no_warnings=false", &[]),
    ] {
        let r = fails_untouched(
            &[URL, "-y", opt],
            &[("STUB_EXIT", "1")],
            None,
            "Remote resource not found",
        )
        .await;
        assert_eq!(r.runs, [first_argv(STANDARD_FORMAT, flags, URL)], "{opt}");
    }
}

// AC4: an unknown key or a wrong kind: no yt-dlp run, no device contact
#[tokio::test]
async fn ac4_bad_ytdl_options() {
    for (opt, msg) in [
        ("bogus=1", "Unsupported yt-dlp option \"bogus\""),
        ("=x", "Unsupported yt-dlp option \"\""),
        (
            "noplaylist=maybe",
            "Invalid value for yt-dlp option \"noplaylist\"",
        ),
        ("proxy=true", "Invalid value for yt-dlp option \"proxy\""),
    ] {
        let r = fails_untouched(&[URL, "-y", opt], &[], None, msg).await;
        assert!(r.runs.is_empty(), "{opt}: {:?}", r.runs);
    }
}

// AC5: a playlist plays entry 0 with the warning, resolved by a second run
#[tokio::test]
async fn ac5_playlist_first_entry() {
    let dmr = dmr(false).await;
    let (list, video) = (fixture("playlist.json"), fixture("video.json"));
    let env = [
        ("STUB_JSON", list.as_str()),
        ("STUB_JSON_2", video.as_str()),
    ];
    let r = cast(dmr.port(), &[URL], &env, None).await;
    assert_eq!((r.code, r.stderr.as_str()), (0, WARNING));
    let entry = "https://site.invalid/watch?v=e0";
    let second: Vec<String> = [
        "-J",
        "--quiet",
        "--no-warnings",
        "--format",
        STANDARD_FORMAT,
    ]
    .into_iter()
    .chain(["--", entry])
    .map(String::from)
    .collect();
    assert_eq!(r.runs, [first_argv(STANDARD_FORMAT, &[], URL), second]);
    assert_eq!(
        the_load(&dmr)["media"]["contentId"],
        "https://cdn.invalid/v1.mp4"
    );
}

// AC5: -r takes the (injected) random entry, without the warning; -n adds --no-playlist
#[tokio::test]
async fn ac5_random_and_no_playlist() {
    let dmr = dmr(false).await;
    let (list, video) = (fixture("playlist.json"), fixture("video.json"));
    let env = [
        ("STUB_JSON", list.as_str()),
        ("STUB_JSON_2", video.as_str()),
        ("BATT_TEST_RANDOM_INDEX", "2"),
    ];
    let args = [URL, "-r", "-n", "-y", "retries=3"];
    let r = cast(dmr.port(), &args, &env, None).await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    // the -y flags go to both runs, --no-playlist to the first only
    let entry = "https://site.invalid/watch?v=e2";
    let second: Vec<String> = [
        "-J",
        "--quiet",
        "--no-warnings",
        "--format",
        STANDARD_FORMAT,
        "--retries",
        "3",
        "--",
        entry,
    ]
    .map(String::from)
    .into();
    let first = first_argv(STANDARD_FORMAT, &["--retries", "3", "--no-playlist"], URL);
    assert_eq!(r.runs, [first, second]);
    the_load(&dmr);

    // an index past the end is an extractor failure, with no second run
    let env = [
        ("STUB_JSON", list.as_str()),
        ("BATT_TEST_RANDOM_INDEX", "9"),
    ];
    let r = fails_untouched(&[URL, "-r"], &env, None, "yt-dlp extractor failed").await;
    assert_eq!(r.runs.len(), 1);

    let r = fails_untouched(
        &[URL, "-n"],
        &[("STUB_EXIT", "1")],
        None,
        "Remote resource not found",
    )
    .await;
    assert_eq!(
        r.runs,
        [first_argv(STANDARD_FORMAT, &["--no-playlist"], URL)]
    );
}

// AC5: an empty playlist
#[tokio::test]
async fn ac5_empty_playlist() {
    let json = fixture("empty_playlist.json");
    let r = fails_untouched(&[URL], &[("STUB_JSON", &json)], None, "Playlist is empty").await;
    assert_eq!(r.runs.len(), 1);
}

// AC6: the failures, each before any device contact
#[tokio::test]
async fn ac6_failures() {
    let (list, garbage) = (fixture("playlist.json"), fixture("garbage.json"));
    let empty = tempfile::tempdir().unwrap();
    let no_path = empty.path().to_str().unwrap();
    let format = "ERROR: [site] 1: Requested format is not available. Use --list-formats";
    for (env, msg) in [
        (
            &[("PATH", no_path)][..],
            "yt-dlp was not found; install it and put it on PATH",
        ),
        (&[("STUB_EXIT", "1")], "Remote resource not found"),
        (
            &[("STUB_JSON", &list), ("STUB_EXIT_2", "1")],
            "yt-dlp extractor failed",
        ),
        (
            &[
                ("STUB_JSON", &list),
                ("STUB_EXIT_2", "1"),
                ("STUB_ERR_2", format),
            ],
            "No suitable format was found",
        ),
        // AC6 as written: a first run's format text is still "Remote resource not found"
        (
            &[("STUB_EXIT", "1"), ("STUB_ERR", format)],
            "Remote resource not found",
        ),
        (&[("STUB_JSON", &garbage)], "yt-dlp extractor failed"),
    ] {
        fails_untouched(&[URL], env, None, msg).await;
    }
}

// AC6: a run past the deadline is killed (the deadline is a test seam here)
#[tokio::test]
async fn ac6_timeout() {
    let json = fixture("video.json");
    let start = Instant::now();
    let env = [
        ("STUB_JSON", json.as_str()),
        ("STUB_SLEEP", "10"),
        ("BATT_TEST_YTDLP_MS", "300"),
    ];
    fails_untouched(&[URL], &env, None, "yt-dlp timed out").await;
    assert!(
        start.elapsed() < Duration::from_secs(8),
        "{:?}",
        start.elapsed()
    );
}

// AC6: output past the 32 MiB cap fails at once, not at the deadline
#[tokio::test]
async fn ac6_output_over_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let big = dir.path().join("big.json");
    std::fs::write(&big, vec![b' '; (32 << 20) + 1024]).unwrap();
    let start = Instant::now();
    let env = [
        ("STUB_JSON", big.to_str().unwrap()),
        ("BATT_TEST_YTDLP_MS", "30000"),
    ];
    fails_untouched(&[URL], &env, None, "yt-dlp extractor failed").await;
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );
}

// AC6: stderr past its 1 MiB cap is drained, so the run ends with its own error, not the deadline
#[tokio::test]
async fn ac6_stderr_past_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let noise = dir.path().join("noise.txt");
    std::fs::write(&noise, vec![b'x'; 3 << 20]).unwrap();
    let env = [
        ("STUB_EXIT", "1"),
        ("STUB_ERR_FILE", noise.to_str().unwrap()),
        ("BATT_TEST_YTDLP_MS", "20000"),
    ];
    fails_untouched(&[URL], &env, None, "Remote resource not found").await;
}

// AC5/AC6: an unavailable (null) first entry is an extractor failure, with no second run
#[tokio::test]
async fn ac5_null_first_entry() {
    let dir = tempfile::tempdir().unwrap();
    let json = dir.path().join("null_first.json");
    std::fs::write(
        &json,
        r#"{"entries": [null, {"url": "https://site.invalid/e1"}]}"#,
    )
    .unwrap();
    let env = [("STUB_JSON", json.to_str().unwrap())];
    let r = fails_untouched(&[URL], &env, None, "yt-dlp extractor failed").await;
    assert_eq!(r.runs.len(), 1);
}

// AC7: the JSON's WebVTT languages become tracks, numbered among all languages, none active
#[tokio::test]
async fn ac7_subtitle_tracks() {
    let dmr = dmr(false).await;
    let json = fixture("subs.json");
    let r = cast(dmr.port(), &[URL], &[("STUB_JSON", &json)], None).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let load = the_load(&dmr);
    let track = |id: i64, lang: &str, name: &str| {
        json!({
            "trackId": id, "type": "TEXT", "subtype": "SUBTITLES",
            "trackContentId": format!("https://cdn.invalid/{lang}.vtt"),
            "trackContentType": "text/vtt", "name": name, "language": lang,
        })
    };
    assert_eq!(
        load["media"]["tracks"],
        json!([
            track(1, "en", "[en] English"),
            track(3, "de", "[de] German")
        ])
    );
    assert!(load.get("activeTrackIds").is_none(), "{load}");
}

// AC7: with -s the explicit subtitle is track 1 and the site's are not added
#[tokio::test]
async fn ac7_explicit_subtitles_replace_them() {
    let dmr = dmr(true).await;
    let json = fixture("subs.json");
    let dir = tempfile::tempdir().unwrap();
    let vtt = dir.path().join("mine.vtt");
    std::fs::write(&vtt, "WEBVTT\n\n00:00.000 --> 00:01.000\nhi\n").unwrap();
    let args = [URL, "-s", vtt.to_str().unwrap()];
    let r = cast(dmr.port(), &args, &[("STUB_JSON", &json)], None).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let load = the_load(&dmr);
    let tracks = load["media"]["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 1, "{load}");
    assert_eq!(tracks[0]["trackId"], 1);
    assert_eq!(tracks[0]["name"], "mine");
    assert_eq!(load["activeTrackIds"], json!([1]));
}
