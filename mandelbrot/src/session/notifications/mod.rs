use std::{borrow::Cow, time::Duration};

use gettextrs::gettext;
use gtk::{gdk, gio, glib, prelude::*, subclass::prelude::*};
use mandelbrot_bridges::room::MUTE_ACCOUNT_DATA_TYPE;
use matrix_sdk::{Room as MatrixRoom, config::RequestConfig, sync::Notification};
use matrix_sdk_ui::notification_client::{
    NotificationClient, NotificationEvent, NotificationProcessSetup, NotificationStatus,
};
use ruma::{
    EventId, OwnedEventId, OwnedRoomId, RoomId, UserId,
    api::client::device::get_device,
    events::{
        AnyMessageLikeEventContent, AnyStrippedStateEvent, AnySyncStateEvent, AnySyncTimelineEvent,
        RoomAccountDataEventType, SyncStateEvent,
        room::{member::MembershipState, message::MessageType},
        rtc::notification::{CallIntent, NotificationType},
    },
    html::{HtmlSanitizerMode, RemoveReplyFallback},
    push::Action,
};
use serde_json::Value as JsonValue;
use tracing::{debug, warn};

#[cfg(test)]
mod fake_desktop;
mod notification_policy;
mod notifications_settings;
#[cfg(test)]
mod policy_tests;
mod reply;
#[cfg(test)]
pub(crate) mod reply_tests;
mod tracked;
mod unsent_replies;

#[cfg(test)]
pub(crate) use self::fake_desktop::SessionBus;
#[cfg(test)]
pub(crate) use self::notification_policy::memory_settings;
pub(crate) use self::{
    notification_policy::{
        KEY as NOTIFICATION_POLICY_KEY, NotificationPolicy, is_shared, shared_settings,
    },
    notifications_settings::{
        NotificationsGlobalSetting, NotificationsRoomSetting, NotificationsSettings,
    },
    reply::InlineReply,
    tracked::read_up_to,
    unsent_replies::UnsentReply,
};
use self::{
    notification_policy::{NotificationKind, NotificationPolicySetting, replied_to_event_id},
    tracked::{CallDisposition, Tracked, TrackedCall, Withdrawal},
};
use super::{IdentityVerification, Room, Session, VerificationKey};
use crate::{
    Application, Window, gettext_f,
    intent::{ReplyTarget, SessionIntent},
    launcher_entry::event_ring_time_left,
    prelude::*,
    spawn, spawn_tokio,
    utils::{
        OneshotNotifier,
        matrix::{AnySyncOrStrippedTimelineEvent, MatrixEventIdUri, MatrixIdUri, MatrixRoomIdUri},
    },
};

/// The maximum number of lines we want to display for the body of a
/// notification.
// This is taken from GNOME Shell's behavior:
// <https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/c7778e536b094fae4d0694af6103cf4ad75050d3/js/ui/messageList.js#L24>
const MAX_BODY_LINES: usize = 6;
/// The maximum number of characters that we want to display for the body of a
/// notification. We assume that the system shows at most 100 characters per
/// line, so this is `MAX_BODY_LINES * 100`.
const MAX_BODY_CHARS: usize = MAX_BODY_LINES * 100;

mod imp {
    use std::{
        cell::RefCell,
        collections::{HashMap, HashSet},
        sync::LazyLock,
    };

    use futures_util::lock::Mutex;
    use glib::subclass::Signal;

    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::Notifications)]
    pub struct Notifications {
        /// The current session.
        #[property(get, set = Self::set_session, explicit_notify, nullable)]
        session: glib::WeakRef<Session>,
        /// The push notifications that were presented.
        ///
        /// A map of room ID to the notifications by ID.
        pub(super) push: RefCell<HashMap<OwnedRoomId, super::tracked::RoomNotifications>>,
        /// The identity verification notifications that were presented.
        ///
        /// A map of verification key to notification ID.
        pub(super) identity_verifications: RefCell<HashMap<VerificationKey, String>>,
        /// The notifications with a reply field, that were presented through
        /// the portal.
        ///
        /// A map of notification ID to the parameters of the portal's
        /// `AddNotification` for the same notification without the field.
        pub(super) inline_reply: RefCell<HashMap<String, glib::Variant>>,
        /// The IDs of the unsent replies that are being sent.
        pub(super) sending_replies: RefCell<HashSet<String>>,
        /// The lock to change the unsent replies in the store.
        pub(super) unsent_replies_lock: Mutex<()>,
        /// The notifications settings for this session.
        #[property(get)]
        settings: NotificationsSettings,
        /// The notification policy shared by the apps of the suite.
        pub(super) policy: NotificationPolicySetting,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Notifications {
        const NAME: &'static str = "Notifications";
        type Type = super::Notifications;
    }

    #[glib::derived_properties]
    impl ObjectImpl for Notifications {
        fn signals() -> &'static [Signal] {
            static SIGNALS: LazyLock<Vec<Signal>> =
                LazyLock::new(|| vec![Signal::builder("unsent-replies-changed").build()]);
            SIGNALS.as_ref()
        }
    }

    impl Notifications {
        /// Set the current session.
        fn set_session(&self, session: Option<&Session>) {
            if self.session.upgrade().as_ref() == session {
                return;
            }

            self.session.set(session);
            self.obj().notify_session();

            self.settings.set_session(session);
        }
    }
}

glib::wrapper! {
    /// The notifications of a `Session`.
    pub struct Notifications(ObjectSubclass<imp::Notifications>);
}

impl super::imp::Session {
    /// Start listening to notifications.
    pub(super) fn init_notifications(&self) {
        let obj_weak = glib::SendWeakRef::from(self.obj().downgrade());
        let client = self.client().clone();

        spawn_tokio!(async move {
            client
                .register_notification_handler(move |notification, room, _| {
                    let obj_weak = obj_weak.clone();
                    async move {
                        let ctx = glib::MainContext::default();
                        ctx.spawn(async move {
                            spawn!(async move {
                                if let Some(obj) = obj_weak.upgrade() {
                                    obj.notifications().show_push(notification, room).await;
                                }
                            });
                        });
                    }
                })
                .await;
        });
    }
}

