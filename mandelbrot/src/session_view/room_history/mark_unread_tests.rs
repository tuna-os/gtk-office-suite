//! Tests of room history actions.

use std::{ops::ControlFlow, time::Duration};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gio, glib};
use ruma::{event_id, room_id};
use serde_json::json;

use super::{EventRow, RoomHistory};
use crate::{
    config::tests::BUILD_DIR,
    session::{
        Event, Room, Session, Timeline,
        pinned_events_tests::{Server, event_ids, session_and_room, sync, wait_until},
        reply_tests::{application, run_in_own_process},
    },
};

/// A room with two messages in its live timeline, and a room history that does
/// not show it yet.
async fn room_and_history(server: &Server) -> (Session, Room, RoomHistory) {
    adw::init().expect("libadwaita should initialize");
    for file in [
        "data/resources/resources.gresource",
        "src/ui-resources.gresource",
    ] {
        let resource =
            gio::Resource::load(format!("{BUILD_DIR}/{file}")).expect("gresource file should load");
        gio::resources_register(&resource);
    }

    let (session, room) = session_and_room(server).await;
    let timeline = room.live_timeline();
    for event_id in ["$first", "$second"] {
        server.receive_event(event_id, &json!({ "msgtype": "m.text", "body": event_id }));
    }
    sync(&session.client()).await;
    wait_until("the messages are listed", || {
        event_ids(&timeline) == ["$first", "$second"]
    })
    .await;

    (session, room, RoomHistory::new())
}

/// Whether the given menu, or one of its sections or submenus, has an item with
/// the given action.
fn has_item(menu: &gio::MenuModel, action: &str) -> bool {
    (0..menu.n_items()).any(|i| {
        menu.item_attribute_value(i, "action", None)
            .is_some_and(|value| value.str() == Some(action))
            || ["section", "submenu"].iter().any(|link| {
                menu.item_link(i, link)
                    .is_some_and(|menu| has_item(&menu, action))
            })
    })
}

#[gtk::test]
async fn the_context_menu_has_the_action() {
    let server = Server::default();
    let (_session, _room, history) = room_and_history(&server).await;
    let menu = history.event_context_menu().popover.menu_model().unwrap();

    assert!(has_item(&menu, "event.mark-unread-from-here"));
}

#[gtk::test]
async fn showing_another_room_ends_the_hold() {
    let server = Server::default();
    let (session, room, history) = room_and_history(&server).await;

    server.set_room_id(room_id!("!other:matrix.example"));
    let updates = sync(&session.client()).await;
    session.room_list().handle_room_updates(updates);
    let other = session
        .room_list()
        .get(room_id!("!other:matrix.example"))
        .unwrap();

    history.set_timeline(Some(room.live_timeline()));

    // Other messages of the same room are not another room.
    room.mark_unread_from(event_id!("$second")).await.unwrap();
    history.set_timeline(Some(Timeline::focused_on(&room, event_id!("$rules"))));
    assert!(room.holds_read_markers());

    // Another room, then back.
    history.set_timeline(Some(other.live_timeline()));
    assert!(!room.holds_read_markers());
    history.set_timeline(Some(room.live_timeline()));
    assert!(!room.holds_read_markers());

    // No room at all.
    room.mark_unread_from(event_id!("$second")).await.unwrap();
    history.set_timeline(None::<Timeline>);
    assert!(!room.holds_read_markers());
}

const OPT_IN_ENV: &str = "MANDELBROT_EXPERIMENTAL_MARK_UNREAD";
const ACTION: &str = "mark-unread-from-here";

/// Whether this process is only for the given test, with the opt-in set to the
/// given value. These tests need message rows, which need the `Application`.
fn is_own_process(test: &str, opt_in: Option<&str>) -> bool {
    run_in_own_process(module_path!(), test, false, &[(OPT_IN_ENV, opt_in)])
}

/// A server that can move the fully-read marker backward.
fn server_with_feature() -> Server {
    let server = Server::default();
    server.advertise("com.beeper.msc4446");
    server
}

fn event(room: &Room, event_id: &str) -> Event {
    room.live_timeline()
        .items()
        .iter::<glib::Object>()
        .filter_map(|item| item.unwrap().downcast::<Event>().ok())
        .find(|event| event.event_id().is_some_and(|id| id == event_id))
        .unwrap()
}

/// A row of the history for the given event.
fn event_row(history: &RoomHistory, room: &Room, event_id: &str) -> EventRow {
    let row = EventRow::new(history);
    row.set_event(Some(event(room, event_id)));
    row
}

