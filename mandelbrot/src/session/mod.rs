use std::sync::Arc;

use futures_util::lock::Mutex;
use gettextrs::gettext;
use gtk::{gio, glib, glib::clone, prelude::*, subclass::prelude::*};
use matrix_sdk::Client;
use matrix_sdk_ui::{
    room_list_service,
    sync_service::{self, SyncService},
};
use ruma::{api::error::ErrorKind, presence::PresenceState};
use tokio::task::AbortHandle;
use tracing::{debug, error};

mod bridge_bot_flags;
// TODO: Remove the allow when the call UI is mounted in the room view and
// uses the join/leave API.
pub(crate) mod bridges;
#[allow(dead_code)]
mod call;
mod global_account_data;
mod ignored_users;
mod lifecycle;
mod live_location;
mod notifications;
#[cfg(test)]
mod offline_start_tests;
mod presence;
#[cfg(test)]
pub(crate) mod presence_sharing_tests;
mod profile;
mod recovery_screen;
mod remote;
mod room;
mod room_list;
mod security;
mod session_settings;
mod sidebar_data;
mod space_hierarchy;
mod storage;
mod sync;
mod url_previews;
mod user;
mod user_sessions_list;
mod verification;

use self::bridge_bot_flags::BridgeBotFlags;
#[cfg(test)]
pub(crate) use self::notifications::SessionBus;
#[cfg(test)]
pub(crate) use self::presence_sharing_tests::client as recorded_client_for_tests;
#[cfg(test)]
pub(crate) use self::room::pinned_events_tests;
pub(crate) use self::{
    bridges::{Bridge, BridgeHealth, BridgeLogin, BridgeManager},
    call::*,
    global_account_data::*,
    ignored_users::*,
    live_location::*,
    notifications::*,
    presence::{LastActive, Presence},
    recovery_screen::*,
    remote::*,
    room::*,
    room_list::*,
    security::*,
    session_settings::*,
    sidebar_data::*,
    space_hierarchy::*,
    storage::{
        MEDIA_CACHE_LIMIT_CHOICES_MIB, choice_index as media_cache_limit_choice_index,
        choice_limit as media_cache_limit_choice_mib,
    },
    url_previews::*,
    user::*,
    user_sessions_list::*,
    verification::*,
};
use crate::{
    Application,
    components::AvatarData,
    prelude::*,
    secret::StoredSession,
    session_list::{SessionInfo, SessionInfoImpl},
    spawn, spawn_tokio,
    utils::{
        TokioDrop,
        matrix::{self, ClientSetupError},
    },
};

/// The number of consecutive missed synchronizations before the session is
/// marked as offline.
///
/// Note that this is set to `2`, but the count begins at `0` so this would
/// match the third missed synchronization.
const MISSED_SYNC_OFFLINE_COUNT: usize = 2;
/// The delays in seconds to wait for when a sync fails, depending on the number
/// of missed attempts.
const MISSED_SYNC_DELAYS: &[u64] = &[1, 5, 10, 20, 30];

/// The state of the session.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, glib::Enum)]
#[repr(i32)]
#[enum_type(name = "SessionState")]
pub enum SessionState {
    LoggedOut = -1,
    #[default]
    Init = 0,
    InitialSync = 1,
    Ready = 2,
}

/// The method used to synchronize this session with the homeserver.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum SyncMode {
    /// Support for simplified sliding sync was not determined yet.
    #[default]
    Unknown,
    /// Simplified sliding sync (MSC4186), via the SDK's `SyncService`.
    SlidingSync,
    /// Classic sync, via the `/sync` endpoint.
    Classic,
}

/// Wrapper around [`SyncService`] that implements `Debug`.
struct SyncServiceWrapper(Arc<SyncService>);

impl std::fmt::Debug for SyncServiceWrapper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncService").finish_non_exhaustive()
    }
}

