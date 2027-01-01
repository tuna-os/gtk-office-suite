//! Native `MatrixRTC` calls for a session.
//!
//! The [`CallManager`] owns one [`RtcCallSession`] engine per room with an
//! ongoing call, watches the `m.call.member` room state from sync, feeds
//! decrypted `io.element.call.encryption_keys` to-device events into the
//! engines, and exposes per-room call activity to the UI.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, LazyLock},
};

use gettextrs::gettext;
use gtk::{gio, glib, glib::clone, prelude::*, subclass::prelude::*};
use mandelbrot_matrixrtc::{
    CallMembership, CallMembershipIdentity, MatrixRtcSession, MemberStateEvent, RtcCallSession,
    RtcCallSessionConfig, RtcCallSessionEvent, RtcRoom, Status, ToDeviceEvent, Transport,
};
use matrix_sdk::{Client, deserialized_responses::EncryptionInfo};
use ruma::{
    EventId, OwnedEventId, OwnedRoomId, OwnedUserId, RoomId, UserId,
    events::{
        StateEventType,
        call::member::SyncCallMemberEvent,
        macros::EventContent,
        room::member::MembershipState,
        rtc::decline::{RtcDeclineEventContent, SyncRtcDeclineEvent},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use tokio::sync::mpsc;
use tracing::{debug, error, warn};

#[cfg(feature = "calls-media")]
mod camera;
mod client_api;
mod inhibit;
#[cfg(feature = "calls-media")]
mod media;
#[cfg(feature = "calls-media")]
mod screen;
mod state;

pub(crate) use self::{
    client_api::SdkRtcClientApi,
    state::{CallConnectionState, CallParticipant, CallState},
};
use super::Session;
use crate::{Application, Window, application::main_window, prelude::*, spawn, spawn_tokio, toast};

/// The content of an `io.element.call.encryption_keys` to-device event.
///
/// The exact content is validated by the `MatrixRTC` engine; this type only
/// exists so that the SDK dispatches the (Olm-decrypted) events to us.
#[derive(Clone, Debug, Deserialize, Serialize, EventContent)]
#[ruma_event(type = "io.element.call.encryption_keys", kind = ToDevice)]
pub(crate) struct CallEncryptionKeysEventContent {
    /// The raw fields of the event.
    #[serde(flatten)]
    pub(crate) data: BTreeMap<String, JsonValue>,
}

/// A message from the SDK event handlers to the manager.
enum CallManagerMessage {
    /// The `m.call.member` state of a room changed.
    RoomStateChanged(OwnedRoomId),
    /// A call encryption keys to-device event arrived.
    KeysReceived(ToDeviceEvent),
    /// A call of a room was declined.
    Declined {
        room_id: OwnedRoomId,
        /// Who declined, which can be us, from any of our sessions.
        sender: OwnedUserId,
        /// The notification event of the declined call.
        notification_id: OwnedEventId,
    },
}

/// An ongoing call with a running engine.
struct ActiveCall {
    engine: Arc<RtcCallSession>,
    state: CallState,
    pump: glib::JoinHandle<()>,
    handlers: Vec<glib::SignalHandlerId>,
    /// The media connection of this call.
    #[cfg(feature = "calls-media")]
    media: Option<media::MediaHandle>,
    /// The task applying media events to the call state.
    #[cfg(feature = "calls-media")]
    media_pump: Option<glib::JoinHandle<()>>,
}

impl Drop for ActiveCall {
    fn drop(&mut self) {
        self.pump.abort();
        for handler in self.handlers.drain(..) {
            self.state.disconnect(handler);
        }
        #[cfg(feature = "calls-media")]
        if let Some(media_pump) = self.media_pump.take() {
            media_pump.abort();
        }
    }
}

impl std::fmt::Debug for ActiveCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActiveCall").finish_non_exhaustive()
    }
}

/// The local camera of a room.
///
/// The camera can be turned on before the call is joined, in the prescreen,
/// so this is kept per room, independently of the [`ActiveCall`].
#[cfg(feature = "calls-media")]
#[derive(Debug, Default)]
struct CameraSlot {
    /// Where the captured frames are sent, shared with the media task.
    sink: Arc<camera::CameraSink>,
    /// The ongoing capture, if the camera is on.
    capture: Option<camera::CameraCapture>,
    /// Whether the camera is being started.
    starting: bool,
}

/// The local screen share of a room (INTEGRATION-PLAN A5, ADR 0016).
#[cfg(feature = "calls-media")]
#[derive(Debug, Default)]
struct ScreenSlot {
    /// Where the shared frames are sent, shared with the media task.
    sink: Arc<camera::CameraSink>,
    /// The ongoing share, if any.
    capture: Option<screen::ScreenCapture>,
    /// Whether the portal is being asked what to share.
    starting: bool,
}

mod imp {
    use std::cell::RefCell;

