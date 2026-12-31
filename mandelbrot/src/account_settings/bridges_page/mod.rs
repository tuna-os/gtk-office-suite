//! Account settings → Bridges (#2585): the account's bridges, their logins,
//! and the ways to manage them.

mod cookie_login;
mod login_dialog;
mod register_dialog;
mod self_hosted;

use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{CompositeTemplate, glib, glib::clone};
use ruma::UserId;
use tracing::{error, warn};

use self::login_dialog::BridgeLoginDialog;
use crate::{
    Application, Window,
    application::main_window,
    components::{Avatar, SETTINGS_KEY_SHOW_NETWORK_BADGES},
    gettext_f,
    session::{Bridge, BridgeHealth, BridgeLogin, BridgeManager, Session, User},
    session_view::CreateDirectChatDialog,
    spawn, spawn_tokio, toast,
};

/// Beeper's page about its Beeper Plus subscription.
const BEEPER_PLUS_URL: &str =
    "https://help.beeper.com/beeper-plus/beeper-plus-and-beeper-plus-plus-faqs";
/// Beeper's website.
const BEEPER_URL: &str = "https://www.beeper.com/";

mod imp {
    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Debug, Default, CompositeTemplate, glib::Properties)]
    #[template(resource = "/org/tunaos/mandelbrot/ui/account_settings/bridges_page/mod.ui")]
    #[properties(wrapper_type = super::BridgesPage)]
    pub struct BridgesPage {
        #[template_child]
        bridges_list: TemplateChild<gtk::ListBox>,
        #[template_child]
        network_badges_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        empty_page: TemplateChild<adw::StatusPage>,
        #[template_child]
        refresh_button: TemplateChild<gtk::Button>,
        #[template_child]
        add_button: TemplateChild<gtk::Button>,
        #[template_child]
        beeper_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        locked_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        support_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        self_hosted_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        self_hosted_list: TemplateChild<gtk::ListBox>,
        /// The current session.
        #[property(get, set = Self::set_session, nullable)]
        session: glib::WeakRef<Session>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for BridgesPage {
        const NAME: &'static str = "BridgesPage";
        type Type = super::BridgesPage;
        type ParentType = adw::PreferencesPage;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for BridgesPage {
        fn constructed(&self) {
            self.parent_constructed();

            Application::default()
                .settings()
                .bind(
                    SETTINGS_KEY_SHOW_NETWORK_BADGES,
                    &*self.network_badges_row,
                    "active",
                )
                .build();
        }
    }

    impl WidgetImpl for BridgesPage {
        fn map(&self) {
            self.parent_map();
            // Refresh whenever the page is shown: bridge state changes
            // outside the app.
            self.refresh();
        }
    }

    impl PreferencesPageImpl for BridgesPage {}

    #[gtk::template_callbacks]
    impl BridgesPage {
        fn set_session(&self, session: Option<&Session>) {
            if self.session.upgrade().as_ref() == session {
                return;
            }
            self.session.set(session);
            self.beeper_group
                .set_visible(session.is_some_and(|session| {
                    session
                        .client()
                        .homeserver()
                        .host_str()
                        .is_some_and(mandelbrot_bridges::beeper::is_beeper_server_host)
                }));

            let Some(manager) = session.map(Session::bridges) else {
                self.self_hosted_group.set_visible(false);
                self.bridges_list
                    .bind_model(None::<&gtk::gio::ListModel>, |_| unreachable!());
                return;
            };

            self.bridges_list.bind_model(
                Some(&manager),
                clone!(
                    #[weak(rename_to = imp)]
                    self,
                    #[weak]
                    manager,
                    #[upgrade_or_else]
                    || adw::Bin::new().upcast(),
                    move |item| {
                        let bridge = item.downcast_ref::<Bridge>().expect("items are bridges");
                        imp.bridge_row(&manager, bridge).upcast()
                    }
                ),
            );
            manager.connect_items_changed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |model, _, _, _| imp.update_empty(model.n_items())
            ));
            manager.connect_is_loading_notify(clone!(
                #[weak(rename_to = imp)]
                self,
                move |manager| imp.refresh_button.set_sensitive(!manager.is_loading())
            ));
            manager.connect_beeper_support_room_notify(clone!(
                #[weak(rename_to = imp)]
                self,
                move |manager| imp.update_beeper_account(manager)
            ));
            manager.connect_changes_locked_notify(clone!(
                #[weak(rename_to = imp)]
                self,
                move |manager| imp.update_beeper_account(manager)
            ));
            self.update_beeper_account(&manager);
            self.update_empty(manager.n_items());
            self.reload_self_hosted();
            self.obj().notify_session();
        }

        /// Show Beeper's support room and the lock on the account's bridges.
        fn update_beeper_account(&self, manager: &BridgeManager) {
            self.support_row
                .set_visible(manager.beeper_support_room().is_some());
            self.locked_row.set_visible(manager.changes_locked());
            self.add_button.set_sensitive(!manager.changes_locked());
        }

        /// Open the chat with Beeper's support.
        #[template_callback]
        fn open_support(&self) {
            let obj = self.obj();
            let Some(session) = obj.session() else {
                return;
            };
            let room = session
                .bridges()
                .beeper_support_room()
                .and_then(|id| ruma::RoomId::parse(id).ok())
                .and_then(|id| session.room_list().get(&id));
            match room {
                Some(room) => obj.show_room(room),
                None => toast!(obj, gettext("Could not find the chat with Beeper support")),
            }
        }

        fn update_empty(&self, n_items: u32) {
            self.empty_page.set_visible(n_items == 0);
            self.bridges_list.set_visible(n_items > 0);
        }

        /// Open Beeper's page about Beeper Plus.
        #[template_callback]
        fn open_beeper_plus(&self) {
            self.open_uri(BEEPER_PLUS_URL);
        }

        /// Open Beeper's website, where its apps are.
        #[template_callback]
        fn open_beeper(&self) {
            self.open_uri(BEEPER_URL);
        }

        fn open_uri(&self, uri: &str) {
            let root = self.obj().root().and_downcast::<gtk::Window>();
            gtk::UriLauncher::new(uri).launch(
                root.as_ref(),
                gtk::gio::Cancellable::NONE,
                |result| {
                    if let Err(error) = result {
                        tracing::warn!("Could not open the link: {error}");
                    }
                },
            );
        }

        /// List the self-hosted bridges of a Beeper account.
        fn reload_self_hosted(&self) {
            self_hosted::reload(&self.obj(), &self.self_hosted_group, &self.self_hosted_list);
        }

        /// Reload the bridges.
        #[template_callback]
        fn refresh(&self) {
            let Some(session) = self.session.upgrade() else {
                return;
            };
            self.reload_self_hosted();
            spawn!(async move {
                session.bridges().refresh().await;
            });
        }

        /// Add a bridge: register a self-hosted one with a Beeper account,
        /// or point Mandelbrot at one's provisioning address.
        #[template_callback]
        fn add_bridge(&self) {
            let obj = self.obj();
            let Some(session) = obj.session() else {
                return;
            };
            let is_beeper = session
                .client()
                .homeserver()
                .host_str()
                .is_some_and(mandelbrot_bridges::beeper::is_beeper_server_host);
            if is_beeper {
                register_dialog::RegisterBridgeDialog::new(&session).present(Some(&*obj));
            } else {
                obj.configure_bridge(None);
            }
        }

        /// The row of one bridge.
        fn bridge_row(&self, manager: &BridgeManager, bridge: &Bridge) -> adw::ExpanderRow {
            let obj = self.obj();
            // The name can come from the state of any room, so it is shown
            // as it is, not read as markup.
            let row = adw::ExpanderRow::builder().use_markup(false).build();
            bridge
                .bind_property("network-name", &row, "title")
                .sync_create()
                .build();
            bridge
                .bind_property("status-text", &row, "subtitle")
                .sync_create()
                .build();

            let avatar = Avatar::new();
            avatar.set_size(32);
            avatar.set_data(Some(bridge.network_avatar()));
            avatar.set_valign(gtk::Align::Center);
            row.add_prefix(&avatar);

            let status_icon = gtk::Image::new();
            let spinner = adw::Spinner::new();
            let update_status = clone!(
                #[weak]
                status_icon,
                #[weak]
                spinner,
                move |bridge: &Bridge| {
                    let health = bridge.health();
                    status_icon.set_icon_name(Some(health.icon_name()));
                    for class in ["success", "error", "dimmed"] {
                        status_icon.remove_css_class(class);
                    }
                    status_icon.add_css_class(health.css_class());
                    status_icon
                        .set_visible(!bridge.is_loading() && health != BridgeHealth::Unknown);
                    spinner.set_visible(bridge.is_loading());
                }
            );
            update_status(bridge);
            bridge.connect_health_notify(update_status.clone());
            bridge.connect_is_loading_notify(update_status);
            row.add_suffix(&spinner);
            row.add_suffix(&status_icon);

            obj.add_login_rows(&row, manager, bridge);
            obj.add_action_rows(&row, manager, bridge);

            row
        }
    }
}

