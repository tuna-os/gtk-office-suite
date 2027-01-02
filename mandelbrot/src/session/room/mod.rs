use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

use futures_util::StreamExt;
use gettextrs::gettext;
use gtk::{
    gio, glib,
    glib::{clone, closure_local},
    prelude::*,
    subclass::prelude::*,
};
use matrix_sdk::{
    EncryptionState, Result as MatrixResult, RoomDisplayName, RoomMemberships, RoomState,
    deserialized_responses::{AmbiguityChange, RawAnySyncOrStrippedState, RawSyncOrStrippedState},
    event_handler::EventHandlerDropGuard,
    room::Room as MatrixRoom,
    send_queue::RoomSendQueueUpdate,
};
use ruma::{
    EventId, MatrixToUri, OwnedEventId, OwnedRoomId, OwnedUserId, RoomId, UserId,
    api::{
        FeatureFlag,
        client::receipt::create_receipt::v3::ReceiptType as ApiReceiptType,
        error::{ErrorKind, LimitExceededErrorData, RetryAfter},
    },
    events::{
        AnySyncStateEvent, StateEventType,
        room::{
            guest_access::GuestAccess,
            history_visibility::HistoryVisibility,
            member::{MembershipState, RoomMemberEventContent, SyncRoomMemberEvent},
            pinned_events::RoomPinnedEventsEventContent,
            power_levels::PowerLevelAction,
        },
    },
    room_version_rules::RoomVersionRules,
    serde::Raw,
};
use serde::Deserialize;
use tokio::{sync::watch, task::AbortHandle};
use tokio_stream::wrappers::BroadcastStream;
use tracing::{debug, error, warn};

mod aliases;
mod bridge;
mod category;
mod highlight_flags;
mod join_rule;
mod latest_activity;
mod mark_unread;
#[cfg(test)]
mod mark_unread_tests;
mod member;
mod member_list;
mod message_preview;
mod moderation;
mod notification_count;
mod permissions;
#[cfg(test)]
pub(crate) mod pinned_events_tests;
mod search;
#[cfg(test)]
mod search_index_tests;
mod timeline;
mod typing_list;
mod widgets;

pub(crate) use self::{
    aliases::{AddAltAliasError, RegisterLocalAliasError, RoomAliases},
    bridge::{BridgeMediaRequest, RoomBridge},
    category::{RoomCategory, TargetRoomCategory},
    highlight_flags::HighlightFlags,
    join_rule::{JoinRule, JoinRuleValue},
    mark_unread::{can_mark_unread_from_here, lazy_timelines_opt_in, mark_unread_opt_in},
    member::{Member, Membership},
    member_list::*,
    permissions::*,
    search::{MessageSearch, SearchHit, SearchStatus, SearchView, is_search_query},
    timeline::*,
    typing_list::TypingList,
    widgets::{OpenedWidget, WIDGET_EVENT_TYPE, Widget, WidgetContext, WidgetWindowAction},
};
use super::{
    IdentityVerification, Session, User, notifications::NotificationsRoomSetting,
    room_list::RoomMetainfo,
};
use crate::{
    Application,
    components::{AtRoom, AvatarImage, AvatarUriSource, PillSource},
    gettext_f,
    launcher_entry::RoomUploads,
    prelude::*,
    spawn, spawn_tokio,
    utils::{BoundObjectWeakRef, string::linkify},
};

/// The default duration in seconds that we wait for before retrying failed
/// sending requests.
const DEFAULT_RETRY_AFTER: u32 = 30;

/// The most members a room can have and still be a chat with one person: us,
/// them, and the bots of the bridges the chat goes through.
const MAX_DIRECT_MEMBERS: u64 = 5;

mod imp {
    use std::{
        cell::{Cell, OnceCell, RefCell},
        marker::PhantomData,
        sync::LazyLock,
        time::SystemTime,
    };

    use glib::subclass::Signal;

    use super::{notification_count::notification_count, *};