    use glib::subclass::Signal;

    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::CallManager)]
    pub struct CallManager {
        /// The current session.
        #[property(get, set = Self::set_session, explicit_notify, nullable)]
        session: glib::WeakRef<Session>,
        /// The number of call members per room, for rooms with an active
        /// call.
        pub(super) active_calls: RefCell<HashMap<OwnedRoomId, usize>>,
        /// The ongoing calls we joined or are joining.
        pub(super) calls: RefCell<HashMap<OwnedRoomId, super::ActiveCall>>,
        /// The calls that we declined, by the event that announced them.
        pub(super) declined_rings: RefCell<HashSet<OwnedEventId>>,
        /// The rooms whose ongoing call our user is in, from any device.
        pub(super) own_calls: RefCell<HashSet<OwnedRoomId>>,
        /// The call states driving the call UI, per room.
        pub(super) states: RefCell<HashMap<OwnedRoomId, CallState>>,
        /// Keeps the computer awake during the calls.
        pub(super) inhibitor: RefCell<super::inhibit::CallInhibitor>,
        /// The local camera, per room.
        #[cfg(feature = "calls-media")]
        pub(super) cameras: RefCell<HashMap<OwnedRoomId, super::CameraSlot>>,
        /// The local screen share, per room.
        #[cfg(feature = "calls-media")]
        pub(super) screens: RefCell<HashMap<OwnedRoomId, super::ScreenSlot>>,
        /// The preferred foci advertised by our homeserver (RTC transports
        /// endpoint, `.well-known` fallback).
        pub(super) preferred_foci: RefCell<Vec<Transport>>,
        /// Guards keeping the SDK event handlers alive.
        pub(super) handler_guards: RefCell<Vec<matrix_sdk::event_handler::EventHandlerDropGuard>>,
        /// The task listening for messages from the SDK event handlers.
        pub(super) listen_task: RefCell<Option<glib::JoinHandle<()>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CallManager {
        const NAME: &'static str = "CallManager";
        type Type = super::CallManager;
    }

    #[glib::derived_properties]
    impl ObjectImpl for CallManager {
        fn signals() -> &'static [Signal] {
            static SIGNALS: LazyLock<Vec<Signal>> = LazyLock::new(|| {
                vec![
                    Signal::builder("room-call-active-changed")
                        .param_types([String::static_type(), bool::static_type()])
                        .build(),
                ]
            });
            &SIGNALS
        }

        fn dispose(&self) {
            if let Some(task) = self.listen_task.take() {
                task.abort();
            }
            self.handler_guards.take();
            self.calls.take();
            self.inhibitor.borrow_mut().close();
        }
    }

    impl CallManager {
        /// Set the current session.
        fn set_session(&self, session: Option<&Session>) {
            if self.session.upgrade().as_ref() == session {
                return;
            }

            self.session.set(session);
            self.obj().notify_session();

            if let Some(session) = session {
                self.obj().init(session);
            }
        }
    }
}

glib::wrapper! {
    /// The native `MatrixRTC` calls API for a session.
    pub struct CallManager(ObjectSubclass<imp::CallManager>);
}

impl CallManager {
    pub(crate) fn new() -> Self {
        glib::Object::new()
    }

