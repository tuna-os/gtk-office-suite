// SPDX-License-Identifier: GPL-3.0-or-later
// Tests moved out of parse.rs (#1668).

use super::*;
use crate::engine::*;

#[test]
fn an_unresolved_click_action_does_not_set_link_paint() {
    let mut action = quick_xml::events::BytesStart::new("a:hlinkClick");
    action.push_attribute(("action", "ppaction://hlinkshowjump?jump=next"));
    let mut unresolved = quick_xml::events::BytesStart::new("a:hlinkClick");
    unresolved.push_attribute(("r:id", "missing"));
    let rels = std::collections::HashMap::new();
    for click in [&action, &unresolved] {
        let mut style = RunStyle::default();
        assert!(!apply_run_link(&mut style, click, &rels, &Theme::default()));
        assert!(style.link.is_none());
        assert!(style.link_paint.is_none());
    }
}

/// Reopening a pptx reuses the picture it already unpacked instead of
/// leaving another temp file per picture per open (#455).
#[test]
fn reopening_a_pptx_does_not_unpack_its_picture_again() {
    let dir = tempfile::tempdir().unwrap();
    let png: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D',
        b'R', 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0, 0x90, 0x77, 0x53, 0xde, 0, 0, 0,
        12, b'I', b'D', b'A', b'T', 0x08, 0xd7, 0x63, 0xf8, 0xcf, 0xc0, 0, 0, 0, 3, 0,
        1, 0x9e, 0xdd, 0x22, 0x71, 0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42,
        0x60, 0x82,
    ];
    let src = dir.path().join("pic.png");
    std::fs::write(&src, png).unwrap();
    let mut deck = Deck::new();
    deck.slides[0].objects.push(SlideObject::Image {
        path: src.to_string_lossy().to_string(),
        x: 10.0, y: 20.0, w: 30.0, h: 40.0,
        rotation: 0.0, crop: Default::default()
    });
    let path = dir.path().join("pic.pptx");
    write_pptx(path.to_str().unwrap(), &deck).unwrap();

    let unpacked = |deck: &Deck| {
        let found: Vec<String> = deck.slides[0].objects.iter().filter_map(|o| match o {
            SlideObject::Image { path, .. } => Some(path.clone()),
            _ => None,
        }).collect();
        assert_eq!(found.len(), 1, "expected one picture, got {found:?}");
        found[0].clone()
    };
    let first = unpacked(&read_pptx(path.to_str().unwrap()).unwrap());
    assert_eq!(std::fs::read(&first).unwrap(), png);
    for _ in 0..5 {
        assert_eq!(unpacked(&read_pptx(path.to_str().unwrap()).unwrap()), first);
    }
    let cache = suite_common_core::media_cache::process_dir().unwrap();
    assert!(Path::new(&first).starts_with(&cache), "{first} not in {cache:?}");
}

