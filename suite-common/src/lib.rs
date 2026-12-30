// SPDX-License-Identifier: GPL-3.0-or-later
//
// suite-common — Shared chrome for the hanthor Rust office suite.
// Provides GNOME-compliant window chrome, toolbar, menus, and application plumbing.
//
// Architecture:
//   SuiteApp          — wraps adw::Application with common Gio actions, shortcuts, dark mode
//   SuiteWindow       — helper to assemble AdwApplicationWindow + ToolbarView + HeaderBar
//   SuiteToolbar      — responsive formatting toolbar (primary/extended/more pattern)
//   FileDialogHelper  — shared open/save/export file dialogs with office format filters
//   ToastManager      — toast notification system for save/error feedback

pub mod charts;
pub mod crash_report;
pub mod file_dialogs;
pub mod locations;
pub mod autosave_notice;
pub mod gtk_test;
pub mod toast_manager;
pub mod render_dump;
pub mod dialogs;
pub mod file_drop;
pub use file_drop::open_files_on_drop;
pub mod popover;
pub mod window_actions;
pub mod icons;
pub mod about;
pub mod mail;
pub mod chat_share;
pub mod shell_search;
pub mod welcome;
pub mod contacts;
pub mod online_accounts;
pub mod page_setup;
pub mod menus;
pub mod recent_files;
pub mod new_document;
pub mod notification_portal;
pub mod print_file;
pub use recent_files::{clear_recent_files, get_recent_files, push_recent_file};
pub use suite_common_core::{actions, palette, perf_budget, format, undo, events, string_pool, units, props, style, search, print, atomic_save, autosave, interop, carry, recent, templates, session, report};

pub use file_dialogs::FileDialogHelper;
pub use toast_manager::ToastManager;
pub use dialogs::{confirm_discarding, show_error_dialog};

// The crate is named `libadwaita` in Cargo.toml; imported as `adw` for conciseness.
use libadwaita as adw;
use adw::prelude::*;
use gtk4::{self as gtk, gio, glib};
use std::cell::Cell;

// ---------------------------------------------------------------------------
// SuiteApp — application-level scaffolding
// ---------------------------------------------------------------------------

/// Wraps an `adw::Application` and registers common keyboard shortcuts,
/// the common action namespace, and a dark-mode manager.
pub struct SuiteApp {
    pub app: adw::Application,
}

/// Translate a user-facing string through gettext. All new UI strings
/// go through this; `scripts/update-pot.sh` extracts them.
pub fn i18n(s: &str) -> String {
    gettextrs::gettext(s)
}

/// Translate a countable user-facing string. Languages differ in how many
/// plural forms they have and where the boundaries fall, so the count must
/// reach gettext rather than being decided here with an `if n == 1`.
pub fn ni18n(singular: &str, plural: &str, n: u64) -> String {
    gettextrs::ngettext(singular, plural, n as u32)
}

/// Initialize gettext for the suite. Called once from SuiteApp::new.
/// Locale files install to <prefix>/share/locale (Flatpak: /app).
fn init_i18n() {
    use gettextrs::{bind_textdomain_codeset, bindtextdomain, setlocale, textdomain, LocaleCategory};
    // SAFETY: setlocale is safe in single-threaded startup; gettext-rs 0.8 marks it unsafe.
    unsafe { setlocale(LocaleCategory::LcAll, ""); }
    let dir = if std::path::Path::new("/app/share/locale").exists() {
        "/app/share/locale"
    } else {
        "/usr/share/locale"
    };
    let _ = bindtextdomain("gtk-office-suite", dir);
    let _ = bind_textdomain_codeset("gtk-office-suite", "UTF-8");
    let _ = textdomain("gtk-office-suite");
}

impl SuiteApp {
    /// Create a new SuiteApp with the given application id.
    /// Registers standard actions: new, open, save, save-as, preferences,
    /// about, keyboard-shortcuts, toggle-dark-mode, quit.
    pub fn new(app_id: &str) -> Self {
        crash_report::install();
        init_i18n();
        // Apps open documents from the CLI / file manager ("Open with…").
        let mut flags = gio::ApplicationFlags::HANDLES_OPEN;
        // Test-only: the GUI harness runs two instances of one app on one
        // session bus (so one AT-SPI tree) to test live collaboration. A
        // unique application would forward the second process to the first
        // and exit. Both variables have to be set, so GTK_OFFICE_TEST_MODE
        // alone, which other test-only code already reads, changes nothing.
        if std::env::var_os("GTK_OFFICE_TEST_MODE").is_some()
            && std::env::var_os("GTK_OFFICE_NON_UNIQUE").is_some()
        {
            flags |= gio::ApplicationFlags::NON_UNIQUE;
        }
        let app = adw::Application::builder()
            .application_id(app_id)
            .flags(flags)
            .build();

        // The suite's own icons, before any window asks for one.
        app.connect_startup(|_| {
            if let Some(display) = gtk::gdk::Display::default() {
                icons::install(&display);
            }
        });

        register_app_actions(&app, app_id);
        register_accels_and_labels(&app);
        new_document::register_option(&app);

        SuiteApp { app }
    }

    /// Run the application (calls `app.run()`).
    ///
    /// SIGTERM and SIGINT quit the application through its main loop, so the
    /// process exits normally. A process killed by a signal never flushes its
    /// LLVM profile counters, which left the GUI journeys (stopped with
    /// SIGTERM) contributing no coverage data (#2793). Unlike closing a
    /// window, `quit` does not run the close guard.
    pub fn run(&self) -> glib::ExitCode {
        #[cfg(unix)]
        install_quit_on_signal(&self.app);
        self.app.run()
    }

    /// Create a Gio::Settings handle for this app's schema.
    /// The schema XML must be installed (e.g., via Flatpak manifest).
    /// Panics if the schema doesn't exist — catch at development time.
    pub fn settings(&self) -> gio::Settings {
        let schema_id = self.app.application_id().unwrap_or_default();
        gio::Settings::new(&schema_id)
    }

}

/// Quit the default application gracefully on SIGTERM and SIGINT.
///
/// glib-rs 0.22 has no safe binding for `g_unix_signal_add`, so call the C
/// function directly. The handler runs in the main loop (not in signal
/// context) and only looks up the default application, so it does not keep
/// it alive.
#[cfg(unix)]
fn install_quit_on_signal(_app: &adw::Application) {
    use glib::ffi::{gboolean, gpointer, G_SOURCE_REMOVE};

    extern "C" {
        fn g_unix_signal_add(
            signum: std::os::raw::c_int,
            handler: unsafe extern "C" fn(gpointer) -> gboolean,
            user_data: gpointer,
        ) -> std::os::raw::c_uint;
    }

    unsafe extern "C" fn quit_default_app(_data: gpointer) -> gboolean {
        if let Some(app) = gtk::gio::Application::default() {
            app.quit();
        }
        G_SOURCE_REMOVE
    }

    for signum in [libc::SIGINT, libc::SIGTERM] {
        // SAFETY: `quit_default_app` matches GSourceFunc and ignores its data.
        unsafe {
            g_unix_signal_add(signum, quit_default_app, std::ptr::null_mut());
        }
    }
}

