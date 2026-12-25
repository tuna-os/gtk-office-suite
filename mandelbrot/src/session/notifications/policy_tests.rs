//! Tests of the notification policy through the two entry points for push
//! notifications, with a minimal homeserver.

use std::sync::{Arc, Mutex};

use futures_util::{
    future::{Either, select},
    pin_mut,
};
use matrix_sdk::{
    Client, SessionMeta, SessionTokens, authentication::matrix::MatrixSession,
    config::SyncSettings, deserialized_responses::RawAnySyncOrStrippedTimelineEvent,
    store::RoomLoadSettings,
};
use ruma::{
    owned_device_id, owned_mxc_uri, owned_user_id,
    push::{HighlightTweakValue, Tweak},
    room_id,
};
use serde_json::{Value as JsonValue, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Notify,
};

use super::{notification_policy::NotificationPolicy, *};
use crate::components::{AvatarImage, AvatarUriSource};

/// The user of `Session::new_for_tests()`.
const OWN_USER: &str = "@user:matrix.example";
pub(super) const ALICE: &str = "@alice:matrix.example";
const CAROL: &str = "@carol:matrix.example";

/// The policies, in the order of the results in the tests.
const POLICIES: [NotificationPolicy; 3] = [
    NotificationPolicy::All,
    NotificationPolicy::Mentions,
    NotificationPolicy::None,
];

/// Shown under every policy.
const ALWAYS: [bool; 3] = [true, true, true];
/// Shown unless the policy is `none`.
const ADDRESSED: [bool; 3] = [true, true, false];
/// Only shown when the policy is `all`.
const OTHER: [bool; 3] = [true, false, false];

pub(super) fn test_room_id() -> &'static RoomId {
    room_id!("!room:matrix.example")
}

/// A room as the homeserver describes it.
#[derive(Debug, Clone, Copy)]
pub(super) struct TestRoom {
    /// Whether the room is a direct chat with Alice.
    pub(super) is_direct: bool,
    /// Whether the homeserver sends our own member. The SDK cannot determine
    /// push actions without it.
    pub(super) has_own_member: bool,
    /// What limits our own messages.
    pub(super) sending: Sending,
}

/// What limits the messages of our own user in a room.
#[derive(Debug, Clone, Copy)]
pub(super) enum Sending {
    /// Nothing.
    Free,
    /// The power levels do not let our user send messages.
    ReadOnly,
    /// The room was replaced by another one.
    Tombstoned,
    /// A bridge that does not support replies, and only short messages.
    Bridged,
    /// The power levels have not been synced.
    NoPowerLevels,
}

/// The messages that a homeserver received, as pairs of the path of the request
/// and the content of the event.
pub(super) type SentMessages = Arc<Mutex<Vec<(String, JsonValue)>>>;

pub(super) const GROUP: TestRoom = TestRoom {
    is_direct: false,
    has_own_member: true,
    sending: Sending::Free,
};
const DIRECT: TestRoom = TestRoom {
    is_direct: true,
    has_own_member: true,
    sending: Sending::Free,
};
const GROUP_WITHOUT_PUSH_ACTIONS: TestRoom = TestRoom {
    is_direct: false,
    has_own_member: false,
    sending: Sending::Free,
};

