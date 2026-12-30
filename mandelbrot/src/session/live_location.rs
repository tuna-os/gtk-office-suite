//! Sharing our own live location (MSC3489 / MSC3672).

use std::{
    cell::Cell,
    pin::pin,
    rc::Rc,
    time::{Duration, Instant, SystemTime},
};

use futures_util::{StreamExt, future, lock::Mutex, stream};
use geo_uri::GeoUri;
use gtk::{gio, glib, glib::clone, prelude::*, subclass::prelude::*};
use matrix_sdk::{Room as MatrixRoom, RoomState};
use ruma::{
    MilliSecondsSinceUnixEpoch, OwnedEventId, OwnedRoomId, RoomId,
    events::{beacon::BeaconEventContent, beacon_info::BeaconInfoEventContent},
};
use tokio::task::AbortHandle;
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
/// The longest time to wait for the server to accept a `beacon_info`.
///
/// The SDK retries server errors for minutes, during which there is no share
/// that could be stopped.
const BEACON_INFO_TIMEOUT: Duration = Duration::from_secs(10);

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

/// Aborts a tokio task when it is dropped.
///
/// Dropping a `JoinHandle` only detaches its task, which would keep sending a
/// location, or retrying to, after the share was stopped.
struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Why a request could not be sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SendError {
    /// The request might succeed later.
    Transient,
    /// The request will keep failing.
    Permanent,
}

impl SendError {
    /// Log `error` and tell whether it is worth retrying after it.
    fn new(what: &str, error: &matrix_sdk::Error) -> Self {
        error!("Could not send {what}: {error}");

        let is_transient = match error {
            matrix_sdk::Error::Http(error) => {
                error.as_client_api_error().is_none_or(|error| {
                    let status = error.status_code;
                    // Request Timeout and Too Many Requests.
                    status.is_server_error() || matches!(status.as_u16(), 408 | 429)
                })
            }
            matrix_sdk::Error::ConcurrentRequestFailed | matrix_sdk::Error::Timeout => true,
            _ => false,
        };

        if is_transient {
            Self::Transient
        } else {
            Self::Permanent
        }
    }
}

/// What is needed to order the changes of the shares of a room.
#[derive(Debug, Default)]
struct RoomControl {
    /// Keeps the `beacon_info` events of the room in order.
    lock: Mutex<()>,
    /// The number of times that the user asked to stop sharing.
    stop_count: Cell<u64>,
}

/// A live location that we are sharing in a room.
#[derive(Debug)]
struct Share {
    /// Tells this share apart from the previous ones in the same room.
    id: u64,
    room: MatrixRoom,
    content: BeaconInfoEventContent,
    end_time: SystemTime,
    /// Whether no more locations are sent, but the room was not told yet.
    is_stopping: bool,
    /// The task sending the location, or waiting for the end of a share that is
    /// stopping.
    task: glib::JoinHandle<()>,
}

mod imp {
    use std::{cell::RefCell, collections::HashMap, sync::LazyLock};

    use glib::subclass::Signal;

    use super::*;

    #[derive(Debug, Default)]
    pub struct LiveLocationManager {
        /// The active shares.
        pub(super) shares: RefCell<HashMap<OwnedRoomId, Share>>,
        /// The rooms where a share was started.
        pub(super) rooms: RefCell<HashMap<OwnedRoomId, Rc<RoomControl>>>,
        /// Whether the session is gone.
        pub(super) is_cleared: Cell<bool>,
        /// The ID of the latest share.
        pub(super) last_id: Cell<u64>,
        /// A shorter interval between updates, for tests.
        #[cfg(test)]
        pub(super) min_update_interval: Cell<Option<Duration>>,
        /// A shorter time to wait for the server, for tests.
        #[cfg(test)]
        pub(super) request_timeout: Cell<Option<Duration>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LiveLocationManager {
        const NAME: &'static str = "LiveLocationManager";
        type Type = super::LiveLocationManager;
    }

