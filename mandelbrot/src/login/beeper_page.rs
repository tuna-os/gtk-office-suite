//! Sign in with a Beeper account (#2592).
//!
//! Beeper accounts have no Matrix password. The only way to sign one in from
//! a third-party client is Beeper's email-code flow (the one its own `bbctl`
//! uses), which is a private API: the page says so. The code → JWT →
//! `org.matrix.login.jwt` exchange lives in `mandelbrot_bridges::beeper`.

use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{glib, glib::clone};
use mandelbrot_bridges::{
    Error as BridgeError,
    beeper::{self, BeeperClient, LoginRequest},
    provisioning::http_client,
};
use matrix_sdk::{Client, config::RequestConfig};
use tracing::warn;

use super::Login;
use crate::{gettext_f, spawn, spawn_tokio, toast};

mod imp {
    use std::cell::{OnceCell, RefCell};

    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::LoginBeeperPage)]
    pub struct LoginBeeperPage {
        /// The parent `Login` object.
        #[property(get, set, nullable)]
        login: glib::WeakRef<Login>,
        pub(super) stack: OnceCell<gtk::Stack>,
        pub(super) email_row: OnceCell<adw::EntryRow>,
        pub(super) code_row: OnceCell<adw::EntryRow>,
        pub(super) email_button: OnceCell<gtk::Button>,
        pub(super) code_button: OnceCell<gtk::Button>,
        pub(super) code_description: OnceCell<gtk::Label>,
        pub(super) request: RefCell<Option<LoginRequest>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LoginBeeperPage {
        const NAME: &'static str = "LoginBeeperPage";
        type Type = super::LoginBeeperPage;
        type ParentType = adw::NavigationPage;
    }

    #[glib::derived_properties]
    impl ObjectImpl for LoginBeeperPage {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_tag(Some(super::LoginBeeperPage::TAG));
            obj.set_title(&gettext("Sign in with Beeper"));

            let stack = gtk::Stack::builder()
                .transition_type(gtk::StackTransitionType::SlideLeftRight)
                .vhomogeneous(false)
                .build();

            // Email page.
            let email_row = adw::EntryRow::builder()
                .title(gettext("Email Address"))
                .input_purpose(gtk::InputPurpose::Email)
                .activates_default(true)
                .build();
            let email_button = pill(&gettext("_Send Code"));
            let email_page = page(
                &gettext("Sign in with Beeper"),
                &gettext(
                    "Enter the email address of your Beeper account. Beeper will email you a \
                     sign-in code.",
                ),
                &email_row,
                &email_button,
                true,
            );
            stack.add_named(&email_page.0, Some("email"));

            // Code page.
            let code_row = adw::EntryRow::builder()
                .title(gettext("Code"))
                .input_purpose(gtk::InputPurpose::Digits)
                .activates_default(true)
                .build();
            let code_button = pill(&gettext("_Log In"));
            let code_page = page(
                &gettext("Check Your Email"),
                "",
                &code_row,
                &code_button,
                false,
            );
            stack.add_named(&code_page.0, Some("code"));

            let toolbar = adw::ToolbarView::new();
            toolbar.add_top_bar(&adw::HeaderBar::new());
            toolbar.set_content(Some(&stack));
            obj.set_child(Some(&toolbar));

            email_button.connect_clicked(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    spawn!(async move { imp.send_email().await });
                }
            ));
            email_row.connect_entry_activated(clone!(
                #[weak]
                email_button,
                move |_| email_button.emit_clicked()
            ));
            code_button.connect_clicked(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    spawn!(async move { imp.send_code().await });
                }
            ));
            code_row.connect_entry_activated(clone!(
                #[weak]
                code_button,
                move |_| code_button.emit_clicked()
            ));

            self.stack.set(stack).unwrap();
            self.email_row.set(email_row).unwrap();
            self.code_row.set(code_row).unwrap();
            self.email_button.set(email_button).unwrap();
            self.code_button.set(code_button).unwrap();
            self.code_description.set(code_page.1).unwrap();
        }
    }

    impl WidgetImpl for LoginBeeperPage {}

    impl NavigationPageImpl for LoginBeeperPage {
        fn shown(&self) {
            self.email_row.get().unwrap().grab_focus();
        }
    }

    impl LoginBeeperPage {
        fn api() -> Option<BeeperClient> {
            BeeperClient::new(http_client(), beeper::DEFAULT_DOMAIN)
                .inspect_err(|error| warn!("Could not set up the Beeper client: {error}"))
                .ok()
        }

        fn set_busy(&self, busy: bool) {
            for button in [self.email_button.get(), self.code_button.get()]
                .into_iter()
                .flatten()
            {
                button.set_sensitive(!busy);
            }
            if let Some(login) = self.login.upgrade() {
                if busy {
                    login.freeze();
                } else {
                    login.unfreeze();
                }
            }
        }

        async fn send_email(&self) {
            let email = self.email_row.get().unwrap().text().trim().to_owned();
            if !email.contains('@') {
                toast!(self.obj(), gettext("Enter a valid email address"));
                return;
            }
            let Some(api) = Self::api() else {
                return;
            };
            self.set_busy(true);
            let email_clone = email.clone();
            let handle = spawn_tokio!(async move {
                let request = api.start_login().await?;
                api.send_login_email(&request, &email_clone).await?;
                Ok::<_, BridgeError>(request)
            });
            let result = handle.await.expect("task was not aborted");
            self.set_busy(false);

            match result {
                Ok(request) => {
                    self.request.replace(Some(request));
                    self.code_description.get().unwrap().set_label(&gettext_f(
                        // Translators: Do NOT translate the content between '{' and '}', this
                        // is a variable name.
                        "Enter the code Beeper sent to {email}",
                        &[("email", &email)],
                    ));
                    self.stack.get().unwrap().set_visible_child_name("code");
                    self.code_row.get().unwrap().grab_focus();
                }
                Err(error) => {
                    warn!("Could not start the Beeper login: {error}");
                    toast!(self.obj(), beeper_error_message(&error));
                }
            }
        }

        async fn send_code(&self) {
            let Some(request) = self.request.borrow().clone() else {
                self.stack.get().unwrap().set_visible_child_name("email");
                return;
            };
            let code = self.code_row.get().unwrap().text().trim().to_owned();
            if code.is_empty() {
                return;
            }
            let Some(api) = Self::api() else {
                return;
            };
            let Some(login) = self.login.upgrade() else {
                return;
            };
            self.set_busy(true);

            let handle = spawn_tokio!(async move {
                let token = api.send_login_code(&request, &code).await?;
                Ok::<_, BridgeError>(token.jwt)
            });
            let jwt = match handle.await.expect("task was not aborted") {
                Ok(jwt) => jwt,
                Err(error) => {
                    self.set_busy(false);
                    warn!("Beeper rejected the login code: {error}");
                    if beeper::login_request_expired(&error) {
                        // The request is spent: start over from the email.
                        self.request.replace(None);
                        self.code_row.get().unwrap().set_text("");
                        self.stack.get().unwrap().set_visible_child_name("email");
                        toast!(
                            self.obj(),
                            gettext("The sign-in request expired. Request a new code.")
                        );
                        return;
                    }
                    toast!(self.obj(), beeper_error_message(&error));
                    return;
                }
            };

            // Log in to Beeper's homeserver with the JWT.
            let handle = spawn_tokio!(async move {
                let homeserver =
                    beeper::homeserver_url(beeper::DEFAULT_DOMAIN).map_err(|e| e.to_string())?;
                let client = Client::builder()
                    .request_config(RequestConfig::new().retry_limit(2))
                    .respect_login_well_known(false)
                    .homeserver_url(homeserver)
                    .build()
                    .await
                    .map_err(|e| e.to_string())?;
                let mut data = serde_json::Map::new();
                data.insert("token".to_owned(), jwt.into());
                client
                    .matrix_auth()
                    .login_custom(beeper::JWT_LOGIN_TYPE, data)
                    .map_err(|e| e.to_string())?
                    .initial_device_display_name("Mandelbrot")
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                Ok::<_, String>(client)
            });

            match handle.await.expect("task was not aborted") {
                Ok(client) => {
                    login.set_client(Some(client));
                    self.set_busy(false);
                    login.create_session().await;
                }
                Err(error) => {
                    self.set_busy(false);
                    warn!("Could not log in to Beeper's homeserver: {error}");
                    toast!(self.obj(), gettext("Could not log in to Beeper"));
                }
            }
        }
    }

    fn pill(label: &str) -> gtk::Button {
        gtk::Button::builder()
            .label(label)
            .use_underline(true)
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .build()
    }

    /// A page: title, description, one entry, a button, and the unofficial
    /// notice. Returns the page and its description label.
    fn page(
        title: &str,
        description: &str,
        row: &adw::EntryRow,
        button: &gtk::Button,
        notice: bool,
    ) -> (gtk::ScrolledWindow, gtk::Label) {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .spacing(24)
            .margin_top(18)
            .margin_bottom(18)
            .margin_start(12)
            .margin_end(12)
            .build();
        let heading = gtk::Label::builder()
            .label(title)
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["title-1"])
            .accessible_role(gtk::AccessibleRole::Heading)
            .build();
        let description_label = gtk::Label::builder()
            .label(description)
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        list.append(row);
        content.append(&heading);
        content.append(&description_label);
        content.append(&list);
        content.append(button);
        if notice {
            content.append(
                &gtk::Label::builder()
                    .label(gettext(
                        "Mandelbrot is not made by Beeper. It signs in through the same private \
                         Beeper service as Beeper’s own command-line tool, which Beeper may \
                         change at any time. Beeper’s own apps and Beeper Plus offer more.",
                    ))
                    .wrap(true)
                    .justify(gtk::Justification::Center)
                    .css_classes(["dimmed", "caption"])
                    .build(),
            );
        }
        let clamp = adw::Clamp::builder()
            .maximum_size(360)
            .child(&content)
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();
        (scrolled, description_label)
    }

    fn beeper_error_message(error: &BridgeError) -> String {
        match error {
            BridgeError::Api(api) if api.status == 403 => match api.retries {
                Some(retries) => crate::ngettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', this is a
                    // variable name.
                    "Wrong code. 1 attempt left.",
                    "Wrong code. {n} attempts left.",
                    retries,
                    &[("n", &retries.to_string())],
                ),
                None => gettext("Wrong code"),
            },
            BridgeError::Api(api) if api.status == 404 => {
                gettext("There is no Beeper account with this email address")
            }
            BridgeError::Http(_) => gettext("Could not reach Beeper"),
            _ => gettext("Beeper could not start the sign-in"),
        }
    }
}

glib::wrapper! {
    /// The page to sign in with a Beeper account.
    pub struct LoginBeeperPage(ObjectSubclass<imp::LoginBeeperPage>)
        @extends gtk::Widget, adw::NavigationPage,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl LoginBeeperPage {
    /// The tag of this page.
    pub(super) const TAG: &'static str = "beeper";

    pub(super) fn new(login: &Login) -> Self {
        glib::Object::builder().property("login", login).build()
    }
}