/// Add the app action `name`, which runs `f` with the application while it
/// is still alive (the action holds it weakly).
fn add_app_action(app: &adw::Application, name: &str, f: impl Fn(&adw::Application) + 'static) {
    let action = gio::SimpleAction::new(name, None);
    let app_weak = app.downgrade();
    action.connect_activate(move |_, _| {
        if let Some(app) = app_weak.upgrade() {
            f(&app);
        }
    });
    app.add_action(&action);
}

/// The suite's app actions: the File commands, preferences, about, help,
/// the style toggle and quit.
fn register_app_actions(app: &adw::Application, app_id: &str) {
    // Also what the desktop file's "New …" action reaches (#2837), over
    // D-Bus or through `--new-document`, possibly before any window exists.
    // An app with a window per document (Tables, Decks) opens a window with
    // its `new-window`; otherwise (Letters) `new-document` acts on the one
    // window, so that is made first with the app's own `activate`.
    add_app_action(app, "new", |app| {
        if app.lookup_action("new-window").is_some() {
            app.activate_action("new-window", None);
            return;
        }
        if app.windows().is_empty() {
            app.activate();
        }
        app.activate_action("new-document", None);
    });
    add_app_action(app, "open", |app| app.activate_action("open-file", None));
    add_app_action(app, "save", |app| app.activate_action("save-file", None));
    add_app_action(app, "save-as", |app| app.activate_action("save-file-as", None));
    add_app_action(app, "preferences", |app| app.activate_action("show-preferences", None));
    add_app_action(app, "about", about::show);
    about::add_report_problem_action(app);
    add_app_action(app, "shortcuts", show_shortcuts_from_registry);
    install_style_action(app, app_id);
    add_app_action(app, "command-palette", show_command_palette);
    add_app_action(app, "help", |app| {
        let active = app.active_window();
        let win = active.as_ref().and_then(|w| w.downcast_ref::<adw::ApplicationWindow>());
        show_help_dialog(win);
    });
    add_app_action(app, "new-from-template", |app| {
        let app_id = app.application_id().unwrap_or_default();
        let app_name = app_id.split('.').next_back().unwrap_or("letters").to_string();
        let app_for_tmpl = app.clone();
        let active = app.active_window();
        let win = active.as_ref().and_then(|w| w.downcast_ref::<adw::ApplicationWindow>());
        show_templates_dialog(win, &app_name, move |_name, _content| {
            app_for_tmpl.activate_action("new-document", None);
        });
    });
    add_app_action(app, "clear-recent-files", |app| {
        if let Some(app_id) = app.application_id() {
            let settings = gio::Settings::new(&app_id);
            clear_recent_files(&settings);
        }
    });
    add_app_action(app, "quit", adw::Application::quit);
}

/// The light/dark toggle, and the style it chose restored at startup.
///
/// The choice is the app's `style` setting: saved when toggled,
/// restored at startup (#1305). It used to be neither, so the style
/// lasted only until the app was restarted. Light is a choice too:
/// the old boolean `dark-mode` saved it as "not dark", which at the
/// next start meant "follow the system", so on a dark system the
/// window came back dark.
///
/// Public so an app that does not build on [`SuiteApp`] (Mandelbrot,
/// #2848) gets the same action and the same saved style: it needs only a
/// `style` key in its own schema.
pub fn install_style_action(app: &adw::Application, app_id: &str) {
    let act_dark = gio::SimpleAction::new("toggle-dark-mode", None);
    let id = app_id.to_string();
    act_dark.connect_activate(move |_, _| {
        let sm = adw::StyleManager::default();
        let dark = !sm.is_dark();
        sm.set_color_scheme(if dark { adw::ColorScheme::ForceDark } else { adw::ColorScheme::ForceLight });
        if let Some(settings) = app_settings(&id) {
            let _ = settings.set_string("style", if dark { "dark" } else { "light" });
            if settings.settings_schema().is_some_and(|schema| schema.has_key("dark-mode")) {
                let _ = settings.set_boolean("dark-mode", dark);
            }
        }
    });
    app.add_action(&act_dark);
    let id = app_id.to_string();
    app.connect_startup(move |_| {
        if let Some(scheme) = app_settings(&id).and_then(|s| {
            let dark_mode = s.settings_schema().is_some_and(|schema| schema.has_key("dark-mode")) && s.boolean("dark-mode");
            saved_scheme(&s.string("style"), dark_mode)
        }) {
            adw::StyleManager::default().set_color_scheme(scheme);
        }
    });
}

/// The app actions' keyboard accelerators, and their labels for the
/// command palette and shortcuts window.
fn register_accels_and_labels(app: &adw::Application) {
    // ---- Keyboard accelerators ----
    app.set_accels_for_action("app.new",        &["<Control>n"]);
    app.set_accels_for_action("app.new-from-template", &["<Control><Shift>n"]);
    app.set_accels_for_action("app.open",        &["<Control>o"]);
    app.set_accels_for_action("app.save",        &["<Control>s"]);
    app.set_accels_for_action("app.save-as",     &["<Control><Shift>s"]);
    app.set_accels_for_action("app.preferences", &["<Control>comma"]);
    app.set_accels_for_action("app.shortcuts",   &["<Control>question"]);
    app.set_accels_for_action("app.help",        &["F1"]);
    app.set_accels_for_action("app.quit",        &["<Control>q"]);
    app.set_accels_for_action("app.command-palette", &["<Control>k"]);

    actions::register_labels(&[
        ("app.command-palette", "Command Palette"),
        ("app.new", "New Document"),
        ("app.new-from-template", "New From Template…"),
        ("app.open", "Open…"),
        ("app.save", "Save"),
        ("app.save-as", "Save As…"),
        ("app.preferences", "Preferences"),
        ("app.about", "About"),
        ("app.report-problem", "Report a Problem…"),
        ("app.help", "Help"),
        ("app.shortcuts", "Keyboard Shortcuts"),
        ("app.clear-recent-files", "Clear Recent Files"),
        ("app.toggle-dark-mode", "Toggle Dark Mode"),
        ("app.quit", "Quit"),
    ]);
    // Actions that more than one app adds itself.
    actions::register_labels(&[
        ("app.autosave-now", &i18n("Save Crash-Recovery Snapshot Now")),
        ("app.new-window", &i18n("New Window")),
        ("app.print", &i18n("Print…")),
        ("app.export-pdf", &i18n("Export as PDF…")),
        ("app.send-by-email", &i18n("Send by Email…")),
        ("app.send-as-pdf-by-email", &i18n("Send as PDF by Email…")),
    ]);
}

