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

    /// Recover every snapshot orphaned by a crash, each into its own new
    /// tab — unlike Tables/Decks (one document per window), Letters can
    /// have several dirty tabs open at once, and a crash with N of them
    /// dirty leaves N orphans; recovering only the first would silently
    /// drop the rest. Call once, right after construction, before any
    /// explicit CLI-open. Returns each recovered tab with the id of the
    /// document it was.
    pub fn recover_from_snapshot(&self) -> Vec<(String, adw::TabPage)> {
        let state_dir = autosave_state_dir();
        let orphan_ids = suite_common::autosave::find_orphaned_snapshots(&state_dir);
        let mut recovered = Vec::new();
        for orphan_id in orphan_ids {
            let orphan = suite_common::autosave::AutosaveSlot::new(state_dir.clone(), orphan_id.clone());
            let Some((bytes, meta)) = orphan.read() else { continue };
            let Ok(doc) = serde_json::from_slice::<letters_core::model::Document>(&bytes) else { continue };

            let (container, buf) = make_doc_widget(Some(&self.settings));
            crate::bridge::load_document(&doc, &buf);
            apply_page_setup_from_buffer(&container, &buf);
            // render_to_buffer ends with buf.set_modified(false) (it's also
            // used for a normal file open); recovered content is unsaved by
            // definition, so mark it dirty right back so the close guard
            // protects it and autosave keeps snapshotting it under this
            // tab's own doc_id.
            buf.set_modified(true);

            let td = TabData::new();
            td.0.borrow_mut().file = meta.original_path.clone();
            // A recovered tab's content comes from the snapshot, but its
            // unmodelled parts, if any are still recoverable, live in the original
            // path as it reads now — pin to that, so a save neither warns about
            // bytes from before the crash nor carries them silently (LET-001).
            if let Some(original) = meta.original_path.as_ref() {
                td.0.borrow_mut().set_import_context(crate::bridge::import_context_for(
                    &original.to_string_lossy(),
                ));
            }
            // See AutosaveSlot::adopt_recovered for why this precedes the
            // clear. It mattered most here: Letters shipped with its autosave
            // timer switched off, so "the next tick will re-snapshot it" was
            // never going to happen at all.
            let protected = td.0.borrow().autosave_slot.adopt_recovered(&bytes, &meta);
            tab_data_set(&container, td);
            let page = self.tab_view.append(&container);
            let name = meta.original_path.as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "Untitled Document".to_string());
            page.set_title(&format!("{name} (Recovered)"));
            page.set_needs_attention(true);
            self.stack.set_visible_child_name("editor");
            let wc = self.word_count_label.clone();
            let sl = self.style_label.clone();
            buf.connect_modified_changed({
                let p = page.clone();
                move |b| { p.set_needs_attention(b.is_modified()); }
            });
            connect_word_count(&buf, &wc);
            update_word_count(&buf, &wc);
            connect_style_readout(&buf, &sl);
            update_style_readout(&buf, &sl);

            if protected {
                orphan.clear_or_report();
            }
            recovered.push((orphan_id, page));
        }
        if !recovered.is_empty() {
            self.window.set_title(Some("Letters — Recovered documents"));
        }
        recovered
    }
}
