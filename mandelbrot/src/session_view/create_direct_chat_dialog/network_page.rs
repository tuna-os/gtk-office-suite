//! Start a chat on a bridged network (#2628): the contacts of one login,
//! search, and lookup by phone number or username.

use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{glib, glib::clone};
use mandelbrot_bridges::{
    Error as BridgeError,
    provisioning::{Capabilities, Contact, GroupTypeCapabilities, ProvisioningClient},
};
use tracing::warn;

use super::{CreateDirectChatDialog, group_page::NewGroupPage};
use crate::{
    components::{Avatar, AvatarData, AvatarImage, AvatarUriSource},
    gettext_f,
    session::{
        Bridge, BridgeLogin, Session,
        bridges::{join_bridged_room, user_facing_error},
    },
    spawn, spawn_tokio, toast,
};

/// Called with the person picked on a [`BridgedChatPage`] in selection mode.
type SelectFn = Box<dyn Fn(&Contact)>;

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(
        resource = "/org/tunaos/mandelbrot/ui/session_view/create_direct_chat_dialog/network_page.ui"
    )]
    pub struct BridgedChatPage {
        #[template_child]
        pub(super) search_entry: TemplateChild<gtk::SearchEntry>,
        #[template_child]
        stack: TemplateChild<gtk::Stack>,
        #[template_child]
        error_page: TemplateChild<adw::StatusPage>,
        #[template_child]
        actions_list: TemplateChild<gtk::ListBox>,
        #[template_child]
        results_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        results_list: TemplateChild<gtk::ListBox>,
        #[template_child]
        empty_page: TemplateChild<adw::StatusPage>,
        pub(super) session: glib::WeakRef<Session>,
        pub(super) bridge: OnceCell<Bridge>,
        pub(super) login: OnceCell<BridgeLogin>,
        /// Set in selection mode: picking someone calls this instead of
        /// opening a chat.
        pub(super) on_select: RefCell<Option<SelectFn>>,
        /// Remote IDs not to offer in selection mode (already picked).
        pub(super) excluded: RefCell<Vec<String>>,
        client: RefCell<Option<ProvisioningClient>>,
        caps: RefCell<Capabilities>,
        contacts: RefCell<Vec<Contact>>,
        /// Results of the last name search.
        search_results: RefCell<Vec<Contact>>,
        /// Looked-up people, with the text they were looked up with.
        resolved: RefCell<Vec<(String, Contact)>>,
        /// Bumped by every search so stale answers are dropped.
        search_generation: Cell<u32>,
        is_searching: Cell<bool>,
        is_busy: Cell<bool>,
        lookup_row: RefCell<Option<adw::ActionRow>>,
        group_rows: RefCell<Vec<adw::ActionRow>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for BridgedChatPage {
        const NAME: &'static str = "BridgedChatPage";
        type Type = super::BridgedChatPage;
        type ParentType = adw::NavigationPage;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for BridgedChatPage {}
    impl WidgetImpl for BridgedChatPage {}

    impl NavigationPageImpl for BridgedChatPage {
        fn shown(&self) {
            self.parent_shown();
            self.search_entry.grab_focus();
        }
    }

    #[gtk::template_callbacks]
    impl BridgedChatPage {
        fn bridge(&self) -> &Bridge {
            self.bridge.get().expect("bridge is set at construction")
        }

        fn login_id(&self) -> Option<String> {
            self.login.get().map(BridgeLogin::login_id)
        }

        fn is_selecting(&self) -> bool {
            self.on_select.borrow().is_some()
        }

        fn search_text(&self) -> String {
            self.search_entry.text().trim().to_owned()
        }

        /// Load the network's capabilities and the login's contacts.
        #[template_callback]
        pub(super) fn reload(&self) {
            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    imp.load().await;
                }
            ));
        }

        async fn load(&self) {
            let Some(session) = self.session.upgrade() else {
                return;
            };
            self.stack.set_visible_child_name("loading");
            let bridge = self.bridge().clone();
            let Some(client) = session.bridges().provisioning_client(&bridge).await else {
                self.show_error(&bridge.status_text());
                return;
            };
            self.client.replace(Some(client.clone()));

            let login_id = self.login_id();
            let handle = spawn_tokio!(async move {
                let caps = match client.capabilities().await {
                    Ok(caps) => caps,
                    // Bridges from before the endpoint existed.
                    Err(BridgeError::Api(api)) if api.status == 404 => Capabilities::default(),
                    Err(error) => return Err(error),
                };
                let contacts = if caps.resolve_identifier.contact_list {
                    client.contacts(login_id.as_deref()).await
                } else {
                    Ok(Vec::new())
                };
                Ok((caps, contacts))
            });
            match handle.await.expect("task was not aborted") {
                Ok((caps, contacts)) => {
                    let contacts = contacts.unwrap_or_else(|error| {
                        warn!("Could not load the bridged contacts: {error}");
                        toast!(self.obj(), gettext("Could not load your contacts"));
                        Vec::new()
                    });
                    self.caps.replace(caps);
                    self.contacts.replace(contacts);
                    self.build_actions();
                    self.update_results();
                    self.stack.set_visible_child_name("results");
                    self.search_entry.grab_focus();
                }
                Err(error) => {
                    warn!("Could not load the bridge capabilities: {error}");
                    self.show_error(&user_facing_error(&error));
                }
            }
        }

        fn show_error(&self, message: &str) {
            // A status page reads its description as markup, and the
            // message can be the bridge's own.
            self.error_page
                .set_description(Some(&glib::markup_escape_text(message)));
            self.stack.set_visible_child_name("error");
        }

        /// Whether people can be looked up by phone number, username, …
        fn can_look_up(&self) -> bool {
            let caps = self.caps.borrow();
            let ri = &caps.resolve_identifier;
            // Bridges that don't fill in their capabilities often still
            // resolve identifiers: let the user try.
            ri.is_unset()
                || ri.lookup_phone
                || ri.lookup_username
                || ri.lookup_email
                || ri.any_phone
        }

        /// What can be typed in the search entry.
        fn hint(&self) -> String {
            let caps = self.caps.borrow();
            let ri = &caps.resolve_identifier;
            let lookup =
                if ri.is_unset() || ((ri.lookup_phone || ri.any_phone) && ri.lookup_username) {
                    gettext("Enter a phone number with its country code, or a username")
                } else if ri.lookup_phone || ri.any_phone {
                    gettext("Enter a phone number with its country code")
                } else if ri.lookup_username {
                    gettext("Enter a username")
                } else if ri.lookup_email {
                    gettext("Enter an email address")
                } else {
                    String::new()
                };
            let search = (ri.search || ri.contact_list).then(|| gettext("Search people by name."));
            match (search, lookup.is_empty()) {
                (Some(search), false) => format!("{search} {lookup}"),
                (Some(search), true) => search,
                (None, false) => lookup,
                (None, true) => {
                    gettext("This network can’t find people from here. Use its bot chat instead.")
                }
            }
        }

        /// The rows for creating groups and looking people up.
        fn build_actions(&self) {
            self.actions_list.remove_all();
            let obj = self.obj();

            if !self.is_selecting() {
                let caps = self.caps.borrow();
                let mut rows = Vec::new();
                for (type_id, type_caps) in &caps.group_creation {
                    let title = if type_caps.title().is_empty() {
                        gettext("New Group")
                    } else {
                        gettext_f(
                            // Translators: Do NOT translate the content between '{' and '}', this
                            // is a variable name. The type is the network's name for it, like
                            // "Group" or "Channel".
                            "New {type}",
                            &[("type", &type_caps.title())],
                        )
                    };
                    let row = adw::ActionRow::builder()
                        .title(title)
                        .use_markup(false)
                        .activatable(true)
                        .build();
                    row.add_prefix(&gtk::Image::from_icon_name("users-symbolic"));
                    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
                    let type_id = type_id.clone();
                    let type_caps = type_caps.clone();
                    row.connect_activated(clone!(
                        #[weak]
                        obj,
                        move |_| obj.imp().open_new_group(&type_id, &type_caps)
                    ));
                    self.actions_list.append(&row);
                    rows.push(row);
                }
                self.group_rows.replace(rows);
            }

            let lookup_row = adw::ActionRow::builder()
                .use_markup(false)
                .activatable(true)
                .build();
            lookup_row.add_prefix(&gtk::Image::from_icon_name("system-search-symbolic"));
            lookup_row.connect_activated(clone!(
                #[weak]
                obj,
                move |_| obj.imp().look_up()
            ));
            self.actions_list.append(&lookup_row);
            self.lookup_row.replace(Some(lookup_row));
        }

        /// Show the contacts and results matching the search.
        fn update_results(&self) {
            let text = self.search_text();
            let needle = text.to_lowercase();
            let obj = self.obj();

            // Actions: group creation without a search, lookup with one.
            let show_lookup = !text.is_empty() && self.can_look_up();
            if let Some(row) = &*self.lookup_row.borrow() {
                row.set_title(&gettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', this is a
                    // variable name.
                    "Look Up “{identifier}”",
                    &[("identifier", &text)],
                ));
                row.set_visible(show_lookup);
            }
            let group_rows = self.group_rows.borrow();
            for row in &*group_rows {
                row.set_visible(text.is_empty());
            }
            self.actions_list
                .set_visible(show_lookup || (text.is_empty() && !group_rows.is_empty()));

            // People: looked up, then contacts, then search results.
            let excluded = self.excluded.borrow();
            let mut people: Vec<Contact> = Vec::new();
            let mut add = |contact: &Contact| {
                if !excluded.contains(&contact.id) && !people.iter().any(|c| c.id == contact.id) {
                    people.push(contact.clone());
                }
            };
            if !text.is_empty() {
                for (query, contact) in &*self.resolved.borrow() {
                    if *query == text {
                        add(contact);
                    }
                }
            }
            for contact in &*self.contacts.borrow() {
                if needle.is_empty() || contact_matches(contact, &needle) {
                    add(contact);
                }
            }
            if !text.is_empty() {
                for contact in &*self.search_results.borrow() {
                    add(contact);
                }
            }

            self.results_list.remove_all();
            let session = self.session.upgrade();
            for contact in &people {
                let row = contact_row(session.as_ref(), contact);
                row.set_activatable(true);
                let contact = contact.clone();
                row.connect_activated(clone!(
                    #[weak]
                    obj,
                    move |_| obj.imp().pick(&contact)
                ));
                self.results_list.append(&row);
            }
            self.results_group.set_visible(!people.is_empty());
            self.results_group.set_title(&if text.is_empty() {
                gettext("Contacts")
            } else {
                gettext("People")
            });

            // Explain what to do when there's nothing to show.
            let network = self.bridge().network_name();
            if text.is_empty() {
                self.empty_page.set_title(&gettext_f(
                    // Translators: Do NOT translate the content between '{' and '}', this is a
                    // variable name.
                    "Find People on {network}",
                    &[("network", &network)],
                ));
                self.empty_page.set_description(Some(&self.hint()));
                self.empty_page.set_visible(people.is_empty());
            } else {
                self.empty_page.set_title(&gettext("No Results"));
                self.empty_page.set_description(Some(&self.hint()));
                self.empty_page
                    .set_visible(people.is_empty() && !show_lookup && !self.is_searching.get());
            }
        }

        #[template_callback]
        fn search_changed(&self) {
            self.update_results();

            let text = self.search_text();
            let generation = self.search_generation.get().wrapping_add(1);
            self.search_generation.set(generation);
            if text.is_empty() || !self.caps.borrow().resolve_identifier.search {
                self.search_results.replace(Vec::new());
                self.is_searching.set(false);
                return;
            }
            let Some(client) = self.client.borrow().clone() else {
                return;
            };
            self.is_searching.set(true);
            let login_id = self.login_id();
            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    let handle = spawn_tokio!(async move {
                        client.search_users(&text, login_id.as_deref()).await
                    });
                    let result = handle.await.expect("task was not aborted");
                    if imp.search_generation.get() != generation {
                        return;
                    }
                    imp.is_searching.set(false);
                    match result {
                        Ok(results) => {
                            imp.search_results.replace(results);
                        }
                        Err(error) => {
                            warn!("Could not search the bridged network: {error}");
                            imp.search_results.replace(Vec::new());
                        }
                    }
                    imp.update_results();
                }
            ));
        }

        /// Enter: look up what was typed, or pick the only result.
        #[template_callback]
        fn search_activated(&self) {
            if self
                .lookup_row
                .borrow()
                .as_ref()
                .is_some_and(WidgetExt::is_visible)
            {
                self.look_up();
            } else if let Some(row) = self.results_list.row_at_index(0)
                && self.results_list.row_at_index(1).is_none()
            {
                row.activate();
            }
        }

        /// Look up the phone number, username, … that was typed.
        fn look_up(&self) {
            let text = self.search_text();
            let Some(client) = self.client.borrow().clone() else {
                return;
            };
            if text.is_empty() || self.is_busy.replace(true) {
                return;
            }
            let login_id = self.login_id();
            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    let identifier = text.clone();
                    let handle = spawn_tokio!(async move {
                        client
                            .resolve_identifier(&identifier, login_id.as_deref())
                            .await
                    });
                    let result = handle.await.expect("task was not aborted");
                    imp.is_busy.set(false);
                    match result {
                        Ok(contact) => {
                            imp.resolved.borrow_mut().push((text, contact));
                            imp.update_results();
                        }
                        Err(BridgeError::Api(api)) if api.status == 404 => {
                            toast!(
                                imp.obj(),
                                gettext_f(
                                    // Translators: Do NOT translate the content between '{' and
                                    // '}', this is a variable name.
                                    "No one found for “{identifier}”",
                                    &[("identifier", &text)],
                                )
                            );
                        }
                        Err(error) => {
                            warn!("Could not look up on the bridged network: {error}");
                            toast!(imp.obj(), user_facing_error(&error));
                        }
                    }
                }
            ));
        }

        /// Act on a picked person.
        fn pick(&self, contact: &Contact) {
            if let Some(on_select) = &*self.on_select.borrow() {
                on_select(contact);
                let _ = self.obj().activate_action("navigation.pop", None);
                return;
            }
            let contact = contact.clone();
            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    imp.start_chat(&contact).await;
                }
            ));
        }

        /// Make sure a chat with `contact` exists, and open it.
        async fn start_chat(&self, contact: &Contact) {
            let (Some(session), Some(client)) =
                (self.session.upgrade(), self.client.borrow().clone())
            else {
                return;
            };
            if self.is_busy.replace(true) {
                return;
            }
            self.stack.set_visible_child_name("loading");
            self.search_entry.set_sensitive(false);

            let identifier = participant_id(contact);
            let login_id = self.login_id();
            let handle =
                spawn_tokio!(
                    async move { client.create_dm(&identifier, login_id.as_deref()).await }
                );
            let result = match handle.await.expect("task was not aborted") {
                Ok(contact) => match contact.dm_room_id {
                    Some(room_id) => join_bridged_room(&session, &room_id).await,
                    None => Err(gettext("The bridge did not create the chat")),
                },
                Err(error) => {
                    warn!("Could not start bridged chat: {error}");
                    Err(user_facing_error(&error))
                }
            };

            self.is_busy.set(false);
            self.search_entry.set_sensitive(true);
            self.stack.set_visible_child_name("results");
            match result {
                Ok(room) => {
                    if let Some(dialog) = self
                        .obj()
                        .ancestor(CreateDirectChatDialog::static_type())
                        .and_downcast::<CreateDirectChatDialog>()
                    {
                        dialog.open_room(room, None);
                    }
                }
                Err(message) => toast!(self.obj(), message),
            }
        }

        /// Show the form to create a group of `type_id`.
        fn open_new_group(&self, type_id: &str, caps: &GroupTypeCapabilities) {
            let (Some(session), Some(login)) = (self.session.upgrade(), self.login.get()) else {
                return;
            };
            let Some(nav) = self
                .obj()
                .ancestor(adw::NavigationView::static_type())
                .and_downcast::<adw::NavigationView>()
            else {
                return;
            };
            let page = NewGroupPage::new(&session, self.bridge(), login, type_id, caps.clone());
            nav.push(&page);
        }
    }
}

