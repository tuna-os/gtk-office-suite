//! Unread notifications, ringing calls and uploads on the dock icon (#3291).
//!
//! There is no portal for this. The de facto interface is Unity's
//! `com.canonical.Unity.LauncherEntry`: a broadcast `Update` signal naming the
//! desktop file, which tuna-desktop, KDE Plasma's task manager, Dash to Dock
//! and Dash to Panel read. A broadcast needs no bus permission in the Flatpak
//! sandbox. Plain GNOME Shell ignores it.
//!
//! The unread count is the room's notification count. It is the homeserver's
//! where the homeserver reports one, and the SDK's client-side count otherwise,
//! as with Synapse's sliding sync (#3401).

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    time::Duration,
};

use gtk::{glib, prelude::*};
use matrix_sdk::{
    send_queue::{LocalEcho, LocalEchoContent, RoomSendQueueUpdate},
    store::SerializableEventContent,
};
use ruma::{
    MilliSecondsSinceUnixEpoch, OwnedTransactionId, RoomId, TransactionId,
    events::{
        AnyMessageLikeEventContent, AnySyncTimelineEvent,
        rtc::notification::{NotificationType, RtcNotificationEventContent},
    },
};
use serde::Deserialize;
use tracing::debug;

use crate::{Application, config::APP_ID, utils::matrix::AnySyncOrStrippedTimelineEvent};

/// The interface docks listen to.
const INTERFACE: &str = "com.canonical.Unity.LauncherEntry";
/// The object path the signal is emitted from.
const OBJECT_PATH: &str = "/org/tunaos/mandelbrot/LauncherEntry";
/// The server name of the URIs that the SDK gives to media that is not
/// uploaded yet.
const LOCAL_MEDIA_PREFIX: &str = "mxc://send-queue.localhost/";
/// The longest time a call rings, whatever its notification says (MSC4075).
const MAX_RING_TIME: Duration = Duration::from_secs(120);
/// How far the clock of the caller can be from the one of their homeserver
/// before we stop trusting it (MSC4075).
const MAX_CLOCK_DRIFT_MS: u64 = 20_000;

/// What the dock icon shows.
#[derive(Debug, Clone, Default, PartialEq)]
struct Properties {
    /// The number of unread notifications.
    count: u64,
    /// Whether a call is ringing.
    urgent: bool,
    /// The combined progress of the running uploads, between 0 and 1, if
    /// there are any.
    progress: Option<f64>,
}

impl Properties {
    /// The properties of the `Update` signal.
    fn to_map(&self) -> HashMap<String, glib::Variant> {
        [
            (
                "count",
                i64::try_from(self.count).unwrap_or(i64::MAX).to_variant(),
            ),
            ("count-visible", (self.count > 0).to_variant()),
            ("urgent", self.urgent.to_variant()),
            ("progress", self.progress.unwrap_or_default().to_variant()),
            ("progress-visible", self.progress.is_some().to_variant()),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect()
    }

    /// The parameters of the `Update` signal.
    fn to_parameters(&self) -> glib::Variant {
        let uri = format!("application://{APP_ID}.desktop");
        (uri, self.to_map()).to_variant()
    }
}

/// A room of a session.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RoomKey {
    session_id: String,
    room_id: String,
}

impl RoomKey {
    fn new(session_id: &str, room_id: &RoomId) -> Self {
        Self {
            session_id: session_id.to_owned(),
            room_id: room_id.to_string(),
        }
    }
}

/// Everything that the dock icon sums up, over all the sessions.
#[derive(Debug, Default)]
struct State {
    /// The number of unread notifications of the rooms that have some.
    unread: HashMap<RoomKey, u64>,
    /// The ringing calls, by notification ID.
    ringing: HashMap<String, RoomKey>,
    /// The progress of each running upload, for the rooms that have some.
    uploads: HashMap<RoomKey, Vec<f64>>,
}

impl State {
    /// Set the number of unread notifications of a room.
    fn set_unread(&mut self, room: RoomKey, count: u64) {
        if count > 0 {
            self.unread.insert(room, count);
        } else {
            self.unread.remove(&room);
        }
    }