    mod bridge_content;
    mod bridge_sync;
    mod info_sync;
    mod typing;
    mod upgrade;

    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::Room)]
    pub struct Room {
        /// The room API of the SDK.
        matrix_room: OnceCell<MatrixRoom>,
        /// The current session.
        #[property(get, set = Self::set_session, construct_only)]
        session: glib::WeakRef<Session>,
        /// The ID of this room, as a string.
        #[property(get = Self::room_id_string)]
        room_id_string: PhantomData<String>,
        /// The aliases of this room.
        #[property(get)]
        aliases: RoomAliases,
        /// The name that is set for this room.
        ///
        /// This can be empty, the display name should be used instead in the
        /// interface.
        #[property(get)]
        name: RefCell<Option<String>>,
        /// Whether this room has an avatar explicitly set.
        ///
        /// This is `false` if there is no avatar or if the avatar is the one
        /// from the other member.
        #[property(get)]
        has_avatar: Cell<bool>,
        /// The topic of this room.
        #[property(get)]
        topic: RefCell<Option<String>>,
        /// The linkified topic of this room.
        ///
        /// This is the string that should be used in the interface when markup
        /// is allowed.
        #[property(get)]
        topic_linkified: RefCell<Option<String>>,
        /// The category of this room.
        #[property(get, builder(RoomCategory::default()))]
        category: Cell<RoomCategory>,
        /// Whether this room is a direct chat.
        #[property(get)]
        is_direct: Cell<bool>,
        /// Whether this room has been upgraded.
        #[property(get)]
        is_tombstoned: Cell<bool>,
        /// The ID of the room that was upgraded and that this one replaces.
        pub(super) predecessor_id: OnceCell<OwnedRoomId>,
        /// The ID of the room that was upgraded and that this one replaces, as
        /// a string.
        #[property(get = Self::predecessor_id_string)]
        predecessor_id_string: PhantomData<Option<String>>,
        /// The ID of the successor of this Room, if this room was upgraded.
        pub(super) successor_id: OnceCell<OwnedRoomId>,
        /// The ID of the successor of this Room, if this room was upgraded, as
        /// a string.
        #[property(get = Self::successor_id_string)]
        successor_id_string: PhantomData<Option<String>>,
        /// The successor of this Room, if this room was upgraded and the
        /// successor was joined.
        #[property(get)]
        successor: glib::WeakRef<super::Room>,
        /// The members of this room.
        #[property(get)]
        pub(super) members: glib::WeakRef<MemberList>,
        members_drop_guard: OnceCell<EventHandlerDropGuard>,
        /// The current widgets in this room.
        #[property(get)]
        widgets: OnceCell<gio::ListStore>,
        widget_values: RefCell<BTreeMap<String, widgets::Widget>>,
        /// The number of widget state events applied, so that a load from the
        /// store can tell that what it read is outdated.
        widgets_revision: Cell<u64>,
        widgets_drop_guard: OnceCell<EventHandlerDropGuard>,
        /// The number of joined members in the room, according to the
        /// homeserver.
        #[property(get)]
        joined_members_count: Cell<u64>,
        /// The IDs of the pinned events of this room, in the order of the room
        /// state.
        pub(super) pinned_event_ids: RefCell<Vec<OwnedEventId>>,
        /// Whether this room has pinned events.
        #[property(get = Self::has_pinned_events)]
        has_pinned_events: PhantomData<bool>,
        /// Lock for changing the pinned events.
        ///
        /// A change replaces the whole list, so two at the same time would lose
        /// one of them.
        pub(super) pinned_events_lock: Arc<tokio::sync::Mutex<()>>,
        /// The member corresponding to our own user.
        #[property(get)]
        own_member: OnceCell<Member>,
        /// Whether this room is a current invite or an invite that was declined
        /// or retracted.
        #[property(get)]
        is_invite: Cell<bool>,
        /// The user who sent the invite to this room.
        ///
        /// This is only set when this room is an invitation.
        #[property(get)]
        inviter: RefCell<Option<Member>>,
        /// The other member of the room, if this room is a direct chat and
        /// there is only one other member.
        #[property(get)]
        direct_member: RefCell<Option<Member>>,
        /// Signal handler watching `is-bridge-bot` on `direct_member`.
        direct_member_bridge_bot_handler: RefCell<Option<glib::SignalHandlerId>>,
        /// The live timeline of this room.
        #[property(get = Self::live_timeline, type = Timeline)]
        live_timeline: RefCell<Option<Timeline>>,
        /// The timestamp of the room's latest activity.
        ///
        /// This is the timestamp of the latest event that counts as possibly
        /// unread.
        ///
        /// If it is not known, it will return `0`.
        #[property(get)]
        latest_activity: Cell<u64>,
        /// The preview of the latest message, empty if there is none.
        #[property(get)]
        latest_message: RefCell<String>,
        /// The time of what the preview shows, in seconds since the Unix
        /// epoch, or `0` if it is not known.
        #[property(get)]
        latest_message_timestamp: Cell<u64>,
        /// Whether the room is direct, for the task that previews the latest
        /// message. It redoes the preview each time this is marked as changed.
        preview_is_direct: watch::Sender<bool>,
        /// The task following the SDK's latest event of this room.
        latest_event_handle: OnceCell<AbortHandle>,
        /// Whether this room is marked as unread.
        #[property(get)]
        is_marked_unread: Cell<bool>,
        /// Whether all messages of this room are read.
        #[property(get)]
        is_read: Cell<bool>,
        /// The number of unread notifications of this room.
        #[property(get)]
        notification_count: Cell<u64>,
        /// whether this room has unread notifications.
        #[property(get)]
        has_notifications: Cell<bool>,
        /// The highlight state of the room.
        #[property(get)]
        highlight: Cell<HighlightFlags>,
        /// Whether this room is encrypted.
        #[property(get)]
        is_encrypted: Cell<bool>,
        /// Whether this room is known not to be encrypted.
        ///
        /// This is not the opposite of `is-encrypted`: both are `false` while
        /// the encryption state is unknown.
        #[property(get)]
        is_unencrypted: Cell<bool>,
        /// The join rule of this room.
        #[property(get)]
        join_rule: JoinRule,
        /// Whether guests are allowed.
        #[property(get)]
        guests_allowed: Cell<bool>,
        /// The visibility of the history.
        #[property(get, builder(HistoryVisibilityValue::default()))]
        history_visibility: Cell<HistoryVisibilityValue>,
        /// Whether the automatic read and fully-read updates are held back.
        pub(super) holds_read_markers: Cell<bool>,
        /// The number of times that the hold of these updates was ended.
        pub(super) read_markers_releases: Cell<u64>,
        /// Held for reading to send receipts, and for writing to move the
        /// fully-read marker backward, so that they don't overtake each other.
        pub(super) read_markers_lock: tokio::sync::RwLock<()>,
        /// The version of this room.
        #[property(get = Self::version)]
        version: PhantomData<String>,
        /// Whether this room is federated.
        #[property(get = Self::federated)]
        federated: PhantomData<bool>,
        /// The list of members currently typing in this room.
        #[property(get)]
        typing_list: TypingList,
        typing_drop_guard: OnceCell<EventHandlerDropGuard>,
        /// The notifications settings for this room.
        #[property(get, set = Self::set_notifications_setting, explicit_notify, builder(NotificationsRoomSetting::default()))]
        notifications_setting: Cell<NotificationsRoomSetting>,
        /// The permissions of our own user in this room
        #[property(get)]
        permissions: Permissions,
        /// An ongoing identity verification in this room.
        #[property(get, set = Self::set_verification, nullable, explicit_notify)]
        verification: BoundObjectWeakRef<IdentityVerification>,
        /// Whether the room info is initialized.
        ///
        /// Used to silence logs during initialization.
        #[property(get)]
        is_room_info_initialized: Cell<bool>,
        /// Whether we already attempted an auto-join.
        #[property(get)]
        attempted_auto_join: Cell<bool>,
        /// Whether this is a call room as defined by [MSC3417](https://github.com/matrix-org/matrix-spec-proposals/pull/3417)
        #[property(get = Self::is_call)]
        is_call: PhantomData<bool>,
        /// What this room is bridged to, if it is bridged to another network
        /// (`m.bridge` / `uk.half-shot.bridge` state).
        #[property(get, nullable)]
        bridge: RefCell<Option<RoomBridge>>,
        /// Whether this room is bridged to another network.
        #[property(get = Self::is_bridged)]
        is_bridged: PhantomData<bool>,
        /// The handler for bridge state events.
        bridge_drop_guard: OnceCell<EventHandlerDropGuard>,
        /// The handler for bridge delivery statuses.
        bridge_status_drop_guard: OnceCell<EventHandlerDropGuard>,
        /// The setting from the user's push rules for this room, before the
        /// network mute is applied.
        rule_notifications_setting: Cell<NotificationsRoomSetting>,
        /// Whether the chat is muted through `com.beeper.mute`, e.g. on the
        /// bridged network or from another Beeper client.
        #[property(get)]
        network_muted: Cell<bool>,
        /// The handler for `com.beeper.mute` changes.
        network_mute_drop_guard: OnceCell<EventHandlerDropGuard>,
        /// When a timed network mute ends.
        network_mute_expiry: RefCell<Option<glib::SourceId>>,
        /// When the chat was marked done (archived) in Beeper's inbox, in
        /// milliseconds, or 0 (`com.beeper.inbox.done`).
        inbox_done_at: Cell<i64>,
        /// Whether the bridged network has no older messages to give for
        /// this chat, or can't give them on request.
        pub(super) network_history_done: Cell<bool>,
        /// The disappearing-message timer of this room in milliseconds, or 0
        /// when messages don't disappear (`com.beeper.disappearing_timer`).
        #[property(get)]
        disappearing_timer: Cell<u64>,
        /// When the disappearing-message timer starts, if it is set.
        disappearing_timer_kind: RefCell<Option<mandelbrot_bridges::room::DisappearingType>>,
        /// Who sent the state event the bridge info was read from, if the
        /// event says.
        bridge_info_sender: RefCell<Option<OwnedUserId>>,
        /// What the bridged network supports in this room
        /// (`com.beeper.room_features`), if the bridge says.
        bridge_features: RefCell<Option<mandelbrot_bridges::room::RoomFeatures>>,
        /// Who sent the state event the features were read from, if the event
        /// says.
        bridge_features_sender: RefCell<Option<OwnedUserId>>,
        /// The latest bridge delivery status of our events and who sent it,
        /// by event ID.
        bridge_statuses: RefCell<
            std::collections::HashMap<
                OwnedEventId,
                (OwnedUserId, mandelbrot_bridges::room::MessageSendStatus),
            >,
        >,
        /// The avatars of bridges' per-message profiles, by name and image.
        per_message_avatars:
            RefCell<std::collections::HashMap<String, crate::components::AvatarData>>,
        /// Transcripts of voice messages that bridges sent, by event ID.
        transcripts: RefCell<std::collections::HashMap<OwnedEventId, String>>,
        /// The views left of view-once media, by event ID.
        view_once_remaining: RefCell<std::collections::HashMap<OwnedEventId, u32>>,
        /// The view-once media opened in this session.
        open_view_once: RefCell<HashSet<OwnedEventId>>,
        /// The messages with a request to the bridge in flight.
        pending_bridge_requests: RefCell<HashSet<OwnedEventId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Room {
        const NAME: &'static str = "Room";
        type Type = super::Room;
        type ParentType = PillSource;
    }

    #[glib::derived_properties]
    impl ObjectImpl for Room {
        fn signals() -> &'static [Signal] {
            static SIGNALS: LazyLock<Vec<Signal>> = LazyLock::new(|| {
                vec![
                    Signal::builder("room-forgotten").build(),
                    Signal::builder("pinned-events-changed").build(),
                ]
            });
            SIGNALS.as_ref()
        }

        fn dispose(&self) {
            if let Some(handle) = self.latest_event_handle.get() {
                handle.abort();
            }

            if let Some(member) = self.direct_member.borrow().as_ref()
                && let Some(handler) = self.direct_member_bridge_bot_handler.take()
            {
                member.upcast_ref::<User>().disconnect(handler);
            }
        }
    }

    impl PillSourceImpl for Room {
        fn identifier(&self) -> String {
            self.aliases
                .alias_string()
                .unwrap_or_else(|| self.room_id_string())
        }
    }

    impl Room {
        /// Initialize this room.
        pub(super) fn init(&self, matrix_room: MatrixRoom, metainfo: Option<RoomMetainfo>) {
            let obj = self.obj();

            self.matrix_room
                .set(matrix_room)
                .expect("matrix room is uninitialized");

            self.widgets
                .set(gio::ListStore::new::<glib::BoxedAnyObject>())
                .expect("widgets model is uninitialized");

            let lazy_timelines = lazy_timelines_opt_in();
            self.init_live_timeline_if_eager(lazy_timelines);
            self.aliases.init(&obj);
            self.load_predecessor();
            self.watch_members();
            self.watch_widgets_state();
            self.join_rule.init(&obj);
            self.set_up_typing();
            self.watch_send_queue();
            self.watch_bridge_state();
            self.watch_network_mute();
            self.watch_latest_event();

            spawn!(
                glib::Priority::DEFAULT_IDLE,
                clone!(
                    #[weak(rename_to = imp)]
                    self,
                    async move {
                        imp.load_inbox_done().await;
                        imp.update_with_room_info(imp.matrix_room().clone_info(), lazy_timelines)
                            .await;
                        imp.load_bridge_info().await;
                        imp.load_network_mute().await;
                        imp.watch_room_info();

                        imp.is_room_info_initialized.set(true);
                        imp.obj().notify_is_room_info_initialized();

                        // Only initialize the following after we have loaded the category of the
                        // room since we only load them for some categories.

                        // Preload the timeline of rooms that the user is likely to visit and for
                        // which we offer to show the timeline.
                        let preload = matches!(
                            imp.category.get(),
                            RoomCategory::Favorite
                                | RoomCategory::Normal
                                | RoomCategory::LowPriority
                                | RoomCategory::Bridges
                        );
                        imp.set_preload_if_eager(lazy_timelines, preload);

                        imp.permissions.init(&imp.obj()).await;
                    }
                )
            );

            spawn!(
                glib::Priority::DEFAULT_IDLE,
                clone!(
                    #[weak(rename_to = imp)]
                    self,
                    async move {
                        imp.load_own_member().await;
                    }
                )
            );

            if let Some(RoomMetainfo {
                latest_activity,
                is_read,
            }) = metainfo
            {
                self.set_latest_activity(latest_activity);
                self.set_is_read(is_read);

                self.update_highlight();
            }
        }

        /// Set the preview of the latest message.
        fn set_latest_message(&self, preview: message_preview::Preview) {
            let message_changed = *self.latest_message.borrow() != preview.text;
            let timestamp_changed = self.latest_message_timestamp.get() != preview.timestamp;

            // Set both before notifying, so that they are read together.
            self.latest_message.replace(preview.text);
            self.latest_message_timestamp.set(preview.timestamp);

            if message_changed {
                self.obj().notify_latest_message();
            }
            if timestamp_changed {
                self.obj().notify_latest_message_timestamp();
            }
        }

        /// Follow the SDK's latest event of this room to keep the latest
        /// activity and message up to date.
        fn watch_latest_event(&self) {
            let matrix_room = self.matrix_room().clone();
            let room_weak = glib::SendWeakRef::from(self.obj().downgrade());
            let mut preview_is_direct = self.preview_is_direct.subscribe();
            let handle = spawn_tokio!(async move {
                let client = matrix_room.client();
                let Some(latest_events) = client.latest_events().await else {
                    return;
                };
                let mut subscriber = match latest_events
                    .listen_and_subscribe_to_room(matrix_room.room_id())
                    .await
                {
                    Ok(Some(subscriber)) => subscriber,
                    Ok(None) => return,
                    Err(error) => {
                        warn!("Could not listen to the latest event of a room: {error}");
                        return;
                    }
                };

                // Changes of the room state do not always change the latest event.
                let mut room_info = matrix_room.subscribe_info();
                let mut latest_event = subscriber.next_now().await;
                loop {
                    let state = matrix_room.state();
                    let activity =
                        latest_activity::latest_activity(&matrix_room, Some(&latest_event)).await;
                    let is_direct = *preview_is_direct.borrow_and_update();
                    let preview =
                        message_preview::latest_message(&matrix_room, &latest_event, is_direct)
                            .await;
                    let room_weak = room_weak.clone();
                    glib::MainContext::default().spawn(async move {
                        if let Some(room) = room_weak.upgrade() {
                            if let Some(activity) = activity {
                                room.imp().raise_latest_activity(activity);
                            }
                            room.imp().set_latest_message(preview);
                        }
                    });

                    tokio::select! {
                        next = subscriber.next() => {
                            let Some(next) = next else {
                                break;
                            };
                            latest_event = next;
                        }
                        // The sender's name or whether to show it might have
                        // changed. An error means the room is gone.
                        changed = preview_is_direct.changed() => {
                            if changed.is_err() {
                                break;
                            }
                        }
                        changed = async {
                            while let Some(info) = room_info.next().await {
                                if message_preview::changes_preview(state, info.state()) {
                                    return true;
                                }
                            }
                            false
                        } => {
                            if !changed {
                                break;
                            }
                        }
                    }
                }
            })
            .abort_handle();
            self.latest_event_handle
                .set(handle)
                .expect("latest event is watched once");
        }

        /// The room API of the SDK.
        pub(super) fn matrix_room(&self) -> &MatrixRoom {
            self.matrix_room.get().expect("matrix room was initialized")
        }

        /// Keep the widget model in sync with room state.
        fn watch_widgets_state(&self) {
            let matrix_room = self.matrix_room();
            let obj_weak = glib::SendWeakRef::from(self.obj().downgrade());
            let handle = matrix_room.add_event_handler(move |event: Raw<AnySyncStateEvent>| {
                let obj_weak = obj_weak.clone();
                async move {
                    if event.get_field::<String>("type").ok().flatten().as_deref()
                        != Some(widgets::WIDGET_EVENT_TYPE)
                    {
                        return;
                    }
                    let Some(state_key) = event.get_field::<String>("state_key").ok().flatten()
                    else {
                        return;
                    };
                    let content = event
                        .get_field::<serde_json::Value>("content")
                        .ok()
                        .flatten()
                        .unwrap_or_default();

                    let ctx = glib::MainContext::default();
                    ctx.spawn(async move {
                        spawn!(async move {
                            if let Some(obj) = obj_weak.upgrade() {
                                obj.imp().update_widget_state(&state_key, &content);
                            }
                        });
                    });
                }
            });
            let drop_guard = matrix_room.client().event_handler_drop_guard(handle);
            self.widgets_drop_guard
                .set(drop_guard)
                .expect("widget handler is set once");

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    imp.load_widgets().await;
                }
            ));
        }

        /// Load the current widget state from the store.
        pub(super) async fn load_widgets(&self) {
            let events = loop {
                let revision = self.widgets_revision.get();
                let matrix_room = self.matrix_room().clone();
                let handle = spawn_tokio!(async move {
                    matrix_room
                        .get_state_events(StateEventType::from(widgets::WIDGET_EVENT_TYPE))
                        .await
                });
                let events = match handle.await.expect("task was not aborted") {
                    Ok(events) => events,
                    Err(error) => {
                        error!(room_id = %self.room_id(), "Could not load room widgets: {error}");
                        return;
                    }
                };
                // An event that arrived in the meantime may be newer than
                // what was read, so read again rather than undo it.
                if self.widgets_revision.get() == revision {
                    break events;
                }
            };
            let events = events
                .into_iter()
                .filter_map(|raw| match raw {
                    RawAnySyncOrStrippedState::Sync(raw) => Some((
                        raw.get_field::<String>("state_key").ok().flatten()?,
                        raw.get_field::<serde_json::Value>("content")
                            .ok()
                            .flatten()?,
                    )),
                    RawAnySyncOrStrippedState::Stripped(_) => None,
                })
                .collect::<Vec<_>>();
            let widgets = widgets::widgets_from_state(
                events
                    .iter()
                    .map(|(state_key, content)| (state_key.as_str(), content)),
            );
            self.set_widgets(widgets);
        }

        /// Apply a state event to the live widget model.
        fn update_widget_state(&self, state_key: &str, content: &serde_json::Value) {
            self.widgets_revision
                .set(self.widgets_revision.get().wrapping_add(1));
            let changed = widgets::apply_widget_state_event(
                &mut self.widget_values.borrow_mut(),
                state_key,
                content,
            );
            if changed {
                self.update_widgets_model();
            }
        }

        /// Replace the current widgets after loading room state.
        fn set_widgets(&self, widgets: BTreeMap<String, widgets::Widget>) {
            if *self.widget_values.borrow() == widgets {
                return;
            }
            self.widget_values.replace(widgets);
            self.update_widgets_model();
        }

        /// Publish the current widgets through the room's list model.
        fn update_widgets_model(&self) {
            let model = self.widgets.get().expect("widgets model is initialized");
            let objects = self
                .widget_values
                .borrow()
                .values()
                .cloned()
                .map(glib::BoxedAnyObject::new)
                .collect::<Vec<_>>();
            model.splice(0, model.n_items(), &objects);
        }

        /// Set the current session
        fn set_session(&self, session: &Session) {
            self.session.set(Some(session));

            let own_member = Member::new(&self.obj(), session.user_id().clone());
            self.own_member
                .set(own_member)
                .expect("own member was uninitialized");
        }

        /// The ID of this room.
        pub(super) fn room_id(&self) -> &RoomId {
            self.matrix_room().room_id()
        }

        /// The ID of this room, as a string.
        fn room_id_string(&self) -> String {
            self.matrix_room().room_id().to_string()
        }

        /// Update the name of this room.
        fn update_name(&self) {
            let name = self.matrix_room().name().into_clean_string();

            if *self.name.borrow() == name {
                return;
            }

            self.name.replace(name);
            self.obj().notify_name();
        }

        /// Load the display name from the SDK.
        async fn update_display_name(&self) {
            let matrix_room = self.matrix_room().clone();
            let handle = spawn_tokio!(async move { matrix_room.display_name().await });

            let sdk_display_name = handle
                .await
                .expect("task was not aborted")
                .inspect_err(|error| {
                    error!("Could not compute display name: {error}");
                })
                .ok();
            // Only a name made of the members' names is replaced below: one
            // somebody gave the room is theirs.
            let calculated = matches!(sdk_display_name, Some(RoomDisplayName::Calculated(_)));

            let mut display_name = if let Some(sdk_display_name) = sdk_display_name {
                match sdk_display_name {
                    RoomDisplayName::Named(s)
                    | RoomDisplayName::Calculated(s)
                    | RoomDisplayName::Aliased(s) => s,
                    RoomDisplayName::EmptyWas(s) => {
                        // Translators: This is the name of a room that is empty but had another
                        // user before. Do NOT translate the content between
                        // '{' and '}', this is a variable name.
                        gettext_f("Empty Room (was {user})", &[("user", &s)])
                    }
                    // Translators: This is the name of a room without other users.
                    RoomDisplayName::Empty => gettext("Empty Room"),
                }
            } else {
                Default::default()
            };

            // A direct chat is named after the other person. The SDK's name
            // lists everyone the server counts, and in a bridged chat that
            // includes the bridge's bot.
            if calculated {
                let direct_name = self
                    .direct_member
                    .borrow()
                    .as_ref()
                    .map(PillSourceExt::display_name)
                    .filter(|name| !name.is_empty());
                if let Some(direct_name) = direct_name {
                    display_name = direct_name;
                }
            }

            display_name.clean_string();

            if display_name.is_empty() {
                // Translators: This is displayed when the room name is unknown yet.
                display_name = gettext("Unknown");
            }

            self.obj().set_display_name(display_name);
        }

        /// Set whether this room has an avatar explicitly set.
        fn set_has_avatar(&self, has_avatar: bool) {
            if self.has_avatar.get() == has_avatar {
                return;
            }

            self.has_avatar.set(has_avatar);
            self.obj().notify_has_avatar();
        }

        /// Update the avatar of the room.
        fn update_avatar(&self) {
            let Some(session) = self.session.upgrade() else {
                return;
            };

            let obj = self.obj();
            let avatar_data = obj.avatar_data();
            let matrix_room = self.matrix_room();

            let prev_avatar_url = avatar_data.image().and_then(|i| i.uri());
            let room_avatar_url = matrix_room.avatar_url();

            if prev_avatar_url.is_some() && prev_avatar_url == room_avatar_url {
                // The avatar did not change.
                return;
            }

            if let Some(avatar_url) = room_avatar_url {
                // The avatar has changed, update it.
                let avatar_info = matrix_room.avatar_info();

                if let Some(avatar_image) = avatar_data
                    .image()
                    .filter(|i| i.uri_source() == AvatarUriSource::Room)
                {
                    avatar_image.set_uri_and_info(Some(avatar_url), avatar_info);
                } else {
                    let avatar_image = AvatarImage::new(
                        &session,
                        AvatarUriSource::Room,
                        Some(avatar_url),
                        avatar_info,
                    );

                    avatar_data.set_image(Some(avatar_image.clone()));
                }

                self.set_has_avatar(true);
                return;
            }

            self.set_has_avatar(false);

            // If we have a direct member, use their avatar.
            if let Some(direct_member) = self.direct_member.borrow().as_ref() {
                avatar_data.set_image(direct_member.avatar_data().image());
            }

            let avatar_image = avatar_data.image();

            if let Some(avatar_image) = avatar_image
                .as_ref()
                .filter(|i| i.uri_source() == AvatarUriSource::Room)
            {
                // The room has no avatar, make sure we remove it.
                avatar_image.set_uri_and_info(None, None);
            } else if avatar_image.is_none() {
                // We always need an avatar image, even if it is empty.
                avatar_data.set_image(Some(AvatarImage::new(
                    &session,
                    AvatarUriSource::Room,
                    None,
                    None,
                )));
            }
        }

        /// Update the topic of this room.
        fn update_topic(&self) {
            let topic = self
                .matrix_room()
                .topic()
                .map(|mut s| {
                    s.strip_nul();
                    s.truncate_end_whitespaces();
                    s
                })
                .filter(|topic| !topic.is_empty());

            if *self.topic.borrow() == topic {
                return;
            }

            let topic_linkified = topic.as_ref().map(|t| {
                // Detect links.
                let mut s = linkify(t);
                // Remove trailing spaces.
                s.truncate_end_whitespaces();
                s
            });

            self.topic.replace(topic);
            self.topic_linkified.replace(topic_linkified);

            let obj = self.obj();
            obj.notify_topic();
            obj.notify_topic_linkified();
        }

        /// Set the category of this room.
        fn set_category(&self, category: RoomCategory) {
            let old_category = self.category.get();

            if old_category == RoomCategory::Outdated || old_category == category {
                return;
            }

            self.category.set(category);
            self.obj().notify_category();

            // Check if the previous state was different.
            let room_state = self.matrix_room().state();
            if !old_category.is_state(room_state) {
                if self.is_room_info_initialized.get() {
                    debug!(room_id = %self.room_id(), ?room_state, "The state of the room changed");
                }

                match room_state {
                    RoomState::Joined => {
                        if let Some(members) = self.members.upgrade() {
                            // If we where invited or left before, the list was likely not completed
                            // or might have changed.
                            members.reload();
                        }

                        self.set_up_typing();
                    }
                    RoomState::Left
                    | RoomState::Knocked
                    | RoomState::Banned
                    | RoomState::Invited => {}
                }
            }
        }

        /// Update the category from the SDK.
        pub(super) async fn update_category(&self) {
            // Do not load the category if this room was upgraded.
            if self.category.get() == RoomCategory::Outdated {
                return;
            }

            self.update_is_invite().await;
            self.update_inviter().await;

            let matrix_room = self.matrix_room();
            let state = matrix_room.state();

            // The state changed, reset the attempted auto-join.
            if state != RoomState::Invited {
                self.attempted_auto_join.take();
            }

            let category = match state {
                RoomState::Joined => {
                    if matrix_room.is_space() {
                        RoomCategory::Space
                    } else if self.is_inbox_done() {
                        // Beeper's archive works like low priority: out of
                        // the way until a new message arrives. It leaves
                        // `m.favourite`, so the chat is a favorite again
                        // then.
                        RoomCategory::LowPriority
                    } else if matrix_room.is_favourite() {
                        RoomCategory::Favorite
                    } else if matrix_room.is_low_priority() {
                        RoomCategory::LowPriority
                    } else if self.is_bridge_bot_chat() {
                        RoomCategory::Bridges
                    } else {
                        RoomCategory::Normal
                    }
                }
                RoomState::Invited => {
                    // Automatically accept invite that was after a knock.
                    if !self.attempted_auto_join.get()
                        && self.was_membership(&MembershipState::Knock).await
                    {
                        self.attempted_auto_join.set(true);

                        if self
                            .change_category(TargetRoomCategory::Normal)
                            .await
                            .is_ok()
                        {
                            // Wait for the next change to move automatically from knocked to
                            // joined.
                            return;
                        }
                    }

                    if self
                        .inviter
                        .borrow()
                        .as_ref()
                        .is_some_and(Member::is_ignored)
                    {
                        RoomCategory::Ignored
                    } else {
                        RoomCategory::Invited
                    }
                }
                RoomState::Knocked => RoomCategory::Knocked,
                RoomState::Left | RoomState::Banned => RoomCategory::Left,
            };

            self.set_category(category);
        }

        /// Set whether this room is a direct chat.
        async fn set_is_direct(&self, is_direct: bool) {
            if self.is_direct.get() == is_direct {
                return;
            }

            self.is_direct.set(is_direct);
            self.obj().notify_is_direct();
            self.preview_is_direct.send_replace(is_direct);

            self.update_direct_member().await;
        }

        /// Update whether the room is direct or not: `m.direct` says so, or
        /// the bridge does when it bridged the room as a DM.
        pub(super) async fn update_is_direct(&self) {
            let matrix_room = self.matrix_room().clone();
            let handle = spawn_tokio!(async move { matrix_room.is_direct().await });

            match handle.await.expect("task was not aborted") {
                Ok(is_direct) => {
                    self.set_is_direct(is_direct || self.is_bridge_dm()).await;
                }
                Err(error) => {
                    error!(room_id = %self.room_id(), "Could not load whether room is direct: {error}");
                }
            }
        }

        /// Whether the room's bridge says it is bridged as a one-to-one
        /// chat.
        ///
        /// Only a bridge of the account is believed, speaking for itself:
        /// any room's admin can write bridge info (see
        /// `BridgeInfo::says_dm`). A bridge that is only known from room
        /// state is not one of the account's.
        pub(super) fn is_bridge_dm(&self) -> bool {
            let Some(info) = self.bridge.borrow().as_ref().and_then(RoomBridge::info) else {
                return false;
            };
            let own_bridge = self.session.upgrade().is_some_and(|session| {
                session
                    .bridges()
                    .bridge(&info.bridge_bot)
                    .is_some_and(|bridge| bridge.is_managed())
            });
            info.says_dm(self.bridge_info_sender.borrow().as_deref(), own_bridge)
        }

        /// Work out again whether the room is direct, and with whom.
        pub(super) async fn update_direct(&self) {
            self.update_is_direct().await;
            self.update_direct_member().await;
        }

        /// Watch changes in the members list.
        fn watch_members(&self) {
            let matrix_room = self.matrix_room();

            let obj_weak = glib::SendWeakRef::from(self.obj().downgrade());
            let handle = matrix_room.add_event_handler(move |event: SyncRoomMemberEvent| {
                let obj_weak = obj_weak.clone();
                async move {
                    let ctx = glib::MainContext::default();
                    ctx.spawn(async move {
                        spawn!(async move {
                            if let Some(obj) = obj_weak.upgrade() {
                                obj.imp().handle_member_event(&event);
                            }
                        });
                    });
                }
            });

            let drop_guard = matrix_room.client().event_handler_drop_guard(handle);
            self.members_drop_guard.set(drop_guard).unwrap();
        }

        /// Handle a member event received via sync
        fn handle_member_event(&self, event: &SyncRoomMemberEvent) {
            let user_id = event.state_key();

            // The sender of the latest message might have a new name.
            self.preview_is_direct.send_modify(|_| {});

            if let Some(members) = self.members.upgrade() {
                members.update_member(user_id.clone());
            } else if user_id == self.own_member().user_id() {
                self.own_member().update();
            } else if let Some(member) = self
                .direct_member
                .borrow()
                .as_ref()
                .filter(|member| member.user_id() == user_id)
            {
                member.update();
            }

            // It might change the direct member if the number of members changed,
            // and the direct member's name is the room's.
            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    imp.update_direct_member().await;
                    imp.update_display_name().await;
                }
            ));
        }

        /// Set the number of joined members in the room, according to the
        /// homeserver.
        fn set_joined_members_count(&self, count: u64) {
            if self.joined_members_count.get() == count {
                return;
            }

            self.joined_members_count.set(count);
            self.obj().notify_joined_members_count();
        }

        /// The member corresponding to our own user.
        pub(super) fn own_member(&self) -> &Member {
            self.own_member.get().expect("Own member was initialized")
        }

        /// Load our own member from the store.
        async fn load_own_member(&self) {
            let own_member = self.own_member();
            let user_id = own_member.user_id().clone();
            let matrix_room = self.matrix_room().clone();

            let handle =
                spawn_tokio!(async move { matrix_room.get_member_no_sync(&user_id).await });

            match handle.await.expect("task was not aborted") {
                Ok(Some(matrix_member)) => own_member.update_from_room_member(&matrix_member),
                Ok(None) => {}
                Err(error) => error!(
                    "Could not load own member for room {}: {error}",
                    self.room_id()
                ),
            }
        }

        /// Update whether this room is a current invite or an invite that was
        /// declined or retracted.
        async fn update_is_invite(&self) {
            let matrix_room = self.matrix_room();

            let is_invite = match matrix_room.state() {
                RoomState::Invited => true,
                RoomState::Left | RoomState::Banned => {
                    self.was_membership(&MembershipState::Invite).await
                }
                _ => false,
            };

            if self.is_invite.get() == is_invite {
                return;
            }

            self.is_invite.set(is_invite);
            self.obj().notify_is_invite();
        }

        /// Check whether the previous membership of our user in this room
        /// matches the one that is given.
        async fn was_membership(&self, membership: &MembershipState) -> bool {
            let matrix_room = self.matrix_room();

            // To know if this was an invite we need to check in the member event of our own
            // user if the current membership is `invite`, or if the current membership is
            // `leave` or `ban`, and the previous membership was `invite`.
            let matrix_room_clone = matrix_room.clone();
            let handle = spawn_tokio!(async move {
                matrix_room_clone
                    .get_state_event_static_for_key::<RoomMemberEventContent, _>(
                        matrix_room_clone.own_user_id(),
                    )
                    .await
            });

            let raw_member_event = match handle.await.expect("task was not aborted") {
                Ok(Some(raw_member_event)) => raw_member_event,
                Ok(None) => {
                    return false;
                }
                Err(error) => {
                    error!("Could not get own member event: {error}");
                    return false;
                }
            };

            let member_event = match raw_member_event {
                RawSyncOrStrippedState::Sync(raw) => {
                    raw.deserialize_as_unchecked::<RoomMemberMembershipEvent>()
                }
                RawSyncOrStrippedState::Stripped(raw) => raw.deserialize_as_unchecked(),
            };

            let member_event = match member_event {
                Ok(member_event) => member_event,
                Err(error) => {
                    warn!("Could not deserialize room member event: {error}");
                    return false;
                }
            };

            // Check the current membership event, in case we did not get a state update
            // with the latest change.
            if member_event.content.membership == *membership {
                return true;
            }

            // Check the previous membership, in case we did get a state update with the
            // latest change.
            if let Some(prev_content) = member_event
                .unsigned
                .as_ref()
                .and_then(|unsigned| unsigned.prev_content.as_ref())
            {
                return prev_content.membership == *membership;
            }

            // If we do not have the `prev_content`, we need to fetch the previous state
            // event.
            let Some(replaces_state) = member_event
                .unsigned
                .and_then(|unsigned| unsigned.replaces_state)
            else {
                return false;
            };

            let matrix_room = matrix_room.clone();
            let handle = spawn_tokio!(async move {
                matrix_room.load_or_fetch_event(&replaces_state, None).await
            });

            let raw_prev_member_event = match handle.await.expect("task was not aborted") {
                Ok(event) => event,
                Err(error) => {
                    warn!("Could not fetch previous member event: {error}");
                    return false;
                }
            };

            match raw_prev_member_event
                .kind
                .raw()
                .deserialize_as_unchecked::<RoomMemberMembershipEvent>()
            {
                Ok(prev_member_event) => prev_member_event.content.membership == *membership,
                Err(error) => {
                    warn!("Could not deserialize previous member event: {error}");
                    false
                }
            }
        }

        /// Update the member that invited us to this room.
        async fn update_inviter(&self) {
            let matrix_room = self.matrix_room();

            // We are only interested in the inviter for current invites.
            if matrix_room.state() != RoomState::Invited {
                if self.inviter.take().is_some() {
                    self.obj().notify_inviter();
                }

                return;
            }

            let matrix_room = matrix_room.clone();
            let handle = spawn_tokio!(async move { matrix_room.invite_details().await });

            let invite = match handle.await.expect("task was not aborted") {
                Ok(invite) => invite,
                Err(error) => {
                    error!("Could not get invite: {error}");
                    return;
                }
            };

            let Some(inviter_member) = invite.inviter else {
                if self.inviter.take().is_some() {
                    self.obj().notify_inviter();
                }
                return;
            };

            if let Some(inviter) = self
                .inviter
                .borrow()
                .as_ref()
                .filter(|inviter| inviter.user_id() == inviter_member.user_id())
            {
                // Just update the member.
                inviter.update_from_room_member(&inviter_member);

                return;
            }

            let inviter = Member::new(&self.obj(), inviter_member.user_id().to_owned());
            inviter.update_from_room_member(&inviter_member);

            inviter
                .upcast_ref::<User>()
                .connect_is_ignored_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        spawn!(async move {
                            // When the user is ignored, this invite should be ignored too.
                            imp.update_category().await;
                        });
                    }
                ));

            self.inviter.replace(Some(inviter));

            self.obj().notify_inviter();
        }

        /// Set the other member of the room, if this room is a direct chat and
        /// there is only one other member.
        fn set_direct_member(&self, member: Option<Member>) {
            if *self.direct_member.borrow() == member {
                return;
            }

            {
                let prev = self.direct_member.borrow();
                if let Some(prev) = prev.as_ref()
                    && let Some(handler) = self.direct_member_bridge_bot_handler.take()
                {
                    prev.upcast_ref::<User>().disconnect(handler);
                }
            }

            if let Some(member) = &member {
                let handler = member
                    .upcast_ref::<User>()
                    .connect_is_bridge_bot_notify(clone!(
                        #[weak(rename_to = imp)]
                        self,
                        move |_| {
                            spawn!(async move {
                                imp.update_category().await;
                            });
                        }
                    ));
                self.direct_member_bridge_bot_handler.replace(Some(handler));

                // Room members never load their profile on their own, so ask
                // for the bridge bot flag of bridge senders and own-server
                // members here. Remote profiles are never fetched.
                if self.is_bridge_sender(member.user_id()) || self.is_own_server(member.user_id()) {
                    let likely_bot = self.looks_like_bot(member.user_id());
                    let member = member.clone();
                    spawn!(async move {
                        member.load_bridge_bot_flag(likely_bot).await;
                    });
                }
            }

            self.direct_member.replace(member);
            self.obj().notify_direct_member();
            self.update_avatar();

            // A chat with a bridge bot has its own section, and a direct
            // chat is named after the other person.
            let imp = self.ref_counted();
            spawn!(async move {
                imp.update_category().await;
                imp.update_display_name().await;
            });
        }

        /// The ID of the other user, if this is a direct chat and there is only
        /// one other user. The bots of bridges are not counted: a bridged chat
        /// with one person has the bridge's bot in it too, and is still a
        /// direct chat.
        async fn direct_user_id(&self) -> Option<OwnedUserId> {
            let matrix_room = self.matrix_room();

            // The users `m.direct` lists for the room, if any.
            let direct_targets = matrix_room
                .direct_targets()
                .into_iter()
                .filter_map(|id| OwnedUserId::try_from(id).ok())
                .collect::<Vec<_>>();
            let bridge_dm = self.is_bridge_dm();

            if direct_targets.is_empty() && !bridge_dm {
                // It is not a direct chat.
                return None;
            }

            // Check that there are still few members: the other person, us,
            // and bots. The count might be 1 if the other user left, but we
            // can reinvite them.
            let members_count = matrix_room.active_members_count();

            if members_count > MAX_DIRECT_MEMBERS {
                return None;
            }

            // Check the members themselves. The count might not be correct if
            // the room was just joined, or if it is in an invited state.
            let matrix_room_clone = matrix_room.clone();
            let handle =
                spawn_tokio!(
                    async move { matrix_room_clone.members(RoomMemberships::ACTIVE).await }
                );

            let members = match handle.await.expect("task was not aborted") {
                Ok(m) => m,
                Err(error) => {
                    error!("Could not load room members: {error}");
                    vec![]
                }
            };
            if members.len() as u64 > MAX_DIRECT_MEMBERS {
                return None;
            }

            let members = members
                .iter()
                .map(|member| member.user_id().to_owned())
                .collect::<Vec<_>>();
            let info = self.bridge.borrow().as_ref().and_then(RoomBridge::info);
            let bridges = self.session.upgrade().map(|session| session.bridges());
            let is_bridge_account = |user: &UserId| {
                info.as_ref()
                    .is_some_and(|info| info.bridge_bot == user || info.is_own_ghost(user))
                    || bridges
                        .as_ref()
                        .is_some_and(|bridges| bridges.bridge(user).is_some())
            };

            mandelbrot_bridges::room::dm_counterpart(
                matrix_room.own_user_id(),
                &direct_targets,
                &members,
                bridge_dm,
                is_bridge_account,
            )
        }

        /// Update the other member of the room, if this room is a direct chat
        /// and there is only one other member.
        async fn update_direct_member(&self) {
            let Some(direct_user_id) = self.direct_user_id().await else {
                self.set_direct_member(None);
                return;
            };

            if self
                .direct_member
                .borrow()
                .as_ref()
                .is_some_and(|m| *m.user_id() == direct_user_id)
            {
                // Already up-to-date.
                return;
            }

            let direct_member = if let Some(members) = self.members.upgrade() {
                members.get_or_create(direct_user_id.clone())
            } else {
                Member::new(&self.obj(), direct_user_id.clone())
            };

            let matrix_room = self.matrix_room().clone();
            let handle =
                spawn_tokio!(async move { matrix_room.get_member_no_sync(&direct_user_id).await });

            match handle.await.expect("task was not aborted") {
                Ok(Some(matrix_member)) => {
                    direct_member.update_from_room_member(&matrix_member);
                }
                Ok(None) => {}
                Err(error) => {
                    error!("Could not get direct member: {error}");
                }
            }

            self.set_direct_member(Some(direct_member));
        }

        /// Initialize the live timeline of this room.
        fn init_live_timeline(&self, wait_until_ready: bool) {
            if self.live_timeline.borrow().is_some() {
                return;
            }

            let timeline = Timeline::new(&self.obj(), wait_until_ready);
            self.live_timeline.replace(Some(timeline.clone()));

            timeline.connect_read_change_trigger(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    spawn!(glib::Priority::DEFAULT_IDLE, async move {
                        imp.handle_read_change_trigger().await;
                    });
                }
            ));
        }

        pub(super) fn init_live_timeline_if_eager(&self, lazy_timelines: bool) {
            if !lazy_timelines {
                self.init_live_timeline(false);
            }
        }

        pub(super) fn set_preload_if_eager(&self, lazy_timelines: bool, preload: bool) {
            if !lazy_timelines {
                self.live_timeline().set_preload(preload);
            }
        }

        /// Whether this room has pinned events.
        fn has_pinned_events(&self) -> bool {
            !self.pinned_event_ids.borrow().is_empty()
        }

        /// Set the IDs of the pinned events of this room.
        fn set_pinned_event_ids(&self, event_ids: Vec<OwnedEventId>) {
            if *self.pinned_event_ids.borrow() == event_ids {
                return;
            }

            let had_pinned_events = self.has_pinned_events();
            self.pinned_event_ids.replace(event_ids);

            let obj = self.obj();
            obj.emit_by_name::<()>("pinned-events-changed", &[]);
            if self.has_pinned_events() != had_pinned_events {
                obj.notify_has_pinned_events();
            }
        }

        /// The live timeline of this room.
        fn live_timeline(&self) -> Timeline {
            self.live_timeline
                .borrow()
                .as_ref()
                .expect("live timeline is initialized")
                .clone()
        }

        /// Initialize and return the live timeline.
        pub(super) fn get_or_init_live_timeline(&self, wait_until_ready: bool) -> Timeline {
            self.init_live_timeline(wait_until_ready);
            self.live_timeline()
        }

        pub(super) fn live_timeline_if_initialized(&self) -> Option<Timeline> {
            self.live_timeline.borrow().clone()
        }

        pub(super) fn clear_live_timeline_if_current(&self, timeline: &Timeline) {
            let mut cached_timeline = self.live_timeline.borrow_mut();
            if cached_timeline.as_ref() == Some(timeline) {
                cached_timeline.take();
            }
        }

        #[cfg(test)]
        pub(super) fn remove_live_timeline_for_tests(&self) {
            self.live_timeline.replace(None);
        }

        #[cfg(test)]
        pub(super) fn set_live_timeline_for_tests(&self, timeline: Timeline) {
            assert!(self.live_timeline.borrow().is_none());
            self.live_timeline.replace(Some(timeline));
        }

        #[cfg(test)]
        pub(super) fn set_is_read_for_tests(&self, is_read: bool) {
            self.set_is_read(is_read);
        }

        /// Move the latest activity of the room forward to the given
        /// timestamp, if it is newer.
        pub(super) fn raise_latest_activity(&self, activity: u64) {
            self.set_latest_activity(self.latest_activity.get().max(activity));
        }

        /// Set the timestamp of the room's latest possibly unread event.
        pub(super) fn set_latest_activity(&self, latest_activity: u64) {
            if self.latest_activity.get() == latest_activity {
                return;
            }

            self.latest_activity.set(latest_activity);
            self.obj().notify_latest_activity();

            // A new message brings a chat back from Beeper's archive.
            if self.inbox_done_at.get() > 0 {
                let imp = self.ref_counted();
                spawn!(async move { imp.update_category().await });
            }
        }

        /// Whether the user is on the session user's own homeserver.
        fn is_own_server(&self, user_id: &UserId) -> bool {
            self.session
                .upgrade()
                .is_some_and(|session| session.user_id().server_name() == user_id.server_name())
        }

        /// Whether the account looks like a bot, to ask for its bridge bot flag
        /// before those of the others.
        fn looks_like_bot(&self, user_id: &UserId) -> bool {
            user_id.localpart().ends_with("bot")
                || self
                    .bridge
                    .borrow()
                    .as_ref()
                    .and_then(RoomBridge::info)
                    .is_some_and(|info| info.bridge_bot == user_id)
                || self
                    .session
                    .upgrade()
                    .is_some_and(|session| session.bridges().bridge(user_id).is_some())
        }

        /// Whether this is the direct chat with a bridge bot, either from a
        /// bridge the session knows or from the profile of a user that this
        /// room's bridge owns (#2580).
        fn is_bridge_bot_chat(&self) -> bool {
            let Some(session) = self.session.upgrade() else {
                return false;
            };
            let bridges = session.bridges();
            let is_management_room = bridges.is_management_room(self.matrix_room().room_id());
            let member = self.direct_member.borrow();
            let member = member.as_ref().map(|member| DirectMemberBotInfo {
                is_known_bridge: bridges.bridge(member.user_id()).is_some(),
                is_profile_trusted: self.is_bridge_sender(member.user_id())
                    || self.is_own_server(member.user_id()),
                has_bot_profile_flag: member.upcast_ref::<User>().is_bridge_bot(),
            });
            is_bridge_bot_dm(is_management_room, member)
        }

        /// Whether Beeper's inbox has this chat as done since its latest
        /// message.
        pub(super) fn is_inbox_done(&self) -> bool {
            let done_at = self.inbox_done_at.get();
            mandelbrot_bridges::beeper::is_inbox_archived(
                (done_at > 0).then_some(done_at),
                self.latest_activity.get(),
            )
        }

        /// Set when the chat was marked done in Beeper's inbox.
        pub(super) fn set_inbox_done_at(&self, done_at: i64) {
            if self.inbox_done_at.replace(done_at) != done_at {
                let imp = self.ref_counted();
                spawn!(async move { imp.update_category().await });
            }
        }

        /// Update whether this room is marked as unread.
        async fn update_is_marked_unread(&self) {
            let is_marked_unread = self.matrix_room().is_marked_unread();

            if self.is_marked_unread.get() == is_marked_unread {
                return;
            }

            self.is_marked_unread.set(is_marked_unread);
            self.handle_read_change_trigger().await;
            self.obj().notify_is_marked_unread();
        }

        /// Update unread state from the SDK while no live timeline exists.
        fn update_is_read_without_timeline(&self) {
            let is_read = mandelbrot_core::is_read_from_unread_count(
                self.is_read.get(),
                self.is_marked_unread.get(),
                Some(self.matrix_room().num_unread_messages()),
            );
            self.set_is_read(is_read);
        }

        /// Set whether all messages of this room are read.
        fn set_is_read(&self, is_read: bool) {
            if self.is_read.get() == is_read {
                return;
            }

            self.is_read.set(is_read);
            self.obj().notify_is_read();
        }

        /// Handle the trigger emitted when a read change might have occurred.
        async fn handle_read_change_trigger(&self) {
            self.handle_read_change_trigger_with_lazy(lazy_timelines_opt_in())
                .await;
        }

        /// Handle a read change using the given lazy-timeline setting.
        pub(super) async fn handle_read_change_trigger_with_lazy(&self, lazy_timelines: bool) {
            let live_timeline = self.live_timeline.borrow().clone();

            if self.is_marked_unread.get() {
                self.set_is_read(false);
            } else if let Some(timeline) = live_timeline {
                if mandelbrot_core::use_timeline_read_state(
                    lazy_timelines,
                    timeline.is_matrix_timeline_ready(),
                ) {
                    if let Some(has_unread) = timeline.has_unread_messages().await {
                        self.set_is_read(!has_unread);
                    }
                } else {
                    self.update_is_read_without_timeline();
                }
            } else if lazy_timelines {
                self.update_is_read_without_timeline();
            }

            self.update_highlight();

            if let Some(session) = self.session.upgrade() {
                session.notifications().withdraw_read(&self.obj()).await;
            }
        }

        /// Set how this room is highlighted.
        fn set_highlight(&self, highlight: HighlightFlags) {
            if self.highlight.get() == highlight {
                return;
            }

            self.highlight.set(highlight);
            self.obj().notify_highlight();
        }

        /// Update the highlight of the room from the current state.
        fn update_highlight(&self) {
            let mut highlight = HighlightFlags::empty();

            if matches!(self.category.get(), RoomCategory::Left) {
                // Consider that all left rooms are read.
                self.set_highlight(highlight);
                self.set_notification_count(0);
                return;
            }

            let is_read = self.is_read.get();
            if is_read {
                self.set_notification_count(0);
            } else {
                let matrix_room = self.matrix_room();
                let counts = matrix_room.unread_notification_counts();

                if counts.highlight_count > 0 {
                    highlight = HighlightFlags::all();
                } else {
                    highlight = HighlightFlags::BOLD;
                }
                // Synapse's sliding sync gives no server count, so fall back
                // to the client-side one (#3401).
                self.set_notification_count(notification_count(
                    is_read,
                    counts.notification_count,
                    matrix_room.num_unread_notifications(),
                ));
            }

            self.set_highlight(highlight);
        }

        /// Set the number of unread notifications of this room.
        fn set_notification_count(&self, count: u64) {
            if self.notification_count.get() == count {
                return;
            }

            self.notification_count.set(count);
            self.set_has_notifications(count > 0);
            self.obj().notify_notification_count();

            if let Some(session) = self.session.upgrade() {
                Application::default().launcher_entry().set_unread(
                    session.session_id(),
                    self.matrix_room().room_id(),
                    count,
                );
            }
        }

        /// Set whether this room has unread notifications.
        fn set_has_notifications(&self, has_notifications: bool) {
            if self.has_notifications.get() == has_notifications {
                return;
            }

            self.has_notifications.set(has_notifications);
            self.obj().notify_has_notifications();
        }

        /// Update whether the room is encrypted from the SDK.
        async fn update_is_encrypted(&self) {
            let matrix_room = self.matrix_room();
            let matrix_room_clone = matrix_room.clone();
            let handle =
                spawn_tokio!(async move { matrix_room_clone.latest_encryption_state().await });

            match handle.await.expect("task was not aborted") {
                Ok(state) => {
                    if state.is_encrypted() {
                        self.is_encrypted.set(true);
                        self.obj().notify_is_encrypted();
                    }
                }
                Err(error) => {
                    // It can be expected to not be allowed to access the encryption state if the
                    // user was never in the room, so do not add noise in the logs.
                    if matches!(matrix_room.state(), RoomState::Invited | RoomState::Knocked)
                        && error
                            .as_client_api_error()
                            .is_some_and(|e| e.status_code.is_client_error())
                    {
                        debug!("Could not load room encryption state: {error}");
                    } else {
                        error!("Could not load room encryption state: {error}");
                    }
                }
            }

            let is_unencrypted = matrix_room.encryption_state() == EncryptionState::NotEncrypted;
            if self.is_unencrypted.get() != is_unencrypted {
                self.is_unencrypted.set(is_unencrypted);
                self.obj().notify_is_unencrypted();
            }
        }

        /// Update whether guests are allowed.
        fn update_guests_allowed(&self) {
            let matrix_room = self.matrix_room();
            let guests_allowed = matrix_room.guest_access() == GuestAccess::CanJoin;

            if self.guests_allowed.get() == guests_allowed {
                return;
            }

            self.guests_allowed.set(guests_allowed);
            self.obj().notify_guests_allowed();
        }

        /// Update the visibility of the history.
        fn update_history_visibility(&self) {
            let matrix_room = self.matrix_room();
            let visibility = matrix_room.history_visibility_or_default().into();

            if self.history_visibility.get() == visibility {
                return;
            }

            self.history_visibility.set(visibility);
            self.obj().notify_history_visibility();
        }

        /// The version of this room.
        fn version(&self) -> String {
            self.matrix_room()
                .create_content()
                .map(|c| c.room_version.to_string())
                .unwrap_or_default()
        }

        /// If this is a Call room as defined by [MSC3417].
        ///
        /// [MSC3417]: <https://github.com/matrix-org/matrix-spec-proposals/pull/3417>
        fn is_call(&self) -> bool {
            self.matrix_room().is_call()
        }

        /// The rules for the version of this room.
        pub(super) fn rules(&self) -> RoomVersionRules {
            self.matrix_room()
                .clone_info()
                .room_version_rules_or_default()
        }

        /// Whether this room is federated.
        fn federated(&self) -> bool {
            self.matrix_room()
                .create_content()
                .is_some_and(|c| c.federate)
        }

        /// Set the notifications setting for this room.
        fn set_notifications_setting(&self, setting: NotificationsRoomSetting) {
            self.rule_notifications_setting.set(setting);
            self.update_notifications_setting();
        }

        /// Apply the network mute on top of the push-rule setting: a chat
        /// muted on the network shows as muted unless the user set this
        /// room's notifications themselves.
        pub(super) fn update_notifications_setting(&self) {
            let mut setting = self.rule_notifications_setting.get();
            if setting == NotificationsRoomSetting::Global && self.network_muted.get() {
                setting = NotificationsRoomSetting::Mute;
            }
            if self.notifications_setting.get() == setting {
                return;
            }

            self.notifications_setting.set(setting);
            self.obj().notify_notifications_setting();
        }

        /// Set an ongoing verification in this room.
        fn set_verification(&self, verification: Option<IdentityVerification>) {
            if self.verification.obj().is_some() && verification.is_some() {
                // Just keep the same verification until it is dropped. Then we will look if
                // there is an ongoing verification in the room.
                return;
            }

            self.verification.disconnect_signals();

            let verification = verification.or_else(|| {
                // Look if there is an ongoing verification to replace it with.
                let room_id = self.matrix_room().room_id();
                self.session
                    .upgrade()
                    .map(|s| s.verification_list())
                    .and_then(|list| list.ongoing_room_verification(room_id))
            });

            if let Some(verification) = &verification {
                let state_handler = verification.connect_is_finished_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.set_verification(None);
                    }
                ));

                let dismiss_handler = verification.connect_dismiss(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.set_verification(None);
                    }
                ));

                self.verification
                    .set(verification, vec![state_handler, dismiss_handler]);
            }

            self.obj().notify_verification();
        }

        /// Handle changes in the ambiguity of members display names.
        pub(super) fn handle_ambiguity_changes<'a>(
            &self,
            changes: impl Iterator<Item = &'a AmbiguityChange>,
        ) {
            // Use a set to make sure we update members only once.
            let user_ids = changes
                .flat_map(AmbiguityChange::user_ids)
                .collect::<HashSet<_>>();

            if let Some(members) = self.members.upgrade() {
                for user_id in user_ids {
                    members.update_member(user_id.to_owned());
                }
            } else {
                let own_member = self.own_member();
                let own_user_id = own_member.user_id();

                if user_ids.contains(&**own_user_id) {
                    own_member.update();
                }
            }
        }

        /// Watch the send queue to try to handle its errors, and to show the
        /// progress of the uploads on the dock icon.
        fn watch_send_queue(&self) {
            let Some(session) = self.session.upgrade() else {
                return;
            };
            let session_id = session.session_id().to_owned();
            let matrix_room = self.matrix_room().clone();

            let room_weak = glib::SendWeakRef::from(self.obj().downgrade());
            spawn_tokio!(async move {
                let send_queue = matrix_room.send_queue();
                let (echoes, mut subscriber) = match send_queue.subscribe().await {
                    Ok((echoes, subscriber)) => (echoes, BroadcastStream::new(subscriber)),
                    Err(error) => {
                        warn!("Failed to listen to room send queue: {error}");
                        return;
                    }
                };

                let mut uploads = RoomUploads::default();
                uploads.sync(&echoes);
                let mut running_uploads = Vec::new();

                while let Some(update) = subscriber.next().await {
                    if let Ok(update) = &update {
                        uploads.update(update);
                    } else if let Ok((echoes, _)) = send_queue.subscribe().await {
                        // We missed some updates, start again from the content of the queue.
                        uploads.sync(&echoes);
                    }

                    let running = uploads.running();
                    if running != running_uploads {
                        running_uploads.clone_from(&running);
                        let session_id = session_id.clone();
                        let room_id = matrix_room.room_id().to_owned();
                        glib::MainContext::default().spawn(async move {
                            Application::default().launcher_entry().set_uploads(
                                &session_id,
                                &room_id,
                                running,
                            );
                        });
                    }

                    let Ok(RoomSendQueueUpdate::SendError {
                        error,
                        is_recoverable: true,
                        ..
                    }) = update
                    else {
                        continue;
                    };

                    let room_weak = room_weak.clone();
                    let ctx = glib::MainContext::default();
                    ctx.spawn(async move {
                        spawn!(async move {
                            let Some(obj) = room_weak.upgrade() else {
                                return;
                            };
                            let Some(session) = obj.session() else {
                                return;
                            };

                            if session.is_offline() {
                                // The queue will be restarted when the session is back
                                // online.
                                return;
                            }

                            let duration = match error.client_api_error_kind() {
                                Some(ErrorKind::LimitExceeded(LimitExceededErrorData {
                                    retry_after: Some(retry_after),
                                    ..
                                })) => match retry_after {
                                    RetryAfter::Delay(duration) => Some(*duration),
                                    RetryAfter::DateTime(time) => {
                                        time.duration_since(SystemTime::now()).ok()
                                    }
                                },
                                _ => None,
                            };
                            let retry_after = duration
                                .and_then(|d| d.as_secs().try_into().ok())
                                .unwrap_or(DEFAULT_RETRY_AFTER);

                            glib::timeout_add_seconds_local_once(retry_after, move || {
                                let matrix_room = obj.matrix_room().clone();
                                // Getting a room's send queue requires a tokio executor.
                                spawn_tokio!(async move {
                                    matrix_room.send_queue().set_enabled(true);
                                });
                            });
                        });
                    });
                }
            });
        }

        /// Change the category of this room.
        ///
        /// This makes the necessary to propagate the category to the
        /// homeserver.
        ///
        /// This can be used to trigger actions like join or leave, as well as
        /// changing the category in the sidebar.
        ///
        /// Note that rooms cannot change category once they are upgraded.
        pub(super) async fn change_category(
            &self,
            category: TargetRoomCategory,
        ) -> MatrixResult<()> {
            let previous_category = self.category.get();

            if previous_category == category {
                return Ok(());
            }

            if previous_category == RoomCategory::Outdated {
                warn!("Cannot change the category of an upgraded room");
                return Ok(());
            }

            self.set_category(category.into());

            let matrix_room = self.matrix_room().clone();
            let had_inbox_done = self.inbox_done_at.get() > 0;
            let unarchive_inbox = previous_category == RoomCategory::LowPriority || had_inbox_done;
            let was_marked_unread = self.is_marked_unread.get();
            let now_ms = glib::real_time() / 1000;
            let handle = spawn_tokio!(async move {
                apply_room_category(
                    &matrix_room,
                    category,
                    unarchive_inbox,
                    was_marked_unread,
                    now_ms,
                )
                .await
            });

            match handle.await.expect("task was not aborted") {
                Ok(uses_inbox_state) => {
                    if uses_inbox_state {
                        if category == TargetRoomCategory::LowPriority {
                            let latest =
                                i64::try_from(self.latest_activity.get()).unwrap_or(i64::MAX);
                            self.inbox_done_at.set(now_ms.max(latest).max(1));
                        } else if unarchive_inbox {
                            self.inbox_done_at.set(0);
                        }
                    }
                    if category == TargetRoomCategory::Normal && self.is_bridge_bot_chat() {
                        self.set_category(RoomCategory::Bridges);
                    }
                    Ok(())
                }
                Err(error) => {
                    error!("Could not set the room category: {error}");

                    // Reset the category
                    Box::pin(self.update_category()).await;

                    Err(error)
                }
            }
        }
    }
}

