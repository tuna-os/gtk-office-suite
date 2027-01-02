use gtk4::prelude::*;
use gtk4::gio;
use std::cell::RefCell;
use std::rc::Rc;
mod window;
mod context_share;
mod persistence;
mod export;
mod export_ui;
mod call_ui;
mod file_pick;
mod loss_ui;
mod canvas;
mod text_render;
mod format_inspector;
mod chart_inspector;
mod insert_bar;
mod layout_picker;
mod master_view;
mod template_chooser;
mod notes_pane;
mod page_fields_inspector;
mod presenter_window;
mod canvas_area;
mod canvas_input;
mod canvas_keys;
mod text_editor;
mod sidebar;
mod slide_actions;
mod toolbar;
mod transition;
mod markdown;
mod preferences;

fn main() {
    if std::env::args_os().nth(1).is_some_and(|a| a == "--mcp-relay") {
        context_share::run_relay();
    }
    let suite = suite_common::SuiteApp::new("org.tunaos.decks");

    // Shell search (INTEGRATION-PLAN B1); path matches the ini in flatpak/.
    suite_common::shell_search::export(
        &suite.app,
        gio::Settings::new("org.tunaos.decks"),
        "/org/tunaos/decks/SearchProvider",
        "org.tunaos.decks",
    );

    // First-run welcome (INTEGRATION-PLAN C5): once for the whole suite.
    suite_common::welcome::install(&suite.app, suite_common::welcome::SuiteApp::Decks);

    // Headless `--export-pdf <out>` (docs/EXPORT-PARITY-SPEC.md item 1): a
    // real GApplication option, so `--help` documents it. Export implies the
    // test-only actions, the same ones the render lab uses; connect_open
    // schedules the export once the window settles.
    suite.app.add_main_option(
        suite_common::render_dump::EXPORT_PDF_FLAG,
        gtk4::glib::Char::from(0u8),
        gtk4::glib::OptionFlags::NONE,
        gtk4::glib::OptionArg::Filename,
        "Export the opened presentation to PDF with no dialogs and quit",
        Some("OUT"),
    );
    suite.app.connect_handle_local_options(|_, options| {
        match suite_common::render_dump::export_pdf_path(options) {
            Ok(Some(out)) => {
                std::env::set_var("GTK_OFFICE_TEST_MODE", "1");
                std::env::set_var(suite_common::render_dump::EXPORT_PDF_ENV, &out);
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("decks: {e}");
                return std::ops::ControlFlow::Break(gtk4::glib::ExitCode::FAILURE);
            }
        }
        std::ops::ControlFlow::Continue(())
    });
    // Ctrl+? opens the same list as the main menu's Keyboard Shortcuts:
    // the action registry's, which docs/ACCESSIBILITY.md is checked
    // against. A hand-written list here had drifted from it.
    let act_shortcuts = gtk4::gio::SimpleAction::new("show-shortcuts", None);
    let app = suite.app.downgrade();
    act_shortcuts.connect_activate(move |_, _| {
        if let Some(app) = app.upgrade() {
            suite_common::show_shortcuts_from_registry(&app);
        }
    });
    suite.app.add_action(&act_shortcuts);
    suite.app.set_accels_for_action("app.show-shortcuts", &["<Primary>question"]);
    let act_prefs = gtk4::gio::SimpleAction::new("preferences", None);
    let app_for_prefs = suite.app.clone();
    act_prefs.connect_activate(move |_, _| {
        let settings = gio::Settings::new("org.tunaos.decks");
        let prefs_win = preferences::DecksPreferences::new(&settings);
        libadwaita::prelude::AdwDialogExt::present(&prefs_win.window, app_for_prefs.active_window().as_ref());
    });
    suite.app.add_action(&act_prefs);
    suite.app.set_accels_for_action("app.preferences", &["<Control>comma"]);

    // One window per deck (#1422): a crash with two decks open brings both
    // back, and a file opened from the file manager no longer replaces the
    // one already open.
    suite_common::open_documents::install(&suite.app, persistence::autosave_state_dir());
    let windows: Windows = Rc::new(RefCell::new(Vec::new()));
    let ws = windows.clone();
    suite.app.connect_activate(move |app| {
        if let Some(active) = app.active_window() {
            active.present();
        } else {
            restore(app, &ws);
            if ws.borrow().is_empty() {
                new_window(app, &ws).present();
            }
        }
        if std::env::var_os(suite_common::render_dump::EXPORT_PDF_ENV).is_some() {
            eprintln!("decks: --export-pdf needs an input file to export");
            app.quit();
        }
    });

    // "New …" from the desktop file (#2837) reaches `app.new`, which comes
    // here: one window per deck, so a new deck is a window of its own,
    // never the one in front cleared. An untouched new deck already open
    // is shown instead of a second, which is also what a cold
    // `--new-document` finds once `activate` has made the first window.
    let ws = windows.clone();
    let new_win = gio::SimpleAction::new("new-window", None);
    let app_weak = suite.app.downgrade();
    new_win.connect_activate(move |_, _| {
        let Some(app) = app_weak.upgrade() else { return };
        if ws.borrow().is_empty() {
            app.activate();
        }
        let pristine = ws.borrow().iter().rev().find(|w| w.is_pristine()).cloned();
        match pristine {
            Some(win) => win.present(),
            None => new_window(&app, &ws).present(),
        }
    });
    suite.app.add_action(&new_win);

    // CLI / file-manager launches: `decks talk.pptx` opens the file, in the
    // window in front if that one is an untouched new deck and in a new
    // window otherwise.
    let ws = windows.clone();
    suite.app.connect_open(move |app, files, _hint| {
        if ws.borrow().is_empty() {
            suite_common::open_documents::discard(&persistence::autosave_state_dir());
        }
        let mut reuse = app.active_window().and_then(|active| {
            ws.borrow().iter().find(|w| w.window.upcast_ref::<gtk4::Window>() == &active && w.is_pristine()).cloned()
        });
        for file in files {
            let win = reuse.take().unwrap_or_else(|| new_window(app, &ws));
            win.present();
            // A remote location is staged to a local copy (RFC-0003).
            let path = match suite_common::locations::open_location(file) {
                Ok(path) => path,
                Err(e) => {
                    suite_common::show_error_dialog(Some(&win.window), &suite_common::i18n("Could Not Open File"), &e);
                    continue;
                }
            };
            let path_str = path.to_string_lossy().to_string();
            if let Err(e) = win.open_path(&path_str) {
                // stderr is not a user interface: launched from a file
                // manager or a Flatpak, an unreadable file used to open an
                // empty window with no explanation at all (#447).
                let name = path.file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| path_str.clone());
                suite_common::show_error_dialog(
                    Some(&win.window),
                    &suite_common::i18n("Could Not Open File"),
                    &format!("{name}\n\n{e}"),
                );
            }
        }
        suite_common::render_dump::schedule(app);
        if std::env::var_os(suite_common::render_dump::EXPORT_PDF_ENV).is_some() {
            suite_common::render_dump::schedule_export(app);
        }
    });
    suite.run();
}

