// page_fields.rs — the slide number, footer and date a master places and
// each slide switches on for itself.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// ODF splits these in two. The master page holds the frames
// (`presentation:class="page-number"`, `"footer"`, `"date-time"`), which
// say where a field goes and how it looks. Each slide says whether it shows
// them (`presentation:display-page-number` and the like) and what its
// footer and date read (`odp_fields.rs`). In the model the frames are the
// master's text boxes with a page-field placeholder, holding a mark where
// the value goes, and the slide's side is `PageFields`; `on_slide` puts the
// two together for whoever draws a slide.

use std::borrow::Cow;

use crate::engine::{Slide, SlideObject};
use crate::layouts::Placeholder;

/// Stands for the slide's number in a master's or layout's text: what
/// PowerPoint caches in one (`a:fld type="slidenum"`).
pub const SLIDE_NUMBER_MARK: &str = "\u{2039}#\u{203a}";
/// Stands for how many slides the deck has.
pub const SLIDE_COUNT_MARK: &str = "\u{2039}##\u{203a}";

/// Which of its master's page fields a slide shows, and what they read. A
/// text is kept while its field is off, as Impress keeps it.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PageFields {
    pub show_number: bool,
    pub show_footer: bool,
    pub footer: String,
    pub show_date: bool,
    pub date: SlideDate,
}

/// What a slide's date field reads.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SlideDate {
    /// Text typed once.
    Fixed(String),
    /// The day the slide is shown, as `language` (`en-US`) writes it.
    Today { format: DateFormat, language: String },
}

impl Default for SlideDate {
    fn default() -> Self {
        SlideDate::Fixed(String::new())
    }
}

impl SlideDate {
    fn text(&self, today: jiff::civil::Date) -> String {
        match self {
            SlideDate::Fixed(text) => text.clone(),
            SlideDate::Today { format, language } => format.text(today, language),
        }
    }
}

/// The date formats Impress offers. It keeps which one was picked, not a
/// pattern: the order and separators come from the text's language.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DateFormat {
    /// 12/31/26
    #[default]
    Short,
    /// 12/31/2026
    Numeric,
    /// Dec 31, 2026
    Abbreviated,
    /// December 31, 2026
    Long,
    /// Thu, December 31, 2026
    WeekdayLong,
    /// Thursday, December 31, 2026
    FullWeekdayLong,
}

impl DateFormat {
    /// `date` as `language` writes it, matching Impress. Month and day
    /// names are English only: another language's long date is written in
    /// its numbers rather than in the wrong words.
    pub fn text(self, date: jiff::civil::Date, language: &str) -> String {
        let (lang, region) = language.split_once('-').unwrap_or((language, ""));
        let american = matches!(region, "" | "US" | "CA");
        let pattern = match self {
            DateFormat::Short => numeric_pattern(lang, region).replace("%Y", "%y"),
            DateFormat::Numeric => numeric_pattern(lang, region).to_string(),
            _ if !matches!(lang, "" | "en") => numeric_pattern(lang, region).to_string(),
            _ => {
                let month = if self == DateFormat::Abbreviated { "%b" } else { "%B" };
                let day = if american { format!("{month} %-d, %Y") } else { format!("%-d {month} %Y") };
                let comma = if american || region == "AU" { "," } else { "" };
                match self {
                    DateFormat::WeekdayLong => format!("%a{comma} {day}"),
                    DateFormat::FullWeekdayLong => format!("%A{comma} {day}"),
                    _ => day,
                }
            }
        };
        date.strftime(&pattern).to_string()
    }
}

/// A language's all-numbers date, as LibreOffice 24.2 writes each.
fn numeric_pattern(lang: &str, region: &str) -> &'static str {
    match (lang, region) {
        ("" | "en", "" | "US") => "%m/%d/%Y",
        ("en", "CA" | "ZA") | ("fr", "CA") | ("sv", _) => "%Y-%m-%d",
        ("en" | "fr" | "es" | "it", _) | ("pt", "BR") => "%d/%m/%Y",
        ("nl" | "da" | "pt", _) => "%d-%m-%Y",
        ("de" | "nb" | "fi" | "pl" | "ru" | "cs" | "tr", _) => "%d.%m.%Y",
        ("ja" | "zh" | "ko", _) => "%Y/%m/%d",
        _ => "%Y-%m-%d",
    }
}

/// Where a slide stands in its deck, for the fields that say so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlidePosition {
    /// Counted from 1, hidden slides included, as Impress does.
    pub number: usize,
    pub count: usize,
}

impl SlidePosition {
    pub fn of(index: usize, slides: &[Slide]) -> Self {
        SlidePosition { number: index + 1, count: slides.len() }
    }
}

