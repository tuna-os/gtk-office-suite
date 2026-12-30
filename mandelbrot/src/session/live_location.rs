//! Sharing our own live location (MSC3489 / MSC3672).

use std::{
    pin::pin,
    time::{Duration, Instant, SystemTime},
};

use futures_util::{StreamExt, future, stream};
use geo_uri::GeoUri;
use gtk::{gio, glib, glib::clone, prelude::*, subclass::prelude::*};
use matrix_sdk::Room as MatrixRoom;
use ruma::{
    MilliSecondsSinceUnixEpoch, OwnedEventId, OwnedRoomId, RoomId,
    events::{beacon::BeaconEventContent, beacon_info::BeaconInfoEventContent},
};
use tracing::error;

use crate::{
    Application, spawn, spawn_tokio,
    system_settings::ClockFormat,
    utils::{LocationStream, TokioDrop},
};

/// The minimum time between two updates of a shared location.
const MIN_UPDATE_INTERVAL: Duration = Duration::from_secs(5);
/// The longest time to wait before looking at the clock again.
///
/// Timers do not advance while the system is suspended, but the end time of a
/// share does not move.
const CLOCK_CHECK_INTERVAL: Duration = Duration::from_secs(30);

/// Format the local time of day of `time`, following the clock format of the
/// system.
pub(crate) fn format_local_time(time: SystemTime) -> String {
    let seconds = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
        .unwrap_or_default();
    // Widget tests have no application.
    let twelve_hours = gio::Application::default()
        .and_downcast::<Application>()
        .is_some_and(|app| app.system_settings().clock_format() == ClockFormat::TwelveHours);
    let format = if twelve_hours { "%I:%M %p" } else { "%R" };

    glib::DateTime::from_unix_local(seconds)
        .and_then(|datetime| datetime.format(format))
        .map(Into::into)
        .unwrap_or_default()
}

/// A live location that we are sharing in a room.
#[derive(Debug)]
struct Share {
    /// Tells this share apart from the previous ones in the same room.
    id: u64,
    room: MatrixRoom,
    content: BeaconInfoEventContent,
    end_time: SystemTime,
    /// The task sending the location.
    task: glib::JoinHandle<()>,
}

mod imp {
    use std::{
        cell::{Cell, RefCell},
        collections::HashMap,
        sync::LazyLock,
    };

    use futures_util::lock::Mutex;
    use glib::subclass::Signal;

    use super::*;

    #[derive(Debug, Default)]
    pub struct LiveLocationManager {
        /// The active shares.
        pub(super) shares: RefCell<HashMap<OwnedRoomId, Share>>,
        /// Keeps the `beacon_info` events in order.
        pub(super) lock: Mutex<()>,
        /// Whether the session is gone.
        pub(super) is_cleared: Cell<bool>,
        /// The ID of the latest share.
        pub(super) last_id: Cell<u64>,
        /// A shorter interval between updates, for tests.
        #[cfg(test)]
        pub(super) min_update_interval: Cell<Option<Duration>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LiveLocationManager {
        const NAME: &'static str = "LiveLocationManager";
        type Type = super::LiveLocationManager;
    }

    impl ObjectImpl for LiveLocationManager {
        fn signals() -> &'static [Signal] {
            static SIGNALS: LazyLock<Vec<Signal>> =
                LazyLock::new(|| vec![Signal::builder("changed").build()]);
            SIGNALS.as_ref()
        }
    }
}

glib::wrapper! {
    /// The live locations that a session shares, at most one per room.
    pub struct LiveLocationManager(ObjectSubclass<imp::LiveLocationManager>);
}

impl LiveLocationManager {
    /// Start sharing our location in `room` for `duration`.
    ///
    /// This replaces the share that is active in that room. `location` is the
    /// current location, and `updates` yields the following ones.
    pub(crate) async fn start(
        &self,
        room: MatrixRoom,
        description: Option<String>,
        duration: Duration,
        location: GeoUri,
        updates: TokioDrop<LocationStream>,
    ) -> Result<(), ()> {
        let imp = self.imp();
        let room_id = room.room_id().to_owned();
        self.remove(&room_id);
        let _guard = imp.lock.lock().await;
        // Another share might have started while we were waiting.
        self.remove(&room_id);

        if imp.is_cleared.get() {
            return Ok(());
        }

        let start = MilliSecondsSinceUnixEpoch::now();
        let content = BeaconInfoEventContent::new(description, duration, true, Some(start));
        let end_time = start.to_system_time().ok_or(())? + duration;
        let beacon_info_id = send_beacon_info(room.clone(), content.clone()).await?;

        if imp.is_cleared.get() {
            return Ok(());
        }

        let id = imp.last_id.get() + 1;
        imp.last_id.set(id);

        #[cfg(not(test))]
        let min_interval = MIN_UPDATE_INTERVAL;
        #[cfg(test)]
        let min_interval = imp.min_update_interval.get().unwrap_or(MIN_UPDATE_INTERVAL);

        let task = spawn!(clone!(
            #[weak(rename_to = obj)]
            self,
            #[strong]
            room,
            #[strong]
            room_id,
            async move {
                send_updates(
                    room,
                    beacon_info_id,
                    location,
                    updates,
                    end_time,
                    min_interval,
                )
                .await;
                obj.expire(&room_id, id);
            }
        ));

        imp.shares.borrow_mut().insert(
            room_id,
            Share {
                id,
                room,
                content,
                end_time,
                task,
            },
        );
        self.emit_changed();

        Ok(())
    }

