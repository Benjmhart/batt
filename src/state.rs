// SPDX-License-Identifier: MIT OR Apache-2.0

//! save / restore (17.11): catt's state file (`{"<key>": {"controller": ..., "data": {...}}}`),
//! the `data` map catt calls `cast_info`, and whether the media is something batt itself serves.

use crate::controller::{MediaInfo, Snapshot};
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::{Value, json};
use std::net::IpAddr;
use std::path::Path;

/// The file in the config folder `save` writes without a PATH.
pub const FILE_NAME: &str = "state.json";
/// The key `save PATH` writes under.
pub const ARBITRARY_KEY: &str = "*";
/// The only controller batt writes and restores (it drives only the Default Media Receiver).
pub const CONTROLLER: &str = "default";
/// The Default Media Receiver, the one app whose items `save` stores.
pub const DEFAULT_MEDIA_RECEIVER: &str = "CC1AD845";

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("The chosen file is not a valid save file")]
    Invalid,
    #[error("No save data found for this device")]
    NoData,
    /// A save made through another catt controller (e.g. `youtube`).
    #[error("This save file was made by the {0} app, which batt does not use")]
    Controller(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// The saved `data` of `key`'s entry (`None`: the file's first entry). The file must be a JSON
/// object whose first entry, and the chosen one, have exactly the keys `controller` and `data`
/// (catt's check).
pub fn read(path: &Path, key: Option<&str>) -> Result<Value, StateError> {
    let file = load(path)?;
    let first = file.0.first().map(|(_, v)| v).ok_or(StateError::Invalid)?;
    let valid = |e: &Value| {
        e.as_object()
            .is_some_and(|o| o.len() == 2 && o.contains_key("controller") && o.contains_key("data"))
    };
    if !valid(first) {
        return Err(StateError::Invalid);
    }
    let entry = match key {
        Some(k) => file.get(k).ok_or(StateError::NoData)?,
        None => first,
    };
    if !valid(entry) {
        return Err(StateError::Invalid);
    }
    match entry["controller"].as_str() {
        Some(CONTROLLER) => Ok(entry["data"].clone()),
        Some(other) => Err(StateError::Controller(other.to_owned())),
        None => Err(StateError::Controller(entry["controller"].to_string())),
    }
}

/// Writes `data` under `key`. `replace`: the file holds only this entry (catt's `save PATH`);
/// otherwise the entry is added to what the file holds, the file created when missing.
pub fn write(path: &Path, key: &str, data: Value, replace: bool) -> Result<(), StateError> {
    let mut file = match !replace && path.exists() {
        true => load(path)?,
        false => Entries(Vec::new()),
    };
    let entry = json!({ "controller": CONTROLLER, "data": data });
    match file.0.iter_mut().find(|(k, _)| k == key) {
        Some((_, v)) => *v = entry,
        None => file.0.push((key.to_owned(), entry)),
    }
    // written by hand: a serde_json `Map` would sort the keys, and the first entry is the one
    // `restore PATH` reads
    let body: Vec<String> = file
        .0
        .iter()
        .map(|(k, v)| format!("{}: {v}", Value::from(k.as_str())))
        .collect();
    let text = ascii(&format!("{{{}}}", body.join(", ")));
    if replace {
        // catt truncates PATH in place (a symlink stays one)
        std::fs::write(path, text)?;
        return Ok(());
    }
    // state.json holds every device's save: a failed write must not lose them. A symlinked
    // state.json stays one (the rename goes to its target).
    // ponytail: no lock, two concurrent saves can still drop one entry (catt has the same race)
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let mut tmp = target.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let done = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &target));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(done?)
}

/// Python's `json.dump` (`ensure_ascii`): every non-ASCII character as `\uXXXX` (UTF-16, so a
/// surrogate pair above U+FFFF). catt reads the file in the locale's encoding, not always UTF-8.
/// JSON text has non-ASCII characters only inside strings, so the whole text can be escaped.
fn ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

/// A JSON object's entries in file order (serde_json's `Map` sorts them; catt reads the first).
struct Entries(Vec<(String, Value)>);

impl Entries {
    fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

impl<'de> Deserialize<'de> for Entries {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Entries;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Entries, A::Error> {
                let mut entries: Vec<(String, Value)> = Vec::new();
                while let Some((k, v)) = m.next_entry::<String, Value>()? {
                    // a repeated key keeps its first place and its last value, as Python's json
                    match entries.iter_mut().find(|(e, _)| *e == k) {
                        Some((_, old)) => *old = v,
                        None => entries.push((k, v)),
                    }
                }
                Ok(Entries(entries))
            }
        }
        d.deserialize_map(V)
    }
}

