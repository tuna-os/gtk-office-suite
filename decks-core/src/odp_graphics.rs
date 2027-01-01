// odp_graphics.rs — how an odp shape is painted: its graphic style (fill,
// gradient, outline), and the named linear gradients those styles use.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written by odp.rs's writer (`gradient_defs`, `gradient_attrs`) and read
// back by its reader (`GraphicDefs`). Before this, the writer wrote a
// gradient as its mean colour and the reader dropped a shape's paint
// altogether, so a themed deck (decks_core::templates) lost its
// decorations to one odp save and reopen.
//
// Gradients: ODF's `draw:gradient` has two colours and an angle. A
// gradient of more stops is written with its first and last. The angle is
// counter-clockwise from top-to-bottom (ODF), where DrawingML's and the
// model's is clockwise from left-to-right, so odf = 90 - model.
//
// A style's properties are inherited through `style:parent-style-name`
// and then the part's `style:default-style`, which is where LibreOffice
// keeps its default blue fill.

use std::collections::HashMap;

use quick_xml::events::Event;
use quick_xml::Reader;

use crate::engine::shape::{Color, GradientStop, LinearGradient, LineDash, ShapeKind, ShapeStyle, Stroke};
use crate::engine::theme::{ColorRef, FillSrc, StrokeSrc};
use crate::engine::{Deck, SlideObject};
use crate::odp_looks::{chain, style_key};

fn attr(e: &quick_xml::events::BytesStart, name: &str) -> Option<String> {
    crate::odp::attr_of(e, name)
}

fn hex(c: Color) -> String {
    format!("#{}", c.to_hex().to_lowercase())
}

pub(crate) fn color(v: &str) -> Option<Color> {
    let v = v.trim().trim_start_matches('#');
    if v.len() != 6 || !v.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let p = |i: usize| u8::from_str_radix(&v[i..i + 2], 16).ok();
    Some(Color(p(0)?, p(2)?, p(4)?))
}

/// The deck's gradients in first-use order (slides, then masters
/// and their layouts): the
/// `draw:gradient`s styles.xml declares, named `decksGradient<n>`.
pub(crate) fn deck_gradients(deck: &Deck) -> Vec<LinearGradient> {
    let mut out: Vec<LinearGradient> = Vec::new();
    let mut add = |g: Option<&LinearGradient>| {
        if let Some(g) = g.filter(|g| !out.contains(g)) {
            out.push(g.clone());
        }
    };
    let objects = deck.slides.iter().flat_map(|s| &s.objects).chain(deck.masters.iter().flat_map(|m| m.shapes.iter().chain(m.layouts.iter().flat_map(|l| &l.shapes))));
    for o in objects {
        let style = match o {
            SlideObject::Shape { style, .. } => Some(style),
            SlideObject::TextBox { body, .. } => body.frame.as_ref().map(|f| &f.style),
            _ => None,
        };
        add(style.and_then(|s| s.gradient.as_ref()));
    }
    deck.slides.iter().for_each(|s| add(s.background_gradient.as_ref()));
    deck.masters.iter().for_each(|m| add(m.background_paint.gradient.as_ref()));
    out
}

fn gradient_name(i: usize) -> String {
    format!("decksGradient{}", i + 1)
}

/// The name `gradient` is declared under, in the deck's `gradients`.
pub(crate) fn name_in(gradients: &[LinearGradient], gradient: &LinearGradient) -> Option<String> {
    gradients.iter().position(|g| g == gradient).map(gradient_name)
}

/// ODF's angle for a model (DrawingML) angle, in degrees within 0..360.
fn odf_angle(model: f64) -> f64 {
    (90.0 - model).rem_euclid(360.0)
}