fn has_action(group: Option<gio::SimpleActionGroup>) -> bool {
    group.is_some_and(|group| group.has_action(ACTION))
}

/// Let the check of the server features end.
async fn settle() {
    glib::timeout_future(Duration::from_millis(500)).await;
}

fn show(child: &impl IsA<gtk::Widget>) -> gtk::Window {
    let window = gtk::Window::builder()
        .default_width(600)
        .default_height(600)
        .child(child)
        .build();
    window.present();
    window
}

#[gtk::test]
async fn the_action_moves_the_marker_before_the_message_of_the_row() {
    if !is_own_process(
        "the_action_moves_the_marker_before_the_message_of_the_row",
        Some("1"),
    ) {
        return;
    }
    let _app = application();
    let server = server_with_feature();
    let (_session, room, history) = room_and_history(&server).await;

    let row = event_row(&history, &room, "$second");
    wait_until("the row has the action", || has_action(row.action_group())).await;

    row.activate_action(&format!("event.{ACTION}"), None)
        .unwrap();
    wait_until("the room is marked as unread", || {
        server.read_requests().len() == 2
    })
    .await;
    let (path, content) = server.read_requests().remove(0);
    assert!(path.ends_with("/read_markers"), "{path}");
    assert_eq!(
        content,
        json!({ "m.fully_read": "$first", "com.beeper.allow_backward": true })
    );
}

#[gtk::test]
async fn the_action_is_not_offered_without_the_server_feature() {
    if !is_own_process(
        "the_action_is_not_offered_without_the_server_feature",
        Some("1"),
    ) {
        return;
    }
    let _app = application();
    let server = Server::default();
    let (_session, room, history) = room_and_history(&server).await;

    let row = event_row(&history, &room, "$second");
    settle().await;

    assert!(!has_action(row.action_group()));
}

#[gtk::test]
async fn the_action_is_not_offered_without_the_opt_in() {
    if !is_own_process("the_action_is_not_offered_without_the_opt_in", None) {
        return;
    }
    let _app = application();
    let server = server_with_feature();
    let (_session, room, history) = room_and_history(&server).await;

    let row = event_row(&history, &room, "$second");
    settle().await;

    assert!(!has_action(row.action_group()));
}

#[gtk::test]
async fn date_jump_action_opens_the_returned_event() {
    if !run_in_own_process(
        module_path!(),
        "date_jump_action_opens_the_returned_event",
        false,
        &[],
    ) {
        return;
    }
    let _app = application();
    let server = Server::default();
    let timestamp = ruma::MilliSecondsSinceUnixEpoch::now();
    server.set_timestamp_to_event_response(
        200,
        json!({
            "event_id": "$date-jump",
            "origin_server_ts": timestamp.get(),
        }),
    );
    let (_session, room, history) = room_and_history(&server).await;
    history.set_timeline(Some(room.live_timeline()));
    let window = adw::Window::new();
    window.set_content(Some(&history));
    window.present();

    let menu = history.imp().room_menu.menu_model().unwrap();
    assert!(has_item(&menu, "room-history.jump-to-date"));
    assert!(
        history
            .activate_action("room-history.jump-to-date", None)
            .is_ok()
    );

    wait_until("the date picker is open", || {
        window.visible_dialog().is_some()
    })
    .await;
    let dialog = window
        .visible_dialog()
        .and_downcast::<adw::AlertDialog>()
        .expect("the date picker should be an alert dialog");
    let calendar = dialog
        .extra_child()
        .and_downcast::<gtk::Calendar>()
        .expect("the date picker should contain a calendar");
    let date = calendar.date();
    let midnight =
        glib::DateTime::from_local(date.year(), date.month(), date.day_of_month(), 0, 0, 0.0)
            .unwrap();
    dialog.emit_by_name::<()>("response", &[&"jump"]);

    wait_until("the selected event is loaded", || {
        history.timeline().is_some_and(|timeline| {
            timeline.is_focused() && event_ids(&timeline).contains(&"$date-jump".to_owned())
        })
    })
    .await;
    assert!(
        server
            .timestamp_to_event_requests()
            .iter()
            .any(|request| request.contains(&format!("ts={}", midnight.to_unix() * 1000)))
    );
}

