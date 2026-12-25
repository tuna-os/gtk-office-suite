//! Where on the PDF the signature's stamp goes (#2537): the dialog that
//! follows Sign PDF… shows one page at a time, and the person puts the
//! stamp's outline on it with the mouse or the arrow keys.
//!
//! [`Placing`] is what has been chosen so far, and needs no display;
//! [`Placer`] is the dialog around it.
//!
//! Fork-only: upstream Hylki does not sign PDFs.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::i18n::{i18n, i18n_f};
use crate::mail::pdf_sign::{stamp_outline, usual_outline, Rect, StampPlace};
use crate::ui::thumbnails::{pdf_page_texture, pdf_render_lock, render_size, thumbnail_spinner};

/// How far an arrow key moves the stamp, in points.
const STEP: f64 = 10.0;
/// The longer edge a page is drawn at, in pixels: neither is over it, whatever
/// the page measures.
const RENDER_EDGE: f64 = 1200.0;

/// A page's width and height as displayed, in points.
type Size = (f64, f64);

/// The page and the spot chosen so far. All positions are in points from the
/// top left of the page as displayed.
pub(super) struct Placing {
    /// The size of every page; `None` for one poppler cannot open, or of a
    /// size that cannot be drawn. Empty when it cannot open the PDF.
    pages: Vec<Option<Size>>,
    page: usize,
    /// The stamp's centre as fractions of the page, once the person moved it.
    spot: Option<(f64, f64)>,
    /// Where a stamp nobody moves goes on the last page.
    usual: Option<Rect>,
    /// The page could not be drawn.
    blank: bool,
}

impl Placing {
    /// Opens on the last page of `pdf`. Slow for a long PDF: not for the main
    /// thread.
    pub(super) fn of(pdf: &[u8]) -> Self {
        Self::new(page_sizes(pdf), usual_outline(pdf))
    }

    fn new(mut pages: Vec<Option<Size>>, usual: Option<Rect>) -> Self {
        for page in &mut pages {
            // Nor could a spot on such a page be worked out.
            *page = page.filter(|size| render_size(*size, (RENDER_EDGE, RENDER_EDGE)).is_some());
        }
        let page = pages.len().saturating_sub(1);
        let blank = pages.last().is_none_or(Option::is_none);
        Placing {
            pages,
            page,
            spot: None,
            usual,
            blank,
        }
    }

    fn size(&self) -> Option<Size> {
        self.pages.get(self.page).copied().flatten()
    }

    /// The stamp was not moved, and the page is the one it goes on by itself.
    fn untouched(&self) -> bool {
        self.spot.is_none() && self.page + 1 >= self.pages.len()
    }

    /// The stamp on the page being shown: `[left, top, right, bottom]`.
    fn outline(&self) -> Option<Rect> {
        let size = self.size()?;
        let usual = self.usual.filter(|_| self.untouched());
        Some(usual.unwrap_or_else(|| stamp_outline(size, self.spot)))
    }

    /// The middle of the outline.
    fn centre(&self) -> Option<(f64, f64)> {
        let [l, t, r, b] = self.outline()?;
        Some(((l + r) / 2.0, (t + b) / 2.0))
    }

    /// Puts the stamp's centre at `to`, or as near as the page has room.
    fn move_to(&mut self, to: (f64, f64)) {
        let Some((w, h)) = self.size() else { return };
        if !(to.0.is_finite() && to.1.is_finite()) {
            return;
        }
        self.spot = Some((to.0 / w, to.1 / h));
        self.spot = self.centre().map(|(x, y)| (x / w, y / h));
    }

    /// Moves the stamp by a number of arrow-key steps.
    fn step(&mut self, right: f64, down: f64) {
        if let Some((x, y)) = self.centre() {
            self.move_to((x + right * STEP, y + down * STEP));
        }
    }

