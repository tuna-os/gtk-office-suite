// templates.rs — the built-in themes a new deck can start from.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// docs/DESIGN-UI.md, "Templates that look finished": each theme is a real
// deck (a master with its background, font and decorations, and a title
// slide and a bulleted slide set in the theme), not a picture of one. The
// chooser previews them with the canvas's own renderer, and a deck made
// from one saves and reopens like any other.

use crate::engine::shape::{Color, GradientStop, LinearGradient, ShapeKind, ShapeStyle};
use crate::engine::theme::{ColorRef, FillSrc, StrokeSrc};
use crate::engine::text_body::{Anchor, Bullet, ParaAlign, ParaStyle, TextBody};
use crate::engine::{MasterSlide, Slide, SlideObject};
use crate::layouts::{LayoutKind, Placeholder};
use crate::theme_art::{self, Cover};
use suite_common_core::document::{Run, RunStyle};
use suite_common_core::themes::THEMES;

/// A theme as the chooser lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Template {
    pub name: &'static str,
    /// One line on what it looks like, for its tooltip and accessible
    /// description.
    pub description: &'static str,
}

/// How a theme looks.
struct Theme {
    template: Template,
    background: &'static str,
    font: &'static str,
    /// Title and body text, `RRGGBB`.
    title: &'static str,
    body: &'static str,
    /// The master's decorations, drawn under every slide.
    decorations: fn() -> Vec<SlideObject>,
    /// How its Title Slide and Section Header layouts look, where that is
    /// not as every other slide.
    cover: Option<Cover>,
}

fn filled(kind: ShapeKind, (x, y, w, h): (f64, f64, f64, f64), fill: Color) -> SlideObject {
    // An authored fill is an explicit local, kept as a literal reference;
    // an authored shape has no outline, and the writer materialises that
    // as an explicit no-line, so the source states it too (DCK-006).
    let fill_src = Some(FillSrc::Color(ColorRef::Rgb(fill.to_hex())));
    SlideObject::Shape { kind, x, y, w, h, rotation: 0.0, style: ShapeStyle { glow: None, shadow: None, fill_alpha: None, fill: Some(fill), gradient: None, stroke: None, fill_src, stroke_src: Some(StrokeSrc::NoLine) } }
}

fn none() -> Vec<SlideObject> {
    Vec::new()
}

fn ocean() -> Vec<SlideObject> {
    let (top, bottom) = (Color(0x0B, 0x3D, 0x6B), Color(0x13, 0x8D, 0x9C));
    let gradient = LinearGradient { stops: vec![GradientStop { pos: 0.0, color: top }, GradientStop { pos: 1.0, color: bottom }], angle: 90.0 };
    let fill = gradient.mean();
    vec![SlideObject::Shape {
        kind: ShapeKind::Rect,
        x: 0.0,
        y: 0.0,
        w: 960.0,
        h: 540.0,
        rotation: 0.0,
        style: ShapeStyle { glow: None, shadow: None, fill_alpha: None, fill, gradient: Some(gradient), stroke: None, fill_src: None, stroke_src: Some(StrokeSrc::NoLine) },
    }]
}

fn paper() -> Vec<SlideObject> {
    vec![filled(ShapeKind::Rect, (80.0, 500.0, 800.0, 3.0), Color(0xB5, 0x5A, 0x3C))]
}

fn bold() -> Vec<SlideObject> {
    vec![
        filled(ShapeKind::Rect, (0.0, 0.0, 28.0, 540.0), Color(0xE0, 0x1B, 0x24)),
        filled(ShapeKind::Ellipse, (820.0, 400.0, 220.0, 220.0), Color(0xFF, 0xD6, 0xD6)),
    ]
}

/// The suite's own themes (`suite_common_core::themes`), as slides.
fn suite_themes() -> impl Iterator<Item = Theme> {
    THEMES.iter().filter_map(|t| {
        let art = theme_art::of(t.name)?;
        // The one dark ground takes light text.
        let (title, body) = if t.name == "Midnight" { ("FFFFFF", "DEDDE6") } else { (t.strong, t.ink) };
        Some(Theme {
            template: Template {
                name: t.name,
                description: match t.name {
                    "Adwaita" => "GNOME blue, with soft circles",
                    "Midnight" => "Light text on a night sky, for dark rooms",
                    "Lagoon" => "Teal, with waves along the bottom",
                    "Evergreen" => "Green hills under a morning sun",
                    "Ember" => "Orange, with a sunset",
                    "Blossom" => "Pink, with flowers",
                    "Orchid" => "Purple, with overlapping diamonds",
                    _ => "Serif type over bands of sand and brown",
                },
            },
            background: art.background,
            font: t.font,
            title,
            body,
            decorations: art.content,
            cover: Some(art.cover),
        })
    })
}

