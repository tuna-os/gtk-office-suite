//! The underlines under the misspelled words of the composer (#3268).

use std::sync::OnceLock;

use gtk::{gio, glib, pango, prelude::*};
use suite_common_core::language::Checker;
use tracing::error;

use crate::utils::spell::{DICTIONARY_DIRS, ZspellChecker, char_range};

/// The name of the tag of a misspelled word.
const TAG_NAME: &str = "misspelled";

/// The dictionary of the user's language, once loaded, if there is one.
static CHECKER: OnceLock<Option<ZspellChecker>> = OnceLock::new();

/// Load the dictionary of the user's language, off the main thread.
pub(super) async fn load_dictionary() {
    let locales = glib::language_names();
    let result = gio::spawn_blocking(move || {
        CHECKER.get_or_init(|| {
            let locales = locales
                .iter()
                .map(glib::GString::as_str)
                .collect::<Vec<_>>();
            ZspellChecker::load(DICTIONARY_DIRS, &locales)
        });
    })
    .await;

    if result.is_err() {
        error!("Could not load the spelling dictionary");
    }
}

/// Underline the misspelled words of `buffer`, or remove the underlines if
/// checking is not `enabled` or there is no dictionary.
pub(super) fn update(buffer: &gtk::TextBuffer, enabled: bool) {
    let checker = CHECKER.get().and_then(Option::as_ref);
    underline(buffer, checker.filter(|_| enabled));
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
    use super::*;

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
}
// typos:on