    /// Stop sharing our location in the room with the given ID.
    ///
    /// Returns an error if the room could not be told that the share ended. No
    /// more locations are sent in any case.
    pub(crate) async fn stop(&self, room_id: &RoomId) -> Result<(), ()> {
        let Some(mut share) = self.remove(room_id) else {
            return Ok(());
        };

        let _guard = self.imp().lock.lock().await;
        // A new share replaces the state of the old one, do not overwrite it.
        if self.imp().shares.borrow().contains_key(room_id) {
            return Ok(());
        }

        share.content.stop();
        send_beacon_info(share.room, share.content)
            .await
            .map(|_| ())
    }

    /// Stop all the shares.
    pub(crate) async fn stop_all(&self) {
        let room_ids = self
            .imp()
            .shares
            .borrow()
            .keys()
            .cloned()
            .collect::<Vec<_>>();

        // The errors are already logged.
        future::join_all(room_ids.iter().map(|room_id| self.stop(room_id))).await;
    }

    /// Stop sending locations without telling the rooms, because the session is
    /// gone.
    pub(crate) fn clear(&self) {
        self.imp().is_cleared.set(true);

        let shares = self.imp().shares.take();
        if shares.is_empty() {
            return;
        }

        for share in shares.into_values() {
            share.task.abort();
        }
        self.emit_changed();
    }

    /// When the share in the room with the given ID ends, if there is one.
    pub(crate) fn end_time(&self, room_id: &RoomId) -> Option<SystemTime> {
        self.imp()
            .shares
            .borrow()
            .get(room_id)
            .map(|share| share.end_time)
    }

    /// Stop sending locations in the given room, and forget the share.
    fn remove(&self, room_id: &RoomId) -> Option<Share> {
        let share = self.imp().shares.borrow_mut().remove(room_id)?;
        share.task.abort();
        self.emit_changed();
        Some(share)
    }

    /// Forget the share with the given ID, which reached its end time.
    fn expire(&self, room_id: &RoomId, id: u64) {
        let is_current = self
            .imp()
            .shares
            .borrow()
            .get(room_id)
            .is_some_and(|share| share.id == id);

        if is_current {
            self.imp().shares.borrow_mut().remove(room_id);
            self.emit_changed();
        }
    }

    fn emit_changed(&self) {
        self.emit_by_name::<()>("changed", &[]);
    }

    /// Connect to the signal emitted when a share starts or ends.
    pub(crate) fn connect_changed<F: Fn(&Self) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_closure(
            "changed",
            true,
            glib::closure_local!(move |obj: Self| f(&obj)),
        )
    }

    /// Use a shorter interval between updates.
    #[cfg(test)]
    pub(crate) fn set_min_update_interval(&self, interval: Duration) {
        self.imp().min_update_interval.set(Some(interval));
    }
}

impl Default for LiveLocationManager {
    fn default() -> Self {
        glib::Object::new()
    }
}

/// Set our `beacon_info` state in `room`, and return the ID of the event.
///
/// `Room::send_location_beacon` and `Room::stop_live_location_share` of the SDK
/// are not used, because they read the state of the local store, which does not
/// have the new event before the next sync.
async fn send_beacon_info(
    room: MatrixRoom,
    content: BeaconInfoEventContent,
) -> Result<OwnedEventId, ()> {
    let handle = spawn_tokio!(async move {
        let own_user_id = room.own_user_id().to_owned();
        room.send_state_event_for_key(&own_user_id, content)
            .await
            .map(|response| response.event_id)
    });

    handle
        .await
        .expect("task was not aborted")
        .map_err(|error| {
            error!("Could not send live location state: {error}");
        })
}

/// Send the locations of a share until its end time.
async fn send_updates(
    room: MatrixRoom,
    beacon_info_id: OwnedEventId,
    location: GeoUri,
    mut updates: TokioDrop<LocationStream>,
    end_time: SystemTime,
    min_interval: Duration,
) {
    // Keep waiting for the end time if the location API stops sending updates.
    let mut updates = (&mut *updates).chain(stream::pending());
    let mut pending = Some(location.to_string());
    let mut last_sent = None;
    let mut next_send = Instant::now();

    while let Ok(remaining) = end_time.duration_since(SystemTime::now())
        && !remaining.is_zero()
    {
        let now = Instant::now();

        if now >= next_send
            && let Some(geo_uri) = pending.take()
        {
            next_send = now + min_interval;

            let content = BeaconEventContent::new(beacon_info_id.clone(), geo_uri.clone(), None);
            let room = room.clone();
            let handle = spawn_tokio!(async move { room.send(content).await.map(|_| ()) });

            // A slow request must not delay the end of the share.
            match future::select(handle, glib::timeout_future(remaining)).await {
                future::Either::Left((result, _)) => match result.expect("task was not aborted") {
                    Ok(()) => last_sent = Some(geo_uri),
                    Err(error) => {
                        error!("Could not send live location: {error}");
                        pending = Some(geo_uri);
                    }
                },
                future::Either::Right(_) => break,
            }
            continue;
        }

        let mut wait = remaining.min(CLOCK_CHECK_INTERVAL);
        if pending.is_some() {
            wait = wait.min(next_send.saturating_duration_since(now));
        }

        if let future::Either::Left((Some(update), _)) =
            future::select(updates.next(), pin!(glib::timeout_future(wait))).await
        {
            let geo_uri = update.to_string();
            pending = (last_sent.as_ref() != Some(&geo_uri)).then_some(geo_uri);
        }
    }
}
