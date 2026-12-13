// SPDX-License-Identifier: MIT OR Apache-2.0

//! cast of files and direct URLs (17.7): the binary run as `batt -d 127.0.0.1 cast ...` against a
//! `FakeDmr` on loopback (`BATT_CAST_PORT`), and the local file server (`batt::serve`) through
//! raw HTTP requests. Never the LAN.

mod support;

use batt::castv2::{NS_MEDIA, NS_RECEIVER};
use batt::serve::{self, Body, Route, Server};
use serde_json::Value;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, UNIX_EPOCH};
use support::dmr::{AppEnd, DmrState, FakeDmr, app, media};
use support::http::{self, Reply};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const DMR_APP: &str = "CC1AD845";
const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
/// The test wait seam: long enough for a loaded fleet-run host to fetch and push in time.
const WAIT_MS: u64 = 2000;

/// The DMR running; a `LOAD` is answered with `now` (media session 42), then `after` is pushed.
async fn dmr(now: &str, after: &[&str], fetch: bool) -> FakeDmr {
    FakeDmr::start(DmrState {
        apps: vec![app(DMR_APP, "s-1", "t-1", &[NS_MEDIA])],
        media: Some(media(now, 0.0, None, None)),
        after_load: after.iter().map(|s| media(s, 0.0, None, None)).collect(),
        fetch_on_load: fetch.then(Vec::new),
        ..DmrState::default()
    })
    .await
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

/// `batt -d 127.0.0.1 cast <args>` against the device on `port`, with `stdin` piped in and the
/// test wait seam (`BATT_TEST_WAIT_MS`) at `WAIT_MS`.
async fn cast(port: u16, args: &[&str], stdin: Option<&str>) -> Run {
    let home = tempfile::tempdir().unwrap();
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_batt"))
        .args(["-d", "127.0.0.1", "cast"])
        .args(args)
        .env("XDG_CONFIG_HOME", home.path())
        .env("HOME", home.path())
        .env("APPDATA", home.path())
        .env("BATT_CAST_PORT", port.to_string())
        .env("BATT_TEST_WAIT_MS", WAIT_MS.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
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
    }
}

/// The messages of `kind` sent on `ns` since the last `take`.
fn sent(all: &[(String, Value)], ns: &str, kind: &str) -> Vec<Value> {
    all.iter()
        .filter(|(n, v)| n == ns && v["type"] == kind)
        .map(|(_, v)| v.clone())
        .collect()
}

fn the_load(dmr: &FakeDmr) -> Value {
    let loads = sent(&dmr.take(), NS_MEDIA, "LOAD");
    assert_eq!(loads.len(), 1, "{loads:?}");
    loads[0].clone()
}

fn file(dir: &Path, name: &str, bytes: &[u8]) -> String {
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p.to_str().unwrap().to_owned()
}

/// Bytes that differ at every offset of a short range.
fn content(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

// AC1
#[tokio::test]
async fn ac1_direct_url() {
    let dmr = dmr("PLAYING", &[], false).await;
    let url = "http://media.invalid/dir/clip.mkv";
    let r = cast(dmr.port(), &[url], None).await;
    assert_eq!(
        (r.code, r.stdout.as_str(), r.stderr.as_str()),
        (
            0,
            "Casting remote file http://media.invalid/dir/clip.mkv...\n\
             Playing \"clip\" on \"127.0.0.1\"...\n",
            ""
        )
    );
    let load = the_load(&dmr);
    assert_eq!(load["sessionId"], "s-1");
    assert_eq!(load["autoplay"], true);
    assert!(load.get("currentTime").is_none(), "{load}");
    let m = &load["media"];
    assert_eq!(m["contentId"], url);
    assert_eq!(m["contentType"], "video/x-matroska");
    assert_eq!(m["streamType"], "BUFFERED");
    assert_eq!(m["metadata"]["title"], "clip");
}

// AC1: no media extension is the site branch, before any device is asked
#[tokio::test]
async fn ac1_site_url_is_not_built_yet() {
    let dmr = dmr("PLAYING", &[], false).await;
    let r = cast(dmr.port(), &["https://host/watch?v=1"], None).await;
    assert_eq!(
        (r.code, r.stdout.as_str(), r.stderr.as_str()),
        (
            1,
            "",
            "Error: Site URLs need yt-dlp support, which is not built yet.\n"
        )
    );
    assert!(dmr.take().is_empty());
}

// AC1 (unit): guess_mime, one row per class, catt's video/mp4 default
#[test]
fn ac1_guess_mime() {
    for (name, mime) in [
        ("a.mp4", "video/mp4"),
        ("a.WEBM", "video/webm"),
        ("a.mkv", "video/x-matroska"),
        ("a.mp3", "audio/mp3"),
        ("a.flac", "audio/flac"),
        ("a.opus", "audio/ogg"),
        ("a.m4a", "audio/mp4"),
        ("a.jpeg", "image/jpeg"),
        ("a.png", "image/png"),
        ("a.webp", "image/webp"),
        ("a.srt", "application/x-subrip"),
        ("a.vtt", "text/vtt"),
        ("a.ttml", "application/ttml+xml"),
        ("a.m4v", "video/mp4"),
        ("noext", "video/mp4"),
        (".mp3", "video/mp4"),
    ] {
        assert_eq!(serve::guess_mime(name), mime, "{name}");
    }
    assert_eq!(serve::known_mime("a.m4v"), None);
}

// AC2, and AC1's `.m4v` local file
#[tokio::test]
async fn ac2_local_file_is_served_until_idle() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = content(100_000);
    let film = file(dir.path(), "film.m4v", &bytes);
    let dmr = dmr("BUFFERING", &["PLAYING", "IDLE"], true).await;
    let r = cast(dmr.port(), &[&film], None).await;
    assert_eq!(r.stderr, "");
    assert_eq!(
        r.stdout,
        format!(
            "Casting local file {film}...\nPlaying \"film\" on \"127.0.0.1\"...\nServing local file(s).\n"
        )
    );
    assert_eq!(r.code, 0);
    let load = the_load(&dmr);
    let url = load["media"]["contentId"].as_str().unwrap();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    let (_, path) = http::split(url);
    assert_eq!(path.len(), 17, "{path}");
    assert!(path[1..].bytes().all(|b| b.is_ascii_hexdigit()), "{path}");
    assert_eq!(load["media"]["contentType"], "video/mp4");
    assert_eq!(load["media"]["metadata"]["title"], "film");
    assert_eq!(dmr.state().fetched, vec![Some((200, bytes))]);
}

// AC2
#[tokio::test]
async fn ac2_local_file_that_never_plays_fails() {
    let dir = tempfile::tempdir().unwrap();
    let film = file(dir.path(), "film.mp4", b"x");
    let dmr = dmr("BUFFERING", &[], false).await;
    let r = cast(dmr.port(), &[&film], None).await;
    assert_eq!(
        (r.code, r.stderr.as_str()),
        (1, "Error: Playback of local file has failed.\n")
    );
    assert!(
        r.stdout.ends_with("Serving local file(s).\n"),
        "{}",
        r.stdout
    );
}

// AC2: every cast mints a new path; the first one is not served by the second server
#[tokio::test]
async fn ac2_each_cast_has_its_own_path() {
    let dir = tempfile::tempdir().unwrap();
    let one = file(dir.path(), "one.mp4", b"first");
    let two = file(dir.path(), "two.mp4", b"second");
    let dmr = dmr("BUFFERING", &["PLAYING", "IDLE"], true).await;
    assert_eq!(cast(dmr.port(), &[&one], None).await.code, 0);
    let first = the_load(&dmr)["media"]["contentId"]
        .as_str()
        .unwrap()
        .to_owned();
    let first_path = http::split(&first).1.to_owned();
    dmr.state().fetched.clear();
    dmr.state().fetch_on_load = Some(vec![first_path.clone()]);
    assert_eq!(cast(dmr.port(), &[&two], None).await.code, 0);
    let second = the_load(&dmr)["media"]["contentId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(http::split(&second).1, first_path);
    let fetched = dmr.state().fetched.clone();
    assert_eq!(fetched[0], Some((200, b"second".to_vec())));
    assert_eq!(fetched[1].as_ref().map(|f| f.0), Some(404));
}

// AC4
#[tokio::test]
async fn ac4_options() {
    let dmr = dmr("PLAYING", &[], false).await;
    let url = "http://h/a.mp4";

    for t in ["90", "1:30"] {
        assert_eq!(cast(dmr.port(), &[url, "-t", t], None).await.code, 0);
        assert_eq!(the_load(&dmr)["currentTime"], 90, "{t}");
    }

    let r = cast(dmr.port(), &[url, "-l", "My Title"], None).await;
    assert!(r.stdout.contains("Playing \"My Title\" on"), "{}", r.stdout);
    assert_eq!(the_load(&dmr)["media"]["metadata"]["title"], "My Title");

    assert_eq!(cast(dmr.port(), &[url, "-v", "40"], None).await.code, 0);
    let all = dmr.take();
    let kinds: Vec<&str> = all
        .iter()
        .filter_map(|(_, v)| v["type"].as_str())
        .filter(|k| ["SET_VOLUME", "LOAD"].contains(k))
        .collect();
    assert_eq!(kinds, ["SET_VOLUME", "LOAD"]);
    let volume = &sent(&all, NS_RECEIVER, "SET_VOLUME")[0];
    assert_eq!(volume["volume"]["level"], 0.4);

    for (flag, want) in [("live", "LIVE"), ("NONE", "NONE"), ("Buffered", "BUFFERED")] {
        assert_eq!(
            cast(dmr.port(), &[url, "--stream-type", flag], None)
                .await
                .code,
            0
        );
        assert_eq!(the_load(&dmr)["media"]["streamType"], want, "{flag}");
    }

    // -f and -y change nothing for a direct URL
    assert_eq!(cast(dmr.port(), &[url], None).await.code, 0);
    let plain = dmr.take();
    let r = cast(dmr.port(), &[url, "-f", "-y", "a=b"], None).await;
    assert_eq!(r.code, 0);
    assert_eq!(dmr.take(), plain);
}

// AC4: -b on a remote URL waits for PLAYING, then IDLE
#[tokio::test]
async fn ac4_block_on_a_remote_url() {
    let dmr = dmr("BUFFERING", &["PLAYING", "IDLE"], false).await;
    let r = cast(dmr.port(), &["http://h/a.mp3", "-b"], None).await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert!(!r.stdout.contains("Serving"), "{}", r.stdout);

    let dmr = dmr_never_plays().await;
    let r = cast(dmr.port(), &["http://h/a.mp3", "-b"], None).await;
    assert_eq!(
        (r.code, r.stderr.as_str()),
        (1, "Error: Playback of remote file has failed.\n")
    );
    // AC1: without -b it returns once the LOAD is answered, never waiting for PLAYING
    let r = cast(dmr.port(), &["http://h/a.mp3"], None).await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
}

// AC2: after PLAYING the file is served until the session ends, here by the app going away
// (its transport's CLOSE, which catt sees as UNKNOWN), past any wait
#[tokio::test]
async fn ac2_local_file_is_served_until_the_app_goes() {
    let dir = tempfile::tempdir().unwrap();
    let film = file(dir.path(), "film.mp4", b"film");
    let dmr = dmr("BUFFERING", &["PLAYING"], true).await;
    let hold = Duration::from_millis(WAIT_MS * 3 / 2);
    dmr.state().close_after_load = Some(hold);
    let start = std::time::Instant::now();
    let r = cast(dmr.port(), &[&film], None).await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert!(start.elapsed() >= hold, "{:?}", start.elapsed());
    assert_eq!(dmr.state().fetched, vec![Some((200, b"film".to_vec()))]);
}

// AC2: the app going away by a RECEIVER_STATUS without it ends serving too (one that still lists
// it, sent first, does not), and so does the whole connection going (the TV switched off): exit 0
#[tokio::test]
async fn ac2_local_file_is_served_until_the_status_or_the_tv_goes() {
    let dir = tempfile::tempdir().unwrap();
    let film = file(dir.path(), "film.mp4", b"film");
    for end in [AppEnd::Status, AppEnd::Platform] {
        let dmr = dmr("BUFFERING", &["PLAYING"], true).await;
        let hold = Duration::from_millis(WAIT_MS * 3 / 2);
        dmr.state().close_after_load = Some(hold);
        dmr.state().app_end = end;
        let start = std::time::Instant::now();
        let r = cast(dmr.port(), &[&film], None).await;
        assert_eq!((r.code, r.stderr.as_str()), (0, ""), "{end:?}");
        assert!(start.elapsed() >= hold, "{end:?} {:?}", start.elapsed());
    }
}

// AC2/AC4: only this LOAD's media session counts; another session's PLAYING and IDLE do not
#[tokio::test]
async fn ac4_other_media_sessions_are_ignored() {
    let other = |state: &str| {
        let mut m = media(state, 0.0, None, None);
        m["mediaSessionId"] = 7.into();
        m
    };
    let dmr = dmr("BUFFERING", &[], false).await;
    dmr.state().after_load = vec![other("PLAYING"), other("IDLE")];
    let r = cast(dmr.port(), &["http://h/a.mp3", "-b"], None).await;
    assert_eq!(
        (r.code, r.stderr.as_str()),
        (1, "Error: Playback of remote file has failed.\n")
    );
}

// AC5/AC6: a device that never fetches the image does not hold batt past the wait
#[tokio::test]
async fn ac5_image_never_fetched_fails() {
    let dir = tempfile::tempdir().unwrap();
    let photo = file(dir.path(), "photo.png", b"png");
    let dmr = dmr_never_plays().await;
    let r = cast(dmr.port(), &[&photo], None).await;
    assert_eq!(
        (r.code, r.stderr.as_str()),
        (1, "Error: Playback of local file has failed.\n")
    );
}

async fn dmr_never_plays() -> FakeDmr {
    dmr("BUFFERING", &[], false).await
}

// AC5
#[tokio::test]
async fn ac5_image_is_shown_and_served_once() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = content(5000);
    let photo = file(dir.path(), "photo.jpg", &bytes);
    let dmr = dmr("BUFFERING", &[], false).await;
    // a second fetch after the first: the listener is gone
    dmr.state().fetch_on_load = Some(vec!["/again".into()]);
    let r = cast(dmr.port(), &[&photo], None).await;
    assert_eq!(
        (r.code, r.stdout, r.stderr.as_str()),
        (
            0,
            format!(
                "Casting local file {photo}...\nShowing \"photo\" on \"127.0.0.1\"...\nServing local file(s).\n"
            ),
            ""
        )
    );
    assert_eq!(the_load(&dmr)["media"]["contentType"], "image/jpeg");
    assert_eq!(dmr.state().fetched, vec![Some((200, bytes)), None]);
}

// AC6
#[tokio::test]
async fn ac6_argument_errors() {
    let dmr = dmr("PLAYING", &[], false).await;
    let dir = tempfile::tempdir().unwrap();
    for arg in ["/no/such/file.mp4", dir.path().to_str().unwrap()] {
        let r = cast(dmr.port(), &[arg], None).await;
        assert_eq!(
            (r.code, r.stdout.as_str(), r.stderr.as_str()),
            (1, "", "Error: The chosen file does not exist.\n"),
            "{arg}"
        );
    }
    // `-` reads stdin, trimmed (a terminal on stdin is the unit test in src/cmd/cast.rs)
    let r = cast(dmr.port(), &["-"], Some("  http://h/s.webm \n")).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        r.stdout
            .starts_with("Casting remote file http://h/s.webm...\n")
    );
    assert_eq!(the_load(&dmr)["media"]["contentId"], "http://h/s.webm");
}

