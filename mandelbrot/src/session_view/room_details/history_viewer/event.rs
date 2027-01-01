use gtk::{glib, prelude::*, subclass::prelude::*};
use mandelbrot_bridges::floe::with_floe_hashes;
use matrix_sdk::deserialized_responses::TimelineEvent;
use ruma::{
    OwnedEventId,
    events::{
        AnySyncMessageLikeEvent, AnySyncTimelineEvent, SyncMessageLikeEvent,
        room::message::{MessageType, OriginalSyncRoomMessageEvent, Relation},
    },
    serde::Raw,
};

use crate::{
    session::Room,
    utils::matrix::{
        MediaMessage, VisualMediaMessage, failed_message::without_invalid_thumbnail,
        timestamp_to_date,
    },
};

/// The types of events that can be displayed in the history viewers.
#[derive(Default, Debug, Copy, Clone, PartialEq, Eq, glib::Enum)]
#[enum_type(name = "HistoryViewerEventType")]
pub enum HistoryViewerEventType {
    /// A file.
    #[default]
    File,
    /// An image or a video.
    Media,
    /// An audio file.
    Audio,
}

impl HistoryViewerEventType {
    fn with_msgtype(msgtype: &MessageType) -> Option<Self> {
        let event_type = match msgtype {
            MessageType::Audio(_) => Self::Audio,
            MessageType::File(_) => Self::File,
            MessageType::Image(_) | MessageType::Video(_) => Self::Media,
            _ => return None,
        };

        Some(event_type)
    }
}

mod imp {
    use std::cell::{Cell, OnceCell};

    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::HistoryViewerEvent)]
    pub struct HistoryViewerEvent {
        /// The room containing this event.
        #[property(get, construct_only)]
        room: glib::WeakRef<Room>,
        /// The Matrix event.
        matrix_event: OnceCell<OriginalSyncRoomMessageEvent>,
        /// The type of the event.
        #[property(get, construct_only, builder(HistoryViewerEventType::default()))]
        event_type: Cell<HistoryViewerEventType>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for HistoryViewerEvent {
        const NAME: &'static str = "HistoryViewerEvent";
        type Type = super::HistoryViewerEvent;
    }

    #[glib::derived_properties]
    impl ObjectImpl for HistoryViewerEvent {}

    impl HistoryViewerEvent {
        /// Set the Matrix event.
        pub(super) fn set_matrix_event(&self, event: OriginalSyncRoomMessageEvent) {
            self.matrix_event
                .set(event)
                .expect("Matrix event should be uninitialized");
        }

        /// The Matrix event.
        pub(super) fn matrix_event(&self) -> &OriginalSyncRoomMessageEvent {
            self.matrix_event
                .get()
                .expect("Matrix event should be initialized")
        }
    }
}

glib::wrapper! {
    /// An event in the history viewer's timeline.
    pub struct HistoryViewerEvent(ObjectSubclass<imp::HistoryViewerEvent>);
}

impl HistoryViewerEvent {
    /// Constructs a new `HistoryViewerEvent` with the given event, if it is
    /// viewable in one of the history viewers.
    pub fn try_new(room: &Room, event: &TimelineEvent) -> Option<Self> {
        let (message_event, event_type) = viewable_message(event.raw())?;

        let obj = glib::Object::builder::<Self>()
            .property("room", room)
            .property("event-type", event_type)
            .build();
        obj.imp().set_matrix_event(message_event);

        Some(obj)
    }

    /// The Matrix event.
    pub(crate) fn matrix_event(&self) -> &OriginalSyncRoomMessageEvent {
        self.imp().matrix_event()
    }

    /// The event ID of the inner event.
    pub(crate) fn event_id(&self) -> OwnedEventId {
        self.matrix_event().event_id.clone()
    }

    /// The timestamp of this event, as a `GDateTime`.
    pub(crate) fn timestamp(&self) -> glib::DateTime {
        timestamp_to_date(self.matrix_event().origin_server_ts)
    }

    /// The media message content of this event.
    pub(crate) fn media_message(&self) -> MediaMessage {
        MediaMessage::from_message(&self.matrix_event().content.msgtype)
            .expect("HistoryViewerEvents are all media messages")
    }

    /// The visual media message of this event, if any.
    pub(crate) fn visual_media_message(&self) -> Option<VisualMediaMessage> {
        VisualMediaMessage::from_message(&self.matrix_event().content.msgtype)
    }
}

/// The message of the given event and the history viewer that shows it, if
/// any.
fn viewable_message(
    raw: &Raw<AnySyncTimelineEvent>,
) -> Option<(OriginalSyncRoomMessageEvent, HistoryViewerEventType)> {
    let Ok(AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(
        SyncMessageLikeEvent::Original(mut message_event),
    ))) = raw.deserialize().or_else(|error| {
        // A bridge's FLOE file without its hash, or an invalid thumbnail that
        // can be done without.
        with_floe_hashes(raw)
            .or_else(|| without_invalid_thumbnail(raw))
            .map_or(Err(error), |raw| raw.deserialize())
    })
    else {
        return None;
    };

    // Filter out edits, they should be bundled with the original event.
    if matches!(
        message_event.content.relates_to,
        Some(Relation::Replacement(_))
    ) {
        return None;
    }

    // Apply bundled edit.
    if let Some(Relation::Replacement(replacement)) = message_event
        .unsigned
        .relations
        .replace
        .as_ref()
        .and_then(|e| e.content.relates_to.as_ref())
    {
        message_event
            .content
            .apply_replacement(replacement.new_content.clone());
    }

    let event_type = HistoryViewerEventType::with_msgtype(&message_event.content.msgtype)?;

    Some((message_event, event_type))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_broken_thumbnail_does_not_hide_a_file_from_the_history_viewer() {
        let key = json!({
            "kty": "oct",
            "key_ops": ["encrypt", "decrypt"],
            "alg": "A256CTR",
            "k": "qcHVMSgYg-71CauWBezXI5qkaRb0LuIy-Wx5kIaHMIA",
            "ext": true
        });
        let thumbnail = json!({
            "url": "mxc://example.org/thumbnail",
            "key": key,
            "iv": "X85+XgHN+HEAAAAAAAAAAA",
            "v": "v2"
        });
        let mut file = thumbnail.clone();
        file["hashes"] = json!({ "sha256": "5qG4fFnbbVdlAB1Q72JDKwCagV6Dbkx9uds4rSak37c" });
        let event = json!({
            "type": "m.room.message",
            "event_id": "$event:example.org",
            "sender": "@alice:example.org",
            "origin_server_ts": 1,
            "content": {
                "msgtype": "m.file",
                "body": "notes.pdf",
                "file": file,
                "info": { "thumbnail_file": thumbnail },
            },
        });
        let raw = Raw::from_json_string(event.to_string()).unwrap();

        let (_, event_type) = viewable_message(&raw).expect("the file should be listed");
        assert_eq!(event_type, HistoryViewerEventType::File);
    }
}
