// run_letter_spacing.rs — a run's character spacing survives a pptx save.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// DrawingML's `spc` puts extra room after each character, in hundredths of
// a point. Decks ignored it, so a title set 0.75 pt apart in PowerPoint was
// drawn tight and narrow (#1404).

use decks_core::engine::{read_pptx, write_pptx, Deck, SlideObject};
use suite_common_core::document::{Run, RunStyle};

#[test]
fn character_spacing_survives_a_pptx_save() {
    let mut d = Deck::new();
    let wide = RunStyle { letter_spacing_cpt: Some(75), ..Default::default() };
    let tight = RunStyle { letter_spacing_cpt: Some(-50), ..Default::default() };
    d.slides[0].objects = vec![SlideObject::TextBox {
        text: "Wide tight plain".into(),
        x: 100.0,
        y: 100.0,
        w: 400.0,
        h: 100.0,
        rotation: 0.0,
        runs: vec![
            Run { text: "Wide ".into(), style: wide },
            Run { text: "tight ".into(), style: tight },
            Run { text: "plain".into(), style: RunStyle::default() },
        ],
        body: Default::default(),
    }];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("spacing.pptx");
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
    let looks: Vec<(String, Option<i32>)> = runs.iter().map(|r| (r.text.clone(), r.style.letter_spacing_cpt)).collect();
    assert_eq!(looks, [("Wide ".into(), Some(75)), ("tight ".into(), Some(-50)), ("plain".into(), None)], "{looks:?}");
}
