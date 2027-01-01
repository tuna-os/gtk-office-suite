// SPDX-License-Identifier: GPL-3.0-or-later
//
// PageView — the Print Layout view (ADR 0010). It draws the pages of a
// `letters_core::layout::pango::Typeset`: the same render tree and the same
// `draw_page` that print and PDF use, so what it shows is where the lines
// and page breaks really are. Edits go to the tab's live model as ops (see
// page_edit.rs); the buffer is the model's projection, hosting the caret,
// the selection, the IME and the text screen readers read, mapped onto the
// laid-out pages.
//
// Zoom is physical: 100% is 96/72 px per point, a Letter page is 816 px
// wide, as in every other word processor and in the render lab's
// LibreOffice reference.

use gtk4::{self as gtk, glib, graphene, gsk, prelude::*};
use gtk4::subclass::prelude::*;
use letters_core::layout::pango::{TextPos, Typeset};
use std::cell::{Cell, RefCell};

/// Gap between pages and around them, in pixels.
const GAP_PX: f64 = 24.0;

/// Pixels per point at 100% zoom: CSS/GTK's 96 dpi.
pub const PX_PER_PT: f64 = 96.0 / 72.0;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct PageView {
        pub typeset: RefCell<Option<Typeset>>,
        /// Buffer offset where each laid-out paragraph's text starts
        /// (the live model's, taken with the typeset).
        pub starts: RefCell<Vec<usize>>,
        /// The buffer this view edits, once editable.
        pub buffer: RefCell<Option<gtk::TextBuffer>>,
        /// Zoom percentage (100 = physical size).
        pub zoom: Cell<f64>,
        /// The pages the last snapshot drew: those in the viewport then.
        pub drawn: RefCell<std::ops::Range<usize>>,
        /// The content's width and the view's, when last scrolled to rest.
        pub room: Cell<(f64, f64)>,
        /// The caret's blink phase: drawn when true.
        pub caret_on: Cell<bool>,
        pub blink: RefCell<Option<glib::SourceId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PageView {
        const NAME: &'static str = "LettersPageView";
        type Type = super::PageView;
        type ParentType = gtk::Widget;
        type Interfaces = (gtk::AccessibleText,);

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("page-view");
            // A multi-line text box, as GtkTextView is: screen readers read
            // and track the page view's text through GtkAccessibleText.
            klass.set_accessible_role(gtk::AccessibleRole::TextBox);
        }
    }

    impl ObjectImpl for PageView {
        fn dispose(&self) {
            if let Some(id) = self.blink.take() {
                id.remove();
            }
        }

        fn constructed(&self) {
            self.parent_constructed();
            self.caret_on.set(true);
            self.zoom.set(100.0);
            let sm = libadwaita::StyleManager::default();
            let weak = self.obj().downgrade();
            for prop in ["dark", "accent-color", "high-contrast"] {
                let weak = weak.clone();
                sm.connect_notify_local(Some(prop), move |_, _| {
                    if let Some(o) = weak.upgrade() {
                        o.queue_draw();
                    }
                });
            }
        }

        /// `laid-out`: the pages changed (a new or updated layout).
        fn signals() -> &'static [glib::subclass::Signal] {
            static SIGNALS: std::sync::OnceLock<Vec<glib::subclass::Signal>> = std::sync::OnceLock::new();
            SIGNALS.get_or_init(|| vec![glib::subclass::Signal::builder("laid-out").build()])
        }
    }

    /// The text screen readers see is the buffer's — the model's projection,
    /// which also hosts the caret, the selection and the IME; offsets are
    /// the buffer's char offsets. The model stays the sole authority: this
    /// impl only reads (LET-003).
    impl AccessibleTextImpl for PageView {
        fn contents(&self, start: u32, end: u32) -> Option<glib::Bytes> {
            let buf = self.buffer.borrow().clone()?;
            let (s, e) = (buf.iter_at_offset(start as i32), buf.iter_at_offset(end.min(i32::MAX as u32) as i32));
            Some(glib::Bytes::from_owned(buf.text(&s, &e, false).to_string().into_bytes()))
        }

        fn contents_at(&self, offset: u32, granularity: gtk::AccessibleTextGranularity) -> Option<(u32, u32, glib::Bytes)> {
            let buf = self.buffer.borrow().clone()?;
            let at = buf.iter_at_offset(offset as i32);
            let (mut s, mut e) = (at, at);
            match granularity {
                gtk::AccessibleTextGranularity::Character => {
                    e.forward_char();
                }
                gtk::AccessibleTextGranularity::Word => {
                    if !s.starts_word() {
                        s.backward_word_start();
                    }
                    e.forward_word_end();
                }
                gtk::AccessibleTextGranularity::Sentence => {
                    if !s.starts_sentence() {
                        s.backward_sentence_start();
                    }
                    e.forward_sentence_end();
                }
                // A line is a laid-out line on the page, not a paragraph.
                gtk::AccessibleTextGranularity::Line => {
                    let (ls, le) = self.obj().line_bounds(offset as usize).unwrap_or((offset as usize, offset as usize));
                    s = buf.iter_at_offset(ls as i32);
                    e = buf.iter_at_offset(le as i32);
                }
                _ => {
                    s.set_line_offset(0);
                    if !e.ends_line() {
                        e.forward_to_line_end();
                    }
                }
            }
            let text = buf.text(&s, &e, false).to_string();
            Some((s.offset() as u32, e.offset() as u32, glib::Bytes::from_owned(text.into_bytes())))
        }

        fn caret_position(&self) -> u32 {
            self.buffer.borrow().as_ref().map_or(0, |b| b.iter_at_mark(&b.get_insert()).offset().max(0) as u32)
        }

        fn selection(&self) -> Vec<gtk::AccessibleTextRange> {
            let Some(buf) = self.buffer.borrow().clone() else { return Vec::new() };
            match buf.selection_bounds() {
                Some((s, e)) => vec![gtk::AccessibleTextRange::new(s.offset() as usize, (e.offset() - s.offset()) as usize)],
                None => Vec::new(),
            }
        }

        /// The character formatting at `offset`, as the attributes GTK names for
        /// assistive technology: `weight` 700 for bold, `style` italic,
        /// `underline` single and `strikethrough` true, each with the run of
        /// text it covers. A screen reader says "bold"; a test reads it.
        fn attributes(&self, offset: u32) -> Vec<(gtk::AccessibleTextRange, glib::GString, glib::GString)> {
            let Some(buf) = self.buffer.borrow().clone() else { return Vec::new() };
            if offset as i32 >= buf.char_count() {
                return Vec::new();
            }
            let at = buf.iter_at_offset(offset as i32);
            let mut out = Vec::new();
            for tag in at.tags() {
                let (name, value) = match tag.name().as_deref() {
                    Some("bold") => ("weight", "700"),
                    Some("italic") => ("style", "italic"),
                    Some("underline") => ("underline", "single"),
                    Some("strikethrough") => ("strikethrough", "true"),
                    _ => continue,
                };
                let mut start = at;
                if !start.starts_tag(Some(&tag)) {
                    start.backward_to_tag_toggle(Some(&tag));
                }
                let mut end = at;
                end.forward_to_tag_toggle(Some(&tag));
                let range = gtk::AccessibleTextRange::new(start.offset().max(0) as usize, (end.offset() - start.offset()).max(0) as usize);
                out.push((range, glib::GString::from(name), glib::GString::from(value)));
            }
            out
        }

        fn default_attributes(&self) -> Vec<(glib::GString, glib::GString)> {
            Vec::new()
        }
    }

    impl WidgetImpl for PageView {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            // The gap beside the pages gives way before a page is cut off.
            let stack = self.obj().page_stack();
            let (min, natural) = match orientation {
                gtk::Orientation::Horizontal => (stack.width(), stack.width() + 2.0 * GAP_PX),
                _ => (stack.height(), stack.height()),
            };
            (min.ceil() as i32, natural.ceil() as i32, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let typeset = self.typeset.borrow();
            let Some(typeset) = typeset.as_ref() else { return };
            let scale = obj.scale();
            // Only pages that intersect the visible area are drawn, except in
            // a render-lab capture, which paints pages outside the viewport.
            let visible = if suite_common::render_dump::active() { None } else { obj.visible_band() };
            let stack = obj.page_stack();
            let pages = match visible {
                Some((top, bottom)) => stack.visible(top, bottom),
                None => 0..stack.len(),
            };
            self.drawn.replace(pages.clone());
            for index in pages {
                let (x, y, w, h) = obj.page_rect_in(&stack, index);
                // A cairo node at (0, 0) moved by a transform node: GTK's
                // Broadway renderer draws a cairo node's content from (0, 0)
                // whatever its bounds (see PageContainer::snapshot).
                let node = gsk::CairoNode::new(&graphene::Rect::new(0.0, 0.0, (w + 4.0) as f32, (h + 4.0) as f32));
                let cr = node.draw_context();
                // Shadow, then paper.
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.12);
                cr.rectangle(2.0, 2.0, w, h);
                let _ = cr.fill();
                cr.set_source_rgb(1.0, 1.0, 1.0);
                cr.rectangle(0.0, 0.0, w, h);
                let _ = cr.fill();
                cr.rectangle(0.0, 0.0, w, h);
                cr.clip();
                cr.scale(scale, scale);
                let (caret, selection) = obj.caret_and_selection(typeset);
                // Selection behind the text, caret in front of it. Neither
                // is document content, so a render-lab capture leaves them
                // out.
                let chrome = !suite_common::render_dump::active();
                // Open comments: their text tinted, a mark in the margin.
                // Not document content either (print and PDF leave them
                // out, as LibreOffice's do).
                let marks = if chrome { typeset.comment_marks() } else { Vec::new() };
                draw_comment_tints(&cr, &marks, index);
                if chrome {
                    let (ar, ag, ab) = suite_common::accent_rgb(&*obj);
                    cr.set_source_rgba(ar, ag, ab, 0.30);
                    for (page, x, top, w, h) in &selection {
                        if *page == index {
                            cr.rectangle(*x, *top, *w, *h);
                        }
                    }
                    let _ = cr.fill();
                }
                typeset.draw_page(&cr, index);
                draw_comment_marks(&cr, &marks, index);
                // Misspelled words: the spell checker's tag on the buffer,
                // drawn as a red wave under each (#1894). Not document
                // content, so print, PDF and a capture leave it out.
                if chrome {
                    draw_error_underlines(&cr, &obj.error_underlines(typeset), index);
                }
                let visible = self.caret_on.get() || self.blink.borrow().is_none();
                if let (true, Some(c)) = (chrome && visible && obj.has_focus() && selection.is_empty(), caret) {
                    if c.page == index {
                        cr.set_source_rgb(0.0, 0.0, 0.0);
                        cr.rectangle(c.x_pt, c.top_pt, 1.0 / scale, c.height_pt);
                        let _ = cr.fill();
                    }
                }
                drop(cr);
                let to_page = gsk::Transform::new().translate(&graphene::Point::new(x as f32, y as f32));
                snapshot.append_node(gsk::TransformNode::new(&node, Some(&to_page)));
            }
        }
    }
}