    /// Initialize the manager for the given session: install the SDK event
    /// handlers and fetch the preferred foci.
    fn init(&self, session: &Session) {
        let client = session.client();
        let (tx, rx) = mpsc::unbounded_channel();

        // Watch the call member state of all rooms.
        let state_tx = tx.clone();
        let state_handle =
            client.add_event_handler(move |_event: SyncCallMemberEvent, room: matrix_sdk::Room| {
                let _ = state_tx.send(CallManagerMessage::RoomStateChanged(
                    room.room_id().to_owned(),
                ));
                async {}
            });

        // Watch for call encryption keys to-device events. The SDK calls this
        // handler for events sent in the clear too; only an Olm-decrypted
        // event comes with encryption info.
        let keys_tx = tx.clone();
        let keys_handle = client.add_event_handler(
            move |event: CallEncryptionKeysEvent, encryption_info: Option<EncryptionInfo>| {
                let content = serde_json::to_value(&event.content).unwrap_or_default();
                let _ = keys_tx.send(CallManagerMessage::KeysReceived(ToDeviceEvent {
                    sender: event.sender.to_string(),
                    event_type: mandelbrot_matrixrtc::CALL_ENCRYPTION_KEYS_EVENT_TYPE.to_owned(),
                    content,
                    encrypted: encryption_info.is_some(),
                }));
                async {}
            },
        );

        // Watch for declined calls: ours, and the ones that we decline from
        // another session.
        let decline_handle =
            client.add_event_handler(move |event: SyncRtcDeclineEvent, room: matrix_sdk::Room| {
                if let SyncRtcDeclineEvent::Original(event) = event {
                    let _ = tx.send(CallManagerMessage::Declined {
                        room_id: room.room_id().to_owned(),
                        sender: event.sender,
                        notification_id: event.content.relates_to.event_id,
                    });
                }
                async {}
            });

        let mut guards = self.imp().handler_guards.borrow_mut();
        guards.push(client.event_handler_drop_guard(state_handle));
        guards.push(client.event_handler_drop_guard(keys_handle));
        guards.push(client.event_handler_drop_guard(decline_handle));
        drop(guards);

        // Process the messages on the main context.
        let listen_task = spawn!(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let mut rx = rx;
                while let Some(message) = rx.recv().await {
                    match message {
                        CallManagerMessage::RoomStateChanged(room_id) => {
                            obj.handle_room_state_changed(room_id).await;
                        }
                        CallManagerMessage::KeysReceived(event) => {
                            obj.handle_keys_received(&event);
                        }
                        CallManagerMessage::Declined {
                            room_id,
                            sender,
                            notification_id,
                        } => {
                            obj.handle_declined(&room_id, &sender, &notification_id);
                        }
                    }
                }
            }
        ));
        self.imp().listen_task.replace(Some(listen_task));

        self.fetch_preferred_foci(session);
    }

    /// The Matrix client of our session.
    fn client(&self) -> Option<Client> {
        Some(self.session()?.client())
    }

    /// Whether the given room has an active call.
    pub(crate) fn is_call_active(&self, room_id: &RoomId) -> bool {
        self.imp().active_calls.borrow().contains_key(room_id)
    }

    /// The number of members in the call of the given room.
    pub(crate) fn call_member_count(&self, room_id: &RoomId) -> usize {
        self.imp()
            .active_calls
            .borrow()
            .get(room_id)
            .copied()
            .unwrap_or_default()
    }

    /// The call state of the ongoing call in the given room, if we joined
    /// it.
    pub(crate) fn call_state(&self, room_id: &RoomId) -> Option<CallState> {
        self.imp()
            .calls
            .borrow()
            .get(room_id)
            .map(|call| call.state.clone())
    }

    /// Connect to the signal emitted when the call activity of a room
    /// changed.
    pub(crate) fn connect_room_call_active_changed<F: Fn(&Self, &RoomId, bool) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_closure(
            "room-call-active-changed",
            true,
            glib::closure_local!(move |obj: Self, room_id: String, active: bool| {
                if let Ok(room_id) = RoomId::parse(room_id) {
                    f(&obj, &room_id, active);
                }
            }),
        )
    }

    /// Stop asking for attention for the call in the given room, which was
    /// answered or declined.
    pub(crate) fn stop_ringing(&self, room_id: &RoomId) {
        if let Some(session) = self.session() {
            Application::default()
                .launcher_entry()
                .stop_ringing_in_room(session.session_id(), room_id);
            session.notifications().withdraw_calls(room_id);
        }
    }

    /// Whether the call announced by the given event was answered or declined
    /// by us, so that it must not ring anymore.
    pub(crate) fn is_ring_settled(&self, room_id: &RoomId, event_id: &EventId) -> bool {
        let imp = self.imp();
        imp.declined_rings.borrow().contains(event_id) || imp.own_calls.borrow().contains(room_id)
    }

    /// Note that we declined the call announced by the given event, and remove
    /// its notification.
    fn settle_declined(&self, room_id: &RoomId, event_id: &EventId) {
        let event_id = event_id.to_owned();
        self.imp()
            .declined_rings
            .borrow_mut()
            .insert(event_id.clone());

        if let Some(session) = self.session() {
            Application::default()
                .launcher_entry()
                .stop_ringing_in_room(session.session_id(), room_id);
            session.notifications().withdraw_call(room_id, &event_id);
        }
    }

    /// Decline the call announced by the given event, and tell the others with
    /// an `m.rtc.decline` event.
    pub(crate) async fn decline_call(&self, room_id: &RoomId, event_id: &EventId) {
        self.settle_declined(room_id, event_id);

        let Some(room) = self.client().and_then(|client| client.get_room(room_id)) else {
            warn!("Could not decline the call: unknown room {room_id}");
            return;
        };
        let content = RtcDeclineEventContent::new(event_id.to_owned());
        let handle = spawn_tokio!(async move { room.send(content).await });

        if let Err(error) = handle.await.expect("task was not aborted") {
            warn!("Could not decline the call: {error}");
        }
    }

    /// Handle that `sender` declined the call that was announced with
    /// `notification_id` in the given room.
    fn handle_declined(&self, room_id: &RoomId, sender: &UserId, notification_id: &EventId) {
        if self
            .session()
            .is_some_and(|session| session.user_id() == sender)
        {
            self.settle_declined(room_id, notification_id);
            return;
        }

        let Some(state) = self
            .imp()
            .calls
            .borrow()
            .get(room_id)
            .filter(|call| {
                call.engine
                    .is_ring_declined(sender.as_str(), notification_id.as_str())
            })
            .map(|call| call.state.clone())
        else {
            return;
        };

        // Stop waiting. This leaves the call and closes its views.
        state.hang_up();

        if let Some(window) = main_window::<Window>(&Application::default()) {
            toast!(window, gettext("The call was declined"));
        }
    }

    /// Handle a change of the call member state of the given room.
    async fn handle_room_state_changed(&self, room_id: OwnedRoomId) {
        let Some(session) = self.session() else {
            return;
        };
        let client = session.client();
        let own_user_id = session.user_id().clone();
        let engine = self
            .imp()
            .calls
            .borrow()
            .get(&room_id)
            .map(|call| Arc::clone(&call.engine));

        let update_room_id = room_id.clone();
        let handle = spawn_tokio!(async move {
            let (events, joined) = room_call_member_snapshot(&client, &update_room_id).await?;
            let now = now_ms();

            let memberships = MatrixRtcSession::room_call_memberships(
                &events,
                |user_id| joined.contains(user_id),
                now,
            );
            let member_count = memberships.len();
            let has_own_user = memberships
                .iter()
                .any(|membership| membership.user_id() == own_user_id.as_str());

            if let Some(engine) = engine {
                engine.on_room_state_update(&events, |user_id| joined.contains(user_id), now);
            }

            Some((member_count, has_own_user))
        });

        let (member_count, has_own_user) = match handle.await {
            Ok(Some(result)) => result,
            Ok(None) => return,
            Err(error) => {
                error!("Failed to update call member state: {error}");
                return;
            }
        };

        let was_active = {
            let mut active_calls = self.imp().active_calls.borrow_mut();
            if member_count > 0 {
                active_calls.insert(room_id.clone(), member_count).is_some()
            } else {
                active_calls.remove(&room_id).is_some()
            }
        };

        let is_active = member_count > 0;
        if has_own_user {
            // The call was answered, maybe from another session.
            self.imp().own_calls.borrow_mut().insert(room_id.clone());
            self.stop_ringing(&room_id);
        } else {
            self.imp().own_calls.borrow_mut().remove(&room_id);
        }
        if was_active && !is_active {
            // The call ended: whatever still rings was missed.
            session.notifications().end_rings(&room_id, None);
            Application::default()
                .launcher_entry()
                .stop_ringing_in_room(session.session_id(), &room_id);
        }
        if was_active != is_active {
            debug!(
                "Call in {room_id} is now {}",
                if is_active { "active" } else { "inactive" }
            );
            self.emit_by_name::<()>(
                "room-call-active-changed",
                &[&room_id.to_string(), &is_active],
            );
        }
    }

    /// Feed a call keys to-device event into the ongoing calls.
    fn handle_keys_received(&self, event: &ToDeviceEvent) {
        for call in self.imp().calls.borrow().values() {
            if let Err(error) = call.engine.on_to_device_event(event) {
                warn!("Received invalid call encryption keys event: {error}");
            }
        }
    }

    /// Fetch the preferred RTC transports (MSC4143) of our homeserver.
    ///
    /// The SDK asks the homeserver the client resolved at login (which can
    /// differ from the server name) and falls back to the `.well-known` foci.
    fn fetch_preferred_foci(&self, session: &Session) {
        let client = session.client();

        let handle = spawn_tokio!(async move { discover_foci(&client).await });

        spawn!(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                if let Ok(Some(foci)) = handle.await {
                    debug!("Found {} preferred RTC transports", foci.len());
                    obj.imp().preferred_foci.replace(foci);
                }
            }
        ));
    }

    /// The call state driving the call UI for the given room, creating it if
    /// needed.
    ///
    /// Returns `None` if the session is gone.
    pub(crate) fn get_or_create_call_state(&self, room_id: &RoomId) -> Option<CallState> {
        if let Some(state) = self.imp().states.borrow().get(room_id) {
            return Some(state.clone());
        }

        let session = self.session()?;
        let state = CallState::new();
        let room_name = session
            .room_list()
            .get(room_id)
            .map_or_else(|| room_id.to_string(), |room| room.display_name());
        state.set_room_name(room_name);
        state.set_encrypted(true);

        // Turn the local camera on and off with the state, whether the call
        // was joined already or not: the prescreen shows a preview too.
        #[cfg(feature = "calls-media")]
        {
            let camera_room_id = room_id.to_owned();
            state.connect_camera_on_notify(clone!(
                #[weak(rename_to = obj)]
                self,
                move |state| {
                    obj.set_camera_enabled(&camera_room_id, state.camera_on());
                }
            ));

            let screen_room_id = room_id.to_owned();
            state.connect_screen_shared_notify(clone!(
                #[weak(rename_to = obj)]
                self,
                move |state| {
                    obj.set_screen_shared(&screen_room_id, state.screen_shared());
                }
            ));
        }

        inhibit::connect_activity_changed(
            &state,
            clone!(
                #[weak(rename_to = obj)]
                self,
                move || {
                    obj.update_inhibitor();
                }
            ),
        );

        self.imp()
            .states
            .borrow_mut()
            .insert(room_id.to_owned(), state.clone());
        Some(state)
    }

    /// Keep the computer awake as the ongoing calls need it.
    ///
    /// Call this when the visibility of the window changed. Changes of the
    /// calls themselves are already watched.
    pub(crate) fn update_inhibitor(&self) {
        let imp = self.imp();
        imp.inhibitor
            .borrow_mut()
            .update(imp.states.borrow().values());
    }

    /// Stop keeping the computer awake for good, because the application quits
    /// or the session is logged out.
    ///
    /// Later changes of the calls no longer inhibit anything.
    pub(crate) fn close_inhibitor(&self) {
        self.imp().inhibitor.borrow_mut().close();
    }

    /// Turn the local camera of the given room on or off.
    ///
    /// Starting the camera is asynchronous: it might ask the user for access
    /// via the portal. If it fails, the camera is turned back off in the call
    /// state.
    #[cfg(feature = "calls-media")]
    fn set_camera_enabled(&self, room_id: &RoomId, enabled: bool) {
        if !enabled {
            let capture = self
                .imp()
                .cameras
                .borrow_mut()
                .get_mut(room_id)
                .and_then(|slot| slot.capture.take());

            if capture.is_some() {
                // Dropping the capture closes the camera device.
                drop(capture);
                self.camera_sink(room_id).notify_stopped();
                debug!("Stopped the camera in {room_id}");
            }

            if let Some(state) = self.imp().states.borrow().get(room_id) {
                state.set_self_paintable(None::<gtk::gdk::Paintable>);
            }
            return;
        }

        {
            let mut cameras = self.imp().cameras.borrow_mut();
            let slot = cameras.entry(room_id.to_owned()).or_default();
            if slot.capture.is_some() || slot.starting {
                return;
            }
            slot.starting = true;
        }

        let sink = self.camera_sink(room_id);
        let room_id = room_id.to_owned();
        spawn!(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let result = camera::CameraCapture::new(sink).await;

                let paintable = {
                    let mut cameras = obj.imp().cameras.borrow_mut();
                    let Some(slot) = cameras.get_mut(&room_id) else {
                        return;
                    };
                    slot.starting = false;

                    match result {
                        Ok(capture) => {
                            let paintable = capture.paintable().clone();
                            slot.capture = Some(capture);
                            Some(paintable)
                        }
                        Err(error) => {
                            error!("Could not start the camera: {error}");
                            None
                        }
                    }
                };

                let states = obj.imp().states.borrow();
                let Some(state) = states.get(&room_id).cloned() else {
                    return;
                };
                drop(states);

                if let Some(paintable) = paintable {
                    state.set_self_paintable(Some(paintable));
                } else {
                    // This turns the camera back off, which is a no-op for
                    // the capture that never started.
                    state.set_camera_on(false);
                }
            }
        ));
    }

    /// Share a screen or window into the call in the given room, or stop.
    ///
    /// Starting asks the person what to share, through the `ScreenCast`
    /// portal's picker. If they cancel, or it fails, sharing is turned back
    /// off in the call state; it is also turned off when the stream ends on
    /// its own, such as from the desktop's sharing indicator.
    #[cfg(feature = "calls-media")]
    fn set_screen_shared(&self, room_id: &RoomId, shared: bool) {
        if !shared {
            let capture = self
                .imp()
                .screens
                .borrow_mut()
                .get_mut(room_id)
                .and_then(|slot| slot.capture.take());

            if capture.is_some() {
                // Dropping the capture closes the portal session.
                drop(capture);
                self.screen_sink(room_id).notify_stopped();
                debug!("Stopped sharing the screen in {room_id}");
            }
            return;
        }

        {
            let mut screens = self.imp().screens.borrow_mut();
            let slot = screens.entry(room_id.to_owned()).or_default();
            if slot.capture.is_some() || slot.starting {
                return;
            }
            slot.starting = true;
        }

        let sink = self.screen_sink(room_id);
        let room_id = room_id.to_owned();
        spawn!(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let ended_room_id = room_id.clone();
                let weak_obj = obj.downgrade();
                let on_ended = move || {
                    let Some(obj) = weak_obj.upgrade() else {
                        return;
                    };
                    // Not while `states` is borrowed: the notify reaches back
                    // into the manager.
                    let state = obj.imp().states.borrow().get(&ended_room_id).cloned();
                    if let Some(state) = state {
                        state.set_screen_shared(false);
                    }
                };
                let result = screen::ScreenCapture::new(sink, on_ended).await;

                let started = {
                    let mut screens = obj.imp().screens.borrow_mut();
                    let Some(slot) = screens.get_mut(&room_id) else {
                        return;
                    };
                    slot.starting = false;

                    match result {
                        Ok(capture) => {
                            slot.capture = Some(capture);
                            true
                        }
                        Err(error) => {
                            warn!("Could not share the screen: {error}");
                            false
                        }
                    }
                };

                if !started {
                    let state = obj.imp().states.borrow().get(&room_id).cloned();
                    if let Some(state) = state {
                        state.set_screen_shared(false);
                    }
                }
            }
        ));
    }

    /// The sink receiving the shared frames of the given room.
    #[cfg(feature = "calls-media")]
    fn screen_sink(&self, room_id: &RoomId) -> Arc<camera::CameraSink> {
        Arc::clone(
            &self
                .imp()
                .screens
                .borrow_mut()
                .entry(room_id.to_owned())
                .or_default()
                .sink,
        )
    }

    /// Share a screen or window into the call that is going on, for the
    /// application's `share-screen` action (Decks' "Present in Call…", ADR
    /// 0016). Returns whether there was a call to share into.
    pub(crate) fn share_screen_in_active_call(&self) -> bool {
        let state = self
            .imp()
            .calls
            .borrow()
            .values()
            .next()
            .map(|call| call.state.clone());
        match state {
            Some(state) => {
                state.set_screen_shared(true);
                true
            }
            None => false,
        }
    }

    /// The sink receiving the frames of the local camera of the given room.
    #[cfg(feature = "calls-media")]
    fn camera_sink(&self, room_id: &RoomId) -> Arc<camera::CameraSink> {
        Arc::clone(
            &self
                .imp()
                .cameras
                .borrow_mut()
                .entry(room_id.to_owned())
                .or_default()
                .sink,
        )
    }

    /// Join the call in the given room.
    ///
    /// Returns the state driving the call UI, or `None` if the session is
    /// gone or the room is unknown.
    pub(crate) fn join_call(&self, room_id: &RoomId) -> Option<CallState> {
        if let Some(state) = self.call_state(room_id) {
            return Some(state);
        }

        let session = self.session()?;
        self.stop_ringing(room_id);
        let client = session.client();
        let room = client.get_room(room_id)?;

        let user_id = session.user_id().clone();
        let device_id = client.device_id()?.to_owned();
        let own_identity = CallMembershipIdentity {
            user_id: user_id.to_string(),
            device_id: device_id.to_string(),
            member_id: format!("{user_id}:{device_id}"),
        };

        let engine = RtcCallSession::new(
            Arc::new(SdkRtcClientApi::new(client.clone())),
            RtcRoom {
                room_id: room_id.to_owned(),
                version: room
                    .version()
                    .map_or_else(|| "default".to_owned(), |version| version.to_string()),
            },
            own_identity,
            RtcCallSessionConfig::for_room(
                session
                    .room_list()
                    .get(room_id)
                    .is_some_and(|room| room.direct_member().is_some()),
            ),
        );
        let engine = match engine {
            Ok(engine) => Arc::new(engine),
            Err(error) => {
                error!("Failed to create call session: {error}");
                return None;
            }
        };

        let state = self.get_or_create_call_state(room_id)?;
        state.set_connection_state(CallConnectionState::Connecting);

        // Leave the call when the user hangs up.
        let ended_room_id = room_id.to_owned();
        let ended_handler = state.connect_ended(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_| {
                obj.leave_call(&ended_room_id);
            }
        ));

        // Forward the engine events into the call state.
        let mut events = engine.subscribe();
        let pump = spawn!(clone!(
            #[weak(rename_to = state)]
            state,
            #[strong(rename_to = own_user_id)]
            user_id,
            async move {
                while let Some(event) = events.recv().await {
                    apply_engine_event(&state, own_user_id.as_str(), &event);
                }
            }
        ));

        #[cfg(feature = "calls-media")]
        let (media, media_pump, media_ended_handler) =
            self.start_media(&client, room_id, device_id.to_string(), &engine, &state);

        #[cfg(feature = "calls-media")]
        let handlers = vec![ended_handler, media_ended_handler];
        #[cfg(not(feature = "calls-media"))]
        let handlers = vec![ended_handler];

        self.imp().calls.borrow_mut().insert(
            room_id.to_owned(),
            ActiveCall {
                engine: Arc::clone(&engine),
                state: state.clone(),
                pump,
                handlers,
                #[cfg(feature = "calls-media")]
                media: Some(media),
                #[cfg(feature = "calls-media")]
                media_pump: Some(media_pump),
            },
        );

        // Feed the initial member snapshot into the engine and join. With the
        // `calls-media` feature the media task does both itself: it needs the
        // snapshot to pick the SFU (the oldest membership's), and it only
        // joins once that SFU is reachable (#9).
        #[cfg(not(feature = "calls-media"))]
        {
            let join_room_id = room_id.to_owned();
            let foci = foci_for_room(&self.imp().preferred_foci.borrow(), room_id);
            let _join_handle = spawn_tokio!(async move {
                if let Some((events, joined)) =
                    room_call_member_snapshot(&client, &join_room_id).await
                {
                    engine.on_room_state_update(
                        &events,
                        |user_id| joined.contains(user_id),
                        now_ms(),
                    );
                }
                engine.join_rtc_session(foci);
            });
        }

        Some(state)
    }

    /// Start the media connection for the given call.
    #[cfg(feature = "calls-media")]
    fn start_media(
        &self,
        client: &Client,
        room_id: &RoomId,
        device_id: String,
        engine: &Arc<RtcCallSession>,
        state: &CallState,
    ) -> (
        media::MediaHandle,
        glib::JoinHandle<()>,
        glib::SignalHandlerId,
    ) {
        let foci = foci_for_room(&self.imp().preferred_foci.borrow(), room_id);
        let camera_sink = self.camera_sink(room_id);
        let screen_sink = self.screen_sink(room_id);
        let (handle, mut media_events) = media::start(
            client.clone(),
            room_id.to_owned(),
            device_id,
            Arc::clone(engine),
            foci,
            &camera_sink,
            &screen_sink,
        );
        handle.set_muted(state.muted());

        // Apply the media events to the call state.
        let media_pump = spawn!(clone!(
            #[weak(rename_to = state)]
            state,
            async move {
                while let Some(event) = media_events.recv().await {
                    apply_media_event(&state, event);
                }
            }
        ));

        // Mute and unmute the microphone with the state.
        let muted = handle.muted_flag();
        let muted_handler = state.connect_muted_notify(move |state| {
            muted.store(state.muted(), std::sync::atomic::Ordering::SeqCst);
        });

        (handle, media_pump, muted_handler)
    }

    /// Leave all the calls that we are in, and return the tasks that end when
    /// each was left.
    pub(crate) fn leave_all_calls(&self) -> Vec<glib::JoinHandle<()>> {
        let room_ids = self
            .imp()
            .calls
            .borrow()
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        room_ids
            .iter()
            .filter_map(|room_id| self.leave_call(room_id))
            .collect()
    }

    /// Leave the call in the given room.
    ///
    /// Returns the task that ends when the call was left, if we were in it.
    pub(crate) fn leave_call(&self, room_id: &RoomId) -> Option<glib::JoinHandle<()>> {
        let call = self.imp().calls.borrow_mut().remove(room_id)?;

        // Close the camera device: the call it was published to is over.
        #[cfg(feature = "calls-media")]
        {
            call.state.set_camera_on(false);
            self.imp().cameras.borrow_mut().remove(room_id);
            // And stop sharing: dropping the capture closes the portal
            // session.
            call.state.set_screen_shared(false);
            self.imp().screens.borrow_mut().remove(room_id);
        }

        // The window that was used to leave may be the last one: do not quit while
        // the request to leave is in flight.
        let hold = gio::Application::default().map(|app| app.hold());

        let engine = Arc::clone(&call.engine);
        let state = call.state.clone();
        let handle = spawn_tokio!(async move {
            engine
                .leave_rtc_session(Some(std::time::Duration::from_secs(10)))
                .await
        });

        Some(spawn!(async move {
            match handle.await {
                Ok(true) => debug!("Left call"),
                Ok(false) => warn!("Leaving the call timed out"),
                Err(error) => error!("Failed to leave call: {error}"),
            }
            if state.connection_state() != CallConnectionState::Disconnected {
                state.hang_up();
            }
            drop(hold);
        }))
    }
}

