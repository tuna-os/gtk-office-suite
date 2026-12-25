// preset_adjustments.rs — a preset keeps the adjustments its file gives it.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// The HR policies deck threads its list's circles on a block arc adjusted to
// a thin right-hand arc (`adj1` 315°, `adj2` 45°, `adj3` 497). Decks drew
// every preset at its default adjustments, so the arc came out as the
// preset's default: a thick upper half ring, off to the left of the
// circles. Saving the deck also dropped the adjustments.

use decks_core::engine::shape::{outline, ShapeKind, ShapeStyle};
use decks_core::engine::{read_pptx, write_pptx, Deck, SlideObject};

fn arc() -> ShapeKind {
    ShapeKind::adjusted("blockArc", vec![("adj1".into(), 18_900_000.0), ("adj2".into(), 2_700_000.0), ("adj3".into(), 497.0)])
}

#[test]
fn a_preset_is_drawn_at_its_own_adjustments() {
    let (w, h) = (400.0, 400.0);
    let points: Vec<(f64, f64)> = outline(&arc(), w, h).expect("a block arc has an outline").concat().concat();
    // From 315° round through 0° to 45°: the circle's right-hand quarter.
    let right = w / 2.0 + w / 2.0 * std::f64::consts::FRAC_1_SQRT_2;
    assert!(points.iter().all(|&(x, _)| x >= right - 2.0), "{points:?}");
    assert!(points.iter().any(|&(x, _)| (x - w).abs() < 1.0));
    let default = outline(&ShapeKind::from_prst("blockArc"), w, h).unwrap().concat().concat();
    assert!(default.iter().any(|&(x, _)| x < w / 4.0), "the default is the upper half ring");
}

#[test]
fn a_shape_without_adjustments_stays_the_plain_preset() {
    assert_eq!(ShapeKind::adjusted("blockArc", vec![]), ShapeKind::Other("blockArc".into()));
    assert!(matches!(ShapeKind::adjusted("rect", vec![("adj".into(), 1.0)]), ShapeKind::Rect));
}

#[test]
fn a_presets_adjustments_survive_a_pptx_save() {
    let mut d = Deck::new();
    d.slides[0].objects = vec![SlideObject::Shape { kind: arc(), x: 10.0, y: 10.0, w: 200.0, h: 200.0, rotation: 0.0, style: ShapeStyle::default() }];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.pptx");
    write_pptx(path.to_str().unwrap(), &d).unwrap();
    let back = read_pptx(path.to_str().unwrap()).unwrap();
    let kind = back.slides[0].objects.iter().find_map(|o| match o {
        SlideObject::Shape { kind, .. } => Some(kind.clone()),
        _ => None,
    });
    assert_eq!(kind, Some(arc()));
}