glib::wrapper! {
    /// GObject representation of a Matrix room.
    ///
    /// Handles populating the Timeline.
    pub struct Room(ObjectSubclass<imp::Room>) @extends PillSource;
}

impl Room {
    /// Create a new `Room` for the given session, with the given room API.
    pub fn new(session: &Session, matrix_room: MatrixRoom, metainfo: Option<RoomMetainfo>) -> Self {
        let this = glib::Object::builder::<Self>()
            .property("session", session)
            .build();

        this.imp().init(matrix_room, metainfo);
        this
    }

    /// The room API of the SDK.
    pub(crate) fn matrix_room(&self) -> &MatrixRoom {
        self.imp().matrix_room()
    }

    /// Get the live timeline, creating it on first use when lazy timelines
    /// are enabled, and wait until its SDK timeline is ready.
    pub(crate) async fn live_timeline_for_use(&self) -> Result<Timeline, ()> {
        self.live_timeline_for_use_with_lazy(lazy_timelines_opt_in())
            .await
    }

    async fn live_timeline_for_use_with_lazy(&self, lazy_timelines: bool) -> Result<Timeline, ()> {
        if !lazy_timelines {
            return Ok(self.live_timeline());
        }

        let timeline = self.imp().get_or_init_live_timeline(lazy_timelines);
        if timeline.wait_until_matrix_timeline_ready().await.is_err() {
            error!(
                "Could not initialize the live timeline of room {}",
                self.human_readable_id()
            );
            self.imp().clear_live_timeline_if_current(&timeline);
            return Err(());
        }

        Ok(timeline)
    }