fn load(path: &Path) -> Result<Entries, StateError> {
    let text = std::fs::read(path)?;
    serde_json::from_slice(&text).map_err(|_| StateError::Invalid)
}

/// catt's `cast_info` for a snapshot: the volume as a percent string, the media's keys, the time
/// keys when the stream is seekable and `player_state` for audio or video.
pub fn cast_info(s: &Snapshot) -> Value {
    let r = &s.receiver;
    // catt's `str(int(round(level, 2) * 100))`, as `status` prints it
    let volume = ((r.volume_level * 100.0).round_ties_even() / 100.0 * 100.0) as i64;
    let mut d = json!({ "volume_level": volume.to_string(), "volume_muted": r.volume_muted });
    let Some(m) = &s.media else { return d };
    let seekable = seekable(m);
    d["title"] = json!(m.title);
    d["content_id"] = json!(m.content_id);
    d["current_time"] = json!(seekable.and(m.current_time));
    d["thumb"] = json!(m.image_url);
    d["artist"] = json!(m.artist);
    d["album_name"] = json!(m.album_name);
    d["track"] = json!(m.track);
    d["series_title"] = json!(m.series_title);
    d["season"] = json!(m.season);
    d["episode"] = json!(m.episode);
    if let Some(duration) = seekable {
        let now = m.current_time.unwrap_or_default();
        d["duration"] = json!(duration);
        d["current_time"] = json!(now);
        d["remaining"] = json!(duration - now);
        d["progress"] = json!((now / duration * 100.0) as i64);
    }
    let kind = m.content_type.as_deref().unwrap_or_default();
    if kind.starts_with("audio/") || kind.starts_with("video/") {
        d["player_state"] = json!(m.player_state);
    }
    d
}

/// Whether `save` can store this: a seekable item in the Default Media Receiver (catt's
/// `save_capability` "complete").
pub fn can_save(s: &Snapshot) -> bool {
    s.receiver.app_id.as_deref() == Some(DEFAULT_MEDIA_RECEIVER)
        && s.media.as_ref().and_then(seekable).is_some()
}

/// The duration of a seekable stream: above 0 and `BUFFERED`.
fn seekable(m: &MediaInfo) -> Option<f64> {
    m.duration
        .filter(|d| *d > 0.0 && m.stream_type.as_deref() == Some("BUFFERED"))
}

/// Whether `content_id` is a file this machine serves: catt's `?loaded_from_catt` marker, or (batt
/// serves no marker, 17.7) a URL whose host is one of `local` (this machine's addresses).
pub fn served_here(content_id: &str, local: &[IpAddr]) -> bool {
    content_id.ends_with("?loaded_from_catt")
        || url_ip(content_id).is_some_and(|ip| local.contains(&ip))
}

/// This machine's interface addresses (loopback included).
pub fn local_addresses() -> Vec<IpAddr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .map(|i| i.ip())
        .collect()
}

