//! The sidebar: pinned chats as a grid of large pictures, the others in a
//! list under it. While searching, pinned chats are rows like the rest.

use std::path::PathBuf;

use adw::{Build, prelude::*, rune};
use mandelbrot_core::{RoomSummary, filter_rooms};

use crate::app::Mandelbrot;

/// How many chats can be pinned from here, as in Samtal. Other apps may pin
/// more, and those all show.
pub const MAX_PINS: usize = 6;
const COLUMNS: usize = 3;
const PIN: f32 = 64.0;

/// A line of the list: a section's name, or a room.
#[derive(Clone)]
enum Line {
    Section(&'static str),
    Room(RoomSummary),
}

/// The sidebar's contents for `query`.
pub fn body(app: &Mandelbrot, query: &str) -> Chats {
    let (pinned, others): (Vec<_>, Vec<_>) =
        filter_rooms(&app.rooms, query).partition(|r| r.is_favourite);
    let searching = !query.trim().is_empty();
    let (grid, pinned) = if searching {
        (Vec::new(), pinned)
    } else {
        let tile = |room: &RoomSummary| Tile {
            picture: app.picture_of(room),
            mark: app.mark_of(room),
            open: app.open.as_deref() == Some(&room.id),
            room: room.clone(),
        };
        (pinned.into_iter().map(tile).collect(), Vec::new())
    };
    Chats {
        grid,
        list: list(app, pinned, others),
    }
}

fn list(
    app: &Mandelbrot,
    pinned: Vec<&RoomSummary>,
    others: Vec<&RoomSummary>,
) -> ListView<Mandelbrot> {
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
        move |app: &Mandelbrot, row| {
            let line = lines[row.index].clone();
            let (picture, mark) = match &line {
                Line::Room(room) => (app.picture_of(room), app.mark_of(room)),
                Line::Section(_) => (None, None),
            };
            Row(line, picture, mark)
        },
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
    .context_menu(|app: &Mandelbrot, id| {
        let Some(room) = app.rooms.iter().find(|r| r.id == id) else {
            return Menu::new();
        };
        let (id, pinned) = (room.id.clone(), room.is_favourite);
        let label = if pinned { "Unpin" } else { "Pin" };
        Menu::new().item(label, move |app: &mut Mandelbrot, ev| {
            app.pin(&id, !pinned, ev);
        })
    })
}

/// The grid and the list.
pub struct Chats {
    grid: Vec<Tile>,
    list: ListView<Mandelbrot>,
}

impl Widget<Mandelbrot> for Chats {
    fn build(self: Box<Self>, b: &mut Build<'_, Mandelbrot>) -> rune::El {
        let mut column = rune::col().w_full().grow(1.0).shrink().min_h(0.0);
        if !self.grid.is_empty() {
            let mut grid = rune::col()
                .key("pins")
                .w_full()
                .max_h(3.0 * (PIN + 34.0))
                .gap(8.0)
                .px(6.0)
                .py(8.0)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                });
            let mut tiles = self.grid.into_iter().peekable();
            while tiles.peek().is_some() {
                let mut row = rune::row().w_full().items_start();
                for _ in 0..COLUMNS {
                    // An empty place keeps the others in their columns.
                    let cell = match tiles.next() {
                        Some(tile) => tile.build(b),
                        None => rune::el(),
                    };
                    row = row.child(cell.grow(1.0).shrink().min_w(0.0).w(0.0));
                }
                grid = grid.child(row);
            }
            column = column.child(grid);
        }
        let list = Widget::build(Box::new(self.list), b);
        column.child(list.grow(1.0).shrink().min_h(0.0))
    }
}

/// A pinned chat: a large round picture over its name.
struct Tile {
    room: RoomSummary,
    picture: Option<PathBuf>,
    mark: Option<PathBuf>,
    open: bool,
}

