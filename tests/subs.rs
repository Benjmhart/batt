// SPDX-License-Identifier: MIT OR Apache-2.0

//! Subtitles (17.8): `cast -s` / the search next to a local video, and `subs`, run as
//! `batt -d 127.0.0.1 ...` against a `FakeDmr` on loopback (`BATT_CAST_PORT`); remote subtitle
//! files from a tiny HTTP listener on 127.0.0.1; `batt::subs` directly for the pure parts. Never
//! the LAN.

mod support;

use batt::castv2::NS_MEDIA;
use batt::controller::BACKDROP_APP;
use batt::subs::{self, Source, SubsError, SubsInfo};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use support::dmr::{DmrState, FakeDmr, app, media};
use support::http;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const DMR_APP: &str = "CC1AD845";
const WAIT_MS: u64 = 2000;
const SRT: &str = "1\n00:00:01,000 --> 00:00:02,500\nHello, world\n";
const VTT_OF_SRT: &str = "WEBVTT\n\n1\n00:00:01.000 --> 00:00:02.500\nHello, world\n";
const VTT: &str = "WEBVTT\n\n00:01.000 --> 00:02.000\nhi\n";

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

/// `batt -d 127.0.0.1 <args>` in `cwd` against the device on `port`, with the test wait seam.
async fn batt_in(cwd: &Path, port: u16, args: &[&str]) -> Run {
    let home = tempfile::tempdir().unwrap();
    let child = tokio::process::Command::new(env!("CARGO_BIN_EXE_batt"))
        .args(["-d", "127.0.0.1"])
        .args(args)
        .current_dir(cwd)
        .env("XDG_CONFIG_HOME", home.path())
        .env("HOME", home.path())
        .env("APPDATA", home.path())
        .env("BATT_CAST_PORT", port.to_string())
        .env("BATT_TEST_WAIT_MS", WAIT_MS.to_string())
        .output();
    let out = tokio::time::timeout(Duration::from_secs(60), child)
        .await
        .expect("batt did not end")
        .unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    Run {
        code: out.status.code().unwrap(),
        stdout: text(out.stdout),
        stderr: text(out.stderr),
    }
}

async fn batt(port: u16, args: &[&str]) -> Run {
    batt_in(&std::env::temp_dir(), port, args).await
}

/// The DMR playing: a `LOAD` is answered with `now` (session 42), `after` pushed; `fetch`: it
/// GETs the content, then (always) every track URL.
async fn dmr(now: &str, after: &[&str], fetch: bool) -> FakeDmr {
    FakeDmr::start(DmrState {
        apps: vec![app(DMR_APP, "s-1", "t-1", &[NS_MEDIA])],
        media: Some(media(now, 0.0, None, None)),
        after_load: after.iter().map(|s| media(s, 0.0, None, None)).collect(),
        fetch_on_load: fetch.then(Vec::new),
        fetch_tracks: true,
        ..DmrState::default()
    })
    .await
}

fn the_load(dmr: &FakeDmr) -> Value {
    let loads: Vec<Value> = (dmr.take().into_iter())
        .filter(|(ns, v)| ns == NS_MEDIA && v["type"] == "LOAD")
        .map(|(_, v)| v)
        .collect();
    assert_eq!(loads.len(), 1, "{loads:?}");
    loads[0].clone()
}

fn file(dir: &Path, name: &str, bytes: &[u8]) -> String {
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p.to_str().unwrap().to_owned()
}

