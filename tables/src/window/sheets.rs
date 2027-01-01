// SPDX-License-Identifier: GPL-3.0-or-later
//
// The sheet bar: switcher, sheet buttons and their actions.
// Split out of `TablesWindow::new` (#1660): same code, same order, one named
// unit per concern.

use super::*;

// Every sheet-bar edit is an undoable op on the controller;
// `sheet_bar::follow` keeps the switcher in step afterwards.
use crate::sheet_bar::follow;

/// The sheet bar: switcher, sheet buttons and the selection readout.
pub(super) struct SheetBar {
    pub(super) sheet_bar: gtk4::Box,
    pub(super) sheet_model: gtk4::StringList,
    pub(super) sheet_switcher: gtk4::DropDown,
}

/// The switcher, Add Sheet and the menu of what can be done to the sheet on
/// screen; the selection statistics sit at the right end.
pub(super) fn build(fx: &FxBar) -> SheetBar {
    let stats_label = fx.stats_label.clone();

    let sheet_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    sheet_bar.add_css_class("toolbar");

    let sheet_model = gtk4::StringList::new(&["Sheet1"]);
    let sheet_switcher = gtk4::DropDown::builder()
        .model(&sheet_model)
        .tooltip_text("Switch Sheet")
        .build();
    sheet_bar.append(&sheet_switcher);
    sheet_switcher.update_property(&[gtk4::accessible::Property::Label("Sheet switcher")]);

    let add_btn = gtk4::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text("Add Sheet")
        .action_name("app.add-sheet")
        .build();
    add_btn.add_css_class("flat");
    add_btn.update_property(&[gtk4::accessible::Property::Label("Add Sheet")]);
    sheet_bar.append(&add_btn);

    // Rename, move and delete were four more buttons in the bar, arrows that
    // read as "previous sheet" and "next sheet" among them. They are named
    // in a menu, which fits every width: a narrow window used to lose them.
    let menu = suite_common::menus::section(&[
        (&suite_common::i18n("_Rename Sheet\u{2026}"), "app.rename-sheet"),
        (&suite_common::i18n("Move Sheet _Left"), "app.move-sheet-left"),
        (&suite_common::i18n("Move Sheet Ri_ght"), "app.move-sheet-right"),
    ]);
    let delete = suite_common::menus::section(&[(&suite_common::i18n("_Delete Sheet\u{2026}"), "app.delete-sheet")]);
    let sheet_menu = gtk4::gio::Menu::new();
    sheet_menu.append_section(None, &menu);
    sheet_menu.append_section(None, &delete);
    let options = gtk4::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .tooltip_text("Sheet Options")
        .menu_model(&sheet_menu)
        .direction(gtk4::ArrowType::Up)
        .build();
    options.add_css_class("flat");
    options.update_property(&[gtk4::accessible::Property::Label("Sheet Options")]);
    sheet_bar.append(&options);
    // Selection statistics live at the right end of the sheet bar,
    // Calc-style (one bottom bar, tabs left / stats right).
    stats_label.set_margin_end(6);
    sheet_bar.append(&stats_label);

    SheetBar {
        sheet_bar,
        sheet_model,
        sheet_switcher,
    }
}

/// Register the sheet operation `name` as an app action: the sheet bar, its
/// menu and the command palette all reach it, at every width (#520).
fn sheet_action(core: &Core, name: &str, run: impl Fn() + 'static) -> gtk4::gio::SimpleAction {
    let act = gtk4::gio::SimpleAction::new(name, None);
    act.connect_activate(move |_, _| run());
    core.app.add_action(&act);
    act
}

/// A workbook keeps at least one sheet, and the first can't move left nor
/// the last right: those actions are disabled rather than offered and then
/// refused.
fn follow_sheet_position(core: &Core, sheets: &SheetBar) {
    let action = |name: &str| core.app.lookup_action(name).and_downcast::<gtk4::gio::SimpleAction>();
    let (left, right, delete) = (action("move-sheet-left"), action("move-sheet-right"), action("delete-sheet"));
    let sync = move |switcher: &gtk4::DropDown| {
        let count = switcher.model().map_or(0, |m| m.n_items());
        let at = switcher.selected();
        for (action, on) in [(&left, at > 0 && at < count), (&right, at.saturating_add(1) < count), (&delete, count > 1)] {
            if let Some(action) = action {
                action.set_enabled(on);
            }
        }
    };
    sync(&sheets.sheet_switcher);
    let (s, switcher) = (sync.clone(), sheets.sheet_switcher.clone());
    sheets.sheet_model.connect_items_changed(move |_, _, _, _| s(&switcher));
    sheets.sheet_switcher.connect_selected_notify(move |switcher| sync(switcher));
}