impl Tile {
    fn build(self, b: &mut Build<'_, Mandelbrot>) -> rune::El {
        let s = b.style;
        let room = self.room;
        let mut avatar = Avatar::new(PIN, room.name.clone());
        if let Some(file) = self.picture {
            avatar = avatar.image(file);
        }
        let mut picture = marked(b, avatar, PIN, self.mark);
        let count = room.unread.max(room.mentions);
        if count > 0 {
            // Solid, to be read over any picture; a mention says so.
            let at = if room.mentions > 0 { "@" } else { "" };
            let badge = rune::row()
                .min_w(20.0)
                .justify_center()
                .px(6.0)
                .radius(10.0)
                .fill(s.accent_bg)
                .child(
                    rune::text(format!("{at}{count}"))
                        .font(s.smaller())
                        .color(s.accent_fg),
                );
            picture = picture.child(badge.absolute(PIN - 18.0, 0.0));
        }
        let name = rune::text(room.name.clone())
            .font(s.smaller())
            .truncate()
            .max_w_full()
            .a11y_hidden();
        if room.in_call {
            picture = picture.child(call_mark(b).absolute(0.0, PIN - 22.0));
        }
        let spoken = match count {
            0 => format!("{}, pinned", room.name),
            _ => format!("{}, pinned, {count} unread", room.name),
        };
        let spoken = if room.in_call {
            format!("{spoken}, in a call")
        } else {
            spoken
        };
        let id = room.id;
        let mut tile = rune::col()
            .key(format!("pin-{id}"))
            .items_center()
            .gap(4.0)
            .px(3.0)
            .py(4.0)
            .radius(10.0)
            .role("button")
            .label(spoken)
            .focusable(true)
            .child(picture)
            .child(name)
            .on_press(b.press(move |app: &mut Mandelbrot, ev| {
                app.open_room(id.clone());
                ev.show_content(true);
                ev.tx.focus("composer-entry", true);
            }));
        if self.open {
            tile = tile.fill(s.tint(0.1));
        }
        tile
    }
}

/// An avatar with its network's mark in the corner.
fn marked(
    b: &mut Build<'_, Mandelbrot>,
    avatar: Avatar,
    size: f32,
    mark: Option<PathBuf>,
) -> rune::El {
    let avatar = Widget::<Mandelbrot>::build(Box::new(avatar), b);
    let mut picture = rune::el().size(size, size).child(avatar);
    if let Some(file) = mark {
        let side = (size * 0.4).round();
        let icon = Avatar::new(side, "Network").image(file);
        let icon = Widget::<Mandelbrot>::build(Box::new(icon), b);
        picture = picture.child(icon.absolute(size - side + 2.0, size - side + 2.0));
    }
    picture
}

fn count_badge(b: &Build<'_, Mandelbrot>, count: u64, mention: bool) -> rune::El {
    let s = b.style;
    let mut badge = rune::row()
        .min_w(20.0)
        .justify_center()
        .px(6.0)
        .radius(10.0)
        .fill(s.tint(0.12));
    let mut number = rune::text(count.to_string()).font(s.smaller());
    if mention {
        badge = badge.fill(s.accent_bg);
        number = number.color(s.accent_fg);
    }
    badge.child(number)
}

struct Row(Line, Option<PathBuf>, Option<PathBuf>);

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
        let mut avatar = Avatar::new(32.0, room.name.clone());
        if let Some(file) = self.1 {
            avatar = avatar.image(file);
        }
        let avatar = marked(b, avatar, 32.0, self.2);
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
            row = row.child(count_badge(b, count, room.mentions > 0));
        }
        if room.in_call {
            row = row.child(call_mark(b).label("In a call"));
        }
        row
    }
}

/// A telephone on a dot: people are in a call there.
fn call_mark(b: &Build<'_, Mandelbrot>) -> rune::El {
    let s = b.style;
    rune::row()
        .size(22.0, 22.0)
        .center()
        .radius(11.0)
        .fill(s.accent_bg)
        .child(adw::icon::symbolic(
            "call-start-symbolic",
            12.0,
            s.accent_fg,
        ))
}
