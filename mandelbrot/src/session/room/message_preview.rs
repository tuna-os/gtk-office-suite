//! The one-line preview of a message, shown under the name of a room.

use gettextrs::gettext;
use matrix_sdk::{
    Room as MatrixRoom, RoomState,
    latest_events::{LatestEventValue, LocalLatestEventValue},
};
use ruma::{
    MilliSecondsSinceUnixEpoch, UserId,
    events::{
        AnyMessageLikeEventContent, AnySyncTimelineEvent,
        room::message::{MessageFormat, MessageType, Relation},
    },
    html::{HtmlSanitizerMode, RemoveReplyFallback},
};

use crate::{i18n::gettext_f, session::notifications::room_message_body};

/// The most characters of a preview, which screen readers read in full.
const MAX_CHARS: usize = 200;

/// The preview of the latest message of a room.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Preview {
    /// The line to show, empty if there is nothing to show.
    pub(super) text: String,
    /// The time of what is previewed, in seconds since the Unix epoch, or `0`
    /// if there is no line or its time is not known.
    pub(super) timestamp: u64,
}

impl Preview {
    fn new(text: String, timestamp: Option<MilliSecondsSinceUnixEpoch>) -> Self {
        let timestamp = timestamp
            .filter(|_| !text.is_empty())
            .map_or(0, |timestamp| timestamp.as_secs().into());

        Self { text, timestamp }
    }
}

/// The preview of the latest message of the room.
pub(super) async fn latest_message(
    matrix_room: &MatrixRoom,
    latest_event: &LatestEventValue,
    is_direct: bool,
) -> Preview {
    // For an invite, the SDK's value can be missing, or be an older message or
    // invite, so the current invite is read instead.
    let Some(latest_event) = event_to_preview(matrix_room.state(), latest_event) else {
        return current_invite(matrix_room).await;
    };
    let show_sender = !is_direct;

    let text = match latest_event {
        // An invite value can outlive the invite.
        LatestEventValue::None | LatestEventValue::RemoteInvite { .. } => String::new(),
        LatestEventValue::Remote(event) => match event.raw().deserialize() {
            Ok(event) => {
                let sender_name = member_name(matrix_room, event.sender()).await;
                message_preview(&event, &sender_name, show_sender).unwrap_or_default()
            }
            Err(_) => String::new(),
        },
        LatestEventValue::LocalIsSending(local)
        | LatestEventValue::LocalHasBeenSent { value: local, .. } => {
            let sender_name = member_name(matrix_room, matrix_room.own_user_id()).await;
            local_preview(local, &sender_name, show_sender, false)
        }
        LatestEventValue::LocalCannotBeSent(local) => {
            let sender_name = member_name(matrix_room, matrix_room.own_user_id()).await;
            local_preview(local, &sender_name, show_sender, true)
        }
    };

    Preview::new(text, latest_event.timestamp())
}

/// The SDK's value to preview for a room in the given state, or `None` to
/// preview the current invite.
fn event_to_preview(
    state: RoomState,
    latest_event: &LatestEventValue,
) -> Option<&LatestEventValue> {
    (state != RoomState::Invited).then_some(latest_event)
}

/// Whether an update of the room info, which finds the room in `state`, can
/// change a preview that was made when the room was in `previewed`.
///
/// Any update counts for an invite, because a new one can replace it without
/// the state changing.
pub(super) fn changes_preview(previewed: RoomState, state: RoomState) -> bool {
    state != previewed || state == RoomState::Invited
}

/// The preview of the invite to the room.
async fn current_invite(matrix_room: &MatrixRoom) -> Preview {
    let Ok(invite) = matrix_room.invite_details().await else {
        return Preview::new(invite_preview(None), None);
    };
    let inviter_name = member_name(matrix_room, &invite.inviter_id).await;
    // Unlike the SDK's value, this has no time if the event has none.
    let timestamp = invite
        .invitee
        .event()
        .timestamp()
        .map(MilliSecondsSinceUnixEpoch);

    Preview::new(invite_preview(Some(&inviter_name)), timestamp)
}

