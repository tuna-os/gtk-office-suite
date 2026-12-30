use std::time::{Duration, SystemTime};

use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{gdk, gio, glib, glib::clone};
use mandelbrot_bridges::gate::CaptionLimit;

use crate::{
    components::MediaContentViewer,
    gettext_f,
    session::format_local_time,
    spawn,
    utils::{OneshotNotifier, media::document::PreviewSource},
};

/// How long a live location can be shared, in the order of the choices of the
/// `duration_row`.
const LIVE_LOCATION_DURATIONS: [Duration; 3] = [
    Duration::from_mins(15),
    Duration::from_hours(1),
    Duration::from_hours(8),
];

mod imp {
    use std::cell::OnceCell;

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(
        resource = "/org/tunaos/mandelbrot/ui/session_view/room_history/message_toolbar/attachment_dialog.ui"
    )]
    pub struct AttachmentDialog {
        #[template_child]
        cancel_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) send_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) media: TemplateChild<MediaContentViewer>,
        #[template_child]
        pub(super) caption_list: TemplateChild<gtk::ListBox>,
        /// The text to send with the attachment.
        #[template_child]
        pub(super) caption_row: TemplateChild<adw::EntryRow>,
        /// The options for the preview of a document.
        #[template_child]
        pub(super) document_preview_list: TemplateChild<gtk::ListBox>,
        /// Whether to send the preview of a document.
        #[template_child]
        pub(super) include_preview_row: TemplateChild<adw::SwitchRow>,
        /// The options to share a live location.
        #[template_child]
        pub(super) live_location_list: TemplateChild<gtk::ListBox>,
        #[template_child]
        pub(super) live_location_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub(super) duration_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub(super) description_row: TemplateChild<adw::EntryRow>,
        notifier: OnceCell<OneshotNotifier<Option<()>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for AttachmentDialog {
        const NAME: &'static str = "AttachmentDialog";
        type Type = super::AttachmentDialog;
        type ParentType = adw::Dialog;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for AttachmentDialog {
        fn constructed(&self) {
            self.parent_constructed();

            self.set_loading(true);
        }
    }

    impl WidgetImpl for AttachmentDialog {
        fn grab_focus(&self) -> bool {
            let loading = !self.send_button.is_sensitive();

            if loading {
                self.cancel_button.grab_focus()
            } else {
                self.send_button.grab_focus()
            }
        }
    }

    impl AdwDialogImpl for AttachmentDialog {
        fn closed(&self) {
            self.notifier().notify();
        }
    }

    #[gtk::template_callbacks]
    impl AttachmentDialog {
        /// Set whether this dialog is loading.
        fn set_loading(&self, loading: bool) {
            let was_loading = !self.send_button.is_sensitive();
            self.send_button.set_sensitive(!loading);

            // This is called for every update of the location, only move the
            // focus when the loading starts or ends.
            if was_loading == loading {
                return;
            }

            // Someone writing a caption or choosing the options of a live
            // location must not have the focus moved to the Send button, or
            // their next key press sends what they did not finish.
            let is_editing = self
                .obj()
                .root()
                .and_then(|root| root.focus())
                .is_some_and(|focus| {
                    focus.is_ancestor(&*self.caption_list)
                        || focus.is_ancestor(&*self.live_location_list)
                });
            if !is_editing {
                self.grab_focus();
            }
        }

        /// The notifier to send the response.
        fn notifier(&self) -> &OneshotNotifier<Option<()>> {
            self.notifier
                .get_or_init(|| OneshotNotifier::new("AttachmentDialog"))
        }

        /// Set the image to preview.
        pub(super) fn set_image(&self, image: &gdk::Texture) {
            self.media.view_image(image);
            self.set_loading(false);
        }

        /// Set the file to preview.
        pub(super) async fn set_file(&self, file: gio::File) {
            self.media.view_file(file.into(), None).await;
            self.set_loading(false);
        }

        /// Set the preview of the document to send.
        pub(super) fn set_document_preview(&self, preview: &gdk::Texture, source: PreviewSource) {
            let subtitle = match source {
                PreviewSource::Embedded => gettext(
                    "People in this room will see this image. It may be older than the document.",
                ),
                PreviewSource::Rendered => gettext(
                    "People in this room will see this image of the first page. It may look different from the document.",
                ),
            };
            self.include_preview_row.set_subtitle(&subtitle);
            self.document_preview_list.set_visible(true);
            self.set_image(preview);
        }

        /// Whether the user wants to send the preview of the document.
        pub(super) fn includes_document_preview(&self) -> bool {
            // Do not use `is_visible()`, it depends on the ancestors and this is called
            // when the dialog is closed.
            self.document_preview_list.get_visible() && self.include_preview_row.is_active()
        }

        /// Set the location to preview.
        pub(super) fn set_location(&self, geo_uri: &geo_uri::GeoUri) {
            self.media.view_location(geo_uri);
            self.update_live_location_rows();
            self.set_loading(false);
        }

        /// The duration chosen to share the live location.
        pub(super) fn duration(&self) -> Duration {
            LIVE_LOCATION_DURATIONS
                .get(self.duration_row.selected() as usize)
                .copied()
                .unwrap_or(LIVE_LOCATION_DURATIONS[0])
        }

        /// Show when the live location would stop being shared.
        #[template_callback]
        fn update_live_location_rows(&self) {
            let end_time = format_local_time(SystemTime::now() + self.duration());
            self.duration_row.set_subtitle(&gettext_f(
                // Translators: Do NOT translate the content between '{' and '}', this is a
                // variable name.
                "Ends at {time}",
                &[("time", &end_time)],
            ));
        }

        /// Emit the signal that the user wants to send the attachment.
        #[template_callback]
        fn send(&self) {
            // Enter in the caption field must wait for the preview too.
            if !self.send_button.is_sensitive() {
                return;
            }

            self.notifier().notify_value(Some(()));
            self.obj().close();
        }

        /// Present the dialog and wait for the user to select a response.
        ///
        /// The response is [`gtk::ResponseType::Ok`] if the user clicked on
        /// send, otherwise it is [`gtk::ResponseType::Cancel`].
        pub(super) async fn response_future(&self, parent: &gtk::Widget) -> gtk::ResponseType {
            let receiver = self.notifier().listen();

            self.obj().present(Some(parent));

            if receiver.await.is_some() {
                gtk::ResponseType::Ok
            } else {
                gtk::ResponseType::Cancel
            }
        }
    }
}

