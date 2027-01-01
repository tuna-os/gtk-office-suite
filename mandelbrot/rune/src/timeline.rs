//! The open room's messages, in a list that only builds the rows in sight.

use std::path::PathBuf;

use adw::{Build, Shell, prelude::*, rune};
use jiff::{Timestamp, tz::TimeZone};
use mandelbrot_core::{
    Block, BlockKind, Body, Command, Delivery, MarkStyle, Media, MediaKind, Message, Rich,
};

use crate::app::{Mandelbrot, Picture};

/// A new sender heading is shown after this long, even from the same person.
const GROUP_MILLISECONDS: u64 = 5 * 60 * 1000;
/// Older messages are asked for when fewer than this many are above.
const NEAR: usize = 10;
/// The reactions offered in a message's menu.
const REACTIONS: [&str; 5] = ["👍", "❤️", "😂", "🎉", "👀"];
/// The most a picture takes in a row, in points.
const PICTURE: (f32, f32) = (360.0, 280.0);

/// The list for a room. Its key names the room, so each one opens at its
/// newest message.
pub fn list(app: &Mandelbrot, room_id: &str) -> ListView<Mandelbrot> {
    ListView::new(
        format!(
            "timeline-{room_id}{}",
            app.thread.as_deref().unwrap_or_default()
        ),
        app.messages.len(),
        |app: &Mandelbrot, i| app.messages[i].key.as_str().into(),
        |app: &Mandelbrot, row| Row::new(app, row.index),
    )
    .label("Messages")
    .estimated_row_height(44.0)
    .revision(app.revision)
    .stick_to_bottom()
    .on_visible(|app: &mut Mandelbrot, rows| {
        app.fetch_pictures(rows.clone());
        app.near_start = rows.start < NEAR;
        if app.near_start {
            app.load_older();
        }
    })
    .on_at_bottom(Mandelbrot::at_bottom)
    .context_menu(menu)
}

/// What can be done with the message whose key is `key`.
fn menu(app: &Mandelbrot, key: &str) -> Menu<Mandelbrot> {
    let mut menu = Menu::new();
    let Some(message) = app.messages.iter().find(|m| m.key == key) else {
        return menu;
    };
    if message.can_reply {
        let key = message.key.clone();
        menu = menu.item("Reply", move |app: &mut Mandelbrot, ev| {
            app.reply_to(&key);
            ev.tx.focus("composer-entry", true);
        });
    }
    if app.thread.is_none()
        && message.can_reply
        && let Some(root) = message.event_id.clone()
    {
        menu = menu.item("Reply in Thread", move |app: &mut Mandelbrot, ev| {
            app.open_thread(root.clone());
            ev.tx.focus("composer-entry", true);
        });
    }
    if message.delivery == Delivery::Sent && message.body != Body::Redacted {
        for reaction in REACTIONS {
            let key = message.key.clone();
            menu = menu.item(
                format!("React {reaction}"),
                move |app: &mut Mandelbrot, _| {
                    app.react(&key, reaction);
                },
            );
        }
        menu = menu.section();
    }
    if !message.source.is_empty() {
        let text = message.body.summary();
        menu = menu.item("Copy Text", move |_: &mut Mandelbrot, ev| {
            ev.tx.copy(text.clone());
        });
    }
    if let Body::Media(_) = message.body {
        let key = message.key.clone();
        menu = menu.item("Save File…", move |_: &mut Mandelbrot, ev| {
            save(ev, key.clone());
        });
    }
    if message.editable && matches!(message.body, Body::Text(_)) {
        let key = message.key.clone();
        menu = menu.item("Edit", move |app: &mut Mandelbrot, ev| {
            app.edit(&key);
            ev.tx.focus("composer-entry", true);
        });
    }
    if message.own && message.body != Body::Redacted {
        let key = message.key.clone();
        menu = menu.item("Delete…", move |app: &mut Mandelbrot, _| {
            app.deleting = Some(key.clone());
        });
    }
    menu
}

/// Asks where to put a message's file.
fn save(ev: &mut Event<'_>, key: String) {
    ev.open_folder(
        "Save File",
        move |app: &mut Mandelbrot, folder: PathBuf, _| {
            if let Some(room_id) = app.open.clone() {
                app.command(Command::SaveFile {
                    room_id,
                    key: key.clone(),
                    folder,
                });
            }
        },
    );
}

/// One message, with what it needs to know about the one before it.
struct Row {
    message: Message,
    when: jiff::Zoned,
    new_day: bool,
    heading: bool,
    avatar: Option<PathBuf>,
    picture: Option<Picture>,
}

