//! Keeping the computer awake during calls.
//!
//! The [`CallManager`](super::CallManager) holds one [`CallInhibitor`] for all
//! its calls, and updates it with the result of [`inhibit_flags()`] whenever
//! [`connect_activity_changed()`] reports a change.

use gettextrs::gettext;
use gtk::{ApplicationInhibitFlags, gio, glib, glib::clone, prelude::*};
use tracing::{debug, warn};

use super::state::{CallConnectionState, CallParticipant, CallState};

/// What the session must not do while the given calls are in this state.
///
/// Any call keeps the computer from suspending. A call that shows video or a
/// shared screen also keeps the screen on, as long as the window can be seen.
pub(super) fn inhibit_flags<'a>(
    calls: impl IntoIterator<Item = &'a CallState>,
    window_visible: bool,
) -> ApplicationInhibitFlags {
    let mut flags = ApplicationInhibitFlags::empty();

    for call in calls.into_iter().filter(|call| is_ongoing(call)) {
        flags |= ApplicationInhibitFlags::SUSPEND;

        if window_visible && has_video(call) {
            flags |= ApplicationInhibitFlags::IDLE;
        }
    }

    flags
}

/// Whether the given state is the one of an ongoing call.
///
/// The call state of a room exists before the call is joined, for the
/// prescreen, and outlives the call.
fn is_ongoing(state: &CallState) -> bool {
    match state.connection_state() {
        CallConnectionState::Connecting
        | CallConnectionState::Connected
        | CallConnectionState::Reconnecting => true,
        CallConnectionState::Disconnected | CallConnectionState::Failed => false,
    }
}

/// Whether the given call has a camera or a shared screen, local or remote.
///
/// The shared screen of a participant is displayed as their video.
fn has_video(state: &CallState) -> bool {
    state.camera_on()
        || state.screen_shared()
        || state
            .participants()
            .iter::<CallParticipant>()
            .filter_map(Result::ok)
            .any(|participant| participant.video_paintable().is_some())
}

/// Call the given function when the result of [`inhibit_flags()`] might have
/// changed because of the given call.
pub(super) fn connect_activity_changed<F: Fn() + Clone + 'static>(state: &CallState, f: F) {
    state.connect_connection_state_notify(clone!(
        #[strong]
        f,
        move |_| f()
    ));
    state.connect_camera_on_notify(clone!(
        #[strong]
        f,
        move |_| f()
    ));
    state.connect_screen_shared_notify(clone!(
        #[strong]
        f,
        move |_| f()
    ));
    state
        .participants()
        .connect_items_changed(move |participants, position, _, added| {
            for participant in (position..position + added)
                .filter_map(|i| participants.item(i).and_downcast::<CallParticipant>())
            {
                participant.connect_video_paintable_notify(clone!(
                    #[strong]
                    f,
                    move |_| f()
                ));
            }

            f();
        });
}

/// The inhibitor held during calls.
///
/// It is released when this is dropped.
#[derive(Debug)]
pub(super) struct CallInhibitor {
    /// The current flags.
    flags: ApplicationInhibitFlags,
    /// The application and the cookie it returned, if it could inhibit.
    cookie: Option<(glib::WeakRef<gtk::Application>, u32)>,
    /// Whether this must not inhibit anymore.
    closed: bool,
}

impl Default for CallInhibitor {
    fn default() -> Self {
        Self {
            flags: ApplicationInhibitFlags::empty(),
            cookie: None,
            closed: false,
        }
    }
}

impl CallInhibitor {
    /// Hold an inhibitor for the given calls, or release it if they do not
    /// need one.
    ///
    /// Does nothing after [`Self::close()`].
    pub(super) fn update<'a>(&mut self, calls: impl IntoIterator<Item = &'a CallState>) {
        if self.closed {
            return;
        }

        let app = gio::Application::default().and_downcast::<gtk::Application>();
        let window = app
            .as_ref()
            .and_then(|app| app.windows().into_iter().find(WidgetExt::is_visible));

        let flags = inhibit_flags(calls, window.is_some());
        // This is called for every video frame.
        if self.flags == flags {
            return;
        }
        debug!("Inhibiting {flags:?} for calls");

        // Take the new inhibitor before releasing the old one, to leave no gap.
        let cookie = app.filter(|_| !flags.is_empty()).and_then(|app| {
            let cookie = app.inhibit(window.as_ref(), flags, Some(&gettext("Call in progress")));
            if cookie == 0 {
                warn!("Could not inhibit {flags:?} during the call");
                return None;
            }
            Some((app.downgrade(), cookie))
        });

        self.release();
        self.flags = flags;
        self.cookie = cookie;
    }

    /// Release the inhibitor for good: from now on, [`Self::update()`] does
    /// nothing.
    ///
    /// The calls can still change after the application has shut down, and GTK
    /// crashes when an application inhibits then.
    pub(super) fn close(&mut self) {
        self.closed = true;
        self.release();
    }

    /// The current flags.
    #[cfg(test)]
    pub(super) fn flags(&self) -> ApplicationInhibitFlags {
        self.flags
    }

    /// Release the inhibitor, if there is one.
    fn release(&mut self) {
        self.flags = ApplicationInhibitFlags::empty();

        if let Some((app, cookie)) = self.cookie.take()
            && let Some(app) = app.upgrade()
        {
            app.uninhibit(cookie);
        }
    }
}

