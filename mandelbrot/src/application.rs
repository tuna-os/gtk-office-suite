use std::{
    borrow::Cow,
    cell::RefCell,
    fmt,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use adw::{prelude::*, subclass::prelude::*};
use gettextrs::gettext;
use gtk::{gio, glib, glib::clone};
use ruma::{EventId, OwnedEventId, OwnedRoomId, RoomId};
use tracing::{debug, error, info, warn};

use crate::{
    GETTEXT_PACKAGE, Window, config,
    i18n::gettext_f,
    intent::SessionIntent,
    launcher_entry::LauncherEntry,
    prelude::*,
    session::{InlineReply, Session, SessionState},
    session_list::{FailedSession, SessionInfo, SessionList},
    session_view::ShareRoomDialog,
    spawn,
    system_settings::SystemSettings,
    toast,
    unified_push::lifecycle,
    utils::{
        BoundObjectWeakRef, DataType, LoadingState, OneshotNotifier,
        matrix::{MatrixIdUri, remove_opened_files},
    },
};

/// The key for the current session setting.
pub(crate) const SETTINGS_KEY_CURRENT_SESSION: &str = "current-session";
/// The key for running in the background when the window is closed.
pub(crate) const SETTINGS_KEY_RUN_IN_BACKGROUND: &str = "run-in-background";
/// The time to wait for a session, for a reply typed in a notification, for a
/// push or for files to share.
const SESSION_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest time that quitting waits for the calls to be left.
const QUIT_LEAVE_TIMEOUT: Duration = Duration::from_secs(5);
/// The time a push waits for its session. Short in the tests, so that one can
/// wait it out.
const PUSH_SESSION_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(2)
} else {
    SESSION_TIMEOUT
};
/// The name of the application.
pub(crate) const APP_NAME: &str = "Mandelbrot";
/// The URL of the homepage of the application.
/// Mandelbrot's, not upstream Fractal's: it is also the OAuth client URI
/// homeservers show, and Fractal's tracker is not where Mandelbrot's bugs go.
pub(crate) const APP_HOMEPAGE_URL: &str =
    "https://github.com/tuna-os/gtk-office-suite/tree/main/mandelbrot";

mod imp {
    use std::cell::Cell;

    use super::*;

    #[derive(Debug)]
    pub struct Application {
        /// The application settings.
        pub(super) settings: gio::Settings,
        /// The system settings.
        pub(super) system_settings: SystemSettings,
        /// The list of logged-in sessions.
        pub(super) session_list: SessionList,
        /// What the dock icon of the application shows.
        pub(super) launcher_entry: LauncherEntry,
        intent_handler: BoundObjectWeakRef<glib::Object>,
        last_network_state: Cell<NetworkState>,
        /// The `UnifiedPush` registrations of the sessions that enabled push.
        pub(super) push_registrations: Rc<RefCell<crate::unified_push::Registrations>>,
        /// Keeps the application alive with no window open when background
        /// running is enabled (INTEGRATION-PLAN B5).
        pub(super) background_hold: RefCell<Option<gio::ApplicationHoldGuard>>,
        /// The subscription to the replies typed in notifications.
        inline_replies: RefCell<Option<gio::SignalSubscription>>,
        /// The replies typed in notifications that were not sent yet.
        pub(super) pending_inline_replies: RefCell<Vec<InlineReply>>,
        /// The dialog that asks which room to share a file in, while it is
        /// open.
        share_room_dialog: glib::WeakRef<ShareRoomDialog>,
        /// The files that the dialog asks a room for.
        share_room_paths: RefCell<Vec<PathBuf>>,
    }

    impl Default for Application {
        fn default() -> Self {
            Self {
                settings: gio::Settings::new(config::APP_ID),
                system_settings: Default::default(),
                session_list: Default::default(),
                launcher_entry: Default::default(),
                push_registrations: Default::default(),
                intent_handler: Default::default(),
                last_network_state: Default::default(),
                background_hold: Default::default(),
                inline_replies: Default::default(),
                pending_inline_replies: Default::default(),
                share_room_dialog: Default::default(),
                share_room_paths: Default::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Application {
        const NAME: &'static str = "Application";
        type Type = super::Application;
        type ParentType = adw::Application;
    }

    impl ObjectImpl for Application {
        fn constructed(&self) {
            self.parent_constructed();

            // Initialize actions and accelerators.
            self.set_up_gactions();
            self.set_up_accels();

            // The suite's Toggle Dark Mode and the style it chose, saved in
            // our `style` setting and restored at startup (suite-common,
            // #2848). It hooks `startup`, so it is installed before it.
            suite_common::install_style_action(self.obj().upcast_ref(), config::APP_ID);

            // Listen to errors in the session list.
            self.session_list.connect_error_notify(clone!(
                #[weak(rename_to = imp)]
                self,
                move |session_list| {
                    if let Some(message) = session_list.error() {
                        let window = imp.present_main_window();
                        window.show_secret_error(&message);
                    }
                }
            ));

            // Restore the sessions.
            spawn!(clone!(
                #[weak(rename_to = session_list)]
                self.session_list,
                async move {
                    session_list.restore_sessions().await;
                }
            ));

            // Watch the network to log its state.
            let network_monitor = gio::NetworkMonitor::default();
            network_monitor.connect_network_changed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |network_monitor, _| {
                    let network_state = NetworkState::with_monitor(network_monitor);

                    if imp.last_network_state.get() == network_state {
                        return;
                    }

                    network_state.log();
                    imp.last_network_state.set(network_state);
                }
            ));
        }
    }

    impl ApplicationImpl for Application {
        fn dbus_register(
            &self,
            connection: &gio::DBusConnection,
            object_path: &str,
        ) -> Result<(), glib::Error> {
            self.parent_dbus_register(connection, object_path)?;

            // UnifiedPush (#3175). Here rather than in `startup`, so that the
            // object is there before we own the bus name: a distributor that
            // activates us calls it at once. Push is never a reason not to
            // start. The saved registrations are loaded first, so that a call
            // that started us finds its token.
            self.push_registrations
                .borrow_mut()
                .load(&DataType::Persistent.dir_path());
            self.push_registrations.borrow_mut().connect_changed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |session_id| imp.sync_push(session_id)
            ));
            if let Err(error) = crate::unified_push::export(
                connection,
                &*self.obj(),
                self.push_registrations.clone(),
            ) {
                warn!("Could not export the UnifiedPush connector: {error}");
            }
            Ok(())
        }

