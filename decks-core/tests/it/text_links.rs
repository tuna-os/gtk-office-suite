// text_links.rs — #1998: a slide's text linked to a web or mail address
// keeps its link through PPTX and ODP, in text boxes and table cells,
// and across the two formats.
// The table cell is checked in PPTX alone: the ODP reader does not read
// tables back yet.
// SPDX-License-Identifier: GPL-3.0-or-later

use decks_core::engine::table::{TableCell, TableData};
use decks_core::engine::{Run, RunStyle, SlideObject, TextBody};
use decks_core::Deck;

const SITE: &str = "https://example.org/a?b=1&c=2";
const MAIL: &str = "mailto:team@example.org";

fn link(url: &str) -> RunStyle {
    RunStyle {
        link: Some(url.into()),
        underline: true,
        ..Default::default()
    }
}

fn deck_with_links() -> Deck {
    let mut d = Deck::new();
    let runs = vec![
        Run {
            text: "Read ".into(),
            style: RunStyle::default(),
        },
        Run {
            text: "the site".into(),
            style: link(SITE),
        },
        Run {
            text: " or ".into(),
            style: RunStyle::default(),
        },
        Run {
            text: "write".into(),
            style: link(MAIL),
        },
    ];
    let cell = TableCell {
        runs: vec![Run {
            text: "docs".into(),
            style: link(SITE),
        }],
        ..Default::default()
    };
    d.slides[0].objects = vec![
        SlideObject::TextBox {
            text: "Read the site or write".into(),
            x: 60.0,
            y: 60.0,
            w: 600.0,
            h: 100.0,
            rotation: 0.0,
            runs,
            body: TextBody::default(),
        },
        SlideObject::Table {
            x: 60.0,
            y: 200.0,
            w: 320.0,
            h: 40.0,
            rotation: 0.0,
            table: TableData {
                col_widths: vec![160.0, 160.0],
                row_heights: vec![40.0],
                rows: vec![vec![cell, TableCell::default()]],
                first_row: false,
                band_row: false,
                first_col: false,
                fills_frame: false,
                accent: None,
                cell_margins: None,
                style_id: None,
                file_bold: None,
                text_factor: Default::default(),
            },
        },
    ];
    d
}

/// Each linked piece of text with its link, neighbours with the same link
/// merged, in reading order.
fn links_in(runs: &[Run]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for r in runs {
        let Some(url) = &r.style.link else { continue };
        match out.last_mut() {
            Some(last) if &last.1 == url => last.0.push_str(&r.text),
            _ => out.push((r.text.clone(), url.clone())),
        }
    }
    out
}

/// `with_table`: ODP does not read tables back yet, so a deck that went
/// through it has only its text box to check.
fn check(d: &Deck, what: &str, with_table: bool) {
    let objects = &d.slides[0].objects;
    let text_box = objects.iter().find_map(|o| match o {
        SlideObject::TextBox { runs, .. } => Some(runs),
        _ => None,
    });
    assert_eq!(
        links_in(text_box.unwrap_or_else(|| panic!("{what}: no text box"))),
        [
            ("the site".to_string(), SITE.to_string()),
            ("write".to_string(), MAIL.to_string())
        ],
        "{what}: text box links"
    );
    if !with_table {
        return;
    }
    let table = objects.iter().find_map(|o| match o {
        SlideObject::Table { table, .. } => Some(table),
        _ => None,
    });
    let table = table.unwrap_or_else(|| panic!("{what}: no table"));
    assert_eq!(
        links_in(&table.rows[0][0].runs),
        [("docs".to_string(), SITE.to_string())],
        "{what}: cell link"
    );
    assert!(
        table.rows[0][1].runs.iter().all(|r| r.style.link.is_none()),
        "{what}: a plain cell gains no link"
    );
}

#[test]
fn text_links_save_and_reopen_in_both_formats_and_across_them() {
    let dir = tempfile::tempdir().unwrap();
    let deck = deck_with_links();
    for ext in ["pptx", "odp"] {
        let path = dir.path().join(format!("links.{ext}"));
        decks_core::write_deck(path.to_str().unwrap(), &deck).unwrap();
        let back = decks_core::read_deck(path.to_str().unwrap()).unwrap();
        check(&back, ext, ext == "pptx");
        let other = if ext == "pptx" { "odp" } else { "pptx" };
        let cross = dir.path().join(format!("from-{ext}.{other}"));
        decks_core::write_deck(cross.to_str().unwrap(), &back).unwrap();
        check(
            &decks_core::read_deck(cross.to_str().unwrap()).unwrap(),
            &format!("{ext} -> {other}"),
            false,
        );
    }
}

