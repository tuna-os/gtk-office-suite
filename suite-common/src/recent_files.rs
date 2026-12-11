// recent_files.rs — the app's recent documents and the desktop's recent
// list (ADR 0017).
// SPDX-License-Identifier: GPL-3.0-or-later

use gtk4::{self as gtk, gio, prelude::*};

/// Read recent files from GSettings, pruning non-existent files.
pub fn get_recent_files(settings: &gio::Settings) -> Vec<String> {
    let files: Vec<String> = settings
        .strv("recent-files")
        .iter()
        .map(|s| s.to_string())
        .filter(|p| std::path::Path::new(p).exists())
        .collect();
    files
}

/// Whether the desktop keeps file history: GNOME Settings → Privacy → File
/// History (`org.gnome.desktop.privacy remember-recent-files`), which GTK
/// reads as `gtk-recent-files-enabled`, through the settings portal inside
/// Flatpak. Without a display (unit tests, headless) it counts as on, which
/// is GTK's own default. See ADR 0017.
fn recent_files_enabled() -> bool {
    gtk::Settings::default().is_none_or(|s| s.is_gtk_recent_files_enabled())
}

/// The desktop's recent list (`recently-used.xbel`), which Files, the
/// shell and every GTK file chooser read. Only touched with a display.
fn desktop_recents() -> Option<gtk::RecentManager> {
    gtk::Settings::default().map(|_| gtk::RecentManager::default())
}

/// Record an opened or saved document: first in the app's own list (most
/// recent first, up to 10), and in the desktop's recent list, so Files'
/// Recent shows it however it was opened. Neither is written when the
/// desktop's File History is off (ADR 0017).
pub fn push_recent_file(settings: &gio::Settings, path: &str) {
    if !recent_files_enabled() {
        return;
    }
    let mut files = get_recent_files(settings);
    files.retain(|p| p != path);
    files.insert(0, path.to_string());
    files.truncate(10);
    let strv: Vec<&str> = files.iter().map(|s| s.as_str()).collect();
    let _ = settings.set_strv("recent-files", strv.as_slice());
    if let Some(recents) = desktop_recents() {
        recents.add_item(&gio::File::for_path(path).uri());
    }
}

/// Clear the app's recent files (privacy wipe), and take the same
/// documents out of the desktop's recent list: "Clear Recent Files" that
/// left them in Files' Recent would not have cleared them. Documents other
/// apps recorded are not touched.
pub fn clear_recent_files(settings: &gio::Settings) {
    if let Some(recents) = desktop_recents() {
        for path in settings.strv("recent-files").iter() {
            // Not there (never added, or already removed): nothing to do.
            let _ = recents.remove_item(&gio::File::for_path(path.as_str()).uri());
        }
    }
    let empty: [&str; 0] = [];
    let _ = settings.set_strv("recent-files", empty.as_slice());
}