    /// The live timeline, if it has already been created.
    pub(crate) fn live_timeline_if_initialized(&self) -> Option<Timeline> {
        self.imp().live_timeline_if_initialized()
    }

    /// Get the live timeline, creating it if needed without waiting for it to
    /// finish initializing.
    pub(crate) fn live_timeline_or_init(&self) -> Timeline {
        self.imp()
            .get_or_init_live_timeline(lazy_timelines_opt_in())
    }

    /// Whether a call started here would reach anyone: nobody on a bridged
    /// network hears one.
    pub(crate) fn call_reaches_anyone(&self) -> bool {
        let beeper_account = self.session().is_some_and(|session| {
            session
                .client()
                .homeserver()
                .host_str()
                .is_some_and(mandelbrot_bridges::beeper::is_beeper_server_host)
        });
        mandelbrot_bridges::gate::call_reaches_anyone(
            self.is_bridged(),
            self.is_direct() || self.direct_member().is_some(),
            beeper_account,
        )
    }

    /// The ID of this room.
    pub(crate) fn room_id(&self) -> &RoomId {
        self.imp().room_id()
    }

    /// Get a human-readable ID for this `Room`.
    ///
    /// This shows the display name and room ID to identify the room easily in
    /// logs.
    pub fn human_readable_id(&self) -> String {
        format!("{} ({})", self.display_name(), self.room_id())
    }

