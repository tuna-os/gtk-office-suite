// new_document.rs — `--new-document`, the desktop file's "New …" action
// for desktops that run its `Exec=` line (#2837).
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::i18n;
use gtk4::{gio, glib, prelude::*};
use libadwaita as adw;

/// `--new-document`: the desktop file's "New …" action for a desktop that
/// runs its `Exec=` line. A running instance is asked over D-Bus and this
/// process exits; otherwise this one becomes the app and starts with the new
/// document. Either way it is the `new` action, so both routes behave alike.
pub fn register_option(app: &adw::Application) {
    app.add_main_option(
        "new-document",
        glib::Char::from(0u8),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        &i18n("Start with a new, empty document"),
        None,
    );
    app.connect_handle_local_options(|app, options| {
        if !options.contains("new-document") {
            return std::ops::ControlFlow::Continue(());
        }
        if let Err(e) = app.register(gio::Cancellable::NONE) {
            eprintln!("{}: {e}", app.application_id().unwrap_or_default());
            return std::ops::ControlFlow::Break(glib::ExitCode::FAILURE);
        }
        if app.is_remote() {
            app.activate_action("new", None);
            return std::ops::ControlFlow::Break(glib::ExitCode::SUCCESS);
        }
        // This process is the app. `run` activates it next, which makes its
        // first window (recovering a crashed session if there is one), and
        // `new` follows once the loop runs, so it finds that window rather
        // than racing it: a second activation would open a second window in
        // an app that decides by `active_window`, which is not set yet.
        let app = app.clone();
        glib::idle_add_local_once(move || app.activate_action("new", None));
        std::ops::ControlFlow::Continue(())
    });
}
