//! The row of Settings → General for the suite's shared notification policy
//! (#3290). It is the suite's own key, not a copy in Lifafa's settings. Its
//! value is private to the app in the Flatpak, and the row says which it is.

use adw::prelude::*;
use gtk::{gio, glib};

use crate::desktop::notification_policy::{is_shared, NotificationPolicy, KEY};
use crate::i18n::i18n;

/// What the row says about the reach of the choice: promise the other apps
/// only where the setting really is `shared` with them.
fn subtitle(shared: bool) -> String {
    if shared {
        i18n("Shared with the other apps of the suite.")
    } else {
        i18n("For this app only. The other apps of the suite keep their own choice.")
    }
}

/// The row, bound both ways to the policy in `settings`. The binding also
/// greys it out while an administrator has locked the key, where the settings
/// are in dconf. Without settings (no schema installed) the row is hidden.
pub(super) fn policy_row(settings: Option<&gio::Settings>) -> adw::ComboRow {
    let row = adw::ComboRow::default();
    row.set_title(&i18n("Notify about"));
    row.set_subtitle(&subtitle(settings.is_some_and(is_shared)));
    super::super::rows::no_truncate(&row);
    let labels = NotificationPolicy::ALL.map(|policy| match policy {
        NotificationPolicy::All => i18n("All mail"),
        NotificationPolicy::Mentions => i18n("Only mail addressed to you"),
        NotificationPolicy::None => i18n("None"),
    });
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    row.set_model(Some(&gtk::StringList::new(&labels)));
    row.set_visible(settings.is_some());
    if let Some(settings) = settings {
        settings
            .bind(KEY, &row, "selected")
            .mapping(|value, _| {
                let policy = NotificationPolicy::from_setting(value.str()?);
                let at = NotificationPolicy::ALL.iter().position(|p| *p == policy)?;
                Some((at as u32).to_value())
            })
            .set_mapping(|value, _| {
                let at = value.get::<u32>().ok()? as usize;
                let policy = NotificationPolicy::ALL.get(at)?;
                Some(glib::Variant::from(policy.as_setting()))
            })
            .build();
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::notification_policy::memory_settings;

    #[test]
    fn the_row_follows_the_shared_setting_and_writes_it() {
        suite_common::gtk_test::run(|| {
            let settings = memory_settings();
            settings.set_string(KEY, "mentions").unwrap();
            let row = policy_row(Some(&settings));
            assert!(row.is_visible() && row.is_sensitive());
            assert_eq!(row.selected(), 1);

            // Changed elsewhere: the row follows, and writes nothing back.
            settings.set_string(KEY, "none").unwrap();
            while glib::MainContext::default().iteration(false) {}
            assert_eq!(row.selected(), 2);
            assert_eq!(settings.string(KEY), "none");

            row.set_selected(0);
            assert_eq!(settings.string(KEY), "all");
        });
    }

    #[test]
    fn the_row_promises_the_other_apps_only_when_shared() {
        assert!(subtitle(true).starts_with("Shared with the other apps"));
        assert!(subtitle(false).starts_with("For this app only."));
        suite_common::gtk_test::run(|| {
            // A backend private to the process, as the Flatpak's keyfile is
            // private to the app.
            let row = policy_row(Some(&memory_settings()));
            assert_eq!(row.subtitle().unwrap(), subtitle(false));
        });
    }

    #[test]
    fn the_row_is_hidden_without_the_schema() {
        suite_common::gtk_test::run(|| assert!(!policy_row(None).is_visible()));
    }
}
