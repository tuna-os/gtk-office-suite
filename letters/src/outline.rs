// SPDX-License-Identifier: GPL-3.0-or-later
//
// outline.rs — the document sidebar: the outline (DESIGN-UI, Docs: "a
// document outline sidebar built from headings") beside the page
// thumbnails (thumbnails.rs), one AdwViewSwitcher apart.
//
// An AdwOverlaySplitView at the start of the window. Its list is the active
// document's headings (and Title/Subtitle), read from the live model with
// `letters_core::review::table_of_contents` — the same entries a table of
// contents uses — indented by level. It follows edits in either view, marks
// the section the caret is in, and a click (or Enter) moves the caret to
// that heading in the visible view.

use gtk4::{self as gtk, prelude::*};
use libadwaita as adw;
use std::cell::RefCell;
use std::rc::Rc;

/// One outline row per heading: (level, text) is what is shown.
type Entries = Vec<(u8, String, usize)>;

fn row(level: u8, title: &str) -> gtk::ListBoxRow {
    let label = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .margin_start(i32::from(level.clamp(1, 6) - 1) * 14)
        .build();
    if level == 1 {
        label.add_css_class("heading");
    }
    let row = gtk::ListBoxRow::new();
    row.set_child(Some(&label));
    row.set_tooltip_text(Some(title));
    row
}

/// The index of the section containing buffer offset `caret`.
fn section_at(entries: &Entries, caret: usize) -> Option<usize> {
    entries.iter().rposition(|(_, _, start)| *start <= caret)
}

/// Hide the sidebar when it covers the document, as it does in a narrow
/// window: `row`, one of its rows, was chosen to go somewhere in there.
pub fn close_overlay(row: &gtk::ListBoxRow) {
    let split = row.ancestor(adw::OverlaySplitView::static_type()).and_downcast::<adw::OverlaySplitView>();
    if let Some(split) = split.filter(|s| s.is_collapsed()) {
        split.set_show_sidebar(false);
    }
}

/// Scroll `list` to its selected row, once that row has been laid out.
pub fn reveal_selected(list: &gtk::ListBox) {
    let Some(row) = list.selected_row() else { return };
    list.add_tick_callback(move |list, _| {
        // Superseded by a later selection, which has its own callback.
        if list.selected_row().as_ref() != Some(&row) {
            return gtk::glib::ControlFlow::Break;
        }
        if row.height() == 0 {
            return gtk::glib::ControlFlow::Continue;
        }
        if let Some(viewport) = list.parent().and_downcast::<gtk::Viewport>() {
            viewport.scroll_to(&row, None);
        }
        gtk::glib::ControlFlow::Break
    });
}

/// A window made narrow hides the sidebar rather than cover the document,
/// and made wide again shows it only if it was open. Unpinned, the split
/// view opens it on every widening, asked for or not.
fn keep_choice_across_widths(split: &adw::OverlaySplitView) {
    let open_when_wide = std::cell::Cell::new(false);
    split.connect_collapsed_notify(move |s| {
        if s.is_collapsed() {
            open_when_wide.set(s.shows_sidebar());
            s.set_show_sidebar(false);
        } else if open_when_wide.get() {
            s.set_show_sidebar(true);
        }
    });
}

