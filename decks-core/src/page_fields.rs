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
//
// A .pptx slide holds its fields itself, as text boxes that say which field
// they are (`held`). `of_slide` and `change_ops`, behind the inspector's
// switches, make the two kinds one: a slide shows a field when either does.

use std::borrow::Cow;

use crate::engine::{MasterSlide, ParaAlign, ParaStyle, Slide, SlideObject, TextBody};
use crate::layouts::{Placeholder, PlaceholderKey};
use crate::ops::Op;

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
    /// Whether it leaves out all its master places, the fields included
    /// (pptx `showMasterSp="0"`, ODF
    /// `presentation:background-objects-visible="false"`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hide_master_objects: bool,
}

impl PageFields {
    /// Whether `next` is these with one letter or digit typed into the
    /// footer or the date.
    pub(crate) fn one_char_typed(&self, next: &PageFields) -> bool {
        use crate::controller::one_word_char_added as added;
        let footer = PageFields { footer: next.footer.clone(), ..self.clone() };
        let date = PageFields { date: next.date.clone(), ..self.clone() };
        (footer == *next && added(&self.footer, &next.footer))
            || (date == *next && matches!((&self.date, &next.date), (SlideDate::Fixed(a), SlideDate::Fixed(b)) if added(a, b)))
    }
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
    /// What it reads on a slide shown today.
    pub fn text_today(&self) -> String {
        self.text(jiff::Zoned::now().date())
    }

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
    pub const ALL: [DateFormat; 6] = [
        DateFormat::Short,
        DateFormat::Numeric,
        DateFormat::Abbreviated,
        DateFormat::Long,
        DateFormat::WeekdayLong,
        DateFormat::FullWeekdayLong,
    ];

    /// The formats that write today's date apart in `language`, each with
    /// what it writes. A language whose month names aren't known has only the two.
    pub fn choices_today(language: &str) -> Vec<(DateFormat, String)> {
        Self::choices(jiff::Zoned::now().date(), language)
    }

