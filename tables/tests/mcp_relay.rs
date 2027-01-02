// SPDX-License-Identifier: GPL-3.0-or-later
//! `tables --mcp-relay`, as an MCP client starts it (RFC-0006): no display.

use std::io::Write;
use std::process::{Command, Output, Stdio};

use suite_context_mcp::{Config, ContextSource, DocumentContext, Grant, Share, TableSnapshot};

const REQUEST: &str = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"office_get_context\"}}\n";

fn relay(runtime_dir: &std::path::Path) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tables"))
        .arg("--mcp-relay")
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(REQUEST.as_bytes());
    child.wait_with_output().unwrap()
}

#[test]
fn with_nothing_shared_it_says_so_on_stderr_and_fails() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let out = relay(dir.path());
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty(), "stdout belongs to the protocol");
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("tables: "));
}

#[test]
fn it_connects_a_client_to_the_shared_workbook() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("budget.xlsx");
    std::fs::write(&file, b"grant target").unwrap();
    let socket = tables_core::context::socket_path(Some(root.clone().into_os_string())).unwrap();
    let context = DocumentContext {
        path: Some(file.clone()),
        title: "budget.xlsx".into(),
        tables: vec![TableSnapshot {
            name: "Sheet1".into(),
            rows: vec![vec!["shared value".into()]],
        }],
        ..DocumentContext::default()
    };
    let config = Config {
        enabled: true,
        ..Config::default()
    };
    let _share = Share::start(&socket, config, Grant::new(&file).unwrap(), move || {
        Source(context.clone())
    })
    .unwrap();

    let out = relay(&root);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("shared value"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

struct Source(DocumentContext);

impl ContextSource for Source {
    fn current(&self) -> Option<DocumentContext> {
        Some(self.0.clone())
    }
}
