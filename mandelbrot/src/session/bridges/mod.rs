//! The bridges of a session (#2585, #2586): which bridges the account uses,
//! their logins, and access to their provisioning APIs.
//!
//! Bridges are discovered from:
//! 1. the bridge bots of bridged rooms (`m.bridge` state, see `RoomBridge`);
//! 2. the provisioning endpoints the user configured, kept in the global
//!    account data [`CONFIG_EVENT_TYPE`] so they follow the account across
//!    devices.
//!
//! Provisioning requests authenticate with a Matrix `OpenID` token, never the
//! access token (spec principle P3).

mod bridge;

use std::{
    cell::RefCell,
    collections::BTreeMap,
    time::{Duration, Instant},
};

use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use mandelbrot_bridges::provisioning::{ProvisioningClient, http_client};
use ruma::{
    OwnedMxcUri, OwnedUserId, UserId,
    api::client::account::request_openid_token,
    events::{AnyGlobalAccountDataEventContent, GlobalAccountDataEventType},
    serde::Raw,
};
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

pub(crate) use self::bridge::{Bridge, BridgeHealth, BridgeLogin, state_text};
use crate::{prelude::*, session::Session, spawn_tokio};

/// Global account data holding the user's bridge configuration.
pub(crate) const CONFIG_EVENT_TYPE: &str = "org.tunaos.mandelbrot.bridges";

/// The key, in the state store, of the bots of a Beeper account's bridges by
/// bridge name.
const BRIDGE_BOTS_KEY: &[u8] = b"beeper_bridge_bots";

/// The bots of the Beeper account's bridges, as learned earlier.
async fn load_bridge_bots(client: matrix_sdk::Client) -> BTreeMap<String, OwnedUserId> {
    let handle =
        spawn_tokio!(async move { client.state_store().get_custom_value(BRIDGE_BOTS_KEY).await });
    match handle.await.expect("task was not aborted") {
        Ok(bytes) => bytes
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default(),
        Err(error) => {
            warn!("Could not load the bots of the bridges: {error}");
            BTreeMap::new()
        }
    }
}

/// Remember the bots of the Beeper account's bridges.
async fn save_bridge_bots(client: matrix_sdk::Client, bots: BTreeMap<String, OwnedUserId>) {
    let Ok(bytes) = serde_json::to_vec(&bots) else {
        return;
    };
    let handle = spawn_tokio!(async move {
        client
            .state_store()
            .set_custom_value(BRIDGE_BOTS_KEY, bytes)
            .await
    });
    if let Err(error) = handle.await.expect("task was not aborted") {
        warn!("Could not save the bots of the bridges: {error}");
    }
}

/// Show `bridge` as one that did not answer.
fn set_unavailable(bridge: &Bridge) {
    // What it said last may no longer be true.
    bridge.clear_logins();
    bridge.set_health(BridgeHealth::Error);
    bridge.set_status_text(gettextrs::gettext("Unavailable"));
}

/// One configured bridge.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct BridgeConfig {
    /// Base URL of the bridge's provisioning API.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provisioning_url: Option<String>,
    /// Whether the user chose to send this bridge their access token,
    /// for a bridge that can't check `OpenID` tokens.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub access_token: bool,
}

/// The content of [`CONFIG_EVENT_TYPE`].
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct BridgesConfig {
    /// Configuration by bridge bot.
    #[serde(default)]
    pub bridges: BTreeMap<OwnedUserId, BridgeConfig>,
}

/// An `OpenID` token and when to stop using it.
#[derive(Clone)]
struct CachedToken {
    token: String,
    valid_until: Instant,
}

mod imp {
    use std::cell::OnceCell;

