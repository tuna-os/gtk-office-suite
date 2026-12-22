use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::{gdk, glib, glib::clone, prelude::*};

use super::ContentFormat;
use crate::gettext_f;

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
        size_label: TemplateChild<gtk::Label>,
        /// The size of the file, in bytes, if it is known.
        size: Cell<Option<u64>>,
        /// The filename of the file.
        #[property(get, set = Self::set_filename, explicit_notify, nullable)]
        filename: RefCell<Option<String>>,
        /// Whether this file should be displayed in a compact format.
        #[property(get, set = Self::set_compact, explicit_notify)]
        compact: Cell<bool>,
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
        fn constructed(&self) {
            self.parent_constructed();
            self.update_style();

            // Open the file by clicking anywhere on the card. The button does the same for
            // the keyboard and assistive technologies.
            let click = gtk::GestureClick::builder()
                .button(gdk::BUTTON_PRIMARY)
                .build();
            click.connect_released(clone!(
                #[weak(rename_to = imp)]
                self,
                move |gesture, _, _, _| {
                    let obj = imp.obj();
                    if !imp.compact.get() && obj.activate_action("event.file-open", None).is_ok() {
                        gesture.set_state(gtk::EventSequenceState::Claimed);
                    }
                }
            ));
            self.obj().add_controller(click);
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
            self.update_style();
            self.update_size_label();
            self.obj().notify_compact();
        }

        /// Set the size of the file, in bytes.
        pub(super) fn set_size(&self, size: Option<u64>) {
            self.size.set(size);
            self.update_size_label();
        }

        /// Show the file as a card, except in the compact format.
        fn update_style(&self) {
            let obj = self.obj();

            if self.compact.get() {
                obj.remove_css_class("file-card");
            } else {
                obj.add_css_class("file-card");
            }
        }

        /// Update the label with the size of the file.
        fn update_size_label(&self) {
            let size = self.size.get().filter(|_| !self.compact.get());

            if let Some(size) = size {
                self.size_label.set_label(&glib::format_size(size));
            }
            self.size_label.set_visible(size.is_some());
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

    /// Set the size of the file, in bytes, if it is known.
    pub(crate) fn set_size(&self, size: Option<u64>) {
        self.imp().set_size(size);
    }

    /// Set the format of the content to present.
    pub(crate) fn set_format(&self, format: ContentFormat) {
        self.set_compact(matches!(
            format,
            ContentFormat::Compact | ContentFormat::Ellipsized
        ));
    }
}

impl Default for MessageFile {
    fn default() -> Self {
        Self::new()
    }
}
