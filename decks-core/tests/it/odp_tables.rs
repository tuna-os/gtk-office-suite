// odp_tables.rs — a table on an .odp slide is read, and saved with its look.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// The .odp reader passed over `table:table`, so a table on an Impress slide
// was missing from the screen, and gone from the file after a save.

use decks_core::engine::shape::Color;
use decks_core::engine::table::{CellEdge, TableCell, TableData};
use decks_core::engine::{Anchor, Bullet, Deck, ParaAlign, ParaStyle, SlideObject};
use suite_common_core::document::{Run, RunStyle};

/// A package of one slide, `page` on a 960x540pt page, with `styles` in
/// office:styles and `auto` in content.xml's automatic styles.
fn odp(styles: &str, auto: &str, page: &str) -> Deck {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.odp");
    let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let opt = zip::write::SimpleFileOptions::default();
    let mut part = |name: &str, body: String| {
        z.start_file(name, opt).unwrap();
        std::io::Write::write_all(&mut z, body.as_bytes()).unwrap();
    };
    part("mimetype", "application/vnd.oasis.opendocument.presentation".into());
    part("styles.xml", format!("<office:document-styles><office:styles>{styles}</office:styles></office:document-styles>"));
    part(
        "content.xml",
        format!(
            "<office:document-content><office:automatic-styles>{auto}</office:automatic-styles><office:body><office:presentation>\
             <draw:page draw:name=\"A\">{page}</draw:page></office:presentation></office:body></office:document-content>"
        ),
    );
    z.finish().unwrap();
    decks_core::odp::read(path.to_str().unwrap()).unwrap()
}

fn framed(table: &str) -> String {
    format!("<draw:frame svg:x=\"10pt\" svg:y=\"20pt\" svg:width=\"300pt\" svg:height=\"90pt\">{table}</draw:frame>")
}

fn table_of(d: &Deck) -> &TableData {
    match d.slides[0].objects.as_slice() {
        [SlideObject::Table { table, .. }] => table,
        other => panic!("one table: {other:?}"),
    }
}

fn texts(t: &TableData) -> Vec<Vec<String>> {
    t.rows.iter().map(|r| r.iter().map(TableCell::text).collect()).collect()
}

fn round_trip(d: &Deck) -> Deck {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.odp");
    decks_core::odp::write(d, path.to_str().unwrap()).unwrap();
    decks_core::odp::read(path.to_str().unwrap()).unwrap()
}

fn deck_with(table: TableData, h: f64) -> Deck {
    let mut d = Deck::new();
    d.slides[0].objects = vec![SlideObject::Table { x: 100.0, y: 100.0, w: 300.0, h, rotation: 0.0, table }];
    d
}

/// What Impress writes for a table from a .pptx: the look in the cells' own
/// styles, the row naming the common one, and a preview picture beside the
/// table that is not a second object.
#[test]
fn a_table_impress_wrote_is_read_with_its_look() {
    let auto = "<style:style style:name=\"co1\" style:family=\"table-column\"><style:table-column-properties style:column-width=\"200pt\"/></style:style>\
        <style:style style:name=\"co2\" style:family=\"table-column\"><style:table-column-properties style:column-width=\"100pt\"/></style:style>\
        <style:style style:name=\"ro1\" style:family=\"table-row\"><style:table-row-properties style:row-height=\"30pt\"/></style:style>\
        <style:style style:name=\"ro2\" style:family=\"table-row\"><style:table-row-properties style:row-height=\"60pt\"/></style:style>\
        <style:style style:name=\"ce1\" style:family=\"table-cell\"><loext:graphic-properties draw:fill=\"solid\" draw:fill-color=\"#4f81bd\" \
        draw:textarea-vertical-align=\"middle\" fo:padding-left=\"5pt\" fo:padding-top=\"2pt\" fo:padding-right=\"6pt\" fo:padding-bottom=\"3pt\"/>\
        <style:paragraph-properties fo:border=\"0.48pt solid #ffffff\"/></style:style>\
        <style:style style:name=\"ce2\" style:family=\"table-cell\"><loext:graphic-properties draw:fill=\"none\"/></style:style>\
        <style:style style:name=\"P1\" style:family=\"paragraph\"><style:paragraph-properties fo:text-align=\"end\"/></style:style>\
        <style:style style:name=\"T1\" style:family=\"text\"><style:text-properties fo:color=\"#ffffff\" fo:font-size=\"18pt\"/></style:style>";
    let page = framed(
        "<table:table><table:table-column table:style-name=\"co1\"/><table:table-column table:style-name=\"co2\"/>\
         <table:table-row table:style-name=\"ro1\" table:default-cell-style-name=\"ce1\">\
         <table:table-cell><text:p text:style-name=\"P1\"><text:span text:style-name=\"T1\">Head</text:span></text:p></table:table-cell>\
         <table:table-cell table:style-name=\"ce2\"><text:p>a</text:p><text:p>b</text:p></table:table-cell></table:table-row>\
         <table:table-row table:style-name=\"ro2\"><table:table-cell table:number-columns-spanned=\"2\"><text:p>wide</text:p></table:table-cell>\
         <table:covered-table-cell/></table:table-row></table:table><draw:image xlink:href=\"Pictures/TablePreview1.svm\"/>",
    );
    let d = odp("", auto, &page);
    let t = table_of(&d);
    assert_eq!(texts(t), [["Head", "a\nb"], ["wide", ""]]);
    assert!((t.col_widths[0] / t.col_widths[1] - 2.0).abs() < 1e-9, "{:?}", t.col_widths);
    assert!((t.row_heights[1] / t.row_heights[0] - 2.0).abs() < 1e-9, "{:?}", t.row_heights);
    assert_eq!(t.rows[1][0].span(), (2, 1));
    assert!(t.rows[1][1].covered);

    let head = &t.rows[0][0];
    assert_eq!(head.fill, Some(Color(0x4f, 0x81, 0xbd)));
    assert_eq!(head.anchor, Anchor::Middle);
    assert_eq!(head.margins, Some((5.0, 2.0, 6.0, 3.0)));
    assert_eq!(head.paras[0].align, ParaAlign::Right);
    assert_eq!(head.runs[0].style.color.as_deref(), Some("ffffff"));
    // Impress draws a cell's border 1.76 times the width it states.
    let edge = head.edges[0].expect("an edge");
    assert_eq!(edge.color, Some(Color(255, 255, 255)));
    assert!((edge.width_pt - 0.48 * 2540.0 / 1440.0 * 0.75).abs() < 1e-9, "{edge:?}");
    // The cell's own style wins over its row's; nothing paints the default
    // table style's blue under either.
    assert_eq!(t.cell_paint(0, 1).fill, None);
    assert_eq!(t.rows[0][1].edges, [None; 4]);
    assert!(t.rules().is_none());
}

