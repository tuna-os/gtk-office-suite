use std::collections::BTreeSet;

use gtk::{glib, prelude::*, subclass::prelude::*};
use indexmap::IndexSet;
use ruma::{OwnedRoomId, OwnedServerName, events::media_preview_config::MediaPreviews};
use serde::{Deserialize, Serialize};
use tracing::info;

use super::{SidebarSectionName, storage::DEFAULT_MEDIA_CACHE_LIMIT_MIB};
use crate::{Application, session_list::SessionListSettings};

/// The current version of the stored session settings.
const CURRENT_VERSION: u8 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct StoredSessionSettings {
    /// The version of the stored settings.
    #[serde(default)]
    pub(super) version: u8,

    /// Custom servers to explore.
    #[serde(default, skip_serializing_if = "IndexSet::is_empty")]
    explore_custom_servers: IndexSet<OwnedServerName>,

    /// The user's UnifiedPush distributor choice, even while push is off.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    unified_push_distributor: String,

    /// The user's UnifiedPush gateway choice, even while push is off.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    unified_push_gateway: String,

    /// Whether notifications are enabled for this session.
    #[serde(
        default = "ruma::serde::default_true",
        skip_serializing_if = "ruma::serde::is_true"
    )]
    notifications_enabled: bool,

    /// Whether public read receipts are enabled for this session.
    #[serde(
        default = "ruma::serde::default_true",
        skip_serializing_if = "ruma::serde::is_true"
    )]
    public_read_receipts_enabled: bool,

    /// Whether typing notifications are enabled for this session.
    #[serde(
        default = "ruma::serde::default_true",
        skip_serializing_if = "ruma::serde::is_true"
    )]
    typing_enabled: bool,

    /// Whether the user's online status is shared for this session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    share_presence_enabled: bool,

    /// Whether to ask the homeserver for previews of the links in unencrypted
    /// rooms.
    #[serde(
        default = "ruma::serde::default_true",
        skip_serializing_if = "ruma::serde::is_true"
    )]
    url_previews_enabled: bool,

    /// The limit of the media cache, in MiB.
    #[serde(
        default = "default_media_cache_limit_mib",
        skip_serializing_if = "is_default_media_cache_limit_mib"
    )]
    media_cache_limit_mib: u32,

    /// The sections that are expanded.
    #[serde(default)]
    sections_expanded: SectionsExpanded,

    /// The navigation path of the space selected in the sidebar, from a
    /// top-level space to the selected (sub)space.
    ///
    /// Empty when "Home" or a network filter is selected.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    space_path: Vec<OwnedRoomId>,

    /// The bridged network filter selected in the sidebar, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    network_filter: Option<String>,

    /// Which rooms display media previews for this session.
    ///
    /// Legacy setting from version 0 of the stored settings.
    #[serde(skip_serializing)]
    pub(super) media_previews_enabled: Option<MediaPreviewsSetting>,

    /// Whether to display avatars in invites.
    ///
    /// Legacy setting from version 0 of the stored settings.
    #[serde(skip_serializing)]
    pub(super) invite_avatars_enabled: Option<bool>,
}

fn default_media_cache_limit_mib() -> u32 {
    DEFAULT_MEDIA_CACHE_LIMIT_MIB
}

// serde's `skip_serializing_if` calls this with a reference, so it takes one
// of any type that compares with the limit rather than a `&u32`.
fn is_default_media_cache_limit_mib<T: PartialEq<u32>>(limit: &T) -> bool {
    *limit == DEFAULT_MEDIA_CACHE_LIMIT_MIB
}

impl Default for StoredSessionSettings {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            explore_custom_servers: Default::default(),
            unified_push_distributor: Default::default(),
            unified_push_gateway: Default::default(),
            notifications_enabled: true,
            public_read_receipts_enabled: true,
            typing_enabled: true,
            share_presence_enabled: false,
            url_previews_enabled: true,
            media_cache_limit_mib: DEFAULT_MEDIA_CACHE_LIMIT_MIB,
            sections_expanded: Default::default(),
            space_path: Default::default(),
            network_filter: Default::default(),
            media_previews_enabled: Default::default(),
            invite_avatars_enabled: Default::default(),
        }
    }
}

