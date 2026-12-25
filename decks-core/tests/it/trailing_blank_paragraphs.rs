// trailing_blank_paragraphs.rs — blank paragraphs closing an anchored box.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Reduced from #1395 (Public Opinion Survey Pulse Check cover).

use std::io::{Read, Write};

use decks_core::engine::{read_pptx, write_pptx, Deck, SlideObject, LINE_BREAK};

/// A copy of the package at `path` with `name` replaced by `content`.
fn replace(path: &std::path::Path, name: &str, content: &str) -> std::path::PathBuf {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let out = path.with_extension("patched.pptx");
    let mut w = zip::ZipWriter::new(std::fs::File::create(&out).unwrap());
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).unwrap();
        let entry_name = entry.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        if entry_name == name {
            bytes = content.as_bytes().to_vec();
        }
        w.start_file(entry_name, zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(&bytes).unwrap();
    }
    w.finish().unwrap();
    out
}

fn text_of(d: &Deck) -> String {
    match &d.slides[0].objects[0] {
        SlideObject::TextBox { text, .. } => text.clone(),
        other => panic!("{other:?}"),
    }
}

fn read_with_body_pr(body_pr: &str) -> Deck {
    let dir = tempfile::tempdir().unwrap();
    let ours = dir.path().join("ours.pptx");
    write_pptx(ours.to_str().unwrap(), &Deck::new()).unwrap();
    let slide = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:sp><p:nvSpPr><p:cNvPr id="7" name="Title 1"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="549328" y="1337166"/><a:ext cx="9259690" cy="2407138"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody>{body_pr}<a:lstStyle/><a:p><a:r><a:rPr lang="en-CA" sz="3200" b="1"/><a:t>Survey Results</a:t></a:r><a:br><a:rPr lang="en-CA" sz="3200" b="1"/></a:br></a:p><a:p><a:endParaRPr lang="en-CA" sz="2400" b="1"/></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
    );
    let path = replace(&ours, "ppt/slides/slide1.xml", &slide);
    read_pptx(path.to_str().unwrap()).unwrap()
}

/// #1395: a bottom-anchored title ending on a line break and an empty
/// paragraph sits higher by their height in Impress. The reader dropped
/// the empty paragraph, so the title rode low.
#[test]
fn a_bottom_anchored_box_keeps_its_trailing_blank_paragraph() {
    let d = read_with_body_pr(r#"<a:bodyPr anchor="b"/>"#);
    assert_eq!(text_of(&d), format!("Survey Results{LINE_BREAK}\n"));
    let SlideObject::TextBox { body, .. } = &d.slides[0].objects[0] else { unreachable!() };
    assert_eq!(body.paras.len(), 2, "a style for each line: {body:?}");
}

/// A top-anchored box draws nothing for it, so it is still dropped.
#[test]
fn a_top_anchored_box_drops_its_trailing_blank_paragraph() {
    let d = read_with_body_pr(r#"<a:bodyPr/>"#);
    assert_eq!(text_of(&d), format!("Survey Results{LINE_BREAK}"));
}
