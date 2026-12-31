//! The room list in the sidebar: pinned chats first.

use adw::{Build, prelude::*, rune};
use mandelbrot_core::{RoomSummary, filter_rooms};

use crate::app::Mandelbrot;

/// A line of the list: a section's name, or a room.
#[derive(Clone)]
enum Line {
    Section(&'static str),
    Room(RoomSummary),
}

/// The rooms matching `query`.
pub fn list(app: &Mandelbrot, query: &str) -> ListView<Mandelbrot> {
    let (pinned, others): (Vec<_>, Vec<_>) =
        filter_rooms(&app.rooms, query).partition(|r| r.is_favourite);
    let mut lines = Vec::with_capacity(pinned.len() + others.len() + 2);
    if !pinned.is_empty() {
        lines.push(Line::Section("Pinned"));
        lines.extend(pinned.into_iter().cloned().map(Line::Room));
        if !others.is_empty() {
            lines.push(Line::Section("Chats"));
        }
    }
    lines.extend(others.into_iter().cloned().map(Line::Room));

    let headers: Vec<usize> = (0..lines.len())
        .filter(|&i| matches!(lines[i], Line::Section(_)))
        .collect();
    let lines = std::rc::Rc::new(lines);
    let (ids, names, count) = (lines.clone(), lines.clone(), lines.len());
    ListView::new(
        "rooms",
        count,
        move |_: &Mandelbrot, i| match &ids[i] {
            Line::Section(name) => (*name).into(),
            Line::Room(room) => room.id.clone().into(),
        },
        move |_: &Mandelbrot, row| Row(lines[row.index].clone()),
    )
    .label("Chats")
    .estimated_row_height(48.0)
    .headers(headers)
    .row_names(move |_: &Mandelbrot, i| match &names[i] {
        Line::Section(name) => (*name).into(),
        Line::Room(room) => room.name.clone().into(),
    })
    .navigation_sidebar()
    .selected(app.open.clone())
    .on_select(|app: &mut Mandelbrot, id, ev| {
        app.open_room(id);
        ev.show_content(true);
        // Ready to type, as in the GTK app.
        ev.tx.focus("composer-entry", true);
    })
}

struct Row(Line);

impl Widget<Mandelbrot> for Row {
    fn build(self: Box<Self>, b: &mut Build<'_, Mandelbrot>) -> rune::El {
        let s = b.style;
        let room = match self.0 {
            Line::Section(name) => {
                return rune::row()
                    .w_full()
                    .px(14.0)
                    .py(4.0)
                    .child(rune::text(name).font(s.smaller()).color(s.dimmed()));
            }
            Line::Room(room) => room,
        };
        let avatar = Box::new(Avatar::new(32.0, room.name.clone()));
        let avatar = Widget::<Mandelbrot>::build(avatar, b);
        let name = rune::text(room.name)
            .font(s.body())
            .truncate()
            .grow(1.0)
            .shrink()
            .min_w(0.0);
        let mut row = rune::row()
            .w_full()
            .items_center()
            .gap(10.0)
            .child(avatar)
            .child(name);
        let count = room.unread.max(room.mentions);
        if count > 0 {
            let mut badge = rune::row()
                .min_w(20.0)
                .justify_center()
                .px(6.0)
                .radius(10.0)
                .fill(s.tint(0.12));
            let mut number = rune::text(count.to_string()).font(s.smaller());
            if room.mentions > 0 {
                badge = badge.fill(s.accent_bg);
                number = number.color(s.accent_fg);
            }
            row = row.child(badge.child(number));
        }
        row
    }
}
