//! Keeping [`Room::latest_message`] and [`Room::latest_activity`] in sync with
//! the latest event that the SDK knows of (`matrix_sdk::latest_events`).

use gettextrs::gettext;
use gtk::{prelude::ObjectExt, subclass::prelude::*};
use mandelbrot_bridges::message::{PerMessageProfile, displayed_content};
use matrix_sdk::latest_events::LatestEventValue as SdkLatestEventValue;
use matrix_sdk_ui::timeline::{
    LatestEventValue, LatestEventValueLocalState, Profile, RoomExt, TimelineDetails,
};
use ruma::UserId;
use serde_json::Value as JsonValue;
use tracing::warn;

use super::{
    super::{
        LatestMessage,
        latest_message::{LatestMessageSender, latest_message_text},
    },
    Room, RoomCategory,
};
use crate::{gettext_f, prelude::*, spawn_tokio};

impl Room {
    /// Ask the SDK to keep track of the latest event of this room, if we did
    /// not do it already.
    async fn listen_to_latest_event(&self) {
        if self.listens_to_latest_event.replace(true) {
            return;
        }

        let matrix_room = self.matrix_room().clone();
        let handle = spawn_tokio!(async move {
            let client = matrix_room.client();
            let Some(latest_events) = client.latest_events().await else {
                // There is no event cache.
                return Ok(());
            };
            latest_events
                .listen_to_room(matrix_room.room_id())
                .await
                .map(|_| ())
        });

        if let Err(error) = handle.await.expect("task was not aborted") {
            warn!("Could not listen to the latest event of a room: {error}");
            self.listens_to_latest_event.set(false);
        }
    }

    /// Update the latest message and the latest activity of this room from the
    /// latest event that the SDK knows of.
    pub(in crate::session::room) async fn update_latest_event(&self) {
        if matches!(
            self.category.get(),
            RoomCategory::Left
                | RoomCategory::Outdated
                | RoomCategory::Space
                | RoomCategory::Ignored
        ) {
            self.set_latest_message(None);
            return;
        }

        self.listen_to_latest_event().await;

        // Several updates can be running at the same time, only the last one that
        // was started has the current event.
        let generation = self.latest_event_generation.get().wrapping_add(1);
        self.latest_event_generation.set(generation);

        let matrix_room = self.matrix_room().clone();
        let handle = spawn_tokio!(async move {
            let sdk_value = (*matrix_room).latest_event();
            // The timeline value only has the parts of the event that the SDK knows.
            let content = match &sdk_value {
                SdkLatestEventValue::Remote(event) => {
                    event.raw().get_field::<JsonValue>("content").ok().flatten()
                }
                _ => None,
            };
            let value = RoomExt::latest_event(&matrix_room).await;
            (value, content.unwrap_or_default())
        });
        let (value, raw_content) = handle.await.expect("task was not aborted");

        if self.latest_event_generation.get() != generation {
            return;
        }

        self.handle_latest_event(value, &raw_content);
    }

