//! Tests of the pinned events of a room, with a minimal homeserver.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use gtk::{glib, prelude::*};
use matrix_sdk::{
    Client, SessionMeta, SessionTokens, authentication::matrix::MatrixSession,
    config::SyncSettings, store::RoomLoadSettings,
};
use matrix_sdk_ui::timeline::TimelineEventItemId;
use ruma::{EventId, OwnedRoomId, RoomId, event_id, owned_device_id, owned_user_id, room_id};
use serde_json::{Value as JsonValue, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use super::{Event, Room, Timeline};
use crate::{session::Session, spawn_tokio};

/// The user of `Session::new_for_tests()`.
const OWN_USER: &str = "@user:matrix.example";
const ALICE: &str = "@alice:matrix.example";

fn test_room_id() -> &'static RoomId {
    room_id!("!room:matrix.example")
}

/// The state of the room on the homeserver.
#[derive(Debug, Default)]
struct ServerState {
    /// The IDs of the pinned events.
    pinned: Vec<String>,
    /// The power level of our own user.
    own_power_level: i64,
    /// The number of sync responses that were sent.
    syncs: u32,
    /// The content of the messages that were sent by our own user.
    sent: Vec<JsonValue>,
    /// The events of Alice that the next sync delivers.
    incoming: Vec<JsonValue>,
    /// The ID that the homeserver gives the room, if not [`test_room_id()`].
    room_id: Option<OwnedRoomId>,
    /// Whether the requests for the events of a thread fail.
    are_relations_failing: bool,
    /// The number of requests for the events of a thread.
    relations_requests: u32,
    /// The response to a request to find an event by timestamp.
    timestamp_to_event_response: Option<(u16, JsonValue)>,
    /// The paths of requests to find an event by timestamp.
    timestamp_to_event_requests: Vec<String>,
    /// The unstable features that `/versions` advertises.
    unstable_features: Vec<String>,
    /// The paths and bodies of the requests that change read markers,
    /// receipts or the unread flag, in order.
    read_requests: Vec<(String, JsonValue)>,
    /// Whether the next request to set the read markers fails.
    fails_next_read_markers: bool,
    /// The next request whose path contains this is not answered until
    /// [`Server::release()`].
    hold_next: Option<&'static str>,
    /// Whether a request is being held.
    is_holding: bool,
    /// The messages before the ones of the syncs, for the next page of the
    /// history.
    older: Vec<JsonValue>,
}

/// The homeserver, that other clients can use too.
#[derive(Debug, Clone, Default)]
pub(crate) struct Server(Arc<Mutex<ServerState>>);

impl Server {
    fn state_event(&self, event_type: &str, state_key: &str, content: &JsonValue) -> JsonValue {
        let syncs = self.0.lock().unwrap().syncs;
        json!({
            "event_id": format!("$state-{syncs}-{event_type}-{}", state_key.replace(['@', ':'], "-")),
            "origin_server_ts": 1,
            "sender": ALICE,
            "type": event_type,
            "state_key": state_key,
            "content": content,
        })
    }

