//! print_ui.rs — Print: the active sheet as Export as PDF lays it out, sent
//! through the desktop's print dialog (#2839).
//! SPDX-License-Identifier: GPL-3.0-or-later

use adw::prelude::*;
use gtk4::gio;
use libadwaita as adw;
use std::{cell::RefCell, rc::Rc};
use tables_core::controller::WorkbookController;

type Ctl = Rc<RefCell<WorkbookController>>;

pub(crate) fn install(app: &impl IsA<gio::ActionMap>, ctl: &Ctl, window: &adw::ApplicationWindow) {
    let (ctl, window) = (ctl.clone(), window.clone());
    let act = gio::SimpleAction::new("print", None);
    act.connect_activate(move |_, _| {
        let (path, state) = {
            let c = ctl.borrow();
            let path = c.file_path.borrow().clone();
            (path, c.state.clone())
        };
        let name = path
            .as_deref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "Workbook".into());
        suite_common::print_file::print_pdf(&window, &name, move |target| {
            // The engine is the calculation authority, as in Export as PDF.
            let st = state.borrow();
            let sheet = st.sheets[st.active_sheet].borrow().clone();
            tables_core::export::to_pdf_for_sheet(&st.engine, &sheet, &target.to_string_lossy())
        });
    });
    app.add_action(&act);
}