/// Whether the given sync service error means that the homeserver does not
/// support simplified sliding sync.
fn is_sliding_sync_unsupported_error(error: &sync_service::Error) -> bool {
    let (sync_service::Error::RoomList(room_list_service::Error::SlidingSync(sdk_error))
    | sync_service::Error::EncryptionSync(
        matrix_sdk_ui::encryption_sync_service::Error::SlidingSync(sdk_error),
    )) = error
    else {
        return false;
    };

    if matches!(
        sdk_error.client_api_error_kind(),
        Some(ErrorKind::Unrecognized)
    ) {
        return true;
    }

    // Some homeservers or reverse proxies reply with a plain 404 instead.
    sdk_error
        .as_client_api_error()
        .is_some_and(|error| error.status_code.as_u16() == 404)
}

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};

    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::Session)]
    pub struct Session {
        /// The Matrix client for this session.
        client: OnceCell<TokioDrop<Client>>,
        /// The list model of the sidebar.
        #[property(get = Self::sidebar_list_model)]
        sidebar_list_model: OnceCell<SidebarListModel>,
        /// The user of this session.
        #[property(get = Self::user)]
        user: OnceCell<User>,
        /// The current state of the session.
        #[property(get, builder(SessionState::default()))]
        pub(super) state: Cell<SessionState>,
        /// Whether this session has a connection to the homeserver.
        #[property(get)]
        pub(super) is_homeserver_reachable: Cell<bool>,
        /// Whether this session is synchronized with the homeserver.
        #[property(get)]
        pub(super) is_offline: Cell<bool>,
        /// Whether rooms were restored from the store when this session was
        /// prepared.
        pub(super) has_cached_rooms: Cell<bool>,
        /// Whether a sync succeeded since this session was prepared.
        pub(super) has_synced: Cell<bool>,
        /// The current settings for this session.
        #[property(get, construct_only)]
        pub(super) settings: OnceCell<SessionSettings>,
        /// The settings in the global account data for this session.
        #[property(get = Self::global_account_data_owned)]
        global_account_data: OnceCell<GlobalAccountData>,
        /// The notifications API for this session.
        #[property(get)]
        pub(super) notifications: Notifications,
        /// The native calls API for this session.
        #[property(get)]
        call_manager: CallManager,
        /// The live locations that we share.
        #[property(get)]
        live_location: LiveLocationManager,
        /// The ignored users API for this session.
        #[property(get)]
        ignored_users: IgnoredUsers,
        /// The list of sessions for this session's user.
        #[property(get)]
        user_sessions: UserSessionsList,
        /// Information about security for this session.
        #[property(get)]
        pub(super) security: SessionSecurity,
        /// The bridges of this session, created on first use.
        pub(super) bridges: OnceCell<BridgeManager>,
        /// A pending refresh of the rooms' bridge state, after rooms were
        /// added.
        pub(super) bridge_state_refresh: RefCell<Option<glib::SourceId>>,
        /// The task following bridge state changes with sliding sync.
        pub(super) bridge_state_follower: RefCell<Option<super::sync::AbortOnDrop>>,
        /// The cache for remote data.
        remote_cache: OnceCell<RemoteCache>,
        /// The bridge bot flags of the members of direct chats.
        pub(super) bridge_bot_flags: Arc<BridgeBotFlags>,
        /// The previews of links that the homeserver made.
        pub(super) url_previews: UrlPreviews,
        pub(super) session_changes_handle: RefCell<Option<AbortHandle>>,
        pub(super) sync_handle: RefCell<Option<AbortHandle>>,
        /// The method used to synchronize this session with the homeserver.
        pub(super) sync_mode: Cell<SyncMode>,
        /// The sync service, when simplified sliding sync is used.
        pub(super) sync_service: RefCell<Option<TokioDrop<SyncServiceWrapper>>>,
        pub(super) sync_service_state_handle: RefCell<Option<AbortHandle>>,
        pub(super) room_list_entries_handle: RefCell<Option<AbortHandle>>,
        pub(super) room_updates_handle: RefCell<Option<AbortHandle>>,
        network_monitor_handler_id: RefCell<Option<glib::SignalHandlerId>>,
        pub(super) homeserver_reachable_lock: Mutex<()>,
        pub(super) homeserver_reachable_source: RefCell<Option<glib::SourceId>>,
        /// The number of missed synchronizations in a row.
        ///
        /// Capped at `MISSED_SYNC_DELAYS.len() - 1`.
        pub(super) missed_sync_count: Cell<usize>,
        /// Keeps the requests that set the user's presence in order.
        pub(super) presence_lock: Mutex<()>,
        /// The timer that renews the user's online status.
        pub(super) presence_renewal_source: RefCell<Option<glib::SourceId>>,
        /// A shorter interval between renewals, for tests.
        #[cfg(test)]
        pub(super) presence_renewal_interval: Cell<Option<std::time::Duration>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Session {
        const NAME: &'static str = "Session";
        type Type = super::Session;
        type ParentType = SessionInfo;
    }

    #[glib::derived_properties]
    impl ObjectImpl for Session {
        fn dispose(&self) {
            // Needs to be disconnected or else it may restart the sync
            if let Some(handler_id) = self.network_monitor_handler_id.take() {
                gio::NetworkMonitor::default().disconnect(handler_id);
            }

            if let Some(source) = self.homeserver_reachable_source.take() {
                source.remove();
            }

            if let Some(handle) = self.session_changes_handle.take() {
                handle.abort();
            }

            if let Some(handle) = self.sync_handle.take() {
                handle.abort();
            }

            self.live_location.clear();
            self.stop_presence_renewal();
            self.stop_sliding_sync();
        }
    }

    impl SessionInfoImpl for Session {
        fn avatar_data(&self) -> AvatarData {
            self.user().avatar_data().clone()
        }
    }

    impl Session {
        /// Set the Matrix client for this session.
        pub(super) fn set_client(&self, client: Client) {
            self.client
                .set(TokioDrop::new(client))
                .expect("client should be uninitialized");

            let obj = self.obj();

            self.ignored_users.set_session(Some(obj.clone()));
            self.notifications.set_session(Some(obj.clone()));
            self.call_manager.set_session(Some(obj.clone()));
            self.user_sessions.init(&obj, obj.user_id().clone());

            self.watch_presence_sharing();

            let monitor = gio::NetworkMonitor::default();
            let handler_id = monitor.connect_network_changed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_, _| {
                    spawn!(async move {
                        imp.update_homeserver_reachable().await;
                    });
                }
            ));
            self.network_monitor_handler_id.replace(Some(handler_id));
        }

        /// Tell the homeserver when the user changes whether they share their
        /// presence.
        fn watch_presence_sharing(&self) {
            self.obj()
                .settings()
                .connect_share_presence_enabled_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.apply_presence_sharing();
                    }
                ));
        }

        /// Set the Matrix client for this session, and only initialize the
        /// notifications with it.
        ///
        /// The list of user sessions needs a running `Application`.
        #[cfg(test)]
        pub(super) fn set_client_for_tests(&self, client: Client) {
            self.client
                .set(TokioDrop::new(client))
                .expect("client should be uninitialized");
            self.notifications.set_session(Some(self.obj().clone()));
            self.watch_presence_sharing();
        }

        /// The Matrix client for this session.
        pub(super) fn client(&self) -> &Client {
            self.client.get().expect("client should be initialized")
        }

        /// The list model of the sidebar.
        fn sidebar_list_model(&self) -> SidebarListModel {
            self.sidebar_list_model
                .get_or_init(|| {
                    let obj = self.obj();
                    let item_list =
                        SidebarItemList::new(&RoomList::new(&obj), &VerificationList::new(&obj));
                    SidebarListModel::new(&item_list)
                })
                .clone()
        }

        /// The room list of this session.
        pub(super) fn room_list(&self) -> RoomList {
            self.sidebar_list_model().item_list().room_list()
        }

        /// The verification list of this session.
        pub(super) fn verification_list(&self) -> VerificationList {
            self.sidebar_list_model().item_list().verification_list()
        }

        /// The user of the session.
        pub(super) fn user(&self) -> User {
            self.user
                .get_or_init(|| {
                    let obj = self.obj();
                    User::new(&obj, obj.info().user_id.clone())
                })
                .clone()
        }

        /// Set the current state of the session.
        pub(super) fn set_state(&self, state: SessionState) {
            let old_state = self.state.get();

            if old_state == SessionState::LoggedOut || old_state == state {
                // The session should be dismissed when it has been logged out, so
                // we do not accept anymore state changes.
                return;
            }

            if state == SessionState::LoggedOut {
                // The session list drops this session now, so the application
                // does not reach its calls anymore when it shuts down.
                self.call_manager.close_inhibitor();
                self.live_location.clear();
            }

            self.state.set(state);
            if state == SessionState::LoggedOut {
                self.stop_presence_renewal();
            }
            self.obj().notify_state();
        }

        /// The settings stored in the global account data for this session.
        pub(super) fn global_account_data(&self) -> &GlobalAccountData {
            self.global_account_data
                .get_or_init(|| GlobalAccountData::new(&self.obj()))
        }

        /// The owned settings stored in the global account data for this
        /// session.
        fn global_account_data_owned(&self) -> GlobalAccountData {
            self.global_account_data().clone()
        }

        /// The cache for remote data.
        pub(super) fn remote_cache(&self) -> &RemoteCache {
            self.remote_cache
                .get_or_init(|| RemoteCache::new(self.obj().clone()))
        }
    }
}

