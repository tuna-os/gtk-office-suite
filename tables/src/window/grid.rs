// SPDX-License-Identifier: GPL-3.0-or-later
//
// The grid canvas: scroll adjustments, drawing area, accessible name, draw func.
// Split out of `TablesWindow::new` (#1660): same code, same order, one named
// unit per concern.

use super::*;

/// The grid canvas and the state the other phases draw on or scroll with.
pub(super) struct Grid {
    pub(super) grid_area: crate::grid_area::GridArea,
    pub(super) drawing_area: gtk4::DrawingArea,
    pub(super) h_adj: gtk4::Adjustment,
    pub(super) v_adj: gtk4::Adjustment,
    pub(super) show_gridlines: Rc<Cell<bool>>,
    pub(super) formula_refs: FormulaRefs,
    pub(super) pending_autofit: Rc<Cell<Option<usize>>>,
}

/// Scroll adjustments, the drawing area with its accessible name, and the
/// draw func.
pub(super) fn build(core: &Core) -> Grid {
    let controller = core.controller.clone();
    let state = core.state.clone();
    let settings = core.settings.clone();

    let show_gridlines = Rc::new(Cell::new(settings.boolean("show-gridlines")));
    // Cell/range references parsed live from the fx entry while typing
    // a formula (#113) — drawn as colored outlines on the grid, same
    // convention as Excel/Sheets. Empty outside formula editing.
    let formula_refs: FormulaRefs = Rc::new(RefCell::new(Vec::new()));
    // ── Scrolling ──────────────────────────────────────────────────
    let h_adj = gtk4::Adjustment::new(0.0, 0.0, 5000.0, 10.0, 50.0, 500.0);
    let v_adj = gtk4::Adjustment::new(0.0, 0.0, 5000.0, 10.0, 50.0, 500.0);

    // ── Drawing area ────────────────────────────────────────────────
    // GridArea exposes each cell as a virtual AT-SPI child
    // (grid_area.rs, issue #87); it IS a DrawingArea otherwise.
    let grid_area = crate::grid_area::GridArea::default();
    let drawing_area = grid_area.clone().upcast::<gtk4::DrawingArea>();
    drawing_area.set_vexpand(true);
    drawing_area.set_hexpand(true);
    // A11y: name the grid and keep its description tracking the active
    // cell; the per-cell children carry the detail.
    drawing_area.set_accessible_role(gtk4::AccessibleRole::Table);
    drawing_area.update_property(&[gtk4::accessible::Property::Label("Spreadsheet grid")]);
    update_grid_a11y(&drawing_area, "A", 0, "");
    // Column auto-fit (double-clicking a header divider) needs a
    // cairo context to measure text in, so it can only run inside a
    // draw. It is requested here and consumed by the draw func
    // below, rather than by swapping in a one-shot draw func: a
    // draw func that replaces itself frees the closure that is
    // running, and one that captures its own DrawingArea makes the
    // widget own itself, so dispose recurses into already-freed
    // memory (#507).
    let pending_autofit: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
    {
        let da_state = state.clone();
        let da_h = h_adj.clone();
        let da_v = v_adj.clone();
        let gl = show_gridlines.clone();
        let da_refs = formula_refs.clone();
        let autofit = pending_autofit.clone();
        let ctl = controller.clone();
        // The accent color comes from the widget handed to the
        // closure, never from a captured clone of it — see above.
        drawing_area.set_draw_func(move |da, cr, width, height| {
            if let Some(col) = autofit.take() {
                crate::sheet_actions::apply(&ctl, da, |c| {
                    c.mutate_sheet("Auto-fit Column", |sheet| {
                        auto_fit_column(cr, sheet, col, da_h.value());
                    });
                });
            }
            crate::grid_render::restore_saved_view(&da_state, &da_h, &da_v);
            draw_grid(
                cr,
                &da_state,
                width as f64,
                height as f64,
                da_h.value(),
                da_v.value(),
                gl.get(),
                &da_refs.borrow(),
                suite_common::accent_rgb(da),
            );
        });
        let gl = show_gridlines.clone();
        let da = drawing_area.clone();
        settings.connect_changed(Some("show-gridlines"), move |s, _| {
            gl.set(s.boolean("show-gridlines"));
            da.queue_draw();
        });
    }
    for adj in [&h_adj, &v_adj] {
        let (ga, s, h, v) = (
            grid_area.clone(),
            state.clone(),
            h_adj.clone(),
            v_adj.clone(),
        );
        adj.connect_value_changed(move |_| {
            ga.queue_draw();
            ga.set_geometry(&s.borrow().sheet(), (h.value(), v.value()));
        });
    }

    Grid {
        grid_area,
        drawing_area,
        h_adj,
        v_adj,
        show_gridlines,
        formula_refs,
        pending_autofit,
    }
}