mod imp {
    use std::{
        cell::{OnceCell, RefCell},
        marker::PhantomData,
    };

    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::SessionSettings)]
    pub struct SessionSettings {
        /// The ID of the session these settings are for.
        #[property(get, construct_only)]
        session_id: OnceCell<String>,
        /// The stored settings.
        pub(super) stored_settings: RefCell<StoredSessionSettings>,
        /// Whether notifications are enabled for this session.
        #[property(get = Self::notifications_enabled, set = Self::set_notifications_enabled, explicit_notify, default = true)]
        notifications_enabled: PhantomData<bool>,
        /// Whether public read receipts are enabled for this session.
        #[property(get = Self::public_read_receipts_enabled, set = Self::set_public_read_receipts_enabled, explicit_notify, default = true)]
        public_read_receipts_enabled: PhantomData<bool>,
        /// Whether typing notifications are enabled for this session.
        #[property(get = Self::typing_enabled, set = Self::set_typing_enabled, explicit_notify, default = true)]
        typing_enabled: PhantomData<bool>,
        /// Whether the user's online status is shared for this session.
        #[property(get = Self::share_presence_enabled, set = Self::set_share_presence_enabled, explicit_notify)]
        share_presence_enabled: PhantomData<bool>,
        /// Whether to ask the homeserver for previews of the links in
        /// unencrypted rooms.
        #[property(get = Self::url_previews_enabled, set = Self::set_url_previews_enabled, explicit_notify, default = true)]
        url_previews_enabled: PhantomData<bool>,
        /// The limit of the media cache, in MiB.
        #[property(get = Self::media_cache_limit_mib, set = Self::set_media_cache_limit_mib, explicit_notify, default = DEFAULT_MEDIA_CACHE_LIMIT_MIB)]
        media_cache_limit_mib: PhantomData<u32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SessionSettings {
        const NAME: &'static str = "SessionSettings";
        type Type = super::SessionSettings;
    }

    #[glib::derived_properties]
    impl ObjectImpl for SessionSettings {}

    impl SessionSettings {
        /// Whether notifications are enabled for this session.
        fn notifications_enabled(&self) -> bool {
            self.stored_settings.borrow().notifications_enabled
        }

        /// Set whether notifications are enabled for this session.
        fn set_notifications_enabled(&self, enabled: bool) {
            if self.notifications_enabled() == enabled {
                return;
            }

            self.stored_settings.borrow_mut().notifications_enabled = enabled;
            session_list_settings().save();
            self.obj().notify_notifications_enabled();
        }

        /// Whether public read receipts are enabled for this session.
        fn public_read_receipts_enabled(&self) -> bool {
            self.stored_settings.borrow().public_read_receipts_enabled
        }

        /// Set whether public read receipts are enabled for this session.
        fn set_public_read_receipts_enabled(&self, enabled: bool) {
            if self.public_read_receipts_enabled() == enabled {
                return;
            }

            self.stored_settings
                .borrow_mut()
                .public_read_receipts_enabled = enabled;
            session_list_settings().save();
            self.obj().notify_public_read_receipts_enabled();
        }

        /// Whether typing notifications are enabled for this session.
        fn typing_enabled(&self) -> bool {
            self.stored_settings.borrow().typing_enabled
        }

        /// Set whether typing notifications are enabled for this session.
        fn set_typing_enabled(&self, enabled: bool) {
            if self.typing_enabled() == enabled {
                return;
            }

            self.stored_settings.borrow_mut().typing_enabled = enabled;
            session_list_settings().save();
            self.obj().notify_typing_enabled();
        }

        /// Whether the user's online status is shared for this session.
        fn share_presence_enabled(&self) -> bool {
            self.stored_settings.borrow().share_presence_enabled
        }

        /// Set whether the user's online status is shared for this session.
        fn set_share_presence_enabled(&self, enabled: bool) {
            if self.share_presence_enabled() == enabled {
                return;
            }

            self.stored_settings.borrow_mut().share_presence_enabled = enabled;
            session_list_settings().save();
            self.obj().notify_share_presence_enabled();
        }

        /// Whether to ask the homeserver for previews of the links in
        /// unencrypted rooms.
        fn url_previews_enabled(&self) -> bool {
            self.stored_settings.borrow().url_previews_enabled
        }

        /// Set whether to ask the homeserver for previews of the links in
        /// unencrypted rooms.
        fn set_url_previews_enabled(&self, enabled: bool) {
            if self.url_previews_enabled() == enabled {
                return;
            }

            self.stored_settings.borrow_mut().url_previews_enabled = enabled;
            session_list_settings().save();
            self.obj().notify_url_previews_enabled();
        }

        /// The limit of the media cache, in MiB.
        fn media_cache_limit_mib(&self) -> u32 {
            self.stored_settings.borrow().media_cache_limit_mib
        }

        /// Set the limit of the media cache, in MiB.
        fn set_media_cache_limit_mib(&self, limit: u32) {
            if self.media_cache_limit_mib() == limit {
                return;
            }

            self.stored_settings.borrow_mut().media_cache_limit_mib = limit;
            session_list_settings().save();
            self.obj().notify_media_cache_limit_mib();
        }

        /// Apply the migration of the stored settings from version 0 to version
        /// 1.
        pub(crate) fn apply_version_1_migration(&self) {
            {
                let mut stored_settings = self.stored_settings.borrow_mut();

                if stored_settings.version > 0 {
                    return;
                }

                info!(
                    session = self.obj().session_id(),
                    "Migrating store session to version 1"
                );

                stored_settings.media_previews_enabled.take();
                stored_settings.invite_avatars_enabled.take();
                stored_settings.version = 1;
            }

            session_list_settings().save();
        }
    }
}