        fn activate(&self) {
            self.parent_activate();

            debug!("Application::activate");

            self.present_main_window();
        }

        fn startup(&self) {
            self.parent_startup();

            // Left over if the last run did not shut down cleanly.
            remove_opened_files();

            // Hold the application in the background only after registration so
            // `g_application_hold()` does not fire before `is_registered`.
            self.sync_background_hold();
            self.settings.connect_changed(
                Some(SETTINGS_KEY_RUN_IN_BACKGROUND),
                clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_, _| {
                        imp.sync_background_hold();
                    }
                ),
            );

            // Set icons for shell
            gtk::Window::set_default_icon_name(crate::APP_ID);

            // Rooms in GNOME Shell's overview search (INTEGRATION-PLAN B1).
            crate::search_provider::export(&self.obj(), crate::APP_ID);

            self.listen_for_inline_replies();

            // Look up once whether Lifafa is installed, for "Send by Mail" on
            // the messages of the timeline.
            spawn!(async {
                crate::lifafa::installed().await;
            });

            // Without a saved registration, this calls nothing.
            if let Some(connection) = self.obj().dbus_connection() {
                let registrations = self.push_registrations.clone();
                spawn!(async move {
                    crate::unified_push::lifecycle::register_all(&connection, &registrations).await;
                });
            }
        }

        fn shutdown(&self) {
            // Nothing would receive a reply typed after this.
            for info in self.session_list.iter::<SessionInfo>().flatten() {
                if let Some(session) = info.downcast_ref::<Session>() {
                    session.notifications().remove_reply_fields();
                }
            }

            // The user would not know that these were not sent.
            for reply in self.pending_inline_replies.take() {
                reply.notify_unsent();
            }

            // This must be final: pending events, like video frames, are still
            // dispatched after the shutdown, when GTK can no longer inhibit.
            for call_manager in self.session_list.call_managers() {
                call_manager.close_inhibitor();
            }

            // Decrypted copies must not outlive the app.
            remove_opened_files();

            self.parent_shutdown();
        }

        fn open(&self, files: &[gio::File], _hint: &str) {
            debug!("Application::open");

            let window = self.present_main_window();

            let (shared, links): (Vec<_>, Vec<_>) = files
                .iter()
                .partition(|file| !crate::hand_off::is_link_uri(&file.uri()));

            // Files, e.g. from the file manager: always ask which room.
            if !shared.is_empty() {
                let paths = crate::hand_off::shared_paths(shared.iter().map(|file| file.path()));
                self.share_files(window, paths.unwrap_or_default());
                return;
            }

            if links.len() > 1 {
                warn!("Trying to open several URIs, only the first one will be processed");
            }

            if let Some(uri) = links.first().map(|link| link.uri()) {
                self.process_uri(&uri);
            } else {
                debug!("No URI to open");
            }
        }
    }

    impl GtkApplicationImpl for Application {}
    impl AdwApplicationImpl for Application {}

    impl Application {
        /// Hold or release the application according to `run-in-background`.
        fn sync_background_hold(&self) {
            if self.settings.boolean(SETTINGS_KEY_RUN_IN_BACKGROUND) {
                let mut hold = self.background_hold.borrow_mut();
                if hold.is_none() {
                    *hold = Some(self.obj().hold());
                }
            } else {
                self.background_hold.take();
            }
        }

        /// Get or create the main window and make sure it is visible.
        ///
        /// Returns the main window.
        fn present_main_window(&self) -> Window {
            let window = main_window(&*self.obj()).unwrap_or_else(|| Window::new(&self.obj()));

            window.present();
            window
        }

        /// Set up the application actions.
        fn set_up_gactions(&self) {
            self.set_up_suite_gactions();
            self.obj().add_action_entries([
                // Quit
                gio::ActionEntry::builder("quit")
                    .activate(|obj: &super::Application, _, _| {
                        // First, so that the calls are waited for below.
                        let leaving = obj.session_list().leave_all_calls();

                        // This is needed to trigger the close request and save the window
                        // state.
                        close_main_window::<Window>(obj);

                        obj.imp().background_hold.take();
                        if leaving.is_empty() {
                            obj.quit();
                            return;
                        }

                        let obj = obj.clone();
                        spawn!(async move {
                            let left = futures_util::future::join_all(leaving);
                            if glib::future_with_timeout(QUIT_LEAVE_TIMEOUT, left)
                                .await
                                .is_err()
                            {
                                warn!("Quitting before all calls were left");
                            }
                            obj.quit();
                        });
                    })
                    .build(),
                // About
                gio::ActionEntry::builder("about")
                    .activate(|obj: &super::Application, _, _| {
                        obj.imp().show_about_dialog();
                    })
                    .build(),
                // Show a room. This is the action triggered when clicking a notification about a
                // message.
                gio::ActionEntry::builder(SessionIntent::SHOW_MATRIX_ID_ACTION_NAME)
                    .parameter_type(Some(&SessionIntent::static_variant_type()))
                    .activate(|obj: &super::Application, _, variant| {
                        debug!(
                            "`{}` action activated",
                            SessionIntent::SHOW_MATRIX_ID_APP_ACTION_NAME
                        );

                        let Some((session_id, intent)) =
                            variant.and_then(SessionIntent::show_matrix_id_from_variant)
                        else {
                            error!(
                                "Activated `{}` action without the proper payload",
                                SessionIntent::SHOW_MATRIX_ID_APP_ACTION_NAME
                            );
                            return;
                        };

                        obj.imp().process_session_intent(session_id, intent);
                    })
                    .build(),
                // Show the call view of a room. This is the action triggered by the accept
                // button of a notification about an incoming call.
                gio::ActionEntry::builder(SessionIntent::SHOW_ROOM_CALL_ACTION_NAME)
                    .parameter_type(Some(&SessionIntent::static_variant_type()))
                    .activate(|obj: &super::Application, _, variant| {
                        debug!(
                            "`{}` action activated",
                            SessionIntent::SHOW_ROOM_CALL_APP_ACTION_NAME
                        );

                        let Some((session_id, intent)) =
                            variant.and_then(SessionIntent::show_room_call_from_variant)
                        else {
                            error!(
                                "Activated `{}` action without the proper payload",
                                SessionIntent::SHOW_ROOM_CALL_APP_ACTION_NAME
                            );
                            return;
                        };

                        obj.imp().stop_ringing_for(&session_id, &intent);
                        obj.imp().process_session_intent(session_id, intent);
                    })
                    .build(),
                // Show an identity verification. This is the action triggered when clicking a
                // notification about a new verification.
                gio::ActionEntry::builder(SessionIntent::SHOW_IDENTITY_VERIFICATION_ACTION_NAME)
                    .parameter_type(Some(&SessionIntent::static_variant_type()))
                    .activate(|obj: &super::Application, _, variant| {
                        debug!(
                            "`{}` action activated",
                            SessionIntent::SHOW_IDENTITY_VERIFICATION_APP_ACTION_NAME
                        );

                        let Some((session_id, intent)) = variant
                            .and_then(SessionIntent::show_identity_verification_from_variant)
                        else {
                            error!(
                                "Activated `{}` action without the proper payload",
                                SessionIntent::SHOW_IDENTITY_VERIFICATION_APP_ACTION_NAME
                            );
                            return;
                        };

                        obj.imp().process_session_intent(session_id, intent);
                    })
                    .build(),
            ]);

            self.set_up_matrix_account_action();
            self.set_up_push_notification_action();
            self.set_up_reply_action();
            self.set_up_decline_call_action();
        }

        /// The call of the given intent is being answered.
        fn stop_ringing_for(&self, session_id: &str, intent: &SessionIntent) {
            let SessionIntent::ShowRoomCall(MatrixIdUri::Room(room_uri)) = intent else {
                return;
            };
            let Ok(room_id) = <&RoomId>::try_from(room_uri.id.as_str()) else {
                return;
            };
            let session = self.session_list.get(session_id);
            if let Some(session) = session.and_downcast_ref::<Session>() {
                session.call_manager().stop_ringing(room_id);
            }
        }

        /// Register `app.decline-call`, the action of the decline button of a
        /// notification about an incoming call, with a `(session_id, room_id,
        /// event_id, notification_id)` payload.
        fn set_up_decline_call_action(&self) {
            self.obj()
                .add_action_entries([gio::ActionEntry::builder("decline-call")
                    .parameter_type(Some(
                        &<(String, String, String, String)>::static_variant_type(),
                    ))
                    .activate(|obj: &super::Application, _, variant| {
                        let Some((session_id, room_id, event_id, notification_id)) = variant
                            .and_then(glib::Variant::get::<(String, String, String, String)>)
                        else {
                            error!("Activated `app.decline-call` without the proper payload");
                            return;
                        };

                        obj.withdraw_notification(&notification_id);
                        obj.launcher_entry().stop_ringing(&notification_id);

                        let (Ok(room_id), Ok(event_id)) =
                            (RoomId::parse(&room_id), EventId::parse(&event_id))
                        else {
                            warn!("Ignored `app.decline-call` with invalid IDs");
                            return;
                        };
                        // With no window, as when this started the application,
                        // nothing else keeps it alive until the event is sent.
                        let hold = obj.hold();
                        let obj = obj.clone();
                        spawn!(async move {
                            let _hold = hold;
                            let session = glib::future_with_timeout(
                                SESSION_TIMEOUT,
                                obj.imp().resolve_ready_session(&session_id),
                            )
                            .await;
                            let Ok(Some(session)) = session else {
                                warn!(session = session_id, "No ready session to decline the call");
                                return;
                            };

                            session
                                .call_manager()
                                .decline_call(&room_id, &event_id)
                                .await;
                        });
                    })
                    .build()]);
        }

        /// Register `app.reply-to-message`, the action of the reply button of
        /// a message notification where the shell has no reply field: it shows
        /// the conversation with the composer focused.
        fn set_up_reply_action(&self) {
            self.obj().add_action_entries([gio::ActionEntry::builder(
                SessionIntent::REPLY_TO_MESSAGE_ACTION_NAME,
            )
            .parameter_type(Some(&SessionIntent::static_variant_type()))
            .activate(|obj: &super::Application, _, variant| {
                let Some((session_id, target)) =
                    variant.and_then(SessionIntent::reply_target_from_variant)
                else {
                    error!(
                        "Activated `{}` action without the proper payload",
                        SessionIntent::REPLY_TO_MESSAGE_APP_ACTION_NAME
                    );
                    return;
                };

                obj.imp()
                    .process_session_intent(session_id, SessionIntent::ReplyToMessage(target));
            })
            .build()]);
        }

        /// Listen for the replies typed in the shell's notifications.
        fn listen_for_inline_replies(&self) {
            // Ask the shell now, so that the first notification already knows.
            suite_common::notification_portal::shell_offers_inline_reply();

            let Some(connection) = self.obj().dbus_connection() else {
                return;
            };
            let subscription = connection.subscribe_to_signal(
                Some(suite_common::notification_portal::BUS_NAME),
                Some(suite_common::notification_portal::INTERFACE),
                Some("ActionInvoked"),
                Some(suite_common::notification_portal::OBJECT_PATH),
                None,
                gio::DBusSignalFlags::NONE,
                clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |signal| {
                        if let Some(reply) = InlineReply::from_signal(signal.parameters) {
                            spawn!(async move {
                                imp.handle_inline_reply(reply).await;
                            });
                        }
                    }
                ),
            );
            self.inline_replies.replace(Some(subscription));
        }

        /// Send a reply that was typed in a notification.
        pub(crate) async fn handle_inline_reply(&self, reply: InlineReply) {
            // Closing the last window must not end the application meanwhile.
            let _hold = self.obj().hold();
            self.pending_inline_replies.borrow_mut().push(reply.clone());

            self.send_inline_reply(&reply).await;

            let mut pending = self.pending_inline_replies.borrow_mut();
            if let Some(index) = pending.iter().position(|pending| *pending == reply) {
                pending.remove(index);
            }
        }

        /// Send a reply that was typed in a notification, when its session is
        /// ready.
        async fn send_inline_reply(&self, reply: &InlineReply) {
            let session = glib::future_with_timeout(
                SESSION_TIMEOUT,
                self.resolve_ready_session(&reply.session_id),
            )
            .await;

            if let Ok(Some(session)) = session {
                session
                    .notifications()
                    .send_inline_reply(reply, self.settings.boolean("markdown-enabled"))
                    .await;
                return;
            }

            warn!(
                session = reply.session_id,
                "Could not find ready session for inline reply"
            );
            if let Some(session) = self
                .session_list
                .get(&reply.session_id)
                .and_downcast::<Session>()
                .filter(|session| session.state() != SessionState::LoggedOut)
            {
                // It might be ready later.
                session
                    .notifications()
                    .keep_unsent_replies(vec![reply.to_unsent()])
                    .await;
            }
            reply.notify_unsent();
        }

        /// Set up the actions that the other suite apps and the desktop file
        /// call.
        fn set_up_suite_gactions(&self) {
            self.obj().add_action_entries([
                // `open-room(target)`: show a room, user or event named by an ID, an
                // alias, a `matrix:` URI or a matrix.to link. This is the entry point
                // for the other suite apps (see `hand_off`), so it also works as
                // `gapplication action org.tunaos.mandelbrot open-room "'!id:server'"`.
                gio::ActionEntry::builder("open-room")
                    .parameter_type(Some(glib::VariantTy::STRING))
                    .activate(|obj: &super::Application, _, variant| {
                        let Some(target) = variant.and_then(glib::Variant::str) else {
                            error!("Activated `app.open-room` without a target");
                            return;
                        };

                        match crate::hand_off::target_to_uri(target) {
                            Ok(uri) => {
                                obj.imp().present_main_window();
                                obj.imp().process_uri(&uri);
                            }
                            Err(error) => {
                                warn!("Cannot open `{target}`: {error}");
                                let window = obj.imp().present_main_window();
                                toast!(window, gettext("Not a Matrix room"));
                            }
                        }
                    })
                    .build(),
                // `share-file(path, room)`: show the composer's confirmation for
                // sending a file in a room, for "Share to Room…" in the other suite
                // apps. An empty `room` means to ask which room first.
                gio::ActionEntry::builder("share-file")
                    .parameter_type(Some(&<(String, String)>::static_variant_type()))
                    .activate(|obj: &super::Application, _, variant| {
                        let Some((path, room)) =
                            variant.and_then(glib::Variant::get::<(String, String)>)
                        else {
                            error!("Activated `app.share-file` without a (path, room) pair");
                            return;
                        };

                        obj.imp().share_file(&path, &room);
                    })
                    .build(),
                // `start-call(target)`: show the call view of a room, for "call from a
                // document" in the other suite apps.
                gio::ActionEntry::builder("start-call")
                    .parameter_type(Some(glib::VariantTy::STRING))
                    .activate(|obj: &super::Application, _, variant| {
                        let Some(target) = variant.and_then(glib::Variant::str) else {
                            error!("Activated `app.start-call` without a room");
                            return;
                        };

                        let uri = crate::hand_off::target_to_uri(target)
                            .ok()
                            .and_then(|uri| MatrixIdUri::parse(&uri).ok());
                        if let Some(uri @ MatrixIdUri::Room(_)) = uri {
                            obj.imp().present_main_window();
                            obj.imp()
                                .select_session_for_intent(SessionIntent::ShowRoomCall(uri));
                        } else {
                            warn!("Cannot start a call in `{target}`: not a room");
                            let window = obj.imp().present_main_window();
                            toast!(window, gettext("Not a Matrix room"));
                        }
                    })
                    .build(),
                // `new-room`: the desktop file's "New Room" action. The dialog
                // needs a ready session, so it goes through the intent path,
                // which waits for one at a cold start (#2837).
                gio::ActionEntry::builder(SessionIntent::CREATE_ROOM_ACTION_NAME)
                    .activate(|obj: &super::Application, _, _| {
                        obj.imp().present_main_window();
                        obj.imp()
                            .select_session_for_intent(SessionIntent::CreateRoom);
                    })
                    .build(),
                // `share-screen`: share a screen or window into the call that is going on;
                // the desktop's picker asks what. Decks' "Present in Call…" calls it over
                // `org.freedesktop.Application.ActivateAction` (INTEGRATION-PLAN A5, ADR 0016).
                gio::ActionEntry::builder("share-screen")
                    .activate(|obj: &super::Application, _, _| {
                        if !obj.session_list().share_screen_in_active_call() {
                            warn!("Cannot share the screen: no call is going on");
                            let window = obj.imp().present_main_window();
                            toast!(window, gettext("Join a call to share your screen"));
                        }
                    })
                    .build(),
            ]);
        }

        /// Register `app.push-notification`, which resolves `(session_id,
        /// room_id, event_id)` through the SDK's `NotificationClient` without
        /// presenting a window.
        fn set_up_push_notification_action(&self) {
            self.obj().add_action_entries([
                gio::ActionEntry::builder("push-notification")
                    .parameter_type(Some(&<(String, String, String)>::static_variant_type()))
                    .activate(|obj: &super::Application, _, variant| {
                        let Some((session_id, room_id, event_id)) =
                            variant.and_then(glib::Variant::get::<(String, String, String)>)
                        else {
                            error!(
                                "Activated `app.push-notification` without a (session_id, room_id, event_id) payload"
                            );
                            return;
                        };

                        let Ok(room_id) = RoomId::parse(&room_id) else {
                            warn!("Ignored `app.push-notification` with invalid room ID `{room_id}`");
                            return;
                        };
                        let Ok(event_id) = EventId::parse(&event_id) else {
                            warn!("Ignored `app.push-notification` with invalid event ID `{event_id}`");
                            return;
                        };

                        spawn!(clone!(
                            #[weak]
                            obj,
                            async move {
                                obj.imp()
                                    .handle_push_notification(session_id, room_id, event_id)
                                    .await;
                            }
                        ));
                    })
                    .build(),
            ]);
        }

        /// `matrix-account`: the signed-in Matrix user ID as the state of an
        /// action, empty when there is none. The other suite apps read it with
        /// `org.gtk.Actions.Describe` to know there is a Matrix account to chat
        /// and call with (INTEGRATION-PLAN B7, ADR 0013: Mandelbrot owns the
        /// one Matrix account, and nothing else holds its secrets). It
        /// is never activated; only its state is read.
        fn set_up_matrix_account_action(&self) {
            let account = gio::SimpleAction::new_stateful(
                "matrix-account",
                None,
                &String::new().to_variant(),
            );
            account.connect_activate(|_, _| {});
            self.obj().add_action(&account);

            // `matrix-homeserver`: the homeserver URL of the same session. With
            // `matrix-account` it is the whole non-secret hint the collaboration
            // sidecar needs to run its own sign-in as a second device (ADR 0013).
            let homeserver = gio::SimpleAction::new_stateful(
                "matrix-homeserver",
                None,
                &String::new().to_variant(),
            );
            homeserver.connect_activate(|_, _| {});
            self.obj().add_action(&homeserver);

            let update = clone!(
                #[weak]
                account,
                #[weak]
                homeserver,
                move |session_list: &SessionList| {
                    let info = (0..session_list.n_items())
                        .filter_map(|i| session_list.item(i).and_downcast::<SessionInfo>())
                        .find(|info| !info.is::<FailedSession>());
                    let (user_id, server) = info
                        .map(|info| (info.user_id().to_string(), info.homeserver_string()))
                        .unwrap_or_default();
                    account.set_state(&user_id.to_variant());
                    homeserver.set_state(&server.to_variant());
                }
            );
            update(&self.session_list);
            self.session_list
                .connect_items_changed(move |session_list, _, _, _| update(session_list));
        }

        /// Sets up keyboard shortcuts for application and window actions.
        fn set_up_accels(&self) {
            let obj = self.obj();
            obj.set_accels_for_action("app.quit", &["<Control>q"]);
            obj.set_accels_for_action("window.close", &["<Control>w"]);
        }

        /// Show the dialog with information about the application.
        ///
        /// The suite's About (suite-common, #2848): name, summary, developer
        /// and version from our metainfo, and a problem report filled in with
        /// the app and system, as in Letters, Tables and Decks. Mandelbrot
        /// adds its own homepage and Fractal's credits.
        fn show_about_dialog(&self) {
            let dialog = suite_common::about::dialog(config::APP_ID);
            dialog.set_website(APP_HOMEPAGE_URL);
            dialog.set_support_url("https://matrix.to/#/#fractal:gnome.org");
            dialog.set_copyright(&gettext("© The Fractal Team and Mandelbrot contributors"));
            dialog.set_developers(&[
                "Alejandro Domínguez",
                "Alexandre Franke",
                "Bilal Elmoussaoui",
                "Christopher Davis",
                "Daniel García Moreno",
                "Eisha Chen-yen-su",
                "Jordan Petridis",
                "Julian Sparber",
                "Kévin Commaille",
                "Saurav Sachidanand",
            ]);
            dialog.set_designers(&["Tobias Bernard"]);
            dialog.set_translator_credits(&gettext("translator-credits"));

            // This can't be added via the builder
            dialog.add_credit_section(Some(&gettext("Name by")), &["Regina Bíró"]);

            // Mandelbrot is a fork: name the upstream and its licence, as the
            // other suite apps do (the suite's `THIRD-PARTY-NOTICES.md`).
            dialog.add_legal_section(
                &gettext("Fractal"),
                Some(gettext("© The Fractal Team").as_str()),
                gtk::License::Gpl30,
                None,
            );
            dialog.add_link(
                &gettext("Fractal, the project Mandelbrot is based on"),
                "https://gitlab.gnome.org/World/fractal",
            );

            // If the user wants our support room, try to open it ourselves.
            dialog.connect_activate_link(clone!(
                #[weak(rename_to = imp)]
                self,
                #[weak]
                dialog,
                #[upgrade_or]
                false,
                move |_, uri| {
                    if uri == "https://matrix.to/#/#fractal:gnome.org"
                        && imp.session_list.has_session_ready()
                    {
                        imp.process_uri(uri);
                        dialog.close();
                        return true;
                    }

                    false
                }
            ));

            dialog.present(Some(&self.present_main_window()));
        }

        /// Ask which room to share the files in, once a session is shown: the
        /// files might be what started the application. When no session can be
        /// shown, say so at once.
        fn share_files(&self, window: Window, paths: Vec<PathBuf>) {
            if paths.is_empty() || !paths.iter().all(|path| path.is_file()) {
                warn!("Cannot share {paths:?}: not all of them are files");
                toast!(window, gettext("Cannot share this file"));
                return;
            }

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    let start = Instant::now();
                    while window.shown_session().is_none()
                        && crate::hand_off::may_show_a_session(
                            imp.session_list.state(),
                            imp.session_list.n_items(),
                            window.waits_for_person(),
                        )
                        && start.elapsed() < SESSION_TIMEOUT
                    {
                        glib::timeout_future(Duration::from_millis(250)).await;
                    }

                    imp.ask_room_to_share(&window, paths);
                }
            ));
        }

        /// Share the file at `path` in `room`, after asking which room when it
        /// is empty: the room is shown and the composer asks the person to
        /// confirm sending it.
        fn share_file(&self, path: &str, room: &str) {
            let window = self.present_main_window();

            let request = match crate::hand_off::ShareRequest::parse(path, room) {
                Ok(request) => request,
                Err(error) => {
                    warn!("Cannot share `{path}`: {error}");
                    toast!(window, gettext("Cannot share this file"));
                    return;
                }
            };

            if !request.path.is_file() {
                warn!("Cannot share `{path}`: it is not a file");
                toast!(window, gettext("Cannot share this file"));
                return;
            }

            let Some(room) = &request.room else {
                self.ask_room_to_share(&window, vec![request.path]);
                return;
            };

            let session_view = window.session_view().clone();

            let Ok(identifier) = ruma::RoomOrAliasId::parse(room.as_str()) else {
                warn!("Cannot share in `{room}`: not a room ID or alias");
                toast!(window, gettext("Not a Matrix room"));
                return;
            };

            if !session_view.select_room_if_exists(&identifier) {
                warn!("Cannot share in `{room}`: the room is not in this account");
                toast!(window, gettext("Room not found"));
                return;
            }

            let file = gio::File::for_path(&request.path);
            spawn!(async move {
                if !session_view.send_file(file).await {
                    toast!(window, gettext("Could not share this file"));
                }
            });
        }

        /// Ask which room of the session that the window shows the files at
        /// `paths` should be shared in, then let the composer of that room ask
        /// to confirm sending each of them.
        ///
        /// This replaces the dialog of a previous request, if it is still open.
        fn ask_room_to_share(&self, window: &Window, paths: Vec<PathBuf>) {
            if let Some(dialog) = self.share_room_dialog.upgrade() {
                let pending = self.share_room_paths.take();
                let dropped = crate::hand_off::left_out(&pending, &paths);
                if !dropped.is_empty() {
                    toast_not_shared(window, &dropped);
                }
                dialog.force_close();
            }

            let Some(session) = window.shown_session() else {
                warn!("Cannot share a file: no session is ready");
                toast!(window, gettext("Sign in to share this file"));
                return;
            };

            let dialog = ShareRoomDialog::new(&session, &crate::hand_off::file_names(&paths));
            self.share_room_dialog.set(Some(&dialog));
            self.share_room_paths.replace(paths.clone());

            dialog.connect_closed(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    imp.share_room_dialog.set(None);
                }
            ));

            dialog.connect_room_chosen(clone!(
                #[weak]
                window,
                move |_, room| {
                    // Selecting a room of another session would show it in this one.
                    if !crate::hand_off::is_of_shown_session(
                        room.session().as_ref(),
                        window.shown_session().as_ref(),
                    ) {
                        warn!("Cannot share a file: the chosen room's session is not shown");
                        toast_not_shared(&window, &paths);
                        return;
                    }

                    let session_view = window.session_view().clone();
                    session_view.select_room(room.clone());

                    let room = room.clone();
                    let paths = paths.clone();
                    spawn!(async move {
                        for (index, path) in paths.iter().enumerate() {
                            // Checked here, right before the composer takes the room, so
                            // that nothing can show another one in between.
                            let is_shown = session_view.selected_room().as_ref() == Some(&room);
                            let file = gio::File::for_path(path);

                            if !is_shown || !session_view.send_file(file).await {
                                warn!("Cannot share a file: the composer cannot take it");
                                toast_not_shared(&window, &paths[index..]);
                                return;
                            }
                        }
                    });
                }
            ));

            dialog.present(Some(window));
        }

        /// Process the given URI.
        fn process_uri(&self, uri: &str) {
            debug!(uri, "Processing URI…");
            match MatrixIdUri::parse(uri) {
                Ok(matrix_id) => {
                    self.select_session_for_intent(SessionIntent::ShowMatrixId(matrix_id));
                }
                Err(error) => warn!("Invalid Matrix URI: {error}"),
            }
        }

        /// Select a session to handle the given intent as soon as possible.
        fn select_session_for_intent(&self, intent: SessionIntent) {
            debug!(?intent, "Selecting session for intent…");

            // We only handle a single intent at time, the latest one.
            self.intent_handler.disconnect_signals();

            if self.session_list.state() == LoadingState::Ready {
                match self.session_list.n_items() {
                    0 => {
                        warn!("Cannot process intent with no logged in session");
                    }
                    1 => {
                        let session = self
                            .session_list
                            .first()
                            .expect("there should be one session");
                        self.process_session_intent(session.session_id(), intent);
                    }
                    _ => {
                        spawn!(clone!(
                            #[weak(rename_to = imp)]
                            self,
                            async move {
                                imp.ask_session_for_intent(intent).await;
                            }
                        ));
                    }
                }
            } else {
                debug!(?intent, "Session list is not ready, queuing intent…");
                // Wait for the list to be ready.
                let cell = Rc::new(RefCell::new(Some(intent)));
                let handler = self.session_list.connect_state_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    #[strong]
                    cell,
                    move |session_list| {
                        if session_list.state() == LoadingState::Ready {
                            imp.intent_handler.disconnect_signals();

                            if let Some(intent) = cell.take() {
                                imp.select_session_for_intent(intent);
                            }
                        }
                    }
                ));
                self.intent_handler
                    .set(self.session_list.upcast_ref(), vec![handler]);
            }
        }

        /// Ask the user to choose a session to process the given Matrix ID URI.
        ///
        /// The session list needs to be ready.
        async fn ask_session_for_intent(&self, intent: SessionIntent) {
            debug!(?intent, "Asking to select a session to process intent…");
            let main_window = self.present_main_window();

            let Some(session_id) = main_window.ask_session().await else {
                warn!("No session selected to show intent");
                return;
            };

            self.process_session_intent(session_id, intent);
        }

        /// Process the given intent for the given session, as soon as the
        /// session is ready.
        fn process_session_intent(&self, session_id: String, intent: SessionIntent) {
            // A notification might have started the application, which would end
            // without a window while the intent waits.
            self.present_main_window();

            if self.session_list.state() < LoadingState::Ready {
                debug!(
                    session = session_id,
                    ?intent,
                    "Session list is not ready, queuing intent…"
                );
                let cell = Rc::new(RefCell::new(Some((session_id, intent))));
                let handler = self.session_list.connect_state_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    #[strong]
                    cell,
                    move |session_list| {
                        if session_list.state() >= LoadingState::Ready {
                            imp.intent_handler.disconnect_signals();

                            if let Some((session_id, intent)) = cell.take() {
                                imp.process_session_intent(session_id, intent);
                            }
                        }
                    }
                ));
                self.intent_handler
                    .set(self.session_list.upcast_ref(), vec![handler]);
                return;
            }

            let Some(session_info) = self.session_list.get(&session_id) else {
                warn!(
                    session = session_id,
                    ?intent,
                    "Could not find session to process intent"
                );
                toast!(self.present_main_window(), gettext("Session not found"));
                return;
            };

            debug!(session = session_id, ?intent, "Processing session intent…");

            if session_info.is::<FailedSession>() {
                // We can't do anything, it should show an error screen.
                warn!(
                    session = session_id,
                    ?intent,
                    "Could not process intent for failed session"
                );
            } else if let Some(session) = session_info.downcast_ref::<Session>() {
                if session.state() == SessionState::Ready {
                    self.present_main_window()
                        .process_session_intent(session.session_id(), intent);
                } else {
                    debug!(
                        session = session_id,
                        ?intent,
                        "Session is not ready, queuing intent…"
                    );
                    // Wait for the session to be ready.
                    let cell = Rc::new(RefCell::new(Some((session_id, intent))));
                    let handler = session.connect_ready(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        #[strong]
                        cell,
                        move |_| {
                            imp.intent_handler.disconnect_signals();

                            if let Some((session_id, intent)) = cell.take() {
                                imp.present_main_window()
                                    .process_session_intent(&session_id, intent);
                            }
                        }
                    ));
                    self.intent_handler.set(session.upcast_ref(), vec![handler]);
                }
            } else {
                debug!(
                    session = session_id,
                    ?intent,
                    "Session is still loading, queuing intent…"
                );
                // Wait for the session to be a `Session`.
                let cell = Rc::new(RefCell::new(Some((session_id, intent))));
                let handler = self.session_list.connect_items_changed(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    #[strong]
                    cell,
                    move |session_list, pos, _, added| {
                        if added == 0 {
                            return;
                        }
                        let Some(session_id) = cell
                            .borrow()
                            .as_ref()
                            .map(|(session_id, _)| session_id.clone())
                        else {
                            return;
                        };

                        for i in pos..pos + added {
                            let Some(session_info) =
                                session_list.item(i).and_downcast::<SessionInfo>()
                            else {
                                break;
                            };

                            if session_info.session_id() == session_id {
                                imp.intent_handler.disconnect_signals();

                                if let Some((session_id, intent)) = cell.take() {
                                    imp.process_session_intent(session_id, intent);
                                }
                                break;
                            }
                        }
                    }
                ));
                self.intent_handler
                    .set(self.session_list.upcast_ref(), vec![handler]);
            }
        }

        /// Change the pushers of a session on its homeserver, once it is
        /// ready.
        fn sync_push(&self, session_id: String) {
            let obj = self.obj().clone();
            // Possibly with no window, as when the distributor started us.
            let hold = obj.hold();
            spawn!(async move {
                let _hold = hold;
                let imp = obj.imp();
                let session = glib::future_with_timeout(
                    PUSH_SESSION_TIMEOUT,
                    imp.resolve_ready_session(&session_id),
                )
                .await;
                // What is left to do is saved: the next start tries again.
                let Ok(Some(session)) = session else {
                    warn!(session = session_id, "No ready session to set its pusher");
                    return;
                };

                lifecycle::sync_pusher(&imp.push_registrations, &session.client(), &session_id)
                    .await;
            });
        }

        /// Handle an incoming push notification `(session_id, room_id,
        /// event_id)` without opening a window.
        pub(crate) async fn handle_push_notification(
            &self,
            session_id: String,
            room_id: OwnedRoomId,
            event_id: OwnedEventId,
        ) {
            // With no window, as when a push started us, nothing else keeps the
            // application alive until the notification is drawn.
            let _hold = self.obj().hold();

            let session = glib::future_with_timeout(
                PUSH_SESSION_TIMEOUT,
                self.resolve_ready_session(&session_id),
            )
            .await;
            let Ok(Some(session)) = session else {
                warn!(
                    session = session_id,
                    %room_id,
                    %event_id,
                    "Could not find ready session for push notification"
                );
                return;
            };

            session
                .notifications()
                .show_push_for_event(&room_id, &event_id)
                .await;
        }

        /// Wait for and return the ready [`Session`] matching `session_id` (or
        /// the single restored session when `session_id` is empty).
        async fn resolve_ready_session(&self, session_id: &str) -> Option<Session> {
            if self.session_list.state() < LoadingState::Ready {
                let notifier =
                    OneshotNotifier::<()>::new("Application::resolve_ready_session_list");
                let receiver = notifier.listen();
                let handler = self.session_list.connect_state_notify(move |list| {
                    if list.state() >= LoadingState::Ready {
                        notifier.notify();
                    }
                });
                receiver.await;
                self.session_list.disconnect(handler);
            }

            if self.session_list.state() != LoadingState::Ready {
                return None;
            }

            let mut session_info = if session_id.is_empty() {
                (self.session_list.n_items() == 1)
                    .then(|| self.session_list.first())
                    .flatten()?
            } else {
                self.session_list.get(session_id)?
            };
            let target_session_id = session_info.session_id();

            if !session_info.is::<Session>() && !session_info.is::<FailedSession>() {
                let notifier =
                    OneshotNotifier::<()>::new("Application::resolve_ready_session_item");
                let receiver = notifier.listen();
                let target_id = target_session_id.clone();
                let handler = self
                    .session_list
                    .connect_items_changed(move |list, _, _, _| {
                        let done = list
                            .get(&target_id)
                            .is_none_or(|info| info.is::<Session>() || info.is::<FailedSession>());
                        if done {
                            notifier.notify();
                        }
                    });
                receiver.await;
                self.session_list.disconnect(handler);

                session_info = self.session_list.get(&target_session_id)?;
            }

            let session = session_info.downcast::<Session>().ok()?;
            if session.state() == SessionState::LoggedOut {
                return None;
            }

            if session.state() < SessionState::Ready {
                let notifier =
                    OneshotNotifier::<()>::new("Application::resolve_ready_session_state");
                let receiver = notifier.listen();
                let handler = session.connect_state_notify(move |session| {
                    if matches!(
                        session.state(),
                        SessionState::Ready | SessionState::LoggedOut
                    ) {
                        notifier.notify();
                    }
                });
                receiver.await;
                session.disconnect(handler);
            }

            (session.state() == SessionState::Ready).then_some(session)
        }
    }
}

