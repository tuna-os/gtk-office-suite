//! Repeated requests on behalf of an object.

use std::time::Duration;

use gtk::glib::{self, prelude::*};

/// Make a request now and then every `interval`, and apply each response to the
/// object, for as long as something else keeps the object alive.
///
/// The object is not kept alive while waiting for the request or the interval.
pub(crate) async fn poll_while_alive<T, R>(
    object: glib::WeakRef<T>,
    interval: Duration,
    mut request: impl AsyncFnMut() -> R,
    apply: impl Fn(&T, R),
) where
    T: ObjectType,
{
    loop {
        let response = request().await;

        // The strong reference must not be held across an `await`.
        let Some(strong) = object.upgrade() else {
            break;
        };
        apply(&strong, response);
        drop(strong);

        glib::timeout_future(interval).await;
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use super::*;

    #[test]
    fn does_not_keep_the_object_alive() {
        let context = glib::MainContext::new();
        let object = glib::Object::new::<glib::Object>();
        let weak = object.downgrade();
        let applied = Rc::new(Cell::new(0));

        let task = context.spawn_local(poll_while_alive(
            object.downgrade(),
            Duration::from_millis(1),
            async || (),
            {
                let applied = applied.clone();
                move |_: &glib::Object, ()| applied.set(applied.get() + 1)
            },
        ));
        while applied.get() < 2 {
            context.iteration(true);
        }

        drop(object);
        assert!(weak.upgrade().is_none(), "the task keeps the object alive");

        // The task ends by itself.
        context.block_on(task).expect("task does not panic");
    }
}
