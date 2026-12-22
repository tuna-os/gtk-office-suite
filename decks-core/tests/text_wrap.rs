// text_wrap.rs — a box that does not wrap, or whose text is turned on
// its side (`a:bodyPr vert`), is kept so.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// The children's survey deck labels its chart with text boxes that do not
// wrap (`a:bodyPr wrap="none"`), each about as wide as its label. Decks
// wrapped them at the box's width, so a label a hair wider than its box
// broke onto two lines where Impress keeps it on one.

use decks_core::engine::{read_pptx, write_pptx, Deck, SlideObject, TextBody, TextDirection};
use suite_common_core::document::Run;

fn round_trip(body: TextBody) -> TextBody {
    let mut d = Deck::new();
    d.slides[0].objects = vec![SlideObject::TextBox {
        text: "NATURAL ENVIRONMENT".into(),
        x: 50.0,
        y: 50.0,
        w: 100.0,
        h: 20.0,
        rotation: 0.0,
        runs: vec![Run::plain("NATURAL ENVIRONMENT")],
        body,
    }];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w.pptx");
    write_pptx(path.to_str().unwrap(), &d).unwrap();
    let back = read_pptx(path.to_str().unwrap()).unwrap();
    back.slides[0]
        .objects
        .iter()
        .find_map(|o| match o {
            SlideObject::TextBox { body, .. } => Some(body.clone()),
            _ => None,
        })
        .expect("the box comes back")
}

#[test]
fn a_box_that_does_not_wrap_survives_a_pptx_save() {
    assert!(round_trip(TextBody { no_wrap: true, ..Default::default() }).no_wrap);
}

#[test]
fn a_box_wraps_unless_it_says_otherwise() {
    assert!(!round_trip(TextBody::default()).no_wrap);
}

#[test]
fn a_box_with_turned_text_survives_a_pptx_save() {
    for vert in [TextDirection::Horz, TextDirection::Vert, TextDirection::Vert270] {
        assert_eq!(round_trip(TextBody { vert, ..Default::default() }).vert, vert);
    }
}