impl Default for CallManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Apply an engine event to the call state.
fn apply_engine_event(state: &CallState, own_user_id: &str, event: &RtcCallSessionEvent) {
    match event {
        RtcCallSessionEvent::StatusChanged { current, .. } => {
            let connection_state = match current {
                Status::Disconnected => CallConnectionState::Disconnected,
                Status::Connecting | Status::Disconnecting => CallConnectionState::Connecting,
                Status::Connected => CallConnectionState::Connected,
                Status::Unknown => CallConnectionState::Reconnecting,
            };
            state.set_connection_state(connection_state);
        }
        RtcCallSessionEvent::MembershipsChanged { new, .. } => {
            update_participants(state, own_user_id, new);
        }
        RtcCallSessionEvent::ProbablyLeft(true) => {
            state.set_connection_state(CallConnectionState::Reconnecting);
        }
        RtcCallSessionEvent::MembershipManagerError(error) => {
            error!("Call membership manager failed: {error}");
            state.set_connection_state(CallConnectionState::Failed);
        }
        _ => {}
    }
}

/// Apply a media event to the call state.
#[cfg(feature = "calls-media")]
fn apply_media_event(state: &CallState, event: media::MediaEvent) {
    match event {
        media::MediaEvent::Connected => {}
        media::MediaEvent::VideoFrame {
            identity,
            rgba,
            width,
            height,
        } => {
            let Some(participant) = find_participant(state, &identity) else {
                return;
            };
            let bytes = glib::Bytes::from_owned(rgba);
            let texture = gtk::gdk::MemoryTexture::new(
                i32::try_from(width).unwrap_or(i32::MAX),
                i32::try_from(height).unwrap_or(i32::MAX),
                gtk::gdk::MemoryFormat::R8g8b8a8,
                &bytes,
                (width * 4) as usize,
            );
            participant.set_video_paintable(Some(texture.upcast::<gtk::gdk::Paintable>()));
        }
        media::MediaEvent::VideoEnded { identity } => {
            if let Some(participant) = find_participant(state, &identity) {
                participant.set_video_paintable(None::<gtk::gdk::Paintable>);
            }
        }
        media::MediaEvent::SpeakersChanged { identities } => {
            state.set_speakers(&identities);
        }
        media::MediaEvent::Ended { error } => {
            if error.is_some() && state.connection_state() != CallConnectionState::Disconnected {
                state.set_connection_state(CallConnectionState::Failed);
            }
        }
    }
}

