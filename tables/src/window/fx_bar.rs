// SPDX-License-Identifier: GPL-3.0-or-later
//
// The formula bar: name box, fx entry, selection refresh and reference jumps.
// Split out of `TablesWindow::new` (#1660): same code, same order, one named
// unit per concern.

use super::*;

/// The formula bar: name box, fx entry and the selection readout.
pub(super) struct FxBar {
    pub(super) name_box: gtk4::Entry,
    pub(super) name_box_view: crate::name_box::NameBox,
    pub(super) fx_label: gtk4::Label,
    pub(super) fx_entry: gtk4::Entry,
    pub(super) fx_bar: gtk4::Box,
    pub(super) stats_label: gtk4::Label,
}

/// The name box, fx entry and formula editor, and the selection readout.
pub(super) fn build(core: &Core, grid: &Grid) -> FxBar {
    let controller = core.controller.clone();
    let drawing_area = grid.drawing_area.clone();
    let formula_refs = grid.formula_refs.clone();

    let name_box = gtk4::Entry::new();
    name_box.set_width_chars(7);
    name_box.set_max_width_chars(7);
    name_box.set_text("A1");
    name_box.set_tooltip_text(Some(&suite_common::i18n("Cell Reference or Name")));
    name_box.update_property(&[gtk4::accessible::Property::Label("Cell reference")]);
    let name_box_view = crate::name_box::NameBox::new(&name_box);

    let fx_label = gtk4::Label::new(Some("fx"));
    fx_label.add_css_class("dim-label");
    fx_label.set_margin_start(6);
    fx_label.set_margin_end(6);
    let fx_entry = gtk4::Entry::new();
    fx_entry.set_hexpand(true);
    fx_entry.set_placeholder_text(Some("Formula or value\u{2026}"));
    fx_entry.update_property(&[gtk4::accessible::Property::Label("Formula input")]);

    // The formula editor (DESIGN-UI.md): references as coloured tokens
    // matching their outlines on the grid, function autocomplete and
    // argument hints.
    crate::formula_bar::attach(&fx_entry, &controller, &formula_refs, &drawing_area);

    let fx_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    fx_bar.set_margin_start(6);
    fx_bar.set_margin_end(6);
    fx_bar.set_margin_top(6);
    fx_bar.set_margin_bottom(6);
    fx_bar.set_halign(gtk4::Align::Fill);
    fx_bar.append(&name_box);
    fx_bar.append(&fx_label);
    fx_bar.append(&fx_entry);
    // Live selection readout (status area, DESIGN-UI: "live, not
    // decorative"): cell ref in the name box; sum/avg/count of a range.
    let stats_label = gtk4::Label::new(None);
    stats_label.add_css_class("caption");
    stats_label.add_css_class("dim-label");
    stats_label.set_hexpand(true);
    stats_label.set_halign(gtk4::Align::End);
    // Describe, don't rename: a GtkLabel exposes its own text as its
    // accessible name, and overriding that with a static string made
    // a screen reader announce "Selection statistics" while never
    // reading the sum, average or count it exists to report.
    stats_label.update_property(&[gtk4::accessible::Property::Description(
        "Selection statistics",
    )]);

    FxBar {
        name_box,
        name_box_view,
        fx_label,
        fx_entry,
        fx_bar,
        stats_label,
    }
}

