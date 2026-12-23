// line_breaks.rs — a line break inside a paragraph stays one.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// DCK-004, reduced from #1397: the pay centre impact assessment's title is
// one paragraph broken over three lines with `a:br` ("Pay Centre Impact
// Assessment –" / "Unified Actions for Pay (UAP) and" / "Departmental
// Surcharge"). The reader dropped the breaks at import, so the words ran
// together ("andDepartmental") and the title wrapped elsewhere.

use std::io::{Read, Write};

use decks_core::engine::{read_pptx, write_pptx, Deck, Run, RunStyle, SlideObject, LINE_BREAK};

fn part(path: &std::path::Path, name: &str) -> String {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut s = String::new();
    zip.by_name(name).unwrap().read_to_string(&mut s).unwrap();
    s
}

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

/// PowerPoint's markup for the title: breaks carrying their own `a:rPr`
/// (an element, not an empty one), and one empty break.
#[test]
fn a_powerpoint_line_break_is_a_break_inside_the_paragraph() {
    let dir = tempfile::tempdir().unwrap();
    let ours = dir.path().join("ours.pptx");
    write_pptx(ours.to_str().unwrap(), &Deck::new()).unwrap();
    let rpr = r#"<a:rPr lang="sv-SE" sz="4400"><a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill></a:rPr>"#;
    let slide = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:sp><p:nvSpPr><p:cNvPr id="7" name="Title 1"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="549328" y="2534443"/><a:ext cx="9259690" cy="1789113"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r>{rpr}<a:t>Pay Centre Impact Assessment – </a:t></a:r><a:br>{rpr}</a:br><a:r>{rpr}<a:t>Unified Actions for Pay (UAP) and</a:t></a:r><a:br/><a:r>{rpr}<a:t>Departmental Surcharge</a:t></a:r></a:p><a:p><a:br/><a:r>{rpr}<a:t>November 2024</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
    );
    let path = replace(&ours, "ppt/slides/slide1.xml", &slide);
    let d = read_pptx(path.to_str().unwrap()).unwrap();
    assert_eq!(
        text_of(&d),
        format!("Pay Centre Impact Assessment – {LINE_BREAK}Unified Actions for Pay (UAP) and{LINE_BREAK}Departmental Surcharge\n{LINE_BREAK}November 2024"),
        "breaks inside the paragraph, one paragraph break, nothing welded"
    );
    let SlideObject::TextBox { runs, .. } = &d.slides[0].objects[0] else { unreachable!() };
    let joined: String = runs.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(joined, text_of(&d), "the runs are the text");
    // Written back as breaks, not characters, and read back the same.
    let out = dir.path().join("back.pptx");
    write_pptx(out.to_str().unwrap(), &d).unwrap();
    let xml = part(&out, "ppt/slides/slide1.xml");
    assert_eq!(xml.matches("<a:br/>").count() + xml.matches("<a:br>").count(), 3, "{xml}");
    assert!(!xml.contains(LINE_BREAK), "no raw separator in a:t");
    assert_eq!(text_of(&read_pptx(out.to_str().unwrap()).unwrap()), text_of(&d));
}

fn deck() -> Deck {
    let mut d = Deck::new();
    let bold = RunStyle { bold: true, ..Default::default() };
    let first = format!("Unified Actions for Pay (UAP) and{LINE_BREAK}Departmental Surcharge");
    d.slides[0].objects = vec![SlideObject::TextBox {
        text: format!("{first}\nNovember 2024"),
        x: 50.0,
        y: 50.0,
        w: 600.0,
        h: 200.0,
        rotation: 0.0,
        runs: vec![Run { text: first, style: bold }, Run { text: "\nNovember 2024".into(), style: RunStyle::default() }],
        body: Default::default(),
    }];
    d
}