/// Find the participant with the given RTC backend identity in the call
/// state.
#[cfg(feature = "calls-media")]
fn find_participant(state: &CallState, identity: &str) -> Option<CallParticipant> {
    let participants = state.participants();
    (0..participants.n_items()).find_map(|i| {
        participants
            .item(i)
            .and_downcast::<CallParticipant>()
            .filter(|participant| participant.identity() == identity)
    })
}

/// Update the participants list of the call state from the given
/// memberships.
fn update_participants(state: &CallState, own_user_id: &str, memberships: &[CallMembership]) {
    let participants = state.participants();

    let identities = memberships
        .iter()
        .filter(|membership| membership.user_id() != own_user_id)
        .map(CallMembership::rtc_backend_identity)
        .collect::<Vec<_>>();

    // Remove the leavers, keeping the tiles of everyone else.
    let mut i = 0;
    while i < participants.n_items() {
        let participant = participants.item(i).and_downcast::<CallParticipant>();
        if participant.is_some_and(|participant| identities.contains(&participant.identity())) {
            i += 1;
        } else {
            participants.remove(i);
        }
    }

    // Add the joiners.
    for membership in memberships {
        if membership.user_id() == own_user_id {
            continue;
        }
        let identity = membership.rtc_backend_identity();
        let exists = (0..participants.n_items()).any(|i| {
            participants
                .item(i)
                .and_downcast::<CallParticipant>()
                .is_some_and(|participant| participant.identity() == identity)
        });
        if exists {
            continue;
        }

        let user_id = membership.user_id();
        let display_name = UserId::parse(user_id).map_or_else(
            |_| user_id.to_owned(),
            |user_id| user_id.localpart().to_owned(),
        );
        participants.append(&CallParticipant::with_identity(
            &identity,
            &display_name,
            false,
        ));
    }
}

