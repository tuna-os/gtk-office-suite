use mandelbrot_bridges::message::{TRANSCRIPTION_EVENT_TYPE, VIEW_LIMITED_EVENT_TYPE};
use matrix_sdk_ui::timeline::default_event_filter;
use ruma::{
    UserId,
    events::{
        AnySyncMessageLikeEvent, AnySyncStateEvent, AnySyncTimelineEvent, SyncMessageLikeEvent,
        SyncStateEvent, room::message::MessageType,
    },
    room_version_rules::RoomVersionRules,
};

/// Whether the given event should be shown in the timeline.
pub(crate) fn show_in_timeline(
    any: &AnySyncTimelineEvent,
    rules: &RoomVersionRules,
    own_user_id: &UserId,
) -> bool {
    // Bridges' annotations of other events. They are hidden, but go through
    // the timeline so the ones in loaded history are seen too. The SDK's
    // default filter drops every custom event type, so check them first.
    if let AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::_Custom(_)) = any {
        let event_type = any.event_type().to_string();
        return event_type == TRANSCRIPTION_EVENT_TYPE || event_type == VIEW_LIMITED_EVENT_TYPE;
    }

    // Make sure we do not show events that cannot be shown.
    if !default_event_filter(any, rules) {
        return false;
    }

    // Only show events we want.
    match any {
        AnySyncTimelineEvent::MessageLike(msg) => match msg {
            AnySyncMessageLikeEvent::RoomMessage(SyncMessageLikeEvent::Original(ev)) => {
                matches!(
                    ev.content.msgtype,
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
            AnySyncMessageLikeEvent::Sticker(SyncMessageLikeEvent::Original(_))
            | AnySyncMessageLikeEvent::RoomEncrypted(SyncMessageLikeEvent::Original(_)) => true,
            AnySyncMessageLikeEvent::RtcNotification(SyncMessageLikeEvent::Original(ev)) => {
                ev.sender == own_user_id
                    || ev.content.mentions.as_ref().is_some_and(|mentions| {
                        mentions.room || mentions.user_ids.contains(own_user_id)
                    })
            }
            _ => false,
        },
        AnySyncTimelineEvent::State(AnySyncStateEvent::RoomMember(SyncStateEvent::Original(
            member_event,
        ))) => {
            // Do not show member events if the content that we support has not
            // changed. This avoids duplicate "user has joined" events in the
            // timeline which are confusing and wrong.
            !member_event
                .unsigned
                .prev_content
                .as_ref()
                .is_some_and(|prev_content| {
                    prev_content.membership == member_event.content.membership
                        && prev_content.displayname == member_event.content.displayname
                        && prev_content.avatar_url == member_event.content.avatar_url
                })
        }
        AnySyncTimelineEvent::State(state) => matches!(
            state,
            AnySyncStateEvent::RoomMember(_)
                | AnySyncStateEvent::RoomCreate(_)
                | AnySyncStateEvent::RoomEncryption(_)
                | AnySyncStateEvent::RoomThirdPartyInvite(_)
                | AnySyncStateEvent::BeaconInfo(_)
        ),
    }
}

#[cfg(test)]
mod tests {
    use ruma::{room_version_rules::RoomVersionRules, user_id};
    use serde_json::json;

    use super::*;

    #[test]
    fn beacon_info_state_event_is_shown_in_timeline() {
        let own_user = user_id!("@user:example.org");
        let rules = RoomVersionRules::V10;
        let event: AnySyncTimelineEvent = serde_json::from_value(json!({
            "event_id": "$beacon_info:example.org",
            "origin_server_ts": 1_700_000_000_000u64,
            "sender": "@alice:example.org",
            "type": "org.matrix.msc3672.beacon_info",
            "state_key": "@alice:example.org",
            "content": {
                "live": true,
                "timeout": 600_000,
                "org.matrix.msc3488.ts": 1_700_000_000_000u64,
                "org.matrix.msc3488.asset": { "type": "m.self" }
            }
        }))
        .unwrap();

        assert!(show_in_timeline(&event, &rules, own_user));
    }

    #[test]
    fn beacon_update_event_is_not_shown_standalone_in_timeline() {
        let own_user = user_id!("@user:example.org");
        let rules = RoomVersionRules::V10;
        let event: AnySyncTimelineEvent = serde_json::from_value(json!({
            "event_id": "$beacon_1:example.org",
            "origin_server_ts": 1_700_000_001_000u64,
            "sender": "@alice:example.org",
            "type": "org.matrix.msc3672.beacon",
            "content": {
                "m.relates_to": {
                    "rel_type": "m.reference",
                    "event_id": "$beacon_info:example.org"
                },
                "org.matrix.msc3488.location": {
                    "uri": "geo:51.5008,-0.1247"
                },
                "org.matrix.msc3488.ts": 1_700_000_001_000u64
            }
        }))
        .unwrap();

        assert!(!show_in_timeline(&event, &rules, own_user));
    }
}
