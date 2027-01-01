// field_runs.rs — a field's text reads as a field, not as a plain run.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Impress lays a field (`a:fld`: a slide number, a date) out as one piece
// that no line breaks inside, however narrow its box: a slide number "13"
// in a box 20.3 px wide stands on one line there, where the same text as
// an `a:r` breaks between its digits (the future-delivery deck's slide 13).
// The reader marks the run so the renderer can keep it whole.

use std::io::{Read, Write};

use decks_core::engine::{read_pptx, Deck, SlideObject};

const SLIDE: &str = r#"<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>
<p:sp><p:nvSpPr><p:cNvPr id="2" name="n"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="100000" y="100000"/><a:ext cx="376324" cy="336180"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr>
<p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-CA" sz="1200"/><a:t>Page </a:t></a:r><a:fld id="{8670F7E3-4535-4F13-B622-75272AD0E151}" type="slidenum"><a:rPr lang="en-CA" sz="1200"/><a:pPr/><a:t>13</a:t></a:fld><a:r><a:rPr lang="en-CA" sz="1200"/><a:t> of 20</a:t></a:r></a:p></p:txBody></p:sp>
</p:spTree></p:cSld></p:sld>"#;

#[test]
fn a_fields_run_reads_as_a_field() {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain.pptx");
    decks_core::write_deck(plain.to_str().unwrap(), &Deck::new()).unwrap();
    let path = dir.path().join("field.pptx");
    let mut source = zip::ZipArchive::new(std::fs::File::open(&plain).unwrap()).unwrap();
    let mut out = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    for i in 0..source.len() {
        let mut entry = source.by_index(i).unwrap();
        let name = entry.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        if name == "ppt/slides/slide1.xml" {
            bytes = SLIDE.as_bytes().to_vec();
        }
        out.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(&bytes).unwrap();
    }
    out.finish().unwrap();
    let deck = read_pptx(path.to_str().unwrap()).unwrap();
    let runs = deck.slides[0]
        .objects
        .iter()
        .find_map(|o| match o {
            SlideObject::TextBox { runs, .. } => Some(runs.clone()),
            _ => None,
        })
        .expect("the text box");
    let fields: Vec<(String, bool)> = runs.iter().map(|r| (r.text.clone(), r.style.field)).collect();
    assert_eq!(fields, [("Page ".into(), false), ("13".into(), true), (" of 20".into(), false)], "{fields:?}");
}
