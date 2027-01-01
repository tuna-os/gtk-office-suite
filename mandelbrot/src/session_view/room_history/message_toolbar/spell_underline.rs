//! The underlines under the misspelled words of the composer, and the
//! suggestions for them in its context menu (#3268).

use std::{cell::RefCell, rc::Rc, sync::Arc};

use gtk::{gdk, gio, glib, pango, prelude::*};
use suite_common_core::language::Checker;
use tracing::error;

use crate::utils::spell::{DICTIONARY_DIRS, Latest, ZspellChecker, char_range};

/// The name of the tag of a misspelled word.
const TAG_NAME: &str = "misspelled";

thread_local! {
    /// The dictionary of the chosen language, if there is one.
    static DICTIONARY: Latest<Option<Arc<ZspellChecker>>> = Latest::default();
}

/// Load the dictionary called `language`, or the one of the user's locale if it
/// is empty, off the main thread.
///
/// This returns once the latest language asked for is loaded.
pub(super) async fn load_dictionary(language: String) {
    let dictionary = DICTIONARY.with(Clone::clone);

    dictionary.request(&language, || {
        let locales = glib::language_names();
        let choice = language.clone();
        let load = gio::spawn_blocking(move || {
            let locales = locales
                .iter()
                .map(glib::GString::as_str)
                .collect::<Vec<_>>();
            ZspellChecker::load_choice(DICTIONARY_DIRS, &choice, &locales).map(Arc::new)
        });

        async move {
            load.await.unwrap_or_else(|_| {
                error!("Could not load the spelling dictionary");
                None
            })
        }
    });

    dictionary.settle().await;
}

/// The dictionary to check with, once loaded.
fn checker() -> Option<Arc<ZspellChecker>> {
    DICTIONARY.with(Latest::get).flatten()
}

/// Underline the misspelled words of `buffer`, or remove the underlines if
/// checking is not `enabled` or there is no dictionary.
///
/// Returns whether [`load_dictionary`] must run for `language` to check this
/// text. A dictionary takes tens of megabytes, so one is only loaded once there
/// is something to check.
#[must_use]
pub(super) fn update(buffer: &gtk::TextBuffer, enabled: bool, language: &str) -> bool {
    let checker = checker();
    underline(buffer, checker.as_deref().filter(|_| enabled));

    enabled && buffer.char_count() > 0 && !DICTIONARY.with(|latest| latest.is_loaded(language))
}

/// The underlined word of a buffer that the suggestions of the menu replace.
struct Target {
    buffer: gtk::TextBuffer,
    start: i32,
    end: i32,
    word: String,
}

/// The suggestions in the context menu of a text view.
#[derive(Clone, Default)]
struct SuggestionMenu {
    model: gio::Menu,
    target: Rc<RefCell<Option<Target>>>,
}

impl SuggestionMenu {
    /// Add the suggestions to the context menu of `view`.
    fn new(view: &gtk::TextView) -> Self {
        let menu = Self::default();
        // `GtkSource.View` has a menu of its own there, which stays.
        let extra = gio::Menu::new();
        extra.append_section(None, &menu.model);
        if let Some(own) = view.extra_menu() {
            extra.append_section(None, &own);
        }
        view.set_extra_menu(Some(&extra));

        let replace = gio::SimpleAction::new("replace", Some(glib::VariantTy::STRING));
        let target = menu.target.clone();
        replace.connect_activate(move |_, suggestion| {
            if let (Some(target), Some(suggestion)) =
                (target.take(), suggestion.and_then(glib::Variant::str))
            {
                replace_word(&target, suggestion);
            }
        });
        let actions = gio::SimpleActionGroup::new();
        actions.add_action(&replace);
        view.insert_action_group("spelling", Some(&actions));

        menu
    }