glib::wrapper! {
    /// The Fractal application.
    pub struct Application(ObjectSubclass<imp::Application>)
        @extends gio::Application, gtk::Application, adw::Application,
        @implements gio::ActionMap, gio::ActionGroup;
}

impl Application {
    pub fn new() -> Self {
        glib::Object::builder()
            .property("application-id", Some(config::APP_ID))
            .property("flags", gio::ApplicationFlags::HANDLES_OPEN)
            .property("resource-base-path", Some("/org/tunaos/mandelbrot/"))
            .build()
    }

    /// The `UnifiedPush` registrations.
    pub(crate) fn push_registrations(&self) -> &RefCell<crate::unified_push::Registrations> {
        &self.imp().push_registrations
    }

    /// The application settings.
    pub(crate) fn settings(&self) -> gio::Settings {
        self.imp().settings.clone()
    }

    /// The system settings.
    pub(crate) fn system_settings(&self) -> SystemSettings {
        self.imp().system_settings.clone()
    }

    /// The list of logged-in sessions.
    pub(crate) fn session_list(&self) -> &SessionList {
        &self.imp().session_list
    }

    /// What the dock icon of the application shows.
    pub(crate) fn launcher_entry(&self) -> &LauncherEntry {
        &self.imp().launcher_entry
    }