    /// Set the progress of the running uploads of a room.
    fn set_uploads(&mut self, room: RoomKey, uploads: Vec<f64>) {
        if uploads.is_empty() {
            self.uploads.remove(&room);
        } else {
            self.uploads.insert(room, uploads);
        }
    }

    /// Forget everything about a session.
    fn remove_session(&mut self, session_id: &str) {
        self.unread.retain(|room, _| room.session_id != session_id);
        self.ringing.retain(|_, room| room.session_id != session_id);
        self.uploads.retain(|room, _| room.session_id != session_id);
    }

    /// What the dock icon must show.
    fn properties(&self) -> Properties {
        let uploads = self.uploads.values().flatten();
        let n_uploads = uploads.clone().count() as f64;

        Properties {
            count: self.unread.values().sum(),
            urgent: !self.ringing.is_empty(),
            progress: (n_uploads > 0.0).then(|| uploads.sum::<f64>() / n_uploads),
        }
    }
}

/// The uploads in the send queue of a room.
#[derive(Debug, Default)]
pub(crate) struct RoomUploads {
    /// The progress of each upload that was not sent yet, between 0 and 1.
    uploads: HashMap<OwnedTransactionId, f64>,
    /// Whether the queue is uploading.
    ///
    /// The queue sends one event at a time, and stops at the first failure.
    is_running: bool,
}

impl RoomUploads {
    /// Take in the current content of the queue.
    ///
    /// To call at first, and when updates were missed.
    pub(crate) fn sync(&mut self, echoes: &[LocalEcho]) {
        let mut previous = std::mem::take(&mut self.uploads);

        for echo in echoes {
            let LocalEchoContent::Event {
                serialized_event,
                send_error,
                ..
            } = &echo.content
            else {
                continue;
            };

            if send_error.is_some() {
                self.failed();
            }
            if is_upload(serialized_event) {
                let progress = previous.remove(&echo.transaction_id).unwrap_or_default();
                self.uploads.insert(echo.transaction_id.clone(), progress);
            }
        }
    }

    /// Take in an update of the queue.
    pub(crate) fn update(&mut self, update: &RoomSendQueueUpdate) {
        match update {
            RoomSendQueueUpdate::NewLocalEvent(LocalEcho {
                transaction_id,
                content:
                    LocalEchoContent::Event {
                        serialized_event, ..
                    },
            }) if is_upload(serialized_event) => self.queued(transaction_id.clone()),
            RoomSendQueueUpdate::MediaUpload {
                related_to,
                progress,
                ..
            } => self.progressed(related_to, progress.current, progress.total),
            RoomSendQueueUpdate::SendError { .. } => self.failed(),
            RoomSendQueueUpdate::SentEvent { transaction_id, .. }
            | RoomSendQueueUpdate::CancelledLocalEvent { transaction_id } => {
                self.ended(transaction_id);
            }
            _ => {}
        }
    }

    /// An upload was added to the queue.
    fn queued(&mut self, id: OwnedTransactionId) {
        self.uploads.entry(id).or_default();
    }

    /// An upload made some progress.
    fn progressed(&mut self, id: &TransactionId, current: usize, total: usize) {
        // The last chunk can be reported after the upload ended.
        let Some(progress) = self.uploads.get_mut(id) else {
            return;
        };

        let fraction = current as f64 / total.max(1) as f64;
        *progress = fraction.clamp(0.0, 1.0);
        self.is_running = true;
    }

    /// An event could not be sent, which stops the queue.
    fn failed(&mut self) {
        self.is_running = false;
    }

    /// An upload was sent or cancelled.
    fn ended(&mut self, id: &TransactionId) {
        self.uploads.remove(id);
        if self.uploads.is_empty() {
            self.is_running = false;
        }
    }

    /// The progress of the running uploads, in whole percents so that the dock
    /// is not told about every chunk.
    pub(crate) fn running(&self) -> Vec<f64> {
        if !self.is_running {
            return vec![];
        }

        self.uploads
            .values()
            .map(|progress| (progress * 100.0).floor() / 100.0)
            .collect()
    }
}

/// The entry of the application in docks.
#[derive(Debug, Default)]
pub(crate) struct LauncherEntry {
    state: RefCell<State>,
    /// What was last sent, so repeats can be skipped.
    last_sent: RefCell<Properties>,
    /// Whether [`Self::send()`] is scheduled.
    is_scheduled: Cell<bool>,
}

