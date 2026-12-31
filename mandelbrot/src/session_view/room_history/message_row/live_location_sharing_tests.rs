//! Tests for sharing our own live location (MSC3489 / MSC3672).

use std::{
    pin::pin,
    time::{Duration, Instant, SystemTime},
};

use futures_util::future::Either;
use geo_uri::GeoUri;
use gtk::glib;
use serde_json::{Value as JsonValue, json};
use tokio::sync::mpsc;

use super::live_location::test_helpers::{Fault, MockHomeserver, create_test_client, test_room_id};
use crate::{
    session::{LiveLocationManager, Room, Session},
    session_view::room_history::update_live_location_banner,
    spawn_tokio,
    utils::{LocationStream, TokioDrop},
};

const TIMEOUT: Duration = Duration::from_secs(20);
const HOUR: Duration = Duration::from_hours(1);

async fn load_room(homeserver: MockHomeserver) -> (Session, Room) {
    adw::init().unwrap();
    let (client, rooms) = spawn_tokio!(async move { create_test_client(homeserver).await })
        .await
        .unwrap();
    let session = Session::with_client_for_tests(client);
    session.room_list().handle_room_updates(rooms);
    let room = session.room_list().get(test_room_id()).unwrap();
    session
        .live_location()
        .set_min_update_interval(Duration::from_millis(20));
    (session, room)
}

/// A location backend whose updates are sent through the returned channel.
fn mock_updates() -> (mpsc::UnboundedSender<GeoUri>, TokioDrop<LocationStream>) {
    let (sender, mut receiver) = mpsc::unbounded_channel();
    let stream = futures_util::stream::poll_fn(move |cx| receiver.poll_recv(cx));
    (sender, TokioDrop::new(Box::pin(stream)))
}

fn geo_uri(uri: &str) -> GeoUri {
    uri.parse().unwrap()
}

async fn start(
    manager: &LiveLocationManager,
    room: &Room,
    duration: Duration,
    uri: &str,
) -> mpsc::UnboundedSender<GeoUri> {
    let (sender, updates) = mock_updates();
    manager
        .start(
            room.matrix_room().clone(),
            Some("Walk".to_owned()),
            duration,
            geo_uri(uri),
            updates,
        )
        .await
        .unwrap();
    sender
}

async fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < TIMEOUT, "timed out: {what}");
        glib::timeout_future(Duration::from_millis(10)).await;
    }
}

fn beacon_infos(homeserver: &MockHomeserver) -> Vec<JsonValue> {
    homeserver
        .sent()
        .into_iter()
        .filter(|(path, _)| path.contains("/state/org.matrix.msc3672.beacon_info/"))
        .map(|(_, body)| body)
        .collect()
}

fn beacons(homeserver: &MockHomeserver) -> Vec<JsonValue> {
    homeserver
        .sent()
        .into_iter()
        .filter(|(path, _)| path.contains("/send/org.matrix.msc3672.beacon/"))
        .map(|(_, body)| body)
        .collect()
}

/// Sync power levels where the given event types need the given levels.
async fn send_power_levels(
    homeserver: &MockHomeserver,
    session: &Session,
    event_id: &str,
    events: JsonValue,
) {
    let homeserver = homeserver.clone();
    let client = session.client();
    let event = json!({
        "event_id": event_id,
        "origin_server_ts": 2,
        "sender": "@alice:example.org",
        "type": "m.room.power_levels",
        "state_key": "",
        "content": {
            "users": { "@alice:example.org": 100 },
            "events": events,
            "state_default": 0
        }
    });
    spawn_tokio!(async move { homeserver.sync_timeline_events(&client, vec![event]).await })
        .await
        .unwrap();
}

#[gtk::test]
async fn sharing_sends_updates_until_stopped() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let manager = session.live_location();
    let banner = adw::Banner::builder().use_markup(false).build();

    let updates = start(&manager, &room, HOUR, "geo:1,2").await;

    let infos = beacon_infos(&homeserver);
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0]["live"], json!(true));
    assert_eq!(infos[0]["timeout"], json!(3_600_000));
    assert_eq!(infos[0]["description"], json!("Walk"));

    let end_time = manager.end_time(room.room_id()).expect("share is active");
    assert!(end_time > SystemTime::now());
    update_live_location_banner(&banner, Some(end_time), false);
    assert!(banner.is_revealed());
    assert!(banner.title().starts_with("Sharing live location until "));

    wait_until("the first location is sent", || {
        beacons(&homeserver).len() == 1
    })
    .await;
    updates.send(geo_uri("geo:3,4")).unwrap();
    wait_until("the new location is sent", || {
        beacons(&homeserver).len() == 2
    })
    .await;

    let sent = beacons(&homeserver);
    assert_eq!(
        sent[1]["org.matrix.msc3488.location"]["uri"],
        json!("geo:3,4")
    );
    // The `beacon_info` is the first request.
    assert_eq!(sent[1]["m.relates_to"]["event_id"], json!("$sent1"));

    manager.stop(room.room_id()).await.unwrap();

    let infos = beacon_infos(&homeserver);
    assert_eq!(infos.len(), 2);
    assert_eq!(infos[1]["live"], json!(false));
    assert_eq!(manager.end_time(room.room_id()), None);
    update_live_location_banner(&banner, manager.end_time(room.room_id()), false);
    assert!(!banner.is_revealed());

    wait_until("the location stream is dropped", || updates.is_closed()).await;
    assert_eq!(beacons(&homeserver).len(), 2);
}

