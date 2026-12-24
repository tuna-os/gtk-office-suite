//! The bridge login wizard (#2587): one page per login step, built from the
//! step the bridge sends.

use std::collections::BTreeMap;

use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{glib, glib::clone};
use mandelbrot_bridges::provisioning::{
    DisplayType, InputField, InputFieldType, LoginStep, LoginStepType, ProvisioningClient, errcode,
};
use tracing::warn;

use crate::{
    contrib::QRCode,
    session::{Bridge, BridgeManager, bridges::user_facing_error},
    spawn, spawn_tokio,
};

/// A form field: its ID, how to read its value, whether it is required, and
/// the pattern the value must match.
type FieldGetter = (String, Box<dyn Fn() -> String>, bool, Option<regex::Regex>);

mod imp {
    use std::cell::{OnceCell, RefCell};

    use super::*;

    #[derive(Debug, Default)]
    pub struct BridgeLoginDialog {
        pub(super) manager: OnceCell<BridgeManager>,
        pub(super) bridge: OnceCell<Bridge>,
        /// The login to refresh, for a re-login.
        pub(super) relogin: RefCell<Option<String>>,
        pub(super) client: RefCell<Option<ProvisioningClient>>,
        /// The step being shown.
        pub(super) step: RefCell<Option<LoginStep>>,
        /// Whether the login finished, so closing doesn't cancel it.
        pub(super) finished: std::cell::Cell<bool>,
        /// Increases on every step change, so a stale long-poll result is
        /// ignored.
        pub(super) generation: std::cell::Cell<u64>,
        /// The login flow in progress, to start it again if the bridge
        /// loses it.
        pub(super) flow_id: RefCell<Option<String>>,
        /// Whether the flow was already started again since the user started
        /// it, so a bridge that keeps losing it ends on the error page.
        pub(super) restarted: std::cell::Cell<bool>,
        pub(super) toolbar: OnceCell<adw::ToolbarView>,
        /// The steps, sliding from one to the next.
        pub(super) stack: OnceCell<gtk::Stack>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for BridgeLoginDialog {
        const NAME: &'static str = "BridgeLoginDialog";
        type Type = super::BridgeLoginDialog;
        type ParentType = adw::Dialog;
    }

    impl ObjectImpl for BridgeLoginDialog {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_content_width(440);
            obj.set_content_height(560);

            let toolbar = adw::ToolbarView::new();
            toolbar.add_top_bar(&adw::HeaderBar::new());
            let stack = gtk::Stack::builder()
                .transition_type(gtk::StackTransitionType::SlideLeft)
                .vhomogeneous(false)
                .build();
            // Drop the previous step once the new one has slid in.
            stack.connect_transition_running_notify(|stack| {
                if stack.is_transition_running() {
                    return;
                }
                let visible = stack.visible_child();
                let mut child = stack.first_child();
                while let Some(widget) = child {
                    child = widget.next_sibling();
                    if Some(&widget) != visible.as_ref() {
                        stack.remove(&widget);
                    }
                }
            });
            toolbar.set_content(Some(&stack));
            obj.set_child(Some(&toolbar));
            self.toolbar.set(toolbar).unwrap();
            self.stack.set(stack).unwrap();
        }
    }

    impl WidgetImpl for BridgeLoginDialog {}

    impl AdwDialogImpl for BridgeLoginDialog {
        fn closed(&self) {
            // Abandon an unfinished login so the bridge can free it.
            if self.finished.get() {
                return;
            }
            let client = self.client.borrow().clone();
            let step = self.step.borrow().clone();
            if let (Some(client), Some(step)) = (client, step) {
                spawn_tokio!(async move {
                    if let Err(error) = client.cancel_login(&step.login_id).await {
                        warn!("Could not cancel bridge login: {error}");
                    }
                });
            }
        }
    }
}