#[test]
fn test_pptx_roundtrip() {
    let mut deck = Deck::new();
    deck.slides[0].objects.push(SlideObject::TextBox {
        text: "Hello Slide".into(),
        x: 100.0, y: 100.0, w: 300.0, h: 50.0,
        runs: vec![],
        rotation: 0.0,
        body: Default::default(),
    });
    deck.slides[0].objects.push(SlideObject::Rect {
        x: 150.0, y: 200.0, w: 200.0, h: 100.0,
        rotation: 0.0,
    });
    deck.slides[0].objects.push(SlideObject::Circle {
        x: 400.0, y: 300.0, r: 50.0,
        rotation: 0.0,
    });

    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("test_deck.pptx");
    let path_str = path.to_string_lossy();

    // Write
    let write_res = write_pptx(&path_str, &deck);
    assert!(write_res.is_ok(), "Write pptx failed: {:?}", write_res.err());

    // Read
    let read_res = read_pptx(&path_str);
    assert!(read_res.is_ok(), "Read pptx failed: {:?}", read_res.err());

    let read_deck = read_res.unwrap();
    assert_eq!(read_deck.slides.len(), 1);
    let slide = &read_deck.slides[0];
    assert_eq!(slide.objects.len(), 3);

    // Verify TextBox
    match &slide.objects[0] {
        SlideObject::TextBox { text, .. } => assert_eq!(text, "Hello Slide"),
        _ => panic!("Expected TextBox"),
    }

    // A rect and a circle come back as what the file holds: preset
    // shapes, in the colours they were written in.
    use crate::engine::shape::{Color, ShapeKind};
    match &slide.objects[1] {
        SlideObject::Shape { kind: ShapeKind::Rect, x, y, w, h, style, .. } => {
            assert!((x - 150.0).abs() < 0.1);
            assert!((y - 200.0).abs() < 0.1);
            assert!((w - 200.0).abs() < 0.1);
            assert!((h - 100.0).abs() < 0.1);
            assert_eq!(style.fill, Some(Color(0x4A, 0x90, 0xE2)));
        }
        other => panic!("Expected a rect shape, got {other:?}"),
    }

    match &slide.objects[2] {
        SlideObject::Shape { kind: ShapeKind::Ellipse, x, y, w, h, style, .. } => {
            // Circle (400, 300) r 50 is the box (350, 250, 100, 100).
            assert!((x - 350.0).abs() < 0.1 && (y - 250.0).abs() < 0.1);
            assert!((w - 100.0).abs() < 0.1 && (h - 100.0).abs() < 0.1);
            assert_eq!(style.fill, Some(Color(0xE0, 0x4F, 0x32)));
        }
        other => panic!("Expected an ellipse shape, got {other:?}"),
    }

    let _ = std::fs::remove_file(&path);
}

