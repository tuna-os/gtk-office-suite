// odp_fields.rs — a slide's page fields in ODF: what `page_fields.rs`
// models, read from and written to `content.xml`.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Three places hold them. The page's drawing-page style says which fields
// show; `presentation:footer-decl` and `presentation:date-time-decl`, ahead
// of the pages, hold the texts; and the page names the declarations it uses.

use std::collections::HashMap;

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

use crate::engine::Slide;
use crate::odp::{attr_of as attr, esc};
use crate::page_fields::{DateFormat, PageFields, SlideDate};

/// The declarations a page names (`presentation:use-footer-name`,
/// `presentation:use-date-time-name`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Uses {
    footer: Option<String>,
    date: Option<String>,
}

impl Uses {
    pub(crate) fn of(page: &BytesStart) -> Uses {
        Uses { footer: attr(page, "presentation:use-footer-name"), date: attr(page, "presentation:use-date-time-name") }
    }
}

/// Which fields a drawing-page style shows.
#[derive(Clone, Copy, Debug)]
struct Shows {
    number: bool,
    footer: bool,
    date: bool,
}

/// What Impress shows for a page whose style doesn't say: the footer and
/// the date, not the number.
const UNSTATED: Shows = Shows { number: false, footer: true, date: true };

/// A `presentation:date-time-decl`: its text, or the data style today's
/// date is written in.
enum DateDecl {
    Fixed(String),
    Today(Option<String>),
}

/// Everything `content.xml` says about page fields.
#[derive(Default)]
pub(crate) struct FieldDefs {
    shows: HashMap<String, Shows>,
    footers: HashMap<String, String>,
    dates: HashMap<String, DateDecl>,
    formats: HashMap<String, DateFormat>,
    language: String,
}

/// The format a `number:date-style` is, by the parts it has: Impress
/// writes one of its own list, and only what tells them apart is read.
#[derive(Default)]
struct DateParts {
    automatic: bool,
    weekday: Option<bool>,
    month_name: Option<bool>,
    long_year: bool,
}

impl DateParts {
    fn format(&self) -> DateFormat {
        match (self.weekday, self.month_name) {
            (Some(true), _) => DateFormat::FullWeekdayLong,
            (Some(false), _) => DateFormat::WeekdayLong,
            (None, Some(true)) => DateFormat::Long,
            (None, Some(false)) => DateFormat::Abbreviated,
            // The "system" short date is written with a four-digit year,
            // and shown with two.
            (None, None) if self.long_year && !self.automatic => DateFormat::Numeric,
            (None, None) => DateFormat::Short,
        }
    }
}