    /// Goes to the page `by` away, if there is one. A stamp that was moved
    /// keeps its spot.
    fn turn(&mut self, by: isize) {
        if let Some(page) = self
            .page
            .checked_add_signed(by)
            .filter(|p| *p < self.pages.len())
        {
            self.page = page;
            self.blank = self.size().is_none();
        }
    }

    /// What to sign with. `None`, the usual place, for a stamp left alone and
    /// for a page nobody could see.
    fn place(&self) -> Option<StampPlace> {
        if self.blank || self.untouched() {
            return None;
        }
        let ((w, h), (x, y)) = (self.size()?, self.centre()?);
        Some(StampPlace {
            page: self.page,
            x: x / w,
            y: y / h,
        })
    }
}

/// The displayed size of each page of `pdf`.
fn page_sizes(pdf: &[u8]) -> Vec<Option<Size>> {
    let _guard = pdf_render_lock();
    let Ok(doc) = poppler::Document::from_bytes(&glib::Bytes::from(pdf), None) else {
        return Vec::new();
    };
    (0..doc.n_pages())
        .map(|i| Some(doc.page(i)?.size()))
        .collect()
}

/// Where a page is in a widget of `area`: as large as fits, in the middle.
/// Its left and top edge, and the pixels to a point.
fn fit(area: Size, page: Size) -> (f64, f64, f64) {
    let scale = (area.0 / page.0).min(area.1 / page.1);
    let middle = |area: f64, page: f64| (area - page * scale) / 2.0;
    (middle(area.0, page.0), middle(area.1, page.1), scale)
}

/// The point of the page under the widget's point `at`.
fn page_point(area: Size, page: Size, at: (f64, f64)) -> (f64, f64) {
    let (x, y, scale) = fit(area, page);
    ((at.0 - x) / scale, (at.1 - y) / scale)
}

fn holds([l, t, r, b]: Rect, (x, y): (f64, f64)) -> bool {
    (l..=r).contains(&x) && (t..=b).contains(&y)
}

/// How the dialog was left.
#[derive(Debug, PartialEq)]
pub(super) enum Answer {
    Cancelled,
    /// Sign, with the stamp here, or in the usual place.
    Sign(Option<StampPlace>),
}

type OnAnswer = Box<dyn FnOnce(Answer)>;

/// Calls its function once: with the first answer given, or with
/// [`Answer::Cancelled`] when it is dropped without one, as when the window
/// goes away with the dialog in it.
struct Once(RefCell<Option<OnAnswer>>);

impl Once {
    fn give(&self, answer: Answer) {
        let f = self.0.borrow_mut().take();
        if let Some(f) = f {
            f(answer);
        }
    }
}

impl Drop for Once {
    fn drop(&mut self) {
        self.give(Answer::Cancelled);
    }
}

/// Shows `pdf` over `root` and asks where the stamp goes. `answer` is called
/// exactly once, however the dialog goes away.
pub(super) fn ask_place(
    pdf: Arc<[u8]>,
    placing: Placing,
    root: &impl IsA<gtk::Widget>,
    answer: impl FnOnce(Answer) + 'static,
) {
    Placer::dialog(pdf, placing, answer).0.present(Some(root));
}

/// The dialog's widgets. The dialog owns this through its `closed` handler;
/// the handlers of the widgets in here hold it weakly, or it would never go.
struct Placer {
    pdf: Arc<[u8]>,
    placing: RefCell<Placing>,
    /// From the stamp's centre to where a drag took hold of it.
    grip: Cell<(f64, f64)>,
    /// A page is being drawn. One at a time: when it is done, the page shown
    /// by then is drawn next, if it is another.
    rendering: Cell<bool>,
    picture: gtk::Picture,
    area: gtk::DrawingArea,
    spinner: gtk::Spinner,
    note: gtk::Label,
    number: gtk::Label,
    previous: gtk::Button,
    next: gtk::Button,
    sign: gtk::Button,
    answer: Once,
}

