//! Fallback handling for `m.room.message` events that failed SDK
//! deserialization (#2853).
//!
//! When an `m.room.message` event includes an [`EncryptedFile`] without its
//! required `hashes` field (for example on `file` or `info.thumbnail_file`),
//! Ruma rejects the event in `AnySyncTimelineEvent::deserialize()`. With
//! `.add_failed_to_parse(true)` on the timeline builder, `matrix-sdk-ui` keeps
//! the event as `FailedToParseMessageLike` with its raw JSON intact instead of
//! silently dropping it.
//!
//! This module filters out failed-to-parse events that do not belong in the
//! visible timeline, recovers a [`RoomMessageEventContent`] when only an
//! optional `info.thumbnail_file` is invalid, and extracts a plain-text
//! fallback body otherwise.

use mandelbrot_bridges::floe::read_floe_content;
use ruma::{
    events::{
        AnySyncTimelineEvent, MessageLikeEventType,
        room::{
            EncryptedFile,
            message::{MessageType, RoomMessageEventContent},
        },
    },
    serde::Raw,
};
use serde_json::Value;

/// Message types (`msgtype`) that Mandelbrot renders in timelines, matching
/// `show_in_timeline`.
const DISPLAYABLE_MSGTYPES: &[&str] = &[
    "m.audio",
    "m.emote",
    "m.file",
    "m.image",
    "m.location",
    "m.notice",
    "m.server_notice",
    "m.text",
    "m.video",
];

fn is_displayable_msgtype(msgtype: &MessageType) -> bool {
    matches!(
        msgtype,
        MessageType::Audio(_)
            | MessageType::Emote(_)
            | MessageType::File(_)
            | MessageType::Image(_)
            | MessageType::Location(_)
            | MessageType::Notice(_)
            | MessageType::ServerNotice(_)
            | MessageType::Text(_)
            | MessageType::Video(_)
    )
}

/// Whether a failed-to-parse message-like event should be shown in the
/// timeline instead of being hidden.
///
/// Media that only Mandelbrot can read (FLOE) is shown, stickers included. A
/// reply in a thread is only shown in its thread.
pub(crate) fn should_show_failed_message(
    event_type: &MessageLikeEventType,
    raw: Option<&Raw<AnySyncTimelineEvent>>,
    is_thread_timeline: bool,
) -> bool {
    let is_floe = raw.and_then(read_floe_content).is_some();
    if !is_floe && *event_type != MessageLikeEventType::RoomMessage {
        return false;
    }

    let Some(content) = raw.and_then(|r| r.get_field::<Value>("content").ok().flatten()) else {
        return true;
    };

    if let Some(relates_to) = content.get("m.relates_to").and_then(Value::as_object) {
        let rel_type = relates_to.get("rel_type").and_then(Value::as_str);
        if rel_type == Some("m.replace") {
            return false;
        }
        if !is_thread_timeline && rel_type == Some("m.thread") {
            return false;
        }
    }

    if let Some(msgtype) = content.get("msgtype").and_then(Value::as_str)
        && !DISPLAYABLE_MSGTYPES.contains(&msgtype)
    {
        return false;
    }

    true
}

/// The given event without its `content.info.thumbnail_file`, if that file is
/// invalid (for example missing `hashes`).
///
/// Returns `None` if there is nothing to remove.
pub(crate) fn without_invalid_thumbnail(
    raw: &Raw<AnySyncTimelineEvent>,
) -> Option<Raw<AnySyncTimelineEvent>> {
    let mut event = raw.deserialize_as_unchecked::<Value>().ok()?;
    let info = event.get_mut("content")?.get_mut("info")?.as_object_mut()?;
    let thumbnail_file = info.get("thumbnail_file").filter(|v| !v.is_null())?;
    if serde_json::from_value::<EncryptedFile>(thumbnail_file.clone()).is_ok() {
        return None;
    }
    info.remove("thumbnail_file");

    serde_json::value::to_raw_value(&event)
        .ok()
        .map(Raw::from_json)
}

