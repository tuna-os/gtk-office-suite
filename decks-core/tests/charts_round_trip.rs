// charts_round_trip.rs — a chart of every kind comes back from pptx and
// odp as it was saved: its kind, series, points and box, in slide order
// among the other objects, and a second save changes nothing. The package
// carries each chart as its format's own chart part. soffice_oracle.rs
// checks what LibreOffice makes of them.
// SPDX-License-Identifier: GPL-3.0-or-later

use std::io::Read;

use decks_core::engine::chart::{ChartData, ChartKind};
use decks_core::engine::{Deck, SlideObject};

fn chart_at(kind: ChartKind, x: f64, y: f64) -> SlideObject {
    let mut chart = ChartData::sample(kind);
    if kind == ChartKind::Line {
        // A category and a series name that need escaping, and a
        // negative and a fractional value.
        chart.series = "Revenue & <costs>".into();
        chart.points[1] = ("Q2 \"late\"".into(), -1.25);
    }
    SlideObject::Chart { x, y, w: 400.0, h: 250.0, rotation: 0.0, chart }
}

/// Two slides: a bar and a pie chart around a text box, then a line, an
/// area and a scatter chart.
pub fn deck() -> Deck {
    let mut d = Deck::new();
    let proto = d.slides[0].clone();
    let mut a = proto.clone();
    a.objects = vec![
        chart_at(ChartKind::Bar, 40.0, 60.0),
        SlideObject::TextBox {
            text: "Results".into(),
            x: 80.0,
            y: 10.0,
            w: 400.0,
            h: 40.0,
            rotation: 0.0,
            runs: vec![],
            body: Default::default(),
        },
        chart_at(ChartKind::Pie, 500.0, 60.0),
    ];
    let mut b = proto;
    b.objects = vec![
        chart_at(ChartKind::Line, 20.0, 20.0),
        chart_at(ChartKind::Area, 500.0, 20.0),
        chart_at(ChartKind::Scatter, 260.0, 280.0),
    ];
    d.slides = vec![a, b];
    d
}

fn r(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Each slide's objects: a chart as its box and data, anything else as
/// its kind.
fn objects(d: &Deck) -> Vec<Vec<String>> {
    d.slides
        .iter()
        .map(|s| {
            s.objects
                .iter()
                .map(|o| match o {
                    SlideObject::Chart { x, y, w, h, chart, .. } => {
                        format!("{} {} {} {} {:?}", r(*x), r(*y), r(*w), r(*h), chart)
                    }
                    SlideObject::TextBox { text, .. } => format!("text {text:?}"),
                    other => format!("{other:?}"),
                })
                .collect()
        })
        .collect()
}

fn read_back(d: &Deck, ext: &str, dir: &std::path::Path, stem: &str) -> Deck {
    let path = dir.join(format!("{stem}.{ext}"));
    decks_core::write_deck(path.to_str().unwrap(), d).unwrap();
    decks_core::read_deck(path.to_str().unwrap()).unwrap()
}

#[test]
fn every_kind_of_chart_survives_pptx_and_odp() {
    let d = deck();
    for ext in ["pptx", "odp"] {
        let dir = tempfile::tempdir().unwrap();
        let back = read_back(&d, ext, dir.path(), "charts");
        assert_eq!(objects(&back), objects(&d), "{ext}");
        let twice = read_back(&back, ext, dir.path(), "again");
        assert_eq!(objects(&twice), objects(&d), "{ext}: a second save");
    }
}

fn part(zip: &mut zip::ZipArchive<std::fs::File>, name: &str) -> String {
    let mut s = String::new();
    zip.by_name(name).unwrap_or_else(|_| panic!("{name} is in the package")).read_to_string(&mut s).unwrap();
    s
}

/// A pptx chart is a chart part, typed in [Content_Types].xml and named
/// by a chart relationship of its slide.
#[test]
fn a_pptx_chart_is_a_typed_chart_part_its_slide_relates_to() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("charts.pptx");
    decks_core::write_deck(path.to_str().unwrap(), &deck()).unwrap();
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let types = part(&mut zip, "[Content_Types].xml");
    for n in 1..=5 {
        assert!(
            types.contains(&format!(
                "PartName=\"/ppt/charts/chart{n}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.drawingml.chart+xml\""
            )),
            "chart{n} typed: {types}"
        );
    }
    assert!(part(&mut zip, "ppt/charts/chart1.xml").contains("<c:barChart>"));
    assert!(part(&mut zip, "ppt/charts/chart2.xml").contains("<c:pieChart>"));
    assert!(part(&mut zip, "ppt/charts/chart5.xml").contains("<c:scatterChart>"));
    let rels = part(&mut zip, "ppt/slides/_rels/slide2.xml.rels");
    assert!(
        rels.contains("relationships/chart\" Target=\"../charts/chart3.xml\""),
        "slide 2's first chart is the deck's third: {rels}"
    );
    let slide = part(&mut zip, "ppt/slides/slide1.xml");
    assert!(slide.contains("<a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/chart\">"), "{slide}");
}

