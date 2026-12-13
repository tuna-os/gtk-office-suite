// SPDX-License-Identifier: GPL-3.0-or-later
//! Tables wiring for the opt-in local MCP document-context adapter (#1786).

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita as adw;
use tables_core::controller::WorkbookController;

pub(crate) fn register(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    header: &adw::HeaderBar,
    toast_overlay: &adw::ToastOverlay,
    controller: &Rc<RefCell<WorkbookController>>,
) {
    let ctl = controller.clone();
    let handle = suite_common::mcp_context::attach(
        app,
        window,
        header,
        toast_overlay,
        Rc::new(move || Some(tables_core::context::workbook_context(&ctl.borrow()))),
    );
    let ctl = controller.clone();
    window.connect_title_notify(move |_| {
        let path = ctl.borrow().file_path.borrow().clone();
        handle.sync_open_path(path.as_deref());
    });
}
