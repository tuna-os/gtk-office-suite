// SPDX-License-Identifier: GPL-3.0-or-later
//! "Share with Local Agent" (#1786, RFC-0006): while the user shares a tab,
//! a local MCP client may read it through the socket `suite_context_mcp`
//! serves. Off at every start, read-only, one tab at a time.
//!
//! The socket's threads never touch GTK or the live model: each call asks
//! the main loop for an [`OpenDocument`] and waits for it.

use adw::prelude::*;
use gtk4::{self as gtk, gio, glib};
use libadwaita as adw;
use letters_core::context::{LettersContext, OpenDocument};
use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::mpsc;
use std::time::Duration;
use suite_context_mcp::{Config, Grant, GrantError, Share};

use crate::doc_tab::tab_data_get;

const ACTION: &str = "share-with-agent";

/// How long a call waits for the main loop before it fails closed.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

/// One window's side of sharing.
struct Host {
    tab_view: adw::TabView,
    toasts: adw::ToastOverlay,
    action: gio::SimpleAction,
    /// `$XDG_RUNTIME_DIR`, which places the socket and the portal's files.
    runtime_dir: Option<OsString>,
}

/// The one share there is.
struct Active {
    id: u64,
    share: Share,
    host: Weak<Host>,
    page: adw::TabPage,
    path: PathBuf,
}

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
    static HOSTS: RefCell<Vec<Weak<Host>>> = const { RefCell::new(Vec::new()) };
    static LAST_ID: Cell<u64> = const { Cell::new(0) };
}

fn runtime_dir() -> Option<OsString> {
    std::env::var_os("XDG_RUNTIME_DIR")
}

/// `letters --mcp-relay`: the program an MCP client starts. It copies the
/// client's stdio to the running app's socket, and needs no display.
pub(crate) fn run_relay() -> ! {
    let result = match letters_core::context::socket_path(runtime_dir()) {
        Some(path) => suite_context_mcp::relay(&path, std::io::stdin(), std::io::stdout().lock()),
        None => Err(std::io::Error::other("no document is being shared: XDG_RUNTIME_DIR is not set")),
    };
    // Exiting also ends the thread the relay may leave reading stdin.
    std::process::exit(match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("letters: {e}");
            1
        }
    })
}

/// Add the menu item and `win.share-with-agent` to `window`.
pub(crate) fn install(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    tab_view: &adw::TabView,
    toasts: &adw::ToastOverlay,
    header: &adw::HeaderBar,
) {
    install_in(app, window, tab_view, toasts, header, runtime_dir());
}

/// [`install`], with `$XDG_RUNTIME_DIR` given, so a test can bring its own.
fn install_in(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    tab_view: &adw::TabView,
    toasts: &adw::ToastOverlay,
    header: &adw::HeaderBar,
    runtime_dir: Option<OsString>,
) {
    if let Some(menu) = suite_common::menus::primary_menu(header.upcast_ref()) {
        // Above the other added sections: the Collaborate journey finds its
        // items by their place from the end of the menu.
        let label = suite_common::i18n("Share with _Local Agent");
        menu.insert_section(1, None, &suite_common::menus::section(&[(&label, "win.share-with-agent")]));
    }
    register(window.upcast_ref(), window, tab_view, toasts, runtime_dir);
    app.connect_shutdown(|_| stop());
}

fn register(
    window: &gtk::Widget,
    actions: &impl IsA<gio::ActionMap>,
    tab_view: &adw::TabView,
    toasts: &adw::ToastOverlay,
    runtime_dir: Option<OsString>,
) {
    let action = gio::SimpleAction::new_stateful(ACTION, None, &false.to_variant());
    actions.add_action(&action);
    let host = Rc::new(Host { tab_view: tab_view.clone(), toasts: toasts.clone(), action, runtime_dir });
    HOSTS.with(|hosts| {
        let mut hosts = hosts.borrow_mut();
        hosts.retain(|h| h.strong_count() > 0);
        hosts.push(Rc::downgrade(&host));
    });
    {
        let h = host.clone();
        host.action.connect_change_state(move |_, state| match state.and_then(glib::Variant::get::<bool>) {
            Some(true) => start(&h),
            Some(false) => stop(),
            None => {}
        });
        let h = host.clone();
        tab_view.connect_selected_page_notify(move |_| h.refresh());
        let h = Rc::downgrade(&host);
        tab_view.connect_page_detached(move |_, page, _| stop_if(|a| a.page == *page && Weak::ptr_eq(&a.host, &h)));
        let h = Rc::downgrade(&host);
        // Not `destroy`: that waits for the last reference, which the
        // window's own actions keep.
        window.connect_unrealize(move |_| stop_if(|a| Weak::ptr_eq(&a.host, &h)));
    }
    host.refresh();
}

impl Host {
    /// The selected tab and the file it is backed by.
    fn selected_file(&self) -> Option<(adw::TabPage, PathBuf)> {
        let page = self.tab_view.selected_page()?;
        let path = file_of(&page)?;
        Some((page, path))
    }

