// SPDX-License-Identifier: GPL-3.0-or-later
//
// Mouse gestures on the grid.
// Split out of `TablesWindow::new` (#1660): same code, same order, one named
// unit per concern.

use super::*;

/// Single click selects a cell; a click in the column header sorts.
pub(super) fn select_on_click(core: &Core, grid: &Grid, fx: &FxBar, refresh_sel: &Rc<dyn Fn()>) {
    let refresh_sel = refresh_sel.clone();
    let controller = core.controller.clone();
    let state = core.state.clone();
    let drawing_area = grid.drawing_area.clone();
    let h_adj = grid.h_adj.clone();
    let v_adj = grid.v_adj.clone();
    let fx_entry = fx.fx_entry.clone();

    let s = state.clone();
    let ctl = controller.clone();
    let da = drawing_area.clone();
    let fx = fx_entry.clone();
    let h = h_adj.clone();
    let v = v_adj.clone();
    let refresh = refresh_sel.clone();
    let click = gtk4::GestureClick::new();
    click.connect_pressed(move |g, _n, x, y| {
        let st = s.borrow();
        let sh = st.sheet();
        // A click in the column header sorts by that column.
        if y < tables_core::sheet::col_header_height(&sh) {
            if let Some(col) = tables_core::sheet::col_at(x, h.value(), &sh) {
                drop(sh);
                drop(st);
                crate::sheet_actions::apply(&ctl, &da, |c| c.toggle_sort(col));
                da.queue_draw();
                return;
            }
        }
        // A press on the fill handle is the fill drag's (#520): the
        // handle straddles the corner, so its lower-right half lies
        // in the next cells, and selecting one of them here moved
        // the handle away before the drag could grab it.
        let sel = sh.selection_block();
        if hit_fill_handle(x, y, sel.2, sel.3, h.value(), v.value(), &sh) {
            return;
        }
        if let Some((col, row)) = xy_to_cell(x, y, h.value(), v.value(), &sh) {
            drop(sh);
            drop(st);
            let shift = g
                .current_event_state()
                .contains(gtk4::gdk::ModifierType::SHIFT_MASK);
            let moved = {
                let st = s.borrow();
                let mut sh = st.sheet_mut();
                if shift {
                    sh.try_extend_selection(row, col)
                } else {
                    sh.try_select_cell(row, col)
                }
            };
            if !moved {
                crate::protection_ui::notify(&da, crate::protection_ui::UNSELECTABLE);
                return;
            }
            let shown = s.borrow().engine.cell(row, col);
            update_grid_a11y(&da, &tables_core::sheet::col_label(col), row, &shown);
            // The formula bar edits inputs, not displayed results:
            // a formula cell shows its formula here, unless
            // protection hides it.
            let (ar, ac) = {
                let st = s.borrow();
                let sh = st.sheet();
                (sh.selected_row, sh.selected_col)
            };
            crate::protection_ui::show_input(&fx, &s, ar, ac);
            refresh();
            da.grab_focus();
            da.queue_draw();
        }
    });
    drawing_area.add_controller(click);
}

/// Dragging a column divider in the header resizes the column.
pub(super) fn resize_columns(core: &Core, grid: &Grid) {
    let controller = core.controller.clone();
    let state = core.state.clone();
    let drawing_area = grid.drawing_area.clone();
    let h_adj = grid.h_adj.clone();

    let s = state.clone();
    let da = drawing_area.clone();
    let h = h_adj.clone();
    let drag_col = Rc::new(Cell::new(None::<(usize, f64)>));
    let drag = gtk4::GestureDrag::new();
    drag.set_button(1);
    let dc2 = drag_col.clone();
    let dc3 = drag_col.clone();
    let s2 = s.clone();
    let resize_controller = controller.clone();
    let begin_controller = controller.clone();
    let begin_grid = drawing_area.clone();
    let end_grid = drawing_area.clone();
    drag.connect_drag_begin(move |_g, x, y| {
        let st = s.borrow();
        let sh = st.sheet();
        if let Some(col) = hit_col_divider(x, y, h.value(), &sh) {
            let width = sh.col_width(col);
            drop(sh);
            drop(st);
            if crate::sheet_actions::apply(&begin_controller, &begin_grid, |c| {
                c.begin_resize(tables_core::controller::Axis::Cols);
            }) {
                dc2.set(Some((col, width)));
            }
        }
    });
    drag.connect_drag_update(move |_g, dx, _dy| {
        if let Some((col, start_w)) = drag_col.get() {
            let new_w = (start_w + dx).clamp(30.0, 500.0);
            let st = s2.borrow_mut();
            let mut sh = st.sheet_mut();
            sh.set_col_width(col, new_w);
            drop(sh);
            drop(st);
            da.queue_draw();
        }
    });
    drag.connect_drag_end(move |_g, _dx, _dy| {
        if let Some((col, old_width)) = dc3.get() {
            let new_width = resize_controller
                .borrow()
                .state
                .borrow()
                .sheet()
                .col_width(col);
            if (new_width - old_width).abs() > f64::EPSILON {
                crate::sheet_actions::apply(&resize_controller, &end_grid, |c| {
                    c.record_resize(tables_core::controller::Axis::Cols, col, old_width);
                });
                end_grid.queue_draw();
            }
        }
        dc3.set(None);
    });
    drawing_area.add_controller(drag);
}