impl LauncherEntry {
    /// Set the number of unread notifications of a room.
    pub(crate) fn set_unread(&self, session_id: &str, room_id: &RoomId, count: u64) {
        self.update(|state| state.set_unread(RoomKey::new(session_id, room_id), count));
    }

    /// Set the progress of the running uploads of a room, between 0 and 1.
    pub(crate) fn set_uploads(&self, session_id: &str, room_id: &RoomId, uploads: Vec<f64>) {
        self.update(|state| state.set_uploads(RoomKey::new(session_id, room_id), uploads));
    }

    /// Ask for attention for the call with the given notification ID, until it
    /// is stopped or the given time has passed.
    pub(crate) fn start_ringing(
        &self,
        notification_id: &str,
        session_id: &str,
        room_id: &RoomId,
        time_left: Duration,
    ) {
        let id = notification_id.to_owned();
        self.update(|state| {
            state
                .ringing
                .insert(id.clone(), RoomKey::new(session_id, room_id));
        });

        glib::timeout_add_local_once(time_left, move || {
            Application::default().launcher_entry().stop_ringing(&id);
        });
    }

    /// The call with the given notification ID was declined or missed.
    pub(crate) fn stop_ringing(&self, notification_id: &str) {
        self.update(|state| {
            state.ringing.remove(notification_id);
        });
    }

    /// The call in the given room was answered, declined or ended.
    pub(crate) fn stop_ringing_in_room(&self, session_id: &str, room_id: &RoomId) {
        let key = RoomKey::new(session_id, room_id);
        self.update(|state| state.ringing.retain(|_, room| *room != key));
    }

    /// The notifications of the given session were cleared.
    pub(crate) fn stop_ringing_in_session(&self, session_id: &str) {
        self.update(|state| {
            state
                .ringing
                .retain(|_, room| room.session_id != session_id);
        });
    }

    /// The given session was logged out.
    pub(crate) fn remove_session(&self, session_id: &str) {
        self.update(|state| state.remove_session(session_id));
    }

    /// Change the state, and tell the docks once the main loop is idle: many
    /// rooms can change at once.
    fn update(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.state.borrow_mut());

        if !self.is_scheduled.replace(true) {
            glib::idle_add_local_once(|| {
                Application::default().launcher_entry().send();
            });
        }
    }

    /// Tell the docks about the current state, if it changed.
    fn send(&self) {
        self.is_scheduled.set(false);

        let properties = self.state.borrow().properties();
        if *self.last_sent.borrow() == properties {
            return;
        }
        let Some(connection) = Application::default().dbus_connection() else {
            return;
        };

        let parameters = properties.to_parameters();
        match connection.emit_signal(None, OBJECT_PATH, INTERFACE, "Update", Some(&parameters)) {
            Ok(()) => {
                self.last_sent.replace(properties);
            }
            Err(error) => debug!("Could not update the launcher entry: {error}"),
        }
    }
}

/// For how long the call announced by the given event must still ring.
///
/// Returns `None` if the event doesn't make a call ring, or not anymore.
pub(crate) fn event_ring_time_left(event: &AnySyncOrStrippedTimelineEvent) -> Option<Duration> {
    let AnySyncOrStrippedTimelineEvent::Sync(event) = event else {
        return None;
    };
    let AnySyncTimelineEvent::MessageLike(event) = &**event else {
        return None;
    };
    let AnyMessageLikeEventContent::RtcNotification(content) = event.original_content()? else {
        return None;
    };

    ring_time_left(
        &content,
        event.origin_server_ts(),
        MilliSecondsSinceUnixEpoch::now(),
    )
}

