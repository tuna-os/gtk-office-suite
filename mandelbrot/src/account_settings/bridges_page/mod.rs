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
    components::Avatar,
    gettext_f,
    session::{Bridge, BridgeHealth, BridgeLogin, BridgeManager, Session, User},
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
        empty_page: TemplateChild<adw::StatusPage>,
        #[template_child]
        refresh_button: TemplateChild<gtk::Button>,
        #[template_child]
        beeper_group: TemplateChild<adw::PreferencesGroup>,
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
    impl ObjectImpl for BridgesPage {}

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
            self.update_empty(manager.n_items());
            self.reload_self_hosted();
            self.obj().notify_session();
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
            let row = adw::ExpanderRow::new();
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
        // Add an account.
        let add_row = adw::ButtonRow::builder()
            .title(gettext("Add Account"))
            .start_icon_name("add-symbolic")
            .build();
        bridge
            .bind_property("is-managed", &add_row, "visible")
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
            manager,
            #[weak]
            bridge,
            move |_| obj.start_chat(&manager, &bridge)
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

        // The version, when the bridge's host reports it.
        let version_row = adw::ActionRow::builder()
            .title(gettext("Version"))
            .css_classes(["property"])
            .subtitle_selectable(true)
            .build();
        bridge
            .bind_property("version", &version_row, "subtitle")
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
        let row = adw::ActionRow::new();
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

    /// Ask for a phone number or username and open the chat with them on
    /// the bridged network.
    fn start_chat(&self, manager: &BridgeManager, bridge: &Bridge) {
        let dialog = adw::AlertDialog::builder()
            .heading(gettext_f(
                // Translators: Do NOT translate the content between '{' and '}', this is a
                // variable name.
                "New Chat on {network}",
                &[("network", &bridge.network_name())],
            ))
            .body(gettext(
                "Enter a phone number with its country code, or a username",
            ))
            .default_response("start")
            .close_response("cancel")
            .build();
        let entry = adw::EntryRow::builder()
            .title(gettext("Phone Number or Username"))
            .activates_default(true)
            .build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        list.append(&entry);
        dialog.set_extra_child(Some(&list));
        dialog.add_responses(&[
            ("cancel", &gettext("Cancel")),
            ("start", &gettext("Start Chat")),
        ]);
        dialog.set_response_enabled("start", false);
        entry.connect_changed(clone!(
            #[weak]
            dialog,
            move |entry| {
                dialog.set_response_enabled("start", !entry.text().trim().is_empty());
            }
        ));
        dialog.set_response_appearance("start", adw::ResponseAppearance::Suggested);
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
                entry,
                move |_, response| {
                    if response != "start" {
                        return;
                    }
                    let identifier = entry.text().trim().to_owned();
                    if identifier.is_empty() {
                        return;
                    }
                    spawn!(async move {
                        let Some(client) = manager.provisioning_client(&bridge).await else {
                            toast!(obj, bridge.status_text());
                            return;
                        };
                        let handle =
                            spawn_tokio!(async move { client.create_dm(&identifier, None).await });
                        let contact = match handle.await.expect("task was not aborted") {
                            Ok(contact) => contact,
                            Err(error) => {
                                warn!("Could not start bridged chat: {error}");
                                toast!(obj, crate::session::bridges::user_facing_error(&error));
                                return;
                            }
                        };
                        let Some(room_id) = contact.dm_room_id else {
                            toast!(obj, gettext("The bridge did not create the chat"));
                            return;
                        };
                        let Some(session) = obj.session() else {
                            return;
                        };
                        // The bridge creates the room and invites us; wait for it.
                        let Some(room) = session
                            .room_list()
                            .get_wait(&room_id, Some(std::time::Duration::from_secs(30)))
                            .await
                        else {
                            toast!(obj, gettext("The new chat did not arrive yet"));
                            return;
                        };
                        // The bridge invites us to the chat we just asked for:
                        // accept it right away.
                        if room.category() == crate::session::RoomCategory::Invited
                            && let Err(error) = room
                                .change_category(crate::session::TargetRoomCategory::Normal)
                                .await
                        {
                            warn!("Could not join the bridged chat: {error}");
                        }
                        obj.show_room(room);
                    });
                }
            ),
        );
        dialog.present(Some(self));
        entry.grab_focus();
    }

    /// Show `room` in the main window and close the settings.
    fn show_room(&self, room: crate::session::Room) {
        let Some(window) = Application::default()
            .active_window()
            .and_downcast::<Window>()
        else {
            error!("No window to show the room in");
            return;
        };
        window.session_view().select_room(room);
        if let Some(dialog) = self
            .ancestor(adw::Dialog::static_type())
            .and_downcast::<adw::Dialog>()
        {
            dialog.close();
        }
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
        if let Some(bridge) = bridge {
            bot_row.set_text(bridge.bot_id().as_str());
            bot_row.set_editable(false);
            url_row.set_text(&bridge.provisioning_url().unwrap_or_default());
        }
        group.append(&bot_row);
        group.append(&url_row);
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
                        if let Err(message) = manager.configure(&bot_id, url.as_deref()).await {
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