impl TestRoom {
    fn state(self) -> Vec<JsonValue> {
        let state_event = |event_type: &str, state_key: &str, content: JsonValue| {
            json!({
                "event_id": format!("$state-{event_type}-{}", state_key.replace(['@', ':'], "-")),
                "origin_server_ts": 1,
                "sender": ALICE,
                "type": event_type,
                "state_key": state_key,
                "content": content,
            })
        };

        let power_levels = match self.sending {
            Sending::ReadOnly => json!({ "events_default": 50 }),
            _ => json!({}),
        };
        let mut state = vec![
            state_event("m.room.create", "", json!({ "room_version": "10" })),
            state_event("m.room.member", ALICE, json!({ "membership": "join" })),
        ];
        if !matches!(self.sending, Sending::NoPowerLevels) {
            state.push(state_event("m.room.power_levels", "", power_levels));
        }
        if !self.is_direct {
            state.push(state_event(
                "m.room.member",
                CAROL,
                json!({ "membership": "join" }),
            ));
        }
        if self.has_own_member {
            state.push(state_event(
                "m.room.member",
                OWN_USER,
                json!({ "membership": "join" }),
            ));
        }
        match self.sending {
            Sending::Free | Sending::ReadOnly | Sending::NoPowerLevels => {}
            Sending::Tombstoned => state.push(state_event(
                "m.room.tombstone",
                "",
                json!({ "body": "Replaced", "replacement_room": "!new:matrix.example" }),
            )),
            Sending::Bridged => state.extend([
                state_event(
                    "m.bridge",
                    "network",
                    json!({
                        "bridgebot": ALICE,
                        "protocol": { "id": "network" },
                        "channel": { "id": "channel" },
                    }),
                ),
                state_event(
                    "com.beeper.room_features",
                    "network",
                    json!({ "max_text_length": 6, "reply": 0 }),
                ),
            ]),
        }
        state
    }

    fn account_data(self) -> Vec<JsonValue> {
        let rule = |id: &str, conditions: JsonValue, actions: JsonValue| {
            json!({
                "rule_id": id,
                "default": false,
                "enabled": true,
                "conditions": conditions,
                "actions": actions,
            })
        };
        let is_type = |event_type: &str| json!([{ "kind": "event_match", "key": "type", "pattern": event_type }]);

        let mut account_data = vec![json!({
            "type": "m.push_rules",
            "content": { "global": {
                "override": [rule(
                    "mention",
                    json!([{
                        "kind": "event_property_contains",
                        "key": "content.m\\.mentions.user_ids",
                        "value": OWN_USER,
                    }]),
                    json!(["notify", { "set_tweak": "highlight" }]),
                )],
                "underride": [
                    rule("message", is_type("m.room.message"), json!(["notify"])),
                    rule("call", is_type("m.rtc.notification"), json!(["notify"])),
                ],
            }},
        })];
        if self.is_direct {
            account_data.push(json!({
                "type": "m.direct",
                "content": { ALICE: [test_room_id()] },
            }));
        }
        account_data
    }

    /// The response to the given request, if the homeserver supports it.
    fn respond(self, path: &str) -> Option<JsonValue> {
        if path == "/_matrix/client/versions" {
            return Some(json!({
                "versions": ["v1.11"],
                "unstable_features": { "org.matrix.simplified_msc3575": true },
            }));
        }
        if path.ends_with("simplified_msc3575/sync") {
            return Some(json!({
                "pos": "1",
                "lists": { "invites": { "count": 0 } },
                "rooms": { test_room_id().as_str(): {
                    "initial": true,
                    "name": "Room",
                    "required_state": self.state(),
                    "timeline": timeline(),
                    "joined_count": 3,
                    "invited_count": 0,
                }},
                "extensions": { "account_data": { "global": self.account_data() } },
            }));
        }
        if path == "/_matrix/client/v3/sync" {
            return Some(json!({
                "next_batch": "1",
                "account_data": { "events": self.account_data() },
                "rooms": { "join": { test_room_id().as_str(): {
                    "state": { "events": self.state() },
                }}},
            }));
        }

        let (_, event_id) = path.split_once("/event/")?;
        let event_id = event_id.replace("%24", "$");
        timeline()
            .into_iter()
            .find(|event| event["event_id"] == event_id)
    }
}

/// The content that puts a message in the thread with the given root.
fn thread_message(root_id: &str) -> JsonValue {
    json!({ "m.relates_to": {
        "rel_type": "m.thread",
        "event_id": root_id,
        "is_falling_back": true,
        "m.in_reply_to": { "event_id": root_id },
    }})
}

