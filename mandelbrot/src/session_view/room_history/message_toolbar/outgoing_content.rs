//! Sending of composed messages and attachments.
//!
//! This module holds the logic that turns composer output into events sent
//! through the SDK, independently of the [`MessageToolbar`] widget. The widget
//! only decides when to send and how to report a failure to the user.
//!
//! [`MessageToolbar`]: super::MessageToolbar

use mandelbrot_bridges::image_pack::sticker_relation;
use matrix_sdk::{
    attachment::{AttachmentInfo, Thumbnail},
    room::{
        edit::EditedContent,
        reply::{EnforceThread, Reply},
    },
};
use matrix_sdk_ui::timeline::{AttachmentConfig, AttachmentSource};
use ruma::{
    OwnedEventId,
    events::{
        Mentions,
        room::message::{
            AddMentions, ReplyWithinThread, RoomMessageEventContentWithoutRelation,
            TextMessageEventContent,
        },
        sticker::StickerEventContent,
    },
};
use tracing::error;

use super::composer_state::RelationInfo;
use crate::{session::Timeline, spawn_tokio};

/// The kind of message that failed to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SendFailure {
    /// A reply to another event.
    Reply,
    /// An edit of an existing event.
    Edit,
    /// A new message without relation.
    Message,
}

/// Send the given message content to the given timeline.
///
/// The relation determines whether this is a reply, an edit, or a plain
/// message. The error is logged here; the returned [`SendFailure`] lets the
/// caller pick the message to show to the user.
pub(super) async fn send_message(
    timeline: &Timeline,
    content: RoomMessageEventContentWithoutRelation,
    relation: Option<RelationInfo>,
) -> Result<(), SendFailure> {
    let matrix_timeline = timeline.matrix_timeline();

    match relation {
        Some(RelationInfo::Reply(message_event)) => {
            let event_id = message_event.event_id();

            let handle =
                spawn_tokio!(async move { matrix_timeline.send_reply(content, event_id).await });

            handle
                .await
                .expect("task was not aborted")
                .map(|_| ())
                .map_err(|error| {
                    error!("Could not send reply: {error}");
                    SendFailure::Reply
                })
        }
        Some(RelationInfo::Edit(event_id)) => {
            let matrix_room = timeline.room().matrix_room().clone();
            let handle = spawn_tokio!(async move {
                let full_content = matrix_room
                    .make_edit_event(&event_id, EditedContent::RoomMessage(content))
                    .await
                    .map_err(matrix_sdk_ui::timeline::EditError::from)?;
                let send_queue = matrix_room.send_queue();
                send_queue.send(full_content).await?;
                Ok::<(), matrix_sdk_ui::timeline::Error>(())
            });

            handle.await.unwrap().map_err(|error| {
                error!("Could not send edit: {error}");
                SendFailure::Edit
            })
        }
        _ => {
            let handle = spawn_tokio!(async move {
                matrix_timeline
                    .send(content.with_relation(None).into())
                    .await
            });

            handle.await.unwrap().map(|_| ()).map_err(|error| {
                error!("Could not send message: {error}");
                SendFailure::Message
            })
        }
    }
}

/// Send the given sticker to the given timeline, as a reply if `reply_to` is
/// set.
///
/// The timeline adds the thread relation of a sticker that is not a reply.
pub(super) async fn send_sticker(
    timeline: &Timeline,
    mut content: StickerEventContent,
    reply_to: Option<OwnedEventId>,
) -> Result<(), ()> {
    let matrix_timeline = timeline.matrix_timeline();
    let matrix_room = timeline.room().matrix_room().clone();
    let enforce_thread = if timeline.is_thread() {
        EnforceThread::Threaded(ReplyWithinThread::Yes)
    } else {
        EnforceThread::MaybeThreaded
    };

    let handle = spawn_tokio!(async move {
        let mut mentions = Mentions::new();
        if let Some(event_id) = reply_to {
            // The SDK only builds replies for messages, so take the relation
            // and the mentions of an empty one.
            let reply = matrix_room
                .make_reply_event(
                    RoomMessageEventContentWithoutRelation::text_plain(""),
                    Reply {
                        event_id,
                        enforce_thread,
                        add_mentions: AddMentions::Yes,
                    },
                )
                .await?;
            content.relates_to = sticker_relation(reply.relates_to);
            mentions = reply.mentions.unwrap_or_default();
        }

        // The sticker type has no field for the mentions.
        let extra = serde_json::Map::from_iter([(
            "m.mentions".to_owned(),
            serde_json::to_value(mentions)?,
        )]);
        matrix_timeline
            .send_with_extra_content(content.into(), Some(extra))
            .await?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    });

    handle
        .await
        .expect("task was not aborted")
        .map_err(|error| error!("Could not send sticker: {error}"))
}

