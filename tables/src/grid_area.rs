// grid_area.rs — DrawingArea subclass exposing spreadsheet cells as
// virtual AT-SPI children (issue #87, deep half).
// SPDX-License-Identifier: GPL-3.0-or-later
//
// GTK4 pattern for non-widget accessibles: each cell is a plain GObject
// implementing GtkAccessible; the grid overrides
// get_first_accessible_child, cells chain via get_next_accessible_sibling
// and point back via get_accessible_parent. Screen readers then see
// role=cell nodes with real names and bounds instead of one opaque
// image.

use gtk4::{self as gtk, glib, prelude::*, subclass::prelude::*};
use std::cell::RefCell;

use suite_common::format::NumberFormat;
use tables_core::sheet::{col_label, COL_HEADER_HEIGHT, COL_WIDTH, ROW_HEADER_WIDTH, ROW_HEIGHT};

// ── CellAccessible: one virtual cell ─────────────────────────────────

mod imp_cell {
    use super::*;
    use std::cell::{Cell, OnceCell};

    #[derive(Default)]
    pub struct CellAccessible {
        pub grid: OnceCell<glib::WeakRef<super::GridArea>>,
        pub row: Cell<usize>,
        pub col: Cell<usize>,
        pub context: RefCell<Option<gtk::ATContext>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CellAccessible {
        const NAME: &'static str = "TablesCellAccessible";
        type Type = super::CellAccessible;
        type ParentType = glib::Object;
        type Interfaces = (gtk::Accessible,);
    }

    impl ObjectImpl for CellAccessible {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPS: std::sync::OnceLock<Vec<glib::ParamSpec>> = std::sync::OnceLock::new();
            PROPS.get_or_init(|| {
                vec![glib::ParamSpecOverride::for_interface::<gtk::Accessible>(
                    "accessible-role",
                )]
            })
        }
        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            match pspec.name() {
                "accessible-role" => gtk::AccessibleRole::Cell.to_value(),
                _ => unimplemented!(),
            }
        }
        fn set_property(&self, _id: usize, _value: &glib::Value, _pspec: &glib::ParamSpec) {
            // The role is fixed at Cell.
        }
    }

    impl AccessibleImpl for CellAccessible {
        fn at_context(&self) -> Option<gtk::ATContext> {
            if let Some(ctx) = self.context.borrow().as_ref() {
                return Some(ctx.clone());
            }
            let grid = self.grid.get()?.upgrade()?;
            let display = grid.display();
            let ctx = gtk::ATContext::create(
                gtk::AccessibleRole::Cell,
                self.obj().upcast_ref::<gtk::Accessible>(),
                &display,
            )?;
            *self.context.borrow_mut() = Some(ctx.clone());
            Some(ctx)
        }

        fn accessible_parent(&self) -> Option<gtk::Accessible> {
            self.grid
                .get()
                .and_then(|w| w.upgrade())
                .map(|g| g.upcast::<gtk::Accessible>())
        }

        fn next_accessible_sibling(&self) -> Option<gtk::Accessible> {
            let grid = self.grid.get()?.upgrade()?;
            grid.imp().next_sibling_of(self.row.get(), self.col.get())
        }

        fn first_accessible_child(&self) -> Option<gtk::Accessible> {
            None
        }

        fn bounds(&self) -> Option<(i32, i32, i32, i32)> {
            let grid = self.grid.get()?.upgrade()?;
            let (x, w) = grid.imp().col_span(self.col.get());
            let (y, h) = grid.imp().row_span(self.row.get());
            Some((x.round() as i32, y.round() as i32, w.round() as i32, h.round() as i32))
        }

        fn platform_state(&self, _state: gtk::AccessiblePlatformState) -> bool {
            false
        }
    }
}

glib::wrapper! {
    pub struct CellAccessible(ObjectSubclass<imp_cell::CellAccessible>)
        @implements gtk::Accessible;
}

impl CellAccessible {
    fn new(grid: &GridArea, row: usize, col: usize) -> Self {
        let cell: Self = glib::Object::builder().build();
        let weak = glib::WeakRef::new();
        weak.set(Some(grid));
        cell.imp().grid.set(weak).ok();
        cell.imp().row.set(row);
        cell.imp().col.set(col);
        cell
    }

    fn update(&self, value: &str, selected: bool, note: Option<&str>) {
        let (row, col) = (self.imp().row.get(), self.imp().col.get());
        let name = if value.is_empty() {
            format!("{}{}, empty", col_label(col), row + 1)
        } else {
            format!("{}{}: {}", col_label(col), row + 1, value)
        };
        self.update_property(&[gtk::accessible::Property::Label(&name)]);
        // The note, which sighted users see on hover, is the cell's
        // description.
        match note {
            Some(note) => self.update_property(&[gtk::accessible::Property::Description(&format!("Note: {note}"))]),
            None => self.reset_property(gtk::AccessibleProperty::Description),
        }
        self.update_state(&[gtk::accessible::State::Selected(Some(selected))]);
    }
}

// ── GridArea: the drawing area exposing the cells ────────────────────

mod imp_grid {
    use super::*;