// AC6
#[tokio::test]
async fn ac6_device_errors() {
    let dmr = dmr("PLAYING", &[], false).await;
    dmr.state().load_fails = Some(104);
    let r = cast(dmr.port(), &["http://h/a.mp4"], None).await;
    assert_eq!(
        (r.code, r.stderr.as_str()),
        (
            1,
            "Error: Chromecast failed to load media (error code 104). The media format or codec may not be supported by this device.\n"
        )
    );

    dmr.state().load_fails = None;
    dmr.state().media_silent = true;
    let r = cast(dmr.port(), &["http://h/a.mp4"], None).await;
    assert_eq!(
        (r.code, r.stderr.as_str()),
        (
            1,
            "Error: Waiting for the media session to become active timed out after 30 seconds.\n"
        )
    );
}

// AC6 (unit): the local address facing the device
#[test]
fn ac6_local_address() {
    use if_addrs::{IfAddr, Ifv4Addr};
    let lan = IfAddr::V4(Ifv4Addr {
        ip: Ipv4Addr::new(192, 168, 1, 10),
        netmask: Ipv4Addr::new(255, 255, 255, 0),
        prefixlen: 24,
        broadcast: None,
    });
    assert!(serve::same_network(&lan, "192.168.1.68".parse().unwrap()));
    assert!(!serve::same_network(&lan, "192.168.2.68".parse().unwrap()));
    assert!(!serve::same_network(&lan, IpAddr::V6(Ipv6Addr::LOCALHOST)));
    assert_eq!(serve::local_ip(LOOPBACK).unwrap(), LOOPBACK);
    assert_eq!(
        serve::ServeError::NoLocalAddress.to_string(),
        "Local IP-address could not be determined"
    );
}