    /// The response to the given request, if the homeserver supports it.
    fn respond(&self, method: &str, path: &str, body: &[u8]) -> Option<JsonValue> {
        if path == "/_matrix/client/versions" {
            let features = self
                .0
                .lock()
                .unwrap()
                .unstable_features
                .iter()
                .map(|feature| (feature.clone(), JsonValue::Bool(true)))
                .collect::<serde_json::Map<_, _>>();
            return Some(json!({ "versions": ["v1.11"], "unstable_features": features }));
        }
        if path == "/_matrix/client/v3/sync" {
            let (pinned, own_power_level, syncs) = {
                let mut state = self.0.lock().unwrap();
                state.syncs += 1;
                (state.pinned.clone(), state.own_power_level, state.syncs)
            };
            let timeline = std::mem::take(&mut self.0.lock().unwrap().incoming);
            let events = [
                self.state_event("m.room.create", "", &json!({ "room_version": "10" })),
                self.state_event("m.room.member", ALICE, &json!({ "membership": "join" })),
                self.state_event("m.room.member", OWN_USER, &json!({ "membership": "join" })),
                self.state_event(
                    "m.room.power_levels",
                    "",
                    &json!({ "users": { ALICE: 100, OWN_USER: own_power_level } }),
                ),
                self.state_event("m.room.pinned_events", "", &json!({ "pinned": pinned })),
            ];
            let mut synced = json!({ "events": timeline });
            if !self.0.lock().unwrap().older.is_empty() {
                synced["limited"] = true.into();
                synced["prev_batch"] = "older".into();
            }
            let room_id = self.0.lock().unwrap().room_id.clone();
            let room_id = room_id.unwrap_or_else(|| test_room_id().to_owned());
            return Some(json!({
                "next_batch": syncs.to_string(),
                "rooms": { "join": { room_id.as_str(): {
                    "state": { "events": events },
                    "timeline": synced,
                } } },
            }));
        }
        if path.ends_with("/read_markers")
            || path.contains("/receipt/")
            || (path.contains("/rooms/") && path.contains("/account_data/"))
        {
            let mut state = self.0.lock().unwrap();
            let content = serde_json::from_slice(body).unwrap_or_default();
            state.read_requests.push((path.to_owned(), content));
            let fails = path.ends_with("/read_markers")
                && std::mem::take(&mut state.fails_next_read_markers);
            return (!fails).then(|| json!({}));
        }
        if path.contains("/state/m.room.pinned_events") {
            let mut state = self.0.lock().unwrap();
            if method == "PUT" {
                let content = serde_json::from_slice::<JsonValue>(body).unwrap();
                state.pinned = serde_json::from_value(content["pinned"].clone()).unwrap();
                return Some(json!({ "event_id": "$new-pins" }));
            }
            // There is no such state in a room until something is pinned.
            return (!state.pinned.is_empty()).then(|| json!({ "pinned": state.pinned }));
        }
        if path.contains("/send/m.room.message/") || path.contains("/send/m.sticker/") {
            let mut state = self.0.lock().unwrap();
            state.sent.push(serde_json::from_slice(body).unwrap());
            return Some(json!({ "event_id": format!("$sent-{}", state.sent.len()) }));
        }
        if path.contains("/relations/") {
            let mut state = self.0.lock().unwrap();
            state.relations_requests += 1;
            if state.are_relations_failing {
                return None;
            }
            return Some(json!({ "chunk": [] }));
        }

        if path.ends_with("/messages") {
            let older = std::mem::take(&mut self.0.lock().unwrap().older);
            return Some(json!({ "chunk": older, "start": "start" }));
        }

        let message = |event_id: &str| {
            let event_id = event_id.replace("%24", "$");
            let mut content = json!({ "msgtype": "m.text", "body": event_id });
            if event_id == "$thread-reply" {
                content["m.relates_to"] =
                    json!({ "rel_type": "m.thread", "event_id": "$thread-root" });
            }
            json!({
                "event_id": event_id,
                "room_id": test_room_id(),
                "origin_server_ts": 1000,
                "sender": ALICE,
                "type": "m.room.message",
                "content": content,
            })
        };
        if let Some((_, event_id)) = path.split_once("/context/") {
            // An event that is not available anymore.
            if event_id.ends_with("gone") {
                return None;
            }
            return Some(json!({
                "event": message(event_id),
                "events_before": [message("$before")],
                "events_after": [message("$after")],
                "start": "start",
                "end": "end",
                "state": [],
            }));
        }
        let (_, event_id) = path.split_once("/event/")?;
        Some(message(event_id))
    }

    /// Answer the request of the given connection.
    async fn answer(&self, mut stream: TcpStream) -> Option<()> {
        let mut request = Vec::new();
        let (head, body_start) = loop {
            let mut buf = [0; 4096];
            let n = stream.read(&mut buf).await.ok().filter(|n| *n > 0)?;
            request.extend_from_slice(&buf[..n]);

            let Some(head_len) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&request[..head_len]).into_owned();
            let body_len = head
                .to_ascii_lowercase()
                .lines()
                .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
                .unwrap_or(0_usize);
            if request.len() >= head_len + 4 + body_len {
                break (head, head_len + 4);
            }
        };

