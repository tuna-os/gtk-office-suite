//! Which new events to tell the user about, as their push rules say.

use std::{collections::HashSet, sync::Arc, time::SystemTime};

use matrix_sdk::{
    Client, Room,
    deserialized_responses::RawAnySyncOrStrippedTimelineEvent,
    ruma::{
        events::{AnySyncMessageLikeEvent, AnySyncTimelineEvent, room::message::MessageType},
        push::{Action, Tweak},
    },
    sync::Notification,
};

use crate::{Event, engine::Listener};

/// A new event worth announcing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub room_id: String,
    pub room_name: String,
    /// Empty for an invitation.
    pub sender_name: String,
    pub body: String,
    /// Whether the push rules ask for a sound.
    pub noisy: bool,
}

/// Announces what arrives from now on.
pub(crate) async fn listen(client: &Client, listener: Listener) {
    // What was already there when the app started has had its say.
    let since = SystemTime::UNIX_EPOCH
        .elapsed()
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let invited: Arc<HashSet<_>> = Arc::new(
        client
            .invited_rooms()
            .iter()
            .map(|r| r.room_id().to_owned())
            .collect(),
    );
    client
        .register_notification_handler(move |notification, room, client| {
            let (listener, invited) = (listener.clone(), invited.clone());
            async move {
                // Invitations have no time of their own to compare.
                let stripped = matches!(
                    notification.event,
                    RawAnySyncOrStrippedTimelineEvent::Stripped(_)
                );
                if stripped && invited.contains(room.room_id()) {
                    return;
                }
                if let Some(notice) = notice(&notification, &room, &client, since).await {
                    listener(Event::Notice(notice));
                }
            }
        })
        .await;
}

async fn notice(
    notification: &Notification,
    room: &Room,
    client: &Client,
    since: u64,
) -> Option<Notice> {
    let noisy = notification
        .actions
        .iter()
        .any(|a| matches!(a, Action::SetTweak(Tweak::Sound(_))));
    let room_name = room.display_name().await.ok()?.to_string();
    let (sender_name, body) = match &notification.event {
        RawAnySyncOrStrippedTimelineEvent::Stripped(_) => {
            (String::new(), "Invited you to this room".to_owned())
        }
        RawAnySyncOrStrippedTimelineEvent::Sync(raw) => {
            let event = raw.deserialize().ok()?;
            if u64::from(event.origin_server_ts().get()) < since
                || client.user_id() == Some(event.sender())
            {
                return None;
            }
            let body = match &event {
                AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(m)) => {
                    match &m.as_original()?.content.msgtype {
                        MessageType::Image(_) => "Sent a picture".to_owned(),
                        MessageType::File(_) => "Sent a file".to_owned(),
                        MessageType::Audio(_) => "Sent audio".to_owned(),
                        MessageType::Video(_) => "Sent a video".to_owned(),
                        other => other.body().to_owned(),
                    }
                }
                AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomEncrypted(_)) => {
                    "Sent a message".to_owned()
                }
                other => announcement(&other.event_type().to_string()).to_owned(),
            };
            let sender = room.get_member_no_sync(event.sender()).await.ok().flatten();
            let name = sender
                .as_ref()
                .and_then(|m| m.display_name())
                .unwrap_or_else(|| event.sender().localpart());
            (name.to_owned(), body)
        }
    };
    Some(Notice {
        room_id: room.room_id().to_string(),
        room_name,
        sender_name,
        body,
        noisy,
    })
}

/// What to say of an event that isn't a message.
fn announcement(event_type: &str) -> &'static str {
    match event_type {
        // MSC4075 rings a call; `m.call.invite` is the older way.
        "m.rtc.notification"
        | "org.matrix.msc4075.rtc.notification"
        | "m.call.notify"
        | "org.matrix.msc4075.call.notify"
        | "m.call.invite" => "Started a call",
        _ => "Something happened",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ringing_call_says_so() {
        assert_eq!(
            announcement("org.matrix.msc4075.rtc.notification"),
            "Started a call"
        );
        assert_eq!(announcement("m.call.invite"), "Started a call");
        assert_eq!(announcement("m.sticker"), "Something happened");
    }
}