    /// Whether Mandelbrot keeps running in the background when its window is
    /// closed.
    pub(crate) fn run_in_background(&self) -> bool {
        self.imp().settings.boolean(SETTINGS_KEY_RUN_IN_BACKGROUND)
    }

    /// Ask the Background portal for permission to run in the background (and
    /// autostart with `--gapplication-service` when `autostart` is set).
    ///
    /// Returns `Ok(true)` if permission was granted, `Ok(false)` if denied.
    pub(crate) async fn request_background(autostart: bool) -> Result<bool, String> {
        #[cfg(target_os = "linux")]
        {
            let reason = gettext(
                "Mandelbrot keeps running to check for new messages and show notifications.",
            );
            let handle = crate::spawn_tokio!(async move {
                let response = ashpd::desktop::background::Background::request()
                    .reason(reason.as_str())
                    .auto_start(autostart)
                    .command(["fractal", "--gapplication-service"])
                    .send()
                    .await?
                    .response()?;
                Ok::<_, ashpd::Error>(response.run_in_background())
            });

            handle
                .await
                .expect("task was not aborted")
                .map_err(|error| error.to_string())
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = autostart;
            Ok(true)
        }
    }

    /// Run Fractal.
    pub(crate) fn run(&self) {
        info!("{} ({})", APP_NAME, config::APP_ID);
        info!("Version: {} ({})", config::VERSION, config::PROFILE);
        info!("Datadir: {}", config::PKGDATADIR);

        ApplicationExtManual::run(self);
    }
}

