use std::{
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use adw::{prelude::*, subclass::prelude::*};
use futures_util::{StreamExt, future, lock::Mutex, pin_mut};
use geo_uri::GeoUri;
use gettextrs::{gettext, pgettext};
use gtk::{gdk, gio, glib, glib::clone};
use mandelbrot_bridges::{
    gate::{CaptionLimit, FeatureGate, TextLength},
    image_pack::{PackImage, sticker_content},
    room::RoomFeatures,
};
use matrix_sdk::attachment::{AttachmentInfo, BaseAudioInfo, Thumbnail};
use matrix_sdk_ui::timeline::{AttachmentSource, TimelineEventItemId, TimelineItemContent};
use ruma::events::{
    AnyMessageLikeEventContent, Mentions,
    room::{
        message::{
            FormattedBody, LocationMessageEventContent, MessageType, RoomMessageEventContent,
        },
        tombstone::RoomTombstoneEventContent,
    },
};
use tracing::{debug, error, warn};

mod attachment_dialog;
mod attachment_info;
mod completion;
mod composer_parser;
mod composer_state;
mod create_poll_dialog;
mod outgoing_content;
#[cfg(test)]
mod send_target_tests;
mod spell_underline;
mod sticker_picker;

pub(crate) use self::composer_state::{ComposerState, MessageEventSource, RelationInfo};
use self::{
    attachment_dialog::AttachmentDialog,
    completion::CompletionPopover,
    composer_parser::ComposerParser,
    create_poll_dialog::CreatePollDialog,
    outgoing_content::{Caption, SendFailure},
};
use super::message_row::MessageContent;
use crate::{
    Application, Window,
    components::{AvatarImageSafetySetting, CustomEntry, LabelWithWidgets, LoadingButton},
    gettext_f, ngettext_f,
    prelude::*,
    session::{Event, Member, Room, RoomListRoomInfo, Timeline},
    spawn, spawn_tokio, toast,
    utils::{
        Location, LocationError, LocationStream, TemplateCallbacks, TokioDrop,
        media::{
            FileInfo,
            audio_recorder::{AudioRecorder, AudioRecorderError, MAX_RECORDING_DURATION},
            filename_for_mime,
            image::{ImageInfoLoader, spawn_blocking},
        },
        spell::{DICTIONARY_DIRS, installed_dictionaries},
    },
};

/// A map of composer state per-session and per-timeline.
///
/// The timeline key is built from the room ID and the optional thread root
/// event ID.
type ComposerStatesMap = HashMap<Option<String>, HashMap<Option<String>, ComposerState>>;

/// How long the composer can take the focus after it was asked to, so that it
/// does not take it by surprise.
const FOCUS_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// The available stack pages of the [`MessageToolbar`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MessageToolbarPage {
    /// The composer and other buttons to send messages.
    Composer,
    /// A voice message is being recorded.
    Recording,
    /// The user is not allowed to send messages in the room.
    NoPermission,
    /// The room was tombstoned.
    Tombstoned,
}

impl MessageToolbarPage {
    /// The name of this page.
    const fn name(self) -> &'static str {
        match self {
            Self::Composer => "composer",
            Self::Recording => "recording",
            Self::NoPermission => "no-permission",
            Self::Tombstoned => "tombstoned",
        }
    }

    /// Get the page matching the given name.
    ///
    /// Panics if the name does not match any variant.
    fn from_name(name: &str) -> Self {
        match name {
            "composer" => Self::Composer,
            "recording" => Self::Recording,
            "no-permission" => Self::NoPermission,
            "tombstoned" => Self::Tombstoned,
            _ => panic!("Unknown MessageToolbarPage: {name}"),
        }
    }
}

mod imp {
    use std::{
        cell::{Cell, RefCell},
        marker::PhantomData,
        sync::LazyLock,
    };