/// The current wall clock time, in milliseconds since the Unix epoch.
fn now_ms() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

/// Read the current `m.call.member` state events of the given room, plus
/// the set of their senders that are joined members of the room.
async fn room_call_member_snapshot(
    client: &Client,
    room_id: &RoomId,
) -> Option<(Vec<MemberStateEvent>, HashSet<String>)> {
    let room = client.get_room(room_id)?;

    let raw_events = room
        .get_state_events(StateEventType::CallMember)
        .await
        .inspect_err(|error| error!("Failed to read call member state of {room_id}: {error}"))
        .ok()?;

    let mut events = Vec::new();
    for raw in raw_events {
        let matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState::Sync(raw) = raw else {
            continue;
        };
        let Ok(value) = raw.deserialize_as::<JsonValue>() else {
            continue;
        };

        let field = |name: &str| {
            value
                .get(name)
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        events.push(MemberStateEvent {
            event_id: field("event_id"),
            sender: field("sender"),
            origin_server_ts: value
                .get("origin_server_ts")
                .and_then(JsonValue::as_u64)
                .unwrap_or_default(),
            state_key: field("state_key"),
            content: value.get("content").cloned().unwrap_or_default(),
        });
    }

    let mut joined = HashSet::new();
    let senders = events
        .iter()
        .map(|event| event.sender.clone())
        .collect::<HashSet<_>>();
    for sender in senders {
        let Ok(user_id) = UserId::parse(&sender) else {
            continue;
        };
        if let Ok(Some(member)) = room.get_member_no_sync(&user_id).await
            && *member.membership() == MembershipState::Join
        {
            joined.insert(sender);
        }
    }

    Some((events, joined))
}

/// Discover the preferred RTC transports of the homeserver of `client`.
///
/// Uses the SDK's `discover_rtc_transports`, which asks the homeserver base URL
/// the client was built with (not `https://<server name>`) and falls back to
/// the `.well-known` foci.
async fn discover_foci(client: &Client) -> Option<Vec<Transport>> {
    match client.discover_rtc_transports().await {
        Ok(transports) => transports.map(|t| transports_from_sdk(&t)),
        Err(error) => {
            warn!("Could not discover RTC transports: {error}");
            None
        }
    }
}

/// Convert the SDK's RTC transports to our [`Transport`] type.
///
/// Transports that cannot be represented are skipped.
fn transports_from_sdk(
    transports: &[matrix_sdk::ruma::api::client::rtc::RtcTransport],
) -> Vec<Transport> {
    transports
        .iter()
        .filter_map(|transport| {
            let value = serde_json::to_value(transport).ok()?;
            serde_json::from_value::<Transport>(value).ok()
        })
        .collect()
}

/// The preferred transports to use for a call in `room_id`.
///
/// MSC4143 transports advertised by the homeserver only carry the service
/// URL; the `LiveKit` room alias is the Matrix room ID (as Element Call does).
/// Without an alias [`Transport::as_livekit`] returns `None` and the focus
/// would never be usable, so fill it in where it is missing.
fn foci_for_room(foci: &[Transport], room_id: &RoomId) -> Vec<Transport> {
    foci.iter()
        .cloned()
        .map(|mut transport| {
            if transport.transport_type == "livekit" {
                transport
                    .extra
                    .entry("livekit_alias")
                    .or_insert_with(|| room_id.as_str().into());
            }
            transport
        })
        .collect()
}

#[cfg(test)]
mod rtc_transport_tests {
    use matrix_sdk::ruma::{api::client::rtc::RtcTransport, room_id};

    use super::{foci_for_room, transports_from_sdk};

    /// The transports keep the service URL the homeserver advertises, whatever
    /// the server name of the user is.
    #[test]
    fn keeps_advertised_livekit_service_url() {
        let sdk: RtcTransport = serde_json::from_value(serde_json::json!({
            "type": "livekit",
            "livekit_service_url": "https://matrix-rtc.example.org/livekit/jwt"
        }))
        .unwrap();

        let transports = transports_from_sdk(&[sdk]);
        assert_eq!(transports.len(), 1);
        assert_eq!(transports[0].transport_type, "livekit");
        assert_eq!(
            transports[0].extra["livekit_service_url"],
            "https://matrix-rtc.example.org/livekit/jwt"
        );
    }

    /// A converted transport is usable as a `LiveKit` focus for the room.
    #[test]
    fn converted_transport_is_usable_livekit_focus() {
        let sdk: RtcTransport = serde_json::from_value(serde_json::json!({
            "type": "livekit",
            "livekit_service_url": "https://matrix-rtc.example.org/livekit/jwt"
        }))
        .unwrap();
        let converted = transports_from_sdk(&[sdk]);
        assert!(converted[0].as_livekit().is_none());

        let foci = foci_for_room(&converted, room_id!("!room:example.org"));
        let focus = foci[0].as_livekit().expect("usable livekit focus");
        assert_eq!(focus.alias, "!room:example.org");
        assert_eq!(
            focus.service_url,
            "https://matrix-rtc.example.org/livekit/jwt"
        );
    }

    /// A homeserver whose base URL (where the client talks to it) differs from
    /// the server name in the user ID: the transports are fetched from the
    /// base URL, never from `https://<server name>`.
    #[test]
    fn discovers_transports_from_base_url_not_server_name() {
        use matrix_sdk::{
            Client, SessionMeta, SessionTokens,
            authentication::matrix::MatrixSession,
            ruma::{device_id, user_id},
            store::RoomLoadSettings,
        };
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };

        use super::discover_foci;

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        runtime.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();

            // Minimal homeserver: serves the versions the SDK checks before
            // picking an endpoint path, and the RTC transports endpoint.
            tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        return;
                    };
                    let mut buf = vec![0u8; 8192];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let (status, body) = if request.contains("/rtc/transports") {
                        (
                            "200 OK",
                            r#"{"rtc_transports":[{"type":"livekit","livekit_service_url":"https://rtc.base.example/livekit/jwt"}]}"#,
                        )
                    } else if request.contains("/_matrix/client/versions") {
                        (
                            "200 OK",
                            r#"{"versions":["v1.11"],"unstable_features":{"org.matrix.msc4143":true}}"#,
                        )
                    } else {
                        ("404 Not Found", r#"{"errcode":"M_NOT_FOUND","error":"no"}"#)
                    };
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                }
            });

            // The server name of the user (`server-name.invalid`) is not
            // reachable at all: only the base URL answers.
            let client = Client::builder()
                .homeserver_url(format!("http://127.0.0.1:{port}"))
                .build()
                .await
                .unwrap();
            client
                .matrix_auth()
                .restore_session(
                    MatrixSession {
                        meta: SessionMeta {
                            user_id: user_id!("@alice:server-name.invalid").to_owned(),
                            device_id: device_id!("DEVICE").to_owned(),
                        },
                        tokens: SessionTokens {
                            access_token: "token".to_owned(),
                            refresh_token: None,
                        },
                    },
                    RoomLoadSettings::default(),
                )
                .await
                .unwrap();

            let foci = discover_foci(&client).await.expect("transports discovered");
            assert_eq!(foci.len(), 1);
            assert_eq!(foci[0].transport_type, "livekit");
            assert_eq!(
                foci[0].extra["livekit_service_url"],
                "https://rtc.base.example/livekit/jwt"
            );
        });
    }
}

