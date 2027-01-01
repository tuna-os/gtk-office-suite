//! Spell checking for the message composer (#3268): a zspell adapter for the
//! suite's [`Checker`] contract (ADR 0014), with no GTK in it.

use std::{
    cell::RefCell,
    collections::BTreeSet,
    fs::File,
    io::{BufRead, BufReader},
    ops::Range,
    path::Path,
    rc::Rc,
};

use futures_util::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
use linkify::{LinkFinder, LinkKind};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use suite_common_core::{
    language::{Checker, Finding, FindingKind, LanguageTag},
    suggest::suggest,
};
use tracing::warn;

/// Where the Flatpak, its runtime and distributions keep hunspell dictionaries.
pub(crate) const DICTIONARY_DIRS: &[&str] = &[
    "/app/share/hunspell",
    "/usr/share/hunspell",
    "/usr/share/myspell",
    "/usr/share/myspell/dicts",
    "/usr/local/share/hunspell",
];

/// The most suggestions offered for a misspelled word.
const MAX_SUGGESTIONS: usize = 5;

/// The names, such as `en_US`, of the dictionaries in `dirs` that can be read.
pub(crate) fn installed_dictionaries(dirs: &[&str]) -> Vec<String> {
    let names = dirs
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "dic"))
        .filter(|path| path.is_file() && declares_utf8(&path.with_extension("aff")))
        .filter_map(|path| {
            let name = path.file_stem()?.to_str()?;
            LanguageTag::parse(name).map(|_| name.to_owned())
        })
        .collect::<BTreeSet<_>>();

    names.into_iter().collect()
}

/// Whether there is an affix file at `aff` that does not declare an encoding
/// other than UTF-8, the only one that can be read.
fn declares_utf8(aff: &Path) -> bool {
    File::open(aff).is_ok_and(|file| {
        // Stops at the declaration, which is at the top of the file.
        BufReader::new(file)
            .split(b'\n')
            .map_while(Result::ok)
            .find_map(|line| {
                let line = String::from_utf8_lossy(&line);
                let encoding = line.trim_start_matches('\u{feff}').strip_prefix("SET ")?;
                Some(encoding.trim().eq_ignore_ascii_case("UTF-8"))
            })
            .unwrap_or(true)
    })
}

/// A hunspell dictionary for one language.
pub(crate) struct ZspellChecker {
    dictionary: zspell::Dictionary,
    language: LanguageTag,
}

impl ZspellChecker {
    /// The dictionary for the first of `locales` (most preferred first) that
    /// has one in `dirs`, among those of the same language as the first.
    ///
    /// There is no fallback to another language, even one that `locales`
    /// lists: text checked against the wrong dictionary is underlined from end
    /// to end.
    ///
    /// For English in a region without a dictionary, or in no region, this is
    /// the one of the United States rather than the first by name.
    pub(crate) fn load(dirs: &[&str], locales: &[&str]) -> Option<Self> {
        // Parsing also refuses `C`, and anything that could leave the folders.
        let mut locales = locales
            .iter()
            .filter_map(|locale| Some((*locale, LanguageTag::parse(locale)?)))
            .peekable();
        let language = locales.peek()?.1.primary().to_owned();

        locales
            .filter(|(_, tag)| tag.primary() == language)
            .find_map(|(locale, _)| {
                let name = locale.split(['.', '@']).next()?;

                let read = |name: &str| {
                    dirs.iter()
                        .find_map(|dir| Self::read(&Path::new(dir).join(name)))
                };

                read(name)
                    .or_else(|| (name == "en").then(|| read("en_US")).flatten())
                    .or_else(|| {
                        dirs.iter()
                            .find_map(|dir| Self::read_regional(Path::new(dir), name))
                    })
            })
    }

    /// The dictionary called `choice`, or the one of the `locales` if the
    /// choice is empty. A choice that is not installed has none.
    pub(crate) fn load_choice(dirs: &[&str], choice: &str, locales: &[&str]) -> Option<Self> {
        if choice.is_empty() {
            return Self::load(dirs, locales);
        }

        // Only a listed name is joined to a folder.
        if !installed_dictionaries(dirs)
            .iter()
            .any(|name| name == choice)
        {
            return None;
        }

        dirs.iter()
            .find_map(|dir| Self::read(&Path::new(dir).join(choice)))
    }

