//! call_ui.rs — "Present in Call…" (INTEGRATION-PLAN A5, ADR 0016).
//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Decks never captures itself and never hands frames to anyone: Mandelbrot
//! shares into the call, through the ScreenCast portal, whatever the person
//! picks in the desktop's own picker. This item is a shortcut to that. It
//! starts the slide show, then asks Mandelbrot to open its Share Screen
//! picker (its `app.share-screen` action, over
//! `org.freedesktop.Application.ActivateAction`), where the slide window,
//! titled "<deck> — Slide Show", is the one to pick.
//!
//! The item shows only while Mandelbrot is running: its bus name is watched,
//! and the menu item is hidden while the action is disabled. Inside Flatpak
//! that needs `--talk-name=org.tunaos.mandelbrot`; without it the name is
//! never seen and the item never shows.

use adw::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;

/// The action ADR 0016 names; both sides keep it.
pub(crate) const SHARE_ACTION: &str = "share-screen";

fn menu_section() -> gio::Menu {
    let section = gio::Menu::new();
    let item = gio::MenuItem::new(Some("Present in _Call…"), Some("app.present-in-call"));
    item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
    section.append_item(&item);
    section
}

/// Register `app.present-in-call` and its menu item.
pub(crate) fn register(app: &adw::Application, window: &adw::ApplicationWindow, header: &adw::HeaderBar) {
    if let Some(menu) = suite_common::menus::primary_menu(header.upcast_ref()) {
        menu.insert_section(1, None, &menu_section());
    }
    let act = gio::SimpleAction::new("present-in-call", None);
    let win = window.downgrade();
    let app2 = app.clone();
    act.connect_activate(move |_, _| {
        app2.activate_action("present", None);
        let win = win.clone();
        glib::spawn_future_local(async move {
            if suite_common::chat_share::activate(SHARE_ACTION, None).await.is_err() {
                // A Mandelbrot without Share Screen, or one that went
                // away: say how to share by hand rather than nothing.
                let window = win.upgrade();
                suite_common::show_error_dialog(
                    window.as_ref(),
                    &suite_common::i18n("Could Not Start Sharing"),
                    &suite_common::i18n("Mandelbrot did not open its screen sharing. In the call, choose Share Screen and pick the window ending in \u{201c}Slide Show\u{201d}."),
                );
            }
        });
    });
    suite_common::chat_share::enable_while_running(&act);
    app.add_action(&act);
    suite_common::actions::register_labels(&[("app.present-in-call", &suite_common::i18n("Present in Call…"))]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_item_hides_while_mandelbrot_is_not_running() {
        let m = menu_section();
        assert_eq!(
            m.item_attribute_value(0, "action", None).and_then(|v| v.str().map(str::to_owned)).as_deref(),
            Some("app.present-in-call")
        );
        assert_eq!(
            m.item_attribute_value(0, "hidden-when", None).and_then(|v| v.str().map(str::to_owned)).as_deref(),
            Some("action-disabled")
        );
    }

    #[test]
    fn the_palette_has_a_name_for_present_in_call() {
        suite_common::gtk_test::run(|| {
            let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
            app.register(gio::Cancellable::NONE).expect("register");
            let window = suite_common::SuiteWindow::new(&app, "Decks", Vec::new(), Vec::new()).window;
            register(&app, &window, &adw::HeaderBar::new());
            assert_eq!(
                suite_common::actions::label_for("app.present-in-call").as_deref(),
                Some("Present in Call…")
            );
        });
    }
}
