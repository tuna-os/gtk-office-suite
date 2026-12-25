// line_dash.rs — a dashed outline stays dashed.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// The reader dropped `a:prstDash`, so the future-delivery deck's dashed
// boxes (slide 4: a `sysDash` and a `dash` rectangle) drew solid, and a
// save wrote them back solid.

use decks_core::engine::shape::{Color, LineDash, ShapeKind, ShapeStyle, Stroke};
use decks_core::engine::theme::{ColorRef, StrokeSrc};
use decks_core::engine::{read_pptx, write_pptx, Deck, SlideObject};

fn deck(dash: LineDash, stroke_src: Option<StrokeSrc>) -> Deck {
    let mut d = Deck::new();
    d.slides[0].objects = vec![SlideObject::Shape {
        kind: ShapeKind::Rect,
        x: 100.0,
        y: 100.0,
        w: 200.0,
        h: 100.0,
        rotation: 0.0,
        style: ShapeStyle {
            stroke: Some(Stroke { color: Color(0x20, 0x30, 0x40), width: 2.0, dash }),
            stroke_src,
            ..ShapeStyle::default()
        },
    }];
    d
}

fn stroke(d: &Deck) -> Option<Stroke> {
    d.slides[0].objects.iter().find_map(|o| match o {
        SlideObject::Shape { style, .. } => style.stroke,
        _ => None,
    })
}

#[test]
fn every_preset_dash_survives_a_pptx_save() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("d.pptx");
    let all = [
        LineDash::Solid,
        LineDash::Dot,
        LineDash::Dash,
        LineDash::LgDash,
        LineDash::DashDot,
        LineDash::LgDashDot,
        LineDash::LgDashDotDot,
        LineDash::SysDash,
        LineDash::SysDot,
        LineDash::SysDashDot,
        LineDash::SysDashDotDot,
    ];
    for dash in all {
        // Both a literal outline and one carrying its colour reference.
        for src in [None, Some(StrokeSrc::Color(ColorRef::Rgb("203040".into())))] {
            write_pptx(path.to_str().unwrap(), &deck(dash, src.clone())).unwrap();
            let back = stroke(&read_pptx(path.to_str().unwrap()).unwrap());
            assert_eq!(back.map(|s| s.dash), Some(dash), "{dash:?} {src:?}");
        }
    }
}

#[test]
fn a_solid_outline_states_no_dash() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.pptx");
    write_pptx(path.to_str().unwrap(), &deck(LineDash::Solid, None)).unwrap();
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let mut s = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("ppt/slides/slide1.xml").unwrap(), &mut s).unwrap();
    assert!(s.contains("<a:ln"), "an outline is written");
    assert!(!s.contains("prstDash"), "{s}");
}

#[test]
fn presets_are_in_multiples_of_the_line_width() {
    // ECMA-376 §20.1.10.48: dash is 4 on 3 off, sysDash 3 on 1 off.
    assert_eq!(LineDash::Dash.pattern(), &[4.0, 3.0]);
    assert_eq!(LineDash::SysDash.pattern(), &[3.0, 1.0]);
    assert!(LineDash::Solid.pattern().is_empty());
    assert_eq!(LineDash::from_drawingml("sysDashDotDot"), Some(LineDash::SysDashDotDot));
    assert_eq!(LineDash::from_drawingml("bogus"), None);
    assert_eq!(LineDash::LgDashDot.drawingml(), "lgDashDot");
}