    use super::*;

    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::BridgeManager)]
    pub struct BridgeManager {
        /// The session.
        #[property(get, construct_only)]
        session: glib::WeakRef<Session>,
        /// The bridges, as a list of [`Bridge`].
        pub(super) list: OnceCell<gio::ListStore>,
        /// Whether a refresh is running.
        #[property(get)]
        pub(super) is_loading: std::cell::Cell<bool>,
        /// The saved configuration.
        pub(super) config: RefCell<BridgesConfig>,
        /// The cached `OpenID` token.
        pub(super) openid: RefCell<Option<CachedToken>>,
        /// On a Beeper account, the room of Beeper's support.
        #[property(get)]
        pub(super) beeper_support_room: RefCell<Option<String>>,
        /// Whether Beeper locked changes to the account's bridges.
        #[property(get)]
        pub(super) changes_locked: std::cell::Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for BridgeManager {
        const NAME: &'static str = "BridgeManager";
        type Type = super::BridgeManager;
        type Interfaces = (gio::ListModel,);
    }

    #[glib::derived_properties]
    impl ObjectImpl for BridgeManager {
        fn constructed(&self) {
            self.parent_constructed();
            let list = gio::ListStore::new::<Bridge>();
            let obj = self.obj();
            list.connect_items_changed(glib::clone!(
                #[weak]
                obj,
                move |_, pos, removed, added| obj.items_changed(pos, removed, added)
            ));
            self.list.set(list).expect("list is set once");
        }
    }

    impl ListModelImpl for BridgeManager {
        fn item_type(&self) -> glib::Type {
            Bridge::static_type()
        }

        fn n_items(&self) -> u32 {
            self.list().n_items()
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            self.list().item(position)
        }
    }

    impl BridgeManager {
        pub(super) fn list(&self) -> &gio::ListStore {
            self.list.get().expect("list is initialized")
        }

        pub(super) fn set_loading(&self, loading: bool) {
            if self.is_loading.get() != loading {
                self.is_loading.set(loading);
                self.obj().notify_is_loading();
            }
        }
    }
}

glib::wrapper! {
    /// The bridges of a session.
    pub struct BridgeManager(ObjectSubclass<imp::BridgeManager>)
        @implements gio::ListModel;
}

impl BridgeManager {
    /// The bridge manager of `session`.
    pub(crate) fn new(session: &Session) -> Self {
        glib::Object::builder().property("session", session).build()
    }

    /// The bridge with this bot, if known.
    pub(crate) fn bridge(&self, bot_id: &UserId) -> Option<Bridge> {
        self.imp()
            .list()
            .iter::<Bridge>()
            .flatten()
            .find(|b| b.bot_id() == bot_id)
    }

    /// Ask the bridge of `room` to fetch older messages from the network into
    /// it (#2631). Returns a message for the user on failure.
    pub(crate) async fn backfill_room(
        &self,
        room: &crate::session::Room,
    ) -> Result<mandelbrot_bridges::provisioning::Backfill, String> {
        let bridge = room
            .bridge()
            .and_then(|bridge| UserId::parse(bridge.bot_id()).ok())
            .and_then(|bot| self.bridge(&bot));
        let Some(bridge) = bridge else {
            return Ok(mandelbrot_bridges::provisioning::Backfill::Unsupported);
        };
        let Some(client) = self.provisioning_client(&bridge).await else {
            return Err(gettextrs::gettext("Could not reach the bridge"));
        };
        let room_id = room.room_id().to_owned();
        let handle = spawn_tokio!(async move { client.backfill(&room_id).await });
        handle
            .await
            .expect("task was not aborted")
            .map_err(|error| user_facing_error(&error))
    }

    /// Whether `room_id` is the management room (bot chat) of one of the
    /// bridges, as the bridge reports it.
    pub(crate) fn is_management_room(&self, room_id: &ruma::RoomId) -> bool {
        self.imp()
            .list()
            .iter::<Bridge>()
            .flatten()
            .any(|bridge| bridge.management_room().as_deref() == Some(room_id))
    }

    fn get_or_add(&self, bot_id: &UserId) -> Bridge {
        self.bridge(bot_id).unwrap_or_else(|| {
            let bridge = Bridge::new(bot_id.to_owned());
            self.imp().list().append(&bridge);
            bridge
        })
    }