#[test]
fn a_line_break_survives_pptx_as_a_break_between_runs_of_one_look() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("br.pptx");
    write_pptx(path.to_str().unwrap(), &deck()).unwrap();
    let xml = part(&path, "ppt/slides/slide1.xml");
    assert!(xml.contains("and</a:t></a:r><a:br/><a:r>"), "an a:br between the runs: {xml}");
    let back = read_pptx(path.to_str().unwrap()).unwrap();
    assert_eq!(text_of(&back), text_of(&deck()));
    let SlideObject::TextBox { runs, .. } = &back.slides[0].objects[0] else { unreachable!() };
    assert!(runs.iter().any(|r| r.text.starts_with("Departmental") && r.style.bold), "the run after the break keeps its look: {runs:?}");
}

#[test]
fn a_line_break_survives_odp_as_a_line_break() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("br.odp");
    decks_core::odp::write(&deck(), path.to_str().unwrap()).unwrap();
    let xml = part(&path, "content.xml");
    assert!(xml.contains("<text:line-break/>"), "{xml}");
    let back = decks_core::odp::read(path.to_str().unwrap()).unwrap();
    assert_eq!(text_of(&back), text_of(&deck()));
}

/// A title that opens on an empty line (`a:br` before its first run)
/// sizes that line as its text, as PowerPoint does: the break takes the
/// look of the run it breaks. Left at the default size, an 18pt line led a
/// 44pt title, and the title's exact line pitch, measured against that
/// first line, spaced every line far too wide (ccrm-dgpod's cover).
#[test]
fn a_break_that_opens_a_paragraph_takes_its_texts_look() {
    let dir = tempfile::tempdir().unwrap();
    let ours = dir.path().join("ours.pptx");
    write_pptx(ours.to_str().unwrap(), &Deck::new()).unwrap();
    let slide = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:sp><p:nvSpPr><p:cNvPr id="7" name="Title 1"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="549328" y="2534443"/><a:ext cx="9259690" cy="1789113"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle><a:lvl1pPr><a:defRPr sz="4400" b="1"/></a:lvl1pPr></a:lstStyle><a:p><a:br><a:rPr lang="en-CA"/></a:br><a:r><a:rPr lang="en-CA"/><a:t>Case/Client Relationship Management</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
    let path = replace(&ours, "ppt/slides/slide1.xml", slide);
    let d = read_pptx(path.to_str().unwrap()).unwrap();
    let SlideObject::TextBox { runs, .. } = &d.slides[0].objects[0] else { unreachable!() };
    let looks: Vec<(String, Option<u16>, bool)> = runs.iter().map(|r| (r.text.clone(), r.style.font_size_hp, r.style.bold)).collect();
    assert_eq!(looks.len(), 2, "{looks:?}");
    assert_eq!(looks[0].0, LINE_BREAK.to_string());
    assert_eq!((looks[0].1, looks[0].2), (looks[1].1, looks[1].2), "the break as its text: {looks:?}");
    assert!(looks[1].2, "the title is bold: {looks:?}");
}

/// A break with a size of its own keeps that size: the HR policies deck's
/// cover title opens on a 40pt break over 54pt text, and Impress draws the
/// empty line 40pt tall. Sized as the text after it, the line stood 15pt
/// taller and the title sat that much low.
#[test]
fn a_break_that_opens_a_paragraph_keeps_its_own_size() {
    let dir = tempfile::tempdir().unwrap();
    let ours = dir.path().join("ours.pptx");
    write_pptx(ours.to_str().unwrap(), &Deck::new()).unwrap();
    let slide = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:sp><p:nvSpPr><p:cNvPr id="7" name="Title 1"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="549328" y="2534443"/><a:ext cx="9259690" cy="1789113"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:br><a:rPr lang="en-CA" sz="4000" b="1"/></a:br><a:r><a:rPr lang="en-CA" sz="5400" b="1"/><a:t>Human Resources</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
    let path = replace(&ours, "ppt/slides/slide1.xml", slide);
    let d = read_pptx(path.to_str().unwrap()).unwrap();
    let SlideObject::TextBox { runs, .. } = &d.slides[0].objects[0] else { unreachable!() };
    let looks: Vec<(String, Option<u16>, bool)> = runs.iter().map(|r| (r.text.clone(), r.style.font_size_hp, r.style.bold)).collect();
    assert_eq!(looks.len(), 2, "{looks:?}");
    assert_eq!(looks[0].0, LINE_BREAK.to_string());
    assert_eq!(looks[0].1, Some(80), "the break's own 40pt: {looks:?}");
    assert_eq!(looks[1].1, Some(108), "the text's 54pt: {looks:?}");
    assert!(looks[0].2, "the break otherwise looks like its text: {looks:?}");
}