glib::wrapper! {
    /// The settings of a [`Session`](super::Session).
    pub struct SessionSettings(ObjectSubclass<imp::SessionSettings>);
}

impl SessionSettings {
    /// Create a new `SessionSettings` for the given session ID.
    pub(crate) fn new(session_id: &str) -> Self {
        glib::Object::builder()
            .property("session-id", session_id)
            .build()
    }

    /// Restore existing `SessionSettings` with the given session ID and stored
    /// settings.
    pub(crate) fn restore(session_id: &str, stored_settings: StoredSessionSettings) -> Self {
        let obj = Self::new(session_id);
        *obj.imp().stored_settings.borrow_mut() = stored_settings;
        obj
    }

    /// Set whether to ask the homeserver for previews of links, without
    /// saving it: the tests have no application.
    #[cfg(test)]
    pub(crate) fn set_url_previews_enabled_for_tests(&self, enabled: bool) {
        self.imp().stored_settings.borrow_mut().url_previews_enabled = enabled;
        self.notify_url_previews_enabled();
    }

    /// Set whether the user's online status is shared, without saving it: the
    /// tests have no application.
    #[cfg(test)]
    pub(crate) fn set_share_presence_enabled_for_tests(&self, enabled: bool) {
        self.imp()
            .stored_settings
            .borrow_mut()
            .share_presence_enabled = enabled;
        self.notify_share_presence_enabled();
    }

    /// The stored settings.
    pub(crate) fn stored_settings(&self) -> StoredSessionSettings {
        self.imp().stored_settings.borrow().clone()
    }

    /// Apply the migration of the stored settings from version 0 to version 1.
    pub(crate) fn apply_version_1_migration(&self) {
        self.imp().apply_version_1_migration();
    }

    /// Delete the settings from the application settings.
    pub(crate) fn delete(&self) {
        session_list_settings().remove(&self.session_id());
    }

    /// Custom servers to explore.
    pub(crate) fn explore_custom_servers(&self) -> IndexSet<OwnedServerName> {
        self.imp()
            .stored_settings
            .borrow()
            .explore_custom_servers
            .clone()
    }

    /// Set the custom servers to explore.
    pub(crate) fn set_explore_custom_servers(&self, servers: IndexSet<OwnedServerName>) {
        if self.explore_custom_servers() == servers {
            return;
        }

        self.imp()
            .stored_settings
            .borrow_mut()
            .explore_custom_servers = servers;
        session_list_settings().save();
    }

    /// The saved UnifiedPush distributor and gateway choices.
    pub(crate) fn unified_push_settings(&self) -> (String, String) {
        let settings = self.imp().stored_settings.borrow();
        (
            settings.unified_push_distributor.clone(),
            settings.unified_push_gateway.clone(),
        )
    }

    /// Save the UnifiedPush distributor and gateway choices.
    pub(crate) fn set_unified_push_settings(&self, distributor: String, gateway: String) {
        let mut settings = self.imp().stored_settings.borrow_mut();
        if settings.unified_push_distributor == distributor
            && settings.unified_push_gateway == gateway
        {
            return;
        }

        settings.unified_push_distributor = distributor;
        settings.unified_push_gateway = gateway;
        drop(settings);
        session_list_settings().save();
    }

    /// Whether the section with the given name is expanded.
    pub(crate) fn is_section_expanded(&self, section_name: SidebarSectionName) -> bool {
        self.imp()
            .stored_settings
            .borrow()
            .sections_expanded
            .is_section_expanded(section_name)
    }

    /// Set whether the section with the given name is expanded.
    pub(crate) fn set_section_expanded(&self, section_name: SidebarSectionName, expanded: bool) {
        if self.is_section_expanded(section_name) == expanded {
            return;
        }

        self.imp()
            .stored_settings
            .borrow_mut()
            .sections_expanded
            .set_section_expanded(section_name, expanded);
        session_list_settings().save();
    }

    /// The navigation path of the space selected in the sidebar.
    pub(crate) fn space_path(&self) -> Vec<OwnedRoomId> {
        self.imp().stored_settings.borrow().space_path.clone()
    }

