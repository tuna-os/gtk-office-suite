//! Keep the computer awake during a call.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gettextrs::gettext;
use gtk::{gio, glib, glib::clone, prelude::*};
use tracing::debug;

use super::{CallConnectionState, CallParticipant, CallState};
use crate::Application;

/// What a call needs to prevent the session from doing.
///
/// During any call, the computer must not suspend. The screen must also stay on
/// when there is something to look at: our own camera, a shared screen, or the
/// video of someone else. A window that is hidden shows nothing.
fn flags_for_call(state: &CallState, is_window_visible: bool) -> gtk::ApplicationInhibitFlags {
    let is_ongoing = match state.connection_state() {
        CallConnectionState::Connecting
        | CallConnectionState::Connected
        | CallConnectionState::Reconnecting => true,
        // The camera can be on before joining the call, to preview it.
        CallConnectionState::Disconnected | CallConnectionState::Failed => false,
    };
    if !is_ongoing {
        return gtk::ApplicationInhibitFlags::empty();
    }

    let has_video = state.camera_on()
        || state.screen_shared()
        || state
            .participants()
            .iter::<CallParticipant>()
            .filter_map(Result::ok)
            .any(|participant| participant.video_paintable().is_some());

    if has_video && is_window_visible {
        gtk::ApplicationInhibitFlags::SUSPEND | gtk::ApplicationInhibitFlags::IDLE
    } else {
        gtk::ApplicationInhibitFlags::SUSPEND
    }
}

/// Keeps the computer awake for a call, for as long as it exists and the call
/// needs it.
pub(super) struct CallInhibitor {
    inner: Rc<Inner>,
    state_handlers: Vec<glib::SignalHandlerId>,
    participants_handler: Option<glib::SignalHandlerId>,
    application_handler: Option<glib::SignalHandlerId>,
}

impl CallInhibitor {
    /// Keep the computer awake for the call with the given state.
    pub(super) fn new(state: &CallState) -> Self {
        let application = Application::default().upcast::<gtk::Application>();
        let inner = Rc::new(Inner {
            application: application.clone(),
            state: state.clone(),
            held: Cell::default(),
            window_handlers: RefCell::default(),
        });

        let state_handlers = vec![
            state.connect_connection_state_notify(clone!(
                #[weak]
                inner,
                move |_| {
                    inner.update();
                }
            )),
            state.connect_camera_on_notify(clone!(
                #[weak]
                inner,
                move |_| {
                    inner.update();
                }
            )),
            state.connect_screen_shared_notify(clone!(
                #[weak]
                inner,
                move |_| {
                    inner.update();
                }
            )),
        ];

        let participants = state.participants();
        let participants_handler = participants.connect_items_changed(clone!(
            #[weak]
            inner,
            move |participants, position, _, added| {
                inner.watch_participants(participants, position, added);
                inner.update();
            }
        ));
        inner.watch_participants(&participants, 0, participants.n_items());

        let application_handler = application.connect_window_added(clone!(
            #[weak]
            inner,
            move |_, window| {
                inner.watch_window(window);
                inner.update();
            }
        ));
        for window in application.windows() {
            inner.watch_window(&window);
        }

        inner.update();

        Self {
            inner,
            state_handlers,
            participants_handler: Some(participants_handler),
            application_handler: Some(application_handler),
        }
    }
}

impl Drop for CallInhibitor {
    fn drop(&mut self) {
        for handler in self.state_handlers.drain(..) {
            self.inner.state.disconnect(handler);
        }
        if let Some(handler) = self.participants_handler.take() {
            self.inner.state.participants().disconnect(handler);
        }
        if let Some(handler) = self.application_handler.take() {
            self.inner.application.disconnect(handler);
        }
        for (window, handler) in self.inner.window_handlers.take() {
            if let Some(window) = window.upgrade() {
                window.disconnect(handler);
            }
        }

        self.inner.set_flags(gtk::ApplicationInhibitFlags::empty());
    }
}

struct Inner {
    application: gtk::Application,
    state: CallState,
    /// The flags that are inhibited, and the cookie to stop it.
    held: Cell<Option<(gtk::ApplicationInhibitFlags, u32)>>,
    window_handlers: RefCell<Vec<(glib::WeakRef<gtk::Window>, glib::SignalHandlerId)>>,
}

impl Inner {
    /// Watch whether the given window is visible.
    fn watch_window(self: &Rc<Self>, window: &gtk::Window) {
        let handler = window.connect_visible_notify(clone!(
            #[weak(rename_to = inner)]
            self,
            move |_| {
                inner.update();
            }
        ));
        self.window_handlers
            .borrow_mut()
            .push((window.downgrade(), handler));
    }