/// An odp chart is an embedded chart object the manifest names.
#[test]
fn an_odp_chart_is_an_embedded_object_the_manifest_names() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("charts.odp");
    decks_core::write_deck(path.to_str().unwrap(), &deck()).unwrap();
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let manifest = part(&mut zip, "META-INF/manifest.xml");
    for n in 1..=5 {
        assert!(
            manifest.contains(&format!(
                "manifest:full-path=\"Object {n}/\" manifest:media-type=\"application/vnd.oasis.opendocument.chart\""
            )),
            "Object {n}: {manifest}"
        );
        assert!(manifest.contains(&format!("manifest:full-path=\"Object {n}/content.xml\"")), "{manifest}");
    }
    assert!(part(&mut zip, "Object 2/content.xml").contains("chart:class=\"chart:circle\""));
    let content = part(&mut zip, "content.xml");
    assert!(content.contains("<draw:object xlink:href=\"./Object 1\""), "{content}");
}

/// A picture Impress writes beside a chart object, its stand-in for
/// readers that can't draw the chart, is not read as a second object.
#[test]
fn an_objects_replacement_picture_is_not_a_second_object() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("charts.odp");
    let mut d = Deck::new();
    d.slides[0].objects = vec![chart_at(ChartKind::Bar, 10.0, 10.0)];
    decks_core::write_deck(path.to_str().unwrap(), &d).unwrap();
    // Rewrite the package with the frame holding a replacement too.
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let names: Vec<String> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
    let out_path = dir.path().join("with-replacement.odp");
    let mut out = zip::ZipWriter::new(std::fs::File::create(&out_path).unwrap());
    let opt = zip::write::SimpleFileOptions::default();
    for name in names {
        if name.ends_with('/') {
            out.add_directory(name.as_str(), opt).unwrap();
            continue;
        }
        let mut bytes = Vec::new();
        zip.by_name(&name).unwrap().read_to_end(&mut bytes).unwrap();
        if name == "content.xml" {
            let s = String::from_utf8(bytes).unwrap().replace(
                "xlink:actuate=\"onLoad\"/></draw:frame>",
                "xlink:actuate=\"onLoad\"/><draw:image xlink:href=\"./ObjectReplacements/Object 1\"/></draw:frame>",
            );
            bytes = s.into_bytes();
        }
        use std::io::Write;
        out.start_file(name.as_str(), opt).unwrap();
        out.write_all(&bytes).unwrap();
    }
    use std::io::Write;
    out.start_file("ObjectReplacements/Object 1", opt).unwrap();
    out.write_all(b"not really a picture").unwrap();
    out.finish().unwrap();
    let back = decks_core::read_deck(out_path.to_str().unwrap()).unwrap();
    assert_eq!(objects(&back), objects(&d));
}

/// A chart's text size is held on the model's slide, as a run's is, and
/// saved back at the file's size: 9 pt on a 13.33-inch deck is 6.75 pt
/// beside the deck's text there, and still 9 pt in the file. It was drawn
/// at the file's 9 as if it were model units, a quarter too small on a
/// 10-inch deck.
#[test]
fn a_charts_text_size_scales_with_the_slide() {
    let dir = tempfile::tempdir().unwrap();
    for (page, model) in [(None, 900), (Some((12_192_000.0, 6_858_000.0)), 675)] {
        let mut d = Deck::new();
        d.page_size = page;
        let mut chart = ChartData::sample(ChartKind::Bar);
        chart.text_size = Some(model);
        chart.title = Some(decks_core::engine::chart::ChartTitle { text: "Sales".into(), size: Some(model * 2), ..Default::default() });
        d.slides[0].objects = vec![SlideObject::Chart { x: 40.0, y: 40.0, w: 400.0, h: 250.0, rotation: 0.0, chart }];
        let path = dir.path().join("c.pptx");
        decks_core::engine::write_pptx(path.to_str().unwrap(), &d).unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let mut xml = String::new();
        zip.by_name("ppt/charts/chart1.xml").unwrap().read_to_string(&mut xml).unwrap();
        assert!(xml.contains("sz=\"900\""), "9 pt in the file on a {page:?} page: {xml}");
        assert!(xml.contains("sz=\"1800\""), "the 18 pt title too, on a {page:?} page: {xml}");
        let back = decks_core::engine::read_pptx(path.to_str().unwrap()).unwrap();
        let sizes = back.slides[0].objects.iter().find_map(|o| match o {
            SlideObject::Chart { chart, .. } => Some((chart.text_size, chart.title.as_ref().and_then(|t| t.size))),
            _ => None,
        });
        assert_eq!(sizes, Some((Some(model), Some(model * 2))), "on the model's slide, for a {page:?} page");
    }
}

