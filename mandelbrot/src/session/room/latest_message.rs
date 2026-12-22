//! The text shown for the latest message of a room, in the room list.

use gettextrs::gettext;
use matrix_sdk_ui::timeline::{MembershipChange, MsgLikeKind, TimelineItemContent};
use ruma::events::room::message::{FormattedBody, MessageType};

use crate::{gettext_f, utils::string::StrExt};

/// The maximum number of characters to keep from the text of a message.
///
/// The room list shows a single line, so there is no need to lay out more.
const MAX_CHARS: usize = 200;

/// Who sent the latest message of a room, as far as the room list needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LatestMessageSender<'a> {
    /// Our own user.
    Own,
    /// The other person in a direct chat, whose name is already the name of
    /// the room.
    Direct(&'a str),
    /// Someone in a group.
    Other(&'a str),
}

/// The latest message of a room, as shown in the room list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LatestMessage {
    /// The text to show, on a single line.
    pub(super) text: String,
    /// When it was sent, in milliseconds since the Unix Epoch, or `0` if that
    /// is not known.
    pub(super) timestamp: u64,
    /// Whether this is a message of ours that could not be sent.
    pub(super) has_failed: bool,
}

/// The single line of text that stands for the given content.
///
/// `relayed_name` is the name that a bridge put in front of the text.
///
/// Returns `None` if the content has nothing to show.
pub(super) fn latest_message_text(
    content: &TimelineItemContent,
    sender: LatestMessageSender<'_>,
    relayed_name: Option<&str>,
) -> Option<String> {
    let text = match content {
        TimelineItemContent::MsgLike(msg_like) => match &msg_like.kind {
            MsgLikeKind::Message(message) => {
                if let MessageType::Emote(emote) = message.msgtype() {
                    return emote_text(&emote.body, emote.formatted.as_ref(), sender);
                }
                message_text(message.msgtype(), relayed_name)?
            }
            MsgLikeKind::Sticker(_) => gettext("Sticker"),
            MsgLikeKind::Poll(poll) => {
                with_detail(&gettext("Poll"), Some(&poll.results().question))
            }
            MsgLikeKind::LiveLocation(_) => gettext("Live location"),
            MsgLikeKind::Redacted | MsgLikeKind::UnableToDecrypt(_) | MsgLikeKind::Other(_) => {
                return None;
            }
        },
        TimelineItemContent::CallInvite | TimelineItemContent::RtcNotification { .. } => {
            gettext("Call")
        }
        // The SDK only offers these for our own user, or for someone who asks to
        // join a room that we can let them in.
        TimelineItemContent::MembershipChange(membership) => {
            return match (membership.change()?, sender) {
                (MembershipChange::Knocked, LatestMessageSender::Other(name)) => {
                    // Translators: Do NOT translate the content between '{' and '}', this
                    // is a variable name.
                    Some(gettext_f("{user} asks to join", &[("user", name)]))
                }
                (
                    MembershipChange::Joined
                    | MembershipChange::InvitationAccepted
                    | MembershipChange::KnockAccepted,
                    _,
                ) => Some(gettext("You joined this room")),
                _ => None,
            };
        }
        _ => return None,
    };

    Some(match sender {
        // Translators: Do NOT translate the content between '{' and '}', this is a variable
        // name. This is the latest message of a room in the room list, sent by our own user.
        LatestMessageSender::Own => gettext_f("You: {message}", &[("message", &text)]),
        LatestMessageSender::Direct(_) => text,
        LatestMessageSender::Other(name) => {
            gettext_f("{user}: {message}", &[("user", name), ("message", &text)])
        }
    })
}

/// The text of a message that is not an emote, without its sender.
fn message_text(msgtype: &MessageType, relayed_name: Option<&str>) -> Option<String> {
    let text = match msgtype {
        MessageType::Text(content) => {
            body_text(&content.body, content.formatted.as_ref(), relayed_name)?
        }
        MessageType::Notice(content) => {
            body_text(&content.body, content.formatted.as_ref(), relayed_name)?
        }
        MessageType::ServerNotice(content) => single_line(&content.body)?,
        MessageType::Image(content) => with_detail(&gettext("Image"), content.caption()),
        MessageType::Video(content) => with_detail(&gettext("Video"), content.caption()),
        MessageType::Audio(content) => {
            if content.voice.is_some() {
                gettext("Voice message")
            } else {
                with_detail(&gettext("Audio"), Some(content.filename()))
            }
        }
        MessageType::File(content) => with_detail(&gettext("File"), Some(content.filename())),
        MessageType::Location(_) => gettext("Location"),
        MessageType::VerificationRequest(_) => return None,
        msgtype => single_line(msgtype.body())?,
    };

    Some(text)
}

