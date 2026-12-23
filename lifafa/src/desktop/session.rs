//! What the app has to ask the desktop itself, over GTK's head.
//!
//! Its settings (GNOME's `org.gnome.desktop.interface` and kin), which the
//! locale and GTK know nothing about: the clock format (#173), the
//! monospace font (#181). Read through the settings portal, which works
//! inside the Flatpak sandbox and on the host alike, or — outside the
//! sandbox, when no portal answers — straight from GSettings where the
//! schema is installed. Whether it wants quiet, for a new-mail sound (#292).
//!
//! And its window manager, when the window has to come to the front and
//! `present` is not enough to get it there: see [`present_window`].

/// The string value of `key` in `namespace`, if the desktop has one.
pub(crate) fn setting(namespace: &str, key: &str) -> Option<String> {
    let portal = portal_setting(namespace, key).and_then(|v| v.str().map(str::to_string));
    if portal.is_some() || std::env::var_os("FLATPAK_ID").is_some() {
        return portal;
    }
    use gtk::gio::prelude::SettingsExt;
    let settings = host_settings(namespace)?;
    Some(settings.string(key).as_str().to_string())
}

/// The boolean value of `key` in `namespace`, if the desktop has one.
fn flag(namespace: &str, key: &str) -> Option<bool> {
    let portal = portal_setting(namespace, key).and_then(|v| v.get::<bool>());
    if portal.is_some() || std::env::var_os("FLATPAK_ID").is_some() {
        return portal;
    }
    use gtk::gio::prelude::SettingsExt;
    let settings = host_settings(namespace)?;
    Some(settings.boolean(key))
}

/// Whether Tuna's dictation input method is among the user's input sources:
/// every text field takes dictation then, Lifafa's included (#3040).
pub(crate) fn dictation_input_enabled() -> bool {
    const NAMESPACE: &str = "org.gnome.desktop.input-sources";
    let portal = portal_setting(NAMESPACE, "sources");
    if portal.is_some() || std::env::var_os("FLATPAK_ID").is_some() {
        return portal.is_some_and(|v| has_tuna_dictation(&v));
    }
    use gtk::gio::prelude::SettingsExt;
    host_settings(NAMESPACE).is_some_and(|s| has_tuna_dictation(&s.value("sources")))
}

/// Whether `sources`, GNOME's `a(ss)` of input source kinds and names, holds
/// tuna-desktop's IBus dictation engine. Any other type holds nothing.
fn has_tuna_dictation(sources: &gtk::glib::Variant) -> bool {
    sources
        .get::<Vec<(String, String)>>()
        .is_some_and(|s| s.iter().any(|(k, n)| k == "ibus" && n == "tuna-dictation"))
}

/// Read on the main thread, as dates are drawn: hence the portal call with
/// a timeout (#691).
fn portal_setting(namespace: &str, key: &str) -> Option<gtk::glib::Variant> {
    use gtk::glib::prelude::ToVariant;
    let reply = super::portal::call(
        "org.freedesktop.portal.Settings",
        "ReadOne",
        &(namespace, key).to_variant(),
    )?;
    Some(super::portal::unboxed(reply.try_child_value(0)?))
}

/// GSettings for `namespace`, where its schema is installed: looking a
/// missing schema up is fatal to GLib, so it is asked for first.
fn host_settings(namespace: &str) -> Option<gtk::gio::Settings> {
    let source = gtk::gio::SettingsSchemaSource::default()?;
    source.lookup(namespace, true)?;
    Some(gtk::gio::Settings::new(namespace))
}

/// Whether the desktop wants to stay quiet: GNOME's Do Not Disturb. It is
/// not among the settings the portal shares, so inside the Flatpak nothing
/// can be seen and the answer is no.
///
/// GNOME's event-sounds flag, which Settings → Sound → Alert Sound → None
/// clears, was honoured here too. It silenced the new-mail sound for anyone
/// who had switched the desktop's alert sound off, which is just who turns
/// a mail client's own sound on, while the Play button in Settings still
/// played (#337). The switch in Settings is the person's word on it.
pub(crate) fn quiet() -> bool {
    flag("org.gnome.desktop.notifications", "show-banners") == Some(false)
}

/// The desktop's monospace font as a Pango description, "Monospace 10"
/// where the desktop names none.
pub(crate) fn monospace_font() -> String {
    setting("org.gnome.desktop.interface", "monospace-font-name")
        .filter(|f| !f.trim().is_empty())
        .unwrap_or_else(|| "Monospace 10".to_string())
}

/// Bring `window` to the front, for a click that happened somewhere else:
/// the tray icon, a notification, a second launch.
///
/// `gtk_window_present` on its own does not do it on X11. A window manager
/// there refuses to raise a window when the request carries a timestamp
/// older than the last thing the user did: that is how an app that takes
/// its time starting is kept from stealing the focus from whatever the
/// person went on to do. GTK fills the timestamp in from the last input
/// event *this* process saw, and a tray click is the panel's event, not
/// ours, so the timestamp is however long ago the window was last touched.
/// It loses the comparison, and muffin (Cinnamon), mutter, xfwm4 and their
/// kin leave the window behind the one in front, flagged as wanting
/// attention (#247).
///
/// The way to say "the user asked for this, now" is a timestamp of zero:
/// the window manager then reads the current time off the server and
/// honours the request. GTK never sends that itself, so the request goes
/// out by hand, after `present` has mapped the window. Wayland has no such
/// message — a compositor only raises a window for an activation token the
/// launcher passed us, which `present` already spends (#187) — so this is
/// X11's alone, Xwayland included.
pub(crate) fn present_window(window: &impl gtk::prelude::IsA<gtk::Window>) {
    use gtk::prelude::*;
    let window = window.as_ref();
    window.set_visible(true);
    window.present();
    let Some(surface) = window.surface() else {
        return;
    };
    if !surface.display().type_().name().starts_with("GdkX11") {
        return;
    }
    if let Ok(toplevel) = surface.downcast::<gtk::gdk::Toplevel>() {
        toplevel.focus(gtk::gdk::CURRENT_TIME);
    }
}

#[cfg(test)]
mod tests {
    use super::has_tuna_dictation;
    use gtk::glib::prelude::ToVariant;

    #[test]
    fn tuna_dictation_is_found_only_as_an_ibus_source() {
        let has = |sources: &[(&str, &str)]| has_tuna_dictation(&sources.to_variant());
        assert!(has(&[("xkb", "us"), ("ibus", "tuna-dictation")]));
        assert!(!has(&[]));
        assert!(!has(&[("xkb", "us")]));
        assert!(!has(&[("xkb", "tuna-dictation")]));
        assert!(!has_tuna_dictation(&"tuna-dictation".to_variant()));
    }
}
