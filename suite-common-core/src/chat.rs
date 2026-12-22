// chat.rs — what "Share to Chat" hands to Mandelbrot, the suite's chat app.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// The app that shares names a file; which room it goes to is chosen in
// Mandelbrot, which also asks before it sends anything (its `share-file`
// action, mandelbrot/src/hand_off.rs). This module is the GTK-free half: the
// names both sides agree on, and the path under which a file handed over
// through the Documents portal is seen.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Mandelbrot's application id, which is its bus name.
pub const APP_ID: &str = "org.tunaos.mandelbrot";
/// The object path of its `org.freedesktop.Application` interface.
pub const OBJECT_PATH: &str = "/org/tunaos/mandelbrot";
/// Its action that shares a file: `(ss)`, a path and a room.
pub const SHARE_FILE: &str = "share-file";
/// The room parameter that lets the person choose the room in Mandelbrot.
pub const ASK_FOR_ROOM: &str = "";

/// Whether Mandelbrot is running or can be started, going by the names on the
/// session bus and those the bus can start.
pub fn is_available<S: AsRef<str>>(names: &[S]) -> bool {
    names.iter().any(|name| name.as_ref() == APP_ID)
}

/// Where the Documents portal shows the document `id` for the file `name`,
/// `mount` being its mount point (`/run/user/<uid>/doc`). `None` when the
/// portal's answer does not name one plain directory.
pub fn document_path(mount: &Path, id: &str, name: &OsStr) -> Option<PathBuf> {
    let plain = |part: &OsStr| {
        let mut parts = Path::new(part).components();
        matches!(parts.next(), Some(std::path::Component::Normal(only)) if only == part) && parts.next().is_none()
    };
    (mount.is_absolute() && plain(OsStr::new(id)) && plain(name)).then(|| mount.join(id).join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mandelbrot_is_found_by_its_exact_name() {
        assert!(is_available(&["org.gnome.Shell", "org.tunaos.mandelbrot"]));
        assert!(!is_available(&["org.tunaos.mandelbrot.Devel", "org.tunaos.decks"]));
        assert!(!is_available::<&str>(&[]));
    }

    #[test]
    fn a_document_is_seen_under_its_id() {
        let mount = Path::new("/run/user/1000/doc");
        assert_eq!(
            document_path(mount, "1a2b3c", OsStr::new("Budget 2026.xlsx")).as_deref(),
            Some(Path::new("/run/user/1000/doc/1a2b3c/Budget 2026.xlsx"))
        );
        for (id, name) in [("", "a.txt"), ("..", "a.txt"), ("a/b", "a.txt"), ("a/", "a.txt"), ("a", ""), ("a", "../b.txt")] {
            assert_eq!(document_path(mount, id, OsStr::new(name)), None, "{id:?} {name:?}");
        }
        assert_eq!(document_path(Path::new("doc"), "a", OsStr::new("b")), None);
    }
}