/// Rebuilds the accessible cells, name box and status from the selection.
pub(super) fn selection_refresher(
    core: &Core,
    grid: &Grid,
    fx: &FxBar,
    inspector_sync: &crate::format_inspector::SyncSlot,
) -> Rc<dyn Fn()> {
    let inspector_sync = inspector_sync.clone();
    let (app, ctl) = (core.app.clone(), core.controller.clone());
    let state = core.state.clone();
    let grid_area = grid.grid_area.clone();
    let h_adj = grid.h_adj.clone();
    let v_adj = grid.v_adj.clone();
    let name_box_view = fx.name_box_view.clone();
    let fx_entry = fx.fx_entry.clone();
    let stats_label = fx.stats_label.clone();

    let s = state.clone();
    let nb = name_box_view.clone();
    let stats = stats_label.clone();
    let (ga, h, v) = (grid_area.clone(), h_adj.clone(), v_adj.clone());
    let (isync, fx) = (inspector_sync.clone(), fx_entry.clone());
    Rc::new(move || {
        // Protection may have changed what can be selected or shown.
        crate::protection_ui::sync(&fx, &s);
        {
            let st = s.borrow();
            let sh = st.sheet();
            ga.sync_cells(&sh.data, &sh.formats, &sh.notes, sh.selection_rect());
            crate::grid_render::follow_selection(&ga, &sh, &h, &v);
            nb.show(&format!(
                "{}{}",
                tables_core::sheet::col_label(sh.selected_col),
                sh.selected_row + 1
            ));
            stats.set_text(&sh.selection_status());
        }
        crate::sheet_actions::sync_toggles(&app, &ctl);
        if let Some(sync) = isync.borrow().as_ref() {
            sync();
        }
    })
}

/// Format Cells sheet (DESIGN-UI §Tables): right-click or the palette opens it.
pub(super) fn format_cells_action(core: &Core, grid: &Grid, refresh_sel: &Rc<dyn Fn()>) {
    let app = &core.app;
    let refresh_sel = refresh_sel.clone();
    let controller = core.controller.clone();
    let drawing_area = grid.drawing_area.clone();

    let ctl = controller.clone();
    let da = drawing_area.clone();
    let refresh = refresh_sel.clone();
    let act = gtk4::gio::SimpleAction::new("format-cells", None);
    act.connect_activate(move |_, _| {
        let parent = da.root().and_downcast::<adw::ApplicationWindow>();
        show_format_cells_dialog(&ctl, &da, &refresh, parent);
    });
    app.add_action(&act);
    suite_common::actions::register_labels(&[(
        "app.format-cells",
        &suite_common::i18n("Format Cells…"),
    )]);
}

/// Right-click on the cells and the column, note and validation popovers.
pub(super) fn attach_cell_menus(core: &Core, grid: &Grid, refresh_sel: &Rc<dyn Fn()>) {
    let app = &core.app;
    let refresh_sel = refresh_sel.clone();
    let controller = core.controller.clone();
    let drawing_area = grid.drawing_area.clone();
    let h_adj = grid.h_adj.clone();
    let v_adj = grid.v_adj.clone();

    // Right-click on the cells: the commands on the selection's rows
    // and columns, then its formatting. It used to open Format Cells
    // and nothing else.
    suite_common::menus::attach_context_menu(
        &drawing_area,
        &crate::sheet_actions::context_menu(),
        |_, _| {},
    );
    crate::column_menu::attach(&controller, &drawing_area, &h_adj, &refresh_sel);
    crate::notes::attach(
        app.upcast_ref(),
        &controller,
        &drawing_area,
        &h_adj,
        &v_adj,
        &refresh_sel,
    );
    crate::validation_list::attach(&controller, &drawing_area, &h_adj, &v_adj, &refresh_sel);
}

