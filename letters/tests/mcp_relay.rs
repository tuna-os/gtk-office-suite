// SPDX-License-Identifier: GPL-3.0-or-later
//! `letters --mcp-relay`, as an MCP client starts it (RFC-0006): no display.

use std::io::Write;
use std::process::{Command, Output, Stdio};

use suite_context_mcp::{Config, DocumentContext, Grant, Share};

const REQUEST: &str = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"office_get_context\"}}\n";

fn relay(runtime_dir: &std::path::Path) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_letters"))
        .arg("--mcp-relay")
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // With nothing shared it may exit before reading.
    let _ = child.stdin.take().unwrap().write_all(REQUEST.as_bytes());
    child.wait_with_output().unwrap()
}

#[test]
fn with_nothing_shared_it_says_so_on_stderr_and_fails() {
    let dir = tempfile::tempdir().unwrap();
    let out = relay(dir.path());
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty(), "stdout belongs to the protocol");
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("letters: "));
}

#[test]
fn it_connects_a_client_to_the_shared_document() {
    let dir = tempfile::Builder::new()
        .prefix("mcp")
        .tempdir_in("/tmp")
        .unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("a.odt");
    std::fs::write(&file, b"on disk").unwrap();
    let socket = root.join("app/org.tunaos.letters/context-mcp/context.sock");
    let shared = DocumentContext {
        title: "a.odt".into(),
        mime: String::new(),
        path: Some(file.clone()),
        revision: 1,
        dirty: false,
        selection: None,
        text: "shared words".into(),
        tables: Vec::new(),
        source_truncated: false,
    };
    let cfg = Config {
        enabled: true,
        ..Config::default()
    };
    let _share = Share::start(&socket, cfg, Grant::new(&file).unwrap(), move || {
        Source(shared.clone())
    })
    .unwrap();
    let out = relay(&root);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("shared words"));
}

struct Source(DocumentContext);

impl suite_context_mcp::ContextSource for Source {
    fn current(&self) -> Option<DocumentContext> {
        Some(self.0.clone())
    }
}
