// SPDX-License-Identifier: GPL-3.0-or-later
//! Decks wiring for the opt-in local MCP document-context adapter (#1786).

use std::path::PathBuf;
use std::rc::Rc;

use decks_core::DecksController;
use gtk4::prelude::*;
use libadwaita as adw;

pub(crate) fn register(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    header: &adw::HeaderBar,
    toast_overlay: &adw::ToastOverlay,
    controller: &Rc<DecksController>,
) {
    let ctl = controller.clone();
    let handle = suite_common::mcp_context::attach(
        app,
        window,
        header,
        toast_overlay,
        Rc::new(move || Some(decks_core::context::deck_context(&ctl))),
    );
    let ctl = controller.clone();
    window.connect_title_notify(move |_| {
        let path = ctl.file_path.borrow().as_ref().map(PathBuf::from);
        handle.sync_open_path(path.as_deref());
    });
}
