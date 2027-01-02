//! Tests of "mark unread from here".

use std::{ffi::OsStr, time::Duration};

use gtk::{glib, subclass::prelude::*};
use ruma::{api::client::receipt::create_receipt::v3::ReceiptType, event_id};
use serde_json::{Value as JsonValue, json};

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
    server.fail_next_read_markers();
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
async fn previous_event_is_none_when_lazy_timeline_is_uninitialized() {
    let server = Server::default();
    let (_session, room) = room_with_messages(&server).await;

    room.imp().remove_live_timeline_for_tests();

    assert_eq!(room.previous_event_id(event_id!("$second")), None);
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

/// Let the tasks that are ready run, and the requests that they send arrive.
async fn settle() {
    glib::timeout_future(Duration::from_millis(300)).await;
}

/// The requests to move the markers or to change the unread flag, in the order
/// in which the server applied them.
fn marker_changes(server: &Server) -> Vec<JsonValue> {
    server
        .read_requests()
        .into_iter()
        .map(|(_, content)| content)
        .collect()
}

fn backward_move() -> JsonValue {
    json!({ "m.fully_read": "$second", "com.beeper.allow_backward": true })
}

#[gtk::test]
async fn an_automatic_update_in_flight_cannot_undo_the_backward_move() {
    let server = Server::default();
    let (_session, room) = room_with_messages(&server).await;

    for receipt_type in [ReceiptType::Read, ReceiptType::FullyRead] {
        let before = marker_changes(&server).len();
        server.hold_next("/receipt/");
        let automatic = glib::spawn_future_local({
            let room = room.clone();
            async move {
                room.send_automatic_receipt(receipt_type, ReceiptPosition::End)
                    .await;
            }
        });
        wait_until("the automatic update is sent", || server.is_holding()).await;

        let marking = glib::spawn_future_local({
            let room = room.clone();
            async move { room.mark_unread_from(event_id!("$third")).await }
        });
        settle().await;
        server.release();
        automatic.await.unwrap();
        assert_eq!(marking.await.unwrap(), Ok(()));

        let changes = marker_changes(&server).split_off(before);
        assert_eq!(
            changes[changes.len() - 2..],
            [backward_move(), json!({ "unread": true })],
            "{changes:?}"
        );
        room.release_read_markers();
    }
}

#[gtk::test]
async fn marking_as_read_and_as_unread_do_not_interleave() {
    let server = Server::default();
    let (_session, room) = room_with_messages(&server).await;

    // Marking as read, then as unread, before the first is done.
    server.hold_next("/receipt/");
    let reading = glib::spawn_future_local({
        let room = room.clone();
        async move { room.mark_as_read().await }
    });
    wait_until("the room is being marked as read", || server.is_holding()).await;
    let marking = glib::spawn_future_local({
        let room = room.clone();
        async move { room.mark_unread_from(event_id!("$third")).await }
    });
    settle().await;
    server.release();
    reading.await.unwrap();
    assert_eq!(marking.await.unwrap(), Ok(()));

    let changes = marker_changes(&server);
    assert_eq!(
        changes[changes.len() - 2..],
        [backward_move(), json!({ "unread": true })],
        "{changes:?}"
    );
    assert!(room.holds_read_markers());

    // The other way around.
    let before = changes.len();
    server.hold_next("/read_markers");
    let marking = glib::spawn_future_local({
        let room = room.clone();
        async move { room.mark_unread_from(event_id!("$third")).await }
    });
    wait_until("the marker is being moved", || server.is_holding()).await;
    let reading = glib::spawn_future_local({
        let room = room.clone();
        async move { room.mark_as_read().await }
    });
    settle().await;
    server.release();
    assert_eq!(marking.await.unwrap(), Ok(()));
    reading.await.unwrap();

    let changes = marker_changes(&server).split_off(before);
    assert_eq!(
        changes[..2],
        [backward_move(), json!({ "unread": true })],
        "{changes:?}"
    );
    assert!(changes.len() > 2);
    assert!(!room.holds_read_markers());
}

#[gtk::test]
async fn a_failed_attempt_does_not_end_the_hold_of_the_next_one() {
    let server = Server::default();
    let (_session, room) = room_with_messages(&server).await;

    server.fail_next_read_markers();
    server.hold_next("/read_markers");
    let first = glib::spawn_future_local({
        let room = room.clone();
        async move { room.mark_unread_from(event_id!("$third")).await }
    });
    wait_until("the marker is being moved", || server.is_holding()).await;
    let second = glib::spawn_future_local({
        let room = room.clone();
        async move { room.mark_unread_from(event_id!("$third")).await }
    });
    settle().await;
    server.release();

    assert_eq!(first.await.unwrap(), Err(()));
    assert_eq!(second.await.unwrap(), Ok(()));
    assert!(room.holds_read_markers());
}

#[gtk::test]
async fn leaving_while_the_marker_moves_does_not_hold_the_room() {
    let server = Server::default();
    let (_session, room) = room_with_messages(&server).await;

    server.hold_next("/read_markers");
    let marking = glib::spawn_future_local({
        let room = room.clone();
        async move { room.mark_unread_from(event_id!("$third")).await }
    });
    wait_until("the marker is being moved", || server.is_holding()).await;
    room.release_read_markers();
    server.release();

    assert_eq!(marking.await.unwrap(), Ok(()));
    assert!(!room.holds_read_markers());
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