glib::wrapper! {
    /// A dialog to preview an attachment before sending it.
    pub struct AttachmentDialog(ObjectSubclass<imp::AttachmentDialog>)
        @extends gtk::Widget, adw::Dialog,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::ShortcutManager;
}

impl AttachmentDialog {
    /// Create an attachment dialog with the given title.
    ///
    /// Its initial state is loading.
    pub fn new(title: &str) -> Self {
        glib::Object::builder().property("title", title).build()
    }

    /// Set the image to preview.
    pub(crate) fn set_image(&self, image: &gdk::Texture) {
        self.imp().set_image(image);
    }

    /// Set the file to preview.
    pub(crate) fn set_file(&self, file: gio::File) {
        let imp = self.imp();

        spawn!(clone!(
            #[weak]
            imp,
            async move {
                imp.set_file(file).await;
            }
        ));
    }

    /// Set the preview of the document to send.
    ///
    /// This shows a switch to choose whether to send the preview.
    pub(crate) fn set_document_preview(&self, preview: &gdk::Texture, source: PreviewSource) {
        self.imp().set_document_preview(preview, source);
    }

    /// Whether the user wants to send the preview of the document.
    ///
    /// Always `false` if no document preview was set.
    pub(crate) fn includes_document_preview(&self) -> bool {
        self.imp().includes_document_preview()
    }

