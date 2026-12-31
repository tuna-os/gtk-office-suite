//! The plain data a front end draws.

/// A joined room, as a room list shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomSummary {
    /// The Matrix room ID.
    pub id: String,
    /// The computed display name.
    pub name: String,
    /// Whether it is a direct chat.
    pub is_direct: bool,
    /// Whether it is tagged `m.favourite`: a pinned chat.
    pub is_favourite: bool,
    /// Whether it is encrypted.
    pub is_encrypted: bool,
    /// Messages that notify, as the server counts them.
    pub unread: u64,
    /// Of those, the ones that mention us.
    pub mentions: u64,
    /// When something last happened, in milliseconds since the Unix epoch.
    pub last_activity: u64,
}

/// What a timeline entry says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    /// A text, notice or emote message.
    Text(String),
    /// Something this front end can't draw yet, described in words.
    Placeholder(String),
    /// A deleted message.
    Redacted,
    /// An encrypted message this device has no key for.
    UnableToDecrypt,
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
    /// The sender's Matrix ID.
    pub sender: String,
    /// The sender's display name, or their ID without one.
    pub sender_name: String,
    /// Whether we sent it.
    pub own: bool,
    /// What it says.
    pub body: Body,
    /// Whether it has been edited.
    pub edited: bool,
    /// When it was sent, in milliseconds since the Unix epoch.
    pub timestamp: u64,
    /// For our own messages.
    pub delivery: Delivery,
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
