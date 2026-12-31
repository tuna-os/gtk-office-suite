// theme_art.rs — the artwork of the suite's own themes, for slides.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Each of `suite_common_core::themes` as Decks draws it: a quiet content
// slide (a pale ground, a small mark by the title, a hint of the artwork)
// and a cover, used by the Title Slide and Section Header layouts, that
// carries the theme's picture. Everything is plain shapes on the model's
// 960x540 slide, so it saves to .pptx and .odp and can be edited on the
// master like any other decoration.

use crate::engine::shape::{Color, GradientStop, LinearGradient, ShapeKind, ShapeStyle};
use crate::engine::theme::{ColorRef, FillSrc, StrokeSrc};
use crate::engine::SlideObject;

/// The look of a theme's Title Slide and Section Header layouts.
pub(crate) struct Cover {
    /// The colour under the artwork, which also decides whether text with
    /// no colour of its own is drawn dark or light.
    pub background: &'static str,
    pub title: &'static str,
    pub body: &'static str,
    pub art: fn() -> Vec<SlideObject>,
}

/// A theme's artwork: its content slides', and its cover's.
pub(crate) struct Art {
    pub background: &'static str,
    pub content: fn() -> Vec<SlideObject>,
    pub cover: Cover,
}

type Box4 = (f64, f64, f64, f64);

fn hex(rgb: &str) -> Color {
    Color::from_hex(rgb).unwrap_or(Color(0, 0, 0))
}

/// A `kind` in `at`, filled with `rgb` at `alpha`, with no outline.
fn paint(kind: ShapeKind, (x, y, w, h): Box4, rgb: &str, alpha: f64) -> SlideObject {
    let fill = hex(rgb);
    let style = ShapeStyle {
        glow: None,
        shadow: None,
        fill_alpha: (alpha < 1.0).then_some(alpha),
        fill: Some(fill),
        gradient: None,
        stroke: None,
        // Stated outright, as `templates::filled` does (DCK-006).
        fill_src: Some(FillSrc::Color(ColorRef::Rgb(fill.to_hex()))),
        stroke_src: Some(StrokeSrc::NoLine),
    };
    SlideObject::Shape { kind, x, y, w, h, rotation: 0.0, style }
}

fn circle((cx, cy): (f64, f64), r: f64, rgb: &str, alpha: f64) -> SlideObject {
    paint(ShapeKind::Ellipse, (cx - r, cy - r, r * 2.0, r * 2.0), rgb, alpha)
}

/// A gradient over the whole slide, top to bottom.
fn sky(top: &str, bottom: &str) -> SlideObject {
    let gradient = LinearGradient {
        stops: vec![GradientStop { pos: 0.0, color: hex(top) }, GradientStop { pos: 1.0, color: hex(bottom) }],
        angle: 90.0,
    };
    let style = ShapeStyle {
        glow: None,
        shadow: None,
        fill_alpha: None,
        fill: gradient.mean(),
        gradient: Some(gradient),
        stroke: None,
        fill_src: None,
        stroke_src: Some(StrokeSrc::NoLine),
    };
    SlideObject::Shape { kind: ShapeKind::Rect, x: 0.0, y: 0.0, w: 960.0, h: 540.0, rotation: 0.0, style }
}

/// The mark beside a content slide's title: a rounded bar, as tall as one
/// line of it.
fn mark(rgb: &str) -> SlideObject {
    paint(ShapeKind::RoundRect { radius: 0.5 }, (56.0, 88.0, 8.0, 36.0), rgb, 1.0)
}

/// Five petals round `at`, and their middle.
fn flower((x, y): (f64, f64), r: f64, petal: &str, alpha: f64, middle: &str) -> Vec<SlideObject> {
    let mut out: Vec<SlideObject> = (0..5)
        .map(|i| {
            let turn = f64::from(i) * std::f64::consts::TAU / 5.0 - std::f64::consts::FRAC_PI_2;
            // Whole units: the files keep the place exactly.
            circle(((x + r * turn.cos()).round(), (y + r * turn.sin()).round()), (r * 0.82).round(), petal, alpha)
        })
        .collect();
    out.push(circle((x, y), (r * 0.42).round(), middle, 1.0));
    out
}

fn diamond((cx, cy): (f64, f64), r: f64, rgb: &str, alpha: f64) -> SlideObject {
    paint(ShapeKind::Diamond, (cx - r, cy - r, r * 2.0, r * 2.0), rgb, alpha)
}

fn adwaita() -> Vec<SlideObject> {
    vec![mark("3584E4"), circle((930.0, 520.0), 90.0, "3584E4", 0.10), circle((860.0, 560.0), 70.0, "3584E4", 0.10)]
}