    use glib::subclass::{InitializingObject, Signal};

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate, glib::Properties)]
    #[template(
        resource = "/org/tunaos/mandelbrot/ui/session_view/room_history/message_toolbar/mod.ui"
    )]
    #[properties(wrapper_type = super::MessageToolbar)]
    pub struct MessageToolbar {
        #[template_child]
        main_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) message_entry: TemplateChild<sourceview::View>,
        #[template_child]
        spell_language_menu: TemplateChild<gio::Menu>,
        #[template_child]
        attach_button: TemplateChild<gtk::Button>,
        #[template_child]
        send_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) sticker_button: TemplateChild<gtk::MenuButton>,
        #[template_child]
        bridge_commands_button: TemplateChild<gtk::MenuButton>,
        /// Bot chats where `help` was already sent on first open (#2590).
        helped_rooms: std::cell::RefCell<std::collections::HashSet<ruma::OwnedRoomId>>,
        #[template_child]
        record_voice_button: TemplateChild<gtk::Button>,
        #[template_child]
        text_limit_label: TemplateChild<gtk::Label>,
        #[template_child]
        send_voice_button: TemplateChild<gtk::Button>,
        #[template_child]
        recording_time_label: TemplateChild<gtk::Label>,
        #[template_child]
        recording_level_bar: TemplateChild<gtk::LevelBar>,
        #[template_child]
        related_event_header: TemplateChild<LabelWithWidgets>,
        #[template_child]
        related_event_content: TemplateChild<MessageContent>,
        #[template_child]
        tombstoned_label: TemplateChild<gtk::Label>,
        #[template_child]
        tombstoned_button: TemplateChild<LoadingButton>,
        /// The timeline used to send messages.
        #[property(get, set = Self::set_timeline, explicit_notify, nullable)]
        timeline: glib::WeakRef<Timeline>,
        successor_room_list_info: RoomListRoomInfo,
        room_handlers: RefCell<Vec<glib::SignalHandlerId>>,
        permission_handlers: RefCell<Vec<glib::SignalHandlerId>>,
        /// Whether outgoing messages should be interpreted as markdown.
        #[property(get, set)]
        markdown_enabled: Cell<bool>,
        /// Whether misspelled words are underlined.
        #[property(get, set)]
        spell_checking_enabled: Cell<bool>,
        /// The name of the spelling dictionary, or empty to follow the locale.
        #[property(get, set)]
        spell_checking_language: RefCell<String>,
        completion: CompletionPopover,
        /// The current composer state.
        #[property(get = Self::current_composer_state)]
        current_composer_state: PhantomData<ComposerState>,
        composer_state_handler: RefCell<Option<glib::SignalHandlerId>>,
        buffer_handlers: RefCell<Option<(glib::SignalHandlerId, glib::Binding)>>,
        /// The composer states, per-session and per-room.
        ///
        /// The fallback composer state has the `None` key.
        composer_states: RefCell<ComposerStatesMap>,
        /// When the composer was asked to take the focus, if it could not be
        /// shown yet.
        focus_requested: Cell<Option<Instant>>,
        /// A guard to avoid sending several messages at once.
        send_guard: Mutex<()>,
        /// The recorder of the ongoing voice message recording, if any.
        recorder: RefCell<Option<AudioRecorder>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MessageToolbar {
        const NAME: &'static str = "MessageToolbar";
        type Type = super::MessageToolbar;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            // The template uses these, and `TemplateChild` doesn't register
            // them.
            CustomEntry::ensure_type();
            LabelWithWidgets::ensure_type();
            LoadingButton::ensure_type();
            MessageContent::ensure_type();

            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);
            TemplateCallbacks::bind_template_callbacks(klass);

            // Menu actions.
            klass.install_action_async(
                "message-toolbar.send-location",
                None,
                |obj, _, _| async move {
                    obj.imp().send_location().await;
                },
            );

            klass.install_action_async(
                "message-toolbar.create-poll",
                None,
                |obj, _, _| async move {
                    obj.imp().create_poll().await;
                },
            );

            klass.install_property_action("message-toolbar.markdown", "markdown-enabled");
            klass.install_property_action(
                "message-toolbar.spell-checking",
                "spell-checking-enabled",
            );
            klass.install_property_action(
                "message-toolbar.spell-language",
                "spell-checking-language",
            );
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for MessageToolbar {
        fn signals() -> &'static [Signal] {
            static SIGNALS: LazyLock<Vec<Signal>> = LazyLock::new(|| {
                vec![
                    // The timeline where it was sent, and whether there is a
                    // new message in it.
                    Signal::builder("message-sent")
                        .param_types([Timeline::static_type(), bool::static_type()])
                        .build(),
                ]
            });
            SIGNALS.as_ref()
        }

        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();

            // Markdown highlighting. Only widget tests have no application.
            if let Some(application) = gio::Application::default().and_downcast::<Application>() {
                application
                    .settings()
                    .bind("markdown-enabled", &*obj, "markdown-enabled")
                    .build();
                application
                    .settings()
                    .bind("spell-checking-enabled", &*obj, "spell-checking-enabled")
                    .build();

                application
                    .settings()
                    .bind("spell-checking-language", &*obj, "spell-checking-language")
                    .build();

                obj.connect_spell_checking_enabled_notify(|obj| obj.imp().check_spelling());
                obj.connect_spell_checking_language_notify(|obj| obj.imp().check_spelling());
            }

            // Spelling suggestions and languages.
            spell_underline::add_suggestion_menu(&*self.message_entry);
            self.init_spell_language_menu();

            self.init_sticker_picker();

            // Tab auto-completion.
            self.completion.set_parent(&*self.message_entry);

            // Location.
            let location = Location::new();
            obj.action_set_enabled("message-toolbar.send-location", location.is_available());

            // Listen to changes in the room list for the successor.
            self.successor_room_list_info
                .connect_is_joining_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_tombstoned_page();
                    }
                ));
            self.successor_room_list_info
                .connect_local_room_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_tombstoned_page();
                    }
                ));
        }

        fn dispose(&self) {
            self.completion.unparent();
            self.disconnect_signals();

            if let Some(recorder) = self.recorder.take() {
                recorder.cancel();
            }
        }
    }

    impl WidgetImpl for MessageToolbar {
        fn grab_focus(&self) -> bool {
            let Some(visible_page) = self
                .main_stack
                .visible_child_name()
                .map(|name| MessageToolbarPage::from_name(&name))
            else {
                return false;
            };

            match visible_page {
                MessageToolbarPage::Composer => self.message_entry.grab_focus(),
                MessageToolbarPage::Recording => self.send_voice_button.grab_focus(),
                MessageToolbarPage::NoPermission => false,
                MessageToolbarPage::Tombstoned => {
                    if self.tombstoned_button.is_visible() {
                        self.tombstoned_button.grab_focus()
                    } else {
                        false
                    }
                }
            }
        }
    }

    impl BinImpl for MessageToolbar {}

    #[gtk::template_callbacks]
    impl MessageToolbar {
        /// Set the timeline used to send messages.
        fn set_timeline(&self, timeline: Option<&Timeline>) {
            let old_timeline = self.timeline.upgrade();
            if old_timeline.as_ref() == timeline {
                return;
            }
            let obj = self.obj();

            self.disconnect_signals();
            self.focus_requested.take();

            // Discard any ongoing voice message recording, it belongs to the
            // previous timeline.
            self.discard_voice_recording();
            self.sticker_button.popdown();

            if let Some(timeline) = timeline {
                let room = timeline.room();

                let is_tombstoned_handler = room.connect_is_tombstoned_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_visible_page();
                    }
                ));
                let successor_id_handler = room.connect_successor_id_string_notify(clone!(
                    #[weak(rename_to= imp)]
                    self,
                    move |_| {
                        imp.update_successor_identifier();
                        imp.update_tombstoned_page();
                    }
                ));
                let successor_handler = room.connect_successor_notify(clone!(
                    #[weak(rename_to= imp)]
                    self,
                    move |_| {
                        imp.update_tombstoned_page();
                    }
                ));
                let direct_member_handler = room.connect_direct_member_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_bridge_commands();
                    }
                ));
                // Room features arrive with the bridge info.
                let bridge_handler = room.connect_bridge_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_related_event();
                        imp.update_send_state();
                    }
                ));
                self.room_handlers.replace(vec![
                    is_tombstoned_handler,
                    successor_id_handler,
                    successor_handler,
                    bridge_handler,
                    direct_member_handler,
                ]);

                let send_message_permission_handler = timeline
                    .room()
                    .permissions()
                    .connect_can_send_message_notify(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_| {
                            imp.update_visible_page();
                        }
                    ));
                self.permission_handlers
                    .replace(vec![send_message_permission_handler]);

                if let Some(session) = room.session() {
                    self.successor_room_list_info
                        .set_room_list(session.room_list());
                }
            }

            self.completion.set_room(timeline.map(Timeline::room));
            self.timeline.set(timeline);

            self.update_successor_identifier();
            self.update_tombstoned_page();
            self.update_visible_page();
            self.update_bridge_commands();

            obj.notify_timeline();
            self.update_current_composer_state(old_timeline);
        }

        /// The stack page that should be presented given the current state.
        fn visible_page(&self) -> MessageToolbarPage {
            let Some(room) = self.timeline.upgrade().map(|timeline| timeline.room()) else {
                return MessageToolbarPage::NoPermission;
            };

            if room.is_tombstoned() {
                MessageToolbarPage::Tombstoned
            } else if room.permissions().can_send_message() {
                if self.recorder.borrow().is_some() {
                    MessageToolbarPage::Recording
                } else {
                    MessageToolbarPage::Composer
                }
            } else {
                MessageToolbarPage::NoPermission
            }
        }

        /// Whether the user can compose a message.
        ///
        /// It depends on whether our own user has the permission to send a
        /// message in the current room.
        pub(super) fn can_compose_message(&self) -> bool {
            self.visible_page() == MessageToolbarPage::Composer
        }

        /// Update the visible stack page.
        fn update_visible_page(&self) {
            let page = self.visible_page();

            // If we cannot present the recording page anymore, e.g. because
            // the permission to send messages was revoked, discard the ongoing
            // recording.
            if page != MessageToolbarPage::Recording
                && let Some(recorder) = self.recorder.take()
            {
                recorder.cancel();
            }

            self.main_stack.set_visible_child_name(page.name());

            if page == MessageToolbarPage::Composer
                && self
                    .focus_requested
                    .take()
                    .is_some_and(|requested| requested.elapsed() < FOCUS_REQUEST_TIMEOUT)
            {
                self.message_entry.grab_focus();
            }
        }

        /// Focus the composer, now or when the permission to send messages is
        /// loaded.
        pub(super) fn focus_composer(&self) {
            if self.can_compose_message() {
                self.message_entry.grab_focus();
            } else {
                self.focus_requested.set(Some(Instant::now()));
            }
        }

        /// Update the identifier to watch for the successor of the current
        /// room.
        fn update_successor_identifier(&self) {
            let successor_id = self
                .timeline
                .upgrade()
                .and_then(|timeline| timeline.room().successor_id().cloned());
            self.successor_room_list_info
                .set_identifiers(successor_id.into_iter().map(Into::into).collect());
        }

        /// Update the tombstoned stack page.
        fn update_tombstoned_page(&self) {
            let Some(room) = self.timeline.upgrade().map(|timeline| timeline.room()) else {
                return;
            };

            // A "real" successor must have the current room as a predecessor. We still want
            // to show the "View" button if it is only the room that matches the successor
            // ID.
            let has_successor_room =
                room.successor().is_some() || self.successor_room_list_info.local_room().is_some();
            let has_successor_id = room.successor_id().is_some();
            let has_successor = has_successor_room || has_successor_id;

            // Update description.
            let description = if has_successor {
                gettext("The conversation continues in a new room")
            } else {
                gettext("The conversation has ended")
            };
            self.tombstoned_label.set_label(&description);

            // Update button.
            if has_successor {
                let label = if has_successor_room {
                    // Translators: This is a verb, as in 'View Room'.
                    gettext("View")
                } else {
                    gettext("Join")
                };
                self.tombstoned_button.set_content_label(label);

                let is_joining_successor = self.successor_room_list_info.is_joining();
                self.tombstoned_button.set_is_loading(is_joining_successor);
            }
            self.tombstoned_button.set_visible(has_successor);
        }

        /// Whether the buffer of the composer is empty.
        ///
        /// Returns `true` if the buffer is empty or contains only whitespace.
        fn is_buffer_empty(&self) -> bool {
            let mut iter = self.message_entry.buffer().start_iter();

            if iter.is_end() {
                return true;
            }

            loop {
                if !iter.char().is_whitespace() {
                    // The buffer is not empty.
                    return false;
                }

                if !iter.forward_cursor_position() {
                    // We are at the end and we did not encounter a non-whitespace character, the
                    // buffer is empty.
                    return true;
                }
            }
        }

        /// How the text in the composer fits the length limit of the bridged
        /// network, if the room is bridged to one with a limit.
        ///
        /// Mentions count as one character here; the exact length is checked
        /// again when sending.
        fn text_length(&self) -> TextLength {
            let features = self
                .timeline
                .upgrade()
                .and_then(|timeline| timeline.room().bridge_features());
            let len = self.message_entry.buffer().char_count();
            features
                .as_ref()
                .text_length(usize::try_from(len).unwrap_or_default())
        }

        /// Update the send button and the length warning for the text in the
        /// composer.
        ///
        /// Returns whether the composer is empty.
        fn update_send_state(&self) -> bool {
            let is_empty = self.is_buffer_empty();
            let length = self.text_length();
            self.send_button
                .set_sensitive(!is_empty && length.can_send());
            self.record_voice_button.set_visible(is_empty);

            let label = &self.text_limit_label;
            match length {
                TextLength::Fine => {
                    label.set_visible(false);
                }
                TextLength::Near { remaining } => {
                    label.set_label(&remaining.to_string());
                    label.set_tooltip_text(Some(&ngettext_f(
                        // Translators: Do NOT translate the content between '{' and '}',
                        // this is a variable name.
                        "{count} character left",
                        "{count} characters left",
                        remaining,
                        &[("count", &remaining.to_string())],
                    )));
                    label.remove_css_class("error");
                    label.add_css_class("dim-label");
                    label.set_visible(true);
                }
                TextLength::Over { excess } => {
                    // A minus sign, not a hyphen.
                    label.set_label(&format!("\u{2212}{excess}"));
                    label.set_tooltip_text(Some(&ngettext_f(
                        // Translators: Do NOT translate the content between '{' and '}',
                        // this is a variable name.
                        "{count} character over the limit",
                        "{count} characters over the limit",
                        excess,
                        &[("count", &excess.to_string())],
                    )));
                    label.remove_css_class("dim-label");
                    label.add_css_class("error");
                    label.set_visible(true);
                }
            }

            is_empty
        }

        /// The current composer state.
        pub(super) fn current_composer_state(&self) -> ComposerState {
            let timeline = self.timeline.upgrade();
            self.composer_state(timeline)
        }

        /// The composer state for the given room.
        ///
        /// If the composer state does not exist, it is created.
        fn composer_state(&self, timeline: Option<Timeline>) -> ComposerState {
            let room = timeline.as_ref().map(Timeline::room);

            let timeline_key = timeline.as_ref().map(|timeline| {
                let mut key = timeline.room().room_id().to_string();

                if let Some(thread_root_id) = timeline.thread_root_id() {
                    key.push('#');
                    key.push_str(thread_root_id.as_str());
                }

                key
            });

            self.composer_states
                .borrow_mut()
                .entry(
                    room.as_ref()
                        .and_then(Room::session)
                        .map(|s| s.session_id().to_owned()),
                )
                .or_default()
                .entry(timeline_key)
                .or_insert_with(|| ComposerState::new(timeline))
                .clone()
        }

        /// Update the current composer state.
        fn update_current_composer_state(&self, old_timeline: Option<Timeline>) {
            let old_composer_state = self.composer_state(old_timeline);
            old_composer_state.attach_to_view(None);

            if let Some(handler) = self.composer_state_handler.take() {
                old_composer_state.disconnect(handler);
            }
            if let Some((handler, binding)) = self.buffer_handlers.take() {
                let prev_buffer = self.message_entry.buffer();
                prev_buffer.disconnect(handler);

                binding.unbind();
            }

            let composer_state = self.current_composer_state();
            let buffer = composer_state.buffer();
            let obj = self.obj();

            composer_state.attach_to_view(Some(&self.message_entry));
            self.completion.set_composer_state(Some(&composer_state));

            // Actions on changes in message entry.
            let text_notify_handler = buffer.connect_text_notify(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    let is_empty = imp.update_send_state();
                    imp.send_typing_notification(!is_empty);
                    imp.check_spelling();
                }
            ));

            self.update_send_state();
            // The setting may have changed since this buffer was last shown.
            self.check_spelling();

            // Markdown highlighting.
            let markdown_binding = obj
                .bind_property("markdown-enabled", &buffer, "highlight-syntax")
                .sync_create()
                .build();

            self.buffer_handlers
                .replace(Some((text_notify_handler, markdown_binding)));

            // Related event.
            let composer_state_handler = composer_state.connect_related_to_changed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    imp.update_related_event();
                }
            ));
            self.composer_state_handler
                .replace(Some(composer_state_handler));
            self.update_related_event();

            obj.notify_current_composer_state();
        }

        /// Fill the menu of the spelling languages.
        fn init_spell_language_menu(&self) {
            let automatic = gettext("Automatic");
            let installed = installed_dictionaries(DICTIONARY_DIRS);
            let choices = std::iter::once((automatic, "")).chain(
                installed
                    .iter()
                    // An underscore would mark a mnemonic.
                    .map(|name| (name.replace('_', "-"), name.as_str())),
            );

            for (label, name) in choices {
                let item = gio::MenuItem::new(Some(&label), None);
                item.set_action_and_target_value(
                    Some("message-toolbar.spell-language"),
                    Some(&name.to_variant()),
                );
                self.spell_language_menu.append_item(&item);
            }
        }

        /// Load the dictionary of the chosen language, then check the message
        /// entry with it.
        fn load_dictionary(&self) {
            let language = self.spell_checking_language.borrow().clone();

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    spell_underline::load_dictionary(language).await;
                    imp.check_spelling();
                }
            ));
        }

        /// Underline the misspelled words of the message entry, loading the
        /// dictionary first if needed.
        fn check_spelling(&self) {
            let needs_dictionary = spell_underline::update(
                &self.message_entry.buffer(),
                self.spell_checking_enabled.get(),
                &self.spell_checking_language.borrow(),
            );

            if needs_dictionary {
                self.load_dictionary();
            }
        }

        /// Update the displayed related event for the current state.
        fn update_related_event(&self) {
            let composer_state = self.current_composer_state();

            match composer_state.related_to() {
                Some(RelationInfo::Reply(event)) => {
                    self.update_for_reply(&event);
                    self.enable_sending_non_text_messages(false);
                }
                Some(RelationInfo::Edit(_)) => {
                    self.update_for_edit();
                    self.enable_sending_non_text_messages(false);
                }
                None => {
                    self.enable_sending_non_text_messages(true);
                }
            }
        }

        /// Whether a sticker can be sent: not while editing, without the
        /// permission or where the bridged network does not take them.
        pub(super) fn can_offer_stickers(&self) -> bool {
            let is_editing = matches!(
                self.current_composer_state().related_to(),
                Some(RelationInfo::Edit(_))
            );
            let can_send = self.timeline.upgrade().is_some_and(|timeline| {
                let room = timeline.room();
                room.permissions().can_send_sticker()
                    && room
                        .bridge_features()
                        .as_ref()
                        .can_send_msgtype("m.sticker")
            });

            !is_editing && can_send
        }

        /// Set up the popover of the sticker button, filled each time it opens.
        fn init_sticker_picker(&self) {
            let popover = gtk::Popover::new();
            popover.connect_show(clone!(
                #[weak(rename_to = imp)]
                self,
                move |popover| {
                    let popover = popover.clone();
                    spawn!(async move { imp.fill_sticker_picker(&popover).await });
                }
            ));
            self.sticker_button.set_popover(Some(&popover));
        }

        /// Show the packs of the current room in the given popover.
        async fn fill_sticker_picker(&self, popover: &gtk::Popover) {
            let Some(timeline) = self.timeline.upgrade() else {
                return;
            };
            let room = timeline.room();
            let Some(session) = room.session() else {
                return;
            };

            sticker_picker::show_loading(popover);
            let packs = sticker_picker::load_packs(&room).await;

            if self.timeline.upgrade().as_ref() != Some(&timeline) {
                return;
            }

            let show_previews = session
                .global_account_data()
                .should_room_show_media_previews(&room);
            let on_sticker: sticker_picker::OnChosen = Rc::new(clone!(
                #[weak(rename_to = imp)]
                self,
                #[weak]
                timeline,
                move |image| {
                    imp.sticker_button.popdown();
                    spawn!(async move { imp.send_sticker(&timeline, &image).await });
                }
            ));
            let on_emoji: sticker_picker::OnChosen = Rc::new(clone!(
                #[weak(rename_to = imp)]
                self,
                #[weak]
                timeline,
                move |image| {
                    imp.sticker_button.popdown();
                    if imp.timeline.upgrade().as_ref() == Some(&timeline) {
                        imp.insert_custom_emoji(&image);
                    }
                }
            ));
            sticker_picker::show_picker(
                popover,
                &room,
                packs,
                self.can_offer_stickers(),
                show_previews,
                on_sticker,
                on_emoji,
            );
        }

        /// Type the shortcode of the given custom emoji in the message entry.
        pub(super) fn insert_custom_emoji(&self, image: &PackImage) {
            if !self.can_compose_message() {
                return;
            }

            let buffer = self.message_entry.buffer();
            buffer.delete_selection(true, true);
            buffer.insert_at_cursor(&format!(":{}:", image.shortcode));
            self.message_entry.grab_focus();
        }

        /// Send the given image as a sticker to the given timeline.
        pub(super) async fn send_sticker(&self, timeline: &Timeline, image: &PackImage) {
            let Some(_send_guard) = self.send_guard.try_lock() else {
                return;
            };
            if !self.can_compose_message() || self.timeline.upgrade().as_ref() != Some(timeline) {
                return;
            }
            if !timeline.room().permissions().can_send_sticker() {
                toast!(
                    self.obj(),
                    gettext("You do not have the permission to send stickers in this room")
                );
                return;
            }
            if let Some(message) = bridge_sticker_rejection(&timeline.room(), image) {
                toast!(self.obj(), message);
                return;
            }

            let composer_state = self.current_composer_state();
            let reply_to = match composer_state.related_to() {
                Some(RelationInfo::Reply(message_event)) => Some(message_event.event_id()),
                Some(RelationInfo::Edit(_)) => return,
                None => None,
            };

            let result =
                outgoing_content::send_sticker(timeline, sticker_content(image), reply_to.clone())
                    .await;
            if result.is_err() {
                toast!(self.obj(), gettext("Could not send sticker"));
            }

            // Keep the text in the composer, and whatever the user started to
            // do in the meantime.
            if reply_to.is_some()
                && matches!(
                    composer_state.related_to(),
                    Some(RelationInfo::Reply(message_event))
                        if Some(message_event.event_id()) == reply_to
                )
            {
                composer_state.set_related_to(None);
            }

            self.emit_message_sent(timeline, result.is_ok());
        }

        /// Update the displayed related event for the given replied-to event.
        fn update_for_reply(&self, message_event: &MessageEventSource) {
            let Some(msgtype) = message_event.msgtype() else {
                // The event was probably redacted, we cannot reply to it anymore.
                self.clear_related_event();
                return;
            };
            let Some(timeline) = self.timeline.upgrade() else {
                return;
            };

            let room = timeline.room();
            let sender = room
                .get_or_create_members()
                .get_or_create(message_event.sender());

            let label = gettext_f(
                // Translators: Do NOT translate the content between '{' and '}',
                // this is a variable name. In this string, 'Reply' is a noun.
                "Reply to {user}",
                &[("user", LabelWithWidgets::PLACEHOLDER)],
            );
            // We do not need to watch safety settings for mentions, rooms will be watched
            // automatically.
            let pill = sender.to_pill(AvatarImageSafetySetting::None, None);

            self.related_event_header
                .set_label_and_widgets(label, vec![pill]);

            self.related_event_content
                .update_for_related_event(&msgtype, message_event, &sender);
            self.related_event_content.set_visible(true);
        }

        /// Update the displayed related event for the given edit.
        fn update_for_edit(&self) {
            // Translators: In this string, 'Edit' is a noun.
            let label = pgettext("room-history", "Edit");
            self.related_event_header
                .set_label_and_widgets::<gtk::Widget>(label, vec![]);
            self.related_event_content.set_visible(false);
        }

        /// Show the bridge commands in the chat with a bridge bot.
        fn update_bridge_commands(&self) {
            let room = self.timeline.upgrade().map(|timeline| timeline.room());
            let is_bot_chat = room.as_ref().is_some_and(|room| {
                let Some(member) = room.direct_member() else {
                    return false;
                };
                room.session()
                    .is_some_and(|session| session.bridges().bridge(member.user_id()).is_some())
            });
            self.bridge_commands_button.set_visible(is_bot_chat);
            if is_bot_chat && self.bridge_commands_button.popover().is_none() {
                self.bridge_commands_button
                    .set_popover(Some(&self.bridge_commands_popover()));
            }
        }

        /// The list of bridge commands.
        fn bridge_commands_popover(&self) -> gtk::Popover {
            let list = gtk::ListBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .css_classes(["navigation-sidebar"])
                .build();
            let commands: Vec<_> = mandelbrot_bridges::commands::BRIDGEV2_COMMANDS
                .iter()
                .filter(|command| !command.portal_only)
                .collect();
            for command in &commands {
                let title = if command.args.is_empty() {
                    command.name.to_owned()
                } else {
                    format!("{} {}", command.name, command.args)
                };
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(&title))
                    .subtitle(gettext(command.description))
                    .activatable(true)
                    .build();
                row.add_css_class("monospace-title");
                list.append(&row);
            }
            let popover = gtk::Popover::builder()
                .child(
                    &gtk::ScrolledWindow::builder()
                        .hscrollbar_policy(gtk::PolicyType::Never)
                        .propagate_natural_height(true)
                        .propagate_natural_width(true)
                        .min_content_width(300)
                        .max_content_height(360)
                        .child(&list)
                        .build(),
                )
                .build();
            // Bridges without a provisioning endpoint (Heisenbridge, legacy
            // mautrix, appservices) are driven only through the bot: ask it
            // for its commands the first time the palette opens in a chat.
            popover.connect_show(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    let Some(room) = imp.timeline.upgrade().map(|timeline| timeline.room()) else {
                        return;
                    };
                    let unmanaged = room
                        .direct_member()
                        .and_then(|member| room.session()?.bridges().bridge(member.user_id()))
                        .is_some_and(|bridge| !bridge.is_managed());
                    if unmanaged
                        && imp
                            .helped_rooms
                            .borrow_mut()
                            .insert(room.room_id().to_owned())
                    {
                        let content =
                            ruma::events::room::message::RoomMessageEventContent::text_plain(
                                mandelbrot_bridges::commands::body("help", &[], "", true),
                            );
                        let matrix_room = room.matrix_room().clone();
                        spawn_tokio!(async move {
                            if let Err(error) = matrix_room.send(content).await {
                                error!("Could not send `help` to the bridge bot: {error}");
                            }
                        });
                    }
                }
            ));
            list.connect_row_activated(clone!(
                #[weak(rename_to = imp)]
                self,
                #[weak]
                popover,
                move |_, row| {
                    popover.popdown();
                    let Some(command) = usize::try_from(row.index())
                        .ok()
                        .and_then(|index| commands.get(index))
                    else {
                        return;
                    };
                    let buffer = imp.message_entry.buffer();
                    if command.args.is_empty() {
                        // Nothing to fill in: send it right away.
                        buffer.set_text(command.name);
                        spawn!(async move {
                            imp.send_text_message().await;
                        });
                    } else {
                        buffer.set_text(&format!("{} ", command.name));
                        imp.message_entry.grab_focus();
                    }
                }
            ));
            popover
        }

        /// Toggle UI for sending non-text messages.
        ///
        /// In a bridged room, only what the other network accepts is offered
        /// (#2581).
        fn enable_sending_non_text_messages(&self, enable: bool) {
            let features = self
                .timeline
                .upgrade()
                .and_then(|timeline| timeline.room().bridge_features());
            let features = features.as_ref();
            let can_attach = ["m.image", "m.video", "m.audio", "m.file"]
                .iter()
                .any(|msgtype| features.can_send_msgtype(msgtype));

            self.attach_button.set_sensitive(enable && can_attach);
            self.record_voice_button
                .set_sensitive(enable && features.can_send_msgtype("org.matrix.msc3245.voice"));
            let obj = self.obj();
            obj.action_set_enabled(
                "message-toolbar.send-location",
                enable && Location::new().is_available() && features.can_send_location(),
            );
            obj.action_set_enabled("message-toolbar.create-poll", features.can_poll());
        }

        /// Clear the related event.
        #[template_callback]
        fn clear_related_event(&self) {
            self.current_composer_state().set_related_to(None);
        }

        /// Add a mention of the given member to the message composer.
        pub(super) fn mention_member(&self, member: &Member) {
            if !self.can_compose_message() {
                return;
            }

            let buffer = self.message_entry.buffer();
            let mut insert = buffer.iter_at_mark(&buffer.get_insert());

            // We do not need to watch safety settings for users.
            let pill = member.to_pill(AvatarImageSafetySetting::None, None);
            self.current_composer_state().add_widget(pill, &mut insert);

            self.message_entry.grab_focus();
        }

        /// Set the event to reply to.
        pub(super) fn set_reply_to(&self, event: Event) {
            if !self.can_compose_message() {
                return;
            }

            if event.event_id().is_none() {
                warn!("Cannot send reply for event that is not sent yet");
                return;
            }
            let Some(message_event) = MessageEventSource::from_event(event) else {
                warn!("Unsupported event type for reply");
                return;
            };

            self.current_composer_state()
                .set_related_to(Some(RelationInfo::Reply(message_event.into())));

            self.message_entry.grab_focus();
        }

        /// Set the event to edit.
        ///
        /// In a bridged room, the network may not accept an edit of this
        /// message anymore (#2629); then the user is told instead.
        pub(super) fn set_edit(&self, event: &Event) {
            if !self.can_compose_message() {
                return;
            }

            if event.room().bridge_features().is_none() {
                self.set_edit_source(event);
                return;
            }

            let event = event.clone();
            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    if event.bridge_allows_edit().await {
                        imp.set_edit_source(&event);
                        return;
                    }
                    let network = event
                        .room()
                        .bridge()
                        .map(|bridge| bridge.network_name())
                        .unwrap_or_default();
                    toast!(
                        imp.obj(),
                        gettext_f(
                            // Translators: Do NOT translate the content between '{' and '}',
                            // this is a variable name.
                            "This message can no longer be edited on {network}",
                            &[("network", &network)],
                        )
                    );
                }
            ));
        }

        /// Put the message of `event` in the composer, to edit it.
        fn set_edit_source(&self, event: &Event) {
            if !self.can_compose_message() {
                return;
            }

            let item = event.item();

            let Some(event_id) = item.event_id() else {
                warn!("Cannot send edit for event that is not sent yet");
                return;
            };
            let TimelineItemContent::MsgLike(msg_like) = item.content() else {
                warn!("Unsupported event type for edit");
                return;
            };
            let Some(message) = msg_like.as_message() else {
                warn!("Unsupported event type for edit");
                return;
            };

            self.current_composer_state()
                .set_edit_source(event_id.to_owned(), &message);

            self.message_entry.grab_focus();
        }

        /// Handle when a key was pressed in the message entry.
        #[template_callback]
        fn key_pressed(
            &self,
            key: gdk::Key,
            _keycode: u32,
            modifier: gdk::ModifierType,
        ) -> glib::Propagation {
            // Do not capture key press if there is a mask other than CapsLock.
            if modifier != gdk::ModifierType::NO_MODIFIER_MASK
                && modifier != gdk::ModifierType::LOCK_MASK
            {
                return glib::Propagation::Proceed;
            }

            // Send message on enter.
            if matches!(
                key,
                gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter,
            ) {
                spawn!(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    async move {
                        imp.send_text_message().await;
                    }
                ));
                return glib::Propagation::Stop;
            }

            // Clear related event on escape.
            if key == gdk::Key::Escape && self.current_composer_state().has_relation() {
                self.clear_related_event();
                return glib::Propagation::Stop;
            }

            // Edit the last message on key up, if the composer is empty and the completion
            // popover is not open.
            if matches!(key, gdk::Key::Up | gdk::Key::KP_Up)
                && !self.completion.is_visible()
                && self.is_buffer_empty()
            {
                if self
                    .obj()
                    .activate_action("room-history.edit-latest-message", None)
                    .is_err()
                {
                    error!("Could not activate `room-history.edit-latest-message` action");
                }
                return glib::Propagation::Stop;
            }

            glib::Propagation::Proceed
        }

        /// Send the text message that is currently in the message entry.
        #[template_callback]
        pub(super) async fn send_text_message(&self) {
            let Some(_send_guard) = self.send_guard.try_lock() else {
                return;
            };
            if !self.can_compose_message() {
                return;
            }
            let Some(timeline) = self.timeline.upgrade() else {
                return;
            };

            let composer_state = self.current_composer_state();
            // The state is cleared after the message is sent.
            let _hold = composer_state.hold_unsent_replies();
            let markdown_enabled = self.markdown_enabled.get();

            let Some(content) = ComposerParser::new(&composer_state, None)
                .into_message_event_content(&timeline.room(), markdown_enabled)
                .await
            else {
                return;
            };

            // The bridged network would refuse a message over its length limit;
            // keep it in the composer so it can be shortened.
            let room = timeline.room();
            let features = room.bridge_features();
            let length = features
                .as_ref()
                .text_length(content.msgtype.body().chars().count());
            if let TextLength::Over { .. } = length {
                let network = room
                    .bridge()
                    .map(|bridge| bridge.network_name())
                    .unwrap_or_default();
                let max = features.as_ref().max_text_length().unwrap_or_default();
                toast!(
                    self.obj(),
                    ngettext_f(
                        // Translators: Do NOT translate the content between '{' and '}', these
                        // are variable names.
                        "Messages on {network} can be at most {max} character long",
                        "Messages on {network} can be at most {max} characters long",
                        max,
                        &[("network", &network), ("max", &max.to_string())],
                    )
                );
                return;
            }

            // The network keeps the text but drops formatting it doesn't
            // support; say so once the message is sent.
            let formatted = match &content.msgtype {
                MessageType::Text(message) => message.formatted.as_ref(),
                MessageType::Emote(message) => message.formatted.as_ref(),
                MessageType::Notice(message) => message.formatted.as_ref(),
                _ => None,
            };
            let drops_formatting = drops_formatting(features.as_ref(), formatted);

            let related_to = composer_state.related_to();
            let is_edit = matches!(related_to, Some(RelationInfo::Edit(_)));
            let result = outgoing_content::send_message(&timeline, content, related_to).await;
            let has_new_message = result.is_ok() && !is_edit;
            if result.is_ok() && drops_formatting {
                self.toast_dropped_formatting(&room);
            }
            if let Err(failure) = result {
                let message = match failure {
                    SendFailure::Reply => gettext("Could not send reply"),
                    SendFailure::Edit => gettext("Could not send edit"),
                    SendFailure::Message => gettext("Could not send message"),
                };
                toast!(self.obj(), message);
            }

            // Clear the composer state.
            composer_state.clear();

            self.emit_message_sent(&timeline, has_new_message);
        }

        /// Open the emoji chooser in the message entry.
        #[template_callback]
        fn open_emoji(&self) {
            if !self.can_compose_message() {
                return;
            }
            self.message_entry.emit_insert_emoji();
        }

        /// Send the current location of the user.
        ///
        /// Shows a preview of the location first and asks the user to confirm
        /// the action.
        async fn send_location(&self) {
            let Some(send_guard) = self.send_guard.try_lock() else {
                return;
            };
            if !self.can_compose_message() {
                return;
            }
            let Some(timeline) = self.timeline.upgrade() else {
                return;
            };

            let location = Location::new();
            if !location.is_available() {
                return;
            }

            // Listen whether the user cancels before the location API is initialized.
            if let Err(error) = location.init().await {
                self.location_error_toast(error);
                return;
            }

            // Show the dialog as loading.
            let obj = self.obj();
            let dialog = AttachmentDialog::new(&gettext("Your Location"));
            // A live location is a state of the room, so it cannot be part of a
            // thread.
            let room = timeline.room();
            if !timeline.is_thread()
                && room.permissions().can_send_live_location()
                && room.bridge_features().as_ref().can_send_location()
            {
                dialog.enable_live_location();
            }
            let response_fut = dialog.response_future(&*obj);
            pin_mut!(response_fut);

            // Listen whether the user cancels before the location stream is ready.
            let location_stream_fut = location.into_updates_stream();
            pin_mut!(location_stream_fut);
            let (mut location_stream, response_fut) =
                match future::select(location_stream_fut, response_fut).await {
                    future::Either::Left((stream_res, response_fut)) => match stream_res {
                        // The linux location stream requires a tokio executor when
                        // dropped.
                        Ok(stream) => (TokioDrop::new(stream), response_fut),
                        Err(error) => {
                            dialog.close();
                            self.location_error_toast(error);
                            return;
                        }
                    },
                    future::Either::Right(_) => {
                        // The only possible response at this stage should be cancel.
                        return;
                    }
                };

            // Listen to location changes while waiting for the user's response.
            let mut response_fut_wrapper = Some(response_fut);
            let mut geo_uri_wrapper = None;
            loop {
                let response_fut = response_fut_wrapper.take().unwrap();

                match future::select(location_stream.next(), response_fut).await {
                    future::Either::Left((update, response_fut)) => {
                        if let Some(uri) = update {
                            dialog.set_location(&uri);
                            geo_uri_wrapper.replace(uri);
                        }
                        response_fut_wrapper.replace(response_fut);
                    }
                    future::Either::Right((response, _)) => {
                        if response == gtk::ResponseType::Ok {
                            break;
                        }

                        return;
                    }
                }
            }

            let Some(geo_uri) = geo_uri_wrapper else {
                return;
            };

            if let Some((duration, description)) = dialog.live_location() {
                // Starting a share waits for the server, which must not block
                // the composer. The manager orders the shares of a room itself.
                drop(send_guard);
                self.share_live_location(
                    &timeline,
                    description,
                    duration,
                    geo_uri,
                    location_stream,
                )
                .await;
                return;
            }
            drop(location_stream);

            let geo_uri_string = geo_uri.to_string();
            let timestamp =
                glib::DateTime::now_local().expect("Should be able to get the local timestamp");
            let location_body = gettext_f(
                // Translators: Do NOT translate the content between '{' and '}', this is a
                // variable name.
                "User Location {geo_uri} at {iso8601_datetime}",
                &[
                    ("geo_uri", &geo_uri_string),
                    (
                        "iso8601_datetime",
                        timestamp.format_iso8601().unwrap().as_str(),
                    ),
                ],
            );

            let content = RoomMessageEventContent::new(MessageType::Location(
                LocationMessageEventContent::new(location_body, geo_uri_string),
            ))
            // To avoid triggering legacy pushrules, we must always include the mentions,
            // even if they are empty.
            .add_mentions(Mentions::default());

            if timeline.wait_until_ready_for_use().await.is_err() {
                error!("Could not initialize the timeline before sending a location");
                toast!(self.obj(), gettext("Could not send location"));
                return;
            }
            let matrix_timeline = timeline.matrix_timeline();
            let handle = spawn_tokio!(async move { matrix_timeline.send(content.into()).await });

            let result = handle.await.unwrap();
            if let Err(error) = &result {
                error!("Could not send location: {error}");
                toast!(self.obj(), gettext("Could not send location"));
            }

            self.emit_message_sent(&timeline, result.is_ok());
        }

        /// Start sharing the live location in the room of `timeline`.
        async fn share_live_location(
            &self,
            timeline: &Timeline,
            description: Option<String>,
            duration: Duration,
            location: GeoUri,
            updates: TokioDrop<LocationStream>,
        ) {
            let room = timeline.room();
            let Some(session) = room.session() else {
                return;
            };

            let result = session
                .live_location()
                .start(
                    room.matrix_room().clone(),
                    description,
                    duration,
                    location,
                    updates,
                )
                .await;
            if result.is_err() {
                toast!(self.obj(), gettext("Could not share live location"));
            }

            self.emit_message_sent(timeline, result.is_ok());
        }

        /// Create a poll and send it.
        ///
        /// Opens a dialog to create the poll and asks the user to confirm the
        /// action.
        async fn create_poll(&self) {
            let Some(_send_guard) = self.send_guard.try_lock() else {
                return;
            };
            if !self.can_compose_message() {
                return;
            }
            let Some(timeline) = self.timeline.upgrade() else {
                return;
            };

            let obj = self.obj();
            let dialog = CreatePollDialog::new();
            // In a bridged room, keep to what the other network accepts (#2629).
            let features = timeline.room().bridge_features();
            let features = features.as_ref();
            dialog.set_limits(
                features.poll_max_options(),
                features.poll_option_max_length(),
                features.poll_allows_duplicate_options(),
                features.poll_allows_hidden_votes(),
                features.poll_requires_multiple_choice(),
            );
            let Some(content) = dialog.response_future(&*obj).await else {
                return;
            };

            if timeline.wait_until_ready_for_use().await.is_err() {
                error!("Could not initialize the timeline before sending a poll");
                toast!(self.obj(), gettext("Could not send poll"));
                return;
            }
            let matrix_timeline = timeline.matrix_timeline();
            let handle = spawn_tokio!(async move {
                matrix_timeline
                    .send(AnyMessageLikeEventContent::UnstablePollStart(
                        content.into(),
                    ))
                    .await
            });

            let result = handle.await.expect("task was not aborted");
            if let Err(error) = &result {
                error!("Could not send poll: {error}");
                toast!(self.obj(), gettext("Could not send poll"));
            }

            self.emit_message_sent(&timeline, result.is_ok());
        }

        /// Tell that something was sent to the given timeline.
        ///
        /// `has_new_message` is `false` for an edit, or if sending failed.
        fn emit_message_sent(&self, timeline: &Timeline, has_new_message: bool) {
            self.obj()
                .emit_by_name::<()>("message-sent", &[timeline, &has_new_message]);
        }

        /// Show a toast for the given location error;
        fn location_error_toast(&self, error: LocationError) {
            let msg = match error {
                LocationError::Cancelled => gettext("The location request has been cancelled"),
                LocationError::Disabled => gettext("The location services are disabled"),
                LocationError::Other => gettext("Could not retrieve current location"),
            };

            toast!(self.obj(), msg);
        }

        /// Say that the bridged network of `room` does not show some of the
        /// formatting that was just sent.
        fn toast_dropped_formatting(&self, room: &Room) {
            let network = room
                .bridge()
                .map(|bridge| bridge.network_name())
                .unwrap_or_default();
            toast!(
                self.obj(),
                crate::gettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', this
                    // is a variable name.
                    "Some formatting won’t show on {network}",
                    &[("network", &network)],
                )
            );
        }

        /// Send the attachment with the given data to the given timeline.
        ///
        /// Use this when the attachment was made for a timeline and the
        /// current one might have changed since, because the user can open
        /// another room while a future is pending.
        async fn send_attachment_to(
            &self,
            timeline: &Timeline,
            source: AttachmentSource,
            mime: mime::Mime,
            info: AttachmentInfo,
            thumbnail: Option<Thumbnail>,
            caption: Option<Caption>,
        ) {
            // Check the file against what the bridged network accepts (#2581).
            if let Some(message) = bridge_file_rejection(timeline, &source, &mime, &info) {
                toast!(self.obj(), message);
                return;
            }

            // Say if the network drops formatting of the caption, like for a
            // text message.
            let room = timeline.room();
            let formatted = caption
                .as_ref()
                .and_then(|caption| caption.content.formatted.as_ref());
            let drops_formatting = drops_formatting(room.bridge_features().as_ref(), formatted);

            let result =
                outgoing_content::send_attachment(timeline, source, mime, info, thumbnail, caption)
                    .await;
            if result.is_err() {
                toast!(self.obj(), gettext("Could not send file"));
            } else if drops_formatting {
                self.toast_dropped_formatting(&room);
            }

            self.emit_message_sent(timeline, result.is_ok());
        }

        /// Start recording a voice message.
        #[template_callback]
        fn start_voice_recording(&self) {
            if !self.can_compose_message() || self.recorder.borrow().is_some() {
                return;
            }

            match AudioRecorder::start() {
                Ok(recorder) => {
                    self.recorder.replace(Some(recorder));
                    self.recording_time_label.set_label("0:00");
                    self.recording_level_bar.set_value(0.0);
                    self.update_visible_page();

                    glib::timeout_add_local(
                        Duration::from_millis(100),
                        clone!(
                            #[weak(rename_to = imp)]
                            self,
                            #[upgrade_or]
                            glib::ControlFlow::Break,
                            move || imp.voice_recording_tick()
                        ),
                    );
                }
                Err(_) => {
                    toast!(
                        self.obj(),
                        gettext(
                            "Could not start recording. Check that the microphone is accessible."
                        )
                    );
                }
            }
        }

        /// Update the recording UI periodically while a voice message is being
        /// recorded.
        fn voice_recording_tick(&self) -> glib::ControlFlow {
            let borrow = self.recorder.borrow();
            let Some(recorder) = &*borrow else {
                // The recording was sent or cancelled.
                return glib::ControlFlow::Break;
            };

            if recorder.has_error() {
                drop(borrow);
                self.discard_voice_recording();
                toast!(self.obj(), gettext("Could not record voice message"));

                return glib::ControlFlow::Break;
            }

            let elapsed = recorder.elapsed();
            let elapsed_secs = elapsed.as_secs();
            self.recording_time_label.set_label(&format!(
                "{}:{:02}",
                elapsed_secs / 60,
                elapsed_secs % 60
            ));
            self.recording_level_bar.set_value(recorder.last_peak());

            if elapsed >= MAX_RECORDING_DURATION {
                drop(borrow);

                // Stop the recording and send it when the maximum duration is
                // reached.
                spawn!(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    async move {
                        imp.send_voice_recording().await;
                    }
                ));

                return glib::ControlFlow::Break;
            }

            glib::ControlFlow::Continue
        }

        /// Cancel the ongoing voice message recording, if any, and discard the
        /// recorded audio.
        #[template_callback]
        fn cancel_voice_recording(&self) {
            self.discard_voice_recording();
        }

        /// Discard the ongoing voice message recording, if any.
        fn discard_voice_recording(&self) {
            if let Some(recorder) = self.recorder.take() {
                recorder.cancel();
                self.update_visible_page();
            }
        }

        /// Stop the ongoing voice message recording and send it.
        #[template_callback]
        async fn send_voice_recording(&self) {
            let Some(_send_guard) = self.send_guard.try_lock() else {
                return;
            };
            // The recording belongs to the timeline that is open now. Stopping
            // the recorder waits for the pipeline, for up to a few seconds, and
            // the user can open another room in the meantime: the recording
            // must still be sent to this one.
            let Some(timeline) = self.timeline.upgrade() else {
                return;
            };
            let Some(recorder) = self.recorder.take() else {
                return;
            };
            self.update_visible_page();

            let audio = match recorder.stop().await {
                Ok(audio) => audio,
                Err(AudioRecorderError::NoData) => {
                    toast!(self.obj(), gettext("The voice message is empty"));
                    return;
                }
                Err(_) => {
                    toast!(self.obj(), gettext("Could not record voice message"));
                    return;
                }
            };

            let info = AttachmentInfo::Voice(BaseAudioInfo {
                duration: Some(audio.duration),
                size: (audio.data.len() as u64).try_into().ok(),
                waveform: Some(audio.waveform),
            });
            let source = AttachmentSource::Data {
                bytes: audio.data,
                filename: "voice-message.ogg".to_owned(),
            };
            let mime = "audio/ogg"
                .parse()
                .expect("audio/ogg should be a valid MIME type");

            self.send_attachment_to(&timeline, source, mime, info, None, None)
                .await;
        }

        /// Send the given texture as an image to the given timeline.
        ///
        /// Shows a preview of the image first and asks the user to confirm the
        /// action.
        async fn send_image(&self, timeline: &Timeline, image: gdk::Texture) {
            let Some(_send_guard) = self.send_guard.try_lock() else {
                return;
            };

            let obj = self.obj();
            let filename = filename_for_mime(Some(mime::IMAGE_PNG.as_ref()), None);
            let dialog = AttachmentDialog::new(&filename);
            dialog.enable_caption(
                caption_limit(timeline, &mime::IMAGE_PNG),
                Some(&timeline.room()),
                self.markdown_enabled.get(),
            );
            dialog.set_image(&image);

            if dialog.response_future(&*obj).await != gtk::ResponseType::Ok {
                return;
            }

            // Encoding a big image takes a while, do not block the UI.
            let texture = image.clone();
            let bytes = spawn_blocking(move || texture.save_to_png_bytes()).await;
            let filesize = bytes.len().try_into().ok();

            let (mut base_info, thumbnail) = ImageInfoLoader::from(image)
                .load_info_and_thumbnail(filesize, &*obj)
                .await;
            base_info.size = filesize.map(Into::into);

            let info = AttachmentInfo::Image(base_info);
            let source = AttachmentSource::Data {
                bytes: bytes.to_vec(),
                filename,
            };
            let caption = dialog.caption().await;
            self.send_attachment_to(timeline, source, mime::IMAGE_PNG, info, thumbnail, caption)
                .await;
        }

        /// Select a file to send.
        #[template_callback]
        async fn select_file(&self) {
            let obj = self.obj();
            let dialog = gtk::FileDialog::builder()
                .title(gettext("Select File"))
                .modal(true)
                .accept_label(gettext("Select"))
                .build();

            let window = obj.root().and_downcast::<gtk::Window>();
            self.send_chosen_file(dialog.open_future(window.as_ref()))
                .await;
        }

        /// Send the file that the user picks with the given file chooser.
        ///
        /// It goes to the timeline that is current when this is called.
        pub(super) async fn send_chosen_file(
            &self,
            chooser: impl Future<Output = Result<gio::File, glib::Error>>,
        ) {
            let Some(_send_guard) = self.send_guard.try_lock() else {
                return;
            };
            if !self.can_compose_message() {
                return;
            }
            let Some(timeline) = self.timeline.upgrade() else {
                return;
            };

            match chooser.await {
                Ok(file) => {
                    self.send_file_inner(&timeline, file).await;
                }
                Err(error) => {
                    if error.matches(gtk::DialogError::Dismissed) {
                        debug!("File dialog dismissed by user");
                    } else {
                        error!("Could not open file: {error:?}");
                        toast!(self.obj(), gettext("Could not open file"));
                    }
                }
            }
        }

        /// Send the given file.
        ///
        /// Shows a preview of the file first, if possible, and asks the user to
        /// confirm the action.
        ///
        /// Returns `false` if the composer cannot take the file, because no
        /// message can be written or another one is being sent.
        pub(super) async fn send_file(&self, file: gio::File) -> bool {
            if !self.can_compose_message() {
                return false;
            }
            let Some(timeline) = self.timeline.upgrade() else {
                return false;
            };

            self.send_file_to(&timeline, file).await
        }

        /// Like [`Self::send_file()`], for the given timeline.
        ///
        /// The caller checks that we can send a message there, before anything
        /// is awaited.
        ///
        /// Returns `false` if another message is being sent.
        async fn send_file_to(&self, timeline: &Timeline, file: gio::File) -> bool {
            let Some(_send_guard) = self.send_guard.try_lock() else {
                return false;
            };

            if timeline.wait_until_ready_for_use().await.is_err() {
                error!("Could not initialize the timeline before sending a file");
                toast!(self.obj(), gettext("Could not send file"));
                return false;
            }

            self.send_file_inner(timeline, file).await;
            true
        }

        /// Preview the given file and send it to the given timeline.
        ///
        /// The caller chooses the timeline before anything is awaited: another
        /// app can make us show another room in the meantime, and the file is
        /// still for the room where the user started to send it.
        async fn send_file_inner(&self, timeline: &Timeline, file: gio::File) {
            let obj = self.obj();

            let Some(path) = file.path() else {
                warn!("Could not read file: file does not have a path");
                toast!(obj, gettext("Error reading file"));
                return;
            };

            let file_info = match FileInfo::try_from_file(&file).await {
                Ok(file_info) => file_info,
                Err(error) => {
                    warn!("Could not read file info: {error}");
                    toast!(obj, gettext("Error reading file"));
                    return;
                }
            };

            // Show the dialog as loading.
            let dialog = AttachmentDialog::new(&file_info.filename);
            dialog.enable_caption(
                caption_limit(timeline, &file_info.mime),
                Some(&timeline.room()),
                self.markdown_enabled.get(),
            );
            let response_fut = dialog.response_future(&*obj);
            pin_mut!(response_fut);

            // Listen whether the user cancels before the document preview is ready.
            let (document_preview, response_fut) = {
                let document_preview_fut =
                    attachment_info::load_document_preview(&file, &file_info, &*obj);
                pin_mut!(document_preview_fut);

                match future::select(document_preview_fut, response_fut).await {
                    future::Either::Left(result) => result,
                    future::Either::Right(_) => {
                        // The only possible response at this stage should be cancel.
                        return;
                    }
                }
            };

            if let Some((preview, source)) = &document_preview {
                dialog.set_document_preview(&preview.texture, *source);
            } else {
                dialog.set_file(file.clone());
            }

            if response_fut.await != gtk::ResponseType::Ok {
                return;
            }

            let (info, thumbnail) =
                attachment_info::load_attachment_info(&file, &file_info, &*obj).await;
            // Send the thumbnail that was shown to the user, unless they turned it off.
            let thumbnail = thumbnail.or_else(|| {
                document_preview
                    .filter(|_| dialog.includes_document_preview())
                    .map(|(preview, _)| preview.thumbnail)
            });

            let source = path.into();
            let caption = dialog.caption().await;
            self.send_attachment_to(timeline, source, file_info.mime, info, thumbnail, caption)
                .await;
        }

        /// Read the file data from the clipboard and send it.
        pub(super) async fn read_clipboard_file(&self) {
            // What is pasted is for this room, even if reading it takes a while,
            // so check now that we can send it there.
            if !self.can_compose_message() {
                return;
            }
            let Some(timeline) = self.timeline.upgrade() else {
                return;
            };
            let obj = self.obj();
            let clipboard = obj.clipboard();
            let formats = clipboard.formats();

            if formats.contains_type(gdk::Texture::static_type()) {
                // There is an image in the clipboard.
                match clipboard
                    .read_value_future(gdk::Texture::static_type(), glib::Priority::DEFAULT)
                    .await
                {
                    Ok(value) => match value.get::<gdk::Texture>() {
                        Ok(texture) => {
                            self.send_image(&timeline, texture).await;
                            return;
                        }
                        Err(error) => warn!("Could not get GdkTexture from value: {error}"),
                    },
                    Err(error) => warn!("Could not get GdkTexture from the clipboard: {error}"),
                }

                toast!(obj, gettext("Error getting image from clipboard"));
            } else if formats.contains_type(gio::File::static_type()) {
                // There is a file in the clipboard.
                match clipboard
                    .read_value_future(gio::File::static_type(), glib::Priority::DEFAULT)
                    .await
                {
                    Ok(value) => match value.get::<gio::File>() {
                        Ok(file) => {
                            self.send_file_to(&timeline, file).await;
                            return;
                        }
                        Err(error) => warn!("Could not get file from value: {error}"),
                    },
                    Err(error) => warn!("Could not get file from the clipboard: {error}"),
                }

                toast!(obj, gettext("Error getting file from clipboard"));
            }
        }

        /// Handle a click on the related event.
        ///
        /// Scrolls to the corresponding event.
        #[template_callback]
        fn handle_related_event_click(&self) {
            if let Some(related_to) = self.current_composer_state().related_to()
                && self
                    .obj()
                    .activate_action(
                        "room-history.scroll-to-event",
                        Some(&TimelineEventItemId::EventId(related_to.event_id()).to_variant()),
                    )
                    .is_err()
            {
                error!("Could not activate `room-history.scroll-to-event` action");
            }
        }

        /// Paste the content of the clipboard into the message entry.
        #[template_callback]
        fn paste_from_clipboard(&self) {
            if !self.can_compose_message() {
                return;
            }

            let formats = self.obj().clipboard().formats();

            // We only handle files and supported images.
            if formats.contains_type(gio::File::static_type())
                || formats.contains_type(gdk::Texture::static_type())
            {
                self.message_entry
                    .stop_signal_emission_by_name("paste-clipboard");
                spawn!(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    async move {
                        imp.read_clipboard_file().await;
                    }
                ));
            }
        }

        /// Copy the content of the message entry to the clipboard.
        #[template_callback]
        fn copy_to_clipboard(&self) {
            self.message_entry
                .stop_signal_emission_by_name("copy-clipboard");
            self.copy_buffer_selection_to_clipboard();
        }

        /// Cut the content of the message entry to the clipboard.
        #[template_callback]
        fn cut_to_clipboard(&self) {
            self.message_entry
                .stop_signal_emission_by_name("cut-clipboard");
            self.copy_buffer_selection_to_clipboard();
            self.message_entry.buffer().delete_selection(true, true);
        }

        // Copy the selection in the message entry to the clipboard while replacing
        // mentions.
        fn copy_buffer_selection_to_clipboard(&self) {
            let buffer = self.message_entry.buffer();
            let Some((start, end)) = buffer.selection_bounds() else {
                return;
            };

            let composer_state = self.current_composer_state();
            let body = ComposerParser::new(&composer_state, Some((start, end))).into_plain_text();

            self.obj().clipboard().set_text(&body);
        }

        /// Send a typing notification for the given typing state.
        fn send_typing_notification(&self, typing: bool) {
            let Some(timeline) = self.timeline.upgrade() else {
                return;
            };
            let room = timeline.room();

            let Some(session) = room.session() else {
                return;
            };

            if !session.settings().typing_enabled() {
                return;
            }

            room.send_typing_notification(typing);
        }

        /// Join or view the successor of the room, if possible.
        #[template_callback]
        async fn join_or_view_successor(&self) {
            let Some(room) = self.timeline.upgrade().map(|timeline| timeline.room()) else {
                return;
            };
            let Some(session) = room.session() else {
                return;
            };

            if !room.is_tombstoned() {
                return;
            }
            let obj = self.obj();

            if let Some(successor) = room
                .successor()
                .or_else(|| self.successor_room_list_info.local_room())
            {
                let Some(window) = obj.root().and_downcast::<Window>() else {
                    return;
                };

                window.session_view().select_room(successor);
            } else if let Some(successor_id) = room.successor_id().cloned() {
                // Route the successor room ID via the server of the sender of the tombstone
                // event, which is likely to know the room.
                let matrix_room = room.matrix_room().clone();
                let tombstone_event = spawn_tokio!(async move {
                    matrix_room
                        .get_state_event_static::<RoomTombstoneEventContent>()
                        .await
                })
                .await
                .expect("task was not aborted")
                .ok()
                .flatten();

                let via = tombstone_event
                    .and_then(|raw_event| raw_event.deserialize().ok())
                    .map(|event| event.sender().server_name().to_owned())
                    .into_iter()
                    .collect();

                if let Err(error) = session
                    .room_list()
                    .join_by_id_or_alias(successor_id.into(), via)
                    .await
                {
                    toast!(obj, error);
                }
            }
        }

        /// Disconnect the signal handlers of this toolbar.
        fn disconnect_signals(&self) {
            if let Some(timeline) = self.timeline.upgrade() {
                let room = timeline.room();

                for handler in self.room_handlers.take() {
                    room.disconnect(handler);
                }

                for handler in self.permission_handlers.take() {
                    room.permissions().disconnect(handler);
                }
            }
        }
    }
}

