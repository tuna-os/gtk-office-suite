//! Save a Copy… on an attachment (#2537): keeps the file a message carries,
//! which after Sign PDF… (`sign_pdf`) is the signed copy, without sending it.
//! With it a document from Letters can be signed and kept as a PDF.
//!
//! The message is not touched: nothing here reaches the composer's inputs.
//!
//! Fork-only: upstream Hylki has no Save a Copy….

use std::path::{Path, PathBuf};
use std::sync::Arc;

use adw::prelude::*;
use gtk::gio;

use crate::i18n::{i18n, i18n_f};
use crate::ui::attachment_io::save_attachment_as;
use crate::ui::dialog::alert;

/// What an attachment's right-click menu offers above Remove.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FileEntry {
    Preview,
    Open,
    Sign,
    SaveCopy,
}

/// The entries for the attachment called `name`, in order. While it is being
/// `signing` it cannot be signed again, nor saved: the file is still the
/// unsigned one, and would be kept as if it were signed.
pub(super) fn file_entries(name: &str, signing: bool, can_preview: bool) -> Vec<FileEntry> {
    let mut out = Vec::new();
    if can_preview {
        out.push(FileEntry::Preview);
    }
    out.push(FileEntry::Open);
    if !signing && crate::ui::thumbnails::is_pdf_name(name) {
        out.push(FileEntry::Sign);
    }
    if !signing {
        out.push(FileEntry::SaveCopy);
    }
    out
}

/// Ask where to keep a copy of the attachment at `path`, and write its bytes
/// there as they are. A copy that could not be made is told to the person.
pub(super) fn save_a_copy(path: PathBuf, name: String, parent: Option<gtk::Window>) {
    gtk::glib::spawn_future_local(async move {
        let read = gio::spawn_blocking(move || read_attachment(&path))
            .await
            .unwrap_or_else(|_| Err(i18n("Reading the file stopped unexpectedly.")));
        match read {
            Ok(data) => {
                let over = parent.as_ref().map(|w| w.downgrade());
                save_attachment_as(&name, data, parent.as_ref(), move |e| {
                    tracing::warn!("could not write the copy of an attachment: {e}");
                    let why = i18n_f(
                        "The file could not be written: {error}",
                        &[("error", &e.to_string())],
                    );
                    not_saved(over.and_then(|w| w.upgrade()), &why);
                });
            }
            Err(why) => not_saved(parent, &why),
        }
    });
}

/// The bytes of the attachment at `path`, or the reason there are none.
fn read_attachment(path: &Path) -> Result<Arc<[u8]>, String> {
    std::fs::read(path).map(Arc::from).map_err(|e| {
        tracing::warn!("could not read the attachment to save a copy: {e}");
        i18n_f(
            "The file could not be read: {error}",
            &[("error", &e.to_string())],
        )
    })
}

fn not_saved(parent: Option<gtk::Window>, why: &str) {
    // A composer put away has no window; the person still hears it.
    let parent = parent
        .filter(|w| w.is_visible())
        .or_else(|| crate::relm::main_application().active_window());
    alert(parent.as_ref(), &i18n("The Copy Was Not Saved"), why);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pdf_can_be_signed_or_saved() {
        assert_eq!(
            file_entries("Report.pdf", false, true),
            [
                FileEntry::Preview,
                FileEntry::Open,
                FileEntry::Sign,
                FileEntry::SaveCopy
            ]
        );
    }

    #[test]
    fn a_pdf_being_signed_is_not_saved_as_if_it_were_signed() {
        assert_eq!(
            file_entries("Report.pdf", true, true),
            [FileEntry::Preview, FileEntry::Open]
        );
    }

    #[test]
    fn any_other_file_can_be_saved_but_not_signed() {
        assert_eq!(
            file_entries("Notes.odt", false, false),
            [FileEntry::Open, FileEntry::SaveCopy]
        );
    }

    #[test]
    fn the_copy_is_the_attachments_bytes_unchanged() {
        let dir = suite_common_core::mail::staging_dir().unwrap();
        let path = dir.join("signed.pdf");
        let bytes = b"%PDF-1.7\r\n\x00\xff\xfe not text\n%%EOF\n%%EOF";
        std::fs::write(&path, bytes).unwrap();
        let read = read_attachment(&path);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(&*read.unwrap(), bytes);
    }

    #[test]
    fn a_missing_file_is_an_error_with_a_reason() {
        let dir = suite_common_core::mail::staging_dir().unwrap();
        let read = read_attachment(&dir.join("gone.pdf"));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!read.unwrap_err().is_empty());
    }
}
