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
    pub(super) add_btn: gtk4::Button,
    pub(super) rename_sheet_btn: gtk4::Button,
    pub(super) move_sheet_left_btn: gtk4::Button,
    pub(super) move_sheet_right_btn: gtk4::Button,
    pub(super) delete_sheet_btn: gtk4::Button,
}

/// Sheet switcher and buttons; the selection statistics sit at the right end.
pub(super) fn build(fx: &FxBar) -> SheetBar {
    let stats_label = fx.stats_label.clone();

    let sheet_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    sheet_bar.set_margin_start(6);
    sheet_bar.set_margin_end(6);
    sheet_bar.set_margin_top(2);
    sheet_bar.set_margin_bottom(2);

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
        .build();
    add_btn.set_css_classes(&["flat", "circular"]);
    add_btn.update_property(&[gtk4::accessible::Property::Label("Add Sheet")]);
    sheet_bar.append(&add_btn);

    let rename_sheet_btn = gtk4::Button::builder()
        .icon_name("document-edit-symbolic")
        .tooltip_text("Rename Sheet")
        .build();
    rename_sheet_btn.set_css_classes(&["flat", "circular"]);
    rename_sheet_btn.update_property(&[gtk4::accessible::Property::Label("Rename Sheet")]);
    sheet_bar.append(&rename_sheet_btn);

    let move_sheet_left_btn = gtk4::Button::builder()
        .icon_name("go-previous-symbolic")
        .tooltip_text("Move Sheet Left")
        .build();
    move_sheet_left_btn.set_css_classes(&["flat", "circular"]);
    move_sheet_left_btn.update_property(&[gtk4::accessible::Property::Label("Move sheet left")]);
    sheet_bar.append(&move_sheet_left_btn);

    let move_sheet_right_btn = gtk4::Button::builder()
        .icon_name("go-next-symbolic")
        .tooltip_text("Move Sheet Right")
        .build();
    move_sheet_right_btn.set_css_classes(&["flat", "circular"]);
    move_sheet_right_btn.update_property(&[gtk4::accessible::Property::Label("Move sheet right")]);
    sheet_bar.append(&move_sheet_right_btn);

    let delete_sheet_btn = gtk4::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text("Delete Sheet")
        .build();
    delete_sheet_btn.set_css_classes(&["flat", "circular"]);
    delete_sheet_btn.update_property(&[gtk4::accessible::Property::Label("Delete Sheet")]);
    sheet_bar.append(&delete_sheet_btn);
    // Selection statistics live at the right end of the sheet bar,
    // Calc-style (one bottom bar, tabs left / stats right).
    sheet_bar.append(&stats_label);

    SheetBar {
        sheet_bar,
        sheet_model,
        sheet_switcher,
        add_btn,
        rename_sheet_btn,
        move_sheet_left_btn,
        move_sheet_right_btn,
        delete_sheet_btn,
    }
}

/// The sheet operations as app actions, so they exist somewhere other than a
/// button that the narrow breakpoint hides (#520).
pub(super) fn sheet_actions(core: &Core, sheets: &SheetBar) {
    let app = &core.app;
    let sheet_model = sheets.sheet_model.clone();
    let add_btn = sheets.add_btn.clone();
    let rename_sheet_btn = sheets.rename_sheet_btn.clone();
    let move_sheet_left_btn = sheets.move_sheet_left_btn.clone();
    let move_sheet_right_btn = sheets.move_sheet_right_btn.clone();
    let delete_sheet_btn = sheets.delete_sheet_btn.clone();

    for (name, button) in [
        ("add-sheet", &add_btn),
        ("rename-sheet", &rename_sheet_btn),
        ("move-sheet-left", &move_sheet_left_btn),
        ("move-sheet-right", &move_sheet_right_btn),
        ("delete-sheet", &delete_sheet_btn),
    ] {
        let btn = button.clone();
        let act = gtk4::gio::SimpleAction::new(name, None);
        act.connect_activate(move |_, _| btn.emit_clicked());
        app.add_action(&act);
    }
    // A workbook keeps at least one sheet: with one left, Delete
    // Sheet is disabled rather than offered and then refused.
    let delete_action = app
        .lookup_action("delete-sheet")
        .and_downcast::<gtk4::gio::SimpleAction>();
    let btn = delete_sheet_btn.clone();
    let sync = move |model: &gtk4::StringList| {
        let more = model.n_items() > 1;
        btn.set_sensitive(more);
        if let Some(a) = &delete_action {
            a.set_enabled(more);
        }
    };
    sync(&sheet_model);
    sheet_model.connect_items_changed(move |model, _, _, _| sync(model));
}

/// Rename sheet.
pub(super) fn rename(core: &Core, grid: &Grid, sheets: &SheetBar) {
    let controller = core.controller.clone();
    let drawing_area = grid.drawing_area.clone();
    let sheet_model = sheets.sheet_model.clone();
    let sheet_switcher = sheets.sheet_switcher.clone();
    let rename_sheet_btn = sheets.rename_sheet_btn.clone();

    let ctl = controller.clone();
    let sm = sheet_model.clone();
    let sd = sheet_switcher.clone();
    let btn = rename_sheet_btn.clone();
    let da = drawing_area.clone();
    rename_sheet_btn.connect_clicked(move |_| {
        let w = btn.root().and_downcast::<adw::ApplicationWindow>();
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
    let move_sheet_left_btn = sheets.move_sheet_left_btn.clone();

    let ctl = controller.clone();
    let sm = sheet_model.clone();
    let sd = sheet_switcher.clone();
    let da = drawing_area.clone();
    move_sheet_left_btn.connect_clicked(move |_| {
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
    let move_sheet_right_btn = sheets.move_sheet_right_btn.clone();

    let ctl = controller.clone();
    let sm = sheet_model.clone();
    let sd = sheet_switcher.clone();
    let da = drawing_area.clone();
    move_sheet_right_btn.connect_clicked(move |_| {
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
    let delete_sheet_btn = sheets.delete_sheet_btn.clone();

    let ctl = controller.clone();
    let sm = sheet_model.clone();
    let sd = sheet_switcher.clone();
    let da = drawing_area.clone();
    let btn = delete_sheet_btn.clone();
    delete_sheet_btn.connect_clicked(move |_| {
        let w = btn.root().and_downcast::<adw::ApplicationWindow>();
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
    let add_btn = sheets.add_btn.clone();

    let ctl = controller.clone();
    let sm = sheet_model.clone();
    let sd = sheet_switcher.clone();
    let da = drawing_area.clone();
    add_btn.connect_clicked(move |_| {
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
            fx.set_text("");
            refresh_grid_a11y(&da, &s);
            da.queue_draw();
        }
    });
}

/// Wires the sheet bar buttons, their actions and the switcher.
pub(super) fn wire(core: &Core, grid: &Grid, fx: &FxBar, sheets: &SheetBar) {
    sheet_actions(core, sheets);
    rename(core, grid, sheets);
    move_left(core, grid, sheets);
    move_right(core, grid, sheets);
    delete(core, grid, sheets);
    add(core, grid, sheets);
    switch(core, grid, fx, sheets);
}