/// The app's settings, if its schema (with a `style` key) is installed; a
/// build run without its schema keeps the default style rather than
/// aborting. The older `dark-mode` key is read only where the schema has it.
fn app_settings(app_id: &str) -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(app_id, true)?;
    schema.has_key("style").then(|| gio::Settings::new(app_id))
}

/// The colour scheme a saved style asks for at startup, or None to follow
/// the system. `dark_mode` is the setting older versions saved instead,
/// honoured while `style` is still "default".
fn saved_scheme(style: &str, dark_mode: bool) -> Option<adw::ColorScheme> {
    match style {
        "dark" => Some(adw::ColorScheme::ForceDark),
        "light" => Some(adw::ColorScheme::ForceLight),
        _ => dark_mode.then_some(adw::ColorScheme::ForceDark),
    }
}

/// The user documentation: feature guides, troubleshooting, accessibility.
pub const HELP_URL: &str = "https://github.com/tuna-os/gtk-office-suite/tree/main/docs/features";

/// Show Help: where the user documentation is, with a button that opens it,
/// and the two things worth knowing before reading it.
///
/// It was "Help & System Diagnostics", three paragraphs in a dialog that
/// led nowhere and claimed "lossless round-tripping", which the apps don't
/// do: content a format can't hold is reported when you save.
pub fn show_help_dialog(parent: Option<&adw::ApplicationWindow>) {
    let dialog = adw::AlertDialog::new(
        Some(&i18n("Help")),
        Some(&i18n(
            "The user guide covers each app's features, the formats it reads and writes, troubleshooting and keyboard use.\n\n\
             Press Ctrl+K to find any command, and Ctrl+? for every keyboard shortcut.",
        )),
    );
    dialog.add_responses(&[("close", &i18n("_Close")), ("open", &i18n("_Open Online Help"))]);
    dialog.set_response_appearance("open", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("open"));
    dialog.set_close_response("close");
    let window = parent.cloned();
    dialog.choose(parent.map(|w| w.upcast_ref::<gtk::Widget>()), None::<&gio::Cancellable>, move |response| {
        if response == "open" {
            gtk::UriLauncher::new(HELP_URL).launch(window.as_ref(), None::<&gio::Cancellable>, |_| {});
        }
    });
}

/// Show a template picker dialog for creating new documents from predefined templates.
pub fn show_templates_dialog<F>(parent: Option<&adw::ApplicationWindow>, app_name: &str, on_select: F)
where
    F: Fn(&'static str, &'static str) + 'static,
{
    let templates = suite_common_core::templates::templates_for_app(app_name);

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::Single);
    list.add_css_class("boxed-list");
    list.set_margin_start(12);
    list.set_margin_end(12);
    list.set_margin_top(12);
    list.set_margin_bottom(12);

    let scroll = gtk::ScrolledWindow::new();
    scroll.set_child(Some(&list));
    scroll.set_vexpand(true);

    for (idx, tmpl) in templates.iter().enumerate() {
        let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row_box.set_margin_start(12);
        row_box.set_margin_end(12);
        row_box.set_margin_top(8);
        row_box.set_margin_bottom(8);

        let icon = gtk::Image::from_icon_name(tmpl.icon_name);
        icon.set_pixel_size(32);
        row_box.append(&icon);

        let text_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text_box.set_hexpand(true);
        let title = gtk::Label::new(Some(&i18n(tmpl.name)));
        title.set_halign(gtk::Align::Start);
        title.add_css_class("heading");
        let desc = gtk::Label::new(Some(&i18n(tmpl.description)));
        desc.set_halign(gtk::Align::Start);
        desc.add_css_class("dim-label");
        desc.add_css_class("caption");
        desc.set_wrap(true);
        text_box.append(&title);
        text_box.append(&desc);
        row_box.append(&text_box);

        let row = gtk::ListBoxRow::new();
        row.set_child(Some(&row_box));
        unsafe { row.set_data("template-idx", idx); }
        list.append(&row);
    }

    // Create makes the selected template; activating a row (a double
    // click, Enter) makes that one.
    let dialogs::ActionDialog { dialog, action: create } = dialogs::action_dialog(&i18n("New From Template"), &i18n("_Create"), 520, &scroll);
    dialog.set_content_height(400);
    list.select_row(list.row_at_index(0).as_ref());
    let make = std::rc::Rc::new(move |row: &gtk::ListBoxRow| {
        let idx = unsafe { row.data::<usize>("template-idx").map(|p| *p.as_ref()) };
        if let Some(tmpl) = idx.and_then(|idx| templates.get(idx)) {
            on_select(tmpl.name, tmpl.content);
        }
    });
    {
        let (dlg, make) = (dialog.clone(), make.clone());
        list.connect_row_activated(move |_, row| {
            dlg.close();
            make(row);
        });
    }
    {
        let (dlg, list) = (dialog.clone(), list.clone());
        create.connect_clicked(move |_| {
            if let Some(row) = list.selected_row() {
                dlg.close();
                make(&row);
            }
        });
    }
    dialog.present(parent.map(|w| w.upcast_ref::<gtk::Widget>()));
}



// ---------------------------------------------------------------------------
// SuiteToolbar — responsive formatting toolbar
// ---------------------------------------------------------------------------

