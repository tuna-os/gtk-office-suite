//! Tests of the widgets of "mark unread from here".

use adw::prelude::*;
use gtk::{gio, glib};
use ruma::{event_id, room_id};
use serde_json::json;

use super::RoomHistory;
use crate::{
    config::tests::BUILD_DIR,
    session::{
        Room, Session, Timeline,
        pinned_events_tests::{Server, event_ids, session_and_room, sync, wait_until},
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
        let resource = gio::Resource::load(format!("{BUILD_DIR}/{file}"))
            .expect("gresource file should load");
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
