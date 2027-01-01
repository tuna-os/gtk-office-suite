use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{gdk, glib, glib::clone};
use mandelbrot_bridges::floe::FloeContent;
use matrix_sdk_base::crypto::types::events::UtdCause;
use matrix_sdk_ui::timeline::{
    EncryptedMessage, MsgLikeKind, TimelineDetails, TimelineEventItemId, TimelineItemContent,
};
use ruma::{
    OwnedEventId, OwnedTransactionId,
    events::{
        MessageLikeEventType,
        room::message::{FormattedBody, MessageType},
    },
};
use tracing::{error, warn};

use super::{
    audio::MessageAudio,
    caption::MessageCaption,
    file::MessageFile,
    info::{MessageInfo, MessageInfoIcon},
    location::MessageLocation,
    poll::MessagePoll,
    reply::MessageReply,
    text::MessageText,
    visual_media::MessageVisualMedia,
};
use crate::{
    components::AudioPlayerMessage,
    gettext_f,
    prelude::*,
    session::{Event, Member, Room},
    session_view::room_history::message_toolbar::MessageEventSource,
    spawn,
    utils::matrix::{
        MediaMessage, MessageCacheKey,
        failed_message::{fallback_body, recover_failed_message},
        utd::UtdAdvice,
    },
};

#[derive(Debug, Default, Hash, Eq, PartialEq, Clone, Copy, glib::Enum)]
#[repr(i32)]
#[enum_type(name = "ContentFormat")]
pub enum ContentFormat {
    /// The content should appear at its natural size.
    #[default]
    Natural = 0,

    /// The content should appear in a smaller format without interactions, if
    /// possible.
    ///
    /// This has no effect on text replies.
    ///
    /// The related events of replies are not displayed.
    Compact = 1,

    /// Like `Compact`, but the content should be ellipsized if possible to show
    /// only a single line.
    Ellipsized = 2,
}

mod imp {
    use std::{cell::Cell, marker::PhantomData};

    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::MessageContent)]
    pub struct MessageContent {
        /// The displayed format of the message.
        #[property(get, set = Self::set_format, explicit_notify, builder(ContentFormat::default()))]
        format: Cell<ContentFormat>,
        /// The texture of the image preview displayed by the descendant of this
        /// widget, if any.
        #[property(get = Self::texture)]
        texture: PhantomData<Option<gdk::Texture>>,
        /// The widget with the visual media content of the event, if any.
        visual_media_widget: glib::WeakRef<MessageVisualMedia>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MessageContent {
        const NAME: &'static str = "ContentMessageContent";
        type Type = super::MessageContent;
        type ParentType = adw::Bin;
    }

    #[glib::derived_properties]
    impl ObjectImpl for MessageContent {}

    impl WidgetImpl for MessageContent {}
    impl BinImpl for MessageContent {}

    impl MessageContent {
        /// Set the displayed format of the message.
        fn set_format(&self, format: ContentFormat) {
            if self.format.get() == format {
                return;
            }

            self.format.set(format);
            self.obj().notify_format();
        }

        /// The texture of the image preview displayed by the descendant of this
        /// widget, if any.
        fn texture(&self) -> Option<gdk::Texture> {
            self.visual_media_widget.upgrade()?.texture()
        }

        /// Update the current visual media widget if necessary.
        pub(super) fn update_visual_media_widget(&self) {
            let prev_widget = self.visual_media_widget.upgrade();
            let current_widget = self.visual_media_widget();

            if prev_widget == current_widget {
                return;
            }

            let obj = self.obj();

            if let Some(visual_media) = &current_widget {
                visual_media.connect_texture_notify(clone!(
                    #[weak]
                    obj,
                    move |_| {
                        obj.notify_texture();
                    }
                ));
            }
            self.visual_media_widget.set(current_widget.as_ref());

            let prev_texture = prev_widget.and_then(|visual_media| visual_media.texture());
            let current_texture = current_widget.and_then(|visual_media| visual_media.texture());
            if prev_texture != current_texture {
                obj.notify_texture();
            }
        }

        /// The widget with the visual media content of the event, if any.
        ///
        /// This allows to access the descendant content while discarding the
        /// content of a related message, like a replied-to event, or the
        /// caption of the event.
        fn visual_media_widget(&self) -> Option<MessageVisualMedia> {
            let mut child = self.obj().child()?;

            // If it is a reply, the media is in the main content.
            if let Some(reply) = child.downcast_ref::<MessageReply>() {
                child = reply.content().child()?;
            }

            // If it is a caption, the media is the child of the caption.
            if let Some(caption) = child.downcast_ref::<MessageCaption>() {
                child = caption.child()?;
            }

            child.downcast::<MessageVisualMedia>().ok()
        }
    }
}

