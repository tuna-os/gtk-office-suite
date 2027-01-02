//! Keeping [`Room::bridge`] in sync with the room's bridge state events.

use gtk::{
    glib::{self, SendWeakRef},
    subclass::prelude::*,
};
use mandelbrot_bridges::room::{
    BRIDGE_EVENT_TYPE, BridgeInfo, DISAPPEARING_TIMER_EVENT_TYPE, DisappearingTimer,
    HALF_SHOT_BRIDGE_EVENT_TYPE, MESSAGE_SEND_STATUS_EVENT_TYPE, MUTE_ACCOUNT_DATA_TYPE,
    MessageSendStatus, ROOM_FEATURES_EVENT_TYPE, RoomFeatures, mute_remaining,
};
use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState;
use ruma::{
    OwnedEventId, OwnedUserId, UserId,
    events::{
        AnyRoomAccountDataEvent, AnySyncMessageLikeEvent, AnySyncStateEvent,
        RoomAccountDataEventType, StateEventType,
    },
    serde::Raw,
};
use serde_json::Value as JsonValue;
use tracing::warn;

use super::{super::RoomBridge, Room};
use crate::{spawn, spawn_tokio};

/// Whether `event_type` carries bridge info or capabilities.
fn is_bridge_event_type(event_type: &str) -> bool {
    event_type == BRIDGE_EVENT_TYPE
        || event_type == HALF_SHOT_BRIDGE_EVENT_TYPE
        || event_type == ROOM_FEATURES_EVENT_TYPE
        || event_type == DISAPPEARING_TIMER_EVENT_TYPE
}

impl Room {
    /// Whether this room is bridged to another network.
    pub(super) fn is_bridged(&self) -> bool {
        self.bridge.borrow().is_some()
    }

    /// Whether `user` is one of the users of this room's bridge: its bot or
    /// one of its ghosts. `false` in a room that isn't bridged.
    ///
    /// Only they are believed when an event speaks as the bridge.
    pub(crate) fn is_bridge_sender(&self, user: &UserId) -> bool {
        self.bridge
            .borrow()
            .as_ref()
            .is_some_and(|bridge| bridge.is_bridge_user(user))
    }

    /// Reload the bridge info whenever a bridge state event arrives.
    pub(super) fn watch_bridge_state(&self) {
        let matrix_room = self.matrix_room();
        let obj_weak = SendWeakRef::from(self.obj().downgrade());

        let handle = matrix_room.add_event_handler(move |event: Raw<AnySyncStateEvent>| {
            let obj_weak = obj_weak.clone();
            async move {
                let is_bridge_event = event
                    .get_field::<String>("type")
                    .ok()
                    .flatten()
                    .is_some_and(|t| is_bridge_event_type(&t));
                if !is_bridge_event {
                    return;
                }
                let ctx = glib::MainContext::default();
                ctx.spawn(async move {
                    spawn!(async move {
                        if let Some(obj) = obj_weak.upgrade() {
                            obj.imp().load_bridge_info().await;
                        }
                    });
                });
            }
        });

        let drop_guard = matrix_room.client().event_handler_drop_guard(handle);
        self.bridge_drop_guard
            .set(drop_guard)
            .expect("bridge handler is set once");

        // Delivery statuses of our messages (`com.beeper.message_send_status`).
        let obj_weak = SendWeakRef::from(self.obj().downgrade());
        let handle = matrix_room.add_event_handler(move |event: Raw<AnySyncMessageLikeEvent>| {
            let obj_weak = obj_weak.clone();
            async move {
                let is_status = event
                    .get_field::<String>("type")
                    .ok()
                    .flatten()
                    .is_some_and(|t| t == MESSAGE_SEND_STATUS_EVENT_TYPE);
                if !is_status {
                    return;
                }
                let Some(status) = event
                    .get_field::<MessageSendStatus>("content")
                    .ok()
                    .flatten()
                else {
                    return;
                };
                let Some(sender) = event.get_field::<OwnedUserId>("sender").ok().flatten() else {
                    return;
                };
                let ctx = glib::MainContext::default();
                ctx.spawn(async move {
                    if let Some(obj) = obj_weak.upgrade() {
                        obj.imp().set_bridge_status(sender, status);
                    }
                });
            }
        });
        let drop_guard = matrix_room.client().event_handler_drop_guard(handle);
        self.bridge_status_drop_guard
            .set(drop_guard)
            .expect("bridge status handler is set once");
    }