/// The name of the given user in the room.
async fn member_name(matrix_room: &MatrixRoom, user_id: &UserId) -> String {
    match matrix_room.get_member_no_sync(user_id).await {
        Ok(Some(member)) => member.name().to_owned(),
        _ => user_id.localpart().to_owned(),
    }
}

/// The preview of the given event, if it is a message, a poll or a call.
pub(super) fn message_preview(
    event: &AnySyncTimelineEvent,
    sender_name: &str,
    show_sender: bool,
) -> Option<String> {
    let AnySyncTimelineEvent::MessageLike(message_like) = event else {
        return None;
    };

    content_preview(message_like.original_content()?, sender_name, show_sender)
}

/// The preview of a message of our own, which the server does not have yet, or
/// did not send back yet.
fn local_preview(
    local: &LocalLatestEventValue,
    sender_name: &str,
    show_sender: bool,
    failed: bool,
) -> String {
    let line = local
        .content
        .deserialize()
        .ok()
        .and_then(|content| content_preview(content, sender_name, show_sender));

    match line {
        Some(line) if failed => one_line(&gettext_f(
            // Translators: Do NOT translate the content between '{' and '}', this
            // is a variable name. A message of the user that could not be sent.
            "Not sent: {message}",
            &[("message", &line)],
        )),
        Some(line) => line,
        None if failed => gettext("Not sent"),
        None => String::new(),
    }
}

/// The line for an invite, from the given user if they are known.
fn invite_preview(inviter_name: Option<&str>) -> String {
    match inviter_name {
        Some(name) => one_line(&gettext_f(
            // Translators: Do NOT translate the content between '{' and '}', this
            // is a variable name.
            "Invited by {user}",
            &[("user", name)],
        )),
        None => gettext("You were invited"),
    }
}

/// The preview of the given content, if it is a message, a poll or a call.
fn content_preview(
    content: AnyMessageLikeEventContent,
    sender_name: &str,
    show_sender: bool,
) -> Option<String> {
    let text = match content {
        AnyMessageLikeEventContent::PollStart(content) => {
            let question = &content.poll.question.text;

            if question.find_html().is_some_and(html_has_spoiler) {
                with_sender(gettext("Spoiler"), sender_name, show_sender)
            } else {
                poll_line(question.find_plain()?, sender_name, show_sender)
            }
        }
        AnyMessageLikeEventContent::UnstablePollStart(content) => poll_line(
            &content.poll_start().question.text,
            sender_name,
            show_sender,
        ),
        AnyMessageLikeEventContent::CallInvite(_)
        | AnyMessageLikeEventContent::RtcNotification(_) => {
            with_sender(gettext("Call"), sender_name, show_sender)
        }
        AnyMessageLikeEventContent::RoomMessage(mut content) => {
            // An edit carries a `* ` fallback, show the new content instead.
            if let Some(Relation::Replacement(replacement)) = &content.relates_to {
                content.msgtype = replacement.new_content.msgtype.clone();
            }
            // Not `content.sanitize()`, which keeps the fallback of a reply
            // in a thread.
            content.msgtype.sanitize(
                HtmlSanitizerMode::Compat,
                reply_fallback(content.relates_to.as_ref()),
            );

            if has_spoiler(&content.msgtype) {
                with_sender(gettext("Spoiler"), sender_name, show_sender)
            } else {
                room_message_body(content.msgtype, sender_name, show_sender)?
            }
        }
        AnyMessageLikeEventContent::Sticker(_) => {
            gettext_f("{user} sent a sticker.", &[("user", sender_name)])
        }
        AnyMessageLikeEventContent::RoomEncrypted(_) => gettext("New message"),
        _ => return None,
    };

    Some(one_line(&text))
}

/// The text on a single line, cut to the longest preview.
fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars().take(MAX_CHARS).collect()
}

