// SPDX-License-Identifier: MIT OR Apache-2.0

//! add, remove, clear (17.10): the binary run as `batt -d 127.0.0.1 <cmd>` against a `FakeDmr`
//! on loopback (`BATT_CAST_PORT`) with scripted queue replies, and the stub
//! `tests/fixtures/yt-dlp` first on `PATH` for site URLs. Never the LAN.

mod support;

use batt::castv2::NS_MEDIA;
use batt::controller::BACKDROP_APP;
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::net::TcpListener;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use support::dmr::{DmrState, FakeDmr, app, media};

const DMR_APP: &str = "CC1AD845";
const DIRECT: &str = "https://h/a/b.mp4";
const SITE: &str = "https://site.invalid/watch?v=1";

/// The stub and its JSON fixtures, written once (as `tests/ytdlp.rs`: through `include_str!`).
#[cfg(unix)]
fn fixtures() -> &'static Path {
    use std::os::unix::fs::PermissionsExt;
    static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in [
            ("yt-dlp", include_str!("fixtures/yt-dlp")),
            ("video.json", include_str!("fixtures/video.json")),
            ("playlist.json", include_str!("fixtures/playlist.json")),
        ] {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let stub = dir.path().join("yt-dlp");
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        dir
    })
    .path()
}

#[cfg(unix)]
fn fixture(name: &str) -> String {
    fixtures().join(name).to_str().unwrap().to_owned()
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
    /// The stub's argv, one element per line, each run after a `== run N` line.
    stub_log: String,
}

/// `batt -d 127.0.0.1 <args>` against `port`, with `env` added and stdin closed. On unix the
/// stub is first on `PATH`.
async fn batt(port: u16, args: &[&str], env: &[(&str, &str)]) -> Run {
    let cwd = tempfile::tempdir().unwrap();
    let log = cwd.path().join("stub.log");
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_batt"));
    cmd.args(["-d", "127.0.0.1"])
        .args(args)
        .current_dir(cwd.path())
        .env("XDG_CONFIG_HOME", cwd.path())
        .env("HOME", cwd.path())
        .env("APPDATA", cwd.path())
        .env("BATT_CAST_PORT", port.to_string())
        .env("STUB_LOG", &log)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        let path = std::env::var("PATH").unwrap_or_default();
        cmd.env("PATH", format!("{}:{path}", fixtures().display()));
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .expect("batt did not end")
        .unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    Run {
        code: out.status.code().unwrap(),
        stdout: text(out.stdout),
        stderr: text(out.stderr),
        stub_log: std::fs::read_to_string(&log).unwrap_or_default(),
    }
}

/// A device playing media session 42, its current item `current`, with these queue ids and items.
async fn dmr(current: Option<i64>, ids: Option<Vec<i64>>, items: Vec<Value>) -> FakeDmr {
    let mut status = media("PLAYING", 10.0, Some(600.0), Some("BUFFERED"));
    if let Some(c) = current {
        status["currentItemId"] = c.into();
    }
    FakeDmr::start(DmrState {
        apps: vec![app(DMR_APP, "s-1", "t-1", &[NS_MEDIA])],
        media: Some(status),
        queue_ids: ids,
        queue_items: items,
        ..DmrState::default()
    })
    .await
}

/// The media messages of `kind` sent since the last `take`.
fn sent(dmr: &FakeDmr, kind: &str) -> Vec<Value> {
    (dmr.take().into_iter())
        .filter(|(ns, v)| ns == NS_MEDIA && v["type"] == kind)
        .map(|(_, v)| v)
        .collect()
}

/// The one message of `kind` among `all`.
fn one(all: &[(String, Value)], kind: &str) -> Value {
    let found: Vec<&Value> = all
        .iter()
        .map(|(_, v)| v)
        .filter(|v| v["type"] == kind)
        .collect();
    assert_eq!(found.len(), 1, "{kind}: {all:?}");
    found[0].clone()
}

fn types(all: &[(String, Value)]) -> Vec<&str> {
    all.iter()
        .map(|(_, v)| v["type"].as_str().unwrap())
        .collect()
}