    /// Handle the given latest event of the SDK.
    fn handle_latest_event(&self, value: LatestEventValue, raw_content: &JsonValue) {
        let message = match value {
            LatestEventValue::None => None,
            LatestEventValue::Remote {
                timestamp,
                sender,
                is_own,
                profile,
                content,
            } => {
                // Bridges can speak for others, and ask to hide an event.
                let is_from_bridge = is_own || self.is_bridge_sender(&sender);
                if is_from_bridge && is_excluded_from_timeline(raw_content) {
                    // Keep what we have.
                    return;
                }
                let relayed = is_from_bridge
                    .then(|| {
                        PerMessageProfile::from_content(displayed_content(
                            raw_content,
                            Some(raw_content),
                        ))
                    })
                    .flatten();

                let is_edit = is_edit(raw_content);
                let timestamp = u64::from(timestamp.get());
                self.set_latest_activity(activity_with_event(
                    self.latest_activity.get(),
                    timestamp,
                    content.counts_as_activity(self.matrix_room().own_user_id()),
                    is_edit,
                ));
                // This is the time of the edit, not the time of the message.
                let timestamp = if is_edit {
                    self.latest_activity.get()
                } else {
                    timestamp
                };

                let name = relayed
                    .as_ref()
                    .and_then(|profile| profile.display_name.clone())
                    .unwrap_or_else(|| display_name(&sender, &profile));
                let has_relayed_name = relayed
                    .as_ref()
                    .is_some_and(|profile| profile.display_name.is_some());

                let sender = if is_own && !has_relayed_name {
                    LatestMessageSender::Own
                } else if self.is_direct.get() {
                    LatestMessageSender::Direct(&name)
                } else {
                    LatestMessageSender::Other(&name)
                };

                latest_message_text(
                    &content,
                    sender,
                    relayed.as_ref().and_then(PerMessageProfile::fallback_name),
                )
                .map(|text| LatestMessage {
                    text,
                    timestamp,
                    has_failed: false,
                })
            }
            LatestEventValue::RemoteInvite {
                inviter,
                inviter_profile,
                ..
            } => inviter.map(|inviter| LatestMessage {
                text: gettext_f(
                    "{user} invited you",
                    &[("user", &display_name(&inviter, &inviter_profile))],
                ),
                // Invites usually have no time, and the SDK uses the current one instead.
                timestamp: 0,
                has_failed: false,
            }),
            LatestEventValue::Local {
                timestamp,
                content,
                state,
                ..
            } => {
                let has_failed = matches!(state, LatestEventValueLocalState::CannotBeSent);
                let text = if has_failed {
                    Some(gettext("Message not sent"))
                } else {
                    latest_message_text(&content, LatestMessageSender::Own, None)
                };
                text.map(|text| LatestMessage {
                    text,
                    timestamp: timestamp.get().into(),
                    has_failed,
                })
            }
        };

        self.set_latest_message(message);
    }

    /// Set the latest message of this room.
    fn set_latest_message(&self, message: Option<LatestMessage>) {
        if *self.latest_message.borrow() == message {
            return;
        }

        self.latest_message.replace(message);
        self.obj().emit_by_name::<()>("latest-message-changed", &[]);
    }
}

/// The name to show for the user with the given profile.
fn display_name(user_id: &UserId, profile: &TimelineDetails<Profile>) -> String {
    if let TimelineDetails::Ready(profile) = profile
        && let Some(name) = profile
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
    {
        name.to_owned()
    } else {
        user_id.localpart().to_owned()
    }
}

/// The latest activity of a room, which sorts the room list, after the latest
/// event of the SDK changed.
///
/// The SDK's latest event includes events that do not count, like notices, and
/// edits, which have the time when the message was edited. These must not move
/// the room.
fn activity_with_event(current: u64, timestamp: u64, counts: bool, is_edit: bool) -> u64 {
    if counts && !is_edit {
        current.max(timestamp)
    } else {
        current
    }
}

/// Whether the given event content is an edit of another event.
fn is_edit(content: &JsonValue) -> bool {
    content
        .pointer("/m.relates_to/rel_type")
        .and_then(JsonValue::as_str)
        == Some("m.replace")
}

/// Whether a bridge asked clients not to show the event with this content.
fn is_excluded_from_timeline(content: &JsonValue) -> bool {
    content
        .get("com.beeper.exclude_from_timeline")
        .and_then(JsonValue::as_bool)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_new_messages_move_a_room() {
        assert_eq!(activity_with_event(0, 5, true, false), 5);
        assert_eq!(activity_with_event(5, 9, true, false), 9);
        // The latest message was redacted, so this is the one before.
        assert_eq!(activity_with_event(5, 3, true, false), 5);
        // An edit.
        assert_eq!(activity_with_event(5, 9, true, true), 5);
        // A notice, or someone else who joined.
        assert_eq!(activity_with_event(5, 9, false, false), 5);
    }

    #[test]
    fn only_replacements_are_edits() {
        assert!(is_edit(&json!({
            "body": "* Hi",
            "m.new_content": { "body": "Hi" },
            "m.relates_to": { "rel_type": "m.replace", "event_id": "$1" },
        })));
        assert!(!is_edit(&json!({
            "body": "Hi",
            "m.relates_to": { "rel_type": "m.thread", "event_id": "$1" },
        })));
        assert!(!is_edit(&json!({ "body": "Hi" })));
    }

    #[test]
    fn name_falls_back_to_the_user_id() {
        let user_id = ruma::user_id!("@alice:example.org");
        assert_eq!(
            display_name(user_id, &TimelineDetails::Unavailable),
            "alice"
        );

        let profile = TimelineDetails::Ready(Profile {
            display_name: Some("Alice Doe".to_owned()),
            ..Default::default()
        });
        assert_eq!(display_name(user_id, &profile), "Alice Doe");
    }
}