/// A one-slide package holding `runs` (the inside of one paragraph) and a
/// theme whose `hlink` slot is 112233.
fn pptx_with_runs(path: &Path, runs: &str) {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    let slide = format!(
        r#"<p:sld xmlns:a="a" xmlns:p="p" xmlns:r="r"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="2" name="t"/></p:nvSpPr>
        <p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="952500" cy="952500"/></a:xfrm></p:spPr>
        <p:txBody><a:p>{runs}</a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
    );
    let parts: [(&str, String); 5] = [
        ("[Content_Types].xml", "<Types/>".into()),
        ("ppt/presentation.xml", r#"<p:presentation xmlns:p="p" xmlns:r="r"><p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst></p:presentation>"#.into()),
        ("ppt/_rels/presentation.xml.rels", r#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/></Relationships>"#.into()),
        ("ppt/slides/_rels/slide1.xml.rels", r#"<Relationships><Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/" TargetMode="External"/></Relationships>"#.into()),
        ("ppt/slides/slide1.xml", slide),
    ];
    for (name, body) in parts {
        zip.start_file(name, opts).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

fn run_colours(runs: &str) -> Vec<(String, Option<String>, Option<String>)> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("link.pptx");
    pptx_with_runs(&path, runs);
    let deck = read_pptx(path.to_str().unwrap()).unwrap();
    deck.slides[0].objects.iter().flat_map(|o| match o {
        SlideObject::TextBox { runs, .. } => runs.iter().map(|r| (r.text.clone(), r.style.color.clone(), r.style.link.clone())).collect(),
        _ => Vec::new(),
    }).collect()
}

/// A link run with no colour of its own draws in the theme's hyperlink
/// colour; one with its own `srgbClr` keeps it; plain text is untouched.
/// A link naming a `schemeClr` keeps that theme colour.
#[test]
fn a_link_run_takes_the_theme_hyperlink_colour_unless_it_names_its_own() {
    let link = r#"<a:hlinkClick r:id="rId9"/>"#;
    let got = run_colours(&format!(
        r#"<a:r><a:rPr>{link}</a:rPr><a:t>bare</a:t></a:r>
           <a:r><a:rPr><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill>{link}</a:rPr><a:t>own</a:t></a:r>
           <a:r><a:rPr><a:solidFill><a:schemeClr val="accent1"/></a:solidFill>{link}</a:rPr><a:t>scheme</a:t></a:r>
           <a:r><a:rPr/><a:t>plain</a:t></a:r>"#
    ));
    let url = Some("https://example.com/".to_string());
    let hlink = got.iter().find(|r| r.0 == "bare").and_then(|r| r.1.clone());
    assert!(hlink.is_some(), "no hlink colour applied: {got:?}");
    let by = |t: &str| got.iter().find(|r| r.0 == t).cloned().unwrap();
    assert_eq!(by("bare"), ("bare".into(), hlink.clone(), url.clone()));
    assert_eq!(by("own"), ("own".into(), Some("ff0000".into()), url.clone()));
    assert_eq!(by("scheme"), ("scheme".into(), Some("4472c4".into()), url));
    assert_ne!(hlink, Some("4472c4".into()));
    assert_eq!(by("plain").1, None);
}

/// A link whose own `schemeClr` carries a modifier keeps the modified
/// colour, not the bare theme slot nor the hyperlink colour.
#[test]
fn a_link_run_keeps_its_modified_scheme_colour() {
    let link = r#"<a:hlinkClick r:id="rId9"/>"#;
    let got = run_colours(&format!(
        r#"<a:r><a:rPr><a:solidFill><a:schemeClr val="accent1"><a:lumMod val="50000"/></a:schemeClr></a:solidFill>{link}</a:rPr><a:t>dark</a:t></a:r>"#
    ));
    let c = got[0].1.clone();
    assert!(c.is_some() && c != Some("4472c4".into()), "modifier lost: {got:?}");
}

#[test]
fn a_highlighted_link_keeps_its_text_colour() {
    let link = r#"<a:hlinkClick r:id="rId9"/>"#;
    let got = run_colours(&format!(
        r#"<a:r><a:rPr><a:highlight><a:srgbClr val="B2E0F1"/></a:highlight>{link}</a:rPr><a:t>rgb</a:t></a:r>
           <a:r><a:rPr><a:highlight><a:schemeClr val="accent1"/></a:highlight>{link}</a:rPr><a:t>scheme</a:t></a:r>"#
    ));
    let expected = Some("0563c1".to_string());
    for text in ["rgb", "scheme"] {
        let run = got.iter().find(|r| r.0 == text).unwrap();
        assert_eq!(
            run.1, expected,
            "{text} highlight changed the link colour: {got:?}"
        );
        assert_eq!(run.2.as_deref(), Some("https://example.com/"));
    }
}

/// A link marked to keep its text's colour (Office 2019's
/// `ahyp:hlinkClr val="tx"`) takes no hyperlink colour: it draws as the
/// text around it does, as PowerPoint and Impress draw the ethical-review
/// deck's white link on its dark closing slide. A link without the mark
/// still takes the theme's.
#[test]
fn a_link_marked_to_keep_its_text_colour_takes_no_hyperlink_colour() {
    let ext = r#"<a:extLst><a:ext uri="{A12FA001-AC4F-418D-AE19-62706E023703}"><ahyp:hlinkClr xmlns:ahyp="http://schemas.microsoft.com/office/drawing/2018/hyperlinkcolor" val="tx"/></a:ext></a:extLst>"#;
    let got = run_colours(&format!(
        r#"<a:r><a:rPr><a:hlinkClick r:id="rId9">{ext}</a:hlinkClick></a:rPr><a:t>text</a:t></a:r>
           <a:r><a:rPr><a:hlinkClick r:id="rId9"/></a:rPr><a:t>theme</a:t></a:r>"#
    ));
    let by = |t: &str| got.iter().find(|r| r.0 == t).cloned().unwrap();
    assert_eq!(by("text").1, None, "{got:?}");
    assert_eq!(by("text").2, Some("https://example.com/".into()), "still a link");
    assert!(by("theme").1.is_some(), "{got:?}");
}