    /// Follow `com.beeper.mute` and `com.beeper.inbox.done` in this room's
    /// account data.
    pub(super) fn watch_network_mute(&self) {
        let matrix_room = self.matrix_room();
        let obj_weak = SendWeakRef::from(self.obj().downgrade());
        let handle = matrix_room.add_event_handler(move |event: Raw<AnyRoomAccountDataEvent>| {
            let obj_weak = obj_weak.clone();
            async move {
                let event_type = event.get_field::<String>("type").ok().flatten();
                let is_mute = event_type.as_deref() == Some(MUTE_ACCOUNT_DATA_TYPE);
                let is_inbox_done =
                    event_type.as_deref() == Some(mandelbrot_bridges::beeper::INBOX_DONE_TYPE);
                if !is_mute && !is_inbox_done {
                    return;
                }
                let content = event
                    .get_field::<JsonValue>("content")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let ctx = glib::MainContext::default();
                ctx.spawn(async move {
                    if let Some(obj) = obj_weak.upgrade() {
                        if is_inbox_done {
                            let done_at =
                                mandelbrot_bridges::beeper::inbox_done_at(&content).unwrap_or(0);
                            obj.imp().set_inbox_done_at(done_at);
                        } else {
                            obj.imp().set_network_mute(&content);
                        }
                    }
                });
            }
        });
        let drop_guard = matrix_room.client().event_handler_drop_guard(handle);
        self.network_mute_drop_guard
            .set(drop_guard)
            .expect("mute handler is set once");
    }

    /// Read `com.beeper.inbox.done` from the store.
    pub(super) async fn load_inbox_done(&self) {
        let matrix_room = self.matrix_room().clone();
        let handle = spawn_tokio!(async move {
            matrix_room
                .account_data(RoomAccountDataEventType::from(
                    mandelbrot_bridges::beeper::INBOX_DONE_TYPE,
                ))
                .await
        });
        match handle.await.expect("task was not aborted") {
            Ok(Some(raw)) => {
                let done_at = raw
                    .get_field::<JsonValue>("content")
                    .ok()
                    .flatten()
                    .and_then(|content| mandelbrot_bridges::beeper::inbox_done_at(&content))
                    .unwrap_or(0);
                self.inbox_done_at.set(done_at);
            }
            Ok(None) => {}
            Err(error) => warn!("Could not load the Beeper inbox state of a room: {error}"),
        }
    }

    /// Read `com.beeper.mute` from the store.
    pub(super) async fn load_network_mute(&self) {
        let matrix_room = self.matrix_room().clone();
        let handle = spawn_tokio!(async move {
            matrix_room
                .account_data(RoomAccountDataEventType::from(MUTE_ACCOUNT_DATA_TYPE))
                .await
        });
        match handle.await.expect("task was not aborted") {
            Ok(Some(raw)) => {
                let content = raw
                    .get_field::<JsonValue>("content")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                self.set_network_mute(&content);
            }
            Ok(None) => {}
            Err(error) => warn!("Could not load the network mute of a room: {error}"),
        }
    }

    /// Apply a `com.beeper.mute` content, and unmute when a timed mute ends.
    fn set_network_mute(&self, content: &JsonValue) {
        if let Some(source) = self.network_mute_expiry.take() {
            source.remove();
        }
        let now_ms = glib::real_time() / 1000;
        let remaining = mute_remaining(content, now_ms);
        if let Some(Some(ms)) = remaining {
            // Wake at the end of the mute (in whole seconds, rounded up).
            let seconds = u32::try_from(ms.div_ceil(1000)).unwrap_or(u32::MAX);
            let obj_weak = self.obj().downgrade();
            let source = glib::timeout_add_seconds_local_once(seconds, move || {
                if let Some(obj) = obj_weak.upgrade() {
                    let imp = obj.imp();
                    imp.network_mute_expiry.take();
                    imp.network_muted.set(false);
                    obj.notify_network_muted();
                    imp.update_notifications_setting();
                }
            });
            self.network_mute_expiry.replace(Some(source));
        }
        let muted = remaining.is_some();
        if self.network_muted.get() != muted {
            self.network_muted.set(muted);
            self.obj().notify_network_muted();
            self.update_notifications_setting();
        }
    }

