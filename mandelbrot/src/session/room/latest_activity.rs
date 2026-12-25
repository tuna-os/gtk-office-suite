//! The latest activity of a room, from the SDK's latest events and event
//! cache.
//!
//! The room lists are ordered by this timestamp.
//!
//! The SDK's [`LatestEventValue`] cannot be used as it is: it also picks
//! notices, polls, call events, edits and local echoes, which do not move a
//! room up. When the value does not count, the newest event that does is
//! looked up in the event cache.

use matrix_sdk::{
    Room as MatrixRoom, deserialized_responses::TimelineEvent, latest_events::LatestEventValue,
};
use ruma::{
    UserId,
    events::{
        AnySyncMessageLikeEvent, AnySyncStateEvent, AnySyncTimelineEvent, SyncMessageLikeEvent,
        SyncStateEvent,
        room::{
            member::MembershipChange,
            message::{MessageType, Relation},
        },
    },
};
use tracing::warn;

/// The timestamp of the given event, if it counts as activity in a room.
///
/// Messages other than notices and edits, stickers, and changes of our own
/// membership towards joining the room count.
fn activity_timestamp(event: &TimelineEvent, own_user_id: &UserId) -> Option<u64> {
    let counts = match event.raw().deserialize().ok()? {
        AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(
            SyncMessageLikeEvent::Original(message),
        )) => {
            !matches!(message.content.msgtype, MessageType::Notice(_))
                && !matches!(message.content.relates_to, Some(Relation::Replacement(_)))
        }
        AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::Sticker(
            SyncMessageLikeEvent::Original(_),
        )) => true,
        AnySyncTimelineEvent::State(AnySyncStateEvent::RoomMember(member)) => {
            member.state_key() == own_user_id
                && match member {
                    SyncStateEvent::Original(member) => matches!(
                        member.membership_change(),
                        MembershipChange::Joined
                            | MembershipChange::Unbanned
                            | MembershipChange::Invited
                            | MembershipChange::InvitationAccepted
                            | MembershipChange::KnockAccepted
                            | MembershipChange::Knocked
                    ),
                    // We cannot know what a redacted change was.
                    SyncStateEvent::Redacted(_) => true,
                }
        }
        _ => false,
    };

    counts
        .then(|| event.timestamp())
        .flatten()
        .map(|ts| ts.get().into())
}

/// The timestamp of the latest activity that is known for the given room.
///
/// `latest_event` is the SDK's latest event of the room, if the caller has it.
///
/// Returns `None` if no activity is known.
pub(super) async fn latest_activity(
    matrix_room: &MatrixRoom,
    latest_event: Option<&LatestEventValue>,
) -> Option<u64> {
    let client = matrix_room.client();
    let own_user_id = client.user_id()?;

    // Invites and local echoes never counted, only events of the room do.
    let from_latest_event = match latest_event {
        Some(LatestEventValue::Remote(event)) => activity_timestamp(event, own_user_id),
        _ => None,
    };

    let from_cache = async {
        let Some(event_cache) = client.event_cache() else {
            return Ok(None);
        };
        let (room_cache, _drop_handles) = event_cache.room(matrix_room.room_id()).await?;
        room_cache
            .rfind_map_event_in_memory_by(|event| activity_timestamp(event, own_user_id))
            .await
    }
    .await
    .unwrap_or_else(|error: matrix_sdk::event_cache::EventCacheError| {
        warn!("Could not look up the latest activity in the event cache: {error}");
        None
    });

    from_latest_event.max(from_cache)
}

#[cfg(test)]
mod tests {
    use ruma::{serde::Raw, user_id};
    use serde_json::{Value, json};

    use super::*;

    const OWN: &str = "@me:example.org";
    const OTHER: &str = "@other:example.org";

    fn event(ts: u64, event_type: &str, content: &Value, state_key: Option<&str>) -> TimelineEvent {
        let mut event = json!({
            "event_id": format!("$event{ts}"),
            "sender": OTHER,
            "origin_server_ts": ts,
            "type": event_type,
            "content": content,
        });
        if let Some(state_key) = state_key {
            event["state_key"] = state_key.into();
        }
        TimelineEvent::from_plaintext(Raw::new(&event).expect("event serializes").cast_unchecked())
    }

