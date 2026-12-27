//! Tests of the previews of links in messages, with a minimal homeserver that
//! records which previews it is asked for.

use std::{
    ffi::CString,
    iter,
    ops::ControlFlow,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gtk::{
    gio, glib,
    glib::translate::{FromGlibPtrFull, ToGlibPtr},
    prelude::*,
};
use matrix_sdk::{
    Client, EncryptionState, SessionMeta, SessionTokens, authentication::matrix::MatrixSession,
    config::SyncSettings, store::RoomLoadSettings,
};
use matrix_sdk_ui::timeline::TimelineEventItemId;
use ruma::{
    RoomId, events::media_preview_config::MediaPreviews, owned_device_id, owned_user_id, room_id,
};
use serde_json::{Value as JsonValue, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use super::bridge_extras::MessageBridgeExtras;
use crate::{
    config::tests::BUILD_DIR,
    session::{Event, Room, Session},
    spawn_tokio,
    utils::LoadingState,
};

const OWN_USER: &str = "@user:matrix.example";
const ALICE: &str = "@alice:matrix.example";
/// The time to wait for something that must happen.
const TIMEOUT: Duration = Duration::from_secs(20);
/// The time to wait for something that must not happen.
const QUIET_TIME: Duration = Duration::from_millis(500);

fn test_room_id() -> &'static RoomId {
    room_id!("!room:matrix.example")
}

/// What the homeserver says about the encryption of the room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encryption {
    Off,
    On,
    /// The homeserver fails to answer.
    Unknown,
}

/// A homeserver with one room.
#[derive(Clone)]
struct Homeserver {
    encryption: Encryption,
    /// The URLs that a preview was requested for.
    preview_requests: Arc<Mutex<Vec<String>>>,
    /// The response to the next incremental sync.
    update: Arc<Mutex<JsonValue>>,
}

impl Homeserver {
    fn new(encryption: Encryption) -> Self {
        Self {
            encryption,
            preview_requests: Arc::default(),
            update: Arc::default(),
        }
    }

    fn preview_requests(&self) -> Vec<String> {
        self.preview_requests.lock().unwrap().clone()
    }

    /// The status and body of the response to the given request.
    fn respond(&self, target: &str) -> (u16, JsonValue) {
        let url = url::Url::parse(&format!("http://localhost{target}")).unwrap();
        let path = url.path();

        if path.ends_with("/preview_url") {
            let (_, link) = url.query_pairs().find(|(key, _)| key == "url").unwrap();
            self.preview_requests
                .lock()
                .unwrap()
                .push(link.clone().into_owned());

            if link.contains("missing") {
                return (404, json!({ "errcode": "M_NOT_FOUND", "error": "" }));
            }
            let mut preview = json!({ "og:title": format!("Title of {link}") });
            if link.contains("image") {
                preview["og:image"] = "mxc://matrix.example/image".into();
            }
            return (200, preview);
        }
        if path == "/_matrix/client/versions" {
            return (200, json!({ "versions": ["v1.11"] }));
        }
        if path == "/_matrix/client/v3/sync" {
            if let Some((_, since)) = url.query_pairs().find(|(key, _)| key == "since") {
                let mut update = self.update.lock().unwrap().clone();
                // The SDK ignores a response with a token that it already knows.
                update["next_batch"] = format!("{since}1").into();
                return (200, update);
            }
            return (
                200,
                json!({
                    "next_batch": "1",
                    "rooms": { "join": { test_room_id().as_str(): {
                        "state": { "events": self.state() },
                        "timeline": { "events": [], "limited": true, "prev_batch": "0" },
                    }}},
                }),
            );
        }
        if path.ends_with("/messages") {
            return (200, json!({ "start": "0", "chunk": messages() }));
        }
        if path.contains("/state/m.room.encryption") && self.encryption == Encryption::Unknown {
            return (403, json!({ "errcode": "M_FORBIDDEN", "error": "" }));
        }

        (404, json!({ "errcode": "M_NOT_FOUND", "error": "" }))
    }

    /// Send the given media previews setting to the session.
    async fn sync_media_previews(&self, session: &Session, media_previews: MediaPreviews) {
        self.sync(
            session,
            json!({
                "account_data": { "events": [{
                    "type": "m.media_preview_config",
                    "content": { "media_previews": media_previews },
                }]},
            }),
        )
        .await;
        wait_until("the setting is applied", || {
            session.global_account_data().media_previews_enabled() == media_previews
        })
        .await;
    }

