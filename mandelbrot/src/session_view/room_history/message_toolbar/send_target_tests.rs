//! Tests of the room that an attachment is sent to, when the toolbar is moved
//! to another room while it is being sent.

use std::{
    pin::pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use adw::prelude::*;
use gtk::{gdk, gio, glib, subclass::prelude::*};
use matrix_sdk::{
    Client, SessionMeta, SessionTokens, authentication::matrix::MatrixSession,
    config::SyncSettings, store::RoomLoadSettings,
};
use ruma::{owned_device_id, owned_user_id};
use serde_json::{Value as JsonValue, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use super::{AttachmentDialog, MessageToolbar};
use crate::{
    config::tests::BUILD_DIR,
    session::{Session, Timeline},
    spawn, spawn_tokio,
    utils::LoadingState,
};

const OWN_USER: &str = "@user:matrix.example";
const FIRST_ROOM: &str = "!first:matrix.example";
const SECOND_ROOM: &str = "!second:matrix.example";
/// A room where we may not send messages.
const READ_ONLY_ROOM: &str = "!read-only:matrix.example";

/// The rooms where a message was sent, as they appear in the request paths.
type SentTo = Arc<Mutex<Vec<String>>>;

fn sync_response() -> JsonValue {
    let room = |power_levels: JsonValue| {
        let events = [
            (
                "m.room.create",
                String::new(),
                json!({ "room_version": "10" }),
            ),
            (
                "m.room.member",
                OWN_USER.to_owned(),
                json!({ "membership": "join" }),
            ),
            ("m.room.power_levels", String::new(), power_levels),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (kind, state_key, content))| {
            json!({
                "event_id": format!("$state{i}"),
                "origin_server_ts": 1,
                "sender": OWN_USER,
                "type": kind,
                "state_key": state_key,
                "content": content,
            })
        })
        .collect::<Vec<_>>();
        json!({ "state": { "events": events } })
    };

    json!({
        "next_batch": "1",
        "rooms": { "join": {
            FIRST_ROOM: room(json!({ "users": { OWN_USER: 100 } })),
            SECOND_ROOM: room(json!({ "users": { OWN_USER: 100 } })),
            READ_ONLY_ROOM: room(json!({ "events_default": 50 })),
        } },
    })
}

/// Answer one request of a homeserver with the two rooms above.
async fn answer(mut stream: TcpStream, sent_to: SentTo) -> Option<()> {
    let mut request = Vec::new();
    let head = loop {
        if stream.read_buf(&mut request).await.ok()? == 0 {
            return None;
        }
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
            break head;
        }
    };
    let path = head.split_whitespace().nth(1)?.split('?').next()?;

    let body = if path.ends_with("/client/versions") {
        Some(json!({ "versions": ["v1.11"] }))
    } else if path.ends_with("/v3/sync") {
        Some(sync_response())
    } else if path.ends_with("/media/config") {
        Some(json!({ "m.upload.size": 50_000_000 }))
    } else if path.ends_with("/media/v3/upload") {
        Some(json!({ "content_uri": "mxc://matrix.example/file" }))
    } else if path.ends_with("/messages") {
        Some(json!({ "chunk": [], "start": "start" }))
    } else if let Some((room_path, _)) = path.split_once("/send/m.room.message/") {
        let room = room_path.rsplit('/').next()?;
        let room = room.replace("%21", "!").replace("%3A", ":");
        sent_to.lock().unwrap().push(room);
        Some(json!({ "event_id": "$sent" }))
    } else {
        None
    };

    let (status, body) = match body {
        Some(body) => ("200 OK", body),
        None => (
            "404 Not Found",
            json!({ "errcode": "M_NOT_FOUND", "error": "Not found" }),
        ),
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

async fn serve(sent_to: SentTo) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(answer(stream, sent_to.clone()));
        }
    });

    url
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

/// A toolbar that shows the first room, in a window.
struct Fixture {
    toolbar: MessageToolbar,
    window: adw::Window,
    second_timeline: Timeline,
    read_only_timeline: Timeline,
    sent_to: SentTo,
    // The rooms only hold weak references to their session.
    _session: Session,
}

