//! Synchronization orchestration for a Matrix session.

use std::{sync::Arc, time::Duration};

use futures_util::{StreamExt, pin_mut};
use gtk::{
    glib::{self, clone},
    prelude::{ListModelExt, ListModelExtManual},
    subclass::prelude::*,
};
use mandelbrot_bridges::{
    image_pack::ROOM_PACK_TYPES,
    room::{
        BRIDGE_EVENT_TYPE, DISAPPEARING_TIMER_EVENT_TYPE, HALF_SHOT_BRIDGE_EVENT_TYPE,
        ROOM_FEATURES_EVENT_TYPE,
    },
};
use matrix_sdk::{config::SyncSettings, sync::SyncResponse};
use matrix_sdk_ui::{
    eyeball_im::VectorDiff,
    room_list_service::{RoomListLoadingState, filters::new_filter_all},
    sync_service::{State as SyncServiceState, SyncService},
};
use ruma::{
    OwnedRoomId,
    api::{
        FeatureFlag,
        client::filter::{FilterDefinition, RoomFilter},
    },
    assign,
    events::StateEventType,
};
use tokio::time::sleep;
use tokio_stream::wrappers::BroadcastStream;
use tracing::{debug, error, info, warn};

use super::{
    MISSED_SYNC_DELAYS, MISSED_SYNC_OFFLINE_COUNT, SessionState, SyncMode, SyncServiceWrapper,
    WIDGET_EVENT_TYPE, imp::Session, is_sliding_sync_unsupported_error, presence::shared_state,
};
use crate::{session_list::SessionInfoExt, spawn, spawn_tokio, utils::TokioDrop};

/// How often the online status is renewed with sliding sync.
///
/// Synapse does not count sliding sync requests as activity, and marks a user
/// offline 30 seconds after their status was last set.
const PRESENCE_RENEWAL_INTERVAL: Duration = Duration::from_secs(20);

impl Session {
    /// Start syncing the Matrix client.
    ///
    /// The first call detects whether the homeserver supports simplified
    /// sliding sync (MSC4186) and then selects the sync method for the
    /// rest of the session's lifetime, unless sliding sync fails with an
    /// unsupported error, in which case we fall back to classic sync.
    pub(super) fn sync(&self) {
        if self.state.get() < SessionState::InitialSync || !self.is_homeserver_reachable.get() {
            return;
        }

        // The presence sent with sync requests might be ignored, in particular
        // with sliding sync, so also tell the homeserver directly.
        if self.sync_mode.get() != SyncMode::Unknown {
            self.apply_presence_sharing();
        }

        match self.sync_mode.get() {
            SyncMode::Unknown => self.detect_sync_mode(),
            SyncMode::SlidingSync => self.sliding_sync(),
            SyncMode::Classic => self.classic_sync(),
        }
    }

    /// Tell the homeserver whether the user is online, as the settings say,
    /// and use the same presence for the following sync requests.
    pub(super) fn apply_presence_sharing(&self) {
        self.update_presence_renewal();

        spawn!(clone!(
            #[weak(rename_to = imp)]
            self,
            async move {
                let settings = imp.obj().settings();
                let client = imp.client().clone();

                // Change what sync sends right away, without waiting for an
                // earlier request. This does not send anything itself.
                let state = shared_state(settings.share_presence_enabled());
                if let Err(error) = client.set_presence(state, None, false).await {
                    debug!("Could not set the presence for sync: {error}");
                }

                let _guard = imp.presence_lock.lock().await;
                imp.send_presence().await;
            }
        ));
    }

    /// Send the presence that the settings ask for to the homeserver.
    ///
    /// The caller must hold `presence_lock`.
    async fn send_presence(&self) {
        let client = self.client().clone();
        // Read the setting only now, it might have changed while waiting.
        let state = shared_state(self.obj().settings().share_presence_enabled());
        let handle = spawn_tokio!(async move { client.set_presence(state, None, true).await });

        if let Err(error) = handle.await.expect("task was not aborted") {
            // Homeservers with presence turned off may reject this.
            debug!(
                session = self.obj().session_id(),
                "Could not set the presence: {error}"
            );
        }
    }