    impl ObjectImpl for LiveLocationManager {
        fn signals() -> &'static [Signal] {
            static SIGNALS: LazyLock<Vec<Signal>> = LazyLock::new(|| {
                vec![
                    Signal::builder("changed").build(),
                    Signal::builder("failed").build(),
                ]
            });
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
    /// This replaces the share that is active in that room, once the room was
    /// told about the new one. `location` is the current location, and
    /// `updates` yields the following ones.
    ///
    /// Returns an error if the server did not accept the share. If only the
    /// reply might be lost, a share that is stopping is kept until the room was
    /// told that it ended.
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
        let control = imp
            .rooms
            .borrow_mut()
            .entry(room_id.clone())
            .or_default()
            .clone();
        let stop_count = control.stop_count.get();
        let _guard = control.lock.lock().await;
        let is_stop_requested = || control.stop_count.get() != stop_count;

        if imp.is_cleared.get() || is_stop_requested() {
            return Ok(());
        }

        let start = MilliSecondsSinceUnixEpoch::now();
        let content = BeaconInfoEventContent::new(description, duration, true, Some(start));
        let mut end_time = start.to_system_time().ok_or(())? + duration;
        let beacon_info_id =
            match send_beacon_info(room.clone(), content.clone(), self.request_timeout()).await {
                Ok(event_id) => Some(event_id),
                // The server may have the event, and only the reply was lost.
                Err(SendError::Transient) => None,
                Err(SendError::Permanent) => return Err(()),
            };
        let is_unconfirmed = beacon_info_id.is_none();

        if imp.is_cleared.get() {
            return if is_unconfirmed { Err(()) } else { Ok(()) };
        }

        // The server may also not have the event, so the previous share must
        // be stoppable as long as before.
        if is_unconfirmed && let Some(previous_end_time) = self.end_time(&room_id) {
            end_time = end_time.max(previous_end_time);
        }

        let id = imp.last_id.get() + 1;
        imp.last_id.set(id);

        // If the user pressed Stop in the meantime, no location must be sent.
        // The call to `stop()` that is waiting for us tells the room.
        let is_stop_requested = is_stop_requested();
        let (task, is_stopping) = match beacon_info_id {
            Some(beacon_info_id) if !is_stop_requested => {
                let task = self.spawn_updates(
                    room.clone(),
                    id,
                    beacon_info_id,
                    location,
                    updates,
                    end_time,
                );
                (task, false)
            }
            _ => {
                drop(updates);
                (self.spawn_expiry(room.clone(), id, end_time), true)
            }
        };

        let previous = imp.shares.borrow_mut().insert(
            room_id.clone(),
            Share {
                id,
                room,
                content,
                end_time,
                is_stopping,
                task,
            },
        );
        if let Some(previous) = previous {
            previous.task.abort();
        }
        self.emit_changed();

        if !is_unconfirmed {
            return Ok(());
        }
        if !is_stop_requested {
            // The error is already logged.
            let _ = self.send_stop(&room_id).await;
        }
        Err(())
    }

    /// The longest time to wait for the server to accept a `beacon_info`.
    #[cfg_attr(not(test), allow(clippy::unused_self))]
    fn request_timeout(&self) -> Duration {
        #[cfg(not(test))]
        let timeout = BEACON_INFO_TIMEOUT;
        #[cfg(test)]
        let timeout = self
            .imp()
            .request_timeout
            .get()
            .unwrap_or(BEACON_INFO_TIMEOUT);

        timeout
    }

