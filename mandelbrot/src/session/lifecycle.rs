//! Session lifecycle: preparation, homeserver reachability, token storage and
//! clean-up after logout.

use std::future::Future;

use futures_util::StreamExt;
use gtk::{gio, glib, glib::clone, prelude::*, subclass::prelude::*};
use matrix_sdk::SessionChange;
use tokio_stream::wrappers::BroadcastStream;
use tracing::{debug, error, info};

use super::{SessionState, imp::Session};
use crate::{
    Application, session_list::SessionInfoExt, spawn, spawn_tokio, utils::media::image::IMAGE_QUEUE,
};

impl Session {
    /// The homeserver URL as a `GNetworkAddress`.
    pub(super) fn homeserver_address(&self) -> gio::NetworkAddress {
        let obj = self.obj();
        let homeserver = obj.homeserver();
        let default_port = if homeserver.scheme() == "http" {
            80
        } else {
            443
        };

        gio::NetworkAddress::parse_uri(homeserver.as_str(), default_port)
            .expect("url is parsed successfully")
    }

    /// Check whether the homeserver is reachable.
    pub(super) async fn update_homeserver_reachable(&self) {
        // If there is a timeout, remove it, we will add a new one later if needed.
        if let Some(source) = self.homeserver_reachable_source.take() {
            source.remove();
        }
        let Some(_guard) = self.homeserver_reachable_lock.try_lock() else {
            // There is an ongoing check.
            return;
        };

        let monitor = gio::NetworkMonitor::default();
        let is_network_available = monitor.is_network_available();

        let is_homeserver_reachable = if is_network_available {
            // Check if we can reach the homeserver.
            let address = self.homeserver_address();

            match monitor.can_reach_future(&address).await {
                Ok(()) => true,
                Err(error) => {
                    error!(
                        session = self.obj().session_id(),
                        "Homeserver is not reachable: {error}"
                    );
                    false
                }
            }
        } else {
            false
        };

        self.set_is_homeserver_reachable(is_homeserver_reachable);

        if is_network_available && !is_homeserver_reachable {
            // Check again later if the homeserver is reachable.
            let source = glib::timeout_add_seconds_local_once(
                10,
                clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move || {
                        imp.homeserver_reachable_source.take();

                        spawn!(async move {
                            imp.update_homeserver_reachable().await;
                        });
                    }
                ),
            );
            self.homeserver_reachable_source.replace(Some(source));
        }
    }

    /// Set whether the homeserver is reachable.
    pub(super) fn set_is_homeserver_reachable(&self, is_reachable: bool) {
        if self.is_homeserver_reachable.get() == is_reachable {
            return;
        }
        let obj = self.obj();

        self.is_homeserver_reachable.set(is_reachable);

        if let Some(handle) = self.sync_handle.take() {
            handle.abort();
        }

        if is_reachable {
            info!(session = obj.session_id(), "Homeserver is reachable");

            // Restart the sync loop.
            self.sync();
        } else {
            // Pause the sync service, it will be restarted when the
            // homeserver is reachable again.
            if let Some(sync_service) = &*self.sync_service.borrow() {
                let sync_service = sync_service.0.clone();
                spawn_tokio!(async move {
                    sync_service.stop().await;
                });
            }

            self.stop_presence_renewal();
            self.set_offline(true);
        }

        obj.notify_is_homeserver_reachable();
    }

    /// Set whether this session is synchronized with the homeserver.
    pub(super) fn set_offline(&self, is_offline: bool) {
        if self.is_offline.get() == is_offline {
            return;
        }

        if !is_offline {
            // Restart the send queues, in case they were stopped.
            let client = self.client().clone();
            spawn_tokio!(async move {
                client.send_queue().set_enabled(true).await;
            });
        }

        self.is_offline.set(is_offline);
        self.obj().notify_is_offline();

        self.show_cached_rooms_if_offline();
    }

    /// Show the rooms restored from the store while offline, instead of
    /// waiting for a first sync that cannot happen.
    ///
    /// Without such rooms, as at the first login, there is nothing to show yet.
    fn show_cached_rooms_if_offline(&self) {
        if self.is_offline.get()
            && self.has_cached_rooms.get()
            && self.state.get() == SessionState::InitialSync
        {
            info!(
                session = self.obj().session_id(),
                "Offline, showing the cached rooms"
            );
            // Notifications are only set up with the first sync.
            self.set_state(SessionState::Ready);
        }
    }

    /// Mark this session as ready after a successful sync, and set up the
    /// notifications the first time.
    pub(super) fn handle_synced(&self) {
        self.set_state(SessionState::Ready);

        if !self.has_synced.replace(true) {
            self.init_notifications();
        }
    }
    /// Finish initialization of this session.
    pub(super) async fn prepare(&self) {
        spawn!(
            glib::Priority::LOW,
            clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    // First, load the profile from the cache, it will be quicker.
                    imp.init_user_profile().await;
                    // Then, check if the profile changed.
                    imp.update_user_profile().await;
                }
            )
        );

        self.global_account_data();
        self.watch_session_changes();
        self.update_homeserver_reachable().await;

        self.room_list().load().await;
        self.has_cached_rooms.set(self.room_list().n_items() > 0);
        self.verification_list().init();
        self.security.set_session(Some(&*self.obj()));

        let client = self.client().clone();
        // For the progress on the dock icon.
        client.send_queue().enable_upload_progress(true);
        spawn_tokio!(async move {
            client
                .send_queue()
                .respawn_tasks_for_rooms_with_unsent_requests()
                .await;
        });

        self.start_initial_sync();

        debug!(
            session = self.obj().session_id(),
            "A new session was prepared"
        );
    }

    /// Start the first sync, once the store is loaded.
    pub(super) fn start_initial_sync(&self) {
        self.set_state(SessionState::InitialSync);

        // The homeserver was checked, and might have been lost, before this.
        if !self.is_homeserver_reachable.get() && self.has_cached_rooms.get() {
            self.set_offline(true);
            self.show_cached_rooms_if_offline();
        }

        self.sync();
    }

    /// Watch the changes of the session, like being logged out or the
    /// tokens being refreshed.
    pub(super) fn watch_session_changes(&self) {
        let receiver = self.client().subscribe_to_session_changes();
        let stream = BroadcastStream::new(receiver);

        let obj_weak = glib::SendWeakRef::from(self.obj().downgrade());
        let fut = stream.for_each(move |change| {
            let obj_weak = obj_weak.clone();
            async move {
                let Ok(change) = change else {
                    return;
                };

                let ctx = glib::MainContext::default();
                ctx.spawn(async move {
                    spawn!(async move {
                        if let Some(obj) = obj_weak.upgrade() {
                            match change {
                                SessionChange::UnknownToken { .. } => {
                                    info!(
                                        session = obj.session_id(),
                                        "The access token is invalid, cleaning up the session…"
                                    );
                                    obj.imp().clean_up().await;
                                }
                                SessionChange::TokensRefreshed => {
                                    obj.imp().store_tokens().await;
                                }
                            }
                        }
                    });
                });
            }
        });

        let handle = spawn_tokio!(fut).abort_handle();
        self.session_changes_handle.replace(Some(handle));
    }
    /// Update the stored session tokens.
    pub(super) async fn store_tokens(&self) {
        let Some(session_tokens) = self.client().session_tokens() else {
            return;
        };

        debug!(
            session = self.obj().session_id(),
            "Storing updated session tokens…"
        );
        self.obj().info().store_tokens(session_tokens).await;
    }

    /// Clean up this session after it was logged out.
    ///
    /// This should only be called if the session has been logged out
    /// without calling `Session::log_out`.
    pub(super) async fn clean_up(&self) {
        // Logging out closes the small window of a call, which may be the last
        // one: do not quit before the data of the session is deleted.
        holding_application(self.delete_logged_out_session()).await;
    }

    /// Stop the logged out session and delete its data.
    async fn delete_logged_out_session(&self) {
        let obj = self.obj();
        self.set_state(SessionState::LoggedOut);

        if let Some(handle) = self.sync_handle.take() {
            handle.abort();
        }

        self.stop_sliding_sync();

        if let Some(settings) = self.settings.get() {
            settings.delete();
        }

        // Already done by `Session::log_out`. Otherwise the access token is
        // invalid, and the homeserver drops the pusher with the device.
        let app = Application::default();
        crate::unified_push::lifecycle::forget(
            app.dbus_connection().as_ref(),
            app.push_registrations(),
            obj.session_id(),
        );

        obj.info().clone().delete().await;

        self.notifications.clear();
        // Do not keep the decoded images of this account.
        IMAGE_QUEUE.clear_cache();
        Application::default()
            .launcher_entry()
            .remove_session(obj.session_id());

        debug!(
            session = obj.session_id(),
            "The logged out session was cleaned up"
        );
    }
}

