//! End-to-end GTK timeline tests for receive-side live location sharing
//! (MSC3489 / MSC3672).

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use gtk::{gio, glib, prelude::*};
use matrix_sdk::{
    Client, SessionMeta, SessionTokens, authentication::matrix::MatrixSession,
    config::SyncSettings, store::RoomLoadSettings,
};
use matrix_sdk_ui::timeline::TimelineEventItemId;
use ruma::{MilliSecondsSinceUnixEpoch, RoomId, owned_device_id, owned_user_id, room_id};
use serde_json::{Value as JsonValue, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use super::{MessageRow, location::MessageLocation};
use crate::{
    config::tests::BUILD_DIR,
    session::{Event, Room, Session},
    spawn_tokio,
    utils::LoadingState,
};

const OWN_USER: &str = "@user:matrix.example";
const ALICE: &str = "@alice:matrix.example";
const TIMEOUT: Duration = Duration::from_secs(20);

fn test_room_id() -> &'static RoomId {
    room_id!("!live-loc-room:matrix.example")
}

#[derive(Clone, Default)]
struct MockHomeserver {
    update: Arc<Mutex<JsonValue>>,
}

impl MockHomeserver {
    fn respond(&self, target: &str) -> (u16, JsonValue) {
        let url = url::Url::parse(&format!("http://localhost{target}")).unwrap();
        let path = url.path();

        if path == "/_matrix/client/versions" {
            return (200, json!({ "versions": ["v1.11"] }));
        }
        if path == "/_matrix/client/v3/sync" {
            if let Some((_, since)) = url.query_pairs().find(|(key, _)| key == "since") {
                let mut update = self.update.lock().unwrap().clone();
                update["next_batch"] = format!("{since}1").into();
                return (200, update);
            }
            return (
                200,
                json!({
                    "next_batch": "1",
                    "rooms": { "join": { test_room_id().as_str(): {
                        "state": { "events": [
                            {
                                "event_id": "$state0",
                                "origin_server_ts": 1,
                                "sender": ALICE,
                                "type": "m.room.create",
                                "state_key": "",
                                "content": { "room_version": "10" }
                            },
                            {
                                "event_id": "$state1",
                                "origin_server_ts": 1,
                                "sender": OWN_USER,
                                "type": "m.room.member",
                                "state_key": OWN_USER,
                                "content": { "membership": "join" }
                            },
                            {
                                "event_id": "$state2",
                                "origin_server_ts": 1,
                                "sender": ALICE,
                                "type": "m.room.member",
                                "state_key": ALICE,
                                "content": { "membership": "join" }
                            }
                        ]},
                        "timeline": { "events": [], "limited": true, "prev_batch": "0" }
                    }}}
                }),
            );
        }
        if path.ends_with("/messages") {
            return (200, json!({ "start": "0", "chunk": [] }));
        }

        (404, json!({ "errcode": "M_NOT_FOUND", "error": "" }))
    }

    async fn sync_timeline_events(&self, session: &Session, events: Vec<JsonValue>) {
        *self.update.lock().unwrap() = json!({
            "rooms": { "join": { test_room_id().as_str(): {
                "timeline": { "events": events }
            }}}
        });
        let client = session.client();
        spawn_tokio!(async move { client.sync_once(SyncSettings::default()).await })
            .await
            .unwrap()
            .unwrap();
    }

