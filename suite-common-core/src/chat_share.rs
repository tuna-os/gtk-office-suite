// chat_share.rs — what "Share to Chat" hands to Mandelbrot.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// The GTK-free half of INTEGRATION-PLAN A3: the parameter of Mandelbrot's
// `share-file(path, room)` action (its side of the contract is
// `mandelbrot/src/hand_off.rs`), where the Documents portal shows a file it
// was given, and the private copy the portal is given.

use std::path::{Path, PathBuf};
use std::time::Duration;

const STAGING_PREFIX: &str = "office-chat-";

/// A file to offer to a chat room. Mandelbrot shows it in the room's composer
/// and sends nothing before the person confirms there.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShareRequest {
    path: String,
    room: String,
}

impl ShareRequest {
    /// Offer the file at `path` to `room`, a room ID or alias, or to the one
    /// the person chooses in Mandelbrot when `room` is `None`.
    pub fn new(path: &Path, room: Option<&str>) -> Result<Self, String> {
        let text = path.to_str().ok_or("the file's path is not text")?;
        if !path.is_absolute() {
            return Err(format!("`{text}` is not an absolute path"));
        }
        Ok(ShareRequest { path: text.to_string(), room: room.unwrap_or_default().to_string() })
    }

    /// The action's parameter, `(path, room)`.
    pub fn parameter(&self) -> (&str, &str) {
        (&self.path, &self.room)
    }
}

/// Where the Documents portal shows document `id`, named `name`, given the
/// `mountpoint` it reported (a byte string that ends in NUL).
pub fn portal_path(mountpoint: &[u8], id: &str, name: &str) -> Option<PathBuf> {
    let mountpoint = std::str::from_utf8(mountpoint).ok()?.trim_end_matches('\0');
    if mountpoint.is_empty() || id.is_empty() {
        return None;
    }
    Some(Path::new(mountpoint).join(id).join(name))
}

/// A new directory for the copy to share, readable by this user only, under
/// `cache_dir`. The copy has to outlive the app, because Mandelbrot reads it
/// when the person confirms, so copies older than `keep` are removed here.
pub fn staging_dir(cache_dir: &Path, keep: Duration) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(cache_dir)?;
    for entry in std::fs::read_dir(cache_dir)?.flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with(STAGING_PREFIX);
        let old = || entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > keep));
        if ours && old() {
            // A copy that cannot be removed now is tried again next time.
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    crate::mail::staging_dir_in(cache_dir, STAGING_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_without_a_room_leaves_the_choice_to_mandelbrot() {
        let request = ShareRequest::new(Path::new("/run/user/1000/doc/ab12/Q3 plan.pptx"), None).unwrap();
        assert_eq!(request.parameter(), ("/run/user/1000/doc/ab12/Q3 plan.pptx", ""));
    }

    #[test]
    fn a_request_can_name_its_room() {
        let request = ShareRequest::new(Path::new("/x/a.pptx"), Some("!abc:example.org")).unwrap();
        assert_eq!(request.parameter(), ("/x/a.pptx", "!abc:example.org"));
    }

    #[test]
    fn a_relative_path_is_refused() {
        assert!(ShareRequest::new(Path::new("a.pptx"), None).is_err());
        assert!(ShareRequest::new(Path::new(""), None).is_err());
    }

    #[test]
    fn a_portal_document_is_under_the_mountpoint_by_its_id() {
        assert_eq!(
            portal_path(b"/run/user/1000/doc\0", "ab12", "Q3 plan.pptx"),
            Some(PathBuf::from("/run/user/1000/doc/ab12/Q3 plan.pptx"))
        );
    }

    #[test]
    fn a_portal_reply_without_a_mountpoint_or_id_gives_no_path() {
        assert_eq!(portal_path(b"\0", "ab12", "a.pptx"), None);
        assert_eq!(portal_path(b"/run/user/1000/doc\0", "", "a.pptx"), None);
    }

    #[test]
    fn a_copy_is_staged_in_a_private_directory_of_its_own() {
        let cache = tempfile::tempdir().unwrap();
        let day = Duration::from_secs(86_400);
        let (a, b) = (staging_dir(cache.path(), day).unwrap(), staging_dir(cache.path(), day).unwrap());
        assert_ne!(a, b);
        assert!(a.is_dir() && b.is_dir() && a.starts_with(cache.path()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&a).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }

    #[test]
    fn staging_removes_only_the_copies_older_than_it_keeps() {
        let cache = tempfile::tempdir().unwrap();
        let old = staging_dir(cache.path(), Duration::from_secs(86_400)).unwrap();
        std::fs::write(old.join("a.pptx"), b"PK").unwrap();
        let other = old.parent().unwrap().join("not-ours");
        std::fs::create_dir(&other).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let new = staging_dir(cache.path(), Duration::ZERO).unwrap();
        assert!(!old.exists(), "an old copy is removed");
        assert!(new.is_dir() && other.is_dir());
    }
}
