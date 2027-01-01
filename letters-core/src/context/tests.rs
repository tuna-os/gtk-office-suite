use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use suite_context_mcp::{handle_line, Config, ContextSource, Grant, TableSnapshot};

use super::{grant_path, resolve_prefix, socket_path, system_links, LettersContext, OpenDocument};
use crate::chips::{self, Chip, ChipKind};
use crate::edit::{self, Op};
use crate::model::{Document, Run, TableCell};
use crate::track;

/// An open tab as the app holds it: the model and its edit counter.
struct Tab {
    doc: RefCell<Document>,
    path: RefCell<PathBuf>,
    revision: Cell<u64>,
    selection: Cell<Option<(usize, usize)>>,
}

impl Tab {
    fn open(dir: &Path, text: &str) -> Tab {
        let path = dir.join("report.odt");
        std::fs::write(&path, b"saved bytes").unwrap();
        Tab {
            doc: RefCell::new(Document::from_plain_text(text)),
            path: RefCell::new(path),
            revision: Cell::new(0),
            selection: Cell::new(None),
        }
    }

    fn type_at(&self, at: usize, text: &str) {
        let op: Op = edit::typing(&self.doc.borrow(), at, text).unwrap();
        edit::apply(&mut self.doc.borrow_mut(), &op).unwrap();
        self.revision.set(self.revision.get() + 1);
    }

    fn source(&self) -> impl ContextSource + '_ {
        LettersContext(|| {
            Some(OpenDocument {
                doc: self.doc.borrow().clone(),
                path: Some(self.path.borrow().clone()),
                revision: self.revision.get(),
                dirty: self.revision.get() != 0,
                selection: self.selection.get(),
            })
        })
    }
}

fn read(tab: &Tab, grant: &Grant, args: Value) -> Value {
    let cfg = Config { enabled: true, ..Config::default() };
    let line = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"office_get_context","arguments":args}}).to_string();
    let reply = handle_line(&cfg, grant, &tab.source(), &line).unwrap();
    serde_json::from_str::<Value>(&reply).unwrap()["result"]["structuredContent"].clone()
}

#[test]
fn answer_follows_the_live_model_and_its_edit_counter() {
    let dir = tempfile::tempdir().unwrap();
    let tab = Tab::open(dir.path(), "hello");
    let grant = Grant::new(&tab.path.borrow()).unwrap();
    let before = read(&tab, &grant, json!({}));
    assert_eq!(before["revision"], 0);
    assert_eq!(before["text"], "hello");
    assert_eq!(before["title"], "report.odt");
    assert_eq!(before["mime"], "application/vnd.oasis.opendocument.text");
    assert_eq!(before["dirty"], false);

    tab.type_at(5, " world");
    let after = read(&tab, &grant, json!({}));
    assert_eq!(after["revision"], tab.revision.get());
    assert_eq!(after["text"], "hello world", "unsaved edits are seen");
    assert_eq!(after["dirty"], true);
}

#[test]
fn stale_and_revoked_grants_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let tab = Tab::open(dir.path(), "hello");
    let grant = Grant::new(&tab.path.borrow()).unwrap();
    tab.type_at(0, "x");
    let stale = read(&tab, &grant, json!({"expected_revision": 0}));
    assert_eq!(stale["error"], "stale_revision");
    assert_eq!(stale["text"], Value::Null);

    // The tab now holds another file (Save As, or a document opened in place).
    let other = dir.path().join("other.odt");
    std::fs::write(&other, b"other").unwrap();
    *tab.path.borrow_mut() = other;
    assert_eq!(read(&tab, &grant, json!({}))["error"], "document_not_open");

    grant.revoke();
    let revoked = read(&tab, &grant, json!({}));
    assert_eq!(revoked["error"], "selection_revoked");
    assert_eq!(revoked["text"], Value::Null);
}

#[test]
fn a_closed_tab_gives_nothing() {
    let closed = LettersContext(|| None::<OpenDocument>);
    assert_eq!(closed.current(), None);
}

/// Two body paragraphs around a 2×2 table.
fn with_table() -> Document {
    let mut doc = Document::from_plain_text("before\nA\nB\nC\nD\nafter");
    for (i, (row, col)) in [(0, 0), (0, 1), (1, 0), (1, 1)].into_iter().enumerate() {
        doc.paragraphs[i + 1].style.table_cell = Some(TableCell { table: 7, row, col });
    }
    doc
}

fn context_of(doc: Document, selection: Option<(usize, usize)>) -> suite_context_mcp::DocumentContext {
    LettersContext(move || {
        Some(OpenDocument { doc: doc.clone(), path: None, revision: 0, dirty: false, selection })
    })
    .current()
    .unwrap()
}

#[test]
fn tables_are_reported_as_rows_of_cells() {
    let mut doc = with_table();
    // A second paragraph in the last cell stays in that cell.
    let mut more = doc.paragraphs[4].clone();
    more.runs = Document::from_plain_text("E").paragraphs[0].runs.clone();
    doc.paragraphs.insert(5, more);
    let context = context_of(doc, None);
    let rows = vec![vec!["A".to_string(), "B".to_string()], vec!["C".to_string(), "D\nE".to_string()]];
    assert_eq!(context.tables, vec![TableSnapshot { name: "Table 1".into(), rows }]);
    assert_eq!(context.title, "Untitled");
    assert_eq!(context.selection, None);
}

#[test]
fn a_selection_shares_only_the_selected_characters() {
    // Char offsets into the model's sequence text, not bytes; either order.
    let context = context_of(Document::from_plain_text("héllo\nwörld"), Some((8, 1)));
    assert_eq!(context.selection.as_deref(), Some("éllo\nwö"));
    assert_eq!(context.text, "", "nothing outside the selection leaves the source");

    let context = context_of(with_table(), Some((0, 6)));
    assert_eq!(context.selection.as_deref(), Some("before"));
    assert!(context.tables.is_empty(), "an unselected table is not shared");
}

