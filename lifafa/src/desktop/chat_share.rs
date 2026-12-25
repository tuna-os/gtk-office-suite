//! **Share to Chat…** for a received attachment (#3279). Fork-only code.
//!
//! A copy of the attachment goes to Mandelbrot through
//! `suite_common::chat_share`, which grants it that one file through the
//! Documents portal. Mandelbrot asks for the room, and nothing is sent before
//! the person confirms there.

use crate::i18n::i18n;
use crate::models::Attachment;
use crate::ui::context_menu::MenuEntry;
use gtk::gio;
use gtk::prelude::*;
use suite_common::chat_share;

thread_local! {
    /// Enabled while Mandelbrot is on the session bus.
    static OFFERED: gio::SimpleAction = {
        let action = gio::SimpleAction::new("share-attachment-to-chat", None);
        chat_share::enable_while_running(&action);
        action
    };
}

/// Start watching for Mandelbrot. The answer comes later, so this is asked
/// for before the first menu opens.
pub(crate) fn watch() {
    OFFERED.with(|_| {});
}

/// The attachment menu's "Share to Chat…", or `None` while Mandelbrot is not
/// running.
pub(crate) fn menu_entry(att: &Attachment, window: Option<gtk::Window>) -> Option<MenuEntry> {
    if !OFFERED.with(|action| action.is_enabled()) {
        return None;
    }
    let (name, data) = (att.name.clone(), att.data.clone());
    Some(
        MenuEntry::new(i18n("Share to Chat…"), move || {
            share(&name, &data, window.clone())
        })
        .icon("mail-send-symbolic"),
    )
}

/// Offer a copy of the attachment to the room chosen in Mandelbrot.
fn share(name: &str, data: &[u8], window: Option<gtk::Window>) {
    let failed = move |e: String| {
        crate::ui::dialog::alert(window.as_ref(), &i18n("Could Not Share to Chat"), &e);
    };
    let written = chat_share::staging_dir().and_then(|dir| {
        let path = dir.join(safe_file_name(name));
        std::fs::write(&path, data).map(|()| path)
    });
    match written {
        Ok(path) => chat_share::share_file(path, None, move |result| {
            if let Err(e) = result {
                failed(e);
            }
        }),
        Err(e) => failed(e.to_string()),
    }
}

/// The most bytes a file name keeps, under the 255 a file system takes.
const NAME_BYTES: usize = 200;

/// The sender's name for an attachment as one file name that can be created.
/// Path separators and control characters become `_`, and a name that is too
/// long is cut before its extension, which tells the type of the file.
fn safe_file_name(name: &str) -> String {
    let name: String = name
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    if matches!(name.as_str(), "" | "." | "..") {
        return "attachment".to_string();
    }
    if name.len() <= NAME_BYTES {
        return name;
    }
    let extension = name
        .rfind('.')
        .map(|dot| &name[dot..])
        .filter(|extension| extension.len() <= 20)
        .unwrap_or("");
    let mut end = NAME_BYTES - extension.len();
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{extension}", &name[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ordinary_name_is_kept() {
        for name in [
            "report.pdf",
            "Q3 plan (final).pptx",
            "Überblick.odt",
            ".profile",
        ] {
            assert_eq!(safe_file_name(name), name);
        }
    }

    #[test]
    fn a_name_cannot_lead_out_of_its_directory() {
        assert_eq!(safe_file_name("../../etc/passwd"), ".._.._etc_passwd");
        assert_eq!(safe_file_name("/etc/passwd"), "_etc_passwd");
        assert_eq!(safe_file_name("a\\b.txt"), "a_b.txt");
        assert_eq!(safe_file_name("a\0b\nc\u{7f}.txt"), "a_b_c_.txt");
    }

    #[test]
    fn a_name_that_is_no_file_gets_one() {
        for name in ["", ".", "..", "   "] {
            assert_eq!(safe_file_name(name), "attachment", "{name:?}");
        }
    }

    #[test]
    fn a_long_name_is_cut_but_keeps_its_extension() {
        let dir = suite_common_core::mail::staging_dir().unwrap();
        for name in [
            format!("{}.pdf", "a".repeat(400)),
            format!("{}.pdf", "é".repeat(400)),
        ] {
            let safe = safe_file_name(&name);
            assert!(safe.len() <= 200 && safe.ends_with(".pdf"), "{safe}");
            std::fs::write(dir.join(safe), b"x").unwrap();
        }
        // An "extension" too long to keep is cut like the rest.
        let safe = safe_file_name(&format!("a.{}", "b".repeat(400)));
        assert_eq!(safe.len(), 200);
        std::fs::write(dir.join(safe), b"x").unwrap();
    }
}