impl Notifications {
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// Whether notifications are enabled for the current session.
    pub(crate) fn enabled(&self) -> bool {
        let settings = self.settings();
        settings.account_enabled() && settings.session_enabled()
    }

    /// Helper method to create notification
    fn send_notification(
        id: &str,
        title: &str,
        body: &str,
        session_id: &str,
        intent: &SessionIntent,
        icon: Option<&gdk::Texture>,
        buttons: NotificationButtons<'_>,
    ) {
        let notification = gio::Notification::new(title);

        if let NotificationButtons::Call {
            accept_call_intent,
            room_id,
            event_id,
        } = buttons
        {
            // An incoming call. Not all notification servers know the
            // category or the extra actions, this degrades gracefully to a
            // regular notification.
            notification.set_category(Some("call.incoming"));
            notification.set_priority(gio::NotificationPriority::Urgent);

            let accept_target =
                accept_call_intent.to_variant_with_session_id(session_id.to_owned());
            notification.add_button_with_target_value(
                &gettext("Accept"),
                accept_call_intent.app_action_name(),
                Some(&accept_target),
            );
            notification.add_button_with_target_value(
                &gettext("Decline"),
                "app.decline-call",
                Some(&(session_id, room_id.as_str(), event_id.as_str(), id).to_variant()),
            );
        } else {
            notification.set_category(Some("im.received"));
            notification.set_priority(gio::NotificationPriority::High);
        }

        if let NotificationButtons::Reply(target) = buttons {
            let reply_intent = SessionIntent::ReplyToMessage(target.clone());
            notification.add_button_with_target_value(
                &gettext("Reply"),
                reply_intent.app_action_name(),
                Some(&reply_intent.to_variant_with_session_id(session_id.to_owned())),
            );
        }

        notification.set_body(Some(body));

        let action = intent.app_action_name();
        let target_value = intent.to_variant_with_session_id(session_id.to_owned());
        notification.set_default_action_and_target_value(action, Some(&target_value));

        if let Some(notification_icon) = icon {
            notification.set_icon(notification_icon);
        }

        if let Some(app) = gio::Application::default() {
            app.send_notification(Some(id), &notification);
        }
    }

    /// Whether the room is currently displayed in an active window for this
    /// session.
    fn is_room_currently_active(session_id: &str, room_id: &RoomId) -> bool {
        let window = gio::Application::default()
            .and_downcast::<gtk::Application>()
            .and_then(|app| app.active_window())
            .and_downcast::<Window>();

        window.is_some_and(|w| {
            w.is_active()
                && w.current_session_id().as_deref() == Some(session_id)
                && w.session_view()
                    .selected_room()
                    .is_some_and(|r| r.room_id() == room_id)
        })
    }

    /// Whether the suite's notification policy lets the given push notification
    /// through.
    ///
    /// `is_addressed` is whether the event is in a direct chat or mentions our
    /// own user. A reply to our own user is looked up here, only when the
    /// policy depends on it.
    ///
    /// The answer is for the policy at the time this returns. Present the
    /// notification without awaiting anything else, or the policy might have
    /// changed in the meantime.
    async fn is_allowed_by_policy(
        &self,
        resolved: &ResolvedPushNotification,
        event: &AnySyncOrStrippedTimelineEvent,
        is_addressed: bool,
        matrix_room: Option<MatrixRoom>,
    ) -> bool {
        let policy = &self.imp().policy;

        let kind = if resolved.accept_call_intent.is_some() {
            NotificationKind::Call
        } else if resolved.is_invite {
            NotificationKind::Invite
        } else if is_addressed {
            NotificationKind::AddressedMessage
        } else {
            NotificationKind::OtherMessage
        };

        if policy.get().allows(kind) {
            return true;
        }

        if kind != NotificationKind::OtherMessage
            || !policy.get().allows(NotificationKind::AddressedMessage)
        {
            return false;
        }

        let (Some(matrix_room), Some(event_id)) = (matrix_room, replied_to_event_id(event)) else {
            return false;
        };

        let handle = spawn_tokio!(async move {
            matrix_room
                .load_or_fetch_event(&event_id, Some(RequestConfig::short_retry()))
                .await
                .map(|event| event.sender().as_deref() == Some(matrix_room.own_user_id()))
        });

        let kind = match handle.await.expect("task was not aborted") {
            Ok(true) => NotificationKind::AddressedMessage,
            Ok(false) => NotificationKind::OtherMessage,
            Err(error) => {
                warn!("Could not load replied-to event for notification: {error}");
                NotificationKind::OtherMessage
            }
        };

        // The policy might have changed while the event was loading.
        policy.get().allows(kind)
    }

