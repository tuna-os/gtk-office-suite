//! The one-line preview of a message, shown under the name of a room.

use gettextrs::gettext;
use matrix_sdk::{Room as MatrixRoom, latest_events::LatestEventValue};
use ruma::{
    events::{
        AnyMessageLikeEventContent, AnySyncTimelineEvent,
        room::message::{MessageFormat, MessageType, Relation},
    },
    html::{HtmlSanitizerMode, RemoveReplyFallback},
};

use crate::{
    i18n::gettext_f,
    session::notifications::{message_notification_body, room_message_body},
    utils::matrix::AnySyncOrStrippedTimelineEvent,
};

/// The most characters of a preview, which screen readers read in full.
const MAX_CHARS: usize = 200;

/// The new preview of the latest message of the room, or `None` to keep the
/// current one.
pub(super) async fn latest_message(
    matrix_room: &MatrixRoom,
    latest_event: &LatestEventValue,
    is_direct: bool,
) -> Option<String> {
    let event = match latest_event {
        LatestEventValue::None => return Some(String::new()),
        LatestEventValue::Remote(event) => event,
        // Invites and local echoes are not previewed yet.
        _ => return None,
    };
    let Ok(event) = event.raw().deserialize() else {
        return Some(String::new());
    };

    let sender_name = match matrix_room.get_member_no_sync(event.sender()).await {
        Ok(Some(member)) => member.name().to_owned(),
        _ => event.sender().localpart().to_owned(),
    };
    Some(message_preview(&event, &sender_name, !is_direct).unwrap_or_default())
}

/// The preview of the given event, if it is a message or a poll.
pub(super) fn message_preview(
    event: &AnySyncTimelineEvent,
    sender_name: &str,
    show_sender: bool,
) -> Option<String> {
    let AnySyncTimelineEvent::MessageLike(message_like) = event else {
        return None;
    };

    let text = match message_like.original_content()? {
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
        _ => {
            let event = AnySyncOrStrippedTimelineEvent::Sync(Box::new(event.clone()));
            message_notification_body(&event, sender_name, show_sender)?
        }
    };

    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(line.chars().take(MAX_CHARS).collect())
}

/// Whether to remove the quote of another message, for a message with the
/// given relation.
fn reply_fallback<C>(relation: Option<&Relation<C>>) -> RemoveReplyFallback {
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
fn has_spoiler(msgtype: &MessageType) -> bool {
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
fn html_has_spoiler(html: &str) -> bool {
    html.contains("data-mx-spoiler")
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
    fn other_events_have_no_preview() {
        let content = json!({
            "m.relates_to": { "rel_type": "m.annotation", "event_id": "$e", "key": "a" },
        });

        assert_eq!(preview("m.reaction", &content, true), None);
    }
}