#[gtk::test]
async fn date_jump_does_not_open_an_event_in_a_room_selected_after_request() {
    let server = Server::default();
    server.set_timestamp_to_event_response(
        200,
        json!({
            "event_id": "$previous-room-event",
            "origin_server_ts": 1,
        }),
    );
    let (session, room, history) = room_and_history(&server).await;

    server.set_room_id(room_id!("!other:matrix.example"));
    let updates = sync(&session.client()).await;
    session.room_list().handle_room_updates(updates);
    let other = session
        .room_list()
        .get(room_id!("!other:matrix.example"))
        .unwrap();
    let other_timeline = other.live_timeline();

    server.hold_next("timestamp_to_event");
    history.set_timeline(Some(room.live_timeline()));
    history
        .imp()
        .jump_to_timestamp(ruma::MilliSecondsSinceUnixEpoch::now());
    wait_until("the timestamp request is held", || server.is_holding()).await;

    history.set_timeline(Some(other_timeline.clone()));
    server.release();
    wait_until("the timestamp request is handled", || {
        !server.timestamp_to_event_requests().is_empty()
    })
    .await;
    settle().await;

    assert_eq!(history.timeline(), Some(other_timeline));
    assert_eq!(history.imp().room().unwrap().room_id(), other.room_id());
}

#[test]
fn date_to_timestamp_uses_start_of_day() {
    let date = glib::DateTime::from_local(2026, 12, 31, 14, 23, 42.0).unwrap();
    let midnight = glib::DateTime::from_local(2026, 12, 31, 0, 0, 0.0).unwrap();

    assert_eq!(
        u64::from(super::date_to_timestamp(&date).unwrap().get()),
        u64::try_from(midnight.to_unix()).unwrap() * 1000
    );
}

#[gtk::test]
async fn the_action_appears_once_an_earlier_message_is_loaded() {
    if !is_own_process(
        "the_action_appears_once_an_earlier_message_is_loaded",
        Some("1"),
    ) {
        return;
    }
    let _app = application();
    let server = server_with_feature();
    server.add_older_event("$older");
    let (session, room, history) = room_and_history(&server).await;
    let timeline = room.live_timeline();

    // The row is built for the first loaded message.
    let row = event_row(&history, &room, "$first");
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
    rows.append(&row);
    let _window = show(&rows);
    settle().await;
    assert!(
        event_ids(&timeline) == ["$first", "$second"],
        "the live timeline contains only the initial messages before backfill"
    );
    assert!(
        !has_action(row.action_group()),
        "the mark-unread action is absent before backfill"
    );

    timeline.paginate_backwards(|| ControlFlow::Break(())).await;
    wait_until("the earlier message is listed", || {
        event_ids(&timeline) == ["$older", "$first", "$second"]
    })
    .await;

    wait_until("the row has the action", || {
        row.activate_action("context-menu.activate", None).unwrap();
        let action_is_present = has_action(row.action_group());
        row.activate_action("context-menu.close", None).unwrap();
        action_is_present
    })
    .await;

    // It is only for messages, also when the menu is opened.
    server.receive_join("$join");
    sync(&session.client()).await;
    wait_until("the state event is listed", || {
        event_ids(&timeline).ends_with(&["$join".to_owned()])
    })
    .await;
    let join_row = event_row(&history, &room, "$join");
    rows.append(&join_row);
    join_row
        .activate_action("context-menu.activate", None)
        .unwrap();
    join_row
        .activate_action("context-menu.close", None)
        .unwrap();
    join_row
        .activate_action("context-menu.activate", None)
        .unwrap();
    join_row
        .activate_action("context-menu.close", None)
        .unwrap();
    settle().await;
    assert!(
        !has_action(join_row.action_group()),
        "the join event does not offer the mark-unread action"
    );
}

#[gtk::test]
async fn showing_another_page_ends_the_hold() {
    if !is_own_process("showing_another_page_ends_the_hold", Some("1")) {
        return;
    }
    let _app = application();
    let server = server_with_feature();
    let (_session, room, history) = room_and_history(&server).await;

    let stack = gtk::Stack::new();
    stack.add_child(&history);
    let other_page = gtk::Label::new(Some("Other page"));
    stack.add_child(&other_page);
    let _window = show(&stack);
    history.set_timeline(Some(room.live_timeline()));
    wait_until("the history is shown", || history.is_mapped()).await;

    room.mark_unread_from(event_id!("$second")).await.unwrap();
    assert!(room.holds_read_markers());

    stack.set_visible_child(&other_page);
    wait_until("the history is hidden", || !history.is_mapped()).await;
    assert!(!room.holds_read_markers());
}
