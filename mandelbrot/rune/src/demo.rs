//! An invented account, for tests and for `--scene`.

use mandelbrot_core::{Body, Delivery, Event, Message, RoomSummary, SessionState};

pub const ROOM: &str = "!allotment:example.org";

pub fn logged_in() -> Vec<Event> {
    let room = |id: &str, name: &str, unread, mentions, is_favourite| RoomSummary {
        id: id.into(),
        name: name.into(),
        unread,
        mentions,
        is_favourite,
        ..Default::default()
    };
    vec![
        Event::Session(SessionState::LoggedIn {
            user_id: "@wren:example.org".into(),
        }),
        Event::Rooms(vec![
            room(ROOM, "Allotment Committee", 0, 0, false),
            room("!juniper:example.org", "Juniper Vale", 2, 0, true),
            room("!bread:example.org", "Sourdough Club", 14, 1, false),
            room("!tide:example.org", "Tide Tables", 0, 0, false),
        ]),
    ]
}

pub fn timeline() -> Event {
    let message = |key: &str, sender: &str, body: &str, minute: u64, own| Message {
        key: key.into(),
        sender: sender.into(),
        sender_name: sender.into(),
        own,
        body: Body::Text(body.into()),
        edited: false,
        timestamp: 1_790_000_000_000 + minute * 60_000,
        delivery: Delivery::Sent,
    };
    Event::Timeline {
        room_id: ROOM.into(),
        messages: vec![
            message(
                "1",
                "Juniper Vale",
                "The water butts are full again.",
                0,
                false,
            ),
            message(
                "2",
                "Juniper Vale",
                "Work party on Saturday at ten?",
                1,
                false,
            ),
            message("3", "Wren Alder", "Yes. I'll bring the shears.", 7, true),
            message(
                "4",
                "Rowan Ash",
                "Bring the big flask, it will be cold.",
                30,
                false,
            ),
        ],
    }
}