#[gtk::test]
async fn sharing_ends_at_the_end_time() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let manager = session.live_location();

    let updates = start(&manager, &room, Duration::from_millis(500), "geo:1,2").await;

    wait_until("the share expires", || {
        manager.end_time(room.room_id()).is_none()
    })
    .await;
    wait_until("the location stream is dropped", || updates.is_closed()).await;
    assert_eq!(beacons(&homeserver).len(), 1);
}

#[gtk::test]
async fn a_new_share_replaces_the_one_of_the_room() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let manager = session.live_location();

    let first = start(&manager, &room, HOUR, "geo:1,2").await;
    let second = start(&manager, &room, HOUR, "geo:5,6").await;

    wait_until("the first stream is dropped", || first.is_closed()).await;
    assert!(!second.is_closed());

    session.set_logged_out_for_tests();
    assert_eq!(manager.end_time(room.room_id()), None);
    wait_until("the second stream is dropped", || second.is_closed()).await;
}

#[gtk::test]
async fn live_location_permission_needs_both_events() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let permissions = room.permissions();

    // The user of a test session is not the one of its client.
    let member = json!({
        "event_id": "$member_session",
        "origin_server_ts": 2,
        "sender": "@user:matrix.example",
        "type": "m.room.member",
        "state_key": "@user:matrix.example",
        "content": { "membership": "join" }
    });
    let homeserver_clone = homeserver.clone();
    let client = session.client();
    spawn_tokio!(async move {
        homeserver_clone
            .sync_timeline_events(&client, vec![member])
            .await;
    })
    .await
    .unwrap();
    room.own_member().update();

    send_power_levels(&homeserver, &session, "$allowed", json!({})).await;
    wait_until("live locations are allowed", || {
        permissions.can_send_live_location()
    })
    .await;

    for (event_id, event_type) in [
        ("$no_beacon", "org.matrix.msc3672.beacon"),
        ("$no_beacon_info", "org.matrix.msc3672.beacon_info"),
    ] {
        send_power_levels(&homeserver, &session, event_id, json!({ event_type: 50 })).await;
        wait_until("live locations are not allowed", || {
            !permissions.can_send_live_location()
        })
        .await;
        assert!(permissions.can_send_message());

        send_power_levels(&homeserver, &session, "$allowed_again", json!({})).await;
        wait_until("live locations are allowed again", || {
            permissions.can_send_live_location()
        })
        .await;
    }
}

const BEACON: &str = "/send/org.matrix.msc3672.beacon/";
const BEACON_INFO: &str = "/state/org.matrix.msc3672.beacon_info/";

/// Let the main loop and the requests run for a while.
async fn settle(duration: Duration) {
    glib::timeout_future(duration).await;
}

#[gtk::test]
async fn no_location_is_sent_after_stop() {
    for fault in [Fault::Status(503), Fault::Hold] {
        let homeserver = MockHomeserver::default();
        let (session, room) = load_room(homeserver.clone()).await;
        let manager = session.live_location();
        homeserver.set_fault(BEACON, fault);

        let _updates = start(&manager, &room, HOUR, "geo:1,2").await;
        wait_until("a location is being sent", || {
            homeserver.attempts(BEACON) == 1
        })
        .await;
        manager.stop(room.room_id()).await.unwrap();
        // Give the abort time to reach the request before the server recovers.
        settle(Duration::from_millis(100)).await;
        let attempts = homeserver.attempts(BEACON);
        if fault != Fault::Hold {
            // A held request was already received by the server.
            homeserver.remove_fault();
        }

        // Longer than the first delays of the retries of the SDK.
        settle(Duration::from_secs(3)).await;
        assert_eq!(homeserver.attempts(BEACON), attempts, "{fault:?}");
        if fault != Fault::Hold {
            assert_eq!(beacons(&homeserver).len(), 0, "{fault:?}");
        }
    }
}

