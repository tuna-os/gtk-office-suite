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
    if timeline.wait_until_ready_for_use().await.is_err() {
        error!("Could not initialize the timeline before sending a message");
        let failure = match &relation {
            Some(RelationInfo::Reply(_)) => SendFailure::Reply,
            Some(RelationInfo::Edit(_)) => SendFailure::Edit,
            None => SendFailure::Message,
        };
        return Err(failure);
    }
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
/// The timeline adds the thread relation of a sticker that is not a reply. A
/// reply goes to the send queue of the room, because a thread timeline would
/// replace its relation: the SDK doesn't see that a sticker has one.
pub(super) async fn send_sticker(
    timeline: &Timeline,
    mut content: StickerEventContent,
    reply_to: Option<OwnedEventId>,
) -> Result<(), ()> {
    if timeline.wait_until_ready_for_use().await.is_err() {
        error!("Could not initialize the timeline before sending a sticker");
        return Err(());
    }
    let matrix_timeline = timeline.matrix_timeline();
    let matrix_room = timeline.room().matrix_room().clone();
    let enforce_thread = if timeline.is_thread() {
        EnforceThread::Threaded(ReplyWithinThread::Yes)
    } else {
        EnforceThread::MaybeThreaded
    };

    let handle = spawn_tokio!(async move {
        let mut mentions = Mentions::new();
        let is_reply = reply_to.is_some();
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
        if is_reply {
            matrix_room
                .send_queue()
                .send(content.into())
                .with_extra_content(extra)
                .await?;
        } else {
            matrix_timeline
                .send_with_extra_content(content.into(), Some(extra))
                .await?;
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    });

    handle
        .await
        .expect("task was not aborted")
        .map_err(|error| error!("Could not send sticker: {error}"))
}

/// The caption of an attachment.
#[derive(Debug)]
pub(super) struct Caption {
    /// The text of the caption.
    pub(super) content: TextMessageEventContent,
    /// The users and rooms that it mentions.
    pub(super) mentions: Mentions,
}

/// Send the attachment with the given data to the given timeline.
pub(super) async fn send_attachment(
    timeline: &Timeline,
    source: AttachmentSource,
    mime: mime::Mime,
    info: AttachmentInfo,
    thumbnail: Option<Thumbnail>,
    caption: Option<Caption>,
) -> Result<(), ()> {
    if timeline.wait_until_ready_for_use().await.is_err() {
        error!("Could not initialize the timeline before sending an attachment");
        return Err(());
    }

    // Like for text messages, always set the mentions with a caption, to avoid
    // triggering legacy push rules.
    let (caption, mentions) = caption
        .map(|caption| (caption.content, caption.mentions))
        .unzip();
    let config = AttachmentConfig {
        info: Some(info),
        thumbnail,
        mentions,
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

    /// The live timeline of the room, once it can be sent to.
    async fn live_timeline(room: &Room) -> Timeline {
        let timeline = room.live_timeline();
        // As in `open_history()`.
        timeline.connect_preload_notify(|timeline| timeline.set_preload(false));
        wait_until("the live timeline is loaded", || {
            timeline.state() == LoadingState::Ready
        })
        .await;
        timeline
    }

    /// Send a sticker to the given timeline, and return the content that the
    /// server got.
    async fn sent_sticker(
        timeline: &Timeline,
        server: &Server,
        reply_to: Option<&EventId>,
    ) -> serde_json::Value {
        let content = StickerEventContent::new(
            "A cat".to_owned(),
            Default::default(),
            "mxc://matrix.example/cat".into(),
        );
        let reply_to = reply_to.map(ToOwned::to_owned);
        assert_eq!(send_sticker(timeline, content, reply_to).await, Ok(()));

        wait_until("the sticker is sent", || !server.sent().is_empty()).await;
        let mut sent = server.sent();
        assert_eq!(sent.len(), 1);
        let content = sent.remove(0);
        assert_eq!(content["body"], "A cat");
        assert_eq!(content["url"], "mxc://matrix.example/cat");
        content
    }

    #[gtk::test]
    async fn a_sticker_is_sent_without_mentions() {
        let server = Server::default();
        let (_session, room) = session_and_room(&server).await;

        let content = sent_sticker(&live_timeline(&room).await, &server, None).await;

        assert_eq!(content.get("m.relates_to"), None);
        assert_eq!(content["m.mentions"], serde_json::json!({}));
    }

    #[gtk::test]
    async fn a_sticker_reply_mentions_the_sender() {
        let server = Server::default();
        let (_session, room) = session_and_room(&server).await;

        let timeline = live_timeline(&room).await;
        let content = sent_sticker(&timeline, &server, Some(event_id!("$rules"))).await;

        assert_eq!(
            content["m.relates_to"],
            serde_json::json!({ "m.in_reply_to": { "event_id": "$rules" } })
        );
        assert_eq!(
            content["m.mentions"]["user_ids"],
            serde_json::json!(["@alice:matrix.example"])
        );
    }

    #[gtk::test]
    async fn a_sticker_reply_in_a_thread_stays_in_it() {
        let server = Server::default();
        let (_session, room) = session_and_room(&server).await;

        let timeline = Timeline::with_thread_root(&room, event_id!("$thread-root"));
        wait_until("the thread is loaded", || {
            timeline.state() == LoadingState::Ready
        })
        .await;
        let content = sent_sticker(&timeline, &server, Some(event_id!("$thread-reply"))).await;

        let relation = &content["m.relates_to"];
        assert_eq!(relation["rel_type"], "m.thread");
        assert_eq!(relation["event_id"], "$thread-root");
        assert_eq!(relation["m.in_reply_to"]["event_id"], "$thread-reply");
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