    /// Start or stop renewing the online status, depending on whether it is
    /// needed.
    ///
    /// An offline status does not expire, and classic sync requests keep the
    /// user online.
    fn update_presence_renewal(&self) {
        let is_needed = self.state.get() >= SessionState::InitialSync
            && self.is_homeserver_reachable.get()
            && self.sync_mode.get() == SyncMode::SlidingSync
            && self.obj().settings().share_presence_enabled();

        if !is_needed {
            self.stop_presence_renewal();
            return;
        }
        if self.presence_renewal_source.borrow().is_some() {
            return;
        }

        let interval = PRESENCE_RENEWAL_INTERVAL;
        #[cfg(test)]
        let interval = self.presence_renewal_interval.get().unwrap_or(interval);

        let source = glib::timeout_add_local(
            interval,
            clone!(
                #[weak(rename_to = imp)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    imp.renew_presence();
                    glib::ControlFlow::Continue
                }
            ),
        );
        self.presence_renewal_source.replace(Some(source));
    }

    /// Stop renewing the online status.
    pub(super) fn stop_presence_renewal(&self) {
        if let Some(source) = self.presence_renewal_source.take() {
            source.remove();
        }
    }

    /// Set the online status again, before it expires.
    fn renew_presence(&self) {
        spawn!(clone!(
            #[weak(rename_to = imp)]
            self,
            async move {
                // A request that is still running makes this one unnecessary,
                // and renewals must not pile up behind it.
                let Some(_guard) = imp.presence_lock.try_lock() else {
                    return;
                };
                // The renewal might have been stopped before this task ran.
                if imp.presence_renewal_source.borrow().is_none() {
                    return;
                }
                imp.send_presence().await;
            }
        ));
    }

    /// Detect whether the homeserver supports simplified sliding sync and
    /// start the proper sync method.
    fn detect_sync_mode(&self) {
        let client = self.client().clone();

        spawn!(clone!(
            #[weak(rename_to = imp)]
            self,
            async move {
                let handle = spawn_tokio!(async move { client.supported_versions().await });

                match handle.await.expect("task was not aborted") {
                    Ok(supported) => {
                        let mode = if supported.features.contains(&FeatureFlag::Msc4186) {
                            info!(
                                session = imp.obj().session_id(),
                                "Homeserver supports simplified sliding sync (MSC4186), \
                                 using sliding sync"
                            );
                            SyncMode::SlidingSync
                        } else {
                            info!(
                                session = imp.obj().session_id(),
                                "Homeserver does not support simplified sliding sync \
                                 (MSC4186), using classic sync"
                            );
                            SyncMode::Classic
                        };

                        imp.sync_mode.set(mode);
                        imp.sync();
                    }
                    Err(error) => {
                        error!(
                            session = imp.obj().session_id(),
                            "Could not detect simplified sliding sync support: {error}"
                        );
                        imp.handle_missed_sync();
                    }
                }
            }
        ));
    }

    /// Handle a failed synchronization attempt.
    ///
    /// Updates the offline state and schedules a new synchronization
    /// attempt after a delay.
    fn handle_missed_sync(&self) {
        let missed_sync_count = self.missed_sync_count.get();

        // If there are too many failed attempts, mark the session as offline.
        if missed_sync_count == MISSED_SYNC_OFFLINE_COUNT {
            self.set_offline(true);
        }

        // Increase the count of missed syncs, if we have not reached the maximum value.
        if missed_sync_count < 4 {
            self.missed_sync_count.set(missed_sync_count + 1);
        }

        // Wait a little before trying again.
        let delay = MISSED_SYNC_DELAYS[missed_sync_count];
        glib::timeout_add_seconds_local_once(
            delay as u32,
            clone!(
                #[weak(rename_to = imp)]
                self,
                move || {
                    imp.sync();
                }
            ),
        );
    }

    /// Start or restart the sync service using simplified sliding sync.
    fn sliding_sync(&self) {
        if let Some(sync_service) = &*self.sync_service.borrow() {
            // The service was already created, make sure it is running.
            let sync_service = sync_service.0.clone();
            spawn_tokio!(async move {
                sync_service.start().await;
            });
            return;
        }

        let client = self.client().clone();

        spawn!(clone!(
            #[weak(rename_to = imp)]
            self,
            async move {
                let handle =
                    spawn_tokio!(async move { SyncService::builder(client).build().await });

                match handle.await.expect("task was not aborted") {
                    Ok(sync_service) => {
                        let sync_service = Arc::new(sync_service);
                        imp.sync_service
                            .replace(Some(TokioDrop::new(SyncServiceWrapper(
                                sync_service.clone(),
                            ))));

                        imp.watch_sync_service_state(&sync_service);
                        imp.watch_room_list_entries(&sync_service);
                        imp.watch_room_updates();

                        spawn_tokio!(async move {
                            sync_service.start().await;
                        });
                        imp.refresh_bridge_state();
                        // New rooms (e.g. a chat a bridge just created) don't
                        // carry their bridge state in their timeline.
                        imp.obj().room_list().connect_items_changed(clone!(
                            #[weak]
                            imp,
                            move |_, _, _, added| {
                                if added > 0 {
                                    imp.schedule_bridge_state_refresh();
                                }
                            }
                        ));
                    }
                    Err(error) => {
                        error!(
                            session = imp.obj().session_id(),
                            "Could not create sync service, falling back to classic sync: \
                             {error}"
                        );
                        imp.sync_mode.set(SyncMode::Classic);
                        imp.sync();
                    }
                }
            }
        ));
    }

    /// Watch the state of the sync service.
    fn watch_sync_service_state(&self, sync_service: &SyncService) {
        let state_stream = sync_service.state();
        let obj_weak = glib::SendWeakRef::from(self.obj().downgrade());

        let fut = state_stream.for_each(move |state| {
            let obj_weak = obj_weak.clone();
            async move {
                let ctx = glib::MainContext::default();
                ctx.spawn(async move {
                    spawn!(async move {
                        if let Some(obj) = obj_weak.upgrade() {
                            obj.imp().handle_sync_service_state(&state);
                        }
                    });
                });
            }
        });

        let handle = spawn_tokio!(fut).abort_handle();
        self.sync_service_state_handle.replace(Some(handle));
    }

    /// Handle a state change of the sync service.
    fn handle_sync_service_state(&self, state: &SyncServiceState) {
        let obj = self.obj();
        let session_id = obj.session_id();

        match state {
            SyncServiceState::Running => {
                debug!(session = session_id, "Sync service is running");
                self.set_offline(false);
                self.missed_sync_count.set(0);
            }
            SyncServiceState::Error(error) => {
                error!(session = session_id, "Sync service error: {error}");

                if is_sliding_sync_unsupported_error(error) {
                    info!(
                        session = session_id,
                        "Homeserver rejected simplified sliding sync, falling back to \
                         classic sync"
                    );
                    self.stop_sliding_sync();
                    self.sync_mode.set(SyncMode::Classic);
                    self.sync();
                    return;
                }

                self.handle_missed_sync();
            }
            SyncServiceState::Idle | SyncServiceState::Terminated | SyncServiceState::Offline => {
                // Graceful states, nothing to do.
            }
        }
    }

    /// Watch the entries of the sync service's room list.
    ///
    /// This is the source of the room membership of the session's
    /// `RoomList` when sliding sync is used. It also watches the loading
    /// state of the SDK's room list to detect the end of the first
    /// synchronization.
    /// Fetch the bridge state of every room, then let the rooms reload
    /// their bridge info (#2579).
    ///
    /// The SDK's room list asks for a fixed set of state events that doesn't
    /// include `m.bridge`, `uk.half-shot.bridge` or
    /// `com.beeper.room_features`, so with sliding sync a room would never
    /// know it is bridged. A separate, short-lived sliding sync connection
    /// with one list over all rooms, without timeline events, fetches only
    /// that state and stops once every room is loaded. Classic sync gets the
    /// full state already.
    /// Keep the bridge state of every room up to date once it is loaded:
    /// accepting a message request, joining an invited bridged chat or a
    /// bridge changing what it supports all change that state, and the SDK's
    /// room list doesn't sync it. Runs once per session.
    fn follow_bridge_state(&self, client: matrix_sdk::Client) {
        if self.bridge_state_follower.borrow().is_some() {
            return;
        }
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let handle = spawn_tokio!(async move { follow_bridge_state(client, sender).await });
        self.bridge_state_follower
            .replace(Some(AbortOnDrop(handle.abort_handle())));
        let obj_weak = self.obj().downgrade();
        spawn!(async move {
            while let Some(room_ids) = receiver.recv().await {
                let Some(obj) = obj_weak.upgrade() else {
                    break;
                };
                let room_list = obj.room_list();
                for room_id in room_ids {
                    if let Some(room) = room_list.get(&room_id) {
                        room.reload_bridge_info();
                        room.reload_widgets();
                    }
                }
            }
        });
    }

    /// Refresh the bridge state a few seconds from now, once.
    fn schedule_bridge_state_refresh(&self) {
        if self.bridge_state_refresh.borrow().is_some() {
            return;
        }
        let source = glib::timeout_add_seconds_local_once(
            5,
            clone!(
                #[weak(rename_to = imp)]
                self,
                move || {
                    imp.bridge_state_refresh.take();
                    imp.refresh_bridge_state();
                }
            ),
        );
        self.bridge_state_refresh.replace(Some(source));
    }

    pub(super) fn refresh_bridge_state(&self) {
        let obj = self.obj();
        let client = obj.client();
        spawn!(clone!(
            #[weak]
            obj,
            async move {
                let fetch_client = client.clone();
                let handle = spawn_tokio!(async move { fetch_bridge_state(fetch_client).await });
                if handle.await.expect("task was not aborted") {
                    for room in obj.room_list().iter::<crate::session::Room>().flatten() {
                        room.reload_bridge_info();
                        room.reload_widgets();
                    }
                    obj.imp().follow_bridge_state(client);
                }
                // Know the account's bridges (and so their bot chats) without
                // waiting for the Bridges page.
                obj.bridges().refresh().await;
            }
        ));
    }

    fn watch_room_list_entries(&self, sync_service: &SyncService) {
        let room_list_service = sync_service.room_list_service();
        let obj_weak = glib::SendWeakRef::from(self.obj().downgrade());

        let fut = async move {
            let all_rooms = match room_list_service.all_rooms().await {
                Ok(all_rooms) => all_rooms,
                Err(error) => {
                    error!("Could not get the sync service's room list: {error}");
                    return;
                }
            };

            // Watch the loading state to detect the end of the first sync.
            let mut loading_state_stream = all_rooms.loading_state();
            let obj_weak_clone = obj_weak.clone();
            let loading_state_fut = async move {
                while let Some(state) = loading_state_stream.next().await {
                    if matches!(state, RoomListLoadingState::Loaded { .. }) {
                        let ctx = glib::MainContext::default();
                        ctx.spawn(async move {
                            spawn!(async move {
                                if let Some(obj) = obj_weak_clone.upgrade() {
                                    obj.imp().handle_first_sync_done();
                                }
                            });
                        });
                        break;
                    }
                }
            };

            let entries_fut = async {
                let (entries_stream, entries_controller) =
                    all_rooms.entries_with_dynamic_adapters(usize::MAX);
                // We want all the rooms, the filtering and sorting is done
                // by the models on top of the session's `RoomList`.
                entries_controller.set_filter(Box::new(new_filter_all(Vec::new())));

                pin_mut!(entries_stream);
                while let Some(diff_list) = entries_stream.next().await {
                    let diff_list = diff_list
                        .into_iter()
                        .map(|diff| diff.map(|item| item.into_inner().room_id().to_owned()))
                        .collect::<Vec<VectorDiff<OwnedRoomId>>>();

                    let obj_weak = obj_weak.clone();
                    let ctx = glib::MainContext::default();
                    ctx.spawn(async move {
                        spawn!(async move {
                            if let Some(obj) = obj_weak.upgrade() {
                                obj.imp().room_list().handle_sliding_sync_entries(diff_list);
                            }
                        });
                    });
                }
            };

            futures_util::future::join(loading_state_fut, entries_fut).await;
        };

        let handle = spawn_tokio!(fut).abort_handle();
        self.room_list_entries_handle.replace(Some(handle));
    }

    /// Watch the room updates received via sync.
    ///
    /// With sliding sync, this is only used to forward the ambiguity
    /// changes of the members to the rooms, the room membership is handled
    /// via the sliding sync entries.
    fn watch_room_updates(&self) {
        let receiver = self.client().subscribe_to_all_room_updates();
        let stream = BroadcastStream::new(receiver);
        let obj_weak = glib::SendWeakRef::from(self.obj().downgrade());

        let fut = stream.for_each(move |updates| {
            let obj_weak = obj_weak.clone();
            async move {
                let Ok(updates) = updates else {
                    return;
                };

                let ctx = glib::MainContext::default();
                ctx.spawn(async move {
                    spawn!(async move {
                        if let Some(obj) = obj_weak.upgrade() {
                            obj.imp().room_list().handle_ambiguity_changes(&updates);
                        }
                    });
                });
            }
        });

        let handle = spawn_tokio!(fut).abort_handle();
        self.room_updates_handle.replace(Some(handle));
    }

    /// Handle the end of the first synchronization with sliding sync.
    fn handle_first_sync_done(&self) {
        debug!(
            session = self.obj().session_id(),
            "First sliding sync completed"
        );

        if self.state.get() < SessionState::Ready {
            self.set_state(SessionState::Ready);
            self.init_notifications();
        }

        self.set_offline(false);
        self.missed_sync_count.set(0);
    }

    /// Stop the sync service and the tasks watching it, if any.
    pub(super) fn stop_sliding_sync(&self) {
        for handle in [
            self.sync_service_state_handle.take(),
            self.room_list_entries_handle.take(),
            self.room_updates_handle.take(),
        ]
        .into_iter()
        .flatten()
        {
            handle.abort();
        }

        if let Some(sync_service) = self.sync_service.take() {
            let sync_service = sync_service.0.clone();
            spawn_tokio!(async move {
                sync_service.stop().await;
            });
        }
    }

    /// Start syncing the Matrix client with the classic `/sync` endpoint.
    fn classic_sync(&self) {
        // Classic sync brings the rooms' full state, bridge state included;
        // load the account's bridges once the first responses are in.
        glib::timeout_add_seconds_local_once(
            10,
            clone!(
                #[weak(rename_to = imp)]
                self,
                move || {
                    let obj = imp.obj().clone();
                    spawn!(async move {
                        obj.bridges().refresh().await;
                    });
                }
            ),
        );

        let client = self.client().clone();
        let obj_weak = glib::SendWeakRef::from(self.obj().downgrade());

        let handle = spawn_tokio!(async move {
            // The event cache follows sync responses on its own (matrix-sdk 0.20
            // enables it always; there is nothing to subscribe).

            // TODO: only create the filter once and reuse it in the future
            let filter = assign!(FilterDefinition::default(), {
                room: assign!(RoomFilter::with_lazy_loading(), {
                    include_leave: true,
                }),
            });

            let sync_settings = SyncSettings::new()
                .timeout(Duration::from_secs(30))
                .ignore_timeout_on_first_sync(true)
                .filter(filter.into());

            let mut sync_stream = Box::pin(client.sync_stream(sync_settings).await);
            while let Some(response) = sync_stream.next().await {
                let obj_weak = obj_weak.clone();
                let ctx = glib::MainContext::default();
                let delay = ctx
                    .spawn(async move {
                        spawn!(async move {
                            if let Some(obj) = obj_weak.upgrade() {
                                obj.imp().handle_sync_response(response)
                            } else {
                                None
                            }
                        })
                        .await
                        .expect("task was not aborted")
                    })
                    .await
                    .expect("task was not aborted");

                if let Some(delay) = delay {
                    sleep(delay).await;
                }
            }
        })
        .abort_handle();

        self.sync_handle.replace(Some(handle));
    }

    /// Handle the response received via sync.
    ///
    /// Returns the delay to wait for before making the next sync, if
    /// necessary.
    fn handle_sync_response(
        &self,
        response: Result<SyncResponse, matrix_sdk::Error>,
    ) -> Option<Duration> {
        let obj = self.obj();
        let session_id = obj.session_id();
        debug!(session = session_id, "Received sync response");

        match response {
            Ok(response) => {
                self.room_list().handle_room_updates(response.rooms);

                if self.state.get() < SessionState::Ready {
                    self.set_state(SessionState::Ready);
                    self.init_notifications();
                }

                self.set_offline(false);
                self.missed_sync_count.set(0);

                None
            }
            Err(error) => {
                let missed_sync_count = self.missed_sync_count.get();

                // If there are too many failed attempts, mark the session as offline.
                if missed_sync_count == MISSED_SYNC_OFFLINE_COUNT {
                    self.set_offline(true);
                }

                // Increase the count of missed syncs, if we have not reached the maximum value.
                if missed_sync_count < 4 {
                    self.missed_sync_count.set(missed_sync_count + 1);
                }

                error!(session = session_id, "Could not perform sync: {error}");

                // Sleep a little between attempts.
                let delay = MISSED_SYNC_DELAYS[missed_sync_count];
                Some(Duration::from_secs(delay))
            }
        }
    }
}