/// Whether to remove the quote of another message, for a message with the
/// given relation.
pub(super) fn reply_fallback<C>(relation: Option<&Relation<C>>) -> RemoveReplyFallback {
    let is_reply = match relation {
        Some(Relation::Reply(_)) => true,
        // Otherwise the `in_reply_to` of a thread is only there for clients
        // without threads, and the body quotes nothing.
        Some(Relation::Thread(thread)) => !thread.is_falling_back && thread.in_reply_to.is_some(),
        _ => false,
    };

    if is_reply {
        RemoveReplyFallback::Yes
    } else {
        RemoveReplyFallback::No
    }
}

/// Whether the message hides a part of its text.
pub(super) fn has_spoiler(msgtype: &MessageType) -> bool {
    let formatted = match msgtype {
        MessageType::Emote(content) => content.formatted.as_ref(),
        MessageType::Notice(content) => content.formatted.as_ref(),
        MessageType::Text(content) => content.formatted.as_ref(),
        _ => None,
    };

    formatted.is_some_and(|formatted| {
        formatted.format == MessageFormat::Html && html_has_spoiler(&formatted.body)
    })
}

/// Whether the HTML hides a part of its text.
pub(super) fn html_has_spoiler(html: &str) -> bool {
    // The names of HTML attributes are not case-sensitive.
    html.to_ascii_lowercase().contains("data-mx-spoiler")
}

/// The line for a poll with the given question.
fn poll_line(question: &str, sender_name: &str, show_sender: bool) -> String {
    // Translators: Do NOT translate the content between '{' and '}', this is a
    // variable name.
    let line = gettext_f("Poll: {question}", &[("question", question)]);
    with_sender(line, sender_name, show_sender)
}

/// The line, after the name of its sender in a group.
fn with_sender(line: String, sender_name: &str, show_sender: bool) -> String {
    if show_sender {
        gettext_f(
            "{user}: {message}",
            &[("user", sender_name), ("message", &line)],
        )
    } else {
        line
    }
}

#[cfg(test)]
mod tests {
    use matrix_sdk::deserialized_responses::TimelineEvent;
    use matrix_sdk_base::store::SerializableEventContent;
    use ruma::{owned_event_id, serde::Raw};
    use serde_json::{Value, json};

    use super::*;

    fn preview(event_type: &str, content: &Value, show_sender: bool) -> Option<String> {
        let event = serde_json::from_value(json!({
            "event_id": "$event",
            "sender": "@ann:example.org",
            "origin_server_ts": 1,
            "type": event_type,
            "content": content,
        }))
        .expect("event deserializes");
        message_preview(&event, "Ann", show_sender)
    }

    fn message(content: &Value) -> Option<String> {
        preview("m.room.message", content, true)
    }

    #[test]
    fn text_names_the_sender_only_in_groups_and_is_one_line() {
        let content = json!({ "msgtype": "m.text", "body": "hello\n\nthere" });

        assert_eq!(message(&content).as_deref(), Some("Ann: hello there"));
        assert_eq!(
            preview("m.room.message", &content, false).as_deref(),
            Some("hello there")
        );
    }

    #[test]
    fn long_text_is_truncated() {
        let content = json!({ "msgtype": "m.text", "body": "a".repeat(500) });

        assert_eq!(message(&content).map(|p| p.chars().count()), Some(200));
    }

    #[test]
    fn media_is_described() {
        let content = json!({ "msgtype": "m.image", "body": "a.png", "url": "mxc://a.org/a" });

        assert_eq!(message(&content).as_deref(), Some("Ann sent an image."));
    }