        let mut words = head.split_whitespace();
        let method = words.next()?;
        let request_path = words.next()?;
        let path = request_path.split('?').next()?;
        if path.contains("/context/") && path.ends_with("slow") {
            // The client never gets an answer.
            std::future::pending::<()>().await;
        }
        self.wait_if_held(path).await;
        let timestamp_response = if path.ends_with("/timestamp_to_event") {
            let mut state = self.0.lock().unwrap();
            state
                .timestamp_to_event_requests
                .push(request_path.to_owned());
            state.timestamp_to_event_response.clone()
        } else {
            None
        };
        let (status, body) = if let Some((status, body)) = timestamp_response {
            let status = match status {
                200 => "200 OK",
                404 => "404 Not Found",
                _ => "500 Internal Server Error",
            };
            (status, body)
        } else if path.ends_with("/timestamp_to_event") {
            (
                "404 Not Found",
                json!({ "errcode": "M_NOT_FOUND", "error": "Not found" }),
            )
        } else {
            match self.respond(method, path, &request[body_start..]) {
                Some(body) => ("200 OK", body),
                None => (
                    "404 Not Found",
                    json!({ "errcode": "M_NOT_FOUND", "error": "Not found" }),
                ),
            }
        };
        let body = body.to_string();
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.ok()?;
        stream.shutdown().await.ok()
    }

    /// Delay the answer of the given request, if it is the one to hold.
    async fn wait_if_held(&self, path: &str) {
        {
            let mut state = self.0.lock().unwrap();
            if state.hold_next.is_none_or(|part| !path.contains(part)) {
                return;
            }
            state.hold_next = None;
            state.is_holding = true;
        }
        while self.0.lock().unwrap().is_holding {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Accept connections, and return the URL of the homeserver.
    pub(super) async fn serve(&self) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = self.clone();

        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let server = server.clone();
                tokio::spawn(async move { server.answer(stream).await });
            }
        });

        url
    }

    pub(crate) fn set_pinned(&self, event_ids: &[&str]) {
        self.0.lock().unwrap().pinned = event_ids.iter().map(ToString::to_string).collect();
    }

    /// Deliver a message of Alice with the given text in the next sync.
    pub(crate) fn receive(&self, body: &str) {
        self.receive_event("$incoming", &json!({ "msgtype": "m.text", "body": body }));
    }

    /// Deliver a message of Alice with the given ID and content in the next
    /// sync.
    pub(crate) fn receive_event(&self, event_id: &str, content: &JsonValue) {
        self.receive_event_of_type("m.room.message", event_id, content);
    }

    /// Deliver an event of Alice of the given type in the next sync.
    pub(crate) fn receive_event_of_type(
        &self,
        event_type: &str,
        event_id: &str,
        content: &JsonValue,
    ) {
        self.push_event(event_type, event_id, 1000, content);
    }

    /// Deliver the join of another user in the next sync, a state event that is
    /// shown in the timeline.
    pub(crate) fn receive_join(&self, event_id: &str) {
        let user_id = "@bob:matrix.example";
        let content = json!({ "membership": "join" });
        self.push_event("m.room.member", event_id, 1000, &content);
        let mut state = self.0.lock().unwrap();
        let event = state.incoming.last_mut().unwrap();
        event["sender"] = user_id.into();
        event["state_key"] = user_id.into();
    }

    /// Deliver a message of Alice that was sent at the given time, in
    /// milliseconds, in the next sync.
    pub(crate) fn receive_event_at(&self, event_id: &str, timestamp: u64, content: &JsonValue) {
        self.push_event("m.room.message", event_id, timestamp, content);
    }

    fn push_event(&self, event_type: &str, event_id: &str, timestamp: u64, content: &JsonValue) {
        self.0.lock().unwrap().incoming.push(json!({
            "event_id": event_id,
            "origin_server_ts": timestamp,
            "sender": ALICE,
            "type": event_type,
            "content": content,
        }));
    }

    /// Have a message with the given ID before the ones of the next sync, that
    /// is only loaded with the history.
    pub(crate) fn add_older_event(&self, event_id: &str) {
        self.0.lock().unwrap().older.push(json!({
            "event_id": event_id,
            "room_id": test_room_id(),
            "origin_server_ts": 500,
            "sender": ALICE,
            "type": "m.room.message",
            "content": { "msgtype": "m.text", "body": event_id },
        }));
    }

    /// Give the room another ID in the next syncs.
    pub(crate) fn set_room_id(&self, room_id: &RoomId) {
        self.0.lock().unwrap().room_id = Some(room_id.to_owned());
    }

    /// Make the requests for the events of a thread fail.
    pub(crate) fn fail_relations(&self) {
        self.0.lock().unwrap().are_relations_failing = true;
    }

    /// Make the requests for the events of a thread succeed again.
    pub(crate) fn recover_relations(&self) {
        self.0.lock().unwrap().are_relations_failing = false;
    }

    /// The number of requests for the events of a thread.
    pub(crate) fn relations_requests(&self) -> u32 {
        self.0.lock().unwrap().relations_requests
    }

    /// Set the response to a request to find an event by timestamp.
    pub(crate) fn set_timestamp_to_event_response(&self, status: u16, body: JsonValue) {
        self.0.lock().unwrap().timestamp_to_event_response = Some((status, body));
    }

    /// The requests to find an event by timestamp.
    pub(crate) fn timestamp_to_event_requests(&self) -> Vec<String> {
        self.0.lock().unwrap().timestamp_to_event_requests.clone()
    }

    /// Advertise the given unstable feature in `/versions`.
    pub(crate) fn advertise(&self, feature: &str) {
        self.0
            .lock()
            .unwrap()
            .unstable_features
            .push(feature.to_owned());
    }

    /// Make the next request to set the read markers fail.
    pub(crate) fn fail_next_read_markers(&self) {
        self.0.lock().unwrap().fails_next_read_markers = true;
    }

    /// Delay the answer of the next request whose path contains the given part.
    pub(crate) fn hold_next(&self, part: &'static str) {
        self.0.lock().unwrap().hold_next = Some(part);
    }

    /// Whether a request is being held.
    pub(crate) fn is_holding(&self) -> bool {
        self.0.lock().unwrap().is_holding
    }

    /// Answer the request that is held.
    pub(crate) fn release(&self) {
        self.0.lock().unwrap().is_holding = false;
    }

    /// The requests that changed read markers, receipts or the unread flag.
    pub(crate) fn read_requests(&self) -> Vec<(String, JsonValue)> {
        self.0.lock().unwrap().read_requests.clone()
    }

    /// The content of the messages that were sent by our own user.
    pub(crate) fn sent(&self) -> Vec<JsonValue> {
        self.0.lock().unwrap().sent.clone()
    }

    fn pinned(&self) -> Vec<String> {
        self.0.lock().unwrap().pinned.clone()
    }
}

