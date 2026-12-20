// SPDX-License-Identifier: MIT OR Apache-2.0

//! The Default Media Receiver's queue (17.10): the guard (catt's control prep), the item `add`
//! inserts, the play-next position, the items `remove` matches, and `add`/`remove`/`clear` over
//! the Cast queue messages. catt queues on YouTube only; batt on the receiver's own queue, for any
//! URL. Messages are catt's, without the final period (the binary adds it).

use crate::castv2::{AppSession, CastClient, CastError, NS_MEDIA};
use crate::controller::{BACKDROP_APP, ControllerError, MediaInfo};
use serde_json::{Value, json};

/// The `customData` key that keeps the URL an item was added from: a yt-dlp stream URL expires
/// and differs per format, so `remove` matches this, never `contentId`.
pub const SOURCE_KEY: &str = "batt_source";
/// Item ids per `QUEUE_GET_ITEMS`, so no reply nears the 64 KiB frame limit (an item carries
/// its stream URL, a few KiB for some sites).
const ITEMS_PER_REQUEST: usize = 10;
/// Item ids per `QUEUE_REMOVE`, so no request nears the 64 KiB frame limit.
const IDS_PER_REMOVE: usize = 1_000;

#[derive(Debug, thiserror::Error)]
pub enum QueueError {
    #[error("This url is not in the queue")]
    NotInQueue,
    #[error("The device rejected the queue request ({0})")]
    Rejected(String),
    #[error(transparent)]
    Controller(#[from] ControllerError),
    #[error(transparent)]
    Cast(#[from] CastError),
}

/// The current media session: its app, id and current item.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub app: AppSession,
    pub media_session_id: i64,
    pub current_item_id: Option<i64>,
}

/// catt's control prep (`catt/controllers.py:130-156`), as `Controller`'s guards: no app or the
/// backdrop is `Inactive`; no media session, or one IDLE or UNKNOWN, is `NothingPlaying`.
pub async fn session(client: &CastClient) -> Result<Session, QueueError> {
    let status = client.receiver_status().await?;
    let app = (status.apps.into_iter().next())
        .filter(|a| a.session.app_id != BACKDROP_APP)
        .ok_or(ControllerError::Inactive)?;
    let media = match app.namespaces.iter().any(|n| n == NS_MEDIA) {
        true => client.media_status_json(&app.session).await?,
        false => None,
    };
    let s = media.ok_or(ControllerError::NothingPlaying)?;
    let m = MediaInfo::from_json(&s);
    let idle = matches!(m.player_state.as_deref(), None | Some("IDLE" | "UNKNOWN"));
    match m.media_session_id {
        Some(id) if !idle => Ok(Session {
            app: app.session,
            media_session_id: id,
            current_item_id: s["currentItemId"].as_i64(),
        }),
        _ => Err(ControllerError::NothingPlaying.into()),
    }
}

/// The queue item `add` inserts: plays when reached, remembers `source` for `remove`.
pub fn item(content_id: &str, content_type: &str, title: &str, source: &str) -> Value {
    json!({
        "media": {
            "contentId": content_id,
            "contentType": content_type,
            "streamType": "BUFFERED",
            "metadata": { "metadataType": 0, "title": title },
        },
        "autoplay": true,
        "customData": { SOURCE_KEY: source },
    })
}

/// The id `-n` inserts before: the one after `current` in `ids`. `None` (insert at the end) when
/// `current` is last, unknown or not listed.
pub fn play_next(ids: &[i64], current: Option<i64>) -> Option<i64> {
    let at = ids.iter().position(|id| Some(*id) == current)?;
    ids.get(at + 1).copied()
}

/// The ids of the `items` added from `source`, in order.
pub fn matching(items: &[Value], source: &str) -> Vec<i64> {
    let from = |i: &&Value| i["customData"][SOURCE_KEY].as_str() == Some(source);
    items
        .iter()
        .filter(from)
        .filter_map(|i| i["itemId"].as_i64())
        .collect()
}

/// A device `INVALID_REQUEST` or `ERROR` reply to a queue message is `Rejected` with its reason
/// (the type when it gives none); any other failure stays as it is.
pub fn rejected(e: CastError) -> QueueError {
    // ponytail: matches the text `castv2::expect` writes; a typed reply error in castv2 would
    // replace it if another caller needs the same split
    if let CastError::Protocol(text) = &e {
        for kind in ["INVALID_REQUEST", "ERROR"] {
            let reason = text
                .strip_prefix(kind)
                .and_then(|r| r.strip_prefix(" reply: "));
            if let Some(reason) = reason {
                let reason = if reason.is_empty() { kind } else { reason };
                return QueueError::Rejected(reason.to_owned());
            }
        }
    }
    QueueError::Cast(e)
}

/// Inserts `item` at the end of the queue, or right after the current item with `play_next`.
pub async fn add(
    client: &CastClient,
    s: &Session,
    item: Value,
    play_next: bool,
) -> Result<(), QueueError> {
    let (app, id) = (&s.app, s.media_session_id);
    let before = match play_next {
        true => {
            let ids = client.queue_item_ids(app, id).await.map_err(rejected)?;
            self::play_next(&ids, s.current_item_id)
        }
        false => None,
    };
    let sent = client.queue_insert(app, id, &[item], before).await;
    sent.map_err(rejected)?;
    Ok(())
}

/// Removes every item added from `source` among the first [`crate::castv2::MAX_QUEUE_IDS`];
/// `NotInQueue`, sending nothing, when there is none.
pub async fn remove(client: &CastClient, s: &Session, source: &str) -> Result<(), QueueError> {
    let (app, id) = (&s.app, s.media_session_id);
    let ids = client.queue_item_ids(app, id).await.map_err(rejected)?;
    let mut found = Vec::new();
    for chunk in ids.chunks(ITEMS_PER_REQUEST) {
        let items = client.queue_items(app, id, chunk).await.map_err(rejected)?;
        found.extend(matching(&items, source));
    }
    if found.is_empty() {
        return Err(QueueError::NotInQueue);
    }
    remove_ids(client, s, &found).await
}

/// Removes every item of the queue; an empty or absent queue sends nothing. Like `remove`, it
/// sees only the first [`crate::castv2::MAX_QUEUE_IDS`] ids.
pub async fn clear(client: &CastClient, s: &Session) -> Result<(), QueueError> {
    // ponytail: `queue_item_ids` cuts a longer queue at its cap, so its tail is left; page or
    // fail if a real queue ever nears it (a reply of 10 000 ids already nears the 64 KiB frame)
    let ids = client.queue_item_ids(&s.app, s.media_session_id).await;
    remove_ids(client, s, &ids.map_err(rejected)?).await
}

/// `QUEUE_REMOVE` for `ids`, [`IDS_PER_REMOVE`] at a time; none sends nothing.
async fn remove_ids(client: &CastClient, s: &Session, ids: &[i64]) -> Result<(), QueueError> {
    // ponytail: the Cast queue has no atomic remove; a rejected later part leaves the earlier
    // ones removed, and an item added after the read survives
    for chunk in ids.chunks(IDS_PER_REMOVE) {
        let sent = client.queue_remove(&s.app, s.media_session_id, chunk).await;
        sent.map_err(rejected)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_next_position() {
        assert_eq!(play_next(&[1, 2, 3], Some(1)), Some(2));
        assert_eq!(play_next(&[1, 2, 3], Some(2)), Some(3));
        assert_eq!(play_next(&[1, 2, 3], Some(3)), None);
        assert_eq!(play_next(&[1, 2, 3], Some(9)), None);
        assert_eq!(play_next(&[1, 2, 3], None), None);
        assert_eq!(play_next(&[], Some(1)), None);
    }

    #[test]
    fn matches_on_the_stored_source_only() {
        let items = [
            json!({ "itemId": 1, "customData": { "batt_source": "u" } }),
            json!({ "itemId": 2, "customData": { "batt_source": "other" } }),
            json!({ "itemId": 3, "media": { "contentId": "u" } }),
            json!({ "itemId": 4, "customData": { "batt_source": "u" } }),
            json!({ "customData": { "batt_source": "u" } }),
        ];
        assert_eq!(matching(&items, "u"), [1, 4]);
        assert!(matching(&items, "none").is_empty());
    }

    #[test]
    fn device_rejections_and_other_errors() {
        let text = |e: QueueError| e.to_string();
        let p = |s: &str| CastError::Protocol(s.into());
        assert_eq!(
            text(rejected(p(
                "INVALID_REQUEST reply: INVALID_MEDIA_SESSION_ID"
            ))),
            "The device rejected the queue request (INVALID_MEDIA_SESSION_ID)"
        );
        assert_eq!(
            text(rejected(p("ERROR reply: "))),
            "The device rejected the queue request (ERROR)"
        );
        assert!(matches!(
            rejected(p("LOAD_FAILED reply: x")),
            QueueError::Cast(_)
        ));
        assert!(matches!(rejected(CastError::Timeout), QueueError::Cast(_)));
    }

    #[test]
    fn the_inserted_item() {
        assert_eq!(
            item("http://c/v.mp4", "video/mp4", "T", "https://s/w?v=1"),
            json!({
                "media": { "contentId": "http://c/v.mp4", "contentType": "video/mp4",
                    "streamType": "BUFFERED", "metadata": { "metadataType": 0, "title": "T" } },
                "autoplay": true,
                "customData": { "batt_source": "https://s/w?v=1" },
            })
        );
    }
}
