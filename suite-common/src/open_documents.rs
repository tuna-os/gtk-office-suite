// SPDX-License-Identifier: GPL-3.0-or-later
//! Open documents that outlive a logout or a crash (tuna-os/tuna-desktop#4016).
//!
//! A desktop that restores the session starts the app again after a login;
//! this is what lets the app come back with its documents. It needs nothing
//! from the desktop but the app's launch, so it works after a crash too.
//!
//! - The open files and the place in each are recorded every few seconds
//!   (`suite_common_core::session`). Closing a document, or quitting, takes
//!   it off the record.
//! - Unsaved work is the autosave snapshots' business. When the session is
//!   about to end, or the app is told to stop, one more is written, so that
//!   the edits since the last tick are not lost. The person's own file is
//!   never written.

use gtk4::{self as gtk, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub use suite_common_core::session::{OpenDocument, Place};
use suite_common_core::session::{take_interrupted, SessionFile};

/// How often the record is brought up to date.
const INTERVAL: Duration = Duration::from_secs(5);
/// How long reopened documents must have been up before they are recorded
/// again: one that takes the app down must not do so at every launch.
const SETTLE: Duration = Duration::from_secs(10);

struct Tracked {
    window: glib::WeakRef<gtk::Window>,
    autosave: Box<dyn Fn()>,
    documents: Box<dyn Fn() -> Vec<OpenDocument>>,
}

thread_local! {
    static WINDOWS: RefCell<Vec<Rc<Tracked>>> = const { RefCell::new(Vec::new()) };
    /// Nothing is recorded before this, but at the end of the session.
    static SETTLED: Cell<Option<Instant>> = const { Cell::new(None) };
    static QUIT_BY_PERSON: Cell<bool> = const { Cell::new(false) };
}

/// Track `window`'s documents for as long as it is one of the
/// application's. `autosave` writes a snapshot of its unsaved work.
pub fn track(
    window: &impl IsA<gtk::Window>,
    autosave: impl Fn() + 'static,
    documents: impl Fn() -> Vec<OpenDocument> + 'static,
) {
    let tracked = Tracked {
        window: window.as_ref().downgrade(),
        autosave: Box::new(autosave),
        documents: Box::new(documents),
    };
    WINDOWS.with_borrow_mut(|windows| {
        windows.retain(|t| t.window.upgrade().is_some());
        windows.push(Rc::new(tracked));
    });
}

/// `path` as a later launch can open it. The local copy of a remote
/// document is none: on its own it no longer stands for its location.
pub fn reopenable(path: Option<PathBuf>) -> Option<PathBuf> {
    path.filter(|p| p.to_str().is_some() && crate::locations::remote_uri(p).is_none())
}

/// Record `app`'s documents in `state_dir`, from now until it ends.
pub fn install(app: &impl IsA<gtk::Application>, state_dir: PathBuf) {
    let app = app.as_ref();
    let file = Rc::new(SessionFile::new(&state_dir, &crate::autosave::new_doc_id()));

    // Asks the session manager, through the portal inside a Flatpak, to say
    // when the session is about to end.
    app.set_register_session(true);
    let session = file.clone();
    app.connect_query_end(move |app| end(app, &session));

    let session = file.clone();
    app.connect_shutdown(move |app| {
        if QUIT_BY_PERSON.get() {
            report(session.save(&[]));
        } else {
            // With no windows left this records none: they were closed.
            end(app, &session);
        }
    });

    let weak = app.downgrade();
    glib::timeout_add_local(INTERVAL, move || {
        let Some(app) = weak.upgrade() else { return glib::ControlFlow::Break };
        if SETTLED.get().is_none_or(|at| Instant::now() >= at) {
            report(file.save(&open_documents(&app)));
        }
        glib::ControlFlow::Continue
    });
}

/// The person chose Quit: none of this is to come back.
pub fn quit_by_person() {
    QUIT_BY_PERSON.set(true);
}

/// The documents to reopen: those of the last launch, if it was cut short.
/// They are handed out once.
pub fn take(state_dir: &std::path::Path) -> Vec<OpenDocument> {
    let mut documents = take_interrupted(state_dir);
    // Snapshots are matched by `doc_id`; a file that is gone is not missed.
    for document in &mut documents {
        document.path = document.path.take().filter(|p| p.is_file());
    }
    if !documents.is_empty() {
        SETTLED.set(Some(Instant::now() + SETTLE));
    }
    documents
}

/// Forget them: the app was started to open something else.
pub fn discard(state_dir: &std::path::Path) {
    take_interrupted(state_dir);
}

/// Run `go` once `widget` is laid out, which scrolling needs.
pub fn when_laid_out(widget: &impl IsA<gtk::Widget>, go: impl Fn() + 'static) {
    let frames = Cell::new(0);
    widget.as_ref().add_tick_callback(move |widget, _| {
        if widget.width() == 0 || widget.height() == 0 {
            return glib::ControlFlow::Continue;
        }
        frames.set(frames.get() + 1);
        if frames.get() < 3 {
            return glib::ControlFlow::Continue;
        }
        go();
        glib::ControlFlow::Break
    });
}

fn end(app: &gtk::Application, file: &SessionFile) {
    for tracked in tracked(app) {
        (tracked.autosave)();
    }
    report(file.save(&open_documents(app)));
}

fn tracked(app: &gtk::Application) -> Vec<Rc<Tracked>> {
    let open = app.windows();
    WINDOWS.with_borrow(|windows| {
        windows.iter().filter(|t| t.window.upgrade().is_some_and(|w| open.contains(&w))).cloned().collect()
    })
}

fn open_documents(app: &gtk::Application) -> Vec<OpenDocument> {
    // The window used last, whether or not it has the focus now: a logout is
    // asked for in a dialog that has it.
    let front = app.active_window();
    let mut all = Vec::new();
    for tracked in tracked(app) {
        let in_front = tracked.window.upgrade() == front;
        all.extend((tracked.documents)().into_iter().map(|mut document| {
            document.active &= in_front;
            document
        }));
    }
    all
}

/// Nobody can act on a failure here, and it costs no work: a log line.
fn report(result: Result<(), String>) {
    if let Err(reason) = result {
        eprintln!("session: could not record the open documents: {reason}");
    }
}