impl Fixture {
    async fn new() -> Self {
        // The app does this at startup.
        let _ = rustls::crypto::ring::default_provider().install_default();
        adw::init().unwrap();
        sourceview::init();
        for resources in [
            "data/resources/resources.gresource",
            "src/ui-resources.gresource",
        ] {
            let resources = gio::Resource::load(format!("{BUILD_DIR}/{resources}"))
                .expect("resources should be built");
            gio::resources_register(&resources);
        }

        let sent_to = SentTo::default();
        let server_sent_to = sent_to.clone();
        let (client, rooms) = spawn_tokio!(async move {
            let client = Client::builder()
                .homeserver_url(serve(server_sent_to).await)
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

        // Timelines are preloaded one at a time, so don't wait for the rooms of
        // other tests. A room asks for its preload as soon as it is loaded, so
        // all of them must be told before we wait for any.
        let rooms = [FIRST_ROOM, SECOND_ROOM, READ_ONLY_ROOM].map(|id| {
            let room = session.room_list().get(id.try_into().unwrap()).unwrap();
            room.live_timeline()
                .connect_preload_notify(|timeline| timeline.set_preload(false));
            (id, room)
        });

        let mut timelines = Vec::new();
        for (id, room) in rooms {
            let timeline = room.live_timeline();
            wait_until("the timeline is loaded", || {
                timeline.state() == LoadingState::Ready
            })
            .await;
            // The permissions are loaded on their own, and nothing can be sent
            // before that.
            if id != READ_ONLY_ROOM {
                wait_until("we may send messages", || {
                    room.permissions().can_send_message()
                })
                .await;
            }
            timelines.push(timeline);
        }
        let read_only_timeline = timelines.pop().unwrap();
        let second_timeline = timelines.pop().unwrap();

        let toolbar = glib::Object::new::<MessageToolbar>();
        let window = adw::Window::builder().content(&toolbar).build();
        toolbar.set_timeline(timelines.pop().as_ref());
        window.present();

        Self {
            toolbar,
            window,
            second_timeline,
            read_only_timeline,
            sent_to,
            _session: session,
        }
    }

    /// Show the other room, like another app can make us do.
    fn show_second_room(&self) {
        self.toolbar.set_timeline(Some(&self.second_timeline));
    }

    /// Show a room where we may not send messages.
    fn show_read_only_room(&self) {
        self.toolbar.set_timeline(Some(&self.read_only_timeline));
        assert!(!self.toolbar.imp().can_compose_message());
    }

    /// Wait for the preview of an attachment, and confirm it.
    async fn confirm_preview(&self) {
        wait_until("the preview can be sent", || {
            self.preview_send_button()
                .is_some_and(|button| button.is_sensitive())
        })
        .await;
        self.preview_send_button().unwrap().emit_clicked();
    }

    fn preview_send_button(&self) -> Option<gtk::Button> {
        let dialog = self
            .window
            .visible_dialog()
            .and_downcast::<AttachmentDialog>()?;
        find_button(dialog.upcast_ref(), "_Send")
    }

    async fn assert_sent_to_the_first_room(&self) {
        wait_until("the attachment is sent", || {
            !self.sent_to.lock().unwrap().is_empty()
        })
        .await;
        assert_eq!(*self.sent_to.lock().unwrap(), [FIRST_ROOM]);
        self.window.close();
    }
}

fn find_button(widget: &gtk::Widget, label: &str) -> Option<gtk::Button> {
    if let Some(button) = widget.downcast_ref::<gtk::Button>()
        && button.label().as_deref() == Some(label)
    {
        return Some(button.clone());
    }

    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(button) = find_button(&widget, label) {
            return Some(button);
        }
        child = widget.next_sibling();
    }
    None
}

fn text_file() -> (gio::File, gio::FileIOStream) {
    let (file, stream) = gio::File::new_tmp(Some("report-XXXXXX.txt")).unwrap();
    stream
        .output_stream()
        .write_all(b"report", gio::Cancellable::NONE)
        .unwrap();
    (file, stream)
}

fn texture() -> gdk::Texture {
    gdk::MemoryTexture::new(
        1,
        1,
        gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from_static(&[0; 4]),
        4,
    )
    .upcast()
}

#[gtk::test]
async fn a_shared_file_goes_to_the_room_of_its_preview() {
    let fixture = Fixture::new().await;
    let (file, _stream) = text_file();

    let toolbar = fixture.toolbar.clone();
    spawn!(async move {
        toolbar.send_file(file).await;
    });
    wait_until("the preview is open", || {
        fixture.preview_send_button().is_some()
    })
    .await;
    fixture.show_second_room();
    fixture.confirm_preview().await;

    fixture.assert_sent_to_the_first_room().await;
}

#[gtk::test]
async fn a_shared_file_is_refused_while_another_one_is_being_sent() {
    let fixture = Fixture::new().await;
    let (first, _first_stream) = text_file();
    let (second, _second_stream) = text_file();

    let toolbar = fixture.toolbar.clone();
    spawn!(async move {
        toolbar.send_file(first).await;
    });
    wait_until("the preview is open", || {
        fixture.preview_send_button().is_some()
    })
    .await;
    assert!(!fixture.toolbar.send_file(second).await);

    fixture.confirm_preview().await;
    fixture.assert_sent_to_the_first_room().await;
}

#[gtk::test]
async fn a_shared_file_is_refused_where_we_may_not_send_messages() {
    let fixture = Fixture::new().await;
    let (file, _stream) = text_file();
    fixture.show_read_only_room();

    assert!(!fixture.toolbar.send_file(file).await);

    assert!(fixture.preview_send_button().is_none());
    fixture.window.close();
}

#[gtk::test]
async fn a_chosen_file_goes_to_the_room_where_it_was_asked_for() {
    let fixture = Fixture::new().await;
    let (file, _stream) = text_file();

    let (chooser, chosen) = futures_channel::oneshot::channel();
    let toolbar = fixture.toolbar.clone();
    spawn!(async move {
        toolbar
            .imp()
            .send_chosen_file(async move { Ok(chosen.await.unwrap()) })
            .await;
    });
    // Let the file chooser open before the room changes.
    glib::timeout_future(Duration::from_millis(10)).await;
    fixture.show_second_room();
    chooser.send(file).unwrap();
    fixture.confirm_preview().await;

    fixture.assert_sent_to_the_first_room().await;
}

/// Paste what is in the clipboard, and show another room before it was read.
async fn paste_and_show(fixture: &Fixture, show_other_room: fn(&Fixture)) {
    let toolbar = fixture.toolbar.clone();
    let mut paste = pin!(async move { toolbar.imp().read_clipboard_file().await });
    assert!(futures_util::poll!(paste.as_mut()).is_pending());
    show_other_room(fixture);

    let confirm = pin!(fixture.confirm_preview());
    futures_util::future::join(paste, confirm).await;
}

#[gtk::test]
async fn a_pasted_image_goes_to_the_room_where_it_was_pasted() {
    let fixture = Fixture::new().await;
    fixture.toolbar.clipboard().set_texture(&texture());

    paste_and_show(&fixture, Fixture::show_second_room).await;

    fixture.assert_sent_to_the_first_room().await;
}

#[gtk::test]
async fn a_pasted_file_goes_to_the_room_where_it_was_pasted() {
    let fixture = Fixture::new().await;
    let (file, _stream) = text_file();
    fixture.toolbar.clipboard().set(&file);

    paste_and_show(&fixture, Fixture::show_second_room).await;

    fixture.assert_sent_to_the_first_room().await;
}

#[gtk::test]
async fn a_pasted_image_is_kept_when_a_read_only_room_is_shown() {
    let fixture = Fixture::new().await;
    fixture.toolbar.clipboard().set_texture(&texture());

    paste_and_show(&fixture, Fixture::show_read_only_room).await;

    fixture.assert_sent_to_the_first_room().await;
}

#[gtk::test]
async fn a_pasted_file_is_kept_when_a_read_only_room_is_shown() {
    let fixture = Fixture::new().await;
    let (file, _stream) = text_file();
    fixture.toolbar.clipboard().set(&file);

    paste_and_show(&fixture, Fixture::show_read_only_room).await;

    fixture.assert_sent_to_the_first_room().await;
}
