// SPDX-License-Identifier: GPL-3.0-or-later
//
// theme_ui.rs — document themes in the window (letters_core::theme).
//
// `app.document-theme` opens the suite's theme chooser over the active
// document: "No Theme" and the eight built-in themes, each previewed as a
// small page laid out and drawn by the page view's own engine. Apply is one
// undo step on the live model.

use gtk4::{self as gtk, prelude::*};
use letters_core::layout::{pango::Typeset, LayoutOptions};
use letters_core::model::{BaseFont, PageGeometry};
use letters_core::{theme, Document};
use libadwaita as adw;
use suite_common::i18n;
use suite_common::theme_chooser::{drawn_preview, Choice, Chooser};

const PREVIEW_H: i32 = 158;
/// The preview's page, in points: as wide as it takes for its text to stay
/// readable at a tile's size.
const PAGE_W: f64 = 330.0;

/// Put the document of `buf` in theme `index` of `theme::themes()`, or in
/// none, as one undo step. `false` when there was nothing to change.
fn apply(buf: &gtk::TextBuffer, index: Option<usize>, plain: &BaseFont) -> bool {
    let Some(live) = crate::live::of(buf) else { return false };
    let t = index.and_then(|i| theme::themes().get(i));
    let done = live.borrow_mut().edit_with(buf, |doc| theme::apply(doc, t, plain));
    crate::live::sync_actions(buf);
    done
}

/// A short page in theme `t`.
fn sample(t: Option<&suite_common::themes::SuiteTheme>, plain: &BaseFont) -> Document {
    let mut doc = Document::from_plain_text(&[i18n("Field Notes"), i18n("Spring on the coast"), i18n("Arrival"), i18n("The harbour was quiet when we came in, and the light was already going.")].join("\n"));
    doc.base_font = plain.clone();
    for (p, name) in doc.paragraphs.iter_mut().zip(["Title", "Subtitle", "Heading 1"]) {
        p.style = crate::style_picker::restyled(&p.style, name);
    }
    if t.is_some() {
        let ops = theme::apply(&doc, t, plain);
        let _ = letters_core::edit::apply_all(&mut doc, &ops);
    }
    let margin = 30.0;
    doc.page = Some(PageGeometry {
        width_pt: PAGE_W,
        height_pt: 700.0,
        margin_top_pt: margin,
        margin_bottom_pt: margin,
        margin_left_pt: margin,
        margin_right_pt: margin,
        ..Default::default()
    });
    doc
}

fn preview(t: Option<&suite_common::themes::SuiteTheme>, plain: &BaseFont) -> gtk::Widget {
    let doc = sample(t, plain);
    let opts = LayoutOptions::default().for_document(&doc);
    let page = Typeset::new(doc, opts);
    drawn_preview(PREVIEW_H, move |cr, w, _| {
        cr.set_source_rgb(1.0, 1.0, 1.0);
        let _ = cr.paint();
        let k = f64::from(w) / PAGE_W;
        cr.scale(k, k);
        page.draw_page(cr, 0);
    })
    .upcast()
}

fn show(parent: &impl IsA<gtk::Widget>, buf: &gtk::TextBuffer, plain: BaseFont) {
    let Some(live) = crate::live::of(buf) else { return };
    let current = theme::of(live.borrow().document());
    let selected = current.and_then(|c| theme::themes().iter().position(|t| t == c)).map_or(0, |i| i + 1);
    let none = Choice {
        name: i18n("No Theme"),
        description: i18n("Your own font, with plain headings"),
        preview: Some(preview(None, &plain)),
    };
    let choices = std::iter::once(none)
        .chain(theme::themes().iter().map(|t| Choice { name: t.name.into(), description: i18n(t.description), preview: Some(preview(Some(t), &plain)) }))
        .collect();
    let chooser = Chooser { title: &i18n("Document Theme"), action: &i18n("_Apply"), choices, selected, settings: None };
    let buf = buf.clone();
    chooser.present(parent, move |chosen| {
        apply(&buf, chosen.checked_sub(1), &plain);
    });
}

/// Register the document theme action.
pub fn register_actions(app: &adw::Application, tv: &adw::TabView, settings: &gtk::gio::Settings) {
    let action = gtk::gio::SimpleAction::new("document-theme", None);
    let (tv, settings) = (tv.clone(), settings.clone());
    action.connect_activate(move |_, _| {
        let Some(buf) = crate::dialogs::active_buffer(&tv) else { return };
        let plain = crate::doc_tab::preferred_base_font(&settings.string("font")).unwrap_or_default();
        show(&tv, &buf, plain);
    });
    app.add_action(&action);
    suite_common::actions::register_labels(&[("app.document-theme", &i18n("Document Theme…"))]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use suite_common::gtk_test::run as gtk_test;

    fn open(doc: &Document) -> (gtk::TextBuffer, std::rc::Rc<std::cell::RefCell<crate::live::LiveModel>>) {
        let buf = gtk::TextBuffer::new(None);
        crate::actions::register_formatting_tags(&buf);
        let live = crate::live::LiveModel::attach(&buf, Document::default());
        crate::bridge::load_document(doc, &buf);
        (buf, live)
    }

    #[test]
    fn a_theme_is_one_undo_step_and_the_views_hear_of_it() {
        gtk_test(|| {
            // Only the look changes: an empty paragraph has text to dress
            // too, so the plain page's one line is enough.
            let (buf, live) = open(&sample(None, &BaseFont::default()));
            let before = live.borrow().document().clone();
            let heard = std::rc::Rc::new(std::cell::Cell::new(0));
            let h = heard.clone();
            buf.connect_changed(move |_| h.set(h.get() + 1));
            assert!(apply(&buf, Some(2), &BaseFont::default()));
            assert_eq!(theme::of(live.borrow().document()).map(|t| t.name), Some("Lagoon"));
            assert!(heard.get() > 0);
            crate::live::undo(&buf, false);
            assert_eq!(*live.borrow().document(), before);
        });
    }

    #[test]
    fn a_look_without_a_text_change_still_reaches_the_views() {
        gtk_test(|| {
            let (buf, live) = open(&Document::from_plain_text("one"));
            let heard = std::rc::Rc::new(std::cell::Cell::new(false));
            let h = heard.clone();
            buf.connect_changed(move |_| h.set(true));
            let look = letters_core::edit::Op::SetLook { base_font: BaseFont { family: Some("Serif".into()), size_hp: Some(30) }, heading_styles: Vec::new() };
            assert!(live.borrow_mut().edit_with(&buf, |_| vec![look]));
            assert!(heard.get(), "the page view follows the buffer's changed signal");
        });
    }

    #[test]
    fn a_paragraph_made_a_heading_wears_the_theme() {
        gtk_test(|| {
            let (buf, live) = open(&Document::from_plain_text("one\ntwo"));
            apply(&buf, Some(0), &BaseFont::default());
            buf.place_cursor(&buf.end_iter());
            assert!(crate::style_picker::apply(&buf, "Heading 1"));
            let doc = live.borrow().document().clone();
            assert!(doc.paragraphs[1].style.space_before_pt > 10.0);
            assert_eq!(doc.paragraphs[0].style.space_before_pt, 0.0);
        });
    }
}
