//! Register a self-hosted bridge with a Beeper account (#2596), like
//! `bbctl register`: Beeper's homeserver creates the bridge's appservice
//! registration, which the user then gives to the bridge they run.

use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{gio, glib, glib::clone};
use mandelbrot_bridges::{
    beeper::{self, BeeperClient, SelfHostedRegistration, is_valid_self_hosted_name},
    provisioning::http_client,
};
use tracing::warn;

use crate::{session::Session, session_list::SessionInfoExt, spawn, spawn_tokio, toast};

mod imp {
    use std::cell::{OnceCell, RefCell};

    use super::*;

    #[derive(Debug, Default)]
    pub struct RegisterBridgeDialog {
        pub(super) session: OnceCell<Session>,
        pub(super) toolbar: OnceCell<adw::ToolbarView>,
        pub(super) registration: RefCell<Option<SelfHostedRegistration>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RegisterBridgeDialog {
        const NAME: &'static str = "RegisterBridgeDialog";
        type Type = super::RegisterBridgeDialog;
        type ParentType = adw::Dialog;
    }

    impl ObjectImpl for RegisterBridgeDialog {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_title(&gettext("Register Self-Hosted Bridge"));
            obj.set_content_width(440);
            let toolbar = adw::ToolbarView::new();
            toolbar.add_top_bar(&adw::HeaderBar::new());
            obj.set_child(Some(&toolbar));
            self.toolbar.set(toolbar).unwrap();
        }
    }

    impl WidgetImpl for RegisterBridgeDialog {}
    impl AdwDialogImpl for RegisterBridgeDialog {}
}