/// One toolbar item. Buttons name a symbolic icon, a tooltip and a fully
/// qualified action (`"app.bold"`) and activate that GioAction, so every
/// toolbar capability is automatically keyboard-reachable, palette-listable,
/// and collapsible into a real menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarItem {
    /// Does something when pressed.
    Button(&'static str, &'static str, &'static str),
    /// Shows whether its action is on: the action's boolean state.
    Toggle(&'static str, &'static str, &'static str),
    /// A line between two groups of buttons.
    Separator,
}

/// Shared GNOME adaptive-shell contract.
pub const TOUCH_TARGET_SP: i32 = 44;
pub const NARROW_WIDTH_SP: f64 = 500.0;
pub const MEDIUM_WIDTH_SP: f64 = 800.0;
pub const WIDE_AUDIT_WIDTH_SP: f64 = 1280.0;

pub fn apply_touch_target(widget: &impl IsA<gtk::Widget>) {
    widget.set_size_request(TOUCH_TARGET_SP, TOUCH_TARGET_SP);
}

/// Read the active libadwaita accent through GTK's stable named-color API.
/// Custom Cairo renderers must not invent a second accent palette: this keeps
/// canvas selection and contextual controls aligned with the shell theme.
#[allow(deprecated)]
pub fn accent_rgb(widget: &impl IsA<gtk::Widget>) -> (f64, f64, f64) {
    use gtk::prelude::StyleContextExt;
    widget
        .style_context()
        .lookup_color("accent_bg_color")
        .map(|c| (c.red() as f64, c.green() as f64, c.blue() as f64))
        .unwrap_or((0.0, 0.5, 1.0))
}

/// Render text drawn on `cr` the way GTK renders its own widgets' text:
/// greyscale antialiasing, slight hinting, unhinted metrics. A canvas that
/// lays text out with pangocairo on its own Cairo context otherwise takes
/// fontconfig's raw defaults, which on many systems (and the render-lab
/// container) are subpixel RGB. The spreadsheet grid and slide canvas then
/// had coloured fringes that no other GNOME text has, and their layout
/// metrics differed from the widgets'. Call once per draw, before creating
/// any layout from `cr`; layouts pick the options up from it.
pub fn use_ui_font_rendering(cr: &gtk4::cairo::Context) {
    use gtk4::cairo::{Antialias, FontOptions, HintMetrics, HintStyle};
    let Ok(mut options) = FontOptions::new() else { return };
    options.set_antialias(Antialias::Gray);
    options.set_hint_style(HintStyle::Slight);
    options.set_hint_metrics(HintMetrics::Off);
    cr.set_font_options(&options);
}

/// What a document's pages or slides lie on: a quiet step away from the
/// window's own background, in either style. One colour for every app, so
/// Letters' desk and Decks' match. It is the light one where GTK is not
/// running (a headless export or a unit test).
pub fn canvas_backdrop() -> (f64, f64, f64) {
    if gtk::is_initialized_main_thread() && adw::StyleManager::default().is_dark() {
        (0.118, 0.118, 0.133)
    } else {
        (0.898, 0.898, 0.910)
    }
}

/// Theme-aware foreground color for canvas text. Keep the fallback contrast
/// explicit for high-contrast themes where a named color may be unavailable.
pub fn canvas_foreground(is_dark: bool) -> (f64, f64, f64) {
    if is_dark { (0.94, 0.94, 0.94) } else { (0.08, 0.08, 0.08) }
}

/// A responsive toolbar with a primary (always-visible) section and an
/// extended section that collapses into a "More" menu on narrow windows.
///
/// Layout:
///   [ Bold | Italic | Underline ]  [ Strikethrough | ... | More▾ ]
///    ← always visible →              ← collapses on narrow →
pub struct SuiteToolbar {
    pub container: gtk::Box,
    pub extended_box: gtk::Box,
    pub more_button: gtk::MenuButton,
    collapse_callback: Option<Box<dyn Fn(bool)>>,
    expanded: Cell<bool>,
}

/// Menu label for an action: registry label if present, else the tooltip
/// with any trailing accelerator hint ("Bold (<Control>b)") stripped.
fn menu_label(action: &str, tooltip: &str) -> String {
    actions::label_for(action)
        .unwrap_or_else(|| tooltip.split(" (").next().unwrap_or(tooltip).to_string())
}

/// A vertical line between two groups of toolbar buttons.
pub fn toolbar_separator() -> gtk::Separator {
    let line = gtk::Separator::new(gtk::Orientation::Vertical);
    line.set_margin_start(6);
    line.set_margin_end(6);
    line.set_margin_top(8);
    line.set_margin_bottom(8);
    line
}

/// The widget for one toolbar item: an icon named by its tooltip.
fn toolbar_widget(item: &ToolbarItem) -> gtk::Widget {
    let (b, icon, tooltip, action) = match *item {
        ToolbarItem::Separator => return toolbar_separator().upcast(),
        ToolbarItem::Button(icon, tooltip, action) => (gtk::Button::new(), icon, tooltip, action),
        ToolbarItem::Toggle(icon, tooltip, action) => (gtk::ToggleButton::new().upcast(), icon, tooltip, action),
    };
    b.set_icon_name(icon);
    b.add_css_class("flat");
    b.set_tooltip_text(Some(tooltip));
    b.set_action_name(Some(action));
    apply_touch_target(&b);
    b.upcast()
}

impl SuiteToolbar {
    /// Build a responsive toolbar from action-named items.
    pub fn new(primary: Vec<ToolbarItem>, extended: Vec<ToolbarItem>) -> Self {
        // libadwaita's toolbar style pads the bar on every side and flattens
        // its buttons. Without it the buttons sat flush against the header
        // bar above and the page below, with only side margins.
        let container = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        container.add_css_class("toolbar");

        if primary.is_empty() && extended.is_empty() {
            container.set_visible(false);
        }

        // Flat buttons in groups, a line between groups. They were `linked`,
        // which gives every button a filled background: one grey slab across
        // the window, where GNOME's toolbars are flat.
        let group = |items: &[ToolbarItem]| {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            for item in items {
                row.append(&toolbar_widget(item));
            }
            row
        };

        // ---- Primary section (always visible) ----
        container.append(&group(&primary));

        // ---- Extended section + More button ----
        let extended_box = group(&extended);
        if !primary.is_empty() && !extended.is_empty() {
            // The bar's own spacing is the gap before it.
            let line = toolbar_separator();
            line.set_margin_start(0);
            extended_box.prepend(&line);
        }
        // The same actions in the overflow menu, shown when collapsed, in
        // the same groups.
        let more_menu = gio::Menu::new();
        for items in extended.split(|item| *item == ToolbarItem::Separator) {
            let section = gio::Menu::new();
            for item in items {
                if let ToolbarItem::Button(_, tooltip, action) | ToolbarItem::Toggle(_, tooltip, action) = item {
                    section.append(Some(&menu_label(action, tooltip)), Some(action));
                }
            }
            more_menu.append_section(None, &section);
        }

        let more_button = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(i18n("More"))
            .menu_model(&more_menu)
            .build();

        container.append(&extended_box);
        container.append(&more_button);

        let toolbar = SuiteToolbar {
            container,
            extended_box,
            more_button,
            collapse_callback: None,
            expanded: Cell::new(true),
        };

        toolbar.set_narrow(false);
        toolbar
    }

    /// Switch between wide and narrow layout.
    pub fn set_narrow(&self, narrow: bool) {
        self.extended_box.set_visible(!narrow);
        self.more_button.set_visible(narrow);
        if let Some(ref cb) = self.collapse_callback {
            cb(narrow);
        }
        self.expanded.set(!narrow);
    }

    /// Set a callback invoked when the toolbar collapses/expands.
    pub fn on_collapse_changed<F: Fn(bool) + 'static>(&mut self, f: F) {
        self.collapse_callback = Some(Box::new(f));
    }

    pub fn is_expanded(&self) -> bool {
        self.expanded.get()
    }
}

// ---------------------------------------------------------------------------
// SuiteWindow — helper to build the common window chrome
// ---------------------------------------------------------------------------