    #[derive(Default)]
    pub struct GridArea {
        pub cells: RefCell<Vec<CellAccessible>>,
        pub cols: std::cell::Cell<usize>,
        /// Where each exposed column and row is on screen, `(start, size)`
        /// in widget coordinates, scroll and frozen panes included (from
        /// tables_core::sheet::col_spans / row_spans).
        pub col_spans: RefCell<Vec<(f64, f64)>>,
        pub row_spans: RefCell<Vec<(f64, f64)>>,
        /// Visible extent so sibling iteration can skip hidden cells.
        pub visible_rows: std::cell::Cell<usize>,
        pub visible_cols: std::cell::Cell<usize>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for GridArea {
        const NAME: &'static str = "TablesGridArea";
        type Type = super::GridArea;
        type ParentType = gtk::DrawingArea;
        // Re-declare the interface: without this the AccessibleImpl
        // overrides below are never registered and GTK keeps using the
        // widget defaults (no virtual children).
        type Interfaces = (gtk::Accessible,);
    }

    impl ObjectImpl for GridArea {
        fn constructed(&self) {
            self.parent_constructed();
            // Redraw when the desktop scheme or accent changes (the custom
            // drawing reads @accent_bg_color).
            let sm = libadwaita::StyleManager::default();
            let weak = self.obj().downgrade();
            for prop in ["dark", "accent-color", "high-contrast"] {
                let weak = weak.clone();
                sm.connect_notify_local(Some(prop), move |_, _| {
                    if let Some(o) = weak.upgrade() {
                        o.queue_draw();
                    }
                });
            }
        }
    }
    impl WidgetImpl for GridArea {}
    impl DrawingAreaImpl for GridArea {}

    impl AccessibleImpl for GridArea {
        fn first_accessible_child(&self) -> Option<gtk::Accessible> {
            let cells = self.cells.borrow();
            let vis_rows = self.visible_rows.get().max(1);
            let vis_cols = self.visible_cols.get().max(1);
            let cols = self.cols.get().max(1);
            for idx in 0..cells.len() {
                let r = idx / cols;
                let c = idx % cols;
                if r < vis_rows && c < vis_cols {
                    return cells.get(idx).map(|c| c.clone().upcast::<gtk::Accessible>());
                }
            }
            None
        }
    }

    impl GridArea {
        pub fn next_sibling_of(&self, row: usize, col: usize) -> Option<gtk::Accessible> {
            let cols = self.cols.get();
            if cols == 0 {
                return None;
            }
            let vis_rows = self.visible_rows.get().max(1);
            let vis_cols = self.visible_cols.get().max(1);
            let mut idx = row * cols + col + 1;
            let cells = self.cells.borrow();
            while idx < cells.len() {
                let r = idx / cols;
                let c = idx % cols;
                if r < vis_rows && c < vis_cols {
                    return cells.get(idx).map(|c| c.clone().upcast::<gtk::Accessible>());
                }
                idx += 1;
            }
            None
        }

        /// x-origin and width of a column, in widget coordinates. A column
        /// past the last known span continues the default grid after it.
        pub fn col_span(&self, col: usize) -> (f64, f64) {
            let spans = self.col_spans.borrow();
            spans.get(col).copied().unwrap_or_else(|| {
                let (x, w) = spans.last().copied().unwrap_or((ROW_HEADER_WIDTH - COL_WIDTH, COL_WIDTH));
                (x + w + (col - spans.len()) as f64 * COL_WIDTH, COL_WIDTH)
            })
        }

