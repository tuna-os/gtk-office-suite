//! Replying to a message from its notification (#3264).
//!
//! Where the shell offers a reply field, the notification is sent through the
//! notification portal, because a `GNotification` cannot ask for one. The text
//! comes back with the portal's `ActionInvoked` signal and is sent without
//! opening a window. Elsewhere, the notification has a button that opens the
//! conversation with the composer focused.

use std::time::Duration;

use gettextrs::gettext;
use gtk::{gdk, gio, glib, prelude::*, subclass::prelude::*};
use mandelbrot_bridges::gate::{FeatureGate, TextLength};
use matrix_sdk::{
    ComposerDraft, ComposerDraftType, Room as MatrixRoom,
    config::RequestConfig,
    room::reply::{EnforceThread, Reply},
};
use ruma::{
    OwnedEventId, OwnedRoomId,
    events::{
        AnySyncTimelineEvent, Mentions, MessageLikeEventType,
        room::{
            encrypted::Relation,
            message::{
                AddMentions, RoomMessageEventContent, RoomMessageEventContentWithoutRelation,
            },
        },
    },
};
use suite_common::notification_portal;
use tracing::{debug, error, warn};

use super::{NotificationButtons, Notifications, ResolvedPushNotification, truncate_body};
use crate::{
    Window,
    intent::{ReplyTarget, SessionIntent},
    session::Room,
    spawn, spawn_tokio,
    utils::matrix::AnySyncOrStrippedTimelineEvent,
};

/// The action of the button with the reply field.
///
/// Without the `app.` prefix it is not an exported action, so the portal emits
/// `ActionInvoked` for it instead of activating the application, which would
/// drop the text.
const INLINE_REPLY_ACTION: &str = "inline-reply";

/// The time to wait for the message to reply to, if it has to be fetched.
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

impl ReplyTarget {
    /// What a reply to the given message in the given room is for.
    ///
    /// Returns `None` if the event is not a message.
    pub(super) fn for_event(
        event: &AnySyncOrStrippedTimelineEvent,
        room_id: OwnedRoomId,
    ) -> Option<Self> {
        let AnySyncOrStrippedTimelineEvent::Sync(event) = event else {
            return None;
        };
        let AnySyncTimelineEvent::MessageLike(message_event) = &**event else {
            return None;
        };

        // The relation of an encrypted event is not encrypted.
        let thread_root_id = match message_event.original_content()?.relation() {
            Some(Relation::Thread(thread)) => Some(thread.event_id),
            _ => None,
        };

        Some(Self {
            room_id,
            event_id: message_event.event_id().to_owned(),
            thread_root_id,
        })
    }
}

impl ResolvedPushNotification {
    /// Do not offer to reply if our own user cannot send messages in the room.
    pub(super) async fn check_can_reply(&mut self, matrix_room: Option<&MatrixRoom>) {
        if self.reply_target.is_none() {
            return;
        }
        let Some(matrix_room) = matrix_room.cloned() else {
            self.reply_target = None;
            return;
        };

        let handle = spawn_tokio!(async move {
            !matrix_room.is_tombstoned()
                && matrix_room
                    .power_levels_or_default()
                    .await
                    .user_can_send_message(
                        matrix_room.own_user_id(),
                        MessageLikeEventType::RoomMessage,
                    )
        });

        if !handle.await.expect("task was not aborted") {
            self.reply_target = None;
        }
    }
}

/// The parameters of the portal's `AddNotification` for the given notification,
/// with a reply field.
pub(super) fn portal_parameters(
    session_id: &str,
    resolved: &ResolvedPushNotification,
    target: &ReplyTarget,
    icon: Option<&gdk::Texture>,
) -> glib::Variant {
    let reply_target =
        SessionIntent::ReplyToMessage(target.clone()).to_variant_with_session_id(session_id.into());

    let button = glib::VariantDict::new(None);
    button.insert("label", gettext("Reply"));
    button.insert("action", INLINE_REPLY_ACTION);
    button.insert_value("target", &reply_target);
    button.insert("purpose", notification_portal::REPLY_PURPOSE);

    let notification = glib::VariantDict::new(None);
    notification.insert("title", &resolved.title);
    notification.insert("body", truncate_body(&resolved.body).as_ref());
    notification.insert("category", "im.received");
    notification.insert("priority", "high");
    notification.insert("default-action", resolved.intent.app_action_name());
    notification.insert_value(
        "default-action-target",
        &resolved
            .intent
            .to_variant_with_session_id(session_id.to_owned()),
    );
    notification.insert_value(
        "buttons",
        &glib::Variant::array_from_iter::<glib::VariantDict>([button.end()]),
    );
    if let Some(icon) = icon.and_then(IconExt::serialize) {
        notification.insert_value("icon", &icon);
    }

    glib::Variant::tuple_from_iter([resolved.id.to_variant(), notification.end()])
}