    /// Rediscover the bridges and reload the state of the managed ones.
    pub(crate) async fn refresh(&self) {
        let Some(session) = self.session() else {
            return;
        };
        let imp = self.imp();
        if imp.is_loading.get() {
            return;
        }
        imp.set_loading(true);

        // 1. Bridges seen in rooms.
        let mut room_counts: BTreeMap<OwnedUserId, u32> = BTreeMap::new();
        for room in session.room_list().iter::<crate::session::Room>().flatten() {
            let Some(room_bridge) = room.bridge() else {
                continue;
            };
            let Some(info) = room_bridge.info() else {
                continue;
            };
            *room_counts.entry(info.bridge_bot.clone()).or_default() += 1;
            let bridge = self.get_or_add(&info.bridge_bot);
            let icon = info
                .network
                .as_ref()
                .and_then(|n| n.avatar_url.clone())
                .or_else(|| info.protocol.avatar_url.clone())
                .map(OwnedMxcUri::from);
            // For bridges like IRC with several networks, name the bridge after
            // the protocol, not one of its networks.
            bridge.set_network(&session, info.protocol.name(), icon);
        }

        // 2. Beeper bridges, on a Beeper account.
        let beeper_bots = self.discover_beeper_bridges(&session).await;

        // 3. Configured bridges.
        let config = self.load_config().await;
        for bot_id in config.bridges.keys() {
            self.get_or_add(bot_id);
        }

        for bridge in imp.list().iter::<Bridge>().flatten() {
            bridge.set_room_count(room_counts.get(bridge.bot_id()).copied().unwrap_or(0));
            let url = config
                .bridges
                .get(bridge.bot_id())
                .and_then(|c| c.provisioning_url.clone());
            bridge.set_provisioning_url(url);
            if !beeper_bots.contains(bridge.bot_id()) {
                bridge.set_beeper_name(None);
            }
            if !bridge.is_managed() && !bridge.is_placeholder() {
                bridge.set_health(BridgeHealth::Unknown);
                bridge.set_status_text(gettextrs::gettext("Managed through its bot chat"));
            }
        }
        imp.config.replace(config);

        // 4. Live state of managed bridges.
        let managed: Vec<Bridge> = imp
            .list()
            .iter::<Bridge>()
            .flatten()
            // Beeper bridges were just loaded during discovery.
            .filter(|b| b.is_managed() && b.beeper_name().is_none())
            .collect();
        for bridge in managed {
            self.reload_bridge(&bridge).await;
        }

        // Chats with the bots just found move to the Bridges section, and a
        // chat that a bridge of the account says is one to one becomes one
        // now that the account's bridges are known. What such a bridge takes
        // away from the room's power levels starts to count too.
        for room in session.room_list().iter::<crate::session::Room>().flatten() {
            if room.is_bridged() {
                room.refresh_direct();
                room.permissions().refresh_bridge_limits();
            }
            room.refresh_category();
        }

        imp.set_loading(false);
    }

    /// Reload one managed bridge's `whoami`.
    pub(crate) async fn reload_bridge(&self, bridge: &Bridge) {
        let Some(session) = self.session() else {
            return;
        };
        let Some(client) = self.provisioning_client(bridge).await else {
            return;
        };
        bridge.set_is_loading(true);
        let handle = spawn_tokio!(async move { client.whoami().await });
        match handle.await.expect("task was not aborted") {
            Ok(whoami) => bridge.apply_whoami(&session, &whoami),
            Err(error) => {
                warn!(bot = %bridge.bot_id(), "Could not load bridge state: {error}");
                bridge.set_health(BridgeHealth::Error);
                bridge.set_status_text(user_facing_error(&error));
            }
        }
        bridge.set_is_loading(false);
    }

