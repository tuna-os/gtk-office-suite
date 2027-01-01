//! The message field, what it is replying to or editing, and its buttons.

use std::{cell::Cell, rc::Rc};

use adw::{Build, prelude::*, rune};
use mandelbrot_core::Command;

use crate::app::{Mandelbrot, Writing};

pub struct Composer {
    pub draft: String,
    /// What the draft is about, said above it.
    pub context: Option<String>,
    /// A read receipt owed for the room, sent once the window is looked at.
    pub unread: Rc<Cell<bool>>,
    pub mark_read: Box<dyn Fn()>,
}

impl Widget<Mandelbrot> for Composer {
    fn build(self: Box<Self>, b: &mut Build<'_, Mandelbrot>) -> rune::El {
        if b.window_focused() && self.unread.take() {
            (self.mark_read)();
        }
        let s = b.style;
        let attach = Button::icon("attach", "mail-attachment-symbolic", "Send a File").on_press(
            |_: &mut Mandelbrot, ev| {
                ev.open_file("Send a File", &[], |app: &mut Mandelbrot, path, _| {
                    if let Some(room_id) = app.open.clone() {
                        app.command(Command::SendFile { room_id, path });
                    }
                });
            },
        );
        let entry = Entry::new("composer", "Message", self.draft)
            .placeholder("Send a message…")
            .on_change(|app: &mut Mandelbrot, text, _| app.draft = text)
            .on_activate(|app: &mut Mandelbrot, _| app.send());
        let send = Button::icon("send", "mail-send-symbolic", "Send")
            .style(ButtonStyle::Suggested)
            .on_press(|app: &mut Mandelbrot, _| app.send());
        let attach = Widget::build(Box::new(attach), b);
        let entry = Box::new(entry).build(b).grow(1.0).shrink().min_w(0.0);
        let send = Widget::build(Box::new(send), b);
        let line = rune::row()
            .w_full()
            .items_center()
            .gap(6.0)
            .child(attach)
            .child(entry)
            .child(send);
        // Always there, even when empty: were it to come and go, the field
        // below would move in the tree and lose the focus.
        let mut above = rune::col().w_full();
        if let Some(context) = self.context {
            let cancel =
                Button::new("cancel-writing", "Cancel").on_press(|app: &mut Mandelbrot, _| {
                    if matches!(app.writing, Writing::Edit(_)) {
                        app.draft.clear();
                    }
                    app.writing = Writing::New;
                });
            let context = rune::text(context)
                .font(s.smaller())
                .color(s.dimmed())
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0);
            above = above.child(
                rune::row()
                    .w_full()
                    .pb(6.0)
                    .items_center()
                    .gap(8.0)
                    .child(context)
                    .child(Widget::build(Box::new(cancel), b)),
            );
        }
        rune::col()
            .w_full()
            .px(12.0)
            .py(8.0)
            .child(above)
            .child(line)
    }
}