#[test]
fn a_saved_deck_with_links_reports_no_loss() {
    let dir = tempfile::tempdir().unwrap();
    for ext in ["pptx", "odp"] {
        let path = dir.path().join(format!("links.{ext}"));
        decks_core::write_deck(path.to_str().unwrap(), &deck_with_links()).unwrap();
        let report = decks_core::loss::content_a_save_drops(path.to_str().unwrap());
        assert!(
            !report.features.iter().any(|f| f.id == "text-hyperlinks"),
            "{ext}: our own links must not warn on reopen"
        );
    }
}

/// A link that says it has no underline (`u="none"`, the status report's
/// footer link) keeps saying so through a PPTX save, so it is drawn
/// without one as Impress draws it; a link that says nothing does not
/// gain the flag.
#[test]
fn a_link_without_an_underline_keeps_none_through_pptx() {
    let dir = tempfile::tempdir().unwrap();
    let mut deck = deck_with_links();
    if let SlideObject::TextBox { runs, .. } = &mut deck.slides[0].objects[0] {
        runs[1].style.underline = false;
        runs[1].style.no_underline = true;
        runs[3].style.underline = false;
    }
    let path = dir.path().join("plain-link.pptx");
    decks_core::write_deck(path.to_str().unwrap(), &deck).unwrap();
    let back = decks_core::read_deck(path.to_str().unwrap()).unwrap();
    let SlideObject::TextBox { runs, .. } = &back.slides[0].objects[0] else { panic!("no text box") };
    let by = |t: &str| runs.iter().find(|r| r.text == t).map(|r| r.style.clone()).unwrap();
    let site = by("the site");
    assert!(site.no_underline && !site.underline && site.link.is_some(), "{site:?}");
    let mail = by("write");
    assert!(!mail.no_underline && !mail.underline && mail.link.is_some(), "{mail:?}");
}