/// Jumping to a reference: the name box's Enter and Ctrl+G both go through
/// here, so a jump means the same thing however it was asked for.
pub(super) fn jump_to_reference(
    core: &Core,
    grid: &Grid,
    fx: &FxBar,
    refresh_sel: &Rc<dyn Fn()>,
) -> Rc<dyn Fn(&str) -> bool> {
    let refresh_sel = refresh_sel.clone();
    let controller = core.controller.clone();
    let state = core.state.clone();
    let drawing_area = grid.drawing_area.clone();
    let fx_entry = fx.fx_entry.clone();

    let s = state.clone();
    let ctl = controller.clone();
    let da = drawing_area.clone();
    let refresh = refresh_sel.clone();
    let fx = fx_entry.clone();
    let select_fx = crate::formula_bar::replace_on_first_input(&fx_entry);
    Rc::new(move |text: &str| {
        let target = tables_core::sheet::parse_cell_or_range(text).or_else(|| {
            let ctl = ctl.borrow();
            let names = &ctl.state.borrow().engine.model.workbook.defined_names;
            names
                .iter()
                .find(|n| n.name.eq_ignore_ascii_case(text.trim()))
                .and_then(|n| tables_core::sheet::parse_defined_name_range(&n.formula))
        });
        let Some((top, left, bottom, right)) = target else {
            return false;
        };
        let allowed = {
            let st = s.borrow();
            let mut sh = st.sheet_mut();
            let (max_r, max_c) = (sh.rows.saturating_sub(1), sh.cols.saturating_sub(1));
            sh.try_select_block(
                top.min(max_r),
                left.min(max_c),
                bottom.min(max_r),
                right.min(max_c),
            )
        };
        if !allowed {
            crate::protection_ui::notify(&da, crate::protection_ui::UNSELECTABLE);
            refresh();
            return false;
        }
        refresh();
        // The grid's accessible description has to follow the jump.
        // Without this it kept naming the last *committed* cell, so
        // jumping by cell reference or to a defined name announced
        // nothing — a screen-reader user was never told where they
        // had landed. `refresh_grid_a11y`'s own documentation
        // warns about exactly this staleness for sheet switches;
        // the name box was the path that still had it.
        //
        // It is also the observable the GUI journeys were missing:
        // with no signal that the selection moved, they had to wait
        // a fixed interval and hope, which is how three of them
        // came to fail under load with messages that read like
        // Tables bugs (#354).
        refresh_grid_a11y(&da, &s);
        da.queue_draw();
        // The bar shows the cell the jump landed on. `refresh` leaves
        // a focused bar alone, and a narrow window's Go to Cell
        // dialog hands focus back to the bar before the jump runs:
        // there the bar kept the last cell's input, or "Contents
        // hidden" after the sheet's protection was undone.
        let (r, c) = {
            let st = s.borrow();
            let sh = st.sheet();
            (sh.selected_row, sh.selected_col)
        };
        crate::protection_ui::show_input(&fx, &s, r, c);
        // Selected, so typing replaces the cell as in any spreadsheet.
        // grab_focus() selects only when focus moves in, and the
        // narrow window's Go to Cell dialog has already handed it
        // back: the caret sat before the old value and "300" over
        // "200" became "300200" (release soak, narrow-400). The
        // dialog can also lose the selection, so the first input
        // after a jump replaces the bar's text whatever it is.
        fx.grab_focus();
        select_fx();
        true
    })
}

/// Ctrl+G focuses the name box (or opens a dialog when it is hidden).
pub(super) fn goto_cell_action(
    core: &Core,
    grid: &Grid,
    fx: &FxBar,
    jump_to_reference: &Rc<dyn Fn(&str) -> bool>,
) {
    let app = &core.app;
    let jump_to_reference = jump_to_reference.clone();
    let drawing_area = grid.drawing_area.clone();
    let name_box = fx.name_box.clone();

    let nb = name_box.clone();
    let jump = jump_to_reference.clone();
    let root = drawing_area.clone();
    let act = gtk4::gio::SimpleAction::new("goto-cell", None);
    act.connect_activate(move |_, _| {
        // WidgetExt, not EntryExt: GtkEntry has its own
        // `is_visible` for password masking.
        if gtk4::prelude::WidgetExt::is_visible(&nb) {
            nb.grab_focus();
            nb.select_region(0, -1);
            return;
        }
        let prompt = suite_common::dialogs::prompt(
            &suite_common::i18n("Go to Cell"),
            Some(&suite_common::i18n(
                "Type a cell reference or a defined name.",
            )),
            &suite_common::i18n("Cell reference"),
            &nb.text(),
            &suite_common::i18n("_Go"),
        );
        let jump = jump.clone();
        prompt.present(root.root().as_ref(), move |reference| {
            if let Some(reference) = reference {
                jump(&reference);
            }
        });
    });
    app.add_action(&act);
    app.set_accels_for_action("app.goto-cell", &["<Primary>g"]);
}

