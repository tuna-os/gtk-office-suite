// run_highlight.rs — a run's highlight colour survives a pptx save, in a
// text box and in a table cell.
// SPDX-License-Identifier: GPL-3.0-or-later

use decks_core::engine::table::{TableCell, TableData};
use decks_core::engine::{read_pptx, write_pptx, Deck, SlideObject};
use suite_common_core::document::{Run, RunStyle};

#[test]
fn a_highlight_survives_a_pptx_save() {
    let mut d = Deck::new();
    let marked = RunStyle { highlight: true, highlight_color: Some("b2e0f1".into()), color: Some("000000".into()), ..Default::default() };
    d.slides[0].objects = vec![SlideObject::TextBox {
        text: "one two three".into(),
        x: 100.0,
        y: 100.0,
        w: 400.0,
        h: 100.0,
        rotation: 0.0,
        runs: vec![Run::plain("one "), Run { text: "two".into(), style: marked }, Run::plain(" three")],
        body: Default::default(),
    }];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("highlight.pptx");
    write_pptx(path.to_str().unwrap(), &d).unwrap();
    let back = read_pptx(path.to_str().unwrap()).unwrap();
    let runs = back.slides[0]
        .objects
        .iter()
        .find_map(|o| match o {
            SlideObject::TextBox { runs, .. } => Some(runs.clone()),
            _ => None,
        })
        .expect("the text box");
    let looks: Vec<_> = runs.iter().map(|r| (r.text.as_str(), r.style.highlight_color.as_deref())).collect();
    assert_eq!(looks, [("one ", None), ("two", Some("b2e0f1")), (" three", None)]);
}

#[test]
fn a_table_cells_highlight_is_read_from_its_own_run_only() {
    let marked = RunStyle { highlight: true, highlight_color: Some("b2e0f1".into()), ..Default::default() };
    let cell = TableCell { runs: vec![Run::plain("one "), Run { text: "two".into(), style: marked }, Run::plain(" three")], ..Default::default() };
    let table = TableData { col_widths: vec![300.0], row_heights: vec![100.0], rows: vec![vec![cell]], ..Default::default() };
    let mut d = Deck::new();
    d.slides[0].objects = vec![SlideObject::Table { x: 100.0, y: 100.0, w: 300.0, h: 100.0, rotation: 0.0, table }];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cell.pptx");
    // Saved and reopened twice: what is read back is written again.
    for _ in 0..2 {
        write_pptx(path.to_str().unwrap(), &d).unwrap();
        d = read_pptx(path.to_str().unwrap()).unwrap();
        let runs = d.slides[0]
            .objects
            .iter()
            .find_map(|o| match o {
                SlideObject::Table { table, .. } => Some(table.rows[0][0].runs.clone()),
                _ => None,
            })
            .expect("the table");
        let looks: Vec<_> = runs.iter().map(|r| (r.text.as_str(), r.style.highlight, r.style.highlight_color.as_deref())).collect();
        assert_eq!(looks, [("one ", false, None), ("two", true, Some("b2e0f1")), (" three", false, None)]);
    }
}