    /// Draw and track a resolved push notification.
    fn present_resolved_notification(
        &self,
        session: &Session,
        mut resolved: ResolvedPushNotification,
        event: &AnySyncOrStrippedTimelineEvent,
        icon: Option<&gdk::Texture>,
    ) {
        let session_id = session.session_id();
        let room_id = resolved.room_id.clone();
        let mut ringing = None;
        let tracked = if let Some(call) = resolved.call.clone() {
            let call_manager = session.call_manager();
            // Declined or answered before the notification got here.
            if call_manager.is_ring_settled(&room_id, &call.event_id) {
                return;
            }

            let is_ours =
                event.sender() == session.user_id() || call_manager.call_state(&room_id).is_some();
            match CallDisposition::new(call.is_ring, event_ring_time_left(event), is_ours) {
                CallDisposition::Missed => {
                    resolved.set_missed();
                    Tracked::Event(call.event_id)
                }
                disposition => {
                    if let CallDisposition::Ring(time_left) = disposition {
                        ringing = Some((call.event_id.clone(), time_left));
                    }
                    Tracked::Call(TrackedCall {
                        event_id: call.event_id,
                        is_ring: call.is_ring,
                        title: resolved.title.clone(),
                        missed_body: call.missed_body,
                        uri: resolved.matrix_uri.clone(),
                        icon: icon.cloned(),
                    })
                }
            }
        } else if let Some(event_id) = event.event_id() {
            Tracked::Event(event_id.to_owned())
        } else {
            Tracked::Other
        };

        self.imp()
            .push
            .borrow_mut()
            .entry(room_id.clone())
            .or_default()
            .insert(resolved.id.clone(), tracked);

        if let Some((event_id, time_left)) = ringing {
            Application::default().launcher_entry().start_ringing(
                &resolved.id,
                session_id,
                &room_id,
                time_left,
            );

            let obj_weak = self.downgrade();
            let ring_room_id = room_id.clone();
            glib::timeout_add_local_once(time_left, move || {
                if let Some(obj) = obj_weak.upgrade() {
                    obj.end_rings(&ring_room_id, Some(&event_id));
                }
            });
        }

        if resolved.reply_target.is_some()
            && suite_common::notification_portal::shell_offers_inline_reply()
        {
            self.present_with_reply_field(session_id, resolved, icon);
        } else {
            resolved.send(session_id, icon);
        }

        // It might have been read elsewhere before it got here.
        if let Some(room) = session.room_list().get(&room_id) {
            let obj = self.clone();
            spawn!(async move {
                obj.withdraw_read(&room).await;
            });
        }
    }

    /// Whether the room must not notify because the chat is muted on its
    /// network.
    async fn is_silenced_by_network_mute(matrix_room: MatrixRoom) -> bool {
        let handle = spawn_tokio!(async move {
            let mute = match matrix_room
                .account_data(RoomAccountDataEventType::from(MUTE_ACCOUNT_DATA_TYPE))
                .await
            {
                Ok(raw) => raw.and_then(|raw| raw.get_field::<JsonValue>("content").ok().flatten()),
                Err(error) => {
                    warn!("Could not load the network mute of a room: {error}");
                    None
                }
            };
            if mute.is_none() {
                return false;
            }

            let has_room_override = matrix_room
                .client()
                .notification_settings()
                .await
                .get_user_defined_room_notification_mode(matrix_room.room_id())
                .await
                .is_some();

            tracked::is_silenced_by_network_mute(
                mute.as_ref(),
                has_room_override,
                glib::real_time() / 1000,
            )
        });

        handle.await.expect("task was not aborted")
    }

    /// Ask the system to show the given push notification, if applicable.
    ///
    /// The notification will not be shown if the application is active and the
    /// room of the event is displayed.
    pub(crate) async fn show_push(
        &self,
        matrix_notification: Notification,
        matrix_room: MatrixRoom,
    ) {
        // Do not show notifications if they are disabled.
        if !self.enabled() {
            return;
        }

        let Some(session) = self.session() else {
            return;
        };

        let session_id = session.session_id();
        let room_id = matrix_room.room_id();

        if Self::is_room_currently_active(session_id, room_id) {
            return;
        }

        if Self::is_silenced_by_network_mute(matrix_room.clone()).await {
            return;
        }

        let Some(room) = session
            .room_list()
            .get_wait(room_id, Some(Duration::from_secs(10)))
            .await
        else {
            warn!("Could not display notification for missing room {room_id}");
            return;
        };

        if !room.is_room_info_initialized() {
            // Wait for the room to finish initializing, otherwise we will not
            // have the display name or the avatar.
            let notifier = OneshotNotifier::<()>::new("Notifications::show_push");
            let receiver = notifier.listen();

            let handler_id = room.connect_is_room_info_initialized_notify(move |_| {
                notifier.notify();
            });

            receiver.await;
            room.disconnect(handler_id);
        }

        let event = match AnySyncOrStrippedTimelineEvent::from_raw(&matrix_notification.event) {
            Ok(event) => event,
            Err(error) => {
                warn!(
                    "Could not display notification for unrecognized event in room {room_id}: {error}"
                );
                return;
            }
        };

        let is_direct = room.direct_member().is_some();
        let sender_id = event.sender();
        let owned_sender_id = sender_id.to_owned();
        let member_room = matrix_room.clone();
        let handle =
            spawn_tokio!(async move { member_room.get_member_no_sync(&owned_sender_id).await });

        let sender = match handle.await.expect("task was not aborted") {
            Ok(member) => member,
            Err(error) => {
                warn!("Could not get member for notification: {error}");
                None
            }
        };

        let sender_name = sender.as_ref().map_or_else(
            || sender_id.localpart().to_owned(),
            |member| {
                let name = member.name();

                if member.name_ambiguous() {
                    format!("{name} ({})", member.user_id())
                } else {
                    name.to_owned()
                }
            },
        );

        let Some(mut resolved) = resolve_push_notification(PushNotificationInput {
            session_id,
            own_user_id: session.user_id(),
            room_id: room.room_id(),
            room_display_name: room.display_name(),
            is_direct,
            sender_name: &sender_name,
            event: &event,
            fallback_id: None,
        }) else {
            return;
        };

        let inhibit_image =
            resolved.is_invite && !session.global_account_data().invite_avatars_enabled();
        let icon = room.avatar_data().as_notification_icon(inhibit_image).await;

        resolved.check_can_reply(Some(&matrix_room)).await;

        // Ask the policy last, it might change while the icon is loading.
        //
        // The push rules highlight mentions and keywords.
        let is_addressed =
            room.is_direct() || matrix_notification.actions.iter().any(Action::is_highlight);
        if !self
            .is_allowed_by_policy(&resolved, &event, is_addressed, Some(matrix_room))
            .await
        {
            return;
        }

        self.present_resolved_notification(&session, resolved, &event, icon.as_ref());
    }

