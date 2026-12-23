//! Tests of the notification policy through the two entry points for push
//! notifications, with a minimal homeserver.

use matrix_sdk::{
    Client, SessionMeta, SessionTokens, authentication::matrix::MatrixSession,
    config::SyncSettings, deserialized_responses::RawAnySyncOrStrippedTimelineEvent,
    store::RoomLoadSettings,
};
use ruma::{
    owned_device_id, owned_user_id,
    push::{HighlightTweakValue, Tweak},
    room_id,
};
use serde_json::{Value as JsonValue, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use super::{notification_policy::NotificationPolicy, *};

/// The user of `Session::new_for_tests()`.
const OWN_USER: &str = "@user:matrix.example";
const ALICE: &str = "@alice:matrix.example";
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

fn test_room_id() -> &'static RoomId {
    room_id!("!room:matrix.example")
}

/// A room as the homeserver describes it.
#[derive(Debug, Clone, Copy)]
struct TestRoom {
    /// Whether the room is a direct chat with Alice.
    is_direct: bool,
    /// Whether the homeserver sends our own member. The SDK cannot determine
    /// push actions without it.
    has_own_member: bool,
}

const GROUP: TestRoom = TestRoom {
    is_direct: false,
    has_own_member: true,
};
const DIRECT: TestRoom = TestRoom {
    is_direct: true,
    has_own_member: true,
};
const GROUP_WITHOUT_PUSH_ACTIONS: TestRoom = TestRoom {
    is_direct: false,
    has_own_member: false,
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

        let mut state = vec![
            state_event("m.room.create", "", json!({ "room_version": "10" })),
            state_event("m.room.power_levels", "", json!({})),
            state_event("m.room.member", ALICE, json!({ "membership": "join" })),
        ];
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

/// The events of the room.
fn timeline() -> Vec<JsonValue> {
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
        event(
            "$call",
            ALICE,
            "m.rtc.notification",
            json!({ "sender_ts": 1000, "lifetime": 30000, "notification_type": "ring" }),
        ),
    ]
}

/// Read an HTTP request, and return its path without the query.
async fn read_request(stream: &mut TcpStream) -> Option<String> {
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
        return Some(target.split('?').next()?.to_owned());
    }
}

/// Serve the given room, and return the URL of the homeserver.
async fn serve(room: TestRoom) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Some(path) = read_request(&mut stream).await else {
                    return;
                };
                let (status, body) = match room.respond(&path) {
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
    // The app does this at startup.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let (client, rooms) = spawn_tokio!(async move {
        let client = Client::builder()
            .homeserver_url(serve(room).await)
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
    let event = timeline()
        .into_iter()
        .find(|event| event["event_id"] == event_id)
        .unwrap();
    let event = RawAnySyncOrStrippedTimelineEvent::Sync(serde_json::from_value(event).unwrap());
    shown_by_sync(session, event, actions).await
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
