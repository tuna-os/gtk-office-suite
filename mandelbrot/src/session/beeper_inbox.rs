//! Beeper inbox state (archive / done).
//!
//! Beeper's own apps track "archived" chats with the `com.beeper.inbox.done`
//! room account data (`{"at_ts": <ms>}`): a chat is done as of `at_ts` and
//! comes back when a message newer than that arrives. Writes go through
//! `PUT /_matrix/client/unstable/com.beeper.inbox/user/{user}/rooms/{room}/
//! inbox_state` (which also carries `marked_unread`) and
//! `POST /_matrix/client/unstable/com.beeper.inbox/batch_archive`, both only
//! when the signed-in server advertises `com.beeper.inbox_state` in
//! `/versions`.
//!
//! This module is pure: it parses, decides and builds request parts, and does
//! no I/O, so it is unit-testable without GTK.

use std::fmt::Write;

use serde_json::{Value, json};

/// Room account data event type holding the done marker.
pub(crate) const DONE_EVENT_TYPE: &str = "com.beeper.inbox.done";
/// Feature flag in `/versions` `unstable_features`.
pub(crate) const INBOX_STATE_FEATURE: &str = "com.beeper.inbox_state";

/// Whether the server advertises Beeper inbox-state support.
///
/// `unstable_features` is the `/versions` map of feature name to enabled.
pub(crate) fn server_supports_inbox_state(unstable_features: &Value) -> bool {
    unstable_features
        .get(INBOX_STATE_FEATURE)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Parse the `at_ts` (ms since epoch) of a `com.beeper.inbox.done` content.
pub(crate) fn parse_done_at(content: &Value) -> Option<u64> {
    content.get("at_ts").and_then(Value::as_u64)
}

/// Whether a room is archived: it has a done marker and no message newer than
/// it. `latest_event_ts` is the origin timestamp (ms) of the newest message,
/// if known.
pub(crate) fn is_archived(done_at: Option<u64>, latest_event_ts: Option<u64>) -> bool {
    match (done_at, latest_event_ts) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(done), Some(latest)) => latest <= done,
    }
}

/// Path of the `inbox_state` endpoint, relative to the homeserver base URL.
/// User and room IDs are percent-encoded.
pub(crate) fn inbox_state_path(user_id: &str, room_id: &str) -> String {
    format!(
        "/_matrix/client/unstable/com.beeper.inbox/user/{}/rooms/{}/inbox_state",
        encode_path_segment(user_id),
        encode_path_segment(room_id)
    )
}

/// Path of the `batch_archive` endpoint.
pub(crate) const BATCH_ARCHIVE_PATH: &str =
    "/_matrix/client/unstable/com.beeper.inbox/batch_archive";

/// Body for `inbox_state`. `done_at_ts` set archives the chat as of that time;
/// `None` unarchives it. `marked_unread` is sent only when given.
pub(crate) fn inbox_state_body(done_at_ts: Option<u64>, marked_unread: Option<bool>) -> Value {
    let mut body = serde_json::Map::new();
    body.insert(
        "done".to_owned(),
        match done_at_ts {
            Some(at_ts) => json!({ "at_ts": at_ts }),
            None => json!({}),
        },
    );
    if let Some(unread) = marked_unread {
        body.insert("marked_unread".to_owned(), json!(unread));
    }
    Value::Object(body)
}

/// Body for `batch_archive`: archive each room as of `at_ts`.
pub(crate) fn batch_archive_body(room_ids: &[&str], at_ts: u64) -> Value {
    json!({ "rooms": room_ids, "done": { "at_ts": at_ts } })
}

fn encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char);
            }
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_detection() {
        assert!(server_supports_inbox_state(
            &json!({"com.beeper.inbox_state": true})
        ));
        assert!(!server_supports_inbox_state(
            &json!({"com.beeper.inbox_state": false})
        ));
        assert!(!server_supports_inbox_state(&json!({})));
    }

    #[test]
    fn parses_done_marker() {
        assert_eq!(parse_done_at(&json!({"at_ts": 1700})), Some(1700));
        assert_eq!(parse_done_at(&json!({})), None);
        assert_eq!(parse_done_at(&json!({"at_ts": "x"})), None);
    }

    #[test]
    fn newer_message_brings_chat_back() {
        assert!(!is_archived(None, Some(5)));
        assert!(is_archived(Some(10), Some(10)));
        assert!(is_archived(Some(10), Some(3)));
        assert!(!is_archived(Some(10), Some(11)));
        assert!(is_archived(Some(10), None));
    }

    #[test]
    fn builds_requests() {
        assert_eq!(
            inbox_state_path("@a:beeper.com", "!r:beeper.com"),
            "/_matrix/client/unstable/com.beeper.inbox/user/%40a%3Abeeper.com/rooms/%21r%3Abeeper.com/inbox_state"
        );
        assert_eq!(
            inbox_state_body(Some(5), Some(false)),
            json!({"done": {"at_ts": 5}, "marked_unread": false})
        );
        assert_eq!(inbox_state_body(None, None), json!({"done": {}}));
        assert_eq!(
            batch_archive_body(&["!a:x", "!b:x"], 9),
            json!({"rooms": ["!a:x", "!b:x"], "done": {"at_ts": 9}})
        );
    }

    #[test]
    fn protocol_constants() {
        assert_eq!(DONE_EVENT_TYPE, "com.beeper.inbox.done");
        assert!(BATCH_ARCHIVE_PATH.ends_with("/batch_archive"));
    }
}