    /// The rules for the version of this room.
    pub(crate) fn rules(&self) -> RoomVersionRules {
        self.imp().rules()
    }

    /// Whether this room is joined.
    pub(crate) fn is_joined(&self) -> bool {
        self.own_member().membership() == Membership::Join
    }

    /// The ID of the predecessor of this room, if this room is an upgrade to a
    /// previous room.
    pub(crate) fn predecessor_id(&self) -> Option<&OwnedRoomId> {
        self.imp().predecessor_id.get()
    }

    /// The ID of the successor of this Room, if this room was upgraded.
    pub(crate) fn successor_id(&self) -> Option<&OwnedRoomId> {
        self.imp().successor_id.get()
    }

    /// The `matrix.to` URI representation for this room.
    pub(crate) async fn matrix_to_uri(&self) -> MatrixToUri {
        let matrix_room = self.matrix_room().clone();

        let handle = spawn_tokio!(async move { matrix_room.matrix_to_permalink().await });
        match handle.await.expect("task was not aborted") {
            Ok(permalink) => {
                return permalink;
            }
            Err(error) => {
                error!("Could not get room event permalink: {error}");
            }
        }

        // Fallback to using just the room ID, without routing.
        self.room_id().matrix_to_uri()
    }

    /// The `matrix.to` URI representation for the given event in this room.
    pub(crate) async fn matrix_to_event_uri(&self, event_id: OwnedEventId) -> MatrixToUri {
        let matrix_room = self.matrix_room().clone();

        let event_id_clone = event_id.clone();
        let handle =
            spawn_tokio!(
                async move { matrix_room.matrix_to_event_permalink(event_id_clone).await }
            );
        match handle.await.expect("task was not aborted") {
            Ok(permalink) => {
                return permalink;
            }
            Err(error) => {
                error!("Could not get room event permalink: {error}");
            }
        }

        // Fallback to using just the room ID, without routing.
        self.room_id().matrix_to_event_uri(event_id)
    }

