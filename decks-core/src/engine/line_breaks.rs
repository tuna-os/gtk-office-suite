//! Where Impress and Pango disagree on breaking a line inside a word.
//!
//! Pango follows the Unicode line-breaking rules (UAX #14). LibreOffice
//! breaks slide text by its own version of them, which differs around
//! hyphens, slashes and the punctuation in front of a number. A line broken
//! elsewhere moves every line below it, so a wrapped "2018-2019" heading or
//! a reference list with web addresses drifted from Impress's rendering.
//! The rules here were measured on LibreOffice 24.2 (render-lab fixture
//! `decks/line-break-punctuation`).

use std::ops::Range;

/// The byte ranges of a paragraph where line breaks need correcting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LineBreaks {
    /// Text a line may start with: digits right after a hyphen, or a slash
    /// after a space.
    pub before: Vec<Range<usize>>,
    /// Two characters no line breaks between.
    pub never: Vec<Range<usize>>,
}

/// How many corrections one paragraph takes, each way. The file decides how
/// many it holds, and Pango's time grows with the square of a layout's
/// attributes; no slide's paragraph comes near this.
const MAX_CORRECTIONS: usize = 1024;

/// How the breaks inside `text`'s words, one paragraph, differ from
/// Unicode's where Impress wraps it:
///
/// - A line breaks after a hyphen in front of a digit: "2018-" over "2019",
///   "COVID-" over "19", and even "-" over "5".
/// - A line breaks after a slash only in the paragraph's first word:
///   "and/or" or a web address later in it moves to the next line whole,
///   and breaks at a slash nowhere. A tab or a no-break space ends no word
///   here.
/// - A line breaks at a space in front of a slash.
/// - No line breaks between a full stop, comma, colon or semicolon and a
///   digit: "No.5678" stays whole.
pub fn impress_line_breaks(text: &str) -> LineBreaks {
    let mut out = LineBreaks::default();
    let mut spaced = false;
    let mut prev = None;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        spaced |= c.is_whitespace() && !matches!(c, '\t' | '\u{a0}' | '\u{202f}');
        let Some(&(next_at, next)) = chars.peek() else { break };
        match c {
            '-' if next.is_ascii_digit() => {
                let digits = text[next_at..].bytes().take_while(u8::is_ascii_digit).count();
                out.before.push(next_at..next_at + digits);
            }
            '/' => {
                if prev == Some(' ') {
                    out.before.push(at..at + 1);
                }
                if spaced && !next.is_whitespace() {
                    out.never.push(at..next_at + next.len_utf8());
                }
            }
            '.' | ',' | ':' | ';' if next.is_ascii_digit() => out.never.push(at..next_at + 1),
            _ => {}
        }
        prev = Some(c);
    }
    out.before.truncate(MAX_CORRECTIONS);
    out.never.truncate(MAX_CORRECTIONS);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn before(text: &str) -> Vec<&str> {
        impress_line_breaks(text).before.into_iter().map(|r| &text[r]).collect()
    }

    fn never(text: &str) -> Vec<&str> {
        impress_line_breaks(text).never.into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn a_line_may_break_between_a_hyphen_and_a_digit() {
        assert_eq!(before("2018-2019 and COVID-19, é-5"), ["2019", "19", "5"]);
        assert_eq!(before("2026-01-15"), ["01", "15"]);
        assert!(before("well-known 1234 – 5678").is_empty());
    }

    #[test]
    fn a_slash_breaks_a_line_only_in_the_first_word() {
        assert!(never("https://www.gov.uk/guidance").is_empty());
        assert!(never("one\tand/or").is_empty(), "a tab ends no word");
        assert_eq!(never("one and/or two"), ["/o"]);
        assert_eq!(never("See www.gov.uk/é"), ["/é"]);
        assert_eq!(never("one\u{2028}and/or"), ["/o"], "a manual line break does");
        assert_eq!(before("one /two a/b"), ["/"], "a line may start with a slash after a space");
        assert!(never("one / two/ three/").is_empty(), "a space after it still breaks");
    }

    #[test]
    fn a_hostile_paragraph_is_corrected_only_so_far() {
        let breaks = impress_line_breaks(&" /a-1".repeat(5_000));
        assert_eq!((breaks.before.len(), breaks.never.len()), (MAX_CORRECTIONS, MAX_CORRECTIONS));
    }

    #[test]
    fn punctuation_keeps_the_number_after_it() {
        assert_eq!(never("No.5 a,6 b:7 c;8"), [".5", ",6", ":7", ";8"]);
        assert!(never("One. 2, x.y").is_empty());
    }
}