impl Placer {
    fn dialog(
        pdf: Arc<[u8]>,
        placing: Placing,
        answer: impl FnOnce(Answer) + 'static,
    ) -> (adw::Dialog, Rc<Self>) {
        let turn_button = |icon: &str, tip: String| {
            let b = gtk::Button::from_icon_name(icon);
            b.set_tooltip_text(Some(&tip));
            b.add_css_class("flat");
            b
        };
        let ui = Rc::new(Placer {
            pdf,
            placing: RefCell::new(placing),
            grip: Cell::default(),
            rendering: Cell::default(),
            picture: gtk::Picture::builder()
                .content_fit(gtk::ContentFit::Contain)
                .accessible_role(gtk::AccessibleRole::Presentation)
                .vexpand(true)
                .hexpand(true)
                .build(),
            area: gtk::DrawingArea::builder()
                .focusable(true)
                .accessible_role(gtk::AccessibleRole::Img)
                .build(),
            spinner: thumbnail_spinner(),
            note: gtk::Label::builder()
                .label(i18n(
                    "This page cannot be shown. The stamp goes in the bottom right corner of the last page.",
                ))
                .wrap(true)
                .justify(gtk::Justification::Center)
                .valign(gtk::Align::Center)
                .build(),
            number: gtk::Label::new(None),
            previous: turn_button("go-previous-symbolic", i18n("Previous Page")),
            next: turn_button("go-next-symbolic", i18n("Next Page")),
            sign: gtk::Button::with_label(&i18n("Sign")),
            answer: Once(RefCell::new(Some(Box::new(answer)))),
        });
        ui.sign.add_css_class("suggested-action");
        ui.spinner.set_can_target(false);
        ui.area
            .update_property(&[gtk::accessible::Property::Label(&i18n(
                "Place of the stamp on the page. The arrow keys move it.",
            ))]);

        let page = gtk::Overlay::new();
        page.set_child(Some(&ui.picture));
        page.add_overlay(&ui.spinner);
        page.add_overlay(&ui.note);
        page.add_overlay(&ui.area);
        for edge in [gtk::Widget::set_margin_start, gtk::Widget::set_margin_end] {
            edge(page.upcast_ref(), 12);
        }

        let hint = gtk::Label::builder()
            .label(i18n(
                "Click or drag to place the stamp, or use the arrow keys.",
            ))
            .wrap(true)
            .justify(gtk::Justification::Center)
            .margin_start(12)
            .margin_end(12)
            .margin_bottom(6)
            .build();
        hint.add_css_class("dim-label");
        let turning = gtk::Box::builder()
            .spacing(6)
            .halign(gtk::Align::Center)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        turning.append(&ui.previous);
        turning.append(&ui.number);
        turning.append(&ui.next);
        let has_pages = !ui.placing.borrow().pages.is_empty();
        turning.set_visible(has_pages);
        hint.set_visible(has_pages);

        let cancel = gtk::Button::with_label(&i18n("Cancel"));
        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        header.pack_start(&cancel);
        header.pack_end(&ui.sign);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.add_top_bar(&hint);
        view.set_content(Some(&page));
        view.add_bottom_bar(&turning);

        let dialog = adw::Dialog::builder()
            .title(i18n("Place the Stamp"))
            .content_width(480)
            .content_height(680)
            .child(&view)
            .build();
        dialog.set_focus(Some(&ui.area));

        ui.connect(&dialog, &cancel);
        ui.show_page();
        (dialog, ui)
    }

    fn connect(self: &Rc<Self>, dialog: &adw::Dialog, cancel: &gtk::Button) {
        let owner = self.clone();
        dialog.connect_closed(move |_| owner.answer.give(Answer::Cancelled));
        cancel.connect_clicked(glib::clone!(
            #[weak]
            dialog,
            move |_| {
                dialog.close();
            }
        ));
        self.sign.connect_clicked(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            #[weak]
            dialog,
            move |_| {
                let place = ui.placing.borrow().place();
                ui.answer.give(Answer::Sign(place));
                dialog.close();
            }
        ));
        for (button, by) in [(&self.previous, -1), (&self.next, 1)] {
            button.connect_clicked(glib::clone!(
                #[weak(rename_to = ui)]
                self,
                move |_| {
                    ui.placing.borrow_mut().turn(by);
                    ui.show_page();
                }
            ));
        }