/// The split view holding `content` with the outline as its sidebar
/// (hidden), plus a header toggle and the app action `toggle-outline`.
pub fn build(
    tv: &adw::TabView,
    content: &impl IsA<gtk::Widget>,
    header: &adw::HeaderBar,
    app: &adw::Application,
    breakpoints: &[&adw::Breakpoint],
    documents: &gtk::Stack,
) -> adw::OverlaySplitView {
    let list = gtk::ListBox::new();
    list.add_css_class("navigation-sidebar");
    list.update_property(&[gtk::accessible::Property::Label("Outline")]);
    let empty = adw::StatusPage::builder()
        .title("No Headings")
        .description("Headings you add appear here.")
        .icon_name("view-list-symbolic")
        .build();
    empty.add_css_class("compact");
    let stack = gtk::Stack::new();
    let scroll = gtk::ScrolledWindow::builder().child(&list).vexpand(true).build();
    stack.add_named(&scroll, Some("list"));
    stack.add_named(&empty, Some("empty"));
    // Two views of the document: its headings, and its pages drawn small.
    let views = adw::ViewStack::new();
    views.add_titled_with_icon(&stack, Some("outline"), "Outline", "view-list-symbolic");
    views.add_titled_with_icon(&crate::thumbnails::build(tv), Some("pages"), "Pages", "view-paged-symbolic");
    views.add_titled_with_icon(&crate::review_ui::changes_view(tv), Some("changes"), "Changes", "document-edit-symbolic");
    views.add_titled_with_icon(&crate::comments_ui::comments_view(tv), Some("comments"), "Comments", "office-comment-symbolic");
    // Narrow: each label under its icon. Side by side, four of them never
    // fitted the sidebar and every label was cut to "…".
    let switcher = adw::ViewSwitcher::builder().stack(&views).policy(adw::ViewSwitcherPolicy::Narrow).build();
    let sidebar = adw::ToolbarView::new();
    let title = adw::HeaderBar::builder()
        .title_widget(&switcher)
        .show_end_title_buttons(false)
        .show_start_title_buttons(false)
        .build();
    sidebar.add_top_bar(&title);
    sidebar.set_content(Some(&views));

    let split = adw::OverlaySplitView::builder()
        .sidebar_position(gtk::PackType::Start)
        .show_sidebar(false)
        .pin_sidebar(true)
        // Four switcher labels, uncut.
        .min_sidebar_width(275.0)
        .max_sidebar_width(320.0)
        .content(content)
        .sidebar(&sidebar)
        .build();
    for b in breakpoints {
        b.add_setter(&split, "collapsed", Some(&true.to_value()));
    }
    keep_choice_across_widths(&split);

    let show = gtk::ToggleButton::builder()
        .icon_name("sidebar-show-symbolic")
        .tooltip_text(suite_common::i18n("Outline and Pages"))
        .build();
    show.update_property(&[gtk::accessible::Property::Label(&suite_common::i18n("Outline and Pages"))]);
    show.bind_property("active", &split, "show-sidebar").bidirectional().sync_create().build();
    header.pack_start(&show);
    suite_common::show_with_document(documents, &show);
    // Each action opens the sidebar on its view, or closes it if that
    // view is already showing.
    for (action, view, accel, label) in [
        ("toggle-outline", "outline", "<Primary><Alt>o", "Show Outline"),
        ("toggle-pages", "pages", "<Primary><Alt>p", "Show Page Thumbnails"),
        ("toggle-changes", "changes", "<Primary><Alt>r", "Show Tracked Changes"),
        ("toggle-comments", "comments", "<Primary><Shift><Alt>a", "Show Comments"),
    ] {
        let a = gtk::gio::SimpleAction::new(action, None);
        let (show, views) = (show.clone(), views.clone());
        a.connect_activate(move |_, _| {
            let open = show.is_active() && views.visible_child_name().as_deref() == Some(view);
            views.set_visible_child_name(view);
            show.set_active(!open);
        });
        app.add_action(&a);
        app.set_accels_for_action(&format!("app.{action}"), &[accel]);
        suite_common::actions::register_labels(&[(&format!("app.{action}"), &suite_common::i18n(label))]);
    }

    {
        // Open (never close) the Comments view: a comment's margin mark.
        let a = gtk::gio::SimpleAction::new("show-comments", None);
        let (show, views) = (show.clone(), views.clone());
        a.connect_activate(move |_, _| {
            views.set_visible_child_name("comments");
            show.set_active(true);
        });
        app.add_action(&a);
        suite_common::actions::register_labels(&[("app.show-comments", &suite_common::i18n("Open Comments"))]);
    }

    let entries: Rc<RefCell<Entries>> = Rc::default();
    let refresh = {
        let (tv, list, stack, entries, split) = (tv.clone(), list.clone(), stack.clone(), entries.clone(), split.clone());
        Rc::new(move |changed: bool| {
            // Only an open outline pays for reading the headings.
            if !split.shows_sidebar() {
                return;
            }
            let Some(buf) = crate::dialogs::active_buffer(&tv) else { return };
            let Some(live) = crate::live::of(&buf) else { return };
            let mut rebuilt = false;
            if changed {
                let now = live.borrow_mut().outline();
                let same = |a: &Entries, b: &Entries| a.iter().map(|e| (e.0, &e.1)).eq(b.iter().map(|e| (e.0, &e.1)));
                if !same(&now, &entries.borrow()) {
                    while let Some(r) = list.first_child() {
                        list.remove(&r);
                    }
                    for (level, title, _) in &now {
                        list.append(&row(*level, title));
                    }
                    rebuilt = true;
                }
                stack.set_visible_child_name(if now.is_empty() { "empty" } else { "list" });
                *entries.borrow_mut() = now;
            }
            let caret = buf.iter_at_mark(&buf.get_insert()).offset().max(0) as usize;
            let current = section_at(&entries.borrow(), caret).and_then(|i| list.row_at_index(i as i32));
            if rebuilt || list.selected_row() != current {
                list.select_row(current.as_ref());
                reveal_selected(&list);
            }
        })
    };
    {
        let refresh = refresh.clone();
        crate::dialogs::watch_active_buffer(tv, move |_, changed| refresh(changed));
    }
    // A closed sidebar is not part of the window (it would stay in the
    // accessibility tree otherwise); opening reads the headings afresh.
    sidebar.set_visible(false);
    split.connect_show_sidebar_notify(move |s| {
        sidebar.set_visible(s.shows_sidebar());
        refresh(true);
    });
    {
        let (tv, entries) = (tv.clone(), entries.clone());
        list.connect_row_activated(move |_, row| {
            let Some(buf) = crate::dialogs::active_buffer(&tv) else { return };
            let Some(start) = entries.borrow().get(row.index().max(0) as usize).map(|e| e.2) else { return };
            buf.place_cursor(&buf.iter_at_offset(start as i32));
            close_overlay(row);
            crate::dialogs::focus_active_view_at(&tv, start);
        });
    }
    split
}

