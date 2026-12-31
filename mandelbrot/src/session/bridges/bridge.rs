//! One bridge on the account, as shown on the Bridges page (#2585).

use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use mandelbrot_bridges::{
    provisioning::{LoginFlow, Whoami},
    state::{BridgeState, Health},
};
use ruma::{OwnedMxcUri, OwnedRoomId, OwnedUserId, UserId};

use crate::{
    components::{AvatarData, AvatarImage, AvatarUriSource},
    session::Session,
};

/// How a bridge (or one login on it) is doing.
#[derive(Debug, Default, Hash, Eq, PartialEq, Clone, Copy, glib::Enum)]
#[enum_type(name = "BridgeHealth")]
pub enum BridgeHealth {
    /// Not known: no provisioning endpoint, or not loaded yet.
    #[default]
    Unknown,
    /// Working.
    Ok,
    /// Working on it.
    Busy,
    /// The user should do something.
    Error,
}

impl From<Health> for BridgeHealth {
    fn from(value: Health) -> Self {
        match value {
            Health::Ok => Self::Ok,
            Health::Busy => Self::Busy,
            Health::Error => Self::Error,
            Health::Unknown => Self::Unknown,
        }
    }
}

impl BridgeHealth {
    /// The symbolic icon for this health.
    pub(crate) fn icon_name(self) -> &'static str {
        match self {
            Self::Ok => "checkmark-symbolic",
            Self::Busy => "sync-partial-symbolic",
            Self::Error => "error-symbolic",
            Self::Unknown => "sync-off-symbolic",
        }
    }

    /// The style class for this health.
    pub(crate) fn css_class(self) -> &'static str {
        match self {
            Self::Ok => "success",
            Self::Busy | Self::Unknown => "dimmed",
            Self::Error => "error",
        }
    }
}

/// The server of the stand-in bot of a bridge whose bot is not known.
/// `.invalid` names no server.
const PLACEHOLDER_SERVER: &str = "unavailable.invalid";

mod login_imp {
    use std::cell::{Cell, RefCell};

    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::BridgeLogin)]
    pub struct BridgeLogin {
        /// The login ID on the bridge.
        #[property(get, construct_only)]
        login_id: RefCell<String>,
        /// The bridge of this login.
        #[property(get, construct_only)]
        bridge: glib::WeakRef<super::Bridge>,
        /// The remote account, e.g. a phone number or a username.
        #[property(get, set)]
        name: RefCell<String>,
        /// What the bridge says about this login.
        #[property(get, set)]
        status_text: RefCell<String>,
        /// How the login is doing.
        #[property(get, set, builder(BridgeHealth::default()))]
        health: Cell<BridgeHealth>,
        /// Whether the user needs to log in again.
        #[property(get, set)]
        needs_relogin: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for BridgeLogin {
        const NAME: &'static str = "BridgeLogin";
        type Type = super::BridgeLogin;
    }

    #[glib::derived_properties]
    impl ObjectImpl for BridgeLogin {}
}

glib::wrapper! {
    /// One remote account logged in on a bridge.
    pub struct BridgeLogin(ObjectSubclass<login_imp::BridgeLogin>);
}

impl BridgeLogin {
    fn new(bridge: &Bridge, login_id: &str, name: &str, state: &BridgeState) -> Self {
        let obj: Self = glib::Object::builder()
            .property("login-id", login_id)
            .property("bridge", bridge)
            .build();
        obj.update(name, state);
        obj
    }

    fn update(&self, name: &str, state: &BridgeState) {
        let name = state
            .remote_profile
            .label()
            .or(state.remote_name.as_deref())
            .filter(|_| name.is_empty())
            .unwrap_or(name);
        self.set_name(name);
        self.set_status_text(state_text(state));
        self.set_health(BridgeHealth::from(state.state.health()));
        self.set_needs_relogin(state.needs_relogin());
    }
}

/// A short, translatable description of a login state.
pub(crate) fn state_text(state: &BridgeState) -> String {
    use gettextrs::gettext;
    use mandelbrot_bridges::state::BridgeStateEvent as E;

    let base = match &state.state {
        E::Connected | E::Running => gettext("Connected"),
        E::Connecting | E::Starting => gettext("Connecting…"),
        E::Backfilling => gettext("Syncing history…"),
        E::TransientDisconnect => gettext("Reconnecting…"),
        E::BadCredentials => gettext("Signed out by the network"),
        E::LoggedOut => gettext("Logged out"),
        E::BridgeUnreachable => gettext("Bridge unreachable"),
        E::Unconfigured => gettext("Bridge not configured"),
        E::UnknownError | E::Other(_) => gettext("Error"),
    };
    let text = match state.message.as_deref().filter(|m| !m.is_empty()) {
        Some(message) => format!("{base} — {message}"),
        None => base,
    };
    // When the bridge reported it (#2597).
    match state
        .timestamp
        .and_then(|ts| gtk::glib::DateTime::from_unix_local(ts).ok())
        .and_then(|time| time.format("%x %R").ok())
    {
        Some(time) => format!(
            "{text}\n{}",
            crate::gettext_f(
                // Translators: Do NOT translate the content between '{' and '}', this is a
                // variable name.
                "Reported {time}",
                &[("time", time.as_str())],
            )
        ),
        None => text,
    }
}