/// Rename sheet.
pub(super) fn rename(core: &Core, grid: &Grid, sheets: &SheetBar) {
    let controller = core.controller.clone();
    let drawing_area = grid.drawing_area.clone();
    let sheet_model = sheets.sheet_model.clone();
    let sheet_switcher = sheets.sheet_switcher.clone();

    let ctl = controller.clone();
    let sm = sheet_model.clone();
    let sd = sheet_switcher.clone();
    let da = drawing_area.clone();
    sheet_action(core, "rename-sheet", move || {
        let w = sd.root().and_downcast::<adw::ApplicationWindow>();
        let idx = sd.selected() as usize;
        let controller = ctl.borrow();
        let state = controller.state.clone();
        let current_name = state.borrow().sheets[idx].borrow().name.clone();
        drop(controller);

        let prompt = suite_common::dialogs::prompt(
            &suite_common::i18n("Rename Sheet"),
            None,
            &suite_common::i18n("Sheet name"),
            &current_name,
            &suite_common::i18n("_Rename"),
        );
        let (sm, sd, ctl, da) = (sm.clone(), sd.clone(), ctl.clone(), da.clone());
        prompt.present(w.as_ref(), move |name| {
            let Some(name) = name else { return };
            if name.is_empty() || name == current_name {
                return;
            }
            let mut renamed = false;
            crate::sheet_actions::apply(&ctl, &da, |c| renamed = c.rename_sheet(idx, &name));
            if renamed {
                follow(&sm, &sd, &state);
            }
        });
    });
}

/// Move sheet left.
pub(super) fn move_left(core: &Core, grid: &Grid, sheets: &SheetBar) {
    let controller = core.controller.clone();
    let drawing_area = grid.drawing_area.clone();
    let sheet_model = sheets.sheet_model.clone();
    let sheet_switcher = sheets.sheet_switcher.clone();

    let ctl = controller.clone();
    let sm = sheet_model.clone();
    let sd = sheet_switcher.clone();
    let da = drawing_area.clone();
    sheet_action(core, "move-sheet-left", move || {
        let controller = ctl.borrow();
        let state = controller.state.clone();
        drop(controller);
        let idx = sd.selected() as usize;
        // `ctl`'s borrow ends at the `;`: follow() fires the
        // switcher's selected-notify, which borrows `ctl` too.
        let mut moved = false;
        if idx > 0 {
            crate::sheet_actions::apply(&ctl, &da, |c| moved = c.move_sheet(idx, idx - 1));
        }
        if moved {
            follow(&sm, &sd, &state);
            da.queue_draw();
        }
    });
}

/// Move sheet right.
pub(super) fn move_right(core: &Core, grid: &Grid, sheets: &SheetBar) {
    let controller = core.controller.clone();
    let drawing_area = grid.drawing_area.clone();
    let sheet_model = sheets.sheet_model.clone();
    let sheet_switcher = sheets.sheet_switcher.clone();

    let ctl = controller.clone();
    let sm = sheet_model.clone();
    let sd = sheet_switcher.clone();
    let da = drawing_area.clone();
    sheet_action(core, "move-sheet-right", move || {
        let controller = ctl.borrow();
        let state = controller.state.clone();
        drop(controller);
        let idx = sd.selected() as usize;
        let mut moved = false;
        crate::sheet_actions::apply(&ctl, &da, |c| moved = c.move_sheet(idx, idx + 1));
        if moved {
            follow(&sm, &sd, &state);
            da.queue_draw();
        }
    });
}

