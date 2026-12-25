//! Tests of the buttons of a file row in the room history, with a minimal
//! homeserver (#3281).
//!
//! The Save dialog is GTK's own. Inside a sandbox, run with
//! `GDK_DEBUG=no-portals`, as CI does.

use std::time::{Duration, Instant};

use gtk::gio;
use matrix_sdk::{
    Client, SessionMeta, SessionTokens, authentication::matrix::MatrixSession,
    config::SyncSettings, deserialized_responses::TimelineEvent, store::RoomLoadSettings,
};
use ruma::{owned_device_id, owned_user_id, serde::Raw};
use serde_json::{Value as JsonValue, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

use super::*;
use crate::{config::tests::BUILD_DIR, session::Session, spawn_tokio};

const ROOM: &str = "!room:matrix.example";

/// Serve a homeserver with one room, where every file is a shell script, and
/// return its URL.
async fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut request = Vec::new();
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    if stream.read_buf(&mut request).await.unwrap_or_default() == 0 {
                        return;
                    }
                }

                let request = String::from_utf8_lossy(&request);
                let (status, body) = if request.contains("/client/versions") {
                    (200, json!({ "versions": ["v1.11"] }).to_string())
                } else if request.contains("/v3/sync") {
                    let sync = json!({
                        "next_batch": "1",
                        "rooms": { "join": { ROOM: {} } },
                    });
                    (200, sync.to_string())
                } else if request.contains("/media/") {
                    (200, "#!/bin/sh\n".to_owned())
                } else {
                    let error = json!({ "errcode": "M_NOT_FOUND", "error": "" });
                    (404, error.to_string())
                };
                let response = format!(
                    "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });

    url
}

/// A session with the room above.
async fn load_session() -> Session {
    // The app does this at startup.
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
            .homeserver_url(serve().await)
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
}

/// A file event called `filename` in the room of the session.
fn file_event(session: &Session, filename: &str) -> HistoryViewerEvent {
    let room = session.room_list().get(ROOM.try_into().unwrap()).unwrap();
    let event: JsonValue = json!({
        "event_id": format!("${filename}"),
        "origin_server_ts": 1,
        "sender": "@alice:matrix.example",
        "type": "m.room.message",
        "content": {
            "msgtype": "m.file",
            "body": filename,
            // A media ID cannot contain a dot.
            "url": "mxc://matrix.example/file",
        },
    });
    let event = TimelineEvent::from_plaintext(Raw::new(&event).unwrap().cast_unchecked());

    HistoryViewerEvent::try_new(&room, &event).unwrap()
}

/// A row for the event, in a window like the one of the room details.
#[allow(deprecated)]
fn present_row(event: &HistoryViewerEvent) -> (adw::PreferencesWindow, super::super::FileRow) {
    let row = super::super::FileRow::new();
    row.set_event(Some(event.clone()));

    let page = adw::PreferencesPage::new();
    let group = adw::PreferencesGroup::new();
    group.add(&row);
    page.add(&group);
    let window = adw::PreferencesWindow::new();
    adw::prelude::PreferencesWindowExt::add(&window, &page);
    window.present();

    (window, row)
}

/// The button of the row with the given icon.
fn button(row: &impl IsA<gtk::Widget>, icon_name: &str) -> Option<gtk::Button> {
    let mut child = row.first_child();
    while let Some(widget) = child {
        if let Some(button) = widget.downcast_ref::<gtk::Button>() {
            if button.icon_name().as_deref() == Some(icon_name) {
                return Some(button.clone());
            }
        } else if let Some(button) = button(&widget, icon_name) {
            return Some(button);
        }
        child = widget.next_sibling();
    }
    None
}

/// The warning shown in the window, if any.
#[allow(deprecated)]
fn warning(window: &adw::PreferencesWindow) -> Option<adw::AlertDialog> {
    window.visible_dialog().and_downcast()
}

/// The dialog to choose where to save a file, if it is open.
fn save_dialog() -> Option<gtk::Window> {
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
        .find(|window| window.is_visible() && window.title().as_deref() == Some("Save File"))
}

async fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out: {what}"
        );
        glib::timeout_future(Duration::from_millis(10)).await;
    }
}

#[gtk::test]
async fn open_warns_about_a_script_and_save_only_saves() {
    let session = load_session().await;
    let (window, row) = present_row(&file_event(&session, "run.sh"));

    let open = button(&row, "document-open-symbolic").expect("the row should offer Open");
    let save = button(&row, "save-symbolic").expect("the row should offer Save");

    open.emit_clicked();
    wait_until("Open warns", || warning(&window).is_some()).await;
    let dialog = warning(&window).unwrap();
    assert_eq!(dialog.heading().as_deref(), Some("Open This File?"));
    assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
    // Cancel, so the portal is never reached.
    // Closing answers "close", not "open".
    dialog.close();
    wait_until("the warning is closed", || warning(&window).is_none()).await;

    save.emit_clicked();
    wait_until("Save asks where to", || save_dialog().is_some()).await;
    assert!(warning(&window).is_none());
    assert!(save_dialog().unwrap().is_modal());
    save_dialog().unwrap().close();
    wait_until("the file dialog is closed", || save_dialog().is_none()).await;

    // A recycled row keeps both buttons.
    row.set_event(Some(file_event(&session, "other.sh")));
    assert_eq!(open.icon_name().as_deref(), Some("document-open-symbolic"));
    assert_eq!(save.icon_name().as_deref(), Some("save-symbolic"));

    window.close();
}