#[gtk::test]
async fn a_refused_location_ends_the_share() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let manager = session.live_location();
    homeserver.set_fault(BEACON, Fault::Status(403));

    let updates = start(&manager, &room, HOUR, "geo:1,2").await;

    wait_until("the share ends", || {
        manager.end_time(room.room_id()).is_none()
    })
    .await;
    wait_until("the location stream is dropped", || updates.is_closed()).await;
    settle(Duration::from_millis(200)).await;
    assert_eq!(homeserver.attempts(BEACON), 1);
    assert_eq!(beacon_infos(&homeserver)[1]["live"], json!(false));
}

#[gtk::test]
async fn leaving_the_room_ends_the_share() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let manager = session.live_location();

    let updates = start(&manager, &room, HOUR, "geo:1,2").await;
    wait_until("the first location is sent", || {
        beacons(&homeserver).len() == 1
    })
    .await;

    let homeserver_clone = homeserver.clone();
    let client = session.client();
    spawn_tokio!(async move { homeserver_clone.sync_leave(&client).await })
        .await
        .unwrap();

    wait_until("the share ends", || {
        manager.end_time(room.room_id()).is_none()
    })
    .await;
    wait_until("the location stream is dropped", || updates.is_closed()).await;
}

#[gtk::test]
async fn a_failed_stop_can_be_retried() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let manager = session.live_location();

    let updates = start(&manager, &room, HOUR, "geo:1,2").await;
    homeserver.set_fault(BEACON_INFO, Fault::Disconnect);
    assert!(manager.stop(room.room_id()).await.is_err());

    // The updates stop at once, but the share can still be stopped.
    wait_until("the location stream is dropped", || updates.is_closed()).await;
    assert!(manager.is_stopping(room.room_id()));
    let banner = adw::Banner::builder().use_markup(false).build();
    update_live_location_banner(&banner, manager.end_time(room.room_id()), true);
    assert!(banner.is_revealed());
    assert!(banner.title().starts_with("Location not sent"));

    homeserver.remove_fault();
    manager.stop(room.room_id()).await.unwrap();
    assert_eq!(beacon_infos(&homeserver)[1]["live"], json!(false));
    assert_eq!(manager.end_time(room.room_id()), None);
}

#[gtk::test]
async fn a_failed_replacement_keeps_the_old_share() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let manager = session.live_location();

    let first = start(&manager, &room, HOUR, "geo:1,2").await;
    let end_time = manager.end_time(room.room_id());
    homeserver.set_fault(BEACON_INFO, Fault::Status(403));
    let (_, updates) = mock_updates();
    let result = manager
        .start(
            room.matrix_room().clone(),
            None,
            HOUR,
            geo_uri("geo:5,6"),
            updates,
        )
        .await;
    assert!(result.is_err());

    assert_eq!(manager.end_time(room.room_id()), end_time);
    first.send(geo_uri("geo:3,4")).unwrap();
    wait_until("the old share still sends", || {
        beacons(&homeserver)
            .iter()
            .any(|b| b["org.matrix.msc3488.location"]["uri"] == json!("geo:3,4"))
    })
    .await;
}

#[gtk::test]
async fn stop_applies_to_a_share_that_is_starting() {
    // The reply to the start arrives, or is lost.
    for is_reply_lost in [false, true] {
        let homeserver = MockHomeserver::default();
        let (session, room) = load_room(homeserver.clone()).await;
        let manager = session.live_location();
        homeserver.set_fault(BEACON_INFO, Fault::Hold);

        let (updates, stream) = mock_updates();
        let start = manager.start(
            room.matrix_room().clone(),
            None,
            HOUR,
            geo_uri("geo:1,2"),
            stream,
        );
        let stop = async {
            wait_until("the share is starting", || {
                homeserver.attempts(BEACON_INFO) == 1
            })
            .await;
            let stop = manager.stop(room.room_id());
            let release = async {
                settle(Duration::from_millis(50)).await;
                if is_reply_lost {
                    homeserver.set_fault(BEACON_INFO, Fault::LoseReplyOnce);
                } else {
                    homeserver.remove_fault();
                }
            };
            futures_util::future::join(stop, release).await.0
        };
        let (started, stopped) = futures_util::future::join(start, stop).await;
        assert_eq!(started.is_err(), is_reply_lost);
        stopped.unwrap();

        settle(Duration::from_millis(200)).await;
        assert_eq!(homeserver.attempts(BEACON), 0);
        assert_eq!(beacon_infos(&homeserver)[1]["live"], json!(false));
        assert_eq!(manager.end_time(room.room_id()), None);
        assert!(updates.is_closed());
    }
}