    /// Constructs an `AtRoom` for this room.
    pub(crate) fn at_room(&self) -> AtRoom {
        AtRoom::new(self)
    }

    /// Get or create the list of members of this room.
    ///
    /// This creates the [`MemberList`] if no strong reference to it exists.
    pub(crate) fn get_or_create_members(&self) -> MemberList {
        let members = &self.imp().members;
        if let Some(list) = members.upgrade() {
            list
        } else {
            let list = MemberList::new(self);
            members.set(Some(&list));
            self.notify_members();
            list
        }
    }

    /// Change the category of this room.
    ///
    /// This makes the necessary to propagate the category to the homeserver.
    ///
    /// This can be used to trigger actions like join or leave, as well as
    /// changing the category in the sidebar.
    ///
    /// Note that rooms cannot change category once they are upgraded.
    pub(crate) async fn change_category(&self, category: TargetRoomCategory) -> MatrixResult<()> {
        self.imp().change_category(category).await
    }

    /// Toggle the `key` reaction on the given related event in this room.
    pub(crate) async fn toggle_reaction(&self, key: String, event: &Event) -> Result<(), ()> {
        // Use the timeline of the event, so that reactions also work on
        // events that are only in a thread timeline.
        let matrix_timeline = event.timeline().matrix_timeline();
        let identifier = event.identifier();

        let handle =
            spawn_tokio!(async move { matrix_timeline.toggle_reaction(&identifier, &key).await });

        if let Err(error) = handle.await.expect("task was not aborted") {
            error!("Could not toggle reaction: {error}");
            return Err(());
        }

        Ok(())
    }

    /// Mark everything in this room as read, as asked by the user: send the
    /// read receipt, move the fully-read marker and remove its notifications.
    pub(crate) async fn mark_as_read(&self) {
        self.release_read_markers();
        // Both receipts are sent before the marker can be moved backward.
        let _guard = self.imp().read_markers_lock.read().await;

        if let Some(session) = self.session() {
            session.notifications().withdraw_marked_read(self.room_id());
        }

        self.send_receipt(ApiReceiptType::Read, ReceiptPosition::End)
            .await;
        self.send_receipt(ApiReceiptType::FullyRead, ReceiptPosition::End)
            .await;
    }

    /// Send the given receipt.
    ///
    /// This will also unmark the room as unread.
    async fn send_receipt(&self, receipt_type: ApiReceiptType, position: ReceiptPosition) {
        let Some(session) = self.session() else {
            return;
        };
        let send_public_receipt = session.settings().public_read_receipts_enabled();

        let receipt_type = match receipt_type {
            ApiReceiptType::Read if !send_public_receipt => ApiReceiptType::ReadPrivate,
            t => t,
        };

        let Ok(timeline) = self.live_timeline_for_use().await else {
            return;
        };
        let matrix_timeline = timeline.matrix_timeline();
        let handle = spawn_tokio!(async move {
            match position {
                ReceiptPosition::End => matrix_timeline.mark_as_read(receipt_type).await,
                ReceiptPosition::Event(event_id) => {
                    matrix_timeline
                        .send_single_receipt(receipt_type, event_id)
                        .await
                }
            }
        });

        if let Err(error) = handle.await.expect("task was not aborted") {
            error!("Could not send read receipt: {error}");
        }
    }

    /// Whether the user follows the thread with the given root.
    ///
    /// Returns `None` if the homeserver does not support thread subscriptions
    /// (MSC4306) or the request failed.
    pub(crate) async fn is_thread_followed(&self, thread_root: OwnedEventId) -> Option<bool> {
        let matrix_room = self.matrix_room().clone();
        let handle = spawn_tokio!(async move {
            if !matrix_room.client().enabled_thread_subscriptions().await? {
                return Ok(None);
            }

            matrix_room
                .load_or_fetch_thread_subscription(&thread_root)
                .await
                .map(|sub| Some(sub.is_some()))
        });

        match handle.await.expect("task was not aborted") {
            Ok(followed) => followed,
            Err(error) => {
                warn!("Could not get thread subscription: {error}");
                None
            }
        }
    }

    /// Follow or unfollow the thread with the given root.
    pub(crate) async fn set_thread_followed(
        &self,
        thread_root: OwnedEventId,
        follow: bool,
    ) -> Result<(), ()> {
        let matrix_room = self.matrix_room().clone();
        let handle = spawn_tokio!(async move {
            if follow {
                matrix_room.subscribe_thread(thread_root, None).await
            } else {
                matrix_room.unsubscribe_thread(thread_root).await
            }
        });

        handle
            .await
            .expect("task was not aborted")
            .map_err(|error| {
                error!("Could not change thread subscription: {error}");
            })
    }

    /// Whether the event with the given ID is pinned in this room.
    pub(crate) fn is_pinned(&self, event_id: &EventId) -> bool {
        self.imp()
            .pinned_event_ids
            .borrow()
            .iter()
            .any(|id| id == event_id)
    }

    /// Whether our own user is allowed to change the pinned events of this
    /// room.
    pub(crate) fn can_pin(&self) -> bool {
        self.permissions()
            .is_allowed_to(PowerLevelAction::SendState(
                StateEventType::RoomPinnedEvents,
            ))
    }

    /// Pin or unpin the event with the given ID.
    pub(crate) async fn set_pinned(&self, event_id: OwnedEventId, pinned: bool) -> Result<(), ()> {
        let matrix_room = self.matrix_room().clone();
        let lock = self.imp().pinned_events_lock.clone();
        let handle = spawn_tokio!(async move {
            let _guard = lock.lock().await;

            // Change the list that the homeserver has now: the one we got from
            // sync might miss the latest change, and sending it would undo it.
            let mut event_ids = matrix_room.load_pinned_events().await?.unwrap_or_default();
            if event_ids.contains(&event_id) == pinned {
                return Ok(());
            }

            if pinned {
                event_ids.push(event_id);
            } else {
                event_ids.retain(|id| *id != event_id);
            }

            matrix_room
                .send_state_event(RoomPinnedEventsEventContent::new(event_ids))
                .await
                .map(|_| ())
        });

        handle
            .await
            .expect("task was not aborted")
            .map_err(|error: matrix_sdk::Error| {
                error!("Could not change pinned events: {error}");
            })
    }

