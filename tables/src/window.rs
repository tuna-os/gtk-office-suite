// SPDX-License-Identifier: GPL-3.0-or-later
//
// TablesWindow — Spreadsheet window with Cairo grid, formula bar, sheet tabs, and file I/O.
// GNOME GUI spec: AdwApplicationWindow + AdwToolbarView + AdwBreakpoint.

use gtk4::{self as gtk, gio, glib, prelude::*};
use libadwaita as adw;
use adw::prelude::{AdwDialogExt, AlertDialogExt, AlertDialogExtManual};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use suite_common::events::{Hint, Listener};
use tables_core::controller::{WorkbookController, WorkbookState};
use tables_core::sheet::*;
use crate::grid_render::{draw_grid, auto_fit_column};
use crate::grid_area::{refresh_grid_a11y, update_grid_a11y};
use crate::window_dialogs::{
    show_conditional_format_dialog, show_define_name_dialog, show_filter_dialog,
    show_format_cells_dialog, show_page_setup_dialog,
};
use suite_common::format::{NumberFormat, NumberFormatKind};

// ── Constants ──────────────────────────────────────────────────────────
// ── Shared state ─────────────────────────────────────────────────────
use suite_common::open_documents::{OpenDocument, Place};

pub type AppState = WorkbookState;

struct HistoryActionListener {
    undo: gtk4::gio::SimpleAction,
    redo: gtk4::gio::SimpleAction,
}

impl Listener<Hint> for HistoryActionListener {
    fn on_event(&self, hint: &Hint) {
        if let Hint::UndoStateChanged { can_undo, can_redo } = hint {
            self.undo.set_enabled(*can_undo);
            self.redo.set_enabled(*can_redo);
        }
    }
}

// File I/O lives in tables_core::io; window code only adapts AppState.
use tables_core::io::load_workbook;
use crate::persistence::{
    attach_xlsx_sidecars, autosave_bytes, autosave_state_dir, next_doc_id,
    unsupported_save_format_message,
};


/// Cell/range references parsed live from the fx entry while editing a
/// formula (#113), shared between the entry's connect_changed handler
/// and the renderer.
pub type FormulaRefs = Rc<RefCell<Vec<(usize, usize, usize, usize)>>>;


mod autosave;
mod chrome;
mod close_guard;
mod content;
mod file_actions;
mod fx_bar;
mod grid;
mod history;
mod keyboard;
mod pointer;
mod scroll;
mod sheets;
mod test_mode;
mod toolbar_actions;

use grid::Grid;
use fx_bar::FxBar;
use sheets::SheetBar;

/// The handles the later phases share once the content exists: the stack,
/// toast overlay, selection refresh, the Format inspector's sync slot and
/// the window slot (filled in by `chrome::assemble`).
struct Shared {
    stack: gtk4::Stack,
    toast_overlay: adw::ToastOverlay,
    refresh_sel: Rc<dyn Fn()>,
    inspector_sync: crate::format_inspector::SyncSlot,
    win_ref: WinRef,
}

/// The window an action's dialog is parented to, filled in once the window
/// exists (actions are registered before it is built).
type WinRef = Rc<RefCell<Option<adw::ApplicationWindow>>>;

/// The handles every setup phase shares: the application, the workbook and
/// its settings and autosave slot. Phase-specific widgets travel in their
/// own structs (`Grid`, `FxBar`, `SheetBar`).
struct Core {
    app: adw::Application,
    controller: Rc<RefCell<WorkbookController>>,
    state: Rc<RefCell<AppState>>,
    current_path: Rc<RefCell<Option<std::path::PathBuf>>>,
    settings: gio::Settings,
    autosave_slot: Rc<suite_common::autosave::AutosaveSlot>,
}

