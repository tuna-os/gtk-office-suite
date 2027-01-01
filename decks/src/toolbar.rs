// toolbar.rs — Decks editing toolbar.
// SPDX-License-Identifier: GPL-3.0-or-later

use gtk4::{self as gtk, prelude::*};

/// Build the Decks editing toolbar with formatting and present buttons.
pub fn build_decks_toolbar() -> gtk::Box {
    // libadwaita's toolbar style pads the bar on every side; with only
    // side margins its buttons sat flush against the header bar.
    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    toolbar.add_css_class("toolbar");

    let bold = gtk::ToggleButton::builder()
        .icon_name("format-text-bold-symbolic").tooltip_text("Bold").build();
    let italic = gtk::ToggleButton::builder()
        .icon_name("format-text-italic-symbolic").tooltip_text("Italic").build();
    let underline = gtk::ToggleButton::builder()
        .icon_name("format-text-underline-symbolic").tooltip_text("Underline").build();
    let group = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    for btn in [&bold, &italic, &underline] {
        btn.add_css_class("flat");
        suite_common::apply_touch_target(btn);
        group.append(btn);
    }
    toolbar.append(&group);

    // The Insert buttons go between these and Present (insert_bar.rs).

    // At the far end, apart from the editing buttons. It was a flat
    // suggested action: white on the light style's white bar, so invisible.
    let present = gtk::Button::builder()
        .icon_name("media-playback-start-symbolic").tooltip_text("Present (F5)").action_name("app.present").build();
    present.add_css_class("flat");
    present.set_hexpand(true);
    present.set_halign(gtk::Align::End);
    suite_common::apply_touch_target(&present);
    toolbar.append(&present);

    toolbar
}