glib::wrapper! {
    /// A page to find someone on a bridged network and chat with them.
    pub struct BridgedChatPage(ObjectSubclass<imp::BridgedChatPage>)
        @extends gtk::Widget, adw::NavigationPage,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl BridgedChatPage {
    /// A page that opens a chat with the picked person.
    pub(super) fn new(session: &Session, bridge: &Bridge, login: &BridgeLogin) -> Self {
        let title = gettext_f(
            // Translators: Do NOT translate the content between '{' and '}', this is a
            // variable name.
            "New Chat on {network}",
            &[("network", &bridge.network_name())],
        );
        Self::build(session, bridge, login, &title, None, Vec::new())
    }

    /// A page that hands the picked person to `on_select`, skipping the
    /// remote IDs in `excluded`.
    pub(super) fn new_selection(
        session: &Session,
        bridge: &Bridge,
        login: &BridgeLogin,
        excluded: Vec<String>,
        on_select: impl Fn(&Contact) + 'static,
    ) -> Self {
        Self::build(
            session,
            bridge,
            login,
            &gettext("Add Member"),
            Some(Box::new(on_select)),
            excluded,
        )
    }

    fn build(
        session: &Session,
        bridge: &Bridge,
        login: &BridgeLogin,
        title: &str,
        on_select: Option<SelectFn>,
        excluded: Vec<String>,
    ) -> Self {
        let obj: Self = glib::Object::builder().property("title", title).build();
        let imp = obj.imp();
        imp.session.set(Some(session));
        imp.bridge.set(bridge.clone()).expect("bridge is set once");
        imp.login.set(login.clone()).expect("login is set once");
        imp.on_select.replace(on_select);
        imp.excluded.replace(excluded);
        imp.reload();
        obj
    }
}

/// The identifier to send for `contact` in `create_dm` and `create_group`:
/// its ghost when known, which bridges resolve without a network lookup.
pub(super) fn participant_id(contact: &Contact) -> String {
    contact
        .mxid
        .as_ref()
        .map_or_else(|| contact.id.clone(), ToString::to_string)
}

/// Whether `contact` matches the lowercase `needle`.
fn contact_matches(contact: &Contact, needle: &str) -> bool {
    contact
        .name
        .as_deref()
        .is_some_and(|name| name.to_lowercase().contains(needle))
        || contact
            .identifiers
            .iter()
            .any(|id| id.to_lowercase().contains(needle))
}

/// `tel:+1555…` → `+1555…`, for display.
fn display_identifier(identifier: &str) -> &str {
    ["tel:", "mailto:", "email:", "username:"]
        .iter()
        .find_map(|prefix| identifier.strip_prefix(prefix))
        .unwrap_or(identifier)
}

/// A row showing a remote person.
pub(super) fn contact_row(session: Option<&Session>, contact: &Contact) -> adw::ActionRow {
    let name = contact
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(&contact.id);
    let subtitle = contact
        .identifiers
        .iter()
        .map(|id| display_identifier(id))
        .collect::<Vec<_>>()
        .join(", ");
    let row = adw::ActionRow::builder()
        .title(name)
        .subtitle(subtitle)
        .use_markup(false)
        .build();

    let data = AvatarData::new();
    data.set_display_name(name.to_owned());
    if let Some(session) = session
        && let Some(uri) = contact
            .avatar_url
            .as_deref()
            .filter(|url| url.starts_with("mxc://"))
    {
        data.set_image(Some(AvatarImage::new(
            session,
            AvatarUriSource::User,
            Some(uri.into()),
            None,
        )));
    }
    let avatar = Avatar::new();
    avatar.set_size(32);
    avatar.set_data(Some(data));
    avatar.set_valign(gtk::Align::Center);
    row.add_prefix(&avatar);
    row
}