/// A reply that was typed in a notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InlineReply {
    /// The ID of the notification.
    pub(crate) notification_id: String,
    /// The ID of the session that received the message.
    pub(crate) session_id: String,
    /// The message to reply to.
    pub(crate) target: ReplyTarget,
    /// The text that was typed.
    pub(crate) text: String,
}

impl InlineReply {
    /// Get the reply from the parameters of the portal's `ActionInvoked`
    /// signal.
    ///
    /// Returns `None` if the signal is not about a reply to one of our
    /// notifications. The portal emits the signal to every application, so
    /// this checks that the notification has an ID that we would give it:
    /// other applications do not know the ID of the session.
    pub(crate) fn from_signal(parameters: &glib::Variant) -> Option<Self> {
        let (id, action, parameters) = parameters.get::<(String, String, Vec<glib::Variant>)>()?;
        if action != INLINE_REPLY_ACTION {
            return None;
        }

        // Depending on the shell, the target might be wrapped once more.
        let mut target = parameters.first()?.clone();
        while target.is::<glib::Variant>() {
            target = target.child_value(0);
        }
        let (session_id, target) = SessionIntent::reply_target_from_variant(&target)?;
        if session_id.is_empty() || !id.starts_with(&format!("{session_id}//")) {
            return None;
        }

        let text = notification_portal::reply_text(&parameters.to_variant())?;

        Some(Self {
            notification_id: id,
            session_id,
            target,
            text,
        })
    }

    /// Tell the user that this could not be sent, with a notification that
    /// shows the text and opens the conversation.
    ///
    /// Returns the ID of the notification.
    pub(crate) fn notify_unsent(&self) -> String {
        let id = format!("{}//unsent//{}", self.session_id, self.target.event_id);

        Notifications::send_notification(
            &id,
            &gettext("Could not send reply"),
            &self.text,
            &self.session_id,
            &SessionIntent::ReplyToMessage(self.target.clone()),
            None,
            NotificationButtons::None,
        );

        id
    }

    /// Send this in the given room.
    ///
    /// This does not use the send queue, to know whether it was sent.
    async fn send(&self, room: &Room, markdown_enabled: bool) -> Result<(), ()> {
        let features = room.bridge_features();
        let features = features.as_ref();

        if let TextLength::Over { .. } = features.text_length(self.text.chars().count()) {
            warn!("Could not send inline reply: too long for the bridged network");
            return Err(());
        }

        let content = message_content(&self.text, markdown_enabled);
        let matrix_room = room.matrix_room().clone();

        let content: RoomMessageEventContent =
            if self.target.thread_root_id.is_some() || features.can_reply() {
                let reply = Reply {
                    event_id: self.target.event_id.clone(),
                    // Stay in the thread of the message, if it is in one.
                    enforce_thread: EnforceThread::MaybeThreaded,
                    add_mentions: AddMentions::Yes,
                };
                let reply_room = matrix_room.clone();
                let handle =
                    spawn_tokio!(async move { reply_room.make_reply_event(content, reply).await });

                let Ok(result) = glib::future_with_timeout(FETCH_TIMEOUT, handle).await else {
                    error!("Could not prepare inline reply: timeout");
                    return Err(());
                };
                result
                    .expect("task was not aborted")
                    .map_err(|error| error!("Could not prepare inline reply: {error}"))?
            } else {
                content.with_relation(None)
            };

        let handle = spawn_tokio!(async move {
            matrix_room
                .send(content)
                .with_request_config(RequestConfig::short_retry())
                .await
        });

        handle
            .await
            .expect("task was not aborted")
            .map(|_| ())
            .map_err(|error| error!("Could not send inline reply: {error}"))
    }
}

/// The content of a message with the given text, as the composer would send it.
fn message_content(text: &str, markdown_enabled: bool) -> RoomMessageEventContentWithoutRelation {
    let content = match (text.strip_prefix("/me "), markdown_enabled) {
        (Some(text), true) => RoomMessageEventContentWithoutRelation::emote_markdown(text),
        (Some(text), false) => RoomMessageEventContentWithoutRelation::emote_plain(text),
        (None, true) => RoomMessageEventContentWithoutRelation::text_markdown(text),
        (None, false) => RoomMessageEventContentWithoutRelation::text_plain(text),
    };

    // To avoid triggering legacy push rules, always include the mentions.
    content.add_mentions(Mentions::new())
}

/// Add the text of a reply that could not be sent to the draft of its
/// conversation.
fn draft_with_unsent_reply(
    draft: Option<ComposerDraft>,
    event_id: OwnedEventId,
    text: &str,
) -> ComposerDraft {
    match draft {
        // Do not change what the text that is already there is for.
        Some(mut draft) if !draft.plain_text.is_empty() => {
            draft.plain_text.push('\n');
            draft.plain_text.push_str(text);
            draft.html_text = None;
            draft
        }
        draft => ComposerDraft {
            plain_text: text.to_owned(),
            html_text: None,
            draft_type: ComposerDraftType::Reply { event_id },
            attachments: draft.map(|draft| draft.attachments).unwrap_or_default(),
        },
    }
}