/// Stops a tokio task when dropped, e.g. with the session.
#[derive(Debug)]
pub(super) struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Follow the bridge state of every room on a long-polling sliding sync
/// connection, sending the IDs of the rooms whose state changed.
async fn follow_bridge_state(
    client: matrix_sdk::Client,
    sender: tokio::sync::mpsc::UnboundedSender<Vec<ruma::OwnedRoomId>>,
) {
    let Some(sliding_sync) = bridge_state_sync(&client, "bridge-live", None).await else {
        return;
    };
    let stream = sliding_sync.sync();
    pin_mut!(stream);
    let mut delay = Duration::from_secs(1);
    loop {
        match stream.next().await {
            Some(Ok(summary)) => {
                delay = Duration::from_secs(1);
                if !summary.rooms.is_empty() && sender.send(summary.rooms).is_err() {
                    return;
                }
            }
            Some(Err(error)) => {
                warn!("Bridge state sync failed, retrying: {error}");
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(60));
            }
            // The stream ends after an error; start it again.
            None => {
                stream.set(sliding_sync.sync());
            }
        }
    }
}

/// A sliding sync connection with one list over all rooms that only asks for
/// [`extra_required_state`]. `poll_timeout` `None` keeps the default long poll.
///
/// `id` must be shorter than 16 characters.
async fn bridge_state_sync(
    client: &matrix_sdk::Client,
    id: &str,
    poll_timeout: Option<Duration>,
) -> Option<matrix_sdk::sliding_sync::SlidingSync> {
    use matrix_sdk::sliding_sync::{SlidingSyncList, SlidingSyncMode};

    let list = SlidingSyncList::builder(BRIDGE_STATE_LIST)
        .sync_mode(SlidingSyncMode::new_growing(200))
        .timeline_limit(0)
        .required_state(extra_required_state());
    let builder = match client.sliding_sync(id) {
        Ok(builder) => builder.add_list(list),
        Err(error) => {
            error!("Could not set up the bridge state sync: {error}");
            return None;
        }
    };
    let builder = match poll_timeout {
        Some(timeout) => builder.poll_timeout(timeout),
        None => builder,
    };
    builder
        .build()
        .await
        .inspect_err(|error| error!("Could not set up the bridge state sync: {error}"))
        .ok()
}