/// Send the attachment with the given data to the given timeline.
pub(super) async fn send_attachment(
    timeline: &Timeline,
    source: AttachmentSource,
    mime: mime::Mime,
    info: AttachmentInfo,
    thumbnail: Option<Thumbnail>,
    caption: Option<TextMessageEventContent>,
) -> Result<(), ()> {
    let config = AttachmentConfig {
        info: Some(info),
        thumbnail,
        // Like for text messages, always set the mentions with a caption, to
        // avoid triggering legacy push rules.
        mentions: caption.as_ref().map(|_| Mentions::new()),
        caption,
        ..Default::default()
    };

    let matrix_timeline = timeline.matrix_timeline();

    let handle = spawn_tokio!(async move {
        matrix_timeline
            .send_attachment(source, mime, config)
            .use_send_queue()
            .await
    });

    handle.await.unwrap().map_err(|error| {
        error!("Could not send file: {error}");
    })
}

#[cfg(test)]
mod tests {
    use ruma::{EventId, event_id};

    use super::*;
    use crate::{
        session::{
            Room,
            pinned_events_tests::{Server, event_ids, session_and_room, wait_until},
        },
        session_view::room_history::must_show_sent_message,
        utils::LoadingState,
    };

    /// Open the history around the given event, like from an opened room.
    async fn open_history(room: &Room, event_id: &EventId) -> Timeline {
        let live_timeline = room.live_timeline();
        // Timelines are preloaded one at a time, so don't wait for the rooms of
        // other tests.
        live_timeline.connect_preload_notify(|timeline| timeline.set_preload(false));
        wait_until("the live timeline is loaded", || {
            live_timeline.state() == LoadingState::Ready
        })
        .await;

        Timeline::focused_on(room, event_id)
    }

    /// Send a message composed while the given timeline is displayed, and check
    /// that it is a plain message of the room that the user will see.
    async fn assert_sent_in_the_room(displayed: &Timeline, server: &Server) {
        let sent_to = displayed.composer_timeline();
        let content = RoomMessageEventContentWithoutRelation::text_plain("Hello");
        assert_eq!(send_message(&sent_to, content, None).await, Ok(()));

        wait_until("the message is sent", || {
            event_ids(&sent_to).contains(&"$sent-1".to_owned())
        })
        .await;
        let sent = server.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["body"], "Hello");
        assert_eq!(sent[0].get("m.relates_to"), None);

        // The displayed timeline doesn't get it, so it must be replaced.
        assert!(!event_ids(displayed).contains(&"$sent-1".to_owned()));
        assert!(must_show_sent_message(displayed, &sent_to));
        assert!(!must_show_sent_message(&sent_to, &sent_to));
    }

    #[gtk::test]
    async fn send_while_the_history_around_an_event_is_loading() {
        let server = Server::default();
        let (_session, room) = session_and_room(&server).await;

        let timeline = open_history(&room, event_id!("$slow")).await;
        assert_sent_in_the_room(&timeline, &server).await;
        assert_eq!(timeline.state(), LoadingState::Initial);
    }

    #[gtk::test]
    async fn send_from_the_history_around_a_thread_reply() {
        let server = Server::default();
        let (_session, room) = session_and_room(&server).await;

        let timeline = open_history(&room, event_id!("$thread-reply")).await;
        wait_until("the history is loaded", || {
            timeline.state() == LoadingState::Ready
        })
        .await;
        assert_sent_in_the_room(&timeline, &server).await;
    }

    #[gtk::test]
    async fn a_thread_keeps_its_own_messages() {
        let server = Server::default();
        let (_session, room) = session_and_room(&server).await;

        let timeline = Timeline::with_thread_root(&room, event_id!("$thread-root"));
        assert_eq!(timeline.composer_timeline(), timeline);

        // A message sent in another timeline doesn't replace it.
        assert!(!must_show_sent_message(&timeline, &room.live_timeline()));
    }
}