    /// Send the locations of the share with the given ID, until it ends.
    fn spawn_updates(
        &self,
        room: MatrixRoom,
        id: u64,
        beacon_info_id: OwnedEventId,
        location: GeoUri,
        updates: TokioDrop<LocationStream>,
        end_time: SystemTime,
    ) -> glib::JoinHandle<()> {
        #[cfg(not(test))]
        let min_interval = MIN_UPDATE_INTERVAL;
        #[cfg(test)]
        let min_interval = self
            .imp()
            .min_update_interval
            .get()
            .unwrap_or(MIN_UPDATE_INTERVAL);

        spawn!(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let send = pin!(send_updates(
                    room.clone(),
                    beacon_info_id,
                    location,
                    updates,
                    end_time,
                    min_interval,
                ));
                let has_failed = match future::select(send, pin!(left_room(&room))).await {
                    future::Either::Left((result, _)) => result.is_err(),
                    future::Either::Right(_) => true,
                };

                if has_failed {
                    obj.fail(room.room_id(), id);
                } else {
                    obj.remove_if_current(room.room_id(), id);
                }
            }
        ))
    }

    /// Forget the share with the given ID, which is stopping, when it cannot be
    /// stopped anymore.
    fn spawn_expiry(
        &self,
        room: MatrixRoom,
        id: u64,
        end_time: SystemTime,
    ) -> glib::JoinHandle<()> {
        spawn!(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                future::select(pin!(sleep_until(end_time)), pin!(left_room(&room))).await;
                obj.remove_if_current(room.room_id(), id);
            }
        ))
    }

    /// Stop sharing our location in the room with the given ID.
    ///
    /// No more locations are sent in any case. Returns an error if the room
    /// could not be told that the share ended. If it is worth trying again, the
    /// share stays until then, or until its end time.
    pub(crate) async fn stop(&self, room_id: &RoomId) -> Result<(), ()> {
        let Some(control) = self.imp().rooms.borrow().get(room_id).cloned() else {
            return Ok(());
        };
        control.stop_count.set(control.stop_count.get() + 1);
        self.halt(room_id);

        let _guard = control.lock.lock().await;
        self.send_stop(room_id).await
    }

    /// Stop sending the locations of the share in the room with the given ID.
    fn halt(&self, room_id: &RoomId) {
        {
            let mut shares = self.imp().shares.borrow_mut();
            let Some(share) = shares.get_mut(room_id) else {
                return;
            };
            if share.is_stopping {
                return;
            }

            share.task.abort();
            share.task = self.spawn_expiry(share.room.clone(), share.id, share.end_time);
            share.is_stopping = true;
        }
        self.emit_changed();
    }

    /// Tell the room with the given ID that our share ended.
    ///
    /// The lock of the room must be held.
    async fn send_stop(&self, room_id: &RoomId) -> Result<(), ()> {
        self.halt(room_id);

        let Some((id, room, mut content)) = self
            .imp()
            .shares
            .borrow()
            .get(room_id)
            .map(|share| (share.id, share.room.clone(), share.content.clone()))
        else {
            return Ok(());
        };

        content.stop();
        let result = send_beacon_info(room, content, self.request_timeout()).await;

        if !matches!(result, Err(SendError::Transient)) {
            self.remove_if_current(room_id, id);
        }

        result.map(|_| ()).map_err(|_| ())
    }

    /// End the share with the given ID, because its locations cannot be sent.
    fn fail(&self, room_id: &RoomId, id: u64) {
        if !self.is_current(room_id, id) {
            return;
        }
        let Some(control) = self.imp().rooms.borrow().get(room_id).cloned() else {
            return;
        };

        // This is called by the task of the share, which `halt()` aborts.
        let room_id = room_id.to_owned();
        self.halt(&room_id);
        self.emit_by_name::<()>("failed", &[]);

        spawn!(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let _guard = control.lock.lock().await;
                // Do not stop a share that replaced this one.
                if obj.is_current(&room_id, id) {
                    // The error is already logged.
                    let _ = obj.send_stop(&room_id).await;
                }
            }
        ));
    }

    /// Stop all the shares, including those that are starting.
    pub(crate) async fn stop_all(&self) {
        let room_ids = self
            .imp()
            .rooms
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

    /// Whether our location is no longer sent in the room with the given ID,
    /// but the room was not told yet.
    pub(crate) fn is_stopping(&self, room_id: &RoomId) -> bool {
        self.imp()
            .shares
            .borrow()
            .get(room_id)
            .is_some_and(|share| share.is_stopping)
    }

    /// Whether the share with the given ID is the one of the room.
    fn is_current(&self, room_id: &RoomId, id: u64) -> bool {
        self.imp()
            .shares
            .borrow()
            .get(room_id)
            .is_some_and(|share| share.id == id)
    }

    /// Forget the share with the given ID, if it was not replaced.
    fn remove_if_current(&self, room_id: &RoomId, id: u64) {
        if !self.is_current(room_id, id) {
            return;
        }

        let share = self.imp().shares.borrow_mut().remove(room_id);
        if let Some(share) = share {
            share.task.abort();
        }
        self.emit_changed();
    }

    fn emit_changed(&self) {
        self.emit_by_name::<()>("changed", &[]);
    }

    /// Connect to the signal emitted when a share ends because our location
    /// cannot be sent anymore.
    pub(crate) fn connect_failed<F: Fn() + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_closure("failed", true, glib::closure_local!(move |_: Self| f()))
    }

    /// Connect to the signal emitted when a share starts, stops or ends.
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

    /// Give up a `beacon_info` request sooner.
    #[cfg(test)]
    pub(crate) fn set_request_timeout(&self, timeout: Duration) {
        self.imp().request_timeout.set(Some(timeout));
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
///
/// The request and its retries are given up after `timeout`. The server may
/// have the event anyway.
async fn send_beacon_info(
    room: MatrixRoom,
    content: BeaconInfoEventContent,
    timeout: Duration,
) -> Result<OwnedEventId, SendError> {
    let handle = spawn_tokio!(async move {
        let own_user_id = room.own_user_id().to_owned();
        let request = room.send_state_event_for_key(&own_user_id, content);
        tokio::time::timeout(timeout, request.into_future())
            .await
            .map(|result| result.map(|response| response.event_id))
    });

    let Ok(result) = handle.await.expect("task was not aborted") else {
        error!("Could not send live location state: the server did not answer in time");
        return Err(SendError::Transient);
    };

    result.map_err(|error| SendError::new("live location state", &error))
}

/// Wait until we are not in `room` anymore.
async fn left_room(room: &MatrixRoom) {
    let mut info = room.subscribe_info();

    while room.state() == RoomState::Joined {
        if info.next().await.is_none() {
            break;
        }
    }
}

/// Wait until the wall clock reaches `end_time`.
async fn sleep_until(end_time: SystemTime) {
    while let Ok(remaining) = end_time.duration_since(SystemTime::now())
        && !remaining.is_zero()
    {
        glib::timeout_future(remaining.min(CLOCK_CHECK_INTERVAL)).await;
    }
}

/// Send the locations of a share until its end time.
///
/// Returns an error if they cannot be sent anymore.
async fn send_updates(
    room: MatrixRoom,
    beacon_info_id: OwnedEventId,
    location: GeoUri,
    mut updates: TokioDrop<LocationStream>,
    end_time: SystemTime,
    min_interval: Duration,
) -> Result<(), ()> {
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
            // Cancel the request and its retries if the share is stopped.
            let _guard = AbortOnDrop(handle.abort_handle());

            // A slow request must not delay the end of the share.
            match future::select(handle, glib::timeout_future(remaining)).await {
                future::Either::Left((result, _)) => match result.expect("task was not aborted") {
                    Ok(()) => last_sent = Some(geo_uri),
                    Err(error) => match SendError::new("live location", &error) {
                        SendError::Transient => pending = Some(geo_uri),
                        SendError::Permanent => return Err(()),
                    },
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

    Ok(())
}
