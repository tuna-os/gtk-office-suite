// run_highlight.rs — a run's highlight colour survives a pptx save.
// SPDX-License-Identifier: GPL-3.0-or-later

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