impl Default for Application {
    fn default() -> Self {
        gio::Application::default()
            .and_downcast::<Application>()
            .expect("application should always be available")
    }
}

/// Tell the person which of the files they shared were not.
fn toast_not_shared(window: &Window, paths: &[std::path::PathBuf]) {
    let files = crate::hand_off::file_names(paths);
    toast!(
        window,
        // Translators: Do NOT translate the content between '{' and '}', this is a
        // variable name.
        gettext_f("Not shared: {files}", &[("files", &files)])
    );
}

/// The main window, of type `W`, whichever window is active.
///
/// The active window may be the small window of a call, so it must not be
/// taken for the main window.
pub(crate) fn main_window<W: IsA<gtk::Window>>(app: &impl IsA<gtk::Application>) -> Option<W> {
    app.windows()
        .into_iter()
        .find_map(|window| window.downcast::<W>().ok())
}

/// Close the main window, of type `W`, whichever window is active.
fn close_main_window<W: IsA<gtk::Window>>(app: &impl IsA<gtk::Application>) {
    if let Some(window) = main_window::<W>(app) {
        window.close();
    }
}

/// The profile that was built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum AppProfile {
    /// A stable release.
    Stable,
    /// A beta release.
    Beta,
    /// A development release.
    Devel,
}

