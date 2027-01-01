//! Tests of the replies from notifications, and of the pushes that show them,
//! with a minimal homeserver.

use std::{
    cell::{Cell, RefCell},
    env, fs,
    process::{self, Command},
    rc::Rc,
    thread,
};

use futures_util::future::join;
use gtk::glib::clone;
use matrix_sdk::{ComposerDraft, ComposerDraftType};
use ruma::{OwnedEventId, event_id, room_id, user_id};
use serde_json::{Value as JsonValue, json};
use suite_common::notification_portal;

use super::{
    fake_desktop::{FakeDesktop, SessionBus, Shown},
    notification_policy::NotificationPolicy,
    policy_tests::{
        ALICE, EntryPoint, GROUP, Gate, Sending, SentMessages, TestRoom, sending_session,
        session_with, test_room_id, timeline,
    },
    reply::portal_parameters,
    *,
};
use crate::{
    SETTINGS_KEY_RUN_IN_BACKGROUND,
    config::{APP_ID, GETTEXT_PACKAGE, tests::BUILD_DIR},
    session::Timeline,
    session_view::{ComposerState, RelationInfo},
    utils::{DataType, LoadingState},
};

/// The notification for the event of the timeline with the given ID.
fn resolved(event_id: &str) -> ResolvedPushNotification {
    resolved_event(
        timeline()
            .into_iter()
            .find(|event| event["event_id"] == event_id)
            .unwrap(),
    )
}

fn resolved_event(event: JsonValue) -> ResolvedPushNotification {
    let event = AnySyncOrStrippedTimelineEvent::Sync(serde_json::from_value(event).unwrap());
    resolve_push_notification(PushNotificationInput {
        session_id: "test",
        own_user_id: user_id!("@user:matrix.example"),
        room_id: test_room_id(),
        room_display_name: "Room".to_owned(),
        is_direct: false,
        sender_name: "Alice",
        event: &event,
        fallback_id: None,
    })
    .unwrap()
}

/// The parameters of the `ActionInvoked` signal when the given text is typed in
/// the reply field of the given notification, as the portal emits it.
fn signal(resolved: &ResolvedPushNotification, id: &str, text: &str) -> glib::Variant {
    let target = resolved.reply_target.as_ref().unwrap();
    let parameters = portal_parameters("test", resolved, target, None, true);
    let notification = glib::VariantDict::new(Some(&parameters.child_value(1)));
    let button = notification
        .lookup_value("buttons", None)
        .unwrap()
        .child_value(0);
    let button = glib::VariantDict::new(Some(&button));
    assert_eq!(
        button.lookup::<String>("purpose").unwrap().as_deref(),
        Some("im.reply-with-text")
    );
    let action = button.lookup::<String>("action").unwrap().unwrap();
    // The portal activates the application for these, without the text.
    assert!(!action.starts_with("app."));

    let platform_data = glib::VariantDict::new(None);
    platform_data.insert("activation-token", "token");
    let parameters = vec![
        button.lookup_value("target", None).unwrap(),
        platform_data.end(),
        text.to_variant(),
    ];
    (id, action, parameters).to_variant()
}

/// The reply with the given text to the event with the given ID.
fn reply(event_id: &str, text: &str) -> InlineReply {
    let resolved = resolved(event_id);
    InlineReply::from_signal(&signal(&resolved, &resolved.id, text)).unwrap()
}

/// The draft of the room, or of the thread with the given root.
async fn draft(session: &Session, thread_root_id: Option<&EventId>) -> Option<ComposerDraft> {
    let room = session.client().get_room(test_room_id()).unwrap();
    let thread_root_id = thread_root_id.map(ToOwned::to_owned);
    spawn_tokio!(async move { room.load_composer_draft(thread_root_id.as_deref()).await })
        .await
        .unwrap()
        .unwrap()
}

/// Save the given draft for the room, as an earlier run of the application.
async fn save_draft(session: &Session, plain_text: &str, draft_type: ComposerDraftType) {
    let room = session.client().get_room(test_room_id()).unwrap();
    let draft = ComposerDraft {
        plain_text: plain_text.to_owned(),
        html_text: None,
        draft_type,
        attachments: Vec::new(),
    };
    spawn_tokio!(async move { room.save_composer_draft(draft, None).await })
        .await
        .unwrap()
        .unwrap();
}

/// The text of the unsent replies in the store for the room, or for the thread
/// with the given root.
async fn stored(session: &Session, thread_root_id: Option<&EventId>) -> Vec<String> {
    session
        .notifications()
        .unsent_replies(test_room_id(), thread_root_id)
        .await
        .into_iter()
        .map(|reply| reply.text)
        .collect()
}

/// The composer of the room, or of the thread with the given root.
fn composer(session: &Session, thread_root_id: Option<&EventId>) -> ComposerState {
    let room = session.room_list().get(test_room_id()).unwrap();
    let timeline = thread_root_id.map_or_else(
        || room.live_timeline(),
        |thread_root_id| Timeline::with_thread_root(&room, thread_root_id),
    );
    ComposerState::new(Some(timeline))
}

fn text(composer: &ComposerState) -> glib::GString {
    let buffer = composer.buffer();
    let (start, end) = buffer.bounds();
    buffer.text(&start, &end, false)
}

/// Wait until the given condition is true.
async fn wait_until(condition: impl AsyncFn() -> bool) {
    for _ in 0..1000 {
        if condition().await {
            return;
        }
        glib::timeout_future(Duration::from_millis(10)).await;
    }
    panic!("condition is still false after 10 seconds");
}

/// Wait long enough for a composer to do what it should not do.
async fn wait_for_nothing() {
    glib::timeout_future(Duration::from_millis(300)).await;
}

fn edit() -> RelationInfo {
    RelationInfo::Edit(event_id!("$own").to_owned())
}

fn reply_draft_type(event_id: &str) -> ComposerDraftType {
    ComposerDraftType::Reply {
        event_id: OwnedEventId::try_from(event_id).unwrap(),
    }
}

#[test]
fn only_messages_can_be_replied_to() {
    let target = resolved("$plain").reply_target.unwrap();
    assert_eq!(target.room_id, test_room_id());
    assert_eq!(target.event_id, "$plain");
    assert_eq!(target.thread_root_id, None);

    assert_eq!(
        resolved("$reply-to-own")
            .reply_target
            .unwrap()
            .thread_root_id,
        None
    );
    assert_eq!(resolved("$call").reply_target, None);
}

