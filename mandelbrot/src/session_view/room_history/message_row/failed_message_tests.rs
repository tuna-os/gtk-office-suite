//! End-to-end GTK timeline tests for messages that fail SDK deserialization
//! (#2853).

use std::{
    cell::Cell,
    io::{self, Write},
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use adw::prelude::*;
use gtk::glib;
use matrix_sdk_ui::timeline::TimelineItemContent;
use serde_json::{Value as JsonValue, json};

use super::{
    MessageContent,
    file::MessageFile,
    live_location::test_helpers::{ALICE, MockHomeserver},
    live_location_tests::{load_room, natural_content, sync_timeline_events, wait_for_event},
    reply::MessageReply,
};
use crate::session_view::room_history::state::action_names;

fn encrypted_file() -> JsonValue {
    json!({
        "url": "mxc://example.org/encrypted",
        "key": {
            "kty": "oct",
            "key_ops": ["encrypt", "decrypt"],
            "alg": "A256CTR",
            "k": "qcHVMSgYg-71CauWBezXI5qkaRb0LuIy-Wx5kIaHMIA",
            "ext": true
        },
        "iv": "X85+XgHN+HEAAAAAAAAAAA",
        "v": "v2"
    })
}

/// A file whose thumbnail has no hash, which Mandelbrot recovers.
fn recoverable_content() -> JsonValue {
    let mut file = encrypted_file();
    file["hashes"] = json!({ "sha256": "5qG4fFnbbVdlAB1Q72JDKwCagV6Dbkx9uds4rSak37c" });
    json!({
        "msgtype": "m.file",
        "body": "notes.pdf",
        "file": file,
        "info": { "thumbnail_file": encrypted_file() },
    })
}

/// A message whose file has no hash, which can't be recovered.
fn broken_content(msgtype: &str) -> JsonValue {
    json!({
        "msgtype": msgtype,
        "body": "photo.jpg",
        "file": encrypted_file(),
    })
}

fn floe_content() -> JsonValue {
    let samples: Vec<JsonValue> =
        serde_json::from_str(include_str!("../../../../bridges/tests/fixtures/floe.json")).unwrap();
    let sample = &samples[0];
    json!({
        "msgtype": "m.image",
        "body": "floe-photo.jpg",
        "file": {
            "url": "mxc://example.org/media",
            "v": "com.beeper.floe.v1",
            "floe_key": sample["key"],
            "floe_header": sample["header"],
        },
    })
}

fn message_event(event_id: &str, sender: &str, content: &JsonValue) -> JsonValue {
    json!({
        "type": "m.room.message",
        "event_id": event_id,
        "sender": sender,
        "origin_server_ts": 1_700_000_000_000_u64,
        "content": content,
    })
}

fn reply_event(event_id: &str, replied_to: &str) -> JsonValue {
    message_event(
        event_id,
        ALICE,
        &json!({
            "msgtype": "m.text",
            "body": "a reply",
            "m.relates_to": { "m.in_reply_to": { "event_id": replied_to } },
        }),
    )
}

fn reaction_event(event_id: &str, target: &str) -> JsonValue {
    json!({
        "type": "m.reaction",
        "event_id": event_id,
        "sender": ALICE,
        "origin_server_ts": 1_700_000_000_001_u64,
        "content": {
            "m.relates_to": {
                "rel_type": "m.annotation",
                "event_id": target,
                "key": "👍",
            },
        },
    })
}

#[derive(Clone, Default)]
struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl LogWriter {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

/// The descendants of `widget` of type `T`, itself included.
fn find_all<T: IsA<gtk::Widget>>(widget: &impl IsA<gtk::Widget>) -> Vec<T> {
    let widget = widget.upcast_ref::<gtk::Widget>();
    let mut found = widget
        .downcast_ref::<T>()
        .cloned()
        .into_iter()
        .collect::<Vec<_>>();
    let mut child = widget.first_child();
    while let Some(current) = child {
        found.extend(find_all::<T>(&current));
        child = current.next_sibling();
    }
    found
}

fn labels(widget: &impl IsA<gtk::Widget>) -> Vec<String> {
    find_all::<gtk::Label>(widget)
        .iter()
        .map(|label| label.text().into())
        .collect()
}

/// What the quote of the replied-to message shows in the given reply.
fn quote(content: &MessageContent) -> adw::Bin {
    content
        .child()
        .and_downcast::<MessageReply>()
        .expect("the reply should quote the message")
        .related_content()
        .clone()
}

#[gtk::test]
async fn a_message_with_a_broken_thumbnail_behaves_like_a_message() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    sync_timeline_events(
        &homeserver,
        &session,
        vec![
            message_event("$file", ALICE, &recoverable_content()),
            reply_event("$reply", "$file"),
        ],
    )
    .await;

    let event = wait_for_event(&room, "$file").await;
    assert!(event.is_message_like());
    assert!(event.media_message().is_some());
    assert!(event.counts_as_unread());
    assert!(event.can_show_header());
    assert_eq!(find_all::<MessageFile>(&natural_content(&event)).len(), 1);

    let actions = action_names(&event);
    for action in ["file-open", "file-save"] {
        assert!(actions.iter().any(|a| a == action), "{action}: {actions:?}");
    }
    // The SDK can't do these for an event that it couldn't read.
    for action in ["edit", "reply", "reply-in-thread", "toggle-reaction"] {
        assert!(
            !actions.iter().any(|a| a == action),
            "{action}: {actions:?}"
        );
    }

    let reply = wait_for_event(&room, "$reply").await;
    let quote = quote(&natural_content(&reply));
    assert_eq!(
        find_all::<MessageFile>(&quote).len(),
        1,
        "{:?}",
        labels(&quote)
    );
}

#[gtk::test]
async fn a_message_that_cannot_be_recovered_is_still_a_message() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    sync_timeline_events(
        &homeserver,
        &session,
        vec![
            message_event("$broken", ALICE, &broken_content("m.image")),
            message_event("$notice", ALICE, &broken_content("m.notice")),
            reply_event("$reply", "$broken"),
        ],
    )
    .await;

    let event = wait_for_event(&room, "$broken").await;
    assert!(event.is_message_like());
    assert!(event.counts_as_unread());
    assert!(event.media_message().is_none());

    assert!(!wait_for_event(&room, "$notice").await.counts_as_unread());

    let reply = wait_for_event(&room, "$reply").await;
    let quote = quote(&natural_content(&reply));
    let expected = labels(&natural_content(&event));
    assert!(
        expected.iter().any(|l| l.contains("photo.jpg")),
        "{expected:?}"
    );
    assert_eq!(labels(&quote), expected);
}

