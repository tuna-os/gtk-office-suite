// SPDX-License-Identifier: GPL-3.0-or-later
//
// Toolbar and menu actions: formatting, charts, pivots, filters, print, PDF export.
// Split out of `TablesWindow::new` (#1660): same code, same order, one named
// unit per concern.

use super::*;

/// Adds a named action that runs `f`.
fn add_action(app: &adw::Application, name: &str, f: Box<dyn Fn()>) {
    let a = gtk4::gio::SimpleAction::new(name, None);
    a.connect_activate(move |_, _| f());
    app.add_action(&a);
}

/// Export as PDF: a save dialog, then the active sheet through the engine.
pub(super) fn export_pdf(core: &Core, win_ref: &WinRef) -> Box<dyn Fn()> {
    let win_ref = win_ref.clone();
    let state = core.state.clone();

    let s_pdf = state.clone();
    let export_pdf = Box::new({
        let s = s_pdf.clone();
        let wr = win_ref.clone();
        move || {
            let parent_win = wr.borrow().clone();
            let s2 = s.clone();
            let dlg = gtk4::FileDialog::new();
            let f = gtk4::FileFilter::new();
            f.add_pattern("*.pdf");
            f.set_name(Some("PDF Documents"));
            let fl = gio::ListStore::new::<gtk4::FileFilter>();
            fl.append(&f);
            dlg.set_filters(Some(&fl));
            dlg.set_initial_name(Some("Spreadsheet.pdf"));

            let wr2 = wr.clone();
            dlg.save(
                parent_win.as_ref(),
                None::<&gio::Cancellable>,
                move |result: Result<gio::File, glib::Error>| {
                    if let Ok(file) = result {
                        if let Some(path) =
                            crate::persistence::local_path(&file, true, wr2.borrow().as_ref())
                        {
                            let path_str = path.to_string_lossy().to_string();
                            let st = s2.borrow();
                            // The engine is the calculation authority;
                            // the sheet is its projection. Export reads
                            // the engine — writing displayed values back
                            // as inputs here used to flatten every
                            // formula into its current result.
                            let sheet_model = st.sheets[st.active_sheet].borrow().clone();
                            let parent_win = wr2.borrow().clone();
                            if let Err(err_msg) = tables_core::export::to_pdf_for_sheet(
                                &st.engine,
                                &sheet_model,
                                &path_str,
                            )
                            .and_then(|()| suite_common::locations::commit_save(&path))
                            {
                                suite_common::dialogs::show_message(
                                    parent_win.as_ref(),
                                    &suite_common::i18n("Export Failed"),
                                    &err_msg,
                                );
                            } else {
                                println!("PDF exported successfully to {}", path_str);
                            }
                        }
                    }
                },
            );
        }
    });
    export_pdf
}

pub(super) fn cycle_number_format(core: &Core, grid: &Grid) -> Box<dyn Fn()> {
    let controller = core.controller.clone();
    let drawing_area = grid.drawing_area.clone();

    {
        let ctl = controller.clone();
        let da = drawing_area.clone();
        Box::new(move || {
            crate::sheet_actions::apply(&ctl, &da, |c| {
                c.mutate_sheet("Change Number Format", |sh| {
                    let r = sh.selected_row;
                    let c = sh.selected_col;
                    let current = &sh.formats[r][c].kind;
                    let next = match current {
                        NumberFormatKind::General => NumberFormatKind::Number(2),
                        NumberFormatKind::Number(_) => NumberFormatKind::Currency("$".into(), 2),
                        NumberFormatKind::Currency(_, _) => NumberFormatKind::Percent(1),
                        NumberFormatKind::Percent(_) => NumberFormatKind::Date("%Y-%m-%d".into()),
                        NumberFormatKind::Date(_) => NumberFormatKind::Scientific(2),
                        NumberFormatKind::Scientific(_) => NumberFormatKind::General,
                        _ => NumberFormatKind::General,
                    };
                    sh.formats[r][c] = NumberFormat::new(next);
                });
            });
            da.queue_draw();
        })
    }
}

pub(super) fn cycle_border(core: &Core, grid: &Grid) -> Box<dyn Fn()> {
    let controller = core.controller.clone();
    let drawing_area = grid.drawing_area.clone();

    {
        let ctl = controller.clone();
        let da = drawing_area.clone();
        Box::new(move || {
            crate::sheet_actions::apply(&ctl, &da, |c| {
                c.mutate_sheet("Change Cell Border", |sh| {
                    let r = sh.selected_row;
                    let c = sh.selected_col;
                    let current = &sh.borders[r][c].top;
                    let next = match current {
                        BorderStyle::None => BorderStyle::Solid,
                        BorderStyle::Solid => BorderStyle::Dashed,
                        BorderStyle::Dashed => BorderStyle::Dotted,
                        BorderStyle::Dotted => BorderStyle::Double,
                        _ => BorderStyle::None,
                    };
                    sh.borders[r][c] = CellBorder::outline(next, (0.0, 0.0, 0.0));
                });
            });
            da.queue_draw();
        })
    }
}

