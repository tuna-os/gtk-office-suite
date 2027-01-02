// SPDX-License-Identifier: GPL-3.0-or-later
//
// File actions: new, open, save and save as.
// Split out of `TablesWindow::new` (#1660): same code, same order, one named
// unit per concern.

use super::*;

pub(super) fn new_document(core: &Core, fx: &FxBar, stack: &gtk4::Stack) {
    let app = &core.app;
    let stack = stack.clone();
    let fx_entry = fx.fx_entry.clone();

    let st = stack.clone();
    let fx = fx_entry.clone();
    let act = gtk4::gio::SimpleAction::new("new-document", None);
    act.connect_activate(move |_, _| {
        st.set_visible_child_name("editor");
        // Focus the formula entry so typing works immediately (and so
        // AT-SPI tests can drive the grid deterministically).
        fx.grab_focus();
    });
    app.add_action(&act);
}

/// File Open action.
pub(super) fn open_file(
    core: &Core,
    grid: &Grid,
    fx: &FxBar,
    sheets: &SheetBar,
    stack: &gtk4::Stack,
    suite_win: &suite_common::SuiteWindow,
) {
    let app = &core.app;
    let stack = stack.clone();
    let controller = core.controller.clone();
    let state = core.state.clone();
    let current_path = core.current_path.clone();
    let drawing_area = grid.drawing_area.clone();
    let fx_entry = fx.fx_entry.clone();
    let sheet_model = sheets.sheet_model.clone();
    let sheet_switcher = sheets.sheet_switcher.clone();

    let s = state.clone();
    let st = stack.clone();
    let w = suite_win.window.clone();
    let fx = fx_entry.clone();
    let da = drawing_area.clone();
    let sm = sheet_model.clone();
    let sd = sheet_switcher.clone();
    let path_state = current_path.clone();
    let ctl = controller.clone();
    let act = gtk4::gio::SimpleAction::new("open-file", None);
    act.connect_activate(move |_, _| {
        let (s, st, w, fx, da, sm, sd, path_state, ctl) = (
            s.clone(),
            st.clone(),
            w.clone(),
            fx.clone(),
            da.clone(),
            sm.clone(),
            sd.clone(),
            path_state.clone(),
            ctl.clone(),
        );
        let dirty = ctl.borrow().is_dirty();
        let parent = w.clone();
        suite_common::confirm_discarding(&parent, dirty, "workbook", move || {
            let dlg = gtk4::FileDialog::new();
            dlg.set_filters(Some(&suite_common::file_dialogs::open_filters(
                "Spreadsheets",
                tables_core::io::FORMATS,
            )));
            let s = s.clone();
            let st = st.clone();
            let w2 = w.clone();
            let fx = fx.clone();
            let da = da.clone();
            let sm = sm.clone();
            let sd = sd.clone();
            let path_state = path_state.clone();
            let ctl = ctl.clone();
            dlg.open(
                Some(&w),
                None::<&gio::Cancellable>,
                move |result: Result<gio::File, glib::Error>| {
                    if let Ok(file) = result {
                        if let Some(path) = crate::persistence::local_path(&file, false, Some(&w2))
                        {
                            let path_str = path.to_string_lossy().to_string();
                            // `load_workbook` owns the extension dispatch
                            // so the dialog, drag-and-drop and CLI open all
                            // accept the same formats, and multi-sheet
                            // workbooks keep every sheet rather than
                            // collapsing to a single "Sheet1".
                            match load_workbook(&path_str) {
                                Ok((engine, sheets)) => {
                                    crate::context_share::replaced(&ctl);
                                    // The sheet the file was left on,
                                    // never a hidden one (`opening_sheet`).
                                    let opening = tables_core::io::opening_sheet(&path_str);
                                    let names = sheets
                                        .iter()
                                        .map(|sheet| sheet.name.clone())
                                        .collect::<Vec<_>>();
                                    // Scoped so the RefMut guard drops before
                                    // set_selected() below: GtkDropDown fires
                                    // selected-notify synchronously, and that
                                    // handler also borrows this same state.
                                    {
                                        let mut ss = s.borrow_mut();
                                        ss.engine = engine;
                                        ss.sheets = sheets
                                            .into_iter()
                                            .map(|sheet| Rc::new(RefCell::new(sheet)))
                                            .collect();
                                        attach_xlsx_sidecars(&path_str, &ss.sheets);
                                        ss.active_sheet = 0;
                                        let _ = ss.switch_sheet(
                                            opening.min(names.len().saturating_sub(1)),
                                        );
                                    }
                                    // Update sheet switcher
                                    sm.splice(0, sm.n_items(), &[]);
                                    for name in &names {
                                        sm.append(name);
                                    }
                                    sd.set_selected(
                                        opening.min(names.len().saturating_sub(1)) as u32
                                    );
                                    crate::protection_ui::show_active_input(&fx, &s);
                                    st.set_visible_child_name("editor");
                                    let name = std::path::Path::new(&path_str)
                                        .file_name()
                                        .map(|n| n.to_string_lossy().to_string())
                                        .unwrap_or_default();
                                    w2.set_title(Some(&format!("{name} — Tables")));
                                    *path_state.borrow_mut() = Some(path.clone());
                                    crate::context_share::path_changed(&ctl);
                                    // The workbook on screen is now the
                                    // file just read: nothing to save.
                                    ctl.borrow_mut().mark_clean();
                                    // Recent, as an open from the command
                                    // line or file manager is (open_path).
                                    suite_common::push_recent_file(
                                        &gio::Settings::new("org.tunaos.tables"),
                                        &path_str,
                                    );
                                    da.queue_draw();
                                }
                                Err(e) => {
                                    suite_common::dialogs::show_message(
                                        Some(&w2),
                                        &suite_common::i18n("Could Not Open File"),
                                        &e,
                                    );
                                }
                            }
                        }
                    }
                },
            );
        });
    });
    app.add_action(&act);
}

