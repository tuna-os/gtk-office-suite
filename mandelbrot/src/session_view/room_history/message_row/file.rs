use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::{gdk, glib, glib::clone, prelude::*};
use ruma::{
    api::client::media::get_content_thumbnail::v3::Method,
    events::room::message::FileMessageEventContent,
};
use tracing::warn;

use super::ContentFormat;
use crate::{
    gettext_f,
    session::Room,
    spawn,
    utils::{
        LoadingState,
        calendar_event::{self, CalendarEvent},
        matrix::{FileMessageExt, MediaMessage, MessageCacheKey, open_data_in_default_app},
        media::{
            FrameDimensions,
            image::{ImageRequestPriority, ThumbnailDownloader, ThumbnailSettings},
        },
        received_file,
    },
};

/// The maximum dimensions of the thumbnail.
///
/// Must be the same as the `pixel-size` in the template.
const THUMBNAIL_DIMENSIONS: FrameDimensions = FrameDimensions {
    width: 96,
    height: 96,
};

mod imp {
    use std::cell::{Cell, RefCell};

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate, glib::Properties)]
    #[template(
        resource = "/org/tunaos/mandelbrot/ui/session_view/room_history/message_row/file.ui"
    )]
    #[properties(wrapper_type = super::MessageFile)]
    pub struct MessageFile {
        #[template_child]
        thumbnail: TemplateChild<gtk::Image>,
        #[template_child]
        calendar_card: TemplateChild<gtk::Box>,
        #[template_child]
        calendar_title: TemplateChild<gtk::Label>,
        #[template_child]
        calendar_when: TemplateChild<gtk::Label>,
        #[template_child]
        calendar_location: TemplateChild<gtk::Label>,
        #[template_child]
        file_row: TemplateChild<gtk::Box>,
        /// The filename of the file.
        #[property(get, set = Self::set_filename, explicit_notify, nullable)]
        filename: RefCell<Option<String>>,
        /// Whether this file should be displayed in a compact format.
        #[property(get, set = Self::set_compact, explicit_notify)]
        compact: Cell<bool>,
        /// The room where the message was sent.
        room: glib::WeakRef<Room>,
        join_rule_handler: RefCell<Option<glib::SignalHandlerId>>,
        global_account_data_handler: RefCell<Option<glib::SignalHandlerId>>,
        /// The file message to display.
        file_message: RefCell<Option<FileMessageEventContent>>,
        /// The cache key for the current file message.
        ///
        /// We only try to reload the thumbnail if the key changes. This is to
        /// avoid reloading it when a local echo changes to a remote echo.
        cache_key: RefCell<MessageCacheKey>,
        /// The loading state of the thumbnail.
        thumbnail_state: Cell<LoadingState>,
        /// The task loading the thumbnail, if any.
        thumbnail_task: RefCell<Option<glib::JoinHandle<()>>>,
        /// The loading state of the calendar event.
        calendar_state: Cell<LoadingState>,
        /// The task loading the calendar event, if any.
        calendar_task: RefCell<Option<glib::JoinHandle<()>>>,
        /// The content of the calendar file that the card shows.
        calendar_data: RefCell<Option<Vec<u8>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MessageFile {
        const NAME: &'static str = "ContentMessageFile";
        type Type = super::MessageFile;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);

            klass.set_accessible_role(gtk::AccessibleRole::Group);
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for MessageFile {
        fn dispose(&self) {
            self.clear();
        }
    }

    impl WidgetImpl for MessageFile {}
    impl BinImpl for MessageFile {}

    #[gtk::template_callbacks]
    impl MessageFile {
        /// Set the filename of the file.
        fn set_filename(&self, filename: Option<String>) {
            let filename = filename.filter(|s| !s.is_empty());

            if filename == *self.filename.borrow() {
                return;
            }

            let obj = self.obj();
            let accessible_label = if let Some(filename) = &filename {
                gettext_f("File: {filename}", &[("filename", filename)])
            } else {
                gettext("File")
            };
            obj.update_property(&[gtk::accessible::Property::Label(&accessible_label)]);

            self.filename.replace(filename);
            obj.notify_filename();
        }

        /// Set whether this file should be displayed in a compact format.
        fn set_compact(&self, compact: bool) {
            if self.compact.get() == compact {
                return;
            }

            self.compact.set(compact);
            self.obj().notify_compact();
        }

        /// Set the file message to display.
        pub(super) fn set_file_message(
            &self,
            file_message: FileMessageEventContent,
            room: &Room,
            format: ContentFormat,
            cache_key: MessageCacheKey,
        ) {
            let filename = MediaMessage::from(file_message.clone()).display_name();
            self.set_filename(Some(filename));
            self.set_compact(matches!(
                format,
                ContentFormat::Compact | ContentFormat::Ellipsized
            ));

            self.file_message.replace(Some(file_message));

            let should_reload = self.cache_key.borrow().should_reload(&cache_key);
            self.cache_key.replace(cache_key);

            if should_reload {
                self.clear();
                self.connect_room(room);
            }

            self.update_previews();
        }

        /// Listen to the changes in the given room and its session that decide
        /// whether media previews are shown.
        fn connect_room(&self, room: &Room) {
            let Some(session) = room.session() else {
                return;
            };

            let join_rule_handler = room.join_rule().connect_value_notify(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    imp.update_previews();
                }
            ));
            self.join_rule_handler.replace(Some(join_rule_handler));

            let global_account_data_handler = session
                .global_account_data()
                .connect_media_previews_enabled_changed(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_previews();
                    }
                ));
            self.global_account_data_handler
                .replace(Some(global_account_data_handler));

            self.room.set(Some(room));
        }

        /// Whether the previews of this file are allowed: it is not shown
        /// compact, and the room shows media previews.
        fn previews_allowed(&self) -> bool {
            !self.compact.get()
                && self.room.upgrade().is_some_and(|room| {
                    room.session().is_some_and(|session| {
                        session
                            .global_account_data()
                            .should_room_show_media_previews(&room)
                    })
                })
        }

        /// Show or hide the previews for the current state.
        fn update_previews(&self) {
            self.update_thumbnail();
            self.update_calendar();
        }

        /// Show or hide the thumbnail for the current state.
        fn update_thumbnail(&self) {
            if !self.previews_allowed() {
                self.reset_thumbnail();
            } else if self.thumbnail_state.get() == LoadingState::Initial {
                // Only load the thumbnail if it was not loaded before.
                self.thumbnail_state.set(LoadingState::Loading);

                let task = spawn!(
                    glib::Priority::LOW,
                    clone!(
                        #[weak(rename_to = imp)]
                        self,
                        async move {
                            imp.load_thumbnail().await;
                        }
                    )
                );
                self.thumbnail_task.replace(Some(task));
            }
        }

        /// Load the thumbnail that the sender attached to the message, if any.
        ///
        /// The file itself is never downloaded or rendered to make a preview.
        async fn load_thumbnail(&self) {
            let Some(client) = self
                .room
                .upgrade()
                .and_then(|room| room.session())
                .map(|session| session.client())
            else {
                return;
            };
            let Some(file_message) = self.file_message.borrow().clone() else {
                return;
            };
            let Some(source) = file_message.thumbnail_source() else {
                return;
            };

            let scale_factor = self.obj().scale_factor().try_into().unwrap_or(1);
            let downloader = ThumbnailDownloader {
                main: source,
                alt: None,
            };
            let settings = ThumbnailSettings {
                dimensions: THUMBNAIL_DIMENSIONS.scale(scale_factor),
                method: Method::Scale,
                animated: false,
                prefer_thumbnail: true,
            };

            match downloader
                .download(client, settings, ImageRequestPriority::Default)
                .await
            {
                Ok(image) => {
                    self.thumbnail
                        .set_paintable(Some(&gdk::Paintable::from(image)));
                    self.thumbnail.set_visible(true);
                    self.thumbnail_state.set(LoadingState::Ready);
                }
                Err(error) => {
                    warn!("Could not load file thumbnail: {error}");
                    self.thumbnail_state.set(LoadingState::Error);
                }
            }
        }

        /// Whether the file message is a calendar file that says it is small
        /// enough to read. A message with no size is a normal file, because
        /// the download cannot be bounded.
        fn is_readable_calendar_file(&self) -> bool {
            let file_message = self.file_message.borrow();
            let Some(file_message) = file_message.as_ref() else {
                return false;
            };
            let info = file_message.info.as_deref();
            let filename = self.filename.borrow();

            calendar_event::is_calendar_file(
                info.and_then(|info| info.mimetype.as_deref()),
                filename.as_deref().unwrap_or_default(),
            ) && calendar_event::within_size_cap(info.and_then(|info| info.size).map(u64::from))
        }

        /// Show or hide the calendar event for the current state.
        fn update_calendar(&self) {
            if !self.previews_allowed() || !self.is_readable_calendar_file() {
                self.reset_calendar();
            } else if self.calendar_state.get() == LoadingState::Initial {
                // Only load the file if it was not loaded before.
                self.calendar_state.set(LoadingState::Loading);

                let task = spawn!(
                    glib::Priority::LOW,
                    clone!(
                        #[weak(rename_to = imp)]
                        self,
                        async move {
                            imp.load_calendar().await;
                        }
                    )
                );
                self.calendar_task.replace(Some(task));
            }
        }

        /// Fetch the calendar file and show its event.
        ///
        /// If the file cannot be loaded or read, the normal file row stays.
        async fn load_calendar(&self) {
            let Some(client) = self
                .room
                .upgrade()
                .and_then(|room| room.session())
                .map(|session| session.client())
            else {
                return;
            };
            let Some(file_message) = self.file_message.borrow().clone() else {
                return;
            };

            let data = match MediaMessage::from(file_message).into_content(&client).await {
                Ok(data) => data,
                Err(error) => {
                    warn!("Could not load calendar file: {error}");
                    self.calendar_state.set(LoadingState::Error);
                    return;
                }
            };

            // The size in the message is only what the sender claims, so the
            // length of what came is checked too.
            let event = if data.len() <= calendar_event::MAX_ICS_SIZE {
                CalendarEvent::parse(&data)
            } else {
                None
            };
            let Some(event) = event else {
                self.calendar_state.set(LoadingState::Error);
                return;
            };

            let title = if event.summary.is_empty() {
                self.filename.borrow().clone().unwrap_or_default()
            } else {
                event.summary.clone()
            };
            self.calendar_title.set_label(&title);
            self.calendar_when.set_label(&event.when());
            self.calendar_location.set_label(&event.location);
            self.calendar_location
                .set_visible(!event.location.is_empty());

            self.calendar_data.replace(Some(data));
            self.calendar_card.set_visible(true);
            self.file_row.set_visible(false);
            self.calendar_state.set(LoadingState::Ready);
        }

        /// Hand the calendar file to the calendar app, to add its event.
        ///
        /// The app asks the user what to do with it. Nothing is added or
        /// answered from here.
        #[template_callback]
        fn add_to_calendar(&self) {
            let Some(data) = self.calendar_data.borrow().clone() else {
                return;
            };
            let filename = calendar_event::ics_file_name(&received_file::file_name(
                self.filename.borrow().as_deref().unwrap_or_default(),
            ));
            let obj = self.obj().clone();

            spawn!(async move {
                open_data_in_default_app(&filename, &data, &obj).await;
            });
        }

        /// Show the file row again and stop loading the calendar event.
        fn reset_calendar(&self) {
            if let Some(task) = self.calendar_task.take() {
                task.abort();
            }

            self.calendar_state.set(LoadingState::Initial);
            self.calendar_data.take();

            if let Some(card) = self.calendar_card.try_get() {
                card.set_visible(false);
            }
            if let Some(file_row) = self.file_row.try_get() {
                file_row.set_visible(true);
            }
        }

        /// Remove the thumbnail and stop loading it.
        fn reset_thumbnail(&self) {
            if let Some(task) = self.thumbnail_task.take() {
                task.abort();
            }

            self.thumbnail_state.set(LoadingState::Initial);

            if let Some(thumbnail) = self.thumbnail.try_get() {
                thumbnail.set_visible(false);
                thumbnail.set_paintable(gdk::Paintable::NONE);
            }
        }

        /// Reset the state of this widget.
        fn clear(&self) {
            self.reset_thumbnail();
            self.reset_calendar();

            if let Some(room) = self.room.upgrade() {
                if let Some(handler) = self.join_rule_handler.take() {
                    room.join_rule().disconnect(handler);
                }

                if let Some(handler) = self.global_account_data_handler.take()
                    && let Some(session) = room.session()
                {
                    session.global_account_data().disconnect(handler);
                }
            }

            self.room.set(None);
        }
    }
}

glib::wrapper! {
    /// A widget displaying an interface to download the content of a file message.
    pub struct MessageFile(ObjectSubclass<imp::MessageFile>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl MessageFile {
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// Set the file message to display.
    pub(crate) fn set_file_message(
        &self,
        file_message: FileMessageEventContent,
        room: &Room,
        format: ContentFormat,
        cache_key: MessageCacheKey,
    ) {
        self.imp()
            .set_file_message(file_message, room, format, cache_key);
    }
}

impl Default for MessageFile {
    fn default() -> Self {
        Self::new()
    }
}