    /// On a Beeper account, add the account's bridges, and return their bots.
    ///
    /// Beeper's account API lists the bridges by name; each one's bot and
    /// logins come from its provisioning API, which Beeper's homeserver
    /// proxies at `/_matrix/client/unstable/com.beeper.bridge/{name}`.
    ///
    /// The bots are remembered on this device, so that the account's bridges
    /// are known while offline or while one of them doesn't answer. Such a
    /// bridge is listed as unavailable.
    async fn discover_beeper_bridges(&self, session: &Session) -> Vec<OwnedUserId> {
        let client = session.client();
        let is_beeper = client
            .homeserver()
            .host_str()
            .is_some_and(mandelbrot_bridges::beeper::is_beeper_server_host);
        if !is_beeper {
            self.set_beeper_account(None, false);
            return Vec::new();
        }

        // What an earlier run learned counts before anything is asked.
        let saved = load_bridge_bots(client.clone()).await;
        for (name, bot_id) in &saved {
            let bridge = self.get_or_add(bot_id);
            bridge.set_beeper_name(Some(name.clone()));
        }
        let saved_bots = || saved.values().cloned().collect();

        let Some(access_token) = client.access_token() else {
            return saved_bots();
        };
        let homeserver = client.homeserver();
        let user_id = session.user_id().clone();
        let handle = spawn_tokio!(async move {
            let api = mandelbrot_bridges::beeper::BeeperClient::new(
                http_client(),
                mandelbrot_bridges::beeper::DEFAULT_DOMAIN,
            )?;
            let whoami = api.whoami(&access_token).await?;
            // Ask every bridge at once, each with a short timeout, so a
            // stopped self-hosted bridge doesn't hold up the others.
            let requests = whoami.user.bridges.iter().map(|(name, info)| {
                let version = info.version.clone().unwrap_or_default();
                let provisioning = ProvisioningClient::beeper(
                    http_client(),
                    &homeserver,
                    name,
                    &user_id,
                    access_token.clone(),
                );
                let name = name.clone();
                async move {
                    let result = match provisioning {
                        Ok(client) => {
                            tokio::time::timeout(Duration::from_secs(15), client.whoami()).await
                        }
                        Err(error) => Ok(Err(error)),
                    };
                    let answer = match result {
                        Ok(Ok(bridge_whoami)) => Some(bridge_whoami),
                        Ok(Err(error)) => {
                            warn!(bridge = %name, "Could not reach Beeper bridge: {error}");
                            None
                        }
                        Err(_) => {
                            warn!(bridge = %name, "Beeper bridge did not answer in time");
                            None
                        }
                    };
                    (name, version, answer)
                }
            });
            let listed = futures_util::future::join_all(requests).await;
            Ok::<_, mandelbrot_bridges::Error>((listed, whoami.user_info))
        });

        let (listed, user_info) = match handle.await.expect("task was not aborted") {
            Ok(result) => result,
            Err(error) => {
                warn!("Could not list the Beeper account's bridges: {error}");
                for bot_id in saved.values() {
                    if let Some(bridge) = self.bridge(bot_id) {
                        set_unavailable(&bridge);
                    }
                }
                return saved_bots();
            }
        };
        self.set_beeper_account(
            user_info.support_room_id.map(|id| id.to_string()),
            user_info.bridge_changes_locked,
        );

        let bots = mandelbrot_bridges::beeper::bridge_bots(
            &saved,
            listed.iter().map(|(name, _, answer)| {
                let bot_id = answer.as_ref().map(|whoami| whoami.bridge_bot.clone());
                (name.as_str(), bot_id)
            }),
        );
        self.remove_placeholders();
        for (name, version, answer) in listed {
            let bridge = if let Some(bot_id) = bots.get(&name) {
                self.get_or_add(bot_id)
            } else {
                let Some(bridge) = Bridge::placeholder(&name) else {
                    continue;
                };
                self.imp().list().append(&bridge);
                bridge
            };
            bridge.set_beeper_name(Some(name));
            bridge.set_version(version);
            match answer {
                Some(whoami) => bridge.apply_whoami(session, &whoami),
                None => set_unavailable(&bridge),
            }
        }

        if bots != saved {
            save_bridge_bots(client, bots.clone()).await;
        }
        // The stand-ins count as Beeper's, so that nothing else is made of
        // them.
        let placeholders = self
            .imp()
            .list()
            .iter::<Bridge>()
            .flatten()
            .filter(Bridge::is_placeholder)
            .map(|bridge| bridge.bot_id().clone())
            .collect::<Vec<_>>();
        bots.into_values().chain(placeholders).collect()
    }

    /// Remove the bridges that stand in for ones whose bot is not known.
    fn remove_placeholders(&self) {
        let list = self.imp().list();
        for position in (0..list.n_items()).rev() {
            if list
                .item(position)
                .and_downcast::<Bridge>()
                .is_some_and(|bridge| bridge.is_placeholder())
            {
                list.remove(position);
            }
        }
    }

    /// Remember the support room and the lock of a Beeper account.
    fn set_beeper_account(&self, support_room: Option<String>, locked: bool) {
        let imp = self.imp();
        if *imp.beeper_support_room.borrow() != support_room {
            imp.beeper_support_room.replace(support_room);
            self.notify_beeper_support_room();
        }
        if imp.changes_locked.get() != locked {
            imp.changes_locked.set(locked);
            self.notify_changes_locked();
        }
    }

