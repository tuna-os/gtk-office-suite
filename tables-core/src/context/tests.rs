use std::path::PathBuf;

use serde_json::{json, Value};
use suite_context_mcp::{handle_line, Config, ContextSource, Grant};

use super::{grant_path, socket_path, OpenWorkbook, TablesContext};
use crate::controller::WorkbookController;

fn call(source: &impl ContextSource, grant: &Grant, tool: &str, args: Value) -> Value {
    let cfg = Config {
        enabled: true,
        ..Config::default()
    };
    let line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": tool, "arguments": args}
    })
    .to_string();
    serde_json::from_str::<Value>(&handle_line(&cfg, grant, source, &line).unwrap()).unwrap()
        ["result"]["structuredContent"]
        .clone()
}

#[test]
fn metadata_and_context_follow_the_live_workbook() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.xlsx");
    std::fs::write(&path, b"not read by the adapter").unwrap();
    let mut controller = WorkbookController::new(4, 4).unwrap();
    controller.edit_cell(0, 0, "Income");
    controller.edit_cell(1, 0, "125");
    controller.edit_cell(1, 1, "=A2*2");
    assert!(controller.add_sheet("Notes"));
    controller.edit_cell(0, 0, "Private notes");
    controller.state.borrow_mut().switch_sheet(0).unwrap();

    let path_for_source = path.clone();
    let source = TablesContext(|| {
        Some(OpenWorkbook::from_controller(
            &controller,
            Some(path_for_source.clone()),
        ))
    });
    let grant = Grant::new(&path).unwrap();
    let metadata = call(&source, &grant, "office_get_metadata", json!({}));
    assert_eq!(metadata["title"], "budget.xlsx");
    assert_eq!(
        metadata["mime"],
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
    );
    assert_eq!(metadata["dirty"], true);

    let context = call(&source, &grant, "office_get_context", json!({}));
    assert_eq!(context["tables"][0]["name"], "Sheet1");
    assert_eq!(context["tables"][0]["rows"][0][0], "Income");
    assert_eq!(context["tables"][0]["rows"][1][1], "250");
    assert_eq!(context["tables"][1]["name"], "Notes");
    assert_eq!(context["tables"][1]["rows"][0][0], "Private notes");
    assert_eq!(context["truncated"], false);
}

#[test]
fn stale_revisions_and_revoked_grants_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.xlsx");
    std::fs::write(&path, b"grant target").unwrap();
    let controller = std::cell::RefCell::new(WorkbookController::new(2, 2).unwrap());
    controller.borrow_mut().edit_cell(0, 0, "before");
    let path_for_source = path.clone();
    let source = TablesContext(|| {
        Some(OpenWorkbook::from_controller(
            &controller.borrow(),
            Some(path_for_source.clone()),
        ))
    });
    let grant = Grant::new(&path).unwrap();
    let initial = call(&source, &grant, "office_get_metadata", json!({}));
    let revision = initial["revision"].as_u64().unwrap();

    controller.borrow_mut().edit_cell(0, 0, "after");
    let stale = call(
        &source,
        &grant,
        "office_get_context",
        json!({"expected_revision": revision}),
    );
    assert_eq!(stale["error"], "stale_revision");
    assert!(stale["text"].is_null());

    grant.revoke();
    let revoked = call(&source, &grant, "office_get_context", json!({}));
    assert_eq!(revoked["error"], "selection_revoked");
    assert!(revoked["text"].is_null());
}

#[test]
fn undo_redo_and_mark_dirty_advance_the_revision() {
    let mut controller = WorkbookController::new(2, 2).unwrap();
    controller.edit_cell(0, 0, "before");
    let edited = controller.revision();

    assert!(controller.undo());
    let undone = controller.revision();
    assert!(undone > edited);

    assert!(controller.redo());
    let redone = controller.revision();
    assert!(redone > undone);

    controller.mark_dirty();
    assert!(controller.revision() > redone);
}

#[test]
fn source_is_empty_after_the_workbook_closes() {
    let source = TablesContext(|| None::<OpenWorkbook>);
    assert_eq!(source.current(), None);
}

#[test]
fn large_sheet_snapshots_respect_the_adapter_cell_limit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.xlsx");
    std::fs::write(&path, b"grant target").unwrap();
    let mut controller = WorkbookController::new(1_001, 10).unwrap();
    controller.edit_cell(1_000, 9, "last");
    let context = OpenWorkbook::from_controller(&controller, Some(path.clone()));
    assert_eq!(
        context.tables[0].rows.iter().map(Vec::len).sum::<usize>(),
        10_000
    );
    assert!(context.truncated);
    let source = TablesContext(|| Some(context.clone()));
    assert_eq!(
        call(
            &source,
            &Grant::new(&path).unwrap(),
            "office_get_context",
            json!({})
        )["truncated"],
        true
    );
}

#[test]
fn an_untitled_workbook_has_a_stable_metadata_title() {
    let controller = WorkbookController::new(1, 1).unwrap();
    let context = OpenWorkbook::from_controller(&controller, None);
    assert_eq!(context.title, "Untitled");
    assert!(context.path.is_none());
}

#[test]
fn socket_is_scoped_to_the_tables_runtime_directory() {
    assert_eq!(
        socket_path(Some("/run/user/1000".into())),
        Some(PathBuf::from(
            "/run/user/1000/app/org.tunaos.tables/context-mcp/context.sock"
        ))
    );
    assert_eq!(socket_path(None), None);
    assert_eq!(socket_path(Some("relative".into())), None);
}

#[cfg(unix)]
#[test]
fn grant_path_resolves_only_the_document_portal_link() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("portal/id")).unwrap();
    std::fs::write(root.join("portal/id/budget.xlsx"), b"grant").unwrap();
    std::fs::create_dir_all(root.join("runtime")).unwrap();
    std::os::unix::fs::symlink("../portal", root.join("runtime/doc")).unwrap();
    let runtime = Some(root.join("runtime").into_os_string());
    assert_eq!(
        grant_path(&root.join("runtime/doc/id/budget.xlsx"), runtime.clone()),
        root.join("portal/id/budget.xlsx")
    );
    std::os::unix::fs::symlink("id", root.join("portal/linked")).unwrap();
    assert_eq!(
        grant_path(&root.join("runtime/doc/linked/budget.xlsx"), runtime),
        root.join("portal/linked/budget.xlsx")
    );
}