/// `fetched` once it holds `n` entries (the fake records a fetch after it read it to the end).
async fn fetched(dmr: &FakeDmr, n: usize) -> Vec<Option<(u16, Vec<u8>)>> {
    for _ in 0..250 {
        if dmr.state().fetched.len() >= n {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    dmr.state().fetched.clone()
}

/// A listener on 127.0.0.1 answering every request with `status`, `content_type` and `body`
/// (`None`: it accepts and never answers). Returns `http://127.0.0.1:<port>`.
async fn remote(status: u16, content_type: &str, body: Option<Vec<u8>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let content_type = content_type.to_owned();
    tokio::spawn(async move {
        let mut held = Vec::new();
        loop {
            let (mut tcp, _) = listener.accept().await.unwrap();
            let Some(body) = body.clone() else {
                held.push(tcp);
                continue;
            };
            let head = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let mut buf = [0u8; 4096];
            let _ = tcp.read(&mut buf).await;
            let _ = tcp.write_all(head.as_bytes()).await;
            let _ = tcp.write_all(&body).await;
            let _ = tcp.shutdown().await;
        }
    });
    base
}

fn track(load: &Value) -> &Value {
    let tracks = load["media"]["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 1, "{load}");
    &tracks[0]
}

// AC1: a local subtitle file on the video's server, one TEXT track in the LOAD, shown
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac1_local_subtitle_file() {
    let dir = tempfile::tempdir().unwrap();
    let film = file(dir.path(), "film.mp4", b"film");
    let sub = file(dir.path(), "sub.vtt", VTT.as_bytes());
    let dmr = dmr("BUFFERING", &["PLAYING", "IDLE"], true).await;
    let r = batt(dmr.port(), &["cast", &film, "-s", &sub]).await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert!(
        r.stdout.ends_with("Serving local file(s).\n"),
        "{}",
        r.stdout
    );
    let load = the_load(&dmr);
    let t = track(&load);
    assert_eq!(t["trackId"], 1);
    assert_eq!(t["type"], "TEXT");
    assert_eq!(t["subtype"], "SUBTITLES");
    assert_eq!(t["trackContentType"], "text/vtt");
    assert_eq!(load["activeTrackIds"], json!([1]));
    let url = t["trackContentId"].as_str().unwrap();
    let video = load["media"]["contentId"].as_str().unwrap();
    // the same server (address), a path of its own
    assert_eq!(http::split(url).0, http::split(video).0);
    assert_ne!(http::split(url).1, http::split(video).1);
    assert_eq!(
        fetched(&dmr, 2).await,
        vec![
            Some((200, b"film".to_vec())),
            Some((200, VTT.as_bytes().to_vec()))
        ]
    );
}

// AC1: a remote video stays until its local subtitles were fetched once, then exits 0
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac1_remote_video_waits_for_the_fetch() {
    let dir = tempfile::tempdir().unwrap();
    let sub = file(dir.path(), "sub.vtt", VTT.as_bytes());
    let dmr = dmr("PLAYING", &[], false).await;
    let r = batt(
        dmr.port(),
        &["cast", "http://media.invalid/a.mp4", "-s", &sub],
    )
    .await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert!(
        r.stdout.ends_with("Serving local file(s).\n"),
        "{}",
        r.stdout
    );
    let url = track(&the_load(&dmr))["trackContentId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    // served when the device asked: the process was still there
    assert_eq!(
        fetched(&dmr, 1).await,
        vec![Some((200, VTT.as_bytes().to_vec()))]
    );
    // served once only: the process is gone, and the server with it
    assert!(http::request("GET", &url, "").await.is_none());
}

// AC1: an IDLE without `idleReason` (not started yet) keeps the wait; the track is served as
// text/vtt; an IDLE with a reason ends the wait unfetched
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac1_remote_video_bare_idle_still_waits() {
    let dir = tempfile::tempdir().unwrap();
    let sub = file(dir.path(), "sub.vtt", VTT.as_bytes());
    let args = ["cast", "http://media.invalid/a.mp4", "-s", &sub].map(str::to_owned);
    let dmr = dmr("IDLE", &[], false).await;
    dmr.state().fetch_tracks = false;
    let port = dmr.port();
    let run = tokio::spawn(async move {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        batt(port, &args).await
    });
    let mut load = None;
    for _ in 0..250 {
        load = dmr.take().into_iter().find(|(_, v)| v["type"] == "LOAD");
        if load.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let load = load.expect("no LOAD").1;
    let url = track(&load)["trackContentId"].as_str().unwrap();
    let got = http::request("GET", url, "").await.expect("server gone");
    assert_eq!(
        (got.status, got.header("content-type"), got.body.as_slice()),
        (200, Some("text/vtt;charset=utf-8"), VTT.as_bytes())
    );
    let r = run.await.unwrap();
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));

    let dmr = self::dmr("IDLE", &[], false).await;
    dmr.state().fetch_tracks = false;
    let mut ended = media("IDLE", 0.0, None, None);
    ended["idleReason"] = "ERROR".into();
    dmr.state().after_load = vec![ended];
    let r = batt(
        dmr.port(),
        &["cast", "http://media.invalid/a.mp4", "-s", &sub],
    )
    .await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
}

// AC1: a device that never fetches the subtitles: the media ending ends the wait
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac1_remote_video_unfetched_ends_with_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let sub = file(dir.path(), "sub.vtt", VTT.as_bytes());
    let dmr = dmr("BUFFERING", &["PLAYING"], false).await;
    dmr.state().fetch_tracks = false;
    let hold = Duration::from_millis(500);
    dmr.state().close_after_load = Some(hold);
    let start = std::time::Instant::now();
    let r = batt(
        dmr.port(),
        &["cast", "http://media.invalid/a.mp4", "-s", &sub],
    )
    .await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert!(start.elapsed() >= hold, "{:?}", start.elapsed());
}

// AC2 (unit): SRT to WebVTT, timing lines only; ISO-8859-15 after UTF-8
#[test]
fn ac2_srt_to_vtt_and_decoding() {
    assert_eq!(subs::srt_to_vtt(SRT), VTT_OF_SRT);
    let crlf = "1\r\n00:00:01,000 --> 00:00:02,500\r\nA, b\r\n";
    assert_eq!(
        subs::srt_to_vtt(crlf),
        "WEBVTT\n\n1\r\n00:00:01.000 --> 00:00:02.500\r\nA, b\r\n"
    );
    assert_eq!(subs::decode(vec![0xE9]), "é");
    assert_eq!(subs::decode(vec![0xA4, b'1']), "€1");
    assert_eq!(subs::decode("é€".as_bytes().to_vec()), "é€");

    let dir = tempfile::tempdir().unwrap();
    let srt = file(
        dir.path(),
        "a.SRT",
        b"1\n00:00:01,000 --> 00:00:02,000\ncaf\xe9\n",
    );
    assert_eq!(
        subs::load_local(Path::new(&srt)).unwrap(),
        "WEBVTT\n\n1\n00:00:01.000 --> 00:00:02.000\ncafé\n".as_bytes()
    );
    // .vtt and .ttml as they are
    for name in ["a.vtt", "a.ttml"] {
        let f = file(dir.path(), name, SRT.as_bytes());
        assert_eq!(
            subs::load_local(Path::new(&f)).unwrap(),
            SRT.as_bytes(),
            "{name}"
        );
    }
}

// AC2: a remote SubRip file is converted and served; a remote WebVTT is not
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac2_remote_subrip_is_converted() {
    let base = remote(200, "Application/X-SubRip; charset=utf-8", Some(SRT.into())).await;
    let dmr = dmr("PLAYING", &[], false).await;
    let sub = format!("{base}/s.srt");
    let r = batt(
        dmr.port(),
        &["cast", "http://media.invalid/a.mp4", "-s", &sub],
    )
    .await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert!(
        r.stdout.ends_with("Serving local file(s).\n"),
        "{}",
        r.stdout
    );
    let url = track(&the_load(&dmr))["trackContentId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(url, sub);
    assert_eq!(fetched(&dmr, 1).await, vec![Some((200, VTT_OF_SRT.into()))]);
}

// AC3 and AC5: a remote non-SubRip URL (no extension check) goes into the track as it is,
// nothing is served and nothing is waited for
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac3_remote_vtt_is_passed_through() {
    let base = remote(200, "text/vtt", Some(VTT.into())).await;
    let dmr = dmr("PLAYING", &[], false).await;
    let sub = format!("{base}/subs.txt?token=1#t");
    let r = batt(
        dmr.port(),
        &["cast", "http://media.invalid/a.mp4", "-s", &sub],
    )
    .await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert!(!r.stdout.contains("Serving"), "{}", r.stdout);
    let load = the_load(&dmr);
    assert_eq!(track(&load)["trackContentId"], sub.as_str());
    assert_eq!(track(&load)["name"], "subs");
    assert_eq!(load["activeTrackIds"], json!([1]));
    assert!(
        fetched(&dmr, 1)
            .await
            .iter()
            .all(|f| f.as_ref().map(|f| f.0) == Some(200))
    );
}

// AC3: a status of 400 or more fails before the device is asked anything
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac3_remote_not_found() {
    for status in [404, 400, 500] {
        let base = remote(status, "text/html", Some(b"no".to_vec())).await;
        let dmr = dmr("PLAYING", &[], false).await;
        let sub = format!("{base}/s.vtt");
        let r = batt(
            dmr.port(),
            &["cast", "http://media.invalid/a.mp4", "-s", &sub],
        )
        .await;
        assert_eq!(
            (r.code, r.stderr.as_str()),
            (1, "Error: Remote subtitles file not found.\n"),
            "{status}"
        );
        assert!(dmr.take().is_empty());
    }
}

// AC3: a body over 5 MiB and a server that never answers are errors, never a hang
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac3_remote_fetch_is_bounded() {
    let big = vec![b'a'; subs::MAX_REMOTE as usize + 1];
    let base = remote(200, "application/x-subrip", Some(big)).await;
    let load =
        |url: String, t| tokio::task::spawn_blocking(move || subs::load(&Source::Remote(url), t));
    let r = load(format!("{base}/big.srt"), Duration::from_secs(30))
        .await
        .unwrap();
    assert!(matches!(r, Err(SubsError::Fetch(_))), "{r:?}");
    // exactly the limit is fine
    let ok = vec![b'a'; subs::MAX_REMOTE as usize];
    let base = remote(200, "application/x-subrip", Some(ok)).await;
    let r = load(format!("{base}/ok.srt"), Duration::from_secs(30))
        .await
        .unwrap();
    assert!(matches!(r, Ok(SubsInfo::Local(_))), "{r:?}");

    let base = remote(200, "text/vtt", None).await;
    let start = std::time::Instant::now();
    let r = load(format!("{base}/hang.vtt"), Duration::from_millis(300))
        .await
        .unwrap();
    assert!(matches!(r, Err(SubsError::Fetch(_))), "{r:?}");
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );

    // https: the TLS config (ring provider, webpki roots) is built and the handshake fails
    let tls = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("https://{}/s.vtt", tls.local_addr().unwrap());
    std::thread::spawn(move || drop(tls.accept()));
    let r = load(url, Duration::from_secs(10)).await.unwrap();
    assert!(matches!(r, Err(SubsError::Fetch(_))), "{r:?}");

    // through the CLI: exit 1 with the fetch error, the device never asked
    let dmr = dmr("PLAYING", &[], false).await;
    let r = batt(
        dmr.port(),
        &[
            "cast",
            "http://media.invalid/a.mp4",
            "-s",
            &format!("{base}/hang.vtt"),
        ],
    )
    .await;
    assert_eq!(r.code, 1);
    assert!(
        r.stderr
            .starts_with("Error: Remote subtitles file could not be fetched: "),
        "{}",
        r.stderr
    );
    assert!(dmr.take().is_empty());
}

// AC4 (unit): the search next to a local video
#[test]
fn ac4_find() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let video = d.join("film.mp4");
    std::fs::write(&video, b"v").unwrap();
    assert_eq!(subs::find(&video), None);
    file(d, "film.ass", b"x");
    file(d, "other.srt", b"x");
    file(d, "film.zz.vtt", b"x");
    std::fs::create_dir(d.join("film.vtt")).unwrap();
    // a directory is skipped, .ass ignored
    assert_eq!(subs::find(&video), Some(d.join("film.zz.vtt")));
    // the first in sorted order, the stem's case ignored
    file(d, "Film.EN.srt", b"x");
    assert_eq!(subs::find(&video), Some(d.join("Film.EN.srt")));
}

// AC4: found next to a local video and converted; --no-subs; -s wins; a remote video is not searched
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac4_auto_find_and_options() {
    let dir = tempfile::tempdir().unwrap();
    let film = file(dir.path(), "film.mp4", b"film");
    file(dir.path(), "Film.EN.srt", SRT.as_bytes());
    let other = file(dir.path(), "other.vtt", VTT.as_bytes());

    let dmr = dmr("BUFFERING", &["PLAYING", "IDLE"], true).await;
    let r = batt(dmr.port(), &["cast", &film]).await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert_eq!(track(&the_load(&dmr))["name"], "Film.EN");
    assert_eq!(fetched(&dmr, 2).await[1], Some((200, VTT_OF_SRT.into())));

    dmr.state().fetched.clear();
    // -s wins over --no-subs too (catt: `if not subtitles and not no_subs`)
    let r = batt(dmr.port(), &["cast", &film, "-s", &other, "--no-subs"]).await;
    assert_eq!(r.code, 0);
    track(&the_load(&dmr));
    assert_eq!(fetched(&dmr, 2).await[1], Some((200, VTT.into())));

    let r = batt(dmr.port(), &["cast", &film, "--no-subs"]).await;
    assert_eq!(r.code, 0);
    let load = the_load(&dmr);
    assert!(load["media"].get("tracks").is_none(), "{load}");
    assert!(load.get("activeTrackIds").is_none(), "{load}");

    // a relative video path: its directory is the working directory
    let r = batt_in(dir.path(), dmr.port(), &["cast", "film.mp4"]).await;
    assert_eq!(r.code, 0);
    assert_eq!(track(&the_load(&dmr))["name"], "Film.EN");

    // a remote video named like the file next to the working directory
    let plain = self::dmr("PLAYING", &[], false).await;
    let r = batt_in(
        dir.path(),
        plain.port(),
        &["cast", "http://media.invalid/film.mp4"],
    )
    .await;
    assert_eq!(r.code, 0);
    assert!(the_load(&plain)["media"].get("tracks").is_none());
}

// AC5: the -s errors, before any device is asked
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac5_subtitle_errors() {
    let dir = tempfile::tempdir().unwrap();
    let film = file(dir.path(), "film.mp4", b"film");
    let txt = file(dir.path(), "s.txt", b"x");
    let missing = dir.path().join("none.srt");
    let missing = missing.to_str().unwrap();
    let dmr = dmr("PLAYING", &[], false).await;
    for (sub, want) in [
        (
            txt.as_str(),
            "Error: Invalid subtitle format. Only srt, vtt, and ttml are supported.\n\
             (Timing, bold/italics, and positioning are honored; other styling is dropped.).\n"
                .to_owned(),
        ),
        (
            missing,
            format!("Error: Subtitles file [{missing}] does not exist.\n"),
        ),
    ] {
        let r = batt(dmr.port(), &["cast", &film, "-s", sub]).await;
        assert_eq!((r.code, r.stdout.as_str(), r.stderr), (1, "", want));
    }
    assert!(dmr.take().is_empty());
    let upper = file(dir.path(), "S.VTT", VTT.as_bytes());
    let got = subs::source(std::ffi::OsStr::new(&upper)).unwrap();
    assert_eq!(got, Source::Local(upper.into()));
    // the encoding error, through its read-failure seam (a directory cannot be read as a file)
    let e = subs::load_local(dir.path()).unwrap_err();
    assert_eq!(
        e.to_string(),
        format!(
            "Could not find the proper encoding of {}. Please convert it to utf-8",
            dir.path().display()
        )
    );
}

/// The DMR with `m` as its media status (tracks added) and the media app running.
async fn dmr_with(m: Option<Value>) -> FakeDmr {
    FakeDmr::start(DmrState {
        apps: vec![app(DMR_APP, "s-1", "t-1", &[NS_MEDIA])],
        media: m,
        ..DmrState::default()
    })
    .await
}

fn with_tracks(state: &str) -> Value {
    let mut m = media(state, 0.0, None, None);
    m["media"]["tracks"] = json!([
        { "trackId": 2, "type": "TEXT", "name": "English", "language": "en" },
        { "trackId": 5, "type": "AUDIO", "name": "Main" },
        { "trackId": 7, "type": "TEXT" },
        { "type": "TEXT", "name": "no id" },
        { "trackId": 9, "name": "no type" },
    ]);
    m
}

/// The `activeTrackIds` of each `EDIT_TRACKS_INFO` sent since the last call (session 42 each).
fn edits(dmr: &FakeDmr) -> Vec<Value> {
    (dmr.take().into_iter())
        .filter(|(ns, v)| ns == NS_MEDIA && v["type"] == "EDIT_TRACKS_INFO")
        .map(|(_, v)| {
            assert_eq!(v["mediaSessionId"], 42);
            v["activeTrackIds"].clone()
        })
        .collect()
}

// AC6: no argument and no flag (or TRACK_ID 0): the hint, nothing asked
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac6_hint() {
    let dmr = dmr_with(Some(with_tracks("PLAYING"))).await;
    for args in [&["subs"][..], &["subs", "0"]] {
        let r = batt(dmr.port(), args).await;
        assert_eq!(
            (r.code, r.stdout.as_str(), r.stderr.as_str()),
            (0, "Try 'batt subs --help' for help.\n", "")
        );
    }
    assert!(dmr.take().is_empty());
}

// AC6: -l lists the TEXT tracks, idle or not; -n and TRACK_ID send EDIT_TRACKS_INFO, in order
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac6_list_off_select() {
    for state in ["PLAYING", "IDLE"] {
        let dmr = dmr_with(Some(with_tracks(state))).await;
        let r = batt(dmr.port(), &["subs", "-l"]).await;
        assert_eq!(
            (r.code, r.stdout.as_str(), r.stderr.as_str()),
            (0, "2\tEnglish\n7\t\n", "")
        );
        assert!(edits(&dmr).is_empty());
    }
    let dmr = dmr_with(Some(with_tracks("PLAYING"))).await;
    let r = batt(dmr.port(), &["subs", "-n"]).await;
    assert_eq!((r.code, r.stdout.as_str(), r.stderr.as_str()), (0, "", ""));
    assert_eq!(edits(&dmr), [json!([])]);
    let r = batt(dmr.port(), &["subs", "3"]).await;
    assert_eq!(r.code, 0);
    assert_eq!(edits(&dmr), [json!([3])]);
    let r = batt(dmr.port(), &["subs", "-n", "-l", "2"]).await;
    assert_eq!((r.code, r.stdout.as_str()), (0, "2\tEnglish\n7\t\n"));
    assert_eq!(edits(&dmr), [json!([]), json!([2])]);
    // no session at all: an empty list
    let dmr = dmr_with(None).await;
    let r = batt(dmr.port(), &["subs", "--list"]).await;
    assert_eq!((r.code, r.stdout.as_str()), (0, ""));
}

// AC6: -n and TRACK_ID need something playing; -l does not
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac6_inactive_and_idle() {
    let inactive = [
        DmrState::default(),
        DmrState {
            apps: vec![app(BACKDROP_APP, "s-b", "t-b", &[])],
            ..DmrState::default()
        },
    ];
    let idle = [
        DmrState {
            apps: vec![app(DMR_APP, "s-1", "t-1", &[NS_MEDIA])],
            media: Some(with_tracks("IDLE")),
            ..DmrState::default()
        },
        DmrState {
            apps: vec![app(DMR_APP, "s-1", "t-1", &[NS_MEDIA])],
            ..DmrState::default()
        },
        // an app without the media namespace
        DmrState {
            apps: vec![app(DMR_APP, "s-1", "t-1", &[])],
            media: Some(with_tracks("PLAYING")),
            ..DmrState::default()
        },
    ];
    let cases = (inactive.into_iter().map(|s| (s, "Chromecast is inactive"))).chain(
        idle.into_iter()
            .map(|s| (s, "Nothing is currently playing")),
    );
    for (state, message) in cases {
        let dmr = FakeDmr::start(state).await;
        for args in [&["subs", "-n"][..], &["subs", "4"]] {
            let r = batt(dmr.port(), args).await;
            let want = format!("Error: {message}.\n");
            assert_eq!(
                (r.code, r.stdout.as_str(), r.stderr),
                (1, "", want),
                "{args:?}"
            );
            assert!(edits(&dmr).is_empty());
        }
        let r = batt(dmr.port(), &["subs", "-l"]).await;
        assert_eq!((r.code, r.stderr.as_str()), (0, ""), "{message}");
    }
}
