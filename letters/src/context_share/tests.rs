use super::*;
use crate::doc_tab::{make_doc_widget, tab_data_set, TabData};
use suite_common::gtk_test::run as gtk_test;

const CONTEXT_SOCKET_SUFFIX: &str = "run/app/org.tunaos.letters/context-mcp/context.sock";
// Keep paths below both Linux's 108-byte and macOS's 104-byte sun_path limits.
const MAX_CONTEXT_SOCKET_PATH_LEN: usize = 100;

fn context_socket_tempdir(dir: tempfile::TempDir) -> tempfile::TempDir {
    if dir.path().join(CONTEXT_SOCKET_SUFFIX).as_os_str().len() < MAX_CONTEXT_SOCKET_PATH_LEN {
        return dir;
    }
    drop(dir);
    tempfile::tempdir_in("/tmp").unwrap()
}

/// Add the current tab to `tabs`: `text`, backed by `dir/name` if named.
fn add_tab(tabs: &adw::TabView, dir: &std::path::Path, text: &str, name: Option<&str>) -> (adw::TabPage, gtk::TextBuffer) {
    let (container, buf) = make_doc_widget(None);
    crate::bridge::load_document(&letters_core::Document::from_plain_text(text), &buf);
    let data = TabData::new();
    if let Some(name) = name {
        let path = dir.canonicalize().unwrap().join(name);
        std::fs::write(&path, b"on disk").unwrap();
        data.0.borrow_mut().file = Some(path);
    }
    tab_data_set(&container, data);
    let page = tabs.append(&container);
    tabs.set_selected_page(&page);
    (page, buf)
}

pub(crate) struct Fixture {
    pub(crate) dir: tempfile::TempDir,
    pub(crate) tabs: adw::TabView,
    pub(crate) actions: gio::SimpleActionGroup,
    window: gtk::Window,
    runtime: PathBuf,
    pub(crate) socket: PathBuf,
    toasts: adw::ToastOverlay,
}

impl Fixture {
    pub(crate) fn new() -> Fixture {
        let dir = context_socket_tempdir(tempfile::tempdir().unwrap());
        let runtime = dir.path().canonicalize().unwrap().join("run");
        let socket = letters_core::context::socket_path(Some(runtime.clone().into())).unwrap();
        let (tabs, actions, window) = (adw::TabView::new(), gio::SimpleActionGroup::new(), gtk::Window::new());
        let toasts = adw::ToastOverlay::new();
        register(window.upcast_ref(), &actions, &tabs, &toasts, Some(runtime.clone().into()));
        Fixture { dir, tabs, actions, window, runtime, socket, toasts }
    }

