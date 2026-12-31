//! Lifafa, the mail app of the suite: whether it is installed, and the calls
//! to it.
//!
//! Whether it is installed does not change while Mandelbrot runs, so the
//! session bus is asked once. Every caller, however many rows of a timeline ask
//! at the same time, shares that one answer.

use std::{
    cell::{Cell, RefCell},
    future::Future,
    rc::Rc,
};

use futures_util::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
use gtk::{gio, glib, prelude::*};

use crate::hand_off;

/// An answer that is looked up once and then shared.
#[derive(Default)]
struct Lookup {
    /// The answer, once the lookup is done.
    answer: Cell<Option<bool>>,
    /// The lookup, while it runs, for those who ask in the meantime.
    pending: RefCell<Option<Shared<LocalBoxFuture<'static, bool>>>>,
}

impl Lookup {
    /// The answer, if the lookup is done.
    fn known(&self) -> Option<bool> {
        self.answer.get()
    }

    /// The lookup to wait for. `start` is called only by the first caller;
    /// later callers get the same lookup.
    fn join(
        &self,
        start: impl FnOnce() -> LocalBoxFuture<'static, bool>,
    ) -> Shared<LocalBoxFuture<'static, bool>> {
        self.pending
            .borrow_mut()
            .get_or_insert_with(|| start().shared())
            .clone()
    }

    /// Keep the answer of a finished lookup.
    fn finish(&self, answer: bool) {
        self.answer.set(Some(answer));
        self.pending.take();
    }
}

thread_local! {
    static INSTALLED: Rc<Lookup> = Rc::default();
}

/// Whether Lifafa is installed, if that is already known.
pub(crate) fn installed_if_known() -> Option<bool> {
    INSTALLED.with(|lookup| lookup.known())
}

/// Whether Lifafa is installed: its name is on the session bus, running or
/// startable. Inside Flatpak this needs `--talk-name=org.tunaos.lifafa`.
pub(crate) fn installed() -> impl Future<Output = bool> {
    let lookup = INSTALLED.with(Rc::clone);
    installed_with(lookup, || ask_the_bus().boxed_local())
}

/// The body of [`installed()`], with the lookup and the way to start it given,
/// so that the tests go through the same path as the app.
fn installed_with(
    lookup: Rc<Lookup>,
    start: impl FnOnce() -> LocalBoxFuture<'static, bool>,
) -> LocalBoxFuture<'static, bool> {
    if let Some(answer) = lookup.known() {
        return async move { answer }.boxed_local();
    }

    let pending = lookup.join(start);
    async move {
        let answer = pending.await;
        lookup.finish(answer);
        answer
    }
    .boxed_local()
}

async fn ask_the_bus() -> bool {
    let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
        return false;
    };
    let mut names = Vec::new();
    for method in ["ListNames", "ListActivatableNames"] {
        let reply = bus
            .call_future(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                method,
                None,
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await;
        if let Ok(reply) = reply {
            names.extend(reply.get::<(Vec<String>,)>().unwrap_or_default().0);
        }
    }
    hand_off::lifafa_listed(&names)
}

/// Show Lifafa's event editor filled in from `uri`, a `lifafa:new-event` URI,
/// starting Lifafa if it is not running. Nothing is saved or sent by this.
///
/// `widget` provides the token that lets Lifafa's window take focus.
pub(crate) async fn new_event(
    uri: &str,
    widget: &impl IsA<gtk::Widget>,
) -> Result<(), glib::Error> {
    let token = widget
        .display()
        .app_launch_context()
        .startup_notify_id(None::<&gio::AppInfo>, &[]);
    let platform = glib::VariantDict::new(None);
    if let Some(token) = token {
        platform.insert("activation-token", token.as_str());
        platform.insert("desktop-startup-id", token.as_str());
    }
    // `(sava{sv})`: the action, its parameter and the platform data.
    let args = glib::Variant::tuple_from_iter([
        "new-event".to_variant(),
        glib::Variant::array_from_iter::<glib::Variant>([uri.to_variant().to_variant()]),
        platform.end(),
    ]);

    let result = gio::bus_get_future(gio::BusType::Session)
        .await?
        .call_future(
            Some(hand_off::LIFAFA),
            "/org/tunaos/lifafa",
            "org.freedesktop.Application",
            "ActivateAction",
            Some(&args),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await;
    match result {
        Ok(_) => Ok(()),
        // A Lifafa that is slow to answer still opens the editor.
        Err(error)
            if error.matches(gio::IOErrorEnum::TimedOut)
                || error.matches(gio::DBusError::NoReply)
                || error.matches(gio::DBusError::Timeout)
                || error.matches(gio::DBusError::TimedOut) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use futures_util::future::join_all;

    use super::*;

    /// Pending at the first poll, ready at the second.
    async fn yield_once() {
        let mut yielded = false;
        std::future::poll_fn(|cx| {
            if yielded {
                std::task::Poll::Ready(())
            } else {
                yielded = true;
                cx.waker().wake_by_ref();
                std::task::Poll::Pending
            }
        })
        .await;
    }

    /// Ask `callers` times at once through [`installed_with`], with a lookup
    /// that answers `answer`. Returns the answers and how many times the
    /// lookup was started.
    fn ask(lookup: &Rc<Lookup>, callers: usize, answer: bool) -> (Vec<bool>, usize) {
        let started = Rc::new(Cell::new(0));
        let asks = (0..callers).map(|_| {
            let started = started.clone();
            installed_with(lookup.clone(), move || {
                started.set(started.get() + 1);
                async move {
                    // A bus reply is not there at the first poll.
                    yield_once().await;
                    answer
                }
                .boxed_local()
            })
        });
        let answers = gtk::glib::MainContext::new().block_on(join_all(asks));
        (answers, started.get())
    }

    #[test]
    fn many_rows_asking_at_once_start_one_lookup() {
        let lookup = Rc::new(Lookup::default());
        let (answers, started) = ask(&lookup, 50, true);
        assert_eq!(started, 1);
        assert_eq!(answers, vec![true; 50]);
    }

    #[test]
    fn the_answer_is_kept_after_the_lookup() {
        let lookup = Rc::new(Lookup::default());
        assert_eq!(lookup.known(), None);
        let (answers, started) = ask(&lookup, 2, false);
        assert_eq!((answers, started), (vec![false; 2], 1));
        assert_eq!(lookup.known(), Some(false));
        assert!(lookup.pending.borrow().is_none());
    }

    #[test]
    fn a_known_answer_starts_no_lookup() {
        let lookup = Rc::new(Lookup::default());
        ask(&lookup, 1, true);
        let (answers, started) = ask(&lookup, 3, false);
        assert_eq!((answers, started), (vec![true; 3], 0));
    }
}
