//! Tests of finding the first event on or after a timestamp.

use ruma::{MilliSecondsSinceUnixEpoch, event_id};
use serde_json::json;

use super::{
    TimestampToEventError,
    pinned_events_tests::{Server, session_and_room},
};

#[gtk::test]
async fn timestamp_to_event_uses_forward_direction_and_returns_the_matching_event() {
    let server = Server::default();
    let timestamp = MilliSecondsSinceUnixEpoch::now();
    server.set_timestamp_to_event_response(
        200,
        json!({
            "event_id": "$first-on-or-after",
            "origin_server_ts": timestamp.get(),
        }),
    );
    let (_session, room) = session_and_room(&server).await;

    let event_id = room.timestamp_to_event(timestamp).await.unwrap();

    assert_eq!(event_id, event_id!("$first-on-or-after"));
    let requests = server.timestamp_to_event_requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains(&format!("ts={}", timestamp.get())));
    assert!(requests[0].contains("dir=f"));
}

#[gtk::test]
async fn timestamp_to_event_reports_no_matching_event() {
    let server = Server::default();
    server.set_timestamp_to_event_response(
        404,
        json!({ "errcode": "M_NOT_FOUND", "error": "No event found" }),
    );
    let (_session, room) = session_and_room(&server).await;

    assert!(matches!(
        room.timestamp_to_event(MilliSecondsSinceUnixEpoch::now())
            .await,
        Err(TimestampToEventError::NotFound)
    ));
}

#[gtk::test]
async fn timestamp_to_event_reports_an_unsupported_endpoint() {
    let server = Server::default();
    server.set_timestamp_to_event_response(
        404,
        json!({ "errcode": "M_UNRECOGNIZED", "error": "Unknown endpoint" }),
    );
    let (_session, room) = session_and_room(&server).await;

    assert!(matches!(
        room.timestamp_to_event(MilliSecondsSinceUnixEpoch::now())
            .await,
        Err(TimestampToEventError::Unsupported)
    ));
}