/// Run `future` while holding the default application, so that closing its last
/// window meanwhile does not quit it before the future is done.
async fn holding_application<F: Future>(future: F) -> F::Output {
    let _hold = gio::Application::default().map(|app| app.hold());
    future.await
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc, time::Duration};

    use super::*;

    #[gtk::test]
    fn the_application_does_not_quit_before_the_clean_up_is_over() {
        let app = gtk::Application::new(None::<&str>, gio::ApplicationFlags::NON_UNIQUE);
        app.set_default();
        let cleaned_up = Rc::new(Cell::new(false));
        app.connect_activate(clone!(
            #[strong]
            cleaned_up,
            move |app| {
                let window = gtk::ApplicationWindow::new(app);
                let cleaned_up = cleaned_up.clone();
                spawn!(holding_application(async move {
                    // Logging out destroys the only window.
                    window.destroy();
                    glib::timeout_future(Duration::from_millis(50)).await;
                    cleaned_up.set(true);
                }));
            }
        ));
        let cleaned_up_before_shutdown = Rc::new(Cell::new(false));
        app.connect_shutdown(clone!(
            #[strong]
            cleaned_up,
            #[strong]
            cleaned_up_before_shutdown,
            move |_| cleaned_up_before_shutdown.set(cleaned_up.get())
        ));
        app.run_with_args::<&str>(&[]);

        assert!(cleaned_up_before_shutdown.get());
    }
}