/// Dragging a row divider in the row header resizes the row (#113).
pub(super) fn resize_rows(core: &Core, grid: &Grid) {
    let controller = core.controller.clone();
    let state = core.state.clone();
    let drawing_area = grid.drawing_area.clone();
    let v_adj = grid.v_adj.clone();

    let s = state.clone();
    let da = drawing_area.clone();
    let v = v_adj.clone();
    let drag_row = Rc::new(Cell::new(None::<(usize, f64)>));
    let drag = gtk4::GestureDrag::new();
    drag.set_button(1);
    let dr2 = drag_row.clone();
    let dr3 = drag_row.clone();
    let s2 = s.clone();
    let resize_controller = controller.clone();
    let begin_controller = controller.clone();
    let begin_grid = drawing_area.clone();
    let end_grid = drawing_area.clone();
    drag.connect_drag_begin(move |_g, x, y| {
        let st = s.borrow();
        let sh = st.sheet();
        if let Some(row) = hit_row_divider(x, y, v.value(), &sh) {
            let height = sh.row_height(row);
            drop(sh);
            drop(st);
            if crate::sheet_actions::apply(&begin_controller, &begin_grid, |c| {
                c.begin_resize(tables_core::controller::Axis::Rows);
            }) {
                dr2.set(Some((row, height)));
            }
        }
    });
    drag.connect_drag_update(move |_g, _dx, dy| {
        if let Some((row, start_h)) = drag_row.get() {
            let new_h = (start_h + dy).clamp(12.0, 300.0);
            let st = s2.borrow_mut();
            let mut sh = st.sheet_mut();
            sh.set_row_height(row, new_h);
            drop(sh);
            drop(st);
            da.queue_draw();
        }
    });
    drag.connect_drag_end(move |_g, _dx, _dy| {
        if let Some((row, old_height)) = dr3.get() {
            let new_height = resize_controller
                .borrow()
                .state
                .borrow()
                .sheet()
                .row_height(row);
            if (new_height - old_height).abs() > f64::EPSILON {
                crate::sheet_actions::apply(&resize_controller, &end_grid, |c| {
                    c.record_resize(tables_core::controller::Axis::Rows, row, old_height);
                });
                end_grid.queue_draw();
            }
        }
        dr3.set(None);
    });
    drawing_area.add_controller(drag);
}