    /// Corrections of the misspelled `word`, with its capitals and its kind of
    /// apostrophe.
    pub(crate) fn suggestions(&self, word: &str) -> Vec<String> {
        let curly = word.contains('\u{2019}');
        let word = word.replace('\u{2019}', "'");
        let first_is_upper = word.chars().next().is_some_and(char::is_uppercase);
        let all_upper = first_is_upper && word.chars().count() > 1 && word == word.to_uppercase();

        let recase = |candidate: &str| {
            if all_upper {
                return candidate.to_uppercase();
            }

            let mut chars = candidate.chars();
            match chars.next() {
                Some(first) if first_is_upper => first.to_uppercase().chain(chars).collect(),
                _ => candidate.to_owned(),
            }
        };

        suggest(&word, |candidate| self.is_correct(&recase(candidate)))
            .iter()
            .take(MAX_SUGGESTIONS)
            .map(|candidate| {
                let candidate = recase(candidate);
                if curly {
                    candidate.replace('\'', "\u{2019}")
                } else {
                    candidate
                }
            })
            .collect()
    }

    /// The dictionary made of `<prefix>.aff` and `<prefix>.dic`.
    fn read(prefix: &Path) -> Option<Self> {
        let language = LanguageTag::parse(prefix.file_name()?.to_str()?)?;
        let aff = std::fs::read_to_string(prefix.with_extension("aff")).ok()?;
        let dic = std::fs::read_to_string(prefix.with_extension("dic")).ok()?;
        // zspell panics on a byte order mark, which `en_GB` starts with.
        let dictionary = zspell::builder()
            .config_str(aff.trim_start_matches('\u{feff}'))
            .dict_str(dic.trim_start_matches('\u{feff}'))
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

type Load<T> = Shared<LocalBoxFuture<'static, T>>;

/// A choice, with its load.
type Choice<T> = Rc<RefCell<Option<(String, Load<T>)>>>;

/// The load of the latest choice. An older load that ends after it is not
/// seen.
pub(crate) struct Latest<T: Clone>(Choice<T>);

impl<T: Clone> Clone for Latest<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: Clone> Default for Latest<T> {
    fn default() -> Self {
        Self(Rc::default())
    }
}

impl<T: Clone + 'static> Latest<T> {
    /// Make `choice` the latest, loading it with `load` unless it already is.
    pub(crate) fn request<F>(&self, choice: &str, load: impl FnOnce() -> F)
    where
        F: Future<Output = T> + 'static,
    {
        let mut latest = self.0.borrow_mut();

        if latest.as_ref().is_none_or(|(latest, _)| latest != choice) {
            *latest = Some((choice.to_owned(), load().boxed_local().shared()));
        }
    }

    /// What the latest choice loaded, if it is done.
    pub(crate) fn get(&self) -> Option<T> {
        let latest = self.0.borrow();
        latest.as_ref()?.1.peek().cloned()
    }

    /// Whether `choice` is the latest and its load is done.
    pub(crate) fn is_loaded(&self, choice: &str) -> bool {
        let latest = self.0.borrow();
        latest
            .as_ref()
            .is_some_and(|(latest, load)| latest == choice && load.peek().is_some())
    }

    /// Wait for the load of the latest choice, even one requested meanwhile.
    pub(crate) async fn settle(&self) {
        loop {
            let pending = self.0.borrow().as_ref().map(|(_, load)| load.clone());
            let Some(load) = pending.filter(|load| load.peek().is_none()) else {
                return;
            };
            load.await;
        }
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

    // Matrix identifiers typed by hand, and links that `linkify` does not
    // know, such as `matrix:` ones. Each is skipped to the next space.
    ranges.extend(text.split(char::is_whitespace).filter_map(|token| {
        let start = token.as_ptr() as usize - text.as_ptr() as usize;
        Some(start + address_start(token)?..start + token.len())
    }));

    ranges
}

/// Where a Matrix identifier or a link without `//` starts in `token`, which
/// may have punctuation or Markdown before it.
fn address_start(token: &str) -> Option<usize> {
    let mut after_word = false;

    token.char_indices().find_map(|(start, c)| {
        let rest = &token[start..];
        let found = !after_word && (is_matrix_id(rest) || is_link(rest));
        after_word = c.is_alphanumeric();
        found.then_some(start)
    })
}

/// Whether `text` starts with a Matrix identifier, such as `@user:server`.
fn is_matrix_id(text: &str) -> bool {
    let Some(rest) = text.strip_prefix(['@', '#', '!', '$']) else {
        return false;
    };
    let has_server = rest.split_once(':').is_some_and(|(local, server)| {
        !local.is_empty() && server.starts_with(|c: char| c.is_alphanumeric() || c == '[')
    });
    // Since room version 12, a room ID is a hash without a server name, as
    // event IDs have been since version 4.
    let is_hash = text.starts_with(['!', '$'])
        && rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .count()
            == 43;

    has_server || is_hash
}

/// Whether `text` starts with a link whose scheme has no `//`.
fn is_link(text: &str) -> bool {
    const SCHEMES: &[&str] = &[
        "geo:", "magnet:", "mailto:", "matrix:", "sip:", "sips:", "tel:", "xmpp:",
    ];

    SCHEMES.iter().any(|scheme| {
        text.len() > scheme.len()
            && text
                .get(..scheme.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    })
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
        // Punctuation and Markdown around an identifier.
        for text in [
            "see (@alcie:exmaple.org)",
            "\"@alcie:exmaple.org\"",
            "**@alcie:exmaple.org**",
            "_@alcie:exmaple.org_",
            "<@alcie:exmaple.org>",
            "see (#rooom:exmaple.org), hello",
            "hello,!rooom:exmaple.org",
            "“$evnt:exmaple.org”",
            // Room and event IDs without a server name.
            "(!wrold_wrold-wrold_wrold-wrold_wrold-wrold_w)",
            "$wrold_wrold-wrold_wrold-wrold_wrold-wrold_w.",
        ] {
            assert_eq!(misspelled(text), Vec::<&str>::new(), "{text}");
        }
        // Without a server name it is prose.
        assert_eq!(misspelled("#wrold @helo: see!"), ["wrold", "helo"]);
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
        // Links without `//`.
        for text in [
            "matrix:u/alcie:exmaple.org",
            "see matrix:r/rooom:exmaple.org?action=join",
            "(mailto:foo@exmaple.org)",
            "\"MAILTO:foo@exmaple.org\"",
            "<matrix:u/alcie:exmaple.org>",
            "**xmpp:alcie@exmaple.org**",
            "magnet:?dn=wrold",
            "tel:wrold sip:alcie@exmaple geo:wrold",
        ] {
            assert_eq!(misspelled(text), Vec::<&str>::new(), "{text}");
        }
        assert_eq!(misspelled("matrix: wrold"), ["matrix", "wrold"]);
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
        // Another language of the list is not used instead.
        assert_eq!(language(&["de_DE", "en_US"]), None);
        assert_eq!(language(&["de_DE", "de", "en", "C"]), None);
        assert_eq!(
            language(&["en_GB.UTF-8", "en_GB", "en.UTF-8", "en", "C"]).unwrap(),
            "en-US"
        );
        assert_eq!(language(&["C", "en_US"]).unwrap(), "en-US");
    }

    #[test]
    fn english_without_a_region_of_its_own_is_american() {
        let british = dictionaries(&["en_GB"]);
        let american = dictionaries(&["en_US", "en_AU"]);
        let british = british.path().to_str().unwrap();
        let both = [british, american.path().to_str().unwrap()];
        let language = |dirs: &[&str], locales: &[&str]| {
            ZspellChecker::load(dirs, locales).map(|c| c.languages()[0].as_str().to_owned())
        };

        assert_eq!(language(&both, &["en"]).unwrap(), "en-US");
        assert_eq!(language(&both, &["en_CA", "en"]).unwrap(), "en-US");
        assert_eq!(language(&both, &["en_GB", "en"]).unwrap(), "en-GB");
        // Another English is better than none.
        assert_eq!(language(&[british], &["en_CA", "en"]).unwrap(), "en-GB");
    }

    #[test]
    fn suggestions_keep_capitals_and_apostrophes() {
        let dir = dictionaries(&["en_US"]);
        let checker = ZspellChecker::load(&[dir.path().to_str().unwrap()], &["en_US"]).unwrap();

        assert_eq!(checker.suggestions("wrold"), ["world"]);
        assert_eq!(checker.suggestions("Wrold"), ["World"]);
        assert_eq!(checker.suggestions("WROLD"), ["WORLD"]);
        assert_eq!(checker.suggestions("do'nt"), ["don't"]);
        assert_eq!(checker.suggestions("Do\u{2019}nt"), ["Don\u{2019}t"]);
        // A proper noun keeps its capital, so a lower case word is not offered it.
        assert_eq!(checker.suggestions("Lodnon"), ["London"]);
        assert_eq!(checker.suggestions("lodnon"), Vec::<String>::new());
        assert_eq!(checker.suggestions("x"), Vec::<String>::new());
    }

    #[test]
    fn a_word_after_non_ascii_text_gets_suggestions() {
        let dir = dictionaries(&["en_US"]);
        let checker = ZspellChecker::load(&[dir.path().to_str().unwrap()], &["en_US"]).unwrap();
        let text = "café 😀 wrold";

        let findings = checker.check(text, &checker.languages()[0]);

        assert_eq!(findings.len(), 1);
        assert_eq!(
            checker.suggestions(&text[findings[0].range.clone()]),
            ["world"]
        );
    }

    #[test]
    fn installed_dictionaries_have_both_files() {
        let first = dictionaries(&["pt_BR", "en_US"]);
        let second = dictionaries(&["en_US", "en_GB"]);
        std::fs::write(first.path().join("hyph_de_DE.dic"), "UTF-8\n").unwrap();
        std::fs::write(first.path().join("fr_FR.aff"), "SET UTF-8\n").unwrap();

        assert_eq!(
            installed_dictionaries(&[
                first.path().to_str().unwrap(),
                "/nonexistent",
                second.path().to_str().unwrap(),
            ]),
            ["en_GB", "en_US", "pt_BR"]
        );
    }

    #[test]
    fn a_dictionary_in_another_encoding_is_not_listed() {
        let dir = dictionaries(&["en_US", "de_DE", "fr_FR"]);
        std::fs::write(dir.path().join("de_DE.aff"), b"# \xfc\nSET ISO8859-1\n").unwrap();
        std::fs::write(dir.path().join("fr_FR.aff"), "\u{feff}SET UTF-8\r\n").unwrap();

        assert_eq!(
            installed_dictionaries(&[dir.path().to_str().unwrap()]),
            ["en_US", "fr_FR"]
        );
    }

    #[test]
    fn a_chosen_language_is_loaded_instead_of_the_locale() {
        let dir = dictionaries(&["pt_BR", "en_US"]);
        let dirs = [dir.path().to_str().unwrap()];
        let language = |choice: &str| {
            ZspellChecker::load_choice(&dirs, choice, &["en_US"])
                .map(|c| c.languages()[0].as_str().to_owned())
        };

        assert_eq!(language("").unwrap(), "en-US");
        assert_eq!(language("pt_BR").unwrap(), "pt-BR");
        // Not installed: nothing is checked.
        assert_eq!(language("de_DE"), None);
        assert_eq!(language("../en_US"), None);
    }

    #[test]
    fn a_byte_order_mark_is_not_part_of_the_dictionary() {
        let dir = dictionaries(&["en_GB"]);
        for (file, content) in [
            ("en_GB.aff", "\u{feff}# British\nSET UTF-8\n"),
            ("en_GB.dic", "\u{feff}1\nhello\n"),
        ] {
            std::fs::write(dir.path().join(file), content).unwrap();
        }

        let checker = ZspellChecker::load(&[dir.path().to_str().unwrap()], &["en_GB"]).unwrap();

        assert_eq!(checker.check("hello", &checker.languages()[0]), []);
    }

    #[test]
    fn an_older_load_does_not_replace_a_newer_choice() {
        let latest = Latest::<&str>::default();
        let (finish_old, old) = futures_channel::oneshot::channel();

        latest.request("old", || async { old.await.unwrap() });
        latest.request("new", || async { "new" });
        assert_eq!(latest.settle().now_or_never(), Some(()));
        finish_old.send("old").ok();

        assert_eq!(latest.get(), Some("new"));
        // The same choice is not loaded again.
        latest.request("new", || async { "again" });
        assert_eq!(latest.get(), Some("new"));
    }

    #[test]
    fn both_flatpaks_bring_the_dictionary() {
        for manifest in [
            include_str!("../../org.tunaos.mandelbrot.json"),
            include_str!("../../build-aux/org.tunaos.mandelbrot.Devel.json"),
        ] {
            assert!(manifest.contains("/app/share/hunspell/en_US.dic"));
            assert!(manifest.contains("/app/share/hunspell/en_US.aff"));
            assert!(manifest.contains("/app/share/hunspell/en_GB.dic"));
            assert!(manifest.contains("/app/share/hunspell/en_GB.aff"));
        }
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
