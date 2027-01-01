// SPDX-License-Identifier: GPL-3.0-or-later
//
// The content stack: empty state and the scrolling grid.
// Split out of `TablesWindow::new` (#1660): same code, same order, one named
// unit per concern.

use super::*;

pub(super) fn build_stack(grid: &Grid) -> gtk4::Stack {
    let drawing_area = grid.drawing_area.clone();
    let h_adj = grid.h_adj.clone();
    let v_adj = grid.v_adj.clone();

    // ── Content stack ───────────────────────────────────────────────
    // Overlay scrollbars (GNOME idiom): thin indicators floating over
    // the grid edges instead of reserved gutters with a dead corner.
    let scroll_grid = gtk4::Overlay::new();
    scroll_grid.set_vexpand(true);
    scroll_grid.set_hexpand(true);
    let h_scroll = gtk4::Scrollbar::new(gtk4::Orientation::Horizontal, Some(&h_adj));
    let v_scroll = gtk4::Scrollbar::new(gtk4::Orientation::Vertical, Some(&v_adj));
    h_scroll.set_valign(gtk4::Align::End);
    h_scroll.set_margin_end(14); // keep clear of the vertical bar
    v_scroll.set_halign(gtk4::Align::End);
    v_scroll.set_margin_bottom(14);
    for sb in [&h_scroll, &v_scroll] {
        sb.add_css_class("overlay-indicator");
    }
    scroll_grid.set_child(Some(&drawing_area));
    scroll_grid.add_overlay(&v_scroll);
    scroll_grid.add_overlay(&h_scroll);

    let stack = gtk4::Stack::new();
    stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
    stack.set_transition_duration(200);
    let empty_page = suite_common::make_empty_state(
        "Tables",
        "Create a spreadsheet or open an existing one",
        "x-office-spreadsheet-symbolic",
        &suite_common::i18n("_New Spreadsheet"),
    );
    stack.add_titled(&empty_page, Some("empty"), "Empty");
    stack.add_titled(&scroll_grid, Some("editor"), "Editor");
    stack.set_visible_child_name("empty");

    stack
}
