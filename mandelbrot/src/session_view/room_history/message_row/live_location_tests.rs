//! End-to-end GTK timeline tests for receive-side live location sharing
//! (MSC3489 / MSC3672).

use std::time::{Duration, Instant, SystemTime};

use gtk::{gio, glib, prelude::*};
use matrix_sdk_ui::timeline::TimelineEventItemId;
use ruma::MilliSecondsSinceUnixEpoch;
use serde_json::Value as JsonValue;

use super::{
    ContentFormat, MessageContent,
    live_location::test_helpers::{
        MockHomeserver, beacon_event, beacon_info_event, create_test_client, test_room_id,
    },
    location::MessageLocation,
};
use crate::{
    config::tests::BUILD_DIR,
    session::{Event, Room, Session},
    spawn_tokio,
    utils::LoadingState,
};

const TIMEOUT: Duration = Duration::from_secs(20);

pub(super) async fn sync_timeline_events(
    homeserver: &MockHomeserver,
    session: &Session,
    events: Vec<JsonValue>,
) {
    let homeserver = homeserver.clone();
    let client = session.client();
    spawn_tokio!(async move { homeserver.sync_timeline_events(&client, events).await })
        .await
        .unwrap();
}

pub(super) async fn load_room(homeserver: MockHomeserver) -> (Session, Room) {
    adw::init().unwrap();
    for resources in [
        "data/resources/resources.gresource",
        "src/ui-resources.gresource",
    ] {
        let resources = gio::Resource::load(format!("{BUILD_DIR}/{resources}"))
            .expect("resources should be built");
        gio::resources_register(&resources);
    }

    let (client, rooms) = spawn_tokio!(async move { create_test_client(homeserver).await })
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

/// Present `event` in a `MessageContent` that follows the changes of the event,
/// as `MessageRow` does.
///
/// `MessageRow` is not used here, because its timestamp needs the running
/// `Application`, which a unit test does not have.
pub(super) fn natural_content(event: &Event) -> MessageContent {
    let content = MessageContent::new();
    content.update_for_event(event);
    event.connect_item_changed(glib::clone!(
        #[weak]
        content,
        move |event| content.update_for_event(event)
    ));
    content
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

fn now_ms() -> u64 {
    u64::from(
        MilliSecondsSinceUnixEpoch::from_system_time(SystemTime::now())
            .unwrap()
            .get(),
    )
}

pub(super) async fn wait_for_event(room: &Room, event_id: &str) -> Event {
    wait_until("event appears in timeline", || {
        find_event(room, event_id).is_some()
    })
    .await;
    find_event(room, event_id).unwrap()
}

#[gtk::test]
#[allow(clippy::too_many_lines)]
async fn live_location_updates_to_newest_and_ends_on_stop() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let start_ms = now_ms();

    // 1. Another user starts sharing a live location.
    sync_timeline_events(
        &homeserver,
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

    let event = wait_for_event(&room, "$beacon_start").await;
    assert!(event.can_show_header());
    // Message-like events get the remove action, so that moderators can redact
    // the sender's free-text description.
    assert!(event.is_message_like());

    let content = natural_content(&event);
    let location = find_message_location(&content).expect("content should render MessageLocation");
    assert!(location.is_live_active());
    assert!(!location.location_viewer().get_visible());
    assert_eq!(
        location.accessible_label(),
        "Live Location · Waiting for location · Alice's walk"
    );

    // 2. First beacon update renders on the map.
    sync_timeline_events(
        &homeserver,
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
    assert_eq!(
        location.status_text().as_deref(),
        Some("Live · Alice's walk")
    );
    assert_eq!(location.accessible_label(), "Live Location · Alice's walk");

    // 3. A newer beacon and an out-of-order older beacon arrive; map shows the
    //    newest.
    sync_timeline_events(
        &homeserver,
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
    sync_timeline_events(
        &homeserver,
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
    assert_eq!(
        location.status_text().as_deref(),
        Some("Location sharing ended · Alice's walk")
    );
    assert_eq!(
        location.accessible_label(),
        "Location sharing ended · Alice's walk"
    );
}

#[gtk::test]
async fn live_location_transitions_to_ended_on_timeout() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let start_ms = now_ms();

    sync_timeline_events(
        &homeserver,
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

    let event = wait_for_event(&room, "$beacon_short").await;
    let content = natural_content(&event);
    let location = find_message_location(&content).expect("content should render MessageLocation");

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
    assert_eq!(location.accessible_label(), "Location sharing ended");
}

#[gtk::test]
async fn live_location_compact_mode_distinguishes_live_and_ended() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let start_ms = now_ms();

    sync_timeline_events(
        &homeserver,
        &session,
        vec![beacon_info_event(
            "$beacon_compact",
            start_ms,
            start_ms,
            600_000,
            true,
            Some("Commute"),
        )],
    )
    .await;

    let event = wait_for_event(&room, "$beacon_compact").await;
    let content = MessageContent::new();
    content.set_format(ContentFormat::Compact);
    content.update_for_event(&event);
    let location =
        find_message_location(&content).expect("compact content should render MessageLocation");

    assert!(location.is_compact());
    assert!(location.is_live_active());
    assert!(!location.is_ended());
    assert!(location.has_compact_live_indicator());
    assert_eq!(location.status_text(), None);
    assert_eq!(
        location.accessible_label(),
        "Live Location · Waiting for location · Commute"
    );

    sync_timeline_events(
        &homeserver,
        &session,
        vec![beacon_event(
            "$beacon_compact_loc",
            "$beacon_compact",
            start_ms + 1_000,
            "geo:48.8584,2.2945",
        )],
    )
    .await;
    wait_until("compact live location receives coordinates", || {
        event
            .content()
            .as_live_location_state()
            .is_some_and(|live| live.latest_location().is_some())
    })
    .await;
    content.update_for_event(&event);
    assert!(location.location_viewer().get_visible());
    assert!(location.is_live_active());
    assert!(location.has_compact_live_indicator());
    assert_eq!(location.accessible_label(), "Live Location · Commute");

    sync_timeline_events(
        &homeserver,
        &session,
        vec![beacon_info_event(
            "$beacon_compact_stop",
            start_ms + 2_000,
            start_ms,
            600_000,
            false,
            Some("Commute"),
        )],
    )
    .await;
    wait_until("compact live location event ends", || {
        event
            .content()
            .as_live_location_state()
            .is_some_and(|live| !live.is_live())
    })
    .await;

    content.set_format(ContentFormat::Ellipsized);
    content.update_for_event(&event);
    assert!(location.is_compact());
    assert!(location.is_ended());
    assert!(!location.is_live_active());
    assert!(!location.has_compact_live_indicator());
    assert_eq!(location.status_text(), None);
    assert_eq!(
        location.accessible_label(),
        "Location sharing ended · Commute"
    );
}

#[gtk::test]
async fn message_location_row_reuse_updates_viewer_visibility() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let start_ms = now_ms();

    sync_timeline_events(
        &homeserver,
        &session,
        vec![beacon_info_event(
            "$beacon_reuse",
            start_ms,
            start_ms,
            600_000,
            true,
            None,
        )],
    )
    .await;

    let event = wait_for_event(&room, "$beacon_reuse").await;
    let live_state = event
        .content()
        .as_live_location_state()
        .expect("event should carry live location")
        .clone();

    let location = MessageLocation::new();

    // Waiting live share hides the viewer and error icon.
    location.set_live_location(&live_state, ContentFormat::Natural);
    assert!(!location.location_viewer().get_visible());
    assert!(!location.is_error_visible());
    assert!(location.is_live_active());

    // Reusing the widget for an invalid static URI keeps the viewer hidden and
    // shows the error overlay.
    location.set_geo_uri("not-a-geo-uri", ContentFormat::Natural);
    assert!(!location.location_viewer().get_visible());
    assert!(location.is_error_visible());
    assert!(!location.is_live_active());
    assert!(!location.is_ended());
    assert_eq!(location.accessible_label(), "User Location");

    // Reusing it for a valid static URI makes the viewer visible again and
    // hides the error overlay.
    location.set_geo_uri("geo:51.5008,-0.1247", ContentFormat::Natural);
    assert!(location.location_viewer().get_visible());
    assert!(!location.is_error_visible());
    assert_coords(&location, 51.5008, -0.1247);

    // Reusing from a valid static URI back to an invalid URI hides the viewer
    // again.
    location.set_geo_uri("not-a-geo-uri", ContentFormat::Natural);
    assert!(!location.location_viewer().get_visible());
    assert!(location.is_error_visible());
}
