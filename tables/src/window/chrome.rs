// SPDX-License-Identifier: GPL-3.0-or-later
//
// Window chrome: toolbar, menus, inspector, content, bars and breakpoints.
// Split out of `TablesWindow::new` (#1660): same code, same order, one named
// unit per concern.

use super::*;

/// The assembled window and what hangs off it.
pub(super) struct Chrome {
    pub(super) suite_win: suite_common::SuiteWindow,
    pub(super) autosave_notices: std::rc::Rc<suite_common::autosave_notice::AutosaveNotifier>,
}

/// Window chrome: toolbar, menus, format inspector, content and bars.
pub(super) fn assemble(
    core: &Core,
    grid: &Grid,
    fx: &FxBar,
    sheets: &SheetBar,
    shared: &Shared,
) -> Chrome {
    let app = &core.app;
    let refresh_sel = shared.refresh_sel.clone();
    let toast_overlay = shared.toast_overlay.clone();
    let stack = shared.stack.clone();
    let win_ref = shared.win_ref.clone();
    let inspector_sync = shared.inspector_sync.clone();
    let controller = core.controller.clone();
    let settings = core.settings.clone();
    let drawing_area = grid.drawing_area.clone();
    let fx_bar = fx.fx_bar.clone();
    let sheet_bar = sheets.sheet_bar.clone();

    let extended_toolbar: Vec<suite_common::ToolbarItem> = vec![
        (
            "office-number-format-symbolic",
            "Number Format",
            "app.cycle-number-format",
        ),
        (
            "office-border-symbolic",
            "Cell Border",
            "app.cycle-cell-border",
        ),
        (
            "office-merge-cells-symbolic",
            "Merge Cells",
            "app.merge-cells",
        ),
        (
            "office-filter-symbolic",
            "Filter by Column",
            "app.filter-by-column",
        ),
        ("office-chart-symbolic", "Insert Chart", "app.insert-chart"),
    ];
    let suite_win = suite_common::SuiteWindow::new(
        app,
        "Tables",
        crate::sheet_actions::primary_toolbar(),
        extended_toolbar,
    );
    if let Some(menu) = suite_common::menus::primary_menu(suite_win.header_bar.upcast_ref()) {
        // After Save and Print, before Preferences.
        menu.insert_section(1, None, &crate::sheet_actions::main_menu_section());
    }
    crate::sheet_actions::install(
        app,
        &controller,
        &drawing_area,
        &toast_overlay,
        refresh_sel.clone(),
    );
    crate::mail_ui::install(app, &controller, &suite_win.window);
    crate::print_ui::install(app, &controller, &suite_win.window);
    crate::mcp_context::register(app, &suite_win.window, &suite_win.header_bar, &toast_overlay, &controller);
    suite_common::bind_window_geometry(&suite_win.window, &settings);
    *win_ref.borrow_mut() = Some(suite_win.window.clone());
    // A dropped file opens the way one from the file manager does,
    // through GApplication::open, which asks before replacing unsaved
    // work (#1316). It used to replace the workbook without asking.
    suite_common::open_files_on_drop(&suite_win.window, app, |_| false);

    suite_win.add_top_bar(&fx_bar);
    let sw = &suite_win;
    let inspector = crate::format_inspector::build(
        &controller,
        &drawing_area,
        &refresh_sel,
        &sw.header_bar,
        &[&sw.medium_breakpoint, &sw.narrow_breakpoint],
        &stack,
    );
    *inspector_sync.borrow_mut() = Some(inspector.sync.clone());
    {
        // The number format code, from the keyboard (Ctrl+Shift+F).
        let edit = inspector.edit_number_format.clone();
        let act = gtk4::gio::SimpleAction::new("edit-number-format", None);
        act.connect_activate(move |_, _| edit());
        app.add_action(&act);
        app.set_accels_for_action("app.edit-number-format", &["<Primary><Shift>f"]);
        for (action, accel) in [
            ("app.bold", "<Primary>b"),
            ("app.italic", "<Primary>i"),
            ("app.underline", "<Primary>u"),
        ] {
            app.set_accels_for_action(action, &[accel]);
        }
        suite_common::actions::register_labels(&[(
            "app.edit-number-format",
            &suite_common::i18n("Number Format…"),
        )]);
    }
    toast_overlay.set_child(Some(&inspector.split));
    suite_win.set_content(&toast_overlay);
    let autosave_notices = suite_common::autosave_notice::AutosaveNotifier::new(&toast_overlay);
    suite_win.add_bottom_bar(&sheet_bar);

    Chrome {
        suite_win,
        autosave_notices,
    }
}

/// Responsive breakpoints (fixes #79).
pub(super) fn responsive_breakpoints(
    fx: &FxBar,
    sheets: &SheetBar,
    suite_win: &suite_common::SuiteWindow,
) {
    let name_box = fx.name_box.clone();
    let fx_label = fx.fx_label.clone();
    let rename_sheet_btn = sheets.rename_sheet_btn.clone();
    let move_sheet_left_btn = sheets.move_sheet_left_btn.clone();
    let move_sheet_right_btn = sheets.move_sheet_right_btn.clone();
    let delete_sheet_btn = sheets.delete_sheet_btn.clone();

    let f = glib::Value::from(&false);
    suite_win
        .narrow_breakpoint
        .add_setter(&name_box, "visible", Some(&f));
    suite_win
        .narrow_breakpoint
        .add_setter(&fx_label, "visible", Some(&f));
    // Hide the *secondary* sheet buttons (rename/move/delete) and
    // keep the dropdown switcher and Add. Adding a sheet is the
    // primary action of this bar and one circular button fits
    // even at 400px; the others stay reachable through the
    // command palette, which the actions above register. Hiding a
    // control is only a layout decision when the thing it does
    // is still possible — otherwise the capability goes with the
    // widget (#520, and #516 before it).
    for btn in [
        &rename_sheet_btn,
        &move_sheet_left_btn,
        &move_sheet_right_btn,
        &delete_sheet_btn,
    ] {
        suite_win
            .narrow_breakpoint
            .add_setter(btn, "visible", Some(&f));
    }
}