    /// A tab holding `text`, backed by a file named `name` unless untitled.
    pub(crate) fn tab(&self, text: &str, name: Option<&str>) -> (adw::TabPage, gtk::TextBuffer) {
        add_tab(&self.tabs, self.dir.path(), text, name)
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

    pub(crate) fn share(&self, on: bool) {
        self.actions.change_action_state(ACTION, &on.to_variant());
    }

    pub(crate) fn sharing(&self) -> bool {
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
fn long_tempdir_uses_a_bindable_context_socket_path() {
    let base = tempfile::tempdir_in("/tmp").unwrap();
    let long_root = base.path().join("x".repeat(90));
    std::fs::create_dir(&long_root).unwrap();
    let dir = context_socket_tempdir(tempfile::tempdir_in(&long_root).unwrap());
    let socket = dir.path().join(CONTEXT_SOCKET_SUFFIX);
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
}

#[test]
fn a_share_reads_the_live_document_and_selection() {
    gtk_test(|| {
        let f = Fixture::new();
        let (page, buf) = f.tab("hello world", Some("a.odt"));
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
        assert_eq!(got["dirty"], false);
        page.set_needs_attention(true);
        assert_eq!(f.call()["dirty"], true);
        buf.select_range(&buf.iter_at_offset(8), &buf.iter_at_offset(13));
        let got = f.call();
        assert_eq!(got["text"], "hello");
        assert_eq!(got["scope"], "selection");
        // Another tab becomes current: the share stays on the first.
        f.tab("private", Some("b.odt"));
        assert_eq!(f.call()["text"], "hello");
        // The tab now has another file, and the share has not yet been told.
        tab_data_get(&page.child()).unwrap().0.borrow_mut().file = Some(f.dir.path().join("c.odt"));
        assert!(f.call()["text"].is_null(), "nothing is read under the old grant");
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
        // Neither another tab nor another window closing ends it.
        let (other, _) = f.tab("other", Some("c.odt"));
        f.tabs.close_page(&other);
        let second = Fixture::new();
        second.window.present();
        second.window.destroy();
        assert!(f.sharing());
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
        std::fs::create_dir_all(f.socket.parent().unwrap()).unwrap();
        let other = std::os::unix::net::UnixListener::bind(&f.socket).unwrap();
        f.assert_refused("another document is already being shared");
        drop(other);

        let f = Fixture::new();
        f.tab("two", Some("b.odt"));
        let dir = f.socket.parent().unwrap();
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        std::fs::write(dir, b"in the way").unwrap();
        f.assert_refused("the connection for the agent could not be set up");
    });
}

/// Flatpak makes `$XDG_RUNTIME_DIR/doc`, where a file chosen outside the
/// sandbox's own folders appears, a link to another directory.
#[test]
fn a_document_portal_file_can_be_shared() {
    gtk_test(|| {
        let f = Fixture::new();
        let (page, _) = f.tab("from the chooser", Some("a.odt"));
        let dir = f.dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(dir.join("flatpak-doc/id")).unwrap();
        std::fs::write(dir.join("flatpak-doc/id/a.odt"), b"on disk").unwrap();
        std::fs::create_dir_all(&f.runtime).unwrap();
        std::os::unix::fs::symlink("../flatpak-doc", f.runtime.join("doc")).unwrap();
        let data = tab_data_get(&page.child()).unwrap();
        data.0.borrow_mut().file = Some(f.runtime.join("doc/id/a.odt"));
        f.share(true);
        assert!(f.sharing(), "{:?}", f.messages());
        assert_eq!(f.call()["text"], "from the chooser");
        f.share(false);

        // A link below that one is still a link.
        std::os::unix::fs::symlink("id", dir.join("flatpak-doc/other")).unwrap();
        data.0.borrow_mut().file = Some(f.runtime.join("doc/other/a.odt"));
        f.assert_refused("the file is reached through a symbolic link");
        assert!(!f.socket.exists());
    });
}

#[test]
fn the_item_follows_the_current_tab() {
    gtk_test(|| {
        let f = Fixture::new();
        let (saved, _) = f.tab("one", Some("a.odt"));
        f.tab("draft", None);
        assert!(!f.actions.is_action_enabled(ACTION));
        f.tabs.set_selected_page(&saved);
        assert!(f.actions.is_action_enabled(ACTION));
        // While sharing it stays available on any tab, to turn the share off.
        f.share(true);
        f.tab("another draft", None);
        assert!(f.actions.is_action_enabled(ACTION));
        f.share(false);
        assert!(!f.actions.is_action_enabled(ACTION));
    });
}

#[test]
fn sharing_from_another_window_ends_the_first_share() {
    gtk_test(|| {
        let first = Fixture::new();
        let second = Fixture::new();
        first.tab("one", Some("a.odt"));
        second.tab("two", Some("b.odt"));
        first.share(true);
        second.share(true);
        assert!(!first.sharing());
        assert!(!first.socket.exists());
        assert_eq!(second.call()["text"], "two");
        second.share(false);
    });
}

#[test]
fn a_call_the_main_loop_never_answers_times_out() {
    gtk_test(|| {
        // This thread owns the main loop and does not run it.
        let asked = std::thread::spawn(|| ask_main_thread(|| 1, Duration::from_millis(20)));
        assert_eq!(asked.join().unwrap(), None);
        while glib::MainContext::default().iteration(false) {}
    });
}

#[test]
fn install_adds_the_menu_item_and_quitting_ends_the_share() {
    gtk_test(|| {
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        let dir = context_socket_tempdir(tempfile::tempdir().unwrap());
        let root = dir.path().canonicalize().unwrap();
        let runtime = root.join("run");
        let socket = letters_core::context::socket_path(Some(runtime.clone().into())).unwrap();
        let seen = Rc::new(RefCell::new(None));
        let found = seen.clone();
        let listening = socket.clone();
        app.connect_activate(move |app| {
            let chrome = suite_common::SuiteWindow::new(app, "Letters", Vec::new(), Vec::new());
            let (window, tabs, toasts) = (chrome.window, adw::TabView::new(), adw::ToastOverlay::new());
            install_in(app, &window, &tabs, &toasts, &chrome.header_bar, Some(runtime.clone().into()));
            add_tab(&tabs, &root, "one", Some("a.odt"));
            window.present();
            let menu = suite_common::menus::primary_menu(chrome.header_bar.upcast_ref()).unwrap();
            let section = menu.item_link(1, "section").unwrap();
            let item = section.item_attribute_value(0, "action", None).and_then(|v| v.get::<String>());
            window.change_action_state(ACTION, &true.to_variant());
            // The window stays open: closing it would end the share by itself.
            *found.borrow_mut() = Some((item, listening.exists(), window));
            app.quit();
        });
        app.run_with_args::<&str>(&[]);
        let (item, shared, window) = seen.borrow_mut().take().unwrap();
        let left = socket.exists();
        window.destroy();
        assert_eq!(item.as_deref(), Some("win.share-with-agent"));
        assert!(shared, "the share had started");
        assert!(!left, "quitting removes the socket");
    });
}