fn adwaita_cover() -> Vec<SlideObject> {
    vec![
        sky("1C71D8", "1A5FB4"),
        circle((800.0, 470.0), 260.0, "FFFFFF", 0.08),
        circle((900.0, 380.0), 190.0, "FFFFFF", 0.08),
        circle((690.0, 560.0), 150.0, "99C1F1", 0.22),
    ]
}

fn midnight() -> Vec<SlideObject> {
    vec![mark("8FA4FF"), circle((940.0, 530.0), 110.0, "7D8CF0", 0.12), circle((850.0, 570.0), 80.0, "C061CB", 0.14)]
}

fn midnight_cover() -> Vec<SlideObject> {
    vec![
        sky("15151F", "2A2547"),
        circle((830.0, 110.0), 46.0, "F6F5F4", 0.92),
        circle((849.0, 98.0), 41.0, "1A1926", 1.0),
        circle((110.0, 70.0), 3.0, "FFFFFF", 0.8),
        circle((262.0, 118.0), 2.0, "FFFFFF", 0.6),
        circle((430.0, 52.0), 3.0, "FFFFFF", 0.7),
        circle((602.0, 104.0), 2.0, "FFFFFF", 0.6),
        circle((700.0, 48.0), 3.0, "FFFFFF", 0.8),
        circle((916.0, 214.0), 2.0, "FFFFFF", 0.6),
        paint(ShapeKind::Ellipse, (-160.0, 440.0, 720.0, 260.0), "7D8CF0", 0.25),
        paint(ShapeKind::Ellipse, (380.0, 410.0, 800.0, 320.0), "613583", 0.45),
    ]
}

fn lagoon() -> Vec<SlideObject> {
    vec![
        mark("2190A4"),
        paint(ShapeKind::Ellipse, (-140.0, 496.0, 760.0, 160.0), "2190A4", 0.16),
        paint(ShapeKind::Ellipse, (400.0, 486.0, 760.0, 180.0), "2190A4", 0.22),
    ]
}

fn lagoon_cover() -> Vec<SlideObject> {
    vec![
        sky("0D5563", "17798A"),
        paint(ShapeKind::Ellipse, (-200.0, 380.0, 860.0, 320.0), "5BC8D8", 0.25),
        paint(ShapeKind::Ellipse, (340.0, 400.0, 900.0, 320.0), "8FE0EA", 0.25),
        paint(ShapeKind::Ellipse, (-60.0, 456.0, 820.0, 260.0), "D3F5F8", 0.35),
    ]
}

fn evergreen() -> Vec<SlideObject> {
    vec![
        mark("3A944A"),
        paint(ShapeKind::Ellipse, (520.0, 492.0, 620.0, 190.0), "3A944A", 0.20),
        paint(ShapeKind::Ellipse, (240.0, 510.0, 560.0, 150.0), "8FF0A4", 0.35),
    ]
}

fn evergreen_cover() -> Vec<SlideObject> {
    vec![
        sky("DDF3F0", "F6FBEF"),
        circle((790.0, 120.0), 52.0, "F8E45C", 1.0),
        paint(ShapeKind::Ellipse, (420.0, 380.0, 820.0, 360.0), "8FCF9B", 1.0),
        paint(ShapeKind::Ellipse, (-260.0, 400.0, 860.0, 360.0), "57B36A", 1.0),
        paint(ShapeKind::Ellipse, (180.0, 452.0, 900.0, 300.0), "26703A", 1.0),
    ]
}

fn ember() -> Vec<SlideObject> {
    vec![mark("ED5B00"), circle((900.0, 560.0), 130.0, "FFBE6F", 0.30), circle((900.0, 560.0), 84.0, "FF7800", 0.30)]
}

fn ember_cover() -> Vec<SlideObject> {
    vec![
        sky("8F1D3F", "C64600"),
        circle((740.0, 500.0), 230.0, "FFA348", 0.22),
        circle((740.0, 500.0), 170.0, "FFBE6F", 0.30),
        circle((740.0, 500.0), 112.0, "F9D77E", 0.85),
        paint(ShapeKind::Rect, (0.0, 492.0, 960.0, 48.0), "63452C", 1.0),
        paint(ShapeKind::Rect, (0.0, 484.0, 960.0, 8.0), "8C3A1E", 1.0),
    ]
}

fn blossom() -> Vec<SlideObject> {
    let mut out = vec![mark("D56199")];
    out.extend(flower((892.0, 482.0), 36.0, "D56199", 0.30, "F8E45C"));
    out
}