/// A deck with one chart (400 x 250 at 100, 50) whose own drawing
/// (`c:userShapes`) lays a label over it with the paragraphs `paras`,
/// written into `dir`.
fn deck_with_chart_label(dir: &std::path::Path, paras: &str) -> std::path::PathBuf {
    let path = dir.join("chart.pptx");
    let mut d = Deck::new();
    d.slides[0].objects = vec![chart_at(ChartKind::Pie, 100.0, 50.0)];
    decks_core::write_deck(path.to_str().unwrap(), &d).unwrap();
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let names: Vec<String> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
    let out_path = dir.join("with-labels.pptx");
    let mut out = zip::ZipWriter::new(std::fs::File::create(&out_path).unwrap());
    let opt = zip::write::SimpleFileOptions::default();
    use std::io::Write;
    for name in names {
        if name.ends_with('/') {
            continue;
        }
        let mut bytes = Vec::new();
        zip.by_name(&name).unwrap().read_to_end(&mut bytes).unwrap();
        if name == "ppt/charts/_rels/chart1.xml.rels" {
            continue;
        }
        out.start_file(name.as_str(), opt).unwrap();
        out.write_all(&bytes).unwrap();
    }
    out.start_file("ppt/charts/_rels/chart1.xml.rels", opt).unwrap();
    out.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chartUserShapes" Target="../drawings/drawing1.xml"/></Relationships>"#).unwrap();
    out.start_file("ppt/drawings/drawing1.xml", opt).unwrap();
    let drawing = format!(
        r#"<c:userShapes xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><cdr:relSizeAnchor xmlns:cdr="http://schemas.openxmlformats.org/drawingml/2006/chartDrawing"><cdr:from><cdr:x>0.25</cdr:x><cdr:y>0.4</cdr:y></cdr:from><cdr:to><cdr:x>0.75</cdr:x><cdr:y>0.6</cdr:y></cdr:to><cdr:sp macro="" textlink=""><cdr:nvSpPr><cdr:cNvPr id="2" name="TextBox 1"/><cdr:cNvSpPr txBox="1"/></cdr:nvSpPr><cdr:spPr/><cdr:txBody><a:bodyPr wrap="square"/><a:lstStyle/>{paras}</cdr:txBody></cdr:sp></cdr:relSizeAnchor></c:userShapes>"#
    );
    out.write_all(drawing.as_bytes()).unwrap();
    out.finish().unwrap();
    out_path
}

