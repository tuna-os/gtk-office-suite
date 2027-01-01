// session.rs — the documents an app had open, for the launch after a logout
// or a crash.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// `autosave` brings back work that was never saved. This remembers the rest:
// which files were open, and the place in each. It holds no content, so
// losing it costs a few clicks and never work.
//
// Each launch writes one file of its own in the app's state directory and
// holds an advisory lock beside it. A launch that ends because the person
// closed its windows removes the file; one that is killed (a logout, a crash)
// leaves it, unlocked, for the next launch.

use crate::atomic_save::atomic_write_bytes;
use crate::autosave::try_lock_exclusive;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};

/// Where in a document the person was.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Place {
    /// Letters: the caret, in characters from the start.
    Caret(i32),
    /// Tables: the active cell of the active sheet.
    Cell { sheet: usize, row: usize, col: usize },
    /// Decks: the slide shown.
    Slide(usize),
}

/// One open document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenDocument {
    /// Its autosave slot, which matches it to its snapshot if it has one.
    pub doc_id: String,
    /// Its file; `None` if it was never saved, or has no path that a later
    /// launch can open.
    pub path: Option<PathBuf>,
    pub place: Place,
    /// Whether it was the one in front.
    pub active: bool,
}

const SUFFIX: &str = ".session";
/// Not `.lock`, which marks the owner of an autosave slot.
const LOCK_SUFFIX: &str = ".session-owner";

/// This launch's record of its open documents.
pub struct SessionFile {
    path: PathBuf,
    lock_path: PathBuf,
    owner: RefCell<Option<fs::File>>,
    written: RefCell<Vec<OpenDocument>>,
}

impl SessionFile {
    /// `launch` must differ between launches; an autosave document id does.
    pub fn new(state_dir: &Path, launch: &str) -> Self {
        Self {
            path: state_dir.join(format!("{launch}{SUFFIX}")),
            lock_path: state_dir.join(format!("{launch}{LOCK_SUFFIX}")),
            owner: RefCell::default(),
            written: RefCell::default(),
        }
    }

    /// Record that exactly `documents` are open. With none open there is
    /// nothing to come back to, and the file goes. An unchanged list writes
    /// nothing, so this can run on a timer.
    pub fn save(&self, documents: &[OpenDocument]) -> Result<(), String> {
        if *self.written.borrow() == documents {
            return Ok(());
        }
        if documents.is_empty() {
            remove(&self.path)?;
            // Best-effort: an owner file with no record beside it is inert.
            let _ = remove(&self.lock_path);
            self.owner.take();
        } else {
            // The lock first, so that no other launch finds the file unowned.
            self.claim()?;
            let json = serde_json::to_vec(documents).map_err(|e| e.to_string())?;
            atomic_write_bytes(&self.path, &json)?;
        }
        *self.written.borrow_mut() = documents.to_vec();
        Ok(())
    }

    fn claim(&self) -> Result<(), String> {
        if self.owner.borrow().is_some() {
            return Ok(());
        }
        let dir = self.path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
        let file = open_lock(&self.lock_path, true)
            .map_err(|e| format!("Cannot create {}: {e}", self.lock_path.display()))?;
        // Where locking does not work, another launch may reopen these too.
        let _ = try_lock_exclusive(&file);
        *self.owner.borrow_mut() = Some(file);
        Ok(())
    }
}

/// The documents of the last launch that did not end in order, in the order
/// they were in. Every such record is removed first, whether or not it is
/// used, so that a document that takes the app down when it opens does so
/// once and not at every launch.
pub fn take_interrupted(state_dir: &Path) -> Vec<OpenDocument> {
    let Ok(entries) = fs::read_dir(state_dir) else { return Vec::new() };
    let mut newest: Option<(std::time::SystemTime, Vec<OpenDocument>)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(launch) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(SUFFIX)) else {
            continue;
        };
        let lock_path = state_dir.join(format!("{launch}{LOCK_SUFFIX}"));
        let owner = open_lock(&lock_path, false);
        if owner.as_ref().is_ok_and(|file| matches!(try_lock_exclusive(file), Ok(false))) {
            continue; // Another window of the app, still running, has these open.
        }
        let written = entry.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        let documents = fs::read(&path).ok().and_then(|raw| serde_json::from_slice(&raw).ok());
        if remove(&path).is_err() {
            continue;
        }
        let _ = remove(&lock_path);
        if let Some(documents) = documents {
            if newest.as_ref().is_none_or(|(when, _)| written > *when) {
                newest = Some((written, documents));
            }
        }
    }
    newest.map(|(_, documents)| documents).unwrap_or_default()
}

fn open_lock(path: &Path, create: bool) -> std::io::Result<fs::File> {
    fs::OpenOptions::new().read(true).write(true).create(create).truncate(false).open(path)
}

fn remove(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Cannot remove {}: {e}", path.display())),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(id: &str, caret: i32) -> OpenDocument {
        OpenDocument {
            doc_id: id.into(),
            path: Some(format!("/home/me/{id}.odt").into()),
            place: Place::Caret(caret),
            active: false,
        }
    }

    fn files(dir: &Path) -> Vec<String> {
        fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect()
    }

    #[test]
    fn a_killed_launchs_documents_come_back_once_and_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let open = [document("a", 12), document("b", 0)];
        let killed = SessionFile::new(dir.path(), "one");
        killed.save(&open).unwrap();
        drop(killed); // The kernel releases a dead process's lock the same way.

        assert_eq!(take_interrupted(dir.path()), open);
        assert_eq!(take_interrupted(dir.path()), [], "a document that crashes the app must not do it at every launch");
        assert_eq!(files(dir.path()), [""; 0], "nothing is left behind");
    }

    #[test]
    fn closing_every_document_leaves_nothing_to_come_back() {
        let dir = tempfile::tempdir().unwrap();
        let session = SessionFile::new(dir.path(), "one");
        session.save(&[document("a", 1)]).unwrap();
        session.save(&[]).unwrap();
        assert_eq!(files(dir.path()), [""; 0]);
        session.save(&[document("b", 2)]).unwrap();
        drop(session);
        assert_eq!(take_interrupted(dir.path()), [document("b", 2)], "and a later document is recorded again");
    }

    #[test]
    fn a_running_apps_documents_are_not_taken() {
        let dir = tempfile::tempdir().unwrap();
        let running = SessionFile::new(dir.path(), "one");
        running.save(&[document("a", 1)]).unwrap();
        assert_eq!(take_interrupted(dir.path()), []);
        drop(running);
        assert_eq!(take_interrupted(dir.path()), [document("a", 1)]);
    }

    #[test]
    fn a_damaged_record_is_dropped_and_other_files_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("bad.session"), b"{not json").unwrap();
        fs::write(dir.path().join("work.snapshot"), b"unsaved work").unwrap();
        assert_eq!(take_interrupted(dir.path()), []);
        assert_eq!(files(dir.path()), ["work.snapshot"]);
    }

    #[test]
    fn no_state_directory_is_no_documents() {
        assert_eq!(take_interrupted(Path::new("/nonexistent/office")), []);
    }
}
