// SPDX-License-Identifier: GPL-3.0-or-later
//
// Window close-request: Save / Discard / Cancel guard.
// Split out of `TablesWindow::new` (#1660): same code, same order, one named
// unit per concern.

use super::*;

/// Mirrors Letters' force_close re-entrancy pattern: close-request can't await a
/// dialog response, so the handler stops the first close, and the dialog's own
/// response re-invokes .close() with the guard set.
pub(super) fn connect(core: &Core, suite_win: &suite_common::SuiteWindow) {
    let controller = core.controller.clone();
    let state = core.state.clone();
    let current_path = core.current_path.clone();
    let autosave_slot = core.autosave_slot.clone();

    let ctl = controller.clone();
    let s = state.clone();
    let path_state = current_path.clone();
    let slot = autosave_slot.clone();
    let force_close = Rc::new(Cell::new(false));
    suite_win.window.connect_close_request(move |win| {
        if force_close.get() {
            return gtk4::glib::Propagation::Proceed;
        }
        if !ctl.borrow().is_dirty() {
            return gtk4::glib::Propagation::Proceed;
        }
        let dialog =
            suite_common::dialogs::save_changes_question(&[suite_common::dialogs::document_name(
                win,
            )]);

        let win_weak = win.downgrade();
        let force_close = force_close.clone();
        let ctl = ctl.clone();
        let s = s.clone();
        let path_state = path_state.clone();
        let slot = slot.clone();
        dialog.choose(
            Some(win),
            None::<&gio::Cancellable>,
            move |response: glib::GString| {
                let Some(win) = win_weak.upgrade() else {
                    return;
                };
                if response == "discard" {
                    slot.clear_or_report();
                    force_close.set(true);
                    win.close();
                    return;
                }
                if response != "save" {
                    return;
                }
                let existing_path = path_state.borrow().clone();
                if let Some(path) = existing_path {
                    let path_str = path.to_string_lossy().into_owned();
                    let win2 = win.clone();
                    crate::persistence::request_save(
                        win,
                        Some(&path_str),
                        &path,
                        &s,
                        &ctl,
                        &slot,
                        move || {
                            force_close.set(true);
                            win2.close();
                        },
                    );
                    return;
                }
                // Never saved: prompt for a destination, then close only
                // once that save actually succeeds.
                let dlg = gtk4::FileDialog::new();
                let f = gtk4::FileFilter::new();
                f.add_suffix("xlsx");
                f.set_name(Some("Excel Workbook (.xlsx)"));
                let fl = gio::ListStore::new::<gtk4::FileFilter>();
                fl.append(&f);
                dlg.set_filters(Some(&fl));
                dlg.set_initial_name(Some("Untitled.xlsx"));
                let win2 = win.clone();
                let slot = slot.clone();
                dlg.save(Some(&win), None::<&gio::Cancellable>, move |result| {
                    if let Ok(file) = result {
                        if let Some(path) = crate::persistence::local_path(&file, true, Some(&win2))
                        {
                            let win3 = win2.clone();
                            let save_path = path.clone();
                            crate::persistence::request_save(
                                win2,
                                None,
                                &save_path,
                                &s,
                                &ctl,
                                &slot,
                                move || {
                                    *path_state.borrow_mut() = Some(path);
                                    force_close.set(true);
                                    win3.close();
                                },
                            );
                        }
                    }
                });
            },
        );
        gtk4::glib::Propagation::Stop
    });
}