    #[test]
    fn polls_show_their_question() {
        let answers = json!([{ "id": "a", "org.matrix.msc1767.text": "a" }]);
        let unstable = json!({ "org.matrix.msc3381.poll.start": {
            "question": { "org.matrix.msc1767.text": "Lunch?" },
            "answers": answers,
        }});
        let stable = json!({
            "m.text": [{ "body": "Lunch?" }],
            "m.poll": {
                "question": { "m.text": [{ "body": "Lunch?" }] },
                "answers": [{ "m.id": "a", "m.text": [{ "body": "a" }] }],
            },
        });

        for (event_type, content) in [
            ("org.matrix.msc3381.poll.start", unstable),
            ("m.poll.start", stable),
        ] {
            assert_eq!(
                preview(event_type, &content, true).as_deref(),
                Some("Ann: Poll: Lunch?"),
                "{event_type}"
            );
        }
    }

    #[test]
    fn spoilers_are_not_given_away() {
        for msgtype in ["m.text", "m.emote", "m.notice"] {
            let content = json!({
                "msgtype": msgtype,
                "body": "the butler did it",
                "format": "org.matrix.custom.html",
                "formatted_body": "the <span data-mx-spoiler>butler</span> did it",
            });

            assert_eq!(message(&content).as_deref(), Some("Ann: Spoiler"));
        }
    }

    #[test]
    fn edits_show_the_new_text() {
        let content = json!({
            "msgtype": "m.text",
            "body": "* new",
            "m.new_content": { "msgtype": "m.text", "body": "new" },
            "m.relates_to": { "rel_type": "m.replace", "event_id": "$old" },
        });

        assert_eq!(message(&content).as_deref(), Some("Ann: new"));
    }

    #[test]
    fn replies_show_their_own_text() {
        let body = "> <@bob:example.org> the butler did it\n\nwow";
        let reply = json!({ "m.in_reply_to": { "event_id": "$old" } });
        let threaded_reply = json!({
            "rel_type": "m.thread",
            "event_id": "$root",
            "m.in_reply_to": { "event_id": "$old" },
        });

        for relation in [reply, threaded_reply] {
            let content = json!({ "msgtype": "m.text", "body": body, "m.relates_to": relation });

            assert_eq!(message(&content).as_deref(), Some("Ann: wow"), "{relation}");
        }
    }

    #[test]
    fn a_quoted_spoiler_does_not_hide_the_reply() {
        let reply = json!({ "m.in_reply_to": { "event_id": "$old" } });
        let threaded_reply = json!({
            "rel_type": "m.thread",
            "event_id": "$root",
            "m.in_reply_to": { "event_id": "$old" },
        });

        for relation in [reply, threaded_reply] {
            let content = json!({
                "msgtype": "m.text",
                "body": "> <@bob:example.org> [Spoiler]\n\nwow",
                "format": "org.matrix.custom.html",
                "formatted_body": "<mx-reply><blockquote><span data-mx-spoiler>the butler\
                    </span></blockquote></mx-reply>wow",
                "m.relates_to": relation,
            });

            assert_eq!(message(&content).as_deref(), Some("Ann: wow"), "{relation}");
        }
    }

    #[test]
    fn a_thread_fallback_keeps_the_quote_of_the_sender() {
        let content = json!({
            "msgtype": "m.text",
            "body": "> to be\n\nor not",
            "m.relates_to": {
                "rel_type": "m.thread",
                "event_id": "$root",
                "is_falling_back": true,
                "m.in_reply_to": { "event_id": "$old" },
            },
        });

        assert_eq!(message(&content).as_deref(), Some("Ann: > to be or not"));
    }

    #[test]
    fn poll_spoilers_are_not_given_away() {
        let question = json!({ "m.text": [
            { "mimetype": "text/html", "body": "Was it <span data-mx-spoiler>Bob</span>?" },
            { "body": "Was it Bob?" },
        ]});
        let content = json!({
            "m.text": [{ "body": "Was it Bob?" }],
            "m.poll": {
                "question": question,
                "answers": [{ "m.id": "a", "m.text": [{ "body": "a" }] }],
            },
        });

        assert_eq!(
            preview("m.poll.start", &content, true).as_deref(),
            Some("Ann: Spoiler")
        );
    }