/// A server for one file `film.mp4` (`bytes`) beside a second file it must never serve.
async fn server(bytes: &[u8], single: bool) -> (Server, String, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let film = file(dir.path(), "film.mp4", bytes);
    file(dir.path(), "secret.txt", b"secret");
    let path = serve::random_path();
    let route = Route {
        path: path.clone(),
        body: Body::File(film.into()),
        content_type: "video/mp4".into(),
    };
    let s = Server::start(LOOPBACK, vec![route], single).await.unwrap();
    let url = s.url(&path);
    (s, url, dir)
}

async fn get(url: &str, headers: &str) -> Reply {
    http::request("GET", url, headers).await.unwrap()
}

// AC3
#[tokio::test]
async fn ac3_full_file_and_headers() {
    let bytes = content(50_000);
    let (_s, url, _dir) = server(&bytes, false).await;
    let r = get(&url, "").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.body, bytes);
    assert_eq!(r.header("Content-Length"), Some("50000"));
    assert_eq!(r.header("Accept-Ranges"), Some("bytes"));
    assert_eq!(r.header("Content-Type"), Some("video/mp4"));
    assert_eq!(r.header("Access-Control-Allow-Origin"), Some("*"));
    assert!(r.header("Last-Modified").unwrap().ends_with(" GMT"));
    assert_eq!(r.header("Content-Range"), None);

    let head = http::request("HEAD", &url, "").await.unwrap();
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
    assert_eq!(head.header("Content-Length"), Some("50000"));
    assert_eq!(head.header("Content-Type"), Some("video/mp4"));
}

