// SPDX-License-Identifier: GPL-3.0-or-later
//! "Share with Local Agent" (RFC-0006): a user-granted, read-only view of
//! one saved presentation through a local MCP socket.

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

use decks_core::context::{DecksContext, OpenPresentation};
use decks_core::controller::DecksController;

const ACTION: &str = "share-with-agent";
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

struct Host {
    controller: Rc<DecksController>,
    path: Rc<RefCell<Option<String>>>,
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

/// `decks --mcp-relay`: the MCP client's stdio bridge, with no display.
pub(crate) fn run_relay() -> ! {
    let result = match decks_core::context::socket_path(runtime_dir()) {
        Some(path) => suite_context_mcp::relay(&path, std::io::stdin(), std::io::stdout().lock()),
        None => Err(std::io::Error::other(
            "no presentation is being shared: XDG_RUNTIME_DIR is not set",
        )),
    };
    std::process::exit(match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("decks: {e}");
            1
        }
    })
}

pub(crate) fn install(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    controller: &Rc<DecksController>,
    path: &Rc<RefCell<Option<String>>>,
    toasts: &adw::ToastOverlay,
    header: &adw::HeaderBar,
) {
    install_in(app, window, controller, path, toasts, header, runtime_dir());
}

fn install_in(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    controller: &Rc<DecksController>,
    path: &Rc<RefCell<Option<String>>>,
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
        hosts.retain(|host| host.strong_count() > 0);
        hosts.push(Rc::downgrade(&host));
    });
    {
        let h = host.clone();
        action.connect_change_state(move |_, state| {
            match state.and_then(glib::Variant::get::<bool>) {
                Some(true) => start(&h),
                Some(false) => stop_if(|active| Weak::ptr_eq(&active.host, &Rc::downgrade(&h))),
                None => {}
            }
        });
        let h = Rc::downgrade(&host);
        window.connect_unrealize(move |_| {
            stop_if(|active| Weak::ptr_eq(&active.host, &h));
        });
    }
    host.refresh();
    app.connect_shutdown(|_| stop());
}

impl Host {
    fn selected_file(&self) -> Option<PathBuf> {
        self.path.borrow().as_ref().map(PathBuf::from)
    }

    fn refresh(self: &Rc<Self>) {
        let sharing = ACTIVE.with(|active| {
            active
                .borrow()
                .as_ref()
                .is_some_and(|active| Weak::ptr_eq(&active.host, &Rc::downgrade(self)))
        });
        if let Some(action) = self.action.upgrade() {
            action.set_state(&sharing.to_variant());
            action.set_enabled(sharing || self.selected_file().is_some());
        }
    }
}

fn refresh_hosts() {
    let hosts: Vec<Rc<Host>> =
        HOSTS.with(|hosts| hosts.borrow().iter().filter_map(Weak::upgrade).collect());
    for host in hosts {
        host.refresh();
    }
}

pub(crate) fn replaced(controller: &Rc<DecksController>) {
    stop_if(|active| {
        active
            .host
            .upgrade()
            .is_some_and(|host| Rc::ptr_eq(&host.controller, controller))
    });
}