#[test]
fn reply_target_has_the_thread() {
    let target = resolved("$threaded").reply_target.unwrap();
    assert_eq!(target.thread_root_id.as_deref(), Some(event_id!("$root")));

    let encrypted = resolved_event(json!({
        "event_id": "$encrypted",
        "origin_server_ts": 1000,
        "sender": ALICE,
        "type": "m.room.encrypted",
        "content": {
            "algorithm": "m.megolm.v1.aes-sha2",
            "ciphertext": "cipher",
            "device_id": "DEVICE",
            "sender_key": "key",
            "session_id": "session",
            "m.relates_to": { "rel_type": "m.thread", "event_id": "$root" },
        },
    }));
    assert_eq!(
        encrypted.reply_target.unwrap().thread_root_id.as_deref(),
        Some(event_id!("$root"))
    );
}

/// An edit of the message with the given ID, that mentions our own user.
fn edit_of(event_id: &str) -> ResolvedPushNotification {
    resolved_event(json!({
        "event_id": "$edit",
        "origin_server_ts": 2000,
        "sender": ALICE,
        "type": "m.room.message",
        "content": {
            "msgtype": "m.text",
            "body": "* Hello you",
            "m.mentions": { "user_ids": ["@user:matrix.example"] },
            "m.new_content": { "msgtype": "m.text", "body": "Hello you" },
            "m.relates_to": { "rel_type": "m.replace", "event_id": event_id },
        },
    }))
}

/// An edit does not say which thread it is in, the message that it edits does.
#[gtk::test]
async fn reply_to_an_edit_is_for_the_edited_message() {
    let session = sending_session(GROUP, None).await;
    let room = session.client().get_room(test_room_id()).unwrap();

    for (event_id, thread_root_id) in [("$threaded", Some(event_id!("$root"))), ("$plain", None)] {
        let mut resolved = edit_of(event_id);
        resolved.check_can_reply(Some(&room)).await;

        let target = resolved.reply_target.unwrap();
        assert_eq!(target.event_id, event_id);
        assert_eq!(target.thread_root_id.as_deref(), thread_root_id);
    }

    // It might be in a thread, so it is not offered to reply.
    let mut resolved = edit_of("$missing");
    resolved.check_can_reply(Some(&room)).await;
    assert_eq!(resolved.reply_target, None);
}

/// The target survives the trip through D-Bus, for the reply field and for the
/// button of the fallback.
#[test]
fn reply_target_round_trips() {
    for event_id in ["$plain", "$threaded"] {
        let target = resolved(event_id).reply_target.unwrap();

        let reply = reply(event_id, "On my way");
        assert_eq!(reply.session_id, "test");
        assert_eq!(reply.target, target);
        assert_eq!(reply.text, "On my way");

        let variant =
            SessionIntent::ReplyToMessage(target.clone()).to_variant_with_session_id("test".into());
        assert_eq!(
            SessionIntent::reply_target_from_variant(&variant),
            Some(("test".to_owned(), target))
        );
    }
}

#[test]
fn signals_that_are_not_our_replies_are_ignored() {
    let resolved = resolved("$plain");

    // Another application can send a notification with our target.
    assert_eq!(
        InlineReply::from_signal(&signal(&resolved, "their-id", "Hello")),
        None
    );
    assert_eq!(
        InlineReply::from_signal(&signal(&resolved, &resolved.id, "  ")),
        None
    );
    let other_action = (resolved.id.as_str(), "other", Vec::<glib::Variant>::new());
    assert_eq!(InlineReply::from_signal(&other_action.to_variant()), None);
}

#[gtk::test]
async fn reply_is_sent_to_its_account_room_and_thread() {
    let sent = SentMessages::default();
    let session = sending_session(GROUP, Some(sent.clone())).await;
    let other_sent = SentMessages::default();
    let _other_session = sending_session(GROUP, Some(other_sent.clone())).await;
    let notifications = session.notifications();

    notifications
        .send_inline_reply(&reply("$plain", "On *my* way"), true)
        .await;
    notifications
        .send_inline_reply(&reply("$threaded", "On *my* way"), false)
        .await;

    let sent = sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    for (path, content) in &sent {
        let room_id = path.split('/').nth(5).unwrap();
        assert_eq!(
            room_id.replace("%21", "!").replace("%3A", ":"),
            test_room_id().as_str()
        );
        assert_eq!(content["body"], "On *my* way");
        assert_eq!(content["m.mentions"]["user_ids"], json!([ALICE]));
    }

    let (_, content) = &sent[0];
    assert_eq!(content["formatted_body"], "On <em>my</em> way");
    assert_eq!(
        content["m.relates_to"],
        json!({ "m.in_reply_to": { "event_id": "$plain" } })
    );

    let (_, content) = &sent[1];
    assert_eq!(content.get("formatted_body"), None);
    assert_eq!(content["m.relates_to"]["rel_type"], "m.thread");
    assert_eq!(content["m.relates_to"]["event_id"], "$root");
    assert_eq!(
        content["m.relates_to"]["m.in_reply_to"]["event_id"],
        "$threaded"
    );

    assert!(other_sent.lock().unwrap().is_empty());
    for thread_root_id in [None, Some(event_id!("$root"))] {
        assert_eq!(stored(&session, thread_root_id).await, Vec::<String>::new());
        assert_eq!(draft(&session, thread_root_id).await, None);
    }
}

/// The application might end while the reply is being sent.
#[gtk::test]
async fn reply_is_stored_while_it_is_sent() {
    let gate = Gate::new("/send/m.room.message/");
    let sent = SentMessages::default();
    let session = session_with(GROUP, Some(gate.clone()), Some(sent.clone())).await;
    let notifications = session.notifications();
    let composer = composer(&session, None);
    let reply = reply("$plain", "On my way");

    join(notifications.send_inline_reply(&reply, true), async {
        gate.requested.notified().await;

        // The composer does not get it as long as it might be sent.
        wait_for_nothing().await;
        assert_eq!(text(&composer), "");
        assert_eq!(stored(&session, None).await, Vec::<String>::new());

        // The next run of the application does not know that it was being sent.
        let sending = notifications.imp().sending_replies.take();
        assert_eq!(stored(&session, None).await, ["On my way"]);
        notifications.imp().sending_replies.replace(sending);

        gate.released.notify_one();
    })
    .await;

    assert_eq!(sent.lock().unwrap().len(), 1);
    notifications.imp().sending_replies.take();
    assert_eq!(stored(&session, None).await, Vec::<String>::new());
}