        self.area.set_draw_func(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |area, cr, w, h| ui.draw(area, cr, (w.into(), h.into()))
        ));
        self.area.connect_has_focus_notify(|a| a.queue_draw());

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                let (right, down) = match key {
                    gdk::Key::Left | gdk::Key::KP_Left => (-1.0, 0.0),
                    gdk::Key::Right | gdk::Key::KP_Right => (1.0, 0.0),
                    gdk::Key::Up | gdk::Key::KP_Up => (0.0, -1.0),
                    gdk::Key::Down | gdk::Key::KP_Down => (0.0, 1.0),
                    _ => return glib::Propagation::Proceed,
                };
                ui.placing.borrow_mut().step(right, down);
                ui.stamp_moved();
                glib::Propagation::Stop
            }
        ));
        self.area.add_controller(keys);

        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |drag, x, y| {
                // Or a sheet on a small screen would move with the stamp.
                drag.set_state(gtk::EventSequenceState::Claimed);
                ui.area.grab_focus();
                ui.take_hold((x, y));
            }
        ));
        drag.connect_drag_update(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |drag, dx, dy| {
                if let Some((x, y)) = drag.start_point().filter(|_| (dx, dy) != (0.0, 0.0)) {
                    ui.drag_to((x + dx, y + dy));
                }
            }
        ));
        self.area.add_controller(drag);
    }

    /// The page's point under the area's point `at`.
    fn point(&self, at: (f64, f64)) -> Option<(f64, f64)> {
        let area = (self.area.width().into(), self.area.height().into());
        Some(page_point(area, self.placing.borrow().size()?, at))
    }

    /// A press on the stamp takes hold of it there; one beside it brings the
    /// stamp to the pointer.
    fn take_hold(&self, at: (f64, f64)) {
        let Some((x, y)) = self.point(at) else { return };
        let on_stamp = {
            let p = self.placing.borrow();
            let on = p.outline().is_some_and(|o| holds(o, (x, y)));
            p.centre().filter(|_| on)
        };
        match on_stamp {
            Some((cx, cy)) => self.grip.set((x - cx, y - cy)),
            None => {
                self.grip.set((0.0, 0.0));
                self.drag_to(at);
            }
        }
    }

    fn drag_to(&self, at: (f64, f64)) {
        let Some((x, y)) = self.point(at) else { return };
        let (gx, gy) = self.grip.get();
        self.placing.borrow_mut().move_to((x - gx, y - gy));
        self.stamp_moved();
    }

    /// Draws the outline where it is now, and says so to a screen reader.
    fn stamp_moved(&self) {
        self.area.queue_draw();
        let at = {
            let p = self.placing.borrow();
            p.size().zip(p.centre())
        };
        if let Some(((w, h), (x, y))) = at {
            let percent = |part: f64, whole: f64| format!("{:.0}", 100.0 * part / whole);
            let said = i18n_f(
                "{across}% across and {down}% down the page",
                &[("across", &percent(x, w)), ("down", &percent(y, h))],
            );
            self.area
                .update_property(&[gtk::accessible::Property::Description(&said)]);
        }
    }

    /// Brings everything in line with the page being shown, and has it drawn.
    fn show_page(self: &Rc<Self>) {
        let (page, count, blank) = {
            let p = self.placing.borrow();
            (p.page, p.pages.len(), p.blank)
        };
        self.number.set_label(&i18n_f(
            "Page {page} of {count}",
            &[
                ("page", &(page + 1).to_string()),
                ("count", &count.to_string()),
            ],
        ));
        self.previous.set_sensitive(page > 0);
        self.next.set_sensitive(page + 1 < count);
        self.picture.set_paintable(gdk::Paintable::NONE);
        self.set_blank(blank);
        self.spinner.set_visible(!blank);
        self.stamp_moved();
        if !blank && !self.rendering.replace(true) {
            glib::spawn_future_local(Self::render(Rc::downgrade(self)));
        }
    }

    fn set_blank(&self, blank: bool) {
        self.placing.borrow_mut().blank = blank;
        self.note.set_visible(blank);
        self.area.set_visible(!blank);
    }

    /// Draws the page being shown, off the main thread, until the one drawn
    /// is still the one shown: a page left meanwhile is thrown away.
    async fn render(ui: Weak<Self>) {
        loop {
            let Some(me) = ui.upgrade() else { return };
            let (page, blank) = {
                let p = me.placing.borrow();
                (p.page, p.blank)
            };
            if blank {
                me.rendering.set(false);
                return;
            }
            let pdf = me.pdf.clone();
            // Not held while drawing: the dialog may go away meanwhile.
            drop(me);
            let texture = gio::spawn_blocking(move || {
                pdf_page_texture(&pdf, page as i32, (RENDER_EDGE, RENDER_EDGE))
            })
            .await
            .ok()
            .flatten();
            let Some(me) = ui.upgrade() else { return };
            if me.placing.borrow().page == page {
                me.rendering.set(false);
                me.spinner.set_visible(false);
                match texture {
                    Some(texture) => me.picture.set_paintable(Some(&texture)),
                    None => me.set_blank(true),
                }
                return;
            }
        }
    }

    /// The outline of the stamp on the page, in the widget's own pixels. The
    /// colors are fixed: paper is white in dark mode too.
    fn draw(&self, area: &gtk::DrawingArea, cr: &gtk::cairo::Context, size: Size) {
        let placing = self.placing.borrow();
        let (Some(page), Some([l, t, r, b])) = (placing.size(), placing.outline()) else {
            return;
        };
        let (x, y, scale) = fit(size, page);
        cr.rectangle(
            x + l * scale,
            y + t * scale,
            (r - l) * scale,
            (b - t) * scale,
        );
        cr.set_source_rgba(0.21, 0.52, 0.89, 0.25);
        let _ = cr.fill_preserve();
        cr.set_source_rgb(0.1, 0.37, 0.71);
        cr.set_line_width(if area.has_focus() { 3.0 } else { 1.5 });
        let _ = cr.stroke();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A4: Size = (595.0, 842.0);

    fn placing(pages: usize) -> Placing {
        Placing::new(vec![Some(A4); pages], None)
    }

    #[test]
    fn a_stamp_left_alone_has_no_place() {
        let mut p = placing(3);
        assert_eq!((p.page, p.place()), (2, None));
        // There and back again is still left alone.
        p.turn(-1);
        assert_eq!(p.place().map(|at| at.page), Some(1));
        p.turn(1);
        assert_eq!(p.place(), None);
        // The pages end at either end.
        p.turn(1);
        assert_eq!(p.page, 2);
        p.turn(-3);
        assert_eq!(p.page, 2);
    }

    #[test]
    fn a_turned_last_page_shows_the_usual_place_until_the_stamp_is_moved() {
        let usual = [36.0, 356.0, 86.0, 576.0];
        let mut p = Placing::new(vec![Some(A4); 2], Some(usual));
        assert_eq!(p.outline(), Some(usual));
        p.turn(-1);
        assert_eq!(p.outline(), Some(stamp_outline(A4, None)));
        p.turn(1);
        p.step(1.0, 0.0);
        let [l, t, r, b] = p.outline().unwrap();
        assert_eq!(((r - l).round(), (b - t).round()), (220.0, 50.0));
    }

    #[test]
    fn arrow_steps_stop_at_the_edges() {
        let mut p = placing(1);
        let (x, y) = p.centre().unwrap();
        p.step(-1.0, 0.0);
        p.step(0.0, -1.0);
        let (nx, ny) = p.centre().unwrap();
        assert!((x - nx - STEP).abs() < 1e-6 && (y - ny - STEP).abs() < 1e-6);
        for _ in 0..200 {
            p.step(1.0, 1.0);
        }
        let [_, _, r, b] = p.outline().unwrap();
        assert!((r - A4.0).abs() < 1e-6 && (b - A4.1).abs() < 1e-6);
        // Steps past the edge were not saved up.
        p.step(-1.0, 0.0);
        assert!((p.outline().unwrap()[2] - (A4.0 - STEP)).abs() < 1e-6);
    }

    #[test]
    fn a_chosen_spot_is_a_fraction_of_the_page_and_kept_on_it() {
        let mut p = placing(2);
        p.turn(-1);
        p.move_to((A4.0 / 2.0, A4.1 / 4.0));
        let at = p.place().unwrap();
        assert_eq!(at.page, 0);
        assert!((at.x - 0.5).abs() < 1e-9 && (at.y - 0.25).abs() < 1e-9);
        p.move_to((-50.0, 9999.0));
        let at = p.place().unwrap();
        assert!((at.x - 110.0 / A4.0).abs() < 1e-9, "{at:?}");
        assert!((at.y - 1.0 + 25.0 / A4.1).abs() < 1e-9, "{at:?}");
    }

    #[test]
    fn a_page_that_cannot_be_shown_means_the_usual_place() {
        assert_eq!(Placing::new(Vec::new(), None).place(), None);
        assert!(Placing::new(Vec::new(), None).blank);
        let mut p = Placing::new(vec![None, Some(A4)], None);
        p.move_to((100.0, 100.0));
        p.turn(-1);
        assert!(p.blank);
        assert_eq!((p.outline(), p.place()), (None, None));
        p.turn(1);
        assert!(!p.blank && p.place().is_some());
    }

    #[test]
    fn a_widget_point_finds_its_page_point() {
        // A 100 x 200 page in a 300 x 200 widget: 100 px of margin each side.
        let (area, page) = ((300.0, 200.0), (100.0, 200.0));
        assert_eq!(fit(area, page), (100.0, 0.0, 1.0));
        assert_eq!(page_point(area, page, (150.0, 50.0)), (50.0, 50.0));
        assert_eq!(
            page_point((600.0, 400.0), page, (200.0, 400.0)),
            (0.0, 200.0)
        );
        assert!(page_point(area, page, (0.0, 0.0)).0 < 0.0);
    }

    // --- the dialog -------------------------------------------------------

    /// A PDF of `pages` blank A4 pages.
    fn blank_pdf(pages: usize) -> Vec<u8> {
        let surface =
            gtk::cairo::PdfSurface::for_stream(A4.0, A4.1, Vec::new()).expect("a PDF surface");
        let cr = gtk::cairo::Context::new(&surface).unwrap();
        for _ in 0..pages {
            cr.show_page().unwrap();
        }
        drop(cr);
        *surface
            .finish_output_stream()
            .unwrap()
            .downcast::<Vec<u8>>()
            .unwrap()
    }

    #[test]
    fn each_page_is_measured_and_drawn_by_its_number() {
        let surface = gtk::cairo::PdfSurface::for_stream(100.0, 200.0, Vec::new()).unwrap();
        let cr = gtk::cairo::Context::new(&surface).unwrap();
        cr.show_page().unwrap();
        surface.set_size(200.0, 100.0).unwrap();
        cr.show_page().unwrap();
        drop(cr);
        let out = surface.finish_output_stream().unwrap();
        let pdf = *out.downcast::<Vec<u8>>().unwrap();
        assert_eq!(
            page_sizes(&pdf),
            [Some((100.0, 200.0)), Some((200.0, 100.0))]
        );
        let drawn = |page| {
            let t = pdf_page_texture(&pdf, page, (100.0, f64::INFINITY)).unwrap();
            (t.width(), t.height())
        };
        assert_eq!((drawn(0), drawn(1)), ((100, 200), (100, 50)));
        assert!(page_sizes(b"not a pdf").is_empty());
    }

    #[test]
    fn a_page_of_any_shape_is_drawn_within_the_bound() {
        for (w, h) in [(5.0, 14000.0), (14000.0, 5.0)] {
            let surface = gtk::cairo::PdfSurface::for_stream(w, h, Vec::new()).unwrap();
            let cr = gtk::cairo::Context::new(&surface).unwrap();
            cr.show_page().unwrap();
            drop(cr);
            let out = surface.finish_output_stream().unwrap();
            let pdf = *out.downcast::<Vec<u8>>().unwrap();
            let t = pdf_page_texture(&pdf, 0, (RENDER_EDGE, RENDER_EDGE)).expect("is drawn");
            let edges = (t.width(), t.height());
            assert_eq!(f64::from(edges.0.max(edges.1)), RENDER_EDGE, "{edges:?}");
        }
    }

    #[test]
    fn a_page_of_an_absurd_size_is_not_shown_and_gets_the_usual_place() {
        let tiny = format!("{}", 1e-308);
        let huge = format!("{}", 1.7e308);
        for media in [
            format!("0 0 {tiny} {tiny}"),
            format!("0 0 {huge} {huge}"),
            format!("-{huge} -{huge} {huge} {huge}"),
        ] {
            let pdf = crate::mail::pdf_sign::fixture_for_tests("", "", "")
                .iter()
                .map(|b| char::from(*b))
                .collect::<String>()
                .replace("0 0 200 200", &media)
                .into_bytes();
            // Whatever size poppler makes of it, what is shown can be drawn.
            let mut p = Placing::of(&pdf);
            p.step(-1.0, -1.0);
            if let Some(size) = p.size() {
                assert!(size.0.is_finite() && size.1.is_finite(), "{size:?}");
                let centre = p.centre().expect("has a stamp");
                assert!(centre.0.is_finite() && centre.1.is_finite(), "{centre:?}");
            }
            if let Some(t) = pdf_page_texture(&pdf, 0, (RENDER_EDGE, RENDER_EDGE)) {
                assert!(f64::from(t.width().max(t.height())) <= RENDER_EDGE);
            }
        }
        for size in [
            (1e-308, 1e-308),
            (f64::INFINITY, f64::INFINITY),
            (f64::NAN, 800.0),
        ] {
            let mut p = Placing::new(vec![Some(size)], None);
            assert!(p.blank, "{size:?}");
            p.step(1.0, 1.0);
            assert_eq!((p.outline(), p.place()), (None, None), "{size:?}");
        }
    }

    #[test]
    fn a_point_that_is_no_number_does_not_move_the_stamp() {
        let mut p = placing(1);
        // A widget without an area has no point of the page under it.
        p.move_to(page_point((0.0, 0.0), A4, (0.0, 0.0)));
        p.move_to((f64::INFINITY, 1.0));
        assert_eq!((p.spot, p.place()), (None, None));
    }

    /// The dialog for `pdf` in a window of its own, and the answers it gave.
    fn shown(
        pdf: Vec<u8>,
    ) -> (
        adw::Window,
        adw::Dialog,
        Weak<Placer>,
        Rc<RefCell<Vec<Answer>>>,
    ) {
        let answers = Rc::new(RefCell::new(Vec::new()));
        let window = adw::Window::builder()
            .default_width(700)
            .default_height(800)
            .content(&adw::Bin::new())
            .build();
        window.present();
        let into = answers.clone();
        let placing = Placing::of(&pdf);
        let (dialog, ui) = Placer::dialog(pdf.into(), placing, move |a| into.borrow_mut().push(a));
        dialog.present(window.content().as_ref());
        until(|| ui.area.width() > 0 || ui.note.width() > 0);
        (window, dialog, Rc::downgrade(&ui), answers)
    }

    /// Runs the main loop until `ready`.
    fn until(ready: impl Fn() -> bool) {
        let start = std::time::Instant::now();
        while !ready() {
            assert!(start.elapsed().as_secs() < 20, "timed out");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn every_way_out_of_the_dialog_answers_once() {
        suite_common::gtk_test::run(|| {
            // Closed, as Escape and Cancel do.
            let (window, dialog, _, answers) = shown(blank_pdf(2));
            dialog.close();
            until(|| !answers.borrow().is_empty());
            window.destroy();
            drop((window, dialog));
            assert_eq!(*answers.borrow(), [Answer::Cancelled]);

            // Signed without a change.
            let (window, dialog, ui, answers) = shown(blank_pdf(2));
            ui.upgrade().unwrap().sign.emit_clicked();
            window.destroy();
            drop((window, dialog));
            until(|| ui.upgrade().is_none());
            assert_eq!(*answers.borrow(), [Answer::Sign(None)]);

            // The window goes, and the dialog with it.
            let (window, dialog, ui, answers) = shown(blank_pdf(2));
            window.destroy();
            drop((window, dialog));
            until(|| ui.upgrade().is_none());
            assert_eq!(*answers.borrow(), [Answer::Cancelled]);
        });
    }

    #[test]
    fn the_dialog_signs_where_the_stamp_was_put() {
        suite_common::gtk_test::run(|| {
            let (window, _dialog, ui, answers) = shown(blank_pdf(3));
            let me = ui.upgrade().unwrap();
            assert_eq!(me.number.label(), "Page 3 of 3");
            assert!(!me.next.is_sensitive());
            // Two pages back before the first is drawn: the last one wins.
            me.previous.emit_clicked();
            me.previous.emit_clicked();
            assert_eq!(me.number.label(), "Page 1 of 3");
            assert!(!me.previous.is_sensitive());
            until(|| me.picture.paintable().is_some());
            assert!(!me.rendering.get());

            // A press on the stamp does not move it, a drag from there does.
            let size = (f64::from(me.area.width()), f64::from(me.area.height()));
            let (x, y, scale) = fit(size, me.placing.borrow().size().unwrap());
            let on_widget = |(px, py): (f64, f64)| (x + px * scale, y + py * scale);
            let (cx, cy) = me.placing.borrow().centre().unwrap();
            me.take_hold(on_widget((cx + 40.0, cy)));
            assert_eq!(me.placing.borrow().spot, None);
            me.drag_to(on_widget((cx - 60.0, cy - 200.0)));
            let (nx, ny) = me.placing.borrow().centre().unwrap();
            assert!((nx - (cx - 100.0)).abs() < 0.01 && (ny - (cy - 200.0)).abs() < 0.01);
            // One beside it brings it there.
            me.take_hold(on_widget((200.0, 100.0)));
            me.sign.emit_clicked();
            let answers = answers.borrow();
            let [Answer::Sign(Some(at))] = answers.as_slice() else {
                panic!("{answers:?}");
            };
            assert_eq!(at.page, 0);
            assert!((at.x * A4.0 - 200.0).abs() < 0.1, "{at:?}");
            assert!((at.y * A4.1 - 100.0).abs() < 0.1, "{at:?}");
            window.destroy();
        });
    }

    #[test]
    fn a_pdf_that_cannot_be_shown_can_still_be_signed() {
        suite_common::gtk_test::run(|| {
            let (window, _dialog, ui, answers) = shown(b"not a pdf".to_vec());
            let me = ui.upgrade().unwrap();
            assert!(me.note.is_visible() && !me.area.is_visible());
            assert!(me.sign.is_sensitive());
            me.sign.emit_clicked();
            assert_eq!(*answers.borrow(), [Answer::Sign(None)]);
            window.destroy();
        });
    }
}
