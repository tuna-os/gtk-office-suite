// SPDX-License-Identifier: GPL-3.0-or-later
//
// The open tabs, recorded for and reopened by the launch after a logout or a
// crash (suite_common::open_documents).

use super::*;
use suite_common::open_documents::{reopenable, take, when_laid_out, OpenDocument, Place};

/// The tabs of `tv` for the record of open documents.
pub(super) fn open_documents(tv: &adw::TabView) -> Vec<OpenDocument> {
    let selected = tv.selected_page();
    (0..tv.n_pages())
        .filter_map(|i| {
            let page = tv.nth_page(i);
            let child = page.child();
            let (td, buf) = (tab_data_get(&child)?, crate::page_container::buffer_of(&child)?);
            let td = td.0.borrow();
            let path = reopenable(td.file.clone());
            if path.is_none() && !page.needs_attention() {
                return None; // Nothing to come back to.
            }
            Some(OpenDocument {
                doc_id: td.autosave_slot.doc_id().to_owned(),
                path,
                place: Place::Caret(buf.iter_at_mark(&buf.get_insert()).offset()),
                active: selected.as_ref() == Some(&page),
            })
        })
        .collect()
}

impl LettersWindow {
    /// Bring back what a logout or a crash took: unsaved work from its
    /// snapshots, the other open files from disk, each at its caret. Call
    /// once, right after construction, when no file was asked for.
    pub fn restore(&self) {
        let documents = take(&autosave_state_dir());
        let mut recovered = self.recover_from_snapshot();
        let mut position = 0;
        let mut active = None;
        for document in documents {
            let page = if let Some(i) = recovered.iter().position(|(id, _)| *id == document.doc_id) {
                Some(recovered.swap_remove(i).1)
            } else {
                document.path.and_then(|path| {
                    let tabs = self.tab_view.n_pages();
                    self.open_path(&path.to_string_lossy());
                    (self.tab_view.n_pages() > tabs).then(|| self.tab_view.nth_page(tabs))
                })
            };
            let Some(page) = page else { continue };
            self.tab_view.reorder_page(&page, position);
            position += 1;
            if let (Place::Caret(at), Some(buf)) = (document.place, crate::page_container::buffer_of(&page.child())) {
                buf.place_cursor(&buf.iter_at_offset(at.clamp(0, buf.char_count())));
            }
            // Each tab is laid out when it is first shown.
            let child = page.child();
            if let Some(view) = crate::page_container::find(&child).and_then(|pc| pc.page_view()) {
                let shown = view.clone();
                when_laid_out(&view, move || crate::page_edit::scroll_to_caret(&shown));
            }
            if document.active {
                active = Some(page);
            }
        }
        if let Some(page) = active {
            self.tab_view.set_selected_page(&page);
            self.window.set_title(Some(&format!("{} — Letters", page.title())));
            crate::dialogs::focus_active_view(&self.tab_view);
        }
    }
}
