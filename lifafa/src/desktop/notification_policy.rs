//! The suite's shared notification policy, as mail follows it (#3290).
//!
//! `notification-policy` in the `org.tunaos.suite` schema is one choice for
//! every app of the suite: `all` notifications, only `mentions`, or `none`.
//! It can only silence: it is asked on top of Settings' own switches, and
//! never adds a notification those would not show.
//!
//! | Notification | `all` | `mentions` | `none` |
//! | --- | --- | --- | --- |
//! | New mail with one of the user's addresses in To | shown | shown | silenced |
//! | Other new mail (only in Cc, Bcc, a mailing list) | shown | silenced | silenced |
//! | Read receipt | shown | shown | silenced |
//! | Verification code, with Always notify about codes on | shown | shown | shown |
//!
//! The new-mail sound follows the notification. Calendar reminders, mail
//! errors and a composer or the assistant being ready do not ask the
//! policy: they are not incoming messages. Neither do the unread, tray and
//! badge counts.
//!
//! The setting is read at each decision, so a change applies at once.

use gtk::gio;
use gtk::prelude::*;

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

/// The kinds of notifications that the policy tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotificationKind {
    /// New mail with one of the user's own addresses in To.
    AddressedMail,
    /// Any other new mail.
    OtherMail,
    /// A read receipt that came back.
    Receipt,
    /// Mail with a verification code, when Settings always notifies about
    /// codes.
    Code,
}

impl NotificationPolicy {
    /// The choices, in the order Settings lists them.
    pub(crate) const ALL: [Self; 3] = [Self::All, Self::Mentions, Self::None];

    /// The policy for a value of the setting. An unknown one silences
    /// nothing.
    pub(crate) fn from_setting(value: &str) -> Self {
        match value {
            "mentions" => Self::Mentions,
            "none" => Self::None,
            _ => Self::All,
        }
    }

    /// The setting's value for this policy.
    pub(crate) fn as_setting(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Mentions => "mentions",
            Self::None => "none",
        }
    }

    /// Whether this policy lets the given kind of notification through.
    pub(crate) fn allows(self, kind: NotificationKind) -> bool {
        match kind {
            NotificationKind::Code => true,
            NotificationKind::AddressedMail | NotificationKind::Receipt => self != Self::None,
            NotificationKind::OtherMail => self == Self::All,
        }
    }

    /// The policy in the given settings. Without any, nothing is silenced.
    fn read(settings: Option<&gio::Settings>) -> Self {
        settings.map_or_else(Self::default, |s| Self::from_setting(&s.string(KEY)))
    }

    /// The policy as it is set now.
    pub(crate) fn current() -> Self {
        Self::read(shared_settings().as_ref())
    }
}

/// The shared settings, or `None` where the schema or the key is not
/// installed: `gio::Settings::new` aborts then.
pub(crate) fn shared_settings() -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    schema.has_key(KEY).then(|| gio::Settings::new(SCHEMA))
}

/// The suite's own schema over a backend in memory.
#[cfg(test)]
pub(crate) fn memory_settings() -> gio::Settings {
    let dir = suite_common_core::mail::staging_dir().unwrap();
    std::fs::write(
        dir.join("org.tunaos.suite.gschema.xml"),
        include_str!("../../../flatpak/org.tunaos.suite.gschema.xml"),
    )
    .unwrap();
    let status = std::process::Command::new("glib-compile-schemas")
        .arg(&dir)
        .status()
        .expect("glib-compile-schemas should run");
    assert!(status.success());
    let schema = gio::SettingsSchemaSource::from_directory(&dir, None, false)
        .expect("the compiled schema should load")
        .lookup(SCHEMA, false)
        .expect("the schema should be found");
    let _ = std::fs::remove_dir_all(&dir);
    gio::Settings::new_full(&schema, Some(&gio::memory_settings_backend_new()), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_matrix() {
        use NotificationKind::*;

        for (value, addressed, other, receipt) in [
            ("all", true, true, true),
            ("mentions", true, false, true),
            ("none", false, false, false),
            ("not-a-policy", true, true, true),
        ] {
            let policy = NotificationPolicy::from_setting(value);
            assert_eq!(policy.allows(AddressedMail), addressed, "to me, {value}");
            assert_eq!(policy.allows(OtherMail), other, "other mail, {value}");
            assert_eq!(policy.allows(Receipt), receipt, "receipt, {value}");
            assert!(policy.allows(Code), "code, {value}");
        }
    }

    #[test]
    fn missing_schema_silences_nothing() {
        assert_eq!(NotificationPolicy::read(None), NotificationPolicy::All);
    }

    #[test]
    fn change_applies_live() {
        let settings = memory_settings();
        assert_eq!(
            NotificationPolicy::read(Some(&settings)),
            NotificationPolicy::All
        );
        for policy in [
            NotificationPolicy::Mentions,
            NotificationPolicy::None,
            NotificationPolicy::All,
        ] {
            settings.set_string(KEY, policy.as_setting()).unwrap();
            assert_eq!(NotificationPolicy::read(Some(&settings)), policy);
        }
    }
}
