//! Off-by-default switches to measure what the app's per-room requests cost
//! (#3505). Each is on only when its environment variable is `1`. They are for
//! A/B runs on a test account (`tests/e2e/run-gui-request-count.sh`), not for
//! daily use: direct chats may lose their avatar, and rooms may lack their
//! encryption badge until sync tells the state.

use std::{ffi::OsString, sync::LazyLock};

/// Skip the background preload of room timelines.
const NO_PRELOAD_ENV: &str = "MANDELBROT_MEASURE_NO_PRELOAD";
/// Do not have the app itself ask the homeserver whether a room is encrypted.
/// The SDK still does, when it builds the timeline of a room whose state is
/// still unknown, so to measure without these requests `request_counter.py` has
/// to refuse them too.
const NO_ENCRYPTION_REQUEST_ENV: &str = "MANDELBROT_MEASURE_NO_ENCRYPTION_REQUEST";
/// Do not request the members of direct chats.
const NO_MEMBERS_REQUEST_ENV: &str = "MANDELBROT_MEASURE_NO_MEMBERS_REQUEST";

/// Which requests the app makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Requests {
    /// Preload room timelines in the background.
    pub(crate) preload: bool,
    /// Have the app itself request an unknown encryption state.
    pub(crate) encryption_state: bool,
    /// Request the members of a direct chat from the homeserver.
    pub(crate) members: bool,
}

impl Requests {
    /// The requests to make, given how to read an environment variable.
    fn from_env(var: impl Fn(&str) -> Option<OsString>) -> Self {
        let on = |name| var(name).is_none_or(|value| value != "1");
        Self {
            preload: on(NO_PRELOAD_ENV),
            encryption_state: on(NO_ENCRYPTION_REQUEST_ENV),
            members: on(NO_MEMBERS_REQUEST_ENV),
        }
    }
}

/// The requests to make, as set in the environment of the app.
pub(crate) static REQUESTS: LazyLock<Requests> =
    LazyLock::new(|| Requests::from_env(|name| std::env::var_os(name)));

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Requests = Requests {
        preload: true,
        encryption_state: true,
        members: true,
    };

    fn with(set: &[(&str, &str)]) -> Requests {
        Requests::from_env(|name| {
            set.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.into())
        })
    }

    #[test]
    fn every_request_is_made_with_no_variable_set() {
        assert_eq!(with(&[]), ALL);
    }

    #[test]
    fn only_1_turns_a_switch_on() {
        for value in ["", "0", "true"] {
            assert_eq!(with(&[(NO_PRELOAD_ENV, value)]), ALL);
        }
    }

    #[test]
    fn each_variable_turns_off_its_own_request() {
        assert_eq!(
            with(&[(NO_PRELOAD_ENV, "1")]),
            Requests {
                preload: false,
                ..ALL
            }
        );
        assert_eq!(
            with(&[(NO_ENCRYPTION_REQUEST_ENV, "1")]),
            Requests {
                encryption_state: false,
                ..ALL
            }
        );
        assert_eq!(
            with(&[(NO_MEMBERS_REQUEST_ENV, "1")]),
            Requests {
                members: false,
                ..ALL
            }
        );
    }
}
