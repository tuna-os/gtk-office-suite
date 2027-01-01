//! What we know of the notifications that were shown, to take them away again,
//! and the decisions about them that need no session.

use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
    time::Duration,
};

use gtk::gdk;
use mandelbrot_bridges::room::mute_remaining;
use ruma::OwnedEventId;
use serde_json::Value as JsonValue;

use crate::utils::matrix::MatrixIdUri;

/// The notifications that were shown for a room, by notification ID.
pub(super) type RoomNotifications = HashMap<String, Tracked>;

/// A notification that was shown.
#[derive(Debug, Clone)]
pub(super) enum Tracked {
    /// About an event that can be read: a message or a missed call.
    Event(OwnedEventId),
    /// A call that can still be answered.
    Call(TrackedCall),
    /// Anything else, such as an invite.
    Other,
}

/// A call that can still be answered, with what to show if it is not.
#[derive(Debug, Clone)]
pub(super) struct TrackedCall {
    /// The event that announced the call.
    pub(super) event_id: OwnedEventId,
    /// Whether the call rings, so that not answering it is missing it.
    pub(super) is_ring: bool,
    /// The title of the notification.
    pub(super) title: String,
    /// The body of the notification for the missed call.
    pub(super) missed_body: String,
    /// What the notification opens.
    pub(super) uri: MatrixIdUri,
    /// The icon of the notification.
    pub(super) icon: Option<gdk::Texture>,
}

/// Which notifications to take away.
#[derive(Debug, Clone, Copy)]
pub(super) enum Withdrawal<'a> {
    /// Everything about what can be read, when the person marks the room as
    /// read. A call that rings goes on.
    MarkedRead,
    /// What is about the given events, which were read.
    Read(&'a HashSet<OwnedEventId>),
    /// The calls, when they were answered or are otherwise over for us.
    Calls,
    /// The call that was announced by the given event.
    Call(&'a OwnedEventId),
}

impl Withdrawal<'_> {
    fn applies_to(self, tracked: &Tracked) -> bool {
        match (self, tracked) {
            (Self::MarkedRead, Tracked::Event(_) | Tracked::Other)
            | (Self::Calls, Tracked::Call(_)) => true,
            (Self::Read(read), Tracked::Event(event_id)) => read.contains(event_id),
            (Self::Call(id), Tracked::Call(call)) => call.event_id == *id,
            _ => false,
        }
    }
}

/// Forget the notifications that the withdrawal applies to, and return their
/// IDs.
pub(super) fn take(
    notifications: &mut RoomNotifications,
    withdrawal: Withdrawal<'_>,
) -> Vec<String> {
    let ids = notifications
        .iter()
        .filter(|(_, tracked)| withdrawal.applies_to(tracked))
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    for id in &ids {
        notifications.remove(id);
    }
    ids
}

/// The events that were read, given the events of a timeline from the newest to
/// the oldest and the event of our read receipt: the latter and everything
/// before it.
pub(crate) fn read_up_to<T: Clone + Eq + Hash>(
    newest_first: impl IntoIterator<Item = T>,
    receipt: &T,
) -> HashSet<T> {
    newest_first
        .into_iter()
        .skip_while(|id| id != receipt)
        .collect()
}

/// What to do with the notification of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CallDisposition {
    /// It rings for the given time.
    Ring(Duration),
    /// It rang too long ago to be answered.
    Missed,
    /// Show it as it is: it does not ring, or we are in the call already.
    AsIs,
}

impl CallDisposition {
    /// The disposition of a call.
    ///
    /// `time_left` is for how long the call still has to ring, and `is_ours`
    /// whether we placed it or are in it.
    pub(super) fn new(is_ring: bool, time_left: Option<Duration>, is_ours: bool) -> Self {
        match time_left {
            _ if !is_ring || is_ours => Self::AsIs,
            Some(time_left) => Self::Ring(time_left),
            None => Self::Missed,
        }
    }
}