glib::wrapper! {
    /// The content of a message in the timeline.
    pub struct MessageContent(ObjectSubclass<imp::MessageContent>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

thread_local! {
    /// While building the content of an event, the per-message name a bridge
    /// put in front of its text (`has_fallback`), to remove.
    static PROFILE_FALLBACK: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

impl MessageContent {
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// Update this widget to present the given `Event`.
    pub(crate) fn update_for_event(&self, event: &Event) {
        let detect_at_room = event.can_contain_at_room() && event.sender().can_notify_room();

        let format = self.format();
        if format == ContentFormat::Natural
            && let Some(related_content) = event.reply_to_event_content()
        {
            match related_content {
                TimelineDetails::Unavailable => {
                    spawn!(
                        glib::Priority::HIGH,
                        clone!(
                            #[weak]
                            event,
                            async move {
                                if let Err(error) = event.fetch_missing_details().await {
                                    error!("Could not fetch event details: {error}");
                                }
                            }
                        )
                    );
                }
                TimelineDetails::Error(error) => {
                    error!(
                        "Could not fetch replied to event '{}': {error}",
                        event
                            .reply_to_id()
                            .expect("reply event should have replied-to event ID")
                    );
                }
                TimelineDetails::Ready(replied_to_event) => {
                    // We should have a strong reference to the list in the RoomHistory so we
                    // can use `get_or_create_members()`.
                    let replied_to_sender = event
                        .room()
                        .get_or_create_members()
                        .get_or_create(replied_to_event.sender);
                    let replied_to_detect_at_room = replied_to_event.content.can_contain_at_room()
                        && replied_to_sender.can_notify_room();

                    // The embedded event has no raw content to read the
                    // profile from: use the loaded timeline event, if any.
                    let quoted_event = event.reply_to_id().and_then(|id| {
                        event
                            .timeline()
                            .event_by_identifier(&TimelineEventItemId::EventId(id))
                    });

                    let reply = MessageReply::new();
                    reply.set_show_related_content_header(
                        replied_to_event.content.can_show_header(),
                    );
                    reply.set_related_content_sender(
                        replied_to_sender.upcast_ref(),
                        quoted_event
                            .as_ref()
                            .and_then(Event::per_message_name)
                            .as_deref(),
                    );
                    // The quote of a relayed message shows the relayed name as
                    // its sender too, so its fallback prefix goes as well.
                    PROFILE_FALLBACK.replace(
                        quoted_event
                            .as_ref()
                            .and_then(Event::per_message_fallback_name),
                    );
                    if let Some(content) = quoted_event.as_ref().and_then(Event::floe_content) {
                        reply.related_content().build_floe_content(
                            content,
                            ContentFormat::Compact,
                            &replied_to_sender,
                            replied_to_sender.can_notify_room(),
                            MessageCacheKey {
                                transaction_id: None,
                                event_id: event.reply_to_id(),
                                is_edited: false,
                            },
                        );
                    } else {
                        reply.related_content().build_content(
                            replied_to_event.content,
                            ContentFormat::Compact,
                            &replied_to_sender,
                            replied_to_detect_at_room,
                            None,
                            event.reply_to_id(),
                        );
                    }
                    PROFILE_FALLBACK.replace(event.per_message_fallback_name());
                    reply.content().build_content(
                        event.content(),
                        ContentFormat::Natural,
                        &event.sender(),
                        detect_at_room,
                        event.transaction_id(),
                        event.event_id(),
                    );
                    PROFILE_FALLBACK.take();
                    self.set_child(Some(&reply));

                    self.imp().update_visual_media_widget();

                    return;
                }
                TimelineDetails::Pending => {}
            }
        }

        PROFILE_FALLBACK.replace(event.per_message_fallback_name());
        if let Some(content) = event.floe_content() {
            self.build_floe_content(
                content,
                format,
                &event.sender(),
                event.sender().can_notify_room(),
                MessageCacheKey {
                    transaction_id: event.transaction_id(),
                    event_id: event.event_id(),
                    is_edited: false,
                },
            );
        } else if let TimelineItemContent::FailedToParseMessageLike { event_type, error } =
            event.content()
        {
            self.build_failed_message_content(event, &event_type, &error, format);
        } else {
            self.build_content(
                event.content(),
                format,
                &event.sender(),
                detect_at_room,
                event.transaction_id(),
                event.event_id(),
            );
        }
        PROFILE_FALLBACK.take();

        self.imp().update_visual_media_widget();
    }

    /// Update this widget to present the given related event.
    pub(crate) fn update_for_related_event(
        &self,
        msgtype: &MessageType,
        message_event: &MessageEventSource,
        sender: &Member,
    ) {
        let detect_at_room = message_event.can_contain_at_room() && sender.can_notify_room();

        self.build_message_content(
            msgtype,
            self.format(),
            sender,
            detect_at_room,
            MessageCacheKey {
                transaction_id: None,
                event_id: Some(message_event.event_id()),
                is_edited: message_event.is_edited(),
            },
        );
    }
}

impl IsABin for MessageContent {}

/// Helper trait for types used to build a message's content.
trait MessageContentContainer: ChildPropertyExt {
    /// Build the content widget of `event` as a child of this widget.
    fn build_content(
        &self,
        content: TimelineItemContent,
        format: ContentFormat,
        sender: &Member,
        detect_at_room: bool,
        transaction_id: Option<OwnedTransactionId>,
        event_id: Option<OwnedEventId>,
    ) {
        let room = sender.room();

        #[allow(clippy::match_wildcard_for_single_variants)]
        match content {
            TimelineItemContent::MsgLike(msg_like) => match msg_like.kind {
                MsgLikeKind::Message(message) => {
                    self.build_message_content(
                        message.msgtype(),
                        format,
                        sender,
                        detect_at_room,
                        MessageCacheKey {
                            transaction_id,
                            event_id,
                            is_edited: message.is_edited(),
                        },
                    );
                }
                MsgLikeKind::Sticker(sticker) => {
                    self.build_media_message_content(
                        sticker.content().clone().into(),
                        format,
                        &room,
                        detect_at_room,
                        MessageCacheKey {
                            transaction_id,
                            event_id,
                            is_edited: false,
                        },
                    );
                }
                MsgLikeKind::Poll(poll_state) => {
                    let child = self.child_or_default::<MessagePoll>();
                    child.set_poll(&room, event_id, &poll_state, format);
                }
                MsgLikeKind::LiveLocation(live_location) => {
                    let child = self.child_or_default::<MessageLocation>();
                    child.set_live_location(&live_location, format);
                }
                MsgLikeKind::UnableToDecrypt(encrypted) => {
                    let advice = match encrypted {
                        EncryptedMessage::MegolmV1AesSha2 { cause, .. } => {
                            UtdAdvice::for_cause(cause)
                        }
                        _ => UtdAdvice::for_cause(UtdCause::Unknown),
                    };
                    let child = self.child_or_default::<MessageInfo>();
                    child.set_info(MessageInfoIcon::Warning, &advice.message);
                    child.set_action(advice.action);
                }
                MsgLikeKind::Redacted => {
                    let child = self.child_or_default::<MessageInfo>();
                    child.set_info(MessageInfoIcon::Info, &gettext("This message was removed."));
                }
                msg_like_kind => {
                    warn!("Unsupported message-like event content: {msg_like_kind:?}");
                    let child = self.child_or_default::<MessageInfo>();
                    child.set_info(MessageInfoIcon::Warning, &gettext("Unsupported event"));
                }
            },
            TimelineItemContent::FailedToParseMessageLike { .. }
            | TimelineItemContent::FailedToParseState { .. } => {
                let child = self.child_or_default::<MessageInfo>();
                child.set_info(
                    MessageInfoIcon::Warning,
                    &gettext("This message could not be displayed."),
                );
            }
            content => {
                warn!("Unsupported event content: {content:?}");
                let child = self.child_or_default::<MessageInfo>();
                child.set_info(MessageInfoIcon::Warning, &gettext("Unsupported event"));
            }
        }
    }

    /// Build the content widget for an event that failed SDK deserialization.
    ///
    /// If only an optional `info.thumbnail_file` failed (e.g. missing
    /// `hashes`), recover and display the message normally; otherwise show
    /// an explicit fallback instead of letting the message disappear
    /// (#2853).
    fn build_failed_message_content(
        &self,
        event: &Event,
        event_type: &MessageLikeEventType,
        error: &dyn std::fmt::Display,
        format: ContentFormat,
    ) {
        let raw = event.raw();
        if *event_type == MessageLikeEventType::RoomMessage
            && let Some(recovered) = raw.as_ref().and_then(recover_failed_message)
        {
            let sender = event.sender();
            let detect_at_room =
                recovered.mentions.as_ref().is_none_or(|m| m.room) && sender.can_notify_room();
            self.build_message_content(
                &recovered.msgtype,
                format,
                &sender,
                detect_at_room,
                MessageCacheKey {
                    transaction_id: event.transaction_id(),
                    event_id: event.event_id(),
                    is_edited: false,
                },
            );
            return;
        }

        warn!("Rendering fallback for failed-to-parse timeline event ({event_type}): {error}");
        let text = match raw.as_ref().and_then(fallback_body) {
            Some(body) => gettext_f(
                // Translators: Do NOT translate the content between '{' and '}',
                // this is a variable name.
                "This message could not be displayed: {body}",
                &[("body", &body)],
            ),
            None => gettext("This message could not be displayed."),
        };
        let child = self.child_or_default::<MessageInfo>();
        child.set_info(MessageInfoIcon::Warning, &text);
    }

    /// Build the content widget of a media message that only Mandelbrot can
    /// read (FLOE) as a child of this widget.
    fn build_floe_content(
        &self,
        content: FloeContent,
        format: ContentFormat,
        sender: &Member,
        detect_at_room: bool,
        cache_key: MessageCacheKey,
    ) {
        match content {
            FloeContent::Message(content) => {
                let detect_at_room =
                    detect_at_room && content.mentions.as_ref().is_none_or(|m| m.room);
                self.build_message_content(
                    &content.msgtype,
                    format,
                    sender,
                    detect_at_room,
                    cache_key,
                );
            }
            FloeContent::Sticker(content) => {
                self.build_media_message_content(
                    (*content).into(),
                    format,
                    &sender.room(),
                    detect_at_room,
                    cache_key,
                );
            }
        }
    }

    /// Build the content widget of the given message as a child of this widget.
    /// The text without the per-message name a bridge put in front of it,
    /// since that name is shown as the sender.
    fn without_profile_fallback(
        &self,
        formatted: Option<&FormattedBody>,
        body: &str,
    ) -> (Option<FormattedBody>, String) {
        PROFILE_FALLBACK
            .with_borrow(|name| strip_profile_fallback_from_body(name.as_deref(), formatted, body))
    }

    fn build_message_content(
        &self,
        msgtype: &MessageType,
        format: ContentFormat,
        sender: &Member,
        detect_at_room: bool,
        cache_key: MessageCacheKey,
    ) {
        let room = sender.room();

        if let Some(media_message) = MediaMessage::from_message(msgtype) {
            self.build_media_message_content(
                media_message,
                format,
                &room,
                detect_at_room,
                cache_key,
            );
            return;
        }

        match msgtype {
            MessageType::Emote(message) => {
                let child = self.child_or_default::<MessageText>();
                child.with_emote(
                    message.formatted.clone(),
                    message.body.clone(),
                    sender,
                    &room,
                    format,
                    detect_at_room,
                );
            }
            MessageType::Location(message) => {
                let child = self.child_or_default::<MessageLocation>();
                child.set_geo_uri(&message.geo_uri, format);
            }
            MessageType::Notice(message) => {
                let child = self.child_or_default::<MessageText>();
                let (formatted, body) =
                    self.without_profile_fallback(message.formatted.as_ref(), &message.body);
                child.with_markup(formatted, body, &room, format, detect_at_room);
            }
            MessageType::ServerNotice(message) => {
                let child = self.child_or_default::<MessageInfo>();
                child.set_info(MessageInfoIcon::Warning, &message.body.clone());
            }
            MessageType::Text(message) => {
                let child = self.child_or_default::<MessageText>();
                let (formatted, body) =
                    self.without_profile_fallback(message.formatted.as_ref(), &message.body);
                child.with_markup(formatted, body, &room, format, detect_at_room);
            }
            msgtype => {
                warn!("Event not supported: {msgtype:?}");
                let child = self.child_or_default::<MessageInfo>();
                child.set_info(MessageInfoIcon::Warning, &gettext("Unsupported event"));
            }
        }
    }

    /// Build the content widget of the given media message as a child of this
    /// widget.
    fn build_media_message_content(
        &self,
        media_message: MediaMessage,
        format: ContentFormat,
        room: &Room,
        detect_at_room: bool,
        cache_key: MessageCacheKey,
    ) {
        if let Some((caption, formatted_caption)) = media_message.caption() {
            let caption_widget = self.child_or_default::<MessageCaption>();

            caption_widget.set_caption(caption, formatted_caption, room, format, detect_at_room);

            caption_widget.build_media_content(media_message, format, room, cache_key);
        } else {
            self.build_media_content(media_message, format, room, cache_key);
        }
    }

    /// Build the content widget of the given media content as the child of this
    /// widget.
    ///
    /// If the child of the parent is already of the proper type, it is reused.
    fn build_media_content(
        &self,
        media_message: MediaMessage,
        format: ContentFormat,
        room: &Room,
        cache_key: MessageCacheKey,
    ) {
        match media_message {
            MediaMessage::Audio(audio) => {
                let Some(session) = room.session() else {
                    return;
                };
                let widget = self.child_or_default::<MessageAudio>();
                widget.set_audio_message(
                    AudioPlayerMessage::new(audio.into(), &session, cache_key),
                    format,
                );
            }
            MediaMessage::File(file) => {
                let widget = self.child_or_default::<MessageFile>();
                widget.set_file_message(file, room, format, cache_key);
            }
            MediaMessage::Image(image) => {
                let widget = self.child_or_default::<MessageVisualMedia>();
                widget.set_media_message(image.into(), room, format, cache_key);
            }
            MediaMessage::Video(video) => {
                let widget = self.child_or_default::<MessageVisualMedia>();
                widget.set_media_message(video.into(), room, format, cache_key);
            }
            MediaMessage::Sticker(sticker) => {
                let widget = self.child_or_default::<MessageVisualMedia>();
                widget.set_media_message(sticker.into(), room, format, cache_key);
            }
        }
    }
}

impl<W> MessageContentContainer for W where W: IsABin {}

impl MessageContentContainer for MessageCaption {}

/// Remove the per-message profile `"Name: "` fallback prefix from a message's
/// `body` and optional `formatted` body when `fallback_name` is `Some`.
fn strip_profile_fallback_from_body(
    fallback_name: Option<&str>,
    formatted: Option<&FormattedBody>,
    body: &str,
) -> (Option<FormattedBody>, String) {
    let Some(name) = fallback_name else {
        return (formatted.cloned(), body.to_owned());
    };
    let (body, html) = mandelbrot_bridges::room::strip_profile_fallback(
        name,
        body,
        formatted.map(|f| f.body.as_str()),
    );
    let formatted = formatted.cloned().map(|mut f| {
        if let Some(html) = html {
            f.body = html;
        }
        f
    });
    (formatted, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_fallback_for_relayed_quote() {
        let formatted = FormattedBody::html("<strong data-mx-profile-fallback>Ann: </strong>hello");
        let (stripped_fmt, stripped_body) =
            strip_profile_fallback_from_body(Some("Ann"), Some(&formatted), "Ann: hello");
        assert_eq!(stripped_body, "hello");
        assert_eq!(stripped_fmt.unwrap().body, "hello");

        let (kept_fmt, kept_body) =
            strip_profile_fallback_from_body(None, Some(&formatted), "Ann: hello");
        assert_eq!(kept_body, "Ann: hello");
        assert_eq!(kept_fmt.unwrap().body, formatted.body);
    }
}