impl Drop for CallInhibitor {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use gtk::gdk;

    use super::*;

    const NONE: ApplicationInhibitFlags = ApplicationInhibitFlags::empty();
    const SUSPEND: ApplicationInhibitFlags = ApplicationInhibitFlags::SUSPEND;
    const SUSPEND_AND_IDLE: ApplicationInhibitFlags =
        ApplicationInhibitFlags::SUSPEND.union(ApplicationInhibitFlags::IDLE);

    /// A call in the given connection state.
    fn call(connection_state: CallConnectionState) -> CallState {
        let state = CallState::new();
        state.set_connection_state(connection_state);
        state
    }

    #[test]
    fn no_call() {
        assert_eq!(inhibit_flags([], true), NONE);
        assert_eq!(inhibit_flags([&CallState::new()], true), NONE);
    }

    #[test]
    fn prescreen_camera_preview() {
        let state = CallState::new();
        state.set_camera_on(true);
        assert_eq!(inhibit_flags([&state], true), NONE);
    }

    #[test]
    fn voice_call() {
        for connection_state in [
            CallConnectionState::Connecting,
            CallConnectionState::Connected,
            CallConnectionState::Reconnecting,
        ] {
            assert_eq!(inhibit_flags([&call(connection_state)], true), SUSPEND);
        }
    }

    #[test]
    fn local_camera_starts_and_stops() {
        let state = call(CallConnectionState::Connected);
        state.set_camera_on(true);
        assert_eq!(inhibit_flags([&state], true), SUSPEND_AND_IDLE);
        state.set_camera_on(false);
        assert_eq!(inhibit_flags([&state], true), SUSPEND);
    }

    #[test]
    fn shared_screen_starts_and_stops() {
        let state = call(CallConnectionState::Connected);
        state.set_screen_shared(true);
        assert_eq!(inhibit_flags([&state], true), SUSPEND_AND_IDLE);
        state.set_screen_shared(false);
        assert_eq!(inhibit_flags([&state], true), SUSPEND);
    }

    #[gtk::test]
    fn remote_video_starts_and_stops() {
        let state = call(CallConnectionState::Connected);
        let participant = CallParticipant::new("Alice", false);
        state
            .participants()
            .append(&CallParticipant::new("Bob", false));
        state.participants().append(&participant);
        assert_eq!(inhibit_flags([&state], true), SUSPEND);

        participant.set_video_paintable(Some(gdk::Paintable::new_empty(1, 1)));
        assert_eq!(inhibit_flags([&state], true), SUSPEND_AND_IDLE);
        participant.set_video_paintable(None::<gdk::Paintable>);
        assert_eq!(inhibit_flags([&state], true), SUSPEND);
    }

    #[test]
    fn video_call_reconnects() {
        let state = call(CallConnectionState::Reconnecting);
        state.set_camera_on(true);
        assert_eq!(inhibit_flags([&state], true), SUSPEND_AND_IDLE);
    }

    #[test]
    fn video_call_fails() {
        let state = call(CallConnectionState::Connected);
        state.set_camera_on(true);
        state.set_connection_state(CallConnectionState::Failed);
        assert_eq!(inhibit_flags([&state], true), NONE);
    }

    #[test]
    fn video_call_ends() {
        let state = call(CallConnectionState::Connected);
        state.set_camera_on(true);
        state.hang_up();
        assert_eq!(inhibit_flags([&state], true), NONE);
    }

    #[test]
    fn hidden_window() {
        let state = call(CallConnectionState::Connected);
        state.set_camera_on(true);
        state.set_screen_shared(true);
        assert_eq!(inhibit_flags([&state], false), SUSPEND);
    }

