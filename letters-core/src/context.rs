// SPDX-License-Identifier: GPL-3.0-or-later
//! GTK-free document context extraction for Letters (`suite-context-mcp`, #1786).
//!
//! Builds a [`suite_context_mcp::DocumentContext`] directly from the live
//! [`Document`] model without opening any file on disk.

use std::path::{Path, PathBuf};

use suite_context_mcp::{DocumentContext, TableSnapshot};

use crate::model::{Document, Paragraph, TableCell};

/// Default MIME type for Letters documents when no file path or extension says otherwise.
pub const DEFAULT_MIME: &str = "application/vnd.oasis.opendocument.text";

/// Infer the document MIME type from `path`'s extension.
pub fn mime_for_path(path: Option<&Path>) -> &'static str {
    let ext = path
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("md" | "markdown") => "text/markdown",
        Some("html" | "htm") => "text/html",
        Some("txt") => "text/plain",
        _ => DEFAULT_MIME,
    }
}

/// Extract every table in `doc` as a [`TableSnapshot`] in document order.
pub fn extract_tables(doc: &Document) -> Vec<TableSnapshot> {
    let mut tables = Vec::new();
    let mut i = 0;
    while i < doc.paragraphs.len() {
        let Some(first) = doc.paragraphs[i].style.table_cell else {
            i += 1;
            continue;
        };
        let start = i;
        while i < doc.paragraphs.len()
            && doc.paragraphs[i].style.table_cell.is_some_and(|c| c.table == first.table)
        {
            i += 1;
        }
        tables.push(build_table_snapshot(tables.len() + 1, &doc.paragraphs[start..i]));
    }
    tables
}

fn build_table_snapshot(index: usize, paras: &[Paragraph]) -> TableSnapshot {
    let (mut max_row, mut max_col) = (0usize, 0usize);
    for p in paras {
        if let Some(TableCell { row, col, .. }) = p.style.table_cell {
            max_row = max_row.max(row as usize + 1);
            max_col = max_col.max(col as usize + 1);
        }
    }
    let mut rows = vec![vec![String::new(); max_col]; max_row];
    for p in paras {
        if let Some(TableCell { row, col, .. }) = p.style.table_cell {
            let cell = &mut rows[row as usize][col as usize];
            if !cell.is_empty() {
                cell.push('\n');
            }
            cell.push_str(&p.text());
        }
    }
    TableSnapshot { name: format!("Table {index}"), rows }
}

/// Build a [`DocumentContext`] from a live [`Document`] and its session metadata.
pub fn document_context(
    doc: &Document,
    path: Option<PathBuf>,
    title: impl Into<String>,
    revision: u64,
    dirty: bool,
    selection: Option<String>,
) -> DocumentContext {
    let mime = mime_for_path(path.as_deref()).to_string();
    DocumentContext {
        path,
        title: title.into(),
        mime,
        revision,
        dirty,
        selection: selection.filter(|s| !s.is_empty()),
        text: doc.to_plain_text(),
        tables: extract_tables(doc),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ParaStyle, Run};
    use serde_json::{json, Value};
    use suite_context_mcp::{serve, Config, Grant};

    #[test]
    fn builds_context_with_tables_selection_and_serves_over_mcp() {
        let mut doc = Document::from_plain_text("Quarterly Update");
        let cell = |table: u32, row: u32, col: u32, text: &str| Paragraph {
            style: ParaStyle { table_cell: Some(TableCell { table, row, col }), ..Default::default() },
            runs: vec![Run::plain(text)],
        };
        doc.paragraphs.push(cell(1, 0, 0, "Metric"));
        doc.paragraphs.push(cell(1, 0, 1, "Value"));
        doc.paragraphs.push(cell(1, 1, 0, "Users"));
        doc.paragraphs.push(cell(1, 1, 1, "42"));

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("update.docx");
        std::fs::write(&file, b"disk").unwrap();
        let grant = Grant::new(&file).unwrap();
        let cfg = Config { enabled: true, ..Config::default() };

        let ctx = document_context(&doc, Some(file.clone()), "update.docx", 7, true, None);
        assert_eq!(ctx.mime, "application/vnd.openxmlformats-officedocument.wordprocessingml.document");
        assert_eq!(ctx.tables.len(), 1);
        assert_eq!(ctx.tables[0].rows, vec![vec!["Metric", "Value"], vec!["Users", "42"]]);

        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"office_get_context","arguments":{"expected_revision":7}}}"#,
            "\n"
        );
        let mut out = Vec::new();
        serve(&cfg, &grant, &|| Some(ctx.clone()), input.as_bytes(), &mut out).unwrap();
        let resp: Value = serde_json::from_slice(&out).unwrap();
        let sc = &resp["result"]["structuredContent"];
        assert_eq!(sc["scope"], "document");
        assert_eq!(sc["dirty"], true);
        assert_eq!(sc["revision"], 7);
        assert_eq!(sc["tables"][0]["rows"][1][1], "42");

        let sel_ctx = document_context(&doc, Some(file), "update.docx", 7, true, Some("Quarterly".into()));
        let mut out = Vec::new();
        let req = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"office_get_context","arguments":{}}}).to_string() + "\n";
        serve(&cfg, &grant, &|| Some(sel_ctx.clone()), req.as_bytes(), &mut out).unwrap();
        let resp: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(resp["result"]["structuredContent"]["scope"], "selection");
        assert_eq!(resp["result"]["structuredContent"]["text"], "Quarterly");
    }
}