#[gtk::test]
async fn reply_that_fails_is_kept_in_the_composer() {
    let session = sending_session(GROUP, None).await;
    let notifications = session.notifications();
    let root = event_id!("$root");

    // The conversations were not shown yet.
    for reply in [
        reply("$plain", "On my way"),
        reply("$threaded", "In the thread"),
    ] {
        notifications.send_inline_reply(&reply, true).await;
    }
    assert_eq!(stored(&session, None).await, ["On my way"]);
    assert_eq!(stored(&session, Some(root)).await, ["In the thread"]);
    // The user is told, about each of them.
    assert_eq!(notifications.imp().push.borrow()[test_room_id()].len(), 2);

    let room_composer = composer(&session, None);
    wait_until(async || room_composer.has_relation()).await;
    assert_eq!(text(&room_composer), "On my way");
    assert_eq!(room_composer.related_to().unwrap().event_id(), "$plain");

    // It is only removed from the store when it is in the draft.
    wait_until(async || stored(&session, None).await.is_empty()).await;
    let room_draft = draft(&session, None).await.unwrap();
    assert_eq!(room_draft.plain_text, "On my way");
    assert_eq!(room_draft.draft_type, reply_draft_type("$plain"));

    // A second one does not replace the first, and does not change its relation.
    notifications
        .send_inline_reply(&reply("$mention", "Almost there"), true)
        .await;
    wait_until(async || text(&room_composer) == "On my way\nAlmost there").await;
    assert_eq!(room_composer.related_to().unwrap().event_id(), "$plain");

    // A thread has its own composer.
    let thread_composer = composer(&session, Some(root));
    wait_until(async || thread_composer.has_relation()).await;
    assert_eq!(text(&thread_composer), "In the thread");
    assert_eq!(
        thread_composer.related_to().unwrap().event_id(),
        "$threaded"
    );
    wait_until(async || stored(&session, Some(root)).await.is_empty()).await;
    assert_eq!(
        draft(&session, Some(root)).await.unwrap().draft_type,
        reply_draft_type("$threaded")
    );
}

/// The text of an edit is for another message, and is dropped when the edit is
/// cancelled.
#[gtk::test]
async fn reply_that_fails_waits_for_the_end_of_an_edit() {
    let session = sending_session(GROUP, None).await;
    let notifications = session.notifications();
    let composer = composer(&session, None);
    wait_for_nothing().await;

    composer.set_related_to(Some(edit()));
    composer.buffer().set_text("Old message");
    notifications
        .send_inline_reply(&reply("$plain", "On my way"), true)
        .await;
    wait_for_nothing().await;
    assert_eq!(text(&composer), "Old message");
    // The application might end before the end of the edit.
    assert_eq!(stored(&session, None).await, ["On my way"]);

    composer.set_related_to(None);
    wait_until(async || composer.has_relation()).await;
    assert_eq!(text(&composer), "On my way");
    assert_eq!(composer.related_to().unwrap().event_id(), "$plain");
    wait_until(async || stored(&session, None).await.is_empty()).await;

    // Another edit replaces the text, so the reply has to come back after it.
    composer.set_related_to(Some(edit()));
    composer.buffer().set_text("Old message");
    wait_until(async || stored(&session, None).await == ["On my way"]).await;
    assert_eq!(text(&composer), "Old message");
    composer.clear();
    wait_until(async || text(&composer) == "On my way").await;

    // It is sent now.
    wait_until(async || stored(&session, None).await.is_empty()).await;
    composer.clear();
    wait_for_nothing().await;
    assert_eq!(text(&composer), "");
}

/// The same when the edit is in the draft of an earlier run.
#[gtk::test]
async fn reply_that_fails_waits_for_the_end_of_a_restored_edit() {
    let session = sending_session(GROUP, None).await;
    let edit_type = edit().as_draft_type();
    save_draft(&session, "Old message", edit_type.clone()).await;

    session
        .notifications()
        .send_inline_reply(&reply("$plain", "On my way"), true)
        .await;

    let composer = composer(&session, None);
    wait_until(async || text(&composer) == "Old message").await;
    wait_for_nothing().await;
    assert_eq!(text(&composer), "Old message");
    assert_eq!(composer.related_to().unwrap().as_draft_type(), edit_type);

    composer.set_related_to(None);
    wait_until(async || text(&composer) == "On my way").await;
}

/// The composer is cleared once its message is sent.
#[gtk::test]
async fn reply_that_fails_waits_for_the_message_being_sent() {
    let session = sending_session(GROUP, None).await;
    save_draft(&session, "Draft", ComposerDraftType::NewMessage).await;
    let composer = composer(&session, None);
    wait_until(async || text(&composer) == "Draft").await;

    let hold = composer.hold_unsent_replies();
    session
        .notifications()
        .send_inline_reply(&reply("$plain", "On my way"), true)
        .await;
    wait_for_nothing().await;
    assert_eq!(text(&composer), "Draft");

    composer.clear();
    drop(hold);
    wait_until(async || text(&composer) == "On my way").await;
}

/// A room where our user cannot send messages, for each reason.
const CANNOT_SEND: [TestRoom; 2] = [
    TestRoom {
        sending: Sending::ReadOnly,
        ..GROUP
    },
    TestRoom {
        sending: Sending::Tombstoned,
        ..GROUP
    },
];