/// For how long a call must still ring, given its notification.
///
/// Returns `None` if it doesn't ring, or not anymore.
fn ring_time_left(
    content: &RtcNotificationEventContent,
    origin_server_ts: MilliSecondsSinceUnixEpoch,
    now: MilliSecondsSinceUnixEpoch,
) -> Option<Duration> {
    if content.notification_type != NotificationType::Ring {
        return None;
    }

    let sender_ts = u64::from(content.sender_ts.0);
    let origin_server_ts = u64::from(origin_server_ts.0);
    let start = if sender_ts.abs_diff(origin_server_ts) > MAX_CLOCK_DRIFT_MS {
        origin_server_ts
    } else {
        sender_ts
    };

    let elapsed = Duration::from_millis(u64::from(now.0).saturating_sub(start));
    content
        .lifetime
        .min(MAX_RING_TIME)
        .checked_sub(elapsed)
        .filter(|time_left| !time_left.is_zero())
}

/// Whether the given event sends media that must be uploaded first.
fn is_upload(content: &SerializableEventContent) -> bool {
    /// The fields with the URI of the media, plain or encrypted.
    #[derive(Deserialize)]
    struct Media {
        url: Option<String>,
        file: Option<EncryptedMedia>,
    }

    #[derive(Deserialize)]
    struct EncryptedMedia {
        url: String,
    }

    let (raw, _) = content.raw();
    raw.deserialize_as_unchecked::<Media>().is_ok_and(|media| {
        media
            .url
            .or_else(|| media.file.map(|file| file.url))
            .is_some_and(|url| url.starts_with(LOCAL_MEDIA_PREFIX))
    })
}

#[cfg(test)]
mod tests {
    use ruma::serde::Raw;
    use serde_json::json;

    use super::*;

    fn room(session_id: &str, room_id: &str) -> RoomKey {
        RoomKey {
            session_id: session_id.to_owned(),
            room_id: room_id.to_owned(),
        }
    }

    fn get<T: glib::variant::FromVariant>(state: &State, name: &str) -> T {
        state.properties().to_map()[name]
            .get()
            .expect("property should have the type docks expect")
    }

    #[test]
    fn the_signal_has_the_signature_docks_expect() {
        let parameters = Properties::default().to_parameters();
        assert_eq!(parameters.type_().as_str(), "(sa{sv})");
        assert_eq!(
            parameters.child_value(0).str(),
            Some(format!("application://{APP_ID}.desktop").as_str())
        );
    }

    #[test]
    fn urgent_while_a_call_rings() {
        let mut state = State::default();
        assert!(!get::<bool>(&state, "urgent"));

        // Two calls: the icon asks for attention until both are over.
        state.ringing.insert("a".to_owned(), room("s1", "!a"));
        state.ringing.insert("b".to_owned(), room("s1", "!b"));
        assert!(get::<bool>(&state, "urgent"));
        state.ringing.remove("a");
        assert!(get::<bool>(&state, "urgent"));
        state.ringing.remove("b");
        assert!(!get::<bool>(&state, "urgent"));
    }

    #[test]
    fn progress_averages_the_uploads_of_all_rooms() {
        let mut state = State::default();
        assert!(!get::<bool>(&state, "progress-visible"));

        state.set_uploads(room("s1", "!a"), vec![0.5]);
        state.set_uploads(room("s2", "!b"), vec![1.0, 0.0]);
        assert!(get::<bool>(&state, "progress-visible"));
        assert!((get::<f64>(&state, "progress") - 0.5).abs() < f64::EPSILON);

        state.set_uploads(room("s2", "!b"), vec![]);
        state.set_uploads(room("s1", "!a"), vec![]);
        assert!(!get::<bool>(&state, "progress-visible"));
        assert!(get::<f64>(&state, "progress").abs() < f64::EPSILON);
    }

    #[test]
    fn count_sums_the_rooms() {
        let mut state = State::default();
        assert!(!get::<bool>(&state, "count-visible"));

        state.set_unread(room("s1", "!a"), 2);
        state.set_unread(room("s2", "!a"), 3);
        assert_eq!(get::<i64>(&state, "count"), 5);
        assert!(get::<bool>(&state, "count-visible"));

        state.set_unread(room("s1", "!a"), 0);
        state.set_unread(room("s2", "!a"), 0);
        assert!(!get::<bool>(&state, "count-visible"));
    }