pub(crate) fn saved(controller: &Rc<DecksController>) {
    let changed = ACTIVE.with(|active| {
        active.borrow().as_ref().is_some_and(|active| {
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

fn start(host: &Rc<Host>) {
    stop();
    let Some(path) = host.selected_file() else {
        return;
    };
    let Some(socket) = decks_core::context::socket_path(host.runtime_dir.clone()) else {
        show_failure(host, "the connection for the agent could not be set up");
        refresh_hosts();
        return;
    };
    let id = LAST_ID.with(|last| {
        last.set(last.get() + 1);
        last.get()
    });
    let granted_path = decks_core::context::grant_path(&path, host.runtime_dir.clone());
    let started = Grant::new(&granted_path)
        .map_err(refusal)
        .and_then(|grant| {
            Share::start(
                &socket,
                Config {
                    enabled: true,
                    ..Config::default()
                },
                grant,
                move || {
                    DecksContext(move || {
                        ask_main_thread(move || read(id), ANSWER_TIMEOUT).flatten()
                    })
                },
            )
            .map_err(|error| socket_failure(&error))
        });
    match started {
        Ok(share) => ACTIVE.with(|active| {
            *active.borrow_mut() = Some(Active {
                id,
                share,
                host: Rc::downgrade(host),
                path,
            });
        }),
        Err(error) => show_failure(host, &error),
    }
    refresh_hosts();
}

fn show_failure(host: &Host, detail: &str) {
    let message = suite_common::i18n("Could not share with a local agent: %s")
        .replace("%s", &suite_common::i18n(detail));
    suite_common::toast_manager::show(&host.toasts, &message);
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
    eprintln!("decks: cannot share with a local agent: {error}");
    match error.kind() {
        io::ErrorKind::AddrInUse => i18n("another presentation is already being shared"),
        _ => i18n("the connection for the agent could not be set up"),
    }
}

fn stop() {
    stop_if(|_| true);
}

fn stop_if(ends: impl FnOnce(&Active) -> bool) {
    let ended = ACTIVE.with(|active| {
        let mut active = active.borrow_mut();
        if active.as_ref().is_some_and(ends) {
            active.take()
        } else {
            None
        }
    });
    if let Some(mut ended) = ended {
        ended.share.stop();
    }
    refresh_hosts();
}

fn read(id: u64) -> Option<OpenPresentation> {
    let (host, path) = ACTIVE.with(|active| {
        active
            .borrow()
            .as_ref()
            .filter(|active| active.id == id)
            .map(|active| (active.host.clone(), active.path.clone()))
    })?;
    let host = host.upgrade()?;
    if host.selected_file().as_ref() != Some(&path) {
        return None;
    }
    Some(OpenPresentation::from_controller(&host.controller))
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
    fn menu_shares_until_replacement_or_window_close() {
        gtk_test(|| {
            let app = suite_common::gtk_test::registered_application();
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let runtime_dir = tempfile::tempdir().unwrap();
            let runtime = runtime_dir.path().to_path_buf();
            let path = root.join("first.pptx");
            std::fs::write(&path, b"grant target").unwrap();
            let (mut slide, masters) = {
                let (slides, masters) = decks_core::templates::blank_deck();
                (slides.into_iter().next().unwrap(), masters)
            };
            slide.title = "Live title".into();
            let controller = Rc::new(DecksController::new(vec![slide], masters));
            let path_state = controller.file_path.clone();
            let chrome = suite_common::SuiteWindow::new(&app, "Decks", Vec::new(), Vec::new());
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
            assert!(!action
                .state()
                .and_then(|state| state.get::<bool>())
                .unwrap());
            assert!(!action.is_enabled());

            *path_state.borrow_mut() = Some(path.to_string_lossy().into_owned());
            saved(&controller);
            assert!(action.is_enabled());
            let menu = suite_common::menus::primary_menu(chrome.header_bar.upcast_ref()).unwrap();
            let section = menu.item_link(1, "section").unwrap();
            let menu_action = section
                .item_attribute_value(0, "action", None)
                .and_then(|value| value.get::<String>());
            assert_eq!(menu_action.as_deref(), Some("win.share-with-agent"));

            action.change_state(&true.to_variant());
            let socket = decks_core::context::socket_path(Some(runtime.clone().into())).unwrap();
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
            assert!(response.contains("Live title"), "{response}");

            let replacement = root.join("second.pptx");
            std::fs::write(&replacement, b"new grant target").unwrap();
            *path_state.borrow_mut() = Some(replacement.to_string_lossy().into_owned());
            saved(&controller);
            assert!(!socket.exists(), "Save As revokes the old grant");

            action.change_state(&true.to_variant());
            assert!(socket.exists());
            replaced(&controller);
            assert!(!socket.exists(), "loading a replacement ends the share");

            action.change_state(&true.to_variant());
            assert!(socket.exists());
            chrome.window.present();
            chrome.window.destroy();
            assert!(!socket.exists(), "closing a sharing window ends the share");
            drop(action);
            drop(chrome);
            assert!(host.upgrade().is_none(), "the window releases its host");
        });
    }
}
