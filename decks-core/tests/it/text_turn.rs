// text_turn.rs — text set on its side is kept.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// The CCRM deck turns its column headings a quarter turn (`a:xfrm rot`)
// and their text a quarter back (`a:bodyPr vert="vert270"`), so they read
// level. Decks ignored `vert` and drew each heading on its side, wrapped
// down a column as narrow as the box was tall.

use decks_core::engine::{read_pptx, write_pptx, Deck, Insets, SlideObject, TextBody, Turn};
use suite_common_core::document::Run;

fn saved(turn: Option<Turn>) -> Option<Turn> {
    let mut d = Deck::new();
    d.slides[0].objects = vec![SlideObject::TextBox {
        text: "CCRM Business Capabilities".into(),
        x: 50.0,
        y: 50.0,
        w: 60.0,
        h: 350.0,
        rotation: 90.0,
        runs: vec![Run::plain("CCRM Business Capabilities")],
        body: TextBody { turn, ..Default::default() },
    }];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.pptx");
    write_pptx(path.to_str().unwrap(), &d).unwrap();
    let back = read_pptx(path.to_str().unwrap()).unwrap();
    back.slides[0]
        .objects
        .iter()
        .find_map(|o| match o {
            SlideObject::TextBox { body, .. } => Some(body.turn),
            _ => None,
        })
        .expect("the box is kept")
}

#[test]
fn a_boxs_turned_text_survives_a_pptx_save() {
    assert_eq!(saved(Some(Turn::Anticlockwise)), Some(Turn::Anticlockwise));
    assert_eq!(saved(Some(Turn::Clockwise)), Some(Turn::Clockwise));
    assert_eq!(saved(None), None);
}

#[test]
fn a_turn_is_read_from_drawingml() {
    assert_eq!(Turn::from_drawingml("vert270"), Some(Some(Turn::Anticlockwise)));
    assert_eq!(Turn::from_drawingml("vert"), Some(Some(Turn::Clockwise)));
    assert_eq!(Turn::from_drawingml("horz"), Some(None));
    // East Asian vertical text is not drawn, so it is not read.
    assert_eq!(Turn::from_drawingml("eaVert"), None);
}

/// Each inset stays on its side of the box: turned clockwise, the lines'
/// top is the box's right.
#[test]
fn a_turn_keeps_each_inset_on_its_side() {
    let i = Insets { left: 1.0, top: 2.0, right: 3.0, bottom: 4.0 };
    assert_eq!(Turn::Clockwise.insets(i), Insets { left: 2.0, top: 3.0, right: 4.0, bottom: 1.0 });
    assert_eq!(Turn::Anticlockwise.insets(i), Insets { left: 4.0, top: 1.0, right: 2.0, bottom: 3.0 });
}