impl FieldDefs {
    pub(crate) fn read(content: &str, styles: &str) -> FieldDefs {
        let mut defs = FieldDefs { language: default_language(styles).unwrap_or_else(|| "en-US".into()), ..Default::default() };
        let mut reader = Reader::from_str(content);
        let mut style: Option<String> = None;
        let mut date_style: Option<(String, DateParts)> = None;
        // The declaration being read: a footer's name, or a date's.
        let mut decl: Option<(bool, String)> = None;
        let mut text = String::new();
        loop {
            let event = reader.read_event();
            match &event {
                Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                    let empty = matches!(event, Ok(Event::Empty(_)));
                    let long = || attr(e, "number:style").as_deref() == Some("long");
                    match e.name().as_ref() {
                        // The declarations come first: the pages hold nothing
                        // more to read here.
                        "draw:page" => break,
                        "style:style" => style = attr(e, "style:name"),
                        "style:drawing-page-properties" => {
                            if let Some(name) = style.clone() {
                                // A slide that hides its master's objects hides
                                // the fields, which are the master's, too.
                                let hidden = attr(e, "presentation:background-objects-visible").as_deref() == Some("false");
                                let shows = |field: &str, unstated: bool| !hidden && attr(e, field).map_or(unstated, |v| v == "true");
                                defs.shows.insert(
                                    name,
                                    Shows {
                                        number: shows("presentation:display-page-number", UNSTATED.number),
                                        footer: shows("presentation:display-footer", UNSTATED.footer),
                                        date: shows("presentation:display-date-time", UNSTATED.date),
                                    },
                                );
                            }
                        }
                        "number:date-style" => {
                            let automatic = attr(e, "number:automatic-order").as_deref() == Some("true");
                            date_style = attr(e, "style:name").map(|n| (n, DateParts { automatic, ..Default::default() }));
                        }
                        "number:day-of-week" => date_style.iter_mut().for_each(|(_, p)| p.weekday = Some(long())),
                        "number:month" if attr(e, "number:textual").as_deref() == Some("true") => {
                            date_style.iter_mut().for_each(|(_, p)| p.month_name = Some(long()));
                        }
                        "number:year" => date_style.iter_mut().for_each(|(_, p)| p.long_year = long()),
                        "presentation:footer-decl" if !empty => {
                            decl = attr(e, "presentation:name").map(|n| (true, n));
                            text.clear();
                        }
                        "presentation:date-time-decl" => {
                            let Some(name) = attr(e, "presentation:name") else { continue };
                            if attr(e, "presentation:source").as_deref() == Some("current-date") {
                                defs.dates.insert(name, DateDecl::Today(attr(e, "style:data-style-name")));
                            } else if !empty {
                                decl = Some((false, name));
                                text.clear();
                            }
                        }
                        "text:s" if decl.is_some() => {
                            let n = attr(e, "text:c").and_then(|c| c.parse::<usize>().ok()).unwrap_or(1);
                            text.extend(std::iter::repeat_n(' ', n.min(1000)));
                        }
                        _ => {}
                    }
                }
                Ok(Event::Text(t)) if decl.is_some() => text.push_str(&crate::engine::unescape_text(t)),
                Ok(Event::GeneralRef(r)) if decl.is_some() => text.push_str(&crate::engine::resolve_general_ref(r)),
                Ok(Event::End(e)) => match e.name().as_ref() {
                    "style:style" => style = None,
                    "number:date-style" => {
                        if let Some((name, parts)) = date_style.take() {
                            defs.formats.insert(name, parts.format());
                        }
                    }
                    "presentation:footer-decl" | "presentation:date-time-decl" => match decl.take() {
                        Some((true, name)) => {
                            defs.footers.insert(name, std::mem::take(&mut text));
                        }
                        Some((false, name)) => {
                            defs.dates.insert(name, DateDecl::Fixed(std::mem::take(&mut text)));
                        }
                        None => {}
                    },
                    _ => {}
                },
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        defs
    }

    /// A page's fields, by its drawing-page style and what it names.
    pub(crate) fn fields(&self, style: Option<&str>, uses: &Uses) -> PageFields {
        let shows = style.and_then(|s| self.shows.get(s)).copied().unwrap_or(UNSTATED);
        let date = match uses.date.as_ref().and_then(|n| self.dates.get(n)) {
            None => SlideDate::default(),
            Some(DateDecl::Fixed(text)) => SlideDate::Fixed(text.clone()),
            Some(DateDecl::Today(format)) => SlideDate::Today {
                format: format.as_ref().and_then(|n| self.formats.get(n)).copied().unwrap_or_default(),
                language: self.language.clone(),
            },
        };
        PageFields {
            show_number: shows.number,
            show_footer: shows.footer,
            footer: uses.footer.as_ref().and_then(|n| self.footers.get(n)).cloned().unwrap_or_default(),
            show_date: shows.date,
            date,
        }
    }
}

/// The language a document's drawn text is in (`en-US`), from its default
/// graphic style.
fn default_language(styles: &str) -> Option<String> {
    let mut reader = Reader::from_str(styles);
    let mut graphic = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.name().as_ref() {
                "style:default-style" => graphic = attr(&e, "style:family").as_deref() == Some("graphic"),
                "style:text-properties" if graphic => {
                    let known = |v: &String| !v.is_empty() && v != "none";
                    let language = attr(&e, "fo:language").filter(known)?;
                    return Some(match attr(&e, "fo:country").filter(known) {
                        Some(country) => format!("{language}-{country}"),
                        None => language,
                    });
                }
                _ => {}
            },
            Ok(Event::End(e)) if e.name().as_ref() == "style:default-style" => graphic = false,
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

/// The language to save as the document's: the one its dates are written in.
pub(crate) fn language_attrs(slides: &[Slide]) -> String {
    let language = slides.iter().find_map(|s| match &s.fields.date {
        SlideDate::Today { language, .. } => Some(language.as_str()),
        SlideDate::Fixed(_) => None,
    });
    match language.map(|l| l.split_once('-').unwrap_or((l, "none"))) {
        Some((language, country)) => format!(" fo:language=\"{}\" fo:country=\"{}\"", esc(language), esc(country)),
        None => String::new(),
    }
}

/// The drawing-page properties saying which fields a slide shows. All three
/// are stated, since what is left out is not off (`UNSTATED`).
pub(crate) fn display_attrs(fields: &PageFields) -> String {
    format!(
        " presentation:display-footer=\"{}\" presentation:display-page-number=\"{}\" presentation:display-date-time=\"{}\"",
        fields.show_footer, fields.show_number, fields.show_date
    )
}

/// The declarations of a deck being written, each text once.
#[derive(Default)]
pub(crate) struct Decls {
    footers: Vec<String>,
    dates: Vec<SlideDate>,
}

fn number_of<T: PartialEq + Clone>(list: &mut Vec<T>, item: &T) -> usize {
    list.iter().position(|x| x == item).unwrap_or_else(|| {
        list.push(item.clone());
        list.len() - 1
    }) + 1
}

/// `text` with each space ODF would fold into the one before written out.
fn spaced(text: &str) -> String {
    let mut out = String::new();
    let mut after_space = true;
    for c in text.chars() {
        if c == ' ' && after_space {
            out.push_str("<text:s/>");
        } else {
            out.push_str(&esc(c.encode_utf8(&mut [0; 4])));
        }
        after_space = c == ' ';
    }
    out
}

impl Decls {
    /// The attributes naming a slide's declarations on its page.
    pub(crate) fn uses(&mut self, fields: &PageFields) -> String {
        let mut out = String::new();
        if !fields.footer.is_empty() {
            out.push_str(&format!(" presentation:use-footer-name=\"ftr{}\"", number_of(&mut self.footers, &fields.footer)));
        }
        if fields.date != SlideDate::default() {
            out.push_str(&format!(" presentation:use-date-time-name=\"dtd{}\"", number_of(&mut self.dates, &fields.date)));
        }
        out
    }

    /// The declarations, for the start of `office:presentation`.
    pub(crate) fn declare(&self) -> String {
        let mut out = String::new();
        for (i, text) in self.footers.iter().enumerate() {
            out.push_str(&format!("<presentation:footer-decl presentation:name=\"ftr{}\">{}</presentation:footer-decl>", i + 1, spaced(text)));
        }
        for (i, date) in self.dates.iter().enumerate() {
            let name = i + 1;
            out.push_str(&match date {
                SlideDate::Fixed(text) => format!(
                    "<presentation:date-time-decl presentation:name=\"dtd{name}\" presentation:source=\"fixed\">{}</presentation:date-time-decl>",
                    spaced(text)
                ),
                SlideDate::Today { .. } => format!(
                    "<presentation:date-time-decl presentation:name=\"dtd{name}\" presentation:source=\"current-date\" style:data-style-name=\"Date{name}\"/>"
                ),
            });
        }
        out
    }

    /// The data styles the dates name, for `office:automatic-styles`.
    /// Impress knows its formats by these exact parts, day first whatever
    /// the language, and falls back to another for anything else.
    pub(crate) fn date_styles(&self) -> String {
        const DAY: &str = "<number:day/><number:text>. </number:text>";
        const YEAR: &str = "<number:text> </number:text><number:year number:style=\"long\"/>";
        const MONTH: &str = "<number:month number:style=\"long\" number:textual=\"true\"/>";
        const NUMERIC: &str = "<number:day number:style=\"long\"/><number:text>.</number:text><number:month number:style=\"long\"/><number:text>.</number:text>";
        let mut out = String::new();
        for (i, date) in self.dates.iter().enumerate() {
            let SlideDate::Today { format, .. } = date else { continue };
            let parts = match format {
                DateFormat::Short => format!("{NUMERIC}<number:year/>"),
                DateFormat::Numeric => format!("{NUMERIC}<number:year number:style=\"long\"/>"),
                DateFormat::Abbreviated => format!("{DAY}<number:month number:textual=\"true\"/>{YEAR}"),
                DateFormat::Long => format!("{DAY}{MONTH}{YEAR}"),
                DateFormat::WeekdayLong => format!("<number:day-of-week/><number:text>, </number:text>{DAY}{MONTH}{YEAR}"),
                DateFormat::FullWeekdayLong => {
                    format!("<number:day-of-week number:style=\"long\"/><number:text>, </number:text>{DAY}{MONTH}{YEAR}")
                }
            };
            out.push_str(&format!("<number:date-style style:name=\"Date{}\">{parts}</number:date-style>", i + 1));
        }
        out
    }
}