    fn message(ts: u64, msgtype: &str) -> TimelineEvent {
        event(
            ts,
            "m.room.message",
            &json!({ "msgtype": msgtype, "body": "hello" }),
            None,
        )
    }

    fn edit(ts: u64) -> TimelineEvent {
        event(
            ts,
            "m.room.message",
            &json!({
                "msgtype": "m.text",
                "body": "* hi",
                "m.new_content": { "msgtype": "m.text", "body": "hi" },
                "m.relates_to": { "rel_type": "m.replace", "event_id": "$event1" },
            }),
            None,
        )
    }

    fn member(ts: u64, user: &str, membership: &str) -> TimelineEvent {
        event(
            ts,
            "m.room.member",
            &json!({ "membership": membership }),
            Some(user),
        )
    }

    fn sticker(ts: u64) -> TimelineEvent {
        event(
            ts,
            "m.sticker",
            &json!({ "body": "hi", "url": "mxc://example.org/a", "info": {} }),
            None,
        )
    }

    /// The activity of a room whose events are given oldest first.
    fn activity(events: &[TimelineEvent]) -> u64 {
        let own_user_id = user_id!("@me:example.org");
        events
            .iter()
            .rev()
            .find_map(|event| activity_timestamp(event, own_user_id))
            .unwrap_or_default()
    }

    #[test]
    fn room_ordering_is_unchanged() {
        // Each room has a later event that the SDK would pick but that never
        // moved a room up.
        let poll = event(
            90,
            "org.matrix.msc3381.poll.start",
            &json!({
                "org.matrix.msc3381.poll.start": {
                    "question": { "org.matrix.msc1767.text": "?" },
                    "answers": [{ "id": "a", "org.matrix.msc1767.text": "a" }],
                },
            }),
            None,
        );
        let rooms = [
            (
                "notice",
                vec![message(10, "m.text"), message(80, "m.notice")],
            ),
            ("poll", vec![message(20, "m.text"), poll]),
            ("edit", vec![message(30, "m.text"), edit(70)]),
            ("sticker", vec![sticker(40)]),
            ("joined", vec![member(50, OWN, "join")]),
            (
                "other joined",
                vec![message(5, "m.text"), member(60, OTHER, "join")],
            ),
            (
                "left",
                vec![message(6, "m.text"), member(100, OWN, "leave")],
            ),
        ];

        let mut order = rooms
            .iter()
            .map(|(name, events)| (activity(events), *name))
            .collect::<Vec<_>>();
        order.sort_by(|a, b| b.cmp(a));

        assert_eq!(
            order,
            [
                (50, "joined"),
                (40, "sticker"),
                (30, "edit"),
                (20, "poll"),
                (10, "notice"),
                (6, "left"),
                (5, "other joined"),
            ]
        );
    }

    #[test]
    fn own_membership_towards_joining_counts() {
        let own_user_id = user_id!("@me:example.org");

        for membership in ["join", "invite", "knock"] {
            let event = member(1, OWN, membership);
            assert_eq!(
                activity_timestamp(&event, own_user_id),
                Some(1),
                "{membership}"
            );
        }
        for event in [member(1, OWN, "ban"), member(1, OTHER, "invite")] {
            assert_eq!(activity_timestamp(&event, own_user_id), None);
        }
    }

    #[test]
    fn redactions_and_undecrypted_events_do_not_count() {
        let own_user_id = user_id!("@me:example.org");
        let redacted = event(1, "m.room.message", &json!({}), None);
        let encrypted = event(
            1,
            "m.room.encrypted",
            &json!({ "algorithm": "m.megolm.v1.aes-sha2", "ciphertext": "a", "session_id": "b" }),
            None,
        );

        assert_eq!(activity_timestamp(&redacted, own_user_id), None);
        assert_eq!(activity_timestamp(&encrypted, own_user_id), None);
    }
}
