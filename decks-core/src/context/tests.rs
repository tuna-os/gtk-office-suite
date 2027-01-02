use serde_json::{json, Value};
use suite_context_mcp::{handle_line, Config, ContextSource, Grant};

use super::{grant_path, socket_path, DecksContext, OpenPresentation, MAX_SNAPSHOT_TEXT_BYTES};
use crate::controller::DecksController;
use crate::engine::SlideObject;
use crate::templates::blank_slide;
use std::path::PathBuf;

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

fn controller_with_text() -> DecksController {
    let mut slide = blank_slide("Results");
    slide.title = "Quarterly Results".into();
    slide.objects.push(SlideObject::TextBox {
        text: "Revenue grew".into(),
        x: 0.0,
        y: 0.0,
        w: 100.0,
        h: 40.0,
        rotation: 0.0,
        runs: Vec::new(),
        body: Default::default(),
    });
    let mut second_slide = blank_slide("Forecast");
    second_slide.objects.push(SlideObject::TextBox {
        text: "Projected revenue".into(),
        x: 0.0,
        y: 0.0,
        w: 100.0,
        h: 40.0,
        rotation: 0.0,
        runs: Vec::new(),
        body: Default::default(),
    });
    DecksController::new(vec![slide, second_slide], Vec::new())
}

#[test]
fn metadata_and_context_follow_the_live_presentation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("quarterly.pptx");
    std::fs::write(&path, b"not a presentation; the adapter must not read this").unwrap();
    let controller = controller_with_text();
    *controller.file_path.borrow_mut() = Some(path.to_string_lossy().into_owned());
    let slide_id = controller.slide_id_at(0).unwrap();
    controller.set_notes(slide_id, "Talk about the forecast");
    controller.set_notes(
        controller.slide_id_at(1).unwrap(),
        "Questions after the presentation",
    );
    let source = DecksContext(|| Some(OpenPresentation::from_controller(&controller)));
    let grant = Grant::new(&path).unwrap();

    let metadata = call(&source, &grant, "office_get_metadata", json!({}));
    assert_eq!(metadata["title"], "quarterly.pptx");
    assert_eq!(
        metadata["mime"],
        "application/vnd.openxmlformats-officedocument.presentationml.presentation"
    );
    assert_eq!(metadata["revision"], controller.revision());
    assert_eq!(metadata["dirty"], true);

    let context = call(&source, &grant, "office_get_context", json!({}));
    let text = context["text"].as_str().unwrap();
    assert!(text.contains("Quarterly Results"), "{text}");
    assert!(text.contains("Revenue grew"), "{text}");
    assert!(text.contains("Talk about the forecast"), "{text}");
    assert!(text.contains("Forecast"), "{text}");
    assert!(text.contains("Projected revenue"), "{text}");
    assert!(text.contains("Questions after the presentation"), "{text}");
    assert_eq!(context["truncated"], false);
}

#[test]
fn stale_revisions_and_revoked_grants_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("quarterly.pptx");
    std::fs::write(&path, b"grant target").unwrap();
    let controller = controller_with_text();
    *controller.file_path.borrow_mut() = Some(path.to_string_lossy().into_owned());
    let source = DecksContext(|| Some(OpenPresentation::from_controller(&controller)));
    let grant = Grant::new(&path).unwrap();
    let initial = call(&source, &grant, "office_get_metadata", json!({}));
    let revision = initial["revision"].as_u64().unwrap();

    controller.set_notes(controller.slide_id_at(0).unwrap(), "after edit");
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
fn snapshots_are_bounded_and_report_truncation() {
    let mut slide = blank_slide("Large");
    slide.objects.push(SlideObject::TextBox {
        text: "x".repeat(MAX_SNAPSHOT_TEXT_BYTES + 1),
        x: 0.0,
        y: 0.0,
        w: 100.0,
        h: 40.0,
        rotation: 0.0,
        runs: Vec::new(),
        body: Default::default(),
    });
    let controller = DecksController::new(vec![slide], Vec::new());
    let context = OpenPresentation::from_controller(&controller);
    assert!(context.text.len() <= MAX_SNAPSHOT_TEXT_BYTES);
    assert!(context.truncated);
}

#[test]
fn an_untitled_presentation_has_no_grant_path() {
    let context = OpenPresentation::from_controller(&controller_with_text());
    assert_eq!(context.title, "Untitled");
    assert!(context.path.is_none());
}

#[test]
fn source_is_empty_after_the_presentation_closes() {
    let source = DecksContext(|| None::<OpenPresentation>);
    assert_eq!(source.current(), None);
}

#[test]
fn socket_is_scoped_to_the_decks_runtime_directory() {
    assert_eq!(
        socket_path(Some("/run/user/1000".into())),
        Some(PathBuf::from(
            "/run/user/1000/app/org.tunaos.decks/context-mcp/context.sock"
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
    std::fs::write(root.join("portal/id/quarterly.pptx"), b"grant").unwrap();
    std::fs::create_dir_all(root.join("runtime")).unwrap();
    std::os::unix::fs::symlink("../portal", root.join("runtime/doc")).unwrap();
    let runtime = Some(root.join("runtime").into_os_string());
    assert_eq!(
        grant_path(&root.join("runtime/doc/id/quarterly.pptx"), runtime.clone()),
        root.join("portal/id/quarterly.pptx")
    );
    std::os::unix::fs::symlink("id", root.join("portal/linked")).unwrap();
    assert_eq!(
        grant_path(&root.join("runtime/doc/linked/quarterly.pptx"), runtime),
        root.join("portal/linked/quarterly.pptx")
    );
}
