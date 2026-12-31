//! Tests of the room that an attachment is sent to, when the toolbar is moved
//! to another room while it is being sent, and of sending stickers.

use std::{
    pin::pin,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use adw::prelude::*;
use gtk::{gdk, gio, glib, subclass::prelude::*};
use mandelbrot_bridges::image_pack::{OfferedPack, PackImage};
use matrix_sdk::{
    Client, SessionMeta, SessionTokens, authentication::matrix::MatrixSession,
    config::SyncSettings, store::RoomLoadSettings,
};
use matrix_sdk_ui::timeline::TimelineEventItemId;
use ruma::{event_id, owned_device_id, owned_user_id};
use serde_json::{Value as JsonValue, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use super::{AttachmentDialog, MessageToolbar, sticker_picker};
use crate::{
    config::tests::BUILD_DIR,
    session::{Session, Timeline, pinned_events_tests::event_ids},
    spawn, spawn_tokio,
    utils::LoadingState,
};

const OWN_USER: &str = "@user:matrix.example";
/// The other member of the rooms.
const BOB: &str = "@bob:matrix.example";
const FIRST_ROOM: &str = "!first:matrix.example";
const SECOND_ROOM: &str = "!second:matrix.example";
/// A room where we may not send messages.
const READ_ONLY_ROOM: &str = "!read-only:matrix.example";
/// A room bridged to a network that has no bold text.
const BRIDGED_ROOM: &str = "!bridged:matrix.example";
/// A room where we may send messages, but no stickers.
const NO_STICKERS_ROOM: &str = "!no-stickers:matrix.example";
/// A room with a sticker pack, that we have left.
const LEFT_ROOM: &str = "!left:matrix.example";

/// The rooms where a message was sent, as they appear in the request paths, and
/// the content of the message.
type SentTo = Arc<Mutex<Vec<(String, JsonValue)>>>;

fn sync_response() -> JsonValue {
    let pack = |name: &str| {
        json!({
            "event_id": "$pack",
            "origin_server_ts": 1,
            "sender": OWN_USER,
            "type": "m.room.image_pack",
            "state_key": "",
            "content": {
                "pack": { "display_name": name },
                "images": { "a": { "url": "mxc://matrix.example/a" } },
            },
        })
    };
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
        .chain([json!({
            "event_id": "$bob",
            "origin_server_ts": 1,
            "sender": BOB,
            "type": "m.room.member",
            "state_key": BOB,
            "content": { "membership": "join", "displayname": "Bob" },
        })])
        .collect::<Vec<_>>();
        json!({ "state": { "events": events } })
    };

    let mut bridged = room(json!({ "users": { OWN_USER: 100 } }));
    let bridge_state = [
        (
            "m.bridge",
            json!({
                "bridgebot": OWN_USER,
                "protocol": { "id": "network" },
                "channel": { "id": "channel" },
            }),
        ),
        (
            "com.beeper.room_features",
            json!({
                "formatting": { "bold": -2 },
                "file": {
                    "m.file": {
                        "mime_types": { "*/*": 2 },
                        "caption": 2,
                        "max_caption_length": 22,
                    },
                    "m.sticker": { "mime_types": { "image/webp": 2 } },
                },
            }),
        ),
    ];
    for (kind, content) in bridge_state {
        bridged["state"]["events"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "event_id": format!("${kind}"),
                "origin_server_ts": 1,
                "sender": OWN_USER,
                "type": kind,
                "state_key": "network",
                "content": content,
            }));
    }

    let mut first = room(json!({ "users": { OWN_USER: 100 } }));
    // Our own message: an unread one would update the badge of the app.
    first["timeline"] = json!({ "events": [{
        "event_id": "$question",
        "origin_server_ts": 2,
        "sender": OWN_USER,
        "type": "m.room.message",
        "content": { "msgtype": "m.text", "body": "A question" },
    }] });
    let mut second = room(json!({ "users": { OWN_USER: 100 } }));
    second["state"]["events"]
        .as_array_mut()
        .unwrap()
        .push(pack("Joined pack"));

    json!({
        "next_batch": "1",
        "account_data": { "events": [{
            "type": "m.image_pack.rooms",
            "content": { "rooms": {
                SECOND_ROOM: { "": {} },
                LEFT_ROOM: { "": {} },
            } },
        }] },
        "rooms": { "leave": {
            LEFT_ROOM: { "state": { "events": [pack("Left pack")] } },
        }, "join": {
            FIRST_ROOM: first,
            SECOND_ROOM: second,
            NO_STICKERS_ROOM: room(json!({ "events": { "m.sticker": 50 } })),
            READ_ONLY_ROOM: room(json!({ "events_default": 50 })),
            BRIDGED_ROOM: bridged,
        } },
    })
}