// AC3
#[tokio::test]
async fn ac3_ranges() {
    let bytes = content(50_000);
    let (_s, url, _dir) = server(&bytes, false).await;
    for (range, first, last) in [
        ("bytes=0-9", 0, 9),
        ("bytes=5-", 5, 49_999),
        ("bytes=5-9999999", 5, 49_999),
        ("bytes=49999-49999", 49_999, 49_999),
    ] {
        let r = get(&url, &format!("Range: {range}\r\n")).await;
        assert_eq!(r.status, 206, "{range}");
        let want = format!("bytes {first}-{last}/50000");
        assert_eq!(r.header("Content-Range"), Some(want.as_str()), "{range}");
        let len = (last - first + 1).to_string();
        assert_eq!(r.header("Content-Length"), Some(len.as_str()), "{range}");
        assert_eq!(r.body, bytes[first..=last], "{range}");
        assert_eq!(r.header("Accept-Ranges"), Some("bytes"));
        assert_eq!(r.header("Access-Control-Allow-Origin"), Some("*"));
        assert!(r.header("Last-Modified").is_some());
    }
    for bad in [
        "bytes=x",
        "bytes=-5",
        "bytes=9-5",
        "items=0-9",
        "bytes=0-9,20-29",
    ] {
        let r = get(&url, &format!("Range: {bad}\r\n")).await;
        assert_eq!(r.status, 400, "{bad}");
    }
    for past in ["bytes=999999-", "bytes=50000-"] {
        let r = get(&url, &format!("Range: {past}\r\n")).await;
        assert_eq!(r.status, 416, "{past}");
        assert!(r.body.is_empty());
    }
}