impl AppProfile {
    /// The string representation of this `AppProfile`.
    pub(crate) fn as_str(&self) -> &str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
            Self::Devel => "devel",
        }
    }

    /// Whether this `AppProfile` should use the `.devel` CSS class on windows.
    pub(crate) fn should_use_devel_class(self) -> bool {
        matches!(self, Self::Devel)
    }

    /// The name of the directory where to put data for this profile.
    pub(crate) fn dir_name(self) -> Cow<'static, str> {
        match self {
            AppProfile::Stable => Cow::Borrowed(GETTEXT_PACKAGE),
            _ => Cow::Owned(format!("{GETTEXT_PACKAGE}-{self}")),
        }
    }
}

impl fmt::Display for AppProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The state of the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NetworkState {
    /// The network is available.
    Unavailable,
    /// The network is available with the given connectivity.
    Available(gio::NetworkConnectivity),
}

impl NetworkState {
    /// Construct the network state with the given network monitor.
    fn with_monitor(monitor: &gio::NetworkMonitor) -> Self {
        if monitor.is_network_available() {
            Self::Available(monitor.connectivity())
        } else {
            Self::Unavailable
        }
    }

    /// Log this network state.
    fn log(self) {
        match self {
            Self::Unavailable => {
                info!("Network is unavailable");
            }
            Self::Available(connectivity) => {
                info!("Network connectivity is {connectivity:?}");
            }
        }
    }
}