/// The events of the room.
pub(super) fn timeline() -> Vec<JsonValue> {
    let event = |id: &str, sender: &str, event_type: &str, content: JsonValue| {
        json!({
            "event_id": id,
            "origin_server_ts": 1000,
            "sender": sender,
            "type": event_type,
            "content": content,
        })
    };
    let text = |id: &str, sender: &str, extra: JsonValue| {
        let mut content = json!({ "msgtype": "m.text", "body": "Hello" });
        if let JsonValue::Object(extra) = extra {
            content.as_object_mut().unwrap().extend(extra);
        }
        event(id, sender, "m.room.message", content)
    };
    let reply_to = |id: &str| json!({ "m.relates_to": { "m.in_reply_to": { "event_id": id } } });

    vec![
        text("$own", OWN_USER, json!({})),
        text("$carols", CAROL, json!({})),
        text("$plain", ALICE, json!({})),
        text(
            "$mention",
            ALICE,
            json!({ "m.mentions": { "user_ids": [OWN_USER] } }),
        ),
        text("$reply-to-own", ALICE, reply_to("$own")),
        text("$reply-to-carol", ALICE, reply_to("$carols")),
        text("$reply-to-missing", ALICE, reply_to("$missing")),
        text("$threaded", ALICE, thread_message("$root")),
        event(
            "$call",
            ALICE,
            "m.rtc.notification",
            json!({ "sender_ts": 1000, "lifetime": 30000, "notification_type": "ring" }),
        ),
    ]
}

/// Read an HTTP request, and return its path without the query, and its body.
async fn read_request(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut request = Vec::new();
    loop {
        let mut buf = [0; 4096];
        let n = stream.read(&mut buf).await.ok()?;
        if n == 0 {
            return None;
        }
        request.extend_from_slice(&buf[..n]);

        let Some(head_len) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&request[..head_len]).to_ascii_lowercase();
        let body_len = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .map_or(0, |len| len.trim().parse::<usize>().unwrap());
        if request.len() < head_len + 4 + body_len {
            continue;
        }

        let head = String::from_utf8_lossy(&request[..head_len]);
        let target = head.split_whitespace().nth(1)?;
        let path = target.split('?').next()?.to_owned();
        return Some((path, request[head_len + 4..].to_vec()));
    }
}

/// Holds back the responses of the homeserver to some requests.
pub(super) struct Gate {
    /// The requests to hold back are those whose path contains this.
    path: &'static str,
    /// Notified when such a request arrives.
    pub(super) requested: Notify,
    /// Notified to let the response go.
    pub(super) released: Notify,
}

impl Gate {
    pub(super) fn new(path: &'static str) -> Arc<Self> {
        Arc::new(Self {
            path,
            requested: Notify::new(),
            released: Notify::new(),
        })
    }
}