glib::wrapper! {
    /// A toolbar with different actions to send messages.
    pub struct MessageToolbar(ObjectSubclass<imp::MessageToolbar>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl MessageToolbar {
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// Add a mention of the given member to the message composer.
    pub(crate) fn mention_member(&self, member: &Member) {
        self.imp().mention_member(member);
    }

    /// Set the event to reply to.
    pub(crate) fn set_reply_to(&self, event: Event) {
        self.imp().set_reply_to(event);
    }

    /// Set the event to edit.
    pub(crate) fn set_edit(&self, event: &Event) {
        self.imp().set_edit(event);
    }

    /// Focus the composer, now or when the permission to send messages is
    /// loaded.
    pub(crate) fn focus_composer(&self) {
        self.imp().focus_composer();
    }

    /// Send the given file.
    ///
    /// Shows a preview of the file first, if possible, and asks the user to
    /// confirm the action.
    ///
    /// Returns `false` if the composer cannot take the file.
    pub(crate) async fn send_file(&self, file: gio::File) -> bool {
        self.imp().send_file(file).await
    }

    /// Handle a paste action.
    pub(crate) fn handle_paste_action(&self) {
        let imp = self.imp();

        if !imp.can_compose_message() {
            return;
        }

        spawn!(clone!(
            #[weak]
            imp,
            async move {
                imp.read_clipboard_file().await;
            }
        ));
    }

    /// Connect to the signal emitted when a message was sent.
    ///
    /// The arguments are the timeline where it was sent, and whether there is a
    /// new message in it, i.e. it is not an edit and sending didn't fail.
    pub(crate) fn connect_message_sent<F: Fn(&Self, &Timeline, bool) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_closure(
            "message-sent",
            false,
            glib::closure_local!(
                move |obj: Self, timeline: Timeline, has_new_message: bool| {
                    f(&obj, &timeline, has_new_message);
                }
            ),
        )
    }
}

/// Whether the bridged network with these features drops some of the
/// formatting.
fn drops_formatting(features: Option<&RoomFeatures>, formatted: Option<&FormattedBody>) -> bool {
    formatted.is_some_and(|formatted| !features.unsupported_formatting(&formatted.body).is_empty())
}

/// The caption that the bridged network of `timeline`'s room accepts with a
/// file of the given type.
fn caption_limit(timeline: &Timeline, mime: &mime::Mime) -> CaptionLimit {
    let msgtype = match mime.type_() {
        mime::IMAGE => "m.image",
        mime::VIDEO => "m.video",
        mime::AUDIO => "m.audio",
        _ => "m.file",
    };
    let features = timeline.room().bridge_features();
    features.as_ref().caption_limit(msgtype)
}

/// Why the bridged network would not accept a file of this width, height or
/// duration, if it would not.
fn media_rejection(check: mandelbrot_bridges::gate::MediaCheck, network: &str) -> Option<String> {
    use mandelbrot_bridges::gate::MediaCheck;

    match check {
        MediaCheck::Ok
        | MediaCheck::TooBig {
            max_width: None,
            max_height: None,
        } => None,
        MediaCheck::TooBig {
            max_width: Some(width),
            max_height: Some(height),
        } => Some(crate::gettext_f(
            // Translators: Do NOT translate the content between '{' and '}', these are
            // variable names.
            "This file is too big for {network}, which accepts up to {width}×{height} pixels",
            &[
                ("network", network),
                ("width", &width.to_string()),
                ("height", &height.to_string()),
            ],
        )),
        MediaCheck::TooBig {
            max_width: Some(max),
            max_height: None,
        } => Some(crate::gettext_f(
            // Translators: Do NOT translate the content between '{' and '}', these are
            // variable names.
            "This file is too wide for {network}, which accepts up to {max} pixels",
            &[("network", network), ("max", &max.to_string())],
        )),
        MediaCheck::TooBig {
            max_width: None,
            max_height: Some(max),
        } => Some(crate::gettext_f(
            // Translators: Do NOT translate the content between '{' and '}', these are
            // variable names.
            "This file is too tall for {network}, which accepts up to {max} pixels",
            &[("network", network), ("max", &max.to_string())],
        )),
        MediaCheck::TooLong { max_duration } => Some(crate::gettext_f(
            // Translators: Do NOT translate the content between '{' and '}', these are
            // variable names.
            "This file is too long for {network}, which accepts up to {duration}",
            &[
                ("network", network),
                (
                    "duration",
                    &crate::session::CallState::format_duration(max_duration),
                ),
            ],
        )),
    }
}

/// Why the bridged network of `timeline`'s room would not accept this
/// attachment, if it would not.
fn bridge_file_rejection(
    timeline: &Timeline,
    source: &AttachmentSource,
    mime: &mime::Mime,
    info: &AttachmentInfo,
) -> Option<String> {
    use mandelbrot_bridges::gate::MediaSize;

    let room = timeline.room();
    let features = room.bridge_features()?;
    let msgtype = match info {
        AttachmentInfo::Image(_) => "m.image",
        AttachmentInfo::Video(_) => "m.video",
        AttachmentInfo::Audio(_) => "m.audio",
        AttachmentInfo::Voice(_) => "org.matrix.msc3245.voice",
        AttachmentInfo::File(_) => "m.file",
    };
    let size = match source {
        AttachmentSource::Data { bytes, .. } => bytes.len() as u64,
        AttachmentSource::File(path) => std::fs::metadata(path).map_or(0, |m| m.len()),
    };
    let network = room
        .bridge()
        .map(|bridge| bridge.network_name())
        .unwrap_or_default();
    let media = match info {
        AttachmentInfo::Image(image) => MediaSize {
            width: image.width.map(u64::from),
            height: image.height.map(u64::from),
            duration: None,
        },
        AttachmentInfo::Video(video) => MediaSize {
            width: video.width.map(u64::from),
            height: video.height.map(u64::from),
            duration: video.duration,
        },
        AttachmentInfo::Audio(audio) | AttachmentInfo::Voice(audio) => MediaSize {
            duration: audio.duration,
            ..MediaSize::default()
        },
        AttachmentInfo::File(_) => MediaSize::default(),
    };
    bridge_rejection(
        Some(&features).check_file(msgtype, mime.essence_str(), size),
        Some(&features).check_media(msgtype, media),
        &network,
    )
}

/// Why the bridged network of `room` would not accept this sticker, if it would
/// not.
fn bridge_sticker_rejection(room: &Room, image: &PackImage) -> Option<String> {
    let features = room.bridge_features()?;
    let (file, media) = Some(&features).check_sticker(image.info.as_ref());
    let network = room
        .bridge()
        .map(|bridge| bridge.network_name())
        .unwrap_or_default();

    bridge_rejection(file, media, &network)
}

/// The message about a file that failed the checks of the bridged `network`.
fn bridge_rejection(
    file: mandelbrot_bridges::gate::FileCheck,
    media: mandelbrot_bridges::gate::MediaCheck,
    network: &str,
) -> Option<String> {
    use mandelbrot_bridges::gate::FileCheck;

    match file {
        FileCheck::Ok => media_rejection(media, network),
        FileCheck::Unsupported => Some(crate::gettext_f(
            // Translators: Do NOT translate the content between '{' and '}', this is a
            // variable name.
            "{network} does not accept this kind of file",
            &[("network", network)],
        )),
        FileCheck::TooLarge { max_size } => Some(crate::gettext_f(
            // Translators: Do NOT translate the content between '{' and '}', these are
            // variable names.
            "This file is too large for {network}, which accepts up to {size}",
            &[("network", network), ("size", &glib::format_size(max_size))],
        )),
    }
}
