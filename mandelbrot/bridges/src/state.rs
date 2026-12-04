//! Bridge and per-login connection state (mautrix `status.BridgeState`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

open_string_enum! {
    /// What a bridge, or one of its logins, is doing.
    pub enum BridgeStateEvent {
        /// Global: the bridge is starting.
        Starting => "STARTING",
        /// Global: the bridge has no configuration.
        Unconfigured => "UNCONFIGURED",
        /// Global: the bridge is running.
        Running => "RUNNING",
        /// Global: the bridge can't be reached.
        BridgeUnreachable => "BRIDGE_UNREACHABLE",
        /// Login: connecting to the network.
        Connecting => "CONNECTING",
        /// Login: fetching history.
        Backfilling => "BACKFILLING",
        /// Login: connected.
        Connected => "CONNECTED",
        /// Login: briefly disconnected; it will reconnect by itself.
        TransientDisconnect => "TRANSIENT_DISCONNECT",
        /// Login: the network rejected the credentials.
        BadCredentials => "BAD_CREDENTIALS",
        /// Login: failed for another reason.
        UnknownError => "UNKNOWN_ERROR",
        /// Login: logged out.
        LoggedOut => "LOGGED_OUT",
    }
}

/// How healthy a state is, for picking an icon and a style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    /// Working.
    Ok,
    /// Working on it; no user action needed.
    Busy,
    /// Not working; the user should act.
    Error,
    /// Not known.
    Unknown,
}

impl BridgeStateEvent {
    /// How healthy this state is.
    pub fn health(&self) -> Health {
        match self {
            Self::Running | Self::Connected | Self::Backfilling => Health::Ok,
            Self::Starting | Self::Connecting | Self::TransientDisconnect => Health::Busy,
            Self::Unconfigured
            | Self::BridgeUnreachable
            | Self::BadCredentials
            | Self::UnknownError
            | Self::LoggedOut => Health::Error,
            Self::Other(_) => Health::Unknown,
        }
    }
}

open_string_enum! {
    /// What the bridge asks the user to do.
    pub enum UserAction {
        /// Open the network's own app (e.g. to approve the login).
        OpenNative => "OPEN_NATIVE",
        /// Log in again.
        Relogin => "RELOGIN",
        /// Restart the bridge.
        Restart => "RESTART",
    }
}

/// The remote account of a login.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct RemoteProfile {
    /// Phone number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    /// Email address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Username.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `mxc://` avatar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
}

impl RemoteProfile {
    /// The best single line to identify the account.
    pub fn label(&self) -> Option<&str> {
        [&self.name, &self.username, &self.phone, &self.email]
            .into_iter()
            .find_map(|v| v.as_deref().filter(|s| !s.is_empty()))
    }
}

/// A bridge state report.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct BridgeState {
    /// The state.
    #[serde(rename = "state_event")]
    pub state: BridgeStateEvent,
    /// Unix seconds when the state was reported.
    #[serde(default)]
    pub timestamp: Option<i64>,
    /// Seconds the report stays valid.
    #[serde(default)]
    pub ttl: Option<i64>,
    /// Who reported it (`bridge`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Machine-readable error code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Human-readable message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// What the user should do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_action: Option<UserAction>,
    /// The remote account ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_id: Option<String>,
    /// The remote account name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_name: Option<String>,
    /// The remote account profile.
    #[serde(default)]
    pub remote_profile: RemoteProfile,
    /// Extra information (`notice`, …).
    #[serde(default)]
    pub info: BTreeMap<String, serde_json::Value>,
}

impl BridgeState {
    /// Whether the user has to do something about this login.
    pub fn needs_relogin(&self) -> bool {
        matches!(self.user_action, Some(UserAction::Relogin))
            || matches!(
                self.state,
                BridgeStateEvent::BadCredentials | BridgeStateEvent::LoggedOut
            )
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parses_login_state() {
        let state: BridgeState = serde_json::from_value(json!({
            "state_event": "BAD_CREDENTIALS",
            "timestamp": 1_764_000_000,
            "ttl": 3600,
            "source": "bridge",
            "error": "wa-logged-out",
            "message": "You were logged out from another device",
            "user_action": "RELOGIN",
            "remote_id": "15550199",
            "remote_profile": {"phone": "+15550199", "name": "Me"}
        }))
        .unwrap();
        assert_eq!(state.state.health(), Health::Error);
        assert!(state.needs_relogin());
        assert_eq!(state.remote_profile.label(), Some("Me"));
    }

    #[test]
    fn unknown_state_is_kept() {
        let state: BridgeState =
            serde_json::from_value(json!({"state_event": "SLEEPING"})).unwrap();
        assert_eq!(state.state.as_str(), "SLEEPING");
        assert_eq!(state.state.health(), Health::Unknown);
        assert!(!state.needs_relogin());
    }
}
