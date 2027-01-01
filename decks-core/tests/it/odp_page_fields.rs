// odp_page_fields.rs: an Impress master places the slide number, footer and
// date; each slide switches them on and says what they read.
// SPDX-License-Identifier: GPL-3.0-or-later

use std::io::Write;

use decks_core::engine::SlideObject;
use decks_core::page_fields::{on_slide, DateFormat, PageFields, SlideDate, SlidePosition};
use decks_core::Deck;

const NS: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0" xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0""#;

const NUMBER: &str = "<text:page-number>&lt;number&gt;</text:page-number>";

fn frame(class: &str, y: u32, text: &str) -> String {
    let class = if class.is_empty() { String::new() } else { format!(r#" presentation:class="{class}""#) };
    format!(r#"<draw:frame svg:x="2cm" svg:y="{y}cm" svg:width="20cm" svg:height="1cm"{class}><draw:text-box><text:p text:style-name="MP1">{text}</text:p></draw:text-box></draw:frame>"#)
}

fn page_style(name: &str, props: &str) -> String {
    format!(r#"<style:style style:name="{name}" style:family="drawing-page"><style:drawing-page-properties {props}/></style:style>"#)
}

fn shows(footer: bool, number: bool, date: bool) -> String {
    format!(r#"presentation:display-footer="{footer}" presentation:display-page-number="{number}" presentation:display-date-time="{date}""#)
}

/// A deck as Impress writes one. Each slide is its page style, the
/// declarations it names, and what is on it.
fn impress_deck(path: &std::path::Path, slides: &[(&str, &str, &str)]) {
    let master = [
        frame("title", 1, "Click to edit Master title style"),
        frame("date-time", 14, "<presentation:date-time/>"),
        frame("footer", 14, "<presentation:footer/>"),
        frame("page-number", 14, &format!("{NUMBER} of <text:page-count>9</text:page-count>")),
        frame("", 12, &format!("No. {NUMBER}")),
    ]
    .concat();
    let styles = format!(
        r#"<office:document-styles {NS}><office:styles><style:default-style style:family="graphic"><style:text-properties fo:language="en" fo:country="GB"/></style:default-style></office:styles><office:automatic-styles><style:style style:name="MP1" style:family="paragraph"><style:text-properties fo:font-size="14pt"/></style:style><style:page-layout style:name="PM1"><style:page-layout-properties fo:page-width="25.4cm" fo:page-height="14.2875cm"/></style:page-layout></office:automatic-styles><office:master-styles><style:master-page style:name="Default" style:page-layout-name="PM1">{master}</style:master-page></office:master-styles></office:document-styles>"#
    );
    let auto = [
        page_style("all", &shows(true, true, true)),
        page_style("number", &shows(false, true, false)),
        page_style("off", &shows(false, false, false)),
        page_style("silent", r#"draw:fill="none""#),
        page_style("bare", &format!(r#"presentation:background-objects-visible="false" {}"#, shows(true, true, true))),
        r#"<number:date-style style:name="D1"><number:day/><number:text>. </number:text><number:month number:style="long" number:textual="true"/><number:text> </number:text><number:year number:style="long"/></number:date-style>"#.into(),
    ]
    .concat();
    let decls = r#"<presentation:footer-decl presentation:name="ftr1">R&amp;D <text:s/>review</presentation:footer-decl><presentation:date-time-decl presentation:name="dtd1" presentation:source="fixed">4 May</presentation:date-time-decl><presentation:date-time-decl presentation:name="dtd2" presentation:source="current-date" style:data-style-name="D1"/>"#;
    let pages: String = slides
        .iter()
        .map(|(style, uses, body)| format!(r#"<draw:page draw:style-name="{style}" draw:master-page-name="Default" {uses}>{body}</draw:page>"#))
        .collect();
    let content = format!(
        r#"<office:document-content {NS}><office:automatic-styles>{auto}</office:automatic-styles><office:body><office:presentation>{decls}{pages}</office:presentation></office:body></office:document-content>"#
    );
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    for (name, body) in [("mimetype", "application/vnd.oasis.opendocument.presentation"), ("styles.xml", &styles), ("content.xml", &content)] {
        zip.start_file(name, options).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

const BOTH: &str = r#"presentation:use-footer-name="ftr1" presentation:use-date-time-name="dtd1""#;

/// What each slide shows of its master.
fn shown(deck: &Deck) -> Vec<Vec<String>> {
    let text = |o: &SlideObject| match o {
        SlideObject::TextBox { text, .. } => text.clone(),
        _ => String::new(),
    };
    let on = |i: usize| {
        let at = SlidePosition::of(i, &deck.slides);
        deck.masters[0].shapes.iter().filter_map(|o| on_slide(o, &deck.slides[i].fields, at)).map(|o| text(&o)).collect()
    };
    (0..deck.slides.len()).map(on).collect()
}

fn read(path: &std::path::Path) -> Deck {
    decks_core::odp::read(path.to_str().unwrap()).unwrap()
}

/// What LibreOffice 24.2 shows for the same switches. A style that says
/// nothing shows the footer and the date but not the number.
#[test]
fn each_slide_shows_the_fields_it_switches_on() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("impress.odp"), dir.path().join("saved.odp"));
    impress_deck(&from, &[("all", BOTH, ""), ("number", BOTH, ""), ("off", BOTH, ""), ("silent", BOTH, ""), ("all", "", ""), ("bare", BOTH, "")]);
    let check = |deck: &Deck| {
        assert_eq!(
            shown(deck),
            [
                vec!["4 May", "R&D  review", "1 of 6", "No. 1"],
                vec!["2 of 6", "No. 2"],
                vec!["No. 3"],
                vec!["4 May", "R&D  review", "No. 4"],
                vec!["5 of 6", "No. 5"],
                vec![],
            ]
        );
        assert_eq!(deck.slides[2].fields.footer, "R&D  review", "a footer that is off keeps its text");
        let SlideObject::TextBox { runs, .. } = &deck.masters[0].shapes[2] else { panic!("the footer's frame") };
        assert_eq!(runs[0].style.size_pt(), Some(14.0), "sized by its paragraph");
    };
    let deck = read(&from);
    check(&deck);
    decks_core::odp::write(&deck, to.to_str().unwrap()).unwrap();
    check(&read(&to));
}

#[test]
fn a_date_that_follows_the_calendar_still_does_after_a_save() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("impress.odp"), dir.path().join("saved.odp"));
    impress_deck(&from, &[("all", r#"presentation:use-date-time-name="dtd2""#, "")]);
    let mut deck = read(&from);
    assert_eq!(deck.slides[0].fields.date, SlideDate::Today { format: DateFormat::Long, language: "en-GB".into() });
    for format in [
        DateFormat::Short,
        DateFormat::Numeric,
        DateFormat::Abbreviated,
        DateFormat::Long,
        DateFormat::WeekdayLong,
        DateFormat::FullWeekdayLong,
    ] {
        deck.slides[0].fields.date = SlideDate::Today { format, language: "en-GB".into() };
        decks_core::odp::write(&deck, to.to_str().unwrap()).unwrap();
        assert_eq!(read(&to).slides[0].fields, deck.slides[0].fields);
    }
}

/// A slide number typed into a slide's own box reads that slide's number.
/// Decks showed the sample text saved inside it, `<number>`.
#[test]
fn a_number_in_a_slides_own_text_reads_its_number() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("own.odp");
    let own = frame("", 5, &format!("Slide {NUMBER} / <text:page-count>7</text:page-count>"));
    impress_deck(&path, &[("off", "", ""), ("off", "", &own)]);
    let SlideObject::TextBox { text, .. } = &read(&path).slides[1].objects[0] else { panic!("a text box") };
    assert_eq!(text, "Slide 2 / 2");
}

/// PowerPoint keeps a slide's number, footer and date on the slide: a pptx
/// save puts them there, once each.
#[test]
fn a_pptx_save_puts_the_fields_on_the_slides() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("impress.odp"), dir.path().join("saved.pptx"));
    impress_deck(&from, &[("all", BOTH, &frame("", 5, "Its own")), ("number", BOTH, ""), ("off", BOTH, "")]);
    decks_core::engine::write_pptx(to.to_str().unwrap(), &read(&from)).unwrap();
    let back = decks_core::engine::read_pptx(to.to_str().unwrap()).unwrap();
    let texts = |i: usize| -> Vec<&str> {
        back.slides[i].objects.iter().map(|o| if let SlideObject::TextBox { text, .. } = o { text.as_str() } else { "" }).collect()
    };
    assert_eq!(texts(0), ["4 May", "R&D  review", "1 of 3", "Its own"]);
    assert_eq!(texts(1), ["2 of 3"]);
    assert!(texts(2).is_empty());
    assert_eq!(shown(&back)[1], ["No. 2"], "the number in the master's own text is still a field");
}

/// A new deck, and one whose master has no such frames, says nothing.
#[test]
fn a_deck_without_page_fields_reads_back_with_none() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("plain.odp");
    decks_core::odp::write(&Deck::new(), path.to_str().unwrap()).unwrap();
    assert_eq!(read(&path).slides[0].fields, Default::default());
}

/// Fields switched on in a deck made from a theme, whose master has no
/// frames, read back as the same switches from either format.
#[test]
fn fields_switched_on_in_decks_read_back_switched_on() {
    let dir = tempfile::tempdir().unwrap();
    for (n, template) in decks_core::templates::templates().iter().enumerate() {
        let (slides, masters) = decks_core::templates::deck(n).unwrap();
        let ctl = decks_core::DecksController::new(slides, masters);
        let ids: Vec<u64> = (0..ctl.slide_count()).filter_map(|i| ctl.slide_id_at(i)).collect();
        let want = PageFields { show_number: true, show_footer: true, footer: "R&D".into(), show_date: true, date: SlideDate::Fixed("4 May".into()), ..Default::default() };
        assert!(ctl.set_page_fields(&ids, &want));
        for ext in ["odp", "pptx"] {
            let path = dir.path().join(format!("{n}.{ext}"));
            let path = path.to_str().unwrap();
            let back = if ext == "odp" {
                decks_core::odp::write(&ctl.deck(), path).unwrap();
                decks_core::odp::read(path).unwrap()
            } else {
                decks_core::engine::write_pptx(path, &ctl.deck()).unwrap();
                decks_core::engine::read_pptx(path).unwrap()
            };
            for slide in &back.slides {
                assert_eq!(decks_core::page_fields::of_slide(slide), want, "{} as {ext}", template.name);
            }
            if let Ok(keep) = std::env::var("KEEP_DECKS") {
                std::fs::copy(path, format!("{keep}/{n}.{ext}")).unwrap();
            }
        }
    }
}
