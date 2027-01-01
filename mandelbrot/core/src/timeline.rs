//! A room's timeline: what each message says, and what can be done to it.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use futures_util::StreamExt;
use matrix_sdk::{
    room::edit::EditedContent,
    ruma::{
        OwnedEventId, UserId,
        events::room::{
            ImageInfo,
            message::{
                FormattedBody, MessageFormat, MessageType, RoomMessageEventContentWithoutRelation,
            },
        },
    },
};
use matrix_sdk_ui::{
    eyeball_im::Vector,
    timeline::{
        EventSendState, EventTimelineItem, MsgLikeKind, Timeline, TimelineDetails, TimelineItem,
        TimelineItemContent, TimelineItemKind, VirtualTimelineItem,
    },
};

use crate::{
    Body, Delivery, Event, Media, MediaKind, Message, Quote, Reaction, Rich, ThreadInfo,
    engine::{Listener, Task},
};

/// Sends the timeline now, and again after every change.
pub(crate) async fn watch(
    room_id: String,
    thread: Option<String>,
    timeline: Arc<Timeline>,
    own: String,
    listener: Listener,
) -> Task {
    let (mut items, mut diffs) = timeline.subscribe().await;
    Task::new(tokio::spawn(async move {
        // Replied-to events that have been asked for.
        let mut asked = HashSet::new();
        let mut emit = |items: &Vector<Arc<TimelineItem>>| {
            listener(Event::Timeline {
                room_id: room_id.clone(),
                thread: thread.clone(),
                messages: messages(items, &own),
            });
            for event_id in missing_quotes(items) {
                if asked.insert(event_id.clone()) {
                    let timeline = timeline.clone();
                    tokio::spawn(async move {
                        // Without it, the reply says it can't show what it answers.
                        let _ = timeline.fetch_details_for_event(&event_id).await;
                    });
                }
            }
        };
        emit(&items);
        while let Some(batch) = diffs.next().await {
            for diff in batch {
                diff.apply(&mut items);
            }
            emit(&items);
        }
    }))
}

/// The messages of a timeline. State changes and day dividers are left out.
fn messages(items: &Vector<Arc<TimelineItem>>, own: &str) -> Vec<Message> {
    // Names for receipts, from those who have written.
    let names: HashMap<&UserId, &str> = items
        .iter()
        .filter_map(|item| item.as_event())
        .filter_map(|event| Some((event.sender(), display_name(event.sender_profile())?)))
        .collect();
    let mut unread = false;
    let mut messages = Vec::new();
    for item in items {
        match item.kind() {
            TimelineItemKind::Virtual(VirtualTimelineItem::ReadMarker) => unread = true,
            TimelineItemKind::Virtual(_) => {}
            TimelineItemKind::Event(event) => {
                if let Some(mut message) = message(&item.unique_id().0, event, own, &names) {
                    message.first_unread = std::mem::take(&mut unread);
                    messages.push(message);
                }
            }
        }
    }
    messages
}

fn display_name<P: ProfileName>(profile: &TimelineDetails<P>) -> Option<&str> {
    match profile {
        TimelineDetails::Ready(profile) => profile.name(),
        _ => None,
    }
}

/// What a profile is called, whatever the SDK names its type.
trait ProfileName {
    fn name(&self) -> Option<&str>;
}

impl ProfileName for matrix_sdk_ui::timeline::Profile {
    fn name(&self) -> Option<&str> {
        self.display_name.as_deref()
    }
}

/// The part of a user ID before the server, for those with no name.
fn localpart(user: &UserId) -> String {
    user.localpart().to_owned()
}

