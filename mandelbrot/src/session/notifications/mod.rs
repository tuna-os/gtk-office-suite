use std::{borrow::Cow, time::Duration};

use gettextrs::gettext;
use gtk::{gdk, gio, glib, glib::clone, prelude::*, subclass::prelude::*};
use matrix_sdk::{Room as MatrixRoom, sync::Notification};
use matrix_sdk_ui::notification_client::{
    NotificationClient, NotificationEvent, NotificationProcessSetup, NotificationStatus,
};
use ruma::{
    EventId, MilliSecondsSinceUnixEpoch, OwnedEventId, OwnedRoomId, RoomId, UserId,
    api::client::device::get_device,
    events::{
        AnyMessageLikeEventContent, AnyStrippedStateEvent, AnySyncStateEvent, AnySyncTimelineEvent,
        SyncStateEvent,
        room::{member::MembershipState, message::MessageType},
        rtc::{
            decline::RtcDeclineEventContent,
            notification::{CallIntent, NotificationType},
        },
    },
    html::{HtmlSanitizerMode, RemoveReplyFallback},
};
use tracing::{debug, warn};

mod notifications_settings;

pub(crate) use self::notifications_settings::{
    NotificationsGlobalSetting, NotificationsRoomSetting, NotificationsSettings,
};
use super::{IdentityVerification, Session, VerificationKey};
use crate::{
    Application, Window, gettext_f,
    intent::SessionIntent,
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

/// The maximum time during which we ring for an incoming call.
///
/// This is the limit that MSC4075 recommends.
const MAX_RING_DURATION: Duration = Duration::from_secs(120);

/// The name of the application action to mark a room as read.
///
/// Its parameter is a `(session_id, room_id)` tuple.
const MARK_ROOM_AS_READ_APP_ACTION_NAME: &str = "app.mark-room-as-read";
/// The name of the application action to decline a call.
///
/// Its parameter is a `(session_id, room_id, event_id)` tuple.
const DECLINE_CALL_APP_ACTION_NAME: &str = "app.decline-call";

/// An incoming call that is ringing.
#[derive(Debug)]
struct RingingCall {
    /// The ID of the notification of the call.
    notification_id: String,
    /// The notification to show when the call was not answered.
    missed: ResolvedPushNotification,
    /// The icon of the notification.
    icon: Option<gdk::Texture>,
}

mod imp {
    use std::{
        cell::RefCell,
        collections::{HashMap, HashSet},
    };

    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::Notifications)]
    pub struct Notifications {
        /// The current session.
        #[property(get, set = Self::set_session, explicit_notify, nullable)]
        session: glib::WeakRef<Session>,
        /// The push notifications that were presented.
        ///
        /// A map of room ID to list of notification IDs.
        pub(super) push: RefCell<HashMap<OwnedRoomId, HashSet<String>>>,
        /// The incoming calls that are ringing, by room ID.
        pub(super) ringing_calls: RefCell<HashMap<OwnedRoomId, RingingCall>>,
        /// The identity verification notifications that were presented.
        ///
        /// A map of verification key to notification ID.
        pub(super) identity_verifications: RefCell<HashMap<VerificationKey, String>>,
        /// The notifications settings for this session.
        #[property(get)]
        settings: NotificationsSettings,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Notifications {
        const NAME: &'static str = "Notifications";
        type Type = super::Notifications;
    }

    #[glib::derived_properties]
    impl ObjectImpl for Notifications {}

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
        kind: NotificationKind<'_>,
    ) {
        let notification = gio::Notification::new(title);

        if let NotificationKind::IncomingCall { room_id, call } = kind {
            // An incoming call. Not all notification servers know the
            // category or the extra actions, this degrades gracefully to a
            // regular notification.
            notification.set_category(Some("call.incoming"));
            notification.set_priority(gio::NotificationPriority::Urgent);

            let accept_target = call
                .accept_intent
                .to_variant_with_session_id(session_id.to_owned());
            notification.add_button_with_target_value(
                &gettext("Accept"),
                call.accept_intent.app_action_name(),
                Some(&accept_target),
            );
            notification.add_button_with_target_value(
                &gettext("Decline"),
                DECLINE_CALL_APP_ACTION_NAME,
                Some(&(session_id, room_id.as_str(), call.event_id.as_str()).to_variant()),
            );
        } else {
            if let NotificationKind::Message { room_id } = kind {
                notification.add_button_with_target_value(
                    &gettext("Mark as Read"),
                    MARK_ROOM_AS_READ_APP_ACTION_NAME,
                    Some(&(session_id, room_id.as_str()).to_variant()),
                );
            }

            notification.set_category(Some("im.received"));
            notification.set_priority(gio::NotificationPriority::High);
        }

        // Truncate the body if necessary.
        let body = if let Some((end, _)) = body.char_indices().nth(MAX_BODY_CHARS) {
            let mut body = body[..end].trim_end().to_owned();
            if !body.ends_with('…') {
                body.push('…');
            }
            Cow::Owned(body)
        } else {
            Cow::Borrowed(body)
        };

        notification.set_body(Some(&body));

        let action = intent.app_action_name();
        let target_value = intent.to_variant_with_session_id(session_id.to_owned());
        notification.set_default_action_and_target_value(action, Some(&target_value));

        if let Some(notification_icon) = icon {
            notification.set_icon(notification_icon);
        }

        Application::default().send_notification(Some(id), &notification);
    }

    /// Whether the room is currently displayed in an active window for this
    /// session.
    fn is_room_currently_active(session_id: &str, room_id: &RoomId) -> bool {
        let app = Application::default();
        let window = app.active_window().and_downcast::<Window>();

        window.is_some_and(|w| {
            w.is_active()
                && w.current_session_id().as_deref() == Some(session_id)
                && w.session_view()
                    .selected_room()
                    .is_some_and(|r| r.room_id() == room_id)
        })
    }

    /// Draw and track a resolved push notification.
    fn present_resolved_notification(
        &self,
        session_id: &str,
        resolved: ResolvedPushNotification,
        icon: Option<&gdk::Texture>,
    ) {
        let kind = if let Some(call) = &resolved.incoming_call {
            NotificationKind::IncomingCall {
                room_id: &resolved.room_id,
                call,
            }
        } else if resolved.is_invite {
            NotificationKind::Other
        } else {
            NotificationKind::Message {
                room_id: &resolved.room_id,
            }
        };

        Self::send_notification(
            &resolved.id,
            &resolved.title,
            &resolved.body,
            session_id,
            &resolved.intent,
            icon,
            kind,
        );

        if resolved.incoming_call.is_some() {
            self.start_ringing(resolved, icon);
            return;
        }

        self.imp()
            .push
            .borrow_mut()
            .entry(resolved.room_id)
            .or_default()
            .insert(resolved.id);
    }

    /// Track the incoming call with the given notification, until it is
    /// answered, declined or missed.
    fn start_ringing(&self, mut resolved: ResolvedPushNotification, icon: Option<&gdk::Texture>) {
        let Some(call) = resolved.incoming_call.take() else {
            return;
        };

        let room_id = resolved.room_id.clone();
        let notification_id = resolved.id.clone();
        resolved.body = call.missed_body;

        glib::timeout_add_local_once(
            call.rings_for,
            clone!(
                #[weak(rename_to = obj)]
                self,
                #[strong]
                room_id,
                #[strong]
                notification_id,
                move || {
                    // Another call might be ringing by now.
                    let is_ringing = obj
                        .imp()
                        .ringing_calls
                        .borrow()
                        .get(&room_id)
                        .is_some_and(|call| call.notification_id == notification_id);
                    if is_ringing {
                        obj.miss_call(&room_id);
                    }
                }
            ),
        );

        let previous_call = self.imp().ringing_calls.borrow_mut().insert(
            room_id,
            RingingCall {
                notification_id: notification_id.clone(),
                missed: resolved,
                icon: icon.cloned(),
            },
        );

        // The same event might have been received twice, then the notification was
        // replaced.
        if let Some(call) = previous_call
            && call.notification_id != notification_id
        {
            Application::default().withdraw_notification(&call.notification_id);
        }
    }

    /// Stop ringing for the call in the room with the given ID, if any,
    /// because it was answered or declined.
    pub(crate) fn withdraw_call(&self, room_id: &RoomId) {
        let call = self.imp().ringing_calls.borrow_mut().remove(room_id);

        if let Some(call) = call {
            Application::default().withdraw_notification(&call.notification_id);
        }
    }

    /// Stop ringing for the call in the room with the given ID, if any,
    /// because it ended or it rang for long enough.
    ///
    /// The notification is replaced with one that says that there was a call.
    pub(crate) fn miss_call(&self, room_id: &RoomId) {
        let call = self.imp().ringing_calls.borrow_mut().remove(room_id);

        let Some(call) = call else {
            return;
        };
        let Some(session) = self.session() else {
            return;
        };

        self.present_resolved_notification(session.session_id(), call.missed, call.icon.as_ref());
    }

    /// Decline the call that was announced by the event with the given ID.
    ///
    /// This also tells the caller and our other devices (MSC4310).
    pub(crate) async fn decline_call(&self, room_id: &RoomId, event_id: OwnedEventId) {
        self.withdraw_call(room_id);

        let Some(matrix_room) = self
            .session()
            .and_then(|session| session.client().get_room(room_id))
        else {
            return;
        };

        let handle = spawn_tokio!(async move {
            matrix_room
                .send(RtcDeclineEventContent::new(event_id))
                .await
        });

        if let Err(error) = handle.await.expect("task was not aborted") {
            warn!("Could not decline call: {error}");
        }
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

        let Some(room) = session
            .room_list()
            .get_wait(room_id, Some(Duration::from_secs(10)))
            .await
        else {
            warn!("Could not display notification for missing room {room_id}");
            return;
        };

        if !room.is_room_info_initialized() {
            // Wait for the room to finish initializing, otherwise we will not have the
            // display name or the avatar.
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
        let handle =
            spawn_tokio!(async move { matrix_room.get_member_no_sync(&owned_sender_id).await });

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

        let Some(resolved) = resolve_push_notification(PushNotificationInput {
            session_id,
            own_user_id: session.user_id(),
            room_id: room.room_id(),
            room_display_name: room.display_name(),
            is_direct,
            sender_name: &sender_name,
            event: &event,
            now: MilliSecondsSinceUnixEpoch::now(),
            fallback_id: None,
        }) else {
            return;
        };

        let inhibit_image =
            resolved.is_invite && !session.global_account_data().invite_avatars_enabled();
        let icon = room.avatar_data().as_notification_icon(inhibit_image).await;

        self.present_resolved_notification(session_id, resolved, icon.as_ref());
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

        let Some(resolved) = resolve_push_notification(PushNotificationInput {
            session_id,
            own_user_id: session.user_id(),
            room_id,
            room_display_name,
            is_direct: item.is_direct_message_room,
            sender_name: &sender_name,
            event: &event,
            now: MilliSecondsSinceUnixEpoch::now(),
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

        self.present_resolved_notification(session_id, resolved, icon.as_ref());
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
            // Translators: Do NOT translate the content between '{' and '}', this is a
            // variable name.
            "{user} sent a verification request",
            &[("user", &user.display_name())],
        );

        let icon = user.avatar_data().as_notification_icon(false).await;

        let id = format!("{session_id}//{room_id}//{user_id}//{flow_id}");
        Self::send_notification(
            &id,
            &title,
            &body,
            session_id,
            &SessionIntent::ShowIdentityVerification(verification.key()),
            icon.as_ref(),
            NotificationKind::Other,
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
            // Translators: Do NOT translate the content between '{' and '}', this is a
            // variable name.
            "Verify your new session “{name}”",
            &[("name", display_name)],
        );

        let id = format!("{session_id}//{other_device_id}//{flow_id}");

        Self::send_notification(
            &id,
            &title,
            &body,
            session_id,
            &SessionIntent::ShowIdentityVerification(verification.key()),
            None,
            NotificationKind::Other,
        );

        self.imp()
            .identity_verifications
            .borrow_mut()
            .insert(verification.key(), id);
    }

    /// Ask the system to remove the known notifications for the room with the
    /// given ID, including the one of a call that is ringing.
    ///
    /// Only the notifications that were shown since the application's startup
    /// are known, older ones might still be present.
    pub(crate) fn withdraw_all_for_room(&self, room_id: &RoomId) {
        self.withdraw_call(room_id);
        self.withdraw_read_for_room(room_id);
    }

    /// Ask the system to remove the known notifications for the room with the
    /// given ID, because its messages were read.
    ///
    /// Reading the messages does not answer a call, so a call that is ringing
    /// keeps its notification.
    pub(crate) fn withdraw_read_for_room(&self, room_id: &RoomId) {
        if let Some(notifications) = self.imp().push.borrow_mut().remove(room_id) {
            let app = Application::default();

            for id in notifications {
                app.withdraw_notification(&id);
            }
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

        for id in self.imp().push.take().values().flatten() {
            app.withdraw_notification(id);
        }
        for call in self.imp().ringing_calls.take().values() {
            app.withdraw_notification(&call.notification_id);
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
    /// The current time, to know whether a call is still ringing.
    pub(crate) now: MilliSecondsSinceUnixEpoch,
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
    /// The data of the incoming call, if this is a call that is ringing.
    pub(crate) incoming_call: Option<IncomingCall>,
}

/// The data of an incoming call that is ringing.
#[derive(Debug)]
pub(crate) struct IncomingCall {
    /// The ID of the event that announced the call.
    pub(crate) event_id: OwnedEventId,
    /// How long the call should still ring.
    pub(crate) rings_for: Duration,
    /// The body of the notification when the call was not answered.
    pub(crate) missed_body: String,
    /// The intent to accept the call.
    pub(crate) accept_intent: SessionIntent,
}

/// The kinds of notifications, which offer different buttons.
#[derive(Debug, Clone, Copy)]
enum NotificationKind<'a> {
    /// A message in the given room.
    Message { room_id: &'a RoomId },
    /// A call that is ringing in the given room.
    IncomingCall {
        room_id: &'a RoomId,
        call: &'a IncomingCall,
    },
    /// Anything else.
    Other,
}

/// Resolve a Matrix notification event into plain notification fields.
///
/// Always derives the notification ID from the event ID when present, never
/// from whether the event came from sync or `NotificationClient`, so duplicate
/// deliveries replace each other cleanly.
pub(crate) fn resolve_push_notification(
    input: PushNotificationInput<'_>,
) -> Option<ResolvedPushNotification> {
    let mut incoming_call = None;
    let (body, is_invite) =
        // These are ordered by the likelihood of an event being of the type to reduce checking
        // in the common case.
        if let Some(body) =
            message_notification_body(input.event, input.sender_name, !input.is_direct)
        {
            (body, false)
        } else if let Some(call) =
            call_notification(input.event, input.sender_name, input.is_direct, input.now)
        {
            if let Some((event_id, rings_for)) = input
                .event
                .event_id()
                .map(ToOwned::to_owned)
                .zip(call.rings_for)
            {
                incoming_call = Some(IncomingCall {
                    event_id,
                    rings_for,
                    missed_body: call.missed_body,
                    accept_intent: SessionIntent::ShowRoomCall(MatrixIdUri::Room(
                        MatrixRoomIdUri {
                            id: input.room_id.to_owned().into(),
                            via: vec![],
                        },
                    )),
                });
                (call.ringing_body, false)
            } else {
                (call.missed_body, false)
            }
        } else if let Some(body) =
            own_invite_notification_body(input.event, input.sender_name, input.own_user_id)
        {
            (body, true)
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

    Some(ResolvedPushNotification {
        id,
        room_id,
        title: input.room_display_name,
        body,
        is_invite,
        intent: SessionIntent::ShowMatrixId(matrix_uri),
        incoming_call,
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

            let body = match message.msgtype {
                MessageType::Audio(_) => {
                    gettext_f("{user} sent an audio file.", &[("user", sender_name)])
                }
                MessageType::Emote(content) => format!("{sender_name} {}", content.body),
                MessageType::File(_) => gettext_f("{user} sent a file.", &[("user", sender_name)]),
                MessageType::Image(_) => {
                    gettext_f("{user} sent an image.", &[("user", sender_name)])
                }
                MessageType::Location(_) => {
                    gettext_f("{user} sent their location.", &[("user", sender_name)])
                }
                MessageType::Notice(content) => {
                    text_event_body(content.body, sender_name, show_sender)
                }
                MessageType::ServerNotice(content) => {
                    text_event_body(content.body, sender_name, show_sender)
                }
                MessageType::Text(content) => {
                    text_event_body(content.body, sender_name, show_sender)
                }
                MessageType::Video(_) => {
                    gettext_f("{user} sent a video.", &[("user", sender_name)])
                }
                _ => return None,
            };
            Some(body)
        }
        AnyMessageLikeEventContent::Sticker(_) => Some(gettext_f(
            "{user} sent a sticker.",
            &[("user", sender_name)],
        )),
        AnyMessageLikeEventContent::RoomEncrypted(_) => Some(gettext("New message")),
        _ => None,
    }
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
        // Translators: Do NOT translate the content between '{' and '}', this is a
        // variable name.
        Some(gettext_f("{user} invited you", &[("user", sender_name)]))
    } else {
        None
    }
}

/// The text and state of the notification of a call.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CallNotification {
    /// The body to show while the call is ringing.
    pub(crate) ringing_body: String,
    /// The body to show when the call is not ringing.
    pub(crate) missed_body: String,
    /// How long the call should still ring.
    ///
    /// This is `None` if the caller did not ask to ring or if the call stopped
    /// ringing already.
    pub(crate) rings_for: Option<Duration>,
}

/// Generate the notification for the given event, if it announces a call
/// (MSC4075).
///
/// The bodies are localized.
///
/// Returns `None` if the event does not announce a call.
pub(crate) fn call_notification(
    event: &AnySyncOrStrippedTimelineEvent,
    sender_name: &str,
    from_dm_room: bool,
    now: MilliSecondsSinceUnixEpoch,
) -> Option<CallNotification> {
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

    let is_video = matches!(content.call_intent, Some(CallIntent::Video));
    let user = [("user", sender_name)];

    let ringing_body = match (is_video, from_dm_room) {
        (true, true) => gettext("Incoming video call"),
        // Translators: Do NOT translate the content between '{' and '}', this
        // is a variable name.
        (true, false) => gettext_f("Incoming video call from {user}", &user),
        (false, true) => gettext("Incoming call"),
        // Translators: Do NOT translate the content between '{' and '}', this
        // is a variable name.
        (false, false) => gettext_f("Incoming call from {user}", &user),
    };
    let missed_body = if is_video {
        // Translators: Do NOT translate the content between '{' and '}', this
        // is a variable name.
        gettext_f("{user} started a video call", &user)
    } else {
        // Translators: Do NOT translate the content between '{' and '}', this
        // is a variable name.
        gettext_f("{user} started a call", &user)
    };

    let rings_for = (content.notification_type == NotificationType::Ring)
        .then(|| {
            let expires_at = content.expiration_ts(message_event.origin_server_ts(), None);
            u64::from(expires_at.get().saturating_sub(now.get()))
        })
        .filter(|millis| *millis > 0)
        // The lifetime comes from the caller, do not let it ring forever.
        .map(|millis| Duration::from_millis(millis).min(MAX_RING_DURATION));

    Some(CallNotification {
        ringing_body,
        missed_body,
        rings_for,
    })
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
            now: MilliSecondsSinceUnixEpoch::now(),
            fallback_id: Some("unused"),
        })
        .expect("DM message should resolve");

        assert_eq!(dm.title, "Alice");
        assert_eq!(dm.body, "Hello there");
        assert!(!dm.is_invite);
        assert!(dm.incoming_call.is_none());
        assert!(matches!(dm.intent, SessionIntent::ShowMatrixId(_)));

        let group = resolve_push_notification(PushNotificationInput {
            session_id: "sess1",
            own_user_id: user_id!("@bob:example.org"),
            room_id: room_id!("!room:example.org"),
            room_display_name: "General".to_owned(),
            is_direct: false,
            sender_name: "Alice",
            event: &event,
            now: MilliSecondsSinceUnixEpoch::now(),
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
            now: MilliSecondsSinceUnixEpoch::now(),
            fallback_id: None,
        })
        .expect("undecrypted message should resolve to generic fallback");

        assert_eq!(resolved.title, "Encrypted Room");
        assert_eq!(resolved.body, "New message");
        assert!(!resolved.is_invite);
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
            now: MilliSecondsSinceUnixEpoch::now(),
            fallback_id: Some("fixed-suffix"),
        })
        .expect("invite should resolve");

        assert!(resolved.is_invite);
        assert_eq!(resolved.body, "Alice invited you");
        assert!(resolved.id.ends_with("//fixed-suffix"));
    }

    /// The event announcing a call at the timestamp 100 000, that rings for 30
    /// seconds.
    fn call_event(notification_type: &str, intent: &str) -> AnySyncOrStrippedTimelineEvent {
        sync_event(json!({
            "event_id": "$call1",
            "origin_server_ts": 100_000,
            "sender": "@alice:example.org",
            "type": "org.matrix.msc4075.rtc.notification",
            "content": {
                "sender_ts": 100_000,
                "lifetime": 30_000,
                "notification_type": notification_type,
                "m.call.intent": intent,
                "m.mentions": { "user_ids": ["@bob:example.org"] },
            }
        }))
    }

    fn at(millis: u32) -> MilliSecondsSinceUnixEpoch {
        MilliSecondsSinceUnixEpoch(millis.into())
    }

    fn resolve_call(
        event: &AnySyncOrStrippedTimelineEvent,
        now: MilliSecondsSinceUnixEpoch,
    ) -> ResolvedPushNotification {
        resolve_push_notification(PushNotificationInput {
            session_id: "sess1",
            own_user_id: user_id!("@bob:example.org"),
            room_id: room_id!("!room:example.org"),
            room_display_name: "Alice".to_owned(),
            is_direct: true,
            sender_name: "Alice",
            event,
            now,
            fallback_id: None,
        })
        .expect("call should resolve")
    }

    #[test]
    fn a_call_rings_until_the_end_of_its_lifetime() {
        let resolved = resolve_call(&call_event("ring", "video"), at(110_000));
        assert_eq!(resolved.body, "Incoming video call");

        let call = resolved.incoming_call.expect("call should be ringing");
        assert_eq!(call.rings_for, Duration::from_secs(20));
        assert_eq!(call.event_id, "$call1");
        assert_eq!(call.missed_body, "Alice started a video call");
    }

    #[test]
    fn an_old_call_does_not_ring() {
        // As when the app starts after someone called.
        for now in [130_000, 4_000_000] {
            let resolved = resolve_call(&call_event("ring", "audio"), at(now));
            assert_eq!(resolved.body, "Alice started a call");
            assert!(resolved.incoming_call.is_none());
        }
    }

    #[test]
    fn a_silent_call_notification_does_not_ring() {
        let resolved = resolve_call(&call_event("notification", "audio"), at(110_000));
        assert_eq!(resolved.body, "Alice started a call");
        assert!(resolved.incoming_call.is_none());
    }

    #[test]
    fn a_call_does_not_ring_forever() {
        // The clock of this device is late.
        let call = call_notification(&call_event("ring", "audio"), "Alice", true, at(0))
            .expect("event should be a call");
        assert_eq!(call.rings_for, Some(Duration::from_secs(120)));
    }
}
