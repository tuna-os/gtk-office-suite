use super::*;
use crate::doc_tab::{make_doc_widget, tab_data_set, TabData};
use suite_common::gtk_test::run as gtk_test;

struct Fixture {
    dir: tempfile::TempDir,
    tabs: adw::TabView,
    actions: gio::SimpleActionGroup,
    window: gtk::Window,
    socket: PathBuf,
    toasts: adw::ToastOverlay,
}

impl Fixture {
    fn new() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("context-mcp/context.sock");
        let (tabs, actions, window) = (adw::TabView::new(), gio::SimpleActionGroup::new(), gtk::Window::new());
        let toasts = adw::ToastOverlay::new();
        register(window.upcast_ref(), &actions, &tabs, &toasts, Some(socket.clone()));
        Fixture { dir, tabs, actions, window, socket, toasts }
    }

    /// A tab holding `text`, backed by a file named `name` unless untitled.
    fn tab(&self, text: &str, name: Option<&str>) -> (adw::TabPage, gtk::TextBuffer) {
        let (container, buf) = make_doc_widget(None);
        crate::bridge::load_document(&letters_core::Document::from_plain_text(text), &buf);
        let data = TabData::new();
        if let Some(name) = name {
            let path = self.dir.path().canonicalize().unwrap().join(name);
            std::fs::write(&path, b"on disk").unwrap();
            data.0.borrow_mut().file = Some(path);
        }
        tab_data_set(&container, data);
        let page = self.tabs.append(&container);
        self.tabs.set_selected_page(&page);
        (page, buf)
    }

    /// The text of every toast on the window.
    fn messages(&self) -> Vec<String> {
        fn walk(widget: &gtk::Widget, out: &mut Vec<String>) {
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                out.extend(Some(label.text().to_string()).filter(|t| !t.is_empty()));
            }
            let mut child = widget.first_child();
            while let Some(c) = child {
                walk(&c, out);
                child = c.next_sibling();
            }
        }
        let mut out = Vec::new();
        walk(self.toasts.upcast_ref(), &mut out);
        out
    }

    /// Turning sharing on fails, and the user is told why in words.
    fn assert_refused(&self, why: &str) {
        self.share(true);
        assert!(!self.sharing());
        assert_eq!(self.messages(), [format!("Could not share with a local agent: {why}")]);
    }

    fn share(&self, on: bool) {
        self.actions.change_action_state(ACTION, &on.to_variant());
    }

    fn sharing(&self) -> bool {
        self.actions.action_state(ACTION).and_then(|s| s.get::<bool>()).unwrap()
    }

    /// What a client gets for the context, with the main loop running.
    fn call(&self) -> serde_json::Value {
        let socket = self.socket.clone();
        let client = std::thread::spawn(move || {
            let request = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"office_get_context\"}}\n";
            let mut out = Vec::new();
            suite_context_mcp::relay(&socket, std::io::Cursor::new(request), &mut out).unwrap();
            out
        });
        while !client.is_finished() {
            glib::MainContext::default().iteration(false);
        }
        let reply: serde_json::Value = serde_json::from_slice(&client.join().unwrap()).unwrap();
        reply["result"]["structuredContent"].clone()
    }
}

#[test]
fn a_share_reads_the_live_document_and_selection() {
    gtk_test(|| {
        let f = Fixture::new();
        let (_, buf) = f.tab("hello world", Some("a.odt"));
        assert!(!f.sharing(), "off until the user turns it on");
        assert!(!f.socket.exists());
        f.share(true);
        assert!(f.sharing());
        buf.place_cursor(&buf.start_iter());
        crate::page_edit::type_text(&buf, "unsaved ");
        let got = f.call();
        assert_eq!(got["text"], "unsaved hello world");
        assert_eq!(got["scope"], "document");
        assert!(got["revision"].as_u64().unwrap() > 0);
        buf.select_range(&buf.iter_at_offset(8), &buf.iter_at_offset(13));
        let got = f.call();
        assert_eq!(got["text"], "hello");
        assert_eq!(got["scope"], "selection");
        // Another tab becomes current: the share stays on the first.
        f.tab("private", Some("b.odt"));
        assert_eq!(f.call()["text"], "hello");
        f.share(false);
        assert!(!f.sharing());
        assert!(!f.socket.exists());
    });
}