impl Core {
    fn new(app: &adw::Application) -> Self {
        let controller = Rc::new(RefCell::new(
            WorkbookController::new(DEFAULT_ROWS, DEFAULT_COLS)
                .expect("Failed to create spreadsheet controller"),
        ));
        let state = controller.borrow().state.clone();
        let current_path = controller.borrow().file_path.clone();
        let settings = gio::Settings::new("org.tunaos.tables");
        let autosave_slot = Rc::new(suite_common::autosave::AutosaveSlot::new(
            autosave_state_dir(), next_doc_id(),
        ));
        Self { app: app.clone(), controller, state, current_path, settings, autosave_slot }
    }
}

// ── Main window ────────────────────────────────────────────────────────

pub struct TablesWindow {
    pub window: adw::ApplicationWindow,
    drawing_area: gtk4::DrawingArea,
    fx_entry: gtk4::Entry,
    stack: gtk4::Stack,
    controller: Rc<RefCell<WorkbookController>>,
    state: Rc<RefCell<AppState>>,
    sheet_model: gtk4::StringList,
    sheet_switcher: gtk4::DropDown,
    current_path: Rc<RefCell<Option<std::path::PathBuf>>>,
    /// Rebuilds the accessible cells, name box and status from the
    /// selection; an open runs it so a screen reader sees the new file's
    /// cells before anything is clicked (#1283).
    refresh_sel: Rc<dyn Fn()>,
    /// This window's own snapshot slot. A field rather than only a
    /// constructor local because recovery has to write to it before it
    /// clears the orphan it recovered from — see `recover_from_snapshot`.
    autosave_slot: Rc<suite_common::autosave::AutosaveSlot>,
    /// Ownership of that slot, held for the window's lifetime so another
    /// launch does not offer this open workbook as a crash recovery.
    _autosave_owner: Option<suite_common::autosave::SnapshotOwner>,
}

impl TablesWindow {
    pub fn new(app: &adw::Application) -> Self {
        let core = Core::new(app);

        // Widgets first, then the behaviour wired onto them. Test-only
        // wiring lives in `test_mode` and stays apart from the production
        // phases.
        let grid = grid::build(&core);
        test_mode::attach(&core, &grid);
        let fx = fx_bar::build(&core, &grid);
        // The Format inspector's sync, set once it is built (further down).
        let inspector_sync: crate::format_inspector::SyncSlot = Rc::default();
        let refresh_sel = fx_bar::selection_refresher(&core, &grid, &fx, &inspector_sync);
        // Tables had no toast overlay at all, so the one `adw::Toast` in this
        // file was built, given a timeout, and dropped un-shown: the cell
        // value was rejected and the user was told nothing. Created before the
        // closures that post to it are wired.
        let toast_overlay = adw::ToastOverlay::new();
        fx_bar::wire(&core, &grid, &fx, &refresh_sel, &toast_overlay);
        pointer::connect(&core, &grid, &fx, &refresh_sel, &toast_overlay);

        let sheets = sheets::build(&fx);
        sheets::wire(&core, &grid, &fx, &sheets);
        let shared = Shared {
            stack: content::build_stack(&grid),
            toast_overlay,
            refresh_sel,
            inspector_sync,
            win_ref: Rc::new(RefCell::new(None)),
        };

        toolbar_actions::register(&core, &grid, &shared.win_ref);
        let chrome::Chrome { suite_win, autosave_notices } =
            chrome::assemble(&core, &grid, &fx, &sheets, &shared);
        chrome::responsive_breakpoints(&fx, &suite_win);
        close_guard::connect(&core, &suite_win);

        file_actions::register(&core, &grid, &fx, &sheets, &shared.stack, &suite_win);
        autosave::register(&core, &autosave_notices);
        history::register(&core, &grid, &sheets, &shared.refresh_sel);
        keyboard::connect(&core, &grid, &fx, &shared.refresh_sel);
        scroll::connect(&core, &grid);

        let Core { app, controller, state, current_path, autosave_slot, .. } = core;
        {
            // The action just registered is this window's own.
            let autosave = app.lookup_action("autosave-now");
            let (slot, path, ctl, state) =
                (autosave_slot.clone(), current_path.clone(), controller.clone(), state.clone());
            suite_common::open_documents::track(
                &suite_win.window,
                move || {
                    if let Some(autosave) = &autosave {
                        autosave.activate(None);
                    }
                },
                move || {
                    let path = suite_common::open_documents::reopenable(path.borrow().clone());
                    if path.is_none() && !ctl.borrow().is_dirty() {
                        return Vec::new(); // Nothing to come back to.
                    }
                    let state = state.borrow();
                    let sheet = state.sheet();
                    vec![OpenDocument {
                        doc_id: slot.doc_id().to_owned(),
                        path,
                        place: Place::Cell {
                            sheet: state.active_sheet,
                            row: sheet.selected_row,
                            col: sheet.selected_col,
                        },
                        active: true,
                    }]
                },
            );
        }
        Self {
            _autosave_owner: autosave_slot.claim(),
            autosave_slot: autosave_slot.clone(),
            window: suite_win.window,
            drawing_area: grid.drawing_area,
            fx_entry: fx.fx_entry,
            stack: shared.stack,
            controller,
            state,
            sheet_model: sheets.sheet_model,
            sheet_switcher: sheets.sheet_switcher,
            current_path,
            refresh_sel: shared.refresh_sel,
        }
    }