    /// Offer the corrections of the underlined word at `iter`, if there is one.
    ///
    /// With `or_before`, the word that ends at `iter` counts too, as for the
    /// cursor after a word.
    fn fill(
        &self,
        buffer: &gtk::TextBuffer,
        iter: Option<gtk::TextIter>,
        or_before: bool,
        checker: Option<&ZspellChecker>,
    ) {
        self.model.remove_all();
        self.target.take();

        let (Some(mut start), Some(checker), Some(tag)) =
            (iter, checker, buffer.tag_table().lookup(TAG_NAME))
        else {
            return;
        };
        let found = start.has_tag(&tag)
            || (or_before && start.ends_tag(Some(&tag)) && start.backward_char());
        if !found {
            return;
        }

        let mut end = start;
        if !start.starts_tag(Some(&tag)) {
            start.backward_to_tag_toggle(Some(&tag));
        }
        end.forward_to_tag_toggle(Some(&tag));
        let word = buffer.slice(&start, &end, true).to_string();

        let section = gio::Menu::new();
        for suggestion in checker.suggestions(&word) {
            let item = gio::MenuItem::new(Some(&suggestion), None);
            item.set_action_and_target_value(
                Some("spelling.replace"),
                Some(&suggestion.to_variant()),
            );
            section.append_item(&item);
        }

        if section.n_items() > 0 {
            self.model.append_section(None, &section);
            self.target.replace(Some(Target {
                buffer: buffer.clone(),
                start: start.offset(),
                end: end.offset(),
                word,
            }));
        }
    }

    /// [`Self::fill`] for the word under the point of `view`.
    fn fill_at_point(&self, view: &gtk::TextView, x: f64, y: f64) {
        let (x, y) = view.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
        let iter = view.iter_at_location(x, y);
        self.fill(&view.buffer(), iter, false, checker().as_deref());
    }

    /// [`Self::fill_at_point`], then open the context menu of `view` if there
    /// is something to offer. Returns whether it did.
    fn open_at_point(&self, view: &gtk::TextView, x: f64, y: f64) -> bool {
        self.fill_at_point(view, x, y);
        let Some(start) = self.target.borrow().as_ref().map(|target| target.start) else {
            return false;
        };

        // The view opens its menu at the cursor.
        let buffer = view.buffer();
        buffer.place_cursor(&buffer.iter_at_offset(start));
        view.activate_action("menu.popup", None).is_ok()
    }

    /// [`Self::fill`] for the word at the cursor of `view`.
    fn fill_at_cursor(&self, view: &gtk::TextView) {
        let buffer = view.buffer();
        let iter = buffer.iter_at_mark(&buffer.get_insert());
        self.fill(&buffer, Some(iter), true, checker().as_deref());
    }
}

/// Replace the word of `target`, as a single step to undo, if it is still
/// there.
fn replace_word(target: &Target, replacement: &str) {
    let buffer = &target.buffer;
    let mut start = buffer.iter_at_offset(target.start);
    let mut end = buffer.iter_at_offset(target.end);
    if buffer.slice(&start, &end, true) != target.word.as_str() {
        return;
    }

    buffer.begin_user_action();
    buffer.delete(&mut start, &mut end);
    buffer.insert(&mut start, replacement);
    buffer.end_user_action();
}

/// Offer corrections of a misspelled word in the context menu of `view`: the
/// word under the pointer, or at the cursor when the keyboard opens the menu.
pub(super) fn add_suggestion_menu(view: &impl IsA<gtk::TextView>) {
    let view = view.upcast_ref::<gtk::TextView>();
    let menu = SuggestionMenu::new(view);

    // The click and the keys are seen before the view opens its menu for them.
    let click = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    click.connect_pressed(glib::clone!(
        #[strong]
        menu,
        move |gesture, _, x, y| {
            if let Some(view) = gesture.widget().and_downcast::<gtk::TextView>() {
                menu.fill_at_point(&view, x, y);
            }
        }
    ));
    view.add_controller(click);

    // A text view does not open its menu on a long press, so this does, for a
    // word with suggestions only.
    let long_press = gtk::GestureLongPress::builder()
        .touch_only(true)
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    long_press.connect_pressed(glib::clone!(
        #[strong]
        menu,
        move |gesture, x, y| {
            if let Some(view) = gesture.widget().and_downcast::<gtk::TextView>()
                && menu.open_at_point(&view, x, y)
            {
                // The rest of the touch is not a selection or a scroll.
                gesture.set_state(gtk::EventSequenceState::Claimed);
            }
        }
    ));
    view.add_controller(long_press);

    let keys = gtk::EventControllerKey::builder()
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    keys.connect_key_pressed(move |controller, key, _, modifiers| {
        let opens_menu = key == gdk::Key::Menu
            || (key == gdk::Key::F10 && modifiers.contains(gdk::ModifierType::SHIFT_MASK));
        if opens_menu && let Some(view) = controller.widget().and_downcast::<gtk::TextView>() {
            menu.fill_at_cursor(&view);
        }
        glib::Propagation::Proceed
    });
    view.add_controller(keys);
}

