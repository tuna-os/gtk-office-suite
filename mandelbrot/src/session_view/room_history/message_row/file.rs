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
        matrix::{FileMessageExt, MediaMessage, MessageCacheKey},
        media::{
            FrameDimensions,
            image::{ImageRequestPriority, ThumbnailDownloader, ThumbnailSettings},
        },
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
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MessageFile {
        const NAME: &'static str = "ContentMessageFile";
        type Type = super::MessageFile;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);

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

            self.update_thumbnail();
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
                    imp.update_thumbnail();
                }
            ));
            self.join_rule_handler.replace(Some(join_rule_handler));

            let global_account_data_handler = session
                .global_account_data()
                .connect_media_previews_enabled_changed(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.update_thumbnail();
                    }
                ));
            self.global_account_data_handler
                .replace(Some(global_account_data_handler));

            self.room.set(Some(room));
        }

        /// Show or hide the thumbnail for the current state.
        fn update_thumbnail(&self) {
            let should_show = !self.compact.get()
                && self.room.upgrade().is_some_and(|room| {
                    room.session().is_some_and(|session| {
                        session
                            .global_account_data()
                            .should_room_show_media_previews(&room)
                    })
                });

            if !should_show {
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