/// The `draw:gradient` declarations, for styles.xml's `office:styles`.
pub(crate) fn gradient_defs(gradients: &[LinearGradient]) -> String {
    gradients
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let first = g.stops.first().map(|s| s.color).unwrap_or(Color(0, 0, 0));
            let last = g.stops.last().map(|s| s.color).unwrap_or(first);
            // ODF has two colours; LibreOffice's list of them takes more.
            let stops: String = g
                .stops
                .iter()
                .filter(|_| g.stops.len() > 2)
                .map(|s| format!("<loext:gradient-stop svg:offset=\"{}\" loext:color-type=\"rgb\" loext:color-value=\"{}\"/>", s.pos, hex(s.color)))
                .collect();
            format!(
                "<draw:gradient draw:name=\"{}\" draw:style=\"linear\" draw:start-color=\"{}\" draw:end-color=\"{}\" \
                 draw:start-intensity=\"100%\" draw:end-intensity=\"100%\" draw:angle=\"{}deg\" draw:border=\"0%\">{stops}</draw:gradient>",
                gradient_name(i),
                hex(first),
                hex(last),
                (odf_angle(g.angle) * 1e4).round() / 1e4
            )
        })
        .collect()
}

/// The fill attributes of a graphic style painted `style`: a named
/// gradient when it has one (`gradients` is `deck_gradients`), else its
/// solid fill, else none.
pub(crate) fn fill_attrs(style: &ShapeStyle, gradients: &[LinearGradient]) -> String {
    if let Some(name) = style.gradient.as_ref().and_then(|g| name_in(gradients, g)) {
        return format!("draw:fill=\"gradient\" draw:fill-gradient-name=\"{name}\"");
    }
    match style.fill {
        Some(c) => match style.fill_alpha {
            Some(a) => format!("draw:fill=\"solid\" draw:fill-color=\"{}\" draw:opacity=\"{}%\"", hex(c), (a * 100.0).round()),
            None => format!("draw:fill=\"solid\" draw:fill-color=\"{}\"", hex(c)),
        },
        None => "draw:fill=\"none\"".to_string(),
    }
}

/// The width a hairline is drawn at, in model units.
const HAIRLINE: f64 = 0.75;

/// ODF's axial gradient: from its first colour in the middle out to its
/// last at both edges.
fn mirrored(g: LinearGradient) -> LinearGradient {
    let there = g.stops.iter().rev().map(|s| GradientStop { pos: (1.0 - s.pos) / 2.0, color: s.color });
    let back = g.stops.iter().map(|s| GradientStop { pos: (1.0 + s.pos) / 2.0, color: s.color });
    // The middle is one stop, not two.
    let stops = there.chain(back.skip(1)).collect();
    LinearGradient { stops, angle: g.angle }
}

/// One graphic style's own properties, before inheritance.
#[derive(Clone, Debug, Default)]
struct Props {
    parent: Option<String>,
    fill: Option<String>,
    fill_color: Option<Color>,
    gradient: Option<String>,
    stroke: Option<String>,
    stroke_color: Option<Color>,
    stroke_width_pt: Option<f64>,
    /// `fo:clip`, as written: a picture's crop.
    clip: Option<String>,
    /// LibreOffice's glow: radius (points), colour, transparency (0..1).
    glow_radius_pt: Option<f64>,
    glow_color: Option<Color>,
    glow_transparency: Option<f64>,
    /// `draw:shadow` and its offset (points), colour, opacity and
    /// LibreOffice's blur (points).
    shadow: Option<String>,
    shadow_dx_pt: Option<f64>,
    shadow_dy_pt: Option<f64>,
    shadow_color: Option<Color>,
    shadow_opacity: Option<f64>,
    shadow_blur_pt: Option<f64>,
    /// The fill's opacity (`draw:opacity`), 0..1.
    opacity: Option<f64>,
}

impl Props {
    fn over(&mut self, base: &Props) {
        self.fill = self.fill.take().or_else(|| base.fill.clone());
        self.fill_color = self.fill_color.or(base.fill_color);
        self.gradient = self.gradient.take().or_else(|| base.gradient.clone());
        self.stroke = self.stroke.take().or_else(|| base.stroke.clone());
        self.stroke_color = self.stroke_color.or(base.stroke_color);
        self.stroke_width_pt = self.stroke_width_pt.or(base.stroke_width_pt);
        self.glow_radius_pt = self.glow_radius_pt.or(base.glow_radius_pt);
        self.glow_color = self.glow_color.or(base.glow_color);
        self.glow_transparency = self.glow_transparency.or(base.glow_transparency);
        self.shadow = self.shadow.take().or_else(|| base.shadow.clone());
        self.shadow_dx_pt = self.shadow_dx_pt.or(base.shadow_dx_pt);
        self.shadow_dy_pt = self.shadow_dy_pt.or(base.shadow_dy_pt);
        self.shadow_color = self.shadow_color.or(base.shadow_color);
        self.shadow_opacity = self.shadow_opacity.or(base.shadow_opacity);
        self.shadow_blur_pt = self.shadow_blur_pt.or(base.shadow_blur_pt);
        self.opacity = self.opacity.or(base.opacity);
    }
}