/// The runs of a text box holding `paras` (raw `a:p` markup), with their
/// sizes in points; read from a pptx, and again after a save of it.
fn sized_runs(paras: &str) -> Vec<(String, Option<f64>)> {
    sized_runs_in("<a:lstStyle/>", paras)
}

/// `sized_runs` in a box with the list style `lst`.
fn sized_runs_in(lst: &str, paras: &str) -> Vec<(String, Option<f64>)> {
    let dir = tempfile::tempdir().unwrap();
    let ours = dir.path().join("ours.pptx");
    write_pptx(ours.to_str().unwrap(), &Deck::new()).unwrap();
    let slide = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:sp><p:nvSpPr><p:cNvPr id="7" name="Text 1"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="549328" y="2534443"/><a:ext cx="9259690" cy="1789113"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/>{lst}{paras}</p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
    );
    let path = replace(&ours, "ppt/slides/slide1.xml", &slide);
    let sizes = |d: &Deck| -> Vec<(String, Option<f64>)> {
        let SlideObject::TextBox { runs, text, .. } = &d.slides[0].objects[0] else { unreachable!() };
        assert_eq!(&runs.iter().map(|r| r.text.as_str()).collect::<String>(), text, "the runs are the text");
        runs.iter().map(|r| (r.text.clone(), r.style.size_pt())).collect()
    };
    let d = read_pptx(path.to_str().unwrap()).unwrap();
    let out = dir.path().join("back.pptx");
    write_pptx(out.to_str().unwrap(), &d).unwrap();
    assert_eq!(sizes(&read_pptx(out.to_str().unwrap()).unwrap()), sizes(&d), "a save keeps the breaks' sizes");
    sizes(&d)
}