/// Try to recover a [`RoomMessageEventContent`] when deserialization only
/// failed because `content.info.thumbnail_file` is invalid.
pub(crate) fn recover_failed_message(
    raw: &Raw<AnySyncTimelineEvent>,
) -> Option<RoomMessageEventContent> {
    let content = without_invalid_thumbnail(raw)?
        .get_field::<Value>("content")
        .ok()
        .flatten()?;
    let parsed = serde_json::from_value::<RoomMessageEventContent>(content).ok()?;
    is_displayable_msgtype(&parsed.msgtype).then_some(parsed)
}

/// Whether a failed-to-parse message that is shown in the timeline counts as
/// unread: like other messages, unless it is a notice.
pub(crate) fn failed_message_counts_as_unread(raw: Option<&Raw<AnySyncTimelineEvent>>) -> bool {
    raw.and_then(|raw| raw.get_field::<Value>("content").ok().flatten())
        .is_none_or(|content| content["msgtype"] != "m.notice")
}

/// Extract a non-empty plain-text fallback `body` from a failed-to-parse
/// `m.room.message` event.
pub(crate) fn fallback_body(raw: &Raw<AnySyncTimelineEvent>) -> Option<String> {
    let content = raw.get_field::<Value>("content").ok().flatten()?;
    let body = content.get("body")?.as_str()?.trim();
    (!body.is_empty()).then(|| body.to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn encrypted_file_without_hashes() -> Value {
        json!({
            "url": "mxc://example.org/encrypted",
            "key": {
                "kty": "oct",
                "key_ops": ["encrypt", "decrypt"],
                "alg": "A256CTR",
                "k": "qcHVMSgYg-71CauWBezXI5qkaRb0LuIy-Wx5kIaHMIA",
                "ext": true
            },
            "iv": "X85+XgHN+HEAAAAAAAAAAA",
            "v": "v2"
        })
    }

    fn valid_encrypted_file() -> Value {
        let mut file = encrypted_file_without_hashes();
        file.as_object_mut().unwrap().insert(
            "hashes".to_owned(),
            json!({ "sha256": "5qG4fFnbbVdlAB1Q72JDKwCagV6Dbkx9uds4rSak37c" }),
        );
        file
    }

    fn raw_message_event(content: &Value) -> Raw<AnySyncTimelineEvent> {
        let event = json!({
            "type": "m.room.message",
            "event_id": "$event:example.org",
            "sender": "@bridge_bot:example.org",
            "origin_server_ts": 1_700_000_000_000_u64,
            "content": content,
        });
        Raw::from_json_string(event.to_string()).unwrap()
    }

    #[test]
    fn missing_hashes_in_file_causes_sdk_deserialization_failure_and_fallback() {
        let raw = raw_message_event(&json!({
            "msgtype": "m.image",
            "body": "photo.jpg",
            "file": encrypted_file_without_hashes(),
        }));

        let err = raw.deserialize().unwrap_err();
        assert!(err.to_string().contains("missing field `hashes`"), "{err}");

        // Adding hashes back lets Ruma deserialize the event, proving only the
        // missing `hashes` field triggers the failure.
        let valid_raw = raw_message_event(&json!({
            "msgtype": "m.image",
            "body": "photo.jpg",
            "file": valid_encrypted_file(),
        }));
        assert!(valid_raw.deserialize().is_ok());

        assert!(should_show_failed_message(
            &MessageLikeEventType::RoomMessage,
            Some(&raw),
            false,
        ));
        assert!(recover_failed_message(&raw).is_none());
        assert_eq!(fallback_body(&raw).as_deref(), Some("photo.jpg"));
    }

    #[test]
    fn missing_hashes_in_thumbnail_file_recovers_message() {
        let raw = raw_message_event(&json!({
            "msgtype": "m.image",
            "body": "photo.jpg",
            "file": valid_encrypted_file(),
            "info": {
                "mimetype": "image/jpeg",
                "w": 640,
                "h": 480,
                "thumbnail_file": encrypted_file_without_hashes(),
            },
        }));

        let err = raw.deserialize().unwrap_err();
        assert!(err.to_string().contains("missing field `hashes`"), "{err}");

        assert!(should_show_failed_message(
            &MessageLikeEventType::RoomMessage,
            Some(&raw),
            false,
        ));

        let Some(recovered) = recover_failed_message(&raw) else {
            panic!("expected message with broken thumbnail_file to recover");
        };
        let MessageType::Image(image) = recovered.msgtype else {
            panic!("expected recovered m.image message");
        };
        assert_eq!(image.body, "photo.jpg");
        assert!(
            image
                .info
                .as_deref()
                .and_then(|info| info.thumbnail_source.as_ref())
                .is_none()
        );
    }

    #[test]
    fn non_message_and_edit_and_thread_failed_events_are_hidden() {
        let plain_failed = raw_message_event(&json!({
            "msgtype": "m.image",
            "body": "photo.jpg",
            "file": encrypted_file_without_hashes(),
        }));
        assert!(!should_show_failed_message(
            &MessageLikeEventType::Reaction,
            Some(&plain_failed),
            false,
        ));

        let edit_failed = raw_message_event(&json!({
            "msgtype": "m.image",
            "body": "* photo.jpg",
            "m.relates_to": {
                "rel_type": "m.replace",
                "event_id": "$orig:example.org",
            },
            "file": encrypted_file_without_hashes(),
        }));
        assert!(!should_show_failed_message(
            &MessageLikeEventType::RoomMessage,
            Some(&edit_failed),
            false,
        ));

        let thread_failed = raw_message_event(&json!({
            "msgtype": "m.image",
            "body": "photo.jpg",
            "m.relates_to": {
                "rel_type": "m.thread",
                "event_id": "$root:example.org",
            },
            "file": encrypted_file_without_hashes(),
        }));
        assert!(!should_show_failed_message(
            &MessageLikeEventType::RoomMessage,
            Some(&thread_failed),
            false,
        ));
        assert!(should_show_failed_message(
            &MessageLikeEventType::RoomMessage,
            Some(&thread_failed),
            true,
        ));

        let unsupported_msgtype = raw_message_event(&json!({
            "msgtype": "m.key.verification.request",
            "body": "verify",
        }));
        assert!(!should_show_failed_message(
            &MessageLikeEventType::RoomMessage,
            Some(&unsupported_msgtype),
            false,
        ));
    }

    #[test]
    fn media_only_mandelbrot_can_read_is_shown() {
        let file = json!({
            "v": "com.beeper.floe.v1",
            "url": "mxc://signal.example.org/photo",
        });
        let mut content = json!({ "body": "sticker", "info": {}, "file": file });
        let sticker = Raw::from_json_string(
            json!({
                "type": "m.sticker",
                "event_id": "$sticker:example.org",
                "sender": "@bridge_bot:example.org",
                "origin_server_ts": 1_700_000_000_000_u64,
                "content": content,
            })
            .to_string(),
        )
        .unwrap();
        assert!(should_show_failed_message(
            &MessageLikeEventType::Sticker,
            Some(&sticker),
            false,
        ));

        content.as_object_mut().unwrap().insert(
            "m.relates_to".to_owned(),
            json!({ "rel_type": "m.thread", "event_id": "$root:example.org" }),
        );
        content["msgtype"] = json!("m.image");
        let in_thread = raw_message_event(&content);
        assert!(!should_show_failed_message(
            &MessageLikeEventType::RoomMessage,
            Some(&in_thread),
            false,
        ));
        assert!(should_show_failed_message(
            &MessageLikeEventType::RoomMessage,
            Some(&in_thread),
            true,
        ));
    }

    #[test]
    fn fallback_body_trims_and_skips_blank() {
        let blank = raw_message_event(&json!({
            "msgtype": "m.image",
            "body": "   \n  ",
            "file": encrypted_file_without_hashes(),
        }));
        assert_eq!(fallback_body(&blank), None);

        let trimmed = raw_message_event(&json!({
            "msgtype": "m.image",
            "body": "  vacation.png  ",
            "file": encrypted_file_without_hashes(),
        }));
        assert_eq!(fallback_body(&trimmed).as_deref(), Some("vacation.png"));
    }
}