    /// Watch whether the added participants have a video.
    ///
    /// The participants go away with the call, so the handlers do not need to
    /// be disconnected.
    fn watch_participants(
        self: &Rc<Self>,
        participants: &impl IsA<gio::ListModel>,
        position: u32,
        added: u32,
    ) {
        for i in position..position + added {
            let Some(participant) = participants.item(i).and_downcast::<CallParticipant>() else {
                continue;
            };
            participant.connect_video_paintable_notify(clone!(
                #[weak(rename_to = inner)]
                self,
                move |_| {
                    inner.update();
                }
            ));
        }
    }

    /// Inhibit what the call currently needs.
    fn update(&self) {
        let is_window_visible = self.application.windows().iter().any(WidgetExt::is_visible);
        self.set_flags(flags_for_call(&self.state, is_window_visible));
    }

    /// Inhibit exactly the given flags.
    fn set_flags(&self, flags: gtk::ApplicationInhibitFlags) {
        let held = self.held.get();
        if held.map_or_else(gtk::ApplicationInhibitFlags::empty, |(flags, _)| flags) == flags {
            return;
        }

        debug!("Inhibiting {flags:?} for a call");

        // Get the new inhibitor first, so that there is no gap between them.
        let new = if flags.is_empty() {
            None
        } else {
            let cookie = self.application.inhibit(
                self.application.active_window().as_ref(),
                flags,
                // Translators: this is the reason why the computer does not suspend, as
                // shown by the desktop.
                Some(&gettext("Call in progress")),
            );
            // The cookie is 0 when the platform does not support it.
            Some((flags, cookie))
        };
        self.held.set(new);

        if let Some((_, cookie)) = held
            && cookie != 0
        {
            self.application.uninhibit(cookie);
        }
    }
}

#[cfg(test)]
mod tests {
    use gtk::ApplicationInhibitFlags as Flags;

    use super::*;

    const AWAKE: Flags = Flags::SUSPEND;

    fn awake_with_screen() -> Flags {
        Flags::SUSPEND | Flags::IDLE
    }

    #[test]
    fn nothing_is_inhibited_without_a_call() {
        let state = CallState::new();
        assert_eq!(flags_for_call(&state, true), Flags::empty());

        // The preview of the camera before joining.
        state.set_camera_on(true);
        assert_eq!(flags_for_call(&state, true), Flags::empty());
    }

    #[test]
    fn a_voice_call_only_prevents_suspend() {
        let state = CallState::new();
        for connection_state in [
            CallConnectionState::Connecting,
            CallConnectionState::Connected,
            CallConnectionState::Reconnecting,
        ] {
            state.set_connection_state(connection_state);
            assert_eq!(flags_for_call(&state, true), AWAKE);
        }
    }

    #[test]
    fn the_screen_stays_on_while_there_is_a_video() {
        let state = CallState::new();
        state.set_connection_state(CallConnectionState::Connected);

        state.set_camera_on(true);
        assert_eq!(flags_for_call(&state, true), awake_with_screen());
        state.set_camera_on(false);
        assert_eq!(flags_for_call(&state, true), AWAKE);

        state.set_screen_shared(true);
        assert_eq!(flags_for_call(&state, true), awake_with_screen());
        state.set_screen_shared(false);
        assert_eq!(flags_for_call(&state, true), AWAKE);

        let participant = CallParticipant::new("Alice", false);
        state.participants().append(&participant);
        assert_eq!(flags_for_call(&state, true), AWAKE);
        participant.set_video_paintable(Some(gtk::gdk::Paintable::new_empty(16, 9)));
        assert_eq!(flags_for_call(&state, true), awake_with_screen());
        participant.set_video_paintable(None::<gtk::gdk::Paintable>);
        assert_eq!(flags_for_call(&state, true), AWAKE);
    }

    #[test]
    fn the_screen_can_turn_off_when_the_window_is_hidden() {
        let state = CallState::new();
        state.set_connection_state(CallConnectionState::Connected);
        state.set_camera_on(true);
        assert_eq!(flags_for_call(&state, false), AWAKE);
    }

    #[test]
    fn nothing_is_inhibited_after_the_call() {
        let state = CallState::new();
        state.set_camera_on(true);

        state.set_connection_state(CallConnectionState::Connected);
        state.set_connection_state(CallConnectionState::Failed);
        assert_eq!(flags_for_call(&state, true), Flags::empty());

        state.set_connection_state(CallConnectionState::Connected);
        state.hang_up();
        assert_eq!(flags_for_call(&state, true), Flags::empty());
    }
}