impl Notifications {
    /// Present the given notification through the portal, with a reply field.
    pub(super) fn present_with_reply_field(
        &self,
        session_id: &str,
        resolved: ResolvedPushNotification,
        icon: Option<&gdk::Texture>,
    ) {
        let connection = gio::Application::default().and_then(|app| app.dbus_connection());
        let (Some(connection), Some(target)) = (connection, &resolved.reply_target) else {
            resolved.send(session_id, icon);
            return;
        };

        self.imp()
            .inline_reply
            .borrow_mut()
            .insert(resolved.id.clone());

        let call = connection.call_future(
            Some(notification_portal::BUS_NAME),
            notification_portal::OBJECT_PATH,
            notification_portal::INTERFACE,
            "AddNotification",
            Some(&portal_parameters(session_id, &resolved, target, icon)),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        );

        let obj = self.clone();
        let session_id = session_id.to_owned();
        let icon = icon.cloned();
        spawn!(async move {
            if let Err(error) = call.await {
                debug!("Could not send notification with a reply field: {error}");

                // Unless it was withdrawn in the meantime.
                if obj.imp().inline_reply.borrow_mut().remove(&resolved.id) {
                    resolved.send(&session_id, icon.as_ref());
                }
            }
        });
    }

    /// Withdraw the push notification with the given ID.
    pub(super) fn withdraw_push(&self, id: &str) {
        let Some(app) = gio::Application::default() else {
            return;
        };

        if self.imp().inline_reply.borrow_mut().remove(id) {
            withdraw_from_portal(&app, id);
        } else {
            app.withdraw_notification(id);
        }
    }

    /// Withdraw the notifications with a reply field, when the application
    /// quits: a reply that is typed after that would be lost.
    pub(crate) fn withdraw_inline_replies(&self) {
        let ids = self.imp().inline_reply.take();
        let Some(app) = gio::Application::default() else {
            return;
        };
        if ids.is_empty() {
            return;
        }

        for id in ids {
            withdraw_from_portal(&app, &id);
        }

        if let Some(connection) = app.dbus_connection()
            && let Err(error) = connection.flush_sync(gio::Cancellable::NONE)
        {
            debug!("Could not withdraw notifications: {error}");
        }
    }

    /// Send a reply that was typed in a notification.
    ///
    /// If it cannot be sent, the text is kept in the composer of the
    /// conversation and the user is told.
    pub(crate) async fn send_inline_reply(&self, reply: InlineReply, markdown_enabled: bool) {
        let room_id = &reply.target.room_id;
        let room = self
            .session()
            .and_then(|session| session.room_list().get(room_id));

        if let Some(room) = room {
            if reply.send(&room, markdown_enabled).await.is_ok() {
                self.withdraw_push(&reply.notification_id);
                return;
            }

            keep_unsent_reply(&reply, &room).await;
        } else {
            warn!("Could not find room {room_id} for inline reply");
        }

        let id = reply.notify_unsent();
        self.imp()
            .push
            .borrow_mut()
            .entry(reply.target.room_id)
            .or_default()
            .insert(id);
    }
}

/// Withdraw the notification with the given ID that was sent through the
/// portal.
fn withdraw_from_portal(app: &gio::Application, id: &str) {
    let Some(connection) = app.dbus_connection() else {
        return;
    };

    connection.call(
        Some(notification_portal::BUS_NAME),
        notification_portal::OBJECT_PATH,
        notification_portal::INTERFACE,
        "RemoveNotification",
        Some(&(id,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
        |result| {
            if let Err(error) = result {
                debug!("Could not withdraw notification: {error}");
            }
        },
    );
}

/// Keep the text of a reply that could not be sent in the composer of its
/// conversation.
async fn keep_unsent_reply(reply: &InlineReply, room: &Room) {
    // If the conversation was shown before, its composer has the current draft.
    let is_in_composer = gio::Application::default()
        .and_downcast::<gtk::Application>()
        .into_iter()
        .flat_map(|app| app.windows())
        .filter_map(|window| window.downcast::<Window>().ok())
        .any(|window| {
            window
                .session_view()
                .keep_unsent_reply(&reply.session_id, &reply.target, &reply.text)
        });
    if is_in_composer {
        return;
    }

    let matrix_room = room.matrix_room().clone();
    let InlineReply { target, text, .. } = reply.clone();
    let handle = spawn_tokio!(async move {
        let thread_root_id = target.thread_root_id.as_deref();
        let draft = matrix_room.load_composer_draft(thread_root_id).await?;
        matrix_room
            .save_composer_draft(
                draft_with_unsent_reply(draft, target.event_id, &text),
                thread_root_id,
            )
            .await
    });

    if let Err(error) = handle.await.expect("task was not aborted") {
        error!("Could not keep the text of an inline reply: {error}");
    }
}