/// A table drawn in Impress takes its look from a template: a cell style per
/// part of the table, with parents.
#[test]
fn a_templates_parts_style_the_cells_under_their_own_styles() {
    let cell = |name: &str, parent: &str, fill: &str, text: &str| {
        format!(
            "<style:style style:name=\"{name}\" style:family=\"table-cell\" style:parent-style-name=\"{parent}\">\
             <loext:graphic-properties {fill}/><style:text-properties {text}/></style:style>"
        )
    };
    let styles = cell("base", "", "draw:fill=\"solid\" draw:fill-color=\"#eeeeee\"", "fo:color=\"#111111\"")
        + &cell("head", "base", "draw:fill-color=\"#0000ff\"", "fo:font-weight=\"bold\"")
        + &cell("odd", "base", "draw:fill-color=\"#00ff00\"", "")
        + "<table:table-template table:name=\"t\"><table:first-row table:style-name=\"head\"/>\
           <table:odd-rows table:style-name=\"odd\"/><table:body table:style-name=\"base\"/></table:table-template>";
    let auto = cell("own", "", "draw:fill-color=\"#ffff00\"", "")
        + "<style:style style:name=\"N\" style:family=\"text\"><style:text-properties fo:font-weight=\"normal\"/></style:style>";
    let row = |r: &str, style: &str| {
        format!("<table:table-row><table:table-cell><text:p>{r}<text:span text:style-name=\"N\">n</text:span>x</text:p></table:table-cell><table:table-cell{style}><text:p>y</text:p></table:table-cell></table:table-row>")
    };
    let page = framed(&format!(
        "<table:table table:template-name=\"t\" table:use-first-row-styles=\"true\" table:use-banding-rows-styles=\"true\">\
         <table:table-column table:number-columns-repeated=\"2\"/>{}{}{}</table:table>",
        row("a", ""),
        row("b", " table:style-name=\"own\""),
        row("c", "")
    ));
    let d = odp(&styles, &auto, &page);
    let t = table_of(&d);
    let fills: Vec<Option<String>> = t.rows.iter().map(|r| r[0].fill.map(|c| c.to_hex().to_lowercase())).collect();
    assert_eq!(fills, [Some("0000ff".into()), Some("00ff00".into()), Some("eeeeee".into())]);
    // Its own colour, over the template's solid fill.
    assert_eq!(t.rows[1][1].fill, Some(Color(255, 255, 0)));
    // The header is bold but for the span that says it isn't.
    let bold: Vec<(&str, bool)> = t.rows[0][0].runs.iter().map(|r| (r.text.as_str(), r.style.bold)).collect();
    assert_eq!(bold, [("a", true), ("n", false), ("x", true)]);
    assert!(t.rows.iter().flatten().flat_map(|c| &c.runs).all(|r| r.style.color.as_deref() == Some("111111")));
    assert!(!t.rows[1][0].runs[0].style.bold);
}

