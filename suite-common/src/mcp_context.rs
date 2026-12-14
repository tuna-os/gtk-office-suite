// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared GTK wiring for the opt-in local MCP document-context adapter (#1786).
//!
//! Keeps `suite-context-mcp` GTK-free and isolated from the app's main thread:
//! - Disabled by default (`org.tunaos.suite` key `mcp-context-enabled = false`).
//! - `--mcp-stdio` refuses before reading stdin unless enabled in Preferences.
//! - Sharing requires an explicit user action (`app.share-mcp-context`) on a
//!   saved regular file (`GrantSlot::share`); closing, switching, or revoking
//!   fails closed (`selection_revoked` / `document_not_open`).
//! - Reads live document context on the GTK main thread via `glib::MainContext::invoke`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use adw::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use suite_context_mcp::{
    serve_with_slot, Config, ContextSource, DocumentContext, GrantError, GrantSlot,
};

use crate::{i18n, make_preferences_group, toast_manager};

/// Shared GSettings schema holding the opt-in toggle across all suite apps.
pub const SUITE_SCHEMA: &str = "org.tunaos.suite";
/// Boolean GSettings key; defaults to `false`.
pub const ENABLED_KEY: &str = "mcp-context-enabled";

static MCP_STDIO_REQUESTED: AtomicBool = AtomicBool::new(false);
static STDIO_STARTED: AtomicBool = AtomicBool::new(false);
static NEXT_SOURCE_ID: AtomicU64 = AtomicU64::new(1);

type LiveReader = Rc<dyn Fn() -> Option<DocumentContext>>;

thread_local! {
    static LIVE_READERS: RefCell<HashMap<u64, LiveReader>> = RefCell::new(HashMap::new());
}

/// True when `--mcp-stdio` was passed on the command line.
pub fn cli_requested() -> bool {
    std::env::args_os().any(|a| a == "--mcp-stdio")
}

/// True when the user enabled local MCP document context in Preferences.
pub fn is_enabled() -> bool {
    gio::Settings::new(SUITE_SCHEMA).boolean(ENABLED_KEY)
}

/// Preferences group for enabling or disabling the local stdio MCP context adapter.
pub fn preferences_group() -> adw::PreferencesGroup {
    let settings = gio::Settings::new(SUITE_SCHEMA);
    let group = make_preferences_group(
        &i18n("Local AI Assistant"),
        &i18n("Read-only access to the single document you explicitly share"),
    );
    let row = adw::SwitchRow::builder()
        .title(i18n("Local document context (MCP)"))
        .subtitle(i18n("Off by default. Lets a local assistant started with --mcp-stdio read only the document you share."))
        .active(settings.boolean(ENABLED_KEY))
        .build();
    let s = settings.clone();
    row.connect_active_notify(move |r| {
        s.set_boolean(ENABLED_KEY, r.is_active())
            .unwrap_or_else(|e| eprintln!("GSettings write failed: {e}"));
    });
    group.add(&row);
    group
}

/// Register the `--mcp-stdio` GApplication option and enforce disabled-by-default.
pub fn register_option(app: &adw::Application) {
    app.add_main_option(
        "mcp-stdio",
        glib::Char::from(0u8),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        &i18n("Serve read-only MCP document context over stdio when enabled in Preferences"),
        None,
    );
    app.connect_handle_local_options(|app, options| {
        if !options.contains("mcp-stdio") {
            return std::ops::ControlFlow::Continue(());
        }
        if !is_enabled() {
            // Confirm `suite_context_mcp` refuses before reading a single byte.
            let _ = serve_with_slot(
                || false,
                &Config::default(),
                &GrantSlot::new(),
                &|| None,
                std::io::empty(),
                std::io::sink(),
            );
            eprintln!(
                "{}: local MCP document context is disabled in Preferences",
                app.application_id().unwrap_or_default()
            );
            return std::ops::ControlFlow::Break(glib::ExitCode::FAILURE);
        }
        MCP_STDIO_REQUESTED.store(true, Ordering::SeqCst);
        std::ops::ControlFlow::Continue(())
    });
}

struct BridgeSource {
    id: u64,
}

impl ContextSource for BridgeSource {
    fn current(&self) -> Option<DocumentContext> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let id = self.id;
        glib::MainContext::default().invoke(move || {
            let reader = LIVE_READERS.with(|map| map.borrow().get(&id).cloned());
            let doc = reader.and_then(|f| f());
            let _ = tx.send(doc);
        });
        rx.recv_timeout(std::time::Duration::from_secs(5)).ok().flatten()
    }
}

/// Handle returned by [`attach`] so tab switches and document opens revoke stale grants.
#[derive(Clone)]
pub struct McpHandle {
    slot: GrantSlot,
    revoke_action: gio::SimpleAction,
}