    #[test]
    fn calls_have_a_line() {
        let invite = json!({
            "call_id": "a",
            "lifetime": 30000,
            "version": "0",
            "offer": { "type": "offer", "sdp": "v=0" },
        });
        let notification = json!({
            "notification_type": "ring",
            "sender_ts": 1,
            "lifetime": 30000,
        });

        for (event_type, content) in [
            ("m.call.invite", invite),
            ("org.matrix.msc4075.rtc.notification", notification),
        ] {
            assert_eq!(
                preview(event_type, &content, true).as_deref(),
                Some("Ann: Call"),
                "{event_type}"
            );
            assert_eq!(
                preview(event_type, &content, false).as_deref(),
                Some("Call"),
                "{event_type}"
            );
        }
    }

    #[test]
    fn invited_rooms_preview_the_current_invite() {
        let remote = LatestEventValue::Remote(TimelineEvent::from_plaintext(
            Raw::new(&json!({}))
                .expect("content serializes")
                .cast_unchecked(),
        ));
        let remote_invite = LatestEventValue::RemoteInvite {
            event_id: None,
            inviter: None,
        };
        let content = json!({ "msgtype": "m.text", "body": "hi" });
        let values = [
            LatestEventValue::None,
            remote,
            remote_invite,
            LatestEventValue::LocalIsSending(local(&content)),
            LatestEventValue::LocalHasBeenSent {
                event_id: owned_event_id!("$a"),
                value: local(&content),
            },
            LatestEventValue::LocalCannotBeSent(local(&content)),
        ];

        for value in &values {
            assert!(
                event_to_preview(RoomState::Invited, value).is_none(),
                "{value:?}"
            );
            assert!(
                event_to_preview(RoomState::Joined, value).is_some(),
                "{value:?}"
            );
        }
    }

    #[test]
    fn changes_of_the_room_state_redo_the_preview() {
        use RoomState::{Invited, Joined, Left};

        // Invited again, accepted, rejected.
        assert!(changes_preview(Left, Invited));
        assert!(changes_preview(Invited, Joined));
        assert!(changes_preview(Invited, Left));
        // The inviter might have changed.
        assert!(changes_preview(Invited, Invited));
        assert!(!changes_preview(Joined, Joined));
        assert!(!changes_preview(Left, Left));
    }

    #[test]
    fn invites_name_the_inviter_if_known() {
        assert_eq!(invite_preview(Some("Ann")), "Invited by Ann");
        assert_eq!(invite_preview(None), "You were invited");
    }

    fn local(content: &Value) -> LocalLatestEventValue {
        let content = Raw::new(content)
            .expect("content serializes")
            .cast_unchecked();
        LocalLatestEventValue {
            timestamp: MilliSecondsSinceUnixEpoch(1u32.into()),
            content: SerializableEventContent::from_raw(content, "m.room.message".to_owned()),
        }
    }

    #[test]
    fn unsent_messages_say_so() {
        let value = local(&json!({ "msgtype": "m.text", "body": "hi" }));

        assert_eq!(local_preview(&value, "Ann", true, false), "Ann: hi");
        assert_eq!(local_preview(&value, "Ann", false, false), "hi");
        assert_eq!(
            local_preview(&value, "Ann", true, true),
            "Not sent: Ann: hi"
        );
    }

    #[test]
    fn unsent_spoilers_are_not_given_away() {
        let value = local(&json!({
            "msgtype": "m.text",
            "body": "the butler did it",
            "format": "org.matrix.custom.html",
            "formatted_body": "the <span data-mx-spoiler>butler</span> did it",
        }));

        assert_eq!(
            local_preview(&value, "Ann", false, true),
            "Not sent: Spoiler"
        );
        assert_eq!(local_preview(&value, "Ann", false, false), "Spoiler");
    }

    #[test]
    fn other_events_have_no_preview() {
        let content = json!({
            "m.relates_to": { "rel_type": "m.annotation", "event_id": "$e", "key": "a" },
        });

        assert_eq!(preview("m.reaction", &content, true), None);
    }
}
