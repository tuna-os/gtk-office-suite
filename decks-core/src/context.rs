// SPDX-License-Identifier: GPL-3.0-or-later
//! GTK-free document context extraction for Decks (`suite-context-mcp`, #1786).
//!
//! Builds a [`suite_context_mcp::DocumentContext`] from the live [`DecksController`]
//! including active in-place text edits and slide/object/text selections.

use std::path::{Path, PathBuf};

use suite_context_mcp::{DocumentContext, TableSnapshot};

use crate::controller::DecksController;
use crate::engine::{Slide, SlideObject};

/// Default MIME type for Decks presentations when no file path or extension says otherwise.
pub const DEFAULT_MIME: &str = "application/vnd.openxmlformats-officedocument.presentationml.presentation";

/// Infer the presentation MIME type from `path`'s extension.
pub fn mime_for_path(path: Option<&Path>) -> &'static str {
    let ext = path
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("odp") => "application/vnd.oasis.opendocument.presentation",
        _ => DEFAULT_MIME,
    }
}

fn object_text(obj: &SlideObject, obj_id: Option<u64>, session: Option<(u64, &str)>) -> Option<String> {
    match obj {
        SlideObject::TextBox { text, .. } => {
            let live = match (obj_id, session) {
                (Some(id), Some((sess_id, working))) if id == sess_id => working,
                _ => text.as_str(),
            };
            (!live.is_empty()).then(|| live.to_string())
        }
        SlideObject::Chart { chart, .. } => Some(chart.describe()),
        _ => None,
    }
}

fn extract_slide_text(slide: &Slide, index: usize, session: Option<(u64, &str)>) -> String {
    let mut lines = Vec::new();
    if slide.title.is_empty() {
        lines.push(format!("Slide {}", index + 1));
    } else {
        lines.push(format!("Slide {}: {}", index + 1, slide.title));
    }
    for (obj_idx, obj) in slide.objects.iter().enumerate() {
        let obj_id = slide.ids.objects.get(obj_idx).copied();
        if let Some(t) = object_text(obj, obj_id, session) {
            lines.push(t);
        }
    }
    if !slide.notes.is_empty() {
        lines.push(format!("Notes: {}", slide.notes));
    }
    lines.join("\n")
}