    /// Send the given join rule of the room to the session.
    async fn sync_join_rule(&self, session: &Session, join_rule: &str) {
        self.sync(
            session,
            json!({
                "rooms": { "join": { test_room_id().as_str(): {
                    "state": { "events": [{
                        "event_id": format!("$join-rule-{join_rule}"),
                        "origin_server_ts": 2,
                        "sender": ALICE,
                        "type": "m.room.join_rules",
                        "state_key": "",
                        "content": { "join_rule": join_rule },
                    }]},
                }}},
            }),
        )
        .await;
    }

    /// Send the given update to the session.
    async fn sync(&self, session: &Session, update: JsonValue) {
        *self.update.lock().unwrap() = update;
        let client = session.client();
        spawn_tokio!(async move { client.sync_once(SyncSettings::default()).await })
            .await
            .unwrap()
            .unwrap();
    }

    /// The state of the room.
    fn state(&self) -> Vec<JsonValue> {
        let mut state = vec![
            ("m.room.create", "", json!({ "room_version": "10" })),
            ("m.room.member", OWN_USER, json!({ "membership": "join" })),
            ("m.room.member", ALICE, json!({ "membership": "join" })),
        ];
        if self.encryption == Encryption::On {
            state.push((
                "m.room.encryption",
                "",
                json!({ "algorithm": "m.megolm.v1.aes-sha2" }),
            ));
        }

        state
            .into_iter()
            .enumerate()
            .map(|(i, (event_type, state_key, content))| {
                json!({
                    "event_id": format!("$state{i}"),
                    "origin_server_ts": 1,
                    "sender": ALICE,
                    "type": event_type,
                    "state_key": state_key,
                    "content": content,
                })
            })
            .collect()
    }

    /// Answer requests, and return the URL of the homeserver.
    async fn serve(self) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let homeserver = self.clone();
                tokio::spawn(async move {
                    let Some(target) = read_request_target(&mut stream).await else {
                        return;
                    };
                    let (status, body) = homeserver.respond(&target);
                    let body = body.to_string();
                    let response = format!(
                        "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        url
    }
}

/// The messages of the room, from the most recent.
fn messages() -> Vec<JsonValue> {
    [
        (
            "$link",
            json!({ "msgtype": "m.text", "body": "See https://example.org/page" }),
        ),
        (
            "$same-link",
            json!({ "msgtype": "m.text", "body": "https://example.org/page again" }),
        ),
        (
            "$missing",
            json!({ "msgtype": "m.text", "body": "https://example.org/missing" }),
        ),
        (
            "$image",
            json!({ "msgtype": "m.text", "body": "https://example.org/image" }),
        ),
        ("$plain", json!({ "msgtype": "m.text", "body": "Hello" })),
        (
            "$bundled",
            json!({
                "msgtype": "m.text",
                "body": "https://example.org/bundled",
                "com.beeper.linkpreviews": [{
                    "matched_url": "https://example.org/bundled",
                    "og:title": "Bundled title",
                }],
            }),
        ),
        (
            "$bundled-none",
            json!({
                "msgtype": "m.text",
                "body": "https://example.org/unwanted",
                "com.beeper.linkpreviews": [],
            }),
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (event_id, content))| {
        json!({
            "event_id": event_id,
            "origin_server_ts": 1000 - i,
            "sender": ALICE,
            "type": "m.room.message",
            "room_id": test_room_id(),
            "content": content,
        })
    })
    .collect()
}

/// Read an HTTP request, and return its target.
async fn read_request_target(stream: &mut TcpStream) -> Option<String> {
    let mut request = Vec::new();
    loop {
        let mut buf = [0; 4096];
        let n = stream.read(&mut buf).await.ok()?;
        if n == 0 {
            return None;
        }
        request.extend_from_slice(&buf[..n]);

        // The body does not matter, but it must be read before responding.
        let Some(head_len) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&request[..head_len]).into_owned();
        let body_len = head
            .to_ascii_lowercase()
            .lines()
            .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
            .unwrap_or(0);
        if request.len() >= head_len + 4 + body_len {
            return head.split_whitespace().nth(1).map(ToOwned::to_owned);
        }
    }
}

/// The room of the given homeserver, when its messages are loaded.
///
/// The session must be kept: the room only has a weak reference to it.
async fn load_room(homeserver: Homeserver) -> (Session, Room) {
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

    let encryption = homeserver.encryption;
    let (client, rooms) = spawn_tokio!(async move {
        let client = Client::builder()
            .homeserver_url(homeserver.serve().await)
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
    let room = session.room_list().get(test_room_id()).unwrap();

    let timeline = room.live_timeline();
    // Timelines are preloaded one at a time, so this one could have to wait for
    // the rooms of all the tests that ran before.
    timeline.connect_preload_notify(|timeline| timeline.set_preload(false));
    wait_until("the room is loaded", || {
        room.is_room_info_initialized() && timeline.state() == LoadingState::Ready
    })
    .await;
    timeline.paginate_backwards(|| ControlFlow::Break(())).await;
    wait_until("the messages are loaded", || {
        find_event(&room, "$bundled-none").is_some()
    })
    .await;
    assert_eq!(
        room.matrix_room().encryption_state(),
        match encryption {
            Encryption::Off => EncryptionState::NotEncrypted,
            Encryption::On => EncryptionState::Encrypted,
            Encryption::Unknown => EncryptionState::Unknown,
        }
    );

    (session, room)
}

fn find_event(room: &Room, event_id: &str) -> Option<Event> {
    room.live_timeline()
        .event_by_identifier(&TimelineEventItemId::EventId(event_id.try_into().unwrap()))
}

/// What is shown below the message with the given ID.
fn present(room: &Room, event_id: &str) -> MessageBridgeExtras {
    let extras = MessageBridgeExtras::new();
    extras.update_for_event(&find_event(room, event_id).unwrap());
    extras
}

async fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < TIMEOUT, "timed out: {what}");
        glib::timeout_future(Duration::from_millis(10)).await;
    }
}

