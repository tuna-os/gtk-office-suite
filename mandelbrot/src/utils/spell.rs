//! Spell checking for the message composer (#3268): a zspell adapter for the
//! suite's [`Checker`] contract (ADR 0014), with no GTK in it.

use std::{ops::Range, path::Path};

use linkify::{LinkFinder, LinkKind};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use suite_common_core::language::{Checker, Finding, FindingKind, LanguageTag};
use tracing::warn;

/// Where the Flatpak, its runtime and distributions keep hunspell dictionaries.
pub(crate) const DICTIONARY_DIRS: &[&str] = &[
    "/app/share/hunspell",
    "/usr/share/hunspell",
    "/usr/share/myspell",
    "/usr/share/myspell/dicts",
    "/usr/local/share/hunspell",
];

/// A hunspell dictionary for one language.
pub(crate) struct ZspellChecker {
    dictionary: zspell::Dictionary,
    language: LanguageTag,
}

impl ZspellChecker {
    /// The dictionary for the first of `locales` (most preferred first) that
    /// has one in `dirs`, or `None` if none of them does.
    ///
    /// There is no fallback to another language: text checked against the
    /// wrong dictionary is underlined from end to end.
    pub(crate) fn load(dirs: &[&str], locales: &[&str]) -> Option<Self> {
        locales.iter().find_map(|locale| {
            // Also refuses `C`, and anything that could leave the folders.
            LanguageTag::parse(locale)?;
            let name = locale.split(['.', '@']).next()?;

            dirs.iter()
                .find_map(|dir| Self::read(&Path::new(dir).join(name)))
                .or_else(|| {
                    dirs.iter()
                        .find_map(|dir| Self::read_regional(Path::new(dir), name))
                })
        })
    }

    /// The dictionary made of `<prefix>.aff` and `<prefix>.dic`.
    fn read(prefix: &Path) -> Option<Self> {
        let language = LanguageTag::parse(prefix.file_name()?.to_str()?)?;
        let aff = std::fs::read_to_string(prefix.with_extension("aff")).ok()?;
        let dic = std::fs::read_to_string(prefix.with_extension("dic")).ok()?;
        let dictionary = zspell::builder()
            .config_str(&aff)
            .dict_str(&dic)
            .build()
            .inspect_err(|error| warn!("Could not load dictionary {prefix:?}: {error}"))
            .ok()?;

        Some(Self {
            dictionary,
            language,
        })
    }

    /// The first dictionary in `dir` for a region of the language `name`.
    fn read_regional(dir: &Path, name: &str) -> Option<Self> {
        let start = format!("{name}_");
        let mut prefixes = std::fs::read_dir(dir)
            .ok()?
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "dic"))
            .map(|path| path.with_extension(""))
            .filter(|path| {
                path.file_name()
                    .and_then(|file| file.to_str())
                    .is_some_and(|file| file.starts_with(&start))
            })
            .collect::<Vec<_>>();
        prefixes.sort();

        prefixes.iter().find_map(|prefix| Self::read(prefix))
    }

    /// Whether the dictionary accepts `word`, as written or capitalized.
    fn is_correct(&self, word: &str) -> bool {
        // Hunspell dictionaries spell "don't" with the ASCII apostrophe.
        let word = word.replace('\u{2019}', "'");
        let lower = word.to_lowercase();

        if self.dictionary.check_word(&word) {
            return true;
        }

        // "The" at the start of a sentence, and "THE".
        let mut chars = word.chars();
        let Some(first) = chars.next() else {
            return true;
        };
        let rest = chars.as_str();

        if first.is_uppercase() && rest == rest.to_lowercase() {
            return self.dictionary.check_word(&lower);
        }

        if word == word.to_uppercase() {
            // Also proper nouns, such as "LONDON".
            let mut title = first.to_string();
            title.push_str(&rest.to_lowercase());
            return self.dictionary.check_word(&lower) || self.dictionary.check_word(&title);
        }

        false
    }
}