/// Sync the given client once.
pub(crate) async fn sync(client: &Client) -> matrix_sdk::sync::RoomUpdates {
    let client = client.clone();
    spawn_tokio!(async move {
        client
            .sync_once(SyncSettings::default().timeout(Duration::ZERO))
            .await
            .unwrap()
            .rooms
    })
    .await
    .unwrap()
}

/// A session that synced the room of the given homeserver.
pub(crate) async fn session_and_room(server: &Server) -> (Session, Room) {
    // The app does this at startup.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let server = server.clone();
    let client = spawn_tokio!(async move {
        let client = Client::builder()
            .homeserver_url(server.serve().await)
            .build()
            .await
            .unwrap();
        let session = MatrixSession {
            meta: SessionMeta {
                user_id: owned_user_id!("@user:matrix.example"),
                device_id: owned_device_id!("DEVICE"),
            },
            tokens: SessionTokens {
                access_token: "token".to_owned(),
                refresh_token: None,
            },
        };
        client
            .matrix_auth()
            .restore_session(session, RoomLoadSettings::default())
            .await
            .unwrap();
        client
    })
    .await
    .unwrap();

    let rooms = sync(&client).await;
    let session = Session::with_client_for_tests(client);
    session.room_list().handle_room_updates(rooms);
    let room = session.room_list().get(test_room_id()).unwrap();
    (session, room)
}