    async fn serve(self) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let homeserver = self.clone();
                tokio::spawn(async move {
                    let Some(target) = read_request_target(&mut stream).await else {
                        return;
                    };
                    let (status, body) = homeserver.respond(&target);
                    let body = body.to_string();
                    let response = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\n\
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
}

async fn read_request_target(stream: &mut TcpStream) -> Option<String> {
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
        let head = String::from_utf8_lossy(&request[..head_len]).into_owned();
        let body_len = head
            .to_ascii_lowercase()
            .lines()
            .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
            .unwrap_or(0);
        if request.len() >= head_len + 4 + body_len {
            return head.split_whitespace().nth(1).map(ToOwned::to_owned);
        }
    }
}

async fn load_room(homeserver: MockHomeserver) -> (Session, Room) {
    let _ = rustls::crypto::ring::default_provider().install_default();
    adw::init().unwrap();
    for resources in [
        "data/resources/resources.gresource",
        "src/ui-resources.gresource",
    ] {
        let resources = gio::Resource::load(format!("{BUILD_DIR}/{resources}"))
            .expect("resources should be built");
        gio::resources_register(&resources);
    }

    let (client, rooms) = spawn_tokio!(async move {
        let client = Client::builder()
            .homeserver_url(homeserver.serve().await)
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
    let room = session.room_list().get(test_room_id()).unwrap();

    let timeline = room.live_timeline();
    timeline.connect_preload_notify(|timeline| timeline.set_preload(false));
    wait_until("the room timeline is ready", || {
        room.is_room_info_initialized() && timeline.state() == LoadingState::Ready
    })
    .await;

    (session, room)
}

fn find_event(room: &Room, event_id: &str) -> Option<Event> {
    room.live_timeline()
        .event_by_identifier(&TimelineEventItemId::EventId(event_id.try_into().unwrap()))
}

fn find_message_location(widget: &impl IsA<gtk::Widget>) -> Option<MessageLocation> {
    let widget = widget.upcast_ref::<gtk::Widget>();
    if let Some(location) = widget.downcast_ref::<MessageLocation>() {
        return Some(location.clone());
    }

    let mut child = widget.first_child();
    while let Some(current) = child {
        if let Some(found) = find_message_location(&current) {
            return Some(found);
        }
        child = current.next_sibling();
    }
    None
}

fn assert_coords(location: &MessageLocation, expected_lat: f64, expected_lon: f64) {
    let (lat, lon) = location.location_viewer().coordinates();
    assert!(
        (lat - expected_lat).abs() < 1e-5 && (lon - expected_lon).abs() < 1e-5,
        "expected coordinates ({expected_lat}, {expected_lon}), got ({lat}, {lon})"
    );
}

async fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < TIMEOUT, "timed out: {what}");
        glib::timeout_future(Duration::from_millis(10)).await;
    }
}

fn beacon_info_event(
    event_id: &str,
    origin_server_ts: u64,
    start_ts: u64,
    timeout_ms: u64,
    live: bool,
    description: Option<&str>,
) -> JsonValue {
    let mut content = json!({
        "live": live,
        "timeout": timeout_ms,
        "org.matrix.msc3488.ts": start_ts,
        "org.matrix.msc3488.asset": { "type": "m.self" }
    });
    if let Some(description) = description {
        content["description"] = json!(description);
    }
    json!({
        "event_id": event_id,
        "origin_server_ts": origin_server_ts,
        "sender": ALICE,
        "type": "org.matrix.msc3672.beacon_info",
        "state_key": ALICE,
        "content": content,
    })
}

fn beacon_event(event_id: &str, beacon_info_id: &str, ts: u64, geo_uri: &str) -> JsonValue {
    json!({
        "event_id": event_id,
        "origin_server_ts": ts,
        "sender": ALICE,
        "type": "org.matrix.msc3672.beacon",
        "content": {
            "m.relates_to": {
                "rel_type": "m.reference",
                "event_id": beacon_info_id,
            },
            "org.matrix.msc3488.location": { "uri": geo_uri },
            "org.matrix.msc3488.ts": ts,
        }
    })
}

