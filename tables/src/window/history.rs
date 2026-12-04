// SPDX-License-Identifier: GPL-3.0-or-later
//
// Undo/redo as named actions (window-wide accels).
// Split out of `TablesWindow::new` (#1660): same code, same order, one named
// unit per concern.

use super::*;

/// Undo and redo show the sheet they changed; the switcher follows.
pub(super) fn register(core: &Core, grid: &Grid, sheets: &SheetBar, refresh_sel: &Rc<dyn Fn()>) {
    let app = &core.app;
    let refresh_sel = refresh_sel.clone();
    let controller = core.controller.clone();
    let state = core.state.clone();
    let grid_area = grid.grid_area.clone();
    let drawing_area = grid.drawing_area.clone();
    let sheet_bar = sheets.sheet_bar.clone();
    let sheet_model = sheets.sheet_model.clone();
    let sheet_switcher = sheets.sheet_switcher.clone();

    // Undo and redo show the sheet they changed; the switcher
    // follows (and picks up added, removed and renamed sheets).
    let history_action = |name: &str, step: fn(&mut WorkbookController) -> bool| {
        let (ctl, da) = (controller.clone(), drawing_area.clone());
        let (sm, sd, st) = (sheet_model.clone(), sheet_switcher.clone(), state.clone());
        let refresh = refresh_sel.clone();
        let action = gtk4::gio::SimpleAction::new(name, None);
        action.set_enabled(false);
        action.connect_activate(move |_, _| {
            let stepped = step(&mut ctl.borrow_mut());
            if stepped {
                crate::sheet_bar::follow(&sm, &sd, &st);
                refresh();
                crate::grid_area::refresh_grid_a11y(&da, &st);
                da.queue_draw();
            }
        });
        action
    };
    let undo_action = history_action("undo", WorkbookController::undo);
    app.add_action(&undo_action);
    let redo_action = history_action("redo", WorkbookController::redo);
    app.add_action(&redo_action);
    controller
        .borrow()
        .listen_history(Rc::new(HistoryActionListener {
            undo: undo_action,
            redo: redo_action,
        }));
    app.set_accels_for_action("app.undo", &["<Primary>z"]);
    app.set_accels_for_action("app.redo", &["<Primary>y", "<Primary><Shift>z"]);
}