    /// Resolve and show a notification for an incoming push `(room_id,
    /// event_id)` through the SDK's `NotificationClient`.
    pub(crate) async fn show_push_for_event(&self, room_id: &RoomId, event_id: &EventId) {
        if !self.enabled() {
            return;
        }

        let Some(session) = self.session() else {
            return;
        };

        let session_id = session.session_id();
        if Self::is_room_currently_active(session_id, room_id) {
            return;
        }

        let client = session.client();
        if let Some(matrix_room) = client.get_room(room_id)
            && Self::is_silenced_by_network_mute(matrix_room).await
        {
            return;
        }

        let process_setup = match session.sync_service() {
            Some(sync_service) => NotificationProcessSetup::SingleProcess { sync_service },
            None => NotificationProcessSetup::MultipleProcesses,
        };
        let owned_room_id = room_id.to_owned();
        let owned_event_id = event_id.to_owned();

        let handle = spawn_tokio!(async move {
            let notification_client = NotificationClient::new(client, process_setup).await?;
            notification_client
                .get_notification(&owned_room_id, &owned_event_id)
                .await
        });

        let status = match handle.await.expect("task was not aborted") {
            Ok(status) => status,
            Err(error) => {
                warn!("Could not resolve push notification for {event_id} in {room_id}: {error}");
                return;
            }
        };

        let item = match status {
            NotificationStatus::Event(item) => *item,
            NotificationStatus::EventFilteredOut => {
                debug!("Push notification for {event_id} in {room_id} was filtered out");
                return;
            }
            NotificationStatus::EventRedacted => {
                debug!("Push notification for {event_id} in {room_id} was redacted");
                return;
            }
            NotificationStatus::EventNotFound => {
                warn!("Could not find event {event_id} in room {room_id} for push notification");
                return;
            }
        };

        let event = match item.event {
            NotificationEvent::Timeline(event) => AnySyncOrStrippedTimelineEvent::Sync(event),
            NotificationEvent::Invite(event) => AnySyncOrStrippedTimelineEvent::Stripped(Box::new(
                AnyStrippedStateEvent::RoomMember(*event),
            )),
        };

        let sender_id = event.sender();
        let sender_name = item.sender_display_name.as_deref().map_or_else(
            || sender_id.localpart().to_owned(),
            |name| {
                if item.is_sender_name_ambiguous {
                    format!("{name} ({sender_id})")
                } else {
                    name.to_owned()
                }
            },
        );

        let room = session.room_list().get(room_id);
        let room_display_name = room.as_ref().map_or_else(
            || item.room_computed_display_name,
            PillSourceExt::display_name,
        );

        let Some(mut resolved) = resolve_push_notification(PushNotificationInput {
            session_id,
            own_user_id: session.user_id(),
            room_id,
            room_display_name,
            is_direct: item.is_direct_message_room,
            sender_name: &sender_name,
            event: &event,
            fallback_id: None,
        }) else {
            return;
        };

        let inhibit_image =
            resolved.is_invite && !session.global_account_data().invite_avatars_enabled();
        let icon = if let Some(room) = &room {
            room.avatar_data().as_notification_icon(inhibit_image).await
        } else {
            None
        };

        let matrix_room = session.client().get_room(room_id);
        resolved.check_can_reply(matrix_room.as_ref()).await;

        // Ask the policy last, it might change while the icon is loading.
        //
        // Without push actions, this cannot be recognized as a mention, so it
        // is not treated as one.
        let is_addressed = item.is_direct_message_room
            || room.as_ref().is_some_and(Room::is_direct)
            || item.has_mention.unwrap_or(false);
        if !self
            .is_allowed_by_policy(&resolved, &event, is_addressed, matrix_room)
            .await
        {
            return;
        }

        self.present_resolved_notification(&session, resolved, &event, icon.as_ref());
    }

    /// Show a notification for the given in-room identity verification.
    pub(crate) async fn show_in_room_identity_verification(
        &self,
        verification: &IdentityVerification,
    ) {
        // Do not show notifications if they are disabled.
        if !self.enabled() {
            return;
        }

        let Some(session) = self.session() else {
            return;
        };
        let Some(room) = verification.room() else {
            return;
        };

        let room_id = room.room_id().to_owned();
        let session_id = session.session_id();
        let flow_id = verification.flow_id();

        // In-room verifications should only happen for other users.
        let user = verification.user();
        let user_id = user.user_id();

        let title = gettext("Verification Request");
        let body = gettext_f(
            // Translators: Do NOT translate the content between '{' and '}',
            // this is a variable name.
            "{user} sent a verification request",
            &[("user", &user.display_name())],
        );

        let icon = user.avatar_data().as_notification_icon(false).await;

        let id = format!("{session_id}//{room_id}//{user_id}//{flow_id}");
        Self::send_notification(
            &id,
            &title,
            &truncate_body(&body),
            session_id,
            &SessionIntent::ShowIdentityVerification(verification.key()),
            icon.as_ref(),
            NotificationButtons::None,
        );

        self.imp()
            .identity_verifications
            .borrow_mut()
            .insert(verification.key(), id);
    }

    /// Show a notification for the given to-device identity verification.
    pub(crate) async fn show_to_device_identity_verification(
        &self,
        verification: &IdentityVerification,
    ) {
        // Do not show notifications if they are disabled.
        if !self.enabled() {
            return;
        }

        let Some(session) = self.session() else {
            return;
        };
        // To-device verifications should only happen for other sessions.
        let Some(other_device_id) = verification.other_device_id() else {
            return;
        };

        let session_id = session.session_id();
        let flow_id = verification.flow_id();

        let client = session.client();
        let request = get_device::v3::Request::new(other_device_id.clone());
        let handle = spawn_tokio!(async move { client.send(request).await });

        let display_name = match handle.await.expect("task was not aborted") {
            Ok(res) => res.device.display_name,
            Err(error) => {
                warn!("Could not get device for notification: {error}");
                None
            }
        };
        let display_name = display_name
            .as_deref()
            .unwrap_or_else(|| other_device_id.as_str());

        let title = gettext("Login Request From Another Session");
        let body = gettext_f(
            // Translators: Do NOT translate the content between '{' and '}',
            // this is a variable name.
            "Verify your new session “{name}”",
            &[("name", display_name)],
        );

        let id = format!("{session_id}//{other_device_id}//{flow_id}");

        Self::send_notification(
            &id,
            &title,
            &truncate_body(&body),
            session_id,
            &SessionIntent::ShowIdentityVerification(verification.key()),
            None,
            NotificationButtons::None,
        );

        self.imp()
            .identity_verifications
            .borrow_mut()
            .insert(verification.key(), id);
    }