/// Helper to construct a standard `adw::ApplicationWindow` with toolbar
/// view, header bar, and toolbar.
pub struct SuiteWindow {
    pub window: adw::ApplicationWindow,
    pub toolbar_view: adw::ToolbarView,
    pub toolbar: SuiteToolbar,
    pub header_bar: adw::HeaderBar,
    /// Narrow breakpoint (≤ 500sp). AdwWindow applies at most one
    /// breakpoint at a time, so this one includes all medium setters
    /// too — apps add their narrow-mode setters here.
    pub narrow_breakpoint: adw::Breakpoint,
    /// Medium breakpoint (≤ 800sp) for toolbar collapse and sidebar
    /// folding. When the narrow breakpoint fires this one does not,
    /// so apps should only add medium-specific setters here.
    pub medium_breakpoint: adw::Breakpoint,
}

impl SuiteWindow {
    /// Build a standard application window with chrome.
    pub fn new(
        app: &adw::Application,
        title: &str,
        primary_toolbar: Vec<ToolbarItem>,
        extended_toolbar: Vec<ToolbarItem>,
    ) -> Self {
        let win = adw::ApplicationWindow::builder()
            .application(app)
            .default_width(960)
            .default_height(680)
            .title(title)
            .build();

        // ---- Header bar ----
        let header_bar = make_header_bar(title);
        // The document's name alone: the window's title goes on naming the
        // app too, for the overview and the task switcher, where nothing
        // else says which app it is.
        let window_title = adw::WindowTitle::new(title, "");
        win.bind_property("title", &window_title, "title")
            .transform_to(|_, title: Option<String>| Some(header_title(&title.unwrap_or_default()).to_string()))
            .sync_create()
            .build();
        header_bar.set_title_widget(Some(&window_title));
        let open_btn = gtk::Button::builder()
            .icon_name("document-open-symbolic")
            .tooltip_text(i18n("Open Document"))
            .action_name("app.open")
            .build();
        header_bar.pack_start(&open_btn);

        // ---- Toolbar ----
        let toolbar = SuiteToolbar::new(primary_toolbar, extended_toolbar);

        // ---- Toolbar view ----
        let toolbar_view = adw::ToolbarView::new();
        toolbar_view.set_top_bar_style(adw::ToolbarStyle::Raised);
        toolbar_view.add_top_bar(&header_bar);
        toolbar_view.add_top_bar(&toolbar.container);

        win.set_content(Some(&toolbar_view));

        // ---- Adaptive collapse (HIG breakpoints) ----
        // Medium (≤ 800sp): the extended toolbar section folds into "More".
        let medium_bp = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            MEDIUM_WIDTH_SP,
            adw::LengthUnit::Sp,
        ));
        medium_bp.add_setter(&toolbar.extended_box, "visible", Some(&false.to_value()));
        medium_bp.add_setter(&toolbar.more_button, "visible", Some(&true.to_value()));
        win.add_breakpoint(medium_bp.clone());

        // Narrow (≤ 500sp): includes all medium setters plus any
        // app-specific aggressive simplification.  Apps add their own
        // setters (hide sidebars, compact formula bar, etc.) post-construction.
        let narrow_bp = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            NARROW_WIDTH_SP,
            adw::LengthUnit::Sp,
        ));
        narrow_bp.add_setter(&toolbar.extended_box, "visible", Some(&false.to_value()));
        narrow_bp.add_setter(&toolbar.more_button, "visible", Some(&true.to_value()));
        // The main menu has Open too, and a narrow header bar needs the room.
        narrow_bp.add_setter(&open_btn, "visible", Some(&false.to_value()));
        win.add_breakpoint(narrow_bp.clone());

        // ---- Window sizing ----
        win.set_size_request(360, 300);

        SuiteWindow {
            window: win,
            toolbar_view,
            toolbar,
            header_bar,
            narrow_breakpoint: narrow_bp,
            medium_breakpoint: medium_bp,
        }
    }

    /// Set the content widget of the toolbar view (the document area).
    pub fn set_content(&self, widget: &impl IsA<gtk::Widget>) {
        self.toolbar_view.set_content(Some(widget));
    }

    /// Add a bottom bar (e.g. formula bar for Tables).
    pub fn add_bottom_bar(&self, widget: &impl IsA<gtk::Widget>) {
        self.toolbar_view.add_bottom_bar(widget);
    }

    /// Add a top bar above the toolbar.
    pub fn add_top_bar(&self, widget: &impl IsA<gtk::Widget>) {
        self.toolbar_view.add_top_bar(widget);
    }

    /// Add `bar` above the content, shown only while `stack` shows a
    /// document: see [`document_bar`]. A bar already in the window's top
    /// bars moves.
    pub fn add_document_top_bar(&self, stack: &gtk::Stack, bar: &impl IsA<gtk::Widget>) {
        if bar.as_ref().parent().is_some() {
            self.toolbar_view.remove(bar);
        }
        self.toolbar_view.add_top_bar(&document_bar(stack, bar));
    }

    /// Add `bar` below the content, shown only while `stack` shows a
    /// document.
    pub fn add_document_bottom_bar(&self, stack: &gtk::Stack, bar: &impl IsA<gtk::Widget>) {
        self.toolbar_view.add_bottom_bar(&document_bar(stack, bar));
    }

    /// Display the window.
    pub fn present(&self) {
        self.window.present();
    }
}

/// The part of a window title ("Budget.xlsx — Tables") the header bar
/// shows: the document's name, or the app's when no document is open.
fn header_title(window_title: &str) -> &str {
    window_title.rsplit_once(" \u{2014} ").map_or(window_title, |(document, _)| document)
}

/// Show `widget` only while `stack` shows a document ("editor") and not
/// the start page: there is nothing yet for it to act on.
pub fn show_with_document(stack: &gtk::Stack, widget: &impl IsA<gtk::Widget>) {
    stack
        .bind_property("visible-child-name", widget.as_ref(), "visible")
        .transform_to(|_, name: Option<String>| Some(name.as_deref() == Some("editor")))
        .sync_create()
        .build();
}

/// `bar` in a holder that follows [`show_with_document`]. The bar's own
/// visibility stays free for the settings and breakpoints that own it.
fn document_bar(stack: &gtk::Stack, bar: &impl IsA<gtk::Widget>) -> gtk::Box {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    holder.append(bar);
    show_with_document(stack, &holder);
    holder
}

/// Restore window size/maximized state from `window-width`/`window-height`/
/// `window-maximized` GSettings keys, and persist it back on every close
/// attempt (whether or not the close actually proceeds — a dirty-document
/// close guard may cancel it, but the size at that moment is still worth
/// keeping). Call this right after `SuiteWindow::new()`, before the app
/// registers its own `close-request` handler: GTK's boolean-return signal
/// accumulator stops calling further handlers once one returns "stop", so
/// this handler must run first or a close-guard Stop would skip it.
pub fn bind_window_geometry(window: &adw::ApplicationWindow, settings: &gio::Settings) {
    let w = settings.int("window-width");
    let h = settings.int("window-height");
    if w > 0 && h > 0 {
        window.set_default_size(w, h);
    }
    if settings.boolean("window-maximized") {
        window.set_maximized(true);
    }
    let s = settings.clone();
    window.connect_close_request(move |win| {
        let _ = s.set_int("window-width", win.default_width());
        let _ = s.set_int("window-height", win.default_height());
        let _ = s.set_boolean("window-maximized", win.is_maximized());
        glib::Propagation::Proceed
    });
}

