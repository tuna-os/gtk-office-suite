//! The text of the replies typed in notifications, until it was sent or is in
//! the composer of its conversation (#3264).
//!
//! It is in the store of the session from before it is sent, so that it
//! survives the end of the application at any time.

use gtk::{glib, prelude::*, subclass::prelude::*};
use matrix_sdk::{Client, StoreError};
use ruma::{EventId, RoomId};
use serde::{Deserialize, Serialize};
use tracing::error;

use super::Notifications;
use crate::{intent::ReplyTarget, spawn_tokio};

/// The database key for persisting the unsent replies.
const UNSENT_REPLIES_KEY: &str = "unsent_notification_replies";

/// A reply typed in a notification that was not sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UnsentReply {
    /// The unique ID of this reply.
    pub(crate) id: String,
    /// The message to reply to.
    pub(crate) target: ReplyTarget,
    /// The text that was typed.
    pub(crate) text: String,
}

impl UnsentReply {
    pub(crate) fn new(target: ReplyTarget, text: String) -> Self {
        Self {
            id: glib::uuid_string_random().into(),
            target,
            text,
        }
    }
}

/// Load the unsent replies from the store.
async fn load(client: &Client) -> Result<Vec<UnsentReply>, StoreError> {
    let bytes = client
        .state_store()
        .get_custom_value(UNSENT_REPLIES_KEY.as_bytes())
        .await?;

    Ok(bytes
        .map(|bytes| {
            serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                error!("Could not deserialize unsent replies: {error}");
                Vec::new()
            })
        })
        .unwrap_or_default())
}

impl Notifications {
    /// The unsent replies of the given room, or of its thread with the given
    /// root.
    ///
    /// Those that are being sent are not included.
    pub(crate) async fn unsent_replies(
        &self,
        room_id: &RoomId,
        thread_root_id: Option<&EventId>,
    ) -> Vec<UnsentReply> {
        let Some(client) = self.session().map(|session| session.client()) else {
            return Vec::new();
        };

        let handle = spawn_tokio!(async move { load(&client).await });
        let mut replies = match handle.await.expect("task was not aborted") {
            Ok(replies) => replies,
            Err(error) => {
                error!("Could not load unsent replies: {error}");
                return Vec::new();
            }
        };

        let sending = self.imp().sending_replies.borrow();
        replies.retain(|reply| {
            reply.target.room_id == room_id
                && reply.target.thread_root_id.as_deref() == thread_root_id
                && !sending.contains(&reply.id)
        });
        replies
    }

    /// Add the given replies to the store.
    pub(super) async fn store_unsent_replies(&self, added: Vec<UnsentReply>) {
        self.update_unsent_replies(move |replies| replies.extend(added))
            .await;
    }

    /// Add the given replies to the store, and offer them to the composers.
    pub(crate) async fn keep_unsent_replies(&self, added: Vec<UnsentReply>) {
        self.store_unsent_replies(added).await;
        self.emit_unsent_replies_changed();
    }

    /// Remove the replies with the given IDs from the store.
    pub(crate) async fn remove_unsent_replies(&self, ids: Vec<String>) {
        self.update_unsent_replies(move |replies| replies.retain(|reply| !ids.contains(&reply.id)))
            .await;
    }

    /// Change the replies in the store.
    async fn update_unsent_replies(
        &self,
        update: impl FnOnce(&mut Vec<UnsentReply>) + Send + 'static,
    ) {
        let Some(client) = self.session().map(|session| session.client()) else {
            return;
        };

        // One change at a time, or one would undo the other.
        let _lock = self.imp().unsent_replies_lock.lock().await;
        let handle = spawn_tokio!(async move {
            let mut replies = load(&client).await?;
            update(&mut replies);
            client
                .state_store()
                .set_custom_value(
                    UNSENT_REPLIES_KEY.as_bytes(),
                    serde_json::to_vec(&replies).map_err(StoreError::Json)?,
                )
                .await
        });

        if let Err(error) = handle.await.expect("task was not aborted") {
            error!("Could not store unsent replies: {error}");
        }
    }

    /// Tell the composers that there might be unsent replies for them.
    pub(super) fn emit_unsent_replies_changed(&self) {
        self.emit_by_name::<()>("unsent-replies-changed", &[]);
    }
}