type Windows = Rc<RefCell<Vec<Rc<window::DecksWindow>>>>;

/// Bring back what a logout or a crash took, each document in a window of
/// its own: unsaved work from its snapshots, the other open files from disk,
/// each at the place it was left.
fn restore(app: &libadwaita::Application, windows: &Windows) {
    let state_dir = persistence::autosave_state_dir();
    let documents = suite_common::open_documents::take(&state_dir);
    let mut restored: Vec<(String, Rc<window::DecksWindow>)> = Vec::new();
    // The bound stops a snapshot that recovers but cannot be cleared from
    // being offered again and again.
    for _ in 0..suite_common::autosave::find_orphaned_snapshots(&state_dir).len() {
        let win = new_window(app, windows);
        let Some(doc_id) = win.recover_from_snapshot() else {
            win.window.destroy();
            break;
        };
        win.present();
        restored.push((doc_id, win));
    }
    let mut front = None;
    for document in documents {
        let win = match restored.iter().find(|(id, _)| *id == document.doc_id) {
            Some((_, win)) => win.clone(),
            None => {
                let Some(path) = document.path else { continue };
                let win = new_window(app, windows);
                if let Err(e) = win.open_path(&path.to_string_lossy()) {
                    // Nobody asked for this file just now, so no dialog.
                    eprintln!("decks: could not reopen {}: {e}", path.display());
                    win.window.destroy();
                    continue;
                }
                win.present();
                win
            }
        };
        win.go_to(&document.place);
        if document.active {
            front = Some(win);
        }
    }
    if let Some(win) = front {
        win.present();
    }
}

/// A new deck window. The application's document actions (`app.save-file`
/// and the rest) act on whichever window is active, and the window is
/// forgotten once it closes.
fn new_window(app: &libadwaita::Application, windows: &Windows) -> Rc<window::DecksWindow> {
    let registration = suite_common::window_actions::begin(app);
    let win = Rc::new(window::DecksWindow::new(app));
    registration.finish(app, &win.window);
    let weak = Rc::downgrade(windows);
    let closing = win.window.clone();
    win.window.connect_destroy(move |_| {
        if let Some(windows) = weak.upgrade() {
            windows.borrow_mut().retain(|w| w.window != closing);
        }
    });
    windows.borrow_mut().push(win.clone());
    win
}
