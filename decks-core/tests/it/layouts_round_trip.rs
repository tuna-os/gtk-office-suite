// layouts_round_trip.rs — a master's layouts, each slide's layout and the
// placeholders its text boxes fill come back from pptx and odp as they were
// saved, including a layout applied in the editor and the empty
// placeholder it added. soffice_oracle.rs checks what LibreOffice keeps.
// SPDX-License-Identifier: GPL-3.0-or-later

use decks_core::engine::{Deck, SlideObject};
use decks_core::layouts::role_of;
use decks_core::DecksController;

/// A Paper-theme deck whose second slide has been put on Two Content.
pub fn deck() -> Deck {
    let (slides, masters) = decks_core::templates::deck(decks_core::templates::templates().iter().position(|t| t.name == "Paper").unwrap()).unwrap();
    let c = DecksController::new(slides, masters);
    let s = c.slide_id_at(1).unwrap();
    let two = c.masters.borrow()[0].layouts[3].id;
    assert!(c.apply_layout(s, two), "Two Content applies");
    c.deck()
}

fn r(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// The master's layouts: name, kind and placeholder places.
fn layouts(d: &Deck) -> Vec<String> {
    d.masters[0]
        .layouts
        .iter()
        .map(|l| {
            let places: Vec<String> =
                l.placeholders.iter().map(|p| format!("{:?} {} {} {} {}", p.role, r(p.x), r(p.y), r(p.w), r(p.h))).collect();
            format!("{} {:?} {places:?}", l.name, l.kind)
        })
        .collect()
}

/// Each slide's layout and its boxes' roles, places and text.
fn slides(d: &Deck) -> Vec<String> {
    d.slides
        .iter()
        .map(|s| {
            let boxes: Vec<String> = s
                .objects
                .iter()
                .map(|o| match o {
                    SlideObject::TextBox { text, x, y, w, h, .. } => format!("{:?} {} {} {} {} {text:?}", role_of(o), r(*x), r(*y), r(*w), r(*h)),
                    other => format!("{other:?}"),
                })
                .collect();
            format!("{:?} {boxes:?}", d.layout_of(s).map(|l| l.name.clone()))
        })
        .collect()
}

#[test]
fn layouts_and_placeholders_survive_pptx_and_odp() {
    let d = deck();
    assert_eq!(d.masters[0].layouts.len(), 6);
    assert_eq!(d.layout_of(&d.slides[1]).map(|l| l.name.clone()).as_deref(), Some("Two Content"));
    // The applied layout added an empty second body.
    assert_eq!(d.slides[1].objects.len(), 3);
    for ext in ["pptx", "odp"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("layouts.{ext}"));
        decks_core::write_deck(path.to_str().unwrap(), &d).unwrap();
        let back = decks_core::read_deck(path.to_str().unwrap()).unwrap();
        assert_eq!(layouts(&back), layouts(&d), "{ext}: the master's layouts");
        assert_eq!(slides(&back), slides(&d), "{ext}: the slides' layouts and placeholders");
        // A second save changes nothing.
        let again = dir.path().join(format!("again.{ext}"));
        decks_core::write_deck(again.to_str().unwrap(), &back).unwrap();
        let twice = decks_core::read_deck(again.to_str().unwrap()).unwrap();
        assert_eq!((layouts(&twice), slides(&twice)), (layouts(&d), slides(&d)), "{ext}: a second save");
    }
}

#[test]
fn a_deck_without_layouts_is_read_back_without_any() {
    let d = Deck::new();
    for ext in ["pptx", "odp"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("plain.{ext}"));
        decks_core::write_deck(path.to_str().unwrap(), &d).unwrap();
        let back = decks_core::read_deck(path.to_str().unwrap()).unwrap();
        assert!(back.masters[0].layouts.is_empty(), "{ext}: {:?}", back.masters[0].layouts);
        assert_eq!(back.slides[0].layout_id, None, "{ext}");
    }
}

#[test]
fn a_layout_with_its_own_look_keeps_it_in_both_formats() {
    // As an imported deck has them: a layout with its own background and a
    // decoration over the master's.
    let mut d = deck();
    let bar = SlideObject::Rect { x: 0.0, y: 500.0, w: 960.0, h: 40.0, rotation: 0.0 };
    d.masters[0].layouts[2].background = Some("#203040".into());
    d.masters[0].layouts[2].shapes.push(bar.clone());
    d.slides[0].layout_id = Some(d.masters[0].layouts[2].id);
    let look_name = d.masters[0].layouts[2].name.clone();
    for ext in ["pptx", "odp"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("look.{ext}"));
        decks_core::write_deck(path.to_str().unwrap(), &d).unwrap();
        let back = decks_core::read_deck(path.to_str().unwrap()).unwrap();
        let l = &back.masters[0].layouts[2];
        assert_eq!(l.background.as_deref(), Some("#203040"), "{ext}");
        assert_eq!(l.shapes.len(), 1, "{ext}: {:?}", l.shapes);
        assert_eq!(back.masters[0].shapes.len(), d.masters[0].shapes.len(), "{ext}: the master's own decorations");
        // Layout ids are session-local; the name is what persists.
        assert_eq!(back.layout_of(&back.slides[0]).map(|l| l.name.clone()).as_deref(), Some(look_name.as_str()), "{ext}");
        assert_eq!(layouts(&back), layouts(&d), "{ext}");
    }
}

#[test]
fn a_layout_hiding_the_masters_shapes_keeps_that_in_pptx() {
    // A lone blank layout with showMasterSp="0" is not "no layout": it must
    // survive the round trip, and a normal layout must not gain the flag.
    let mut d = deck();
    d.masters[0].layouts[2].show_master_shapes = false;
    let hidden = d.masters[0].layouts[2].name.clone();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hide.pptx");
    decks_core::write_deck(path.to_str().unwrap(), &d).unwrap();
    // The written part carries the attribute for that layout only.
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let mut flagged = 0;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        if name.starts_with("ppt/slideLayouts/slideLayout") && name.ends_with(".xml") {
            let mut s = String::new();
            std::io::Read::read_to_string(&mut f, &mut s).unwrap();
            if s.contains("showMasterSp=\"0\"") {
                flagged += 1;
            }
        }
    }
    assert_eq!(flagged, 1, "exactly the hiding layout is written with showMasterSp=0");
    let back = decks_core::read_deck(path.to_str().unwrap()).unwrap();
    for l in &back.masters[0].layouts {
        assert_eq!(l.show_master_shapes, l.name != hidden, "{}", l.name);
    }

    // A master whose only layout is an empty blank one that hides the
    // master's shapes keeps it rather than reading as layout-less.
    let mut one = Deck::new();
    let layout = decks_core::layouts::standard().remove(5);
    assert!(matches!(layout.kind, decks_core::layouts::LayoutKind::Blank));
    let mut layout = layout;
    layout.show_master_shapes = false;
    one.masters[0].layouts = vec![layout];
    let p2 = dir.path().join("lone.pptx");
    decks_core::write_deck(p2.to_str().unwrap(), &one).unwrap();
    let back = decks_core::read_deck(p2.to_str().unwrap()).unwrap();
    assert_eq!(back.masters[0].layouts.len(), 1);
    assert!(!back.masters[0].layouts[0].show_master_shapes);
}