// AC3
#[tokio::test]
async fn ac3_only_its_one_path() {
    let (s, url, _dir) = server(b"film", false).await;
    let (addr, path) = http::split(&url);
    let base = format!("http://{addr}");
    for other in [
        "/".to_owned(),
        "/other".to_owned(),
        "/secret.txt".to_owned(),
        "/film.mp4".to_owned(),
        format!("{path}/../secret.txt"),
        format!("{path}/"),
        format!("{path}?x=1"),
        "/%2e%2e/secret.txt".to_owned(),
        "/../secret.txt".to_owned(),
    ] {
        let r = get(&format!("{base}{other}"), "").await;
        assert_eq!(r.status, 404, "{other}");
        assert!(r.body.is_empty(), "{other}");
    }
    for method in ["POST", "PUT", "DELETE", "OPTIONS"] {
        let r = http::request(method, &url, "").await.unwrap();
        assert_eq!(r.status, 405, "{method}");
    }
    assert_eq!(get(&url, "").await.body, b"film");
    assert_eq!(s.addr().ip(), LOOPBACK);
}

// AC3: a client that hangs up mid-body does not stop the server
#[tokio::test]
async fn ac3_client_gone_mid_body() {
    let bytes = content(4 * 1024 * 1024);
    let (_s, url, _dir) = server(&bytes, false).await;
    let (addr, path) = http::split(&url);
    let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\n\r\n");
    tcp.write_all(req.as_bytes()).await.unwrap();
    let mut some = [0u8; 1024];
    tcp.read_exact(&mut some).await.unwrap();
    drop(tcp);
    let r = get(&url, "").await;
    assert_eq!((r.status, r.body.len()), (200, bytes.len()));
    assert!(r.body == bytes);
}