/// Wait until the given condition is true.
pub(crate) async fn wait_until(what: &str, condition: impl Fn() -> bool) {
    for _ in 0..500 {
        if condition() {
            return;
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting until {what}");
}

/// Sync until the given condition is true.
async fn sync_until(what: &str, session: &Session, condition: impl Fn() -> bool) {
    for _ in 0..100 {
        sync(&session.client()).await;
        glib::timeout_future(Duration::from_millis(50)).await;
        if condition() {
            return;
        }
    }
    panic!("timed out syncing until {what}");
}

/// The IDs of the events in the given timeline.
pub(crate) fn event_ids(timeline: &Timeline) -> Vec<String> {
    timeline
        .items()
        .iter::<glib::Object>()
        .filter_map(|item| item.ok()?.downcast::<Event>().ok()?.event_id())
        .map(|id| id.to_string())
        .collect()
}

#[gtk::test]
async fn pinned_events_are_listed_and_follow_other_clients() {
    let server = Server::default();
    server.set_pinned(&["$rules"]);
    let (session, room) = session_and_room(&server).await;

    wait_until("the pinned events are known", || room.has_pinned_events()).await;
    assert!(room.is_pinned(event_id!("$rules")));

    // The event is not in the live timeline, it is fetched.
    let timeline = Timeline::pinned_events(&room);
    wait_until("the event is listed", || event_ids(&timeline) == ["$rules"]).await;

    // Another client pins a message.
    server.set_pinned(&["$rules", "$link"]);
    sync(&session.client()).await;
    wait_until("the new event is listed", || {
        let mut ids = event_ids(&timeline);
        ids.sort();
        ids == ["$link", "$rules"]
    })
    .await;
    assert!(room.is_pinned(event_id!("$link")));

    // Another client unpins everything.
    server.set_pinned(&[]);
    sync(&session.client()).await;
    wait_until("the list is empty", || event_ids(&timeline).is_empty()).await;
    assert!(!room.has_pinned_events());
}

#[gtk::test]
async fn replies_in_thread_to_pinned_events_use_the_right_thread() {
    let server = Server::default();
    server.set_pinned(&["$rules", "$thread-reply"]);
    let (_session, room) = session_and_room(&server).await;

    let timeline = Timeline::pinned_events(&room);
    wait_until("the events are listed", || event_ids(&timeline).len() == 2).await;
    let thread_root_id = |event_id: &EventId| {
        timeline
            .event_by_identifier(&TimelineEventItemId::EventId(event_id.to_owned()))
            .unwrap()
            .reply_thread_root_id()
    };

    // This one is already in a thread, although the live timeline doesn't know
    // it.
    let thread_reply = event_id!("$thread-reply");
    let key = TimelineEventItemId::EventId(thread_reply.to_owned());
    assert!(room.live_timeline().event_by_identifier(&key).is_none());
    assert_eq!(
        thread_root_id(thread_reply).as_deref(),
        Some(event_id!("$thread-root"))
    );

    // This one starts a new thread.
    let rules = event_id!("$rules");
    assert_eq!(thread_root_id(rules).as_deref(), Some(rules));
}

#[gtk::test]
async fn pinning_follows_the_power_levels() {
    let server = Server::default();
    let (session, room) = session_and_room(&server).await;

    // The default power level to change the state is 50.
    let permissions = room.permissions();
    wait_until("the power levels are loaded", || {
        room.is_room_info_initialized() && permissions.can_send_message()
    })
    .await;
    assert!(!room.can_pin());

    server.0.lock().unwrap().own_power_level = 50;
    sync_until("we are allowed to pin", &session, || room.can_pin()).await;

    server.0.lock().unwrap().own_power_level = 0;
    sync_until("we are not allowed to pin", &session, || !room.can_pin()).await;
}

#[gtk::test]
async fn pinning_keeps_the_changes_of_other_clients() {
    let server = Server::default();
    server.set_pinned(&["$rules"]);
    let (_session, room) = session_and_room(&server).await;

    // Another client pinned a message, and we didn't get it from sync yet.
    server.set_pinned(&["$rules", "$link"]);

    // Two at once, to check that none is lost.
    let (first, second) = futures_util::future::join(
        room.set_pinned(event_id!("$first").to_owned(), true),
        room.set_pinned(event_id!("$second").to_owned(), true),
    )
    .await;
    assert_eq!((first, second), (Ok(()), Ok(())));
    let mut pinned = server.pinned();
    pinned.sort();
    assert_eq!(pinned, ["$first", "$link", "$rules", "$second"]);

    assert_eq!(
        room.set_pinned(event_id!("$rules").to_owned(), false).await,
        Ok(())
    );
    assert!(!server.pinned().contains(&"$rules".to_owned()));

    // The first pinned event of a room.
    server.set_pinned(&[]);
    assert_eq!(
        room.set_pinned(event_id!("$first").to_owned(), true).await,
        Ok(())
    );
    assert_eq!(server.pinned(), ["$first"]);
}