/// The preview cards below the given widget that are shown.
fn cards(widget: &impl IsA<gtk::Widget>) -> Vec<gtk::Widget> {
    let widget = widget.upcast_ref::<gtk::Widget>();
    if !widget.get_visible() {
        return Vec::new();
    }
    if widget.has_css_class("link-preview") {
        return vec![widget.clone()];
    }

    let mut found = Vec::new();
    let mut child = widget.first_child();
    while let Some(widget) = child {
        found.extend(cards(&widget));
        child = widget.next_sibling();
    }
    found
}

/// Whether the given widget contains the image of a preview, loaded or not.
fn has_image(widget: &gtk::Widget) -> bool {
    widget.has_css_class("link-preview-image")
        || iter::successors(widget.first_child(), WidgetExt::next_sibling)
            .any(|child| has_image(&child))
}

/// Wait until the only card below the given widget has an image or not, and
/// check that it has its text in both cases.
async fn wait_for_image(extras: &MessageBridgeExtras, expected: bool) {
    wait_until(&format!("the card has an image: {expected}"), || {
        cards(extras)
            .first()
            .is_some_and(|card| has_image(card) == expected)
    })
    .await;

    let cards = cards(extras);
    assert_eq!(cards.len(), 1);
    assert_accessible_card(&cards[0], "Open Title of https://example.org/image");
}

/// Check the card as assistive technologies see it.
fn assert_accessible_card(card: &gtk::Widget, name: &str) {
    assert!(gtk::test_accessible_has_role(
        card,
        gtk::AccessibleRole::Button
    ));
    let name = CString::new(name).unwrap();
    // SAFETY: the arguments are valid for the duration of the call, and we own
    // the returned string.
    let error = unsafe {
        Option::<glib::GString>::from_glib_full(gtk::ffi::gtk_test_accessible_check_property(
            card.upcast_ref::<gtk::Accessible>().to_glib_none().0,
            gtk::ffi::GTK_ACCESSIBLE_PROPERTY_LABEL,
            name.as_ptr(),
        ))
    };
    assert_eq!(error, None);
}

#[gtk::test]
async fn unencrypted_room_shows_a_card() {
    let homeserver = Homeserver::new(Encryption::Off);
    let (_session, room) = load_room(homeserver.clone()).await;

    let extras = present(&room, "$link");
    wait_until("the card is shown", || !cards(&extras).is_empty()).await;

    let cards_shown = cards(&extras);
    assert_eq!(cards_shown.len(), 1);
    assert_accessible_card(&cards_shown[0], "Open Title of https://example.org/page");

    // The preview is remembered, so it is shown at once.
    assert_eq!(cards(&present(&room, "$same-link")).len(), 1);
    assert_eq!(homeserver.preview_requests(), ["https://example.org/page"]);
}

