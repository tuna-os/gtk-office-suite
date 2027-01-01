use libadwaita as adw;
use adw::prelude::AdwDialogExt;
use gtk4::{gio, prelude::*};
mod bridge;
mod mail_ui;
mod context_share;
mod window;
mod doc_tab;
mod dialogs;
mod actions;
mod engine;
mod preferences;
mod page_container;
mod page_view;
mod page_edit;
mod insert;
mod live;
mod ruler;
mod spell;
mod idle;
mod printing;
mod style_picker;
mod outline;
mod thumbnails;
mod focus_mode;
mod chips_ui;
mod review_ui;
mod comments_ui;
mod link_ui;
mod toc_ui;
mod theme_ui;
// Live collaboration (RFC-0005 P5), feature `collab`, off by default.
#[cfg(feature = "collab")]
mod collab_actions;
#[cfg(feature = "collab")]
mod collab_dialogs;
#[cfg(feature = "collab")]
mod collab_logic;
#[cfg(feature = "collab")]
mod collab_session;
#[cfg(feature = "collab")]
mod collab_status;

fn main() {
    // Before any GTK or application setup: an MCP client's relay (RFC-0006).
    if std::env::args_os().nth(1).is_some_and(|a| a == "--mcp-relay") {
        context_share::run_relay();
    }
    let suite = suite_common::SuiteApp::new("org.tunaos.letters");

    // Headless `--export-pdf <out>` (docs/EXPORT-PARITY-SPEC.md item 1): a
    // real GApplication option, so `--help` documents it. Export implies the
    // test-only actions, the same ones the render lab uses; connect_open
    // schedules the export once the window settles.
    suite.app.add_main_option(
        suite_common::render_dump::EXPORT_PDF_FLAG,
        gtk4::glib::Char::from(0u8),
        gtk4::glib::OptionFlags::NONE,
        gtk4::glib::OptionArg::Filename,
        "Export the opened document to PDF with no dialogs and quit",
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
                eprintln!("letters: {e}");
                return std::ops::ControlFlow::Break(gtk4::glib::ExitCode::FAILURE);
            }
        }
        std::ops::ControlFlow::Continue(())
    });

    // Store settings so we can pass to preferences
    let settings = gio::Settings::new("org.tunaos.letters");

    // Shell search (INTEGRATION-PLAN B1): answer GNOME Shell's search provider
    // calls from the recent-files list. The object path matches the
    // `ObjectPath=` in flatpak/org.tunaos.letters.search-provider.ini.
    suite_common::shell_search::export(&suite.app, settings.clone(), "/org/tunaos/letters/SearchProvider", "org.tunaos.letters");

    // First-run welcome (INTEGRATION-PLAN C5): once for the whole suite.
    suite_common::welcome::install(&suite.app, suite_common::welcome::SuiteApp::Letters);

    // The desktop's address book for the "@" person chips (INTEGRATION-PLAN
    // A7), read in the background once the first window is up.
    suite_common::contacts::install(&suite.app);

    // Register the "show-preferences" action
    let s = settings.clone();
    let app_weak = suite.app.downgrade();
    let act_prefs = gtk4::gio::SimpleAction::new("show-preferences", None);
    act_prefs.connect_activate(move |_, _| {
        let prefs_win = preferences::LettersPreferences::new(&s);
        if let Some(app) = app_weak.upgrade() {
            prefs_win.window.present(app.active_window().as_ref());
        } else {
            prefs_win.window.present(Option::<&gtk4::Window>::None);
        }
    });
    suite.app.add_action(&act_prefs);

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

    suite_common::open_documents::install(&suite.app, doc_tab::autosave_state_dir());

    let win_store: std::rc::Rc<std::cell::RefCell<Option<window::LettersWindow>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));

    let s = settings.clone();
    let ws = win_store.clone();
    suite.app.connect_activate(move |gtk_app| {
        let mut store = ws.borrow_mut();
        if store.is_none() {
            let win = window::LettersWindow::new(gtk_app, s.clone());
            win.restore();
            *store = Some(win);
        }
        store.as_ref().unwrap().present();
        if std::env::var_os(suite_common::render_dump::EXPORT_PDF_ENV).is_some() {
            eprintln!("letters: --export-pdf needs an input file to export");
            gtk_app.quit();
        }
    });

    // CLI / file-manager launches: `letters doc.md` opens each file in a tab.
    let s = settings.clone();
    let ws = win_store.clone();
    suite.app.connect_open(move |gtk_app, files, _hint| {
        {
            let mut store = ws.borrow_mut();
            if store.is_none() {
                suite_common::open_documents::discard(&doc_tab::autosave_state_dir());
                *store = Some(window::LettersWindow::new(gtk_app, s.clone()));
            }
        }
        let store = ws.borrow();
        let win = store.as_ref().unwrap();
        for file in files {
            // A remote location is staged to a local copy (RFC-0003).
            match suite_common::locations::open_location(file) {
                Ok(path) => win.open_path(&path.to_string_lossy()),
                Err(e) => suite_common::show_error_dialog(
                    Some(&win.window),
                    &suite_common::i18n("Could Not Open File"),
                    &e,
                ),
            }
        }
        win.present();
        suite_common::render_dump::schedule(gtk_app);
        if std::env::var_os(suite_common::render_dump::EXPORT_PDF_ENV).is_some() {
            suite_common::render_dump::schedule_export(gtk_app);
        }
    });
    suite.run();
}

// ─── Dead-module drift guard (tuna-os/gtk-office-suite#196) ─────────────────
// letters/src/export.rs was never declared as a module, so its 14 #[cfg(test)]
// tests silently never compiled and provided zero coverage. This guard fails
// CI if any new src/*.rs file is added without a matching `mod <name>;`
// declaration in this file, so dead files can no longer accumulate silently.
#[cfg(test)]
mod dead_module_guard {
    use std::collections::HashSet;
    use std::path::Path;

    #[test]
    fn every_src_rs_file_is_declared_as_a_module() {
        // Modules known to be dead but not yet removed. export.rs duplicates
        // engine.rs's compiled Typst/PDF export (issue #196); it is
        // allowlisted pending the maintainer's wire-or-delete decision so this
        // guard still catches any NEW undeclared module.
        const KNOWN_UNDECLARED: &[&str] = &["export"];

        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let declared: HashSet<String> = include_str!("main.rs")
            .lines()
            .filter_map(|line| line.trim().strip_prefix("mod "))
            .filter_map(|rest| rest.split_whitespace().next())
            .map(|name| name.trim_end_matches(';').to_string())
            .collect();

        let undeclared: Vec<String> = std::fs::read_dir(&src_dir)
            .expect("letters/src should be readable")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
            .filter_map(|path| {
                let stem = path.file_stem()?.to_string_lossy().into_owned();
                if stem == "main" || declared.contains(&stem) || KNOWN_UNDECLARED.contains(&stem.as_str()) {
                    None
                } else {
                    Some(stem)
                }
            })
            .collect();

        assert!(
            undeclared.is_empty(),
            "letters/src/*.rs files without a `mod <name>;` declaration in main.rs: {undeclared:?}. \
             Add the module declaration (wiring the code into the build) or delete the dead file."
        );
    }
}