impl McpHandle {
    /// Revoke the active grant if the open document changed or closed.
    pub fn sync_open_path(&self, open_path: Option<&Path>) {
        let Some(active) = self.slot.active_path() else {
            return;
        };
        let matches = open_path
            .and_then(|p| std::fs::canonicalize(p).ok())
            .is_some_and(|p| p == active);
        if !matches {
            self.slot.revoke();
            self.revoke_action.set_enabled(false);
        }
    }
}

fn spawn_stdio_if_requested(id: u64, enabled: Arc<AtomicBool>, slot: GrantSlot) {
    if !MCP_STDIO_REQUESTED.load(Ordering::SeqCst) {
        return;
    }
    if STDIO_STARTED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    std::thread::spawn(move || {
        let cfg = Config { enabled: true, ..Config::default() };
        let src = BridgeSource { id };
        let stdin = std::io::stdin();
        let stdout = std::io::stdout();
        if let Err(e) = serve_with_slot(
            || enabled.load(Ordering::SeqCst),
            &cfg,
            &slot,
            &src,
            stdin.lock(),
            stdout,
        ) {
            eprintln!("mcp-stdio stopped: {e:?}");
        }
    });
}

fn share_error_message(err: GrantError) -> String {
    match err {
        GrantError::Symlink => i18n("Refused: symbolic links cannot be shared with a local agent"),
        GrantError::NotRegularFile | GrantError::NotFound => {
            i18n("Refused: only a saved regular file can be shared")
        }
    }
}

/// Wire Share/Stop Sharing menu items, actions, revocation hooks, and optional stdio server.
pub fn attach(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    header: &adw::HeaderBar,
    toast_overlay: &adw::ToastOverlay,
    read_live: LiveReader,
) -> McpHandle {
    let id = NEXT_SOURCE_ID.fetch_add(1, Ordering::SeqCst);
    LIVE_READERS.with(|map| {
        map.borrow_mut().insert(id, read_live.clone());
    });

    let slot = GrantSlot::new();
    let settings = gio::Settings::new(SUITE_SCHEMA);
    let enabled = Arc::new(AtomicBool::new(settings.boolean(ENABLED_KEY)));

    if let Some(menu) = crate::menus::primary_menu(header.upcast_ref()) {
        let pos = (menu.n_items() - 1).max(0);
        menu.insert_section(
            pos,
            None,
            &crate::menus::section(&[
                (&i18n("Share Context With _Local Agent"), "app.share-mcp-context"),
                (&i18n("Stop _Sharing Context"), "app.revoke-mcp-context"),
            ]),
        );
    }

    let revoke_act = gio::SimpleAction::new("revoke-mcp-context", None);
    revoke_act.set_enabled(false);
    {
        let slot = slot.clone();
        let overlay = toast_overlay.clone();
        let revoke = revoke_act.clone();
        revoke_act.connect_activate(move |_, _| {
            slot.revoke();
            revoke.set_enabled(false);
            toast_manager::show(&overlay, &i18n("Stopped sharing document context"));
        });
    }
    app.add_action(&revoke_act);

    let share_act = gio::SimpleAction::new("share-mcp-context", None);
    {
        let slot = slot.clone();
        let enabled = enabled.clone();
        let overlay = toast_overlay.clone();
        let revoke = revoke_act.clone();
        let read_live = read_live.clone();
        share_act.connect_activate(move |_, _| {
            if !enabled.load(Ordering::SeqCst) {
                toast_manager::show(&overlay, &i18n("Enable Local document context (MCP) in Preferences first"));
                return;
            }
            let Some(path) = read_live().and_then(|doc| doc.path) else {
                toast_manager::show(&overlay, &i18n("Save the document before sharing its context"));
                return;
            };
            match slot.share(&path) {
                Ok(_) => {
                    revoke.set_enabled(true);
                    toast_manager::show(&overlay, &i18n("Sharing document context with local agent"));
                }
                Err(e) => {
                    toast_manager::show(&overlay, &share_error_message(e));
                }
            }
        });
    }
    app.add_action(&share_act);

    crate::actions::register_labels(&[
        ("app.share-mcp-context", &i18n("Share Context With Local Agent")),
        ("app.revoke-mcp-context", &i18n("Stop Sharing Context")),
    ]);

    {
        let enabled = enabled.clone();
        let slot = slot.clone();
        let revoke = revoke_act.clone();
        settings.connect_changed(Some(ENABLED_KEY), move |s, _| {
            let on = s.boolean(ENABLED_KEY);
            enabled.store(on, Ordering::SeqCst);
            if !on {
                slot.revoke();
                revoke.set_enabled(false);
            }
        });
    }

    {
        let slot = slot.clone();
        let _keep_settings = settings;
        window.connect_destroy(move |_| {
            let _ = &_keep_settings;
            slot.revoke();
            LIVE_READERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
        });
    }

    spawn_stdio_if_requested(id, enabled, slot.clone());

    McpHandle {
        slot,
        revoke_action: revoke_act,
    }
}