glib::wrapper! {
    /// A Matrix user session.
    pub struct Session(ObjectSubclass<imp::Session>)
        @extends SessionInfo;
}

impl Session {
    /// Construct an existing session.
    pub(crate) async fn new(
        stored_session: StoredSession,
        settings: SessionSettings,
    ) -> Result<Self, ClientSetupError> {
        let tokens = stored_session
            .load_tokens()
            .await
            .ok_or(ClientSetupError::NoSessionTokens)?;

        let stored_session_clone = stored_session.clone();
        let media_cache_limit_mib = settings.media_cache_limit_mib();
        let own_presence = presence::shared_state(settings.share_presence_enabled());
        let client = spawn_tokio!(async move {
            let client = matrix::client_with_stored_session(stored_session_clone, tokens).await?;

            set_up_client(&client, own_presence, media_cache_limit_mib).await?;

            Ok::<_, ClientSetupError>(client)
        })
        .await
        .expect("task was not aborted")?;

        let obj = glib::Object::builder::<Self>()
            .property("info", stored_session)
            .property("settings", settings)
            .build();
        obj.imp().set_client(client);

        Ok(obj)
    }

    /// Create a new session from the session of the given Matrix client.
    pub(crate) async fn create(client: &Client) -> Result<Self, ClientSetupError> {
        let stored_session = StoredSession::new(client).await?;
        let settings = Application::default()
            .session_list()
            .settings()
            .get_or_create(&stored_session.id);

        Self::new(stored_session, settings).await
    }