glib::wrapper! {
    /// Account settings page listing the bridges.
    pub struct BridgesPage(ObjectSubclass<imp::BridgesPage>)
        @extends gtk::Widget, adw::PreferencesPage,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl BridgesPage {
    /// Add the rows of the logins of `bridge` to its expander row.
    fn add_login_rows(&self, row: &adw::ExpanderRow, manager: &BridgeManager, bridge: &Bridge) {
        // Logins.
        // Plain rows, so the logins read as part of the expander.
        let logins_box = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["bridge-logins"])
            .build();
        logins_box.bind_model(
            Some(&bridge.logins()),
            clone!(
                #[weak(rename_to = obj)]
                self,
                #[weak]
                manager,
                #[weak]
                bridge,
                #[upgrade_or_else]
                || adw::Bin::new().upcast(),
                move |item| {
                    let login = item.downcast_ref::<BridgeLogin>().unwrap();
                    obj.login_row(&manager, &bridge, login).upcast()
                }
            ),
        );
        let logins_row = gtk::ListBoxRow::builder()
            .activatable(false)
            .child(&logins_box)
            .build();
        row.add_row(&logins_row);
    }

    /// Add the action rows of `bridge` to its expander row.
    fn add_action_rows(&self, row: &adw::ExpanderRow, manager: &BridgeManager, bridge: &Bridge) {
        // Nothing can be done with a bridge whose bot is not known.
        if bridge.is_placeholder() {
            return;
        }

        // Add an account.
        let add_row = adw::ButtonRow::builder()
            .title(gettext("Add Account"))
            .start_icon_name("add-symbolic")
            .build();
        bridge
            .bind_property("is-managed", &add_row, "visible")
            .sync_create()
            .build();
        // A locked Beeper account can't change its bridges.
        manager
            .bind_property("changes-locked", &add_row, "sensitive")
            .invert_boolean()
            .sync_create()
            .build();
        add_row.connect_activated(clone!(
            #[weak(rename_to = obj)]
            self,
            #[weak]
            manager,
            #[weak]
            bridge,
            move |_| obj.open_login(&manager, &bridge, None)
        ));
        row.add_row(&add_row);

        // Start a chat on the network (#2589).
        let start_row = adw::ButtonRow::builder()
            .title(gettext("Start Chat"))
            .start_icon_name("chat-message-new-symbolic")
            .build();
        bridge
            .bind_property("is-managed", &start_row, "visible")
            .sync_create()
            .build();
        start_row.connect_activated(clone!(
            #[weak(rename_to = obj)]
            self,
            #[weak]
            bridge,
            move |_| obj.start_chat(&bridge)
        ));
        row.add_row(&start_row);

        // The bot chat always works.
        let bot_row = adw::ButtonRow::builder()
            .title(gettext("Open Bot Chat"))
            .start_icon_name("utilities-terminal-symbolic")
            .build();
        bot_row.connect_activated(clone!(
            #[weak(rename_to = obj)]
            self,
            #[weak]
            bridge,
            move |_| obj.open_bot_chat(&bridge)
        ));
        row.add_row(&bot_row);

        // Health check (#2597): reload the bridge and say what it reports.
        let check_row = adw::ButtonRow::builder()
            .title(gettext("Check Connection"))
            .start_icon_name("emblem-synchronizing-symbolic")
            .build();
        check_row.connect_activated(clone!(
            #[weak(rename_to = obj)]
            self,
            #[weak]
            manager,
            #[weak]
            bridge,
            move |_| obj.check_bridge(&manager, &bridge)
        ));
        row.add_row(&check_row);

        // Double puppeting (#2597), through the bridge bot.
        let puppet_row = adw::ButtonRow::builder()
            .title(gettext("Double Puppeting…"))
            .start_icon_name("avatar-default-symbolic")
            .build();
        // It asks for an access token of the account and sends it to the bot,
        // so only a bridge of the account offers it: a bridge that is only
        // known from the state of a room can be anybody's account.
        bridge
            .bind_property("is-managed", &puppet_row, "visible")
            .sync_create()
            .build();
        puppet_row.connect_activated(clone!(
            #[weak(rename_to = obj)]
            self,
            #[weak]
            bridge,
            move |_| obj.configure_double_puppeting(&bridge)
        ));
        row.add_row(&puppet_row);

        self.add_info_rows(row, bridge);
    }

    /// Add the version and management address rows of `bridge`.
    fn add_info_rows(&self, row: &adw::ExpanderRow, bridge: &Bridge) {
        // The version, when the bridge's host reports it.
        let version_row = adw::ActionRow::builder()
            .title(gettext("Version"))
            .use_markup(false)
            .css_classes(["property"])
            .subtitle_selectable(true)
            .build();
        bridge
            .bind_property("version", &version_row, "subtitle")
            .transform_to(|_, version: String| {
                Some(mandelbrot_bridges::beeper::short_version(&version).to_owned())
            })
            .sync_create()
            .build();
        bridge
            .bind_property("version", &version_row, "tooltip-text")
            .sync_create()
            .build();
        bridge
            .bind_property("version", &version_row, "visible")
            .transform_to(|_, version: String| Some(!version.is_empty()))
            .sync_create()
            .build();
        row.add_row(&version_row);

        // Provisioning address.
        let address_row = adw::ActionRow::builder()
            .title(gettext("Management Address"))
            .use_markup(false)
            .activatable(true)
            .build();
        bridge
            .bind_property("provisioning-url", &address_row, "subtitle")
            .transform_to(|_, url: Option<String>| {
                Some(url.unwrap_or_else(|| gettext("Not set — the bot chat is used")))
            })
            .sync_create()
            .build();
        address_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        // Beeper hosts its bridges; there is no address to set.
        bridge
            .bind_property("is-beeper", &address_row, "visible")
            .invert_boolean()
            .sync_create()
            .build();
        address_row.connect_activated(clone!(
            #[weak(rename_to = obj)]
            self,
            #[weak]
            bridge,
            move |_| obj.configure_bridge(Some(&bridge))
        ));
        row.add_row(&address_row);
    }

    /// The row of one login.
    fn login_row(
        &self,
        manager: &BridgeManager,
        bridge: &Bridge,
        login: &BridgeLogin,
    ) -> adw::ActionRow {
        // The account's name and the bridge's message are shown as they
        // are, not read as markup.
        let row = adw::ActionRow::builder().use_markup(false).build();
        login
            .bind_property("name", &row, "title")
            .sync_create()
            .build();
        login
            .bind_property("status-text", &row, "subtitle")
            .sync_create()
            .build();

        let icon = gtk::Image::new();
        let update_icon = clone!(
            #[weak]
            icon,
            move |login: &BridgeLogin| {
                let health = login.health();
                icon.set_icon_name(Some(health.icon_name()));
                for class in ["success", "error", "dimmed"] {
                    icon.remove_css_class(class);
                }
                icon.add_css_class(health.css_class());
            }
        );
        update_icon(login);
        login.connect_health_notify(update_icon);
        row.add_prefix(&icon);

        let relogin = gtk::Button::builder()
            .label(gettext("Log In Again"))
            .valign(gtk::Align::Center)
            .css_classes(["suggested-action"])
            .build();
        login
            .bind_property("needs-relogin", &relogin, "visible")
            .sync_create()
            .build();
        relogin.connect_clicked(clone!(
            #[weak(rename_to = obj)]
            self,
            #[weak]
            manager,
            #[weak]
            bridge,
            #[weak]
            login,
            move |_| obj.open_login(&manager, &bridge, Some(login.login_id()))
        ));
        manager
            .bind_property("changes-locked", &relogin, "sensitive")
            .invert_boolean()
            .sync_create()
            .build();
        row.add_suffix(&relogin);

        let logout = gtk::Button::builder()
            .icon_name("remove-symbolic")
            .tooltip_text(gettext("Log Out"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        logout.connect_clicked(clone!(
            #[weak(rename_to = obj)]
            self,
            #[weak]
            manager,
            #[weak]
            bridge,
            #[weak]
            login,
            move |_| obj.confirm_logout(&manager, &bridge, &login)
        ));
        manager
            .bind_property("changes-locked", &logout, "sensitive")
            .invert_boolean()
            .sync_create()
            .build();
        row.add_suffix(&logout);
        row
    }

    fn open_login(&self, manager: &BridgeManager, bridge: &Bridge, relogin: Option<String>) {
        let dialog = BridgeLoginDialog::new(manager, bridge, relogin);
        dialog.present(Some(self));
    }

    fn confirm_logout(&self, manager: &BridgeManager, bridge: &Bridge, login: &BridgeLogin) {
        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Log Out?"))
            .body(gettext_f(
                // Translators: Do NOT translate the content between '{' and '}', these are
                // variable names.
                "{account} will be logged out of {network}. Its chats stop receiving messages.",
                &[
                    ("account", &login.name()),
                    ("network", &bridge.network_name()),
                ],
            ))
            .default_response("cancel")
            .close_response("cancel")
            .build();
        dialog.add_responses(&[
            ("cancel", &gettext("Cancel")),
            ("logout", &gettext("Log Out")),
        ]);
        dialog.set_response_appearance("logout", adw::ResponseAppearance::Destructive);
        dialog.connect_response(
            None,
            clone!(
                #[weak(rename_to = obj)]
                self,
                #[weak]
                manager,
                #[weak]
                bridge,
                #[weak]
                login,
                move |_, response| {
                    if response != "logout" {
                        return;
                    }
                    spawn!(async move {
                        let Some(client) = manager.provisioning_client(&bridge).await else {
                            return;
                        };
                        let login_id = login.login_id();
                        let handle = spawn_tokio!(async move { client.logout(&login_id).await });
                        if let Err(error) = handle.await.expect("task was not aborted") {
                            warn!("Could not log out of bridge: {error}");
                            toast!(obj, crate::session::bridges::user_facing_error(&error));
                        }
                        manager.reload_bridge(&bridge).await;
                    });
                }
            ),
        );
        dialog.present(Some(self));
    }

    /// Start a chat on the network of `bridge`: with one account, go
    /// straight to its contacts; with several, let the user pick one.
    fn start_chat(&self, bridge: &Bridge) {
        let Some(session) = self.session() else {
            return;
        };
        let logins = bridge.logins();
        if logins.n_items() == 0 {
            toast!(self, gettext("Add an account on this network first"));
            return;
        }
        let dialog = CreateDirectChatDialog::new(&session);
        if logins.n_items() == 1
            && let Some(login) = logins.item(0).and_downcast::<BridgeLogin>()
        {
            dialog.show_network(bridge, &login);
        }
        dialog.connect_room_opened(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_| obj.close_settings()
        ));
        dialog.present(Some(self));
    }

    /// Reload `bridge` and report what it says: through the provisioning API
    /// when it has one, otherwise by asking the bot to `list-logins`.
    fn check_bridge(&self, manager: &BridgeManager, bridge: &Bridge) {
        if !bridge.is_managed() {
            spawn!(clone!(
                #[weak(rename_to = obj)]
                self,
                #[weak]
                bridge,
                async move {
                    if obj.send_bot_command(&bridge, "list-logins", &[]).await {
                        toast!(
                            obj,
                            gettext("Asked the bridge bot. Its answer is in the bot chat.")
                        );
                    }
                }
            ));
            return;
        }
        spawn!(clone!(
            #[weak(rename_to = obj)]
            self,
            #[weak]
            manager,
            #[weak]
            bridge,
            async move {
                manager.reload_bridge(&bridge).await;
                let accounts = bridge.logins().n_items();
                let message = match bridge.health() {
                    BridgeHealth::Error => {
                        gettext("The bridge reports a problem. See the account rows.")
                    }
                    _ if accounts == 0 => gettext("The bridge answers, but you are not logged in"),
                    _ => gettext("The bridge answers and its accounts are listed"),
                };
                toast!(obj, message);
            }
        ));
    }

    /// Send `command args` to the bridge bot in the management room. Returns
    /// whether it was sent. The arguments are never logged: they can be
    /// secrets.
    async fn send_bot_command(&self, bridge: &Bridge, command: &str, args: &[&str]) -> bool {
        let Some(session) = self.session() else {
            return false;
        };
        if !mandelbrot_bridges::commands::may_send(command, bridge.is_managed()) {
            toast!(
                self,
                gettext("Set the bridge’s management address before you send it a token")
            );
            return false;
        }
        let room = match bridge
            .management_room()
            .and_then(|id| session.room_list().get(&id))
        {
            Some(room) => Some(room),
            None => User::new(&session, bridge.bot_id().clone())
                .get_or_create_direct_chat()
                .await
                .ok(),
        };
        let Some(room) = room else {
            toast!(self, gettext("Could not open the chat with the bridge bot"));
            return false;
        };
        // The management room needs no prefix.
        let body = mandelbrot_bridges::commands::body(command, args, "", true);
        let content = ruma::events::room::message::RoomMessageEventContent::text_plain(body);
        let matrix_room = room.matrix_room().clone();
        let handle = spawn_tokio!(async move { matrix_room.send(content).await });
        if handle.await.expect("task was not aborted").is_err() {
            error!("Could not send the `{command}` command to the bridge bot");
            toast!(self, gettext("Could not send the command to the bridge"));
            return false;
        }
        true
    }

    /// Explain double puppeting and turn it on, check or turn it off with
    /// the bridge's `login-matrix`, `ping-matrix` and `logout-matrix`.
    fn configure_double_puppeting(&self, bridge: &Bridge) {
        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Double Puppeting"))
            .body(gettext_f(
                // Translators: Do NOT translate the content between '{' and '}', this is a
                // variable name.
                "With double puppeting, {network} chats show your messages as sent by you, \
                 not by a bridge account, and read state and typing are shared. Paste an \
                 access token of your Matrix account to turn it on. The token goes to the \
                 bridge bot in the bot chat, so use a token made for this, not your \
                 login here. Leave it empty to check or turn off.",
                &[("network", &bridge.network_name())],
            ))
            .default_response("on")
            .close_response("cancel")
            .build();
        let token = adw::PasswordEntryRow::builder()
            .title(gettext("Access Token"))
            .activates_default(true)
            .build();
        let group = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        group.append(&token);
        dialog.set_extra_child(Some(&group));
        dialog.add_responses(&[
            ("cancel", &gettext("Cancel")),
            ("off", &gettext("Turn _Off")),
            ("ping", &gettext("_Check")),
            ("on", &gettext("Turn _On")),
        ]);
        dialog.set_response_appearance("on", adw::ResponseAppearance::Suggested);
        dialog.connect_response(
            None,
            clone!(
                #[weak(rename_to = obj)]
                self,
                #[weak]
                bridge,
                move |_, response| {
                    let secret = token.text().trim().to_owned();
                    token.set_text("");
                    let (command, args): (&'static str, Vec<String>) = match response {
                        "on" if secret.is_empty() => {
                            toast!(obj, gettext("Paste an access token first"));
                            return;
                        }
                        "on" => ("login-matrix", vec![secret]),
                        "off" => ("logout-matrix", vec![]),
                        "ping" => ("ping-matrix", vec![]),
                        _ => return,
                    };
                    spawn!(async move {
                        let args: Vec<&str> = args.iter().map(String::as_str).collect();
                        if obj.send_bot_command(&bridge, command, &args).await {
                            toast!(
                                obj,
                                gettext("Sent. The bridge bot answers in the bot chat.")
                            );
                        }
                    });
                }
            ),
        );
        dialog.present(Some(self));
    }

    /// Close the settings, after a room was shown.
    fn close_settings(&self) {
        if let Some(dialog) = self
            .ancestor(adw::Dialog::static_type())
            .and_downcast::<adw::Dialog>()
        {
            dialog.close();
        }
    }

    /// Show `room` in the main window and close the settings.
    fn show_room(&self, room: crate::session::Room) {
        let Some(window) = main_window::<Window>(&Application::default()) else {
            error!("No window to show the room in");
            return;
        };
        window.session_view().select_room(room);
        self.close_settings();
    }

    /// Open (or create) the chat with the bridge's bot and show it.
    fn open_bot_chat(&self, bridge: &Bridge) {
        let Some(session) = self.session() else {
            return;
        };
        let bot_id = bridge.bot_id().clone();
        let management_room = bridge.management_room();
        spawn!(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let room = match management_room.and_then(|id| session.room_list().get(&id)) {
                    Some(room) => Some(room),
                    None => User::new(&session, bot_id)
                        .get_or_create_direct_chat()
                        .await
                        .ok(),
                };
                let Some(room) = room else {
                    toast!(obj, gettext("Could not open the chat with the bridge bot"));
                    return;
                };
                obj.show_room(room);
            }
        ));
    }

    /// Ask for the provisioning address of `bridge`, or a new bridge's bot
    /// and address.
    fn configure_bridge(&self, bridge: Option<&Bridge>) {
        let Some(session) = self.session() else {
            return;
        };
        let manager = session.bridges();

        let dialog = adw::AlertDialog::builder()
            .heading(if bridge.is_some() {
                gettext("Management Address")
            } else {
                gettext("Add Bridge")
            })
            .body(gettext(
                "Mandelbrot manages mautrix bridges through their provisioning API. Enter the \
                 bridge bot, like @whatsappbot:example.org, and the bridge’s address, like \
                 https://matrix.example.org. The bridge needs \
                 “provisioning.allow_matrix_auth: true”. Without an address, the bot chat is \
                 used.",
            ))
            .default_response("save")
            .close_response("cancel")
            .build();

        let group = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        let bot_row = adw::EntryRow::builder()
            .title(gettext("Bridge Bot"))
            .activates_default(true)
            .build();
        let url_row = adw::EntryRow::builder()
            .title(gettext("Address"))
            .input_purpose(gtk::InputPurpose::Url)
            .activates_default(true)
            .build();
        // Focus the first field to fill in once the dialog is shown.
        let focus_row = if bridge.is_some() {
            url_row.clone()
        } else {
            bot_row.clone()
        };
        // A bridge at another address than the homeserver's gets short-lived
        // OpenID tokens. One that can't check them (a homeserver it can't
        // reach over federation) needs the account's own token, which the
        // user has to agree to for that bridge.
        let token_row = adw::SwitchRow::builder()
            .title(gettext("Send My Account Token"))
            .subtitle(gettext(
                "Only for a bridge on your own network that cannot check sign-in tokens. The \
                 bridge gets full access to your account.",
            ))
            .build();
        if let Some(bridge) = bridge {
            bot_row.set_text(bridge.bot_id().as_str());
            bot_row.set_editable(false);
            url_row.set_text(&bridge.provisioning_url().unwrap_or_default());
            token_row.set_active(manager.trusts_with_access_token(bridge.bot_id()));
        }
        group.append(&bot_row);
        group.append(&url_row);
        group.append(&token_row);
        dialog.set_extra_child(Some(&group));

        dialog.add_responses(&[("cancel", &gettext("Cancel")), ("save", &gettext("Save"))]);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.connect_response(
            None,
            clone!(
                #[weak(rename_to = obj)]
                self,
                #[weak]
                manager,
                move |_, response| {
                    if response != "save" {
                        return;
                    }
                    let bot = bot_row.text().trim().to_owned();
                    let url = url_row.text().trim().to_owned();
                    let access_token = token_row.is_active();
                    let Ok(bot_id) = <&UserId>::try_from(bot.as_str()).map(ToOwned::to_owned)
                    else {
                        toast!(
                            obj,
                            gettext("The bridge bot must be a Matrix ID like @bot:example.org")
                        );
                        return;
                    };
                    spawn!(async move {
                        let url = (!url.is_empty()).then_some(url);
                        if let Err(message) = manager
                            .configure(&bot_id, url.as_deref(), access_token)
                            .await
                        {
                            toast!(obj, message);
                        }
                    });
                }
            ),
        );
        dialog.present(Some(self));
        focus_row.grab_focus();
    }
}
