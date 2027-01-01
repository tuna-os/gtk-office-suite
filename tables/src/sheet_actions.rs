// sheet_actions.rs — insert and delete rows and columns, and sheet
// protection, as app actions (#1277).
// SPDX-License-Identifier: GPL-3.0-or-later
//
// The controller has had `insert_lines`/`delete_lines` and sheet
// protection for a long time, each an undo step, but nothing in the app
// reached them: no menu item, no action. And an edit to a locked cell on a
// protected sheet was dropped without a word. These are the actions, in
// the cells' context menu and the main menu, and the message a refused
// edit gets. Freezing rows is here too: frozen rows are
// the header a sort leaves in place, and the file formats already carried
// them, but the app could not set them.

use adw::prelude::*;
use gtk4::{self as gtk, gio};
use libadwaita as adw;
use std::cell::RefCell;
use std::rc::Rc;
use tables_core::controller::{Axis, WorkbookController};

type Ctl = Rc<RefCell<WorkbookController>>;

/// The toolbar entries for the actions installed by [`install`].
/// The toolbar's text styling, always shown.
pub(crate) fn primary_toolbar() -> Vec<suite_common::ToolbarItem> {
    use suite_common::ToolbarItem::Toggle;
    vec![
        Toggle("format-text-bold-symbolic", "Bold (Ctrl+B)", "app.bold"),
        Toggle("format-text-italic-symbolic", "Italic (Ctrl+I)", "app.italic"),
        Toggle("format-text-underline-symbolic", "Underline (Ctrl+U)", "app.underline"),
    ]
}

/// The cells' context menu: the selection's rows and columns, then its
/// note and formatting.
pub(crate) fn context_menu() -> gio::Menu {
    use suite_common::{i18n, menus::section};
    let menu = gio::Menu::new();
    menu.append_section(None, &section(&[
        (&i18n("Insert Rows Above"), "app.insert-rows"),
        (&i18n("Insert Columns Left"), "app.insert-cols"),
        (&i18n("Delete Rows"), "app.delete-rows"),
        (&i18n("Delete Columns"), "app.delete-cols"),
    ]));
    menu.append_section(None, &section(&[
        (&i18n("Hide Rows"), "app.hide-selected-rows"),
        (&i18n("Hide Columns"), "app.hide-selected-cols"),
        (&i18n("Unhide All Rows"), "app.unhide-all-rows"),
        (&i18n("Unhide All Columns"), "app.unhide-all-cols"),
    ]));
    menu.append_section(None, &section(&[
        (&i18n("Edit Note…"), "app.edit-note"),
        (&i18n("Define Name…"), "app.define-name"),
        (&i18n("Table Style…"), "app.table-style"),
        (&i18n("Conditional Formatting…"), "app.conditional-format"),
        (&i18n("Insert Pivot Table…"), "app.insert-pivot-table"),
        (&i18n("Refresh Pivot Tables"), "app.refresh-pivot-tables"),
        (&i18n("Format Cells…"), "app.format-cells"),
    ]));
    menu
}

/// The workbook's commands in the main menu, after Save and Print: the
/// export, the print area, and the sheet's frozen rows and protection.
pub(crate) fn main_menu_section() -> gio::Menu {
    use suite_common::{i18n, menus::section};
    let menu = section(&[
        (&i18n("Export as _PDF…"), "app.export-pdf"),
        (&i18n("Send by _Email…"), "app.send-by-email"),
        (&i18n("Set Print _Area"), "app.set-print-area"),
        (&i18n("_Freeze Rows"), "app.toggle-freeze-rows"),
        (&i18n("Pro_tect Sheet"), "app.toggle-sheet-protection"),
        (&i18n("Sheet Protection _Settings…"), "app.protection-settings"),
    ]);
    // Beside Send by Email.
    menu.insert_item(2, &suite_common::chat_share::menu_item());
    menu
}

fn toast(toasts: &adw::ToastOverlay, text: &str) {
    suite_common::toast_manager::show(toasts, &suite_common::i18n(text));
}

/// What a refused edit says: the edit is not lost silently.
const PROTECTED: &str = "This sheet is protected. Unprotect it to make changes.";

/// When an edit to (`row`, `col`) would be refused because the sheet is
/// protected, say so and return true; the caller then skips the edit.
pub(crate) fn refuse_locked(ctl: &Ctl, toasts: &adw::ToastOverlay, row: usize, col: usize) -> bool {
    let refused = ctl.borrow().refuses_edit(row, col);
    if refused {
        toast(toasts, PROTECTED);
    }
    refused
}

/// Run one user operation and report the controller's decision, never a
/// second UI policy. Comparing operation counters cannot reuse an old denial.
pub(crate) fn apply(
    ctl: &Ctl,
    grid: &gtk::DrawingArea,
    edit: impl FnOnce(&mut WorkbookController),
) -> bool {
    let accepted = {
        let mut controller = ctl.borrow_mut();
        let before = controller.protection_rejection_count();
        edit(&mut controller);
        controller.protection_rejection_count() == before
    };
    if !accepted {
        // The grid lives inside the window's shared native toast overlay.
        suite_common::toast_manager::show_near(grid, &suite_common::i18n(PROTECTED));
    }
    accepted
}