/// The state that the bridge state connections ask for, as event types and
/// state keys: what the app reads that the SDK's room list doesn't request.
/// Besides the bridge state, that is the rooms' widgets, sticker packs and
/// pinned events.
fn extra_required_state() -> Vec<(StateEventType, String)> {
    [
        BRIDGE_EVENT_TYPE,
        HALF_SHOT_BRIDGE_EVENT_TYPE,
        ROOM_FEATURES_EVENT_TYPE,
        DISAPPEARING_TIMER_EVENT_TYPE,
        WIDGET_EVENT_TYPE,
    ]
    .into_iter()
    .chain(ROOM_PACK_TYPES)
    .map(|event_type| (StateEventType::from(event_type), "*".to_owned()))
    .chain([(StateEventType::RoomPinnedEvents, String::new())])
    .collect()
}

/// The list of the bridge state connections.
const BRIDGE_STATE_LIST: &str = "bridge-state";

/// Run a sliding sync connection that only fetches that state, until every
/// room is loaded. Returns whether it got that far.
async fn fetch_bridge_state(client: matrix_sdk::Client) -> bool {
    use matrix_sdk::sliding_sync::SlidingSyncListLoadingState;

    let Some(sliding_sync) = bridge_state_sync(&client, "bridge-state", Some(Duration::ZERO)).await
    else {
        return false;
    };

    let stream = sliding_sync.sync();
    pin_mut!(stream);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    loop {
        let next = tokio::time::timeout_at(deadline, stream.next()).await;
        match next {
            Ok(Some(Ok(_))) => {
                let loaded = sliding_sync
                    .on_list(BRIDGE_STATE_LIST, |list| {
                        std::future::ready(list.state() == SlidingSyncListLoadingState::FullyLoaded)
                    })
                    .await
                    .unwrap_or(true);
                if loaded {
                    debug!("Fetched the bridge state of every room");
                    return true;
                }
            }
            Ok(Some(Err(error))) => {
                // Servers without sliding sync never get here: this only runs
                // alongside the sync service.
                error!("Could not fetch bridge state: {error}");
                return false;
            }
            Ok(None) | Err(_) => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The SDK's room list doesn't request these, so with sliding sync a type
    /// missing here never reaches the store.
    #[test]
    fn extra_state_covers_bridges_widgets_and_pinned_events() {
        let mut requested = extra_required_state()
            .into_iter()
            .map(|(event_type, state_key)| (event_type.to_string(), state_key))
            .collect::<Vec<_>>();
        requested.sort();

        assert_eq!(
            requested,
            [
                ("com.beeper.disappearing_timer", "*"),
                ("com.beeper.room_features", "*"),
                ("im.ponies.room_emotes", "*"),
                ("im.vector.modular.widgets", "*"),
                ("m.bridge", "*"),
                ("m.room.image_pack", "*"),
                ("m.room.pinned_events", ""),
                ("uk.half-shot.bridge", "*"),
            ]
            .map(|(event_type, state_key)| (event_type.to_owned(), state_key.to_owned()))
        );
    }
}
