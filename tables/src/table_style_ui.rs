// table_style_ui.rs — choosing a table style (tables_core::table_style).
// SPDX-License-Identifier: GPL-3.0-or-later
//
// `app.table-style` opens the suite's theme chooser for the table at the
// selection: "No Style" and the eight built-in themes, with switches for
// the header, the bands and the total row. The previews follow the
// switches, and are coloured by the function that styles the cells.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::{self as gtk, prelude::*};
use libadwaita::{self as adw, prelude::*};
use suite_common::i18n;
use suite_common::theme_chooser::{drawn_preview, Choice, Chooser};
use suite_common::themes::{SuiteTheme, THEMES};
use tables_core::controller::WorkbookController;
use tables_core::sheet::{BorderStyle, CellBorder};
use tables_core::style::CellStyle;
use tables_core::table_style::{cell_look, current, target, TableParts};

const PREVIEW_H: i32 = 126;
const ROWS: usize = 6;
/// Each column's share of a row: a bar of text and two of figures.
const COLUMNS: [(f64, f64); 3] = [(0.0, 0.46), (0.46, 0.27), (0.73, 0.27)];

/// A small table in theme `t`: bars for the text, as wide as text is.
fn draw(cr: &gtk::cairo::Context, w: f64, h: f64, t: Option<&SuiteTheme>, parts: TableParts) {
    let set = |(r, g, b): (f64, f64, f64)| cr.set_source_rgb(r, g, b);
    set((1.0, 1.0, 1.0));
    let _ = cr.paint();
    let (left, top) = (14.0, 12.0);
    let (tw, rh) = (w - 2.0 * left, (h - 2.0 * top) / ROWS as f64);
    for row in 0..ROWS {
        let (style, border) = cell_look(t, parts, row, ROWS, &CellStyle::default(), &CellBorder::none());
        let y = top + row as f64 * rh;
        if let Some(fill) = style.fill {
            set(fill.to_f64());
            cr.rectangle(left, y, tw, rh);
            let _ = cr.fill();
        }
        for (i, (x, share)) in COLUMNS.iter().enumerate() {
            let full = share * tw - 16.0;
            let len = full * [[0.75, 0.62, 0.9], [0.6, 0.8, 0.55], [0.85, 0.5, 0.7]][i][row % 3];
            let from = left + x * tw + 8.0 + if i == 0 { 0.0 } else { full - len };
            let thick = if style.bold { 5.0 } else { 3.0 };
            set(style.color.map_or((0.45, 0.45, 0.48), |c| c.to_f64()));
            cr.rectangle(from, y + (rh - thick) / 2.0, len, thick);
            let _ = cr.fill();
        }
        for (edge, at) in [(&border.top, y), (&border.bottom, y + rh)] {
            if *edge != BorderStyle::None {
                set(border.color);
                cr.rectangle(left, at - 0.75, tw, 1.5);
                let _ = cr.fill();
            }
        }
        if t.is_none() {
            set((0.88, 0.88, 0.89));
            cr.rectangle(left, y + rh - 0.5, tw, 1.0);
            let _ = cr.fill();
        }
    }
}

type Ctl = Rc<RefCell<WorkbookController>>;

fn show(parent: &gtk::DrawingArea, ctl: &Ctl) {
    let offer = ctl.borrow().suggested_table_parts();
    let (table, now) = {
        let c = ctl.borrow();
        let state = c.state.borrow();
        let sheet = state.sheet();
        (target(&sheet), current(&sheet))
    };
    if table.is_none() {
        suite_common::toast_manager::show_near(parent, &i18n("Select a table to style"));
        return;
    }
    let parts = Rc::new(Cell::new(now.map_or(offer, |(_, parts)| parts)));
    // A table without a style opens on the first one, not on "No Style".
    let selected = now.and_then(|(t, _)| THEMES.iter().position(|x| x == t)).unwrap_or(0) + 1;

    let previews: Rc<Vec<gtk::DrawingArea>> = Rc::new(
        std::iter::once(None)
            .chain(THEMES.iter().map(Some))
            .map(|t| {
                let parts = parts.clone();
                drawn_preview(PREVIEW_H, move |cr, w, h| draw(cr, w.into(), h.into(), t, parts.get()))
            })
            .collect(),
    );
    let names = std::iter::once((i18n("No Style"), i18n("Takes a table style off"))).chain(THEMES.iter().map(|t| (t.name.to_string(), i18n(t.description))));
    let choices = names.zip(previews.iter()).map(|((name, description), p)| Choice { name, description, preview: Some(p.clone().upcast()) }).collect();

    let group = adw::PreferencesGroup::new();
    type Field = fn(&mut TableParts) -> &mut bool;
    let rows: [(&str, Field); 3] = [("Header Row", |p| &mut p.header), ("Banded Rows", |p| &mut p.bands), ("Total Row", |p| &mut p.total)];
    for (title, field) in rows {
        let row = adw::SwitchRow::builder().title(i18n(title)).active(*field(&mut parts.get())).build();
        let (parts, previews) = (parts.clone(), previews.clone());
        row.connect_active_notify(move |row| {
            let mut p = parts.get();
            *field(&mut p) = row.is_active();
            parts.set(p);
            previews.iter().for_each(|a| a.queue_draw());
        });
        group.add(&row);
    }
    let settings = suite_common::dialogs::form_body(&[group.upcast_ref()]);

    let chooser = Chooser { title: &i18n("Table Style"), action: &i18n("_Apply"), choices, selected, settings: Some(settings.upcast_ref()) };
    let (grid, ctl) = (parent.clone(), ctl.clone());
    chooser.present(parent, move |chosen| {
        let theme = chosen.checked_sub(1).and_then(|i| THEMES.get(i));
        crate::sheet_actions::apply(&ctl, &grid, |c| {
            c.apply_table_style(theme, parts.get());
        });
        grid.queue_draw();
    });
}

/// Register the table style action.
pub(crate) fn register_action(app: &impl IsA<gtk::gio::ActionMap>, ctl: &Ctl, grid: &gtk::DrawingArea) {
    let action = gtk::gio::SimpleAction::new("table-style", None);
    let (ctl, grid) = (ctl.clone(), grid.clone());
    action.connect_activate(move |_, _| show(&grid, &ctl));
    app.add_action(&action);
}