    /// A provisioning client for `bridge`: through Beeper's homeserver for a
    /// Beeper bridge, otherwise its configured address with a fresh `OpenID`
    /// token.
    pub(crate) async fn provisioning_client(&self, bridge: &Bridge) -> Option<ProvisioningClient> {
        let session = self.session()?;
        if let Some(name) = bridge.beeper_name() {
            let client = session.client();
            let access_token = client.access_token()?;
            return ProvisioningClient::beeper(
                http_client(),
                &client.homeserver(),
                &name,
                session.user_id(),
                access_token,
            )
            .inspect_err(|error| warn!("Could not set up the Beeper bridge client: {error}"))
            .ok();
        }
        let url = bridge.provisioning_url()?;

        // A bridge at the homeserver's own address (behind its reverse
        // proxy) gets the access token, which that address already sees. So
        // does a bridge the user chose to trust with it, for a homeserver
        // the bridge can't reach over federation (a LAN-only one), where
        // OpenID tokens can't be checked. Any other bridge, including another
        // port on the homeserver's host, only ever gets OpenID tokens.
        let client = session.client();
        if let Some(access_token) = client.access_token() {
            let access_token_client =
                if ProvisioningClient::is_same_origin(&url, &client.homeserver()) {
                    Some(ProvisioningClient::same_origin(
                        http_client(),
                        &url,
                        &client.homeserver(),
                        session.user_id(),
                        access_token,
                    ))
                } else if self.trusts_with_access_token(bridge.bot_id()) {
                    Some(ProvisioningClient::with_access_token(
                        http_client(),
                        &url,
                        session.user_id(),
                        access_token,
                    ))
                } else {
                    None
                };
            if let Some(result) = access_token_client {
                return result
                    .inspect_err(|error| warn!("Could not set up the bridge client: {error}"))
                    .ok();
            }
        }

        let token = match self.openid_token().await {
            Ok(token) => token,
            Err(error) => {
                warn!("Could not get an OpenID token for the bridge: {error}");
                bridge.set_health(BridgeHealth::Error);
                bridge.set_status_text(gettextrs::gettext("Could not authenticate to the bridge"));
                return None;
            }
        };
        match ProvisioningClient::new(http_client(), &url, session.user_id(), token) {
            Ok(client) => Some(client),
            Err(error) => {
                bridge.set_health(BridgeHealth::Error);
                bridge.set_status_text(user_facing_error(&error));
                None
            }
        }
    }

    /// An `OpenID` token for the session's user, cached until shortly before it
    /// expires.
    async fn openid_token(&self) -> Result<String, matrix_sdk::Error> {
        if let Some(cached) = self.imp().openid.borrow().as_ref()
            && cached.valid_until > Instant::now()
        {
            return Ok(cached.token.clone());
        }
        let session = self.session().expect("session is alive");
        let client = session.client();
        let user_id = session.user_id().clone();
        let handle = spawn_tokio!(async move {
            client
                .send(request_openid_token::v3::Request::new(user_id))
                .await
        });
        let response = handle.await.expect("task was not aborted")?;
        // Keep a margin so a token never expires mid-login.
        let lifetime = response.expires_in.saturating_sub(Duration::from_secs(60));
        let token = response.access_token;
        self.imp().openid.replace(Some(CachedToken {
            token: token.clone(),
            valid_until: Instant::now() + lifetime,
        }));
        Ok(token)
    }

    /// Read the configuration from the account data store.
    async fn load_config(&self) -> BridgesConfig {
        let Some(session) = self.session() else {
            return BridgesConfig::default();
        };
        let client = session.client();
        let handle = spawn_tokio!(async move {
            client
                .account()
                .account_data_raw(GlobalAccountDataEventType::from(CONFIG_EVENT_TYPE))
                .await
        });
        match handle.await.expect("task was not aborted") {
            Ok(Some(raw)) => serde_json::from_str::<BridgesConfig>(raw.json().get())
                .inspect_err(|error| warn!("Invalid bridge configuration: {error}"))
                .unwrap_or_default(),
            Ok(None) => BridgesConfig::default(),
            Err(error) => {
                warn!("Could not load bridge configuration: {error}");
                BridgesConfig::default()
            }
        }
    }

    /// Whether the user chose to send the bridge with `bot_id` their access
    /// token.
    pub(crate) fn trusts_with_access_token(&self, bot_id: &UserId) -> bool {
        self.imp()
            .config
            .borrow()
            .bridges
            .get(bot_id)
            .is_some_and(|config| config.access_token)
    }