fn message(
    key: &str,
    event: &EventTimelineItem,
    own: &str,
    names: &HashMap<&UserId, &str>,
) -> Option<Message> {
    let TimelineItemContent::MsgLike(content) = event.content() else {
        return None;
    };
    let mut edited = false;
    let mut source = String::new();
    let body = match &content.kind {
        MsgLikeKind::Message(message) => {
            edited = message.is_edited();
            source = message.body().to_owned();
            body(message.msgtype())
        }
        MsgLikeKind::Sticker(_) => Body::Placeholder("Sticker".into()),
        MsgLikeKind::Poll(_) => Body::Placeholder("Poll".into()),
        MsgLikeKind::Redacted => Body::Redacted,
        MsgLikeKind::UnableToDecrypt(_) => Body::UnableToDecrypt,
        _ => Body::Placeholder("Unsupported message".into()),
    };
    let reply = content.in_reply_to.as_ref().map(|to| match &to.event {
        TimelineDetails::Ready(replied) => Quote {
            sender_name: display_name(&replied.sender_profile)
                .map(str::to_owned)
                .unwrap_or_else(|| localpart(&replied.sender)),
            text: summary(&replied.content),
        },
        _ => Quote {
            sender_name: String::new(),
            text: "A message that isn’t loaded".into(),
        },
    });
    let reactions = event
        .reactions()
        .iter()
        .map(|(key, senders)| Reaction {
            key: key.clone(),
            count: senders.len(),
            own: senders.keys().any(|user| user == own),
        })
        .collect();
    let read_by = event
        .read_receipts()
        .keys()
        .filter(|user| *user != own && *user != event.sender())
        .map(|user| {
            names
                .get(&**user)
                .map_or_else(|| localpart(user), |name| (*name).to_owned())
        })
        .collect();
    let sender = event.sender().to_string();
    let profile = match event.sender_profile() {
        TimelineDetails::Ready(profile) => Some(profile),
        _ => None,
    };
    let sent = event.event_id().is_some();
    let thread = content.thread_summary.as_ref().map(|thread| ThreadInfo {
        replies: thread.num_replies.into(),
        latest: match &thread.latest_event {
            TimelineDetails::Ready(latest) => summary(&latest.content),
            _ => String::new(),
        },
    });
    Some(Message {
        key: key.to_owned(),
        event_id: event.event_id().map(ToString::to_string),
        thread,
        sender_name: profile
            .and_then(|p| p.display_name.clone())
            .unwrap_or_else(|| sender.clone()),
        sender_avatar: profile
            .and_then(|p| p.avatar_url.as_ref())
            .map(ToString::to_string),
        sender,
        own: event.is_own(),
        body,
        source,
        edited,
        timestamp: u64::from(event.timestamp().get()),
        delivery: match event.send_state() {
            Some(EventSendState::NotSentYet { .. }) => Delivery::Sending,
            Some(EventSendState::SendingFailed { .. }) => Delivery::Failed,
            Some(EventSendState::Sent { .. }) | None => Delivery::Sent,
        },
        reply,
        reactions,
        read_by,
        first_unread: false,
        can_reply: sent && event.can_be_replied_to(),
        editable: event.is_own() && event.is_editable(),
    })
}

fn body(message: &MessageType) -> Body {
    match message {
        MessageType::Text(t) => Body::Text(rich(&t.body, t.formatted.as_ref())),
        MessageType::Notice(t) => Body::Text(rich(&t.body, t.formatted.as_ref())),
        MessageType::Emote(t) => {
            let mut text = rich(&t.body, t.formatted.as_ref());
            if let Some(block) = text.blocks.first_mut() {
                block.text.insert_str(0, "* ");
                for mark in &mut block.marks {
                    mark.start += 2;
                    mark.end += 2;
                }
            }
            Body::Text(text)
        }
        MessageType::Image(m) => media(
            MediaKind::Image,
            m.filename(),
            m.caption(),
            m.formatted_caption(),
            m.info.as_deref().and_then(|i: &ImageInfo| i.size),
        ),
        MessageType::Video(m) => media(
            MediaKind::Video,
            m.filename(),
            m.caption(),
            m.formatted_caption(),
            m.info.as_deref().and_then(|i| i.size),
        ),
        MessageType::Audio(m) => media(
            MediaKind::Audio,
            m.filename(),
            m.caption(),
            m.formatted_caption(),
            m.info.as_deref().and_then(|i| i.size),
        ),
        MessageType::File(m) => media(
            MediaKind::File,
            m.filename(),
            m.caption(),
            m.formatted_caption(),
            m.info.as_deref().and_then(|i| i.size),
        ),
        MessageType::Location(m) => Body::Text(Rich::plain(&format!("{} {}", m.body, m.geo_uri))),
        _ => Body::Text(Rich::plain(message.body())),
    }
}

