// SPDX-License-Identifier: GPL-3.0-or-later
//! Prototype for #1786: a local, read-only MCP server over stdio that hands an
//! external agent the context of ONE document the user chose.
//!
//! Boundaries (see `docs/rfc/0006-mcp-context-adapter.md`):
//!
//! - Disabled by default ([`Config::default`]); [`serve`] refuses to read a byte
//!   while disabled. No listener, no network, no discovery: the only input is
//!   the stdio pair the app hands in.
//! - The adapter never opens a document file. Content comes from the app's live
//!   model through [`ContextSource`], so the agent sees what the GUI shows
//!   (unsaved edits included) and nothing can bypass undo.
//! - The agent names no path. A [`Grant`] is made by the user's own action from
//!   a path the app already holds; it refuses symlinks and non-files and is
//!   re-checked on every call (revoked, replaced, swapped for a link, or no
//!   longer the open document all fail closed).
//! - Every answer carries a revision; a caller that passes `expected_revision`
//!   gets `stale_revision` instead of a mismatched snapshot.
//! - Text and table sizes are capped; a cut is reported, never silent.
//! - Only read tools exist. Any other `tools/call` is an unknown tool.

use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &[MCP_PROTOCOL_VERSION, "2025-03-26", "2024-11-05"];

/// Negotiate the MCP protocol version requested by a client during `initialize`.
pub fn negotiate_protocol_version(requested: Option<&str>) -> &'static str {
    requested
        .and_then(|req| SUPPORTED_PROTOCOL_VERSIONS.iter().copied().find(|&v| v == req))
        .unwrap_or(MCP_PROTOCOL_VERSION)
}

/// Opt-in switch and size limits. `Default` is disabled.
#[derive(Clone, Debug)]
pub struct Config {
    pub enabled: bool,
    pub max_request_bytes: usize,
    pub max_text_bytes: usize,
    pub max_table_cells: usize,
}

impl Default for Config {
    fn default() -> Self {
        Config { enabled: false, max_request_bytes: 64 * 1024, max_text_bytes: 256 * 1024, max_table_cells: 10_000 }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum GrantError {
    NotFound,
    Symlink,
    NotRegularFile,
}

/// The user's explicit choice of one document. Cloning shares the revocation flag.
#[derive(Clone, Debug)]
pub struct Grant {
    path: PathBuf,
    revoked: Arc<AtomicBool>,
}

impl Grant {
    /// `path` must be a regular file, not a symlink and not reached through one.
    pub fn new(path: &Path) -> Result<Grant, GrantError> {
        let meta = std::fs::symlink_metadata(path).map_err(|_| GrantError::NotFound)?;
        if meta.file_type().is_symlink() {
            return Err(GrantError::Symlink);
        }
        if !meta.is_file() {
            return Err(GrantError::NotRegularFile);
        }
        let canon = std::fs::canonicalize(path).map_err(|_| GrantError::NotFound)?;
        // Any symlink on the way (not just the last component) makes the
        // canonical path differ from the lexically normalised absolute one.
        // `..` is folded lexically, so `sub/../f` still names the same file.
        let abs = std::path::absolute(path).map_err(|_| GrantError::NotFound)?;
        let mut lexical = PathBuf::new();
        for c in abs.components() {
            match c {
                std::path::Component::ParentDir => {
                    lexical.pop();
                }
                std::path::Component::CurDir => {}
                other => lexical.push(other),
            }
        }
        if lexical != canon {
            return Err(GrantError::Symlink);
        }
        Ok(Grant { path: canon, revoked: Arc::new(AtomicBool::new(false)) })
    }

    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::SeqCst);
    }

    fn check(&self, open_path: Option<&Path>) -> Result<(), &'static str> {
        if self.revoked.load(Ordering::SeqCst) {
            return Err("selection_revoked");
        }
        // Re-validate: the file may have been swapped for a link since the grant.
        match Grant::new(&self.path) {
            Ok(g) if g.path == self.path => {}
            _ => return Err("selection_invalid"),
        }
        match open_path.and_then(|p| std::fs::canonicalize(p).ok()) {
            Some(p) if p == self.path => Ok(()),
            _ => Err("document_not_open"),
        }
    }
}

#[derive(Clone, Debug, Default)]
enum GrantSlotState {
    #[default]
    NeverShared,
    Active(Grant),
    Revoked,
}

/// Thread-safe slot holding the active user-shared [`Grant`], if any.
/// Used by GUI apps whose user can share, switch, or revoke a document while
/// the stdio adapter is running.
#[derive(Clone, Debug, Default)]
pub struct GrantSlot {
    inner: Arc<Mutex<GrantSlotState>>,
}

impl GrantSlot {
    pub fn new() -> Self {
        Self::default()
    }

