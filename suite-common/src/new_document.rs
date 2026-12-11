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
        app.activate_action("new", None);
        if app.is_remote() {
            std::ops::ControlFlow::Break(glib::ExitCode::SUCCESS)
        } else {
            // Run as usual; its `activate` finds the window `new` made.
            std::ops::ControlFlow::Continue(())
        }
    });
}