    #[test]
    fn one_of_two_calls_ends() {
        let voice = call(CallConnectionState::Connected);
        let video = call(CallConnectionState::Connected);
        video.set_camera_on(true);
        assert_eq!(inhibit_flags([&voice, &video], true), SUSPEND_AND_IDLE);

        video.hang_up();
        assert_eq!(inhibit_flags([&voice, &video], true), SUSPEND);
        voice.hang_up();
        assert_eq!(inhibit_flags([&voice, &video], true), NONE);
    }

    /// Assert that the given inhibitor is closed and holds nothing.
    fn assert_closed(inhibitor: &CallInhibitor) {
        assert_eq!(inhibitor.flags, NONE);
        assert!(inhibitor.cookie.is_none());
    }

    #[gtk::test]
    fn inhibitor_follows_calls() {
        let state = call(CallConnectionState::Connected);
        let mut inhibitor = CallInhibitor::default();
        inhibitor.update([&state]);
        assert_eq!(inhibitor.flags, SUSPEND);

        state.hang_up();
        inhibitor.update([&state]);
        assert_eq!(inhibitor.flags, NONE);
        assert!(inhibitor.cookie.is_none());

        // Only closing it is final: the next call inhibits again.
        state.set_connection_state(CallConnectionState::Connecting);
        inhibitor.update([&state]);
        assert_eq!(inhibitor.flags, SUSPEND);
    }

    #[gtk::test]
    fn closed_inhibitor_ignores_updates() {
        let state = call(CallConnectionState::Connected);
        let mut inhibitor = CallInhibitor::default();
        inhibitor.update([&state]);
        assert_eq!(inhibitor.flags, SUSPEND);

        inhibitor.close();
        assert_closed(&inhibitor);
        inhibitor.update([&state]);
        assert_closed(&inhibitor);
    }

    /// `GApplication` still dispatches pending events after its shutdown, for
    /// example a video frame. GTK crashes if one of them inhibits.
    #[gtk::test]
    fn call_changes_after_shutdown() {
        let state = call(CallConnectionState::Connected);
        let inhibitor = Rc::new(RefCell::new(CallInhibitor::default()));
        let updated_after_shutdown = Rc::new(Cell::new(false));

        let app = gtk::Application::new(None::<&str>, gio::ApplicationFlags::NON_UNIQUE);
        app.set_default();
        // Without a window, the application quits after its activation.
        app.connect_activate(clone!(
            #[strong]
            state,
            #[strong]
            inhibitor,
            move |_| {
                inhibitor.borrow_mut().update([&state]);
                assert_eq!(inhibitor.borrow().flags, SUSPEND);
            }
        ));
        app.connect_shutdown(clone!(
            #[strong]
            inhibitor,
            #[strong]
            updated_after_shutdown,
            move |_| {
                inhibitor.borrow_mut().close();

                glib::idle_add_local_once(clone!(
                    #[strong]
                    state,
                    #[strong]
                    inhibitor,
                    #[strong]
                    updated_after_shutdown,
                    move || {
                        inhibitor.borrow_mut().update([&state]);
                        updated_after_shutdown.set(true);
                    }
                ));
            }
        ));
        app.run_with_args::<&str>(&[]);

        assert!(updated_after_shutdown.get());
        assert_closed(&inhibitor.borrow());
    }

    /// Every change the flags depend on is reported.
    #[gtk::test]
    fn reports_activity_changes() {
        let state = CallState::new();
        let changes = Rc::new(Cell::new(0));
        connect_activity_changed(
            &state,
            clone!(
                #[strong]
                changes,
                move || changes.set(changes.get() + 1)
            ),
        );
        let assert_reported = |what: &str| {
            assert!(changes.take() > 0, "{what} should be reported");
        };

        state.set_connection_state(CallConnectionState::Connected);
        assert_reported("the connection state");
        state.set_camera_on(true);
        assert_reported("the local camera");
        state.set_screen_shared(true);
        assert_reported("the shared screen");

        let participant = CallParticipant::new("Alice", false);
        state.participants().append(&participant);
        assert_reported("a new participant");
        participant.set_video_paintable(Some(gdk::Paintable::new_empty(1, 1)));
        assert_reported("a remote video");
        state.participants().remove_all();
        assert_reported("a participant who left");

        state.hang_up();
        assert_reported("the end of the call");
    }
}