    /// Ask the system to remove the known notifications for the room with the
    /// given ID.
    ///
    /// Only the notifications that were shown since the application's startup
    /// are known, older ones might still be present.
    pub(crate) fn withdraw_all_for_room(&self, room_id: &RoomId) {
        if let Some(session) = self.session() {
            Application::default()
                .launcher_entry()
                .stop_ringing_in_room(session.session_id(), room_id);
        }

        if let Some(notifications) = self.imp().push.borrow_mut().remove(room_id) {
            for id in notifications.into_keys() {
                self.withdraw_push(&id);
            }
        }
    }

    /// Ask the system to remove the notifications for the room that the
    /// withdrawal applies to.
    fn withdraw_matching(&self, room_id: &RoomId, withdrawal: Withdrawal<'_>) {
        let ids = self
            .imp()
            .push
            .borrow_mut()
            .get_mut(room_id)
            .map(|notifications| tracked::take(notifications, withdrawal))
            .unwrap_or_default();

        for id in ids {
            self.withdraw_push(&id);
        }
    }

    /// Remove the notifications of the room with the given ID, which was marked
    /// as read. A call that rings goes on.
    pub(crate) fn withdraw_marked_read(&self, room_id: &RoomId) {
        self.withdraw_matching(room_id, Withdrawal::MarkedRead);
    }

    /// Remove the notifications about the events of the given room that were
    /// read, here or on another device.
    pub(crate) async fn withdraw_read(&self, room: &Room) {
        let has_events =
            self.imp()
                .push
                .borrow()
                .get(room.room_id())
                .is_some_and(|notifications| {
                    notifications
                        .values()
                        .any(|tracked| matches!(tracked, Tracked::Event(_)))
                });
        if !has_events || room.is_marked_unread() {
            return;
        }

        let Ok(timeline) = room.live_timeline_for_use().await else {
            return;
        };
        let read = timeline.read_event_ids().await;
        self.withdraw_matching(room.room_id(), Withdrawal::Read(&read));
    }

    /// Remove the notifications of the calls of the room with the given ID,
    /// because they were answered.
    pub(crate) fn withdraw_calls(&self, room_id: &RoomId) {
        self.withdraw_matching(room_id, Withdrawal::Calls);
    }

    /// Remove the notification of the call that was announced by the given
    /// event, because it was declined.
    pub(crate) fn withdraw_call(&self, room_id: &RoomId, event_id: &OwnedEventId) {
        self.withdraw_matching(room_id, Withdrawal::Call(event_id));
    }

    /// The calls of the room are over without us having answered: those that
    /// were ringing were missed.
    ///
    /// With an `event_id`, only the call announced by that event is over.
    pub(crate) fn end_rings(&self, room_id: &RoomId, event_id: Option<&OwnedEventId>) {
        let Some(session) = self.session() else {
            return;
        };

        let mut missed = Vec::new();
        let mut over = Vec::new();
        if let Some(notifications) = self.imp().push.borrow_mut().get_mut(room_id) {
            for (id, tracked) in notifications.iter_mut() {
                let Tracked::Call(call) = tracked else {
                    continue;
                };
                if event_id.is_some_and(|event_id| *event_id != call.event_id) {
                    continue;
                }
                if call.is_ring {
                    let call = call.clone();
                    *tracked = Tracked::Event(call.event_id.clone());
                    missed.push((id.clone(), call));
                } else if event_id.is_none() {
                    over.push(id.clone());
                }
            }
            for id in &over {
                notifications.remove(id);
            }
        }

        for id in over {
            self.withdraw_push(&id);
        }
        for (id, call) in missed {
            Application::default().launcher_entry().stop_ringing(&id);
            // With the same ID, this replaces the ringing notification.
            Self::send_notification(
                &id,
                &call.title,
                &truncate_body(&call.missed_body),
                session.session_id(),
                &SessionIntent::ShowMatrixId(call.uri),
                call.icon.as_ref(),
                NotificationButtons::None,
            );
        }
    }

    /// Ask the system to remove the known notification for the identity
    /// verification with the given key.
    pub(crate) fn withdraw_identity_verification(&self, key: &VerificationKey) {
        if let Some(id) = self.imp().identity_verifications.borrow_mut().remove(key) {
            let app = Application::default();
            app.withdraw_notification(&id);
        }
    }

    /// Ask the system to remove all the known notifications for this session.
    ///
    /// Only the notifications that were shown since the application's startup
    /// are known, older ones might still be present.
    pub(crate) fn clear(&self) {
        let app = Application::default();

        if let Some(session) = self.session() {
            app.launcher_entry()
                .stop_ringing_in_session(session.session_id());
        }

        for id in self.imp().push.take().values().flat_map(|room| room.keys()) {
            self.withdraw_push(id);
        }
        for id in self.imp().identity_verifications.take().values() {
            app.withdraw_notification(id);
        }
    }
}

impl Default for Notifications {
    fn default() -> Self {
        Self::new()
    }
}

/// Input needed to resolve a push notification into displayable fields.
#[derive(Debug)]
pub(crate) struct PushNotificationInput<'a> {
    pub(crate) session_id: &'a str,
    pub(crate) own_user_id: &'a UserId,
    pub(crate) room_id: &'a RoomId,
    pub(crate) room_display_name: String,
    pub(crate) is_direct: bool,
    pub(crate) sender_name: &'a str,
    pub(crate) event: &'a AnySyncOrStrippedTimelineEvent,
    /// Fallback unique suffix used only when an event has no event ID (such as
    /// a stripped invite event).
    pub(crate) fallback_id: Option<&'a str>,
}