    /// Finish initialization of this session.
    pub(crate) async fn prepare(&self) {
        self.imp().prepare().await;
    }

    /// The room list of this session.
    pub(crate) fn room_list(&self) -> RoomList {
        self.imp().room_list()
    }

    /// The verification list of this session.
    pub(crate) fn verification_list(&self) -> VerificationList {
        self.imp().verification_list()
    }

    /// The Matrix client.
    pub(crate) fn client(&self) -> Client {
        self.imp().client().clone()
    }

    /// The sliding sync service, if active.
    pub(crate) fn sync_service(&self) -> Option<Arc<SyncService>> {
        self.imp()
            .sync_service
            .borrow()
            .as_ref()
            .map(|wrapper| wrapper.0.clone())
    }

    /// The bridges of this session.
    pub(crate) fn bridges(&self) -> BridgeManager {
        self.imp()
            .bridges
            .get_or_init(|| BridgeManager::new(self))
            .clone()
    }

    /// The bridge bot flags of the members of direct chats.
    fn bridge_bot_flags(&self) -> Arc<BridgeBotFlags> {
        self.imp().bridge_bot_flags.clone()
    }

    /// The cache for remote data.
    pub(crate) fn remote_cache(&self) -> &RemoteCache {
        self.imp().remote_cache()
    }