    fn choices(date: jiff::civil::Date, language: &str) -> Vec<(DateFormat, String)> {
        let mut out: Vec<(DateFormat, String)> = Vec::new();
        for format in Self::ALL {
            let text = format.text(date, language);
            if out.iter().all(|(_, t)| *t != text) {
                out.push((format, text));
            }
        }
        out
    }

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
    if fields.hide_master_objects {
        return None;
    }
    let SlideObject::TextBox { text, body, .. } = object else { return Some(Cow::Borrowed(object)) };
    let own = match body.placeholder {
        None if !text.contains(SLIDE_NUMBER_MARK) && !text.contains(SLIDE_COUNT_MARK) => return Some(Cow::Borrowed(object)),
        None => None,
        Some(Placeholder::PageNumber) if fields.show_number => Some(at.number.to_string()),
        Some(Placeholder::Footer) if fields.show_footer => Some(fields.footer.clone()),
        Some(Placeholder::DateTime) if fields.show_date => Some(fields.date.text_today()),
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

/// The fields a slide shows, in the order their frames are placed.
const ON_SLIDES: [Placeholder; 3] = [Placeholder::DateTime, Placeholder::Footer, Placeholder::PageNumber];

/// A master's page field as a box of the slide's own, saying which field it
/// is: how a .pptx slide holds it.
pub(crate) fn held_on_slide(object: &SlideObject, fields: &PageFields, at: SlidePosition) -> Option<SlideObject> {
    let SlideObject::TextBox { body, .. } = object else { return None };
    let ty = body.placeholder?.to_pptx();
    let mut own = on_slide(object, fields, at)?.into_owned();
    if let SlideObject::TextBox { body, .. } = &mut own {
        body.placeholder_key = Some(PlaceholderKey { ty: ty.into(), idx: None });
    }
    Some(own)
}

/// Which page field a slide's own text box is, as a .pptx slide holds it.
pub fn held(object: &SlideObject) -> Option<Placeholder> {
    let SlideObject::TextBox { body, .. } = object else { return None };
    field_of(body)
}

pub(crate) fn field_of(body: &TextBody) -> Option<Placeholder> {
    let key = body.placeholder_key.as_ref().filter(|_| body.placeholder.is_none())?;
    ON_SLIDES.into_iter().find(|p| p.to_pptx() == key.ty)
}

/// The slide's own box for `field` and its id.
fn held_box(slide: &Slide, field: Placeholder) -> Option<(u64, &SlideObject)> {
    slide.ids.objects.iter().copied().zip(&slide.objects).find(|(_, o)| held(o) == Some(field))
}

/// What a slide shows and reads, whichever way it holds its fields.
pub fn of_slide(slide: &Slide) -> PageFields {
    let mut fields = slide.fields.clone();
    for object in &slide.objects {
        let SlideObject::TextBox { text, .. } = object else { continue };
        match held(object) {
            Some(Placeholder::PageNumber) => fields.show_number = true,
            Some(Placeholder::Footer) => (fields.show_footer, fields.footer) = (true, text.clone()),
            Some(Placeholder::DateTime) => (fields.show_date, fields.date) = (true, SlideDate::Fixed(text.clone())),
            _ => {}
        }
    }
    fields
}

/// The ops that make `slide` show `want`, with a frame on its master for
/// each field that has none to appear in. Nothing when it already does.
pub(crate) fn change_ops(slide: &Slide, masters: &mut [MasterSlide], want: &PageFields) -> Vec<Op> {
    if of_slide(slide) == *want {
        return Vec::new();
    }
    let id = slide.ids.slide;
    let mut ops = Vec::new();
    let mut fields = want.clone();
    let mut frames = Vec::new();
    for field in ON_SLIDES {
        // The text a box of the slide's own would hold; none for a date
        // that follows the calendar, which only a master's frame can.
        let (shows, text) = match field {
            Placeholder::PageNumber => (&mut fields.show_number, None),
            Placeholder::Footer => (&mut fields.show_footer, Some(&want.footer)),
            _ => (&mut fields.show_date, if let SlideDate::Fixed(t) = &want.date { Some(t) } else { None }),
        };
        let own = held_box(slide, field);
        let keeps = own.is_some() && *shows && (field == Placeholder::PageNumber || text.is_some());
        match own {
            Some((box_id, object)) if keeps => {
                *shows = false;
                if let Some((mut rt, text)) = crate::rich_text::RichText::of(object).zip(text).filter(|(rt, t)| rt.text != **t) {
                    let mut object = object.clone();
                    if rt.replace(0, rt.text.len(), text, None).is_ok() && rt.write_to(&mut object) {
                        ops.push(Op::SetObject { slide: id, id: box_id, object: Box::new(object) });
                    }
                }
            }
            _ => {
                let own = slide.ids.objects.iter().zip(&slide.objects).filter(|(_, o)| held(o) == Some(field));
                ops.extend(own.map(|(object, _)| Op::DeleteObject { slide: id, id: *object }));
                if *shows {
                    frames.push(field);
                }
            }
        }
    }
    let mut props = crate::ops::SlideProps::of(slide);
    if props.fields != fields {
        props.fields = fields;
        // The deletions drop the builds that name their boxes; this
        // register must not bring them back.
        let gone = |b: &crate::builds::Build| ops.iter().any(|op| matches!(op, Op::DeleteObject { id, .. } if *id == b.object));
        props.builds.retain(|b| !gone(b));
        ops.push(Op::SetSlide { slide: id, props: Box::new(props) });
    }
    if let Some(master) = place_frames(slide, masters, &frames) {
        ops.push(master);
    }
    ops
}

/// Give the master `slide` is on a frame for each of `fields` it doesn't
/// place, so that they show: the op, applied to `masters` too.
fn place_frames(slide: &Slide, masters: &mut [MasterSlide], fields: &[Placeholder]) -> Option<Op> {
    let master = match slide.master_id {
        Some(id) => masters.iter_mut().find(|m| m.id == id)?,
        None => masters.first_mut()?,
    };
    let seen = crate::layouts::effective_master(master, slide.layout_id);
    let places = |f: Placeholder| seen.shapes.iter().any(|o| matches!(o, SlideObject::TextBox { body, .. } if body.placeholder == Some(f)));
    // Other programs draw text that names no colour black, so where the
    // slide is dark the frame names white.
    let background = crate::layouts::resolve_background(&slide.background, None, &seen.background);
    let dark = crate::engine::shape::Color::from_hex(background.trim_start_matches('#')).is_some_and(|c| {
        let (r, g, b) = c.to_f64();
        0.299 * r + 0.587 * g + 0.114 * b < 0.5
    });
    let missing: Vec<SlideObject> = fields.iter().filter(|f| !places(**f)).filter_map(|f| frame(*f, &seen, dark)).collect();
    if missing.is_empty() {
        return None;
    }
    // On the layout, where it hides what the master draws.
    let hiding = slide.layout_id.and_then(|id| master.layouts.iter_mut().find(|l| l.id == id && !l.show_master_shapes));
    match hiding {
        Some(layout) => layout.shapes.extend(missing),
        None => master.shapes.extend(missing),
    }
    Some(Op::SetMaster { id: master.id, master: Box::new(master.clone()) })
}

/// A page field's frame where PowerPoint puts it, along the bottom of the
/// slide: the date left, the footer in the middle, the number right.
fn frame(field: Placeholder, master: &MasterSlide, dark: bool) -> Option<SlideObject> {
    let (x, w, align) = match field {
        Placeholder::DateTime => (66.0, 216.0, ParaAlign::Left),
        Placeholder::Footer => (318.0, 324.0, ParaAlign::Center),
        Placeholder::PageNumber => (678.0, 216.0, ParaAlign::Right),
        _ => return None,
    };
    let text = field.odf_field()?.0.to_string();
    let style = suite_common_core::document::RunStyle {
        font_size_hp: Some(24),
        color: dark.then(|| "FFFFFF".into()),
        font_family: Some(master.font_family().into()),
        ..Default::default()
    };
    Some(SlideObject::TextBox {
        x,
        y: 504.0,
        w,
        h: 28.0,
        rotation: 0.0,
        runs: vec![suite_common_core::document::Run { text: text.clone(), style }],
        text,
        body: TextBody {
            paras: vec![ParaStyle { align, ..Default::default() }],
            anchor: crate::engine::Anchor::Middle,
            placeholder: Some(field),
            ..Default::default()
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: SlidePosition = SlidePosition { number: 3, count: 12 };

    fn text_box(placeholder: Option<Placeholder>, text: &str) -> SlideObject {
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
        let number = text_box(Some(Placeholder::PageNumber), "Page <number> of \u{2039}##\u{203a}");
        let footer = text_box(Some(Placeholder::Footer), "<footer>");
        let date = text_box(Some(Placeholder::DateTime), "<date/time>");
        let off = PageFields { footer: "kept".into(), ..Default::default() };
        for o in [&number, &footer, &date] {
            assert_eq!(shown(o, &off), None);
        }
        let on = PageFields {
            show_number: true,
            show_footer: true,
            footer: "Q3 \u{2039}#\u{203a}".into(),
            show_date: true,
            date: SlideDate::Fixed("May".into()), ..Default::default() };
        assert_eq!(shown(&number, &on).as_deref(), Some("Page 3 of 12"));
        assert_eq!(shown(&footer, &on).as_deref(), Some("Q3 \u{2039}#\u{203a}"), "typed text is not a field");
        assert_eq!(shown(&date, &on).as_deref(), Some("May"));
        let empty = PageFields { show_footer: true, ..Default::default() };
        assert_eq!(shown(&footer, &empty), None, "a footer nobody typed draws nothing");
        for prompt in [Placeholder::Title, Placeholder::Body, Placeholder::Header] {
            assert_eq!(shown(&text_box(Some(prompt), "Click to edit"), &on), None);
        }
    }

    #[test]
    fn a_number_in_the_masters_own_text_shows_whatever_the_slide_says() {
        assert_eq!(shown(&text_box(None, "\u{2039}#\u{203a} / \u{2039}##\u{203a}"), &PageFields::default()).as_deref(), Some("3 / 12"));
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

    fn deck(n: usize) -> crate::DecksController {
        let mut deck = crate::engine::Deck::new();
        deck.slides = vec![deck.slides[0].clone(); n];
        crate::DecksController::new(deck.slides, deck.masters)
    }

    fn ids(ctl: &crate::DecksController) -> Vec<u64> {
        (0..ctl.slide_count()).filter_map(|i| ctl.slide_id_at(i)).collect()
    }

    /// Everything drawn of slide `i`'s fields, the master's and its own.
    fn drawn(ctl: &crate::DecksController, i: usize) -> Vec<String> {
        let deck = ctl.deck();
        let slide = &deck.slides[i];
        let at = SlidePosition::of(i, &deck.slides);
        let master = crate::layouts::effective_master(deck.master_of(slide).unwrap(), slide.layout_id);
        let text = |o: &SlideObject| if let SlideObject::TextBox { text, .. } = o { text.clone() } else { String::new() };
        let own = slide.objects.iter().filter(|o| held(o).is_some()).map(text);
        master.shapes.iter().filter_map(|o| on_slide(o, &slide.fields, at)).map(|o| text(&o)).chain(own).collect()
    }

    fn all_on() -> PageFields {
        PageFields { show_number: true, show_footer: true, footer: "Q3".into(), show_date: true, date: SlideDate::Fixed("May".into()), ..Default::default() }
    }

    #[test]
    fn a_field_switched_on_shows_on_a_master_that_never_placed_it_and_undoes_in_one_step() {
        let ctl = deck(3);
        let ids = ids(&ctl);
        let shapes = ctl.masters.borrow()[0].shapes.len();
        assert!(ctl.set_page_fields(&ids[1..2], &all_on()));
        assert_eq!(drawn(&ctl, 1), ["May", "Q3", "2"]);
        assert!(drawn(&ctl, 0).is_empty(), "the other slides stay as they were");
        assert!(!ctl.set_page_fields(&ids[1..2], &all_on()), "no change, no step");
        assert!(ctl.undo());
        assert!(drawn(&ctl, 1).is_empty());
        assert_eq!(ctl.masters.borrow()[0].shapes.len(), shapes, "the frames went with the step");
        assert!(ctl.set_page_fields(&ids, &all_on()));
        assert_eq!(drawn(&ctl, 2), ["May", "Q3", "3"]);
        assert_eq!(ctl.masters.borrow()[0].shapes.len(), shapes + 3, "one frame a field, not one a slide");
        assert!(ctl.undo());
        assert!((0..3).all(|i| drawn(&ctl, i).is_empty()), "all slides are one step");
    }

    #[test]
    fn a_layout_that_hides_its_masters_shapes_gets_the_frame_itself() {
        let ctl = deck(1);
        let id = ids(&ctl)[0];
        assert!(ctl.masters.borrow()[0].layouts.is_empty());
        assert!(ctl.apply_standard_layout(id, 0));
        ctl.masters.borrow_mut()[0].layouts[0].show_master_shapes = false;
        assert!(ctl.set_page_fields(&[id], &all_on()));
        assert_eq!(drawn(&ctl, 0), ["May", "Q3", "1"]);
    }

    #[test]
    fn a_pptx_slides_own_boxes_answer_to_the_same_switches() {
        let ctl = deck(1);
        let id = ids(&ctl)[0];
        let own = |field: Placeholder, text: &str| {
            let mut o = text_box(None, text);
            if let SlideObject::TextBox { body, .. } = &mut o {
                body.placeholder_key = Some(PlaceholderKey { ty: field.to_pptx().into(), idx: Some(9) });
            }
            o
        };
        ctl.add_object(id, own(Placeholder::Footer, "Old footer"));
        ctl.add_object(id, own(Placeholder::PageNumber, "1"));
        let now = ctl.page_fields(id).unwrap();
        assert!(now.show_number && now.show_footer && !now.show_date);
        assert_eq!(now.footer, "Old footer");

        // A new text goes into the slide's own box, not a second one.
        assert!(ctl.set_page_fields(&[id], &PageFields { footer: "New".into(), ..now.clone() }));
        assert_eq!(drawn(&ctl, 0), ["New", "1"]);
        // Off takes the box away, keeping the text to switch on again.
        let off = PageFields { show_footer: false, footer: "New".into(), ..now.clone() };
        assert!(ctl.set_page_fields(&[id], &off));
        assert_eq!(drawn(&ctl, 0), ["1"]);
        assert_eq!(ctl.page_fields(id).unwrap(), off);
        assert!(ctl.set_page_fields(&[id], &PageFields { show_footer: true, ..off }));
        assert_eq!(drawn(&ctl, 0), ["New", "1"]);
        assert_eq!((0..3).filter(|_| ctl.undo()).count(), 3);
        assert_eq!(drawn(&ctl, 0), ["Old footer", "1"]);
    }

    #[test]
    fn typing_a_word_of_the_footer_is_one_undo_step() {
        let ctl = deck(1);
        let id = ids(&ctl)[0];
        let on = PageFields { show_footer: true, ..Default::default() };
        ctl.set_page_fields(&[id], &on);
        for text in ["R", "Re", "Rev"] {
            assert!(ctl.set_page_fields(&[id], &PageFields { footer: text.into(), ..on.clone() }));
        }
        assert!(ctl.undo());
        assert_eq!(ctl.page_fields(id).unwrap(), on);
    }

    #[test]
    fn a_language_is_offered_each_way_it_writes_the_date_once() {
        let day = jiff::civil::date(2026, 12, 31);
        assert_eq!(DateFormat::choices(day, "en-US").len(), 6);
        assert_eq!(DateFormat::choices(day, "de-DE"), [(DateFormat::Short, "31.12.26".into()), (DateFormat::Numeric, "31.12.2026".into())]);
    }
}
