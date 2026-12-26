//! The Planning Inspectorate hyperlink reduction (#1328): a long underlined
//! link in B11, wider than column B, with empty cells to its right. Pins the
//! reader and `Sheet::overflow_span` so the text spills instead of clipping.
//! The checked-in xlsx is the original, longer-link reduction (widths 24/18,
//! labels in A1/A4/A7/A10). It no longer mirrors the render-lab fixture
//! `tables/hyperlink-overflow-unheaded`.

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/hyperlink-overflow.xlsx"
);

#[test]
fn the_link_in_b11_spills_over_the_empty_cells_after_it() {
    let (_engine, sheets) =
        tables_core::io::load_xlsx_workbook(FIXTURE).expect("the fixture opens");
    let s = &sheets[0];
    assert!(
        s.cols >= tables_core::sheet::DEFAULT_COLS,
        "cols = {}",
        s.cols
    );
    assert!(s.links.contains_key(&(10, 1)), "links: {:?}", s.links);
    assert!(s.cell(10, 1).starts_with("https://www.gov.uk/"));
    assert_eq!(s.resolved_h_align(10, 1), tables_core::style::HAlign::Left);
    assert!(!s.styles[10][1].wrap);
    assert!(s.merge_covering(10, 1).is_none());
    assert_eq!(s.overflow_span(10, 1, 20), 20);
}