/// A master's or layout's object as a slide over it shows it, or `None`
/// when it doesn't. A title's or outline's text there is a prompt ("Click
/// to edit Master title style") for whoever edits the master, never slide
/// content; a page field shows where the slide asks for it, with the
/// slide's own value. A header is for notes and handouts only.
pub fn on_slide<'a>(object: &'a SlideObject, fields: &PageFields, at: SlidePosition) -> Option<Cow<'a, SlideObject>> {
    let SlideObject::TextBox { text, body, .. } = object else { return Some(Cow::Borrowed(object)) };
    let own = match body.placeholder {
        None if !text.contains(SLIDE_NUMBER_MARK) && !text.contains(SLIDE_COUNT_MARK) => return Some(Cow::Borrowed(object)),
        None => None,
        Some(Placeholder::PageNumber) if fields.show_number => Some(at.number.to_string()),
        Some(Placeholder::Footer) if fields.show_footer => Some(fields.footer.clone()),
        Some(Placeholder::DateTime) if fields.show_date => Some(fields.date.text(jiff::Zoned::now().date())),
        Some(_) => return None,
    };
    let own = own.zip(body.placeholder.and_then(Placeholder::odf_field));
    // The field's own value goes in last: a footer's text is not searched
    // for marks.
    let fill = |s: &str| {
        let s = s.replace(SLIDE_NUMBER_MARK, &at.number.to_string()).replace(SLIDE_COUNT_MARK, &at.count.to_string());
        match &own {
            Some((value, (mark, _))) => s.replace(mark, value),
            None => s,
        }
    };
    let mut shown = object.clone();
    if let SlideObject::TextBox { text, runs, body, .. } = &mut shown {
        *text = fill(text);
        for run in runs.iter_mut() {
            run.text = fill(&run.text);
        }
        body.placeholder = None;
        if text.trim().is_empty() {
            return None;
        }
    }
    Some(Cow::Owned(shown))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: SlidePosition = SlidePosition { number: 3, count: 12 };

    fn frame(placeholder: Option<Placeholder>, text: &str) -> SlideObject {
        SlideObject::TextBox {
            text: text.into(),
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 20.0,
            rotation: 0.0,
            // A run a word, as a field is one of its own.
            runs: text
                .split_inclusive(' ')
                .map(|t| suite_common_core::document::Run { text: t.into(), style: Default::default() })
                .collect(),
            body: crate::engine::TextBody { placeholder, ..Default::default() },
        }
    }

    fn shown(o: &SlideObject, fields: &PageFields) -> Option<String> {
        on_slide(o, fields, AT).map(|o| match &*o {
            SlideObject::TextBox { text, runs, .. } => {
                assert_eq!(&runs.iter().map(|r| r.text.as_str()).collect::<String>(), text);
                text.clone()
            }
            _ => unreachable!(),
        })
    }

    #[test]
    fn a_page_field_shows_only_where_the_slide_asks_with_its_own_value() {
        let number = frame(Some(Placeholder::PageNumber), "Page <number> of \u{2039}##\u{203a}");
        let footer = frame(Some(Placeholder::Footer), "<footer>");
        let date = frame(Some(Placeholder::DateTime), "<date/time>");
        let off = PageFields { footer: "kept".into(), ..Default::default() };
        for o in [&number, &footer, &date] {
            assert_eq!(shown(o, &off), None);
        }
        let on = PageFields {
            show_number: true,
            show_footer: true,
            footer: "Q3 \u{2039}#\u{203a}".into(),
            show_date: true,
            date: SlideDate::Fixed("May".into()),
        };
        assert_eq!(shown(&number, &on).as_deref(), Some("Page 3 of 12"));
        assert_eq!(shown(&footer, &on).as_deref(), Some("Q3 \u{2039}#\u{203a}"), "typed text is not a field");
        assert_eq!(shown(&date, &on).as_deref(), Some("May"));
        let empty = PageFields { show_footer: true, ..Default::default() };
        assert_eq!(shown(&footer, &empty), None, "a footer nobody typed draws nothing");
        for prompt in [Placeholder::Title, Placeholder::Body, Placeholder::Header] {
            assert_eq!(shown(&frame(Some(prompt), "Click to edit"), &on), None);
        }
    }

    #[test]
    fn a_number_in_the_masters_own_text_shows_whatever_the_slide_says() {
        assert_eq!(shown(&frame(None, "\u{2039}#\u{203a} / \u{2039}##\u{203a}"), &PageFields::default()).as_deref(), Some("3 / 12"));
    }

    /// Each expected text is what LibreOffice 24.2 printed for the format.
    #[test]
    fn todays_date_reads_as_impress_writes_it() {
        let day = jiff::civil::date(2026, 12, 31);
        for (format, language, want) in [
            (DateFormat::Short, "en-US", "12/31/26"),
            (DateFormat::Numeric, "en-US", "12/31/2026"),
            (DateFormat::Abbreviated, "en-US", "Dec 31, 2026"),
            (DateFormat::Long, "en-US", "December 31, 2026"),
            (DateFormat::WeekdayLong, "en-US", "Thu, December 31, 2026"),
            (DateFormat::FullWeekdayLong, "en-US", "Thursday, December 31, 2026"),
            (DateFormat::Abbreviated, "en-GB", "31 Dec 2026"),
            (DateFormat::WeekdayLong, "en-GB", "Thu 31 December 2026"),
            (DateFormat::FullWeekdayLong, "en-AU", "Thursday, 31 December 2026"),
            (DateFormat::Short, "en-CA", "26-12-31"),
            (DateFormat::Numeric, "de-DE", "31.12.2026"),
            (DateFormat::Numeric, "fr-FR", "31/12/2026"),
            (DateFormat::Numeric, "pt-PT", "31-12-2026"),
            (DateFormat::Short, "ja-JP", "26/12/31"),
        ] {
            assert_eq!(format.text(day, language), want, "{format:?} {language}");
        }
        assert_eq!(DateFormat::Long.text(day, "de-DE"), "31.12.2026", "no English month in a German deck");
    }
}
