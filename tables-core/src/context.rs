// SPDX-License-Identifier: GPL-3.0-or-later
//! Tables' adapter for the read-only local MCP document context (RFC-0006).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use suite_context_mcp::{ContextSource, DocumentContext, TableSnapshot};

use crate::controller::WorkbookController;

const MAX_SNAPSHOT_CELLS: usize = 10_000;

/// The runtime socket used while sharing and by `tables --mcp-relay`.
pub fn socket_path(runtime_dir: Option<OsString>) -> Option<PathBuf> {
    let dir = PathBuf::from(runtime_dir?);
    dir.is_absolute()
        .then(|| dir.join("app/org.tunaos.tables/context-mcp/context.sock"))
}

/// Resolve the two system-created links the user cannot avoid before
/// constructing an explicit grant. Other links remain refused.
pub fn grant_path(path: &Path, runtime_dir: Option<OsString>) -> PathBuf {
    let portal = runtime_dir.map(|dir| PathBuf::from(dir).join("doc"));
    for prefix in portal.into_iter().chain([PathBuf::from("/home")]) {
        if let (Ok(rest), Ok(real)) = (path.strip_prefix(&prefix), std::fs::canonicalize(&prefix)) {
            return real.join(rest);
        }
    }
    path.to_path_buf()
}

/// One point-in-time view of a workbook held by the window.
#[derive(Clone, Debug)]
pub struct OpenWorkbook {
    pub path: Option<PathBuf>,
    pub title: String,
    pub mime: String,
    pub revision: u64,
    pub dirty: bool,
    pub tables: Vec<TableSnapshot>,
    pub truncated: bool,
}

impl OpenWorkbook {
    /// Snapshot the live workbook. This reads only the model and never opens
    /// or parses `path`.
    pub fn from_controller(controller: &WorkbookController, path: Option<PathBuf>) -> OpenWorkbook {
        let state = controller.state.borrow();
        let (tables, truncated) = tables(&state);
        let extension = path
            .as_deref()
            .and_then(Path::extension)
            .and_then(|e| e.to_str());
        let mime = extension
            .and_then(|ext| {
                crate::io::FORMATS
                    .iter()
                    .find(|f| f.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)))
            })
            .map(|f| f.mime.to_string())
            .unwrap_or_default();
        let title = path
            .as_deref()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".into());
        OpenWorkbook {
            path,
            title,
            mime,
            revision: controller.revision(),
            dirty: controller.is_dirty(),
            tables,
            truncated,
        }
    }

    fn into_context(self) -> DocumentContext {
        DocumentContext {
            path: self.path,
            title: self.title,
            mime: self.mime,
            revision: self.revision,
            dirty: self.dirty,
            tables: self.tables,
            source_truncated: self.truncated,
            ..DocumentContext::default()
        }
    }
}

/// The closure returns `None` when the workbook is no longer open or granted.
pub struct TablesContext<F: Fn() -> Option<OpenWorkbook>>(pub F);

impl<F: Fn() -> Option<OpenWorkbook>> ContextSource for TablesContext<F> {
    fn current(&self) -> Option<DocumentContext> {
        (self.0)().map(OpenWorkbook::into_context)
    }
}

fn tables(state: &crate::controller::WorkbookState) -> (Vec<TableSnapshot>, bool) {
    let mut budget = MAX_SNAPSHOT_CELLS;
    let mut truncated = false;
    let mut snapshots = Vec::with_capacity(state.sheets.len());

    for model in &state.sheets {
        let sheet = model.borrow();
        let mut rows = Vec::new();
        if let Some((last_row, last_col)) = sheet.used_extent() {
            let width = last_col + 1;
            let height = last_row + 1;
            for row in 0..height {
                if budget == 0 {
                    truncated = true;
                    break;
                }
                let columns = width.min(budget);
                rows.push(
                    (0..columns)
                        .map(|col| sheet.cell(row, col).to_string())
                        .collect(),
                );
                budget -= columns;
                if columns < width {
                    truncated = true;
                    break;
                }
            }
        }
        snapshots.push(TableSnapshot {
            name: sheet.name.clone(),
            rows,
        });
    }
    (snapshots, truncated)
}

#[cfg(test)]
mod tests;
