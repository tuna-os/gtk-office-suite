//! What to show of the presence that the homeserver reports for a user.
//!
//! Many homeservers turn presence off, so anything that does not say something
//! about the user maps to nothing.

use std::time::Duration;

use ruma::presence::PresenceState;

/// The presence of a user, as it is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Presence {
    /// The user is online.
    Online,
    /// The user is away, possibly with the time since they were last active.
    Away(Option<LastActive>),
    /// The user is offline, with the time since they were last active.
    Offline(LastActive),
}

/// The time since a user was last active, in the largest whole unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LastActive {
    /// Less than a minute ago.
    JustNow,
    /// This many minutes ago.
    Minutes(u32),
    /// This many hours ago.
    Hours(u32),
    /// This many days ago.
    Days(u32),
}

impl LastActive {
    /// The time since a user was last active, given as a duration.
    fn new(ago: Duration) -> Self {
        let minutes = u32::try_from(ago.as_secs() / 60).unwrap_or(u32::MAX);

        match minutes {
            0 => Self::JustNow,
            1..60 => Self::Minutes(minutes),
            60..1440 => Self::Hours(minutes / 60),
            _ => Self::Days(minutes / 1440),
        }
    }
}

impl Presence {
    /// The presence to show for the given state, if there is anything to show.
    pub(crate) fn new(state: &PresenceState, last_active_ago: Option<Duration>) -> Option<Self> {
        let last_active = last_active_ago.map(LastActive::new);

        match state {
            PresenceState::Online => Some(Self::Online),
            PresenceState::Unavailable => Some(Self::Away(last_active)),
            // A server with presence turned off says that everyone is offline,
            // and nothing about when they were last active.
            PresenceState::Offline => last_active.map(Self::Offline),
            _ => None,
        }
    }
}

/// The presence to send for the user's own account, depending on whether they
/// share it.
pub(crate) fn shared_state(share: bool) -> PresenceState {
    if share {
        PresenceState::Online
    } else {
        PresenceState::Offline
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ago(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    #[test]
    fn online() {
        assert_eq!(
            Presence::new(&PresenceState::Online, Some(ago(3600))),
            Some(Presence::Online)
        );
    }

    #[test]
    fn unavailable_is_away() {
        let state = PresenceState::Unavailable;
        assert_eq!(Presence::new(&state, None), Some(Presence::Away(None)));
        assert_eq!(
            Presence::new(&state, Some(ago(59))),
            Some(Presence::Away(Some(LastActive::JustNow)))
        );
        assert_eq!(
            Presence::new(&state, Some(ago(60))),
            Some(Presence::Away(Some(LastActive::Minutes(1))))
        );
    }

    #[test]
    fn offline_with_last_active_time() {
        let state = PresenceState::Offline;
        assert_eq!(
            Presence::new(&state, Some(ago(3599))),
            Some(Presence::Offline(LastActive::Minutes(59)))
        );
        assert_eq!(
            Presence::new(&state, Some(ago(3600))),
            Some(Presence::Offline(LastActive::Hours(1)))
        );
        assert_eq!(
            Presence::new(&state, Some(ago(3 * 86_400))),
            Some(Presence::Offline(LastActive::Days(3)))
        );
    }

    #[test]
    fn own_presence_follows_the_setting() {
        assert_eq!(shared_state(true), PresenceState::Online);
        assert_eq!(shared_state(false), PresenceState::Offline);
    }

    /// A server with presence turned off answers "offline" and nothing else.
    #[test]
    fn offline_without_last_active_time_shows_nothing() {
        assert_eq!(Presence::new(&PresenceState::Offline, None), None);
    }

    #[test]
    fn unknown_state_shows_nothing() {
        let state = PresenceState::from("org.example.busy");
        assert_eq!(Presence::new(&state, Some(ago(1))), None);
    }
}