/// Plain data resolved from a Matrix notification event, ready to draw as a
/// `gio::Notification`.
#[derive(Debug)]
pub(crate) struct ResolvedPushNotification {
    pub(crate) id: String,
    pub(crate) room_id: OwnedRoomId,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) is_invite: bool,
    pub(crate) intent: SessionIntent,
    pub(crate) accept_call_intent: Option<SessionIntent>,
    /// What a reply from the notification is for, if it is about a message.
    pub(crate) reply_target: Option<ReplyTarget>,
    /// Whether the reply target comes from an edit, so its thread root still
    /// has to be read.
    reply_target_is_edit: bool,
    /// What the notification opens.
    matrix_uri: MatrixIdUri,
    /// The call that the notification is about, if it is about one.
    pub(crate) call: Option<CallNotification>,
}

/// The call that a notification is about.
#[derive(Debug, Clone)]
pub(crate) struct CallNotification {
    /// The event that announced the call.
    pub(crate) event_id: OwnedEventId,
    /// Whether the call rings.
    pub(crate) is_ring: bool,
    /// The body of the notification if the call is missed.
    pub(crate) missed_body: String,
}

impl ResolvedPushNotification {
    /// The buttons of the notification.
    fn buttons(&self) -> NotificationButtons<'_> {
        if let (Some(accept_call_intent), Some(call)) = (&self.accept_call_intent, &self.call) {
            NotificationButtons::Call {
                accept_call_intent,
                room_id: &self.room_id,
                event_id: &call.event_id,
            }
        } else if let Some(target) = &self.reply_target {
            NotificationButtons::Reply(target)
        } else {
            NotificationButtons::None
        }
    }

    /// Turn the notification of a call into the one of a missed call.
    fn set_missed(&mut self) {
        if let Some(call) = self.call.take() {
            self.body = call.missed_body;
            self.accept_call_intent = None;
        }
    }

    /// Send this as a `gio::Notification`.
    fn send(&self, session_id: &str, icon: Option<&gdk::Texture>) {
        Notifications::send_notification(
            &self.id,
            &self.title,
            &truncate_body(&self.body),
            session_id,
            &self.intent,
            icon,
            self.buttons(),
        );
    }
}

/// The buttons of a notification.
#[derive(Debug, Clone, Copy)]
enum NotificationButtons<'a> {
    /// No button.
    None,
    /// The buttons to answer a call, with the intent to accept it and what
    /// to decline.
    Call {
        accept_call_intent: &'a SessionIntent,
        room_id: &'a RoomId,
        event_id: &'a EventId,
    },
    /// The button to reply to a message.
    Reply(&'a ReplyTarget),
}

/// Truncate the body of a notification if necessary.
fn truncate_body(body: &str) -> Cow<'_, str> {
    if let Some((end, _)) = body.char_indices().nth(MAX_BODY_CHARS) {
        let mut body = body[..end].trim_end().to_owned();
        if !body.ends_with('…') {
            body.push('…');
        }
        Cow::Owned(body)
    } else {
        Cow::Borrowed(body)
    }
}

/// Resolve a Matrix notification event into plain notification fields.
///
/// Always derives the notification ID from the event ID when present, never
/// from whether the event came from sync or `NotificationClient`, so duplicate
/// deliveries replace each other cleanly.
pub(crate) fn resolve_push_notification(
    input: PushNotificationInput<'_>,
) -> Option<ResolvedPushNotification> {
    let (body, is_invite, is_call) =
        // These are ordered by the likelihood of an event being of the type to reduce checking
        // in the common case.
        if let Some(body) =
            message_notification_body(input.event, input.sender_name, !input.is_direct)
        {
            (body, false, false)
        } else if let Some(body) =
            incoming_call_notification_body(input.event, input.sender_name, input.is_direct)
        {
            (body, false, true)
        } else if let Some(body) =
            own_invite_notification_body(input.event, input.sender_name, input.own_user_id)
        {
            (body, true, false)
        } else {
            debug!(
                "Received notification for event of unexpected type {:?}",
                input.event
            );
            return None;
        };

    let room_id = input.room_id.to_owned();
    let event_id = input.event.event_id();

    let room_uri = MatrixRoomIdUri {
        id: room_id.clone().into(),
        via: vec![],
    };
    let matrix_uri = if let Some(event_id) = event_id {
        MatrixIdUri::Event(MatrixEventIdUri {
            event_id: event_id.to_owned(),
            room_uri,
        })
    } else {
        MatrixIdUri::Room(room_uri)
    };

    let session_id = input.session_id;
    let id = if event_id.is_some() {
        format!("{session_id}//{matrix_uri}")
    } else if let Some(fallback_id) = input.fallback_id {
        format!("{session_id}//{matrix_uri}//{fallback_id}")
    } else {
        let random_id = glib::uuid_string_random();
        format!("{session_id}//{matrix_uri}//{random_id}")
    };

    let accept_call_intent = is_call.then(|| {
        SessionIntent::ShowRoomCall(MatrixIdUri::Room(MatrixRoomIdUri {
            id: room_id.clone().into(),
            via: vec![],
        }))
    });

    let call = event_id.filter(|_| is_call).and_then(|event_id| {
        let (is_ring, call_intent) = rtc_notification(input.event)?;
        Some(CallNotification {
            event_id: event_id.to_owned(),
            is_ring,
            missed_body: missed_call_body(call_intent, input.sender_name, input.is_direct),
        })
    });

    let (reply_target, reply_target_is_edit) = (!is_invite && !is_call)
        .then(|| ReplyTarget::for_event(input.event, room_id.clone()))
        .flatten()
        .unzip();

    Some(ResolvedPushNotification {
        id,
        room_id,
        title: input.room_display_name,
        body,
        is_invite,
        intent: SessionIntent::ShowMatrixId(matrix_uri.clone()),
        matrix_uri,
        call,
        accept_call_intent,
        reply_target,
        reply_target_is_edit: reply_target_is_edit.unwrap_or_default(),
    })
}

