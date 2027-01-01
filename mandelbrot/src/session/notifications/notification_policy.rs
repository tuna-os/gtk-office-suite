//! The suite's shared notification policy.
//!
//! `notification-policy` in the `org.tunaos.suite` schema is one
//! choice for every app of the suite: show `all` notifications, only
//! `mentions`, or `none`.
//!
//! The policy can only silence. It is asked after the Matrix push rules and the
//! account and session switches already said yes, so it never adds a
//! notification that those would not show:
//!
//! | Notification | `all` | `mentions` | `none` |
//! | --- | --- | --- | --- |
//! | Message in a direct chat | shown | shown | silenced |
//! | Message that mentions you, or matches a keyword | shown | shown | silenced |
//! | Reply to one of your messages | shown | shown | silenced |
//! | Any other message | shown | silenced | silenced |
//! | Invite for you | shown | shown | silenced |
//! | Incoming call | shown | shown | shown |
//!
//! What cannot be recognized as addressed to the user counts as "any other
//! message": one that could not be decrypted, or whose push actions are
//! unknown.
//!
//! **Calls ring under every policy.** The policy is about messages, which can
//! be read later; a call that does not ring is missed. To silence calls too,
//! turn notifications off for the account or the session, or use the desktop's
//! Do Not Disturb. Identity verification requests do not ask the policy either:
//! they answer something the user is doing, and are part of account security.
//!
//! Unread and highlight counts come from the SDK (`Room::update_highlight`: the
//! server's count, else the client-side one) and do not read the policy.

use std::{cell::Cell, rc::Rc};

use gtk::{gio, prelude::*};
use ruma::{
    OwnedEventId,
    events::{AnyMessageLikeEventContent, AnySyncTimelineEvent, room::message::Relation},
};

use crate::utils::matrix::AnySyncOrStrippedTimelineEvent;

/// The schema shared by the apps of the suite.
const SCHEMA: &str = "org.tunaos.suite";
/// The key of the policy in the shared schema.
pub(crate) const KEY: &str = "notification-policy";

/// Which notifications the user wants to see, in all the apps of the suite.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotificationPolicy {
    /// All of them.
    #[default]
    All,
    /// Only those that are addressed to the user.
    Mentions,
    /// None of them.
    None,
}

impl NotificationPolicy {
    /// The choices, in the order the settings list them.
    pub(crate) const ALL: [Self; 3] = [Self::All, Self::Mentions, Self::None];

    /// The policy for the given value of the setting.
    ///
    /// An unknown value silences nothing.
    pub(crate) fn from_setting(value: &str) -> Self {
        match value {
            "mentions" => Self::Mentions,
            "none" => Self::None,
            _ => Self::All,
        }
    }

    /// The value of the setting for this policy.
    pub(crate) fn as_setting(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Mentions => "mentions",
            Self::None => "none",
        }
    }

    /// Whether this policy lets the given kind of notification through.
    pub(super) fn allows(self, kind: NotificationKind) -> bool {
        match kind {
            NotificationKind::Call => true,
            NotificationKind::Invite | NotificationKind::AddressedMessage => self != Self::None,
            NotificationKind::OtherMessage => self == Self::All,
        }
    }
}

/// The kinds of notifications that the policy tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NotificationKind {
    /// An incoming call.
    Call,
    /// An invite for our own user.
    Invite,
    /// A message in a direct chat, a mention, or a reply to our own user.
    AddressedMessage,
    /// Any other message.
    OtherMessage,
}

/// The current policy, kept up to date with the shared setting.
#[derive(Debug)]
pub(super) struct NotificationPolicySetting {
    policy: Rc<Cell<NotificationPolicy>>,
    /// Kept alive to be told about changes.
    _settings: Option<gio::Settings>,
}

impl NotificationPolicySetting {
    /// Follow the policy in the given settings.
    ///
    /// Without settings, nothing is silenced.
    fn new(settings: Option<gio::Settings>) -> Self {
        let policy = Rc::new(Cell::new(NotificationPolicy::default()));

        if let Some(settings) = &settings {
            let policy_clone = policy.clone();
            settings.connect_changed(Some(KEY), move |settings, _| {
                policy_clone.set(NotificationPolicy::from_setting(&settings.string(KEY)));
            });
            // GSettings only reports changes of a key that was read after connecting to the
            // signal.
            policy.set(NotificationPolicy::from_setting(&settings.string(KEY)));
        }

        Self {
            policy,
            _settings: settings,
        }
    }

    /// The current policy.
    pub(super) fn get(&self) -> NotificationPolicy {
        self.policy.get()
    }

    /// Set the current policy, without going through the shared setting.
    #[cfg(test)]
    pub(super) fn set_for_tests(&self, policy: NotificationPolicy) {
        self.policy.set(policy);
    }
}

impl Default for NotificationPolicySetting {
    fn default() -> Self {
        Self::new(shared_settings())
    }
}

/// The shared settings, or `None` where the schema or the key is not installed:
/// `gio::Settings::new()` aborts then.
pub(crate) fn shared_settings() -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    schema.has_key(KEY).then(|| gio::Settings::new(SCHEMA))
}

/// Whether a value set in these settings reaches the other apps of the suite,
/// and theirs this one. Asked of the storage that `GLib` chose, not of the
/// sandbox, so that it also holds in a sandbox with dconf access.
pub(crate) fn is_shared(settings: &gio::Settings) -> bool {
    let backend = settings.property::<gio::SettingsBackend>("backend");
    // Only dconf stores settings for every app: a keyfile is in the app's own
    // directory in a sandbox, and memory is gone with the process.
    backend.type_().name() == "DConfSettingsBackend"
}

