//! Small window keeping an ongoing call visible next to other apps.
//!
//! It is an ordinary toplevel: a Wayland client cannot ask to stay above other
//! windows, so that is left to the window menu of the desktop. See
//! `docs/design/call-window.md`.

use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{gio, glib, glib::clone};

use super::{
    CallParticipantTile,
    state::{CallConnectionState, CallState},
};

mod imp {
    use std::{cell::RefCell, sync::LazyLock};

    use glib::subclass::{InitializingObject, Signal};

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate, glib::Properties)]
    #[template(resource = "/org/tunaos/mandelbrot/ui/session_view/call/compact_window.ui")]
    #[properties(wrapper_type = super::CallCompactWindow)]
    pub struct CallCompactWindow {
        #[template_child]
        pub(super) return_button: TemplateChild<gtk::Button>,
        #[template_child]
        window_title: TemplateChild<adw::WindowTitle>,
        #[template_child]
        pub(super) speaker_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) speaker_tile: TemplateChild<CallParticipantTile>,
        #[template_child]
        pub(super) microphone_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub(super) hang_up_button: TemplateChild<gtk::Button>,
        /// The call state driving this window.
        #[property(get, construct_only)]
        state: RefCell<Option<CallState>>,
        state_handlers: RefCell<Vec<glib::SignalHandlerId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CallCompactWindow {
        const NAME: &'static str = "CallCompactWindow";
        type Type = super::CallCompactWindow;
        type ParentType = adw::Window;

        fn class_init(klass: &mut Self::Class) {
            CallParticipantTile::ensure_type();

            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for CallCompactWindow {
        fn signals() -> &'static [Signal] {
            static SIGNALS: LazyLock<Vec<Signal>> = LazyLock::new(|| {
                vec![
                    Signal::builder("return-requested").build(),
                    Signal::builder("dismissed").build(),
                ]
            });
            &SIGNALS
        }

        fn constructed(&self) {
            self.parent_constructed();

            let Some(state) = self.state.borrow().clone() else {
                return;
            };

            let update_labels = clone!(
                #[weak(rename_to = imp)]
                self,
                move |_: &CallState| imp.update_labels()
            );
            self.state_handlers.replace(vec![
                state.connect_room_name_notify(update_labels.clone()),
                state.connect_connection_state_notify(update_labels),
                state.connect_muted_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| imp.update_microphone()
                )),
                state.connect_active_speaker_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| imp.update_speaker()
                )),
                state.connect_ended(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| imp.obj().destroy()
                )),
            ]);

            self.update_labels();
            self.update_microphone();
            self.update_speaker();
        }

        fn dispose(&self) {
            if let Some(state) = self.state.borrow().as_ref() {
                for handler in self.state_handlers.take() {
                    state.disconnect(handler);
                }
            }
        }
    }

    impl WidgetImpl for CallCompactWindow {}

    impl WindowImpl for CallCompactWindow {
        /// Handle when the user closes this window.
        ///
        /// This is not reached when the call ended or moved back to the main
        /// window: the window is destroyed then.
        fn close_request(&self) -> glib::Propagation {
            // Without a call bar, the room would not show the call, so go back to the
            // call view instead.
            let has_call_bar = self
                .state
                .borrow()
                .as_ref()
                .is_some_and(|state| state.connection_state().has_call_bar());
            let signal = if has_call_bar {
                "dismissed"
            } else {
                "return-requested"
            };

            self.obj().emit_by_name::<()>(signal, &[]);
            self.parent_close_request()
        }
    }

    impl AdwWindowImpl for CallCompactWindow {}

    #[gtk::template_callbacks]
    impl CallCompactWindow {
        /// Update the title of this window from the state.
        fn update_labels(&self) {
            let state = self.state.borrow();
            let Some(state) = state.as_ref() else {
                return;
            };

            let room_name = state.room_name();
            self.obj().set_title(Some(&room_name));
            self.window_title.set_title(&room_name);

            let status = match state.connection_state() {
                CallConnectionState::Disconnected => gettext("Disconnected"),
                CallConnectionState::Connecting => gettext("Connecting…"),
                CallConnectionState::Connected => String::new(),
                CallConnectionState::Reconnecting => gettext("Reconnecting…"),
                CallConnectionState::Failed => gettext("Connection failed"),
            };
            self.window_title.set_subtitle(&status);
        }

        /// Update the microphone toggle from the state.
        fn update_microphone(&self) {
            let muted = self.state.borrow().as_ref().is_some_and(CallState::muted);

            self.microphone_button.set_active(!muted);
            self.microphone_button.set_icon_name(if muted {
                "microphone-disabled-symbolic"
            } else {
                "microphone-symbolic"
            });
        }

        /// Show the active speaker of the state.
        fn update_speaker(&self) {
            let speaker = self
                .state
                .borrow()
                .as_ref()
                .and_then(CallState::active_speaker);

            let page = if speaker.is_some() {
                "speaker"
            } else {
                "empty"
            };
            self.speaker_tile.set_participant(speaker);
            self.speaker_stack.set_visible_child_name(page);
        }

        /// Handle when the return button was activated.
        #[template_callback]
        fn return_clicked(&self) {
            self.obj().emit_by_name::<()>("return-requested", &[]);
        }

        /// Handle when the microphone toggle was activated.
        #[template_callback]
        fn microphone_toggled(&self) {
            if let Some(state) = self.state.borrow().as_ref() {
                state.set_muted(!self.microphone_button.is_active());
            }
        }

        /// Handle when the hang-up button was activated.
        #[template_callback]
        fn hang_up_clicked(&self) {
            // Leaving the call destroys this window, which must not happen while the
            // state is borrowed.
            let state = self.state.borrow().clone();
            if let Some(state) = state {
                state.hang_up();
            }
        }
    }
}