mod imp {
    use std::cell::{Cell, RefCell};

    use super::*;

    #[derive(Debug, glib::Properties)]
    #[properties(wrapper_type = super::Bridge)]
    pub struct Bridge {
        /// The bridge bot's Matrix ID.
        #[property(get = Self::bot_id_string)]
        bot_id_string: std::marker::PhantomData<String>,
        pub(super) bot_id: std::cell::OnceCell<OwnedUserId>,
        /// The network name.
        #[property(get)]
        pub(super) network_name: RefCell<String>,
        /// The network icon.
        #[property(get)]
        pub(super) network_avatar: AvatarData,
        /// The configured provisioning API URL, if any.
        #[property(get, nullable)]
        provisioning_url: RefCell<Option<String>>,
        /// Whether the bridge can be managed through its provisioning API.
        #[property(get = Self::is_managed)]
        is_managed: std::marker::PhantomData<bool>,
        /// Whether the bridge is hosted for a Beeper account (no address to
        /// configure).
        #[property(get = Self::is_beeper)]
        is_beeper: std::marker::PhantomData<bool>,
        /// Whether the bridge is being loaded.
        #[property(get, set)]
        is_loading: Cell<bool>,
        /// How the bridge is doing overall.
        #[property(get, set, builder(BridgeHealth::default()))]
        health: Cell<BridgeHealth>,
        /// A one-line status for the bridge row.
        #[property(get, set)]
        status_text: RefCell<String>,
        /// The logins on this bridge.
        #[property(get)]
        logins: gio::ListStore,
        /// The number of bridged rooms seen for this bridge.
        #[property(get, set)]
        room_count: Cell<u32>,
        /// The bridge's version, when its host reports it (Beeper does).
        #[property(get, set)]
        version: RefCell<String>,
        /// The management room with the bot, if the bridge reported it.
        pub(super) management_room: RefCell<Option<OwnedRoomId>>,
        /// The available login flows.
        pub(super) flows: RefCell<Vec<LoginFlow>>,
        /// The bot command prefix.
        pub(super) command_prefix: RefCell<String>,
        /// The bridge's name on a Beeper account (`whatsapp`, `sh-mybridge`),
        /// when it is reached through Beeper's homeserver.
        pub(super) beeper_name: RefCell<Option<String>>,
    }