/// The labels a chart's own drawing lays over it (`c:userShapes`: a
/// doughnut's "5.25%" in its hole) come in as text boxes over the chart,
/// placed by their shares of its frame and styled as the drawing says,
/// as PowerPoint and Impress draw them; a save keeps them (as slide text
/// boxes), once.
#[test]
fn a_charts_own_labels_are_drawn_over_it() {
    let dir = tempfile::tempdir().unwrap();
    let out_path = deck_with_chart_label(dir.path(), r#"<a:p><a:pPr algn="ctr"/><a:r><a:rPr lang="en-CA" sz="2400" b="1"/><a:t>5.25%</a:t></a:r></a:p>"#);
    let back = decks_core::read_deck(out_path.to_str().unwrap()).unwrap();
    let labels: Vec<(String, f64, f64, f64, f64, bool)> = back.slides[0]
        .objects
        .iter()
        .filter_map(|o| match o {
            SlideObject::TextBox { text, x, y, w, h, runs, .. } => Some((text.clone(), *x, *y, *w, *h, runs.iter().all(|r| r.style.bold))),
            _ => None,
        })
        .collect();
    assert_eq!(labels.len(), 1, "{labels:?}");
    let (text, x, y, w, h, bold) = &labels[0];
    assert_eq!(text, "5.25%");
    assert!(*bold);
    // The chart is 400 x 250 at (100, 50).
    for (got, want) in [(x, 200.0), (y, 150.0), (w, 200.0), (h, 50.0)] {
        assert!((got - want).abs() < 0.5, "{labels:?}");
    }
    // Saved again, the label is a slide text box, once.
    let again = dir.path().join("again.pptx");
    decks_core::write_deck(again.to_str().unwrap(), &back).unwrap();
    let twice = decks_core::read_deck(again.to_str().unwrap()).unwrap();
    assert_eq!(twice.slides[0].objects.iter().filter(|o| matches!(o, SlideObject::TextBox { text, .. } if text == "5.25%")).count(), 1);
}

/// A chart label's line breaks are sized as a slide text box's are, by the
/// file and not by the text before them, and the save, which writes the
/// label as a text box, states those sizes (#1399).
#[test]
fn a_chart_labels_breaks_keep_their_sizes() {
    let run = |t: &str| format!(r#"<a:r><a:rPr sz="2000" b="1"/><a:t>{t}</a:t></a:r>"#);
    let br = |sz: u32| format!(r#"<a:br><a:rPr sz="{sz}"/></a:br>"#);
    let label = |paras: &str| -> Vec<(String, f64, bool)> {
        let dir = tempfile::tempdir().unwrap();
        let runs = |path: &std::path::Path| -> Vec<(String, f64, bool)> {
            let d = decks_core::read_deck(path.to_str().unwrap()).unwrap();
            let runs = d.slides[0].objects.iter().find_map(|o| match o {
                SlideObject::TextBox { text, runs, .. } => {
                    assert_eq!(&runs.iter().map(|r| r.text.as_str()).collect::<String>(), text, "the runs are the text");
                    Some(runs)
                }
                _ => None,
            });
            // A size left out is DrawingML's 18 pt.
            runs.unwrap().iter().map(|r| (r.text.clone(), r.style.size_pt().unwrap_or(18.0), r.style.bold)).collect()
        };
        let path = deck_with_chart_label(dir.path(), paras);
        let read = runs(&path);
        let again = dir.path().join("again.pptx");
        decks_core::write_deck(again.to_str().unwrap(), &decks_core::read_deck(path.to_str().unwrap()).unwrap()).unwrap();
        let sizes = |runs: &[(String, f64, bool)]| -> Vec<(char, f64)> { runs.iter().flat_map(|(t, pt, _)| t.chars().filter(|c| *c != '\n').map(|c| (c, *pt))).collect() };
        assert_eq!(sizes(&runs(&again)), sizes(&read), "after a save");
        read
    };
    let lb = decks_core::engine::LINE_BREAK;
    let (t, s) = (run("T"), run("S"));
    // The first break ends T's line and stays on its run.
    assert_eq!(
        label(&format!("<a:p>{t}<a:br/>{}<a:br/>{s}</a:p>", br(800))),
        [(format!("T{lb}"), 20.0, true), (lb.to_string(), 8.0, true), (lb.to_string(), 18.0, true), ("S".into(), 20.0, true)]
    );
    // One that ends its paragraph is sized by the end mark.
    assert_eq!(
        label(&format!(r#"<a:p>{t}{}<a:endParaRPr sz="1200"/></a:p><a:p>{s}</a:p>"#, br(4000))),
        [("T".to_string(), 20.0, true), (format!("{lb}\n"), 12.0, true), ("S".into(), 20.0, true)]
    );
    // One that opens a paragraph is its own size, and otherwise looks like
    // the text it breaks.
    assert_eq!(label(&format!("<a:p>{}{s}</a:p>", br(4000))), [(lb.to_string(), 40.0, true), ("S".into(), 20.0, true)]);
    let plain = r#"<a:r><a:rPr sz="2000"/><a:t>P</a:t></a:r>"#;
    assert_eq!(
        label(&format!("<a:p>{plain}</a:p><a:p>{}{s}</a:p>", br(4000))),
        [("P\n".to_string(), 20.0, false), (lb.to_string(), 40.0, true), ("S".into(), 20.0, true)]
    );
}