impl Default for NetworkState {
    fn default() -> Self {
        Self::Available(gio::NetworkConnectivity::Full)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use super::*;

    #[gtk::test]
    fn quit_closes_the_main_window_while_another_one_is_active() {
        let app = gtk::Application::new(None::<&str>, gio::ApplicationFlags::NON_UNIQUE);
        let other_was_active = Rc::new(Cell::new(false));
        let main_closed = Rc::new(Cell::new(false));
        let other_closed = Rc::new(Cell::new(false));

        app.connect_activate(clone!(
            #[strong]
            other_was_active,
            #[strong]
            main_closed,
            #[strong]
            other_closed,
            move |app| {
                // The main window has its own type, and the small window of a
                // call is added after it.
                let main_window = gtk::ApplicationWindow::new(app);
                let other_window = gtk::Window::new();
                other_window.set_application(Some(app));

                for (window, closed) in [
                    (main_window.upcast_ref::<gtk::Window>(), main_closed.clone()),
                    (&other_window, other_closed.clone()),
                ] {
                    // Closing does nothing to a window that was never realized.
                    WidgetExt::realize(window);
                    window.connect_close_request(move |_| {
                        closed.set(true);
                        glib::Propagation::Proceed
                    });
                }

                other_was_active.set(app.active_window().as_ref() == Some(&other_window));
                close_main_window::<gtk::ApplicationWindow>(app);
                main_window.destroy();
                other_window.destroy();
            }
        ));
        app.run_with_args::<&str>(&[]);

        assert!(other_was_active.get());
        assert!(main_closed.get());
        assert!(!other_closed.get());
    }
}
