//! The open room's messages, in a list that only builds the rows in sight.

use adw::{Build, prelude::*, rune};
use jiff::{Timestamp, tz::TimeZone};
use mandelbrot_core::{Body, Delivery, Message};

use crate::app::Mandelbrot;

/// Older messages are asked for when fewer than this many are above.
const NEAR: usize = 10;

/// A new sender heading is shown after this long, even from the same person.
const GROUP_MILLISECONDS: u64 = 5 * 60 * 1000;

/// The list for a room. Its key names the room, so each one opens at its
/// newest message.
pub fn list(app: &Mandelbrot, room_id: &str) -> ListView<Mandelbrot> {
    ListView::new(
        format!("timeline-{room_id}"),
        app.messages.len(),
        |app: &Mandelbrot, i| app.messages[i].key.as_str().into(),
        |app: &Mandelbrot, row| Row::new(&app.messages, row.index, &app.time_zone),
    )
    .label("Messages")
    .estimated_row_height(44.0)
    .revision(app.revision)
    .stick_to_bottom()
    .on_visible(|app: &mut Mandelbrot, rows| {
        app.near_start = rows.start < NEAR;
        if app.near_start {
            app.load_older();
        }
    })
}

/// One message, with what it needs to know about the one before it.
struct Row {
    message: Message,
    when: jiff::Zoned,
    new_day: bool,
    heading: bool,
}

impl Row {
    fn new(messages: &[Message], i: usize, time_zone: &TimeZone) -> Self {
        let message = messages[i].clone();
        let when = zoned(message.timestamp, time_zone);
        let previous = i.checked_sub(1).map(|i| &messages[i]);
        let new_day = previous.is_none_or(|p| zoned(p.timestamp, time_zone).date() != when.date());
        let heading = new_day
            || previous.is_none_or(|p| {
                p.sender != message.sender
                    || message.timestamp.saturating_sub(p.timestamp) > GROUP_MILLISECONDS
            });
        Self {
            message,
            when,
            new_day,
            heading,
        }
    }
}

impl Widget<Mandelbrot> for Row {
    fn build(self: Box<Self>, b: &mut Build<'_, Mandelbrot>) -> rune::El {
        let s = b.style;
        let Self {
            message,
            when,
            new_day,
            heading,
        } = *self;

        let mut body = rune::col().grow(1.0).shrink().min_w(0.0);
        if heading {
            let name = rune::text(message.sender_name.clone())
                .font(s.heading())
                .truncate();
            let time = rune::text(when.strftime("%H:%M").to_string())
                .font(s.smaller())
                .color(s.dimmed());
            body = body.child(rune::row().gap(8.0).items_center().child(name).child(time));
        }
        let (text, dimmed) = match message.body {
            Body::Text(text) => (text, false),
            Body::Placeholder(what) => (what, true),
            Body::Redacted => ("This message was removed".to_owned(), true),
            Body::UnableToDecrypt => ("Unable to decrypt this message".to_owned(), true),
        };
        let text = rune::text(text).font(s.body()).wrap();
        body = body.child(if dimmed { text.color(s.dimmed()) } else { text });
        let note = match message.delivery {
            Delivery::Failed => Some(("Not sent", s.destructive)),
            Delivery::Sending => Some(("Sending…", s.dimmed())),
            Delivery::Sent => message.edited.then(|| ("Edited", s.dimmed())),
        };
        if let Some((note, color)) = note {
            body = body.child(rune::text(note).font(s.smaller()).color(color));
        }

        let mut row = rune::row().w_full().items_start().gap(10.0);
        row = if heading {
            let avatar = Box::new(Avatar::new(36.0, message.sender_name));
            row.child(Widget::<Mandelbrot>::build(avatar, b))
        } else {
            row.child(rune::el().w(36.0))
        };
        let mut row = row.child(body);
        if heading {
            row = row.pt(4.0);
        }

        let mut entry = rune::col().w_full();
        if new_day {
            let day = rune::text(when.strftime("%A %-d %B").to_string())
                .font(s.smaller())
                .color(s.dimmed());
            entry = entry.child(rune::row().w_full().justify_center().pt(6.0).child(day));
        }
        entry.child(row)
    }
}

fn zoned(milliseconds: u64, time_zone: &TimeZone) -> jiff::Zoned {
    i64::try_from(milliseconds)
        .ok()
        .and_then(|ms| Timestamp::from_millisecond(ms).ok())
        .unwrap_or_default()
        .to_zoned(time_zone.clone())
}