/// The text of an emote, which starts with the name of its sender.
fn emote_text(
    body: &str,
    formatted: Option<&FormattedBody>,
    sender: LatestMessageSender<'_>,
) -> Option<String> {
    let text = body_text(body, formatted, None)?;

    Some(match sender {
        LatestMessageSender::Own => gettext_f("You: {message}", &[("message", &text)]),
        LatestMessageSender::Direct(name) | LatestMessageSender::Other(name) => {
            format!("{name} {text}")
        }
    })
}

/// The text of a message body.
fn body_text(
    body: &str,
    formatted: Option<&FormattedBody>,
    relayed_name: Option<&str>,
) -> Option<String> {
    // The plain text gives spoilers away.
    if formatted.is_some_and(|formatted| formatted.body.contains("data-mx-spoiler")) {
        return Some(gettext("Message with a spoiler"));
    }

    let body = relayed_name
        .and_then(|name| body.strip_prefix(name))
        .and_then(|body| body.strip_prefix(": "))
        .unwrap_or(body);
    single_line(body)
}

/// Add a detail to the name of a kind of message, if there is one.
fn with_detail(kind: &str, detail: Option<&str>) -> String {
    match detail.and_then(single_line) {
        // Translators: Do NOT translate the content between '{' and '}', these are variable
        // names. For example "Image: At the beach" or "Poll: Where do we meet?".
        Some(detail) => gettext_f("{kind}: {detail}", &[("kind", kind), ("detail", &detail)]),
        None => kind.to_owned(),
    }
}

/// The start of the given text on a single line.
///
/// Returns `None` if there is nothing to see in it.
fn single_line(text: &str) -> Option<String> {
    // Whitespace is collapsed, so read more than what is kept, but not all of a
    // message that can be 64 KiB.
    let start = text.chars().take(MAX_CHARS * 4).collect::<String>();
    let line = start
        .replace('\0', "")
        .collapse_whitespaces(true, true)
        .chars()
        .take(MAX_CHARS)
        .collect::<String>();

    (!line.is_empty()).then_some(line)
}

#[cfg(test)]
mod tests {
    use ruma::events::room::message::{
        AudioMessageEventContent, FileMessageEventContent, ImageMessageEventContent,
        TextMessageEventContent,
    };

    use super::*;

    #[test]
    fn text_is_on_one_line() {
        let msgtype = MessageType::Text(TextMessageEventContent::plain("  One\n\n two\tthree\n"));
        assert_eq!(message_text(&msgtype, None).unwrap(), "One two three");

        let msgtype = MessageType::Text(TextMessageEventContent::plain(" \n "));
        assert_eq!(message_text(&msgtype, None), None);
    }

    #[test]
    fn long_text_is_cut() {
        let msgtype = MessageType::Text(TextMessageEventContent::plain("é".repeat(5000)));
        let text = message_text(&msgtype, None).unwrap();
        assert_eq!(text.chars().count(), MAX_CHARS);
    }

    #[test]
    fn relayed_name_is_not_repeated() {
        let msgtype = MessageType::Text(TextMessageEventContent::plain("Alice: Hello"));
        assert_eq!(message_text(&msgtype, Some("Alice")).unwrap(), "Hello");
        // Only when the bridge says that it is there.
        assert_eq!(message_text(&msgtype, None).unwrap(), "Alice: Hello");
    }

    #[test]
    fn spoiler_is_not_given_away() {
        let msgtype = MessageType::Text(TextMessageEventContent::html(
            "The butler did it",
            "The <span data-mx-spoiler>butler</span> did it",
        ));
        assert!(!message_text(&msgtype, None).unwrap().contains("butler"));
    }

    #[test]
    fn media_shows_its_kind() {
        let uri = ruma::owned_mxc_uri!("mxc://example.org/abc");

        let mut image = ImageMessageEventContent::plain("IMG_1.jpg".to_owned(), uri.clone());
        assert_eq!(
            message_text(&MessageType::Image(image.clone()), None).unwrap(),
            "Image"
        );
        image.filename = Some("IMG_1.jpg".to_owned());
        image.body = "At the beach".to_owned();
        assert_eq!(
            message_text(&MessageType::Image(image), None).unwrap(),
            "Image: At the beach"
        );

        let file = FileMessageEventContent::plain("budget.ods".to_owned(), uri.clone());
        assert_eq!(
            message_text(&MessageType::File(file), None).unwrap(),
            "File: budget.ods"
        );

        let audio = AudioMessageEventContent::plain("song.ogg".to_owned(), uri);
        assert_eq!(
            message_text(&MessageType::Audio(audio), None).unwrap(),
            "Audio: song.ogg"
        );
    }

    #[test]
    fn emote_starts_with_the_sender() {
        let text = |sender| emote_text("waves", None, sender).unwrap();
        assert_eq!(text(LatestMessageSender::Direct("Alice")), "Alice waves");
        assert_eq!(text(LatestMessageSender::Other("Alice")), "Alice waves");
    }
}
