//! Whether Lifafa, the mail app of the suite, is installed.
//!
//! Whether it is does not change while Mandelbrot runs, so the session bus is
//! asked once. Every caller, however many rows of a timeline ask at the same
//! time, shares that one answer.

use std::{
    cell::{Cell, RefCell},
    future::Future,
};

use futures_util::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
use gtk::gio;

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
    static INSTALLED: Lookup = Lookup::default();
}

/// Whether Lifafa is installed, if that is already known.
pub(crate) fn installed_if_known() -> Option<bool> {
    INSTALLED.with(Lookup::known)
}

/// Whether Lifafa is installed: its name is on the session bus, running or
/// startable. Inside Flatpak this needs `--talk-name=org.tunaos.lifafa`.
pub(crate) fn installed() -> impl Future<Output = bool> {
    if let Some(answer) = installed_if_known() {
        return async move { answer }.boxed_local();
    }

    let pending = INSTALLED.with(|lookup| lookup.join(|| ask_the_bus().boxed_local()));
    async move {
        let answer = pending.await;
        INSTALLED.with(|lookup| lookup.finish(answer));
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

    /// Ask `callers` times at once, with a lookup that answers `answer`.
    /// Returns the answers and how many times the lookup was started.
    fn ask(lookup: &Lookup, callers: usize, answer: bool) -> (Vec<bool>, usize) {
        let started = Rc::new(Cell::new(0));
        let asks = (0..callers).map(|_| async {
            if let Some(answer) = lookup.known() {
                return answer;
            }
            let started = started.clone();
            let result = lookup
                .join(move || {
                    started.set(started.get() + 1);
                    async move {
                        // A bus reply is not there at the first poll.
                        yield_once().await;
                        answer
                    }
                    .boxed_local()
                })
                .await;
            lookup.finish(result);
            result
        });
        let answers = gtk::glib::MainContext::new().block_on(join_all(asks));
        (answers, started.get())
    }

    #[test]
    fn many_rows_asking_at_once_start_one_lookup() {
        let lookup = Lookup::default();
        let (answers, started) = ask(&lookup, 50, true);
        assert_eq!(started, 1);
        assert_eq!(answers, vec![true; 50]);
    }

    #[test]
    fn the_answer_is_kept_after_the_lookup() {
        let lookup = Lookup::default();
        assert_eq!(lookup.known(), None);
        ask(&lookup, 2, false);
        assert_eq!(lookup.known(), Some(false));
        assert!(lookup.pending.borrow().is_none());
    }
}