/// Drag range selection on the cell area, or a fill-handle drag.
pub(super) fn drag_select(core: &Core, grid: &Grid, refresh_sel: &Rc<dyn Fn()>) {
    let refresh_sel = refresh_sel.clone();
    let controller = core.controller.clone();
    let state = core.state.clone();
    let drawing_area = grid.drawing_area.clone();
    let h_adj = grid.h_adj.clone();
    let v_adj = grid.v_adj.clone();

    let s = state.clone();
    let ctl = controller.clone();
    let da = drawing_area.clone();
    let h = h_adj.clone();
    let v = v_adj.clone();
    let refresh = refresh_sel.clone();
    // Anchor cell of an in-progress selection drag, set on begin
    // only when the press is in the cell area (not header/divider).
    let anchor = Rc::new(Cell::new(None::<(usize, usize)>));
    // Source selection rect of an in-progress fill-handle drag
    // (#113) — mutually exclusive with `anchor`: a drag is either
    // extending the selection or filling from its handle, never
    // both.
    let filling = Rc::new(Cell::new(None::<(usize, usize, usize, usize)>));
    let drag = gtk4::GestureDrag::new();
    drag.set_button(1);
    {
        let s = s.clone();
        let h = h.clone();
        let v = v.clone();
        let anchor = anchor.clone();
        let filling = filling.clone();
        drag.connect_drag_begin(move |_g, x, y| {
            let st = s.borrow();
            let sh = st.sheet();
            let sel = sh.selection_block();
            if hit_fill_handle(x, y, sel.2, sel.3, h.value(), v.value(), &sh) {
                filling.set(Some(sel));
                return;
            }
            if hit_col_divider(x, y, h.value(), &sh).is_none() && y >= tables_core::sheet::col_header_height(&sh) {
                if let Some((col, row)) = xy_to_cell(x, y, h.value(), v.value(), &sh) {
                    anchor.set(Some((row, col)));
                }
            }
        });
    }
    {
        let s = s.clone();
        let anchor = anchor.clone();
        let filling = filling.clone();
        drag.connect_drag_update(move |g, dx, dy| {
            if filling.get().is_some() {
                // No live preview yet (#113 follow-up) — the fill
                // applies on release. Still redraw so the cursor
                // feedback (if any is added later) stays current.
                da.queue_draw();
                return;
            }
            let Some((ar, ac)) = anchor.get() else { return };
            // Ignore sub-threshold jitters so plain clicks stay clicks.
            if dx.abs() < 4.0 && dy.abs() < 4.0 {
                return;
            }
            let Some((sx, sy)) = g.start_point() else {
                return;
            };
            {
                let st = s.borrow();
                let sh = st.sheet();
                let (x, y) = (sx + dx, (sy + dy).max(tables_core::sheet::col_header_height(&sh)));
                let Some((col, row)) = xy_to_cell(x, y, h.value(), v.value(), &sh) else {
                    return;
                };
                drop(sh);
                let mut sh = st.sheet_mut();
                // A block protection does not allow keeps the last
                // one it did (TBL-005).
                if !sh.try_select_block(ar, ac, row, col) {
                    return;
                }
            }
            refresh();
            da.queue_draw();
        });
    }
    {
        let s = s.clone();
        let ctl = ctl.clone();
        let h = h_adj.clone();
        let v = v_adj.clone();
        let da = drawing_area.clone();
        let refresh = refresh_sel.clone();
        let anchor = anchor.clone();
        let filling = filling.clone();
        drag.connect_drag_end(move |g, dx, dy| {
            if let Some(sel) = filling.take() {
                if let Some((sx, sy)) = g.start_point() {
                    // Resolve the target cell in its own scope so
                    // this borrow of `s` (shared with the
                    // controller's own WorkbookState) is fully
                    // dropped before calling into the controller
                    // below — fill() needs its own borrow_mut of
                    // the same RefCell to apply the undo command,
                    // and an outstanding borrow here would panic
                    // ("already borrowed") instead of just failing
                    // to compile, since GTK signal handlers can't
                    // express that conflict at the type level.
                    let target = {
                        let st = s.borrow();
                        let sh = st.sheet();
                        let (x, y) = (sx + dx, (sy + dy).max(tables_core::sheet::col_header_height(&sh)));
                        xy_to_cell(x, y, h.value(), v.value(), &sh)
                    };
                    if let Some((col, row)) = target {
                        crate::sheet_actions::apply(&ctl, &da, |c| c.fill(sel, row, col));
                    }
                }
                refresh();
                da.queue_draw();
            }
            anchor.set(None);
        });
    }
    drawing_area.add_controller(drag);
}

/// Cursor feedback over the column dividers and header.
pub(super) fn cursor_feedback(core: &Core, grid: &Grid) {
    let state = core.state.clone();
    let drawing_area = grid.drawing_area.clone();
    let h_adj = grid.h_adj.clone();

    let s = state.clone();
    let da = drawing_area.clone();
    let h = h_adj.clone();
    let motion = gtk4::EventControllerMotion::new();
    motion.connect_motion(move |_m, x, y| {
        let st = s.borrow();
        let sh = st.sheet();
        let over_div = hit_col_divider(x, y, h.value(), &sh).is_some();
        let over_head = y < tables_core::sheet::col_header_height(&sh) && x > tables_core::sheet::row_header_width(&sh);
        if over_div {
            da.set_cursor_from_name(Some("col-resize"));
        } else if over_head {
            da.set_cursor_from_name(Some("pointer"));
        } else {
            da.set_cursor_from_name(Some("default"));
        }
    });
    drawing_area.add_controller(motion);
}