glib::wrapper! {
    /// A dialog to log in to a network through a bridge.
    pub struct BridgeLoginDialog(ObjectSubclass<imp::BridgeLoginDialog>)
        @extends gtk::Widget, adw::Dialog,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl BridgeLoginDialog {
    /// A dialog to add an account to `bridge`, or refresh `relogin`.
    pub(crate) fn new(manager: &BridgeManager, bridge: &Bridge, relogin: Option<String>) -> Self {
        let obj: Self = glib::Object::new();
        let imp = obj.imp();
        imp.manager.set(manager.clone()).unwrap();
        imp.bridge.set(bridge.clone()).unwrap();
        imp.relogin.replace(relogin);
        obj.set_title(&crate::gettext_f(
            // Translators: Do NOT translate the content between '{' and '}', this is a
            // variable name, e.g. "Log In to WhatsApp".
            "Log In to {network}",
            &[("network", &bridge.network_name())],
        ));
        obj.show_flows();
        obj
    }

    fn bridge(&self) -> &Bridge {
        self.imp().bridge.get().expect("bridge is set")
    }

    fn set_content(&self, content: &impl IsA<gtk::Widget>) {
        let imp = self.imp();
        imp.generation.set(imp.generation.get() + 1);
        let stack = imp.stack.get().unwrap();
        stack.add_child(content);
        stack.set_visible_child(content);
    }

    /// A scrollable, centred page.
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

    fn pill_button(label: &str, suggested: bool) -> gtk::Button {
        let button = gtk::Button::builder()
            .label(label)
            .use_underline(true)
            .halign(gtk::Align::Center)
            .css_classes(["pill"])
            .build();
        if suggested {
            button.add_css_class("suggested-action");
        }
        button
    }

    /// Show a spinner with `label` below it.
    pub(super) fn show_loading(&self, label: &str) {
        let status = adw::StatusPage::builder()
            .title(label)
            .paintable(&adw::SpinnerPaintable::new(Some(
                &self.clone().upcast::<gtk::Widget>(),
            )))
            .build();
        self.set_content(&status);
    }

    fn show_error(&self, message: &str) {
        let retry = Self::pill_button(&gettext("Start _Again"), true);
        retry.connect_clicked(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_| obj.show_flows()
        ));
        let status = adw::StatusPage::builder()
            .icon_name("error-symbolic")
            .title(gettext("Could Not Log In"))
            .description(glib::markup_escape_text(message))
            .child(&retry)
            .build();
        self.set_content(&status);
    }

    /// The first page: pick how to log in. Skipped with a single flow.
    fn show_flows(&self) {
        let imp = self.imp();
        imp.step.replace(None);
        imp.restarted.set(false);
        let flows = self.bridge().flows();

        match flows.as_slice() {
            [] => {
                self.show_error(&gettext(
                    "This bridge offers no way to log in from Mandelbrot. Use the bot chat \
                     instead.",
                ));
            }
            [flow] => self.start(flow.id.clone()),
            flows => {
                let (scrolled, content) = Self::page();
                let group = adw::PreferencesGroup::builder()
                    .title(gettext("Choose a Login Method"))
                    .build();
                for flow in flows {
                    let row = adw::ActionRow::builder()
                        .title(glib::markup_escape_text(&flow.name.text))
                        .subtitle(glib::markup_escape_text(&flow.description.text))
                        .activatable(true)
                        .build();
                    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
                    let id = flow.id.clone();
                    row.connect_activated(clone!(
                        #[weak(rename_to = obj)]
                        self,
                        move |_| obj.start(id.clone())
                    ));
                    group.add(&row);
                }
                content.append(&group);
                self.set_content(&scrolled);
            }
        }
    }

    fn start(&self, flow_id: String) {
        self.imp().flow_id.replace(Some(flow_id.clone()));
        spawn!(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                obj.show_loading(&gettext("Contacting the bridge…"));
                let imp = obj.imp();
                let manager = imp.manager.get().unwrap();
                let Some(client) = manager.provisioning_client(obj.bridge()).await else {
                    obj.show_error(&obj.bridge().status_text());
                    return;
                };
                imp.client.replace(Some(client.clone()));
                let relogin = imp.relogin.borrow().clone();
                let handle =
                    spawn_tokio!(
                        async move { client.start_login(&flow_id, relogin.as_deref()).await }
                    );
                obj.handle_step(handle.await.expect("task was not aborted"));
            }
        ));
    }

    fn handle_step(&self, result: mandelbrot_bridges::Result<LoginStep>) {
        // Moving on slides forward again after a step back.
        let stack = self.imp().stack.get().unwrap();
        let going_back = stack.transition_type() == gtk::StackTransitionType::SlideRight;
        if going_back {
            glib::idle_add_local_once(glib::clone!(
                #[weak]
                stack,
                move || stack.set_transition_type(gtk::StackTransitionType::SlideLeft)
            ));
        }
        match result {
            Ok(step) => self.show_step(&step),
            Err(error) => {
                if error.errcode() == Some(errcode::LOGIN_LOST) && self.restart_lost_login() {
                    warn!("The bridge lost the login, starting it again: {error}");
                    return;
                }
                warn!("Bridge login step failed: {error}");
                self.show_error(&user_facing_error(&error));
            }
        }
    }

    /// Starts the login flow again after the bridge lost it (it restarted
    /// mid-login), once per login the user starts. Returns whether it did.
    fn restart_lost_login(&self) -> bool {
        let imp = self.imp();
        let Some(flow_id) = imp.flow_id.borrow().clone() else {
            return false;
        };
        if imp.restarted.replace(true) {
            return false;
        }
        self.start(flow_id);
        true
    }

    fn show_step(&self, step: &LoginStep) {
        self.imp().step.replace(Some(step.clone()));
        match step.kind {
            LoginStepType::UserInput => self.show_user_input(step),
            LoginStepType::DisplayAndWait => self.show_display_and_wait(step),
            LoginStepType::Cookies => self.show_cookies(step),
            LoginStepType::Complete => self.show_complete(),
            _ => self.show_error(&gettext(
                "The bridge asked for a login step Mandelbrot does not support yet. Use the \
                 bot chat instead.",
            )),
        }
    }

    fn instructions_label(step: &LoginStep) -> Option<gtk::Label> {
        (!step.instructions.is_empty()).then(|| {
            gtk::Label::builder()
                .label(&step.instructions.text)
                .wrap(true)
                .justify(gtk::Justification::Center)
                .css_classes(["body"])
                .build()
        })
    }

    /// Add the row of one form field to `group`, and return how to read it.
    ///
    /// The bridge names the field, so the row shows the name as it is, not
    /// read as markup.
    fn add_field(group: &adw::PreferencesGroup, field: &InputField) -> FieldGetter {
        let title = if field.name.is_empty() {
            field.id.clone()
        } else {
            field.name.text.clone()
        };
        let pattern = field
            .pattern
            .as_deref()
            .and_then(|p| regex::Regex::new(p).ok());

        let getter: Box<dyn Fn() -> String> = match field.kind {
            InputFieldType::Select if !field.options.is_empty() => {
                let labels: Vec<String> =
                    field.options.iter().map(|o| o.label.text.clone()).collect();
                let model =
                    gtk::StringList::new(&labels.iter().map(String::as_str).collect::<Vec<_>>());
                let row = adw::ComboRow::builder()
                    .title(&title)
                    .use_markup(false)
                    .model(&model)
                    .build();
                if let Some(default) = &field.default_value
                    && let Some(pos) = field.options.iter().position(|o| &o.value == default)
                {
                    row.set_selected(pos as u32);
                }
                group.add(&row);
                let values: Vec<String> = field.options.iter().map(|o| o.value.clone()).collect();
                Box::new(move || {
                    values
                        .get(row.selected() as usize)
                        .cloned()
                        .unwrap_or_default()
                })
            }
            InputFieldType::Password => {
                let row = adw::PasswordEntryRow::builder()
                    .title(&title)
                    .use_markup(false)
                    .build();
                group.add(&row);
                Box::new(move || row.text().to_string())
            }
            ref kind => {
                let row = adw::EntryRow::builder()
                    .title(&title)
                    .use_markup(false)
                    .build();
                if let Some(default) = &field.default_value {
                    row.set_text(default);
                }
                row.set_input_purpose(match kind {
                    InputFieldType::PhoneNumber => gtk::InputPurpose::Phone,
                    InputFieldType::Email => gtk::InputPurpose::Email,
                    InputFieldType::Url | InputFieldType::Domain => gtk::InputPurpose::Url,
                    InputFieldType::TwoFactorCode | InputFieldType::CaptchaCode => {
                        gtk::InputPurpose::Digits
                    }
                    _ => gtk::InputPurpose::FreeForm,
                });
                if matches!(kind, InputFieldType::Token) {
                    row.set_input_hints(gtk::InputHints::NO_SPELLCHECK);
                }
                group.add(&row);
                Box::new(move || row.text().trim().to_owned())
            }
        };
        if !field.description.is_empty() {
            // Show the help text under the group, once per field.
            let help = gtk::Label::builder()
                .label(&field.description.text)
                .wrap(true)
                .xalign(0.0)
                .css_classes(["dimmed", "caption"])
                .build();
            group.add(&help);
        }
        (field.id.clone(), getter, !field.optional, pattern)
    }

    fn show_user_input(&self, step: &LoginStep) {
        let Some(params) = step.user_input.clone() else {
            self.show_error(&gettext("The bridge sent an incomplete login step"));
            return;
        };
        let (scrolled, content) = Self::page();
        if let Some(label) = Self::instructions_label(step) {
            content.append(&label);
        }

        // Images the bridge sends with the form, such as a captcha.
        for attachment in params.attachments.iter().flatten() {
            let label = attachment
                .filename
                .clone()
                .unwrap_or_else(|| gettext("Image from the bridge"));
            if let Some(image) = attachment
                .image_bytes()
                .and_then(|bytes| Self::login_image(bytes, &label))
            {
                content.append(&image);
            }
        }

        let group = adw::PreferencesGroup::new();
        // (field ID, getter, required, pattern)
        let mut getters: Vec<FieldGetter> = Vec::new();

        for field in &params.fields {
            getters.push(Self::add_field(&group, field));
        }
        content.append(&group);

        let error_label = gtk::Label::builder()
            .wrap(true)
            .visible(false)
            .css_classes(["error"])
            .build();
        content.append(&error_label);

        let buttons = gtk::Box::builder()
            .spacing(12)
            .halign(gtk::Align::Center)
            .build();
        if params.can_cancel {
            let back = Self::pill_button(&gettext("_Back"), false);
            back.connect_clicked(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_| obj.cancel_step()
            ));
            buttons.append(&back);
        }
        let submit = Self::pill_button(&gettext("_Continue"), true);
        buttons.append(&submit);
        content.append(&buttons);

        submit.connect_clicked(clone!(
            #[weak(rename_to = obj)]
            self,
            #[strong]
            error_label,
            move |_| {
                let mut values = BTreeMap::new();
                for (id, get, required, pattern) in &getters {
                    let value = get();
                    if value.is_empty() {
                        if *required {
                            error_label.set_label(&gettext("Fill in all the required fields"));
                            error_label.set_visible(true);
                            return;
                        }
                        continue;
                    }
                    if pattern.as_ref().is_some_and(|p| !p.is_match(&value)) {
                        error_label.set_label(&gettext("A field is not in the expected format"));
                        error_label.set_visible(true);
                        return;
                    }
                    values.insert(id.clone(), value);
                }
                obj.submit(values);
            }
        ));
        self.set_content(&scrolled);
    }

    fn submit(&self, values: BTreeMap<String, String>) {
        let Some(step) = self.imp().step.borrow().clone() else {
            return;
        };
        let Some(client) = self.imp().client.borrow().clone() else {
            return;
        };
        self.show_loading(&gettext("Logging in…"));
        spawn!(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let handle = spawn_tokio!(async move { client.submit_step(&step, &values).await });
                obj.handle_step(handle.await.expect("task was not aborted"));
            }
        ));
    }

    fn cancel_step(&self) {
        let Some(step) = self.imp().step.borrow().clone() else {
            return;
        };
        let Some(client) = self.imp().client.borrow().clone() else {
            return;
        };
        self.imp()
            .stack
            .get()
            .unwrap()
            .set_transition_type(gtk::StackTransitionType::SlideRight);
        self.show_loading(&gettext("Going back…"));
        spawn!(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let handle = spawn_tokio!(async move { client.cancel_step(&step).await });
                obj.handle_step(handle.await.expect("task was not aborted"));
            }
        ));
    }

    /// A picture of an image the bridge sent inline, or `None` if it isn't
    /// an image GTK can load.
    fn login_image(bytes: Vec<u8>, label: &str) -> Option<gtk::Picture> {
        let texture = gtk::gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes))
            .inspect_err(|error| warn!("Could not load an image from the bridge: {error}"))
            .ok()?;
        let picture = gtk::Picture::for_paintable(&texture);
        picture.set_content_fit(gtk::ContentFit::ScaleDown);
        picture.set_halign(gtk::Align::Center);
        picture.set_alternative_text(Some(label));
        picture.add_css_class("card");
        Some(picture)
    }

    fn show_display_and_wait(&self, step: &LoginStep) {
        let Some(params) = step.display_and_wait.clone() else {
            self.show_error(&gettext("The bridge sent an incomplete login step"));
            return;
        };
        let (scrolled, content) = Self::page();
        if let Some(label) = Self::instructions_label(step) {
            content.append(&label);
        }

        // The bridge's own image of the code is preferred over drawing `data`.
        let image = params.image_bytes().and_then(|bytes| {
            let label = if params.kind == DisplayType::Qr {
                gettext("Login QR code")
            } else {
                gettext("Login code")
            };
            Self::login_image(bytes, &label)
        });
        if let Some(image) = image {
            image.set_size_request(240, 240);
            content.append(&image);
        } else {
            match (&params.kind, params.data.as_deref()) {
                (DisplayType::Qr, Some(data)) => {
                    let qr = QRCode::from_bytes(data.as_bytes());
                    qr.set_halign(gtk::Align::Center);
                    qr.set_size_request(240, 240);
                    qr.add_css_class("card");
                    qr.update_property(&[gtk::accessible::Property::Label(&gettext(
                        "Login QR code",
                    ))]);
                    content.append(&qr);
                }
                (DisplayType::Emoji, Some(data)) => {
                    content.append(
                        &gtk::Label::builder()
                            .label(data)
                            .css_classes(["title-1"])
                            .build(),
                    );
                }
                (DisplayType::Code, Some(data)) => {
                    content.append(
                        &gtk::Label::builder()
                            .label(data)
                            .selectable(true)
                            .css_classes(["title-1", "monospace"])
                            .build(),
                    );
                }
                _ => {}
            }
        }

        let waiting = gtk::Box::builder()
            .spacing(12)
            .halign(gtk::Align::Center)
            .build();
        waiting.append(&adw::Spinner::new());
        waiting.append(
            &gtk::Label::builder()
                .label(gettext("Waiting…"))
                .css_classes(["dimmed"])
                .build(),
        );
        content.append(&waiting);

        if params.can_cancel {
            let back = Self::pill_button(&gettext("_Back"), false);
            back.connect_clicked(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_| obj.cancel_step()
            ));
            content.append(&back);
        }
        self.set_content(&scrolled);

        // Long-poll until the bridge moves on.
        let generation = self.imp().generation.get();
        let Some(client) = self.imp().client.borrow().clone() else {
            return;
        };
        let step = step.clone();
        spawn!(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let handle = spawn_tokio!(async move { client.wait_step(&step).await });
                let result = handle.await.expect("task was not aborted");
                if obj.imp().generation.get() == generation {
                    obj.handle_step(result);
                }
            }
        ));
    }

    fn show_cookies(&self, step: &LoginStep) {
        let Some(params) = step.cookies.clone() else {
            self.show_error(&gettext("The bridge sent an incomplete login step"));
            return;
        };
        if params.hidden {
            // Nothing for the user to do.
            super::cookie_login::CookieLogin::run(self, params);
            return;
        }
        let (scrolled, content) = Self::page();
        if let Some(label) = Self::instructions_label(step) {
            content.append(&label);
        }
        content.append(
            &gtk::Label::builder()
                .label(gettext(
                    "Sign in on the network’s website. Mandelbrot only passes the sign-in to \
                     the bridge, and forgets the website’s data afterwards.",
                ))
                .wrap(true)
                .justify(gtk::Justification::Center)
                .css_classes(["dimmed"])
                .build(),
        );
        let open = Self::pill_button(&gettext("_Open Sign-In Page"), true);
        open.connect_clicked(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_| {
                super::cookie_login::CookieLogin::run(&obj, params.clone());
            }
        ));
        content.append(&open);
        self.set_content(&scrolled);
    }

    /// Submit the values a cookie login extracted.
    pub(super) fn submit_cookies(&self, values: BTreeMap<String, String>) {
        self.submit(values);
    }

    /// Show an error from the cookie login.
    pub(super) fn fail(&self, message: &str) {
        self.show_error(message);
    }

    fn show_complete(&self) {
        let imp = self.imp();
        imp.finished.set(true);
        let done = Self::pill_button(&gettext("_Done"), true);
        done.connect_clicked(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_| {
                obj.close();
            }
        ));
        let status = adw::StatusPage::builder()
            .icon_name("checkmark-symbolic")
            .title(gettext("Logged In"))
            .description(gettext(
                "Your chats will appear in Mandelbrot as the bridge syncs them",
            ))
            .child(&done)
            .build();
        self.set_content(&status);

        let manager = imp.manager.get().unwrap().clone();
        let bridge = self.bridge().clone();
        spawn!(async move {
            manager.reload_bridge(&bridge).await;
        });
    }
}
