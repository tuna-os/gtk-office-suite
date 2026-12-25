// hidden_master_slide_number.rs — a slide that hides its master's shapes
// hides the slide number and footer it takes from the master.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// The overpayment dashboard's first slide sets `showMasterSp="0"` and
// carries a slide-number placeholder with no place of its own (`p:spPr`
// empty). Impress takes such a placeholder for the master's own number and
// hides it with the master's shapes; Decks drew a "1" in the corner (#1407).
// One the slide places itself is drawn, and so is a date.

use std::io::{Read, Write};

use decks_core::engine::{read_pptx, write_pptx, Deck, SlideObject, TextBody};
use suite_common_core::document::{Run, RunStyle};

/// A copy of the package at `path` with `name` replaced by `f` of it.
fn rewrite(path: &std::path::Path, name: &str, f: impl Fn(&str) -> String) -> std::path::PathBuf {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let out = path.with_extension("patched.pptx");
    let mut w = zip::ZipWriter::new(std::fs::File::create(&out).unwrap());
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).unwrap();
        let entry_name = entry.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        if entry_name == name {
            bytes = f(&String::from_utf8(bytes).unwrap()).into_bytes();
        }
        w.start_file(entry_name, zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(&bytes).unwrap();
    }
    w.finish().unwrap();
    out
}

fn placeholder(ty: &str, idx: u32, sp_pr: &str, text: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{}" name="{ty}"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr><p:ph type="{ty}" sz="quarter" idx="{idx}"/></p:nvPr></p:nvSpPr>{sp_pr}<p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>"#,
        90 + idx
    )
}

/// The texts the slide reads back, after its slide root and shapes are
/// patched by `root` and `shapes`.
fn texts(hide_master: bool) -> Vec<String> {
    let mut d = Deck::new();
    d.slides[0].objects = vec![SlideObject::TextBox {
        text: "Body".into(),
        x: 100.0,
        y: 100.0,
        w: 400.0,
        h: 100.0,
        rotation: 0.0,
        runs: vec![Run { text: "Body".into(), style: RunStyle::default() }],
        body: TextBody::default(),
    }];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.pptx");
    write_pptx(path.to_str().unwrap(), &d).unwrap();
    let placed = r#"<p:spPr><a:xfrm><a:off x="6553200" y="6356350"/><a:ext cx="2133600" cy="365125"/></a:xfrm></p:spPr>"#;
    let shapes = [
        placeholder("sldNum", 12, "<p:spPr/>", "InheritedNumber"),
        placeholder("ftr", 11, "<p:spPr/>", "InheritedFooter"),
        placeholder("dt", 10, "<p:spPr/>", "InheritedDate"),
        placeholder("sldNum", 13, placed, "PlacedNumber"),
    ]
    .concat();
    let patched = rewrite(&path, "ppt/slides/slide1.xml", |xml| {
        let xml = if hide_master { xml.replacen("<p:sld ", r#"<p:sld showMasterSp="0" "#, 1) } else { xml.to_string() };
        xml.replacen("</p:spTree>", &format!("{shapes}</p:spTree>"), 1)
    });
    read_pptx(patched.to_str().unwrap()).unwrap().slides[0]
        .objects
        .iter()
        .filter_map(|o| match o {
            SlideObject::TextBox { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_slide_hiding_its_master_hides_the_inherited_number_and_footer() {
    let t = texts(true);
    assert!(!t.iter().any(|s| s == "InheritedNumber" || s == "InheritedFooter"), "{t:?}");
    for kept in ["Body", "InheritedDate", "PlacedNumber"] {
        assert!(t.iter().any(|s| s == kept), "{kept} kept: {t:?}");
    }
}

#[test]
fn a_slide_showing_its_master_keeps_them() {
    let t = texts(false);
    for kept in ["Body", "InheritedNumber", "InheritedFooter", "InheritedDate", "PlacedNumber"] {
        assert!(t.iter().any(|s| s == kept), "{kept} kept: {t:?}");
    }
}