pub(super) fn merge_cells(core: &Core, grid: &Grid) -> Box<dyn Fn()> {
    let controller = core.controller.clone();
    let drawing_area = grid.drawing_area.clone();

    {
        let ctl = controller.clone();
        let da = drawing_area.clone();
        Box::new(move || {
            crate::sheet_actions::apply(&ctl, &da, |c| c.toggle_merge());
            da.queue_draw();
        })
    }
}

/// Toolbar operations are named GioActions so they are keyboard-reachable and
/// appear in the shortcuts dialog / command palette.
pub(super) fn register_format_and_chart(core: &Core, grid: &Grid) {
    let app = &core.app;
    let controller = core.controller.clone();
    let state = core.state.clone();
    let drawing_area = grid.drawing_area.clone();

    let chart_parent = Rc::new(RefCell::new(None::<adw::ApplicationWindow>));
    let show_chart_dialog = crate::chart_dialog::opener(
        chart_parent.clone(),
        state.clone(),
        controller.clone(),
        drawing_area.clone(),
    );
    let edit_chart_dialog = crate::chart_dialog::edit_opener(
        chart_parent.clone(),
        state.clone(),
        controller.clone(),
        drawing_area.clone(),
    );
    let show_pivot_dialog = crate::pivot_dialog::opener(
        chart_parent.clone(),
        state.clone(),
        controller.clone(),
        drawing_area.clone(),
    );
    let toggle_format = cycle_number_format(core, grid);
    let toggle_border = cycle_border(core, grid);
    let toggle_merge = merge_cells(core, grid);
    add_action(app, "cycle-number-format", toggle_format);
    add_action(app, "cycle-cell-border", toggle_border);
    add_action(app, "merge-cells", toggle_merge);
    add_action(app, "insert-chart", show_chart_dialog);
    add_action(app, "edit-chart", edit_chart_dialog);
    add_action(app, "insert-pivot-table", show_pivot_dialog);
    add_action(
        app,
        "refresh-pivot-tables",
        crate::pivot_dialog::refresher(controller.clone(), drawing_area.clone()),
    );
}

/// Conditional format, filter, names, print area and row/column visibility.
pub(super) fn register_sheet_commands(core: &Core, grid: &Grid, win_ref: &WinRef) {
    let app = &core.app;
    let win_ref = win_ref.clone();
    let controller = core.controller.clone();
    let drawing_area = grid.drawing_area.clone();

    crate::table_style_ui::register_action(app, &controller, &drawing_area);
    {
        let ctl = controller.clone();
        let da = drawing_area.clone();
        let wr = win_ref.clone();
        let act = gtk4::gio::SimpleAction::new("conditional-format", None);
        act.connect_activate(move |_, _| {
            show_conditional_format_dialog(&ctl, &da, wr.borrow().as_ref());
        });
        app.add_action(&act);
    }
    {
        let ctl = controller.clone();
        let da = drawing_area.clone();
        let wr = win_ref.clone();
        let act = gtk4::gio::SimpleAction::new("filter-by-column", None);
        act.connect_activate(move |_, _| {
            show_filter_dialog(&ctl, &da, wr.borrow().as_ref());
        });
        app.add_action(&act);
    }
    {
        let ctl = controller.clone();
        let da = drawing_area.clone();
        let act = gtk4::gio::SimpleAction::new("clear-filter", None);
        act.connect_activate(move |_, _| {
            crate::sheet_actions::apply(&ctl, &da, |c| c.clear_filter());
            da.queue_draw();
        });
        app.add_action(&act);
    }
    {
        let ctl = controller.clone();
        let wr = win_ref.clone();
        let act = gtk4::gio::SimpleAction::new("define-name", None);
        act.connect_activate(move |_, _| {
            show_define_name_dialog(&ctl, wr.borrow().as_ref());
        });
        app.add_action(&act);
    }
    {
        let ctl = controller.clone();
        let da = drawing_area.clone();
        let act = gtk4::gio::SimpleAction::new("set-print-area", None);
        act.connect_activate(move |_, _| {
            let sel = ctl.borrow().state.borrow().sheet().selection_rect();
            crate::sheet_actions::apply(&ctl, &da, |c| c.set_print_area(sel));
            da.queue_draw();
        });
        app.add_action(&act);
    }
    {
        let ctl = controller.clone();
        let da = drawing_area.clone();
        let act = gtk4::gio::SimpleAction::new("clear-print-area", None);
        act.connect_activate(move |_, _| {
            crate::sheet_actions::apply(&ctl, &da, |c| c.clear_print_area());
            da.queue_draw();
        });
        app.add_action(&act);
    }
    {
        let ctl = controller.clone();
        let da = drawing_area.clone();
        let act = gtk4::gio::SimpleAction::new("hide-selected-rows", None);
        act.connect_activate(move |_, _| {
            crate::sheet_actions::apply(&ctl, &da, |c| c.hide_selected_rows());
            da.queue_draw();
        });
        app.add_action(&act);
    }
    {
        let ctl = controller.clone();
        let da = drawing_area.clone();
        let act = gtk4::gio::SimpleAction::new("unhide-all-rows", None);
        act.connect_activate(move |_, _| {
            crate::sheet_actions::apply(&ctl, &da, |c| c.unhide_all_rows());
            da.queue_draw();
        });
        app.add_action(&act);
    }
    {
        let ctl = controller.clone();
        let da = drawing_area.clone();
        let act = gtk4::gio::SimpleAction::new("hide-selected-cols", None);
        act.connect_activate(move |_, _| {
            crate::sheet_actions::apply(&ctl, &da, |c| c.hide_selected_cols());
            da.queue_draw();
        });
        app.add_action(&act);
    }
    {
        let ctl = controller.clone();
        let da = drawing_area.clone();
        let act = gtk4::gio::SimpleAction::new("unhide-all-cols", None);
        act.connect_activate(move |_, _| {
            crate::sheet_actions::apply(&ctl, &da, |c| c.unhide_all_cols());
            da.queue_draw();
        });
        app.add_action(&act);
    }
    {
        let ctl = controller.clone();
        let wr = win_ref.clone();
        let da = drawing_area.clone();
        let act = gtk4::gio::SimpleAction::new("page-setup", None);
        act.connect_activate(move |_, _| {
            show_page_setup_dialog(&ctl, &da, wr.borrow().as_ref());
        });
        app.add_action(&act);
    }
}