    /// Show the field to write a caption, unless it would be lost.
    pub(crate) fn enable_caption(&self, limit: CaptionLimit) {
        let imp = self.imp();
        let max_length = match limit {
            // `0` means no limit for the entry.
            CaptionLimit::Unlimited => 0,
            CaptionLimit::Max(max) => max.try_into().unwrap_or(i32::MAX),
            CaptionLimit::Unsupported => return,
        };
        imp.caption_row.set_max_length(max_length);
        imp.caption_list.set_visible(true);
    }

    /// The caption that the user wrote, if any.
    pub(crate) fn caption(&self) -> Option<String> {
        let text = self.imp().caption_row.text();
        let caption = text.trim();
        (!caption.is_empty()).then(|| caption.to_owned())
    }

    /// Create an attachment dialog to preview and send a location.
    pub(crate) fn set_location(&self, geo_uri: &geo_uri::GeoUri) {
        self.imp().set_location(geo_uri);
    }

    /// Offer to share the live location instead of the current one.
    pub(crate) fn enable_live_location(&self) {
        let imp = self.imp();
        imp.live_location_list.set_visible(true);
        // Leave some room for the map.
        self.set_content_height(560);
    }

    /// The duration and description of the live location, if the user wants to
    /// share it.
    pub(crate) fn live_location(&self) -> Option<(Duration, Option<String>)> {
        let imp = self.imp();
        // Do not use `is_visible()`, it depends on the ancestors and this is
        // called when the dialog is closed.
        if !imp.live_location_list.get_visible() || !imp.live_location_row.is_active() {
            return None;
        }

        let text = imp.description_row.text();
        let description = text.trim();
        let description = (!description.is_empty()).then(|| description.to_owned());

        Some((imp.duration(), description))
    }

