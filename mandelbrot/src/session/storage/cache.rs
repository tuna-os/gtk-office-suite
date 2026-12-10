//! Reading and clearing the media cache of a session.

use super::{clear_all_policy, media_retention_policy};
use crate::{session::Session, spawn_tokio};

impl Session {
    /// The size on disk of the stores that hold cached data, in bytes.
    ///
    /// Returns `(media, event_cache)`; each is `None` if the store cannot
    /// report its size.
    pub(crate) async fn store_sizes(&self) -> Result<(Option<u64>, Option<u64>), String> {
        let client = self.client();

        spawn_tokio!(async move {
            client
                .get_store_sizes()
                .await
                .map(|sizes| {
                    (
                        sizes.media_store.map(|size| size as u64),
                        sizes.event_cache_store.map(|size| size as u64),
                    )
                })
                .map_err(|error| error.to_string())
        })
        .await
        .expect("task was not aborted")
    }

    /// Apply the media cache limit of the session settings and trim the media
    /// cache to it now.
    pub(crate) async fn apply_media_cache_limit(&self) -> Result<(), String> {
        let client = self.client();
        let policy = media_retention_policy(self.settings().media_cache_limit_mib());

        spawn_tokio!(async move {
            let media = client.media();
            media
                .set_media_retention_policy(policy)
                .await
                .map_err(|error| error.to_string())?;
            media.clean().await.map_err(|error| error.to_string())
        })
        .await
        .expect("task was not aborted")
    }

    /// Remove every cached media, then restore the media cache limit.
    pub(crate) async fn clear_media_cache(&self) -> Result<(), String> {
        let client = self.client();
        let restore = media_retention_policy(self.settings().media_cache_limit_mib());

        spawn_tokio!(async move {
            let media = client.media();
            media
                .set_media_retention_policy(clear_all_policy())
                .await
                .map_err(|error| error.to_string())?;
            let cleaned = media.clean().await.map_err(|error| error.to_string());
            // Always put the user's limit back, even if the cleanup failed.
            let restored = media
                .set_media_retention_policy(restore)
                .await
                .map_err(|error| error.to_string());
            cleaned.and(restored)
        })
        .await
        .expect("task was not aborted")
    }
}