/// Generate the notification body for the given event, if it is a message-like
/// event.
///
/// If it's a media message, this will return a localized body.
///
/// Returns `None` if it is not a message-like event or if the message type is
/// not supported.
pub(crate) fn message_notification_body(
    event: &AnySyncOrStrippedTimelineEvent,
    sender_name: &str,
    show_sender: bool,
) -> Option<String> {
    let AnySyncOrStrippedTimelineEvent::Sync(sync_event) = event else {
        return None;
    };
    let AnySyncTimelineEvent::MessageLike(message_event) = &**sync_event else {
        return None;
    };

    match message_event.original_content()? {
        AnyMessageLikeEventContent::RoomMessage(mut message) => {
            message.sanitize(HtmlSanitizerMode::Compat, RemoveReplyFallback::Yes);

            room_message_body(message.msgtype, sender_name, show_sender)
        }
        AnyMessageLikeEventContent::Sticker(_) => Some(gettext_f(
            "{user} sent a sticker.",
            &[("user", sender_name)],
        )),
        AnyMessageLikeEventContent::RoomEncrypted(_) => Some(gettext("New message")),
        _ => None,
    }
}

/// The body for a room message of the given type, if the type is supported.
pub(crate) fn room_message_body(
    msgtype: MessageType,
    sender_name: &str,
    show_sender: bool,
) -> Option<String> {
    let body = match msgtype {
        MessageType::Audio(_) => gettext_f("{user} sent an audio file.", &[("user", sender_name)]),
        MessageType::Emote(content) => format!("{sender_name} {}", content.body),
        MessageType::File(_) => gettext_f("{user} sent a file.", &[("user", sender_name)]),
        MessageType::Image(_) => gettext_f("{user} sent an image.", &[("user", sender_name)]),
        MessageType::Location(_) => {
            gettext_f("{user} sent their location.", &[("user", sender_name)])
        }
        MessageType::Notice(content) => text_event_body(content.body, sender_name, show_sender),
        MessageType::ServerNotice(content) => {
            text_event_body(content.body, sender_name, show_sender)
        }
        MessageType::Text(content) => text_event_body(content.body, sender_name, show_sender),
        MessageType::Video(_) => gettext_f("{user} sent a video.", &[("user", sender_name)]),
        _ => return None,
    };
    Some(body)
}

fn text_event_body(message: String, sender_name: &str, show_sender: bool) -> String {
    if show_sender {
        gettext_f(
            "{user}: {message}",
            &[("user", sender_name), ("message", &message)],
        )
    } else {
        message
    }
}

/// Generate the notification body for the given event, if it is an invite for
/// our own user.
///
/// This will return a localized body.
///
/// Returns `None` if it is not an invite for our own user.
pub(crate) fn own_invite_notification_body(
    event: &AnySyncOrStrippedTimelineEvent,
    sender_name: &str,
    own_user_id: &UserId,
) -> Option<String> {
    let (membership, state_key) = match event {
        AnySyncOrStrippedTimelineEvent::Sync(sync_event) => {
            if let AnySyncTimelineEvent::State(AnySyncStateEvent::RoomMember(member_event)) =
                &**sync_event
            {
                match member_event {
                    SyncStateEvent::Original(original_event) => (
                        &original_event.content.membership,
                        &original_event.state_key,
                    ),
                    SyncStateEvent::Redacted(redacted_event) => (
                        &redacted_event.content.membership,
                        &redacted_event.state_key,
                    ),
                }
            } else {
                return None;
            }
        }
        AnySyncOrStrippedTimelineEvent::Stripped(stripped_event) => {
            if let AnyStrippedStateEvent::RoomMember(member_event) = &**stripped_event {
                (&member_event.content.membership, &member_event.state_key)
            } else {
                return None;
            }
        }
    };

    if *membership == MembershipState::Invite && state_key == own_user_id {
        // Translators: Do NOT translate the content between '{' and '}', this
        // is a variable name.
        Some(gettext_f("{user} invited you", &[("user", sender_name)]))
    } else {
        None
    }
}

/// Generate the notification body for a call, if it is an invite for
/// the current user.
///
/// This will return a localized body.
///
/// Returns `None` if it is not an invite for the current user.
pub(crate) fn incoming_call_notification_body(
    event: &AnySyncOrStrippedTimelineEvent,
    sender_name: &str,
    from_dm_room: bool,
) -> Option<String> {
    let AnySyncOrStrippedTimelineEvent::Sync(sync_event) = event else {
        return None;
    };
    let AnySyncTimelineEvent::MessageLike(message_event) = &**sync_event else {
        return None;
    };

    match message_event.original_content()? {
        AnyMessageLikeEventContent::RtcNotification(content) => {
            let body = match (content.call_intent, from_dm_room) {
                (Some(CallIntent::Video), true) => gettext("Incoming video call"),
                (Some(CallIntent::Video), false) => {
                    // Translators: Do NOT translate the content between '{' and
                    // '}', this is a variable name.
                    gettext_f("Incoming video call from {user}", &[("user", sender_name)])
                }
                (_, true) => gettext("Incoming call"),
                // Translators: Do NOT translate the content between '{' and
                // '}', this is a variable name.
                (_, false) => gettext_f("Incoming call from {user}", &[("user", sender_name)]),
            };
            Some(body)
        }
        _ => None,
    }
}

/// Whether the given event announces a call that rings, and the kind of call.
fn rtc_notification(event: &AnySyncOrStrippedTimelineEvent) -> Option<(bool, Option<CallIntent>)> {
    let AnySyncOrStrippedTimelineEvent::Sync(sync_event) = event else {
        return None;
    };
    let AnySyncTimelineEvent::MessageLike(message_event) = &**sync_event else {
        return None;
    };
    let AnyMessageLikeEventContent::RtcNotification(content) = message_event.original_content()?
    else {
        return None;
    };

    Some((
        content.notification_type == NotificationType::Ring,
        content.call_intent,
    ))
}

