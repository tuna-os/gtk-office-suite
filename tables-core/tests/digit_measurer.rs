//! A workbook whose default font the reader has no advance for is measured
//! by the app's font system, as LibreOffice measures it in the face it
//! falls back to (#1333). Its own test binary: the measurer is process-wide.

use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;

const WORKBOOK: &str = "<workbook xmlns:r=\"r\"><sheets>\
    <sheet name=\"Sheet1\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>";

const WORKBOOK_RELS: &str = "<Relationships><Relationship Id=\"rId1\" \
    Target=\"worksheets/sheet1.xml\"/></Relationships>";

const SHEET: &str = "<worksheet><cols><col min=\"1\" max=\"1\" width=\"8.77734375\" customWidth=\"1\"/>\
    <col min=\"2\" max=\"2\" width=\"119\" customWidth=\"1\"/></cols>\
    <sheetData><row r=\"1\"><c r=\"B1\" t=\"inlineStr\"><is><t>x</t></is></c></row></sheetData></worksheet>";

fn styles(family: &str, size: f64) -> String {
    format!("<styleSheet><fonts count=\"1\"><font><sz val=\"{size}\"/><name val=\"{family}\"/></font></fonts></styleSheet>")
}

fn workbook(family: &str, size: f64) -> tempfile::NamedTempFile {
    let mut file = tempfile::Builder::new().suffix(".xlsx").tempfile().unwrap();
    let mut buffer = Vec::new();
    {
        let mut zip = zip::ZipWriter::new(Cursor::new(&mut buffer));
        for (name, content) in [
            ("xl/workbook.xml", WORKBOOK.to_string()),
            ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS.to_string()),
            ("xl/worksheets/sheet1.xml", SHEET.to_string()),
            ("xl/styles.xml", styles(family, size)),
        ] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    file.write_all(&buffer).unwrap();
    file
}

fn widths(family: &str, size: f64) -> (f64, f64) {
    let file = workbook(family, size);
    let props = tables_core::io::read_sheet_props_from_xlsx(file.path().to_str().unwrap(), &["Sheet1".to_string()]);
    let w = &props["Sheet1"].col_widths;
    (w[&0], w[&1])
}

/// Noto Sans's "0" at 11 pt, the face LibreOffice draws Futura Bk BT in
/// when it has neither: 1172/2048 em.
fn noto_sans(family: &str, size: f64) -> Option<f64> {
    (family == "Futura Bk BT").then_some(size * 20.0 * 1172.0 / 2048.0)
}

#[test]
fn an_unknown_default_font_is_measured_by_the_app() {
    // Before a measurer is set, an unknown font counts as Calibri 11.
    assert_eq!(widths("Futura Bk BT", 11.0), (65.0, 881.0));
    tables_core::io::set_digit_width_measurer(noto_sans);
    // As the render lab's LibreOffice prints the OBR's forecast evaluation
    // contents sheet: column B 1000 px, centring its heading 500 px in.
    assert_eq!(widths("Futura Bk BT", 11.0), (74.0, 1000.0));
    // A font the reader knows keeps its own advance; one the measurer
    // can't measure counts as Calibri 11.
    assert_eq!(widths("Calibri", 11.0), (65.0, 881.0));
    assert_eq!(widths("Nobody Has This", 11.0), (65.0, 881.0));
}