#[test]
fn a_bare_caret_is_not_a_selection() {
    let context = context_of(Document::from_plain_text("hello"), Some((2, 2)));
    assert_eq!(context.selection, None);
    assert_eq!(context.text, "hello");
}

/// `doc` with the sequence offsets `at..at + len` deleted under change
/// tracking: the text stays in the model, marked.
fn delete_tracked(doc: &mut Document, at: usize, len: usize) {
    let ops = track::tracked(doc, &[Op::Delete { at, len }], "Ada", "2026-12-31T00:00:00Z").unwrap();
    for op in &ops {
        edit::apply(doc, op).unwrap();
    }
}

#[test]
fn tracked_deletions_are_not_shared() {
    let mut doc = Document::from_plain_text("keep secret this\nnext");
    delete_tracked(&mut doc, 5, 7);
    // A tracked insertion is live text and stays.
    let ops = track::tracked(&doc, &[edit::typing(&doc, 0, "new ").unwrap()], "Ada", "2026-12-31T00:00:00Z").unwrap();
    for op in &ops {
        edit::apply(&mut doc, op).unwrap();
    }
    assert_eq!(context_of(doc, None).text, "new keep this\nnext");
}

#[test]
fn deleted_text_still_counts_towards_selection_offsets() {
    let mut doc = Document::from_plain_text("keep secret this\nnext");
    delete_tracked(&mut doc, 5, 7);
    // Across the deletion.
    assert_eq!(context_of(doc.clone(), Some((0, 16))).selection.as_deref(), Some("keep this"));
    // After it, in the same paragraph and the next.
    assert_eq!(context_of(doc.clone(), Some((12, 21))).selection.as_deref(), Some("this\nnext"));
    // Only deleted text.
    assert_eq!(context_of(doc, Some((5, 11))).selection.as_deref(), Some(""));
}

#[test]
fn a_deletion_across_a_paragraph_break_keeps_the_break() {
    // The model does not track breaks: the window still shows two lines.
    let mut doc = Document::from_plain_text("one two\nthree four");
    delete_tracked(&mut doc, 4, 10);
    assert_eq!(context_of(doc, None).text, "one \nfour");
}

#[test]
fn deleted_chips_and_objects_are_not_shared() {
    let mut doc = Document::from_plain_text("a");
    let chip = chips::chip_run(Chip { kind: ChipKind::Person, value: "ada@example.org".into() }, "Ada");
    let mut image = Run::plain("alt text");
    image.style.image = Some("picture.png".into());
    doc.paragraphs[0].runs.extend([chip, image, Run::plain("b")]);
    delete_tracked(&mut doc, 1, 2);
    assert_eq!(context_of(doc.clone(), None).text, "ab");
    assert_eq!(context_of(doc, Some((0, 4))).selection.as_deref(), Some("ab"));
}

#[test]
fn tracked_deletions_are_not_shared_from_table_cells() {
    let mut doc = with_table();
    // "before\nA\n…": offset 7 is the first cell's only character.
    delete_tracked(&mut doc, 7, 1);
    let context = context_of(doc, None);
    assert_eq!(context.tables[0].rows[0], vec![String::new(), "B".to_string()]);
    assert_eq!(context.text, "before\n\nB\nC\nD\nafter");
}

#[test]
fn the_socket_is_under_the_apps_runtime_directory() {
    assert_eq!(
        socket_path(Some("/run/user/1000".into())),
        Some(PathBuf::from("/run/user/1000/app/org.tunaos.letters/context-mcp/context.sock"))
    );
    assert_eq!(socket_path(None), None);
    assert_eq!(socket_path(Some("".into())), None);
    assert_eq!(socket_path(Some("relative".into())), None);
}

#[test]
fn only_the_systems_links_are_resolved_before_a_grant() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("real/sub")).unwrap();
    std::fs::write(root.join("real/sub/a.odt"), b"bytes").unwrap();
    std::os::unix::fs::symlink("real", root.join("doc")).unwrap();
    std::os::unix::fs::symlink("sub", root.join("real/below")).unwrap();

    let run = Some(root.clone().into_os_string());
    let granted = grant_path(&root.join("doc/sub/a.odt"), run.clone());
    assert_eq!(granted, root.join("real/sub/a.odt"));
    assert!(Grant::new(&granted).is_ok());
    // A link below the system's one, and a link anywhere else, stay.
    let below = grant_path(&root.join("doc/below/a.odt"), run.clone());
    assert_eq!(below, root.join("real/below/a.odt"));
    assert!(Grant::new(&below).is_err());
    assert_eq!(grant_path(&root.join("real/below/a.odt"), run), root.join("real/below/a.odt"));
    // Without a runtime directory there is no portal to resolve.
    assert_eq!(grant_path(&root.join("doc/sub/a.odt"), None), root.join("doc/sub/a.odt"));
}

#[test]
fn home_is_one_of_the_systems_links() {
    assert_eq!(system_links(None), [PathBuf::from("/home")]);
    assert_eq!(
        system_links(Some("/run/user/1000".into())),
        [PathBuf::from("/run/user/1000/doc"), PathBuf::from("/home")]
    );
    // Resolved like the portal's: `/home -> var/home` on Fedora Atomic.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("var/home")).unwrap();
    std::os::unix::fs::symlink("var/home", root.join("home")).unwrap();
    assert_eq!(resolve_prefix(&root.join("home/u/a.odt"), &[root.join("home")]), root.join("var/home/u/a.odt"));
}