/// Serve the given room, and return the URL of the homeserver.
///
/// Messages are refused if there is nowhere to record them.
async fn serve(room: TestRoom, gate: Option<Arc<Gate>>, sent: Option<SentMessages>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let gate = gate.clone();
            let sent = sent.clone();
            tokio::spawn(async move {
                let Some((path, body)) = read_request(&mut stream).await else {
                    return;
                };
                if let Some(gate) = gate.filter(|gate| path.contains(gate.path)) {
                    gate.requested.notify_one();
                    gate.released.notified().await;
                }
                let response = match sent.filter(|_| path.contains("/send/m.room.message/")) {
                    Some(sent) => {
                        let content = serde_json::from_slice(&body).unwrap();
                        sent.lock().unwrap().push((path, content));
                        Some(json!({ "event_id": "$sent" }))
                    }
                    None => room.respond(&path),
                };
                let (status, body) = match response {
                    Some(body) => ("200 OK", body),
                    None => (
                        "404 Not Found",
                        json!({ "errcode": "M_NOT_FOUND", "error": "Not found" }),
                    ),
                };
                let body = body.to_string();
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    url
}

/// A session that synced the given room.
async fn session(room: TestRoom) -> Session {
    gated_session(room, None).await
}

/// A session that synced the given room, from a homeserver that records the
/// messages it receives, or refuses them.
pub(super) async fn sending_session(room: TestRoom, sent: Option<SentMessages>) -> Session {
    session_with(room, None, sent).await
}

/// A session that synced the given room, from a homeserver with the given gate.
async fn gated_session(room: TestRoom, gate: Option<Arc<Gate>>) -> Session {
    session_with(room, gate, None).await
}

pub(super) async fn session_with(
    room: TestRoom,
    gate: Option<Arc<Gate>>,
    sent: Option<SentMessages>,
) -> Session {
    // The app does this at startup.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let (client, rooms) = spawn_tokio!(async move {
        let client = Client::builder()
            .homeserver_url(serve(room, gate, sent).await)
            .build()
            .await
            .unwrap();
        client
            .matrix_auth()
            .restore_session(
                MatrixSession {
                    meta: SessionMeta {
                        user_id: owned_user_id!("@user:matrix.example"),
                        device_id: owned_device_id!("DEVICE"),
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
        let response = client.sync_once(SyncSettings::default()).await.unwrap();
        (client, response.rooms)
    })
    .await
    .unwrap();

    let session = Session::with_client_for_tests(client);
    session.room_list().handle_room_updates(rooms);
    session
        .notifications()
        .settings()
        .enable_account_for_tests();
    assert!(session.notifications().enabled());
    session
}

/// Which of the policies let a notification be shown by `show`.
async fn shown<F: AsyncFn(&Notifications)>(session: &Session, show: F) -> [bool; 3] {
    let notifications = session.notifications();
    let mut shown = [false; 3];

    for (policy, shown) in POLICIES.into_iter().zip(&mut shown) {
        notifications.imp().policy.set_for_tests(policy);
        show(&notifications).await;
        *shown = !notifications.imp().push.take().is_empty();
    }

    shown
}

/// Which of the policies let `show_push` show the given event.
async fn shown_by_sync(
    session: &Session,
    event: RawAnySyncOrStrippedTimelineEvent,
    actions: Vec<Action>,
) -> [bool; 3] {
    let matrix_room = session.client().get_room(test_room_id()).unwrap();

    shown(session, async |notifications| {
        let notification = Notification {
            actions: actions.clone(),
            event: event.clone(),
        };
        notifications
            .show_push(notification, matrix_room.clone())
            .await;
    })
    .await
}

/// Which of the policies let `show_push` show the event of the timeline with
/// the given ID.
async fn message_shown_by_sync(
    session: &Session,
    event_id: &str,
    actions: Vec<Action>,
) -> [bool; 3] {
    shown_by_sync(session, sync_event(event_id), actions).await
}

/// The event of the timeline with the given ID, as the sync handler gets it.
fn sync_event(event_id: &str) -> RawAnySyncOrStrippedTimelineEvent {
    let event = timeline()
        .into_iter()
        .find(|event| event["event_id"] == event_id)
        .unwrap();
    RawAnySyncOrStrippedTimelineEvent::Sync(serde_json::from_value(event).unwrap())
}

/// Which of the policies let `show_push_for_event` show the event with the
/// given ID.
async fn shown_by_push(session: &Session, event_id: &str) -> [bool; 3] {
    let event_id = EventId::parse(event_id).unwrap();

    shown(session, async |notifications| {
        notifications
            .show_push_for_event(test_room_id(), &event_id)
            .await;
    })
    .await
}

fn highlight() -> Vec<Action> {
    vec![
        Action::Notify,
        Action::SetTweak(Tweak::Highlight(HighlightTweakValue::Yes)),
    ]
}

#[gtk::test]
async fn sync_notifications_follow_the_policy() {
    let group = session(GROUP).await;

    for (event_id, actions, expected) in [
        ("$plain", vec![Action::Notify], OTHER),
        ("$mention", highlight(), ADDRESSED),
        ("$reply-to-own", vec![Action::Notify], ADDRESSED),
        ("$reply-to-carol", vec![Action::Notify], OTHER),
        ("$reply-to-missing", vec![Action::Notify], OTHER),
        ("$call", vec![Action::Notify], ALWAYS),
    ] {
        assert_eq!(
            message_shown_by_sync(&group, event_id, actions).await,
            expected,
            "{event_id}"
        );
    }

    let invite = serde_json::from_value(json!({
        "sender": ALICE,
        "state_key": OWN_USER,
        "type": "m.room.member",
        "content": { "membership": "invite" },
    }))
    .unwrap();
    let invite = RawAnySyncOrStrippedTimelineEvent::Stripped(invite);
    assert_eq!(
        shown_by_sync(&group, invite, vec![Action::Notify]).await,
        ADDRESSED,
        "invite"
    );

    let direct = session(DIRECT).await;
    assert_eq!(
        message_shown_by_sync(&direct, "$plain", vec![Action::Notify]).await,
        ADDRESSED,
        "message in a direct chat"
    );
}

#[gtk::test]
async fn pushed_notifications_follow_the_policy() {
    let group = session(GROUP).await;

    for (event_id, expected) in [
        ("$plain", OTHER),
        ("$mention", ADDRESSED),
        ("$reply-to-own", ADDRESSED),
        ("$reply-to-carol", OTHER),
        ("$reply-to-missing", OTHER),
        ("$call", ALWAYS),
    ] {
        assert_eq!(
            shown_by_push(&group, event_id).await,
            expected,
            "{event_id}"
        );
    }

    let direct = session(DIRECT).await;
    assert_eq!(
        shown_by_push(&direct, "$plain").await,
        ADDRESSED,
        "message in a direct chat"
    );
}

/// Without push actions, a message cannot be recognized as a mention, so
/// `mentions` silences it like any other message.
#[gtk::test]
async fn pushed_notifications_without_push_actions_are_not_mentions() {
    let session = session(GROUP_WITHOUT_PUSH_ACTIONS).await;

    for (event_id, expected) in [
        ("$plain", OTHER),
        // Proves that the push actions are unknown: they would highlight it.
        ("$mention", OTHER),
        // These do not depend on the push actions.
        ("$reply-to-own", ADDRESSED),
        ("$call", ALWAYS),
    ] {
        assert_eq!(
            shown_by_push(&session, event_id).await,
            expected,
            "{event_id}"
        );
    }
}

/// The entry points for push notifications.
#[derive(Debug, Clone, Copy)]
pub(super) enum EntryPoint {
    /// `show_push`.
    Sync,
    /// `show_push_for_event`.
    Push,
}

impl EntryPoint {
    pub(super) const ALL: [Self; 2] = [Self::Sync, Self::Push];

    /// Ask to show the event of the timeline with the given ID.
    pub(super) async fn show(self, session: &Session, event_id: &str) {
        let notifications = session.notifications();
        match self {
            Self::Sync => {
                let notification = Notification {
                    actions: if event_id == "$mention" {
                        highlight()
                    } else {
                        vec![Action::Notify]
                    },
                    event: sync_event(event_id),
                };
                let matrix_room = session.client().get_room(test_room_id()).unwrap();
                notifications.show_push(notification, matrix_room).await;
            }
            Self::Push => {
                let event_id = EventId::parse(event_id).unwrap();
                notifications
                    .show_push_for_event(test_room_id(), &event_id)
                    .await;
            }
        }
    }

    /// Whether the given event is shown when the policy changes while the
    /// request that the gate holds back is pending.
    ///
    /// `during` is called while the request is pending too.
    async fn shown_after_change(
        self,
        session: &Session,
        event_id: &str,
        gate: &Gate,
        (before, after): (NotificationPolicy, NotificationPolicy),
        during: impl FnOnce(),
    ) -> bool {
        let notifications = session.notifications();
        let policy = &notifications.imp().policy;
        policy.set_for_tests(before);

        let show = self.show(session, event_id);
        let requested = gate.requested.notified();
        pin_mut!(show, requested);

        match select(show, requested).await {
            Either::Left(_) => {
                panic!("{self:?}, {event_id}, {before:?}: should send the request to hold back")
            }
            Either::Right(((), show)) => {
                policy.set_for_tests(after);
                during();
                gate.released.notify_one();
                show.await;
            }
        }

        !notifications.imp().push.take().is_empty()
    }
}

/// The policy that counts is the one when the notification is shown, not the
/// one when the lookup of the replied-to event started.
#[gtk::test]
async fn policy_change_during_reply_lookup_applies() {
    use NotificationPolicy::{All, Mentions, None};

    for entry_point in EntryPoint::ALL {
        for (event_id, replied_to, after, expected) in [
            ("$reply-to-carol", "carols", All, true),
            ("$reply-to-carol", "carols", Mentions, false),
            ("$reply-to-carol", "carols", None, false),
            ("$reply-to-missing", "missing", All, true),
            ("$reply-to-missing", "missing", Mentions, false),
            ("$reply-to-own", "own", All, true),
            ("$reply-to-own", "own", Mentions, true),
            ("$reply-to-own", "own", None, false),
        ] {
            // The SDK may keep the replied-to event, so use a new session every time.
            let gate = Gate::new(replied_to);
            let session = gated_session(GROUP, Some(gate.clone())).await;

            assert_eq!(
                entry_point
                    .shown_after_change(&session, event_id, &gate, (Mentions, after), || {})
                    .await,
                expected,
                "{entry_point:?}, {event_id}, {after:?}"
            );
        }
    }
}

/// The policy that counts is the one when the notification is shown, not the
/// one when its icon started to load.
#[gtk::test]
async fn policy_change_during_icon_load_applies() {
    use NotificationPolicy::{All, Mentions, None};

    let gate = Gate::new("/thumbnail/");
    let session = gated_session(GROUP, Some(gate.clone())).await;
    let room = session.room_list().get(test_room_id()).unwrap();

    // This waits until the room is initialized, which resets its avatar.
    EntryPoint::Sync.show(&session, "$call").await;
    assert!(room.is_room_info_initialized());
    session.notifications().imp().push.take();

    for entry_point in EntryPoint::ALL {
        for (event_id, before, after, expected) in [
            ("$plain", All, None, false),
            ("$plain", All, Mentions, false),
            ("$plain", All, All, true),
            ("$mention", All, None, false),
            ("$mention", All, Mentions, true),
            // Whether this is a reply to us only matters after the change.
            ("$reply-to-own", All, Mentions, true),
            ("$reply-to-carol", All, Mentions, false),
            ("$call", All, None, true),
            ("$plain", Mentions, All, true),
        ] {
            // An image that is not loaded yet.
            room.avatar_data().set_image(Some(AvatarImage::new(
                &session,
                AvatarUriSource::Room,
                Some(owned_mxc_uri!("mxc://matrix.example/avatar")),
                Option::None,
            )));

            // The icon is only drawn when the application has a window.
            let app =
                gtk::Application::new(Option::<&str>::None, gio::ApplicationFlags::NON_UNIQUE);
            app.register(gio::Cancellable::NONE).unwrap();
            app.set_default();
            let window = gtk::Window::builder().application(&app).build();
            WidgetExt::realize(&window);

            let shown = entry_point
                .shown_after_change(&session, event_id, &gate, (before, after), || {
                    // Without a default application, the notification is not sent to the
                    // desktop that runs the tests. GTK might still hold a reference to
                    // ours, so replace it with one that is dropped right away.
                    gio::Application::new(Option::<&str>::None, gio::ApplicationFlags::NON_UNIQUE)
                        .set_default();
                    assert!(gio::Application::default().is_none());
                })
                .await;
            window.destroy();

            assert_eq!(
                shown, expected,
                "{entry_point:?}, {event_id}, {before:?} to {after:?}"
            );
        }
    }
}

/// What is logged on this thread.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Just after login, a room can be known before its power levels are stored.
#[gtk::test]
async fn power_levels_that_are_not_synced_yet_are_not_an_error() {
    let _session = session(TestRoom {
        sending: Sending::NoPowerLevels,
        ..GROUP
    })
    .await;

    // The room loads its permissions when the main loop is idle, so this is
    // set before it does.
    let logs = Logs::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    for _ in 0..1000 {
        let logged = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
        if let Some(line) = logged
            .lines()
            .find(|line| line.contains("room::permissions"))
        {
            assert!(!line.contains("ERROR"), "{line}");
            return;
        }
        glib::timeout_future(Duration::from_millis(10)).await;
    }
    panic!("the room did not try to load its power levels");
}
