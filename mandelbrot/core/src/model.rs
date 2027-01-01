//! The plain data a front end draws.

use crate::Rich;

/// A joined room, as a room list shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomSummary {
    /// The Matrix room ID.
    pub id: String,
    /// The computed display name.
    pub name: String,
    /// Whether it is a direct chat.
    pub is_direct: bool,
    /// Whether it is tagged `m.favourite` and not low priority: a pinned
    /// chat.
    pub is_favourite: bool,
    /// The network a bridged room is on.
    pub network: Option<Network>,
    /// Whether people are in a call there.
    pub in_call: bool,
    /// Whether it is encrypted.
    pub is_encrypted: bool,
    /// Messages that notify, as the server counts them.
    pub unread: u64,
    /// Of those, the ones that mention us.
    pub mentions: u64,
    /// When something last happened, in milliseconds since the Unix epoch.
    pub last_activity: u64,
    /// The room's picture, to be looked up in [`Event::Avatar`](crate::Event).
    pub avatar: Option<String>,
}

/// Where a bridged room's other side is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Network {
    pub name: String,
    /// Its mark, to be looked up in [`Event::Avatar`](crate::Event).
    pub icon: Option<String>,
}

/// The replies hanging off a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadInfo {
    pub replies: u64,
    /// The newest reply in a few words, once it is known.
    pub latest: String,
}

/// What a timeline entry says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    /// A text, notice or emote message.
    Text(Rich),
    /// A picture or other file.
    Media(Media),
    /// Something this front end can't draw yet, described in words.
    Placeholder(String),
    /// A deleted message.
    Redacted,
    /// An encrypted message this device has no key for.
    UnableToDecrypt,
}

impl Body {
    /// The message in a few words, for quoting it or announcing it.
    pub fn summary(&self) -> String {
        match self {
            Self::Text(text) => text.text(),
            Self::Media(media) => match &media.caption {
                Some(caption) => caption.text(),
                None => media.name.clone(),
            },
            Self::Placeholder(what) => what.clone(),
            Self::Redacted => "A removed message".into(),
            Self::UnableToDecrypt => "A message that can’t be read".into(),
        }
    }
}

/// What kind of file a message carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
    Audio,
    File,
}

/// A file a message carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Media {
    pub kind: MediaKind,
    pub name: String,
    pub caption: Option<Rich>,
    /// In bytes, if the sender said.
    pub size: Option<u64>,
}

/// The message another one replies to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quote {
    /// Empty while the message isn't loaded.
    pub sender_name: String,
    pub text: String,
}

/// One emoji (or short text) people reacted with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reaction {
    pub key: String,
    pub count: usize,
    /// Whether we are among them.
    pub own: bool,
}

/// How far one of our own messages has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// The server has it.
    Sent,
    /// Still on its way.
    Sending,
    /// The server didn't take it.
    Failed,
}

/// A message in a timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// Stable for as long as the timeline is open, for keying widgets.
    pub key: String,
    /// Its Matrix event ID, once the server has it. A thread is named after
    /// that of its first message.
    pub event_id: Option<String>,
    /// For the first message of a thread.
    pub thread: Option<ThreadInfo>,
    /// The sender's Matrix ID.
    pub sender: String,
    /// The sender's display name, or their ID without one.
    pub sender_name: String,
    /// Whether we sent it.
    pub own: bool,
    /// What it says.
    pub body: Body,
    /// The text as typed (Markdown from most clients), to edit it.
    pub source: String,
    /// Whether it has been edited.
    pub edited: bool,
    /// When it was sent, in milliseconds since the Unix epoch.
    pub timestamp: u64,
    /// For our own messages.
    pub delivery: Delivery,
    /// The sender's picture, to be looked up in
    /// [`Event::Avatar`](crate::Event).
    pub sender_avatar: Option<String>,
    pub reply: Option<Quote>,
    pub reactions: Vec<Reaction>,
    /// Who has read up to here, by name, apart from us and the sender.
    pub read_by: Vec<String>,
    /// Whether this is the first message we haven't read.
    pub first_unread: bool,
    pub can_reply: bool,
    /// Ours, and can still be changed.
    pub editable: bool,
}

/// Orders rooms as the list shows them: the latest activity first, and by name
/// among rooms that are equally recent.
pub fn sort_rooms(rooms: &mut [RoomSummary]) {
    rooms.sort_by(|a, b| {
        b.last_activity
            .cmp(&a.last_activity)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// The rooms whose name contains `query`, whatever its case.
pub fn filter_rooms<'a>(
    rooms: &'a [RoomSummary],
    query: &str,
) -> impl Iterator<Item = &'a RoomSummary> {
    let query = query.trim().to_lowercase();
    rooms
        .iter()
        .filter(move |room| query.is_empty() || room.name.to_lowercase().contains(&query))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(id: &str, name: &str, last_activity: u64) -> RoomSummary {
        RoomSummary {
            id: id.into(),
            name: name.into(),
            last_activity,
            ..Default::default()
        }
    }

    #[test]
    fn latest_rooms_come_first_then_by_name() {
        let mut rooms = [
            room("!a", "zebra", 1),
            room("!b", "Apple", 1),
            room("!c", "old", 0),
            room("!d", "new", 9),
        ];
        sort_rooms(&mut rooms);
        let order: Vec<_> = rooms.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(order, ["!d", "!b", "!a", "!c"]);
    }

    #[test]
    fn filtering_ignores_case_and_surrounding_space() {
        let rooms = [room("!a", "Sourdough Club", 0), room("!b", "Allotment", 0)];
        let names: Vec<_> = filter_rooms(&rooms, " dough ").map(|r| &r.name).collect();
        assert_eq!(names, ["Sourdough Club"]);
        assert_eq!(filter_rooms(&rooms, "").count(), 2);
    }
}