fn underline(buffer: &gtk::TextBuffer, checker: Option<&ZspellChecker>) {
    let table = buffer.tag_table();
    let tag = table.lookup(TAG_NAME).unwrap_or_else(|| {
        let tag = gtk::TextTag::builder()
            .name(TAG_NAME)
            .underline(pango::Underline::Error)
            .build();
        table.add(&tag);
        tag
    });

    let (start, end) = buffer.bounds();
    buffer.remove_tag(&tag, &start, &end);

    let Some(checker) = checker else {
        return;
    };
    // A slice has a U+FFFC for each mention, so its offsets are the buffer's.
    let text = buffer.slice(&start, &end, true);

    for language in checker.languages() {
        for finding in checker.check(&text, &language) {
            let range = char_range(&text, &finding.range);
            let (Ok(start), Ok(end)) = (range.start.try_into(), range.end.try_into()) else {
                continue;
            };

            buffer.apply_tag(
                &tag,
                &buffer.iter_at_offset(start),
                &buffer.iter_at_offset(end),
            );
        }
    }
}

// typos:off
#[cfg(test)]
mod tests {
    use futures_util::FutureExt;

    use super::*;

    #[gtk::test]
    fn the_dictionary_is_wanted_only_to_check_text() {
        let buffer = gtk::TextBuffer::new(None);

        // The composer of a session that only idles stays empty (#3507).
        assert!(!update(&buffer, true, "wanted"));
        buffer.set_text("hello");
        assert!(!update(&buffer, false, "wanted"));
        assert!(update(&buffer, true, "wanted"));

        let dictionary = DICTIONARY.with(Clone::clone);
        dictionary.request("wanted", || async { None });
        dictionary.settle().now_or_never().unwrap();

        assert!(!update(&buffer, true, "wanted"));
        // Another language was chosen.
        assert!(update(&buffer, true, "unwanted"));
    }