/// Name box: Enter jumps to the typed reference or defined name.
pub(super) fn name_box_enter(fx: &FxBar, jump_to_reference: &Rc<dyn Fn(&str) -> bool>) {
    let jump_to_reference = jump_to_reference.clone();
    let name_box = fx.name_box.clone();

    let jump = jump_to_reference.clone();
    name_box.connect_activate(move |nb| {
        jump(&nb.text());
    });
}

/// Escape in the fx entry or name box returns focus to the grid.
pub(super) fn escape_returns_to_grid(grid: &Grid, fx: &FxBar) {
    let drawing_area = grid.drawing_area.clone();
    let name_box = fx.name_box.clone();
    let fx_entry = fx.fx_entry.clone();

    for entry in [&fx_entry, &name_box] {
        let da = drawing_area.clone();
        let key = gtk4::EventControllerKey::new();
        key.connect_key_pressed(move |_, keyval, _code, _mods| {
            if keyval == gtk::gdk::Key::Escape {
                da.grab_focus();
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
        entry.add_controller(key);
    }
}

/// Enter in the fx entry commits the formula bar.
pub(super) fn commit_on_enter(
    core: &Core,
    grid: &Grid,
    fx: &FxBar,
    refresh_sel: &Rc<dyn Fn()>,
    toast_overlay: &adw::ToastOverlay,
) {
    let refresh_sel = refresh_sel.clone();
    let toast_overlay = toast_overlay.clone();
    let controller = core.controller.clone();
    let state = core.state.clone();
    let drawing_area = grid.drawing_area.clone();
    let fx_entry = fx.fx_entry.clone();

    let s = state.clone();
    let ctl = controller.clone();
    let da = drawing_area.clone();
    let fx = fx_entry.clone();
    let refresh = refresh_sel.clone();
    let toasts = toast_overlay.clone();
    fx_entry.connect_activate(move |_| {
        let val = fx.text().to_string();
        let (r, c) = {
            let st = s.borrow();
            let sh = st.sheet();
            let r = sh.selected_row;
            let c = sh.selected_col;
            if let Some(rule) = &sh.validations[r][c] {
                if !rule.validate(&val) {
                    suite_common::toast_manager::show(
                        &toasts,
                        &suite_common::i18n("Invalid input — value rejected"),
                    );
                    return;
                }
            }
            (r, c)
        };
        if crate::sheet_actions::refuse_locked(&ctl, &toasts, r, c) {
            return;
        }
        ctl.borrow_mut().commit_formula_bar(r, c, &val);
        let shown = s.borrow().engine.cell(r, c);
        update_grid_a11y(&da, &tables_core::sheet::col_label(c), r, &shown);
        // Commit returns focus to the grid so arrow keys navigate
        // (Calc behavior); the next keystroke edits via the grid.
        refresh();
        da.grab_focus();
        da.queue_draw();
    });
}

/// Wires the formula bar: actions, reference jumps, Escape and commit.
pub(super) fn wire(
    core: &Core,
    grid: &Grid,
    fx: &FxBar,
    refresh_sel: &Rc<dyn Fn()>,
    toast_overlay: &adw::ToastOverlay,
) {
    format_cells_action(core, grid, refresh_sel);
    attach_cell_menus(core, grid, refresh_sel);
    let jump = jump_to_reference(core, grid, fx, refresh_sel);
    goto_cell_action(core, grid, fx, &jump);
    name_box_enter(fx, &jump);
    escape_returns_to_grid(grid, fx);
    commit_on_enter(core, grid, fx, refresh_sel, toast_overlay);
}