    /// Log out of this session.
    pub(crate) async fn log_out(&self) -> Result<(), String> {
        debug!(
            session = self.session_id(),
            "The session is about to be logged out"
        );

        // While the access token is still valid (#3175).
        let app = Application::default();
        crate::unified_push::lifecycle::disable(
            app.dbus_connection().as_ref(),
            app.push_registrations(),
            &self.client(),
            self.session_id(),
        )
        .await;

        // While the access token is still valid.
        self.live_location().stop_all().await;

        let client = self.client();
        let handle = spawn_tokio!(async move { client.logout().await });

        match handle.await.expect("task was not aborted") {
            Ok(()) => {
                self.imp().clean_up().await;
                Ok(())
            }
            Err(error) => {
                error!(
                    session = self.session_id(),
                    "Could not log the session out: {error}"
                );
                Err(gettext("Could not log the session out"))
            }
        }
    }

    /// Clean up this session after it was logged out.
    ///
    /// This should only be called if the session has been logged out without
    /// calling `Session::log_out`.
    pub(crate) async fn clean_up(&self) {
        self.imp().clean_up().await;
    }

    /// Connect to the signal emitted when this session is logged out.
    pub(crate) fn connect_logged_out<F: Fn(&Self) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_state_notify(move |obj| {
            if obj.state() == SessionState::LoggedOut {
                f(obj);
            }
        })
    }

    /// Connect to the signal emitted when this session is ready.
    pub(crate) fn connect_ready<F: Fn(&Self) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_state_notify(move |obj| {
            if obj.state() == SessionState::Ready {
                f(obj);
            }
        })
    }
}

/// Configure a restored client, before anything syncs with it.
async fn set_up_client(
    client: &Client,
    own_presence: PresenceState,
    media_cache_limit_mib: u32,
) -> Result<(), ClientSetupError> {
    // The SDK defaults to online.
    client.set_presence(own_presence, None, false).await?;

    // Make sure that we use the proper retention policy.
    let media = client.media();
    let used_media_retention_policy = media.media_retention_policy().await?;
    let wanted_media_retention_policy = storage::media_retention_policy(media_cache_limit_mib);

    if used_media_retention_policy != wanted_media_retention_policy {
        media
            .set_media_retention_policy(wanted_media_retention_policy)
            .await?;
    }

    Ok(())
}

#[cfg(test)]
impl Session {
    /// Construct a session without a Matrix client, for tests that only need
    /// its state.
    pub(crate) fn new_for_tests() -> Self {
        let info = StoredSession {
            homeserver: url::Url::parse("https://matrix.example").expect("URL is valid"),
            user_id: ruma::owned_user_id!("@user:matrix.example"),
            device_id: ruma::owned_device_id!("DEVICE"),
            id: "test".to_owned(),
            client_id: None,
            passphrase: String::new().into(),
        };

        glib::Object::builder()
            .property("info", info)
            .property("settings", SessionSettings::new("test"))
            .build()
    }

    /// Construct a session with the given Matrix client, for tests of the
    /// notifications.
    pub(crate) fn with_client_for_tests(client: Client) -> Self {
        let obj = Self::new_for_tests();
        obj.imp().set_client_for_tests(client);
        obj
    }

    /// Change the state of this session as the first sync does.
    pub(crate) fn set_ready_for_tests(&self) {
        self.imp().set_state(SessionState::Ready);
    }

    /// Change the state of this session as a logout does, without the cleanup
    /// of its data.
    pub(crate) fn set_logged_out_for_tests(&self) {
        self.imp().set_state(SessionState::LoggedOut);
    }
}
