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
    OwnedEventId,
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
                let event_type = event.get_field::<String>("type").ok().flatten();
                if event_type.as_deref() == Some("m.room.redaction") {
                    // Messages removed on the network without a trace.
                    let Some(redacts) = hidden_redaction_target(&event) else {
                        return;
                    };
                    let ctx = glib::MainContext::default();
                    ctx.spawn(async move {
                        if let Some(obj) = obj_weak.upgrade() {
                            obj.imp().hide_redacted(redacts);
                        }
                    });
                    return;
                }
                if event_type.as_deref() != Some(MESSAGE_SEND_STATUS_EVENT_TYPE) {
                    return;
                }
                let Some(status) = event
                    .get_field::<MessageSendStatus>("content")
                    .ok()
                    .flatten()
                else {
                    return;
                };
                let ctx = glib::MainContext::default();
                ctx.spawn(async move {
                    if let Some(obj) = obj_weak.upgrade() {
                        obj.imp().set_bridge_status(status);
                    }
                });
            }
        });
        let drop_guard = matrix_room.client().event_handler_drop_guard(handle);
        self.bridge_status_drop_guard
            .set(drop_guard)
            .expect("bridge status handler is set once");
    }

    /// Follow `com.beeper.mute` in this room's account data.
    pub(super) fn watch_network_mute(&self) {
        let matrix_room = self.matrix_room();
        let obj_weak = SendWeakRef::from(self.obj().downgrade());
        let handle = matrix_room.add_event_handler(move |event: Raw<AnyRoomAccountDataEvent>| {
            let obj_weak = obj_weak.clone();
            async move {
                let is_mute = event
                    .get_field::<String>("type")
                    .ok()
                    .flatten()
                    .is_some_and(|t| t == MUTE_ACCOUNT_DATA_TYPE);
                if !is_mute {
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
                        obj.imp().set_network_mute(&content);
                    }
                });
            }
        });
        let drop_guard = matrix_room.client().event_handler_drop_guard(handle);
        self.network_mute_drop_guard
            .set(drop_guard)
            .expect("mute handler is set once");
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
        let now_ms = i64::try_from(glib::real_time() / 1000).unwrap_or(i64::MAX);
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

    /// Hide the placeholder of a message removed without a trace.
    fn hide_redacted(&self, event_id: OwnedEventId) {
        if self.hidden_redactions.borrow_mut().insert(event_id) {
            self.live_timeline().refilter();
        }
    }

    /// Whether the event was removed with a request to leave no placeholder.
    pub(crate) fn is_redaction_hidden(&self, event_id: &ruma::EventId) -> bool {
        self.hidden_redactions.borrow().contains(event_id)
    }

    /// Record a delivery status and refresh the event it is about.
    fn set_bridge_status(&self, status: MessageSendStatus) {
        let event_id: OwnedEventId = status.relates_to.event_id.clone();
        self.bridge_statuses
            .borrow_mut()
            .insert(event_id.clone(), status);
        let item_id = matrix_sdk_ui::timeline::TimelineEventItemId::EventId(event_id);
        if let Some(event) = self.live_timeline().event_by_identifier(&item_id) {
            event.update_bridge_status();
        }
    }

    /// The latest delivery status of `event_id`, if the bridge sent one.
    pub(crate) fn bridge_status(&self, event_id: &ruma::EventId) -> Option<MessageSendStatus> {
        self.bridge_statuses.borrow().get(event_id).cloned()
    }

    /// The room features, if the bridge sent them.
    pub(crate) fn bridge_features(&self) -> Option<RoomFeatures> {
        self.bridge_features.borrow().clone()
    }

    /// Read the bridge info from the room state in the store.
    pub(crate) async fn load_bridge_info(&self) {
        let matrix_room = self.matrix_room().clone();
        let handle = spawn_tokio!(async move {
            let features = matrix_room
                .get_state_events(StateEventType::from(ROOM_FEATURES_EVENT_TYPE))
                .await?
                .into_iter()
                // Bridges key this by their own ID (e.g. `localhost/whatsapp`).
                // Take the one with the lowest state key, for a stable choice.
                .filter_map(|raw| match raw {
                    RawAnySyncOrStrippedState::Sync(raw) => {
                        let key = raw.get_field::<String>("state_key").ok().flatten()?;
                        let content = raw.get_field::<RoomFeatures>("content").ok().flatten()?;
                        Some((key, content))
                    }
                    RawAnySyncOrStrippedState::Stripped(_) => None,
                })
                .min_by(|a, b| a.0.cmp(&b.0))
                .map(|(_, content)| content);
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
                let mut typed: Vec<(String, JsonValue)> = events
                    .into_iter()
                    .filter_map(|raw| {
                        let value = match raw {
                            RawAnySyncOrStrippedState::Sync(raw) => {
                                raw.deserialize_as::<JsonValue>().ok()?
                            }
                            RawAnySyncOrStrippedState::Stripped(raw) => {
                                raw.deserialize_as::<JsonValue>().ok()?
                            }
                        };
                        let state_key = value.get("state_key")?.as_str()?.to_owned();
                        let content = value.get("content")?.clone();
                        Some((state_key, content))
                    })
                    .collect();
                typed.sort_by(|a, b| a.0.cmp(&b.0));
                contents.push(typed.into_iter().map(|(_, c)| c).collect::<Vec<_>>());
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
        let info = BridgeInfo::select(&contents[0], &contents[1]);
        // Features only count in bridged rooms.
        self.bridge_features
            .replace(features.filter(|_| info.is_some()));
        self.set_disappearing_timer(disappearing);
        self.set_bridge_info(info);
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

/// The event a redaction removes, if it asks clients not to show a
/// placeholder (`com.beeper.dont_render_redacted_placeholder`).
fn hidden_redaction_target(event: &Raw<AnySyncMessageLikeEvent>) -> Option<OwnedEventId> {
    let content = event.get_field::<JsonValue>("content").ok().flatten()?;
    let hide = content
        .get("com.beeper.dont_render_redacted_placeholder")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    if !hide {
        return None;
    }
    // Room v11 puts `redacts` in the content, older versions at the top level.
    content
        .get("redacts")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .or_else(|| event.get_field::<OwnedEventId>("redacts").ok().flatten())
}