/// Set Bold, Italic and Underline's states from the active cell, for the
/// toolbar's toggles. Mid-edit it does nothing: the next refresh catches up.
pub(crate) fn sync_toggles(app: &impl IsA<gio::ActionMap>, ctl: &Ctl) {
    let Ok(ctl) = ctl.try_borrow() else { return };
    let (style, _) = ctl.active_style();
    for (name, on) in [("bold", style.bold), ("italic", style.italic), ("underline", style.underline)] {
        if let Some(action) = app.lookup_action(name).and_downcast::<gio::SimpleAction>() {
            action.set_state(&on.to_variant());
        }
    }
}

pub(crate) fn install(app: &impl IsA<gio::ActionMap>, ctl: &Ctl, grid: &gtk::DrawingArea, toasts: &adw::ToastOverlay, refresh: Rc<dyn Fn()>) {
    // Bold, Italic and Underline toggle on the selection, from the active
    // cell's style, as in every other spreadsheet. Tables had no such
    // actions: Ctrl+B did nothing, and the toolbar had no text styling.
    type Flag = fn(&mut tables_core::style::CellStyle) -> &mut bool;
    let flags: [(&str, &'static str, Flag); 3] = [
        ("bold", "Bold", |s| &mut s.bold),
        ("italic", "Italic", |s| &mut s.italic),
        ("underline", "Underline", |s| &mut s.underline),
    ];
    for (name, description, field) in flags {
        let (ctl, grid, refresh) = (ctl.clone(), grid.clone(), refresh.clone());
        // Its state is the active cell's (`sync_toggles`).
        let act = gio::SimpleAction::new_stateful(name, None, &false.to_variant());
        act.connect_activate(move |_, _| {
            let (mut style, _) = ctl.borrow().active_style();
            let on = !*field(&mut style);
            if !apply(&ctl, &grid, |c| c.format_selection(description, move |s| *field(s) = on)) {
                return;
            }
            grid.queue_draw();
            refresh();
        });
        app.add_action(&act);
        suite_common::actions::register_labels(&[(&format!("app.{name}"), &suite_common::i18n(description))]);
    }
    suite_common::actions::register_labels(&[
        ("app.insert-rows", &suite_common::i18n("Insert Rows")),
        ("app.insert-cols", &suite_common::i18n("Insert Columns")),
        ("app.delete-rows", &suite_common::i18n("Delete Rows")),
        ("app.delete-cols", &suite_common::i18n("Delete Columns")),
        ("app.toggle-freeze-rows", &suite_common::i18n("Freeze Rows")),
    ]);
    // (name, axis, insert?) — inserts go before the selection's first line,
    // as many lines as the selection spans; deletes remove the spanned lines.
    for (name, axis, insert) in [
        ("insert-rows", Axis::Rows, true),
        ("insert-cols", Axis::Cols, true),
        ("delete-rows", Axis::Rows, false),
        ("delete-cols", Axis::Cols, false),
    ] {
        let (ctl, grid, refresh) = (ctl.clone(), grid.clone(), refresh.clone());
        let act = gio::SimpleAction::new(name, None);
        act.connect_activate(move |_, _| {
            let (top, left, bottom, right) = ctl.borrow().state.borrow().sheet().selection_rect();
            let (at, count) = match axis {
                Axis::Rows => (top, bottom - top + 1),
                Axis::Cols => (left, right - left + 1),
            };
            if !apply(&ctl, &grid, |c| {
                if insert {
                    c.insert_lines(axis, at, count);
                } else {
                    c.delete_lines(axis, at, count);
                }
            }) {
                return;
            }
            refresh();
            grid.queue_draw();
        });
        app.add_action(&act);
    }

    {
        let (ctl, grid, toasts, refresh) = (ctl.clone(), grid.clone(), toasts.clone(), refresh.clone());
        let act = gio::SimpleAction::new("toggle-freeze-rows", None);
        act.connect_activate(move |_, _| {
            // Freeze the rows above the selection (the top row when the
            // selection starts there); unfreeze when rows are frozen.
            let (frozen, top) = {
                let c = ctl.borrow();
                let state = c.state.borrow();
                let sheet = state.sheet();
                (sheet.frozen_rows, sheet.selection_rect().0)
            };
            let rows = if frozen > 0 { 0 } else { top.max(1) };
            if !apply(&ctl, &grid, |c| { c.mutate_sheet("Freeze Rows", move |sheet| sheet.frozen_rows = rows); }) {
                return;
            }
            toast(&toasts, if rows > 0 { "Rows frozen" } else { "Rows unfrozen" });
            refresh();
            grid.queue_draw();
        });
        app.add_action(&act);
    }

    crate::protection_ui::install(app, ctl, grid, &refresh);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_to_chat_follows_send_by_email_in_the_menu() {
        let menu = main_menu_section();
        let text = |i: i32, name: &str| {
            menu.item_attribute_value(i, name, Some(gtk4::glib::VariantTy::STRING)).and_then(|v| v.get::<String>())
        };
        assert_eq!(text(1, "action").as_deref(), Some("app.send-by-email"));
        assert_eq!(text(2, "action").as_deref(), Some("app.share-to-chat"));
        assert_eq!(text(2, "hidden-when").as_deref(), Some("action-disabled"));
    }
}