#[gtk::test]
async fn logs_failed_events_once_on_creation_and_skips_floe() {
    let homeserver = MockHomeserver::default();
    let (session, room) = load_room(homeserver.clone()).await;
    let logs = LogWriter::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let mut broken = broken_content("m.image");
    broken["body"] = "message-secret".into();
    broken["file"]["key"]["k"] = "media-key-secret".into();
    sync_timeline_events(
        &homeserver,
        &session,
        vec![message_event("$broken", ALICE, &broken)],
    )
    .await;

    let event = wait_for_event(&room, "$broken").await;
    assert!(matches!(
        event.item().content(),
        TimelineItemContent::FailedToParseMessageLike { .. }
    ));
    let updates = Rc::new(Cell::new(0));
    let event_updates = updates.clone();
    event.connect_item_changed(move |_| event_updates.set(event_updates.get() + 1));

    let creation_logs = logs.text();
    assert_eq!(
        creation_logs
            .matches("Failed to deserialize timeline event")
            .count(),
        1,
        "{creation_logs}"
    );
    assert!(creation_logs.contains("m.room.message"), "{creation_logs}");
    assert!(creation_logs.contains("\"file\""), "{creation_logs}");
    assert!(!creation_logs.contains("message-secret"), "{creation_logs}");
    assert!(
        !creation_logs.contains("media-key-secret"),
        "{creation_logs}"
    );

    // A reaction changes the existing SDK timeline item, exercising
    // Event::update_with rather than creating another Event.
    sync_timeline_events(
        &homeserver,
        &session,
        vec![reaction_event("$reaction", "$broken")],
    )
    .await;
    let start = Instant::now();
    while updates.get() == 0 {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the reaction should update the existing event"
        );
        glib::timeout_future(Duration::from_millis(10)).await;
    }
    let after_update_logs = logs.text();
    assert_eq!(
        after_update_logs
            .matches("Failed to deserialize timeline event")
            .count(),
        1,
        "{after_update_logs}"
    );

    sync_timeline_events(
        &homeserver,
        &session,
        vec![message_event("$floe", ALICE, &floe_content())],
    )
    .await;
    let floe = wait_for_event(&room, "$floe").await;
    assert!(floe.is_message_like());
    assert!(matches!(
        floe.item().content(),
        TimelineItemContent::FailedToParseMessageLike { .. }
    ));

    let final_logs = logs.text();
    assert_eq!(
        final_logs
            .matches("Failed to deserialize timeline event")
            .count(),
        1,
        "{final_logs}"
    );
}
