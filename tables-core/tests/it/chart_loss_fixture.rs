//! A checked-in workbook with a chart Tables cannot hold (#1658): the
//! reader keeps the bar chart beside it, and a save is gated on the stock
//! chart it would drop. `fixtures/stock-chart.xlsx` is written by
//! `scripts/gen_stock_chart_fixture.py` (openpyxl), a real package Excel and Calc
//! open, unlike the hand-built parts the unit tests assemble.

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/stock-chart.xlsx");

#[test]
fn the_bar_chart_is_read_and_the_stock_chart_is_reported() {
    let (_engine, sheets) = tables_core::io::load_xlsx_workbook(FIXTURE).expect("the fixture opens");
    let prices = sheets.iter().find(|s| s.name == "Prices").expect("the Prices sheet");
    assert_eq!(prices.charts.len(), 1, "only the bar chart is held: {:?}", prices.charts);
    let bar = &prices.charts[0];
    assert_eq!(bar.title, "Close");
    assert_eq!(bar.series.len(), 1);
    assert_eq!(bar.series[0].val, (1, 4, 3), "Close, E2:E4");
    assert_eq!(bar.series[0].cat, (1, 0, 3), "Day, A2:A4");
}

#[test]
fn saving_it_asks_first_and_cancel_authorizes_nothing() {
    let (_engine, sheets) = tables_core::io::load_xlsx_workbook(FIXTURE).expect("the fixture opens");
    let report = tables_core::io::loss::content_a_save_drops(Some(FIXTURE), &sheets);
    assert!(report.requires_confirmation(), "dropping the stock chart must ask: {:?}", report.features);
    let hit = report.features.iter().find(|f| f.id == "unsupported-charts").expect("the unsupported-charts entry");
    assert!(hit.detail.contains("stockChart"), "the loss names the chart kind: {}", hit.detail);
    assert!(!hit.location.is_empty(), "the loss names where it is");
    assert!(report.validate_save(false).is_err(), "Cancel blocks the save");
    assert!(report.validate_save(true).is_ok(), "Save Anyway authorizes it");
}