/// A break that opens an empty line inside a paragraph makes it as tall as
/// the break's own size: the staffing questionnaire's cover sets an 11 pt
/// break between its 53 pt title and 31 pt subtitle, and Impress draws the
/// gap 11 pt tall where ours was another title line (#1399). A break of its
/// text's size, or one that ends a line of text, changes nothing.
#[test]
fn a_break_on_an_empty_line_keeps_its_own_size() {
    let para = |breaks: &str| format!(r#"<a:p><a:r><a:rPr sz="5300"/><a:t>Title</a:t></a:r>{breaks}<a:r><a:rPr sz="3100"/><a:t>Subtitle</a:t></a:r></a:p>"#);
    let br = |sz: u32| format!(r#"<a:br><a:rPr sz="{sz}"/></a:br>"#);
    let (title, lb) = (Some(53.0), LINE_BREAK.to_string());
    assert_eq!(
        sized_runs(&para(&(br(5300) + &br(1100)))),
        [(format!("Title{lb}"), title), (lb.clone(), Some(11.0)), ("Subtitle".into(), Some(31.0))]
    );
    assert_eq!(sized_runs(&para(&(br(5300) + &br(5300))))[0], (format!("Title{lb}{lb}"), title));
    assert_eq!(sized_runs(&para(&br(1100)))[0], (format!("Title{lb}"), title), "the line has text to size it");
}

/// A break that ends its paragraph opens an empty last line, as tall as
/// the paragraph's end mark where that states a size, else as the break:
/// measured in LibreOffice 24.2. The staffing questionnaire spaces its
/// 20 pt bullets with 14 pt ones (#1399).
#[test]
fn a_break_that_ends_a_paragraph_is_sized_by_the_end_mark() {
    let paras = |tail: &str| {
        format!(r#"<a:p><a:r><a:rPr sz="2000"/><a:t>One</a:t></a:r>{tail}</a:p><a:p><a:r><a:rPr sz="2000"/><a:t>Two</a:t></a:r></a:p>"#)
    };
    let last = |tail: &str| {
        let runs = sized_runs(&paras(tail));
        let at = runs.iter().rposition(|(t, _)| t.contains(LINE_BREAK)).unwrap();
        runs[at].1
    };
    let end = r#"<a:endParaRPr sz="1400"/>"#;
    assert_eq!(last(&format!(r#"<a:br><a:rPr sz="2000"/></a:br>{end}"#)), Some(14.0));
    assert_eq!(last(&format!(r#"<a:br/>{end}"#)), Some(14.0));
    assert_eq!(last(r#"<a:br><a:rPr sz="1000"/></a:br>"#), Some(10.0), "no end mark: the break's own");
    assert_eq!(last(r#"<a:br><a:rPr sz="2000"/></a:br><a:endParaRPr lang="en-CA"/>"#), Some(20.0));
}

/// The sizes of the breaks, one each in order, between a 20 pt "T" and a
/// 20 pt "S" in a box whose list style is 18 pt; kept by a save.
fn break_sizes(between: &str) -> Vec<f64> {
    let run = |t: &str| format!(r#"<a:r><a:rPr sz="2000"/><a:t>{t}</a:t></a:r>"#);
    let lst = r#"<a:lstStyle><a:lvl1pPr><a:defRPr sz="1800"/></a:lvl1pPr></a:lstStyle>"#;
    let runs = sized_runs_in(lst, &format!("<a:p>{}{between}{}</a:p>", run("T"), run("S")));
    runs.iter().flat_map(|(t, size)| t.matches(LINE_BREAK).map(|_| size.unwrap())).collect()
}

fn br(sz: u32) -> String {
    format!(r#"<a:br><a:rPr lang="en-US" sz="{sz}"/></a:br>"#)
}

/// A break alone in its paragraph, with the paragraph's inherited size
/// another: read at the break's own size, or at the end mark's where that
/// states one, and saved so. The save used to add an end mark of the
/// inherited 18 pt, which overrides the break: LibreOffice drew the 40 pt
/// break's 120 pt gap 67.2 pt tall after it (#1399).
#[test]
fn a_break_alone_in_its_paragraph_keeps_its_size() {
    let alone = |inner: &str| break_sizes(&format!("</a:p><a:p>{inner}</a:p><a:p>"));
    let end = r#"<a:endParaRPr sz="1200"/>"#;
    assert_eq!(alone(&br(4000)), [40.0]);
    assert_eq!(alone(&br(2000)), [20.0], "the size of the text either side is still stated");
    assert_eq!(alone("<a:br/>"), [18.0], "no size: the inherited one");
    assert_eq!(alone(&(br(4000) + r#"<a:endParaRPr lang="en-US"/>"#)), [40.0]);
    assert_eq!(alone(&(br(4000) + end)), [12.0]);
    assert_eq!(alone(&(br(4000) + &br(4000) + end)), [40.0, 12.0], "the end mark sizes the last break alone");
    assert_eq!(alone(&(br(4000) + "<a:br/>")), [40.0, 18.0]);
}

/// A break that states no size takes its paragraph's inherited size, never
/// that of the break or the text before it: LibreOffice draws 93.6 pt from
/// T to S over breaks of 20 pt, 40 pt and none in an 18 pt box (48 + 21.6 +
/// 24), and 55.2 pt with 8 pt for the 40 (#1399).
#[test]
fn an_unsized_break_takes_the_inherited_size() {
    let bare = r#"<a:br><a:rPr lang="en-US"/></a:br>"#;
    // The first break ends T's line, so its size shows nowhere and it
    // stays on T's run.
    assert_eq!(break_sizes(&(br(2000) + &br(4000) + "<a:br/>")), [20.0, 40.0, 18.0]);
    assert_eq!(break_sizes(&(br(2000) + &br(800) + bare)), [20.0, 8.0, 18.0]);
    assert_eq!(break_sizes(&(br(2000) + &br(4000) + "<a:br/>" + &br(4000))), [20.0, 40.0, 18.0, 40.0]);
    assert_eq!(break_sizes(&(br(2000) + "<a:br/>")), [20.0, 18.0]);
    assert_eq!(break_sizes("<a:br/><a:br/>"), [20.0, 18.0]);
    assert_eq!(break_sizes("<a:br/></a:p><a:p>"), [18.0], "one that ends the paragraph");
    assert_eq!(break_sizes("</a:p><a:p><a:br/>"), [18.0], "one that opens it");
}

/// Breaks typed into one run have that run's size, and the save says so
/// where it shows: left out, LibreOffice draws the empty line at the
/// inherited size.
#[test]
fn a_typed_empty_line_is_saved_at_its_texts_size() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("typed.pptx");
    let mut d = deck();
    let text = format!("One{LINE_BREAK}{LINE_BREAK}Two{LINE_BREAK}");
    let SlideObject::TextBox { text: t, runs, .. } = &mut d.slides[0].objects[0] else { unreachable!() };
    *runs = vec![Run { text: text.clone(), style: RunStyle { font_size_hp: Some(60), ..Default::default() } }];
    *t = text;
    write_pptx(path.to_str().unwrap(), &d).unwrap();
    let xml = part(&path, "ppt/slides/slide1.xml");
    let sized = r#"<a:br><a:rPr lang="en-US" sz="3000"/></a:br>"#;
    assert!(xml.contains(&format!("<a:br/>{sized}<a:r>")), "{xml}");
    assert!(xml.contains(&format!(r#"{sized}<a:endParaRPr lang="en-US" sz="3000"/></a:p>"#)), "{xml}");
}

/// A table cell's breaks are sized by the same rule, so a save cannot
/// write the text's size on an unsized one.
#[test]
fn a_table_cells_breaks_keep_their_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let ours = dir.path().join("ours.pptx");
    write_pptx(ours.to_str().unwrap(), &Deck::new()).unwrap();
    let t = r#"<a:r><a:rPr sz="1200"/><a:t>T</a:t></a:r>"#;
    let cell = format!(r#"<a:p>{t}<a:br/>{}<a:br/>{t}</a:p><a:p>{}<a:endParaRPr sz="600"/></a:p>"#, br(800), br(4000));
    let slide = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="4" name="Table"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="914400" y="914400"/><a:ext cx="3657600" cy="914400"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblPr/><a:tblGrid><a:gridCol w="3657600"/></a:tblGrid><a:tr h="914400"><a:tc><a:txBody><a:bodyPr/><a:lstStyle/>{cell}</a:txBody><a:tcPr/></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame></p:spTree></p:cSld></p:sld>"#
    );
    let path = replace(&ours, "ppt/slides/slide1.xml", &slide);
    let sizes = |path: &std::path::Path| -> Vec<(String, f64)> {
        let d = read_pptx(path.to_str().unwrap()).unwrap();
        let SlideObject::Table { table, .. } = &d.slides[0].objects[0] else { panic!("{:?}", d.slides[0].objects) };
        // A size left out is DrawingML's 18 pt.
        table.rows[0][0].runs.iter().filter(|r| r.text != "\n").map(|r| (r.text.clone(), r.style.size_pt().unwrap_or(18.0))).collect()
    };
    let lb = LINE_BREAK.to_string();
    let want = [(format!("T{lb}"), 12.0), (lb.clone(), 8.0), (lb.clone(), 18.0), ("T".into(), 12.0), (lb, 6.0)];
    assert_eq!(sizes(&path), want);
    let out = dir.path().join("back.pptx");
    write_pptx(out.to_str().unwrap(), &read_pptx(path.to_str().unwrap()).unwrap()).unwrap();
    assert_eq!(sizes(&out), want, "after a save");
}
