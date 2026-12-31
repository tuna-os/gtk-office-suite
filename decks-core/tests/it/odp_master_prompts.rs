// odp_master_prompts.rs: an Impress master's title and outline hold prompt
// text ("Click to edit Master title style") that no slide shows, and its
// footer, date and page-number frames show only where a slide asks.
// SPDX-License-Identifier: GPL-3.0-or-later

use std::io::Write;

use decks_core::engine::SlideObject;
use decks_core::page_fields::{on_slide, SlidePosition};
use decks_core::Deck;

const NS: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0""#;

fn frame(class: &str, y: u32, text: &str) -> String {
    let class = if class.is_empty() { String::new() } else { format!(r#" presentation:class="{class}""#) };
    format!(r#"<draw:frame svg:x="2cm" svg:y="{y}cm" svg:width="20cm" svg:height="2cm"{class}><draw:text-box><text:p>{text}</text:p></draw:text-box></draw:frame>"#)
}

fn impress_deck(path: &std::path::Path) {
    let master = [
        frame("title", 1, "Click to edit Master title style"),
        frame("outline", 5, "Click to edit Master text styles"),
        frame("date-time", 14, "<presentation:date-time/>"),
        frame("footer", 14, "<presentation:footer/>"),
        frame("page-number", 14, "Page <text:page-number>&lt;Nummer&gt;</text:page-number>"),
        frame("", 12, "Company name"),
    ]
    .concat();
    let styles = format!(
        r#"<office:document-styles {NS}><office:automatic-styles><style:page-layout style:name="PM1"><style:page-layout-properties fo:page-width="28cm" fo:page-height="15.75cm"/></style:page-layout></office:automatic-styles><office:master-styles><style:master-page style:name="Default" style:page-layout-name="PM1">{master}</style:master-page></office:master-styles></office:document-styles>"#
    );
    let content = format!(
        r#"<office:document-content {NS}><office:body><office:presentation><draw:page draw:name="One" draw:master-page-name="Default">{}</draw:page></office:presentation></office:body></office:document-content>"#,
        frame("title", 1, "Real title")
    );
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    for (name, body) in [("mimetype", "application/vnd.oasis.opendocument.presentation"), ("styles.xml", &styles), ("content.xml", &content)] {
        zip.start_file(name, options).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

fn texts<'a>(objects: impl Iterator<Item = &'a SlideObject>) -> Vec<&'a str> {
    objects
        .filter_map(|o| match o {
            SlideObject::TextBox { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn check(deck: &Deck) {
    let shapes = &deck.masters[0].shapes;
    let shows = |o: &&SlideObject| on_slide(o, &Default::default(), SlidePosition { number: 1, count: 1 }).is_some();
    assert_eq!(texts(shapes.iter().filter(shows)), ["Company name"], "only the master's own text is drawn on slides");
    assert_eq!(
        texts(shapes.iter()),
        ["Click to edit Master title style", "Click to edit Master text styles", "<date/time>", "<footer>", "Page <number>", "Company name"],
        "the prompts and page fields stay in the master, for editing and for saving"
    );
    assert_eq!(texts(deck.slides[0].objects.iter()), ["Real title"]);
}

#[test]
fn master_prompts_are_kept_but_not_shown_on_slides() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("impress.odp"), dir.path().join("saved.odp"));
    impress_deck(&from);
    let deck = decks_core::odp::read(from.to_str().unwrap()).unwrap();
    check(&deck);
    decks_core::odp::write(&deck, to.to_str().unwrap()).unwrap();
    check(&decks_core::odp::read(to.to_str().unwrap()).unwrap());

    // The page fields are saved as fields, not as the text standing for them.
    let mut styles = String::new();
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&to).unwrap()).unwrap();
    std::io::Read::read_to_string(&mut zip.by_name("styles.xml").unwrap(), &mut styles).unwrap();
    for (class, field) in [
        ("date-time", "<presentation:date-time/>"),
        ("footer", "<presentation:footer/>"),
        ("page-number", "<text:page-number>&lt;number&gt;</text:page-number>"),
    ] {
        assert!(styles.contains(&format!(r#"presentation:class="{class}""#)), "{class}: {styles}");
        assert!(styles.contains(field), "{field}: {styles}");
    }
}