    /// Connect to the signal emitted when the pinned events changed.
    pub(crate) fn connect_pinned_events_changed<F: Fn(&Self) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_closure(
            "pinned-events-changed",
            true,
            closure_local!(move |obj: Self| {
                f(&obj);
            }),
        )
    }

    /// Send a threaded read receipt for the given thread timeline.
    ///
    /// The thread of the receipt is inferred by the SDK from the timeline's
    /// focus, so only the thread is marked as read.
    pub(crate) async fn send_thread_receipt(
        &self,
        thread_timeline: &Timeline,
        event_id: OwnedEventId,
    ) {
        let Some(session) = self.session() else {
            return;
        };
        let receipt_type = if session.settings().public_read_receipts_enabled() {
            ApiReceiptType::Read
        } else {
            ApiReceiptType::ReadPrivate
        };

        let matrix_timeline = thread_timeline.matrix_timeline();
        let handle = spawn_tokio!(async move {
            matrix_timeline
                .send_single_receipt(receipt_type, event_id)
                .await
        });

        if let Err(error) = handle.await.expect("task was not aborted") {
            error!("Could not send thread read receipt: {error}");
        }
    }

    /// Mark the room as unread.
    pub(crate) async fn mark_as_unread(&self) {
        let matrix_room = self.matrix_room().clone();
        let handle = spawn_tokio!(async move { matrix_room.set_unread_flag(true).await });

        if let Err(error) = handle.await.expect("task was not aborted") {
            error!("Could not mark room as unread: {error}");
        }
    }

    /// Send a typing notification for this room, with the given typing state.
    pub(crate) fn send_typing_notification(&self, is_typing: bool) {
        self.imp().send_typing_notification(is_typing);
    }

    /// Redact the given events in this room because of the given reason.
    ///
    /// Returns `Ok(())` if all the redactions are successful, otherwise
    /// returns the list of events that could not be redacted.
    pub(crate) async fn redact<'a>(
        &self,
        events: &'a [OwnedEventId],
        reason: Option<String>,
    ) -> Result<(), Vec<&'a EventId>> {
        let matrix_room = self.matrix_room();
        if matrix_room.state() != RoomState::Joined {
            return Ok(());
        }

        let events_clone = events.to_owned();
        let matrix_room = matrix_room.clone();
        let handle = spawn_tokio!(async move {
            let mut failed_redactions = Vec::new();

            for (i, event_id) in events_clone.iter().enumerate() {
                match matrix_room.redact(event_id, reason.as_deref(), None).await {
                    Ok(_) => {}
                    Err(error) => {
                        error!("Could not redact event with ID {event_id}: {error}");
                        failed_redactions.push(i);
                    }
                }
            }

            failed_redactions
        });

        let failed_redactions = handle.await.expect("task was not aborted");
        let failed_redactions = failed_redactions
            .into_iter()
            .map(|i| &*events[i])
            .collect::<Vec<_>>();

        if failed_redactions.is_empty() {
            Ok(())
        } else {
            Err(failed_redactions)
        }
    }

    /// Report the given events in this room.
    ///
    /// The events are a list of `(event_id, reason)` tuples.
    ///
    /// Returns `Ok(())` if all the reports are sent successfully, otherwise
    /// returns the list of event IDs that could not be reported.
    pub(crate) async fn report_events<'a>(
        &self,
        events: &'a [(OwnedEventId, Option<String>)],
    ) -> Result<(), Vec<&'a EventId>> {
        let events_clone = events.to_owned();
        let matrix_room = self.matrix_room().clone();
        let handle = spawn_tokio!(async move {
            let futures = events_clone
                .into_iter()
                .map(|(event_id, reason)| matrix_room.report_content(event_id, reason));
            futures_util::future::join_all(futures).await
        });

        let mut failed = Vec::new();
        for (index, result) in handle
            .await
            .expect("task was not aborted")
            .iter()
            .enumerate()
        {
            match result {
                Ok(_) => {}
                Err(error) => {
                    error!(
                        "Could not report content with event ID {}: {error}",
                        events[index].0,
                    );
                    failed.push(&*events[index].0);
                }
            }
        }

        if failed.is_empty() {
            Ok(())
        } else {
            Err(failed)
        }
    }

    /// Invite the given users to this room.
    ///
    /// Returns `Ok(())` if all the invites are sent successfully, otherwise
    /// returns the list of users who could not be invited.
    pub(crate) async fn invite<'a>(
        &self,
        user_ids: &'a [OwnedUserId],
    ) -> Result<(), Vec<&'a UserId>> {
        let matrix_room = self.matrix_room();
        if matrix_room.state() != RoomState::Joined {
            error!("Can’t invite users, because this room isn’t a joined room");
            return Ok(());
        }

        let user_ids_clone = user_ids.to_owned();
        let matrix_room = matrix_room.clone();
        let handle = spawn_tokio!(async move {
            let invitations = user_ids_clone
                .iter()
                .map(|user_id| matrix_room.invite_user_by_id(user_id));
            futures_util::future::join_all(invitations).await
        });

        let mut failed_invites = Vec::new();
        for (index, result) in handle
            .await
            .expect("task was not aborted")
            .iter()
            .enumerate()
        {
            match result {
                Ok(()) => {}
                Err(error) => {
                    error!("Could not invite user with ID {}: {error}", user_ids[index],);
                    failed_invites.push(&*user_ids[index]);
                }
            }
        }

        if failed_invites.is_empty() {
            Ok(())
        } else {
            Err(failed_invites)
        }
    }

    /// Enable encryption for this room.
    pub(crate) async fn enable_encryption(&self) -> Result<(), ()> {
        if self.is_encrypted() {
            // Nothing to do.
            return Ok(());
        }

        let matrix_room = self.matrix_room().clone();
        let handle = spawn_tokio!(async move { matrix_room.enable_encryption().await });

        match handle.await.expect("task was not aborted") {
            Ok(()) => Ok(()),
            Err(error) => {
                error!("Could not enable room encryption: {error}");
                Err(())
            }
        }
    }

    /// Forget a room that is left.
    pub(crate) async fn forget(&self) -> MatrixResult<()> {
        if self.category() != RoomCategory::Left {
            warn!("Cannot forget a room that is not left");
            return Ok(());
        }

        let matrix_room = self.matrix_room().clone();
        let handle = spawn_tokio!(async move { matrix_room.forget().await });

        match handle.await.expect("task was not aborted") {
            Ok(()) => {
                self.emit_by_name::<()>("room-forgotten", &[]);
                Ok(())
            }
            Err(error) => {
                error!("Could not forget the room: {error}");
                Err(error)
            }
        }
    }

    /// Handle room member name ambiguity changes.
    pub(crate) fn handle_ambiguity_changes<'a>(
        &self,
        changes: impl Iterator<Item = &'a AmbiguityChange>,
    ) {
        self.imp().handle_ambiguity_changes(changes);
    }

    /// Update the latest activity of the room from the events in the event
    /// cache.
    pub(crate) async fn update_latest_activity(&self) {
        let matrix_room = self.matrix_room().clone();
        let handle =
            spawn_tokio!(async move { latest_activity::latest_activity(&matrix_room, None).await });

        if let Some(activity) = handle.await.expect("task was not aborted") {
            self.imp().raise_latest_activity(activity);
        }
    }

    /// Set the latest activity of the room, for tests that sort rooms.
    #[cfg(test)]
    pub(crate) fn set_latest_activity_for_tests(&self, latest_activity: u64) {
        self.imp().set_latest_activity(latest_activity);
    }

    /// Change the disappearing-message timer (`None` turns it off).
    pub(crate) async fn set_disappearing_timer_setting(
        &self,
        timer: Option<mandelbrot_bridges::room::DisappearingTimer>,
    ) -> Result<(), matrix_sdk::Error> {
        let content = mandelbrot_bridges::room::DisappearingTimer::state_content(timer.as_ref());
        let matrix_room = self.matrix_room().clone();
        let handle = spawn_tokio!(async move {
            matrix_room
                .send_state_event_raw(
                    mandelbrot_bridges::room::DISAPPEARING_TIMER_EVENT_TYPE,
                    "",
                    content,
                )
                .await
        });
        handle.await.expect("task was not aborted")?;
        self.imp().set_disappearing_timer(timer);
        Ok(())
    }

    /// Read what this room is bridged to from the room state, and wait for
    /// it.
    pub(crate) async fn load_bridge_info(&self) {
        self.imp().load_bridge_info().await;
    }

    /// Whether `user` is one of the users of this room's bridge: its bot or
    /// one of its ghosts. `false` in a room that isn't bridged.
    pub(crate) fn is_bridge_sender(&self, user: &UserId) -> bool {
        self.imp().is_bridge_sender(user)
    }

    /// Work out again whether this room is a direct chat, when the account's
    /// bridges changed: a bridge's word that a chat is one to one counts only
    /// from one of them.
    pub(crate) fn refresh_direct(&self) {
        let obj = self.clone();
        spawn!(async move { obj.imp().update_direct().await });
    }

    /// Reload what this room is bridged to from the room state.
    pub(crate) fn reload_bridge_info(&self) {
        let obj = self.clone();
        spawn!(async move {
            obj.imp().load_bridge_info().await;
        });
    }

    /// Reload the widgets of this room from the room state.
    pub(crate) fn reload_widgets(&self) {
        let obj = self.clone();
        spawn!(async move {
            obj.imp().load_widgets().await;
        });
    }

    /// What the bridged network supports in this room, if this is a bridged
    /// room whose bridge says. `None` means no known limits.
    pub(crate) fn bridge_features(&self) -> Option<mandelbrot_bridges::room::RoomFeatures> {
        self.imp().bridge_features()
    }

    /// The features of this room's bridge, when they may take away what the
    /// room's power levels give the user. `None` unless a bridge of the
    /// account sent them: any room's state can carry features.
    pub(crate) fn bridge_power_limits(&self) -> Option<mandelbrot_bridges::room::RoomFeatures> {
        self.imp().bridge_power_limits()
    }

    /// The latest bridge delivery status of `event_id`, if any.
    pub(crate) fn bridge_status(
        &self,
        event_id: &EventId,
    ) -> Option<mandelbrot_bridges::room::MessageSendStatus> {
        self.imp().bridge_status(event_id)
    }

    /// The avatar of a bridge's per-message profile named `name`.
    pub(crate) fn per_message_avatar(
        &self,
        name: &str,
        image: Option<mandelbrot_bridges::message::BridgedImage>,
    ) -> crate::components::AvatarData {
        self.imp().per_message_avatar(name, image)
    }

    /// Remember what a bridge's event says about another event.
    pub(crate) fn add_bridge_annotation(&self, annotation: BridgeAnnotation) {
        self.imp().add_bridge_annotation(annotation);
    }

    /// The transcript a bridge sent for the voice message `event_id`.
    pub(crate) fn transcript(&self, event_id: &EventId) -> Option<String> {
        self.imp().transcript(event_id)
    }

    /// The views left of the view-once media `event_id`, if known.
    pub(crate) fn view_once_remaining(&self, event_id: &EventId) -> Option<u32> {
        self.imp().view_once_remaining(event_id)
    }

    /// Whether the view-once media `event_id` was opened in this session.
    pub(crate) fn is_view_once_open(&self, event_id: &EventId) -> bool {
        self.imp().is_view_once_open(event_id)
    }

    /// Whether a request about `event_id` is waiting for the bridge.
    pub(crate) fn is_bridge_request_pending(&self, event_id: &EventId) -> bool {
        self.imp().is_bridge_request_pending(event_id)
    }

    /// Ask this room's bridge to act on the message `event_id`. Returns a
    /// message for the user on failure.
    pub(crate) async fn send_bridge_media_request(
        &self,
        event_id: OwnedEventId,
        request: BridgeMediaRequest,
    ) -> Result<(), String> {
        self.imp()
            .send_bridge_media_request(event_id, request)
            .await
    }

    /// Whether the bridged network has no older messages to give for this
    /// chat, or can't give them on request.
    pub(crate) fn network_history_done(&self) -> bool {
        self.imp().network_history_done.get()
    }

    /// Remember that the bridged network has no more history to give.
    pub(crate) fn set_network_history_done(&self) {
        self.imp().network_history_done.set(true);
    }

    /// Recompute the category, e.g. once the session's bridges are known.
    pub(crate) fn refresh_category(&self) {
        let obj = self.clone();
        spawn!(async move { obj.imp().update_category().await });
    }

    /// Update the successor of this room.
    pub(crate) fn update_successor(&self) {
        self.imp().update_successor();
    }

    /// Connect to the signal emitted when the room was forgotten.
    pub(crate) fn connect_room_forgotten<F: Fn(&Self) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_closure(
            "room-forgotten",
            true,
            closure_local!(move |obj: Self| {
                f(&obj);
            }),
        )
    }
}