#[cfg(test)]
mod tests {
    use super::*;
    use suite_common::gtk_test::run as gtk_test;

    #[test]
    fn the_caret_is_in_the_last_heading_before_it() {
        let e: Entries = vec![(1, "A".into(), 0), (2, "B".into(), 10), (1, "C".into(), 30)];
        assert_eq!(section_at(&e, 0), Some(0));
        assert_eq!(section_at(&e, 29), Some(1));
        assert_eq!(section_at(&e, 99), Some(2));
        assert_eq!(section_at(&e[1..].to_vec(), 5), None);
    }

    #[test]
    fn the_outline_is_the_models_headings_and_follows_style_changes() {
        gtk_test(|| {
            let buf = gtk::TextBuffer::new(None);
            crate::actions::register_formatting_tags(&buf);
            let live = crate::live::LiveModel::attach(&buf, letters_core::Document::default());
            let mut doc = letters_core::Document::from_plain_text("Intro\nbody\nDetails\nmore");
            doc.paragraphs[0].style.heading = Some(1);
            crate::bridge::load_document(&doc, &buf);
            let outline = || live.borrow_mut().outline();
            assert_eq!(outline(), [(1, "Intro".to_string(), 0)]);
            // A heading made with the style picker appears, at its buffer offset.
            let details = 11;
            buf.place_cursor(&buf.iter_at_offset(details + 2));
            assert!(crate::style_picker::apply(&buf, "Heading 2"));
            assert_eq!(outline(), [(1, "Intro".to_string(), 0), (2, "Details".to_string(), details as usize)]);
        });
    }

    /// Run the main loop for `ms`: allocation and idles settle.
    fn settle(ms: u64) {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < end {
            gtk::glib::MainContext::default().iteration(false);
        }
    }

    /// Wait for `done`, up to 3 s: a scroll is animated in some GTK versions
    /// (4.14) and not in others. False if it never came.
    fn wait_for(done: impl Fn() -> bool) -> bool {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !done() && std::time::Instant::now() < end {
            gtk::glib::MainContext::default().iteration(false);
        }
        done()
    }

    fn descendant(w: &gtk::Widget, is: &dyn Fn(&gtk::Widget) -> bool) -> Option<gtk::Widget> {
        if is(w) {
            return Some(w.clone());
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            if let Some(found) = descendant(&c, is) {
                return Some(found);
            }
            child = c.next_sibling();
        }
        None
    }