    /// Set (or clear) the provisioning URL of the bridge with `bot_id`, and
    /// whether to send it the access token, saving both to account data. The
    /// URL is validated first.
    pub(crate) async fn configure(
        &self,
        bot_id: &UserId,
        provisioning_url: Option<&str>,
        access_token: bool,
    ) -> Result<(), String> {
        let Some(session) = self.session() else {
            return Err(String::new());
        };
        let url = match provisioning_url.map(str::trim).filter(|u| !u.is_empty()) {
            Some(url) => Some(
                mandelbrot_bridges::endpoint::validate(url)
                    .map_err(|error| user_facing_error(&error))?
                    .to_string(),
            ),
            None => None,
        };

        let mut config = self.load_config().await;
        let entry = config.bridges.entry(bot_id.to_owned()).or_default();
        entry.provisioning_url.clone_from(&url);
        // Without an address there is nothing to send the token to.
        entry.access_token = access_token && url.is_some();
        let raw: Raw<AnyGlobalAccountDataEventContent> = Raw::new(&config)
            .map_err(|e| e.to_string())?
            .cast_unchecked();

        let client = session.client();
        let handle = spawn_tokio!(async move {
            client
                .account()
                .set_account_data_raw(GlobalAccountDataEventType::from(CONFIG_EVENT_TYPE), raw)
                .await
        });
        handle
            .await
            .expect("task was not aborted")
            .map_err(|error| error.to_string())?;
        debug!(bot = %bot_id, "Saved bridge configuration");

        let bridge = self.get_or_add(bot_id);
        bridge.set_provisioning_url(url);
        self.imp().config.replace(config);
        if bridge.is_managed() {
            self.reload_bridge(&bridge).await;
        }
        Ok(())
    }
}

/// Wait for the room a bridge just created for us, accept its invite and
/// return it.
pub(crate) async fn join_bridged_room(
    session: &Session,
    room_id: &ruma::RoomId,
) -> Result<crate::session::Room, String> {
    use crate::session::{RoomCategory, TargetRoomCategory};

    // The bridge creates the room and invites us; wait for it.
    let Some(room) = session
        .room_list()
        .get_wait(room_id, Some(Duration::from_secs(30)))
        .await
    else {
        return Err(gettextrs::gettext("The new chat did not arrive yet"));
    };
    // We asked for this chat: accept the invite right away.
    if room.category() == RoomCategory::Invited
        && let Err(error) = room.change_category(TargetRoomCategory::Normal).await
    {
        warn!("Could not join the bridged chat: {error}");
    }
    Ok(room)
}

/// A short message for an error from a bridge, for the UI.
pub(crate) fn user_facing_error(error: &mandelbrot_bridges::Error) -> String {
    use gettextrs::gettext;
    use mandelbrot_bridges::{Error, provisioning::errcode};

    match error {
        Error::InvalidEndpoint(reason) => {
            crate::gettext_f("Invalid address: {reason}", &[("reason", reason)])
        }
        Error::Http(_) => gettext("Could not reach the bridge"),
        Error::Decode(_) => gettext("The bridge sent an unexpected response"),
        // Beeper's homeserver answers 410 for a bridge that isn't running
        // (e.g. a stopped self-hosted one); proxies answer 502.
        Error::Api(api) if matches!(api.status, 410 | 502) => gettext("The bridge is not running"),
        Error::Api(api) => match api.errcode.as_deref() {
            Some(errcode::TOO_MANY_LOGINS) => {
                gettext("You already have the maximum number of accounts on this bridge")
            }
            Some(errcode::LOGIN_LOST) => {
                gettext("The bridge restarted during the login. Start again.")
            }
            Some("M_FORBIDDEN")
                if api
                    .message
                    .as_deref()
                    .is_some_and(|m| m.contains("matrix auth is disabled")) =>
            {
                gettext(
                    "The bridge does not accept Matrix accounts for provisioning. Set \
                     “provisioning.allow_matrix_auth: true” in its configuration, or use the \
                     bot chat.",
                )
            }
            Some("M_FORBIDDEN") => gettext("You are not allowed to use this bridge"),
            Some("M_UNKNOWN_TOKEN") => gettext("The bridge rejected the sign-in token"),
            _ => api
                .message
                .clone()
                .unwrap_or_else(|| gettext("The bridge returned an error")),
        },
    }
}