/// Supported values for the history visibility.
#[derive(Debug, Default, Hash, Eq, PartialEq, Clone, Copy, glib::Enum)]
#[enum_type(name = "HistoryVisibilityValue")]
pub enum HistoryVisibilityValue {
    /// Anyone can read.
    WorldReadable,
    /// Members, since this was selected.
    #[default]
    Shared,
    /// Members, since they were invited.
    Invited,
    /// Members, since they joined.
    Joined,
    /// Unsupported value.
    Unsupported,
}

impl From<HistoryVisibility> for HistoryVisibilityValue {
    fn from(value: HistoryVisibility) -> Self {
        match value {
            HistoryVisibility::Invited => Self::Invited,
            HistoryVisibility::Joined => Self::Joined,
            HistoryVisibility::Shared => Self::Shared,
            HistoryVisibility::WorldReadable => Self::WorldReadable,
            _ => Self::Unsupported,
        }
    }
}

impl From<HistoryVisibilityValue> for HistoryVisibility {
    fn from(value: HistoryVisibilityValue) -> Self {
        match value {
            HistoryVisibilityValue::Invited => Self::Invited,
            HistoryVisibilityValue::Joined => Self::Joined,
            HistoryVisibilityValue::Shared => Self::Shared,
            HistoryVisibilityValue::WorldReadable => Self::WorldReadable,
            HistoryVisibilityValue::Unsupported => unimplemented!(),
        }
    }
}

/// The position of the receipt to send.
#[derive(Debug, Clone)]
pub(crate) enum ReceiptPosition {
    /// We are at the end of the timeline (bottom of the view).
    End,
    /// We are at the event with the given ID.
    Event(OwnedEventId),
}

/// Helper type to extract the current and previous memberships from a raw
/// `m.room.member` event.
#[derive(Deserialize)]
struct RoomMemberMembershipEvent {
    content: RoomMemberMembershipContent,
    unsigned: Option<RoomMemberMembershipUnsigned>,
}

/// Helper type to extract the membership of the `unsigned` object of an
/// `m.room.member` event.
#[derive(Deserialize)]
struct RoomMemberMembershipUnsigned {
    replaces_state: Option<OwnedEventId>,
    prev_content: Option<RoomMemberMembershipContent>,
}

/// Helper type to extract the membership of the `content` object of an
/// `m.room.member` event.
#[derive(Deserialize)]
struct RoomMemberMembershipContent {
    membership: MembershipState,
}

/// Propagate a room category change to the homeserver, using Beeper's
/// `inbox_state` when `/versions` advertises `com.beeper.inbox_state` and
/// falling back to `m.lowpriority` otherwise. Returns whether `inbox_state`
/// was used.
async fn apply_room_category(
    matrix_room: &MatrixRoom,
    category: TargetRoomCategory,
    unarchive_inbox: bool,
    was_marked_unread: bool,
    now_ms: i64,
) -> MatrixResult<bool> {
    let room_state = matrix_room.state();
    let client = matrix_room.client();
    let uses_inbox_state = matches!(
        category,
        TargetRoomCategory::Favorite | TargetRoomCategory::Normal | TargetRoomCategory::LowPriority
    ) && supports_beeper_inbox_state(&client).await;

    if uses_inbox_state
        && unarchive_inbox
        && matches!(
            category,
            TargetRoomCategory::Favorite | TargetRoomCategory::Normal
        )
    {
        set_beeper_inbox_state(
            matrix_room,
            mandelbrot_bridges::beeper::InboxStateUpdate {
                done: Some(false),
                marked_unread: None,
                now_ms,
            },
        )
        .await?;
    }

    match category {
        TargetRoomCategory::Favorite => {
            if !matrix_room.is_favourite() {
                // This method handles removing the low priority tag.
                matrix_room.set_is_favourite(true, None).await?;
            } else if matrix_room.is_low_priority() {
                matrix_room.set_is_low_priority(false, None).await?;
            }
        }
        TargetRoomCategory::Normal => {
            if matrix_room.is_favourite() {
                matrix_room.set_is_favourite(false, None).await?;
            }
            if matrix_room.is_low_priority() {
                matrix_room.set_is_low_priority(false, None).await?;
            }
        }
        TargetRoomCategory::LowPriority => {
            if uses_inbox_state {
                set_beeper_inbox_state(
                    matrix_room,
                    mandelbrot_bridges::beeper::InboxStateUpdate {
                        done: Some(true),
                        marked_unread: was_marked_unread.then_some(false),
                        now_ms,
                    },
                )
                .await?;
                if matrix_room.is_favourite() {
                    matrix_room.set_is_favourite(false, None).await?;
                }
            } else if !matrix_room.is_low_priority() {
                // This method handles removing the favourite tag.
                matrix_room.set_is_low_priority(true, None).await?;
            } else if matrix_room.is_favourite() {
                matrix_room.set_is_favourite(false, None).await?;
            }
        }
        TargetRoomCategory::Left => {
            if matches!(
                room_state,
                RoomState::Knocked | RoomState::Invited | RoomState::Joined
            ) {
                matrix_room.leave().await?;
            }
            return Ok(false);
        }
    }

    if matches!(room_state, RoomState::Invited | RoomState::Left) {
        matrix_room.join().await?;
    }

    Ok(uses_inbox_state)
}

/// Whether the signed-in homeserver advertises `com.beeper.inbox_state` in
/// `/versions`.
async fn supports_beeper_inbox_state(client: &matrix_sdk::Client) -> bool {
    let feature = FeatureFlag::from(mandelbrot_bridges::beeper::INBOX_STATE_FEATURE);
    match client.unstable_features().await {
        Ok(features) => features.contains(&feature),
        Err(error) => {
            warn!("Could not check server unstable features for Beeper inbox state: {error}");
            false
        }
    }
}

/// Update the room's Beeper inbox state (`done` / `marked_unread`).
async fn set_beeper_inbox_state(
    matrix_room: &MatrixRoom,
    update: mandelbrot_bridges::beeper::InboxStateUpdate,
) -> MatrixResult<()> {
    let client = matrix_room.client();
    let (Some(access_token), Some(user_id)) = (client.access_token(), client.user_id()) else {
        return Err(matrix_sdk::Error::AuthenticationRequired);
    };
    let homeserver = client.homeserver();
    mandelbrot_bridges::beeper::set_inbox_state(
        &mandelbrot_bridges::provisioning::http_client(),
        &homeserver,
        user_id.as_str(),
        matrix_room.room_id().as_str(),
        &access_token,
        update,
    )
    .await
    .map_err(|error| matrix_sdk::Error::UnknownError(Box::new(error)))
}

/// What is known about the other member of a direct chat, to tell whether
/// they are a bridge bot.
#[derive(Debug, Clone, Copy)]
struct DirectMemberBotInfo {
    /// The member is a configured bridge's bot.
    is_known_bridge: bool,
    /// The member's profile can be believed: they are a user one of the
    /// account's bridges speaks as, or they are on the session user's own
    /// homeserver.
    is_profile_trusted: bool,
    /// The member's profile marks it as a bot (`is_bridge_bot` or
    /// `is_network_bot`).
    has_bot_profile_flag: bool,
}

/// Whether a chat is a bridge bot management chat.
fn is_bridge_bot_dm(is_management_room: bool, member: Option<DirectMemberBotInfo>) -> bool {
    is_management_room
        || member.is_some_and(|member| {
            member.is_known_bridge || (member.has_bot_profile_flag && member.is_profile_trusted)
        })
}

#[cfg(test)]
mod bridge_bot_tests {
    use super::*;

    fn member(known: bool, trusted: bool, flag: bool) -> DirectMemberBotInfo {
        DirectMemberBotInfo {
            is_known_bridge: known,
            is_profile_trusted: trusted,
            has_bot_profile_flag: flag,
        }
    }

    #[test]
    fn profile_flag_from_trusted_user_is_a_bot_chat() {
        assert!(is_bridge_bot_dm(false, Some(member(false, true, true))));
    }

    #[test]
    fn profile_flag_from_untrusted_user_is_a_person() {
        assert!(!is_bridge_bot_dm(false, Some(member(false, false, true))));
    }

    #[test]
    fn no_flag_is_a_person() {
        assert!(!is_bridge_bot_dm(false, Some(member(false, true, false))));
        assert!(!is_bridge_bot_dm(false, None));
    }

    #[test]
    fn known_bridge_and_management_room_are_bot_chats() {
        assert!(is_bridge_bot_dm(false, Some(member(true, false, false))));
        assert!(is_bridge_bot_dm(true, None));
    }
}

#[cfg(test)]
mod lazy_timeline_tests {
    use gtk::subclass::prelude::*;
    use ruma::event_id;

    use super::Timeline;
    use crate::{
        session::pinned_events_tests::{Server, session_and_room},
        utils::LoadingState,
    };

    #[gtk::test]
    async fn composer_timeline_initializes_an_uninitialized_live_timeline() {
        let server = Server::default();
        let (_session, room) = session_and_room(&server).await;
        room.imp().remove_live_timeline_for_tests();

        let focused = Timeline::focused_on(&room, event_id!("$focused"));
        let composer = focused.composer_timeline();

        assert_eq!(
            room.live_timeline_if_initialized().as_ref(),
            Some(&composer)
        );
    }

    #[gtk::test]
    async fn timeline_waiter_resolves_after_sdk_timeline_initialization() {
        let server = Server::default();
        let (_session, room) = session_and_room(&server).await;
        room.imp().remove_live_timeline_for_tests();
        let timeline = Timeline::new(&room, true);

        assert_eq!(timeline.wait_until_ready_for_use().await, Ok(()));
        assert!(timeline.is_matrix_timeline_ready());
        timeline.set_state_for_tests(LoadingState::Loading);
        assert!(timeline.is_matrix_timeline_ready());
        assert!(mandelbrot_core::use_timeline_read_state(
            true,
            timeline.is_matrix_timeline_ready()
        ));
        timeline.set_state_for_tests(LoadingState::Error);
        assert!(timeline.is_matrix_timeline_ready());
        assert!(mandelbrot_core::use_timeline_read_state(
            true,
            timeline.is_matrix_timeline_ready()
        ));
    }

    #[gtk::test]
    async fn lazy_room_startup_defers_timeline_and_preload_until_use() {
        let server = Server::default();
        let (_session, room) = session_and_room(&server).await;
        room.imp().remove_live_timeline_for_tests();

        room.imp().init_live_timeline_if_eager(true);
        room.imp().set_preload_if_eager(true, true);
        assert!(room.live_timeline_if_initialized().is_none());

        let timeline = room.live_timeline_for_use_with_lazy(true).await.unwrap();
        assert!(timeline.is_matrix_timeline_ready());
        assert_eq!(
            room.live_timeline_if_initialized().as_ref(),
            Some(&timeline)
        );
    }

    #[gtk::test]
    async fn failed_lazy_timeline_is_retried_on_next_use() {
        let server = Server::default();
        let (_session, room) = session_and_room(&server).await;
        room.imp().remove_live_timeline_for_tests();
        let failed_timeline = Timeline::new(&room, false);
        room.imp()
            .set_live_timeline_for_tests(failed_timeline.clone());

        assert!(room.live_timeline_for_use_with_lazy(true).await.is_err());
        assert!(room.live_timeline_if_initialized().is_none());

        let retried_timeline = room.live_timeline_for_use_with_lazy(true).await.unwrap();
        assert_ne!(retried_timeline, failed_timeline);
        assert!(retried_timeline.is_matrix_timeline_ready());
    }

    #[gtk::test]
    async fn failed_live_timeline_initialization_is_retried_on_open() {
        let server = Server::default();
        let (_session, room) = session_and_room(&server).await;
        room.imp().remove_live_timeline_for_tests();
        let failed_timeline = Timeline::new(&room, true);
        room.imp()
            .set_live_timeline_for_tests(failed_timeline.clone());
        failed_timeline.fail_matrix_timeline_initialization_for_tests();

        let retried_timeline = room.live_timeline_or_init();

        assert_ne!(retried_timeline, failed_timeline);
    }

    #[gtk::test]
    async fn read_trigger_uses_room_info_until_lazy_timeline_is_ready() {
        let server = Server::default();
        let (_session, room) = session_and_room(&server).await;
        room.imp().remove_live_timeline_for_tests();

        let timeline = Timeline::new(&room, true);
        assert!(!timeline.is_matrix_timeline_ready());
        room.imp().set_live_timeline_for_tests(timeline);
        room.imp().set_is_read_for_tests(false);

        room.imp().handle_read_change_trigger_with_lazy(true).await;

        assert!(room.is_read());
    }

    #[gtk::test]
    async fn eager_room_startup_keeps_timeline_and_preload() {
        let server = Server::default();
        let (_session, room) = session_and_room(&server).await;
        room.imp().remove_live_timeline_for_tests();

        room.imp().init_live_timeline_if_eager(false);
        room.imp().set_preload_if_eager(false, true);

        let timeline = room.live_timeline_if_initialized().unwrap();
        assert!(timeline.preload());
    }
}