    /// Set the navigation path of the space selected in the sidebar.
    pub(crate) fn set_space_path(&self, path: Vec<OwnedRoomId>) {
        if self.imp().stored_settings.borrow().space_path == path {
            return;
        }

        self.imp().stored_settings.borrow_mut().space_path = path;
        session_list_settings().save();
    }

    /// The bridged network filter selected in the sidebar, if any.
    pub(crate) fn network_filter(&self) -> Option<String> {
        self.imp().stored_settings.borrow().network_filter.clone()
    }

    /// Set the bridged network filter selected in the sidebar.
    pub(crate) fn set_network_filter(&self, network: Option<String>) {
        if self.imp().stored_settings.borrow().network_filter == network {
            return;
        }

        self.imp().stored_settings.borrow_mut().network_filter = network;
        session_list_settings().save();
    }
}

/// The sections that are expanded.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct SectionsExpanded(BTreeSet<SidebarSectionName>);

impl SectionsExpanded {
    /// Whether the section with the given name is expanded.
    pub(crate) fn is_section_expanded(&self, section_name: SidebarSectionName) -> bool {
        self.0.contains(&section_name)
    }

    /// Set whether the section with the given name is expanded.
    pub(crate) fn set_section_expanded(
        &mut self,
        section_name: SidebarSectionName,
        expanded: bool,
    ) {
        if expanded {
            self.0.insert(section_name);
        } else {
            self.0.remove(&section_name);
        }
    }
}

impl Default for SectionsExpanded {
    fn default() -> Self {
        Self(BTreeSet::from([
            SidebarSectionName::VerificationRequest,
            SidebarSectionName::InviteRequest,
            SidebarSectionName::Invited,
            SidebarSectionName::Space,
            SidebarSectionName::Favorite,
            SidebarSectionName::Normal,
            SidebarSectionName::LowPriority,
        ]))
    }
}

/// Setting about which rooms display media previews.
///
/// Legacy setting from version 0 of the stored settings.
#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct MediaPreviewsSetting {
    /// The default setting for all rooms.
    #[serde(default)]
    pub(super) global: MediaPreviewsGlobalSetting,
}

/// Possible values of the global setting about which rooms display media
/// previews.
///
/// Legacy setting from version 0 of the stored settings.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum MediaPreviewsGlobalSetting {
    /// All rooms show media previews.
    #[default]
    All,
    /// Only private rooms show media previews.
    Private,
    /// No rooms show media previews.
    None,
}

impl From<MediaPreviewsGlobalSetting> for MediaPreviews {
    fn from(value: MediaPreviewsGlobalSetting) -> Self {
        match value {
            MediaPreviewsGlobalSetting::All => Self::On,
            MediaPreviewsGlobalSetting::Private => Self::Private,
            MediaPreviewsGlobalSetting::None => Self::Off,
        }
    }
}

/// The session list settings of the application.
fn session_list_settings() -> SessionListSettings {
    Application::default().session_list().settings()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sharing one's presence is opt-in, for existing sessions too.
    #[test]
    fn presence_is_not_shared_unless_stored() {
        let settings: StoredSessionSettings =
            serde_json::from_str(r#"{"version":1}"#).expect("settings are valid");
        assert!(!settings.share_presence_enabled);
        assert!(!StoredSessionSettings::default().share_presence_enabled);
    }

    /// The choice to share one's presence survives a restart.
    #[test]
    fn sharing_presence_is_stored() {
        let settings = StoredSessionSettings {
            share_presence_enabled: true,
            ..Default::default()
        };
        let stored = serde_json::to_string(&settings).expect("settings are serializable");
        let restored: StoredSessionSettings =
            serde_json::from_str(&stored).expect("settings are valid");
        assert!(restored.share_presence_enabled);
    }

    #[test]
    fn unified_push_choices_are_empty_by_default_and_survive_restore() {
        let defaults: StoredSessionSettings =
            serde_json::from_str(r#"{"version":1}"#).expect("settings are valid");
        assert!(defaults.unified_push_distributor.is_empty());
        assert!(defaults.unified_push_gateway.is_empty());

        let settings = StoredSessionSettings {
            unified_push_distributor: "org.unifiedpush.Distributor.test".to_owned(),
            unified_push_gateway: "https://gateway.example.org".to_owned(),
            ..Default::default()
        };
        let stored = serde_json::to_string(&settings).expect("settings are serializable");
        let restored: StoredSessionSettings =
            serde_json::from_str(&stored).expect("settings are valid");
        assert_eq!(
            restored.unified_push_distributor,
            "org.unifiedpush.Distributor.test"
        );
        assert_eq!(restored.unified_push_gateway, "https://gateway.example.org");
    }
}