// AC5: a single-request server closes its listener once it has its request
#[tokio::test]
async fn ac5_single_request_server() {
    let (mut s, url, _dir) = server(b"image", true).await;
    assert_eq!(get(&url, "").await.body, b"image");
    tokio::time::timeout(Duration::from_secs(10), s.finished())
        .await
        .unwrap();
    assert!(http::request("GET", &url, "").await.is_none());
}

// AC2: paths are new each time; dates are HTTP dates
#[test]
fn paths_and_dates() {
    let (a, b) = (serve::random_path(), serve::random_path());
    assert_ne!(a, b);
    for p in [&a, &b] {
        assert_eq!(p.len(), 17);
        assert!(p.starts_with('/') && p[1..].bytes().all(|c| c.is_ascii_hexdigit()));
    }
    assert_eq!(
        serve::http_date(UNIX_EPOCH),
        "Thu, 01 Jan 1970 00:00:00 GMT"
    );
    let t = UNIX_EPOCH + Duration::from_secs(784_111_777);
    assert_eq!(serve::http_date(t), "Sun, 06 Nov 1994 08:49:37 GMT");
    let leap = UNIX_EPOCH + Duration::from_secs(951_782_400); // 2000-02-29
    assert_eq!(serve::http_date(leap), "Tue, 29 Feb 2000 00:00:00 GMT");
}
