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

    use suite_common::ToolbarItem::{Button, Separator};
    let extended_toolbar = vec![
        Button("office-number-format-symbolic", "Number Format", "app.cycle-number-format"),
        Button("office-border-symbolic", "Cell Border", "app.cycle-cell-border"),
        Button("office-merge-cells-symbolic", "Merge Cells", "app.merge-cells"),
        Button("office-theme-symbolic", "Table Style", "app.table-style"),
        Separator,
        Button("office-filter-symbolic", "Filter by Column", "app.filter-by-column"),
        Button("office-chart-symbolic", "Insert Chart", "app.insert-chart"),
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
    crate::context_share::install(
        app,
        &suite_win.window,
        &controller,
        &core.current_path,
        &toast_overlay,
        &suite_win.header_bar,
    );
    crate::sheet_actions::install(
        app,
        &controller,
        &drawing_area,
        &toast_overlay,
        refresh_sel.clone(),
    );
    crate::mail_ui::install(app, &controller, &suite_win.window);
    crate::print_ui::install(app, &controller, &suite_win.window);
    suite_common::bind_window_geometry(&suite_win.window, &settings);
    *win_ref.borrow_mut() = Some(suite_win.window.clone());
    // A dropped file opens the way one from the file manager does,
    // through GApplication::open, which asks before replacing unsaved
    // work (#1316). It used to replace the workbook without asking.
    suite_common::open_files_on_drop(&suite_win.window, app, |_| false);

    // The editing bars show only while a workbook does.
    suite_win.add_document_top_bar(&stack, &suite_win.toolbar.container);
    suite_win.add_document_top_bar(&stack, &fx_bar);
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
    suite_win.add_document_bottom_bar(&stack, &sheet_bar);

    Chrome {
        suite_win,
        autosave_notices,
    }
}

/// Responsive breakpoints (fixes #79).
pub(super) fn responsive_breakpoints(
    fx: &FxBar,
    suite_win: &suite_common::SuiteWindow,
) {
    let name_box = fx.name_box.clone();
    let fx_label = fx.fx_label.clone();
    let f = glib::Value::from(&false);
    suite_win
        .narrow_breakpoint
        .add_setter(&name_box, "visible", Some(&f));
    suite_win
        .narrow_breakpoint
        .add_setter(&fx_label, "visible", Some(&f));
}
