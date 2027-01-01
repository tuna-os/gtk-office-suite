// SPDX-License-Identifier: GPL-3.0-or-later
//! "Share with Local Agent" (RFC-0006): a user-granted, read-only view of
//! one saved workbook through a local MCP socket.

use adw::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::mpsc;
use std::time::Duration;
use suite_context_mcp::{Config, Grant, GrantError, Share};
use tables_core::context::{OpenWorkbook, TablesContext};
use tables_core::controller::WorkbookController;

const ACTION: &str = "share-with-agent";
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

struct Host {
    controller: Rc<RefCell<WorkbookController>>,
    path: Rc<RefCell<Option<PathBuf>>>,
    toasts: adw::ToastOverlay,
    action: glib::WeakRef<gio::SimpleAction>,
    runtime_dir: Option<OsString>,
}

struct Active {
    id: u64,
    share: Share,
    host: Weak<Host>,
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

pub(crate) fn run_relay() -> ! {
    let result = match tables_core::context::socket_path(runtime_dir()) {
        Some(path) => suite_context_mcp::relay(&path, std::io::stdin(), std::io::stdout().lock()),
        None => Err(std::io::Error::other(
            "no document is being shared: XDG_RUNTIME_DIR is not set",
        )),
    };
    std::process::exit(match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("tables: {e}");
            1
        }
    })
}

pub(crate) fn install(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    controller: &Rc<RefCell<WorkbookController>>,
    path: &Rc<RefCell<Option<PathBuf>>>,
    toasts: &adw::ToastOverlay,
    header: &adw::HeaderBar,
) {
    install_in(app, window, controller, path, toasts, header, runtime_dir());
}

fn install_in(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    controller: &Rc<RefCell<WorkbookController>>,
    path: &Rc<RefCell<Option<PathBuf>>>,
    toasts: &adw::ToastOverlay,
    header: &adw::HeaderBar,
    runtime_dir: Option<OsString>,
) {
    if let Some(menu) = suite_common::menus::primary_menu(header.upcast_ref()) {
        let label = suite_common::i18n("Share with _Local Agent");
        menu.insert_section(
            1,
            None,
            &suite_common::menus::section(&[(&label, "win.share-with-agent")]),
        );
    }
    let action = gio::SimpleAction::new_stateful(ACTION, None, &false.to_variant());
    window.add_action(&action);
    let host = Rc::new(Host {
        controller: controller.clone(),
        path: path.clone(),
        toasts: toasts.clone(),
        action: action.downgrade(),
        runtime_dir,
    });
    HOSTS.with(|hosts| {
        let mut hosts = hosts.borrow_mut();
        hosts.retain(|h| h.strong_count() > 0);
        hosts.push(Rc::downgrade(&host));
    });
    {
        let h = host.clone();
        action.connect_change_state(move |_, state| {
            match state.and_then(glib::Variant::get::<bool>) {
                Some(true) => start(&h),
                Some(false) => stop_if(|a| Weak::ptr_eq(&a.host, &Rc::downgrade(&h))),
                None => {}
            }
        });
        let h = Rc::downgrade(&host);
        window.connect_unrealize(move |_| stop_if(|a| Weak::ptr_eq(&a.host, &h)));
    }
    host.refresh();
    app.connect_shutdown(|_| stop());
}

impl Host {
    fn selected_file(&self) -> Option<PathBuf> {
        self.path.borrow().clone()
    }

    fn refresh(self: &Rc<Self>) {
        let sharing = ACTIVE.with(|a| {
            a.borrow()
                .as_ref()
                .is_some_and(|a| Weak::ptr_eq(&a.host, &Rc::downgrade(self)))
        });
        if let Some(action) = self.action.upgrade() {
            action.set_state(&sharing.to_variant());
            action.set_enabled(sharing || self.selected_file().is_some());
        }
    }
}

fn refresh_hosts() {
    let hosts: Vec<Rc<Host>> =
        HOSTS.with(|h| h.borrow().iter().filter_map(Weak::upgrade).collect());
    for host in hosts {
        host.refresh();
    }
}

pub(crate) fn path_changed(controller: &Rc<RefCell<WorkbookController>>) {
    let hosts: Vec<Rc<Host>> = HOSTS.with(|hosts| {
        hosts
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|host| Rc::ptr_eq(&host.controller, controller))
            .collect()
    });
    for host in hosts {
        host.refresh();
    }
}

fn start(host: &Rc<Host>) {
    stop();
    let Some(path) = host.selected_file() else {
        return;
    };
    let Some(socket) = tables_core::context::socket_path(host.runtime_dir.clone()) else {
        let message = suite_common::i18n("Could not share with a local agent: %s").replace(
            "%s",
            &suite_common::i18n("the connection for the agent could not be set up"),
        );
        suite_common::toast_manager::show(&host.toasts, &message);
        refresh_hosts();
        return;
    };
    let id = LAST_ID.with(|last| {
        last.set(last.get() + 1);
        last.get()
    });
    let grant_path = tables_core::context::grant_path(&path, host.runtime_dir.clone());
    let started = Grant::new(&grant_path).map_err(refusal).and_then(|grant| {
        Share::start(
            &socket,
            Config {
                enabled: true,
                ..Config::default()
            },
            grant,
            move || {
                TablesContext(move || ask_main_thread(move || read(id), ANSWER_TIMEOUT).flatten())
            },
        )
        .map_err(|e| socket_failure(&e))
    });
    match started {
        Ok(share) => ACTIVE.with(|a| {
            *a.borrow_mut() = Some(Active {
                id,
                share,
                host: Rc::downgrade(host),
                path,
            });
        }),
        Err(e) => {
            let message =
                suite_common::i18n("Could not share with a local agent: %s").replace("%s", &e);
            suite_common::toast_manager::show(&host.toasts, &message);
        }
    }
    refresh_hosts();
}