/// The ID of the event that the given event replies to, if any.
///
/// The latest event of a thread, that messages in the thread point to for
/// clients without support for threads, does not count.
pub(super) fn replied_to_event_id(event: &AnySyncOrStrippedTimelineEvent) -> Option<OwnedEventId> {
    let AnySyncOrStrippedTimelineEvent::Sync(event) = event else {
        return None;
    };
    let AnySyncTimelineEvent::MessageLike(event) = &**event else {
        return None;
    };

    match event.original_content()? {
        AnyMessageLikeEventContent::RoomMessage(content) => reply_target(content.relates_to?),
        AnyMessageLikeEventContent::Sticker(content) => reply_target(content.relates_to?),
        _ => None,
    }
}

/// The ID of the event that the given relation replies to, if any.
fn reply_target<C>(relation: Relation<C>) -> Option<OwnedEventId> {
    match relation {
        Relation::Reply(reply) => Some(reply.in_reply_to.event_id),
        Relation::Thread(thread) if !thread.is_falling_back => {
            thread.in_reply_to.map(|in_reply_to| in_reply_to.event_id)
        }
        _ => None,
    }
}

/// The shared settings, in memory.
#[cfg(test)]
pub(crate) fn memory_settings() -> gio::Settings {
    let dir = tempfile::tempdir().expect("temporary directory should be created");
    std::fs::write(
        dir.path().join("org.tunaos.suite.gschema.xml"),
        include_str!("../../../data/org.tunaos.suite.gschema.xml"),
    )
    .expect("schema should be written");
    let status = std::process::Command::new("glib-compile-schemas")
        .arg(dir.path())
        .status()
        .expect("glib-compile-schemas should run");
    assert!(status.success());

    let schema = gio::SettingsSchemaSource::from_directory(dir.path(), None, false)
        .expect("compiled schema should load")
        .lookup(SCHEMA, false)
        .expect("schema should be found");
    gio::Settings::new_full(&schema, Some(&gio::memory_settings_backend_new()), None)
}

#[cfg(test)]
mod tests {
    use gtk::glib;
    use ruma::{event_id, serde::Raw};
    use serde_json::json;

    use super::*;

    fn message(relates_to: &serde_json::Value) -> AnySyncOrStrippedTimelineEvent {
        let raw: Raw<AnySyncTimelineEvent> = serde_json::from_value(json!({
            "event_id": "$reply",
            "origin_server_ts": 1000,
            "sender": "@alice:example.org",
            "type": "m.room.message",
            "content": {
                "msgtype": "m.text",
                "body": "Hello there",
                "m.relates_to": relates_to,
            }
        }))
        .unwrap();
        AnySyncOrStrippedTimelineEvent::Sync(Box::new(raw.deserialize().unwrap()))
    }

    #[test]
    fn policy_matrix() {
        use NotificationKind::*;

        for (value, call, invite, addressed, other) in [
            ("all", true, true, true, true),
            ("mentions", true, true, true, false),
            ("none", true, false, false, false),
            ("not-a-policy", true, true, true, true),
        ] {
            let policy = NotificationPolicy::from_setting(value);
            assert_eq!(policy.allows(Call), call, "call, {value}");
            assert_eq!(policy.allows(Invite), invite, "invite, {value}");
            assert_eq!(
                policy.allows(AddressedMessage),
                addressed,
                "addressed message, {value}"
            );
            assert_eq!(policy.allows(OtherMessage), other, "other message, {value}");
        }
    }

    #[test]
    fn change_applies_live() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let settings = memory_settings();
                settings.set_string(KEY, "mentions").unwrap();

                let setting = NotificationPolicySetting::new(Some(settings.clone()));
                assert_eq!(setting.get(), NotificationPolicy::Mentions);

                for (value, policy) in [
                    ("none", NotificationPolicy::None),
                    ("all", NotificationPolicy::All),
                    ("mentions", NotificationPolicy::Mentions),
                ] {
                    settings.set_string(KEY, value).unwrap();
                    while context.iteration(false) {}
                    assert_eq!(setting.get(), policy, "{value}");
                }
            })
            .unwrap();
    }

    #[test]
    fn missing_schema_silences_nothing() {
        let setting = NotificationPolicySetting::new(None);
        assert_eq!(setting.get(), NotificationPolicy::All);
    }

    #[test]
    fn reply_is_found_but_thread_fallback_is_not() {
        let reply = message(&json!({ "m.in_reply_to": { "event_id": "$mine" } }));
        assert_eq!(
            replied_to_event_id(&reply).as_deref(),
            Some(event_id!("$mine"))
        );

        let thread = |is_falling_back: bool| {
            message(&json!({
                "rel_type": "m.thread",
                "event_id": "$root",
                "m.in_reply_to": { "event_id": "$mine" },
                "is_falling_back": is_falling_back,
            }))
        };
        assert_eq!(
            replied_to_event_id(&thread(false)).as_deref(),
            Some(event_id!("$mine"))
        );
        assert_eq!(replied_to_event_id(&thread(true)), None);
    }

    /// The counts of a room come from the SDK. This guards against the policy
    /// being wired into them: a silenced message is still unread.
    #[test]
    fn unread_counts_do_not_read_the_policy() {
        let room = include_str!("../room/mod.rs");
        assert!(room.contains("unread_notification_counts()"));
        assert!(room.contains("num_unread_notifications()"));

        for source in [room, include_str!("../room/highlight_flags.rs")] {
            assert!(!source.contains("notification_policy"));
            assert!(!source.contains("NotificationPolicy"));
            assert!(!source.contains(KEY));
        }
    }
}