    /// Offered for a tab with a file, and whenever there is a share to stop.
    fn refresh(self: &Rc<Self>) {
        let sharing = ACTIVE.with(|a| a.borrow().as_ref().is_some_and(|a| Weak::ptr_eq(&a.host, &Rc::downgrade(self))));
        self.action.set_state(&sharing.to_variant());
        self.action.set_enabled(sharing || self.selected_file().is_some());
    }
}

fn file_of(page: &adw::TabPage) -> Option<PathBuf> {
    let data = tab_data_get(&page.child())?;
    let file = data.0.try_borrow().ok()?.file.clone();
    file
}

fn start(host: &Rc<Host>) {
    stop();
    let (Some((page, path)), Some(socket)) = (host.selected_file(), letters_core::context::socket_path(host.runtime_dir.clone())) else { return };
    let Some(live) = crate::page_container::buffer_of(&page.child()).and_then(|b| crate::live::of(&b)) else { return };
    let id = LAST_ID.with(|last| {
        last.set(last.get() + 1);
        last.get()
    });
    let granted = letters_core::context::grant_path(&path, host.runtime_dir.clone());
    let started = Grant::new(&granted).map_err(refusal).and_then(|grant| {
        let cfg = Config { enabled: true, ..Config::default() };
        Share::start(&socket, cfg, grant, move || {
            LettersContext(move || ask_main_thread(move || read(id), ANSWER_TIMEOUT).flatten())
        })
        .map_err(|e| socket_failure(&e))
    });
    match started {
        Ok(share) => {
            // A document loaded into the tab restarts the edit counter, so
            // an old revision would match the new document.
            live.borrow_mut().on_replaced(move || stop_if(|a| a.id == id));
            ACTIVE.with(|a| *a.borrow_mut() = Some(Active { id, share, host: Rc::downgrade(host), page, path }));
        }
        Err(e) => {
            let message = suite_common::i18n("Could not share with a local agent: %s").replace("%s", &e);
            suite_common::toast_manager::show(&host.toasts, &message);
        }
    }
    host.refresh();
}

/// Why the document cannot be shared, as the end of the toast's sentence.
fn refusal(error: GrantError) -> String {
    use suite_common::i18n;
    // A literal in each call, which is what the template is made from.
    match error {
        GrantError::NotFound => i18n("the file is no longer there"),
        GrantError::Symlink => i18n("the file is reached through a symbolic link"),
        GrantError::NotRegularFile => i18n("the document is not a regular file"),
    }
}

/// The same for the socket. What the system said goes to the log.
fn socket_failure(error: &io::Error) -> String {
    use suite_common::i18n;
    eprintln!("letters: cannot share with a local agent: {error}");
    match error.kind() {
        io::ErrorKind::AddrInUse => i18n("another document is already being shared"),
        _ => i18n("the connection for the agent could not be set up"),
    }
}

/// End the share, if there is one.
fn stop() {
    stop_if(|_| true);
}

fn stop_if(ends: impl FnOnce(&Active) -> bool) {
    let ended = ACTIVE.with(|a| {
        let mut a = a.borrow_mut();
        if a.as_ref().is_some_and(ends) {
            a.take()
        } else {
            None
        }
    });
    let Some(mut ended) = ended else { return };
    ended.share.stop();
    if let Some(host) = ended.host.upgrade() {
        host.refresh();
    }
}

/// `page` was saved: Save As ends its share, and a first save offers one.
pub(crate) fn saved(page: &adw::TabPage) {
    stop_if(|a| a.page == *page && file_of(page).as_ref() != Some(&a.path));
    let hosts: Vec<Rc<Host>> = HOSTS.with(|h| h.borrow().iter().filter_map(Weak::upgrade).collect());
    for host in hosts {
        host.refresh();
    }
}

/// What the shared tab holds now, for the share `id`. Main thread only.
fn read(id: u64) -> Option<OpenDocument> {
    let (page, path) = ACTIVE.with(|a| a.borrow().as_ref().filter(|a| a.id == id).map(|a| (a.page.clone(), a.path.clone())))?;
    if file_of(&page).as_ref() != Some(&path) {
        return None;
    }
    let buf = crate::page_container::buffer_of(&page.child())?;
    let live = crate::live::of(&buf)?;
    let mut live = live.try_borrow_mut().ok()?;
    let selection = buf.selection_bounds().map(|(a, b)| {
        (live.sequence_offset(a.offset().max(0) as usize), live.sequence_offset(b.offset().max(0) as usize))
    });
    let snapshot = live.snapshot();
    Some(OpenDocument { doc: snapshot.doc, path: Some(path), revision: snapshot.revision, dirty: page.needs_attention(), selection })
}

/// Run `ask` on the main loop and wait for its answer; `None` if the loop
/// does not get to it in `timeout`. Never call this on the main thread.
fn ask_main_thread<T: Send + 'static>(ask: impl FnOnce() -> T + Send + 'static, timeout: Duration) -> Option<T> {
    let (answer, answered) = mpsc::sync_channel(1);
    // A source, not `MainContext::invoke`, which runs the closure on the
    // calling thread when no loop owns the context.
    glib::timeout_add_once(Duration::ZERO, move || {
        let _ = answer.send(ask());
    });
    answered.recv_timeout(timeout).ok()
}

#[cfg(test)]
pub(crate) mod tests;
