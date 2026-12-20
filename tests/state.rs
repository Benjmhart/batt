// SPDX-License-Identifier: MIT OR Apache-2.0

//! save and restore (17.11): the binary run as `batt -d 127.0.0.1 save|restore` against a
//! `FakeDmr` on loopback (`BATT_CAST_PORT`), with a temporary config folder (`XDG_CONFIG_HOME`,
//! set on the child only). Never the LAN, never a browse.

mod support;

use batt::castv2::{NS_MEDIA, NS_RECEIVER};
use batt::controller::BACKDROP_APP;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use support::dmr::{DmrState, FakeDmr, app};
use tokio::io::AsyncWriteExt;

const DMR_APP: &str = "CC1AD845";
/// The device's name for `-d 127.0.0.1`: its address (the key `save` writes).
const NAME: &str = "127.0.0.1";

const STATUS: &str = "Title: Big\nSeries: Show\nEpisode: 3\nTime: 00:02:05 / 01:00:00 (3%)\n\
                      Remaining time: 00:57:55\nState: PLAYING\nVolume: 50\nVolume muted: False\n";

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

/// `batt -d 127.0.0.1 <args>` against the device on `port`, config folder `home`, `stdin` piped.
async fn batt(port: u16, home: &Path, args: &[&str], stdin: &str) -> Run {
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_batt"))
        .args(["-d", "127.0.0.1"])
        .args(args)
        .env("XDG_CONFIG_HOME", home)
        .env("HOME", home)
        .env("APPDATA", home)
        .env("BATT_CAST_PORT", port.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pipe = child.stdin.take().unwrap();
    pipe.write_all(stdin.as_bytes()).await.unwrap();
    drop(pipe);
    let out = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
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

/// A seekable item in media session 42.
fn item(content_id: &str, stream: &str) -> Value {
    json!({ "mediaSessionId": 42, "playerState": "PLAYING", "currentTime": 125.0,
        "media": { "contentId": content_id, "contentType": "video/mp4", "streamType": stream,
            "duration": 3600.0, "metadata": { "metadataType": 1, "title": "Big",
            "seriesTitle": "Show", "episode": 3, "images": [{ "url": "http://h/t.jpg" }] } } })
}

/// The DMR running `media` at volume 0.5; a `LAUNCH` replaces the running app.
async fn dmr(apps: Vec<Value>, media: Option<Value>) -> FakeDmr {
    FakeDmr::start(DmrState {
        apps,
        media,
        volume_level: 0.5,
        launch_adds: true,
        ..DmrState::default()
    })
    .await
}

fn running() -> Vec<Value> {
    vec![app(DMR_APP, "s-1", "t-1", &[NS_MEDIA])]
}

/// What `save` stores for `item("http://h/a.mp4", "BUFFERED")` at volume 0.5.
fn saved() -> Value {
    json!({ "volume_level": "50", "volume_muted": false, "title": "Big",
        "content_id": "http://h/a.mp4", "current_time": 125.0, "thumb": "http://h/t.jpg",
        "artist": null, "album_name": null, "track": null, "series_title": "Show",
        "season": null, "episode": 3, "duration": 3600.0, "remaining": 3475.0, "progress": 3,
        "player_state": "PLAYING" })
}

fn state_json(home: &Path) -> PathBuf {
    home.join("catt").join("state.json")
}

fn parse(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac1_save_to_the_config_folder_and_to_a_path() {
    let d = dmr(running(), Some(item("http://h/a.mp4", "BUFFERED"))).await;
    let home = tempfile::tempdir().unwrap();
    let r = batt(d.port(), home.path(), &["save"], "").await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert_eq!(r.stdout, format!("{STATUS}Saving...\n"));
    let file = parse(&state_json(home.path()));
    assert_eq!(
        file,
        json!({ NAME: { "controller": "default", "data": saved() } })
    );

    // again, onto a state.json with another device: its entry stays, ours is replaced, no question
    let other = json!({ "controller": "default", "data": { "title": "Other" } });
    let before = json!({ "Den TV": other, NAME: { "controller": "default", "data": {} } });
    std::fs::write(state_json(home.path()), before.to_string()).unwrap();
    let r = batt(d.port(), home.path(), &["save"], "").await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert_eq!(r.stdout, format!("{STATUS}Saving...\n"));
    assert_eq!(
        parse(&state_json(home.path())),
        json!({ "Den TV": other, NAME: { "controller": "default", "data": saved() } })
    );

    // the temporary file is gone
    let names: Vec<_> = std::fs::read_dir(home.path().join("catt"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["state.json"]);

    // a new PATH: no question
    let new = home.path().join("new.json");
    let r = batt(d.port(), home.path(), &["save", new.to_str().unwrap()], "").await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert_eq!(r.stdout, format!("{STATUS}Saving...\n"));
    assert_eq!(
        parse(&new),
        json!({ "*": { "controller": "default", "data": saved() } })
    );

    // PATH: the `*` key, and the old contents are gone
    let path = home.path().join("s.json");
    std::fs::write(&path, r#"{"old": {"controller": "default", "data": {}}}"#).unwrap();
    let p = path.to_str().unwrap();
    let r = batt(d.port(), home.path(), &["save", p], "y\n").await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert!(r.stdout.ends_with("Saving...\n"), "{}", r.stdout);
    assert_eq!(
        parse(&path),
        json!({ "*": { "controller": "default", "data": saved() } })
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac2_save_refusals_write_nothing() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("s.json");
    let p = path.to_str().unwrap();
    let inactive = "Error: Chromecast is inactive.\n";
    let nothing = "Error: Nothing is currently playing.\n";
    let unsupported = "Error: Saving state of this kind of content is not supported.\n";
    let idle = json!({ "mediaSessionId": 42, "playerState": "IDLE", "media": {} });
    let other_app = vec![app("233637DE", "s-y", "t-y", &[NS_MEDIA])];
    let cases = [
        (vec![], None, inactive),
        (
            vec![app(BACKDROP_APP, "s-b", "t-b", &[NS_MEDIA])],
            None,
            inactive,
        ),
        (running(), None, nothing),
        (running(), Some(idle), nothing),
        (running(), Some(item("http://h/a.mp4", "LIVE")), unsupported),
        (
            running(),
            Some(item("http://127.0.0.1:45000/0123456789abcdef", "BUFFERED")),
            unsupported,
        ),
        (
            running(),
            Some(item("http://h/a.mp4?loaded_from_catt", "BUFFERED")),
            unsupported,
        ),
        (
            other_app,
            Some(item("http://h/a.mp4", "BUFFERED")),
            unsupported,
        ),
    ];
    // an existing PATH: refused before the overwrite question, left as it was
    std::fs::write(&path, "keep").unwrap();
    for (apps, media, err) in cases {
        let d = dmr(apps, media).await;
        for args in [&["save"][..], &["save", p]] {
            let r = batt(d.port(), home.path(), args, "y\n").await;
            assert_eq!((r.code, r.stderr.as_str()), (1, err), "{args:?}");
            assert_eq!(r.stdout, "", "{args:?}");
        }
    }
    assert!(!state_json(home.path()).exists());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep");

    let d = dmr(running(), Some(item("http://h/a.mp4", "BUFFERED"))).await;
    let missing_parent = home.path().join("no/s.json");
    for bad in [home.path(), missing_parent.as_path()] {
        let r = batt(
            d.port(),
            home.path(),
            &["save", bad.to_str().unwrap()],
            "y\n",
        )
        .await;
        let err = "Error: The specified path is invalid.\n";
        assert_eq!((r.code, r.stderr.as_str()), (1, err), "{bad:?}");
    }
    assert!(!missing_parent.exists());
    // the path is checked before the device is asked anything
    assert!(d.take().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac3_overwrite_asks_first() {
    let d = dmr(running(), Some(item("http://h/a.mp4", "BUFFERED"))).await;
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("s.json");
    let p = path.to_str().unwrap();
    let prompt = "File already exists. Overwrite? [y/N]: ";
    for no in ["n\n", "No\n", "", "\n", "x\n"] {
        std::fs::write(&path, "keep").unwrap();
        let r = batt(d.port(), home.path(), &["save", p], no).await;
        assert_eq!((r.code, r.stderr.as_str()), (1, "Aborted!\n"), "{no:?}");
        assert!(r.stdout.starts_with(STATUS), "{no:?}: {}", r.stdout);
        assert!(r.stdout.contains(prompt), "{no:?}: {}", r.stdout);
        assert!(!r.stdout.contains("Saving..."), "{no:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep", "{no:?}");
    }
    // click asks again after an answer it does not know
    let r = batt(d.port(), home.path(), &["save", p], "x\ny\n").await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    let again = format!("{STATUS}{prompt}Error: invalid input\n{prompt}Saving...\n");
    assert_eq!(r.stdout, again);
    let r = batt(d.port(), home.path(), &["save", p], "Y\n").await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert_eq!(r.stdout, format!("{STATUS}{prompt}Saving...\n"));
    assert_eq!(parse(&path)["*"]["data"], saved());
}

/// The device after a restore: the `LAUNCH` of the DMR and the one `LOAD`.
fn assert_restored(d: &FakeDmr, content_id: &str, at: f64, title: &str) {
    let all = d.take();
    let launch: Vec<_> = all
        .iter()
        .filter(|(n, v)| n == NS_RECEIVER && v["type"] == "LAUNCH")
        .collect();
    assert_eq!(launch.len(), 1, "{all:?}");
    assert_eq!(launch[0].1["appId"], DMR_APP);
    let loads: Vec<_> = all
        .iter()
        .filter(|(n, v)| n == NS_MEDIA && v["type"] == "LOAD")
        .map(|(_, v)| v)
        .collect();
    assert_eq!(loads.len(), 1, "{all:?}");
    let l = loads[0];
    assert_eq!(l["media"]["contentId"], content_id);
    assert_eq!(l["media"]["contentType"], "video/mp4");
    assert_eq!(l["media"]["metadata"]["title"], title);
    assert_eq!(l["currentTime"], at);
    assert!(l["media"].get("tracks").is_none(), "{l}");
    assert!(l.get("activeTrackIds").is_none(), "{l}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac4_restore_from_a_path() {
    let d = dmr(vec![], Some(item("http://h/a.mp4", "BUFFERED"))).await;
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("s.json");
    let fixture = json!({ "*": { "controller": "default", "data": saved() },
        "other": { "controller": "default", "data": {} } });
    std::fs::write(&path, fixture.to_string()).unwrap();
    let r = batt(
        d.port(),
        home.path(),
        &["restore", path.to_str().unwrap()],
        "",
    )
    .await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert_eq!(r.stdout, format!("{STATUS}Restoring...\n"));
    assert_restored(&d, "http://h/a.mp4", 125.0, "Big");
    // volume is not restored
    assert_eq!(d.state().volume_level, 0.5);

    // a LOAD the device refuses starts no session
    d.state().apps.clear();
    d.state().load_fails = Some(104);
    let r = batt(
        d.port(),
        home.path(),
        &["restore", path.to_str().unwrap()],
        "",
    )
    .await;
    let err = "Error: Waiting for the media session to become active timed out after 30 seconds.\n";
    assert_eq!((r.code, r.stderr.as_str()), (1, err));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac5_restore_errors() {
    let d = dmr(vec![], Some(item("http://h/a.mp4", "BUFFERED"))).await;
    let home = tempfile::tempdir().unwrap();
    let run = |args: Vec<String>| {
        let home = home.path().to_owned();
        let port = d.port();
        async move {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            batt(port, &home, &args, "").await
        }
    };

    // no state.json: refused before the device is asked anything
    let r = run(vec!["restore".into()]).await;
    let err = "Error: Save file in config dir has not been created.\n";
    assert_eq!((r.code, r.stderr.as_str()), (1, err));
    assert!(d.take().is_empty());

    let path = home.path().join("s.json");
    let p = path.to_str().unwrap().to_owned();
    let invalid = "Error: The chosen file is not a valid save file.\n";
    for bad in [
        "",
        "not json",
        "[]",
        "{}",
        r#"{"*": {"controller": "default"}}"#,
        r#"{"*": {"controller": "default", "data": {}, "extra": 1}}"#,
        // nothing to load
        r#"{"*": {"controller": "default", "data": {}}}"#,
    ] {
        std::fs::write(&path, bad).unwrap();
        let r = run(vec!["restore".into(), p.clone()]).await;
        assert_eq!((r.code, r.stderr.as_str()), (1, invalid), "{bad:?}");
        // read only after the device answered, and nothing launched or loaded
        let sent = d.take();
        assert!(!sent.is_empty(), "{bad:?}");
        let acted = sent
            .iter()
            .any(|(_, v)| v["type"] == "LAUNCH" || v["type"] == "LOAD");
        assert!(!acted, "{bad:?}: {sent:?}");
    }
    // device errors come first: no device at that port, the same invalid file
    let r = batt(1, home.path(), &["restore", &p], "").await;
    let err = "Error: No device found at 127.0.0.1.\n";
    assert_eq!((r.code, r.stderr.as_str()), (1, err));

    std::fs::write(
        &path,
        r#"{"*": {"controller": "youtube", "data": {"content_id": "x"}}}"#,
    )
    .unwrap();
    let r = run(vec!["restore".into(), p.clone()]).await;
    let err = "Error: This save file was made by the youtube app, which batt does not use.\n";
    assert_eq!((r.code, r.stderr.as_str()), (1, err));

    // state.json without this device's entry
    std::fs::create_dir_all(home.path().join("catt")).unwrap();
    let other = json!({ "Den TV": { "controller": "default", "data": saved() } });
    std::fs::write(state_json(home.path()), other.to_string()).unwrap();
    let r = run(vec!["restore".into()]).await;
    let err = "Error: No save data found for this device.\n";
    assert_eq!((r.code, r.stderr.as_str()), (1, err));

    // a folder PATH
    d.take();
    let r = run(vec!["restore".into(), home.path().to_str().unwrap().into()]).await;
    let err = "Error: The specified path is invalid.\n";
    assert_eq!((r.code, r.stderr.as_str()), (1, err));
    assert!(d.take().is_empty());

    // a PATH that does not exist: a usage error, exit 2
    let r = run(vec!["restore".into(), "/no/such/s.json".into()]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.starts_with("error:"), "{}", r.stderr);
    assert!(
        r.stderr.contains("Path '/no/such/s.json' does not exist"),
        "{}",
        r.stderr
    );
    assert!(r.stderr.contains("Usage: batt restore"), "{}", r.stderr);
    assert!(d.take().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac6_round_trip_and_a_catt_written_file() {
    let d = dmr(running(), Some(item("http://h/a.mp4", "BUFFERED"))).await;
    let home = tempfile::tempdir().unwrap();
    let r = batt(d.port(), home.path(), &["save"], "").await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let status = r.stdout.strip_suffix("Saving...\n").unwrap().to_owned();

    // the device moved on: restore brings the saved item back
    d.state().apps.clear();
    d.take();
    let r = batt(d.port(), home.path(), &["restore"], "").await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert_eq!(r.stdout, format!("{status}Restoring...\n"));
    assert_restored(&d, "http://h/a.mp4", 125.0, "Big");

    // as catt's json.dump writes it (spaces, Python's key order), for this device
    let catt = r#"{"127.0.0.1": {"controller": "default", "data": {"volume_level": "50", "volume_muted": false, "title": "Big", "content_id": "http://h/c.mp4", "current_time": 125.0, "thumb": "http://h/t.jpg", "artist": null, "album_name": null, "track": null, "series_title": "Show", "season": null, "episode": 3, "duration": 3600.0, "remaining": 3475.0, "progress": 3, "player_state": "PLAYING"}}}"#;
    std::fs::write(state_json(home.path()), catt).unwrap();
    d.state().apps.clear();
    let r = batt(d.port(), home.path(), &["restore"], "").await;
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    assert_eq!(r.stdout, format!("{STATUS}Restoring...\n"));
    assert_restored(&d, "http://h/c.mp4", 125.0, "Big");
}