/// Draw the misspelling waves on page `index`: `spans` are (page, x,
/// baseline, width) in points, as `Typeset::error_underlines` gives them.
fn draw_error_underlines(cr: &gtk::cairo::Context, spans: &[(usize, f64, f64, f64)], index: usize) {
    // A wave of 0.75 pt amplitude and 3 pt period, 1.5 pt below the
    // baseline: in the descent, clear of the letters, as GtkTextView's.
    const AMP: f64 = 0.75;
    const HALF: f64 = 1.5;
    let mut any = false;
    for (_, x, baseline, w) in spans.iter().filter(|s| s.0 == index) {
        let y = baseline + 1.5 + AMP;
        cr.move_to(*x, y);
        let mut at = 0.0;
        let mut up = true;
        while at < *w {
            let step = HALF.min(w - at);
            at += step;
            cr.line_to(x + at, if up { y - AMP } else { y + AMP });
            up = !up;
        }
        any = true;
    }
    if any {
        cr.set_source_rgb(0.88, 0.11, 0.14);
        cr.set_line_width(0.6);
        let _ = cr.stroke();
    }
}

/// The author's colour of a comment mark, as (r, g, b) in 0..1.
fn mark_color(m: &letters_core::layout::pango::CommentMark) -> (f64, f64, f64) {
    let (r, g, b) = letters_core::track::author_color(&m.author);
    (f64::from(r) / 65535.0, f64::from(g) / 65535.0, f64::from(b) / 65535.0)
}