#[cfg(test)]
mod inhibitor_tests {
    use gtk::ApplicationInhibitFlags;
    use matrix_sdk::ruma::room_id;

    use super::*;

    /// A session that is logged out leaves the session list, so the shutdown of
    /// the application cannot close its inhibitor.
    #[gtk::test]
    fn logout_closes_inhibitor() {
        let session = Session::new_for_tests();
        let call_manager = session.call_manager();
        let state = CallState::new();
        state.set_connection_state(CallConnectionState::Connected);
        call_manager
            .imp()
            .states
            .borrow_mut()
            .insert(room_id!("!room:matrix.example").to_owned(), state);
        let flags = || call_manager.imp().inhibitor.borrow().flags();

        call_manager.update_inhibitor();
        assert_eq!(flags(), ApplicationInhibitFlags::SUSPEND);

        session.set_logged_out_for_tests();
        assert_eq!(flags(), ApplicationInhibitFlags::empty());
        call_manager.update_inhibitor();
        assert_eq!(flags(), ApplicationInhibitFlags::empty());
    }
}

#[cfg(test)]
mod leave_tests {
    use std::{cell::Cell, rc::Rc};

    use matrix_sdk::ruma::room_id;

    use super::*;

    /// Leaving from the small window after the main window was closed removes
    /// the last window, while the request to leave is still in flight.
    #[gtk::test]
    fn the_application_does_not_quit_before_the_call_is_left() {
        let room_id = room_id!("!room:matrix.example");
        let client = spawn_tokio!(async {
            Client::builder()
                .homeserver_url("http://localhost")
                .build()
                .await
        });
        let client = glib::MainContext::default()
            .block_on(client)
            .expect("task was not aborted")
            .expect("client should be built");
        let engine = RtcCallSession::new(
            Arc::new(SdkRtcClientApi::new(client)),
            RtcRoom {
                room_id: room_id.to_owned(),
                version: "11".to_owned(),
            },
            CallMembershipIdentity {
                user_id: "@user:matrix.example".to_owned(),
                device_id: "DEVICE".to_owned(),
                member_id: "@user:matrix.example:DEVICE".to_owned(),
            },
            RtcCallSessionConfig::default(),
        )
        .expect("call session should be created");

        let call_manager = CallManager::new();
        let state = CallState::new();
        state.set_connection_state(CallConnectionState::Connected);
        call_manager.imp().calls.borrow_mut().insert(
            room_id.to_owned(),
            ActiveCall {
                engine: Arc::new(engine),
                state: state.clone(),
                pump: spawn!(async {}),
                handlers: Vec::new(),
                #[cfg(feature = "calls-media")]
                media: None,
                #[cfg(feature = "calls-media")]
                media_pump: None,
            },
        );

        let app = gtk::Application::new(None::<&str>, gio::ApplicationFlags::NON_UNIQUE);
        app.set_default();
        app.connect_activate(clone!(
            #[strong]
            call_manager,
            move |app| {
                let window = gtk::ApplicationWindow::new(app);
                call_manager.leave_call(room_id);
                window.destroy();
            }
        ));
        // Leaving disconnects the state once the request is over.
        let left_before_shutdown = Rc::new(Cell::new(false));
        app.connect_shutdown(clone!(
            #[strong]
            state,
            #[strong]
            left_before_shutdown,
            move |_| {
                left_before_shutdown
                    .set(state.connection_state() == CallConnectionState::Disconnected);
            }
        ));
        app.run_with_args::<&str>(&[]);

        assert!(left_before_shutdown.get());
    }
}

#[cfg(all(test, feature = "calls-media"))]
mod media_event_tests {
    use super::*;

    #[test]
    fn speakers_of_the_media_connection_reach_the_call_state() {
        let state = CallState::new();
        for identity in ["alice", "bob"] {
            state
                .participants()
                .append(&CallParticipant::with_identity(identity, identity, false));
        }

        apply_media_event(
            &state,
            media::MediaEvent::SpeakersChanged {
                identities: vec!["bob".to_owned()],
            },
        );

        let active_speaker = state
            .active_speaker()
            .map(|participant| participant.identity());
        assert_eq!(active_speaker.as_deref(), Some("bob"));
    }
}