fn blossom_cover() -> Vec<SlideObject> {
    let mut out = vec![sky("FDEBF3", "FBD7E6")];
    out.extend(flower((800.0, 440.0), 78.0, "D56199", 0.55, "F8E45C"));
    out.extend(flower((620.0, 486.0), 38.0, "DC8ADD", 0.55, "FFF3C4"));
    out.extend(flower((890.0, 84.0), 30.0, "D56199", 0.40, "FFF3C4"));
    out
}

fn orchid() -> Vec<SlideObject> {
    vec![mark("9141AC"), diamond((900.0, 540.0), 100.0, "9141AC", 0.14), diamond((820.0, 540.0), 64.0, "9141AC", 0.16)]
}

fn orchid_cover() -> Vec<SlideObject> {
    vec![
        sky("4F2370", "8B3FA8"),
        diamond((820.0, 470.0), 230.0, "FFFFFF", 0.08),
        diamond((690.0, 520.0), 170.0, "DC8ADD", 0.22),
        diamond((920.0, 400.0), 120.0, "DC8ADD", 0.22),
        diamond((800.0, 540.0), 100.0, "FFFFFF", 0.12),
    ]
}

fn sandstone() -> Vec<SlideObject> {
    vec![
        paint(ShapeKind::Rect, (80.0, 136.0, 64.0, 3.0), "B5835A", 1.0),
        paint(ShapeKind::Rect, (0.0, 528.0, 960.0, 12.0), "B5835A", 1.0),
        paint(ShapeKind::Rect, (0.0, 522.0, 960.0, 6.0), "DFC9B0", 1.0),
    ]
}

fn sandstone_cover() -> Vec<SlideObject> {
    vec![
        sky("F8F1E7", "EFE1CD"),
        paint(ShapeKind::Rect, (80.0, 288.0, 96.0, 3.0), "B5835A", 1.0),
        paint(ShapeKind::Rect, (0.0, 420.0, 960.0, 30.0), "E3CBAE", 1.0),
        paint(ShapeKind::Rect, (0.0, 450.0, 960.0, 30.0), "CDA67E", 1.0),
        paint(ShapeKind::Rect, (0.0, 480.0, 960.0, 30.0), "A9774E", 1.0),
        paint(ShapeKind::Rect, (0.0, 510.0, 960.0, 30.0), "7A5230", 1.0),
    ]
}

/// The artwork of the suite theme called `name`.
pub(crate) fn of(name: &str) -> Option<Art> {
    let light = |background, art| Cover { background, title: "FFFFFF", body: "FFFFFF", art };
    Some(match name {
        "Adwaita" => Art { background: "#ffffff", content: adwaita, cover: light("#1c71d8", adwaita_cover) },
        "Midnight" => Art { background: "#1d1d20", content: midnight, cover: light("#1a1926", midnight_cover) },
        "Lagoon" => Art { background: "#f5fbfc", content: lagoon, cover: light("#11697a", lagoon_cover) },
        "Evergreen" => Art {
            background: "#fafdf7",
            content: evergreen,
            cover: Cover { background: "#eaf7f0", title: "1C3324", body: "26533A", art: evergreen_cover },
        },
        "Ember" => Art { background: "#fffaf5", content: ember, cover: light("#ab3220", ember_cover) },
        "Blossom" => Art {
            background: "#fffafc",
            content: blossom,
            cover: Cover { background: "#fce1ed", title: "7A1F4C", body: "3B1B2C", art: blossom_cover },
        },
        "Orchid" => Art { background: "#fcfafd", content: orchid, cover: light("#6d318c", orchid_cover) },
        "Sandstone" => Art {
            background: "#fbf7f0",
            content: sandstone,
            cover: Cover { background: "#f4e9da", title: "5A3A20", body: "3D2E22", art: sandstone_cover },
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use suite_common_core::themes::{contrast, THEMES};

    /// Text reads on the ground of every theme, and on each end of the
    /// cover's gradient, whatever part of it the title lands on.
    #[test]
    fn every_theme_has_artwork_its_text_reads_on() {
        for t in THEMES {
            let art = of(t.name).unwrap_or_else(|| panic!("{} has no artwork", t.name));
            let mut grounds = vec![art.cover.background.trim_start_matches('#').to_string()];
            for o in (art.cover.art)() {
                if let SlideObject::Shape { style: ShapeStyle { gradient: Some(g), .. }, .. } = o {
                    grounds.extend(g.stops.iter().map(|s| s.color.to_hex()));
                }
            }
            assert_eq!(grounds.len(), 3, "{}: a cover is a gradient under its artwork", t.name);
            for ground in grounds {
                for text in [art.cover.title, art.cover.body] {
                    let ratio = contrast(text, &ground);
                    assert!(ratio >= 4.5, "{}: {text} on {ground} is {ratio:.2}", t.name);
                }
            }
        }
        assert!(of("Basic White").is_none());
    }
}