#[gtk::test]
async fn failed_preview_is_not_requested_again() {
    let homeserver = Homeserver::new(Encryption::Off);
    let (_session, room) = load_room(homeserver.clone()).await;

    let extras = present(&room, "$missing");
    wait_until("the preview is requested", || {
        !homeserver.preview_requests().is_empty()
    })
    .await;
    glib::timeout_future(QUIET_TIME).await;
    present(&room, "$missing");
    glib::timeout_future(QUIET_TIME).await;

    assert_eq!(cards(&extras).len(), 0);
    assert_eq!(homeserver.preview_requests().len(), 1);
}

#[gtk::test]
async fn sender_chooses_the_bundled_previews() {
    let homeserver = Homeserver::new(Encryption::Off);
    let (_session, room) = load_room(homeserver.clone()).await;

    let bundled = present(&room, "$bundled");
    let none = present(&room, "$bundled-none");
    let plain = present(&room, "$plain");
    glib::timeout_future(QUIET_TIME).await;

    assert_eq!(cards(&bundled).len(), 1);
    assert_eq!(cards(&none).len(), 0);
    assert_eq!(cards(&plain).len(), 0);
    assert_eq!(homeserver.preview_requests().len(), 0);
}

#[gtk::test]
async fn no_request_unless_the_room_is_known_to_be_unencrypted() {
    for encryption in [Encryption::On, Encryption::Unknown] {
        let homeserver = Homeserver::new(encryption);
        let (_session, room) = load_room(homeserver.clone()).await;

        let extras = present(&room, "$link");
        // A preview from the sender needs no request.
        let bundled = present(&room, "$bundled");
        glib::timeout_future(QUIET_TIME).await;

        assert!(cards(&extras).is_empty(), "{encryption:?}");
        assert_eq!(cards(&bundled).len(), 1, "{encryption:?}");
        assert!(homeserver.preview_requests().is_empty(), "{encryption:?}");
    }
}

#[gtk::test]
async fn setting_turns_previews_off() {
    let homeserver = Homeserver::new(Encryption::Off);
    let (session, room) = load_room(homeserver.clone()).await;
    let settings = session.settings();

    settings.set_url_previews_enabled_for_tests(false);
    let extras = present(&room, "$link");
    glib::timeout_future(QUIET_TIME).await;
    assert_eq!(cards(&extras).len(), 0);
    assert_eq!(homeserver.preview_requests().len(), 0);

    // The setting applies to the messages that are already shown.
    settings.set_url_previews_enabled_for_tests(true);
    wait_until("the card is shown", || !cards(&extras).is_empty()).await;

    settings.set_url_previews_enabled_for_tests(false);
    assert_eq!(cards(&extras).len(), 0);
}

#[gtk::test]
async fn media_previews_setting_applies_to_shown_images() {
    let homeserver = Homeserver::new(Encryption::Off);
    let (session, room) = load_room(homeserver.clone()).await;

    let extras = present(&room, "$image");
    wait_for_image(&extras, true).await;

    homeserver
        .sync_media_previews(&session, MediaPreviews::Off)
        .await;
    wait_for_image(&extras, false).await;

    homeserver
        .sync_media_previews(&session, MediaPreviews::On)
        .await;
    wait_for_image(&extras, true).await;

    assert_eq!(homeserver.preview_requests().len(), 1);
}

#[gtk::test]
async fn join_rule_applies_to_shown_images() {
    let homeserver = Homeserver::new(Encryption::Off);
    let (session, room) = load_room(homeserver.clone()).await;
    homeserver
        .sync_media_previews(&session, MediaPreviews::Private)
        .await;

    let extras = present(&room, "$image");
    wait_for_image(&extras, true).await;

    homeserver.sync_join_rule(&session, "public").await;
    wait_for_image(&extras, false).await;

    homeserver.sync_join_rule(&session, "invite").await;
    wait_for_image(&extras, true).await;

    assert_eq!(homeserver.preview_requests().len(), 1);
}
