//! What a bridge says about its ghost users in their profile: the
//! `com.beeper.bridge.*` fields of MSC4133 extended profiles, as mautrix
//! bridges set them (mautrix-go `event.BeeperProfileExtra`).

use serde_json::Value;

const REMOTE_ID: &str = "com.beeper.bridge.remote_id";
const IDENTIFIERS: &str = "com.beeper.bridge.identifiers";
const SERVICE: &str = "com.beeper.bridge.service";
const NETWORK: &str = "com.beeper.bridge.network";
const IS_BRIDGE_BOT: &str = "com.beeper.bridge.is_bridge_bot";
const IS_NETWORK_BOT: &str = "com.beeper.bridge.is_network_bot";

/// The bridge fields of a user's profile. Empty for a user no bridge
/// describes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GhostProfile {
    /// The user's ID on the remote network.
    pub remote_id: Option<String>,
    /// How the remote network identifies the user, as URIs such as
    /// `tel:+15551234567`.
    pub identifiers: Vec<String>,
    /// The bridge type, e.g. `whatsapp`.
    pub service: Option<String>,
    /// The remote network, e.g. `whatsapp`.
    pub network: Option<String>,
    /// Whether this is the bridge's own bot.
    pub is_bridge_bot: bool,
    /// Whether this is a bot on the remote network.
    pub is_network_bot: bool,
}

impl GhostProfile {
    /// Read the fields from a profile, through `get`, which returns the
    /// value of a field by name. A field of the wrong type counts as unset.
    pub fn from_fields<'a>(get: impl Fn(&str) -> Option<&'a Value>) -> Self {
        let string = |key: &str| {
            get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        };
        let flag = |key: &str| get(key).and_then(Value::as_bool).unwrap_or(false);
        let identifiers = get(IDENTIFIERS)
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        Self {
            remote_id: string(REMOTE_ID),
            identifiers,
            service: string(SERVICE),
            network: string(NETWORK),
            is_bridge_bot: flag(IS_BRIDGE_BOT),
            is_network_bot: flag(IS_NETWORK_BOT),
        }
    }

    /// Whether a bridge describes this user at all.
    pub fn is_ghost(&self) -> bool {
        *self != Self::default()
    }

    /// Whether this user is a bot, of the bridge or of the remote network.
    pub fn is_bot(&self) -> bool {
        self.is_bridge_bot || self.is_network_bot
    }

    /// The identifiers to show a person: a phone number or an email address
    /// without its URI scheme, anything else as the bridge gave it.
    pub fn display_identifiers(&self) -> Vec<String> {
        self.identifiers
            .iter()
            .map(|id| {
                ["tel:", "mailto:"]
                    .iter()
                    .find_map(|scheme| id.strip_prefix(scheme))
                    .unwrap_or(id)
                    .to_owned()
            })
            .collect()
    }
}

/// Whether a profile marks its user as a bot, of the bridge or of the remote
/// network. `None` if it has neither field; a field of the wrong type counts as
/// unset.
pub fn bot_flag<'a>(get: impl Fn(&str) -> Option<&'a Value>) -> Option<bool> {
    [IS_BRIDGE_BOT, IS_NETWORK_BOT]
        .into_iter()
        .filter_map(|key| get(key).and_then(Value::as_bool))
        .reduce(|a, b| a || b)
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, json};

    use super::*;

    fn profile(value: &Value) -> GhostProfile {
        let map: &Map<String, Value> = value.as_object().unwrap();
        GhostProfile::from_fields(|key| map.get(key))
    }

    #[test]
    fn whatsapp_ghost() {
        let ghost = profile(&json!({
            "displayname": "Alice",
            "com.beeper.bridge.remote_id": "15551234567",
            "com.beeper.bridge.identifiers": ["tel:+15551234567"],
            "com.beeper.bridge.service": "whatsapp",
            "com.beeper.bridge.network": "whatsapp",
            "com.beeper.bridge.is_network_bot": false,
        }));
        assert_eq!(ghost.remote_id.as_deref(), Some("15551234567"));
        assert_eq!(ghost.service.as_deref(), Some("whatsapp"));
        assert_eq!(ghost.network.as_deref(), Some("whatsapp"));
        assert!(ghost.is_ghost());
        assert!(!ghost.is_bot());
        assert_eq!(ghost.display_identifiers(), ["+15551234567"]);
    }

    #[test]
    fn bots() {
        let bridge_bot = profile(&json!({ "com.beeper.bridge.is_bridge_bot": true }));
        assert!(bridge_bot.is_bot() && bridge_bot.is_bridge_bot);
        let network_bot = profile(&json!({ "com.beeper.bridge.is_network_bot": true }));
        assert!(network_bot.is_bot() && !network_bot.is_bridge_bot);
    }

    #[test]
    fn either_bot_field_answers_the_bot_flag() {
        let flag = |value: Value| {
            let map = value.as_object().unwrap();
            bot_flag(|key| map.get(key))
        };
        assert_eq!(
            flag(json!({ "com.beeper.bridge.is_bridge_bot": true })),
            Some(true)
        );
        assert_eq!(
            flag(json!({
                "com.beeper.bridge.is_bridge_bot": false,
                "com.beeper.bridge.is_network_bot": true,
            })),
            Some(true)
        );
        assert_eq!(
            flag(json!({ "com.beeper.bridge.is_network_bot": false })),
            Some(false)
        );
        assert_eq!(flag(json!({ "displayname": "Bob" })), None);
        assert_eq!(
            flag(json!({ "com.beeper.bridge.is_network_bot": "yes" })),
            None
        );
    }

    #[test]
    fn a_plain_matrix_user_is_no_ghost() {
        let user = profile(&json!({ "displayname": "Bob", "avatar_url": "mxc://a/b" }));
        assert_eq!(user, GhostProfile::default());
        assert!(!user.is_ghost());
        assert_eq!(user.display_identifiers(), Vec::<String>::new());
    }

    #[test]
    fn wrong_types_and_blanks_are_unset() {
        let ghost = profile(&json!({
            "com.beeper.bridge.remote_id": 42,
            "com.beeper.bridge.identifiers": ["", "  ", 7, "mailto:a@example.org", "signal:abc"],
            "com.beeper.bridge.service": "  ",
            "com.beeper.bridge.is_bridge_bot": "yes",
        }));
        assert_eq!(ghost.remote_id, None);
        assert_eq!(ghost.service, None);
        assert!(!ghost.is_bridge_bot);
        assert_eq!(ghost.display_identifiers(), ["a@example.org", "signal:abc"]);
    }
}