/// Answer one request of a homeserver with the two rooms above.
async fn answer(mut stream: TcpStream, sent_to: SentTo) -> Option<()> {
    let mut request = Vec::new();
    let (head, content) = loop {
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
            let content = serde_json::from_slice(&request[head_len + 4..]).unwrap_or_default();
            break (head, content);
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
    } else if path.contains("/event/") {
        Some(json!({
            "event_id": "$question",
            "room_id": FIRST_ROOM,
            "origin_server_ts": 2,
            "sender": OWN_USER,
            "type": "m.room.message",
            "content": { "msgtype": "m.text", "body": "A question" },
        }))
    } else if let Some((room_path, _)) = path
        .split_once("/send/m.room.message/")
        .or_else(|| path.split_once("/send/m.sticker/"))
    {
        let room = room_path.rsplit('/').next()?;
        let room = room.replace("%21", "!").replace("%3A", ":");
        sent_to.lock().unwrap().push((room, content));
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
    bridged_timeline: Timeline,
    read_only_timeline: Timeline,
    no_stickers_timeline: Timeline,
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
        let rooms = [
            FIRST_ROOM,
            SECOND_ROOM,
            BRIDGED_ROOM,
            NO_STICKERS_ROOM,
            READ_ONLY_ROOM,
        ]
        .map(|id| {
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
        let no_stickers_timeline = timelines.pop().unwrap();
        let bridged_timeline = timelines.pop().unwrap();
        let second_timeline = timelines.pop().unwrap();

        let toolbar = glib::Object::new::<MessageToolbar>();
        // A window that can show toasts.
        #[allow(deprecated)]
        let window = {
            let group = adw::PreferencesGroup::new();
            group.add(&toolbar);
            let page = adw::PreferencesPage::new();
            page.add(&group);
            let window = adw::PreferencesWindow::new();
            window.add(&page);
            window.upcast::<adw::Window>()
        };
        toolbar.set_timeline(timelines.pop().as_ref());
        window.present();

        Self {
            toolbar,
            window,
            second_timeline,
            bridged_timeline,
            read_only_timeline,
            no_stickers_timeline,
            sent_to,
            _session: session,
        }
    }

    /// Show the other room, like another app can make us do.
    fn show_second_room(&self) {
        self.toolbar.set_timeline(Some(&self.second_timeline));
    }

    /// Show the bridged room.
    fn show_bridged_room(&self) {
        self.toolbar.set_timeline(Some(&self.bridged_timeline));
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
        find_widget(dialog.upcast_ref(), &|button: &gtk::Button| {
            button.label().as_deref() == Some("_Send")
        })
    }

    async fn assert_sent_to_the_first_room(&self) {
        wait_until("the attachment is sent", || {
            !self.sent_to.lock().unwrap().is_empty()
        })
        .await;
        {
            let sent_to = self.sent_to.lock().unwrap();
            let rooms = sent_to.iter().map(|(room, _)| room).collect::<Vec<_>>();
            assert_eq!(rooms, [FIRST_ROOM]);
        }
        self.window.close();
    }
}

/// Find the first descendant of the given type that matches.
fn find_widget<T: IsA<gtk::Widget>>(
    widget: &gtk::Widget,
    matches: &impl Fn(&T) -> bool,
) -> Option<T> {
    if let Some(widget) = widget.downcast_ref::<T>()
        && matches(widget)
    {
        return Some(widget.clone());
    }

    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = find_widget(&widget, matches) {
            return Some(found);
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

/// Open the preview of a text file, and return the field to write its caption.
async fn open_caption(fixture: &Fixture) -> sourceview::View {
    fixture.toolbar.set_property("markdown-enabled", true);
    let (file, _stream) = text_file();

    let toolbar = fixture.toolbar.clone();
    spawn!(async move {
        toolbar.send_file(file).await;
    });
    wait_until("the preview is open", || {
        fixture.preview_send_button().is_some()
    })
    .await;
    let dialog = fixture.window.visible_dialog().unwrap();
    find_widget(dialog.upcast_ref(), &|_: &sourceview::View| true)
        .expect("the preview should have a caption field")
}

/// Choose the first suggestion for the word at the end of the caption.
async fn complete_mention(caption: &sourceview::View, word: &str) {
    let buffer = caption.buffer();
    buffer.insert(&mut buffer.end_iter(), word);

    let popover = find_widget(caption.upcast_ref(), &|_: &gtk::Popover| true)
        .expect("the caption field should complete mentions");
    wait_until("the suggestions are shown", || {
        if !popover.is_visible() {
            // The members may still be loading: search again.
            buffer.place_cursor(&buffer.start_iter());
            buffer.place_cursor(&buffer.end_iter());
        }
        popover.is_visible()
    })
    .await;
    find_widget(popover.upcast_ref(), &|row: &gtk::ListBoxRow| {
        row.is_selected()
    })
    .expect("a suggestion should be selected")
    .activate();
}

/// The content of the message sent to the first room, once it is.
async fn sent_content(fixture: &Fixture) -> JsonValue {
    fixture.confirm_preview().await;
    fixture.assert_sent_to_the_first_room().await;
    let sent_to = fixture.sent_to.lock().unwrap();
    sent_to[0].1.clone()
}

/// Send a text file with the given text in the caption field, and return the
/// content of the message.
async fn send_with_caption(caption: &str) -> JsonValue {
    let fixture = Fixture::new().await;
    open_caption(&fixture).await.buffer().set_text(caption);
    sent_content(&fixture).await
}

#[gtk::test]
async fn a_caption_mentions_who_was_picked() {
    let fixture = Fixture::new().await;
    // What was being written in the room stays there.
    let composer = fixture.toolbar.current_composer_state().buffer();
    composer.set_text("Not sent yet");
    let caption = open_caption(&fixture).await;
    // The room of the file, not the one that is shown when completing.
    fixture.show_second_room();

    caption.buffer().set_text("For ");
    complete_mention(&caption, "@bo").await;
    let content = sent_content(&fixture).await;

    assert_eq!(content["body"], "For Bob");
    assert_eq!(
        content["formatted_body"],
        "For <a href=\"https://matrix.to/#/@bob:matrix.example\">Bob</a>"
    );
    assert_eq!(content["m.mentions"], json!({ "user_ids": [BOB] }));
    let (start, end) = composer.bounds();
    assert_eq!(composer.text(&start, &end, true), "Not sent yet");
}

#[gtk::test]
async fn a_caption_can_mention_the_room() {
    let fixture = Fixture::new().await;
    let caption = open_caption(&fixture).await;

    complete_mention(&caption, "@roo").await;
    let content = sent_content(&fixture).await;

    assert_eq!(content["body"], "@room");
    assert_eq!(content["m.mentions"], json!({ "room": true }));
}

#[gtk::test]
async fn a_caption_that_starts_like_an_emote_is_sent_as_written() {
    let content = send_with_caption("/me waves").await;

    assert_eq!(content["msgtype"], "m.file");
    assert_eq!(content["body"], "/me waves");
}

#[gtk::test]
async fn a_caption_too_long_with_its_mention_is_not_sent() {
    let fixture = Fixture::new().await;
    fixture.show_bridged_room();
    let caption = open_caption(&fixture).await;
    let buffer = caption.buffer();
    wait_until("the preview can be sent", || {
        fixture.preview_send_button().unwrap().is_sensitive()
    })
    .await;

    // 20 characters and the mention, which is only one in the field, but 3 in
    // the message.
    buffer.set_text("This is the report, ");
    complete_mention(&caption, "@bo").await;
    assert_eq!(buffer.char_count(), 21);

    let send_button = fixture.preview_send_button().unwrap();
    assert!(!send_button.is_sensitive());
    let dialog = fixture.window.visible_dialog().unwrap();
    find_widget(dialog.upcast_ref(), &|label: &gtk::Label| {
        label.is_visible() && label.label().contains("at most 22 characters")
    })
    .expect("the preview should say why it cannot be sent");

    // It can be sent once it is short enough.
    buffer.delete(&mut buffer.start_iter(), &mut buffer.iter_at_offset(5));
    assert!(send_button.is_sensitive());
    send_button.emit_clicked();
    wait_until("the attachment is sent", || {
        !fixture.sent_to.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(
        fixture.sent_to.lock().unwrap()[0].1["body"],
        "is the report, Bob"
    );
    fixture.window.close();
}

#[gtk::test]
async fn a_file_is_sent_with_its_caption() {
    let content = send_with_caption(" The **final** report ").await;

    assert_eq!(content["body"], "The **final** report");
    assert_eq!(
        content["formatted_body"],
        "The <strong>final</strong> report"
    );
    assert!(content["filename"].as_str().unwrap().starts_with("report-"));
    assert_eq!(content["m.mentions"], json!({}));
}

#[gtk::test]
async fn a_file_without_a_caption_is_sent_like_before() {
    let content = send_with_caption("  ").await;

    let mut keys = content.as_object().unwrap().keys().collect::<Vec<_>>();
    keys.sort();
    assert_eq!(keys, ["body", "info", "msgtype", "url"]);
    assert!(content["body"].as_str().unwrap().starts_with("report-"));
}

#[gtk::test]
async fn a_caption_the_network_cannot_format_is_noticed() {
    let fixture = Fixture::new().await;
    fixture.toolbar.set_property("markdown-enabled", true);
    fixture.show_bridged_room();
    let (file, _stream) = text_file();

    let toolbar = fixture.toolbar.clone();
    spawn!(async move {
        toolbar.send_file(file).await;
    });
    wait_until("the preview is open", || {
        fixture.preview_send_button().is_some()
    })
    .await;
    let dialog = fixture.window.visible_dialog().unwrap();
    find_widget(dialog.upcast_ref(), &|_: &sourceview::View| true)
        .expect("the preview should have a caption field")
        .buffer()
        .set_text("The **final** report");
    fixture.confirm_preview().await;

    wait_until("the dropped formatting is noticed", || {
        find_widget(fixture.window.upcast_ref(), &|label: &gtk::Label| {
            label.label().starts_with("Some formatting won’t show on")
        })
        .is_some()
    })
    .await;
    assert_eq!(fixture.sent_to.lock().unwrap()[0].0, BRIDGED_ROOM);
    fixture.window.close();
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

/// An image of a sticker pack, of the given type.
fn sticker(mimetype: &str) -> PackImage {
    PackImage {
        shortcode: "cat".to_owned(),
        url: "mxc://matrix.example/cat".into(),
        body: "A cat".to_owned(),
        info: serde_json::from_value(json!({ "mimetype": mimetype })).ok(),
    }
}

/// Wait for a toast with the given text.
async fn wait_for_toast(fixture: &Fixture, text: &str) {
    wait_until("the reason is given", || {
        find_widget(fixture.window.upcast_ref(), &|label: &gtk::Label| {
            label.label().contains(text)
        })
        .is_some()
    })
    .await;
}

#[gtk::test]
async fn a_sticker_reply_keeps_the_text_and_clears_the_reply() {
    let fixture = Fixture::new().await;
    let imp = fixture.toolbar.imp();
    let timeline = fixture.toolbar.timeline().unwrap();
    wait_until("the message is shown", || !event_ids(&timeline).is_empty()).await;
    let event = timeline
        .event_by_identifier(&TimelineEventItemId::EventId(
            event_id!("$question").to_owned(),
        ))
        .unwrap();
    fixture.toolbar.set_reply_to(event);
    let composer_state = imp.current_composer_state();
    composer_state.buffer().set_text("Not done yet");
    assert!(composer_state.has_relation());
    assert!(imp.can_offer_stickers());

    imp.send_sticker(&timeline, &sticker("image/png")).await;

    wait_until("the sticker is sent", || {
        !fixture.sent_to.lock().unwrap().is_empty()
    })
    .await;
    let content = fixture.sent_to.lock().unwrap()[0].1.clone();
    assert_eq!(content["url"], "mxc://matrix.example/cat");
    assert_eq!(
        content["m.relates_to"]["m.in_reply_to"]["event_id"],
        "$question"
    );
    assert!(!composer_state.has_relation());
    let buffer = composer_state.buffer();
    let (start, end) = buffer.bounds();
    assert_eq!(buffer.text(&start, &end, true), "Not done yet");
    fixture.window.close();
}

#[gtk::test]
async fn a_sticker_the_network_does_not_take_is_not_sent() {
    let fixture = Fixture::new().await;
    fixture.show_bridged_room();
    let imp = fixture.toolbar.imp();
    wait_until("stickers can be chosen", || {
        fixture.bridged_timeline.room().bridge_features().is_some() && imp.can_offer_stickers()
    })
    .await;

    imp.send_sticker(&fixture.bridged_timeline, &sticker("image/png"))
        .await;

    wait_for_toast(&fixture, "does not accept this kind of file").await;
    assert!(fixture.sent_to.lock().unwrap().is_empty());
    fixture.window.close();
}

#[gtk::test]
async fn no_sticker_is_sent_without_the_permission() {
    let fixture = Fixture::new().await;
    fixture
        .toolbar
        .set_timeline(Some(&fixture.no_stickers_timeline));
    let imp = fixture.toolbar.imp();
    assert!(imp.can_compose_message());
    assert!(!imp.can_offer_stickers());
    // Custom emoji can still be chosen.
    assert!(imp.sticker_button.is_sensitive());

    imp.send_sticker(&fixture.no_stickers_timeline, &sticker("image/png"))
        .await;

    wait_for_toast(&fixture, "You do not have the permission").await;
    assert!(fixture.sent_to.lock().unwrap().is_empty());

    // What is offered follows the room that is shown.
    fixture.show_second_room();
    assert!(imp.can_offer_stickers());
    fixture.window.close();
}

#[gtk::test]
async fn packs_of_left_rooms_are_not_offered() {
    let fixture = Fixture::new().await;
    let room = fixture.toolbar.timeline().unwrap().room();

    let packs = sticker_picker::load_packs(&room).await;

    let names = packs
        .stickers
        .iter()
        .filter_map(|pack| pack.name.as_deref())
        .collect::<Vec<_>>();
    assert_eq!(names, ["Joined pack"]);
    fixture.window.close();
}

#[gtk::test]
async fn the_sticker_picker_fits_a_narrow_window() {
    let fixture = Fixture::new().await;
    let room = fixture.toolbar.timeline().unwrap().room();
    let packs = vec![OfferedPack {
        room_id: None,
        name: None,
        images: vec![sticker("image/png"); 8],
    }];
    let on_chosen: sticker_picker::OnChosen = Rc::new(|_| {});
    let popover = gtk::Popover::new();

    // Without stickers, the emoji are shown.
    for (can_send_stickers, show_previews) in
        [(true, true), (true, false), (false, true), (false, false)]
    {
        let packs = sticker_picker::RoomPacks {
            stickers: packs.clone(),
            emoji: packs.clone(),
        };
        sticker_picker::show_picker(
            &popover,
            &room,
            packs,
            can_send_stickers,
            show_previews,
            on_chosen.clone(),
            on_chosen.clone(),
        );
        let (min_width, ..) = popover
            .child()
            .unwrap()
            .measure(gtk::Orientation::Horizontal, -1);
        // The window can be 360 pixels wide, and the popover adds its padding.
        assert!(
            min_width <= 320,
            "{min_width} with stickers: {can_send_stickers}, previews: {show_previews}"
        );
    }
    fixture.window.close();
}

#[gtk::test]
async fn a_custom_emoji_is_sent_with_a_text_fallback() {
    let fixture = Fixture::new().await;
    let imp = fixture.toolbar.imp();
    let buffer = fixture.toolbar.current_composer_state().buffer();
    buffer.set_text("Hi ");
    let mut image = sticker("image/png");
    image.shortcode = "a".to_owned();

    imp.insert_custom_emoji(&image);
    imp.send_text_message().await;

    fixture.assert_sent_to_the_first_room().await;
    let content = fixture.sent_to.lock().unwrap()[0].1.clone();
    assert_eq!(content["body"], "Hi :a:");
    assert_eq!(
        content["formatted_body"],
        "Hi <img data-mx-emoticon src=\"mxc://matrix.example/a\" alt=\":a:\" \
         title=\":a:\" height=\"32\">"
    );
    fixture.window.close();
}