fn rich(plain: &str, formatted: Option<&FormattedBody>) -> Rich {
    match formatted {
        Some(f) if f.format == MessageFormat::Html => Rich::html(&f.body),
        _ => Rich::plain(plain),
    }
}

fn media(
    kind: MediaKind,
    name: &str,
    caption: Option<&str>,
    formatted: Option<&FormattedBody>,
    size: Option<matrix_sdk::ruma::UInt>,
) -> Body {
    Body::Media(Media {
        kind,
        name: name.to_owned(),
        caption: caption.map(|text| rich(text, formatted)),
        size: size.map(u64::from),
    })
}

/// A message in a few words, for quoting it.
fn summary(content: &TimelineItemContent) -> String {
    let TimelineItemContent::MsgLike(content) = content else {
        return "Something that isn’t a message".into();
    };
    match &content.kind {
        MsgLikeKind::Message(message) => body(message.msgtype()).summary(),
        MsgLikeKind::Sticker(_) => "Sticker".into(),
        MsgLikeKind::Poll(_) => "Poll".into(),
        MsgLikeKind::Redacted => "A removed message".into(),
        _ => "A message that can’t be read".into(),
    }
}

fn missing_quotes(items: &Vector<Arc<TimelineItem>>) -> impl Iterator<Item = OwnedEventId> {
    items.iter().filter_map(|item| {
        let TimelineItemContent::MsgLike(content) = item.as_event()?.content() else {
            return None;
        };
        let to = content.in_reply_to.as_ref()?;
        matches!(to.event, TimelineDetails::Unavailable).then(|| to.event_id.clone())
    })
}

/// The item a front end knows by `key`.
pub(crate) async fn find(timeline: &Timeline, key: &str) -> Option<Arc<TimelineItem>> {
    let items = timeline.items().await;
    items.iter().find(|item| item.unique_id().0 == key).cloned()
}

/// Sends Markdown, as a reply to the message `reply_to` if there is one.
pub(crate) async fn send(
    timeline: &Timeline,
    body: String,
    reply_to: Option<String>,
) -> Result<(), String> {
    let content = RoomMessageEventContentWithoutRelation::text_markdown(body);
    let result = match reply_to {
        None => timeline
            .send(content.with_relation(None).into())
            .await
            .map(drop),
        Some(key) => {
            let event_id = find(timeline, &key)
                .await
                .and_then(|item| item.as_event()?.event_id().map(ToOwned::to_owned))
                .ok_or("The message you replied to is gone")?;
            timeline.send_reply(content, event_id).await.map(drop)
        }
    };
    result.map_err(|error| format!("The message was not sent: {error}"))
}

/// Something done to a message that is already there.
pub(crate) enum Action {
    Edit(String),
    React(String),
    Delete,
}

pub(crate) async fn act(timeline: &Timeline, key: &str, action: Action) -> Result<(), String> {
    let item = find(timeline, key).await;
    let Some(id) = item.and_then(|item| Some(item.as_event()?.identifier())) else {
        return Err("That message is gone".into());
    };
    match action {
        Action::Edit(body) => {
            let content = RoomMessageEventContentWithoutRelation::text_markdown(body);
            timeline
                .edit(&id, EditedContent::RoomMessage(content))
                .await
                .map_err(|error| format!("The message was not edited: {error}"))
        }
        Action::React(reaction) => timeline
            .toggle_reaction(&id, &reaction)
            .await
            .map(drop)
            .map_err(|error| format!("The reaction was not sent: {error}")),
        Action::Delete => timeline
            .redact(&id, None)
            .await
            .map_err(|error| format!("The message was not deleted: {error}")),
    }
}