    /// A window of one document with its outline, and the document's buffer.
    fn window(doc: &letters_core::Document) -> (gtk::Window, adw::OverlaySplitView, gtk::TextBuffer) {
        let buf = gtk::TextBuffer::new(None);
        crate::actions::register_formatting_tags(&buf);
        crate::live::LiveModel::attach(&buf, letters_core::Document::default());
        crate::bridge::load_document(doc, &buf);
        let pc = crate::page_container::PageContainer::new();
        pc.set_buffer(&buf);
        pc.attach_page_view();
        let tv = adw::TabView::new();
        let split = build(&tv, &tv, &adw::HeaderBar::new(), &adw::Application::builder().build(), &[], &gtk::Stack::new());
        tv.append(&pc);
        let win = gtk::Window::builder().child(&split).default_width(900).default_height(400).build();
        win.present();
        (win, split, buf)
    }

    #[test]
    fn a_document_without_headings_says_so() {
        gtk_test(|| {
            let (win, split, _buf) = window(&letters_core::Document::from_plain_text("just text"));
            split.set_show_sidebar(true);
            settle(200);
            let says = |w: &gtk::Widget| w.is_mapped() && w.downcast_ref::<gtk::Label>().is_some_and(|l| l.text() == "No Headings");
            assert!(descendant(split.upcast_ref(), &says).is_some(), "not a blank sidebar");
            win.destroy();
        });
    }

    #[test]
    fn a_long_outline_scrolls_to_the_section_the_caret_is_in() {
        gtk_test(|| {
            let text: Vec<String> = (0..60).map(|i| format!("Heading {i}")).collect();
            let mut doc = letters_core::Document::from_plain_text(&text.join("\n"));
            for p in &mut doc.paragraphs {
                p.style.heading = Some(1);
            }
            let (win, split, buf) = window(&doc);
            buf.place_cursor(&buf.end_iter());
            split.set_show_sidebar(true);
            settle(400);
            let list = descendant(split.upcast_ref(), &|w| w.is_mapped() && w.is::<gtk::ListBox>()).and_downcast::<gtk::ListBox>().unwrap();
            let at = || list.parent().and_downcast::<gtk::Viewport>().unwrap().vadjustment().unwrap();
            assert_eq!(list.selected_row().unwrap().index(), 59);
            assert!(wait_for(|| at().value() + at().page_size() > at().upper() - 10.0), "the last row is in view: {} of {}", at().value(), at().upper());
            buf.place_cursor(&buf.start_iter());
            settle(200);
            assert_eq!(list.selected_row().unwrap().index(), 0);
            assert!(wait_for(|| at().value() < 10.0), "and the first again: {}", at().value());
            win.destroy();
        });
    }

    #[test]
    fn choosing_a_row_uncovers_the_document_only_when_covered() {
        gtk_test(|| {
            let (list, row) = (gtk::ListBox::new(), gtk::ListBoxRow::new());
            list.append(&row);
            let split = adw::OverlaySplitView::builder().sidebar(&list).pin_sidebar(true).show_sidebar(true).build();
            close_overlay(&row);
            assert!(split.shows_sidebar(), "side by side, the outline stays");
            split.set_collapsed(true);
            close_overlay(&row);
            assert!(!split.shows_sidebar(), "over the document, it closes");
        });
    }

    #[test]
    fn widening_the_window_opens_only_an_outline_that_was_open() {
        gtk_test(|| {
            let split = adw::OverlaySplitView::builder().pin_sidebar(true).show_sidebar(false).build();
            keep_choice_across_widths(&split);
            split.set_collapsed(true);
            split.set_collapsed(false);
            assert!(!split.shows_sidebar(), "nobody opened it");
            split.set_show_sidebar(true);
            split.set_collapsed(true);
            assert!(!split.shows_sidebar(), "narrowing does not cover the document");
            // From the medium breakpoint to the narrow one.
            split.set_collapsed(false);
            split.set_collapsed(true);
            assert!(!split.shows_sidebar());
            split.set_collapsed(false);
            assert!(split.shows_sidebar(), "it was open");
        });
    }
}
