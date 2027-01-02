//! "Mark unread from here": moving the fully-read marker backward with
//! [MSC4446](https://github.com/matrix-org/matrix-spec-proposals/pull/4446).
//!
//! This is an opt-in prototype, see `docs/design/bridges-and-beeper.md`.

use std::ffi::OsStr;

use gtk::{glib, prelude::*, subclass::prelude::*};
use ruma::{
    EventId, OwnedEventId,
    api::{FeatureFlag, client::receipt::create_receipt::v3::ReceiptType},
};
use tracing::{error, warn};

use super::{Event, ReceiptPosition, Room};
use crate::spawn_tokio;

/// The environment variable that turns the prototype on, when set to `1`.
const OPT_IN_ENV: &str = "MANDELBROT_EXPERIMENTAL_MARK_UNREAD";
const LAZY_TIMELINES_ENV: &str = "MANDELBROT_LAZY_TIMELINES";

/// The unstable feature of a server that can move the fully-read marker
/// backward.
pub(super) const MSC4446_FEATURE: &str = "com.beeper.msc4446";

/// `POST /_matrix/client/v3/rooms/{roomId}/read_markers` with the flag of
/// MSC4446, which the request of ruma doesn't have.
mod set_read_marker {
    use ruma::{
        OwnedEventId, OwnedRoomId,
        api::{auth_scheme::AccessToken, request, response},
        metadata,
    };

    metadata! {
        method: POST,
        rate_limited: true,
        authentication: AccessToken,
        history: {
            1.0 => "/_matrix/client/r0/rooms/{room_id}/read_markers",
            1.1 => "/_matrix/client/v3/rooms/{room_id}/read_markers",
        }
    }

    #[request]
    pub(super) struct Request {
        #[ruma_api(path)]
        pub(super) room_id: OwnedRoomId,

        #[serde(rename = "m.fully_read")]
        pub(super) fully_read: OwnedEventId,

        /// Let the server move the marker to an older event. Without it, it
        /// answers with success and leaves the marker where it is.
        #[serde(rename = "com.beeper.allow_backward")]
        pub(super) allow_backward: bool,
    }

    #[response]
    pub(super) struct Response {}
}

/// Whether the user turned the prototype on, given the value of
/// [`OPT_IN_ENV`].
fn is_opted_in(value: Option<&OsStr>) -> bool {
    value.is_some_and(|value| value == "1")
}

/// The value of [`OPT_IN_ENV`], if it turns the prototype on.
pub(crate) fn mark_unread_opt_in() -> Option<std::ffi::OsString> {
    std::env::var_os(OPT_IN_ENV).filter(|value| is_opted_in(Some(value)))
}

/// Whether live timelines should be created on first use.
pub(crate) fn lazy_timelines_opt_in() -> bool {
    lazy_timelines_opt_in_from(std::env::var_os(LAZY_TIMELINES_ENV).as_deref())
}

fn lazy_timelines_opt_in_from(value: Option<&OsStr>) -> bool {
    is_opted_in(value)
}

/// Whether to offer "mark unread from here": the user turned it on, and
/// `/versions` advertises [`MSC4446_FEATURE`].
pub(crate) async fn can_mark_unread_from_here(
    client: &matrix_sdk::Client,
    opt_in: Option<&OsStr>,
) -> bool {
    if !is_opted_in(opt_in) {
        return false;
    }

    match client.unstable_features().await {
        Ok(features) => features.contains(&FeatureFlag::from(MSC4446_FEATURE)),
        Err(error) => {
            warn!("Could not check server unstable features for MSC4446: {error}");
            false
        }
    }
}

impl Room {
    /// The ID of the event just before the given one in the live timeline, if
    /// it is loaded.
    pub(crate) fn previous_event_id(&self, event_id: &EventId) -> Option<OwnedEventId> {
        let timeline = self.live_timeline_if_initialized()?;
        let mut previous = None;

        for item in timeline.items().iter::<glib::Object>() {
            let Some(id) = item
                .ok()
                .and_downcast::<Event>()
                .and_then(|event| event.event_id())
            else {
                continue;
            };

            if id == event_id {
                return previous;
            }

            previous = Some(id);
        }

        None
    }

    /// Mark the messages from the given one as unread: move the fully-read
    /// marker to the event before it, then flag the room as unread.
    ///
    /// The automatic updates are held back from now on, see
    /// [`Room::holds_read_markers()`].
    pub(crate) async fn mark_unread_from(&self, event_id: &EventId) -> Result<(), ()> {
        let Some(previous_event_id) = self.previous_event_id(event_id) else {
            warn!("Could not find the event before the first unread one");
            return Err(());
        };

        let imp = self.imp();
        // Before waiting, so that no new automatic update starts.
        let was_held = imp.holds_read_markers.replace(true);
        let releases = imp.read_markers_releases.get();

        // Wait for the updates that are in flight, which would undo this one.
        let _guard = imp.read_markers_lock.write().await;

        let matrix_room = self.matrix_room().clone();
        let request = set_read_marker::Request {
            room_id: matrix_room.room_id().to_owned(),
            fully_read: previous_event_id,
            allow_backward: true,
        };
        let client = matrix_room.client();
        let handle = spawn_tokio!(async move { client.send(request).await });

        if let Err(error) = handle.await.expect("task was not aborted") {
            error!("Could not move the fully-read marker backward: {error}");
            if !was_held {
                imp.holds_read_markers.set(false);
            }
            return Err(());
        }

        // An attempt that failed while we waited ended the hold, but the user
        // leaving the room or marking it as read ends it for good.
        if imp.read_markers_releases.get() == releases {
            imp.holds_read_markers.set(true);
        }

        let handle = spawn_tokio!(async move { matrix_room.set_unread_flag(true).await });

        handle
            .await
            .expect("task was not aborted")
            .map_err(|error| {
                error!("Could not mark room as unread: {error}");
            })
    }

    /// Whether the automatic updates of the read receipt and of the fully-read
    /// marker are held back, because they would undo "mark unread from here".
    pub(crate) fn holds_read_markers(&self) -> bool {
        self.imp().holds_read_markers.get()
    }

    /// Let the automatic updates run again, because the user left the room or
    /// marked it as read.
    pub(crate) fn release_read_markers(&self) {
        let imp = self.imp();
        imp.holds_read_markers.set(false);
        imp.read_markers_releases
            .set(imp.read_markers_releases.get().wrapping_add(1));
    }

    /// Send a receipt because of what the user sees, not because they asked to.
    pub(crate) async fn send_automatic_receipt(
        &self,
        receipt_type: ReceiptType,
        position: ReceiptPosition,
    ) {
        if self.holds_read_markers() {
            return;
        }

        // Updates run side by side, only "mark unread from here" runs alone.
        let _guard = self.imp().read_markers_lock.read().await;
        // It might have been asked for while we waited.
        if !self.holds_read_markers() {
            self.send_receipt(receipt_type, position).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::lazy_timelines_opt_in_from;

    #[test]
    fn lazy_timelines_flag_is_opt_in_only_for_one() {
        assert!(lazy_timelines_opt_in_from(Some(OsStr::new("1"))));
        assert!(!lazy_timelines_opt_in_from(None));
        assert!(!lazy_timelines_opt_in_from(Some(OsStr::new("0"))));
        assert!(!lazy_timelines_opt_in_from(Some(OsStr::new("true"))));
    }
}