    #[test]
    fn a_session_that_logs_out_leaves_nothing() {
        let mut state = State::default();
        for session_id in ["s1", "s2"] {
            state.set_unread(room(session_id, "!a"), 1);
            state.set_uploads(room(session_id, "!a"), vec![0.5]);
            state
                .ringing
                .insert(session_id.to_owned(), room(session_id, "!a"));
        }

        state.remove_session("s1");
        assert_eq!(
            state.properties(),
            Properties {
                count: 1,
                urgent: true,
                progress: Some(0.5),
            }
        );
        state.remove_session("s2");
        assert_eq!(state.properties(), Properties::default());
    }

    #[test]
    fn uploads_run_until_they_are_sent_or_cancelled() {
        let (a, b) = (TransactionId::new(), TransactionId::new());
        let mut uploads = RoomUploads::default();
        uploads.queued(a.clone());
        uploads.queued(b.clone());

        // The one that waits for its turn counts too.
        uploads.progressed(&a, 50, 100);
        let mut running = uploads.running();
        running.sort_by(f64::total_cmp);
        assert_eq!(running, [0.0, 0.5]);

        uploads.ended(&a);
        uploads.progressed(&b, 1, 4);
        assert_eq!(uploads.running(), [0.25]);
        uploads.ended(&b);
        assert_eq!(uploads.running(), [0.0; 0]);

        // The last chunk can be reported after a cancellation.
        uploads.progressed(&b, 4, 4);
        assert_eq!(uploads.running(), [0.0; 0]);
    }

    #[test]
    fn a_failed_upload_hides_the_progress_until_it_resumes() {
        let (a, b) = (TransactionId::new(), TransactionId::new());
        let mut uploads = RoomUploads::default();
        uploads.queued(a.clone());
        uploads.queued(b.clone());
        uploads.progressed(&a, 1, 2);
        assert_eq!(uploads.running().len(), 2);

        uploads.failed();
        assert_eq!(uploads.running(), [0.0; 0]);

        uploads.progressed(&a, 3, 4);
        assert_eq!(uploads.running().len(), 2);
    }

    #[test]
    fn a_call_rings_for_its_lifetime() {
        let ms = |ms: u32| MilliSecondsSinceUnixEpoch(ms.into());
        let event = |sender_ts, lifetime, kind| {
            RtcNotificationEventContent::new(ms(sender_ts), Duration::from_secs(lifetime), kind)
        };
        let ring = event(100_000, 30, NotificationType::Ring);

        assert_eq!(
            ring_time_left(&ring, ms(101_000), ms(110_000)),
            Some(Duration::from_secs(20))
        );
        // Missed.
        assert_eq!(ring_time_left(&ring, ms(101_000), ms(130_000)), None);
        // The clock of the caller is wrong.
        assert_eq!(
            ring_time_left(&ring, ms(200_000), ms(210_000)),
            Some(Duration::from_secs(20))
        );
        // Our clock is late.
        assert_eq!(
            ring_time_left(&ring, ms(101_000), ms(50_000)),
            Some(Duration::from_secs(30))
        );
        // A lifetime that is too long.
        let long = event(100_000, 3600, NotificationType::Ring);
        assert_eq!(
            ring_time_left(&long, ms(100_000), ms(100_000)),
            Some(MAX_RING_TIME)
        );
        // A call that doesn't ring.
        let silent = event(100_000, 30, NotificationType::Notification);
        assert_eq!(ring_time_left(&silent, ms(100_000), ms(100_000)), None);
    }

    #[test]
    fn only_local_media_is_an_upload() {
        let is_upload = |content: serde_json::Value| {
            let raw = Raw::new(&content).unwrap().cast_unchecked();
            is_upload(&SerializableEventContent::from_raw(
                raw,
                "m.room.message".to_owned(),
            ))
        };

        assert!(is_upload(
            json!({"msgtype": "m.file", "body": "a", "url": "mxc://send-queue.localhost/a"})
        ));
        assert!(is_upload(json!({
            "msgtype": "m.file", "body": "a", "file": {"url": "mxc://send-queue.localhost/a"}
        })));
        // Forwarded media is on the server already.
        assert!(!is_upload(
            json!({"msgtype": "m.file", "body": "a", "url": "mxc://example.org/a"})
        ));
        assert!(!is_upload(
            json!({"msgtype": "m.text", "body": "mxc://send-queue.localhost/a"})
        ));
    }
}