// ---------------------------------------------------------------------------
// Header bar builder
// ---------------------------------------------------------------------------

/// Build a standard GNOME header bar:
///   [start] New Document button
///   [center] Window title (implicit via AdwApplicationWindow)
///   [end]   the primary menu (document commands, Preferences, Keyboard
///           Shortcuts, Help, About <app>)
pub fn make_header_bar(app_name: &str) -> adw::HeaderBar {
    // ---- Start: New Document ----
    let new_btn = gtk::Button::builder()
        .icon_name("document-new-symbolic")
        .tooltip_text(i18n("New Document"))
        .action_name("app.new")
        .build();
    new_btn.add_css_class("flat");

    // ---- End: Primary menu ----
    let menu = gio::Menu::new();

    // An item for a command only some of the apps have (Print Preview is
    // Letters'): absent from the others' menus, not greyed out for good.
    let if_supported = |label: &str, action: &str| {
        let item = gio::MenuItem::new(Some(&i18n(label)), Some(action));
        item.set_attribute_value("hidden-when", Some(&"action-missing".to_variant()));
        item
    };

    let file_section = gio::Menu::new();
    file_section.append(Some(&i18n("_New")), Some("app.new"));
    file_section.append(Some(&i18n("New From _Template\u{2026}")), Some("app.new-from-template"));
    file_section.append(Some(&i18n("_Open\u{2026}")), Some("app.open"));
    file_section.append(Some(&i18n("_Save")), Some("app.save"));
    file_section.append(Some(&i18n("Save _As\u{2026}")), Some("app.save-as"));
    file_section.append_item(&if_supported("Page Set_up\u{2026}", "app.page-setup"));
    file_section.append_item(&if_supported("Print Pre_view\u{2026}", "app.print-preview"));
    file_section.append_item(&if_supported("_Print\u{2026}", "app.print"));
    // GNOME primary menus group items in unlabelled sections.
    menu.append_section(None, &file_section);

    let edit_section = gio::Menu::new();
    edit_section.append(Some(&i18n("_Preferences")), Some("app.preferences"));
    menu.append_section(None, &edit_section);

    let help_section = gio::Menu::new();
    help_section.append(Some(&i18n("_Help")), Some("app.help"));
    help_section.append(Some(&i18n("_Keyboard Shortcuts")), Some("app.shortcuts"));
    help_section.append(Some(&i18n("Report a _Problem\u{2026}")), Some("app.report-problem"));
    help_section.append(Some(&i18n("_About %s").replace("%s", app_name)), Some("app.about"));
    menu.append_section(None, &help_section);

    // Primary: F10 opens it, as in every GNOME app.
    let menu_btn = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&menu)
        .tooltip_text(i18n("Main Menu"))
        .primary(true)
        .build();

    let hb = adw::HeaderBar::new();
    hb.pack_start(&new_btn);
    hb.pack_end(&menu_btn);
    hb
}

// ---------------------------------------------------------------------------
// Preference helpers
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Keyboard Shortcuts Dialog
// ---------------------------------------------------------------------------

/// The shortcuts list as an adaptive dialog over the active window: a
/// row per shortcut, its name and its keys. GtkShortcutsWindow, which
/// this replaces, has a fixed natural width, so on a 400 px screen it
/// overflowed and cut its key labels off (#1307); an AdwDialog becomes a
/// full-width sheet there and its rows wrap.
fn present_shortcuts(groups: &[(String, Vec<(String, String)>)]) {
    let page = adw::PreferencesPage::new();
    for (title, items) in groups {
        let group = adw::PreferencesGroup::builder().title(title.as_str()).build();
        for (name, accel) in items {
            let row = adw::ActionRow::builder().title(name.as_str()).title_lines(2).build();
            let keys = gtk::ShortcutLabel::new(accel);
            keys.set_valign(gtk::Align::Center);
            row.add_suffix(&keys);
            group.add(&row);
        }
        page.add(&group);
    }
    let dialog = dialogs::viewer_dialog(&i18n("Keyboard Shortcuts"), 520, 600, &page);
    let parent = gio::Application::default()
        .and_downcast::<gtk::Application>()
        .and_then(|app| app.active_window());
    dialog.present(parent.as_ref());
}

// ---------------------------------------------------------------------------
// Command palette
// ---------------------------------------------------------------------------

/// Human-readable label for an accelerator string ("<Primary>b" → "Ctrl+B").
fn accel_display(accel: &str) -> Option<String> {
    gtk::accelerator_parse(accel).map(|(key, mods)| gtk::accelerator_get_label(key, mods).to_string())
}

/// Collect every enabled parameterless app action as a palette entry; a
/// disabled one would do nothing when chosen. Actions
/// without a registered label surface as "unlabeled: app.x" — the palette
/// coverage test asserts none exist, which forces new actions to be named.
fn collect_palette_entries(app: &adw::Application) -> Vec<palette::PaletteEntry> {
    // SuiteApp's canonical actions (app.save, app.open, …) forward to these
    // per-app implementation actions; listing both would duplicate rows.
    const FORWARDING_TARGETS: &[&str] = &[
        "save-file", "save-file-as", "open-file", "new-document",
        "show-preferences", "show-shortcuts",
    ];
    let mut entries: Vec<palette::PaletteEntry> = app
        .list_actions()
        .into_iter()
        .filter(|name| app.action_parameter_type(name).is_none())
        .filter(|name| app.is_action_enabled(name))
        .filter(|name| !FORWARDING_TARGETS.contains(&name.as_str()))
        .map(|name| {
            let full = format!("app.{name}");
            let label = actions::label_for(&full)
                .unwrap_or_else(|| format!("unlabeled: {full}"));
            let accel = app.accels_for_action(&full).first().and_then(|a| accel_display(a));
            palette::PaletteEntry { name: full, label, accel }
        })
        .collect();
    entries.sort_by(|a, b| a.label.cmp(&b.label));
    entries
}