#[test]
fn an_untitled_tab_cannot_be_shared() {
    gtk_test(|| {
        let f = Fixture::new();
        f.tab("draft", None);
        assert!(!f.actions.is_action_enabled(ACTION));
        f.share(true);
        assert!(!f.socket.exists());
    });
}

#[test]
fn loading_a_document_into_the_tab_ends_the_share() {
    gtk_test(|| {
        let f = Fixture::new();
        let (_, buf) = f.tab("one", Some("a.odt"));
        f.share(true);
        crate::bridge::load_document(&letters_core::Document::from_plain_text("two"), &buf);
        assert!(!f.sharing());
        assert!(!f.socket.exists());
    });
}

#[test]
fn save_as_ends_the_share_and_save_does_not() {
    gtk_test(|| {
        let f = Fixture::new();
        let (page, _) = f.tab("one", Some("a.odt"));
        f.share(true);
        saved(&page);
        assert!(f.sharing());
        tab_data_get(&page.child()).unwrap().0.borrow_mut().file = Some(f.dir.path().join("b.odt"));
        saved(&page);
        assert!(!f.sharing());
        assert!(!f.socket.exists());
    });
}

#[test]
fn closing_the_shared_tab_or_the_window_ends_the_share() {
    gtk_test(|| {
        let f = Fixture::new();
        let (page, _) = f.tab("one", Some("a.odt"));
        f.share(true);
        f.tabs.close_page(&page);
        assert!(!f.sharing());
        assert!(!f.socket.exists());

        f.tab("two", Some("b.odt"));
        f.share(true);
        assert!(f.socket.exists());
        f.window.present();
        f.window.destroy();
        assert!(!f.sharing());
        assert!(!f.socket.exists());
    });
}

#[test]
fn a_file_behind_a_symlink_is_refused_in_words() {
    gtk_test(|| {
        let f = Fixture::new();
        let (page, _) = f.tab("one", Some("a.odt"));
        let dir = f.dir.path().canonicalize().unwrap();
        std::os::unix::fs::symlink(&dir, dir.join("link")).unwrap();
        tab_data_get(&page.child()).unwrap().0.borrow_mut().file = Some(dir.join("link/a.odt"));
        f.assert_refused("the file is reached through a symbolic link");
        assert!(!f.socket.exists());
    });
}

#[test]
fn a_file_that_is_gone_or_replaced_is_refused_in_words() {
    gtk_test(|| {
        let f = Fixture::new();
        f.tab("one", Some("a.odt"));
        std::fs::remove_file(f.dir.path().join("a.odt")).unwrap();
        f.assert_refused("the file is no longer there");
        assert!(!f.socket.exists());

        let f = Fixture::new();
        f.tab("two", Some("b.odt"));
        std::fs::remove_file(f.dir.path().join("b.odt")).unwrap();
        std::fs::create_dir(f.dir.path().join("b.odt")).unwrap();
        f.assert_refused("the document is not a regular file");
        assert!(!f.socket.exists());
    });
}

#[test]
fn a_socket_that_cannot_be_set_up_is_refused_in_words() {
    gtk_test(|| {
        let f = Fixture::new();
        f.tab("one", Some("a.odt"));
        std::fs::create_dir(f.socket.parent().unwrap()).unwrap();
        let other = std::os::unix::net::UnixListener::bind(&f.socket).unwrap();
        f.assert_refused("another document is already being shared");
        drop(other);

        let f = Fixture::new();
        f.tab("two", Some("b.odt"));
        std::fs::write(f.socket.parent().unwrap(), b"in the way").unwrap();
        f.assert_refused("the connection for the agent could not be set up");
    });
}