#[gtk::test]
async fn reply_is_only_offered_where_we_can_send() {
    let session = sending_session(GROUP, None).await;
    let room = session.client().get_room(test_room_id()).unwrap();

    let mut notification = resolved("$plain");
    notification.check_can_reply(Some(&room)).await;
    assert!(notification.reply_target.is_some());

    assert!(
        session
            .client()
            .get_room(room_id!("!other:matrix.example"))
            .is_none()
    );
    notification.check_can_reply(None).await;
    assert!(notification.reply_target.is_none());

    for test_room in CANNOT_SEND {
        let session = sending_session(test_room, None).await;
        let room = session.client().get_room(test_room_id()).unwrap();

        let mut notification = resolved("$plain");
        notification.check_can_reply(Some(&room)).await;
        assert!(notification.reply_target.is_none(), "{test_room:?}");
    }
}

/// The bridged network limits what can be sent.
#[gtk::test]
async fn reply_follows_the_limits_of_the_bridge() {
    let sent = SentMessages::default();
    let bridged = TestRoom {
        sending: Sending::Bridged,
        ..GROUP
    };
    let session = sending_session(bridged, Some(sent.clone())).await;
    let notifications = session.notifications();
    let room = session.room_list().get(test_room_id()).unwrap();
    wait_until(async || room.bridge_features().is_some()).await;

    notifications
        .send_inline_reply(&reply("$plain", "Too long for it"), true)
        .await;
    assert!(sent.lock().unwrap().is_empty());
    assert_eq!(stored(&session, None).await, ["Too long for it"]);

    notifications
        .send_inline_reply(&reply("$plain", "Short"), true)
        .await;
    // As in the composer, the `/me ` of an emote does not count.
    notifications
        .send_inline_reply(&reply("$plain", "/me waves"), true)
        .await;

    let sent = sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].1["body"], "Short");
    assert_eq!(sent[0].1.get("m.relates_to"), None);
    assert_eq!(sent[1].1["msgtype"], "m.emote");
    assert_eq!(sent[1].1["body"], "waves");
}

#[gtk::test]
async fn reply_can_be_an_emote() {
    let sent = SentMessages::default();
    let session = sending_session(GROUP, Some(sent.clone())).await;
    let notifications = session.notifications();

    for markdown_enabled in [true, false] {
        notifications
            .send_inline_reply(&reply("$plain", "/me waves"), markdown_enabled)
            .await;
    }

    let sent = sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    for (_, content) in sent {
        assert_eq!(content["msgtype"], "m.emote");
        assert_eq!(content["body"], "waves");
    }
}

/// The environment variable with the name of the test that a process is for.
const OWN_PROCESS_ENV: &str = "MANDELBROT_TEST_PROCESS";

/// The time after which a test in its own process has failed.
const OWN_PROCESS_TIMEOUT: Duration = Duration::from_secs(180);

/// Whether this process is only for the given test of this module.
///
/// If it is not, this runs the test in such a process, and panics if it fails
/// there. The tests that need the `Application` use this, because:
///
/// - Without our compiled `GSettings` schemas, `GLib` aborts the process. It
///   only looks for them once, where the environment says.
/// - The default application would change what the other tests do.
/// - The process has no session bus, settings or data of the user.
fn is_own_process(test: &str) -> bool {
    run_in_own_process(module_path!(), test, false, &[])
}

/// Like [`is_own_process()`], but the process has a private session bus, for a
/// [`FakeDesktop`].
fn is_own_process_with_bus(test: &str) -> bool {
    run_in_own_process(module_path!(), test, true, &[])
}

