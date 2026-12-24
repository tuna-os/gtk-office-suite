//! Tests of the replies from notifications, with a minimal homeserver.

use matrix_sdk::{ComposerDraft, ComposerDraftType};
use ruma::{OwnedEventId, event_id, room_id, user_id};
use serde_json::{Value as JsonValue, json};

use super::{
    policy_tests::{ALICE, GROUP, SentMessages, sending_session, test_room_id, timeline},
    reply::portal_parameters,
    *,
};
use crate::{config::tests::BUILD_DIR, session::Timeline, session_view::SessionView};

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
    let parameters = portal_parameters("test", resolved, target, None);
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
        .send_inline_reply(reply("$plain", "On *my* way"), true)
        .await;
    notifications
        .send_inline_reply(reply("$threaded", "On *my* way"), false)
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
    assert_eq!(draft(&session, None).await, None);
}

#[gtk::test]
async fn reply_that_fails_is_kept_in_the_composer() {
    let session = sending_session(GROUP, None).await;
    let notifications = session.notifications();

    notifications
        .send_inline_reply(reply("$plain", "On my way"), true)
        .await;
    let room_draft = draft(&session, None).await.unwrap();
    assert_eq!(room_draft.plain_text, "On my way");
    assert_eq!(room_draft.draft_type, reply_draft_type("$plain"));
    // The user is told.
    assert_eq!(notifications.imp().push.borrow()[test_room_id()].len(), 1);

    // A second one does not replace the first.
    notifications
        .send_inline_reply(reply("$mention", "Almost there"), true)
        .await;
    let room_draft = draft(&session, None).await.unwrap();
    assert_eq!(room_draft.plain_text, "On my way\nAlmost there");
    assert_eq!(room_draft.draft_type, reply_draft_type("$plain"));

    // A thread has its own composer.
    let root = event_id!("$root");
    assert_eq!(draft(&session, Some(root)).await, None);
    notifications
        .send_inline_reply(reply("$threaded", "In the thread"), true)
        .await;
    let thread_draft = draft(&session, Some(root)).await.unwrap();
    assert_eq!(thread_draft.plain_text, "In the thread");
    assert_eq!(thread_draft.draft_type, reply_draft_type("$threaded"));
}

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
}

/// Without a reply field, the button of the notification shows the conversation
/// with the composer focused.
///
/// Run it with `GSETTINGS_SCHEMA_DIR` set to a directory with our compiled
/// schemas, after building `src/ui-resources.gresource` with Meson.
#[gtk::test]
#[ignore = "needs our compiled GSettings schemas, without them GLib aborts all the tests"]
async fn fallback_focuses_the_composer() {
    let ui = gio::Resource::load(format!("{BUILD_DIR}/src/ui-resources.gresource")).unwrap();
    gio::resources_register(&ui);
    let app = Application::new();
    app.set_flags(gio::ApplicationFlags::NON_UNIQUE);
    app.register(gio::Cancellable::NONE).unwrap();
    app.set_default();

    let session = sending_session(GROUP, None).await;
    let view = SessionView::new();
    let window = gtk::Window::builder().child(&view).build();
    view.set_session(Some(&session));
    window.present();

    let room = session.room_list().get(test_room_id()).unwrap();
    while !room.permissions().can_send_message() {
        glib::timeout_future(Duration::from_millis(10)).await;
    }

    let mut composers = Vec::new();
    for event_id in ["$plain", "$threaded"] {
        let target = resolved(event_id).reply_target.unwrap();
        view.process_intent(SessionIntent::ReplyToMessage(target.clone()));

        assert_eq!(view.selected_room().as_ref(), Some(&room));
        let focus = gtk::prelude::GtkWindowExt::focus(&window).unwrap();
        let toolbar = focus
            .ancestor(glib::Type::from_name("MessageToolbar").unwrap())
            .unwrap();
        assert_eq!(
            toolbar.property::<Timeline>("timeline").thread_root_id(),
            target.thread_root_id
        );

        // This composer also gets the text of a reply that fails.
        assert!(view.keep_unsent_reply("test", &target, event_id));
        composers.push((toolbar, event_id));
    }

    // Restoring the draft must not drop it.
    glib::timeout_future(Duration::from_millis(500)).await;
    for (toolbar, text) in &composers {
        let buffer = toolbar
            .property::<glib::Object>("current-composer-state")
            .property::<gtk::TextBuffer>("buffer");
        let (start, end) = buffer.bounds();
        assert_eq!(buffer.text(&start, &end, false), *text);
    }

    // The room is already shown and its thread has the focus.
    let target = resolved("$plain").reply_target.unwrap();
    view.process_intent(SessionIntent::ReplyToMessage(target));
    let focus = gtk::prelude::GtkWindowExt::focus(&window).unwrap();
    assert!(focus.is_ancestor(&composers[0].0));

    window.destroy();
}
