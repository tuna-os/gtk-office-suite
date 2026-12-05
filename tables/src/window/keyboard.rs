// SPDX-License-Identifier: GPL-3.0-or-later
//
// Grid keyboard: arrows move, Shift+arrows extend, Delete clears, type to edit.
// Split out of `TablesWindow::new` (#1660): same code, same order, one named
// unit per concern.

use super::*;

/// Arrows move, Shift+arrows extend, Delete clears, copy/paste, type-to-edit.
pub(super) fn connect(core: &Core, grid: &Grid, fx: &FxBar, refresh_sel: &Rc<dyn Fn()>) {
    let refresh_sel = refresh_sel.clone();
    let controller = core.controller.clone();
    let state = core.state.clone();
    let drawing_area = grid.drawing_area.clone();
    let fx_entry = fx.fx_entry.clone();

    drawing_area.set_focusable(true);
    let s = state.clone();
    let ctl = controller.clone();
    let da = drawing_area.clone();
    let fx = fx_entry.clone();
    let refresh = refresh_sel.clone();
    let key = gtk4::EventControllerKey::new();
    key.connect_key_pressed(move |_, keyval, _code, mods| {
        use gtk4::gdk::Key;
        let shift = mods.contains(gtk4::gdk::ModifierType::SHIFT_MASK);
        let ctrl = mods.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
        if ctrl && keyval == Key::c {
            copy_selection(&s, &da);
            return gtk4::glib::Propagation::Stop;
        }
        if ctrl && keyval == Key::v {
            paste(&ctl, &da, &refresh);
            return gtk4::glib::Propagation::Stop;
        }
        let delta = match keyval {
            Key::Up => Some((-1i64, 0i64)),
            Key::Down => Some((1, 0)),
            Key::Left => Some((0, -1)),
            Key::Right => Some((0, 1)),
            _ => None,
        };
        if let Some((dr, dc)) = delta {
            // Shift extends from the range's moving end; a plain
            // arrow moves the anchor cell, past cells protection
            // does not let the user select (TBL-005).
            let moved = {
                let st = s.borrow();
                let mut sh = st.sheet_mut();
                sh.try_step_selection(dr, dc, shift) && !shift
            };
            if moved {
                let (r, c) = {
                    let st = s.borrow();
                    let sh = st.sheet();
                    (sh.selected_row, sh.selected_col)
                };
                crate::protection_ui::show_input(&fx, &s, r, c);
            }
            {
                let st = s.borrow();
                let sh = st.sheet();
                let (r, c) = (sh.selected_row, sh.selected_col);
                let shown = sh.cell(r, c).to_string();
                drop(sh);
                update_grid_a11y(&da, &tables_core::sheet::col_label(c), r, &shown);
            }
            refresh();
            da.queue_draw();
            return gtk4::glib::Propagation::Stop;
        }
        if keyval == Key::Delete || keyval == Key::BackSpace {
            if !crate::sheet_actions::apply(&ctl, &da, |c| {
                c.clear_selection();
            }) {
                return gtk4::glib::Propagation::Stop;
            }
            refresh();
            da.queue_draw();
            return gtk4::glib::Propagation::Stop;
        }
        // Type-to-edit: any other printable keystroke on the focused
        // grid starts editing the selected cell, spreadsheet-style
        // (Excel/Calc/Sheets), instead of requiring a click into the
        // formula bar first.
        if !ctrl && !mods.contains(gtk4::gdk::ModifierType::ALT_MASK) {
            if let Some(ch) = keyval.to_unicode() {
                if !ch.is_control() {
                    fx.set_text(&ch.to_string());
                    fx.grab_focus();
                    fx.set_position(-1);
                    return gtk4::glib::Propagation::Stop;
                }
            }
        }
        if keyval == Key::F2 || keyval == Key::Return || keyval == Key::KP_Enter {
            let (r, c) = {
                let st = s.borrow();
                let sh = st.sheet();
                (sh.selected_row, sh.selected_col)
            };
            crate::protection_ui::show_input(&fx, &s, r, c);
            fx.grab_focus();
            fx.set_position(-1);
            return gtk4::glib::Propagation::Stop;
        }
        gtk4::glib::Propagation::Proceed
    });
    drawing_area.add_controller(key);
}

/// Ctrl+C: the selection goes to the clipboard as the suite fragment, HTML
/// and plain text.
fn copy_selection(s: &Rc<RefCell<AppState>>, da: &gtk4::DrawingArea) {
    let st = s.borrow();
    let sh = st.sheet();
    let (r0, c0, r1, c1) = sh.selection_rect();
    let frag = tables_core::fragment::copy_range(&sh, &st.engine, r0, c0, r1, c1);
    let provider = suite_common::clipboard::provider(
        tables_core::fragment::MIME,
        &frag.to_json(),
        &frag.to_html(),
        &frag.to_plain(),
    );
    let _ = da.clipboard().set_content(Some(&provider));
}

/// Ctrl+V: a suite fragment if the clipboard offers one, otherwise plain
/// text pasted as a TSV grid.
fn paste(ctl: &Rc<RefCell<WorkbookController>>, da: &gtk4::DrawingArea, refresh: &Rc<dyn Fn()>) {
    let clipboard = da.clipboard();
    let ctl2 = ctl.clone();
    let da2 = da.clone();
    let refresh2 = refresh.clone();
    let apply = move |frag: tables_core::fragment::Fragment| {
        let (row, col) = {
            let controller = ctl2.borrow();
            let st = controller.state.borrow();
            let sh = st.sheet();
            (sh.selected_row, sh.selected_col)
        };
        if !crate::sheet_actions::apply(&ctl2, &da2, |c| c.paste_fragment(row, col, &frag)) {
            return;
        }
        refresh2();
        da2.queue_draw();
    };
    if suite_common::clipboard::offers(&clipboard, tables_core::fragment::MIME) {
        suite_common::clipboard::read_string(
            &clipboard,
            tables_core::fragment::MIME,
            move |json| {
                if let Some(frag) = json
                    .as_deref()
                    .and_then(tables_core::fragment::Fragment::from_json)
                {
                    apply(frag);
                }
            },
        );
    } else {
        clipboard.read_text_async(gtk4::gio::Cancellable::NONE, move |res| {
            if let Ok(Some(text)) = res {
                // Plain text pastes as a TSV grid.
                let rows: Vec<Vec<tables_core::fragment::GridCell>> = text
                    .lines()
                    .map(|l| {
                        l.split('\t')
                            .map(|v| tables_core::fragment::GridCell {
                                value: v.to_string(),
                                ..Default::default()
                            })
                            .collect()
                    })
                    .collect();
                if !rows.is_empty() {
                    apply(tables_core::fragment::Fragment::Grid(rows));
                }
            }
        });
    }
}