/// Try to start a share whose `beacon_info` does not get a reply.
async fn start_without_reply(
    manager: &LiveLocationManager,
    room: &Room,
    duration: Duration,
) -> mpsc::UnboundedSender<GeoUri> {
    let (sender, updates) = mock_updates();
    let result = manager
        .start(
            room.matrix_room().clone(),
            None,
            duration,
            geo_uri("geo:5,6"),
            updates,
        )
        .await;
    assert!(result.is_err());
    sender
}

#[gtk::test]
async fn a_share_whose_reply_is_lost_can_be_stopped() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let manager = session.live_location();
    homeserver.set_fault(BEACON_INFO, Fault::LoseReply);

    let updates = start_without_reply(&manager, &room, HOUR).await;

    // The server has the event, so the share must still be stoppable.
    assert_eq!(beacon_infos(&homeserver)[0]["live"], json!(true));
    assert!(manager.end_time(room.room_id()).is_some());
    assert!(manager.is_stopping(room.room_id()));
    assert!(updates.is_closed());

    homeserver.remove_fault();
    manager.stop(room.room_id()).await.unwrap();
    assert_eq!(
        beacon_infos(&homeserver).last().unwrap()["live"],
        json!(false)
    );
    assert_eq!(manager.end_time(room.room_id()), None);
    assert_eq!(homeserver.attempts(BEACON), 0);
}

#[gtk::test]
async fn a_share_whose_reply_is_lost_is_stopped() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let manager = session.live_location();
    homeserver.set_fault(BEACON_INFO, Fault::LoseReplyOnce);

    start_without_reply(&manager, &room, HOUR).await;

    let infos = beacon_infos(&homeserver);
    assert_eq!(infos.len(), 2);
    assert_eq!(infos[1]["live"], json!(false));
    assert_eq!(manager.end_time(room.room_id()), None);
}

#[gtk::test]
async fn a_replacement_whose_reply_is_lost_stops_the_old_share() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let manager = session.live_location();

    let first = start(&manager, &room, Duration::from_hours(8), "geo:1,2").await;
    let first_end_time = manager.end_time(room.room_id());
    wait_until("the first location is sent", || {
        beacons(&homeserver).len() == 1
    })
    .await;

    homeserver.set_fault(BEACON_INFO, Fault::LoseReply);
    let second = start_without_reply(&manager, &room, HOUR).await;

    // The old `beacon_info` may not be the current one anymore.
    wait_until("the first stream is dropped", || first.is_closed()).await;
    assert!(second.is_closed());
    assert!(manager.is_stopping(room.room_id()));
    // The server may also not have the new one, so the old end time counts.
    assert_eq!(manager.end_time(room.room_id()), first_end_time);
    assert_eq!(beacons(&homeserver).len(), 1);

    homeserver.remove_fault();
    manager.stop(room.room_id()).await.unwrap();
    assert_eq!(
        beacon_infos(&homeserver).last().unwrap()["live"],
        json!(false)
    );
    assert_eq!(manager.end_time(room.room_id()), None);
}

/// Wait for `future`, which must not take more than a few seconds.
async fn within_a_few_seconds<F: Future>(what: &str, future: F) -> F::Output {
    let timeout = glib::timeout_future(Duration::from_secs(5));
    match futures_util::future::select(pin!(future), pin!(timeout)).await {
        Either::Left((output, _)) => output,
        Either::Right(_) => panic!("timed out: {what}"),
    }
}

#[gtk::test]
async fn a_beacon_info_request_is_given_up() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let manager = session.live_location();
    manager.set_request_timeout(Duration::from_millis(500));
    // The SDK retries a 504 for minutes.
    homeserver.set_fault(BEACON_INFO, Fault::GatewayTimeout);

    let updates = within_a_few_seconds("start", start_without_reply(&manager, &room, HOUR)).await;

    // The server has the event, so the share must still be stoppable.
    assert_eq!(beacon_infos(&homeserver)[0]["live"], json!(true));
    assert!(manager.end_time(room.room_id()).is_some());
    assert!(manager.is_stopping(room.room_id()));
    assert!(updates.is_closed());
    assert_eq!(homeserver.attempts(BEACON), 0);

    let stopped = within_a_few_seconds("stop", manager.stop(room.room_id())).await;
    assert!(stopped.is_err());
    assert!(manager.is_stopping(room.room_id()));

    homeserver.remove_fault();
    manager.stop(room.room_id()).await.unwrap();
    assert_eq!(
        beacon_infos(&homeserver).last().unwrap()["live"],
        json!(false)
    );
    assert_eq!(manager.end_time(room.room_id()), None);
    assert_eq!(homeserver.attempts(BEACON), 0);
}