/// Blank lines keep their place, and their paragraphs' styles with them.
#[test]
fn blank_paragraphs_in_a_cell_are_kept() {
    let d = odp(
        "",
        "<style:style style:name=\"P1\" style:family=\"paragraph\"><style:paragraph-properties fo:text-align=\"center\"/></style:style>",
        &framed("<table:table><table:table-column/><table:table-row><table:table-cell><text:p/><text:p/><text:p text:style-name=\"P1\">x</text:p><text:p/></table:table-cell></table:table-row></table:table>"),
    );
    let cell = &table_of(&d).rows[0][0];
    assert_eq!(cell.text(), "\n\nx\n");
    assert_eq!(cell.paras.iter().map(|p| p.align).collect::<Vec<_>>(), [ParaAlign::Left, ParaAlign::Left, ParaAlign::Center, ParaAlign::Left]);
}

/// Repeat counts, ragged rows and a table in a cell: a whole grid, its text
/// all there, and no more cells than a slide could show.
#[test]
fn odd_grids_are_read_whole_and_bounded() {
    let many = "4000000000";
    let long = "z".repeat(5_000);
    let d = odp(
        "",
        "",
        &(framed(&format!(
            "<table:table><table:table-column table:number-columns-repeated=\"{many}\"/>\
             <table:table-row table:number-rows-repeated=\"{many}\"><table:table-cell table:number-columns-repeated=\"{many}\" \
             table:number-columns-spanned=\"{many}\"><text:p>{long}</text:p></table:table-cell></table:table-row></table:table>"
        )) + &framed(
            "<table:table><table:table-header-rows><table:table-row><table:table-cell><text:p>a</text:p></table:table-cell></table:table-row></table:table-header-rows>\
             <table:table-row><table:table-cell><text:p>b</text:p><table:table><table:table-column/><table:table-row><table:table-cell><text:p>in</text:p></table:table-cell></table:table-row></table:table></table:table-cell>\
             <table:table-cell><text:p>c</text:p></table:table-cell></table:table-row></table:table>",
        ) + &framed("<table:table><table:table-column/></table:table>")
            + &framed("<table:table/>")),
    );
    let tables: Vec<&TableData> = d.slides[0].objects.iter().filter_map(|o| match o { SlideObject::Table { table, .. } => Some(table), _ => None }).collect();
    let [big, small] = tables.as_slice() else { panic!("two tables, not {}", tables.len()) };
    assert!(big.rows.len() * big.col_widths.len() <= 20_000);
    assert!(big.rows.iter().flatten().map(|c| c.text().len()).sum::<usize>() <= 2 << 20);
    assert_eq!(texts(small), [["a", ""], ["b\nin", "c"]]);
    for t in tables {
        assert_eq!(t.row_heights.len(), t.rows.len());
        assert!(t.rows.iter().all(|r| r.len() == t.col_widths.len()));
    }
}

/// Notes hold no slide objects, whatever is in them.
#[test]
fn a_table_in_the_notes_is_not_on_the_slide() {
    let d = odp("", "", &format!("<presentation:notes>{}</presentation:notes>", framed("<table:table><table:table-column/><table:table-row><table:table-cell><text:p>n</text:p></table:table-cell></table:table-row></table:table>")));
    assert!(d.slides[0].objects.is_empty());
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.01
}