impl Row {
    fn new(app: &Mandelbrot, i: usize) -> Self {
        let message = app.messages[i].clone();
        let time_zone = &app.time_zone;
        let when = zoned(message.timestamp, time_zone);
        let previous = i.checked_sub(1).map(|i| &app.messages[i]);
        let new_day = previous.is_none_or(|p| zoned(p.timestamp, time_zone).date() != when.date());
        let heading = new_day
            || message.first_unread
            || message.reply.is_some()
            || previous.is_none_or(|p| {
                p.sender != message.sender
                    || message.timestamp.saturating_sub(p.timestamp) > GROUP_MILLISECONDS
            });
        let avatar = message
            .sender_avatar
            .as_ref()
            .and_then(|uri| app.avatars.get(uri).cloned());
        let picture = app.pictures.get(&message.key).cloned().flatten();
        Self {
            message,
            when,
            new_day,
            heading,
            avatar,
            picture,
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
            avatar,
            picture,
        } = *self;
        let small = |text: String| rune::text(text).font(s.smaller()).color(s.dimmed());

        let mut body = rune::col().grow(1.0).shrink().min_w(0.0).gap(2.0);
        if heading {
            let name = rune::text(message.sender_name.clone())
                .font(s.heading())
                .truncate();
            let time = small(when.strftime("%H:%M").to_string());
            body = body.child(rune::row().gap(8.0).items_center().child(name).child(time));
        }
        if let Some(quote) = &message.reply {
            let mut words = rune::col().grow(1.0).shrink().min_w(0.0);
            if !quote.sender_name.is_empty() {
                words = words.child(
                    rune::text(quote.sender_name.clone())
                        .font(s.smaller())
                        .truncate(),
                );
            }
            let first_line = quote.text.lines().next().unwrap_or_default();
            words = words.child(small(first_line.to_owned()).truncate());
            body = body.child(bar(s.accent_bg, words));
        }
        body = match &message.body {
            Body::Text(text) => rich(b, body, text),
            Body::Media(media) => attachment(b, body, &message.key, media, picture),
            Body::Placeholder(what) => body.child(dimmed(b, what)),
            Body::Redacted => body.child(dimmed(b, "This message was removed")),
            Body::UnableToDecrypt => body.child(dimmed(b, "Unable to decrypt this message")),
        };
        let note = match message.delivery {
            Delivery::Failed => Some(("Not sent", s.destructive)),
            Delivery::Sending => Some(("Sending…", s.dimmed())),
            Delivery::Sent => message.edited.then(|| ("Edited", s.dimmed())),
        };
        if let Some((note, color)) = note {
            body = body.child(rune::text(note).font(s.smaller()).color(color));
        }
        if !message.reactions.is_empty() && message.body != Body::Redacted {
            let mut reactions = rune::row().gap(6.0).py(2.0);
            for reaction in &message.reactions {
                let (key, emoji) = (message.key.clone(), reaction.key.clone());
                let label = format!("{} {}", reaction.key, reaction.count);
                let mut button = Button::new(format!("reaction-{key}-{emoji}"), label)
                    .on_press(move |app: &mut Mandelbrot, _| app.react(&key, &emoji));
                if reaction.own {
                    button = button.style(ButtonStyle::Suggested);
                }
                reactions = reactions.child(Widget::build(Box::new(button), b));
            }
            body = body.child(reactions);
        }
        if let (Some(thread), Some(root)) = (&message.thread, message.event_id.clone()) {
            let replies = match thread.replies {
                1 => "1 reply".to_owned(),
                n => format!("{n} replies"),
            };
            let label = match thread.latest.lines().next() {
                Some(latest) if !latest.is_empty() => format!("{replies} · {latest}"),
                _ => replies,
            };
            let button = Button::new(format!("thread-{}", message.key), label)
                .on_press(move |app: &mut Mandelbrot, _| app.open_thread(root.clone()));
            body = body.child(
                rune::row()
                    .py(2.0)
                    .child(Widget::build(Box::new(button), b).max_w(360.0)),
            );
        }
        if !message.read_by.is_empty() {
            let readers = format!("Read by {}", message.read_by.join(", "));
            body = body.child(rune::row().w_full().justify_end().child(small(readers)));
        }

        let mut row = rune::row().w_full().items_start().gap(10.0);
        row = if heading {
            let mut picture = Avatar::new(36.0, message.sender_name);
            if let Some(file) = avatar {
                picture = picture.image(file);
            }
            row.child(Widget::<Mandelbrot>::build(Box::new(picture), b))
        } else {
            row.child(rune::el().w(36.0))
        };
        let mut row = row.child(body);
        if heading {
            row = row.pt(4.0);
        }

        let mut entry = rune::col().w_full();
        if new_day {
            let day = small(when.strftime("%A %-d %B").to_string());
            entry = entry.child(rune::row().w_full().justify_center().pt(6.0).child(day));
        }
        if message.first_unread {
            let new = rune::text("New messages")
                .font(s.smaller())
                .color(s.accent_bg);
            entry = entry.child(rune::row().w_full().justify_center().pt(4.0).child(new));
        }
        entry.child(row)
    }
}

/// `content` with a coloured bar before it, as a quote has.
fn bar(color: rune::Color, content: rune::El) -> rune::El {
    rune::row()
        .w_full()
        .gap(8.0)
        .child(rune::el().w(3.0).self_stretch().radius(1.5).fill(color))
        .child(content)
}