/// A one-slide package: a text box and a table cell, each with a link and
/// a link asking for the text's colour, all `solidFill` 2A2D41, on a theme
/// whose `hlink` is 003764.
fn pptx_with_filled_links(path: &std::path::Path) {
    use std::io::Write;
    let tx = r#"<a:extLst><a:ext uri="{A12FA001-AC4F-418D-AE19-62706E023703}"><x:hlinkClr xmlns:x="http://schemas.microsoft.com/office/drawing/2018/hyperlinkcolor" val="tx"></x:hlinkClr></a:ext></a:extLst>"#;
    let tx_empty = r#"<a:extLst><a:ext uri="{A12FA001-AC4F-418D-AE19-62706E023703}"><hlinkClr xmlns="http://schemas.microsoft.com/office/drawing/2018/hyperlinkcolor" val="tx"/></a:ext></a:extLst>"#;
    let run = |text: &str, inner: &str| {
        format!(r#"<a:r><a:rPr><a:solidFill><a:srgbClr val="2A2D41"/></a:solidFill><a:hlinkClick r:id="rId9">{inner}</a:hlinkClick></a:rPr><a:t>{text}</a:t></a:r>"#)
    };
    let runs = run("theme", "") + &run("text", tx);
    let cell_runs = run("theme", "") + &run("text", tx_empty);
    let slide = format!(
        r#"<p:sld xmlns:a="a" xmlns:p="p" xmlns:r="r"><p:cSld><p:spTree>
        <p:sp><p:nvSpPr><p:cNvPr id="2" name="t"/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="952500" cy="952500"/></a:xfrm></p:spPr>
        <p:txBody><a:p>{runs}</a:p></p:txBody></p:sp>
        <p:graphicFrame><p:xfrm><a:off x="0" y="1905000"/><a:ext cx="1905000" cy="381000"/></p:xfrm><a:graphic><a:graphicData><a:tbl><a:tblGrid><a:gridCol w="1905000"/></a:tblGrid>
        <a:tr h="381000"><a:tc><a:txBody><a:p>{cell_runs}</a:p></a:txBody></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>
        </p:spTree></p:cSld></p:sld>"#
    );
    let rel = |id: &str, kind: &str, target: &str| {
        format!(r#"<Relationships><Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/></Relationships>"#)
    };
    let parts = [
        ("[Content_Types].xml", "<Types/>".to_string()),
        ("ppt/presentation.xml", r#"<p:presentation xmlns:p="p" xmlns:r="r"><p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst></p:presentation>"#.into()),
        ("ppt/_rels/presentation.xml.rels", rel("rId1", "slide", "slides/slide1.xml")),
        ("ppt/theme/theme1.xml", r#"<a:theme xmlns:a="a" name="t"><a:themeElements><a:clrScheme name="c"><a:hlink><a:srgbClr val="003764"/></a:hlink></a:clrScheme></a:themeElements></a:theme>"#.into()),
        (
            "ppt/slides/_rels/slide1.xml.rels",
            rel("rId9", "hyperlink", "https://example.com/")
                .replace("/>", r#" TargetMode="External"/>"#)
                .replace("</Relationships>", r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/></Relationships>"#),
        ),
        ("ppt/slideLayouts/slideLayout1.xml", r#"<p:sldLayout xmlns:p="p"/>"#.into()),
        ("ppt/slideLayouts/_rels/slideLayout1.xml.rels", rel("rId1", "slideMaster", "../slideMasters/slideMaster1.xml")),
        ("ppt/slideMasters/slideMaster1.xml", r#"<p:sldMaster xmlns:p="p"/>"#.into()),
        ("ppt/slideMasters/_rels/slideMaster1.xml.rels", rel("rId1", "theme", "../theme/theme1.xml")),
        ("ppt/slides/slide1.xml", slide),
    ];
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for (name, body) in parts {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

/// A linked run is drawn in the theme's hyperlink colour over its own
/// `solidFill`, as PowerPoint and Impress draw it, unless the link asks
/// for the text's colour; a save keeps both the fill and that request.
#[test]
fn a_link_draws_in_the_theme_hyperlink_colour_and_keeps_its_fill() {
    let dir = tempfile::tempdir().unwrap();
    let (first, second) = (dir.path().join("a.pptx"), dir.path().join("b.pptx"));
    pptx_with_filled_links(&first);
    let check = |deck: &Deck, what: &str| {
        let objects = &deck.slides[0].objects;
        let mut seen = 0;
        for o in objects {
            let runs = match o {
                SlideObject::TextBox { runs, .. } => runs,
                SlideObject::Table { table, .. } => &table.rows[0][0].runs,
                _ => continue,
            };
            let got: Vec<_> = runs
                .iter()
                .map(|r| (r.text.as_str(), r.style.color.as_deref(), r.style.draw_color()))
                .collect();
            assert_eq!(
                got,
                [("theme", Some("2a2d41"), Some("003764")), ("text", Some("2a2d41"), Some("2a2d41"))],
                "{what}"
            );
            seen += 1;
        }
        assert_eq!(seen, 2, "{what}: text box and table");
    };
    let deck = decks_core::engine::read_pptx(first.to_str().unwrap()).unwrap();
    check(&deck, "read");
    decks_core::engine::write_pptx(second.to_str().unwrap(), &deck).unwrap();
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&second).unwrap()).unwrap();
    let mut xml = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("ppt/slides/slide1.xml").unwrap(), &mut xml).unwrap();
    assert_eq!(xml.matches(r#"val="tx""#).count(), 2, "{xml}");
    check(&decks_core::engine::read_pptx(second.to_str().unwrap()).unwrap(), "reopened");
}

#[test]
fn recolouring_a_link_keeps_the_new_colour_through_a_pptx_save() {
    let dir = tempfile::tempdir().unwrap();
    let (first, second) = (dir.path().join("a.pptx"), dir.path().join("b.pptx"));
    pptx_with_filled_links(&first);
    let mut deck = decks_core::engine::read_pptx(first.to_str().unwrap()).unwrap();
    let SlideObject::TextBox { runs, .. } = &mut deck.slides[0].objects[0] else { panic!("no text box") };
    let theme_link = runs.iter_mut().find(|r| r.text == "theme").unwrap();
    assert!(decks_core::format::edit_style(
        &mut theme_link.style,
        &decks_core::format::FormatEdit::TextColor(Some("c00000".into()))
    ));
    assert_eq!(theme_link.style.draw_color(), Some("c00000"));

    decks_core::engine::write_pptx(second.to_str().unwrap(), &deck).unwrap();
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&second).unwrap()).unwrap();
    let mut xml = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("ppt/slides/slide1.xml").unwrap(), &mut xml).unwrap();
    assert!(xml.contains(r#"val="C00000""#), "{xml}");
    let reopened = decks_core::engine::read_pptx(second.to_str().unwrap()).unwrap();
    let SlideObject::TextBox { runs, .. } = &reopened.slides[0].objects[0] else { panic!("no reopened text box") };
    let theme_link = runs.iter().find(|r| r.text == "theme").unwrap();
    assert_eq!(theme_link.style.draw_color(), Some("c00000"));
    assert_eq!(theme_link.style.link_paint, Some(decks_core::engine::LinkPaint::Text));
}
