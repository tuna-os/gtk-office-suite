//! odp_backgrounds.rs — what ODF's pages are filled with.
//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! A page's drawing-page style names its fill: a colour, a gradient
//! (`odp_graphics`) or a picture (`draw:fill-image`), stretched, tiled or
//! placed once. A slide whose style fills it with nothing shows its
//! master's; one that hides it (`presentation:background-visible`) is
//! white.

use std::collections::HashMap;

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

use crate::engine::{BackgroundPaint, BackgroundPicture, FillRect, PictureTile};
use crate::odp::{attr_of as attr, parse_length_pt};
use crate::odp_graphics::GraphicDefs;

/// One drawing-page style's fill, as stated.
#[derive(Clone, Debug, Default)]
struct PageStyle {
    fill: Option<String>,
    color: Option<String>,
    gradient: Option<String>,
    image: Option<String>,
    /// `style:repeat`.
    repeat: Option<String>,
    /// `draw:fill-image-width` and `-height`: a length, or a percentage of
    /// the page.
    size: (Option<String>, Option<String>),
    /// `draw:fill-image-ref-point`, and how far a tile is moved from it, as
    /// fractions of a tile.
    anchor: Option<String>,
    shift: (f64, f64),
    opacity: Option<f64>,
    hides_background: bool,
    hides_objects: bool,
}

fn percent(v: Option<String>) -> Option<f64> {
    Some(crate::engine::file_number(v?.trim().strip_suffix('%')?)? / 100.0)
}

impl PageStyle {
    fn of(e: &BytesStart) -> PageStyle {
        let hides = |what: &str| attr(e, what).as_deref() == Some("false");
        PageStyle {
            fill: attr(e, "draw:fill"),
            color: attr(e, "draw:fill-color").map(|c| c.to_lowercase()),
            gradient: attr(e, "draw:fill-gradient-name"),
            image: attr(e, "draw:fill-image-name"),
            repeat: attr(e, "style:repeat"),
            size: (attr(e, "draw:fill-image-width"), attr(e, "draw:fill-image-height")),
            anchor: attr(e, "draw:fill-image-ref-point"),
            shift: (
                percent(attr(e, "draw:fill-image-ref-point-x")).unwrap_or(0.0),
                percent(attr(e, "draw:fill-image-ref-point-y")).unwrap_or(0.0),
            ),
            opacity: percent(attr(e, "draw:opacity")).map(|o| o.clamp(0.0, 1.0)),
            hides_background: hides("presentation:background-visible"),
            hides_objects: hides("presentation:background-objects-visible"),
        }
    }

    /// Where the picture `path` lies on the page, `scale` model units to
    /// the point.
    fn place(&self, path: String, scale: (f64, f64)) -> BackgroundPicture {
        let alpha = self.opacity.filter(|o| *o < 1.0);
        let page = (960.0, 540.0);
        let natural = crate::image_px::natural_size_pt(&path);
        // No size, or one of nothing, is the picture's own.
        let side = |said: &Option<String>, page: f64, k: f64, natural: Option<f64>| {
            let said = match percent(said.clone()) {
                Some(of) => Some(of * page),
                None => said.as_deref().and_then(parse_length_pt).map(|pt| pt * k),
            };
            said.filter(|v| *v > 0.0).or(natural.map(|pt| pt * k)).filter(|v| *v > 0.0)
        };
        let size = side(&self.size.0, page.0, scale.0, natural.map(|n| n.0)).zip(side(&self.size.1, page.1, scale.1, natural.map(|n| n.1)));
        let (Some((w, h)), false) = (size, self.repeat.as_deref() == Some("stretch")) else {
            return BackgroundPicture { path, fill: FillRect::default(), tile: None, alpha };
        };
        let anchor = self.anchor.as_deref().unwrap_or("center");
        let x = match anchor {
            a if a.ends_with("left") => 0.0,
            a if a.ends_with("right") => page.0 - w,
            _ => (page.0 - w) / 2.0,
        };
        let y = match anchor {
            a if a.starts_with("top") => 0.0,
            a if a.starts_with("bottom") => page.1 - h,
            _ => (page.1 - h) / 2.0,
        };
        if self.repeat.as_deref() == Some("no-repeat") {
            // Once: the same as stretched, inside the page.
            let fill = FillRect { left: x / page.0, top: y / page.1, right: (page.0 - x - w) / page.0, bottom: (page.1 - y - h) / page.1 };
            return BackgroundPicture { path, fill, tile: None, alpha };
        }
        let tile = PictureTile { x: x + self.shift.0 * w, y: y + self.shift.1 * h, w, h };
        BackgroundPicture { path, fill: FillRect::default(), tile: Some(tile), alpha }
    }
}