    /// Share `path` after validating it is a regular non-symlink file.
    /// Revokes any previously active grant first.
    pub fn share(&self, path: &Path) -> Result<Grant, GrantError> {
        let grant = Grant::new(path)?;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let GrantSlotState::Active(prev) = &*guard {
            prev.revoke();
        }
        *guard = GrantSlotState::Active(grant.clone());
        Ok(grant)
    }

    /// Revoke any currently active grant. Fails closed on subsequent reads.
    pub fn revoke(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let GrantSlotState::Active(prev) = &*guard {
            prev.revoke();
            *guard = GrantSlotState::Revoked;
        }
    }

    /// True if a grant is currently held and not revoked.
    pub fn is_active(&self) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        matches!(&*guard, GrantSlotState::Active(g) if !g.revoked.load(Ordering::SeqCst))
    }

    /// Canonical path of the currently shared document, if active.
    pub fn active_path(&self) -> Option<PathBuf> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match &*guard {
            GrantSlotState::Active(g) if !g.revoked.load(Ordering::SeqCst) => Some(g.path.clone()),
            _ => None,
        }
    }

    fn check(&self, open_path: Option<&Path>) -> Result<(), &'static str> {
        let grant = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            match &*guard {
                GrantSlotState::NeverShared => return Err("no_document_shared"),
                GrantSlotState::Revoked => return Err("selection_revoked"),
                GrantSlotState::Active(g) => g.clone(),
            }
        };
        grant.check(open_path)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TableSnapshot {
    pub name: String,
    pub rows: Vec<Vec<String>>,
}

/// What the live model reports. `revision` must change on every edit
/// (the app's undo-stack/edit counter is the natural value).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocumentContext {
    pub path: Option<PathBuf>,
    pub title: String,
    pub mime: String,
    pub revision: u64,
    pub dirty: bool,
    /// The user's selection, if any; `None` means "whole document" text below.
    pub selection: Option<String>,
    pub text: String,
    pub tables: Vec<TableSnapshot>,
}

/// Implemented by the app shell over its live document model. Read-only by type.
pub trait ContextSource {
    fn current(&self) -> Option<DocumentContext>;
}

impl<F: Fn() -> Option<DocumentContext>> ContextSource for F {
    fn current(&self) -> Option<DocumentContext> {
        self()
    }
}

fn cut_at_char(s: &str, max: usize) -> (&str, bool) {
    if s.len() <= max {
        return (s, false);
    }
    let mut i = max;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    (&s[..i], true)
}

fn tools() -> Value {
    let schema = json!({"type":"object","properties":{"expected_revision":{"type":"integer"}},"additionalProperties":false});
    json!([
        {"name":"office_get_metadata","description":"Title, type, revision and dirty flag of the document the user shared.","inputSchema":schema,"annotations":{"readOnlyHint":true}},
        {"name":"office_get_context","description":"Bounded text (the selection when there is one) and table snapshot of the shared document.","inputSchema":schema,"annotations":{"readOnlyHint":true}}
    ])
}

fn tool_error(code: &str, msg: &str) -> Value {
    json!({"isError":true,"content":[{"type":"text","text":msg}],"structuredContent":{"error":code}})
}

fn call_tool_checked(
    cfg: &Config,
    check_grant: &dyn Fn(Option<&Path>) -> Result<(), &'static str>,
    src: &dyn ContextSource,
    name: &str,
    args: &Value,
) -> Value {
    if name != "office_get_metadata" && name != "office_get_context" {
        return json!({"unknown":true});
    }
    let doc = src.current();
    if let Err(code) = check_grant(doc.as_ref().and_then(|d| d.path.as_deref())) {
        return tool_error(code, code);
    }
    let doc = doc.expect("checked by grant check");
    match args.get("expected_revision") {
        None | Some(Value::Null) => {}
        Some(v) => match v.as_u64() {
            Some(exp) if exp != doc.revision => {
                return tool_error("stale_revision", &format!("document is at revision {}, not {exp}", doc.revision));
            }
            Some(_) => {}
            None => {
                return tool_error("invalid_revision", "expected_revision must be a non-negative integer");
            }
        },
    }
    let mut out = json!({"title":doc.title,"mime":doc.mime,"revision":doc.revision,"dirty":doc.dirty});
    if name == "office_get_context" {
        let body = doc.selection.as_deref().unwrap_or(&doc.text);
        let (text, cut) = cut_at_char(body, cfg.max_text_bytes);
        let mut budget = cfg.max_table_cells;
        let mut tables_cut = false;
        let mut tables = Vec::new();
        for t in &doc.tables {
            let mut rows = Vec::new();
            for r in &t.rows {
                if r.len() > budget {
                    tables_cut = true;
                    break;
                }
                budget -= r.len();
                rows.push(r.clone());
            }
            tables.push(json!({"name":t.name,"rows":rows}));
            if tables_cut {
                break;
            }
        }
        out["scope"] = json!(if doc.selection.is_some() { "selection" } else { "document" });
        out["text"] = json!(text);
        out["truncated"] = json!(cut || tables_cut);
        out["tables"] = json!(tables);
    }
    json!({"content":[{"type":"text","text":out.to_string()}],"structuredContent":out})
}