glib::wrapper! {
    /// A small window presenting the active speaker of an ongoing call, with
    /// controls to mute the microphone and leave.
    pub struct CallCompactWindow(ObjectSubclass<imp::CallCompactWindow>)
        @extends gtk::Widget, gtk::Window, adw::Window,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Root, gtk::Native,
                    gtk::ShortcutManager, gio::ActionGroup, gio::ActionMap;
}

impl CallCompactWindow {
    /// Create a new small window for the given call state.
    pub fn new(state: &CallState) -> Self {
        glib::Object::builder().property("state", state).build()
    }

    /// The open small window of the given call, if any.
    pub fn find(state: &CallState) -> Option<Self> {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|widget| widget.downcast::<Self>().ok())
            .find(|window| window.state().as_ref() == Some(state))
    }

    /// Connect to the signal emitted when the call must move back to the main
    /// window.
    ///
    /// The user asked for it, or closed this window while the call bar does not
    /// show the call.
    pub fn connect_return_requested<F: Fn(&Self) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_closure(
            "return-requested",
            true,
            glib::closure_local!(move |obj: Self| {
                f(&obj);
            }),
        )
    }

    /// Connect to the signal emitted when the user closed this window while
    /// the call goes on and the call bar shows it.
    pub fn connect_dismissed<F: Fn(&Self) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_closure(
            "dismissed",
            true,
            glib::closure_local!(move |obj: Self| {
                f(&obj);
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use super::*;
    use crate::{config::tests::BUILD_DIR, session_view::call::CallBar};

    /// A connected call with Alice, who speaks, Bob and Carol, and its small
    /// window.
    fn call_in_small_window() -> (CallState, CallCompactWindow) {
        adw::init().expect("libadwaita should initialize");
        for file in [
            "data/resources/resources.gresource",
            "src/ui-resources.gresource",
        ] {
            let resource = gio::Resource::load(format!("{BUILD_DIR}/{file}"))
                .expect("gresource file should load");
            gio::resources_register(&resource);
        }

        let state = CallState::new();
        state.start_demo();
        let window = CallCompactWindow::new(&state);
        window.present();
        (state, window)
    }

    /// The number of times the user closed the given window.
    fn count_dismissed(window: &CallCompactWindow) -> Rc<Cell<u32>> {
        let count = Rc::new(Cell::new(0));
        window.connect_dismissed(clone!(
            #[strong]
            count,
            move |_| count.set(count.get() + 1)
        ));
        count
    }

    #[gtk::test]
    fn shows_active_speaker_and_mutes() {
        let (state, window) = call_in_small_window();
        let imp = window.imp();
        let speaker = || {
            imp.speaker_tile
                .participant()
                .map(|participant| participant.display_name())
        };

        assert_eq!(window.title().as_deref(), Some("Demo Room"));
        assert_eq!(speaker().as_deref(), Some("Alice"));

        // The small window follows the call when a participant leaves.
        state.participants().remove(0);
        assert_eq!(speaker().as_deref(), Some("Bob"));
        state.participants().remove_all();
        assert_eq!(speaker(), None);
        assert_eq!(
            imp.speaker_stack.visible_child_name().as_deref(),
            Some("empty")
        );

        // The microphone is the one of the call, in both directions.
        imp.microphone_button.set_active(false);
        assert!(state.muted());
        state.set_muted(false);
        assert!(imp.microphone_button.is_active());

        window.destroy();
    }

    #[gtk::test]
    fn closing_keeps_the_call_and_says_so() {
        let (state, window) = call_in_small_window();
        let dismissed = count_dismissed(&window);
        assert_eq!(CallCompactWindow::find(&state).as_ref(), Some(&window));

        window.close();

        assert_eq!(dismissed.get(), 1);
        assert_eq!(state.connection_state(), CallConnectionState::Connected);
        assert_eq!(state.participant_count(), 3);
        assert_eq!(CallCompactWindow::find(&state), None);
        state.hang_up();
    }

    #[gtk::test]
    fn closing_never_leaves_the_call_without_a_view() {
        for (connection_state, has_call_bar) in [
            (CallConnectionState::Disconnected, false),
            (CallConnectionState::Connecting, false),
            (CallConnectionState::Connected, true),
            (CallConnectionState::Reconnecting, true),
            (CallConnectionState::Failed, false),
        ] {
            let (state, window) = call_in_small_window();
            state.set_connection_state(connection_state);
            let dismissed = count_dismissed(&window);
            let returned = Rc::new(Cell::new(0));
            // The call view destroys the window when it takes the call over.
            window.connect_return_requested(clone!(
                #[strong]
                returned,
                move |window| {
                    returned.set(returned.get() + 1);
                    window.destroy();
                }
            ));

            window.close();

            // The room is only a way back to the call if it shows the call bar.
            assert_eq!(
                CallBar::new(&state).is_visible(),
                has_call_bar,
                "{connection_state:?}"
            );
            assert_eq!(
                (dismissed.get(), returned.get()),
                if has_call_bar { (1, 0) } else { (0, 1) },
                "{connection_state:?}"
            );
            assert_eq!(state.connection_state(), connection_state);
            assert_eq!(CallCompactWindow::find(&state), None);
            state.hang_up();
        }
    }

    #[gtk::test]
    fn returning_does_not_touch_the_call() {
        let (state, window) = call_in_small_window();
        let dismissed = count_dismissed(&window);
        window.connect_return_requested(GtkWindowExt::destroy);

        window.imp().return_button.emit_clicked();

        assert_eq!(dismissed.get(), 0);
        assert_eq!(state.connection_state(), CallConnectionState::Connected);
        assert_eq!(CallCompactWindow::find(&state), None);
        state.hang_up();
    }

    #[gtk::test]
    fn leaving_closes_the_window() {
        let (state, window) = call_in_small_window();
        let dismissed = count_dismissed(&window);

        window.imp().hang_up_button.emit_clicked();

        assert_eq!(state.connection_state(), CallConnectionState::Disconnected);
        assert_eq!(CallCompactWindow::find(&state), None);
        assert_eq!(dismissed.get(), 0);
    }
}