/// Whether a chat that is muted on its network, according to the content of its
/// `com.beeper.mute` account data, must not notify.
///
/// A notification setting that was chosen for the room wins.
pub(super) fn is_silenced_by_network_mute(
    mute: Option<&JsonValue>,
    has_room_override: bool,
    now_ms: i64,
) -> bool {
    !has_room_override && mute.is_some_and(|content| mute_remaining(content, now_ms).is_some())
}

#[cfg(test)]
mod tests {
    use ruma::{owned_event_id, room_id};
    use serde_json::json;

    use super::*;
    use crate::utils::matrix::MatrixRoomIdUri;

    fn notifications() -> RoomNotifications {
        let call = TrackedCall {
            event_id: owned_event_id!("$ring"),
            is_ring: true,
            title: "Test room".to_owned(),
            missed_body: "Missed call".to_owned(),
            uri: MatrixIdUri::Room(MatrixRoomIdUri {
                id: room_id!("!room:example.org").to_owned().into(),
                via: vec![],
            }),
            icon: None,
        };
        [
            ("old", Tracked::Event(owned_event_id!("$old"))),
            ("new", Tracked::Event(owned_event_id!("$new"))),
            ("call", Tracked::Call(call)),
            ("invite", Tracked::Other),
        ]
        .into_iter()
        .map(|(id, tracked)| (id.to_owned(), tracked))
        .collect()
    }

    fn taken(withdrawal: Withdrawal<'_>) -> Vec<String> {
        let mut all = notifications();
        let mut ids = take(&mut all, withdrawal);
        assert_eq!(all.len() + ids.len(), 4);
        ids.sort();
        ids
    }

    #[test]
    fn marking_as_read_leaves_the_ringing_call() {
        assert_eq!(taken(Withdrawal::MarkedRead), ["invite", "new", "old"]);
    }

    #[test]
    fn only_what_was_read_goes() {
        let read = HashSet::from([owned_event_id!("$old")]);
        assert_eq!(taken(Withdrawal::Read(&read)), ["old"]);
    }

    #[test]
    fn calls_are_withdrawn_alone() {
        assert_eq!(taken(Withdrawal::Calls), ["call"]);
        assert_eq!(taken(Withdrawal::Call(&owned_event_id!("$ring"))), ["call"]);
        assert_eq!(
            taken(Withdrawal::Call(&owned_event_id!("$other"))),
            Vec::<String>::new()
        );
    }

    #[test]
    fn the_receipt_and_what_is_older_were_read() {
        let timeline = ["d", "c", "b", "a"];
        assert_eq!(read_up_to(timeline, &"c"), HashSet::from(["c", "b", "a"]));
        assert!(read_up_to(timeline, &"unknown").is_empty());
    }

    #[test]
    fn an_expired_ring_is_missed() {
        let left = Duration::from_secs(5);
        assert_eq!(
            CallDisposition::new(true, Some(left), false),
            CallDisposition::Ring(left)
        );
        assert_eq!(
            CallDisposition::new(true, None, false),
            CallDisposition::Missed
        );
        assert_eq!(
            CallDisposition::new(true, None, true),
            CallDisposition::AsIs
        );
        assert_eq!(
            CallDisposition::new(false, None, false),
            CallDisposition::AsIs
        );
    }

    #[test]
    fn network_mute_silences_unless_the_room_has_its_own_setting() {
        let forever = json!({ "muted_until": -1 });
        let timed = json!({ "muted_until": 2000 });
        assert!(is_silenced_by_network_mute(Some(&forever), false, 1000));
        assert!(is_silenced_by_network_mute(Some(&timed), false, 1000));
        assert!(!is_silenced_by_network_mute(Some(&timed), false, 3000));
        assert!(!is_silenced_by_network_mute(Some(&forever), true, 1000));
        assert!(!is_silenced_by_network_mute(None, false, 1000));
    }
}