fn reply(id: &Value, result: Value) -> String {
    json!({"jsonrpc":"2.0","id":id,"result":result}).to_string()
}

fn rpc_error(id: &Value, code: i64, msg: &str) -> String {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":msg}}).to_string()
}

fn dispatch_line(
    cfg: &Config,
    enabled: bool,
    check_grant: &dyn Fn(Option<&Path>) -> Result<(), &'static str>,
    src: &dyn ContextSource,
    line: &str,
) -> Option<String> {
    let Ok(msg) = serde_json::from_str::<Value>(line) else {
        return Some(rpc_error(&Value::Null, -32700, "parse error"));
    };
    let id = msg.get("id")?.clone();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    Some(match method {
        "initialize" => {
            let requested = msg
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str);
            reply(&id, json!({
                "protocolVersion": negotiate_protocol_version(requested),
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name":"gtk-office-suite-context","version":env!("CARGO_PKG_VERSION")}
            }))
        }
        "ping" => reply(&id, json!({})),
        "tools/list" => reply(&id, json!({"tools": tools()})),
        "tools/call" => {
            let p = msg.get("params").cloned().unwrap_or(Value::Null);
            let name = p.get("name").and_then(Value::as_str).unwrap_or("");
            if !enabled {
                return Some(reply(&id, tool_error("disabled", "local MCP context adapter is disabled")));
            }
            let r = call_tool_checked(cfg, check_grant, src, name, p.get("arguments").unwrap_or(&Value::Null));
            if r.get("unknown").is_some() {
                rpc_error(&id, -32602, "unknown tool")
            } else {
                reply(&id, r)
            }
        }
        _ => rpc_error(&id, -32601, "method not found"),
    })
}

/// One JSON-RPC line in, at most one line out (notifications get none).
pub fn handle_line(cfg: &Config, grant: &Grant, src: &dyn ContextSource, line: &str) -> Option<String> {
    dispatch_line(cfg, cfg.enabled, &|open| grant.check(open), src, line)
}

/// [`handle_line`] using a dynamic [`GrantSlot`] and runtime `enabled` flag.
pub fn handle_line_with_slot(
    cfg: &Config,
    enabled: bool,
    slot: &GrantSlot,
    src: &dyn ContextSource,
    line: &str,
) -> Option<String> {
    dispatch_line(cfg, cfg.enabled && enabled, &|open| slot.check(open), src, line)
}

#[derive(Debug)]
pub enum ServeError {
    Disabled,
    Io(std::io::Error),
}

fn serve_loop<R: BufRead, W: Write>(
    cfg: &Config,
    mut input: R,
    mut out: W,
    mut handle: impl FnMut(&str) -> Option<String>,
) -> Result<(), ServeError> {
    loop {
        let mut buf = Vec::new();
        // Bounded read: never buffer more than max_request_bytes + 1.
        let n = (&mut input).take(cfg.max_request_bytes as u64 + 1).read_until(b'\n', &mut buf).map_err(ServeError::Io)?;
        if n == 0 {
            return Ok(());
        }
        if buf.last() != Some(&b'\n') && buf.len() > cfg.max_request_bytes {
            // Oversized line: answer once and stop; resyncing an unbounded line is not worth it.
            let _ = writeln!(out, "{}", rpc_error(&Value::Null, -32600, "request too large"));
            return Ok(());
        }
        let line = String::from_utf8_lossy(&buf);
        if let Some(r) = handle(line.trim()) {
            writeln!(out, "{r}").map_err(ServeError::Io)?;
            out.flush().map_err(ServeError::Io)?;
        }
    }
}

/// Serve until EOF. Refuses before reading anything when `cfg.enabled` is false.
pub fn serve<R: BufRead, W: Write>(cfg: &Config, grant: &Grant, src: &dyn ContextSource, input: R, out: W) -> Result<(), ServeError> {
    if !cfg.enabled {
        return Err(ServeError::Disabled);
    }
    serve_loop(cfg, input, out, |line| handle_line(cfg, grant, src, line))
}

/// Serve until EOF using a [`GrantSlot`] and runtime `enabled` predicate.
/// Refuses before reading anything when disabled at startup.
pub fn serve_with_slot<R: BufRead, W: Write, E: Fn() -> bool>(
    enabled: E,
    cfg: &Config,
    slot: &GrantSlot,
    src: &dyn ContextSource,
    input: R,
    out: W,
) -> Result<(), ServeError> {
    if !cfg.enabled || !enabled() {
        return Err(ServeError::Disabled);
    }
    serve_loop(cfg, input, out, |line| handle_line_with_slot(cfg, enabled(), slot, src, line))
}

#[cfg(test)]
mod tests;
