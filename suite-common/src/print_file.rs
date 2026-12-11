// SPDX-License-Identifier: GPL-3.0-or-later
//
// print_file.rs — Print for apps whose printed form is their PDF export
// (Tables, Decks; #2839). The document is written to a PDF in the cache
// directory and handed to `GtkPrintDialog`, which shows the desktop's print
// dialog (the print portal under Flatpak) and sends the file to the printer
// the person picks. Paper and paged output are what Export as PDF writes, so
// what prints is what that export shows.

use gtk4::{self as gtk, gio, glib};
use libadwaita as adw;
use std::path::{Path, PathBuf};

/// A fresh path for the PDF of one print job.
fn job_path(name: &str) -> Result<PathBuf, String> {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = glib::user_cache_dir().join("gtk-office-suite").join("print");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(dir.join(format!("{}-{n}-{name}.pdf", std::process::id())))
}

/// Print the document `write_pdf` writes: a print dialog for `parent`, then
/// the PDF to the chosen printer. `name` is the job's file stem. Errors are
/// shown under `parent`; dismissing the dialog is not an error.
///
/// Test hook: with `SUITE_PRINT_SPOOL=<dir>` the PDF is copied there as
/// `<name>.pdf` instead of being printed, so a GUI test can read what the
/// printer would have been sent.
pub fn print_pdf(
    parent: &adw::ApplicationWindow,
    name: &str,
    write_pdf: impl FnOnce(&Path) -> Result<(), String>,
) {
    let parent = parent.clone();
    let fail = {
        let parent = parent.clone();
        move |message: &str| crate::show_error_dialog(Some(&parent), &crate::i18n("Could Not Print"), message)
    };
    let path = match job_path(name).and_then(|path| write_pdf(&path).map(|()| path)) {
        Ok(path) => path,
        Err(e) => return fail(&e),
    };
    if let Some(spool) = std::env::var_os("SUITE_PRINT_SPOOL") {
        let out = Path::new(&spool).join(format!("{name}.pdf"));
        let copied = std::fs::create_dir_all(&spool).and_then(|()| std::fs::copy(&path, &out));
        let _ = std::fs::remove_file(&path);
        if let Err(e) = copied {
            fail(&format!("{}: {e}", out.display()));
        }
        return;
    }
    let dialog = gtk::PrintDialog::new();
    dialog.set_title(&crate::i18n("Print"));
    let file = gio::File::for_path(&path);
    dialog.print_file(Some(&parent), None, &file, None::<&gio::Cancellable>, move |result| {
        let _ = std::fs::remove_file(&path);
        if let Err(e) = result {
            if !e.matches(gtk::DialogError::Dismissed) && !e.matches(gtk::DialogError::Cancelled) {
                fail(e.message());
            }
        }
    });
}