fn themes() -> Vec<Theme> {
    let mut all = plain_themes();
    // After the two plain ones a chooser opens on.
    let older = all.split_off(2);
    all.extend(suite_themes());
    all.extend(older);
    all
}

fn plain_themes() -> Vec<Theme> {
    vec![
        Theme {
            template: Template { name: "Basic White", description: "Dark text on white, nothing else" },
            background: "#ffffff",
            font: "Sans",
            title: "1D1D1F",
            body: "3D3D40",
            decorations: none,
            cover: None,
        },
        Theme {
            template: Template { name: "Basic Black", description: "White text on black, for dark rooms" },
            background: "#1d1d1f",
            font: "Sans",
            title: "FFFFFF",
            body: "D0D0D4",
            decorations: none,
            cover: None,
        },
        Theme {
            template: Template { name: "Ocean", description: "White text on a deep blue to teal gradient" },
            background: "#0b3d6b",
            font: "Sans",
            title: "FFFFFF",
            body: "E6F4F5",
            decorations: ocean,
            cover: None,
        },
        Theme {
            template: Template { name: "Paper", description: "Serif type on warm paper, with a rule" },
            background: "#f6f1e7",
            font: "Serif",
            title: "3B2F2F",
            body: "4A3F3A",
            decorations: paper,
            cover: None,
        },
        Theme {
            template: Template { name: "Bold", description: "A red bar and a large soft circle" },
            background: "#ffffff",
            font: "Sans",
            title: "E01B24",
            body: "241F31",
            decorations: bold,
            cover: None,
        },
    ]
}

/// The built-in themes, in the order the chooser shows them. The first is
/// the plain one a blank deck uses.
pub fn templates() -> Vec<Template> {
    themes().into_iter().map(|t| t.template).collect()
}

/// A text box filling placeholder `role` of the slide's layout.
#[allow(clippy::too_many_arguments)]
fn text(
    role: Placeholder,
    content: &str,
    (x, y, w, h): (f64, f64, f64, f64),
    color: &str,
    size_pt: u16,
    bold: bool,
    paras: Vec<ParaStyle>,
    anchor: Anchor,
) -> SlideObject {
    let style = RunStyle { bold, font_size_hp: Some(size_pt * 2), color: Some(color.into()), ..Default::default() };
    SlideObject::TextBox {
        text: content.into(),
        x,
        y,
        w,
        h,
        rotation: 0.0,
        runs: vec![Run { text: content.into(), style }],
        body: TextBody { paras, anchor, placeholder: Some(role), ..Default::default() },
    }
}

fn centred() -> ParaStyle {
    ParaStyle { align: ParaAlign::Center, ..Default::default() }
}

fn bullet() -> ParaStyle {
    ParaStyle { bullet: Bullet::Char("\u{2022}".into()), margin_left: 36.0, indent: -28.0, ..Default::default() }
}

fn slide(title: &str, objects: Vec<SlideObject>) -> Slide {
    Slide { hidden: false, fields: Default::default(),
        title: title.into(),
        // Empty is "unset": the slide shows its master's background. White
        // here would be an explicit white, drawn over the theme (DCK-006).
        background: String::new(),
        background_picture: None, background_gradient: None,
        objects,
        notes: String::new(),
        // Stamped with the template master's id below, once it has one.
        master_id: None,
        transition: Default::default(),
        builds: Vec::new(),
        ids: Default::default(),
        layout_id: None,
    }
}

/// A new slide with nothing on it, showing its master's background.
pub fn blank_slide(title: &str) -> Slide {
    slide(title, Vec::new())
}

/// A blank new deck: one empty slide on a plain white master.
pub fn blank_deck() -> (Vec<Slide>, Vec<MasterSlide>) {
    let master = MasterSlide {
        id: 0,
        name: "Default".into(),
        background: crate::layouts::FALLBACK_BACKGROUND.into(),
        default_font: MasterSlide::DEFAULT_FONT.into(),
        shapes: Vec::new(),
        theme_id: None,
        color_map: Default::default(), background_paint: Default::default(),
        layouts: Vec::new(),
    };
    (vec![blank_slide("Slide 1")], vec![master])
}