    /// Record a delivery status from `sender` and refresh the event it is
    /// about.
    fn set_bridge_status(&self, sender: OwnedUserId, status: MessageSendStatus) {
        // Only the bridge reports deliveries; any member of the room can send
        // this event. The bridge info may still be loading when the first
        // statuses arrive, so the sender is kept and checked again when the
        // status is read. Once the bridge is known, someone else's status
        // must not replace the bridge's.
        if self.is_bridged() && !self.is_bridge_sender(&sender) {
            return;
        }
        let event_id: OwnedEventId = status.relates_to.event_id.clone();
        self.bridge_statuses
            .borrow_mut()
            .insert(event_id.clone(), (sender, status));
        let item_id = matrix_sdk_ui::timeline::TimelineEventItemId::EventId(event_id);
        let event = self
            .live_timeline
            .borrow()
            .clone()
            .and_then(|timeline| timeline.event_by_identifier(&item_id));
        if let Some(event) = event {
            event.update_bridge_status();
        }
    }

    /// The latest delivery status of `event_id`, if the bridge sent one.
    pub(crate) fn bridge_status(&self, event_id: &ruma::EventId) -> Option<MessageSendStatus> {
        let statuses = self.bridge_statuses.borrow();
        let (sender, status) = statuses.get(event_id)?;
        self.is_bridge_sender(sender).then(|| status.clone())
    }

    /// The room features, if the bridge sent them.
    pub(crate) fn bridge_features(&self) -> Option<RoomFeatures> {
        self.bridge_features.borrow().clone()
    }

    /// The room features, when they may take away what the room's power
    /// levels give the user: changing the name, picture or topic, and
    /// inviting, removing or banning a member.
    ///
    /// Features are room state, like the bridge info: whoever may send state
    /// in the room can write them. So here they count only from a bridge of
    /// the account (see `BridgeInfo::limits_room_powers`); from any other
    /// bridge the power levels decide alone. A bridge that is only known
    /// from room state is not one of the account's.
    pub(crate) fn bridge_power_limits(&self) -> Option<RoomFeatures> {
        let info = self.bridge.borrow().as_ref().and_then(RoomBridge::info)?;
        let own_bridge = self.session.upgrade().is_some_and(|session| {
            session
                .bridges()
                .bridge(&info.bridge_bot)
                .is_some_and(|bridge| bridge.is_managed())
        });
        let believed = info.limits_room_powers(
            self.bridge_info_sender.borrow().as_deref(),
            self.bridge_features_sender.borrow().as_deref(),
            own_bridge,
        );
        self.bridge_features().filter(|_| believed)
    }