/// The host of `scheme://[user@]host[:port]/...` when it is an IP address.
fn url_ip(url: &str) -> Option<IpAddr> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next()?.parse().ok(),
        None => host.split(':').next()?.parse().ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::ReceiverInfo;

    fn playing(duration: Option<f64>, stream: &str, content_type: &str) -> Snapshot {
        Snapshot {
            receiver: ReceiverInfo {
                app_id: Some(DEFAULT_MEDIA_RECEIVER.into()),
                volume_level: 0.29,
                ..ReceiverInfo::default()
            },
            media: Some(MediaInfo {
                player_state: Some("PLAYING".into()),
                current_time: Some(30.0),
                duration,
                content_id: Some("http://h/a.mp4".into()),
                content_type: Some(content_type.into()),
                stream_type: Some(stream.into()),
                title: Some("T".into()),
                image_url: Some("http://h/a.jpg".into()),
                ..MediaInfo::default()
            }),
        }
    }

    #[test]
    fn cast_info_keys() {
        let d = cast_info(&playing(Some(120.0), "BUFFERED", "video/mp4"));
        assert_eq!(
            d,
            json!({ "volume_level": "28", "volume_muted": false, "title": "T",
                "content_id": "http://h/a.mp4", "current_time": 30.0, "thumb": "http://h/a.jpg",
                "artist": null, "album_name": null, "track": null, "series_title": null,
                "season": null, "episode": null, "duration": 120.0, "remaining": 90.0,
                "progress": 25, "player_state": "PLAYING" })
        );
        let d = cast_info(&playing(None, "LIVE", "image/png"));
        assert_eq!(d["current_time"], Value::Null);
        assert!(d.get("duration").is_none() && d.get("player_state").is_none());
    }

    #[test]
    fn only_a_seekable_dmr_item_saves() {
        assert!(can_save(&playing(Some(1.0), "BUFFERED", "video/mp4")));
        assert!(!can_save(&playing(Some(1.0), "LIVE", "video/mp4")));
        assert!(!can_save(&playing(None, "BUFFERED", "video/mp4")));
        let mut other = playing(Some(1.0), "BUFFERED", "video/mp4");
        other.receiver.app_id = Some("233637DE".into());
        assert!(!can_save(&other));
    }

    #[test]
    fn served_here_by_marker_or_address() {
        let local: Vec<IpAddr> = vec!["192.168.1.5".parse().unwrap(), "::1".parse().unwrap()];
        assert!(served_here(
            "http://192.168.1.5:45000/0123456789abcdef",
            &local
        ));
        assert!(served_here("http://u@[::1]:80/x", &local));
        assert!(served_here("http://h/a.mp4?loaded_from_catt", &local));
        assert!(!served_here("http://192.168.1.6/a.mp4", &local));
        assert!(!served_here("http://h/a.mp4", &local));
        assert!(!served_here("a.mp4", &local));
    }

    #[test]
    fn read_and_write() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.json");
        std::fs::write(&p, r#"{"old": {"controller": "default", "data": {}}}"#).unwrap();
        write(&p, "dev", json!({ "title": "T" }), false).unwrap();
        assert_eq!(read(&p, Some("dev")).unwrap(), json!({ "title": "T" }));
        assert_eq!(read(&p, Some("old")).unwrap(), json!({}));
        write(&p, ARBITRARY_KEY, json!({ "title": "U" }), true).unwrap();
        let file: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(
            file,
            json!({ "*": { "controller": "default", "data": { "title": "U" } } })
        );
        assert!(matches!(read(&p, Some("dev")), Err(StateError::NoData)));
        // the first entry in the file, not in sorted order, and kept first by a later write
        std::fs::write(&p, r#"{"z": {"controller": "default", "data": 1}}"#).unwrap();
        write(&p, "a", json!(2), false).unwrap();
        assert_eq!(read(&p, None).unwrap(), json!(1));
        for bad in [
            "",
            "[]",
            "{}",
            r#"{"*": {"controller": "default", "data": {}, "x": 1}}"#,
        ] {
            std::fs::write(&p, bad).unwrap();
            assert!(matches!(read(&p, None), Err(StateError::Invalid)), "{bad}");
        }
        // the chosen entry is checked as well as the first, and only those two
        std::fs::write(
            &p,
            r#"{"a": {"controller": "default", "data": 1}, "b": {"data": 2}}"#,
        )
        .unwrap();
        assert!(matches!(read(&p, Some("b")), Err(StateError::Invalid)));
        std::fs::write(
            &p,
            r#"{"a": {"data": 1}, "b": {"controller": "default", "data": 2}}"#,
        )
        .unwrap();
        assert!(matches!(read(&p, Some("b")), Err(StateError::Invalid)));
        std::fs::write(&p, r#"{"*": {"controller": "youtube", "data": {}}}"#).unwrap();
        assert_eq!(
            read(&p, None).unwrap_err().to_string(),
            "This save file was made by the youtube app, which batt does not use"
        );
    }

    #[test]
    fn written_as_ascii_and_through_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.json");
        write(&p, "テレビ", json!({ "title": "字幕 🎬" }), false).unwrap();
        let raw = std::fs::read_to_string(&p).unwrap();
        assert!(raw.is_ascii(), "{raw}");
        assert!(
            raw.contains(r"\u30c6\u30ec\u30d3") && raw.contains(r"\ud83c\udfac"),
            "{raw}"
        );
        assert_eq!(
            read(&p, Some("テレビ")).unwrap(),
            json!({ "title": "字幕 🎬" })
        );
        // no temp file left behind
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            let link = dir.path().join("link.json");
            std::os::unix::fs::symlink(&p, &link).unwrap();
            write(&link, "b", json!(2), false).unwrap();
            assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
            assert_eq!(read(&p, Some("b")).unwrap(), json!(2));
        }
    }

    #[test]
    fn a_corrupt_state_file_is_refused_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.json");
        std::fs::write(&p, "{\"a\": ").unwrap();
        assert!(matches!(
            write(&p, "dev", json!({}), false),
            Err(StateError::Invalid)
        ));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"a\": ");
    }
}