    impl Default for Bridge {
        fn default() -> Self {
            Self {
                bot_id_string: Default::default(),
                bot_id: Default::default(),
                network_name: Default::default(),
                network_avatar: Default::default(),
                provisioning_url: Default::default(),
                is_managed: Default::default(),
                is_beeper: Default::default(),
                is_loading: Default::default(),
                health: Default::default(),
                status_text: Default::default(),
                logins: gio::ListStore::new::<BridgeLogin>(),
                room_count: Default::default(),
                management_room: Default::default(),
                flows: Default::default(),
                command_prefix: Default::default(),
                version: Default::default(),
                beeper_name: Default::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Bridge {
        const NAME: &'static str = "Bridge";
        type Type = super::Bridge;
    }

    #[glib::derived_properties]
    impl ObjectImpl for Bridge {}

    impl Bridge {
        fn bot_id_string(&self) -> String {
            self.bot_id
                .get()
                .map(ToString::to_string)
                .unwrap_or_default()
        }

        fn is_beeper(&self) -> bool {
            self.beeper_name.borrow().is_some()
        }

        fn is_managed(&self) -> bool {
            !self.obj().is_placeholder()
                && (self.provisioning_url.borrow().is_some() || self.beeper_name.borrow().is_some())
        }

        pub(super) fn set_network(&self, session: &Session, name: &str, icon: Option<OwnedMxcUri>) {
            let obj = self.obj();
            if *self.network_name.borrow() != name && !name.is_empty() {
                self.network_name.replace(name.to_owned());
                self.network_avatar.set_display_name(name.to_owned());
                obj.notify_network_name();
            }
            let icon = icon.filter(|uri| uri.is_valid());
            if icon.is_some() && self.network_avatar.image().and_then(|i| i.uri()) != icon {
                self.network_avatar.set_image(Some(AvatarImage::new(
                    session,
                    AvatarUriSource::Room,
                    icon,
                    None,
                )));
            }
        }

        pub(super) fn set_provisioning_url(&self, url: Option<String>) {
            if *self.provisioning_url.borrow() == url {
                return;
            }
            self.provisioning_url.replace(url);
            let obj = self.obj();
            obj.notify_provisioning_url();
            obj.notify_is_managed();
        }
    }
}

glib::wrapper! {
    /// A bridge on the account.
    pub struct Bridge(ObjectSubclass<imp::Bridge>);
}

impl Bridge {
    /// A bridge identified by its bot.
    pub(crate) fn new(bot_id: OwnedUserId) -> Self {
        let obj: Self = glib::Object::new();
        // Until the network is known, name it after the bot.
        let fallback = bot_id.localpart().to_owned();
        obj.imp().network_name.replace(fallback.clone());
        obj.imp().network_avatar.set_display_name(fallback);
        obj.imp().bot_id.set(bot_id).expect("bot ID is set once");
        obj
    }

    /// A Beeper bridge called `name` whose bot was never learned, so that it
    /// can be listed while it doesn't answer.
    pub(crate) fn placeholder(name: &str) -> Option<Self> {
        let bot_id = UserId::parse(format!("@{name}:{PLACEHOLDER_SERVER}")).ok()?;
        Some(Self::new(bot_id))
    }

    /// Whether this stands for a bridge whose bot is not known.
    pub(crate) fn is_placeholder(&self) -> bool {
        self.bot_id().server_name() == PLACEHOLDER_SERVER
    }

    /// The bridge bot.
    pub(crate) fn bot_id(&self) -> &OwnedUserId {
        self.imp().bot_id.get().expect("bot ID is set")
    }

    /// Forget the logins.
    pub(crate) fn clear_logins(&self) {
        self.imp().logins.remove_all();
    }

    /// Set the network name and icon.
    pub(crate) fn set_network(&self, session: &Session, name: &str, icon: Option<OwnedMxcUri>) {
        self.imp().set_network(session, name, icon);
    }

    /// Set the provisioning API URL.
    pub(crate) fn set_provisioning_url(&self, url: Option<String>) {
        self.imp().set_provisioning_url(url);
    }

    /// The bridge's name on a Beeper account, if it is a Beeper bridge.
    pub(crate) fn beeper_name(&self) -> Option<String> {
        self.imp().beeper_name.borrow().clone()
    }

    /// Mark this as a Beeper bridge called `name`.
    pub(crate) fn set_beeper_name(&self, name: Option<String>) {
        if *self.imp().beeper_name.borrow() == name {
            return;
        }
        self.imp().beeper_name.replace(name);
        self.notify_is_managed();
        self.notify_is_beeper();
    }

    /// The login flows the client can complete.
    pub(crate) fn flows(&self) -> Vec<LoginFlow> {
        self.imp().flows.borrow().clone()
    }

    /// The management room with the bot, if known.
    /// The prefix bot commands need outside the management room (`!wa`).
    pub(crate) fn command_prefix(&self) -> String {
        self.imp().command_prefix.borrow().clone()
    }

    pub(crate) fn management_room(&self) -> Option<OwnedRoomId> {
        self.imp().management_room.borrow().clone()
    }

    /// Apply a provisioning `whoami` response.
    pub(crate) fn apply_whoami(&self, session: &Session, whoami: &Whoami) {
        let imp = self.imp();
        let icon = Some(OwnedMxcUri::from(whoami.network.network_icon.clone()));
        imp.set_network(session, &whoami.network.display_name, icon);
        imp.flows.replace(
            whoami
                .login_flows
                .iter()
                .filter(|flow| flow.is_supported())
                .cloned()
                .collect(),
        );
        imp.management_room.replace(whoami.management_room.clone());
        imp.command_prefix.replace(whoami.command_prefix.clone());

        // Update logins in place so rows keep their state.
        let logins = self.logins();
        let mut existing: Vec<BridgeLogin> = logins.iter::<BridgeLogin>().flatten().collect();
        let mut updated = Vec::with_capacity(whoami.logins.len());
        for login in &whoami.logins {
            if let Some(pos) = existing.iter().position(|l| l.login_id() == login.id) {
                let item = existing.remove(pos);
                item.update(&login.name, &login.state);
                updated.push(item);
            } else {
                updated.push(BridgeLogin::new(self, &login.id, &login.name, &login.state));
            }
        }
        logins.splice(0, logins.n_items(), &updated);

        let health = updated
            .iter()
            .map(BridgeLogin::health)
            .max_by_key(|h| match h {
                BridgeHealth::Error => 3,
                BridgeHealth::Busy => 2,
                BridgeHealth::Ok => 1,
                BridgeHealth::Unknown => 0,
            })
            .unwrap_or(BridgeHealth::Unknown);
        self.set_health(health);
        self.set_status_text(match updated.len() {
            0 => gettextrs::gettext("Not logged in"),
            _ => crate::ngettext_f(
                // Translators: Do NOT translate the content between '{' and '}', this is a
                // variable name.
                "1 account",
                "{n} accounts",
                updated.len() as u32,
                &[("n", &updated.len().to_string())],
            ),
        });
    }
}
