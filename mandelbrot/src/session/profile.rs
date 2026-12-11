//! The session's own user profile: loading it from the cache and refreshing it
//! from the homeserver.

use gtk::subclass::prelude::*;
use ruma::api::client::{
    profile::{AvatarUrl, DisplayName},
    search::search_events::v3::UserProfile,
};
use tracing::error;

use super::imp::Session;
use crate::{prelude::*, spawn_tokio};

/// The database key for persisting the session's profile.
const SESSION_PROFILE_KEY: &str = "session_profile";

impl Session {
    /// Load the cached profile of the user of this session.
    pub(super) async fn init_user_profile(&self) {
        let client = self.client().clone();
        let handle = spawn_tokio!(async move {
            client
                .state_store()
                .get_custom_value(SESSION_PROFILE_KEY.as_bytes())
                .await
        });

        let profile = match handle.await.expect("task was not aborted") {
            Ok(Some(bytes)) => match serde_json::from_slice::<UserProfile>(&bytes) {
                Ok(profile) => profile,
                Err(error) => {
                    error!(
                        session = self.obj().session_id(),
                        "Could not deserialize session profile: {error}"
                    );
                    return;
                }
            },
            Ok(None) => return,
            Err(error) => {
                error!(
                    session = self.obj().session_id(),
                    "Could not load cached session profile: {error}"
                );
                return;
            }
        };

        let user = self.obj().user();
        user.set_name(profile.displayname);
        user.set_avatar_url(profile.avatar_url);
    }

    /// Update the profile of this session’s user.
    ///
    /// Fetches the updated profile and updates the local data.
    pub(super) async fn update_user_profile(&self) {
        let client = self.client().clone();
        let client_clone = client.clone();
        let handle = spawn_tokio!(async move { client_clone.account().fetch_user_profile().await });

        let profile = match handle
            .await
            .expect("task was not aborted")
            .and_then(|response| {
                let mut profile = UserProfile::new();
                profile.displayname = response.get_static::<DisplayName>()?;
                profile.avatar_url = response.get_static::<AvatarUrl>()?;

                Ok(profile)
            }) {
            Ok(profile) => profile,
            Err(error) => {
                error!(
                    session = self.obj().session_id(),
                    "Could not fetch session profile: {error}"
                );
                return;
            }
        };

        let user = self.obj().user();

        if Some(user.display_name()) == profile.displayname
            && user
                .avatar_data()
                .image()
                .is_some_and(|i| i.uri() == profile.avatar_url)
        {
            // Nothing to update.
            return;
        }

        // Serialize first for caching to avoid a clone.
        let value = serde_json::to_vec(&profile);

        // Update the profile for the UI.
        user.set_name(profile.displayname);
        user.set_avatar_url(profile.avatar_url);

        // Update the cache.
        let value = match value {
            Ok(value) => value,
            Err(error) => {
                error!(
                    session = self.obj().session_id(),
                    "Could not serialize session profile: {error}"
                );
                return;
            }
        };

        let handle = spawn_tokio!(async move {
            client
                .state_store()
                .set_custom_value(SESSION_PROFILE_KEY.as_bytes(), value)
                .await
        });

        if let Err(error) = handle.await.expect("task was not aborted") {
            error!(
                session = self.obj().session_id(),
                "Could not cache session profile: {error}"
            );
        }
    }
}