/// Tint the text of the comments on page `index`, in points.
fn draw_comment_tints(cr: &gtk::cairo::Context, marks: &[letters_core::layout::pango::CommentMark], index: usize) {
    for m in marks {
        let (r, g, b) = mark_color(m);
        cr.set_source_rgba(r, g, b, 0.16);
        for (page, x, top, w, h) in &m.rects {
            if *page == index {
                cr.rectangle(*x, *top, *w, *h);
            }
        }
        let _ = cr.fill();
    }
}

/// A speech bubble in the margin beside each comment on page `index`; a
/// thread with replies has a second one behind it.
fn draw_comment_marks(cr: &gtk::cairo::Context, marks: &[letters_core::layout::pango::CommentMark], index: usize) {
    let (w, h) = letters_core::layout::pango::COMMENT_MARK_PT;
    for m in marks.iter().filter(|m| m.page == index) {
        let (r, g, b) = mark_color(m);
        let bubble = |x: f64, y: f64| {
            cr.new_sub_path();
            cr.arc(x + w - 2.0, y + 2.0, 2.0, -std::f64::consts::FRAC_PI_2, 0.0);
            cr.arc(x + w - 2.0, y + h - 4.0, 2.0, 0.0, std::f64::consts::FRAC_PI_2);
            cr.line_to(x + 5.0, y + h - 2.0);
            cr.line_to(x + 2.0, y + h);
            cr.line_to(x + 3.0, y + h - 2.0);
            cr.arc(x + 2.0, y + h - 4.0, 2.0, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
            cr.arc(x + 2.0, y + 2.0, 2.0, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
            cr.close_path();
        };
        let (x, y) = (m.x_pt, m.y_pt + 1.0);
        if m.count > 1 {
            cr.set_source_rgba(r, g, b, 0.45);
            bubble(x + 2.0, y - 2.0);
            let _ = cr.fill();
        }
        cr.set_source_rgb(r, g, b);
        bubble(x, y);
        let _ = cr.fill();
    }
}

glib::wrapper! {
    pub struct PageView(ObjectSubclass<imp::PageView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::AccessibleText, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for PageView {
    fn default() -> Self {
        Self::new()
    }
}

impl PageView {
    pub fn new() -> Self {
        glib::Object::builder().build()
    }

    /// Show `typeset`'s pages. `starts` maps its paragraphs to the buffer
    /// (`LiveModel::snapshot`).
    pub fn set_typeset(&self, typeset: Typeset, starts: Vec<usize>) {
        self.imp().typeset.replace(Some(typeset));
        self.imp().starts.replace(starts);
        self.queue_resize();
        self.queue_draw();
        self.emit_by_name::<()>("laid-out", &[]);
    }

    /// Lay out an edited version of the document, re-using the shaped
    /// paragraphs the edit did not touch. `revision` is the snapshot's: the
    /// view draws the revision it was given, and reports it back.
    pub fn update_document(&self, doc: letters_core::Document, opts: letters_core::layout::LayoutOptions, starts: Vec<usize>, revision: u64) {
        if let Some(t) = self.imp().typeset.borrow_mut().as_mut() {
            t.update(doc, opts);
            t.set_revision(revision);
        }
        self.imp().starts.replace(starts);
        self.queue_resize();
        self.queue_draw();
        self.emit_by_name::<()>("laid-out", &[]);
    }

    /// The `LiveModel` revision the laid-out pages were drawn from (0 with
    /// nothing laid out, or unpinned): print, thumbnails, PDF and headless
    /// export agree with the screen by sharing this revision.
    pub fn revision(&self) -> u64 {
        self.imp().typeset.borrow().as_ref().map_or(0, |t| t.revision())
    }

    /// Call `f` whenever the pages change.
    pub fn connect_laid_out(&self, f: impl Fn(&Self) + 'static) -> glib::SignalHandlerId {
        self.connect_local("laid-out", false, move |args| {
            f(&args[0].get::<Self>().expect("a page view"));
            None
        })
    }

    /// The buffer this view edits.
    pub fn buffer(&self) -> Option<gtk::TextBuffer> {
        self.imp().buffer.borrow().clone()
    }

    /// Show the caret and (re)start its blinking, as GtkTextView does: per
    /// the gtk-cursor-blink, -blink-time and -blink-timeout settings, and
    /// solid after the timeout, while unfocused, and in a render-lab
    /// capture (where it is left out altogether).
    pub fn restart_blink(&self) {
        let imp = self.imp();
        imp.caret_on.set(true);
        if let Some(id) = imp.blink.take() {
            id.remove();
        }
        self.queue_draw();
        let settings = self.settings();
        if !settings.is_gtk_cursor_blink() || !self.is_focus() || suite_common::render_dump::active() {
            return;
        }
        let period = std::time::Duration::from_millis((settings.gtk_cursor_blink_time().max(100) / 2) as u64);
        let timeout = settings.gtk_cursor_blink_timeout();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout.max(1) as u64);
        let view = self.downgrade();
        let id = glib::timeout_add_local(period, move || {
            let Some(view) = view.upgrade() else { return glib::ControlFlow::Break };
            let imp = view.imp();
            if std::time::Instant::now() >= deadline || !view.is_focus() {
                imp.caret_on.set(true);
                imp.blink.take();
                view.queue_draw();
                return glib::ControlFlow::Break;
            }
            imp.caret_on.set(!imp.caret_on.get());
            view.queue_draw();
            glib::ControlFlow::Continue
        });
        imp.blink.replace(Some(id));
    }

    /// Whether the caret is in the "on" phase of its blink.
    pub fn caret_visible(&self) -> bool {
        self.imp().caret_on.get() || self.imp().blink.borrow().is_none()
    }

    pub(crate) fn set_buffer(&self, buf: &gtk::TextBuffer) {
        self.imp().buffer.replace(Some(buf.clone()));
        self.update_property(&[
            gtk::accessible::Property::Label(&suite_common::i18n("Print Layout")),
            gtk::accessible::Property::MultiLine(true),
        ]);
        // Tell assistive technologies what changed, as GtkTextView does.
        let v = self.downgrade();
        buf.connect_insert_text(move |_, at, text| {
            if let Some(v) = v.upgrade() {
                let start = at.offset().max(0) as u32;
                v.update_contents(gtk::AccessibleTextContentChange::Insert, start, start + text.chars().count() as u32);
            }
        });
        let v = self.downgrade();
        buf.connect_delete_range(move |_, s, e| {
            if let Some(v) = v.upgrade() {
                v.update_contents(gtk::AccessibleTextContentChange::Remove, s.offset().max(0) as u32, e.offset().max(0) as u32);
            }
        });
        // The spell checker re-tags after each edit, on idle: redraw then,
        // or the waves lag a keystroke behind (#1894).
        let redraw = |v: &glib::WeakRef<Self>, tag: &gtk::TextTag| {
            if tag.name().as_deref() == Some("spelling-error") {
                if let Some(v) = v.upgrade() {
                    v.queue_draw();
                }
            }
        };
        let v = self.downgrade();
        buf.connect_apply_tag(move |_, tag, _, _| redraw(&v, tag));
        let v = self.downgrade();
        buf.connect_remove_tag(move |_, tag, _, _| redraw(&v, tag));
        let v = self.downgrade();
        buf.connect_mark_set(move |_, _, mark| {
            let Some(v) = v.upgrade() else { return };
            match mark.name().as_deref() {
                Some("insert") => v.update_caret_position(),
                Some("selection_bound") => v.update_selection_bound(),
                _ => {}
            }
        });
    }

    /// The document position of buffer offset `off`.
    fn text_pos(&self, typeset: &Typeset, off: usize) -> TextPos {
        let (para, offset) = crate::bridge::paragraph_offset(typeset.document(), &self.imp().starts.borrow(), off);
        TextPos { para, offset }
    }

    /// The buffer offset of document position `pos`.
    fn buffer_off(&self, typeset: &Typeset, pos: TextPos) -> Option<usize> {
        let para = typeset.document().paragraphs.get(pos.para)?;
        let start = *self.imp().starts.borrow().get(pos.para)?;
        Some(crate::bridge::buffer_offset(para, start, pos.offset))
    }

    /// The buffer's misspelled words, as the spell checker tagged them
    /// (`spelling-error`): buffer offset ranges, in order.
    fn spelling_ranges(&self) -> Vec<(usize, usize)> {
        let Some(buf) = self.buffer() else { return Vec::new() };
        let Some(tag) = buf.tag_table().lookup("spelling-error") else { return Vec::new() };
        let mut out = Vec::new();
        let mut it = buf.start_iter();
        if !it.starts_tag(Some(&tag)) && !it.has_tag(&tag) && !it.forward_to_tag_toggle(Some(&tag)) {
            return out;
        }
        loop {
            let start = it.offset().max(0) as usize;
            if !it.forward_to_tag_toggle(Some(&tag)) {
                // A word tagged to the buffer's end.
                let end = buf.end_iter().offset().max(0) as usize;
                if end > start {
                    out.push((start, end));
                }
                break;
            }
            out.push((start, it.offset().max(0) as usize));
            if !it.forward_to_tag_toggle(Some(&tag)) {
                break;
            }
        }
        out
    }

    /// Where the misspelling waves go: (page, x, baseline, width) in points.
    pub(crate) fn error_underlines(&self, typeset: &Typeset) -> Vec<(usize, f64, f64, f64)> {
        self.spelling_ranges()
            .into_iter()
            .flat_map(|(s, e)| typeset.error_underlines(self.text_pos(typeset, s), self.text_pos(typeset, e)))
            .collect()
    }

    /// Caret and selection rectangles for the buffer's current marks.
    fn caret_and_selection(
        &self,
        typeset: &Typeset,
    ) -> (Option<letters_core::layout::pango::Caret>, Vec<letters_core::layout::pango::SelectionRect>) {
        let Some(buf) = self.buffer() else { return (None, Vec::new()) };
        let insert = buf.iter_at_mark(&buf.get_insert()).offset().max(0) as usize;
        let bound = buf.iter_at_mark(&buf.selection_bound()).offset().max(0) as usize;
        let caret = typeset.caret(self.text_pos(typeset, insert));
        let selection = if insert == bound {
            Vec::new()
        } else {
            typeset.selection_rects(self.text_pos(typeset, insert), self.text_pos(typeset, bound))
        };
        (caret, selection)
    }

    /// The page under widget point (`x`, `y`), and the point in that page's
    /// points. A point between pages belongs to the nearer one.
    fn page_point(&self, x: f64, y: f64) -> Option<(usize, f64, f64)> {
        let stack = self.page_stack();
        let page = stack.nearest(y)?;
        let (px, py, _, _) = self.page_rect_in(&stack, page);
        let s = self.scale();
        Some((page, (x - px) / s, (y - py) / s))
    }

    /// The buffer offset nearest to widget point (`x`, `y`).
    pub fn buffer_offset_at(&self, x: f64, y: f64) -> Option<usize> {
        let typeset = self.imp().typeset.borrow();
        let typeset = typeset.as_ref()?;
        let (page, xp, yp) = self.page_point(x, y)?;
        let pos = typeset.hit_test(page, xp, yp)?;
        self.buffer_off(typeset, pos)
    }

    /// The buffer offset where the comment whose margin mark is under
    /// widget point (`x`, `y`) starts, if one is.
    pub fn comment_at(&self, x: f64, y: f64) -> Option<usize> {
        let typeset = self.imp().typeset.borrow();
        let typeset = typeset.as_ref()?;
        let (page, xp, yp) = self.page_point(x, y)?;
        let (w, h) = letters_core::layout::pango::COMMENT_MARK_PT;
        let m = typeset
            .comment_marks()
            .into_iter()
            .find(|m| m.page == page && (m.x_pt - 2.0..=m.x_pt + w + 4.0).contains(&xp) && (m.y_pt - 2.0..=m.y_pt + h + 2.0).contains(&yp))?;
        self.buffer_off(typeset, m.from)
    }

    /// The caret box for buffer offset `off`, in widget pixels: (x, y, h).
    pub fn caret_rect(&self, off: usize) -> Option<(f64, f64, f64)> {
        let typeset = self.imp().typeset.borrow();
        let typeset = typeset.as_ref()?;
        let c = typeset.caret(self.text_pos(typeset, off))?;
        let (px, py, _, _) = self.page_rect(c.page);
        let s = self.scale();
        Some((px + c.x_pt * s, py + c.top_pt * s, c.height_pt * s))
    }

    /// The buffer offset one line above (`dir` < 0) or below the caret at
    /// `off`, keeping its x: the next line's nearest position, across page
    /// boundaries. `None` at the first or last line.
    pub fn offset_on_adjacent_line(&self, off: usize, dir: i32) -> Option<usize> {
        let (x, y, h) = self.caret_rect(off)?;
        // Step past the gap between pages too.
        for step in [h * 0.75, h + GAP_PX + 4.0] {
            let ty = if dir < 0 { y - step * 0.5 - 1.0 } else { y + h + step * 0.5 };
            let target = self.buffer_offset_at(x, ty)?;
            if let Some((_, ny, _)) = self.caret_rect(target) {
                if (dir < 0 && ny < y - 0.5) || (dir > 0 && ny > y + 0.5) {
                    return Some(target);
                }
            }
        }
        None
    }

    /// The buffer offsets of the start and end of the laid-out line holding
    /// the caret at `off` (Home and End).
    pub fn line_bounds(&self, off: usize) -> Option<(usize, usize)> {
        let (_, y, h) = self.caret_rect(off)?;
        let mid = y + h / 2.0;
        Some((self.buffer_offset_at(-1e6, mid)?, self.buffer_offset_at(1e6, mid)?))
    }

    /// Write the pages this view shows as a PDF (the render lab compares its
    /// pages with the view's, pixel by pixel).
    pub fn write_pdf(&self, path: &std::path::Path) -> Result<(), String> {
        match self.imp().typeset.borrow().as_ref() {
            Some(t) => t.write_pdf(path),
            None => Err("nothing laid out yet".into()),
        }
    }

    /// Number of laid-out pages (0 before the first layout).
    pub fn page_count(&self) -> usize {
        self.imp().typeset.borrow().as_ref().map_or(0, |t| t.tree().pages.len())
    }

    /// Size of page `index` in points.
    pub fn page_size_pt(&self, index: usize) -> Option<(f64, f64)> {
        let typeset = self.imp().typeset.borrow();
        typeset.as_ref()?.tree().pages.get(index).map(|p| (p.width_pt, p.height_pt))
    }

    /// Draw page `index` on white paper at the context's origin, `scale`
    /// pixels per point: the laid-out page, without caret or selection (a
    /// page thumbnail is the same render tree drawn small).
    pub fn draw_page_at(&self, cr: &gtk::cairo::Context, index: usize, scale: f64) -> bool {
        let typeset = self.imp().typeset.borrow();
        let Some(typeset) = typeset.as_ref() else { return false };
        let Some(page) = typeset.tree().pages.get(index) else { return false };
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.rectangle(0.0, 0.0, page.width_pt * scale, page.height_pt * scale);
        let _ = cr.fill_preserve();
        cr.clip();
        cr.scale(scale, scale);
        typeset.draw_page(cr, index);
        true
    }

    /// The page holding the caret at buffer offset `off`.
    pub fn page_of_offset(&self, off: usize) -> Option<usize> {
        let typeset = self.imp().typeset.borrow();
        let typeset = typeset.as_ref()?;
        typeset.caret(self.text_pos(typeset, off)).map(|c| c.page)
    }

    /// Scroll the view's scrolled window to the top of page `index`.
    pub fn scroll_to_page(&self, index: usize) {
        let (_, y, _, _) = self.page_rect(index);
        if let Some(adj) = self.parent().and_then(|p| p.downcast::<gtk::Viewport>().ok()).and_then(|vp| vp.vadjustment()) {
            adj.set_value((y - GAP_PX / 2.0).max(0.0));
        }
    }

    /// Scroll so the line at buffer offset `off` is at the top of the view,
    /// or as near it as the document's end allows.
    pub fn scroll_to_top(&self, off: usize) {
        const ABOVE_PX: f64 = 24.0;
        let Some((_, y, _)) = self.caret_rect(off) else { return };
        if let Some(adj) = self.parent().and_then(|p| p.downcast::<gtk::Viewport>().ok()).and_then(|vp| vp.vadjustment()) {
            adj.set_value((y - ABOVE_PX).max(0.0));
        }
    }

    /// Where the first page's text starts, in this widget's pixels, when the
    /// widget is `width` wide.
    fn text_left(&self, width: f64) -> f64 {
        let typeset = self.imp().typeset.borrow();
        let Some(page) = typeset.as_ref().and_then(|t| t.tree().pages.first()) else { return 0.0 };
        let s = self.scale();
        (width - page.width_pt * s) / 2.0 + page.geometry.margin_left_pt * s
    }

    /// Keep the page's text in sight when the view is about to be `width`
    /// wide, scrolled by `adj`, and that is a new amount of room (a sidebar
    /// opened, the window narrowed, the zoom changed). Scrolling by hand
    /// stays where it is put until the room changes again.
    ///
    /// Called before the scrolled window is allocated: once it has been, a
    /// new value would not move the page until the next allocation.
    pub fn rest_on_text(&self, adj: &gtk::Adjustment, width: i32) {
        let width = f64::from(width);
        let content = self.page_stack().width().ceil().max(width);
        if self.imp().room.replace((content, width)) == (content, width) {
            return;
        }
        let at = letters_core::layout::resting_scroll(content, width, self.text_left(content));
        adj.configure(at, 0.0, content, adj.step_increment(), adj.page_increment(), width);
    }

    /// Draw again when `adj`, the vertical adjustment, brings a page into the
    /// viewport that the last snapshot left out: scrolling alone re-uses what
    /// was drawn, and showed the bare backdrop there.
    pub fn redraw_for(&self, adj: &gtk::Adjustment) {
        let view = self.downgrade();
        let check = move |_: &gtk::Adjustment| {
            let Some(view) = view.upgrade() else { return };
            let Some((top, bottom)) = view.visible_band() else { return };
            let now = view.page_stack().visible(top, bottom);
            let missing = {
                let drawn = view.imp().drawn.borrow();
                now.start < drawn.start || now.end > drawn.end
            };
            if missing {
                view.queue_draw();
            }
        };
        adj.connect_value_changed(check.clone());
        adj.connect_changed(check);
    }

    /// Zoom percentage; 100 is physical size.
    pub fn set_zoom(&self, percent: f64) {
        self.imp().zoom.set(percent.clamp(25.0, 400.0));
        self.queue_resize();
    }

    pub fn zoom(&self) -> f64 {
        self.imp().zoom.get()
    }

    /// Pixels per point at the current zoom.
    pub fn scale(&self) -> f64 {
        PX_PER_PT * self.imp().zoom.get() / 100.0
    }

    /// The pages in pixels, stacked top to bottom with their gaps: one
    /// pass over the pages, then lookups (#1282).
    fn page_stack(&self) -> letters_core::layout::PageStack {
        let s = self.scale();
        self.imp().typeset.borrow().as_ref().map(|t| t.tree().page_stack(s, GAP_PX)).unwrap_or_default()
    }

    /// Rectangle (x, y, w, h) of page `index` in this widget's coordinates:
    /// pages stacked top to bottom, each centred horizontally.
    pub fn page_rect(&self, index: usize) -> (f64, f64, f64, f64) {
        self.page_rect_in(&self.page_stack(), index)
    }

    /// Every page's [`Self::page_rect`], from one stack.
    pub fn page_rects(&self) -> Vec<(f64, f64, f64, f64)> {
        let stack = self.page_stack();
        (0..stack.len()).map(|i| self.page_rect_in(&stack, i)).collect()
    }

    fn page_rect_in(&self, stack: &letters_core::layout::PageStack, index: usize) -> (f64, f64, f64, f64) {
        let width = f64::from(self.width()).max(stack.width());
        let (w, h) = stack.size(index);
        (((width - w) / 2.0).floor(), stack.top(index).floor(), w, h)
    }

    /// The vertical band of this widget visible through its scrolled
    /// window's viewport, if it has one.
    fn visible_band(&self) -> Option<(f64, f64)> {
        let viewport = self.parent()?.downcast::<gtk::Viewport>().ok()?;
        let adj = viewport.vadjustment()?;
        Some((adj.value(), adj.value() + adj.page_size()))
    }
}

/// Decode an image for the page view through GdkTexture, which reads every
/// format GTK can (the core's own loader reads PNG only), and an Enhanced
/// Metafile through `suite_common::emf`, which GTK cannot.
pub fn load_image(path: &str) -> Option<cairo::ImageSurface> {
    if let Some(surface) = load_emf(path) {
        return Some(surface);
    }
    let texture = gtk::gdk::Texture::from_filename(path).ok()?;
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, texture.width(), texture.height()).ok()?;
    let stride = surface.stride() as usize;
    {
        // GdkTexture::download writes premultiplied native-endian ARGB,
        // which is Cairo's ARGB32.
        let mut data = surface.data().ok()?;
        texture.download(&mut data, stride);
    }
    surface.mark_dirty();
    Some(surface)
}

/// An EMF picture (a diagram Word kept as a metafile), drawn sharp at
/// `suite_common::emf::MAX_SIDE` across. `None` for anything else.
fn load_emf(path: &str) -> Option<cairo::ImageSurface> {
    use std::io::Read;
    let mut head = [0u8; 44];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if !suite_common::emf::is_emf(&head) || std::fs::metadata(path).ok()?.len() > 64 << 20 {
        return None;
    }
    suite_common::emf::render(&std::fs::read(path).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use letters_core::layout::LayoutOptions;
    use letters_core::model::Document;
    use suite_common::gtk_test::run as gtk_test;

    #[test]
    fn pages_stack_at_physical_size() {
        gtk_test(|| {
            let v = PageView::new();
            assert_eq!(v.page_count(), 0);
            let text = "Line of text.\n".repeat(120);
            let opts = LayoutOptions {
                page: letters_core::model::PageGeometry { width_pt: 612.0, height_pt: 792.0, ..Default::default() },
                ..Default::default()
            };
            v.set_typeset(Typeset::new(Document::from_plain_text(&text), opts), Vec::new());
            assert!(v.page_count() >= 2, "120 lines need more than one page");
            let (_, y0, w0, h0) = v.page_rect(0);
            let (_, y1, _, _) = v.page_rect(1);
            let close = |a: f64, b: f64| (a - b).abs() < 1.0;
            assert!(close(w0, 816.0) && close(h0, 1056.0), "100% is 96 dpi: Letter is 816x1056 px, got {w0}x{h0}");
            assert!(close(y1, y0 + h0 + GAP_PX), "pages stack with one gap: {y0} {h0} {y1}");
            v.set_zoom(50.0);
            assert!(close(v.page_rect(0).2, 408.0));
        });
    }

    /// With less room than the page, the view rests on the page's text, not
    /// its left edge; coming back to the document keeps the place; and a
    /// page scrolled to is drawn.
    #[test]
    fn a_narrow_view_rests_on_the_text_and_draws_where_it_scrolls() {
        gtk_test(|| {
            let settle = || {
                let end = std::time::Instant::now() + std::time::Duration::from_millis(200);
                while std::time::Instant::now() < end {
                    glib::MainContext::default().iteration(false);
                }
            };
            let pc = crate::page_container::PageContainer::new();
            let v = pc.attach_page_view();
            v.set_focusable(true);
            let geometry = letters_core::model::PageGeometry { width_pt: 525.0, height_pt: 792.0, margin_left_pt: 72.0, ..Default::default() };
            let text = "Line of text.\n".repeat(400);
            let starts = (0..401).map(|i| i * 14).collect();
            v.set_typeset(Typeset::new(Document::from_plain_text(&text), LayoutOptions { page: geometry, ..Default::default() }), starts);
            let button = gtk::Button::new();
            let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
            pc.set_vexpand(true);
            column.append(&pc);
            column.append(&button);
            let win = gtk::Window::builder().child(&column).default_width(600).default_height(400).build();
            win.present();
            settle();
            let scroll = v.parent().and_downcast::<gtk::Viewport>().unwrap();
            let (h, vert) = (scroll.hadjustment().unwrap(), scroll.vadjustment().unwrap());
            assert_eq!((h.upper(), h.page_size()), (700.0, 600.0), "the page, its side gaps given up");
            assert_eq!(h.value(), 50.0, "both margins cut evenly");
            let drawn = v.compute_point(&pc, &graphene::Point::new(0.0, 0.0)).unwrap().x();
            assert_eq!(drawn, -50.0, "and drawn there");

            v.scroll_to_top(300 * 14);
            settle();
            let page = v.page_of_offset(300 * 14).unwrap();
            assert!(page > 1 && v.imp().drawn.borrow().contains(&page), "the page scrolled to is drawn");
            let (_, y, _) = v.caret_rect(300 * 14).unwrap();
            assert!((y - vert.value() - 24.0).abs() < 1.0, "its line is at the top");

            let place = (h.value(), vert.value());
            button.grab_focus();
            v.grab_focus();
            settle();
            assert_eq!((h.value(), vert.value()), place, "focus does not scroll");
            win.destroy();
        });
    }

    /// A thumbnail is the laid-out page drawn small, and the view knows
    /// which page a buffer offset is on; each new layout is announced.
    #[test]
    fn thumbnails_draw_the_laid_out_pages() {
        gtk_test(|| {
            let v = PageView::new();
            let announced = std::rc::Rc::new(Cell::new(0));
            let a = announced.clone();
            v.connect_laid_out(move |_| a.set(a.get() + 1));
            let text = "Line of text.\n".repeat(120);
            let doc = Document::from_plain_text(&text);
            let starts: Vec<usize> = (0..120).map(|i| i * 14).collect();
            v.set_typeset(Typeset::new(doc, LayoutOptions::default()), starts);
            assert_eq!(announced.get(), 1);
            assert_eq!(v.page_of_offset(0), Some(0));
            assert_eq!(v.page_of_offset(119 * 14), Some(v.page_count() - 1));
            let (w, h) = v.page_size_pt(0).unwrap();
            let k = 100.0 / w;
            let surface = gtk::cairo::ImageSurface::create(gtk::cairo::Format::Rgb24, 100, (h * k).ceil() as i32).unwrap();
            let cr = gtk::cairo::Context::new(&surface).unwrap();
            assert!(v.draw_page_at(&cr, 0, k));
            assert!(!v.draw_page_at(&cr, 99, k), "no such page");
            drop(cr);
            let data = surface.take_data().unwrap();
            assert!(data.iter().any(|b| *b < 200), "the page's text is drawn");
            assert!(data.iter().filter(|b| **b == 255).count() > data.len() / 2, "on white paper");
        });
    }

    /// The view reports the revision it drew (LET-004): `set_typeset`
    /// carries the snapshot's, and `update_document` re-pins it — a
    /// thumbnail, print or PDF drawn from this view is the same revision
    /// as the screen.
    #[test]
    fn the_view_reports_the_revision_it_drew() {
        gtk_test(|| {
            let v = PageView::new();
            assert_eq!(v.revision(), 0, "nothing laid out yet");
            let doc = Document::from_plain_text("one\ntwo");
            let mut first = Typeset::new(doc.clone(), LayoutOptions::default());
            first.set_revision(7);
            v.set_typeset(first, vec![0, 4]);
            assert_eq!(v.revision(), 7);
            v.update_document(doc, LayoutOptions::default(), vec![0, 4], 8);
            assert_eq!(v.revision(), 8, "an edited layout re-pins its snapshot's revision");
        });
    }

    /// The spell checker's tagged words get a red wave in the page view
    /// (#1894): the view reads the `spelling-error` ranges off the buffer,
    /// places one span under each word, and draws it in red.
    #[test]
    fn misspelled_words_get_a_red_wave() {
        gtk_test(|| {
            let v = PageView::new();
            let buf = gtk::TextBuffer::new(None);
            buf.set_text("teh quik brown fox");
            let tag = gtk::TextTag::builder().name("spelling-error").build();
            buf.tag_table().add(&tag);
            v.set_buffer(&buf);
            let doc = Document::from_plain_text("teh quik brown fox");
            v.set_typeset(Typeset::new(doc, LayoutOptions::default()), vec![0]);
            let spans_now = || v.error_underlines(v.imp().typeset.borrow().as_ref().unwrap());
            assert!(spans_now().is_empty(), "nothing tagged yet");
            buf.apply_tag(&tag, &buf.iter_at_offset(0), &buf.iter_at_offset(3));
            buf.apply_tag(&tag, &buf.iter_at_offset(4), &buf.iter_at_offset(8));
            assert_eq!(v.spelling_ranges(), vec![(0, 3), (4, 8)]);
            let spans = spans_now();
            assert_eq!(spans.len(), 2, "one wave under each word: {spans:?}");
            assert!(spans[0].1 < spans[1].1 && spans.iter().all(|s| s.0 == 0 && s.3 > 0.0));
            // Drawn in red, under the words.
            let surface = gtk::cairo::ImageSurface::create(gtk::cairo::Format::Rgb24, 700, 200).unwrap();
            let cr = gtk::cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            let _ = cr.paint();
            draw_error_underlines(&cr, &spans, 0);
            draw_error_underlines(&cr, &spans, 1);
            drop(cr);
            let stride = surface.stride() as usize;
            let data = surface.take_data().unwrap();
            let red = (0..data.len() / 4).filter(|p| {
                let (b, g, r) = (data[p * 4], data[p * 4 + 1], data[p * 4 + 2]);
                r > 150 && g < 150 && b < 150
            });
            let rows: Vec<usize> = red.map(|p| p * 4 / stride).collect();
            assert!(!rows.is_empty(), "the waves are red");
            let baseline = spans[0].2;
            assert!(rows.iter().all(|r| (*r as f64) > baseline && (*r as f64) < baseline + 5.0), "just below the baseline");
        });
    }
}