glib::wrapper! {
    /// A dialog to register a self-hosted bridge with a Beeper account.
    pub struct RegisterBridgeDialog(ObjectSubclass<imp::RegisterBridgeDialog>)
        @extends gtk::Widget, adw::Dialog,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl RegisterBridgeDialog {
    pub(crate) fn new(session: &Session) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().session.set(session.clone()).unwrap();
        obj.show_form();
        obj
    }

    fn set_content(&self, content: &impl IsA<gtk::Widget>) {
        self.imp().toolbar.get().unwrap().set_content(Some(content));
    }

    fn page() -> (gtk::ScrolledWindow, gtk::Box) {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(24)
            .margin_top(12)
            .margin_bottom(24)
            .margin_start(12)
            .margin_end(12)
            .build();
        let clamp = adw::Clamp::builder()
            .maximum_size(400)
            .child(&content)
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .child(&clamp)
            .build();
        (scrolled, content)
    }

    fn pill(label: &str) -> gtk::Button {
        gtk::Button::builder()
            .label(label)
            .use_underline(true)
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .build()
    }

    /// Ask for the bridge's name.
    fn show_form(&self) {
        let (scrolled, content) = Self::page();
        content.append(
            &gtk::Label::builder()
                .label(gettext(
                    "Run a bridge yourself and connect it to your Beeper account. Beeper \
                     creates its registration; you give it to the bridge you run.",
                ))
                .wrap(true)
                .justify(gtk::Justification::Center)
                .build(),
        );
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        let name_row = adw::EntryRow::builder()
            .title(gettext("Bridge Name"))
            .activates_default(true)
            .build();
        list.append(&name_row);
        content.append(&list);
        content.append(
            &gtk::Label::builder()
                .label(gettext(
                    "Lowercase letters, digits and dashes, like “whatsapp”. Beeper names self‑hosted bridges with “sh‑” in front.",
                ))
                .wrap(true)
                .xalign(0.0)
                .css_classes(["dimmed", "caption"])
                .build(),
        );
        let register = Self::pill(&gettext("_Register"));
        register.set_sensitive(false);
        name_row.connect_changed(clone!(
            #[weak]
            register,
            move |row| register.set_sensitive(is_valid_self_hosted_name(&bridge_name(&row.text())))
        ));
        name_row.connect_entry_activated(clone!(
            #[weak]
            register,
            move |_| register.emit_clicked()
        ));
        register.connect_clicked(clone!(
            #[weak(rename_to = obj)]
            self,
            #[weak]
            name_row,
            move |button| {
                let name = bridge_name(&name_row.text());
                if !is_valid_self_hosted_name(&name) {
                    return;
                }
                button.set_sensitive(false);
                spawn!(async move {
                    obj.register(name).await;
                });
            }
        ));
        content.append(&register);
        self.set_content(&scrolled);
        name_row.grab_focus();
    }

    async fn register(&self, name: String) {
        let session = self.imp().session.get().unwrap().clone();
        let client = session.client();
        let Some(access_token) = client.access_token() else {
            return;
        };
        let homeserver = client.homeserver();
        let username = session.user_id().localpart().to_owned();
        let bridge = name;
        let handle = spawn_tokio!(async move {
            let api = BeeperClient::new(http_client(), beeper::DEFAULT_DOMAIN)?;
            api.register_self_hosted(&homeserver, &username, &access_token, &bridge)
                .await
        });
        match handle.await.expect("task was not aborted") {
            Ok(registration) => {
                self.show_result(&registration);
                self.imp().registration.replace(Some(registration));
            }
            Err(error) => {
                warn!("Could not register the self-hosted bridge: {error}");
                toast!(self, crate::session::bridges::user_facing_error(&error));
                self.show_form();
            }
        }
    }

    /// Show what to configure the bridge with.
    fn show_result(&self, registration: &SelfHostedRegistration) {
        let (scrolled, content) = Self::page();
        let status = adw::StatusPage::builder()
            .icon_name("checkmark-symbolic")
            .title(gettext("Bridge Registered"))
            .description(gettext(
                "Save the registration for the bridge, and set its homeserver to these \
                 values. The bridge appears in Bridges once it connects.",
            ))
            .css_classes(["compact"])
            .build();
        content.append(&status);

        let group = adw::PreferencesGroup::new();
        let session = self.imp().session.get().unwrap();
        for (title, value) in [
            (
                gettext("Homeserver URL"),
                registration.homeserver_url.clone(),
            ),
            (
                gettext("Homeserver Domain"),
                registration.homeserver_domain.clone(),
            ),
            (gettext("Your User ID"), session.user_id().to_string()),
        ] {
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(glib::markup_escape_text(&value))
                .subtitle_selectable(true)
                .css_classes(["property"])
                .build();
            let copy = gtk::Button::builder()
                .icon_name("copy-symbolic")
                .tooltip_text(gettext("Copy"))
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            copy.connect_clicked(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_| {
                    obj.clipboard().set_text(&value);
                    toast!(obj, gettext("Copied to clipboard"));
                }
            ));
            row.add_suffix(&copy);
            group.add(&row);
        }
        content.append(&group);

        let save = Self::pill(&gettext("_Save Registration…"));
        save.connect_clicked(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_| {
                spawn!(async move {
                    obj.save_registration().await;
                });
            }
        ));
        content.append(&save);
        self.set_content(&scrolled);
    }

    async fn save_registration(&self) {
        let Some(registration) = self.imp().registration.borrow().clone() else {
            return;
        };
        let file_dialog = gtk::FileDialog::builder()
            .title(gettext("Save Registration"))
            .initial_name("registration.yaml")
            .modal(true)
            .build();
        let root = self.root().and_downcast::<gtk::Window>();
        let Ok(file) = file_dialog.save_future(root.as_ref()).await else {
            return;
        };
        // JSON is valid YAML, so bridges read this as `registration.yaml`.
        let text = serde_json::to_string_pretty(&registration.registration).unwrap_or_default();
        if let Err(error) = file
            .replace_contents_future(
                text.into_bytes(),
                None,
                false,
                gio::FileCreateFlags::PRIVATE | gio::FileCreateFlags::REPLACE_DESTINATION,
            )
            .await
        {
            warn!("Could not save the bridge registration: {:?}", error.1);
            toast!(self, gettext("Could not save the registration"));
        } else {
            toast!(self, gettext("Registration saved"));
        }
    }
}

/// The self-hosted bridge name for what the user typed: Beeper's `sh-`
/// prefix is added when it is missing.
fn bridge_name(text: &str) -> String {
    let text = text.trim();
    if text.starts_with("sh-") {
        text.to_owned()
    } else {
        format!("sh-{text}")
    }
}