impl Checker for ZspellChecker {
    fn name(&self) -> &'static str {
        "hunspell"
    }

    fn languages(&self) -> Vec<LanguageTag> {
        vec![self.language.clone()]
    }

    fn check(&self, text: &str, language: &LanguageTag) -> Vec<Finding> {
        if !language.is_served_by(&self.language) {
            return Vec::new();
        }

        let skipped = unchecked_ranges(text);

        words(text)
            .filter(|range| {
                !skipped
                    .iter()
                    .any(|skip| skip.start < range.end && range.start < skip.end)
            })
            .filter(|range| !self.is_correct(&text[range.clone()]))
            .map(|range| Finding {
                range,
                kind: FindingKind::Spelling,
                message: String::new(),
                suggestions: Vec::new(),
            })
            .collect()
    }
}

/// The words of `text`. A run with a digit in it is not a word.
fn words(text: &str) -> impl Iterator<Item = Range<usize>> {
    let is_word_char = |c: char| {
        // The combining marks are for decomposed accents.
        c.is_alphanumeric() || matches!(c, '\'' | '\u{2019}' | '\u{300}'..='\u{36f}')
    };

    text.split(move |c| !is_word_char(c)).filter_map(|run| {
        let word = run.trim_matches(['\'', '\u{2019}']);

        if word.is_empty() || word.chars().any(char::is_numeric) {
            return None;
        }

        // `word` is a slice of `text`.
        let start = word.as_ptr() as usize - text.as_ptr() as usize;
        Some(start..start + word.len())
    })
}

/// The parts of `text` that are not prose: Markdown code, HTML tags and link
/// targets, URLs, and Matrix identifiers.
///
/// This does not depend on whether Markdown is turned on.
fn unchecked_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    // The links being read, with where the text of each one ends.
    let mut links: Vec<(Range<usize>, usize)> = Vec::new();

    let parser = Parser::new(text);
    ranges.extend(
        parser
            .reference_definitions()
            .iter()
            .map(|(_, definition)| definition.span.clone()),
    );

    for (event, range) in parser.into_offset_iter() {
        match event {
            Event::Start(Tag::Link { .. } | Tag::Image { .. }) => {
                links.push((range.clone(), range.start));
                continue;
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                if let Some((link, text_end)) = links.pop() {
                    ranges.push(text_end..link.end);
                }
            }
            Event::Code(_)
            | Event::Start(Tag::CodeBlock(_))
            | Event::Html(_)
            | Event::InlineHtml(_) => ranges.push(range.clone()),
            _ => {}
        }

        if let Some((_, text_end)) = links.last_mut() {
            *text_end = range.end.max(*text_end);
        }
    }

    // URLs, with or without a scheme, and email addresses.
    let mut finder = LinkFinder::new();
    finder.url_must_have_scheme(false);
    ranges.extend(
        finder
            .links(text)
            .filter(|link| matches!(link.kind(), LinkKind::Url | LinkKind::Email))
            .map(|link| link.start()..link.end()),
    );

    // Matrix identifiers typed by hand, such as `@user:server`.
    ranges.extend(
        text.split(char::is_whitespace)
            .filter(|token| token.starts_with(['@', '#', '!']) && token.contains(':'))
            .map(|token| {
                let start = token.as_ptr() as usize - text.as_ptr() as usize;
                start..start + token.len()
            }),
    );

    ranges
}

/// A byte range in `text` as a range of characters, which is what a text
/// buffer counts in.
pub(crate) fn char_range(text: &str, range: &Range<usize>) -> Range<usize> {
    let start = text[..range.start].chars().count();
    start..start + text[range.clone()].chars().count()
}

// typos:off
#[cfg(test)]
mod tests {
    use super::*;

    fn dictionaries(names: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for name in names {
            std::fs::write(
                dir.path().join(format!("{name}.dic")),
                "8\nhello\nthe\nworld\nsee\ncafé\ndon't\nLondon\nnaïve\n",
            )
            .unwrap();
            std::fs::write(dir.path().join(format!("{name}.aff")), "SET UTF-8\n").unwrap();
        }
        dir
    }