fn extract_selection(controller: &DecksController, slides: &[Slide], session: Option<(u64, &str)>) -> Option<String> {
    let sel = controller.selection();
    if let Some((sess_id, working)) = session {
        let range = controller.text_session(|s| s.range());
        if let Some((start, end)) = range {
            if start < end && end <= working.len() {
                return working.get(start..end).map(str::to_string).filter(|s| !s.is_empty());
            }
        }
        if let Some(tr) = sel.text_range.filter(|tr| tr.object_id == sess_id && tr.start < tr.end) {
            return working.get(tr.start..tr.end).map(str::to_string).filter(|s| !s.is_empty());
        }
    }
    let slide = sel.slide_id.and_then(|sid| slides.iter().find(|s| s.ids.slide == sid))?;
    if let Some(tr) = sel.text_range.filter(|tr| tr.start < tr.end) {
        if let Some(idx) = slide.object_index(tr.object_id) {
            if let Some(SlideObject::TextBox { text, .. }) = slide.objects.get(idx) {
                return text.get(tr.start..tr.end).map(str::to_string).filter(|s| !s.is_empty());
            }
        }
    }
    if sel.object_ids.is_empty() {
        return None;
    }
    let parts: Vec<String> = sel
        .object_ids
        .iter()
        .filter_map(|&oid| {
            let idx = slide.object_index(oid)?;
            object_text(slide.objects.get(idx)?, Some(oid), session)
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n"))
}

/// Build a [`DocumentContext`] from the live [`DecksController`].
pub fn deck_context(controller: &DecksController) -> DocumentContext {
    let path = controller.file_path.borrow().as_ref().map(PathBuf::from);
    let slides = controller.slides.borrow();
    let title = path
        .as_deref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .or_else(|| slides.first().map(|s| s.title.clone()).filter(|t| !t.is_empty()))
        .unwrap_or_else(|| "Untitled Presentation".to_string());
    let mime = mime_for_path(path.as_deref()).to_string();

    let session_buf = controller.text_session(|s| (s.object_id, s.working().text.clone()));
    let session = session_buf.as_ref().map(|(id, t)| (*id, t.as_str()));

    let text = slides
        .iter()
        .enumerate()
        .map(|(i, slide)| extract_slide_text(slide, i, session))
        .collect::<Vec<_>>()
        .join("\n\n");

    let mut tables = Vec::new();
    for (slide_idx, slide) in slides.iter().enumerate() {
        let mut table_num = 0usize;
        for obj in &slide.objects {
            if let SlideObject::Table { table, .. } = obj {
                table_num += 1;
                let rows = table
                    .rows
                    .iter()
                    .map(|row| row.iter().map(|cell| if cell.covered { String::new() } else { cell.text() }).collect())
                    .collect();
                tables.push(TableSnapshot {
                    name: format!("Slide {} Table {table_num}", slide_idx + 1),
                    rows,
                });
            }
        }
    }

    let selection = extract_selection(controller, &slides, session);

    DocumentContext {
        path,
        title,
        mime,
        revision: controller.revision(),
        dirty: controller.dirty.get(),
        selection,
        text,
        tables,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::table::{TableCell, TableData};
    use crate::engine::{Deck, TextBody};
    use serde_json::{json, Value};
    use suite_common_core::document::Run;
    use suite_context_mcp::{serve, Config, Grant};

    #[test]
    fn builds_context_with_slides_tables_selection_and_revision_over_mcp() {
        let deck = Deck::new();
        let ctl = DecksController::new(deck.slides, deck.masters);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("roadmap.pptx");
        std::fs::write(&file, b"disk").unwrap();
        *ctl.file_path.borrow_mut() = Some(file.to_string_lossy().to_string());
        let grant = Grant::new(&file).unwrap();

        let slide_id = ctl.slide_id_at(0).unwrap();
        let box_id = ctl.add_object(
            slide_id,
            SlideObject::TextBox {
                text: "Agenda: Q4 Goals".into(),
                x: 10.0,
                y: 10.0,
                w: 200.0,
                h: 50.0,
                rotation: 0.0,
                runs: vec![Run::plain("Agenda: Q4 Goals")],
                body: TextBody::default(),
            },
        ).unwrap();
        let tbl = TableData {
            rows: vec![vec![
                TableCell { runs: vec![Run::plain("Owner")], ..Default::default() },
                TableCell { runs: vec![Run::plain("Status")], ..Default::default() },
            ]],
            ..Default::default()
        };
        ctl.add_object(
            slide_id,
            SlideObject::Table { x: 10.0, y: 80.0, w: 300.0, h: 100.0, rotation: 0.0, table: tbl },
        ).unwrap();

        let rev = ctl.revision();
        assert!(rev >= 2);
        let ctx = deck_context(&ctl);
        assert!(ctx.text.contains("Agenda: Q4 Goals"));
        assert_eq!(ctx.tables.len(), 1);
        assert_eq!(ctx.tables[0].rows, vec![vec!["Owner", "Status"]]);

        ctl.select_objects(slide_id, &[box_id], Some(box_id), crate::controller::SelectionMode::Object);
        let sel_ctx = deck_context(&ctl);
        assert_eq!(sel_ctx.selection.as_deref(), Some("Agenda: Q4 Goals"));

        let cfg = Config { enabled: true, ..Config::default() };
        let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"office_get_context","arguments":{"expected_revision":rev}}})
            .to_string()
            + "\n";
        let mut out = Vec::new();
        serve(&cfg, &grant, &|| Some(sel_ctx.clone()), req.as_bytes(), &mut out).unwrap();
        let resp: Value = serde_json::from_slice(&out).unwrap();
        let sc = &resp["result"]["structuredContent"];
        assert_eq!(sc["scope"], "selection");
        assert_eq!(sc["text"], "Agenda: Q4 Goals");
        assert_eq!(sc["tables"][0]["rows"][0][1], "Status");
    }
}
