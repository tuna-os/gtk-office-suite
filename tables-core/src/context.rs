// SPDX-License-Identifier: GPL-3.0-or-later
//! GTK-free document context extraction for Tables (`suite-context-mcp`, #1786).
//!
//! Builds a [`suite_context_mcp::DocumentContext`] from the live [`WorkbookController`]
//! using displayed values (never leaking hidden formulas and never re-reading disk).

use std::path::Path;

use suite_context_mcp::{DocumentContext, TableSnapshot};

use crate::controller::WorkbookController;

/// Default MIME type for Tables workbooks when no file path or extension says otherwise.
pub const DEFAULT_MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

const MAX_EXTRACT_CELLS: usize = 10_500;

/// Infer the spreadsheet MIME type from `path`'s extension.
pub fn mime_for_path(path: Option<&Path>) -> &'static str {
    let ext = path
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("ods") => "application/vnd.oasis.opendocument.spreadsheet",
        Some("csv") => "text/csv",
        Some("tsv") => "text/tab-separated-values",
        _ => DEFAULT_MIME,
    }
}

fn format_tsv(rows: &[Vec<String>]) -> String {
    rows.iter()
        .map(|row| row.join("\t"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Build a [`DocumentContext`] from the live [`WorkbookController`].
pub fn workbook_context(controller: &WorkbookController) -> DocumentContext {
    let path = controller.file_path.borrow().clone();
    let state = controller.state.borrow();
    let active_idx = state.active_sheet;
    let title = path
        .as_deref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| {
            state
                .sheets
                .get(active_idx)
                .map(|s| s.borrow().name.clone())
                .unwrap_or_else(|| "Untitled Workbook".to_string())
        });
    let mime = mime_for_path(path.as_deref()).to_string();

    let mut tables = Vec::with_capacity(state.sheets.len());
    let mut cell_budget = MAX_EXTRACT_CELLS;
    for (idx, sheet_rc) in state.sheets.iter().enumerate() {
        let sheet = sheet_rc.borrow();
        let name = sheet.name.clone();
        let extent = sheet.used_extent();
        drop(sheet);
        let mut rows = Vec::new();
        if let Some((max_r, max_c)) = extent {
            let cols = max_c + 1;
            for r in 0..=max_r {
                if cell_budget == 0 {
                    break;
                }
                let take_cols = cols.min(cell_budget);
                let row: Vec<String> = (0..take_cols)
                    .map(|c| state.displayed_value_at(idx, r, c))
                    .collect();
                cell_budget = cell_budget.saturating_sub(row.len());
                rows.push(row);
            }
        }
        tables.push(TableSnapshot { name, rows });
    }

    let text = tables
        .get(active_idx)
        .map(|t| format_tsv(&t.rows))
        .unwrap_or_default();

    let (r0, c0, r1, c1) = state.sheet().selection_rect();
    let selection = if r0 != r1 || c0 != c1 {
        let mut sel_rows = Vec::new();
        let mut sel_budget = MAX_EXTRACT_CELLS;
        for r in r0..=r1 {
            if sel_budget == 0 {
                break;
            }
            let take_cols = (c1 - c0 + 1).min(sel_budget);
            let row: Vec<String> = (c0..c0 + take_cols)
                .map(|c| state.displayed_value(r, c))
                .collect();
            sel_budget = sel_budget.saturating_sub(row.len());
            sel_rows.push(row);
        }
        Some(format_tsv(&sel_rows))
    } else {
        None
    };

    DocumentContext {
        path,
        title,
        mime,
        revision: controller.revision(),
        dirty: controller.is_dirty(),
        selection,
        text,
        tables,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use suite_context_mcp::{serve, Config, Grant};

    #[test]
    fn builds_context_with_formulas_selection_and_revision_over_mcp() {
        let mut ctl = WorkbookController::new(10, 5).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("budget.xlsx");
        std::fs::write(&file, b"disk").unwrap();
        *ctl.file_path.borrow_mut() = Some(file.clone());
        let grant = Grant::new(&file).unwrap();

        ctl.edit_cell(0, 0, "Item");
        ctl.edit_cell(0, 1, "Cost");
        ctl.edit_cell(1, 0, "Rent");
        ctl.edit_cell(1, 1, "1200");
        ctl.edit_cell(2, 0, "Total");
        ctl.edit_cell(2, 1, "=B2*2");

        let rev = ctl.revision();
        assert!(rev >= 6);
        let ctx = workbook_context(&ctl);
        assert_eq!(ctx.title, "budget.xlsx");
        assert!(ctx.dirty);
        assert_eq!(ctx.tables[0].rows[2], vec!["Total", "2400"]);
        assert!(ctx.selection.is_none());

        // Multi-cell selection narrows scope to "selection".
        {
            let mut st = ctl.state.borrow_mut();
            let mut sh = st.sheet_mut();
            sh.select_cell(1, 0);
            sh.extend_selection(2, 1);
        }
        let sel_ctx = workbook_context(&ctl);
        assert_eq!(sel_ctx.selection.as_deref(), Some("Rent\t1200\nTotal\t2400"));

        let cfg = Config { enabled: true, ..Config::default() };
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"office_get_context","arguments":{}}}"#,
            "\n"
        );
        let mut out = Vec::new();
        serve(&cfg, &grant, &|| Some(sel_ctx.clone()), input.as_bytes(), &mut out).unwrap();
        let resp = String::from_utf8(out).unwrap();
        assert!(resp.contains("\"scope\":\"selection\"") || resp.contains("\\\"scope\\\":\\\"selection\\\""));
        assert!(resp.contains("2400"));

        assert!(ctl.undo());
        assert!(ctl.revision() > rev);
    }
}