fn refusal(error: GrantError) -> String {
    use suite_common::i18n;
    match error {
        GrantError::NotFound => i18n("the file is no longer there"),
        GrantError::Symlink => i18n("the file is reached through a symbolic link"),
        GrantError::NotRegularFile => i18n("the document is not a regular file"),
    }
}

fn socket_failure(error: &io::Error) -> String {
    use suite_common::i18n;
    eprintln!("tables: cannot share with a local agent: {error}");
    match error.kind() {
        io::ErrorKind::AddrInUse => i18n("another document is already being shared"),
        _ => i18n("the connection for the agent could not be set up"),
    }
}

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
    refresh_hosts();
}

pub(crate) fn replaced(controller: &Rc<RefCell<WorkbookController>>) {
    stop_if(|active| {
        active
            .host
            .upgrade()
            .is_some_and(|host| Rc::ptr_eq(&host.controller, controller))
    });
}

pub(crate) fn saved(controller: &Rc<RefCell<WorkbookController>>) {
    let changed = ACTIVE.with(|a| {
        a.borrow().as_ref().is_some_and(|active| {
            active.host.upgrade().is_some_and(|host| {
                Rc::ptr_eq(&host.controller, controller)
                    && host.selected_file().as_ref() != Some(&active.path)
            })
        })
    });
    if changed {
        stop();
    } else {
        refresh_hosts();
    }
}

fn read(id: u64) -> Option<OpenWorkbook> {
    let (host, path) = ACTIVE.with(|a| {
        a.borrow()
            .as_ref()
            .filter(|a| a.id == id)
            .map(|a| (a.host.clone(), a.path.clone()))
    })?;
    let host = host.upgrade()?;
    if host.selected_file().as_ref() != Some(&path) {
        return None;
    }
    let controller = host.controller.try_borrow().ok()?;
    Some(OpenWorkbook::from_controller(&controller, Some(path)))
}

fn ask_main_thread<T: Send + 'static>(
    ask: impl FnOnce() -> T + Send + 'static,
    timeout: Duration,
) -> Option<T> {
    let (answer, answered) = mpsc::sync_channel(1);
    glib::timeout_add_once(Duration::ZERO, move || {
        let _ = answer.send(ask());
    });
    answered.recv_timeout(timeout).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk4::prelude::*;
    use suite_common::gtk_test::run as gtk_test;

    #[test]
    fn the_menu_switch_shares_the_live_workbook_until_revoked() {
        gtk_test(|| {
            let app = suite_common::gtk_test::registered_application();
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let runtime_dir = tempfile::tempdir().unwrap();
            let runtime = runtime_dir.path().to_path_buf();
            let path = root.join("budget.xlsx");
            std::fs::write(&path, b"grant target").unwrap();
            let controller = Rc::new(RefCell::new(WorkbookController::new(3, 3).unwrap()));
            controller.borrow_mut().edit_cell(0, 0, "live value");
            let path_state = Rc::new(RefCell::new(None));
            let chrome = suite_common::SuiteWindow::new(&app, "Tables", Vec::new(), Vec::new());
            let toast = adw::ToastOverlay::new();
            install_in(
                &app,
                &chrome.window,
                &controller,
                &path_state,
                &toast,
                &chrome.header_bar,
                Some(runtime.clone().into()),
            );
            let host = HOSTS.with(|hosts| hosts.borrow().last().unwrap().clone());
            let action = chrome
                .window
                .lookup_action(ACTION)
                .and_downcast::<gio::SimpleAction>()
                .unwrap();
            assert!(!action.state().and_then(|s| s.get::<bool>()).unwrap());
            assert!(!action.is_enabled());
            *path_state.borrow_mut() = Some(path.clone());
            path_changed(&controller);
            assert!(action.is_enabled());
            let menu = suite_common::menus::primary_menu(chrome.header_bar.upcast_ref()).unwrap();
            let section = menu.item_link(1, "section").unwrap();
            let menu_action = section
                .item_attribute_value(0, "action", None)
                .and_then(|v| v.get::<String>());
            assert_eq!(menu_action.as_deref(), Some("win.share-with-agent"));

            action.change_state(&true.to_variant());
            let socket = tables_core::context::socket_path(Some(runtime.into())).unwrap();
            assert!(socket.exists());
            let request = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"office_get_context\"}}\n";
            let client_socket = socket.clone();
            let client = std::thread::spawn(move || {
                let mut out = Vec::new();
                suite_context_mcp::relay(&client_socket, std::io::Cursor::new(request), &mut out)
                    .unwrap();
                String::from_utf8(out).unwrap()
            });
            while !client.is_finished() {
                glib::MainContext::default().iteration(false);
            }
            let response = client.join().unwrap();
            assert!(response.contains("live value"), "{response}");

            saved(&controller);
            assert!(
                socket.exists(),
                "saving to the granted path keeps the share"
            );
            let other_path = root.join("renamed.xlsx");
            std::fs::write(&other_path, b"new grant target").unwrap();
            *path_state.borrow_mut() = Some(other_path);
            saved(&controller);
            assert!(!socket.exists(), "Save As revokes the old grant");

            action.change_state(&true.to_variant());
            assert!(socket.exists());
            replaced(&controller);
            assert!(
                !socket.exists(),
                "loading a replacement workbook ends the share"
            );
            action.change_state(&false.to_variant());
            assert!(!socket.exists());
            chrome.window.destroy();
            drop(action);
            drop(chrome);
            assert!(
                host.upgrade().is_none(),
                "closing the window releases its workbook host"
            );
        });
    }
}