/// One part's page styles. The two parts are kept apart: each may name a
/// style `dp1`.
#[derive(Debug, Default)]
pub(crate) struct PageStyles {
    styles: HashMap<String, PageStyle>,
}

impl PageStyles {
    /// Collect a part's page styles, and its fill images into `images`.
    pub(crate) fn read(xml: &str, images: &mut HashMap<String, String>) -> PageStyles {
        let mut out = PageStyles::default();
        let mut reader = Reader::from_str(xml);
        let mut style: Option<String> = None;
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.name().as_ref() {
                    "style:style" => style = attr(&e, "style:name"),
                    "style:drawing-page-properties" => {
                        if let Some(name) = style.clone() {
                            out.styles.insert(name, PageStyle::of(&e));
                        }
                    }
                    "draw:fill-image" => {
                        if let (Some(name), Some(href)) = (attr(&e, "draw:name"), attr(&e, "xlink:href")) {
                            images.insert(name, href);
                        }
                    }
                    _ => {}
                },
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        out
    }

    /// Whether a page of style `style` hides its master's objects.
    pub(crate) fn hides_objects(&self, style: Option<&str>) -> bool {
        style.and_then(|n| self.styles.get(n)).is_some_and(|s| s.hides_objects)
    }

    /// The background of a page of style `style`: its colour (a gradient's
    /// average, for what can't draw one), empty for none, and what is drawn
    /// over it. `picture` finds the file of a fill image.
    pub(crate) fn background(
        &self,
        style: Option<&str>,
        graphics: &GraphicDefs,
        scale: (f64, f64),
        picture: &mut dyn FnMut(&str) -> Option<String>,
    ) -> (String, BackgroundPaint) {
        let Some(s) = style.and_then(|n| self.styles.get(n)) else { return Default::default() };
        let mut paint = BackgroundPaint::default();
        let color = match s.fill.as_deref() {
            Some("gradient") => {
                paint.gradient = s.gradient.as_deref().and_then(|g| graphics.gradient(g));
                paint.gradient.as_ref().and_then(|g| g.mean()).map(|c| format!("#{}", c.to_hex().to_lowercase()))
            }
            Some("bitmap") => {
                paint.picture = s.image.as_deref().and_then(picture).map(|path| s.place(path, scale));
                // One seen through lies on white, whatever the master has.
                paint.picture.as_ref().and_then(|p| p.alpha).map(|_| "#ffffff".to_string())
            }
            Some("none") => None,
            _ => s.color.clone(),
        };
        if color.is_none() && paint.picture.is_none() && s.hides_background {
            return ("#ffffff".into(), paint);
        }
        (color.unwrap_or_default(), paint)
    }
}

/// The fill attributes of a page's style: `image` names the fill image its
/// picture is declared as. Empty for a page that states no background.
pub(crate) fn fill_attrs(color: &str, paint: &BackgroundPaint, image: &str, gradients: &[crate::engine::shape::LinearGradient]) -> String {
    let pt = |v: f64| format!("{}pt", (v * 1e4).round() / 1e4);
    if let Some(p) = &paint.picture {
        let place = match &p.tile {
            None => " style:repeat=\"stretch\"".to_string(),
            Some(t) => format!(
                " style:repeat=\"repeat\" draw:fill-image-width=\"{}\" draw:fill-image-height=\"{}\" draw:fill-image-ref-point=\"top-left\" \
                 draw:fill-image-ref-point-x=\"{}%\" draw:fill-image-ref-point-y=\"{}%\"",
                pt(crate::odp::page_x(t.w)),
                pt(crate::odp::page_y(t.h)),
                (t.x / t.w).rem_euclid(1.0) * 100.0,
                (t.y / t.h).rem_euclid(1.0) * 100.0
            ),
        };
        let opacity = p.alpha.map(|a| format!(" draw:opacity=\"{}%\"", (a * 100.0).round())).unwrap_or_default();
        return format!(" draw:fill=\"bitmap\" draw:fill-image-name=\"{image}\"{place}{opacity}");
    }
    if let Some(name) = paint.gradient.as_ref().and_then(|g| crate::odp_graphics::name_in(gradients, g)) {
        return format!(" draw:fill=\"gradient\" draw:fill-gradient-name=\"{name}\"");
    }
    let color = color.trim_start_matches('#');
    if color.len() == 6 {
        return format!(" draw:fill=\"solid\" draw:fill-color=\"#{}\"", color.to_lowercase());
    }
    String::new()
}