/// Show the Ctrl+K command palette: a searchable list of every labeled
/// action with its shortcut. DESIGN-UI.md §surfacing — the power ceiling.
pub fn show_command_palette(app: &adw::Application) {
    let entries = collect_palette_entries(app);

    // Recently used actions rank first (persisted per app).
    let settings = app
        .application_id()
        .map(|id| gio::Settings::new(&id));
    let recent: Vec<String> = settings
        .as_ref()
        .map(|s| s.strv("palette-recent").iter().map(|g| g.to_string()).collect())
        .unwrap_or_default();

    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some(&i18n("Type a command…")));
    search.update_property(&[gtk4::accessible::Property::Label(&i18n("Command Palette"))]);
    search.set_margin_start(6);
    search.set_margin_end(6);
    search.set_margin_top(6);

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::Single);
    list.add_css_class("boxed-list");
    list.set_margin_start(6);
    list.set_margin_end(6);
    list.set_margin_bottom(6);
    list.update_property(&[gtk4::accessible::Property::Label(&i18n("Command list"))]);

    let scroll = gtk::ScrolledWindow::new();
    scroll.set_child(Some(&list));
    scroll.set_vexpand(true);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    content.append(&search);
    content.append(&scroll);

    // Chromeless palette (GNOME Text Editor / Builder idiom): the surface
    // IS the search entry plus results — no titlebar, Esc closes.
    let dialog = adw::Dialog::builder()
        .title(i18n("Command Palette"))
        .content_width(480)
        .content_height(420)
        .build();
    dialog.set_child(Some(&content));

    // (Re)populate rows for a query. Row widget: label left, accel right.
    let populate = {
        let list = list.clone();
        let entries = entries.clone();
        let recent = recent.clone();
        move |query: &str| {
            while let Some(row) = list.row_at_index(0) {
                list.remove(&row);
            }
            for e in palette::filter_entries_with_recency(query, &entries, &recent) {
                let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                row_box.set_margin_start(12);
                row_box.set_margin_end(12);
                row_box.set_margin_top(6);
                row_box.set_margin_bottom(6);
                let label = gtk::Label::new(Some(&e.label));
                label.set_halign(gtk::Align::Start);
                label.set_hexpand(true);
                row_box.append(&label);
                if let Some(accel) = &e.accel {
                    let al = gtk::Label::new(Some(accel));
                    al.add_css_class("dim-label");
                    al.add_css_class("caption");
                    row_box.append(&al);
                }
                let row = gtk::ListBoxRow::new();
                row.set_child(Some(&row_box));
                // Action name travels on the row for activation.
                unsafe { row.set_data("action-name", e.name.clone()) };
                list.append(&row);
            }
            if let Some(first) = list.row_at_index(0) {
                list.select_row(Some(&first));
            }
        }
    };
    populate("");

    {
        let populate = populate.clone();
        search.connect_search_changed(move |s| populate(&s.text()));
    }

    // Row activation → fire the action, close the palette.
    {
        let app = app.clone();
        let dialog = dialog.clone();
        list.connect_row_activated(move |_, row| {
            let name: Option<String> =
                unsafe { row.data::<String>("action-name").map(|p| p.as_ref().clone()) };
            if let Some(full) = name {
                dialog.close();
                if let Some(s) = &settings {
                    let mut r: Vec<String> =
                        s.strv("palette-recent").iter().map(|g| g.to_string()).collect();
                    palette::push_recent(&mut r, &full, 8);
                    let _ = s.set_strv(
                        "palette-recent",
                        r.iter().map(|x| x.as_str()).collect::<Vec<_>>(),
                    );
                }
                if let Some(short) = full.strip_prefix("app.") {
                    app.activate_action(short, None);
                }
            }
        });
    }

    // Enter in the search entry activates the selected (or first) row.
    {
        let list = list.clone();
        search.connect_activate(move |_| {
            if let Some(row) = list.selected_row().or_else(|| list.row_at_index(0)) {
                row.activate();
            }
        });
    }

    let parent = app.active_window();
    dialog.present(parent.as_ref());
    search.grab_focus();
}

/// Show the keyboard-shortcuts dialog generated from the action label
/// registry: every labeled action that has accelerators gets a row.
/// Registering labels (which the palette needs anyway) is all an app has
/// to do for Ctrl+? to work.
pub fn show_shortcuts_from_registry(app: &adw::Application) {
    let items = actions::labeled_actions()
        .into_iter()
        .filter_map(|entry| {
            let accel = app.accels_for_action(&entry.name).first()?.to_string();
            Some((entry.label.to_string(), accel))
        })
        .collect::<Vec<_>>();
    present_shortcuts(&[(i18n("Actions"), items)]);
}

/// Helper to build a simple preferences dialog.
pub fn make_preferences_window() -> adw::PreferencesDialog {
    let prefs = adw::PreferencesDialog::new();
    prefs.set_search_enabled(true);
    prefs
}

/// Build a preferences page with the given title and icon.
pub fn make_preferences_page(title: &str, icon_name: &str) -> adw::PreferencesPage {
    adw::PreferencesPage::builder()
        .title(title)
        .icon_name(icon_name)
        .build()
}

/// Build a preferences group.
pub fn make_preferences_group(title: &str, description: &str) -> adw::PreferencesGroup {
    adw::PreferencesGroup::builder()
        .title(title)
        .description(description)
        .build()
}

// ---------------------------------------------------------------------------
// Empty state builder
// ---------------------------------------------------------------------------