/// The body of the notification for a call that was not answered in time.
fn missed_call_body(
    call_intent: Option<CallIntent>,
    sender_name: &str,
    from_dm_room: bool,
) -> String {
    match (call_intent, from_dm_room) {
        (Some(CallIntent::Video), true) => gettext("Missed video call"),
        (Some(CallIntent::Video), false) => {
            // Translators: Do NOT translate the content between '{' and '}',
            // this is a variable name.
            gettext_f("Missed video call from {user}", &[("user", sender_name)])
        }
        (_, true) => gettext("Missed call"),
        // Translators: Do NOT translate the content between '{' and '}', this
        // is a variable name.
        (_, false) => gettext_f("Missed call from {user}", &[("user", sender_name)]),
    }
}

#[cfg(test)]
mod tests {
    use ruma::{
        events::{AnyStrippedStateEvent, AnySyncTimelineEvent},
        room_id,
        serde::Raw,
        user_id,
    };
    use serde_json::json;

    use super::*;

    fn sync_event(value: serde_json::Value) -> AnySyncOrStrippedTimelineEvent {
        let raw: Raw<AnySyncTimelineEvent> = serde_json::from_value(value).unwrap();
        AnySyncOrStrippedTimelineEvent::Sync(Box::new(raw.deserialize().unwrap()))
    }

    fn stripped_event(value: serde_json::Value) -> AnySyncOrStrippedTimelineEvent {
        let raw: Raw<AnyStrippedStateEvent> = serde_json::from_value(value).unwrap();
        AnySyncOrStrippedTimelineEvent::Stripped(Box::new(raw.deserialize().unwrap()))
    }

    #[test]
    fn resolve_dm_and_group_messages_and_dedup_id() {
        let event = sync_event(json!({
            "event_id": "$ev1",
            "origin_server_ts": 1000,
            "sender": "@alice:example.org",
            "type": "m.room.message",
            "content": {
                "msgtype": "m.text",
                "body": "Hello there"
            }
        }));

        let dm = resolve_push_notification(PushNotificationInput {
            session_id: "sess1",
            own_user_id: user_id!("@bob:example.org"),
            room_id: room_id!("!room:example.org"),
            room_display_name: "Alice".to_owned(),
            is_direct: true,
            sender_name: "Alice",
            event: &event,
            fallback_id: Some("unused"),
        })
        .expect("DM message should resolve");

        assert_eq!(dm.title, "Alice");
        assert_eq!(dm.body, "Hello there");
        assert!(!dm.is_invite);
        assert!(dm.accept_call_intent.is_none());
        assert!(matches!(dm.intent, SessionIntent::ShowMatrixId(_)));

        let group = resolve_push_notification(PushNotificationInput {
            session_id: "sess1",
            own_user_id: user_id!("@bob:example.org"),
            room_id: room_id!("!room:example.org"),
            room_display_name: "General".to_owned(),
            is_direct: false,
            sender_name: "Alice",
            event: &event,
            fallback_id: Some("other-source"),
        })
        .expect("group message should resolve");

        assert_eq!(group.body, "Alice: Hello there");
        // Both paths with the same session, room and event ID share the exact
        // same GIO notification ID so duplicates replace rather than stack.
        assert_eq!(dm.id, group.id);
        assert!(dm.id.starts_with("sess1//matrix:"));
    }

    #[test]
    fn resolve_undecrypted_message_shows_generic_body() {
        let event = sync_event(json!({
            "event_id": "$enc1",
            "origin_server_ts": 1000,
            "sender": "@alice:example.org",
            "type": "m.room.encrypted",
            "content": {
                "algorithm": "m.megolm.v1.aes-sha2",
                "ciphertext": "cipher",
                "device_id": "DEV1",
                "sender_key": "key",
                "session_id": "sess"
            }
        }));

        let resolved = resolve_push_notification(PushNotificationInput {
            session_id: "sess1",
            own_user_id: user_id!("@bob:example.org"),
            room_id: room_id!("!room:example.org"),
            room_display_name: "Encrypted Room".to_owned(),
            is_direct: false,
            sender_name: "Alice",
            event: &event,
            fallback_id: None,
        })
        .expect("undecrypted message should resolve to generic fallback");

        assert_eq!(resolved.title, "Encrypted Room");
        assert_eq!(resolved.body, "New message");
        assert!(!resolved.is_invite);
    }

    #[test]
    fn a_missed_ring_cannot_be_accepted() {
        let event = sync_event(json!({
            "event_id": "$ring",
            "origin_server_ts": 1000,
            "sender": "@alice:example.org",
            "type": "m.rtc.notification",
            "content": {
                "sender_ts": 1000,
                "lifetime": 30000,
                "notification_type": "ring"
            }
        }));

        let mut resolved = resolve_push_notification(PushNotificationInput {
            session_id: "sess1",
            own_user_id: user_id!("@bob:example.org"),
            room_id: room_id!("!room:example.org"),
            room_display_name: "Alice".to_owned(),
            is_direct: true,
            sender_name: "Alice",
            event: &event,
            fallback_id: None,
        })
        .expect("call should resolve");

        assert_eq!(resolved.body, "Incoming call");
        assert!(matches!(
            resolved.buttons(),
            NotificationButtons::Call { .. }
        ));
        assert!(resolved.call.as_ref().is_some_and(|call| call.is_ring));

        resolved.set_missed();

        assert_eq!(resolved.body, "Missed call");
        assert!(matches!(resolved.buttons(), NotificationButtons::None));
    }

    #[test]
    fn resolve_invite_uses_fallback_id_without_event_id() {
        let event = stripped_event(json!({
            "sender": "@alice:example.org",
            "state_key": "@bob:example.org",
            "type": "m.room.member",
            "content": {
                "membership": "invite"
            }
        }));

        let resolved = resolve_push_notification(PushNotificationInput {
            session_id: "sess1",
            own_user_id: user_id!("@bob:example.org"),
            room_id: room_id!("!invite:example.org"),
            room_display_name: "Alice".to_owned(),
            is_direct: true,
            sender_name: "Alice",
            event: &event,
            fallback_id: Some("fixed-suffix"),
        })
        .expect("invite should resolve");

        assert!(resolved.is_invite);
        assert_eq!(resolved.body, "Alice invited you");
        assert!(resolved.id.ends_with("//fixed-suffix"));
    }
}