    /// The words reported as misspelled in `text`.
    fn misspelled(text: &str) -> Vec<&str> {
        let dir = dictionaries(&["en_US"]);
        let checker =
            ZspellChecker::load(&[dir.path().to_str().unwrap()], &["en_US.UTF-8"]).unwrap();
        let language = checker.languages().remove(0);

        checker
            .check(text, &language)
            .into_iter()
            .map(|finding| &text[finding.range])
            .collect()
    }

    #[test]
    fn a_misspelled_word_is_reported_at_its_range() {
        assert_eq!(misspelled("hello wrold"), ["wrold"]);
        assert_eq!(misspelled("café naïve 😀 wrold, see"), ["wrold"]);
        assert_eq!(misspelled("cafè"), ["cafè"]);
    }

    #[test]
    fn capitals_apostrophes_and_numbers_are_not_mistakes() {
        assert_eq!(
            misspelled("Hello THE London LONDON don’t 'world' mp4 3rd 2026"),
            Vec::<&str>::new()
        );
        assert_eq!(misspelled("london"), ["london"]);
    }

    #[test]
    fn mentions_are_not_checked() {
        // A mention is a child anchor, which reads as U+FFFC in the text.
        assert_eq!(misspelled("\u{FFFC} hello\u{FFFC}wrold"), ["wrold"]);
        assert_eq!(
            misspelled("see @alcie:exmaple.org #rooom:exmaple.org"),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn urls_and_link_targets_are_not_checked() {
        assert_eq!(
            misspelled("see https://exmaple.org/pgae?q=wrold www.exmaple.org exmaple.org/pgae"),
            Vec::<&str>::new()
        );
        assert_eq!(misspelled("[wrold](/pgae \"titel\") hello"), ["wrold"]);
        assert_eq!(misspelled("![see **the**](pgae.pgn)"), Vec::<&str>::new());
        assert_eq!(misspelled("[see][ref]\n\n[ref]: /pgae"), Vec::<&str>::new());
    }

    #[test]
    fn code_is_not_checked() {
        assert_eq!(misspelled("see `wrold` helo"), ["helo"]);
        assert_eq!(misspelled("```rust\nlet wrold;\n```\nhelo"), ["helo"]);
        assert_eq!(misspelled("see\n\n~~~\nwrold"), Vec::<&str>::new());
        assert_eq!(misspelled("> ``a ` wrold`` the"), Vec::<&str>::new());
    }

    #[test]
    fn the_language_follows_the_locale() {
        let dir = dictionaries(&["pt_BR", "en_US"]);
        let dirs = [dir.path().to_str().unwrap()];
        let language = |locales: &[&str]| {
            ZspellChecker::load(&dirs, locales).map(|c| c.languages()[0].as_str().to_owned())
        };

        assert_eq!(language(&["pt_BR.UTF-8", "en_US"]).unwrap(), "pt-BR");
        assert_eq!(language(&["pt", "C"]).unwrap(), "pt-BR");
        assert_eq!(language(&["de_DE", "en_US"]).unwrap(), "en-US");
    }

    #[test]
    fn without_a_dictionary_nothing_is_checked() {
        let dir = dictionaries(&["en_US"]);
        let dirs = [dir.path().to_str().unwrap()];

        // Another language is not checked as English.
        assert!(ZspellChecker::load(&dirs, &["fr_FR.UTF-8", "fr", "C"]).is_none());
        assert!(ZspellChecker::load(&["/nonexistent"], &["en_US"]).is_none());

        let checker = ZspellChecker::load(&dirs, &["en_US"]).unwrap();
        let french = LanguageTag::parse("fr").unwrap();
        assert_eq!(checker.check("wrold", &french), []);
    }

    #[test]
    fn byte_ranges_become_character_offsets() {
        assert_eq!(char_range("é \u{FFFC} wrold", &(7..12)), 4..9);
    }
}
// typos:on