fn dimmed(b: &Build<'_, Mandelbrot>, text: &str) -> rune::El {
    rune::text(text.to_owned())
        .font(b.style.body())
        .color(b.style.dimmed())
        .wrap()
}

fn rich(b: &Build<'_, Mandelbrot>, body: rune::El, text: &Rich) -> rune::El {
    text.blocks
        .iter()
        .fold(body, |body, block| body.child(paragraph(b, block)))
}

fn paragraph(b: &Build<'_, Mandelbrot>, block: &Block) -> rune::El {
    let s = b.style;
    let mut spans = Vec::new();
    let mut links = Vec::new();
    let mut strikes = Vec::new();
    if block.kind == BlockKind::Code {
        let mut code = rune::Span::new(0, block.text.len());
        code.mono = true;
        spans.push(code);
    }
    for mark in &block.marks {
        let mut span = rune::Span::new(mark.start, mark.end);
        match &mark.style {
            MarkStyle::Bold => span = span.bold(),
            MarkStyle::Italic => span.italic = true,
            MarkStyle::Code => {
                span.mono = true;
                span.bg = Some(s.tint(0.08));
            }
            MarkStyle::Underline => span.underline = Some(s.fg),
            MarkStyle::Strike => {
                strikes.push((mark.start, mark.end));
                continue;
            }
            MarkStyle::Link(address) => {
                span.color = Some(s.accent_bg);
                span.underline = Some(s.accent_bg);
                links.push(rune::Link::new(mark.start..mark.end, address.clone()));
            }
        }
        spans.push(span);
    }
    let font = match block.kind {
        BlockKind::Heading => s.heading(),
        _ => s.body(),
    };
    let mut text = rune::rich(block.text.clone(), spans).font(font).wrap();
    for (start, end) in strikes {
        text = text.strike(start, end, None);
    }
    if !links.is_empty() {
        text = links.into_iter().fold(text, rune::El::link).on_link(
            |_: &mut Shell<Mandelbrot>, address, tx| {
                // Only web, mail and Matrix addresses are made into links.
                let _ = tx.open_url(address);
            },
        );
    }
    match block.kind {
        BlockKind::Quote => bar(s.tint(0.2), text.color(s.dimmed()).grow(1.0).shrink()),
        BlockKind::Code => rune::col()
            .w_full()
            .px(10.0)
            .py(6.0)
            .radius(6.0)
            .fill(s.tint(0.08))
            .child(text),
        BlockKind::Paragraph | BlockKind::Heading => text,
    }
}

/// A picture, or a file's name with a button to save it.
fn attachment(
    b: &mut Build<'_, Mandelbrot>,
    mut body: rune::El,
    key: &str,
    media: &Media,
    picture: Option<Picture>,
) -> rune::El {
    let s = b.style;
    if let Some(picture) = picture {
        let (width, height) = picture_size(picture.width, picture.height);
        body = body.child(
            rune::el()
                .size(width, height)
                .radius(8.0)
                .pixels_fit(&picture.pixels, rune::SurfaceFit::Fill)
                .label(media.name.clone()),
        );
    } else {
        let kind = match media.kind {
            MediaKind::Image => "Picture",
            MediaKind::Video => "Video",
            MediaKind::Audio => "Audio",
            MediaKind::File => "File",
        };
        let size = media.size.map(bytes).unwrap_or_default();
        let name = rune::col()
            .shrink()
            .min_w(0.0)
            .child(rune::text(media.name.clone()).font(s.body()).truncate())
            .child(
                rune::text(format!("{kind} {size}"))
                    .font(s.smaller())
                    .color(s.dimmed()),
            );
        let owned = key.to_owned();
        let button = Button::new(format!("save-{key}"), "Save…")
            .on_press(move |_: &mut Mandelbrot, ev| save(ev, owned.clone()));
        body = body.child(
            rune::row()
                .gap(12.0)
                .items_center()
                .child(name)
                .child(Widget::build(Box::new(button), b)),
        );
    }
    match &media.caption {
        Some(caption) => rich(b, body, caption),
        None => body,
    }
}

/// Half a picture's pixels, within what a row gives it.
fn picture_size(width: u32, height: u32) -> (f32, f32) {
    let (width, height) = (width.max(1) as f32 / 2.0, height.max(1) as f32 / 2.0);
    // Tiny pictures still have to be seen.
    let scale = (PICTURE.0 / width)
        .min(PICTURE.1 / height)
        .min(1.0)
        .max(24.0 / width.max(height));
    (width * scale, height * scale)
}

fn bytes(size: u64) -> String {
    match size {
        0..1_000 => format!("{size} B"),
        1_000..1_000_000 => format!("{:.0} kB", size as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", size as f64 / 1e6),
        _ => format!("{:.1} GB", size as f64 / 1e9),
    }
}

fn zoned(milliseconds: u64, time_zone: &TimeZone) -> jiff::Zoned {
    i64::try_from(milliseconds)
        .ok()
        .and_then(|ms| Timestamp::from_millisecond(ms).ok())
        .unwrap_or_default()
        .to_zoned(time_zone.clone())
}
