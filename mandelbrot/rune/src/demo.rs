//! An invented account, for tests and for `--scene`.

use mandelbrot_core::{
    Body, Delivery, Event, Media, MediaKind, Message, Quote, Reaction, Rich, RoomSummary,
    SessionState, ThreadInfo,
};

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
        event_id: Some(format!("$event-{key}")),
        thread: None,
        sender: sender.into(),
        sender_name: sender.into(),
        own,
        body: Body::Text(Rich::plain(body)),
        source: body.into(),
        edited: false,
        timestamp: 1_790_000_000_000 + minute * 60_000,
        delivery: Delivery::Sent,
        sender_avatar: None,
        reply: None,
        reactions: Vec::new(),
        read_by: Vec::new(),
        first_unread: false,
        can_reply: true,
        editable: own,
    };
    let mut messages = vec![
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
    ];
    messages[1].event_id = Some("$party".into());
    messages[1].thread = Some(ThreadInfo {
        replies: 3,
        latest: "I can do the morning".into(),
    });
    messages[1].reactions = vec![
        Reaction {
            key: "👍".into(),
            count: 2,
            own: true,
        },
        Reaction {
            key: "🎉".into(),
            count: 1,
            own: false,
        },
    ];
    messages[2].reply = Some(Quote {
        sender_name: "Juniper Vale".into(),
        text: "Work party on Saturday at ten?".into(),
    });
    messages[2].read_by = vec!["Juniper Vale".into()];
    let formatted = Rich::html(
        "<p>Bring <b>gloves</b>, <i>the big flask</i> and <s>sandals</s>:</p>\
         <ul><li>the <code>north</code> gate</li></ul>\
         <blockquote>It will be cold</blockquote>\
         <pre><code>tide at 10:40</code></pre>\
         <p>https://example.org/tides</p>",
    );
    messages[3].source = formatted.text();
    messages[3].body = Body::Text(formatted);
    messages[3].first_unread = true;
    let mut file = message("5", "Rowan Ash", "", 31, false);
    file.body = Body::Media(Media {
        kind: MediaKind::File,
        name: "planting-plan.pdf".into(),
        caption: None,
        size: Some(248_000),
    });
    messages.push(file);
    Event::Timeline {
        room_id: ROOM.into(),
        thread: None,
        messages,
    }
}
