//! Tests of "mark unread from here".

use std::ffi::OsStr;

use ruma::{api::client::receipt::create_receipt::v3::ReceiptType, event_id};
use serde_json::json;

use super::{
    ReceiptPosition, Room,
    mark_unread::{MSC4446_FEATURE, can_mark_unread_from_here},
    pinned_events_tests::{Server, event_ids, session_and_room, sync, wait_until},
};
use crate::{session::Session, spawn_tokio};

/// A room with three messages in its live timeline.
async fn room_with_messages(server: &Server) -> (Session, Room) {
    let (session, room) = session_and_room(server).await;
    let timeline = room.live_timeline();

    for event_id in ["$first", "$second", "$third"] {
        server.receive_event(event_id, &json!({ "msgtype": "m.text", "body": event_id }));
    }
    sync(&session.client()).await;
    wait_until("the messages are listed", || {
        event_ids(&timeline) == ["$first", "$second", "$third"]
    })
    .await;

    (session, room)
}

/// The kinds of the requests that the server got, without the room.
fn request_kinds(server: &Server) -> Vec<String> {
    server
        .read_requests()
        .into_iter()
        .map(|(path, _)| path.rsplit('/').next().unwrap().to_owned())
        .collect()
}

#[gtk::test]
async fn marking_unread_moves_the_marker_back_then_sets_the_flag() {
    let server = Server::default();
    let (_session, room) = room_with_messages(&server).await;

    assert_eq!(room.mark_unread_from(event_id!("$third")).await, Ok(()));

    let requests = server.read_requests();
    assert_eq!(request_kinds(&server), ["read_markers", "m.marked_unread"]);
    assert_eq!(
        requests[0].1,
        json!({ "m.fully_read": "$second", "com.beeper.allow_backward": true })
    );
    assert_eq!(requests[1].1, json!({ "unread": true }));
}

#[gtk::test]
async fn a_failed_marker_request_does_not_set_the_flag() {
    let server = Server::default();
    server.fail_read_markers();
    let (_session, room) = room_with_messages(&server).await;

    assert_eq!(room.mark_unread_from(event_id!("$third")).await, Err(()));
    assert_eq!(request_kinds(&server), ["read_markers"]);

    // Nothing was marked, so the automatic updates go on.
    room.send_automatic_receipt(ReceiptType::FullyRead, ReceiptPosition::End)
        .await;
    assert!(request_kinds(&server).len() > 1);
}

#[gtk::test]
async fn there_is_nothing_to_mark_before_the_first_loaded_message() {
    let server = Server::default();
    let (_session, room) = room_with_messages(&server).await;

    assert_eq!(room.previous_event_id(event_id!("$first")), None);
    assert_eq!(room.previous_event_id(event_id!("$unknown")), None);
    assert_eq!(
        room.previous_event_id(event_id!("$second")).as_deref(),
        Some(event_id!("$first"))
    );
    assert_eq!(room.mark_unread_from(event_id!("$first")).await, Err(()));
    assert_eq!(server.read_requests().len(), 0);
}

#[gtk::test]
async fn automatic_updates_are_held_back_until_the_user_is_done() {
    let server = Server::default();
    let (_session, room) = room_with_messages(&server).await;
    room.mark_unread_from(event_id!("$third")).await.unwrap();
    let after_marking = server.read_requests().len();

    for receipt_type in [ReceiptType::Read, ReceiptType::FullyRead] {
        room.send_automatic_receipt(receipt_type, ReceiptPosition::End)
            .await;
    }
    assert_eq!(server.read_requests().len(), after_marking);

    // The user leaves the room.
    room.release_read_markers();
    room.send_automatic_receipt(ReceiptType::FullyRead, ReceiptPosition::End)
        .await;
    assert!(server.read_requests().len() > after_marking);
}

#[gtk::test]
async fn marking_as_read_ends_the_hold() {
    let server = Server::default();
    let (_session, room) = room_with_messages(&server).await;
    room.mark_unread_from(event_id!("$third")).await.unwrap();
    assert!(room.holds_read_markers());

    room.mark_as_read().await;

    assert!(!room.holds_read_markers());
    assert!(request_kinds(&server).contains(&"$third".to_owned()));
}

#[gtk::test]
async fn the_action_needs_the_opt_in_and_the_server_feature() {
    let opt_in = Some(OsStr::new("1"));

    for (advertised, value, expected) in [
        (true, opt_in, true),
        (true, None, false),
        (true, Some(OsStr::new("0")), false),
        (false, opt_in, false),
    ] {
        let server = Server::default();
        if advertised {
            server.advertise(MSC4446_FEATURE);
        }
        let (session, _room) = session_and_room(&server).await;
        let client = session.client();
        let value = value.map(ToOwned::to_owned);

        let enabled =
            spawn_tokio!(async move { can_mark_unread_from_here(&client, value.as_deref()).await })
                .await
                .unwrap();

        assert_eq!(enabled, expected, "advertised: {advertised}");
    }
}