/// [`is_own_process()`] for a test of the module with the given path. The
/// process has the given variables set, or removed if they have no value.
pub(crate) fn run_in_own_process(
    module: &str,
    test: &str,
    with_bus: bool,
    envs: &[(&str, Option<&str>)],
) -> bool {
    let started = format!("{test} has its own process");

    if env::var_os(OWN_PROCESS_ENV).is_some_and(|value| value == test) {
        println!("{started}");
        thread::spawn(|| {
            thread::sleep(OWN_PROCESS_TIMEOUT);
            eprintln!("the test did not end in time");
            process::exit(1);
        });
        return true;
    }

    let dir = tempfile::tempdir().unwrap();
    let app_schema = include_str!("../../../data/org.tunaos.mandelbrot.gschema.xml.in")
        .replace("@app-id@", APP_ID)
        .replace("@profile@", "Test")
        .replace("@gettext-package@", GETTEXT_PACKAGE);
    fs::write(dir.path().join("app.gschema.xml"), app_schema).unwrap();
    fs::write(
        dir.path().join("suite.gschema.xml"),
        include_str!("../../../data/org.tunaos.suite.gschema.xml"),
    )
    .unwrap();
    let status = Command::new("glib-compile-schemas")
        .arg("--strict")
        .arg(dir.path())
        .status()
        .expect("glib-compile-schemas should run");
    assert!(status.success());

    // It must live until the process of the test ends.
    let bus = with_bus.then(|| SessionBus::start(dir.path()));

    let (_, module) = module.split_once("::").unwrap();
    let mut command = Command::new(env::current_exe().unwrap());
    for (key, value) in envs {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
    let output = command
        .args(["--exact", &format!("{module}::{test}"), "--nocapture"])
        .env(OWN_PROCESS_ENV, test)
        .env("GSETTINGS_SCHEMA_DIR", dir.path())
        .env("GSETTINGS_BACKEND", "memory")
        // The one that the fake desktop serves outside of a sandbox.
        .env("GNOTIFICATION_BACKEND", "gtk")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            bus.as_ref().map_or("disabled:", SessionBus::address),
        )
        // It is looked for in the cache when it is not set, and the display
        // might be there.
        .env("XDG_RUNTIME_DIR", glib::user_runtime_dir())
        .env("XDG_CACHE_HOME", dir.path().join("cache"))
        .env("XDG_CONFIG_HOME", dir.path().join("config"))
        .env("XDG_DATA_HOME", dir.path().join("data"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    println!("{stdout}");
    eprintln!("{}", String::from_utf8_lossy(&output.stderr));

    assert!(output.status.success(), "{test}: {}", output.status);
    // The process also succeeds when it does not find the test, or a display.
    assert!(stdout.contains(&started), "{test} did not run");
    false
}

/// The application, with its resources, for a test in its own process.
pub(crate) fn application() -> Application {
    for resources in [
        "data/resources/resources.gresource",
        "src/ui-resources.gresource",
    ] {
        let resources = gio::Resource::load(format!("{BUILD_DIR}/{resources}")).unwrap();
        gio::resources_register(&resources);
    }
    let app = Application::new();
    app.set_flags(gio::ApplicationFlags::NON_UNIQUE);
    app.set_default();
    app
}

/// Without a reply field, the button of the notification shows the conversation
/// with the composer focused.
#[gtk::test]
async fn fallback_focuses_the_composer() {
    if !is_own_process("fallback_focuses_the_composer") {
        return;
    }

    let app = application();
    app.register(gio::Cancellable::NONE).unwrap();

    // Without a secret service, this fails, and a window shows the error.
    wait_until(async || app.session_list().state() > LoadingState::Loading).await;
    for window in app.windows() {
        window.destroy();
    }

    // GTK disables them without a GPU.
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(true);

    // In a narrow window, the thread covers the room.
    for width in [600, 1600] {
        for are_permissions_loaded in [false, true] {
            fallback_focuses_the_composer_in(&app, width, are_permissions_loaded).await;
        }
    }
}

/// The message toolbar whose composer has the focus in the given window.
fn focused_toolbar(window: &Window) -> Option<gtk::Widget> {
    gtk::prelude::GtkWindowExt::focus(window)?
        .downcast::<gtk::TextView>()
        .ok()?
        .ancestor(glib::Type::from_name("MessageToolbar")?)
}

async fn fallback_focuses_the_composer_in(
    app: &Application,
    width: i32,
    are_permissions_loaded: bool,
) {
    println!("width: {width}, permissions are loaded: {are_permissions_loaded}");
    let session = sending_session(GROUP, None).await;
    let window = Window::new(app);
    window.set_default_size(width, 800);
    window.present();

    let room = session.room_list().get(test_room_id()).unwrap();
    if are_permissions_loaded {
        wait_until(async || room.permissions().can_send_message()).await;
    }
    window.add_session(session.clone());
    // Wait for the end of the transition to the loading page.
    if are_permissions_loaded {
        glib::timeout_future(Duration::from_millis(1000)).await;
    }

    // As with a notification that starts the application: the session page is
    // still fading in when the intent is processed.
    assert_eq!(
        room.permissions().can_send_message(),
        are_permissions_loaded
    );
    session.set_ready_for_tests();
    let mut composers = Vec::new();
    for event_id in ["$threaded", "$plain"] {
        if event_id == "$plain" {
            // In a narrow window, the pinned messages also cover the room.
            focused_toolbar(&window)
                .unwrap()
                .activate_action("room-history.toggle-pinned", None)
                .unwrap();
            glib::timeout_future(Duration::from_millis(1000)).await;
        }

        let target = resolved(event_id).reply_target.unwrap();
        window.process_session_intent("test", SessionIntent::ReplyToMessage(target.clone()));
        assert_eq!(window.session_view().selected_room().as_ref(), Some(&room));

        let has_focus = || {
            focused_toolbar(&window).is_some_and(|toolbar| {
                toolbar.property::<Timeline>("timeline").thread_root_id() == target.thread_root_id
            })
        };
        wait_until(async || has_focus()).await;
        // The end of the transitions does not move it.
        glib::timeout_future(Duration::from_millis(1000)).await;
        assert!(
            has_focus(),
            "{:?}",
            gtk::prelude::GtkWindowExt::focus(&window)
        );
        let toolbar = focused_toolbar(&window).unwrap();
        composers.push(toolbar.property::<ComposerState>("current-composer-state"));

        // This composer also gets the text of a reply that fails.
        session
            .notifications()
            .send_inline_reply(&reply(event_id, event_id), true)
            .await;
    }

    wait_until(async || text(&composers[0]) == "$threaded" && text(&composers[1]) == "$plain")
        .await;

    window.destroy();
}

/// Closing the last window does not end the application while a reply is being
/// sent.
#[gtk::test]
fn application_waits_for_the_reply() {
    if !is_own_process("application_waits_for_the_reply") {
        return;
    }

    let app = application();
    let gate = Gate::new("/send/m.room.message/");
    let sent = SentMessages::default();

    let session = glib::MainContext::default().block_on(session_with(
        GROUP,
        Some(gate.clone()),
        Some(sent.clone()),
    ));
    session.set_ready_for_tests();

    app.connect_activate(move |app| {
        let session = session.clone();
        let gate = gate.clone();
        spawn!(clone!(
            #[strong]
            app,
            async move {
                // Without a secret service, this fails.
                wait_until(async || app.session_list().state() > LoadingState::Loading).await;
                app.session_list().set_ready_for_tests();
                app.session_list().insert(session);
                join(
                    app.imp().handle_inline_reply(reply("$plain", "On my way")),
                    async {
                        gate.requested.notified().await;
                        for window in app.windows() {
                            window.destroy();
                        }
                        glib::timeout_future(Duration::from_millis(500)).await;
                        gate.released.notify_one();
                    },
                )
                .await;
            }
        ));
    });
    app.run_with_args::<&str>(&[]);

    assert_eq!(sent.lock().unwrap().len(), 1);
}

/// Call `Message` on the `UnifiedPush` connector of the application, as a
/// distributor does, and check the targets that `push-notification` gets.
///
/// The application is what exports the connector, so this goes through its
/// registration on the bus.
#[gtk::test]
async fn the_application_receives_unified_push_messages() {
    if !is_own_process_with_bus("the_application_receives_unified_push_messages") {
        return;
    }

    let app = application();
    app.register(gio::Cancellable::NONE).unwrap();
    app.push_registrations()
        .borrow_mut()
        .insert("token".to_owned(), "session".to_owned());

    let pushed = Rc::new(RefCell::new(Vec::new()));
    let seen = pushed.clone();
    app.lookup_action("push-notification")
        .and_downcast::<gio::SimpleAction>()
        .unwrap()
        .connect_activate(move |_, target| {
            seen.borrow_mut().extend(target.cloned());
        });

    let message = json!({ "notification": {
        "room_id": test_room_id(),
        "event_id": "$plain",
    }});
    let message = serde_json::to_vec(&message).unwrap();
    let connection = app.dbus_connection().unwrap();
    connection
        .call_future(
            connection.unique_name().as_deref(),
            "/org/unifiedpush/Connector",
            "org.unifiedpush.Connector1",
            "Message",
            Some(&("token", message, "id").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            5000,
        )
        .await
        .unwrap();

    let target = ("session", test_room_id().as_str(), "$plain").to_variant();
    assert_eq!(*pushed.borrow(), [target]);
}

/// A distributor starts the application: it knows the saved registration, and
/// what arrives before the session is ready is handled once it is. Logging out
/// deletes the pusher while the access token is still valid.
#[gtk::test]
async fn unified_push_from_a_cold_start_to_the_logout() {
    if !is_own_process_with_bus("unified_push_from_a_cold_start_to_the_logout") {
        return;
    }

    let data_dir = DataType::Persistent.dir_path().join("test");
    fs::create_dir_all(&data_dir).unwrap();
    let saved = json!({
        "token": "token",
        "distributor": "org.unifiedpush.Distributor.missing",
        "gateway": "https://gateway.example.org/notify",
        "endpoint": null,
        "pusher": null,
    });
    fs::write(data_dir.join("push.json"), saved.to_string()).unwrap();

    let desktop = FakeDesktop::new(false);
    let sent = SentMessages::default();
    let session = sending_session(GROUP, Some(sent.clone())).await;
    let app = application();
    app.register(gio::Cancellable::NONE).unwrap();

    // Without a secret service, this fails, and a window shows the error.
    wait_until(async || app.session_list().state() > LoadingState::Loading).await;
    for window in app.windows() {
        window.destroy();
    }
    app.session_list().set_ready_for_tests();
    app.session_list().insert(session.clone());
    session
        .notifications()
        .imp()
        .policy
        .set_for_tests(NotificationPolicy::All);

    let connection = app.dbus_connection().unwrap();
    let message = json!({ "notification": {
        "room_id": test_room_id(),
        "event_id": "$plain",
    }});
    let message = serde_json::to_vec(&message).unwrap();
    for (method, parameters) in [
        (
            "NewEndpoint",
            ("token", "https://push.example.org/endpoint").to_variant(),
        ),
        ("Message", ("token", message, "id").to_variant()),
    ] {
        connection
            .call_future(
                connection.unique_name().as_deref(),
                "/org/unifiedpush/Connector",
                "org.unifiedpush.Connector1",
                method,
                Some(&parameters),
                None,
                gio::DBusCallFlags::NONE,
                5000,
            )
            .await
            .unwrap();
    }
    wait_for_nothing().await;
    assert!(sent.lock().unwrap().is_empty());
    assert!(desktop.take_shown().is_empty());

    session.set_ready_for_tests();
    let mut shown = Vec::new();
    wait_until(async || !sent.lock().unwrap().is_empty()).await;
    for _ in 0..1000 {
        shown.extend(desktop.take_shown());
        if !shown.is_empty() {
            break;
        }
        glib::timeout_future(Duration::from_millis(10)).await;
    }
    assert_eq!(shown.len(), 1);

    session.log_out().await.unwrap();

    let sent = sent.lock().unwrap();
    let requests: Vec<_> = sent
        .iter()
        .map(|(path, body)| (path.rsplit('/').next().unwrap(), body["kind"].clone()))
        .collect();
    assert_eq!(
        requests,
        [
            ("set", json!("http")),
            ("set", JsonValue::Null),
            ("logout", JsonValue::Null),
        ]
    );
    assert!(!data_dir.join("push.json").exists());
}

/// Push is never a reason not to start.
#[gtk::test]
fn application_starts_when_the_connector_cannot_be_exported() {
    if !is_own_process_with_bus("application_starts_when_the_connector_cannot_be_exported") {
        return;
    }

    // Take the place of the connector on the connection of the application.
    let node = gio::DBusNodeInfo::for_xml(
        r#"<node><interface name="org.unifiedpush.Connector1"/></node>"#,
    )
    .unwrap();
    // GIO only holds a shared connection weakly: keep it, or the application
    // gets a new one, where the place is free.
    let connection = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
    let _taken = connection
        .register_object(
            "/org/unifiedpush/Connector",
            &node.lookup_interface("org.unifiedpush.Connector1").unwrap(),
        )
        .build()
        .unwrap();

    let app = application();
    app.register(gio::Cancellable::NONE).unwrap();
    assert_eq!(app.dbus_connection(), Some(connection));
}

/// Run the application until it ends by itself, with a push for the given
/// session, and return whether the push was handled by then.
///
/// `meanwhile` runs while the push is handled. It has to close the windows, so
/// that nothing but the push keeps the application alive.
fn run_with_push(
    session: Session,
    meanwhile: impl AsyncFnOnce(Application) + Clone + 'static,
) -> bool {
    let app = application();
    let handled = Rc::new(Cell::new(false));

    let done = handled.clone();
    app.connect_activate(move |app| {
        let session = session.clone();
        let meanwhile = meanwhile.clone();
        let done = done.clone();
        spawn!(clone!(
            #[strong]
            app,
            async move {
                // Without a secret service, this fails.
                wait_until(async || app.session_list().state() > LoadingState::Loading).await;
                app.session_list().set_ready_for_tests();
                app.session_list().insert(session.clone());

                let push = async {
                    app.imp()
                        .handle_push_notification(
                            session.session_id().to_owned(),
                            test_room_id().to_owned(),
                            event_id!("$plain").to_owned(),
                        )
                        .await;
                    done.set(true);
                };
                // The push is polled first, so it started when the windows are
                // closed.
                join(push, meanwhile(app.clone())).await;
            }
        ));
    });
    app.run_with_args::<&str>(&[]);

    handled.get()
}

fn close_windows(app: &Application) {
    for window in app.windows() {
        window.destroy();
    }
}

/// Without a window, the application does not end while a push is resolved.
#[gtk::test]
fn application_waits_for_the_push() {
    if !is_own_process("application_waits_for_the_push") {
        return;
    }

    // The `NotificationClient` gets the event with a sliding sync.
    let gate = Gate::new("simplified_msc3575/sync");
    let session =
        glib::MainContext::default().block_on(session_with(GROUP, Some(gate.clone()), None));
    session.set_ready_for_tests();

    assert!(run_with_push(session, async move |app| {
        gate.requested.notified().await;
        close_windows(&app);
        glib::timeout_future(Duration::from_millis(500)).await;
        gate.released.notify_one();
    }));
}

/// A push does not keep the application alive forever when its session never
/// becomes ready.
#[gtk::test]
fn application_gives_up_on_a_push_whose_session_is_not_ready() {
    if !is_own_process("application_gives_up_on_a_push_whose_session_is_not_ready") {
        return;
    }

    let session = glib::MainContext::default().block_on(sending_session(GROUP, None));

    assert!(run_with_push(session, async |app| close_windows(&app)));
}

/// Start the application with the given session, and return its window.
async fn start_application(session: &Session) -> (Application, Window) {
    let app = application();
    app.register(gio::Cancellable::NONE).unwrap();

    // Without a secret service, this fails, and a window shows the error.
    wait_until(async || app.session_list().state() > LoadingState::Loading).await;
    for window in app.windows() {
        window.destroy();
    }
    app.session_list().set_ready_for_tests();

    let window = Window::new(&app);
    window.present();
    session.set_ready_for_tests();
    app.session_list().insert(session.clone());
    session
        .notifications()
        .imp()
        .policy
        .set_for_tests(NotificationPolicy::All);

    (app, window)
}

/// Keep the application running when its window is closed, which is when the
/// notifications have a reply field.
fn run_in_background(app: &Application) {
    app.settings()
        .set_boolean(SETTINGS_KEY_RUN_IN_BACKGROUND, true)
        .unwrap();
}

/// The notifications that the desktop gets for the event with the given ID,
/// through each of the entry points.
async fn show(desktop: &FakeDesktop, session: &Session, event_id: &str) -> [Shown; 2] {
    let mut notifications = Vec::new();

    for entry_point in EntryPoint::ALL {
        desktop.take_shown();
        entry_point.show(session, event_id).await;
        let mut shown = Vec::new();
        for _ in 0..1000 {
            shown = desktop.take_shown();
            if !shown.is_empty() {
                break;
            }
            glib::timeout_future(Duration::from_millis(10)).await;
        }
        assert_eq!(shown.len(), 1, "{entry_point:?}, {event_id}");
        notifications.extend(shown);
    }

    notifications.try_into().unwrap()
}

/// Without a reply field, the notification has a button that opens the
/// conversation with the composer focused.
#[gtk::test]
async fn reply_button_opens_the_composer() {
    if !is_own_process_with_bus("reply_button_opens_the_composer") {
        return;
    }

    let desktop = FakeDesktop::new(false);
    let session = sending_session(GROUP, None).await;
    let (app, window) = start_application(&session).await;
    let room = session.room_list().get(test_room_id()).unwrap();

    let [call, _] = show(&desktop, &session, "$call").await;
    for button in call.buttons() {
        assert_ne!(
            button.action,
            SessionIntent::REPLY_TO_MESSAGE_APP_ACTION_NAME
        );
    }

    for event_id in ["$plain", "$threaded"] {
        let target = resolved(event_id).reply_target.unwrap();

        for notification in show(&desktop, &session, event_id).await {
            let buttons = notification.buttons();
            assert_eq!(buttons.len(), 1);
            assert_eq!(buttons[0].purpose, None);
            let action = buttons[0].action.strip_prefix("app.").unwrap();
            let parameter = buttons[0].target.as_ref().unwrap();
            assert_eq!(
                SessionIntent::reply_target_from_variant(parameter),
                Some((session.session_id().to_owned(), target.clone()))
            );
            assert_eq!(
                app.action_parameter_type(action).as_deref(),
                Some(parameter.type_())
            );

            // As the shell does when the button is clicked.
            gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
            app.activate_action(action, Some(parameter));
            wait_until(async || {
                focused_toolbar(&window).is_some_and(|toolbar| {
                    toolbar.property::<Timeline>("timeline").thread_root_id()
                        == target.thread_root_id
                })
            })
            .await;
            assert_eq!(window.session_view().selected_room().as_ref(), Some(&room));
        }
        // The room must not be displayed, to get the next notification.
        window.set_visible(false);
    }

    for test_room in CANNOT_SEND {
        let session = sending_session(test_room, None).await;
        session
            .notifications()
            .imp()
            .policy
            .set_for_tests(NotificationPolicy::All);

        for notification in show(&desktop, &session, "$plain").await {
            assert!(notification.buttons().is_empty(), "{test_room:?}");
        }
    }
}

/// With a reply field, the text typed in it is sent, and the notification is
/// withdrawn when it is not needed anymore.
#[gtk::test]
async fn reply_typed_in_the_notification_is_sent() {
    if !is_own_process_with_bus("reply_typed_in_the_notification_is_sent") {
        return;
    }

    let desktop = FakeDesktop::new(true);
    let sent = SentMessages::default();
    let session = sending_session(GROUP, Some(sent.clone())).await;
    let (app, _window) = start_application(&session).await;
    run_in_background(&app);
    let notifications = session.notifications();
    wait_until(async || notification_portal::shell_offers_inline_reply()).await;

    // Through each entry point, the reply is sent and the notification goes.
    for notification in show(&desktop, &session, "$plain").await {
        let buttons = notification.buttons();
        assert_eq!(buttons.len(), 1);
        assert_eq!(
            buttons[0].purpose.as_deref(),
            Some(notification_portal::REPLY_PURPOSE)
        );

        let count = sent.lock().unwrap().len();
        desktop.type_reply(&notification.id, &buttons[0], "On my way");
        // Both have the same ID, so it might have been withdrawn already.
        wait_until(async || sent.lock().unwrap().len() == count + 1).await;
        wait_until(async || desktop.was_removed(&notification.id)).await;
    }

    // Reading the room withdraws it.
    let [_, notification] = show(&desktop, &session, "$threaded").await;
    notifications.withdraw_all_for_room(test_room_id());
    wait_until(async || desktop.was_removed(&notification.id)).await;

    // A portal that refuses the reply field still gets a notification.
    desktop.refuse_reply_field();
    for notification in show(&desktop, &session, "$mention").await {
        let buttons = notification.buttons();
        assert_eq!(buttons.len(), 1);
        assert_eq!(
            buttons[0].action,
            SessionIntent::REPLY_TO_MESSAGE_APP_ACTION_NAME
        );
    }

    // The session of the reply is gone, so only the notification has the text.
    let text = "word ".repeat(200);
    let mut gone = reply("$plain", &text);
    gone.session_id = "gone".to_owned();
    desktop.take_shown();
    app.imp().handle_inline_reply(gone.clone()).await;
    wait_until(async || {
        desktop.take_shown().iter().any(|notification| {
            notification.id.starts_with("gone//unsent//")
                && notification.string("body").as_deref() == Some(&text)
                && notification
                    .default_target()
                    .and_then(|target| SessionIntent::reply_target_from_variant(&target))
                    == Some(("gone".to_owned(), gone.target.clone()))
        })
    })
    .await;
}

/// When the application quits, the notifications stay without their reply
/// field, and the user is told about the replies that were not sent yet.
#[gtk::test]
async fn quitting_removes_the_reply_fields() {
    if !is_own_process_with_bus("quitting_removes_the_reply_fields") {
        return;
    }

    let desktop = FakeDesktop::new(true);
    let gate = Gate::new("/send/m.room.message/");
    let session = session_with(GROUP, Some(gate.clone()), Some(SentMessages::default())).await;
    let (app, _window) = start_application(&session).await;
    run_in_background(&app);
    wait_until(async || notification_portal::shell_offers_inline_reply()).await;

    let [_, notification] = show(&desktop, &session, "$plain").await;
    let button = notification.buttons().remove(0);
    desktop.type_reply(&notification.id, &button, "On my way");
    gate.requested.notified().await;

    desktop.take_shown();
    app.emit_by_name::<()>("shutdown", &[]);

    let shown = RefCell::new(Vec::new());
    wait_until(async || {
        shown.borrow_mut().extend(desktop.take_shown());
        let shown = shown.borrow();
        shown.iter().any(|other| other.id == notification.id)
            && shown.iter().any(|other| {
                other.id.contains("//unsent//")
                    && other.string("body").as_deref() == Some("On my way")
            })
    })
    .await;
    assert!(!desktop.was_removed(&notification.id));

    let shown = shown.into_inner();
    let replacement = shown
        .iter()
        .find(|other| other.id == notification.id)
        .unwrap();
    for key in ["title", "body", "category", "priority", "default-action"] {
        assert_eq!(replacement.string(key), notification.string(key), "{key}");
    }
    assert_eq!(replacement.default_target(), notification.default_target());

    let buttons = replacement.buttons();
    assert_eq!(buttons.len(), 1);
    assert_eq!(buttons[0].label, button.label);
    assert_eq!(
        buttons[0].action,
        SessionIntent::REPLY_TO_MESSAGE_APP_ACTION_NAME
    );
    assert_eq!(buttons[0].purpose, None);
    assert_eq!(buttons[0].target, button.target);
}

/// Without background running, closing the window ends the application, so
/// there is no reply field, and quitting has nothing to post again: the desktop
/// does not say which notifications the user dismissed, so those would come
/// back.
#[gtk::test]
async fn quitting_does_not_bring_back_notifications() {
    if !is_own_process_with_bus("quitting_does_not_bring_back_notifications") {
        return;
    }

    let desktop = FakeDesktop::new(true);
    let session = sending_session(GROUP, None).await;
    let (app, _window) = start_application(&session).await;
    wait_until(async || notification_portal::shell_offers_inline_reply()).await;

    let notifications = show(&desktop, &session, "$plain").await;

    app.emit_by_name::<()>("shutdown", &[]);
    wait_for_nothing().await;

    assert_eq!(desktop.take_shown().len(), 0);
    for notification in &notifications {
        assert!(!desktop.was_removed(&notification.id));
    }

    for notification in &notifications {
        let buttons = notification.buttons();
        assert_eq!(buttons.len(), 1);
        assert_eq!(
            buttons[0].action,
            SessionIntent::REPLY_TO_MESSAGE_APP_ACTION_NAME
        );
        assert_eq!(buttons[0].purpose, None);
    }
}

/// Activate the given action as a notification that starts the application
/// does, before the sessions are restored, and check that it shows the room.
async fn action_waits_for_the_sessions(action: &str, intent: SessionIntent) -> (Session, Window) {
    let session = sending_session(GROUP, None).await;
    let app = application();
    app.register(gio::Cancellable::NONE).unwrap();

    // There is no await until the list is ready, so the restoration of the
    // sessions, which fails without a secret service, does not start.
    assert!(app.session_list().state() < LoadingState::Ready);
    let target = intent.to_variant_with_session_id(session.session_id().to_owned());
    app.activate_action(action, Some(&target));

    // The application would end without a window.
    let window = app
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<Window>().ok())
        .expect("there should be a window");

    session.set_ready_for_tests();
    app.session_list().insert(session.clone());
    app.session_list().set_ready_for_tests();

    let room = session.room_list().get(test_room_id()).unwrap();
    wait_until(async || window.session_view().selected_room().as_ref() == Some(&room)).await;

    (session, window)
}

/// The reply button works when it starts the application.
#[gtk::test]
async fn reply_button_starts_the_application() {
    if !is_own_process("reply_button_starts_the_application") {
        return;
    }

    let target = resolved("$threaded").reply_target.unwrap();
    let (_session, window) = action_waits_for_the_sessions(
        SessionIntent::REPLY_TO_MESSAGE_ACTION_NAME,
        SessionIntent::ReplyToMessage(target.clone()),
    )
    .await;

    wait_until(async || {
        focused_toolbar(&window).is_some_and(|toolbar| {
            toolbar.property::<Timeline>("timeline").thread_root_id() == target.thread_root_id
        })
    })
    .await;
}

/// Clicking a message notification works when it starts the application.
#[gtk::test]
async fn message_notification_starts_the_application() {
    if !is_own_process("message_notification_starts_the_application") {
        return;
    }

    action_waits_for_the_sessions(
        SessionIntent::SHOW_MATRIX_ID_ACTION_NAME,
        resolved("$plain").intent,
    )
    .await;
}

/// Accepting a call works when it starts the application.
#[gtk::test]
async fn call_notification_starts_the_application() {
    if !is_own_process("call_notification_starts_the_application") {
        return;
    }

    action_waits_for_the_sessions(
        SessionIntent::SHOW_ROOM_CALL_ACTION_NAME,
        resolved("$call").intent,
    )
    .await;
}