    /// Present the dialog and wait for the user to select a response.
    ///
    /// The response is [`gtk::ResponseType::Ok`] if the user clicked on send,
    /// otherwise it is [`gtk::ResponseType::Cancel`].
    pub(crate) async fn response_future(
        &self,
        parent: &impl IsA<gtk::Widget>,
    ) -> gtk::ResponseType {
        self.imp().response_future(parent.upcast_ref()).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tests::BUILD_DIR;

    #[gtk::test]
    fn document_preview_can_be_left_out() {
        adw::init().unwrap();
        let resource = gio::Resource::load(format!("{BUILD_DIR}/src/ui-resources.gresource"))
            .expect("Could not load gresource file");
        gio::resources_register(&resource);

        let dialog = AttachmentDialog::new("document.odt");
        let imp = dialog.imp();

        // It is not possible to send until the lookup for a preview has finished.
        assert!(!imp.send_button.is_sensitive());
        assert!(!imp.document_preview_list.get_visible());
        assert!(!dialog.includes_document_preview());

        let texture = gdk::MemoryTexture::new(
            1,
            1,
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_static(&[0; 4]),
            4,
        );
        dialog.set_document_preview(texture.upcast_ref(), PreviewSource::Rendered);

        let subtitle = imp.include_preview_row.subtitle().unwrap();
        assert!(subtitle.contains("first page"), "{subtitle}");

        assert!(imp.send_button.is_sensitive());
        assert_eq!(imp.media.texture().as_ref(), Some(texture.upcast_ref()));
        assert!(imp.document_preview_list.get_visible());
        assert!(dialog.includes_document_preview());

        // The choice is read after the dialog is closed, when it has no visible
        // ancestor.
        dialog.set_visible(false);
        assert!(dialog.includes_document_preview());

        imp.include_preview_row.set_active(false);
        assert!(!dialog.includes_document_preview());
    }

    #[gtk::test]
    fn live_location_has_a_finite_duration() {
        adw::init().unwrap();
        let resource = gio::Resource::load(format!("{BUILD_DIR}/src/ui-resources.gresource"))
            .expect("Could not load gresource file");
        gio::resources_register(&resource);

        let dialog = AttachmentDialog::new("Your Location");
        let imp = dialog.imp();
        assert!(!imp.live_location_list.get_visible());
        assert_eq!(dialog.live_location(), None);

        dialog.enable_live_location();
        assert!(imp.live_location_list.get_visible());
        // It is off by default.
        assert_eq!(dialog.live_location(), None);

        imp.live_location_row.set_active(true);
        let choices = imp.duration_row.model().unwrap().n_items();
        assert_eq!(choices as usize, LIVE_LOCATION_DURATIONS.len());
        for (index, duration) in (0..).zip(LIVE_LOCATION_DURATIONS) {
            imp.duration_row.set_selected(index);
            assert_eq!(dialog.live_location(), Some((duration, None)));
            let subtitle = imp.duration_row.subtitle().unwrap();
            assert!(subtitle.starts_with("Ends at "), "{subtitle}");
        }

        imp.description_row.set_text(" Walk ");
        let (_, description) = dialog.live_location().unwrap();
        assert_eq!(description.as_deref(), Some("Walk"));
    }

    #[gtk::test]
    fn caption_keeps_to_the_limit() {
        adw::init().unwrap();
        let resource = gio::Resource::load(format!("{BUILD_DIR}/src/ui-resources.gresource"))
            .expect("Could not load gresource file");
        gio::resources_register(&resource);

        let dialog = AttachmentDialog::new("image.png");
        let imp = dialog.imp();

        dialog.enable_caption(CaptionLimit::Unsupported);
        assert!(!imp.caption_list.get_visible());

        dialog.enable_caption(CaptionLimit::Max(5));
        assert!(imp.caption_list.get_visible());
        assert_eq!(dialog.caption(), None);
        imp.caption_row.set_text("Größer");
        assert_eq!(dialog.caption().as_deref(), Some("Größe"));
    }

    #[gtk::test]
    fn loading_does_not_take_the_focus_from_the_caption() {
        adw::init().unwrap();
        let resource = gio::Resource::load(format!("{BUILD_DIR}/src/ui-resources.gresource"))
            .expect("Could not load gresource file");
        gio::resources_register(&resource);

        let window = adw::Window::new();
        window.present();
        let dialog = AttachmentDialog::new("image.png");
        dialog.enable_caption(CaptionLimit::Unlimited);
        dialog.present(Some(&window));
        let imp = dialog.imp();
        assert!(imp.caption_row.grab_focus());

        let texture = gdk::MemoryTexture::new(
            1,
            1,
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_static(&[0; 4]),
            4,
        );
        dialog.set_image(texture.upcast_ref());

        assert!(imp.send_button.is_sensitive());
        let focus = gtk::prelude::GtkWindowExt::focus(&window).expect("something has the focus");
        assert!(
            focus.is_ancestor(&*imp.caption_row),
            "the focus moved to {focus:?}"
        );
        window.close();
    }

    #[gtk::test]
    fn location_updates_do_not_take_the_focus_from_the_options() {
        adw::init().unwrap();
        let resource = gio::Resource::load(format!("{BUILD_DIR}/src/ui-resources.gresource"))
            .expect("Could not load gresource file");
        gio::resources_register(&resource);

        let window = adw::Window::new();
        window.present();
        let dialog = AttachmentDialog::new("Your Location");
        dialog.enable_live_location();
        dialog.present(Some(&window));
        let imp = dialog.imp();
        imp.live_location_row.set_active(true);
        let geo_uri: geo_uri::GeoUri = "geo:1,2".parse().unwrap();

        let rows: [&gtk::Widget; 3] = [
            imp.live_location_row.upcast_ref(),
            imp.duration_row.upcast_ref(),
            imp.description_row.upcast_ref(),
        ];
        for row in rows {
            // The first update finishes the loading, the next ones must not
            // move the focus either.
            for _ in 0..2 {
                assert!(row.grab_focus());
                dialog.set_location(&geo_uri);

                let focus =
                    gtk::prelude::GtkWindowExt::focus(&window).expect("something has the focus");
                assert!(
                    &focus == row || focus.is_ancestor(row),
                    "the focus moved to {focus:?}"
                );
            }
        }
        window.close();
    }
}