    /// Read the bridge info from the room state in the store.
    pub(crate) async fn load_bridge_info(&self) {
        let matrix_room = self.matrix_room().clone();
        let handle = spawn_tokio!(async move {
            let features = matrix_room
                .get_state_events(StateEventType::from(ROOM_FEATURES_EVENT_TYPE))
                .await?
                .into_iter()
                // Bridges key this by their own ID (e.g. `localhost/whatsapp`),
                // so there can be several. Which one counts is decided once
                // the bridge info is known (`BridgeInfo::select_features`).
                .filter_map(|raw| match raw {
                    RawAnySyncOrStrippedState::Sync(raw) => {
                        let key = raw.get_field::<String>("state_key").ok().flatten()?;
                        let content = raw.get_field::<RoomFeatures>("content").ok().flatten()?;
                        // The sender is kept: what the features take away
                        // counts only from the bridge itself.
                        let sender = raw.get_field::<OwnedUserId>("sender").ok().flatten();
                        Some((key, sender, content))
                    }
                    RawAnySyncOrStrippedState::Stripped(_) => None,
                })
                .collect::<Vec<_>>();
            let disappearing = matrix_room
                .get_state_events(StateEventType::from(DISAPPEARING_TIMER_EVENT_TYPE))
                .await?
                .into_iter()
                .find_map(|raw| match raw {
                    RawAnySyncOrStrippedState::Sync(raw)
                        if raw
                            .get_field::<String>("state_key")
                            .ok()
                            .flatten()
                            .is_some_and(|k| k.is_empty()) =>
                    {
                        raw.get_field::<serde_json::Value>("content")
                            .ok()
                            .flatten()
                            .and_then(|content| DisappearingTimer::from_state(&content))
                    }
                    _ => None,
                });
            let mut contents = Vec::new();
            for event_type in [BRIDGE_EVENT_TYPE, HALF_SHOT_BRIDGE_EVENT_TYPE] {
                let events = matrix_room
                    .get_state_events(StateEventType::from(event_type))
                    .await?;
                // Sort by state key so the choice is stable across reloads.
                // The sender is kept: what the info says about the chat
                // counts only from the bridge itself.
                let mut typed: Vec<(String, Option<OwnedUserId>, JsonValue)> =
                    events.into_iter().filter_map(bridge_state_entry).collect();
                typed.sort_by(|a, b| a.0.cmp(&b.0));
                contents.push(
                    typed
                        .into_iter()
                        .map(|(_, sender, content)| (sender, content))
                        .collect::<Vec<_>>(),
                );
            }
            Ok::<_, matrix_sdk::Error>((contents, features, disappearing))
        });

        let (contents, features, disappearing) = match handle.await.expect("task was not aborted") {
            Ok(result) => result,
            Err(error) => {
                warn!(room_id = %self.room_id(), "Could not load bridge state: {error}");
                return;
            }
        };
        let (info, info_sender) = BridgeInfo::select_with_sender(
            contents[0]
                .iter()
                .map(|(sender, content)| (sender, content)),
            contents[1]
                .iter()
                .map(|(sender, content)| (sender, content)),
        )
        .map(|(info, sender)| (info, sender.clone()))
        .unzip();
        self.bridge_info_sender.replace(info_sender.flatten());
        // Features only count in bridged rooms, and the bridge's own win
        // over an event that another member put in the room's state.
        let (features_sender, features) = info
            .as_ref()
            .and_then(|info| info.select_features(features))
            .unzip();
        let features_sender = features_sender.flatten();
        let features_changed = *self.bridge_features.borrow() != features
            || *self.bridge_features_sender.borrow() != features_sender;
        let had_bridge = self.bridge.borrow().is_some();
        let bridged = info.is_some();
        self.bridge_features.replace(features);
        self.bridge_features_sender.replace(features_sender);
        self.set_disappearing_timer(disappearing);
        self.set_bridge_info(info);
        // Users of the features follow `bridge`; it only notifies when the
        // bridge comes or goes, so tell them about new features of the same
        // bridge too.
        if features_changed && had_bridge && bridged {
            self.obj().notify_bridge();
        }
        // The bridge may say the room is a DM, which is what makes a chat
        // with a person (and the bridge's bot) one.
        self.update_is_direct().await;
        self.update_direct_member().await;
    }

    /// Set the disappearing-message timer.
    pub(crate) fn set_disappearing_timer(&self, timer: Option<DisappearingTimer>) {
        let ms = timer.as_ref().map_or(0, |t| t.timer);
        self.disappearing_timer_kind.replace(timer.map(|t| t.kind));
        if self.disappearing_timer.get() != ms {
            self.disappearing_timer.set(ms);
            self.obj().notify_disappearing_timer();
        }
    }

    /// Set the bridge info, creating or dropping the bridge object.
    fn set_bridge_info(&self, info: Option<BridgeInfo>) {
        let Some(session) = self.session.upgrade() else {
            return;
        };
        let obj = self.obj();

        // Bind first: a borrow in the `match` scrutinee would live until the
        // end of the `match`, and `replace` below would panic.
        let current = self.bridge.borrow().clone();
        match (info, current) {
            (Some(info), Some(bridge)) => bridge.set_info(&session, info),
            (Some(info), None) => {
                self.bridge.replace(Some(RoomBridge::new(&session, info)));
                obj.notify_bridge();
                obj.notify_is_bridged();
            }
            (None, Some(_)) => {
                self.bridge.replace(None);
                obj.notify_bridge();
                obj.notify_is_bridged();
            }
            (None, None) => {}
        }
    }
}

/// The state key, sender and content of a bridge info state event.
fn bridge_state_entry(
    raw: RawAnySyncOrStrippedState,
) -> Option<(String, Option<OwnedUserId>, JsonValue)> {
    let value = match raw {
        RawAnySyncOrStrippedState::Sync(raw) => raw.deserialize_as::<JsonValue>().ok()?,
        RawAnySyncOrStrippedState::Stripped(raw) => raw.deserialize_as::<JsonValue>().ok()?,
    };
    let state_key = value.get("state_key")?.as_str()?.to_owned();
    let sender = value
        .get("sender")
        .and_then(JsonValue::as_str)
        .and_then(|sender| UserId::parse(sender).ok());
    let content = value.get("content")?.clone();
    Some((state_key, sender, content))
}