    #[gtk::test]
    fn underlines_follow_the_text_and_go_when_turned_off() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("en_US.dic"), "1\nhello\n").unwrap();
        std::fs::write(dir.path().join("en_US.aff"), "SET UTF-8\n").unwrap();
        let checker = ZspellChecker::load(&[dir.path().to_str().unwrap()], &["en_US"]).unwrap();

        let buffer = gtk::TextBuffer::new(None);
        buffer.set_text("hello ");
        buffer.create_child_anchor(&mut buffer.end_iter());
        buffer.insert(&mut buffer.end_iter(), " wrold");

        let underlined = || {
            let tag = buffer.tag_table().lookup(TAG_NAME).unwrap();
            (0..buffer.char_count())
                .filter(|&offset| buffer.iter_at_offset(offset).has_tag(&tag))
                .collect::<Vec<_>>()
        };

        underline(&buffer, Some(&checker));
        assert_eq!(underlined(), [8, 9, 10, 11, 12]);

        underline(&buffer, None);
        assert_eq!(underlined(), [] as [i32; 0]);
    }

    #[gtk::test]
    fn a_suggestion_replaces_only_the_word_and_keeps_the_mention() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("en_US.dic"), "2\ncafé\nworld\n").unwrap();
        std::fs::write(dir.path().join("en_US.aff"), "SET UTF-8\n").unwrap();
        let checker = ZspellChecker::load(&[dir.path().to_str().unwrap()], &["en_US"]).unwrap();

        let view = gtk::TextView::new();
        let menu = SuggestionMenu::new(&view);
        let buffer = view.buffer();
        buffer.set_text("café ");
        let anchor = buffer.create_child_anchor(&mut buffer.end_iter());
        buffer.insert(&mut buffer.end_iter(), "wrold café");
        underline(&buffer, Some(&checker));

        let text = || {
            let (start, end) = buffer.bounds();
            buffer.slice(&start, &end, true).to_string()
        };
        let fill = |offset, or_before| {
            let iter = buffer.iter_at_offset(offset);
            menu.fill(&buffer, Some(iter), or_before, Some(&checker));
            menu.model.n_items()
        };

        // A correct word, the mention, and the space after the word.
        assert_eq!(fill(1, true), 0);
        assert_eq!(fill(5, true), 0);
        assert_eq!(fill(12, true), 0);
        // The pointer past the end of the word is not on it, the cursor is.
        assert_eq!(fill(11, false), 0);
        assert_eq!(fill(11, true), 1);
        assert_eq!(fill(8, false), 1);

        view.activate_action("spelling.replace", Some(&"world".to_variant()))
            .unwrap();
        assert_eq!(text(), "café \u{FFFC}world café");
        assert!(!anchor.is_deleted());

        buffer.undo();
        assert_eq!(text(), "café \u{FFFC}wrold café");
        assert!(!anchor.is_deleted());
    }

    #[gtk::test]
    fn the_suggestions_keep_the_menu_the_view_already_has() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("en_US.dic"), "1\nworld\n").unwrap();
        std::fs::write(dir.path().join("en_US.aff"), "SET UTF-8\n").unwrap();
        let checker = ZspellChecker::load(&[dir.path().to_str().unwrap()], &["en_US"]).unwrap();

        // As `GtkSource.View` does with its "Change Case" submenu.
        let view = gtk::TextView::new();
        let own = gio::Menu::new();
        own.append(Some("Change Case"), Some("source.change-case"));
        view.set_extra_menu(Some(&own));
        let menu = SuggestionMenu::new(&view);
        let buffer = view.buffer();
        buffer.set_text("wrold");
        underline(&buffer, Some(&checker));

        let labels = || labels(&view.extra_menu().unwrap());

        assert_eq!(labels(), ["Change Case"]);
        menu.fill(&buffer, Some(buffer.start_iter()), false, Some(&checker));
        assert_eq!(labels(), ["world", "Change Case"]);
        menu.fill(&buffer, None, false, Some(&checker));
        assert_eq!(labels(), ["Change Case"]);
    }

    #[gtk::test]
    fn a_long_press_opens_the_menu_with_the_suggestions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("en_US.dic"), "2\nhello\nworld\n").unwrap();
        std::fs::write(dir.path().join("en_US.aff"), "SET UTF-8\n").unwrap();
        let checker = ZspellChecker::load(&[dir.path().to_str().unwrap()], &["en_US"]).unwrap();
        let checker = Arc::new(checker);
        let dictionary = DICTIONARY.with(Clone::clone);
        let loaded = checker.clone();
        dictionary.request("test", || async { Some(loaded) });
        dictionary.settle().now_or_never().unwrap();

        let view = gtk::TextView::new();
        let menu = SuggestionMenu::new(&view);
        let buffer = view.buffer();
        buffer.set_text("hello wrold");
        underline(&buffer, Some(&checker));
        let window = gtk::Window::builder()
            .child(&view)
            .default_width(400)
            .default_height(200)
            .build();
        window.present();
        let context = glib::MainContext::default();
        while view.width() == 0 {
            context.iteration(true);
        }

        // The middle of the character at `offset`, in the widget.
        let point = |offset| {
            let area = view.iter_location(&buffer.iter_at_offset(offset));
            let (x, y) = view.buffer_to_window_coords(
                gtk::TextWindowType::Widget,
                area.x() + area.width() / 2,
                area.y() + area.height() / 2,
            );
            (f64::from(x), f64::from(y))
        };
        let open_menu = || {
            std::iter::successors(view.first_child(), gtk::Widget::next_sibling)
                .filter_map(|child| child.downcast::<gtk::PopoverMenu>().ok())
                .find(WidgetExt::is_visible)
        };

        // A correct word has nothing to offer.
        let (x, y) = point(1);
        assert!(!menu.open_at_point(&view, x, y));
        assert!(open_menu().is_none());

        let (x, y) = point(8);
        assert!(menu.open_at_point(&view, x, y));
        let popover = open_menu().expect("the context menu is open");
        assert!(labels(&popover.menu_model().unwrap()).contains(&"world".to_owned()));
        // The menu opens at the cursor.
        assert_eq!(buffer.cursor_position(), 6);

        window.destroy();
    }

    /// The labels of the items of `model` and of its sections, in order.
    fn labels(model: &gio::MenuModel) -> Vec<String> {
        (0..model.n_items())
            .flat_map(|item| match model.item_link(item, "section") {
                Some(section) => labels(&section),
                None => model
                    .item_attribute_value(item, "label", None)
                    .and_then(|label| label.get::<String>())
                    .into_iter()
                    .collect(),
            })
            .collect()
    }
}
// typos:on