/// Double-click: inline edit, or auto-fit a column from its divider.
pub(super) fn double_click(core: &Core, grid: &Grid, toast_overlay: &adw::ToastOverlay) {
    let toast_overlay = toast_overlay.clone();
    let controller = core.controller.clone();
    let state = core.state.clone();
    let drawing_area = grid.drawing_area.clone();
    let h_adj = grid.h_adj.clone();
    let v_adj = grid.v_adj.clone();
    let pending_autofit = grid.pending_autofit.clone();

    let s = state.clone();
    let ctl = controller.clone();
    let da = drawing_area.clone();
    let h = h_adj.clone();
    let v = v_adj.clone();
    let autofit = pending_autofit.clone();
    let toasts = toast_overlay.clone();
    let dbl = gtk4::GestureClick::new();
    dbl.set_button(1);
    dbl.set_touch_only(false);
    dbl.connect_pressed(move |_g, n, x, y| {
        if n < 2 {
            return;
        }
        // Check for divider double-click first (auto-fit)
        {
            let st = s.borrow();
            let sh = st.sheet();
            if let Some(col) = hit_col_divider(x, y, h.value(), &sh) {
                drop(sh);
                drop(st);
                // Ask the permanent draw func to measure and
                // fit this column on its next pass.
                autofit.set(Some(col));
                da.queue_draw();
                return;
            }
        }
        let st = s.borrow();
        let sh = st.sheet();
        if let Some((col, row)) = xy_to_cell(x, y, h.value(), v.value(), &sh) {
            drop(sh);
            drop(st);
            if crate::sheet_actions::refuse_locked(&ctl, &toasts, row, col) {
                return;
            }
            let st = s.borrow_mut();
            let val = st.sheet().data[row][col].clone();
            // The cell's on-screen x, frozen columns included.
            let sx = tables_core::sheet::col_x(col, h.value(), &st.sheet());
            let cell_w = st.sheet().col_width(col);
            drop(st);
            // Position entry overlay at cell. Re-borrows fresh
            // (not the outer `sh`, whose lifetime must not be
            // extended across the borrow_mut above — see
            // gtk-refcell-signal-reentrancy) after the mutable
            // borrow used for cell_x/cell_w has been dropped.
            let sy = {
                let st2 = s.borrow();
                let sh2 = st2.sheet();
                tables_core::sheet::row_y(row, v.value(), &sh2)
            };
            let entry = gtk4::Entry::new();
            entry.set_text(&val);
            entry.set_size_request(cell_w as i32 - 4, ROW_HEIGHT as i32 - 2);
            let overlay = gtk4::Fixed::new();
            overlay.put(&entry, sx, sy);
            entry.grab_focus();
            entry.select_region(0, -1);

            let ctl2 = ctl.clone();
            let da2 = da.clone();
            entry.connect_activate(move |e| {
                let new_val = e.text().to_string();
                ctl2.borrow_mut().edit_cell(row, col, new_val);
                if let Some(p) = e.parent() {
                    p.unparent();
                }
                da2.queue_draw();
            });
            let focus_ctrl = gtk4::EventControllerFocus::new();
            let e2 = entry.clone();
            focus_ctrl.connect_leave(move |_| {
                if let Some(p) = e2.parent() {
                    p.unparent();
                }
            });
            entry.add_controller(focus_ctrl);
        }
    });
    drawing_area.add_controller(dbl);
}

/// Connects every mouse gesture on the grid.
pub(super) fn connect(
    core: &Core,
    grid: &Grid,
    fx: &FxBar,
    refresh_sel: &Rc<dyn Fn()>,
    toast_overlay: &adw::ToastOverlay,
) {
    select_on_click(core, grid, fx, refresh_sel);
    resize_columns(core, grid);
    resize_rows(core, grid);
    drag_select(core, grid, refresh_sel);
    cursor_feedback(core, grid);
    double_click(core, grid, toast_overlay);
}