/// File Save As action.
pub(super) fn save_file_as(core: &Core, suite_win: &suite_common::SuiteWindow) {
    let app = &core.app;
    let controller = core.controller.clone();
    let state = core.state.clone();
    let current_path = core.current_path.clone();
    let autosave_slot = core.autosave_slot.clone();

    let s = state.clone();
    let ctl = controller.clone();
    let w = suite_win.window.clone();
    let path_state = current_path.clone();
    let slot = autosave_slot.clone();
    // no toast for now
    let act = gtk4::gio::SimpleAction::new("save-file-as", None);
    act.connect_activate(move |_, _| {
        // no toast
        let dlg = gtk4::FileDialog::new();
        let f = gtk4::FileFilter::new();
        f.add_suffix("xlsx");
        f.set_name(Some("Excel Workbook (.xlsx)"));
        let fl = gio::ListStore::new::<gtk4::FileFilter>();
        fl.append(&f);
        dlg.set_filters(Some(&fl));
        // Suggest the open document's own name under a writable
        // extension — "report.ods" offers "report.xlsx". Offering
        // "Untitled.xlsx" to someone saving out of a read-only format
        // is how a file loses track of which document it came from.
        let suggested = path_state
            .borrow()
            .as_ref()
            .map(|path| tables_core::io::xlsx_save_as_name(&path.to_string_lossy()))
            .unwrap_or_else(|| "Untitled.xlsx".to_string());
        dlg.set_initial_name(Some(&suggested));
        let s = s.clone();
        let ctl = ctl.clone();
        let w2 = w.clone();
        let path_state = path_state.clone();
        let slot = slot.clone();
        dlg.save(
            Some(&w),
            None::<&gio::Cancellable>,
            move |result: Result<gio::File, glib::Error>| {
                if let Ok(file) = result {
                    if let Some(path) = crate::persistence::local_path(&file, true, Some(&w2)) {
                        let source = path_state
                            .borrow()
                            .as_ref()
                            .map(|p| p.to_string_lossy().into_owned());
                        let save_path = path.clone();
                        let target_name = path.to_string_lossy().to_string();
                        let ctl_for_saved = ctl.clone();
                        crate::persistence::request_save(
                            w2,
                            source.as_deref(),
                            &save_path,
                            &s,
                            &ctl,
                            &slot,
                            move || {
                                let settings = gtk4::gio::Settings::new("org.tunaos.tables");
                                suite_common::push_recent_file(&settings, &target_name);
                                *path_state.borrow_mut() = Some(path);
                                crate::context_share::saved(&ctl_for_saved);
                            },
                        );
                    }
                }
            },
        );
    });
    app.add_action(&act);
}

/// File Save action.
pub(super) fn save_file(core: &Core, suite_win: &suite_common::SuiteWindow) {
    let app = &core.app;
    let controller = core.controller.clone();
    let state = core.state.clone();
    let current_path = core.current_path.clone();
    let autosave_slot = core.autosave_slot.clone();

    let s = state.clone();
    let ctl = controller.clone();
    let w = suite_win.window.clone();
    let path_state = current_path.clone();
    let app_for_save = app.clone();
    let slot = autosave_slot.clone();
    let act = gtk4::gio::SimpleAction::new("save-file", None);
    act.connect_activate(move |_, _| {
        let Some(path) = path_state.borrow().clone() else {
            app_for_save.activate_action("save-file-as", None);
            return;
        };
        // An imported read-only format cannot be saved in place. Say so
        // and route straight to Save As, which is pre-filled with the
        // same name under a writable extension.
        let path_str = path.to_string_lossy().to_string();
        if !tables_core::io::is_writable_format(&path_str) {
            let prompt = adw::AlertDialog::new(
                Some(&suite_common::i18n("Cannot Save in This Format")),
                Some(&unsupported_save_format_message(&path_str)),
            );
            prompt.add_response("cancel", &suite_common::i18n("_Cancel"));
            prompt.add_response("save-as", &suite_common::i18n("_Save As…"));
            prompt.set_response_appearance("save-as", adw::ResponseAppearance::Suggested);
            prompt.set_default_response(Some("save-as"));
            prompt.set_close_response("cancel");
            let app_for_prompt = app_for_save.clone();
            let w_for_prompt = w.clone();
            prompt.choose(
                Some(&w_for_prompt),
                None::<&gio::Cancellable>,
                move |response| {
                    if response == "save-as" {
                        app_for_prompt.activate_action("save-file-as", None);
                    }
                },
            );
            return;
        }
        // Ask first when the save would drop content the file
        // holds (#1272); cancelling writes nothing.
        let target = path_str.clone();
        let ctl_for_saved = ctl.clone();
        crate::persistence::request_save(
            w.clone(),
            Some(&path_str),
            std::path::Path::new(&path_str),
            &s,
            &ctl,
            &slot,
            move || {
                let settings = gtk4::gio::Settings::new("org.tunaos.tables");
                suite_common::push_recent_file(&settings, &target);
                crate::context_share::saved(&ctl_for_saved);
            },
        );
    });
    app.add_action(&act);
}

/// Registers the file actions.
pub(super) fn register(
    core: &Core,
    grid: &Grid,
    fx: &FxBar,
    sheets: &SheetBar,
    stack: &gtk4::Stack,
    suite_win: &suite_common::SuiteWindow,
) {
    new_document(core, fx, stack);
    open_file(core, grid, fx, sheets, stack, suite_win);
    save_file_as(core, suite_win);
    save_file(core, suite_win);
}