#[gtk::test]
async fn live_location_updates_to_newest_and_ends_on_stop() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;

    let start_ms = u64::from(
        MilliSecondsSinceUnixEpoch::from_system_time(SystemTime::now())
            .unwrap()
            .get(),
    );

    // 1. Another user starts sharing a live location.
    homeserver
        .sync_timeline_events(
            &session,
            vec![beacon_info_event(
                "$beacon_start",
                start_ms,
                start_ms,
                600_000,
                true,
                Some("Alice's walk"),
            )],
        )
        .await;

    wait_until("beacon_info appears in timeline", || {
        find_event(&room, "$beacon_start").is_some()
    })
    .await;
    let event = find_event(&room, "$beacon_start").unwrap();
    assert!(event.can_show_header());

    let row = MessageRow::new();
    row.set_event(event);
    let location = find_message_location(&row).expect("row should render MessageLocation");
    assert!(location.is_live_active());
    assert!(!location.location_viewer().get_visible());

    // 2. First beacon update renders on the map.
    homeserver
        .sync_timeline_events(
            &session,
            vec![beacon_event(
                "$beacon_1",
                "$beacon_start",
                start_ms + 1_000,
                "geo:51.5008,-0.1247",
            )],
        )
        .await;

    wait_until("map moves to first beacon location", || {
        location.location_viewer().get_visible()
            && (location.location_viewer().coordinates().0 - 51.5008).abs() < 1e-5
    })
    .await;
    assert!(location.is_live_active());
    assert_coords(&location, 51.5008, -0.1247);
    assert!(
        location
            .status_text()
            .is_some_and(|text| text.contains("Alice's walk"))
    );

    // 3. A newer beacon and an out-of-order older beacon arrive; map shows the
    //    newest.
    homeserver
        .sync_timeline_events(
            &session,
            vec![
                beacon_event(
                    "$beacon_2",
                    "$beacon_start",
                    start_ms + 3_000,
                    "geo:48.8584,2.2945",
                ),
                beacon_event(
                    "$beacon_older",
                    "$beacon_start",
                    start_ms + 2_000,
                    "geo:40.7128,-74.0060",
                ),
            ],
        )
        .await;

    wait_until("map moves to newest beacon location", || {
        (location.location_viewer().coordinates().0 - 48.8584).abs() < 1e-5
    })
    .await;
    assert_coords(&location, 48.8584, 2.2945);
    assert!(location.is_live_active());

    // 4. Stopping the share (live: false) preserves the newest location and shows
    //    ended.
    homeserver
        .sync_timeline_events(
            &session,
            vec![beacon_info_event(
                "$beacon_stop",
                start_ms + 5_000,
                start_ms,
                600_000,
                false,
                Some("Alice's walk"),
            )],
        )
        .await;

    wait_until("map transitions to ended state on live: false", || {
        location.is_ended()
    })
    .await;
    assert!(!location.is_live_active());
    assert!(location.location_viewer().get_visible());
    assert_coords(&location, 48.8584, 2.2945);
    assert!(
        location
            .status_text()
            .is_some_and(|text| text.contains("Location sharing ended"))
    );
}

#[gtk::test]
async fn live_location_transitions_to_ended_on_timeout() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;

    let start_ms = u64::from(
        MilliSecondsSinceUnixEpoch::from_system_time(SystemTime::now())
            .unwrap()
            .get(),
    );

    homeserver
        .sync_timeline_events(
            &session,
            vec![
                beacon_info_event("$beacon_short", start_ms, start_ms, 400, true, None),
                beacon_event(
                    "$beacon_short_loc",
                    "$beacon_short",
                    start_ms + 50,
                    "geo:52.5200,13.4050",
                ),
            ],
        )
        .await;

    wait_until("short-lived beacon_info appears in timeline", || {
        find_event(&room, "$beacon_short").is_some()
    })
    .await;

    let row = MessageRow::new();
    row.set_event(find_event(&room, "$beacon_short").unwrap());
    let location = find_message_location(&row).expect("row should render MessageLocation");

    wait_until("map transitions to ended state after timeout", || {
        location.is_ended()
    })
    .await;
    assert!(!location.is_live_active());
    assert!(location.location_viewer().get_visible());
    assert_coords(&location, 52.5200, 13.4050);
    assert_eq!(
        location.status_text().as_deref(),
        Some("Location sharing ended")
    );
}