    pub fn present(&self) { self.window.present(); }

    /// Go back to `place`, if the workbook still has it.
    pub fn go_to(&self, place: &Place) {
        let Place::Cell { sheet, row, col } = *place else { return };
        if self.state.borrow_mut().switch_sheet(sheet).is_ok() {
            crate::sheet_bar::follow(&self.sheet_model, &self.sheet_switcher, &self.state);
            let state = self.state.borrow();
            let mut sheet = state.sheet_mut();
            if row < sheet.rows && col < sheet.cols {
                sheet.select_cell(row, col);
                drop(sheet);
                self.fx_entry.set_text(&state.presented_input(row, col).unwrap_or_default());
            }
        }
        // Scrolling to the cell needs the grid's size.
        let refresh = self.refresh_sel.clone();
        let area = self.drawing_area.clone();
        suite_common::open_documents::when_laid_out(&self.drawing_area, move || {
            refresh();
            area.queue_draw();
        });
    }

    /// Check for a snapshot orphaned by a crash (no matching clean save or
    /// discard ever cleared it) and load it if found. Call once, right
    /// after construction, before any explicit CLI-open — an explicit open
    /// target should win over recovering an unrelated document. Returns
    /// the id of the document it was, if one was recovered.
    ///
    /// A window holds one workbook, so this recovers one snapshot: the
    /// newest, which `find_orphaned_snapshots` now returns first. It tries
    /// each candidate in turn rather than only the first, because a
    /// candidate that reads back whole can still fail to *load* — an
    /// xlsx-shaped snapshot the importer rejects, or a temp file that
    /// cannot be written. Giving up on the first such candidate left every
    /// later snapshot unoffered, and since the failing one is never
    /// cleared, it kept winning on every subsequent launch: one unloadable
    /// snapshot could bury a user's recoverable work indefinitely.
    /// Snapshots after the one recovered here stay on disk and are offered
    /// on the next launch, which is as much as a single-document window can
    /// do without discarding them.
    pub fn recover_from_snapshot(&self) -> Option<String> {
        let state_dir = autosave_state_dir();
        for orphan_id in suite_common::autosave::find_orphaned_snapshots(&state_dir) {
            let orphan = suite_common::autosave::AutosaveSlot::new(state_dir.clone(), orphan_id.clone());
            let Some((bytes, meta)) = orphan.read() else { continue };
            let tmp = suite_common::autosave::recovery_scratch_path(&state_dir, "xlsx");
            if std::fs::write(&tmp, &bytes).is_err() {
                continue;
            }
            let recovered = self.open_path(&tmp.to_string_lossy()).is_ok();
            let _ = std::fs::remove_file(&tmp);
            if !recovered {
                continue;
            }
            // open_path() pointed current_path at the temp recovery file; the
            // recovered document actually targets the *original* path (or none,
            // for a document that was never saved before it crashed). It also
            // leaves the controller's dirty flag untouched (open_path replaces
            // state directly, bypassing execute()) — force it dirty so the
            // close guard still offers to save the recovered content.
            *self.current_path.borrow_mut() = meta.original_path.clone();
            crate::context_share::path_changed(&self.controller);
            self.controller.borrow_mut().mark_dirty();
            let name = meta.original_path.as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "Untitled".to_string());
            self.window.set_title(Some(&format!("{name} (Recovered) — Tables")));
            // Protect the recovered content before dropping the orphan it
            // came from; the order, and what a failed write means, are
            // explained on AutosaveSlot::adopt_recovered.
            if self.autosave_slot.adopt_recovered(&bytes, &meta) {
                orphan.clear_or_report();
            }
            return Some(orphan_id);
        }
        None
    }

    /// Open a spreadsheet file directly (CLI / file-manager open).
    /// Mirrors the open-file-dialog success path.
    /// Whether the workbook has changes a replacement would lose.
    pub fn is_dirty(&self) -> bool {
        self.controller.borrow().is_dirty()
    }

    /// A new workbook nobody has typed in: a file opened while it is in
    /// front takes its window rather than a new one.
    pub fn is_pristine(&self) -> bool {
        self.current_path.borrow().is_none() && !self.is_dirty()
    }

    pub fn open_path(&self, path: &str) -> Result<(), String> {
        // Format dispatch lives in tables_core::io::load_workbook so every
        // open route (CLI, dialog, drag-and-drop) supports the same formats.
        let (engine, sheets) = load_workbook(path)?;
        crate::context_share::replaced(&self.controller);
        // The sheet the file was left on, never a hidden one; for the
        // render lab's dump, the first sheet Calc prints.
        let opening = if suite_common::render_dump::active() {
            tables_core::io::first_printed_sheet(path)
        } else {
            tables_core::io::opening_sheet(path)
        }
        .min(sheets.len().saturating_sub(1));
        let names = sheets
            .iter()
            .map(|sheet| sheet.name.clone())
            .collect::<Vec<_>>();
        {
            let mut state = self.state.borrow_mut();
            state.engine = engine;
            state.sheets = sheets
                .into_iter()
                .map(|sheet| Rc::new(RefCell::new(sheet)))
                .collect();
            attach_xlsx_sidecars(path, &state.sheets);
            state.active_sheet = 0;
            let _ = state.switch_sheet(opening);
        }
        self.sheet_model.splice(0, self.sheet_model.n_items(), &[]);
        for name in names {
            self.sheet_model.append(&name);
        }
        self.sheet_switcher.set_selected(opening as u32);
        self.stack.set_visible_child_name("editor");
        let name = std::path::Path::new(path)
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        self.window.set_title(Some(&format!("{name} — Tables")));
        *self.current_path.borrow_mut() = Some(std::path::PathBuf::from(path));
        crate::context_share::path_changed(&self.controller);
        // The workbook on screen is the file just read. (Recovery marks it
        // dirty again afterwards: recovered work is unsaved.)
        self.controller.borrow_mut().mark_clean();
        let settings = gtk4::gio::Settings::new("org.tunaos.tables");
        suite_common::push_recent_file(&settings, path);
        (self.refresh_sel)();
        // The cell the file opens on: the bar sat empty beside a full A1.
        crate::protection_ui::show_active_input(&self.fx_entry, &self.state);
        self.drawing_area.queue_draw();
        Ok(())
    }
}