/// Template `index` as a new deck: its slides and its master. `None` past
/// the last template.
pub fn deck(index: usize) -> Option<(Vec<Slide>, Vec<MasterSlide>)> {
    let theme = themes().into_iter().nth(index)?;
    let mut masters = vec![MasterSlide {
        // Stamped with a session id below, once, with everything else.
        id: 0,
        name: theme.template.name.into(),
        background: theme.background.into(),
        default_font: theme.font.into(),
        shapes: (theme.decorations)(),
        // Authored without a theme part: resolves against the default.
        theme_id: None,
        color_map: Default::default(), background_paint: Default::default(),
        // The standard six: the title slide is on the first, the bulleted
        // one on Title and Content, in exactly their places.
        layouts: crate::layouts::standard(),
    }];
    if let Some(cover) = &theme.cover {
        for l in masters[0].layouts.iter_mut().filter(|l| matches!(l.kind, LayoutKind::Title | LayoutKind::SectionHeader)) {
            l.background = Some(cover.background.into());
            l.shapes = (cover.art)();
            l.show_master_shapes = false;
        }
    }
    // A cover sets its text at the left, clear of its artwork.
    let (cover_title, cover_body, cover_paras) = match &theme.cover {
        Some(c) => (c.title, c.body, ParaStyle::default()),
        None => (theme.title, theme.body, centred()),
    };
    let points = "First point\nSecond point\nThird point";
    let mut slides = vec![
        slide(
            "Title",
            vec![
                text(Placeholder::Title, "Presentation Title", (80.0, 150.0, 800.0, 130.0), cover_title, 48, true, vec![cover_paras.clone()], Anchor::Bottom),
                text(Placeholder::Subtitle, "Subtitle", (80.0, 300.0, 800.0, 60.0), cover_body, 24, false, vec![cover_paras], Anchor::Top),
            ],
        ),
        slide(
            "Title & Bullets",
            vec![
                text(Placeholder::Title, "Slide Title", (80.0, 40.0, 800.0, 90.0), theme.title, 36, true, vec![ParaStyle::default()], Anchor::Bottom),
                text(Placeholder::Body, points, (80.0, 150.0, 800.0, 320.0), theme.body, 24, false, vec![bullet()], Anchor::Top),
            ],
        ),
    ];
    crate::ops::ensure_all_ids(&mut slides, &mut masters);
    // The title slide is on the first layout, the bulleted one on Title
    // and Content: stable ids, not the positions above.
    let master_id = masters[0].id;
    for (s, j) in slides.iter_mut().zip([0, 1]) {
        s.master_id = Some(master_id);
        s.layout_id = masters[0].layouts.get(j).map(|l| l.id);
    }
    Some((slides, masters))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_template_is_a_deck_with_a_title_slide_and_a_bulleted_one() {
        let names: Vec<&str> = templates().iter().map(|t| t.name).collect();
        assert_eq!(names, [
            "Basic White", "Basic Black", "Adwaita", "Midnight", "Lagoon", "Evergreen", "Ember", "Blossom", "Orchid", "Sandstone", "Ocean", "Paper", "Bold",
        ]);
        for (i, name) in names.iter().enumerate() {
            let (slides, masters) = deck(i).unwrap();
            assert_eq!(slides.len(), 2);
            assert_eq!(masters[0].name, *name);
            for s in &slides {
                for o in &s.objects {
                    if let SlideObject::TextBox { text, runs, .. } = o {
                        assert_eq!(runs.iter().map(|r| r.text.as_str()).collect::<String>(), *text, "runs spell the box's text");
                    }
                }
            }
        }
        assert!(deck(names.len()).is_none());
    }

    /// Each slide of a themed deck, and one added to it, resolves to the
    /// theme's background, before saving and after reopening. The slides
    /// used to state an explicit white, so Basic Black was white on white.
    #[test]
    fn every_slide_shows_its_themes_background() {
        use crate::engine::resolver::PrecedenceResolver;
        for (i, theme) in themes().iter().enumerate() {
            let (mut slides, mut masters) = deck(i).unwrap();
            slides.push(blank_slide("Added"));
            crate::ops::ensure_all_ids(&mut slides, &mut masters);
            let d = crate::engine::Deck { slides, masters, page_size: None, themes: Vec::new(), skipped_slides: Vec::new() };
            let dir = tempfile::tempdir().unwrap();
            let (pptx, odp) = (dir.path().join("t.pptx"), dir.path().join("t.odp"));
            crate::engine::write_pptx(pptx.to_str().unwrap(), &d).unwrap();
            crate::odp::write(&d, odp.to_str().unwrap()).unwrap();
            let from_pptx = crate::engine::read_pptx(pptx.to_str().unwrap()).unwrap();
            let from_odp = crate::odp::read(odp.to_str().unwrap()).unwrap();
            for (how, d) in [("new", &d), ("pptx", &from_pptx), ("odp", &from_odp)] {
                assert_eq!(d.slides.len(), 3);
                let r = PrecedenceResolver::new(d);
                for (j, s) in d.slides.iter().enumerate() {
                    // The first is on the Title Slide layout, a cover where
                    // the theme has one.
                    let expected = theme.cover.as_ref().filter(|_| j == 0).map_or(theme.background, |c| c.background);
                    assert_eq!(r.background(s).to_lowercase(), expected, "{} ({how}), slide {:?}", theme.template.name, s.title);
                }
            }
        }
    }

    /// A cover's artwork is on its layouts alone, opacity and all, before
    /// saving and after reopening: a content slide shows the master's.
    #[test]
    fn a_cover_is_on_the_title_and_section_layouts() {
        use crate::layouts::effective_master;
        let looks = |shapes: &[SlideObject]| -> Vec<(i64, i64, Option<String>, i64)> {
            let pct = |a: Option<f64>| (a.unwrap_or(1.0) * 100.0).round() as i64;
            shapes
                .iter()
                .filter_map(|o| match o {
                    SlideObject::Shape { x, y, style, .. } => Some((x.round() as i64, y.round() as i64, style.fill.filter(|_| style.gradient.is_none()).map(Color::to_hex), pct(style.fill_alpha))),
                    _ => None,
                })
                .collect()
        };
        for (i, theme) in themes().iter().enumerate() {
            let Some(cover) = &theme.cover else { continue };
            let name = theme.template.name;
            let (slides, masters) = deck(i).unwrap();
            let d = crate::engine::Deck { slides, masters, page_size: None, themes: Vec::new(), skipped_slides: Vec::new() };
            let dir = tempfile::tempdir().unwrap();
            let (pptx, odp) = (dir.path().join("t.pptx"), dir.path().join("t.odp"));
            crate::engine::write_pptx(pptx.to_str().unwrap(), &d).unwrap();
            crate::odp::write(&d, odp.to_str().unwrap()).unwrap();
            for (how, d) in [("new", &d), ("pptx", &crate::engine::read_pptx(pptx.to_str().unwrap()).unwrap()), ("odp", &crate::odp::read(odp.to_str().unwrap()).unwrap())] {
                let shown = |s: &Slide| {
                    let m = d.masters.iter().find(|m| Some(m.id) == s.master_id).unwrap();
                    looks(&effective_master(m, s.layout_id).shapes)
                };
                assert_eq!(shown(&d.slides[0]), looks(&(cover.art)()), "{name} ({how}): the cover");
                assert_eq!(shown(&d.slides[1]), looks(&(theme.decorations)()), "{name} ({how}): a content slide");
            }
        }
    }

    #[test]
    fn a_deck_from_a_template_saves_and_reopens_as_itself() {
        for i in 0..templates().len() {
            let (slides, masters) = deck(i).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("t.pptx");
            let d = crate::engine::Deck { slides, masters, page_size: None, themes: Vec::new(), skipped_slides: Vec::new() };
            crate::engine::write_pptx(path.to_str().unwrap(), &d).unwrap();
            let back = crate::engine::read_pptx(path.to_str().unwrap()).unwrap();
            assert_eq!(back.slides.len(), 2, "template {i}");
            let titles: Vec<String> = back.slides[0]
                .objects
                .iter()
                .filter_map(|o| match o {
                    SlideObject::TextBox { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect();
            assert!(titles.iter().any(|t| t == "Presentation Title"), "template {i}: {titles:?}");
            assert_eq!(back.masters[0].font_family(), d.masters[0].font_family(), "template {i}: the theme's font");
        }
    }

    /// Impress centres a title whose file doesn't say where it goes: the
    /// covers' left-aligned ones came out in the middle there.
    #[test]
    fn a_left_aligned_title_says_so_in_odp() {
        let (slides, masters) = deck(2).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.odp");
        crate::write_deck(path.to_str().unwrap(), &crate::engine::Deck { slides, masters, page_size: Default::default(), themes: Vec::new(), skipped_slides: Vec::new() }).unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let mut xml = String::new();
        std::io::Read::read_to_string(&mut zip.by_name("content.xml").unwrap(), &mut xml).unwrap();
        let title = xml.split("presentation:class=\"title\"").nth(1).unwrap();
        let name = title.split("<text:p text:style-name=\"").nth(1).unwrap().split('"').next().unwrap();
        let style = xml.split("<style:style ").find(|s| s.starts_with(&format!("style:name=\"{name}\""))).unwrap();
        assert!(style.contains("fo:text-align=\"start\""), "{style}");
    }
}
