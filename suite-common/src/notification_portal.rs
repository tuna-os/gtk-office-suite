// SPDX-License-Identifier: GPL-3.0-or-later
//! What the notification portal of the running shell offers, shared by the
//! apps that answer a message from its notification (Lifafa #3040,
//! Mandelbrot #3264).
//!
//! `GNotification` cannot give a button a purpose, so those apps call
//! `org.freedesktop.portal.Notification` themselves. From version 2 of that
//! interface, a button with the purpose [`REPLY_PURPOSE`] gets a reply field
//! in the shells that list the purpose, and the typed text comes back with the
//! `ActionInvoked` signal.

use gtk4::{gio, glib};

/// The bus name of the desktop portals.
pub const BUS_NAME: &str = "org.freedesktop.portal.Desktop";
/// The object path of the desktop portals.
pub const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
/// The interface of the notification portal.
pub const INTERFACE: &str = "org.freedesktop.portal.Notification";

/// The button purpose that asks the shell for a reply field.
pub const REPLY_PURPOSE: &str = "im.reply-with-text";

/// The first version of the interface with button purposes.
const PURPOSE_VERSION: u32 = 2;

/// A value, with any variant wrapping peeled off.
fn peel(mut value: glib::Variant) -> glib::Variant {
    while value.is::<glib::Variant>() {
        value = value.child_value(0);
    }
    value
}

/// Whether the shell draws a reply field, from all the properties (`a{sv}`)
/// of the notification portal: it has version 2 or later of the interface,
/// and the `button-purpose` list of its `SupportedOptions` has the reply
/// purpose. Anything missing or malformed means no.
pub fn offers_inline_reply(properties: &glib::Variant) -> bool {
    let properties = glib::VariantDict::new(Some(properties));
    let version = properties.lookup::<u32>("version").ok().flatten();
    if version.is_none_or(|version| version < PURPOSE_VERSION) {
        return false;
    }
    let Some(options) = properties
        .lookup_value("SupportedOptions", Some(glib::VariantTy::VARDICT))
    else {
        return false;
    };
    glib::VariantDict::new(Some(&options))
        .lookup_value("button-purpose", None)
        .and_then(|purposes| peel(purposes).get::<Vec<String>>())
        .is_some_and(|purposes| purposes.iter().any(|purpose| purpose == REPLY_PURPOSE))
}

/// The text typed in the reply field, from the parameters (`av`) of
/// `ActionInvoked`: the target of the button if it has one, the platform data
/// (`a{sv}`), then the text. Blank or missing text gives none.
pub fn reply_text(parameters: &glib::Variant) -> Option<String> {
    let parameters: Vec<_> = parameters.iter().map(peel).collect();
    let platform_data = parameters
        .iter()
        .position(|value| value.type_() == glib::VariantTy::VARDICT)?;
    parameters
        .get(platform_data + 1)?
        .get::<String>()
        .filter(|text| !text.trim().is_empty())
}

/// Whether the session's shell offers a reply field in notifications. Never
/// blocks: the first call asks the portal on another thread and answers
/// false, later calls give the portal's answer. Call it once at startup, so
/// that the first notification already knows.
pub fn shell_offers_inline_reply() -> bool {
    static OFFERED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static STARTED: std::sync::Once = std::sync::Once::new();

    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("notify-portal-probe".into())
            .spawn(|| {
                let offered = query_offered().unwrap_or_else(|error| {
                    glib::g_debug!("suite-common", "notification portal: no inline reply ({error})");
                    false
                });
                let _ = OFFERED.set(offered);
            });
        if let Err(error) = spawned {
            glib::g_debug!("suite-common", "notification portal: probe not started ({error})");
        }
    });

    OFFERED.get().copied().unwrap_or(false)
}

/// Ask the portal. Blocks on D-Bus.
fn query_offered() -> Result<bool, glib::Error> {
    let connection = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    let reply = connection.call_sync(
        Some(BUS_NAME),
        OBJECT_PATH,
        "org.freedesktop.DBus.Properties",
        "GetAll",
        Some(&(INTERFACE,).into()),
        Some(glib::VariantTy::new("(a{sv})").expect("the type string is valid")),
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    )?;
    Ok(offers_inline_reply(&reply.child_value(0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk4::glib::prelude::*;

    fn properties(version: u32, purposes: &[&str]) -> glib::Variant {
        let options = glib::VariantDict::new(None);
        options.insert("button-purpose", purposes);
        let properties = glib::VariantDict::new(None);
        properties.insert("version", version);
        properties.insert_value("SupportedOptions", &options.end());
        properties.end()
    }

    #[test]
    fn inline_reply_is_offered_with_the_purpose() {
        assert!(offers_inline_reply(&properties(2, &["call.accept", REPLY_PURPOSE])));
        assert!(offers_inline_reply(&properties(3, &[REPLY_PURPOSE])));
    }

    #[test]
    fn inline_reply_is_not_offered_without_the_purpose() {
        assert!(!offers_inline_reply(&properties(2, &["call.accept"])));
        assert!(!offers_inline_reply(&properties(2, &[])));
    }

    #[test]
    fn inline_reply_is_not_offered_before_version_2() {
        assert!(!offers_inline_reply(&properties(1, &[REPLY_PURPOSE])));
        // What such a portal really answers: it has no `SupportedOptions`.
        let old = glib::VariantDict::new(None);
        old.insert("version", 1u32);
        assert!(!offers_inline_reply(&old.end()));
    }

    #[test]
    fn malformed_properties_offer_nothing() {
        assert!(!offers_inline_reply(&glib::VariantDict::new(None).end()));
        let options = glib::VariantDict::new(None);
        options.insert("button-purpose", REPLY_PURPOSE);
        let malformed = glib::VariantDict::new(None);
        malformed.insert("version", 2u32);
        malformed.insert_value("SupportedOptions", &options.end());
        assert!(!offers_inline_reply(&malformed.end()));
    }

    #[test]
    fn reply_text_follows_the_platform_data() {
        let target = ("session", "room").to_variant();
        let platform_data = glib::VariantDict::new(None);
        platform_data.insert("activation-token", "token");
        let platform_data = platform_data.end();
        let parameters = |values: &[glib::Variant]| values.to_vec().to_variant();

        assert_eq!(
            reply_text(&parameters(&[
                target.clone(),
                platform_data.clone(),
                "On my way".to_variant()
            ]))
            .as_deref(),
            Some("On my way")
        );
        assert_eq!(
            reply_text(&parameters(&[platform_data.clone(), "On my way".to_variant()])).as_deref(),
            Some("On my way")
        );
        // A target that is a string is not the text.
        assert_eq!(
            reply_text(&parameters(&["target".to_variant(), platform_data.clone()])),
            None
        );
        assert_eq!(
            reply_text(&parameters(&[target, platform_data, " \n".to_variant()])),
            None
        );
        assert_eq!(reply_text(&parameters(&[])), None);
    }
}