/// The graphic styles and gradients of an odp package (content.xml and
/// styles.xml both read in).
#[derive(Debug, Default)]
pub(crate) struct GraphicDefs {
    /// By `odp_looks::style_key`, graphic and presentation styles.
    styles: HashMap<String, Props>,
    default: Props,
    gradients: HashMap<String, LinearGradient>,
}

impl GraphicDefs {
    pub(crate) fn read(&mut self, xml: &str) {
        let mut reader = Reader::from_str(xml);
        // The gradient being read, the stops LibreOffice lists in it, and
        // whether it runs out from the middle.
        let mut gradient: Option<(String, Vec<GradientStop>)> = None;
        let mut axial = false;
        // The graphic style being read (None: the default style).
        let mut cur: Option<Option<String>> = None;
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.name().as_ref() {
                    "style:style" => {
                        let family = attr(&e, "style:family").filter(|f| matches!(f.as_str(), "graphic" | "presentation"));
                        cur = family.as_ref().map(|f| attr(&e, "style:name").map(|n| style_key(f, &n)));
                        if let (Some(family), Some(Some(key))) = (&family, &cur) {
                            self.styles.entry(key.clone()).or_default().parent = attr(&e, "style:parent-style-name").map(|p| style_key(family, &p));
                        }
                    }
                    "style:default-style" => {
                        cur = (attr(&e, "style:family").as_deref() == Some("graphic")).then_some(None);
                    }
                    "style:graphic-properties" => {
                        let Some(which) = &cur else { continue };
                        let p = match which {
                            Some(name) => self.styles.entry(name.clone()).or_default(),
                            None => &mut self.default,
                        };
                        if let Some(v) = attr(&e, "draw:fill") {
                            p.fill = Some(v);
                        }
                        if let Some(c) = attr(&e, "draw:fill-color").as_deref().and_then(color) {
                            p.fill_color = Some(c);
                        }
                        if let Some(v) = attr(&e, "draw:fill-gradient-name") {
                            p.gradient = Some(v);
                        }
                        if let Some(v) = attr(&e, "draw:stroke") {
                            p.stroke = Some(v);
                        }
                        if let Some(c) = attr(&e, "svg:stroke-color").as_deref().and_then(color) {
                            p.stroke_color = Some(c);
                        }
                        if let Some(w) = attr(&e, "svg:stroke-width").and_then(|v| crate::odp::parse_length_pt(&v)) {
                            p.stroke_width_pt = Some(w);
                        }
                        if let Some(v) = attr(&e, "fo:clip") {
                            p.clip = Some(v);
                        }
                        if let Some(r) = attr(&e, "loext:glow-radius").and_then(|v| crate::odp::parse_length_pt(&v)) {
                            p.glow_radius_pt = Some(r);
                        }
                        if let Some(c) = attr(&e, "loext:glow-color").as_deref().and_then(color) {
                            p.glow_color = Some(c);
                        }
                        if let Some(v) = attr(&e, "draw:shadow") {
                            p.shadow = Some(v);
                        }
                        if let Some(v) = attr(&e, "draw:shadow-offset-x").and_then(|v| crate::odp::parse_length_pt(&v)) {
                            p.shadow_dx_pt = Some(v);
                        }
                        if let Some(v) = attr(&e, "draw:shadow-offset-y").and_then(|v| crate::odp::parse_length_pt(&v)) {
                            p.shadow_dy_pt = Some(v);
                        }
                        if let Some(c) = attr(&e, "draw:shadow-color").as_deref().and_then(color) {
                            p.shadow_color = Some(c);
                        }
                        if let Some(o) = attr(&e, "draw:opacity").and_then(|v| v.trim().trim_end_matches('%').parse::<f64>().ok()) {
                            p.opacity = Some((o / 100.0).clamp(0.0, 1.0));
                        }
                        if let Some(o) = attr(&e, "draw:shadow-opacity").and_then(|v| crate::engine::file_number(v.trim().trim_end_matches('%'))) {
                            p.shadow_opacity = Some((o / 100.0).clamp(0.0, 1.0));
                        }
                        if let Some(v) = attr(&e, "loext:shadow-blur").and_then(|v| crate::odp::parse_length_pt(&v)) {
                            p.shadow_blur_pt = Some(v);
                        }
                        if let Some(t) = attr(&e, "loext:glow-transparency").and_then(|v| crate::engine::file_number(v.trim().trim_end_matches('%'))) {
                            p.glow_transparency = Some((t / 100.0).clamp(0.0, 1.0));
                        }
                    }
                    "draw:gradient" => {
                        let (Some(name), Some(start), Some(end)) = (
                            attr(&e, "draw:name"),
                            attr(&e, "draw:start-color").as_deref().and_then(color),
                            attr(&e, "draw:end-color").as_deref().and_then(color),
                        ) else {
                            continue;
                        };
                        let angle = attr(&e, "draw:angle").map(|v| parse_angle(&v)).unwrap_or(0.0);
                        let g = LinearGradient {
                            stops: vec![GradientStop { pos: 0.0, color: start }, GradientStop { pos: 1.0, color: end }],
                            angle: (90.0 - angle).rem_euclid(360.0),
                        };
                        axial = attr(&e, "draw:style").as_deref() == Some("axial");
                        self.gradients.insert(name.clone(), if axial { mirrored(g) } else { g });
                        gradient = Some((name, Vec::new()));
                    }
                    "loext:gradient-stop" => {
                        if let (Some((_, stops)), Some(pos), Some(color)) = (
                            gradient.as_mut(),
                            attr(&e, "svg:offset").and_then(|v| crate::engine::file_number(&v)),
                            attr(&e, "loext:color-value").as_deref().and_then(color),
                        ) {
                            stops.push(GradientStop { pos: pos.clamp(0.0, 1.0), color });
                        }
                    }
                    _ => {}
                },
                Ok(Event::End(e)) if matches!(e.name().as_ref(), "style:style" | "style:default-style") => cur = None,
                Ok(Event::End(e)) if e.name().as_ref() == "draw:gradient" => {
                    let Some((name, stops)) = gradient.take().filter(|(_, stops)| stops.len() > 1) else { continue };
                    if let Some(g) = self.gradients.get_mut(&name) {
                        let full = LinearGradient { stops, angle: g.angle };
                        *g = if axial { mirrored(full) } else { full };
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
    }

    /// The crop of a picture in a frame whose style's key is `name`, as fractions of a
    /// source of `natural` size (points): `fo:clip="rect(top, right,
    /// bottom, left)"` states lengths against that size.
    pub(crate) fn crop(&self, name: &str, natural: (f64, f64)) -> Option<crate::engine::Crop> {
        let raw = self.styles.get(name)?.clip.as_deref()?;
        let inner = raw.trim().strip_prefix("rect(")?.strip_suffix(')')?;
        let v: Vec<f64> = inner
            .split([',', ' '])
            .filter(|s| !s.is_empty())
            .map(|s| if s == "auto" { Some(0.0) } else { crate::odp::parse_length_pt(s) })
            .collect::<Option<_>>()?;
        let [t, r, b, l] = v[..] else { return None };
        let (w, h) = natural;
        (w > 0.0 && h > 0.0).then(|| crate::engine::Crop { left: l / w, top: t / h, right: r / w, bottom: b / h, ..Default::default() })
    }

    /// The gradient named `name`.
    pub(crate) fn gradient(&self, name: &str) -> Option<LinearGradient> {
        self.gradients.get(name).cloned()
    }

    /// Gradient `name`'s average colour, for what can only be filled flat.
    pub(crate) fn gradient_mean(&self, name: &str) -> Option<Color> {
        self.gradients.get(name).and_then(LinearGradient::mean)
    }

    /// Style `key`'s own properties over its parents'.
    fn stated(&self, key: &str) -> Option<Props> {
        let mut keys = chain(key.to_string(), 0, |k| self.styles.get(k).map(|p| p.parent.clone())).into_iter();
        let mut p = self.styles[&keys.next()?].clone();
        for base in keys {
            p.over(&self.styles[&base]);
        }
        Some(p)
    }

    /// The paint of a text frame whose style's key is `key`, if it has any.
    /// Unlike a shape, a frame that names no fill or outline has none.
    pub(crate) fn frame_paint(&self, key: &str, k: f64) -> Option<ShapeStyle> {
        let p = self.stated(key)?;
        let mut style = self.style(key, k)?;
        if p.fill.is_none() {
            (style.fill, style.fill_src, style.gradient, style.fill_alpha) = (None, None, None, None);
        }
        if p.stroke.is_none() {
            (style.stroke, style.stroke_src) = (None, None);
        }
        style.is_painted().then_some(style)
    }

    /// The paint of the graphic style with key `key`, its outline scaled by
    /// `k` (model units per point). `None` when the package defines no such
    /// style.
    pub(crate) fn style(&self, key: &str, k: f64) -> Option<ShapeStyle> {
        let mut p = self.stated(key)?;
        p.over(&self.default);
        let gradient = match p.fill.as_deref() {
            Some("gradient") => p.gradient.as_ref().and_then(|g| self.gradients.get(g)).cloned(),
            _ => None,
        };
        let fill = match p.fill.as_deref() {
            Some("solid") => p.fill_color,
            Some("gradient") => gradient.as_ref().and_then(LinearGradient::mean),
            _ => None,
        };
        // The statement as stated (DCK-006): a direct solid colour as a
        // literal reference, an explicit none distinct from no statement.
        let fill_src = match p.fill.as_deref() {
            Some("solid") => p.fill_color.map(|c| FillSrc::Color(ColorRef::Rgb(c.to_hex()))),
            Some("none") => Some(FillSrc::NoFill),
            _ => None,
        };
        let stroke = match p.stroke.as_deref() {
            // A named ODF dash style is drawn as DrawingML's plain dash.
            Some(kind @ ("solid" | "dash")) => p.stroke_color.map(|color| Stroke {
                color,
                // No width is ODF's hairline: the thinnest line there is.
                width: p.stroke_width_pt.filter(|w| *w > 0.0).map_or(HAIRLINE, |w| w * k),
                dash: if kind == "dash" { LineDash::Dash } else { LineDash::Solid },
            }),
            _ => None,
        };
        let stroke_src = match p.stroke.as_deref() {
            Some("solid") | Some("dash") => p.stroke_color.map(|c| StrokeSrc::Color(ColorRef::Rgb(c.to_hex()))),
            Some("none") => Some(StrokeSrc::NoLine),
            _ => None,
        };
        let glow = match (p.glow_radius_pt, p.glow_color) {
            (Some(r), Some(color)) if r > 0.0 => {
                Some(crate::engine::shape::Glow { radius: r * k, color, alpha: 1.0 - p.glow_transparency.unwrap_or(0.0) })
            }
            _ => None,
        };
        // ODF's defaults where a visible shadow states none: 0.2 cm each
        // way, grey 808080, opaque, unblurred.
        let shadow = (p.shadow.as_deref() == Some("visible")).then(|| crate::engine::shape::Shadow {
            dx: p.shadow_dx_pt.unwrap_or(0.2 / 2.54 * 72.0) * k,
            dy: p.shadow_dy_pt.unwrap_or(0.2 / 2.54 * 72.0) * k,
            blur: p.shadow_blur_pt.unwrap_or(0.0) * k,
            color: p.shadow_color.unwrap_or(Color(0x80, 0x80, 0x80)),
            alpha: p.shadow_opacity.unwrap_or(1.0),
            // LibreOffice keeps a shadow's offset fixed to the page.
            rotate_with_shape: false,
        });
        // A solid fill's opacity; opaque is no statement.
        let fill_alpha = (p.fill.as_deref() == Some("solid")).then_some(p.opacity).flatten().filter(|a| *a < 1.0);
        Some(ShapeStyle { glow, shadow, fill, gradient, stroke, fill_src, stroke_src, fill_alpha })
    }
}

/// An ODF angle: degrees with a unit, or tenths of a degree without one
/// (ODF 1.2's form, which LibreOffice still writes).
fn parse_angle(v: &str) -> f64 {
    let v = v.trim();
    if let Some(d) = v.strip_suffix("deg") {
        return crate::engine::file_number(d.trim()).unwrap_or(0.0);
    }
    if let Some(r) = v.strip_suffix("rad") {
        return crate::engine::file_number(r.trim()).map_or(0.0, f64::to_degrees);
    }
    if let Some(g) = v.strip_suffix("grad") {
        return g.trim().parse::<f64>().map(|g| g * 0.9).unwrap_or(0.0);
    }
    crate::engine::file_number(v).map_or(0.0, |t| t / 10.0)
}

/// The model's shape kind for an ODF shape: a `draw:rect` (rounded when it
/// has a corner radius, `radius` its fraction of the shorter side), a
/// `draw:ellipse`, or a custom shape's `draw:type`.
pub(crate) fn kind_of(element: &str, custom_type: Option<&str>, radius: Option<f64>) -> ShapeKind {
    match element {
        "draw:rect" => match radius {
            Some(r) if r > 0.0 => ShapeKind::RoundRect { radius: r.clamp(0.0, 0.5) },
            _ => ShapeKind::Rect,
        },
        "draw:ellipse" | "draw:circle" => ShapeKind::Ellipse,
        _ => match custom_type.unwrap_or("rectangle") {
            "isosceles-triangle" => ShapeKind::Triangle,
            "diamond" => ShapeKind::Diamond,
            "ellipse" => ShapeKind::Ellipse,
            "rectangle" => ShapeKind::Rect,
            "round-rectangle" => ShapeKind::RoundRect { radius: 1.0 / 6.0 },
            t => match t.strip_prefix("ooxml-") {
                Some(prst) => ShapeKind::from_prst(prst),
                None => ShapeKind::Other(t.to_string()),
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angles_convert_both_ways() {
        for model in [0.0, 45.0, 90.0, 180.0, 270.0, 315.0] {
            let odf = odf_angle(model);
            assert_eq!((90.0 - odf).rem_euclid(360.0), model);
        }
        assert_eq!(odf_angle(90.0), 0.0, "top to bottom is ODF's 0");
        assert_eq!(parse_angle("900"), 90.0);
        assert_eq!(parse_angle("45deg"), 45.0);
        // An angle that is not a number the model can hold is no turn.
        for angle in ["NaN", "inf", "NaNdeg", "infrad", "1e300deg"] {
            assert_eq!(parse_angle(angle), 0.0, "{angle}");
        }
    }

    #[test]
    fn a_style_inherits_from_its_parent_and_the_default() {
        let xml = r##"<office:document-styles>
            <office:styles>
            <draw:gradient draw:name="g1" draw:style="linear" draw:start-color="#000000" draw:end-color="#ffffff" draw:angle="0deg"/>
            <style:default-style style:family="graphic"><style:graphic-properties draw:fill="solid" draw:fill-color="#729fcf" draw:stroke="solid" svg:stroke-color="#3465a4" svg:stroke-width="1pt"/></style:default-style>
            <style:style style:name="parent" style:family="graphic"><style:graphic-properties draw:stroke="none"/></style:style>
            <style:style style:name="a" style:family="graphic" style:parent-style-name="parent"><style:graphic-properties draw:fill-color="#ff0000"/></style:style>
            <style:style style:name="b" style:family="graphic"><style:graphic-properties draw:fill="gradient" draw:fill-gradient-name="g1"/></style:style>
            </office:styles></office:document-styles>"##;
        let mut d = GraphicDefs::default();
        d.read(xml);
        let a = d.style("graphic:a", 1.0).unwrap();
        assert_eq!(a.fill, Some(Color(255, 0, 0)), "own colour, default's solid fill");
        assert_eq!(a.stroke, None, "the parent's no outline");
        let b = d.style("graphic:b", 2.0).unwrap();
        let g = b.gradient.unwrap();
        assert_eq!(g.angle, 90.0);
        assert_eq!(g.stops.len(), 2);
        assert_eq!(b.stroke, Some(Stroke { color: Color(0x34, 0x65, 0xa4), width: 2.0, dash: Default::default() }), "the default's outline, scaled");
        assert!(d.style("graphic:nope", 1.0).is_none());
    }
}