        /// y-origin and height of a row; see `col_span`.
        pub fn row_span(&self, row: usize) -> (f64, f64) {
            let spans = self.row_spans.borrow();
            spans.get(row).copied().unwrap_or_else(|| {
                let (y, h) = spans.last().copied().unwrap_or((COL_HEADER_HEIGHT - ROW_HEIGHT, ROW_HEIGHT));
                (y + h + (row - spans.len()) as f64 * ROW_HEIGHT, ROW_HEIGHT)
            })
        }
    }
}

glib::wrapper! {
    pub struct GridArea(ObjectSubclass<imp_grid::GridArea>)
        @extends gtk::DrawingArea, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for GridArea {
    fn default() -> Self {
        glib::Object::builder().build()
    }
}

impl GridArea {
    /// Rebuild/update the virtual cells for the used data region (plus
    /// the selection), refreshing names, selection state, and geometry.
    /// The child set is rebuilt only when the exposed region grows.
    /// Where the cells are on screen now: call after anything that moves
    /// them (a scroll, a resize, a freeze).
    pub fn set_geometry(&self, sheet: &tables_core::sheet::SheetModel, scroll: (f64, f64)) {
        let (rows, cols) = (self.imp().visible_rows.get(), self.imp().visible_cols.get());
        *self.imp().col_spans.borrow_mut() = tables_core::sheet::col_spans(cols, scroll.0, sheet);
        *self.imp().row_spans.borrow_mut() = tables_core::sheet::row_spans(rows, scroll.1, sheet);
    }

    pub fn sync_cells(
        &self,
        data: &[Vec<String>],
        formats: &[Vec<NumberFormat>],
        notes: &[Vec<Option<String>>],
        sel: (usize, usize, usize, usize),
    ) {
        // Used extent: rows/cols containing data, plus the selection.
        let mut max_r = sel.2;
        let mut max_c = sel.3;
        for (r, row) in data.iter().enumerate() {
            for (c, v) in row.iter().enumerate() {
                let noted = notes.get(r).and_then(|n| n.get(c)).is_some_and(Option::is_some);
                if !v.is_empty() || noted {
                    if r > max_r {
                        max_r = r;
                    }
                    if c > max_c {
                        max_c = c;
                    }
                }
            }
        }
        let rows = (max_r + 1).min(data.len());
        let cols = (max_c + 1).min(data.first().map(|r| r.len()).unwrap_or(0));

        // Persistent flat child list, grown by appending and linked
        // into the existing chain (rebuilding the chain leaves the
        // AT-SPI bridge with stale references — it then reports no
        // children at all). Cells are addressed row-major over a column
        // count that only grows; row/col labels are re-assigned on
        // geometry changes and surplus cells are hidden.
        let grid_cols = self.imp().cols.get().max(cols);
        let needed = rows.max(1) * grid_cols.max(1);
        self.imp().visible_rows.set(rows);
        self.imp().visible_cols.set(cols);
        // Append without holding the borrow across GTK calls —
        // set_accessible_parent re-enters first_accessible_child.
        loop {
            let (len, prev) = {
                let cells = self.imp().cells.borrow();
                (cells.len(), cells.last().cloned())
            };
            if len >= needed {
                break;
            }
            let cell =
                CellAccessible::new(self, len / grid_cols.max(1), len % grid_cols.max(1));
            self.imp().cells.borrow_mut().push(cell.clone());
            // Linking uses set_accessible_parent(parent, next_sibling), not
            // gtk_accessible_update_next_accessible_sibling: that function
            // fetches the parent accessible with
            // gtk_at_context_get_accessible_parent() -- documented and
            // implemented as transfer none, a weak pointer -- and then
            // g_object_unref()s it (gtk/gtkaccessible.c, every GTK from
            // 4.10 through main). Each call therefore drops a reference
            // this process never owned, and after enough of them the
            // GridArea is finalized while still parented
            // ("has a parent GtkOverlay during dispose"), which is the
            // use-after-free behind #507. set_accessible_parent() sets both
            // the parent and the next sibling through the same ATContext
            // setters with no stray unref, so the chain the AT-SPI bridge
            // reads is identical.
            cell.set_accessible_parent(Some(self), None::<&CellAccessible>);
            if let Some(prev) = prev {
                prev.set_accessible_parent(Some(self), Some(&cell));
            }
        }
        self.imp().cols.set(grid_cols);

        let cells = self.imp().cells.borrow();
        for (idx, cell) in cells.iter().enumerate() {
            let (r, c) = (idx / grid_cols.max(1), idx % grid_cols.max(1));
            cell.imp().row.set(r);
            cell.imp().col.set(c);
            if r < rows && c < cols {
                cell.update_state(&[gtk::accessible::State::Hidden(false)]);
                let raw = data.get(r).and_then(|row| row.get(c));
                // A11y reads the formatted value, same as the canvas.
                let display = raw
                    .map(|v| {
                        formats
                            .get(r)
                            .and_then(|row| row.get(c))
                            .map(|f| f.format(v))
                            .unwrap_or_else(|| v.clone())
                    })
                    .unwrap_or_default();
                let selected = r >= sel.0 && r <= sel.2 && c >= sel.1 && c <= sel.3;
                let note = notes.get(r).and_then(|row| row.get(c)).and_then(Option::as_deref);
                cell.update(&display, selected, note);
            } else {
                cell.update_state(&[gtk::accessible::State::Hidden(true)]);
            }
        }
    }
}

// ── The grid's own description ──────────────────────────────────────

/// Describe the selected cell on the grid itself, for screen readers that
/// read the focused widget rather than its virtual cells.
pub(crate) fn update_grid_a11y(da: &gtk4::DrawingArea, col: &str, row: usize, value: &str) {
    let desc = if value.is_empty() {
        format!("cell {}{}, empty", col, row + 1)
    } else {
        format!("cell {}{}: {}", col, row + 1, value)
    };
    da.update_property(&[gtk4::accessible::Property::Description(&desc)]);
}

/// Recompute the grid's a11y description from the currently active sheet's
/// selection. Sheet switches change which cell "A1" refers to without
/// necessarily moving the on-screen selection, so anything that changes the
/// active sheet (add, switch, delete, reorder) must call this — otherwise
/// screen readers keep announcing the previous sheet's stale content.
pub(crate) fn refresh_grid_a11y(
    da: &gtk4::DrawingArea,
    state: &std::rc::Rc<RefCell<tables_core::controller::WorkbookState>>,
) {
    let st = state.borrow();
    let sh = st.sheet();
    let (r, c) = (sh.selected_row, sh.selected_col);
    let shown = sh.cell(r, c).to_string();
    drop(sh);
    update_grid_a11y(da, &tables_core::sheet::col_label(c), r, &shown);
}
