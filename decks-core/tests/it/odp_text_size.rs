// odp_text_size.rs: ODF states text sizes in points on the page. The model's
// slide is ten inches wide, so on any other page they scale with the shapes.
// SPDX-License-Identifier: GPL-3.0-or-later

use std::io::{Read, Write};

use decks_core::engine::SlideObject;
use decks_core::Deck;

const NS: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0""#;

/// A one-slide deck on a page of this size: a 28pt run, then one that
/// states no size.
fn deck_file(path: &std::path::Path, page: (&str, &str)) {
    let (w, h) = page;
    let styles = format!(
        r#"<office:document-styles {NS}><office:automatic-styles><style:page-layout style:name="PM1"><style:page-layout-properties fo:page-width="{w}" fo:page-height="{h}"/></style:page-layout></office:automatic-styles><office:master-styles><style:master-page style:name="Default" style:page-layout-name="PM1"/></office:master-styles></office:document-styles>"#
    );
    let content = format!(
        r#"<office:document-content {NS}><office:automatic-styles><style:style style:name="T1" style:family="text"><style:text-properties fo:font-size="28pt"/></style:style></office:automatic-styles><office:body><office:presentation><draw:page draw:name="One" draw:master-page-name="Default"><draw:frame svg:x="2cm" svg:y="2cm" svg:width="20cm" svg:height="2cm"><draw:text-box><text:p><text:span text:style-name="T1">sized</text:span> plain</text:p></draw:text-box></draw:frame></draw:page></office:presentation></office:body></office:document-content>"#
    );
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    for (name, body) in [("mimetype", "application/vnd.oasis.opendocument.presentation"), ("styles.xml", &styles), ("content.xml", &content)] {
        zip.start_file(name, options).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

fn sizes(deck: &Deck) -> Vec<Option<f64>> {
    match &deck.slides[0].objects[0] {
        SlideObject::TextBox { runs, .. } => runs.iter().map(|r| r.style.size_pt()).collect(),
        other => panic!("{other:?}"),
    }
}

fn part(path: &std::path::Path, name: &str) -> String {
    let mut out = String::new();
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    zip.by_name(name).unwrap().read_to_string(&mut out).unwrap();
    out
}

#[test]
fn text_scales_with_the_page_and_saves_at_the_size_it_had() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("in.odp"), dir.path().join("out.odp"));
    for (page, sized, plain) in [
        (("33.867cm", "19.05cm"), 21.0, Some(13.5)),
        (("28cm", "15.75cm"), 25.4, Some(16.33)),
        (("25.4cm", "14.288cm"), 28.0, None),
    ] {
        deck_file(&from, page);
        let deck = decks_core::odp::read(from.to_str().unwrap()).unwrap();
        assert_eq!(sizes(&deck), [Some(sized), plain], "{page:?}");
        decks_core::odp::write(&deck, to.to_str().unwrap()).unwrap();
        assert!(part(&to, "content.xml").contains(r#"fo:font-size="28pt""#), "{page:?}: {}", part(&to, "content.xml"));
        assert_eq!(sizes(&decks_core::odp::read(to.to_str().unwrap()).unwrap()), [Some(sized), plain], "saved and reopened, {page:?}");
    }
}

/// A deck made here has no page size of its own and is saved on a 960pt
/// page, a third wider than the model's: its text is written that much
/// larger, so another program shows it as it was drawn.
#[test]
fn a_deck_of_our_own_saves_text_to_fit_its_page() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("in.odp"), dir.path().join("out.odp"));
    deck_file(&from, ("25.4cm", "14.288cm"));
    let mut deck = decks_core::odp::read(from.to_str().unwrap()).unwrap();
    deck.page_size = None;
    decks_core::odp::write(&deck, to.to_str().unwrap()).unwrap();
    assert!(part(&to, "content.xml").contains(r#"fo:font-size="37.33pt""#));
    assert!(part(&to, "styles.xml").contains(r#"fo:font-size="24pt""#), "text with no size of its own is 18pt on ten inches");
    assert_eq!(sizes(&decks_core::odp::read(to.to_str().unwrap()).unwrap()), [Some(28.0), None]);
}

/// Decks used to save the model's sizes unscaled on its 960pt page. Those
/// files keep the sizes they were made with.
#[test]
fn a_file_saved_by_an_older_decks_keeps_its_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("old.odp");
    deck_file(&from, ("960pt", "540pt"));
    assert_eq!(sizes(&decks_core::odp::read(from.to_str().unwrap()).unwrap()), [Some(28.0), None]);
}

/// Lines set not to wrap stay that way: at its right size, text that only
/// just fits its box would otherwise break in another program.
#[test]
fn unwrapped_text_is_saved_unwrapped() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("in.odp"), dir.path().join("out.odp"));
    deck_file(&from, ("33.867cm", "19.05cm"));
    let mut deck = decks_core::odp::read(from.to_str().unwrap()).unwrap();
    let no_wrap = |deck: &mut Deck| match &mut deck.slides[0].objects[0] {
        SlideObject::TextBox { body, .. } => std::mem::replace(&mut body.no_wrap, true),
        other => panic!("{other:?}"),
    };
    assert!(!no_wrap(&mut deck));
    decks_core::odp::write(&deck, to.to_str().unwrap()).unwrap();
    assert!(no_wrap(&mut decks_core::odp::read(to.to_str().unwrap()).unwrap()));
}
