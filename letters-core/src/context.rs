// SPDX-License-Identifier: GPL-3.0-or-later
//! Letters' side of the read-only MCP context adapter (#1786, RFC-0006).
//!
//! [`LettersContext`] is the adapter's [`ContextSource`] over an open
//! document. It asks the app for the live model on every call and never reads
//! the file, so unsaved edits are seen and the revision is the tab's own edit
//! counter. Letters serves it while the user shares a tab
//! (`letters/src/context_share.rs`).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use suite_context_mcp::{ContextSource, DocumentContext, TableSnapshot};

use crate::layout::{is_object, OBJECT};
use crate::model::{Document, RevisionKind, Run};

/// Where the app listens while a document is shared, and where
/// `letters --mcp-relay` connects, given `$XDG_RUNTIME_DIR`. `None` when that
/// names no absolute directory.
pub fn socket_path(runtime_dir: Option<OsString>) -> Option<PathBuf> {
    let dir = PathBuf::from(runtime_dir?);
    dir.is_absolute().then(|| dir.join("app/org.tunaos.letters/context-mcp/context.sock"))
}

/// The path to build the grant from for the document at `path`. The grant
/// refuses a file reached through a link, but two links on the way are the
/// system's, which the user can neither avoid nor change, so they are
/// resolved here: `$XDG_RUNTIME_DIR/doc`, where Flatpak puts a file chosen
/// outside the app's own folders, and `/home` on Fedora Atomic. Everything
/// below them is left as it is, so any other link is still refused.
pub fn grant_path(path: &Path, runtime_dir: Option<OsString>) -> PathBuf {
    resolve_prefix(path, &system_links(runtime_dir))
}

fn system_links(runtime_dir: Option<OsString>) -> Vec<PathBuf> {
    let doc = runtime_dir.map(|dir| PathBuf::from(dir).join("doc"));
    doc.into_iter().chain([PathBuf::from("/home")]).collect()
}

/// `path` with the first of `prefixes` it is under made canonical.
fn resolve_prefix(path: &Path, prefixes: &[PathBuf]) -> PathBuf {
    for prefix in prefixes {
        if let (Ok(rest), Ok(real)) = (path.strip_prefix(prefix), std::fs::canonicalize(prefix)) {
            return real.join(rest);
        }
    }
    path.to_path_buf()
}

/// What the app holds for one open tab at the moment of a call.
#[derive(Clone, Debug)]
pub struct OpenDocument {
    pub doc: Document,
    /// The file the tab is backed by; `None` for an untitled document.
    pub path: Option<PathBuf>,
    /// The live model's edit counter.
    pub revision: u64,
    pub dirty: bool,
    /// The two ends of the selection, as `edit`'s sequence offsets.
    pub selection: Option<(usize, usize)>,
}

/// The closure returns `None` once the tab is closed.
pub struct LettersContext<F: Fn() -> Option<OpenDocument>>(pub F);

impl<F: Fn() -> Option<OpenDocument>> ContextSource for LettersContext<F> {
    fn current(&self) -> Option<DocumentContext> {
        (self.0)().map(snapshot)
    }
}

fn snapshot(open: OpenDocument) -> DocumentContext {
    let name = open.path.as_deref().and_then(|p| p.file_name());
    let extension = open.path.as_deref().and_then(|p| p.extension()).and_then(|e| e.to_str());
    let mime = extension.and_then(|ext| {
        crate::save::FORMATS.iter().find(|f| f.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)))
    });
    // A bare caret selects nothing: the whole document is what was shared.
    let range = open.selection.filter(|(a, b)| a != b).map(|(a, b)| (a.min(b), a.max(b)));
    let (selection, text, tables) = match range {
        // Only the selection leaves: no surrounding text, no tables.
        Some((from, to)) => (Some(text_between(&open.doc, from, to)), String::new(), Vec::new()),
        None => (None, text_between(&open.doc, 0, usize::MAX), tables(&open.doc)),
    };
    DocumentContext {
        title: name.map_or_else(|| "Untitled".into(), |n| n.to_string_lossy().into_owned()),
        mime: mime.map(|f| f.mime.to_string()).unwrap_or_default(),
        path: open.path,
        revision: open.revision,
        dirty: open.dirty,
        selection,
        text,
        tables,
        source_truncated: false,
    }
}

/// A tracked deletion: still in the model, but not part of what is shared.
/// Paragraph breaks are not tracked, so those are always shared.
fn is_deleted(run: &Run) -> bool {
    run.style.revision.as_ref().is_some_and(|r| r.kind == RevisionKind::Delete)
}

/// The characters in sequence offsets `from..to`. A smart chip is one offset
/// and reads as its label, as it is drawn; any other object stays [`OBJECT`].
/// Tracked deletions take up their offsets but are left out.
fn text_between(doc: &Document, from: usize, to: usize) -> String {
    let mut out = String::new();
    let mut at = 0;
    let inside = |at: usize| at >= from && at < to;
    for (i, paragraph) in doc.paragraphs.iter().enumerate() {
        if i > 0 {
            if inside(at) {
                out.push('\n');
            }
            at += 1;
        }
        for run in &paragraph.runs {
            if is_deleted(run) {
                at += if is_object(run) { 1 } else { run.char_len() };
            } else if is_object(run) {
                if inside(at) {
                    push_object(&mut out, run);
                }
                at += 1;
            } else {
                for c in run.text.chars() {
                    if inside(at) {
                        out.push(c);
                    }
                    at += 1;
                }
            }
        }
    }
    out
}

fn push_object(out: &mut String, run: &Run) {
    if run.style.chip.is_some() {
        out.push_str(&run.text);
    } else {
        out.push(OBJECT);
    }
}

/// Each table as rows of cell texts, in document order.
fn tables(doc: &Document) -> Vec<TableSnapshot> {
    type Rows = BTreeMap<u32, BTreeMap<u32, Vec<String>>>;
    let mut found: Vec<(u32, Rows)> = Vec::new();
    for paragraph in &doc.paragraphs {
        let Some(cell) = paragraph.style.table_cell else { continue };
        let index = found.iter().position(|(id, _)| *id == cell.table).unwrap_or_else(|| {
            found.push((cell.table, Rows::new()));
            found.len() - 1
        });
        let mut text = String::new();
        for run in paragraph.runs.iter().filter(|run| !is_deleted(run)) {
            if is_object(run) {
                push_object(&mut text, run);
            } else {
                text.push_str(&run.text);
            }
        }
        found[index].1.entry(cell.row).or_default().entry(cell.col).or_default().push(text);
    }
    found
        .into_iter()
        .enumerate()
        .map(|(n, (_, rows))| TableSnapshot {
            name: format!("Table {}", n + 1),
            rows: rows.into_values().map(|cells| cells.into_values().map(|lines| lines.join("\n")).collect()).collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests;