/// Build the start page: an `AdwStatusPage` shown when no document is
/// open, swapped with the editor via GtkStack. `new_label` starts a
/// document and is the suggested action; Open opens one.
pub fn make_empty_state(title: &str, description: &str, icon_name: &str, new_label: &str) -> adw::StatusPage {
    let pill = |label: &str, action: &str| {
        let b = gtk::Button::builder().label(label).use_underline(true).action_name(action).build();
        b.add_css_class("pill");
        b
    };
    let new_btn = pill(new_label, "app.new-document");
    new_btn.add_css_class("suggested-action");
    let buttons = gtk::Box::new(gtk::Orientation::Vertical, 12);
    buttons.set_halign(gtk::Align::Center);
    buttons.append(&new_btn);
    buttons.append(&pill(&i18n("_Open File\u{2026}"), "app.open"));

    adw::StatusPage::builder()
        .title(title)
        .description(description)
        .icon_name(icon_name)
        .child(&buttons)
        .build()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------
// SuiteStatusBar — bottom status bar with word count
// ---------------------------------------------------------------------------

/// Build a status bar widget with a word count label (left) and other info.
pub fn make_status_bar() -> (gtk::Box, gtk::Label) {
    let word_count = gtk::Label::new(Some(&i18n("0 words")));
    word_count.set_halign(gtk::Align::End);
    word_count.set_margin_start(6);
    word_count.set_margin_end(6);
    word_count.add_css_class("caption");

    let box_ = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    box_.add_css_class("toolbar");
    box_.append(&word_count);
    (box_, word_count)
}

// ---------------------------------------------------------------------------
// SuiteTabView — tabbed documents
// ---------------------------------------------------------------------------

/// A simple wrapper around AdwTabView for tabbed document support.
pub struct SuiteTabView {
    pub tab_view: adw::TabView,
    pub tab_bar: adw::TabBar,
}

impl Default for SuiteTabView {
    fn default() -> Self {
        Self::new()
    }
}

impl SuiteTabView {
    pub fn new() -> Self {
        let tab_view = adw::TabView::new();
        let tab_bar = adw::TabBar::new();
        tab_bar.set_view(Some(&tab_view));
        SuiteTabView { tab_view, tab_bar }
    }

    /// Append a page with a title and return the page handle.
    pub fn append_page(&self, child: &impl IsA<gtk::Widget>, title: &str) -> adw::TabPage {
        let page = self.tab_view.append(child);
        page.set_title(title);
        page
    }

    /// Get the selected page.
    pub fn selected_page(&self) -> Option<adw::TabPage> {
        self.tab_view.selected_page()
    }

    /// Number of pages.
    pub fn n_pages(&self) -> i32 {
        self.tab_view.n_pages()
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// A saved light style is kept on a dark system instead of reading as
    /// "follow the system"; an older install's `dark-mode` still opens dark.
    #[test]
    fn a_saved_style_is_the_scheme_the_app_opens_in() {
        assert_eq!(saved_scheme("light", false), Some(adw::ColorScheme::ForceLight));
        assert_eq!(saved_scheme("light", true), Some(adw::ColorScheme::ForceLight));
        assert_eq!(saved_scheme("dark", false), Some(adw::ColorScheme::ForceDark));
        assert_eq!(saved_scheme("default", true), Some(adw::ColorScheme::ForceDark));
        assert_eq!(saved_scheme("default", false), None);
    }

    #[test]
    fn test_empty_state_created() {
        crate::gtk_test::run(|| {
            let state = make_empty_state("Title", "Description", "icon", "_New Document");
            let mut actions = Vec::new();
            let mut button = state.child().and_then(|b| b.first_child());
            while let Some(b) = button {
                actions.extend(b.downcast_ref::<gtk::Button>().and_then(|b| b.action_name()).map(|a| a.to_string()));
                button = b.next_sibling();
            }
            // Open's click handler used to be empty: the page's one button
            // did nothing.
            assert_eq!(actions, ["app.new-document", "app.open"]);
        });
    }

    #[test]
    fn the_header_bar_shows_the_document_and_not_the_app() {
        assert_eq!(header_title("Budget.xlsx \u{2014} Tables"), "Budget.xlsx");
        assert_eq!(header_title("Q1 \u{2014} Q2.odt \u{2014} Letters"), "Q1 \u{2014} Q2.odt");
        assert_eq!(header_title("Decks"), "Decks");
    }

    /// The start page has no document for the editing bars to act on; a
    /// bar's own visibility (a setting, a breakpoint) is left alone.
    #[test]
    fn editing_bars_show_only_with_a_document() {
        crate::gtk_test::run(|| {
            let stack = gtk::Stack::new();
            stack.add_named(&gtk::Label::new(None), Some("empty"));
            stack.add_named(&gtk::Label::new(None), Some("editor"));
            let bar = gtk::Label::new(None);
            let holder = document_bar(&stack, &bar);
            // is_visible() would ask the parents too.
            assert!(!holder.get_visible() && bar.get_visible());
            stack.set_visible_child_name("editor");
            assert!(holder.get_visible());
        });
    }

    #[test]
    fn toolbar_items_are_flat_and_toggles_follow_their_action() {
        crate::gtk_test::run(|| {
            let action = gio::SimpleAction::new_stateful("bold", None, &true.to_variant());
            let group = gio::SimpleActionGroup::new();
            group.add_action(&action);
            let b = toolbar_widget(&ToolbarItem::Toggle("format-text-bold-symbolic", "Bold", "app.bold"));
            b.insert_action_group("app", Some(&group));
            assert!(b.has_css_class("flat"));
            let b = b.downcast::<gtk::ToggleButton>().unwrap();
            assert!(b.is_active());
            action.set_state(&false.to_variant());
            assert!(!b.is_active());
        });
    }
}

// ---------------------------------------------------------------------------
// Cross-app clipboard (DESIGN-UI: suite fragment format)
// ---------------------------------------------------------------------------

/// Clipboard plumbing for the suite fragment format. The fragment types
/// and conversions are pure and live in the core crates; this is only
/// the GDK glue.
pub mod clipboard {
    use gtk4::prelude::*;
    use gtk4::{gdk, gio, glib};

    /// A provider offering the suite JSON, HTML, and plain text at once.
    /// Paste order of preference elsewhere: suite JSON → HTML → plain.
    pub fn provider(mime: &str, json: &str, html: &str, plain: &str) -> gdk::ContentProvider {
        provider_with(mime, json, html, plain, &[])
    }

    /// `provider`, plus `extra` (MIME type, data) pairs only the copying
    /// app reads back: Letters' section breaks beside its fragment.
    pub fn provider_with(mime: &str, json: &str, html: &str, plain: &str, extra: &[(&str, &str)]) -> gdk::ContentProvider {
        let mut parts = vec![
            gdk::ContentProvider::for_bytes(mime, &glib::Bytes::from(json.as_bytes())),
            gdk::ContentProvider::for_bytes("text/html", &glib::Bytes::from(html.as_bytes())),
            gdk::ContentProvider::for_value(&glib::Value::from(plain)),
        ];
        parts.extend(extra.iter().map(|(mime, data)| gdk::ContentProvider::for_bytes(mime, &glib::Bytes::from(data.as_bytes()))));
        gdk::ContentProvider::new_union(&parts)
    }

    /// True when the clipboard currently offers the given MIME type.
    pub fn offers(clipboard: &gdk::Clipboard, mime: &str) -> bool {
        clipboard.formats().contain_mime_type(mime)
    }

    /// Read the given MIME type as a string, asynchronously.
    pub fn read_string<F: Fn(Option<String>) + 'static>(
        clipboard: &gdk::Clipboard,
        mime: &'static str,
        cb: F,
    ) {
        clipboard.read_async(&[mime], glib::Priority::DEFAULT, gio::Cancellable::NONE, move |res| {
            let Ok((stream, _)) = res else {
                cb(None);
                return;
            };
            let out = gio::MemoryOutputStream::new_resizable();
            let flags = gio::OutputStreamSpliceFlags::CLOSE_SOURCE
                | gio::OutputStreamSpliceFlags::CLOSE_TARGET;
            let out2 = out.clone();
            out.splice_async(
                &stream,
                flags,
                glib::Priority::DEFAULT,
                gio::Cancellable::NONE,
                move |res| {
                    if res.is_err() {
                        cb(None);
                        return;
                    }
                    let bytes = out2.steal_as_bytes();
                    cb(String::from_utf8(bytes.to_vec()).ok());
                },
            );
        });
    }
}