/// A save keeps what each cell looks like: sizes, fills, edges, margins,
/// anchor, paragraph styles and spans; and saving again changes nothing.
#[test]
fn a_tables_look_survives_an_odp_save() {
    let red = Some(CellEdge { color: Some(Color(255, 0, 0)), width_pt: 2.0 });
    let styled = TableCell {
        runs: vec![Run { text: "Head\npoint".into(), style: RunStyle { bold: true, ..Default::default() } }],
        fill: Some(Color(1, 2, 3)),
        margins: Some((12.0, 3.0, 4.0, 5.0)),
        anchor: Anchor::Bottom,
        edges: [red, None, None, red],
        paras: vec![
            ParaStyle { align: ParaAlign::Center, ..Default::default() },
            ParaStyle { bullet: Bullet::Char("•".into()), margin_left: 20.0, indent: -20.0, ..Default::default() },
        ],
        ..Default::default()
    };
    let table = TableData {
        col_widths: vec![200.0, 100.0],
        row_heights: vec![30.0, 60.0],
        rows: vec![vec![styled.clone(), TableCell::default()], vec![TableCell { col_span: 2, ..Default::default() }, TableCell { covered: true, ..Default::default() }]],
        style_id: Some("{2D5ABB26-0587-4C30-8999-92F81FD0307C}".into()),
        first_row: true,
        ..Default::default()
    };
    // On our own page and on a wide one, whose points are another size.
    for page in [None, Some((12_192_000.0, 6_858_000.0))] {
        let mut d = deck_with(table.clone(), 90.0);
        d.page_size = page;
        let once = round_trip(&d);
        let t = table_of(&once);
        let cell = &t.rows[0][0];
        assert_eq!(cell.text(), styled.text());
        // The document's font and size, which the file repeats on each cell
        // for Impress, are not statements of the cell's.
        assert!(cell.runs.iter().all(|r| r.style.font_family.is_none() && r.style.size_pt().is_none()), "{:?}", cell.runs);
        assert!(cell.runs.iter().all(|r| r.style.bold));
        assert_eq!((cell.fill, cell.anchor), (styled.fill, styled.anchor));
        let (l, top, r, b) = cell.margins.unwrap();
        assert!(close(l, 12.0) && close(top, 3.0) && close(r, 4.0) && close(b, 5.0), "{:?}", cell.margins);
        let widths: Vec<_> = cell.edges.iter().map(|e| e.map(|e| (e.color, (e.width_pt * 100.0).round() / 100.0))).collect();
        assert_eq!(widths, [Some((Some(Color(255, 0, 0)), 2.0)), None, None, Some((Some(Color(255, 0, 0)), 2.0))], "{page:?}");
        assert_eq!(cell.paras[0].align, ParaAlign::Center);
        assert_eq!(cell.paras[1].bullet, Bullet::Char("•".into()));
        assert!(close(cell.paras[1].margin_left, 20.0));
        assert_eq!((t.rows[1][0].span(), t.rows[1][1].covered), ((2, 1), true));
        assert!(close(t.col_widths[0] / t.col_widths[1], 2.0) && close(t.row_heights[1] / t.row_heights[0], 2.0));
        assert!(t.first_row);

        let twice = round_trip(&once);
        let (SlideObject::Table { x, y, w, h, .. }, SlideObject::Table { x: x2, y: y2, w: w2, h: h2, .. }) = (&once.slides[0].objects[0], &twice.slides[0].objects[0]) else { panic!() };
        assert!(close(*x, *x2) && close(*y, *y2) && close(*w, *w2) && close(*h, *h2));
        assert_eq!(texts(table_of(&twice)), texts(t));
        assert_eq!(table_of(&twice).rows[0][0].fill, cell.fill);
    }
}

/// ODF has no "Medium Style 2": a save writes what that style paints, so
/// the table keeps its blue header, white bands and rules.
#[test]
fn a_built_in_styles_look_is_written_into_the_cells() {
    let cell = |t: &str| TableCell { runs: vec![Run::plain(t)], ..Default::default() };
    let accent = Color(0x4f, 0x81, 0xbd);
    let table = TableData {
        col_widths: vec![1.0, 1.0],
        row_heights: vec![0.3; 3],
        rows: (0..3).map(|r| (0..2).map(|c| cell(&format!("{r}{c}"))).collect()).collect(),
        first_row: true,
        band_row: true,
        accent: Some(accent),
        ..Default::default()
    };
    let paints: Vec<_> = (0..3).map(|r| table.cell_paint(r, 0).fill).collect();
    let back = round_trip(&deck_with(table, 135.0));
    let t = table_of(&back);
    assert_eq!((0..3).map(|r| t.cell_paint(r, 0).fill).collect::<Vec<_>>(), paints);
    assert_eq!(t.rows[0][0].runs[0].style.color.as_deref(), Some("ffffff"));
    assert_eq!(t.rows[1][0].runs[0].style.color, None);
    // White rules between the cells, none around them.
    let lines: Vec<bool> = t.rows[0][0].edges.iter().map(Option::is_some).collect();
    assert_eq!(lines, [false, true, false, true]);
    assert!(t.rows[0][0].edges[1].is_some_and(|e| e.color == Some(Color(255, 255, 255))));
}

/// Impress stretches a table's rows to its frame; Decks and PowerPoint don't.
/// The frame is written as tall as the rows that are drawn.
#[test]
fn a_frame_taller_than_its_rows_is_written_as_tall_as_they_are() {
    let table = TableData { col_widths: vec![300.0], row_heights: vec![40.0, 20.0], rows: vec![vec![TableCell::default()]; 2], ..Default::default() };
    let back = round_trip(&deck_with(table, 200.0));
    let SlideObject::Table { h, table, .. } = &back.slides[0].objects[0] else { panic!() };
    assert!(close(*h, 60.0), "{h}");
    let rows = table.laid_out_rows(300.0, *h, |_, _, _| None);
    assert!(close(rows[0], 40.0) && close(rows[1], 20.0), "{rows:?}");
}
