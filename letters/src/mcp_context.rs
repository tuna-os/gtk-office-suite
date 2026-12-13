// SPDX-License-Identifier: GPL-3.0-or-later
//! Letters wiring for the opt-in local MCP document-context adapter (#1786).

use std::rc::Rc;

use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use suite_context_mcp::DocumentContext;

use crate::doc_tab::tab_data_get;

fn active_path(tab_view: &adw::TabView) -> Option<std::path::PathBuf> {
    let page = tab_view.selected_page()?;
    let container = page
        .child()
        .downcast::<crate::page_container::PageContainer>()
        .ok()?;
    tab_data_get(container.upcast_ref::<gtk::Widget>())
        .and_then(|td| td.0.borrow().file.clone())
}

fn read_live_context(tab_view: &adw::TabView) -> Option<DocumentContext> {
    let page = tab_view.selected_page()?;
    let container = page
        .child()
        .downcast::<crate::page_container::PageContainer>()
        .ok()?;
    let buf = container.buffer()?;
    let snap = crate::live::of(&buf)?.borrow().snapshot();
    let path = tab_data_get(container.upcast_ref::<gtk::Widget>())
        .and_then(|td| td.0.borrow().file.clone());
    let title = page.title().to_string();
    let dirty = buf.is_modified();
    let selection = buf
        .selection_bounds()
        .map(|(s, e)| buf.text(&s, &e, false).to_string())
        .filter(|t| !t.is_empty());
    Some(letters_core::context::document_context(
        &snap.doc,
        path,
        title,
        snap.revision,
        dirty,
        selection,
    ))
}

pub(crate) fn register(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    tab_view: &adw::TabView,
    header: &adw::HeaderBar,
    toast_overlay: &adw::ToastOverlay,
) {
    let tv = tab_view.clone();
    let handle = suite_common::mcp_context::attach(
        app,
        window,
        header,
        toast_overlay,
        Rc::new(move || read_live_context(&tv)),
    );
    {
        let h = handle.clone();
        tab_view.connect_selected_page_notify(move |tv| {
            h.sync_open_path(active_path(tv).as_deref());
        });
    }
    tab_view.connect_page_detached(move |tv, _, _| {
        handle.sync_open_path(active_path(tv).as_deref());
    });
}