fn item(content_id: &str, title: &str, source: &str) -> Value {
    json!({
        "media": { "contentId": content_id, "contentType": "video/mp4", "streamType": "BUFFERED",
            "metadata": { "metadataType": 0, "title": title } },
        "autoplay": true,
        "customData": { "batt_source": source },
    })
}

fn queued(id: i64, source: Option<&str>) -> Value {
    let mut i = json!({ "itemId": id, "media": { "contentId": format!("http://c/{id}.mp4") } });
    if let Some(s) = source {
        i["customData"] = json!({ "batt_source": s });
    }
    i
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

fn assert_run(r: &Run, code: i32, stdout: &str, stderr: &str) {
    assert_eq!(
        (r.code, r.stdout.as_str(), r.stderr.as_str()),
        (code, stdout, stderr)
    );
}

// AC1: a direct URL, one QUEUE_INSERT with the exact item, no insertBefore, no LOAD
#[tokio::test]
async fn ac1_add_direct_url() {
    let dmr = dmr(Some(1), Some(vec![1, 2]), vec![]).await;
    let r = batt(dmr.port(), &["add", DIRECT], &[]).await;
    assert_run(&r, 0, "Adding video id \"b\" to the queue.\n", "");
    let all = dmr.take();
    assert!(!types(&all).contains(&"LOAD"), "{all:?}");
    let insert = one(&all, "QUEUE_INSERT");
    assert_eq!(insert["mediaSessionId"], 42);
    assert_eq!(insert["items"], json!([item(DIRECT, "b", DIRECT)]));
    assert!(insert.get("insertBefore").is_none(), "{insert}");
    assert!(r.stub_log.is_empty(), "yt-dlp ran: {}", r.stub_log);
}

// AC1: a site URL through yt-dlp --no-playlist: its id, stream URL and title
#[cfg(unix)]
#[tokio::test]
async fn ac1_add_site_url() {
    let dmr = dmr(Some(1), None, vec![]).await;
    let json = fixture("video.json");
    let r = batt(dmr.port(), &["add", SITE], &[("STUB_JSON", &json)]).await;
    assert_run(&r, 0, "Adding video id \"v1\" to the queue.\n", "");
    assert!(
        r.stub_log.lines().any(|l| l == "--no-playlist"),
        "{}",
        r.stub_log
    );
    let inserts = sent(&dmr, "QUEUE_INSERT");
    assert_eq!(inserts.len(), 1);
    let want = item("https://cdn.invalid/v1.mp4", "A Video", SITE);
    assert_eq!(inserts[0]["items"], json!([want]));
}

// AC2: -n inserts before the id after the current one; last or no ids: at the end
#[tokio::test]
async fn ac2_play_next() {
    for (current, ids, want) in [
        (Some(1), Some(vec![1, 2, 3]), Some(2)),
        (Some(3), Some(vec![1, 2, 3]), None),
        (Some(1), Some(vec![]), None),
        (Some(1), None, None),
        (None, Some(vec![1, 2, 3]), None),
    ] {
        // the long form once, on the mid-queue case
        let flag = if want == Some(2) { "--play-next" } else { "-n" };
        let dmr = dmr(current, ids.clone(), vec![]).await;
        let r = batt(dmr.port(), &["add", flag, DIRECT], &[]).await;
        assert_run(&r, 0, "Adding video id \"b\" to the queue.\n", "");
        let all = dmr.take();
        let _ = one(&all, "QUEUE_GET_ITEM_IDS");
        let insert = one(&all, "QUEUE_INSERT");
        assert_eq!(
            insert.get("insertBefore").and_then(Value::as_i64),
            want,
            "{current:?} {ids:?}"
        );
    }
}

// AC3: exactly the items added from the URL are removed, two at once
#[tokio::test]
async fn ac3_remove_matching_items() {
    let items = vec![
        queued(1, Some(DIRECT)),
        queued(2, Some("https://h/other.mp4")),
        queued(3, None),
        queued(4, Some(DIRECT)),
    ];
    let dmr = dmr(Some(1), Some(vec![1, 2, 3, 4]), items).await;
    let r = batt(dmr.port(), &["remove", DIRECT], &[]).await;
    assert_run(&r, 0, "Removing video id \"b\" from the queue.\n", "");
    let all = dmr.take();
    assert_eq!(one(&all, "QUEUE_GET_ITEMS")["itemIds"], json!([1, 2, 3, 4]));
    let remove = one(&all, "QUEUE_REMOVE");
    assert_eq!(
        (remove["mediaSessionId"].clone(), remove["itemIds"].clone()),
        (json!(42), json!([1, 4]))
    );
}

// AC3: a long queue is read in parts; a match in a later part (the third) is found
#[tokio::test]
async fn ac3_remove_from_a_long_queue() {
    let ids: Vec<i64> = (1..=25).collect();
    let items = ids
        .iter()
        .map(|i| queued(*i, (*i == 23).then_some(DIRECT)))
        .collect();
    let dmr = dmr(Some(1), Some(ids), items).await;
    let r = batt(dmr.port(), &["remove", DIRECT], &[]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let removes = sent(&dmr, "QUEUE_REMOVE");
    assert_eq!(removes.len(), 1);
    assert_eq!(removes[0]["itemIds"], json!([23]));
}

// AC3: a site URL matches the stored `batt_source`, never the stream URL in `contentId`
#[cfg(unix)]
#[tokio::test]
async fn ac3_remove_site_url() {
    let mut by_content = queued(2, None);
    by_content["media"]["contentId"] = SITE.into();
    let mut by_stream = queued(3, None);
    by_stream["media"]["contentId"] = "https://cdn.invalid/v1.mp4".into();
    let items = vec![queued(1, Some(SITE)), by_content, by_stream];
    let dmr = dmr(Some(1), Some(vec![1, 2, 3]), items).await;
    let json = fixture("video.json");
    let r = batt(dmr.port(), &["remove", SITE], &[("STUB_JSON", &json)]).await;
    assert_run(&r, 0, "Removing video id \"v1\" from the queue.\n", "");
    let removes = sent(&dmr, "QUEUE_REMOVE");
    assert_eq!(removes.len(), 1);
    assert_eq!(removes[0]["itemIds"], json!([1]));
}

// AC3: no such item (or no queue at all): the error, nothing removed
#[tokio::test]
async fn ac3_not_in_the_queue() {
    for (ids, items) in [
        (
            Some(vec![2, 3]),
            vec![queued(2, Some("https://h/x.mp4")), queued(3, None)],
        ),
        (Some(vec![]), vec![]),
        (None, vec![]),
    ] {
        let dmr = dmr(Some(2), ids, items).await;
        let r = batt(dmr.port(), &["remove", DIRECT], &[]).await;
        assert_run(
            &r,
            1,
            "Removing video id \"b\" from the queue.\n",
            "Error: This url is not in the queue.\n",
        );
        assert!(sent(&dmr, "QUEUE_REMOVE").is_empty());
    }
}

// AC4: every id removed together, silently; an empty or absent queue sends nothing
#[tokio::test]
async fn ac4_clear() {
    let full = dmr(Some(4), Some(vec![4, 5]), vec![]).await;
    assert_run(&batt(full.port(), &["clear"], &[]).await, 0, "", "");
    let removes = sent(&full, "QUEUE_REMOVE");
    assert_eq!(removes.len(), 1);
    assert_eq!(removes[0]["itemIds"], json!([4, 5]));
    // a long queue goes in parts of 1 000 ids, so no request passes the 64 KiB frame limit
    let ids: Vec<i64> = (1_000_000..1_002_500).collect();
    let long = dmr(Some(4), Some(ids.clone()), vec![]).await;
    assert_run(&batt(long.port(), &["clear"], &[]).await, 0, "", "");
    let parts: Vec<Vec<i64>> = (sent(&long, "QUEUE_REMOVE").iter())
        .map(|r| serde_json::from_value(r["itemIds"].clone()).unwrap())
        .collect();
    assert_eq!(
        parts.iter().map(Vec::len).collect::<Vec<_>>(),
        [1000, 1000, 500]
    );
    assert_eq!(parts.concat(), ids);
    for ids in [Some(vec![]), None] {
        let dmr = dmr(Some(4), ids, vec![]).await;
        assert_run(&batt(dmr.port(), &["clear"], &[]).await, 0, "", "");
        assert!(sent(&dmr, "QUEUE_REMOVE").is_empty());
    }
}

// AC5: a local path is refused before any device contact (`-` from a terminal: the unit test
// `argument_errors` in src/cmd/queue.rs, since a test cannot give the binary a terminal)
#[tokio::test]
async fn ac5_local_path() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let path = file.path().to_str().unwrap();
    for cmd in ["add", "remove"] {
        let device = Untouched::new();
        let r = batt(device.port(), &[cmd, path], &[]).await;
        let msg = "Error: Local file not allowed as argument to this command.\n";
        assert_run(&r, 1, "", msg);
        device.assert_untouched();
    }
}

// AC5: a playlist URL is refused by both commands, before any device contact
#[cfg(unix)]
#[tokio::test]
async fn ac5_playlist() {
    let (list, video) = (fixture("playlist.json"), fixture("video.json"));
    let env = [
        ("STUB_JSON", list.as_str()),
        ("STUB_JSON_2", video.as_str()),
    ];
    for (cmd, verb) in [("add", "added to"), ("remove", "removed from")] {
        let device = Untouched::new();
        let r = batt(device.port(), &[cmd, SITE], &env).await;
        let msg = format!("Error: This url cannot be {verb} the queue.\n");
        assert_run(&r, 1, "", &msg);
        assert!(
            r.stub_log.lines().any(|l| l == "--no-playlist"),
            "{}",
            r.stub_log
        );
        device.assert_untouched();
    }
}

const COMMANDS: &[&[&str]] = &[&["add", DIRECT], &["remove", DIRECT], &["clear"]];

// AC6: no app, the backdrop, or an IDLE session: catt's errors, no queue message
#[tokio::test]
async fn ac6_device_state() {
    let playing = media("PLAYING", 0.0, None, None);
    let idle = media("IDLE", 0.0, None, None);
    let cases = [
        (vec![], Some(playing.clone()), "Chromecast is inactive"),
        (
            vec![app(BACKDROP_APP, "s-b", "t-b", &[])],
            Some(playing),
            "Chromecast is inactive",
        ),
        (
            vec![app(DMR_APP, "s-1", "t-1", &[NS_MEDIA])],
            Some(idle),
            "Nothing is currently playing",
        ),
        (
            vec![app(DMR_APP, "s-1", "t-1", &[NS_MEDIA])],
            None,
            "Nothing is currently playing",
        ),
    ];
    for (apps, media, msg) in cases {
        let dmr = FakeDmr::start(DmrState {
            apps,
            media,
            queue_ids: Some(vec![1]),
            ..DmrState::default()
        })
        .await;
        for args in COMMANDS {
            let r = batt(dmr.port(), args, &[]).await;
            assert_run(&r, 1, "", &format!("Error: {msg}.\n"));
            let all = dmr.take();
            assert!(
                types(&all).iter().all(|t| !t.starts_with("QUEUE_")),
                "{args:?} {all:?}"
            );
        }
    }
}

// AC6: an INVALID_REQUEST or ERROR reply to a queue message, for each command
#[tokio::test]
async fn ac6_device_rejects() {
    let printed = [
        "Adding video id \"b\" to the queue.\n",
        "Removing video id \"b\" from the queue.\n",
        "",
    ];
    for (kind, reason) in [
        ("INVALID_REQUEST", "INVALID_MEDIA_SESSION_ID"),
        ("ERROR", "QUEUE_FAILED"),
    ] {
        let dmr = dmr(Some(1), Some(vec![1]), vec![queued(1, Some(DIRECT))]).await;
        dmr.state().queue_rejects = Some((kind.into(), reason.into()));
        for (args, out) in COMMANDS.iter().zip(printed) {
            let r = batt(dmr.port(), args, &[]).await;
            let msg = format!("Error: The device rejected the queue request ({reason}).\n");
            assert_run(&r, 1, out, &msg);
        }
    }
}