/// Delete sheet (with confirmation; refuses to delete the only sheet).
pub(super) fn delete(core: &Core, grid: &Grid, sheets: &SheetBar) {
    let controller = core.controller.clone();
    let drawing_area = grid.drawing_area.clone();
    let sheet_model = sheets.sheet_model.clone();
    let sheet_switcher = sheets.sheet_switcher.clone();

    let ctl = controller.clone();
    let sm = sheet_model.clone();
    let sd = sheet_switcher.clone();
    let da = drawing_area.clone();
    sheet_action(core, "delete-sheet", move || {
        let w = sd.root().and_downcast::<adw::ApplicationWindow>();
        let controller = ctl.borrow();
        let state = controller.state.clone();
        let idx = sd.selected() as usize;
        drop(controller);
        if state.borrow().sheets.len() <= 1 {
            suite_common::dialogs::show_message(
                w.as_ref(),
                &suite_common::i18n("Can't Delete Sheet"),
                &suite_common::i18n("A workbook needs at least one sheet."),
            );
            return;
        }
        let name = state.borrow().sheets[idx].borrow().name.clone();
        let dlg = adw::AlertDialog::builder()
            .heading(suite_common::i18n("Delete Sheet?"))
            .body(format!(
                "“{name}” and everything on it will be deleted. Undo brings it back."
            ))
            .build();
        dlg.add_response("cancel", &suite_common::i18n("_Cancel"));
        dlg.add_response("delete", &suite_common::i18n("_Delete"));
        dlg.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dlg.set_default_response(Some("cancel"));
        let (sm, sd, da, ctl) = (sm.clone(), sd.clone(), da.clone(), ctl.clone());
        dlg.connect_response(None, move |_, resp| {
            if resp != "delete" {
                return;
            }
            let mut deleted = false;
            crate::sheet_actions::apply(&ctl, &da, |c| deleted = c.delete_sheet(idx));
            if deleted {
                follow(&sm, &sd, &state);
                da.queue_draw();
            }
        });
        dlg.present(w.as_ref());
    });
}

/// Add sheet.
pub(super) fn add(core: &Core, grid: &Grid, sheets: &SheetBar) {
    let controller = core.controller.clone();
    let drawing_area = grid.drawing_area.clone();
    let sheet_model = sheets.sheet_model.clone();
    let sheet_switcher = sheets.sheet_switcher.clone();

    let ctl = controller.clone();
    let sm = sheet_model.clone();
    let sd = sheet_switcher.clone();
    let da = drawing_area.clone();
    sheet_action(core, "add-sheet", move || {
        let state = ctl.borrow().state.clone();
        let name = format!("Sheet{}", state.borrow().sheets.len() + 1);
        // The borrow of `ctl` ends at the `;`: GtkDropDown fires
        // selected-notify synchronously from follow(), and that
        // handler also borrows `ctl` — holding our own borrow across
        // it panics with "RefCell already borrowed" (found via the
        // TablesMultiSheetSmoke GUI test).
        let added = ctl.borrow_mut().add_sheet(&name);
        if added {
            follow(&sm, &sd, &state);
            da.queue_draw();
        }
    });
}

/// Switch sheet. This also fires synchronously whenever add/rename/delete/
/// reorder call `sheet_switcher.set_selected()`, so it is the one place that
/// refreshes the grid's a11y description after any structural sheet change.
pub(super) fn switch(core: &Core, grid: &Grid, fx: &FxBar, sheets: &SheetBar) {
    let controller = core.controller.clone();
    let state = core.state.clone();
    let drawing_area = grid.drawing_area.clone();
    let fx_entry = fx.fx_entry.clone();
    let sheet_switcher = sheets.sheet_switcher.clone();

    let ctl = controller.clone();
    let s = state.clone();
    let da = drawing_area.clone();
    let fx = fx_entry.clone();
    sheet_switcher.connect_selected_notify(move |dd| {
        let idx = dd.selected() as usize;
        if ctl
            .borrow_mut()
            .state
            .borrow_mut()
            .switch_sheet(idx)
            .is_ok()
        {
            // The new sheet's active cell, not an empty bar.
            crate::protection_ui::show_active_input(&fx, &s);
            refresh_grid_a11y(&da, &s);
            da.queue_draw();
        }
    });
}

/// Wires the sheet bar buttons, their actions and the switcher.
pub(super) fn wire(core: &Core, grid: &Grid, fx: &FxBar, sheets: &SheetBar) {
    rename(core, grid, sheets);
    move_left(core, grid, sheets);
    move_right(core, grid, sheets);
    delete(core, grid, sheets);
    add(core, grid, sheets);
    switch(core, grid, fx, sheets);
    follow_sheet_position(core, sheets);
}