pub(super) fn register_export_pdf(core: &Core, win_ref: &WinRef) {
    let win_ref = win_ref.clone();

    add_action(&core.app, "export-pdf", export_pdf(core, &win_ref));
}

/// Labels the command palette shows for the actions above.
pub(super) fn register_labels() {
    suite_common::actions::register_labels(&[
        (
            "app.cycle-number-format",
            &suite_common::i18n("Cycle Number Format"),
        ),
        (
            "app.cycle-cell-border",
            &suite_common::i18n("Cycle Cell Border"),
        ),
        ("app.merge-cells", &suite_common::i18n("Merge Cells")),
        ("app.insert-chart", &suite_common::i18n("Insert Chart…")),
        ("app.edit-chart", &suite_common::i18n("Edit Chart…")),
        (
            "app.insert-pivot-table",
            &suite_common::i18n("Insert Pivot Table…"),
        ),
        (
            "app.refresh-pivot-tables",
            &suite_common::i18n("Refresh Pivot Tables"),
        ),
        ("app.table-style", &suite_common::i18n("Table Style…")),
        (
            "app.conditional-format",
            &suite_common::i18n("Conditional Formatting…"),
        ),
        (
            "app.filter-by-column",
            &suite_common::i18n("Filter by Selected Column…"),
        ),
        ("app.clear-filter", &suite_common::i18n("Clear Filter")),
        ("app.define-name", &suite_common::i18n("Define Name…")),
        ("app.set-print-area", &suite_common::i18n("Set Print Area")),
        (
            "app.clear-print-area",
            &suite_common::i18n("Clear Print Area"),
        ),
        (
            "app.hide-selected-rows",
            &suite_common::i18n("Hide Selected Rows"),
        ),
        (
            "app.unhide-all-rows",
            &suite_common::i18n("Unhide All Rows"),
        ),
        (
            "app.hide-selected-cols",
            &suite_common::i18n("Hide Selected Columns"),
        ),
        (
            "app.unhide-all-cols",
            &suite_common::i18n("Unhide All Columns"),
        ),
        ("app.page-setup", &suite_common::i18n("Page Setup…")),
        ("app.export-pdf", &suite_common::i18n("Export as PDF…")),
        ("app.open-file", &suite_common::i18n("Open Spreadsheet…")),
        ("app.save-file", &suite_common::i18n("Save")),
        (
            "app.save-file-as",
            &suite_common::i18n("Save as Excel Workbook…"),
        ),
        ("app.new-document", &suite_common::i18n("New Spreadsheet")),
        ("app.undo", &suite_common::i18n("Undo")),
        ("app.redo", &suite_common::i18n("Redo")),
        ("app.goto-cell", &suite_common::i18n("Go to Cell…")),
        ("app.add-sheet", &suite_common::i18n("Add Sheet")),
        ("app.rename-sheet", &suite_common::i18n("Rename Sheet…")),
        (
            "app.move-sheet-left",
            &suite_common::i18n("Move Sheet Left"),
        ),
        (
            "app.move-sheet-right",
            &suite_common::i18n("Move Sheet Right"),
        ),
        ("app.delete-sheet", &suite_common::i18n("Delete Sheet…")),
    ]);
}

/// Registers every toolbar and menu action and its palette label.
pub(super) fn register(core: &Core, grid: &Grid, win_ref: &WinRef) {
    register_format_and_chart(core, grid);
    register_sheet_commands(core, grid, win_ref);
    register_export_pdf(core, win_ref);
    register_labels();
}
