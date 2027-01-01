// odp.rs — OpenDocument Presentation (.odp) read/write for the Decks
// model (roadmap item 7; the LO-native format, like ODT for Letters).
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Slide coordinates are the model's 960x540 units, written as points
// (960pt x 540pt is the standard 16:9 presentation size). Scope:
// text boxes (with per-run bold/italic/underline/size/color), rects,
// circles, speaker notes, slide backgrounds, multi-slide order.
// Fidelity is measured against the Impress oracle, never ported.

use suite_common_core::document::{Run, RunStyle};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::io::Write;

use crate::engine::{Deck, MasterSlide, Slide, SlideObject, Transition};
use suite_common_core::zip_guard::{BoundedArchive, ZipBudget};

const MIMETYPE: &str = "application/vnd.oasis.opendocument.presentation";

// ── Rotation, and the ODF transform convention ───────────────────────
//
// ODF has no rotation attribute. It spells the same thing OOXML spells as
// one `a:xfrm/@rot` as a `draw:transform` list, which entangles rotation
// with position — so writing it needs the exact convention, and the
// convention is not obvious from the spec text.
//
// It was settled by probing Impress rather than by reading the spec. A
// 300x100 rect at (100, 200) that our pptx writer gives `rot="1800000"`
// (30 degrees clockwise) comes back from an Impress pptx-to-odp conversion
// as, in Impress's own units,
//
//     svg:width="7.937cm" svg:height="2.645cm"
//     draw:transform="rotate (-0.523598775598299) translate (3.839cm 3.485cm)"
//
// with `svg:x`/`svg:y` *absent*. Three things follow, and all three were
// checked against a second shape with different geometry in the same file:
//
//   * ODF's angle is radians counter-clockwise where OOXML's `rot` is
//     hundred-thousandths of a degree clockwise, so the ODF angle is the
//     plain negation of our model's degrees — and Impress leaves it
//     negative rather than normalising it into [0, 2pi).
//   * The matrix for `rotate (a)` is
//         x' =  x * cos a + y * sin a
//         y' = -x * sin a + y * cos a
//     which is a counter-clockwise turn in a y-down space, not SVG's
//     `rotate`.
//   * The terms apply left to right, so `rotate (a) translate (t)` maps a
//     local point p to R(a) * p + t. (Right-to-left, SVG's order, puts both
//     probe shapes in the wrong place, so this is not a coin toss.)
//
// The shape's local box is (0, 0)-(w, h), and OOXML rotates about the
// shape's centre, so the translate is `centre - R(a) * (w/2, h/2)`.

/// Apply the ODF `rotate (a)` matrix to a point.
fn rotate_point(a: f64, x: f64, y: f64) -> (f64, f64) {
    let (s, c) = a.sin_cos();
    (x * c + y * s, -x * s + y * c)
}

thread_local! {
    // Points per model unit across and down, for the deck being written:
    // its page (`Deck.page_size`, DCK-006) over the model's 960x540. A deck
    // with no size of its own is written on this writer's 960x540pt page,
    // one point to the unit. `write_bytes` sets it for the length of a write.
    static PAGE: std::cell::Cell<(f64, f64)> = const { std::cell::Cell::new((1.0, 1.0)) };
}

/// The page this writer puts `deck` on, in points: the deck's own size
/// (DCK-006), never a first-master fallback. A deck with no size of its
/// own goes on the writer's 960x540pt page, one point to the unit.
fn page_pt(deck: &Deck) -> (f64, f64) {
    match deck.page_size {
        Some((cx, cy)) if cx > 0.0 && cy > 0.0 => (cx / 12700.0, cy / 12700.0),
        _ => DEFAULT_PAGE_PT,
    }
}

/// Sets `PAGE` for one write, and puts the default back after it.
struct PageScale;

impl PageScale {
    fn set(deck: &Deck) -> PageScale {
        let (w, h) = page_pt(deck);
        PAGE.with(|p| p.set((w / DEFAULT_PAGE_PT.0, h / DEFAULT_PAGE_PT.1)));
        PageScale
    }
}

impl Drop for PageScale {
    fn drop(&mut self) {
        PAGE.with(|p| p.set((1.0, 1.0)));
    }
}

/// A length across the page (or with no direction), from model units to
/// the points written. The reader scales such lengths by the page's width.
pub(crate) fn page_x(v: f64) -> f64 {
    v * PAGE.with(|p| p.get().0)
}

/// A length down the page, from model units to the points written.
pub(crate) fn page_y(v: f64) -> f64 {
    v * PAGE.with(|p| p.get().1)
}

/// Round to a millionth of a point, so a value that came back through the
/// trigonometry above is bit-identical on the next save. Without it
/// `odp_geometry_does_not_drift_across_repeated_saves` would fail on the
/// last digit or two of every rotated shape.
fn snap(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

/// The geometry attributes for a shape whose unrotated box is
/// `(x, y, w, h)` and which the model turns `rotation` degrees clockwise.
///
/// An unrotated shape keeps plain `svg:x`/`svg:y`, both because that is
/// what every reader handles and because it keeps the bytes of the decks
/// this suite has already written unchanged.
fn geometry(x: f64, y: f64, w: f64, h: f64, rotation: f64) -> String {
    let (x, w) = (page_x(x), page_x(w));
    let (y, h) = (page_y(y), page_y(h));
    if rotation == 0.0 {
        return format!(
            "svg:x=\"{x}pt\" svg:y=\"{y}pt\" svg:width=\"{w}pt\" svg:height=\"{h}pt\""
        );
    }
    let a = -rotation.to_radians();
    let (rx, ry) = rotate_point(a, w / 2.0, h / 2.0);
    let (tx, ty) = (x + w / 2.0 - rx, y + h / 2.0 - ry);
    format!(
        "svg:width=\"{w}pt\" svg:height=\"{h}pt\" \
         draw:transform=\"rotate ({a}) translate ({tx}pt {ty}pt)\""
    )
}

/// Split a `draw:transform` value into its `(name, args)` terms.
fn transform_terms(v: &str) -> Option<Vec<(String, Vec<String>)>> {
    let mut terms = Vec::new();
    let mut rest = v.trim();
    while !rest.is_empty() {
        let open = rest.find('(')?;
        let close = rest.find(')')?;
        if close < open {
            return None;
        }
        let name = rest[..open].trim().to_string();
        let args = rest[open + 1..close]
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        terms.push((name, args));
        rest = rest[close + 1..].trim_start();
    }
    Some(terms)
}

/// Recover `(x, y, rotation-degrees)` from a `draw:transform`, given the
/// box size the same element carries in `svg:width`/`svg:height`.
///
/// Returns `None` for a transform this does not fully understand — a
/// `scale` or a `skewX`, which Impress writes for shapes we do not produce
/// — so the caller falls back to `svg:x`/`svg:y` rather than placing the
/// shape somewhere confidently wrong.
fn parse_transform(v: &str, w: f64, h: f64) -> Option<(f64, f64, f64)> {
    let mut angle = 0.0f64;
    // The local centre, carried through the list so its image is the
    // shape's centre on the page.
    let (mut px, mut py) = (w / 2.0, h / 2.0);
    for (name, args) in transform_terms(v)? {
        match (name.as_str(), args.len()) {
            ("rotate", 1) => {
                let a = crate::engine::file_number(&args[0])?;
                (px, py) = rotate_point(a, px, py);
                angle += a;
            }
            ("translate", 1 | 2) => {
                px += parse_length_pt(&args[0])?;
                py += args.get(1).map_or(Some(0.0), |a| parse_length_pt(a))?;
            }
            _ => return None,
        }
    }
    Some((
        snap(px - w / 2.0),
        snap(py - h / 2.0),
        snap((-angle.to_degrees()).rem_euclid(360.0)),
    ))
}

pub(crate) fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// ── Writing ──────────────────────────────────────────────────────────

/// One run as a `text:span`, naming the automatic style it was assigned.
///
/// `prefix` namespaces that style name. `content.xml` and `styles.xml` each
/// carry their own `office:automatic-styles`, but the reader merges both
/// into one map keyed by name — so a master's `T1` in `styles.xml` would
/// quietly redefine a slide's `T1` from `content.xml` and restyle text on
/// an unrelated slide. Masters therefore use their own prefix.
/// Automatic text styles declared in `content.xml`, for slide runs.
const SLIDE_STYLE_PREFIX: &str = "T";

/// Automatic text styles declared in `styles.xml`, for one master's runs.
///
/// Per master rather than one shared set, so two masters using the same
/// index cannot collide either.
fn master_style_prefix(master_idx: usize) -> String {
    format!("MT{}_", master_idx + 1)
}

/// Escaped paragraph text, a line break inside it (`LINE_BREAK`) written
/// as ODF's `text:line-break`.
///
/// ODF reads a tab as a space and several spaces as one, so both are
/// elements of their own.
fn esc_breaks(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("  ") {
        let spaces = rest[at..].len() - rest[at..].trim_start_matches(' ').len();
        out.push_str(&esc(&rest[..at]));
        out.push_str(&format!("<text:s text:c=\"{spaces}\"/>"));
        rest = &rest[at + spaces..];
    }
    out.push_str(&esc(rest));
    out.replace('\t', "<text:tab/>").replace(crate::engine::LINE_BREAK, "<text:line-break/>")
}

fn run_span(run: &Run, style_idx: usize, prefix: &str) -> String {
    let text = esc_breaks(&run.text);
    let look = RunStyle { link: None, ..run.style.clone() };
    let span = if look == RunStyle::default() {
        text
    } else {
        format!("<text:span text:style-name=\"{prefix}{style_idx}\">{text}</text:span>")
    };
    // A linked run is a `text:a` around its span, as Impress writes it (#1998).
    match run.style.link.as_deref().filter(|l| !l.is_empty()) {
        Some(href) => format!("<text:a xlink:type=\"simple\" xlink:href=\"{}\">{span}</text:a>", esc(href)),
        None => span,
    }
}

/// Whether a `text:a`'s `xlink:href` is an address the deck keeps as a
/// link: one with a scheme (`https:`, `mailto:`). A jump inside the deck
/// (`#Slide 2`) or to a file beside it is not kept, and the save warning
/// says so.
pub(crate) fn external_href(href: &str) -> bool {
    match href.split_once(':') {
        Some((scheme, rest)) => {
            !rest.is_empty()
                && scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
                // A drive letter is a path, not a scheme.
                && scheme.len() > 1
        }
        None => false,
    }
}

/// A styled text box's runs as `text:p` elements, one per paragraph.
///
/// The line break inside a run's text is a *paragraph* break and has to be
/// written as one. ODF collapses a literal newline in text content to a
/// space, so emitting one `text:p` containing "Bold one\nplain two" makes
/// Impress read back a single line reading "Bold one plain two" — the break
/// silently gone, which our own reader could not see because it put the
/// newline back when parsing its own single paragraph. The runs-empty path
/// above always split correctly; only the styled one did not.
fn styled_paragraphs(
    runs: &[Run],
    style_of: &dyn Fn(&RunStyle) -> usize,
    prefix: &str,
) -> String {
    let mut out = String::new();
    let mut para = String::new();
    for run in runs {
        let mut pieces = run.text.split('\n');
        if let Some(first) = pieces.next() {
            if !first.is_empty() {
                para.push_str(&run_span(
                    &Run { text: first.to_string(), style: run.style.clone() },
                    style_of(&run.style),
                    prefix,
                ));
            }
        }
        for piece in pieces {
            out.push_str(&format!("<text:p>{para}</text:p>"));
            para.clear();
            if !piece.is_empty() {
                para.push_str(&run_span(
                    &Run { text: piece.to_string(), style: run.style.clone() },
                    style_of(&run.style),
                    prefix,
                ));
            }
        }
    }
    out.push_str(&format!("<text:p>{para}</text:p>"));
    out
}

/// The distinct non-default run styles used by `shapes`, in first-use order.
/// Their position here is the index that names them.
fn distinct_run_styles(shapes: &[SlideObject]) -> Vec<RunStyle> {
    let mut styles: Vec<RunStyle> = Vec::new();
    let mut add = |runs: &[Run]| {
        for r in runs {
            if r.style != RunStyle::default() && !styles.contains(&r.style) {
                styles.push(r.style.clone());
            }
        }
    };
    for obj in shapes {
        match obj {
            SlideObject::TextBox { runs, .. } => add(runs),
            SlideObject::Table { table, .. } => {
                for cell in table.rows.iter().flatten() {
                    add(&cell.runs);
                }
            }
            _ => {}
        }
    }
    styles
}

/// Declare `styles` as `style:family="text"` automatic styles under
/// `prefix`, matching what `run_span` writes for the same prefix.
fn declare_run_styles(styles: &[RunStyle], prefix: &str) -> String {
    let mut out = String::new();
    for (i, st) in styles.iter().enumerate() {
        out.push_str(&format!(
            "<style:style style:name=\"{prefix}{}\" style:family=\"text\">\
             <style:text-properties{}/></style:style>",
            i + 1,
            text_style(st)
        ));
    }
    out
}

/// A text size on the model's slide, in points on the page being written:
/// the inverse of `SlideScale::text_factor`, which the reader applies. The
/// model's slide is 720pt across for its 960 units.
fn file_pt(pt: f64) -> f64 {
    (page_x(pt) * 960.0 / 720.0 * 100.0).round() / 100.0
}

fn text_style(st: &RunStyle) -> String {
    let mut props = String::new();
    if st.bold {
        props.push_str(" fo:font-weight=\"bold\"");
    } else if st.regular {
        // Said, not left out: a table's header may be bold under it.
        props.push_str(" fo:font-weight=\"normal\"");
    }
    if st.italic {
        props.push_str(" fo:font-style=\"italic\"");
    }
    if st.underline {
        props.push_str(" style:text-underline-style=\"solid\"");
    }
    if st.strikethrough {
        props.push_str(" style:text-line-through-style=\"solid\"");
    }
    if let Some(pt) = st.size_pt() {
        props.push_str(&format!(" fo:font-size=\"{}pt\"", file_pt(pt)));
    }
    if let Some(c) = &st.color {
        props.push_str(&format!(" fo:color=\"#{c}\""));
    }
    if let Some(f) = st.font_family.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
        props.push_str(&format!(" fo:font-family=\"{}\"", esc(f)));
    }
    if let Some(c) = st.highlight_color.as_deref().filter(|_| st.highlight) {
        props.push_str(&format!(" fo:background-color=\"#{c}\""));
    }
    if st.caps {
        props.push_str(" fo:text-transform=\"uppercase\"");
    }
    if st.small_caps {
        props.push_str(" fo:font-variant=\"small-caps\"");
    }
    match st.vert_align {
        Some(suite_common_core::document::VertAlign::Superscript) => props.push_str(" style:text-position=\"super 58%\""),
        Some(suite_common_core::document::VertAlign::Subscript) => props.push_str(" style:text-position=\"sub 58%\""),
        None => {}
    }
    if let Some(s) = st.letter_spacing_cpt.filter(|s| *s != 0) {
        props.push_str(&format!(" fo:letter-spacing=\"{}pt\"", file_pt(f64::from(s) / 100.0)));
    }
    props
}

/// One picture the package has to carry: where it goes inside the archive,
/// what it is, and its bytes.
///
/// The odp writer dropped `SlideObject::Image` entirely before this — the
/// pptx path carried pictures and the odp path silently did not, so saving
/// a deck as odp lost every image in it. That is the same writer/reader
/// asymmetry as #716's, and like that one it cost the content on any
/// save-and-reopen, not only on recovery.
struct Media {
    zip_path: String,
    media_type: String,
    bytes: Vec<u8>,
}

/// The extension and media type for a picture: from its extension, or
/// its first bytes when the extension says nothing (see
/// [`crate::image_px::media_type`]). ODF names the type in the manifest,
/// so guessing wrong here is a mislabelled part rather than a missing one.
fn media_type_for(path: &str) -> (&'static str, &'static str) {
    crate::image_px::media_type(path)
}

/// The xml:id of object `i` on slide `si`.
fn object_id(si: usize, i: usize) -> String {
    format!("s{}o{}", si + 1, i + 1)
}

/// `shapes` (the top-level elements `shapes_xml` wrote, one per object)
/// with `draw:id` and `xml:id` on each.
fn with_ids(shapes: &str, count: usize, si: usize) -> String {
    let mut out = String::with_capacity(shapes.len() + count * 40);
    let mut depth = 0usize;
    let mut i = 0usize;
    let bytes = shapes.as_bytes();
    let mut k = 0usize;
    while k < bytes.len() {
        if bytes[k] == b'<' {
            let closing = bytes.get(k + 1) == Some(&b'/');
            // The tag's end, to see whether it closes itself.
            let end = shapes[k..].find('>').map_or(bytes.len(), |e| k + e);
            let self_closing = end > 0 && bytes[end - 1] == b'/';
            if !closing && depth == 0 && i < count {
                let name_end = shapes[k..].find([' ', '>', '/']).map_or(end, |e| k + e);
                out.push_str(&shapes[k..name_end]);
                let id = object_id(si, i);
                out.push_str(&format!(" draw:id=\"{id}\" xml:id=\"{id}\""));
                out.push_str(&shapes[name_end..=end.min(bytes.len() - 1)]);
                i += 1;
                if !self_closing {
                    depth += 1;
                }
                k = end + 1;
                continue;
            }
            if closing {
                depth = depth.saturating_sub(1);
            } else if !self_closing {
                depth += 1;
            }
            out.push_str(&shapes[k..=end.min(bytes.len() - 1)]);
            k = end + 1;
            continue;
        }
        let next = shapes[k..].find('<').map_or(bytes.len(), |n| k + n);
        out.push_str(&shapes[k..next]);
        k = next;
    }
    out
}

/// Emit a page's shapes. Shared by the slides in `content.xml` and the
/// master pages in `styles.xml`, so a shape kind cannot be written on one
/// and forgotten on the other.
///
/// `style_of` names the automatic text style for a run and `prefix`
/// namespaces it (see `run_span`). Both slides and master decorations pass
/// real ones: a master's runs are read back by both formats, so styling
/// them is carrying something that is honoured rather than decoration for
/// our own reader.
/// The automatic graphic styles (`style:family="graphic"`) the shapes in
/// one part use, named `{prefix}{n}` in first-use order.
pub(crate) struct GraphicStyles {
    prefix: String,
    /// Each paint, and how text sits in it (`odp_text::frame_props`).
    styles: Vec<(crate::engine::shape::ShapeStyle, String)>,
    /// The deck's gradients (`odp_graphics::deck_gradients`), which
    /// styles.xml declares and these styles name.
    gradients: Vec<crate::engine::shape::LinearGradient>,
    /// Text boxes' paragraph, list and frame styles, under the same prefix.
    text: crate::odp_text::TextStyles,
    /// Tables' column, row and cell styles.
    tables: crate::odp_table::TableStyles,
    /// Pictures' crops, as `fo:clip` values (named `<prefix>c<n>`).
    clips: Vec<String>,
}

/// `style` with its shadow as LibreOffice keeps one: fixed to the page. A
/// shadow that turns with its shape (pptx `rotWithShape`, the default) has
/// its offset in the shape's frame; turned by the shape's `rotation`
/// (degrees, clockwise) it is the page offset that draws the same (#2335).
fn page_fixed_shadow(style: &crate::engine::shape::ShapeStyle, rotation: f64) -> std::borrow::Cow<'_, crate::engine::shape::ShapeStyle> {
    match style.shadow {
        Some(sh) if sh.rotate_with_shape => {
            let (sin, cos) = rotation.to_radians().sin_cos();
            let mut s = style.clone();
            s.shadow = Some(crate::engine::shape::Shadow {
                dx: sh.dx * cos - sh.dy * sin,
                dy: sh.dx * sin + sh.dy * cos,
                rotate_with_shape: false,
                ..sh
            });
            std::borrow::Cow::Owned(s)
        }
        _ => std::borrow::Cow::Borrowed(style),
    }
}

impl GraphicStyles {
    fn new(prefix: &str, deck: &Deck) -> Self {
        GraphicStyles {
            prefix: prefix.to_string(),
            styles: Vec::new(),
            gradients: crate::odp_graphics::deck_gradients(deck),
            text: crate::odp_text::TextStyles::new(prefix),
            tables: crate::odp_table::TableStyles::new(
                prefix,
                crate::odp_table::DocumentText { font: document_font(deck).to_string(), size_pt: file_pt(18.0) },
            ),
            clips: Vec::new(),
        }
    }

    /// The style of a picture frame cropped by `clip` (`fo:clip`).
    fn clip_name(&mut self, clip: String) -> String {
        let i = match self.clips.iter().position(|c| *c == clip) {
            Some(i) => i,
            None => {
                self.clips.push(clip);
                self.clips.len() - 1
            }
        };
        format!("{}c{}", self.prefix, i + 1)
    }

    /// The style of a shape painted `style`, holding text placed by `text`.
    fn name_of(&mut self, style: &crate::engine::shape::ShapeStyle, text: String) -> String {
        let i = match self.styles.iter().position(|(s, t)| s == style && *t == text) {
            Some(i) => i,
            None => {
                self.styles.push((style.clone(), text));
                self.styles.len() - 1
            }
        };
        format!("{}{}", self.prefix, i + 1)
    }

    /// The `<style:style>` declarations, for `office:automatic-styles`. A
    /// gradient is named: styles.xml declares it (`odp_graphics`).
    fn declare(&self) -> String {
        let text = self.text.declare() + &self.tables.declare();
        self.styles
            .iter()
            .enumerate()
            .map(|(i, (s, text))| {
                let fill = crate::odp_graphics::fill_attrs(s, &self.gradients);
                let stroke = match s.stroke {
                    Some(st) => format!(
                        "draw:stroke=\"solid\" svg:stroke-color=\"#{}\" svg:stroke-width=\"{}pt\"",
                        st.color.to_hex().to_lowercase(),
                        snap(page_x(st.width))
                    ),
                    None => "draw:stroke=\"none\"".to_string(),
                };
                // LibreOffice's glow (#2332): radius, colour and the
                // colour's transparency, the complement of its alpha.
                let glow = match s.glow {
                    Some(g) => format!(
                        " loext:glow-radius=\"{}pt\" loext:glow-color=\"#{}\" loext:glow-transparency=\"{}%\"",
                        snap(page_x(g.radius)),
                        g.color.to_hex().to_lowercase(),
                        ((1.0 - g.alpha) * 100.0).round()
                    ),
                    None => String::new(),
                };
                let shadow = match s.shadow {
                    Some(sh) => format!(
                        " draw:shadow=\"visible\" draw:shadow-offset-x=\"{}pt\" draw:shadow-offset-y=\"{}pt\" \
                         draw:shadow-color=\"#{}\" draw:shadow-opacity=\"{}%\" loext:shadow-blur=\"{}pt\"",
                        snap(page_x(sh.dx)),
                        snap(page_x(sh.dy)),
                        sh.color.to_hex().to_lowercase(),
                        (sh.alpha * 100.0).round(),
                        snap(page_x(sh.blur))
                    ),
                    None => String::new(),
                };
                // Said twice where it may be a placeholder's frame, as
                // odp_text's frame styles are.
                let families = [("", "graphic"), ("pr", "presentation")];
                families[..if text.is_empty() { 1 } else { 2 }]
                    .iter()
                    .map(|(suffix, family)| {
                        format!(
                            "<style:style style:name=\"{}{}{suffix}\" style:family=\"{family}\">\
                             <style:graphic-properties {fill} {stroke}{glow}{shadow}{text}/></style:style>",
                            self.prefix,
                            i + 1
                        )
                    })
                    .collect::<String>()
            })
            .collect::<String>()
            + &self
                .clips
                .iter()
                .enumerate()
                .map(|(i, clip)| {
                    format!(
                        "<style:style style:name=\"{}c{}\" style:family=\"graphic\">\
                         <style:graphic-properties draw:fill=\"none\" draw:stroke=\"none\" fo:clip=\"{clip}\"/></style:style>",
                        self.prefix,
                        i + 1
                    )
                })
                .collect::<String>()
            + &text
    }
}

/// A placeholder frame's `presentation:class` (odp_layouts), and, while
/// it is empty, `presentation:placeholder`. A presentation object takes a
/// presentation style (`PRESENTATION_STYLE`): Impress reads the class as a
/// placeholder only on a frame that has one.
///
/// `frame_style` is the box's frame style (anchor, padding), if it has one:
/// a placeholder names its presentation twin instead of it.
fn frame_attrs(body: &crate::engine::TextBody, text: &str, frame_style: Option<String>) -> String {
    let empty = if text.is_empty() { " presentation:placeholder=\"true\"" } else { "" };
    match (body.placeholder, frame_style) {
        (Some(role), style) => format!(
            " presentation:style-name=\"{}\" presentation:class=\"{}\"{empty}",
            style.map_or(PRESENTATION_STYLE.to_string(), |s| format!("{s}pr")),
            role.to_odf()
        ),
        (None, Some(style)) => format!(" draw:style-name=\"{style}\""),
        (None, None) => String::new(),
    }
}

/// The style of a placeholder's paragraphs that have none of their own:
/// they start at the left. Unsaid, Impress centres a title and a subtitle.
const LEFT_STYLE: &str = "<style:style style:name=\"prDecksLeft\" style:family=\"paragraph\"><style:paragraph-properties fo:text-align=\"start\"/></style:style>";

/// A box's paragraphs, with each mark standing for a page field saved as
/// the field's element.
fn with_page_fields(body: &crate::engine::TextBody, paras: String) -> String {
    let own = body.placeholder.and_then(crate::layouts::Placeholder::odf_field);
    let paras = if body.placeholder.is_some() { paras.replace("<text:p>", "<text:p text:style-name=\"prDecksLeft\">") } else { paras };
    own.into_iter().chain(ANYWHERE_FIELDS).fold(paras, |paras, (mark, xml)| paras.replace(&esc(mark), xml))
}

/// The page fields any text can hold, whatever its frame is for: the mark
/// each is read as on a master, and the element it is saved as.
const ANYWHERE_FIELDS: [(&str, &str); 2] = [
    (crate::page_fields::SLIDE_NUMBER_MARK, "<text:page-number>&lt;number&gt;</text:page-number>"),
    (crate::page_fields::SLIDE_COUNT_MARK, "<text:page-count>&lt;count&gt;</text:page-count>"),
];

/// The presentation style every placeholder frame names: no fill, no
/// outline, as a text box of ours has.
const PRESENTATION_STYLE: &str = "prDecks";

#[expect(clippy::too_many_lines)] // baseline (#2269): remove when split
fn shapes_xml(
    shapes: &[SlideObject],
    style_of: &dyn Fn(&RunStyle) -> usize,
    prefix: &str,
    media: &mut Vec<Media>,
    graphics: &mut GraphicStyles,
) -> Result<String, String> {
    let mut pages = String::new();
        for obj in shapes {
            match obj {
                // A box with a shape of its own is that shape holding the
                // text, as Impress writes one: a custom shape painted by a
                // graphic style.
                SlideObject::TextBox { text, x, y, w, h, rotation, runs, body } if body.frame.is_some() => {
                    let frame = body.frame.as_ref().expect("matched on it");
                    let inner: Vec<String> = if runs.is_empty() {
                        text.split('\n').map(esc_breaks).collect()
                    } else {
                        crate::engine::text_body::paragraphs(runs)
                            .iter()
                            .map(|p| p.iter().map(|r| run_span(r, style_of(&r.style), prefix)).collect())
                            .collect()
                    };
                    let paras = if body.is_plain() {
                        inner.iter().map(|l| format!("<text:p>{l}</text:p>")).collect()
                    } else {
                        graphics.text.paragraphs(body, &inner)
                    };
                    let paras = with_page_fields(body, paras);
                    let placed = crate::odp_text::frame_props(body);
                    let paint = page_fixed_shadow(&frame.style, *rotation);
                    // A placeholder stays one: a frame, painted.
                    if body.placeholder.is_some() && frame.kind == crate::engine::shape::ShapeKind::Rect {
                        let style = graphics.name_of(&paint, placed);
                        pages.push_str(&format!(
                            "<draw:frame {}{}><draw:text-box>{paras}</draw:text-box></draw:frame>",
                            geometry(*x, *y, *w, *h, *rotation),
                            frame_attrs(body, text, Some(style))
                        ));
                        continue;
                    }
                    let gs = graphics.name_of(&paint, placed);
                    let geom = enhanced_geometry(&frame.kind);
                    pages.push_str(&format!(
                        "<draw:custom-shape draw:style-name=\"{gs}\" {}>{paras}{geom}</draw:custom-shape>",
                        geometry(*x, *y, *w, *h, *rotation)
                    ));
                }
                SlideObject::TextBox { text, x, y, w, h, rotation, runs, body } if !body.is_plain() => {
                    // Paragraph styles, lists and the frame's anchor and
                    // padding (odp_text.rs).
                    let inner: Vec<String> = if runs.is_empty() {
                        text.split('\n').map(esc_breaks).collect()
                    } else {
                        crate::engine::text_body::paragraphs(runs)
                            .iter()
                            .map(|p| p.iter().map(|r| run_span(r, style_of(&r.style), prefix)).collect())
                            .collect()
                    };
                    let paras = with_page_fields(body, graphics.text.paragraphs(body, &inner));
                    let style = graphics.text.frame_name(body);
                    pages.push_str(&format!(
                        "<draw:frame {}{}><draw:text-box>{paras}</draw:text-box></draw:frame>",
                        geometry(*x, *y, *w, *h, *rotation),
                        frame_attrs(body, text, style)
                    ));
                }
                SlideObject::TextBox { text, x, y, w, h, rotation, runs, body } => {
                    let inner: String = if runs.is_empty() {
                        text.split('\n')
                            .map(|l| format!("<text:p>{}</text:p>", esc_breaks(l)))
                            .collect()
                    } else {
                        styled_paragraphs(runs, style_of, prefix)
                    };
                    let inner = with_page_fields(body, inner);
                    pages.push_str(&format!(
                        "<draw:frame {}{}>\
                         <draw:text-box>{inner}</draw:text-box></draw:frame>",
                        geometry(*x, *y, *w, *h, *rotation),
                        frame_attrs(body, text, None)
                    ));
                }
                SlideObject::Rect { x, y, w, h, rotation } => {
                    pages.push_str(&format!(
                        "<draw:rect {}/>",
                        geometry(*x, *y, *w, *h, *rotation)
                    ));
                }
                SlideObject::Circle { x, y, r, rotation } => {
                    let (cx, cy, d) = (x - r, y - r, r * 2.0);
                    pages.push_str(&format!(
                        "<draw:ellipse {}/>",
                        geometry(cx, cy, d, d, *rotation)
                    ));
                }
                SlideObject::Table { x, y, w, h, rotation, table } => {
                    // A table in a frame, as Impress writes one (odp_table.rs).
                    let GraphicStyles { tables, text, .. } = &mut *graphics;
                    let (grid, h) = tables.table(table, (*w, *h), file_pt, |cell| {
                        if cell.runs.is_empty() {
                            return "<text:p/>".to_string();
                        }
                        if cell.paras.is_empty() {
                            return styled_paragraphs(&cell.runs, style_of, prefix);
                        }
                        let inner: Vec<String> = crate::engine::text_body::paragraphs(&cell.runs)
                            .iter()
                            .map(|p| p.iter().map(|r| run_span(r, style_of(&r.style), prefix)).collect())
                            .collect();
                        text.paragraphs(&crate::engine::TextBody { paras: cell.paras.clone(), ..Default::default() }, &inner)
                    });
                    pages.push_str(&format!("<draw:frame {}>{grid}</draw:frame>", geometry(*x, *y, *w, h, *rotation)));
                }
                SlideObject::Shape { kind, x, y, w, h, rotation, style } => {
                    use crate::engine::shape::ShapeKind;
                    let at = geometry(*x, *y, *w, *h, *rotation);
                    let gs = graphics.name_of(&page_fixed_shadow(style, *rotation), String::new());
                    pages.push_str(&match kind {
                        ShapeKind::Rect => format!("<draw:rect draw:style-name=\"{gs}\" {at}/>"),
                        ShapeKind::RoundRect { radius } => format!(
                            "<draw:rect draw:style-name=\"{gs}\" draw:corner-radius=\"{}pt\" {at}/>",
                            snap(page_x(radius.clamp(0.0, 0.5) * w.min(*h)))
                        ),
                        ShapeKind::Ellipse => format!("<draw:ellipse draw:style-name=\"{gs}\" {at}/>"),
                        // Impress's names for the other DrawingML presets.
                        other => format!("<draw:custom-shape draw:style-name=\"{gs}\" {at}>{}</draw:custom-shape>", enhanced_geometry(other)),
                    });
                }
                SlideObject::Chart { x, y, w, h, rotation, chart } => {
                    // An embedded chart object, as Impress writes one: a
                    // sub-document of its own whose data is its local
                    // table. Numbered through the package like pictures.
                    use crate::engine::chart;
                    let n = media.iter().filter(|m| m.media_type == chart::ODF_CHART_MEDIA_TYPE).count() + 1;
                    let dir = format!("Object {n}");
                    pages.push_str(&format!(
                        "<draw:frame {}>\
                         <draw:object xlink:href=\"./{dir}\" xlink:type=\"simple\" \
                         xlink:show=\"embed\" xlink:actuate=\"onLoad\"/></draw:frame>",
                        geometry(*x, *y, *w, *h, *rotation)
                    ));
                    media.push(Media { zip_path: format!("{dir}/"), media_type: chart::ODF_CHART_MEDIA_TYPE.into(), bytes: Vec::new() });
                    media.push(Media {
                        zip_path: format!("{dir}/content.xml"),
                        media_type: "text/xml".into(),
                        bytes: chart::odf_chart_content_xml(chart, snap(page_x(*w)), snap(page_y(*h))).into_bytes(),
                    });
                    media.push(Media {
                        zip_path: format!("{dir}/styles.xml"),
                        media_type: "text/xml".into(),
                        bytes: chart::odf_chart_styles_xml().into_bytes(),
                    });
                }
                SlideObject::Image { path, x, y, w, h, rotation, crop } => {
                    // Named by position in the package rather than after
                    // the source file: two decks can hold pictures called
                    // the same thing, and a name taken from the model is a
                    // name from a document we did not write.
                    let (ext, media_type) = media_type_for(path);
                    let zip_path = format!("Pictures/image{}.{ext}", media.len() + 1);
                    let bytes = std::fs::read(path)
                        .map_err(|e| format!("Cannot open image {path}: {e}"))?;
                    // A crop is lengths against the picture's natural
                    // size: `rect(top, right, bottom, left)`.
                    let clip = (!crop.is_none())
                        .then(|| crate::image_px::natural_size(&bytes))
                        .flatten()
                        .map(|(nw, nh)| {
                            graphics.clip_name(format!(
                                "rect({}pt, {}pt, {}pt, {}pt)",
                                snap(crop.top * nh), snap(crop.right * nw), snap(crop.bottom * nh), snap(crop.left * nw)
                            ))
                        });
                    let style = clip.map(|c| format!(" draw:style-name=\"{c}\"")).unwrap_or_default();
                    pages.push_str(&format!(
                        "<draw:frame{style} {}>\
                         <draw:image xlink:href=\"{zip_path}\" xlink:type=\"simple\" \
                         xlink:show=\"embed\" xlink:actuate=\"onLoad\"/></draw:frame>",
                        geometry(*x, *y, *w, *h, *rotation)
                    ));
                    media.push(Media { zip_path, media_type: media_type.to_string(), bytes });
                }
            }
        }
    Ok(pages)
}

fn content_xml(deck: &Deck, media: &mut Vec<Media>) -> Result<String, String> {
    // Distinct run styles across the deck, in first-use order.
    let mut styles: Vec<RunStyle> = Vec::new();
    for slide in &deck.slides {
        for st in distinct_run_styles(&slide.objects) {
            if !styles.contains(&st) {
                styles.push(st);
            }
        }
    }

    let mut auto = declare_run_styles(&styles, SLIDE_STYLE_PREFIX);
    let gradients = crate::odp_graphics::deck_gradients(deck);
    // Per-slide drawing-page styles carry the background fill and the
    // transition.
    for (i, slide) in deck.slides.iter().enumerate() {
        if let Some(props) = drawing_page_props(slide, i, states_fields(deck, slide), &gradients) {
            auto.push_str(&format!(
                "<style:style style:name=\"dp{}\" style:family=\"drawing-page\">\
                 <style:drawing-page-properties{props}/></style:style>",
                i + 1,
            ));
        }
    }

    let style_of = |st: &RunStyle| styles.iter().position(|s| s == st).map(|i| i + 1).unwrap_or(0);

    let mut pages = String::new();
    let mut graphics = GraphicStyles::new("gr", deck);
    let mut decls = crate::odp_fields::Decls::default();
    for (si, slide) in deck.slides.iter().enumerate() {
        let dp_attr = if drawing_page_props(slide, si, states_fields(deck, slide), &gradients).is_some() {
            format!(" draw:style-name=\"dp{}\"", si + 1)
        } else {
            String::new()
        };
        // Omitted rather than written empty when unnamed, matching the
        // pptx writer: the attribute is optional, and `draw:name=""` is a
        // claim that the page is called nothing rather than unnamed.
        let name_attr = if slide.title.trim().is_empty() {
            String::new()
        } else {
            format!(" draw:name=\"{}\"", esc(&slide.title))
        };
        // Its master page, or its layout's own one (odp_layouts), and its
        // layout's page layout. Resolved by stable id (DCK-005): `None`
        // inherits the first master, as before; an unknown id names no
        // master rather than a positional guess.
        let master = deck.master_of(slide);
        let master_attrs = master
            .map(|m| {
                let style = encode_style_name(&m.name);
                let layout = slide.layout_id.and_then(|id| m.layouts.iter().position(|l| l.id == id)).or_else(|| m.plain_layout());
                let page = match layout {
                    Some(j) if crate::odp_layouts::has_look(&m.layouts[j]) => crate::odp_layouts::look_page_name(&style, j),
                    _ => style.clone(),
                };
                let layout_attr = layout
                    .map(|j| format!(" presentation:presentation-page-layout-name=\"{}\"", esc(&crate::odp_layouts::page_layout_name(&style, j))))
                    .unwrap_or_default();
                format!(" draw:master-page-name=\"{}\"{layout_attr}", esc(&page))
            })
            .unwrap_or_default();
        pages.push_str(&format!("<draw:page{name_attr}{dp_attr}{master_attrs}{}>", decls.uses(&slide.fields)));
        let shapes = shapes_xml(&slide.objects, &style_of, SLIDE_STYLE_PREFIX, media, &mut graphics)?;
        if slide.builds.is_empty() {
            pages.push_str(&shapes);
        } else {
            // Builds target their shapes by xml:id: give each object one.
            pages.push_str(&with_ids(&shapes, slide.objects.len(), si));
            // Each build's stable object id maps back to its xml:id here.
            let xml_id = |id: u64| {
                let i = slide.ids.objects.iter().position(|o| *o == id).unwrap_or(0);
                object_id(si, i)
            };
            if let Some(anim) = crate::odp_builds::animations_xml(&slide.builds, xml_id) {
                pages.push_str(&anim);
            }
        }
        if !slide.notes.is_empty() {
            let notes: String = slide
                .notes
                .split('\n')
                .map(|l| format!("<text:p>{}</text:p>", esc(l)))
                .collect();
            pages.push_str(&format!(
                "<presentation:notes><draw:frame presentation:class=\"notes\" \
                 svg:x=\"50pt\" svg:y=\"560pt\" svg:width=\"860pt\" svg:height=\"200pt\">\
                 <draw:text-box>{notes}</draw:text-box></draw:frame></presentation:notes>"
            ));
        }
        pages.push_str("</draw:page>");
    }
    auto.push_str(&graphics.declare());
    auto.push_str(&decls.date_styles());
    let decls = decls.declare();
    auto.push_str(&format!(
        "<style:style style:name=\"{PRESENTATION_STYLE}\" style:family=\"presentation\">\
         <style:graphic-properties draw:fill=\"none\" draw:stroke=\"none\"/></style:style>{LEFT_STYLE}"
    ));

    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <office:document-content \
         xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
         xmlns:draw=\"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0\" \
         xmlns:loext=\"urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0\" \
         xmlns:presentation=\"urn:oasis:names:tc:opendocument:xmlns:presentation:1.0\" \
         xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" \
         xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
         xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" \
         xmlns:number=\"urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0\" \
         xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" \
         xmlns:svg=\"urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0\" \
         xmlns:smil=\"urn:oasis:names:tc:opendocument:xmlns:smil-compatible:1.0\" \
         xmlns:anim=\"urn:oasis:names:tc:opendocument:xmlns:animation:1.0\" \
         xmlns:decks=\"{DECKS_NS}\" \
         xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
         office:version=\"1.2\">\
         <office:automatic-styles>{auto}</office:automatic-styles>\
         <office:body><office:presentation>{decls}{pages}</office:presentation></office:body>\
         </office:document-content>"
    ))
}

// ── Master pages ─────────────────────────────────────────────────────
//
// Decks reads a master from an imported deck and renders it — the canvas
// and the sidebar thumbnails both consult it — but neither writer emitted
// one, so every save handed the reader a package with no master and the
// reader synthesised a white default. An imported deck lost its design on
// the first save, not only on recovery.
//
// ODF puts masters in `styles.xml`, under `office:master-styles`, and each
// `draw:page` names the one it uses with `draw:master-page-name`. The
// writer had no `styles.xml` at all.

/// Escape a master's name into an ODF style token, the way LibreOffice
/// does: anything but an ASCII letter, digit or `-` becomes `_hh_`, so a
/// space is `_20_` and a literal underscore is `_5f_` (which is what keeps
/// the escape unambiguous to decode).
fn encode_style_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '-' {
            out.push(c);
        } else if (c as u32) < 0x100 {
            out.push_str(&format!("_{:02x}_", c as u32));
        } else {
            out.push_str(&format!("_{:x}_", c as u32));
        }
    }
    if out.is_empty() { "Default".into() } else { out }
}

/// The inverse, and tolerant: a token with no escapes, or a stray `_`, is
/// returned as-is rather than dropped.
fn decode_style_name(token: &str) -> String {
    let bytes: Vec<char> = token.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == '_' {
            if let Some(end) = (i + 1..bytes.len()).find(|&j| bytes[j] == '_') {
                let hex: String = bytes[i + 1..end].iter().collect();
                if !hex.is_empty() && hex.len() <= 6 {
                    if let Some(c) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                        out.push(c);
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// The one font an odp's text defaults to: the first master's.
fn document_font(deck: &Deck) -> &str {
    deck.masters.first().map(|m| m.font_family()).unwrap_or(MasterSlide::DEFAULT_FONT)
}

/// `styles.xml` — the page layout, one drawing-page style per master's
/// background, the master pages with their decorations, and the document's
/// default graphic font.
///
/// The font is **document-wide, not per master**, and that is ODF's shape
/// rather than a shortcut here. Converting a pptx that carries a per-master
/// theme font through LibreOffice Impress and reading back the `.odp` it
/// writes shows where Impress puts it:
///
/// ```text
/// <style:default-style style:family="graphic">
///   <style:text-properties style:font-name="Liberation Serif"/>
/// ```
///
/// One default for the document. Decks models one font per master, so a
/// deck whose masters name *different* fonts cannot keep them apart in
/// odp — the first master's font becomes the document's and the rest read
/// back as that one. `masters_keep_their_own_font_in_pptx_but_share_one_in_odp`
/// pins that, so the asymmetry is a recorded property rather than a
/// surprise. Writing per-master presentation styles instead was the
/// alternative, and it was not taken: nothing was found that reads them
/// back, so it would have round-tripped through this reader alone — the
/// exact shape of check this row keeps catching.
fn styles_xml(deck: &Deck, media: &mut Vec<Media>) -> Result<String, String> {
    let (page_w, page_h) = page_pt(deck);
    let mut auto = format!(
        "<style:page-layout style:name=\"PM1\">\
         <style:page-layout-properties fo:page-width=\"{}pt\" fo:page-height=\"{}pt\" \
         style:print-orientation=\"{}\"/></style:page-layout>",
        snap(page_w),
        snap(page_h),
        if page_w >= page_h { "landscape" } else { "portrait" }
    );
    let mut pages = String::new();
    let mut master_graphics = GraphicStyles::new("mgr", deck);
    let mut page_layouts = String::new();
    let gradients = crate::odp_graphics::deck_gradients(deck);
    for (i, master) in deck.masters.iter().enumerate() {
        let fill = crate::odp_backgrounds::fill_attrs(&master.background, &master.background_paint, &master_fill_name(i), &gradients);
        let dp = if fill.is_empty() {
            String::new()
        } else {
            auto.push_str(&format!(
                "<style:style style:name=\"mdp{}\" style:family=\"drawing-page\"><style:drawing-page-properties{fill}/></style:style>",
                i + 1
            ));
            format!(" draw:style-name=\"mdp{}\"", i + 1)
        };
        let mstyles = distinct_run_styles(&master.shapes);
        auto.push_str(&declare_run_styles(&mstyles, &master_style_prefix(i)));
        let style_of = |st: &RunStyle| {
            mstyles.iter().position(|s| s == st).map(|p| p + 1).unwrap_or(0)
        };
        pages.push_str(&format!(
            "<style:master-page style:name=\"{}\" style:page-layout-name=\"PM1\"{dp}>{}\
             </style:master-page>",
            esc(&encode_style_name(&master.name)),
            shapes_xml(&master.shapes, &style_of, &master_style_prefix(i), media, &mut master_graphics)?,
        ));
        // A layout with a look of its own: one more master page, the
        // master's decorations and then the layout's (odp_layouts).
        let style = encode_style_name(&master.name);
        for (j, l) in master.layouts.iter().enumerate().filter(|(_, l)| crate::odp_layouts::has_look(l)) {
            let mut shapes = if l.show_master_shapes { master.shapes.clone() } else { Vec::new() };
            let hides = if l.show_master_shapes { "" } else { " decks:hides-master=\"true\"" };
            shapes.extend(l.shapes.iter().cloned());
            let lstyles = distinct_run_styles(&shapes);
            let prefix = format!("{}L{}", master_style_prefix(i), j + 1);
            auto.push_str(&declare_run_styles(&lstyles, &prefix));
            let style_of = |st: &RunStyle| lstyles.iter().position(|s| s == st).map(|p| p + 1).unwrap_or(0);
            // Its own colour, or all of the master's background.
            let fill = match &l.background {
                Some(own) => crate::odp_backgrounds::fill_attrs(own, &Default::default(), "", &gradients),
                None => fill.clone(),
            };
            let ldp = if fill.is_empty() {
                String::new()
            } else {
                auto.push_str(&format!(
                    "<style:style style:name=\"mdp{}l{}\" style:family=\"drawing-page\"><style:drawing-page-properties{fill}/></style:style>",
                    i + 1,
                    j + 1
                ));
                format!(" draw:style-name=\"mdp{}l{}\"", i + 1, j + 1)
            };
            pages.push_str(&format!(
                "<style:master-page style:name=\"{}\" style:page-layout-name=\"PM1\"{ldp} decks:layout-of=\"{}\" decks:layout=\"{}\"{hides}>{}</style:master-page>",
                esc(&crate::odp_layouts::look_page_name(&style, j)),
                esc(&style),
                j,
                shapes_xml(&shapes, &style_of, &prefix, media, &mut master_graphics)?,
            ));
        }
        page_layouts.push_str(&crate::odp_layouts::page_layouts_xml(master, &style, &page_x, &page_y));
    }
    auto.push_str(&master_graphics.declare());
    auto.push_str(LEFT_STYLE);
    // ODF wants a font it uses declared as well as referenced; Impress
    // writes both, and a reference to an undeclared face is what a
    // conforming reader is entitled to ignore.
    let font = document_font(deck);
    let font_decls = format!(
        "<office:font-face-decls><style:font-face style:name=\"{f}\" \
         svg:font-family=\"&apos;{f}&apos;\"/></office:font-face-decls>",
        f = esc(font)
    );
    let gradients = crate::odp_graphics::gradient_defs(&gradients);
    let fill_images = background_fill_images(deck, media)?;
    let default_style = format!(
        "<style:default-style style:family=\"graphic\">\
         <style:paragraph-properties style:font-independent-line-spacing=\"true\"/>\
         <style:text-properties style:font-name=\"{}\" fo:font-size=\"{}pt\"{}/></style:default-style>",
        esc(font),
        file_pt(18.0),
        crate::odp_fields::language_attrs(&deck.slides)
    );
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <office:document-styles \
         xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
         xmlns:decks=\"{DECKS_NS}\" \
         xmlns:draw=\"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0\" \
         xmlns:loext=\"urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0\" \
         xmlns:presentation=\"urn:oasis:names:tc:opendocument:xmlns:presentation:1.0\" \
         xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" \
         xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
         xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" \
         xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" \
         xmlns:svg=\"urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0\" \
         xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
         office:version=\"1.2\" {PAGE_SIZED_TEXT}>\
         {font_decls}\
         <office:styles>{default_style}{gradients}{fill_images}{page_layouts}</office:styles>\
         <office:automatic-styles>{auto}</office:automatic-styles>\
         <office:master-styles>{pages}</office:master-styles>\
         </office:document-styles>"
    ))
}

/// The manifest, which has to name every part in the package — pictures
/// included. A picture in the archive the manifest does not list is the
/// failure this function exists to prevent: the bytes are there and a
/// conforming reader never looks at them.
fn manifest_xml(media: &[Media]) -> String {
    let mut entries = String::new();
    for m in media {
        entries.push_str(&format!(
            "<manifest:file-entry manifest:full-path=\"{}\" manifest:media-type=\"{}\"/>",
            esc(&m.zip_path),
            esc(&m.media_type),
        ));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <manifest:manifest \
         xmlns:manifest=\"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0\" \
         manifest:version=\"1.2\">\
         <manifest:file-entry manifest:full-path=\"/\" \
         manifest:media-type=\"application/vnd.oasis.opendocument.presentation\"/>\
         <manifest:file-entry manifest:full-path=\"content.xml\" manifest:media-type=\"text/xml\"/>\
         <manifest:file-entry manifest:full-path=\"styles.xml\" manifest:media-type=\"text/xml\"/>\
         {entries}</manifest:manifest>"
    )
}

/// Write the deck as .odp. Builds the whole archive in memory first, then
/// places it atomically — a rename before the ZipWriter flushes its central
/// directory would leave a corrupt archive, so the destination path is
/// never touched until the full buffer is ready (see suite_common_core::
/// atomic_save).
pub fn write(deck: &Deck, path: &str) -> Result<(), String> {
    let bytes = write_bytes(deck)?;
    suite_common_core::atomic_save::atomic_write_bytes(std::path::Path::new(path), &bytes)
}

/// Render the deck to an in-memory .odp buffer without touching disk —
/// shared by the real save path (above) and autosave snapshots.
pub fn write_bytes(deck: &Deck) -> Result<Vec<u8>, String> {
    // Every length goes onto the deck's own page size.
    let _page = PageScale::set(deck);
    let buf = std::io::Cursor::new(Vec::new());
    let mut z = zip::ZipWriter::new(buf);
    z.start_file(
        "mimetype",
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
    )
    .map_err(|e| e.to_string())?;
    z.write_all(MIMETYPE.as_bytes()).map_err(|e| e.to_string())?;
    let opt = zip::write::SimpleFileOptions::default();
    // The XML is built first because building it is what discovers the
    // pictures: the manifest has to list them, and it is written before
    // them in the archive.
    let mut media: Vec<Media> = Vec::new();
    let content = content_xml(deck, &mut media)?;
    let styles = styles_xml(deck, &mut media)?;
    z.start_file("META-INF/manifest.xml", opt).map_err(|e| e.to_string())?;
    z.write_all(manifest_xml(&media).as_bytes()).map_err(|e| e.to_string())?;
    z.start_file("content.xml", opt).map_err(|e| e.to_string())?;
    z.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
    z.start_file("styles.xml", opt).map_err(|e| e.to_string())?;
    z.write_all(styles.as_bytes()).map_err(|e| e.to_string())?;
    for m in &media {
        // An embedded object's directory (its manifest entry names it).
        if m.zip_path.ends_with('/') {
            z.add_directory(m.zip_path.as_str(), opt).map_err(|e| e.to_string())?;
            continue;
        }
        // Stored, not deflated: a PNG or JPEG is already compressed, and
        // deflating it again spends time to grow the archive.
        z.start_file(
            &m.zip_path,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )
        .map_err(|e| e.to_string())?;
        z.write_all(&m.bytes).map_err(|e| e.to_string())?;
    }
    z.finish().map_err(|e| e.to_string()).map(|c| c.into_inner())
}

// ── Reading ──────────────────────────────────────────────────────────

pub(crate) fn parse_length_pt(v: &str) -> Option<f64> {
    let v = v.trim();
    let split = v.find(|c: char| c.is_ascii_alphabetic())?;
    let (num, unit) = v.split_at(split);
    let n = crate::engine::file_number(num)?;
    Some(match unit {
        "pt" => n,
        "cm" => n * 72.0 / 2.54,
        "mm" => n * 72.0 / 25.4,
        "in" => n * 72.0,
        _ => return None,
    })
}

/// One attribute's value, with entities resolved.
///
/// Normalised rather than raw. Most attributes here are style names,
/// numbers and colours where an entity never appears, so reading the bytes
/// verbatim was latent — but a page named `R&D` is escaped in the
/// attribute, and the raw bytes give back `R&amp;D` as the name itself.
/// `attr`, for the sibling ODF modules.
pub(crate) fn attr_of(e: &quick_xml::events::BytesStart, name: &str) -> Option<String> {
    attr(e, name)
}

fn attr(e: &quick_xml::events::BytesStart, name: &str) -> Option<String> {
    e.attributes().filter_map(|a| a.ok()).find_map(|a| {
        if a.key.into_inner() == name {
            a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .ok()
                .map(|v| v.to_string())
        } else {
            None
        }
    })
}

/// The document's default graphic font, from
/// `style:default-style[@style:family="graphic"]/style:text-properties/@style:font-name`.
///
/// Scoped to the `graphic` family on purpose: `style:default-style` appears
/// once per family (paragraph, graphic, table…), and answering with the
/// first `style:text-properties` in the part would return whichever family
/// happens to come first in the file.
fn parse_default_graphic_font(xml: &str) -> Option<String> {
    if xml.is_empty() {
        return None;
    }
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut in_graphic_default = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) if e.name().as_ref() == "style:default-style" => {
                in_graphic_default = attr(e, "style:family").as_deref() == Some("graphic");
            }
            Ok(Event::End(ref e)) if e.name().as_ref() == "style:default-style" => {
                in_graphic_default = false;
            }
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e))
                if in_graphic_default && e.name().as_ref() == "style:text-properties" =>
            {
                let named = attr(e, "style:font-name").or_else(|| attr(e, "fo:font-family"));
                if let Some(f) = named.map(|f| f.trim().trim_matches('\'').to_string()).filter(|f| !f.is_empty()) {
                    return Some(f);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    None
}

/// Decks' own attributes, for what ODF has no word for (Magic Move).
/// Foreign attributes are allowed and ignored by other readers.
const DECKS_NS: &str = "https://tuna-os.org/ns/decks/1.0";

/// On `styles.xml`'s root: text sizes are in points on this page. Decks
/// used to write the model's sizes whatever the page, so its own older
/// files are read as written ([`text_scale`]).
const PAGE_SIZED_TEXT: &str = "decks:text-size=\"page\"";

/// How text sizes in a file with this `styles.xml` map onto the model's
/// slide, or `None` to take them as written: a file Decks saved before
/// [`PAGE_SIZED_TEXT`], on its own page. Only this writer spells that page
/// in points; Impress saving the same deck writes centimetres.
fn text_scale(styles: &str, page_pt: (f64, f64)) -> Option<crate::engine::SlideScale> {
    let old_decks = styles.contains("fo:page-width=\"960pt\"") && !styles.contains(PAGE_SIZED_TEXT);
    (!old_decks).then(|| crate::engine::SlideScale::from_emu(page_pt.0 * 12700.0, page_pt.1 * 12700.0))
}

/// Map the text of every box on `pages` onto the model's slide. In a file
/// of ours a run with no size is the model's default, whatever the page.
fn scale_page_text(pages: &mut [Page], scale: Option<crate::engine::SlideScale>, ours: bool) {
    let Some(scale) = scale else { return };
    for obj in pages.iter_mut().flat_map(|p| p.slide.objects.iter_mut()) {
        let scale_runs = |runs: &mut Vec<Run>| {
            let scaled = scale.text_runs(runs);
            for (run, scaled) in runs.iter_mut().zip(scaled) {
                if !(ours && run.style.size_pt().is_none()) {
                    *run = scaled;
                }
            }
        };
        match obj {
            SlideObject::TextBox { runs, body, .. } => {
                scale_runs(runs);
                *body = scale.text_body(std::mem::take(body));
            }
            SlideObject::Table { table, .. } => {
                table.text_factor = scale.text_body(Default::default()).text_factor;
                for cell in table.rows.iter_mut().flatten() {
                    scale_runs(&mut cell.runs);
                    let paras = std::mem::take(&mut cell.paras);
                    cell.paras = scale.text_body(crate::engine::TextBody { paras, ..Default::default() }).paras;
                    for edge in cell.edges.iter_mut().flatten() {
                        edge.width_pt *= scale.text_factor();
                    }
                }
            }
            _ => {}
        }
    }
}

/// A slide transition as ODF's SMIL transition attributes (ODF 1.2
/// 19.524, on style:drawing-page-properties). Magic Move has none: it is
/// written as a crossfade, which is what LibreOffice then plays, plus
/// `decks:transition` so we read our own Magic Move back.
fn transition_attrs(t: Transition) -> Option<String> {
    let (ty, sub) = match t {
        Transition::None => return None,
        Transition::Fade | Transition::MagicMove => ("fade", "crossfade"),
        Transition::Push => ("pushWipe", "fromRight"),
        Transition::Wipe => ("barWipe", "leftToRight"),
    };
    let magic = if t == Transition::MagicMove { " decks:transition=\"magic-move\"" } else { "" };
    Some(format!(" presentation:transition-speed=\"medium\" smil:type=\"{ty}\" smil:subtype=\"{sub}\"{magic}"))
}

/// The transition `smil:type` (and our own marker) name.
fn transition_of(smil_type: Option<&str>, decks: Option<&str>) -> Transition {
    if decks == Some("magic-move") {
        return Transition::MagicMove;
    }
    match smil_type {
        None => Transition::None,
        Some("pushWipe") | Some("slideWipe") => Transition::Push,
        Some("barWipe") | Some("irisWipe") | Some("clockWipe") => Transition::Wipe,
        Some(_) => Transition::Fade,
    }
}

/// A `draw:enhanced-geometry`'s own paths, when it is not a preset: its
/// enhanced path over its view box (`freeform::from_enhanced_path`).
fn freeform_paths(e: &quick_xml::events::BytesStart) -> Option<Vec<crate::engine::freeform::FreePath>> {
    let ty = attr(e, "draw:type").unwrap_or_default();
    if !matches!(ty.as_str(), "non-primitive" | "ooxml-non-primitive") {
        return None;
    }
    let view: Vec<f64> = attr(e, "svg:viewBox")?.split_whitespace().filter_map(crate::engine::file_number).collect();
    let [_, _, vw, vh] = view.as_slice() else { return None };
    let mut paths = crate::engine::freeform::from_enhanced_path(&attr(e, "draw:enhanced-path")?, *vw, *vh)?;
    // LibreOffice gives each path of a converted shape its own size, and
    // then may leave the view box empty.
    let sizes = attr(e, "drawooo:sub-view-size").unwrap_or_default();
    let sizes: Vec<f64> = sizes.split_whitespace().filter_map(crate::engine::file_number).collect();
    for (path, size) in paths.iter_mut().zip(sizes.as_chunks::<2>().0) {
        if size[0] > 0.0 && size[1] > 0.0 {
            (path.w, path.h) = (size[0], size[1]);
        }
    }
    Some(paths)
}

/// A custom shape's kind: its own paths if it has them, else its preset.
fn custom_kind(shape_type: Option<&str>, paths: Option<Vec<crate::engine::freeform::FreePath>>) -> crate::engine::shape::ShapeKind {
    match paths {
        Some(paths) => crate::engine::shape::ShapeKind::Freeform(paths),
        None => crate::odp_graphics::kind_of("draw:custom-shape", shape_type, None),
    }
}

/// A custom shape's `draw:enhanced-geometry`: Impress's name for its
/// preset, or a freeform's paths as an enhanced path over a 21600 box (the
/// size Impress's own custom shapes use).
fn enhanced_geometry(kind: &crate::engine::shape::ShapeKind) -> String {
    use crate::engine::shape::ShapeKind;
    let ty = match kind {
        ShapeKind::Rect => "rectangle".to_string(),
        ShapeKind::RoundRect { .. } => "round-rectangle".to_string(),
        ShapeKind::Ellipse => "ellipse".to_string(),
        ShapeKind::Triangle => "isosceles-triangle".to_string(),
        ShapeKind::Diamond => "diamond".to_string(),
        ShapeKind::Freeform(paths) => {
            let d = crate::engine::freeform::to_enhanced_path(paths, FREEFORM_VIEW);
            return format!("<draw:enhanced-geometry svg:viewBox=\"0 0 {v} {v}\" draw:type=\"non-primitive\" draw:enhanced-path=\"{d}\"/>", v = FREEFORM_VIEW);
        }
        other => format!("ooxml-{}", other.prst()),
    };
    format!("<draw:enhanced-geometry draw:type=\"{ty}\"/>")
}

/// The view box a freeform's enhanced path is written over.
const FREEFORM_VIEW: f64 = 21600.0;

/// A slide's drawing-page style properties, or `None` when it needs no
/// style (absent background, no transition, shown). A hidden slide needs
/// one even with neither, because Impress's "Hide Slide" lives there
/// (`presentation:visibility`). An explicit white background
/// keeps its style (DCK-006): it is not the absence of one. A background
/// picture fills the page with the fill image `styles.xml` declares for it
/// (`background_fill_images`), stretched or tiled. ODF has no counterpart to
/// pptx's `a:fillRect`, so the picture fills the page exactly.
fn drawing_page_props(slide: &Slide, si: usize, fields: bool, gradients: &[crate::engine::shape::LinearGradient]) -> Option<String> {
    let paint = crate::engine::BackgroundPaint { gradient: slide.background_gradient.clone(), picture: slide.background_picture.clone() };
    let fill = crate::odp_backgrounds::fill_attrs(&slide.background, &paint, &background_fill_name(si), gradients);
    let trans = transition_attrs(slide.transition).unwrap_or_default();
    let visibility = if slide.hidden { " presentation:visibility=\"hidden\"" } else { "" };
    let fields = if fields { crate::odp_fields::display_attrs(&slide.fields) } else { String::new() };
    let props = format!("{fill}{trans}{visibility}{fields}");
    (!props.is_empty()).then_some(props)
}

/// Whether a slide has page fields to speak of: any of its own, or a master
/// that places some, which Impress shows on a slide that doesn't say.
fn states_fields(deck: &Deck, slide: &Slide) -> bool {
    slide.fields != Default::default() || deck.master_of(slide).is_some_and(places_fields)
}

/// Whether a master, or a layout of it, has a page field's frame.
fn places_fields(master: &MasterSlide) -> bool {
    let is_field = |o: &SlideObject| matches!(o, SlideObject::TextBox { body, .. } if body.placeholder.is_some_and(|p| p.odf_field().is_some()));
    master.shapes.iter().chain(master.layouts.iter().flat_map(|l| &l.shapes)).any(is_field)
}

/// The fill image slide `si`'s background picture is declared as.
fn background_fill_name(si: usize) -> String {
    format!("DecksBackground{}", si + 1)
}

/// The fill image master `mi`'s background picture is declared as.
fn master_fill_name(mi: usize) -> String {
    format!("DecksMasterBackground{}", mi + 1)
}

/// `styles.xml`'s fill images, one per slide or master with a background
/// picture, each picture added to the package under `Pictures/`.
fn background_fill_images(deck: &Deck, media: &mut Vec<Media>) -> Result<String, String> {
    let slides = deck.slides.iter().enumerate().map(|(si, s)| (background_fill_name(si), format!("background{}", si + 1), &s.background_picture));
    let masters = deck.masters.iter().enumerate().map(|(mi, m)| (master_fill_name(mi), format!("master{}", mi + 1), &m.background_paint.picture));
    let mut defs = String::new();
    for (name, file, picture) in slides.chain(masters) {
        let Some(picture) = picture else { continue };
        let path = &picture.path;
        let (ext, media_type) = media_type_for(path);
        let zip_path = format!("Pictures/{file}.{ext}");
        let bytes = std::fs::read(path).map_err(|e| format!("Cannot open image {path}: {e}"))?;
        defs.push_str(&format!(
            "<draw:fill-image draw:name=\"{name}\" xlink:href=\"{zip_path}\" xlink:type=\"simple\" \
             xlink:show=\"embed\" xlink:actuate=\"onLoad\"/>"
        ));
        media.push(Media { zip_path, media_type: media_type.to_string(), bytes });
    }
    Ok(defs)
}

/// The drawing-page styles in a part that hide their slide
/// (`presentation:visibility="hidden"`, Impress's "Hide Slide").
fn hidden_pages(xml: &str, hidden: &mut std::collections::HashSet<String>) {
    let mut reader = Reader::from_str(xml);
    let mut cur: Option<String> = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.name().as_ref() {
                "style:style" => cur = attr(&e, "style:name"),
                "style:drawing-page-properties" if attr(&e, "presentation:visibility").as_deref() == Some("hidden") => {
                    hidden.extend(cur.clone());
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

/// Collect the drawing-page transitions a part defines.
/// Called for `content.xml` and again for `styles.xml`, because a
/// master page's background lives in the latter's automatic styles while
/// a slide's lives in the former's.
fn parse_styles(
    xml: &str,
    page_transition: &mut std::collections::HashMap<String, Transition>,
) {
    {
        let mut reader = Reader::from_str(xml);
        let mut cur: Option<(String, String)> = None; // (name, family)
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.name().as_ref() {
                    "style:style" => {
                        cur = attr(&e, "style:name")
                            .zip(attr(&e, "style:family"));
                    }
                    "style:drawing-page-properties" => {
                        if let Some((name, family)) = &cur {
                            if family == "drawing-page" {
                                let t = transition_of(
                                    attr(&e, "smil:type").as_deref(),
                                    attr(&e, "decks:transition").as_deref(),
                                );
                                if t != Transition::None {
                                    page_transition.insert(name.clone(), t);
                                }
                            }
                        }
                    }
                    _ => {}
                },
                // Reset at the style's end so text-properties nested in
                // later siblings (LO's text:list-style levels reuse the
                // same names) can't clobber the real definition.
                Ok(Event::End(e)) if e.name().as_ref() == "style:style" => cur = None,
                Ok(Event::Eof) => break,
                Err(_) => break,
                _ => {}
            }
        }
    }
}

/// One `draw:page` or `style:master-page`, with the master it names.
struct Page {
    slide: Slide,
    uses_master: Option<String>,
    /// The page's `draw:style-name` (its drawing-page style).
    style: Option<String>,
    /// The footer and date declarations a slide names.
    uses_fields: crate::odp_fields::Uses,
    /// A slide's page layout (`presentation:presentation-page-layout-name`).
    page_layout: Option<String>,
    /// A master page that is a layout's look (odp_layouts): its master's
    /// style name and the layout's index.
    layout_of: Option<(String, usize)>,
    /// A layout's look page that leaves the master's decorations out.
    hides_master: bool,
}

/// Start a paragraph in the text box being read. The break between two
/// paragraphs goes inside the runs as well as between the lines, so
/// concatenated run text still equals the box's `text` — the invariant
/// `SlideObject::TextBox` documents, and the one the pptx walker keeps the
/// same way. After a blank first paragraph there is no run to hold the
/// break, so it gets one in `look` (a table's cells see to it themselves).
fn open_paragraph(textbox: &mut Option<(Vec<String>, Vec<Run>)>, paras: &mut Vec<crate::engine::ParaStyle>, para: crate::engine::ParaStyle, look: Option<RunStyle>) {
    if let Some((lines, runs)) = textbox.as_mut() {
        match (runs.last_mut(), look) {
            (Some(last), _) => last.text.push('\n'),
            (None, Some(style)) if !lines.is_empty() => runs.push(Run { text: "\n".into(), style }),
            _ => {}
        }
        lines.push(String::new());
        paras.push(para);
    }
}

/// Append `txt` to the paragraph being read.
fn push_text(textbox: &mut Option<(Vec<String>, Vec<Run>)>, txt: &str, style: RunStyle) {
    if let Some((lines, runs)) = textbox.as_mut() {
        if let Some(last) = lines.last_mut() {
            last.push_str(txt);
        }
        if !txt.is_empty() {
            runs.push(Run { text: txt.to_string(), style });
        }
    }
}

/// What a page-field element is read as. On a master (`at` is `None`), the
/// mark standing for the field, for [`with_page_fields`] to save as the
/// element again: `field` is the frame's own. On a slide, the number itself,
/// as the pptx reader keeps the one PowerPoint cached.
fn page_field_text(element: &str, field: Option<crate::layouts::Placeholder>, at: Option<crate::page_fields::SlidePosition>) -> Option<String> {
    match (at, element) {
        (Some(at), "text:page-number") => Some(at.number.to_string()),
        (Some(at), "text:page-count") => Some(at.count.to_string()),
        (Some(_), _) => None,
        (None, _) => field.and_then(crate::layouts::Placeholder::odf_field).into_iter().chain(ANYWHERE_FIELDS).find_map(|(mark, xml)| {
            let name = xml.trim_start_matches('<').split(['>', '/']).next()?;
            (name == element).then(|| mark.to_string())
        }),
    }
}

/// Walk a part's pages, collecting frames, shapes and notes.
///
/// `page_tag` is `draw:page` for `content.xml` and `style:master-page` for
/// the master pages in `styles.xml` — the two have the same children, so
/// one walker reads both. Reading masters through the same code as slides
/// is the point: a master's decorations came back as nothing while this
/// logic existed only for slides, and any shape the slide walker learns to
/// read the master walker now learns too.
/// The page extent `styles.xml` declares for the *slides*, in points.
///
/// The odp counterpart of `p:sldSz`: coordinates only mean something
/// relative to it, and reading them as points outright is right only for a
/// page of exactly the size our own writer emits (960pt x 540pt). See
/// `SlideScale` in the pptx reader for what that cost.
///
/// A document has several page layouts and taking the first is not good
/// enough: Impress writes the notes layout too, and that one is A4
/// *portrait*, which read a landscape slide as 1.21x wider and 0.48x
/// shorter — non-uniformly wrong, where the bug being fixed was at least
/// uniformly wrong. So the layout is looked up by the name the first
/// `style:master-page` points at, which is the one the slides use.
fn parse_page_size_pt(xml: &str) -> Option<(f64, f64)> {
    if xml.is_empty() {
        return None;
    }
    let mut layouts: std::collections::HashMap<String, (f64, f64)> = Default::default();
    let mut wanted: Option<String> = None;
    let mut cur: Option<String> = None;
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                match e.name().as_ref() {
                    "style:page-layout" => cur = attr(e, "style:name"),
                    "style:page-layout-properties" => {
                        if let Some(name) = cur.clone() {
                            let w = attr(e, "fo:page-width").and_then(|v| parse_length_pt(&v));
                            let h = attr(e, "fo:page-height").and_then(|v| parse_length_pt(&v));
                            if let (Some(w), Some(h)) = (w, h) {
                                if w > 0.0 && h > 0.0 {
                                    layouts.insert(name, (w, h));
                                }
                            }
                        }
                    }
                    // Guarded rather than a nested `if`: the first
                    // master-page wins, and later ones must fall through to
                    // `_` untouched.
                    "style:master-page" if wanted.is_none() => {
                        wanted = attr(e, "style:page-layout-name");
                    }
                    _ => {}
                }
            }
            Ok(Event::End(ref e)) if e.name().as_ref() == "style:page-layout" => cur = None,
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    wanted.and_then(|n| layouts.get(&n).copied())
}

/// The page size our own writer emits, and what reading a length as model
/// units outright assumed.
const DEFAULT_PAGE_PT: (f64, f64) = (960.0, 540.0);

/// The most spaces one `text:s` is read as.
const MAX_SPACES: usize = 1000;

// One argument per kind of style a page's shapes can name, plus the page
// scale and the picture resolver: bundling them would only rename them.
#[allow(clippy::too_many_arguments)]
#[expect(clippy::too_many_lines)] // baseline (#2269): remove when split
fn parse_pages(
    xml: &str,
    page_tag: &str,
    looks: &crate::odp_looks::TextLooks,
    text_defs: &crate::odp_text::TextDefs,
    graphics: &crate::odp_graphics::GraphicDefs,
    tables: &crate::odp_table::TableDefs,
    scale: (f64, f64),
    resolve_image: &mut dyn FnMut(&str) -> Option<String>,
    charts: &std::collections::HashMap<String, crate::engine::chart::ChartData>,
    // Session id counter (DCK-005): every page stamps its slide and
    // objects once at import, so builds name stable ids.
    fresh: &mut u64,
) -> Result<Vec<Page>, String> {
    let mut pages: Vec<Page> = Vec::new();
    let mut uses_master: Option<String> = None;
    let mut page_style: Option<String> = None;
    let mut page_layout: Option<String> = None;
    let mut layout_of: Option<(String, usize)> = None;
    let mut hides_master = false;
    let mut uses_fields = crate::odp_fields::Uses::default();
    let on_master = page_tag == "style:master-page";
    let count = if on_master { 0 } else { xml.matches("<draw:page ").count() + xml.matches("<draw:page>").count() };
    // The frame's `presentation:class`: which placeholder its box fills.
    let mut frame_class: Option<String> = None;
    // On a master, the page field the frame holds, and whether the text
    // inside its element (a sample, in Impress's language) is being skipped.
    let mut page_field: Option<crate::layouts::Placeholder> = None;
    let mut in_field = false;
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut slide: Option<Slide> = None;
    let mut in_notes = false;
    // Current draw:frame geometry and rotation; taken by the text-box
    // inside it.
    let mut frame: Option<(f64, f64, f64, f64, f64)> = None;
    // The frame holds a chart or table we read: its replacement picture,
    // which Impress writes beside the object, is not a second object.
    let mut frame_is_read = false;
    // The table being read (odp_table); its cells' paragraphs go through
    // `textbox`, as a text box's do.
    let mut table: Option<crate::odp_table::TableReader> = None;
    let mut textbox: Option<(Vec<String>, Vec<Run>)> = None; // (lines, runs)
    // The styles the text being read is under: its open spans' and its
    // paragraph's.
    let mut spans: Vec<Option<String>> = Vec::new();
    let mut para_style: Option<String> = None;
    // The open `text:a`'s address, which the runs inside it link to (#1998).
    let mut link: Option<String> = None;
    let mut in_text = false;
    let mut shape_type: Option<String> = None;
    // A custom shape's own paths, when its geometry is not a preset
    // (`draw:type` "non-primitive", as for a freeform).
    let mut shape_paths: Option<Vec<crate::engine::freeform::FreePath>> = None;
    // Paragraph layout of the box being read: the key of the frame's style
    // (`odp_looks::frame_key`),
    // the open `text:list`s' style names, and one style per `text:p`.
    let mut frame_style: Option<String> = None;
    // How the shape itself sets its text.
    let mut shape_text = crate::odp_text::ShapeText::default();
    let mut lists: Vec<Option<String>> = Vec::new();
    let mut paras: Vec<crate::engine::ParaStyle> = Vec::new();
    let body_of = |frame_style: &Option<String>, paras: &mut Vec<crate::engine::ParaStyle>| {
        crate::engine::TextBody { paras: std::mem::take(paras), ..text_defs.frame(frame_style.as_deref(), scale) }
    };
    // The look of the text being read. A table lays its own styles under
    // its cells' (odp_table), so there a run has its spans' alone.
    let run_style = |spans: &[Option<String>], para: &Option<String>, frame: &Option<String>, depth: usize, link: &Option<String>, in_table: bool| {
        let span = spans.iter().rev().flatten().next().map(String::as_str);
        let level = depth.saturating_sub(1).min(8) as u8;
        let place = match in_table {
            true => crate::odp_looks::Place { span, ..Default::default() },
            false => crate::odp_looks::Place { span, paragraph: para.as_deref(), frame: frame.as_deref(), level },
        };
        RunStyle { link: link.clone(), ..looks.run(place) }
    };
    // What the walker's own state says of it.
    macro_rules! look {
        () => {
            run_style(&spans, &para_style, &frame_style, lists.len(), &link, table.is_some())
        };
    }

    macro_rules! para_look {
        () => {{
            let list = lists.iter().flatten().next().map(String::as_str);
            let style = para_style.as_deref();
            let mut para = text_defs.para(style, frame_style.as_deref().filter(|_| table.is_none()), list, lists.len(), scale.0);
            if table.is_none() {
                text_defs.in_shape(&mut para, style, &frame_style, &shape_text);
            }
            para
        }};
    }

    // `svg:x`/`svg:y` place an unrotated shape; a rotated one carries
    // `draw:transform` instead and Impress omits them entirely, so the
    // transform is what has to be believed when both are present.
    // Lengths arrive in points and leave in model units; `scale` is what
    // the page this document declares makes one point worth. The transform
    // is parsed in points and scaled after, so its rotation is untouched.
    let geo = |e: &quick_xml::events::BytesStart| -> (f64, f64, f64, f64, f64) {
        let g = |n: &str| attr(e, n).and_then(|v| parse_length_pt(&v)).unwrap_or(0.0);
        let (w_pt, h_pt) = (g("svg:width"), g("svg:height"));
        let (x_pt, y_pt, rotation) =
            match attr(e, "draw:transform").and_then(|v| parse_transform(&v, w_pt, h_pt)) {
                Some((x, y, rotation)) => (x, y, rotation),
                None => (g("svg:x"), g("svg:y"), 0.0),
            };
        (x_pt * scale.0, y_pt * scale.1, w_pt * scale.0, h_pt * scale.1, rotation)
    };

    // A rect or ellipse with a graphic style is a painted Shape, as on a
    // slide read from pptx; one with none stays the editor's plain kind.
    let styled = |e: &quick_xml::events::BytesStart, element: &str| -> Option<SlideObject> {
        let style = graphics.style(&crate::odp_looks::frame_key(e)?, scale.0)?;
        let (x, y, w, h, rotation) = geo(e);
        let radius = attr(e, "draw:corner-radius")
            .and_then(|v| parse_length_pt(&v))
            .map(|r| r * scale.0 / w.min(h).max(f64::EPSILON));
        let kind = crate::odp_graphics::kind_of(element, None, radius);
        Some(SlideObject::Shape { kind, x, y, w, h, rotation, style })
    };

    let painted = |e: &quick_xml::events::BytesStart, element: &str| {
        styled(e, element).unwrap_or_else(|| {
            let (x, y, w, h, rotation) = geo(e);
            match element {
                "draw:rect" => SlideObject::Rect { x, y, w, h, rotation },
                _ => SlideObject::Circle { x: x + w / 2.0, y: y + h / 2.0, r: w.max(h) / 2.0, rotation },
            }
        })
    };
    // A line, connector, polygon or path (odp_lines).
    let line = |e: &quick_xml::events::BytesStart| -> Option<SlideObject> {
        let (x, y, w, h, rotation) = geo(e);
        let (kind, (lx, ly, lw, lh)) = crate::odp_lines::read(e, (x / scale.0, y / scale.1, w / scale.0, h / scale.1))?;
        let mut style = graphics.style(&crate::odp_looks::frame_key(e)?, scale.0)?;
        // An open one has no inside.
        if !matches!(&kind, crate::engine::shape::ShapeKind::Freeform(paths) if paths.iter().any(|p| p.fill)) {
            (style.fill, style.fill_src, style.gradient, style.fill_alpha) = (None, None, None, None);
        }
        Some(SlideObject::Shape { kind, x: lx * scale.0, y: ly * scale.1, w: lw * scale.0, h: lh * scale.1, rotation, style })
    };
    // The rectangle or ellipse being read, until its text is known.
    let mut drawn: Option<SlideObject> = None;

    // Builds: each object's xml:id (the shape element it came from), and
    // the page's animation tree.
    let mut last_id: Option<String> = None;
    let mut ids: Vec<Option<String>> = Vec::new();
    let mut builds = crate::odp_builds::BuildReader::default();
    const SHAPES: [&str; 5] = ["draw:frame", "draw:rect", "draw:ellipse", "draw:circle", "draw:custom-shape"];
    use crate::odp_lines::ELEMENTS as LINES;

    // A page with nothing on it may be one self-closing element
    // (`<draw:page draw:name="A"/>`): it is read as its start, then its end.
    let mut close_page: Option<quick_xml::events::BytesEnd<'static>> = None;
    loop {
        if let Some(s) = slide.as_ref() {
            while ids.len() < s.objects.len() {
                ids.push(last_id.clone());
            }
        }
        let at = (!on_master).then_some(crate::page_fields::SlidePosition { number: pages.len() + 1, count });
        let event = match close_page.take() {
            Some(end) => Ok(Event::End(end)),
            None => match reader.read_event() {
                Ok(Event::Empty(e)) if e.name().as_ref() == page_tag => {
                    close_page = Some(quick_xml::events::BytesEnd::new(page_tag.to_string()));
                    Ok(Event::Start(e))
                }
                other => other,
            },
        };
        match &event {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if SHAPES.contains(&e.name().as_ref()) || LINES.contains(&e.name().as_ref()) {
                    last_id = attr(e, "xml:id").or_else(|| attr(e, "draw:id"));
                }
                builds.start(e, matches!(event, Ok(Event::Empty(_))));
            }
            Ok(Event::End(_)) => builds.end(),
            _ => {}
        }
        // A table's structure, before the match: a cell is a text box's
        // worth of paragraphs, opened and closed here.
        if let Ok(Event::Start(e)) | Ok(Event::Empty(e)) = &event {
            let empty = matches!(event, Ok(Event::Empty(_)));
            let runs = textbox.as_ref().map_or(0, |(_, runs)| runs.len());
            match (e.name().as_ref(), table.as_mut()) {
                ("table:table", None) if frame.is_some() && slide.is_some() && !in_notes && !empty => {
                    table = Some(crate::odp_table::TableReader::new(e));
                }
                (tag, Some(t)) if tag.starts_with("table:") => {
                    if t.start(e, tables) {
                        textbox = Some((Vec::new(), Vec::new()));
                        paras.clear();
                    }
                }
                ("text:p", Some(t)) => t.paragraph(attr(e, "text:style-name"), runs),
                ("text:span", Some(t)) if !empty => t.span(true, attr(e, "text:style-name"), runs),
                _ => {}
            }
        }
        if let (Ok(Event::End(_)) | Ok(Event::Empty(_)), Some(t)) = (&event, table.as_mut()) {
            let tag = match &event {
                Ok(Event::End(e)) => e.name().as_ref().to_string(),
                Ok(Event::Empty(e)) => e.name().as_ref().to_string(),
                _ => String::new(),
            };
            if t.closes_cell(&tag) {
                let (lines, runs) = textbox.take().unwrap_or_default();
                t.end_cell(&lines, runs, std::mem::take(&mut paras));
            } else if tag == "text:span" && matches!(event, Ok(Event::End(_))) {
                t.span(false, None, textbox.as_ref().map_or(0, |(_, runs)| runs.len()));
            }
            if t.end(&tag) {
                let done = table.take();
                if let (Some(t), Some(s), Some((x, y, w, h, rotation))) = (done, slide.as_mut(), frame) {
                    if let Some(table) = t.finish(tables, text_defs, graphics, (w / scale.0, h / scale.1), scale) {
                        s.objects.push(SlideObject::Table { x, y, w, h, rotation, table });
                        frame_is_read = true;
                    }
                }
            }
        }
        match event {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                tag if tag == page_tag => {
                    ids.clear();
                    last_id = None;
                    builds = Default::default();
                    // A slide is named by draw:name; a master page by its
                    // style:name, which is an ODF style token and so is
                    // escaped (LibreOffice writes "Title_20_Slide").
                    uses_master = attr(e, "draw:master-page-name");
                    page_style = attr(e, "draw:style-name");
                    uses_fields = crate::odp_fields::Uses::of(e);
                    page_layout = attr(e, "presentation:presentation-page-layout-name");
                    layout_of = attr(e, "decks:layout-of").zip(attr(e, "decks:layout").and_then(|j| j.parse().ok()));
                    hides_master = attr(e, "decks:hides-master").as_deref() == Some("true");
                    slide = Some(Slide { hidden: false, fields: Default::default(),
                        title: attr(e, "draw:name")
                            .or_else(|| attr(e, "style:name").map(|n| decode_style_name(&n)))
                            .unwrap_or_default(),
                        // Read from the page's style by whoever asked
                        // for the pages; absence stays empty (inherits),
                        // never white smuggled in at import (DCK-006).
                        background: String::new(),
                        background_picture: None,
                        background_gradient: None,
                        objects: vec![],
                        notes: String::new(),
                        master_id: None,
                        transition: Default::default(),
                        builds: Vec::new(),
                        ids: Default::default(),
                        layout_id: None,
                    });
                }
                "presentation:notes" => in_notes = true,
                "draw:frame" => {
                    frame = Some(geo(e));
                    frame_is_read = false;
                    // A placeholder frame's style is its presentation style.
                    frame_style = crate::odp_looks::frame_key(e);
                    shape_text = crate::odp_text::ShapeText::of(e);
                    frame_class = attr(e, "presentation:class");
                    page_field = frame_class
                        .as_deref()
                        .filter(|_| on_master)
                        .and_then(crate::layouts::Placeholder::page_field);
                }
                "text:list" => lists.push(attr(e, "text:style-name")),
                // A picture takes its geometry from the frame around it,
                // the way a text box does. `xlink:href` names a part inside
                // this package; the resolver turns it into something the
                // model can point at, and it is injected so that unpacking
                // a picture stays the caller's business rather than this
                // walker's.
                //
                // We write `<draw:image/>` empty and Impress writes it with
                // a caption paragraph inside, so it arrives as a Start
                // there and as an Empty here. Handling only one of the two
                // is how a picture survives our own round trip and vanishes
                // out of an Impress-written deck, which is why both arms
                // carry this.
                "draw:image" => {
                    if let (Some(s2), false, false, Some((x, y, w, h, rotation))) =
                        (slide.as_mut(), in_notes, frame_is_read, frame)
                    {
                        if let Some(path) =
                            attr(e, "xlink:href").and_then(|href| resolve_image(&href))
                        {
                            let crop = frame_style
                                .as_deref()
                                .zip(crate::image_px::natural_size_pt(&path))
                                .and_then(|(name, natural)| graphics.crop(name, natural))
                                .unwrap_or_default();
                            s2.objects.push(SlideObject::Image { path, x, y, w, h, rotation, crop });
                        }
                    }
                }
                "draw:object" => {
                    if let (Some(s2), false, Some((x, y, w, h, rotation))) = (slide.as_mut(), in_notes, frame) {
                        if let Some(chart) = attr(e, "xlink:href").and_then(|h| charts.get(object_key(&h)).cloned()) {
                            s2.objects.push(SlideObject::Chart { x, y, w, h, rotation, chart });
                            frame_is_read = true;
                        }
                    }
                }
                "draw:text-box" => {
                    textbox = Some((Vec::new(), Vec::new()));
                    paras.clear();
                }
                // Impress converts pptx text boxes to custom-shapes with
                // text:p directly inside (no draw:text-box wrapper).
                "draw:custom-shape" => {
                    frame = Some(geo(e));
                    frame_style = crate::odp_looks::frame_key(e);
                    shape_text = crate::odp_text::ShapeText::of(e);
                    textbox = Some((Vec::new(), Vec::new()));
                    paras.clear();
                    shape_type = None;
                    shape_paths = None;
                }
                "draw:enhanced-geometry" => {
                    if let Some(t) = attr(e, "draw:type") {
                        shape_type = Some(t);
                    }
                    shape_paths = freeform_paths(e);
                }
                "text:p" => {
                    para_style = attr(e, "text:style-name");
                    spans.clear();
                    let para = para_look!();
                    open_paragraph(&mut textbox, &mut paras, para, table.is_none().then(|| look!()));
                    in_text = true;
                }
                "text:span" => spans.push(attr(e, "text:style-name")),
                "text:a" => link = attr(e, "xlink:href").filter(|h| external_href(h)),
                name if in_text && page_field_text(name, page_field, at).is_some() => {
                    push_text(&mut textbox, &page_field_text(name, page_field, at).unwrap_or_default(), look!());
                    in_field = true;
                }
                // These too may hold text, and are closed with it. Lines
                // may as well, but the model's can't.
                tag @ ("draw:rect" | "draw:ellipse" | "draw:circle") => {
                    frame = Some(geo(e));
                    frame_style = crate::odp_looks::frame_key(e);
                    shape_text = crate::odp_text::ShapeText::of(e);
                    textbox = Some((Vec::new(), Vec::new()));
                    paras.clear();
                    let tag = if tag == "draw:rect" { tag } else { "draw:ellipse" };
                    drawn = Some(painted(e, tag));
                }
                tag if LINES.contains(&tag) => {
                    if let (Some(s), false) = (slide.as_mut(), in_notes) {
                        s.objects.extend(line(e));
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(ref e)) => match e.name().as_ref() {
                // A line break inside the paragraph: a run of its own, in
                // the span's look, so text and runs stay one string.
                name if in_text && page_field_text(name, page_field, at).is_some() => {
                    push_text(&mut textbox, &page_field_text(name, page_field, at).unwrap_or_default(), look!());
                }
                "text:line-break" if in_text => push_text(&mut textbox, &crate::engine::LINE_BREAK.to_string(), look!()),
                "text:tab" if in_text => push_text(&mut textbox, "\t", look!()),
                "text:s" if in_text => {
                    let n = attr(e, "text:c").and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).min(MAX_SPACES);
                    push_text(&mut textbox, &" ".repeat(n), look!());
                }
                // An empty paragraph, `<text:p/>`: how Impress writes a
                // blank line. It is a paragraph all the same.
                "text:p" => {
                    para_style = attr(e, "text:style-name");
                    spans.clear();
                    let para = para_look!();
                    open_paragraph(&mut textbox, &mut paras, para, table.is_none().then(|| look!()));
                }
                "draw:enhanced-geometry" => {
                    if let Some(t) = attr(e, "draw:type") {
                        shape_type = Some(t);
                    }
                    shape_paths = freeform_paths(e);
                }
                tag @ ("draw:rect" | "draw:ellipse" | "draw:circle") => {
                    if let (Some(s), false) = (slide.as_mut(), in_notes) {
                        s.objects.push(painted(e, if tag == "draw:rect" { tag } else { "draw:ellipse" }));
                    }
                }
                tag if LINES.contains(&tag) => {
                    if let (Some(s), false) = (slide.as_mut(), in_notes) {
                        s.objects.extend(line(e));
                    }
                }
                // The empty form, which is what this writer emits — see the
                // Start arm above for why both are needed.
                "draw:image" => {
                    if let (Some(s2), false, false, Some((x, y, w, h, rotation))) =
                        (slide.as_mut(), in_notes, frame_is_read, frame)
                    {
                        if let Some(path) =
                            attr(e, "xlink:href").and_then(|href| resolve_image(&href))
                        {
                            let crop = frame_style
                                .as_deref()
                                .zip(crate::image_px::natural_size_pt(&path))
                                .and_then(|(name, natural)| graphics.crop(name, natural))
                                .unwrap_or_default();
                            s2.objects.push(SlideObject::Image { path, x, y, w, h, rotation, crop });
                        }
                    }
                }
                // The empty form, which is what this writer emits.
                "draw:object" => {
                    if let (Some(s2), false, Some((x, y, w, h, rotation))) = (slide.as_mut(), in_notes, frame) {
                        if let Some(chart) = attr(e, "xlink:href").and_then(|h| charts.get(object_key(&h)).cloned()) {
                            s2.objects.push(SlideObject::Chart { x, y, w, h, rotation, chart });
                            frame_is_read = true;
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Text(ref t)) => {
                if in_text && !in_field {
                    let txt = crate::engine::unescape_text(t);
                    push_text(&mut textbox, &txt, look!());
                }
            }
            Ok(Event::GeneralRef(ref r)) => {
                if in_text && !in_field {
                    let txt = crate::engine::resolve_general_ref(r);
                    push_text(&mut textbox, &txt, look!());
                }
            }
            Ok(Event::End(ref e)) => match e.name().as_ref() {
                name if in_field && page_field_text(name, page_field, at).is_some() => in_field = false,
                "text:p" => in_text = false,
                "text:list" => {
                    lists.pop();
                }
                "text:span" => {
                    spans.pop();
                }
                "text:a" => link = None,
                "draw:text-box" => {
                    if let (Some((lines, runs)), Some((x, y, w, h, rotation))) =
                        (textbox.take(), frame)
                    {
                        let text = lines.join("\n");
                        if let Some(s) = slide.as_mut() {
                            if in_notes {
                                s.notes = text;
                            } else {
                                // Every box keeps its runs. This used to
                                // drop them for anything multi-paragraph,
                                // "matching the pptx reader" — which is to
                                // say both readers lost a styled multi-line
                                // box's styling, one by discarding it and
                                // the other by never reading it.
                                let mut body = body_of(&frame_style, &mut paras);
                                body.frame = frame_style
                                    .as_deref()
                                    .and_then(|key| graphics.frame_paint(key, scale.0))
                                    .map(|style| crate::engine::text_body::Frame { kind: crate::engine::shape::ShapeKind::Rect, style });
                                body.placeholder = page_field.or_else(|| frame_class.as_deref().and_then(crate::layouts::Placeholder::from_odf));
                                s.objects.push(SlideObject::TextBox { text, x, y, w, h, rotation, runs, body });
                            }
                        }
                    }
                }
                "draw:frame" => {
                    frame = None;
                    frame_class = None;
                    page_field = None;
                }
                "draw:rect" | "draw:ellipse" | "draw:circle" => {
                    if let (Some((lines, runs)), Some((x, y, w, h, rotation)), Some(shape), Some(s), false) =
                        (textbox.take(), frame.take(), drawn.take(), slide.as_mut(), in_notes)
                    {
                        let text = lines.join("\n");
                        s.objects.push(match shape {
                            _ if text.is_empty() => shape,
                            SlideObject::Shape { kind, style, .. } => {
                                let mut body = body_of(&frame_style, &mut paras);
                                body.frame = style.is_painted().then_some(crate::engine::text_body::Frame { kind, style });
                                SlideObject::TextBox { text, x, y, w, h, rotation, runs, body }
                            }
                            _ => SlideObject::TextBox { text, x, y, w, h, rotation, runs, body: body_of(&frame_style, &mut paras) },
                        });
                    }
                }
                "draw:custom-shape" => {
                    if let (Some((lines, runs)), Some((x, y, w, h, rotation))) =
                        (textbox.take(), frame.take())
                    {
                        let text = lines.join("\n");
                        if let Some(s) = slide.as_mut() {
                            if in_notes {
                                if !text.is_empty() {
                                    s.notes = text;
                                }
                            } else if !text.is_empty() {
                                let mut body = body_of(&frame_style, &mut paras);
                                // The shape the text sits in, when it is
                                // painted (a text box Impress converted is a
                                // custom shape painted with nothing).
                                body.frame = frame_style
                                    .as_deref()
                                    .and_then(|n| graphics.style(n, scale.0))
                                    .filter(crate::engine::shape::ShapeStyle::is_painted)
                                    .map(|style| crate::engine::text_body::Frame {
                                        kind: custom_kind(shape_type.as_deref(), shape_paths.take()),
                                        style,
                                    });
                                s.objects.push(SlideObject::TextBox { text, x, y, w, h, rotation, runs, body });
                            } else if let Some(style) = frame_style.as_deref().and_then(|n| graphics.style(n, scale.0)) {
                                let kind = custom_kind(shape_type.as_deref(), shape_paths.take());
                                s.objects.push(SlideObject::Shape { kind, x, y, w, h, rotation, style });
                            } else if shape_type.as_deref().is_some_and(|t| t.contains("ellipse")) {
                                let r = (w.max(h)) / 2.0;
                                s.objects.push(SlideObject::Circle { x: x + w / 2.0, y: y + h / 2.0, r, rotation });
                            } else {
                                s.objects.push(SlideObject::Rect { x, y, w, h, rotation });
                            }
                        }
                    }
                    shape_type = None;
                }
                "presentation:notes" => in_notes = false,
                tag if tag == page_tag => {
                    if let Some(mut s) = slide.take() {
                        while ids.len() < s.objects.len() {
                            ids.push(last_id.clone());
                        }
                        // Stable ids, minted once at import from the
                        // session space (DCK-005); the builds below name
                        // these, never positions.
                        s.ids.slide = *fresh;
                        *fresh += 1;
                        for _ in &s.objects {
                            s.ids.objects.push(*fresh);
                            *fresh += 1;
                        }
                        let xml_ids: Vec<(String, u64)> = ids.iter().zip(s.ids.objects.iter().copied()).filter_map(|(x, id)| x.clone().map(|x| (x, id))).collect();
                        s.builds = builds.builds(&xml_ids);
                        pages.push(Page {
                            slide: s,
                            uses_master: uses_master.take(),
                            style: page_style.take(),
                            uses_fields: std::mem::take(&mut uses_fields),
                            page_layout: page_layout.take(),
                            layout_of: layout_of.take(),
                            hides_master,
                        });
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("XML parse error: {e}")),
            _ => {}
        }
    }
    Ok(pages)
}

/// An embedded object's name from the `xlink:href` that names it:
/// "./Object 1" and "Object 1/" are both "Object 1".
fn object_key(href: &str) -> &str {
    href.trim_start_matches("./").trim_end_matches('/')
}

/// Every embedded chart object in the package we can draw, by name: an
/// `Object N/content.xml` holding an ODF chart. Read on the package's
/// budget, like every other part.
fn read_chart_objects(
    zip: &mut zip::ZipArchive<std::fs::File>,
    budget: &mut ZipBudget,
) -> std::collections::HashMap<String, crate::engine::chart::ChartData> {
    let names: Vec<String> = zip
        .file_names()
        .filter_map(Result::ok)
        .filter(|n| n.ends_with("/content.xml") && n.matches('/').count() == 1)
        .map(|n| n.into_owned())
        .collect();
    let mut out = std::collections::HashMap::new();
    for name in names {
        let Ok(xml) = zip.part_to_string(&name, budget) else { continue };
        if let Some(chart) = crate::engine::chart::parse_odf_chart(&xml) {
            out.insert(name.trim_end_matches("/content.xml").to_string(), chart);
        }
    }
    out
}

/// Unpack one picture from the package and hand back a path the model can
/// point at.
///
/// It goes to an unpredictable file in the process's private media cache,
/// deliberately. The pptx reader had this wrong once (gh-268): it wrote to
/// `/tmp/decks_img_<id>.<ext>` where both the middle and the suffix came
/// from the document, so a crafted package could steer the write through
/// `..` or a pre-created symlink. The cache directory is created
/// exclusively with mode 0700 and nothing in a path comes from the
/// document. The file outlives this call because the model reads it back
/// later; it lives as long as the process, identical pictures share one
/// file, and the next process sweeps the directory once this one is gone
/// (#455) — so reopening a deck no longer leaves a file per picture.
///
/// `href` is document-controlled, so it may only name an entry of *this*
/// archive: the bytes come from `part_to_bytes`, which resolves inside the
/// zip and draws on the same read budget as the XML parts, so a picture
/// cannot be the hole a decompression bomb comes through (#442).
fn extract_picture(
    href: &str,
    zip: &mut zip::ZipArchive<std::fs::File>,
    budget: &mut ZipBudget,
) -> Option<String> {
    let href = href.trim_start_matches("./");
    if href.is_empty() || href.starts_with("../") || href.contains("://") {
        return None;
    }
    let bytes = zip.part_to_bytes(href, budget).ok()?;
    let kept = suite_common_core::media_cache::persist(&bytes).ok()?;
    Some(kept.to_string_lossy().to_string())
}

/// Read an .odp into a Deck.
#[expect(clippy::too_many_lines)] // baseline (#2269): remove when split
pub fn read(path: &str) -> Result<Deck, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    // Bounded like every other package read: an ODP is an untrusted
    // download, and content.xml is the part a bomb would hide in (#442).
    let mut budget = ZipBudget::default();
    budget.check_entry_count(zip.len())?;
    let content = crate::odp_looks::with_font_families(zip.part_to_string("content.xml", &mut budget).map_err(|e| {
        if e.is_missing() { "no content.xml — not an ODP?".to_string() } else { e.to_string() }
    })?);

    // First pass: text styles and drawing-page backgrounds, from both
    // parts — styles.xml is optional, and a deck we wrote before masters
    // existed has none.
    let styles = crate::odp_looks::with_font_families(zip.optional_part_to_string("styles.xml", &mut budget));
    let ours = styles.contains(PAGE_SIZED_TEXT);
    let mut text_looks = crate::odp_looks::TextLooks::default();
    text_looks.read(&styles, !ours);
    text_looks.read(&content, false);
    let mut images = std::collections::HashMap::new();
    let slide_styles = crate::odp_backgrounds::PageStyles::read(&content, &mut images);
    let master_styles = crate::odp_backgrounds::PageStyles::read(&styles, &mut images);
    let mut page_transition: std::collections::HashMap<String, Transition> = Default::default();
    parse_styles(&content, &mut page_transition);
    parse_styles(&styles, &mut page_transition);
    let mut text_defs = crate::odp_text::TextDefs::new(ours);
    text_defs.read(&content);
    text_defs.read(&styles);
    let mut graphic_defs = crate::odp_graphics::GraphicDefs::default();
    graphic_defs.read(&styles);
    graphic_defs.read(&content);
    let mut table_defs = crate::odp_table::TableDefs::default();
    table_defs.read(&styles);
    table_defs.read(&content);

    // One font for the whole document — see `styles_xml` for why ODF has
    // no per-master one to read. Every master gets it, so a deck saved and
    // reopened as odp renders in the font it was saved with even though
    // masters can no longer differ.
    // Read before any coordinate, since every one of them is relative to it.
    let page_pt = parse_page_size_pt(&styles).unwrap_or(DEFAULT_PAGE_PT);
    let scale = (960.0 / page_pt.0, 540.0 / page_pt.1);
    // The page size, kept once on the deck for a pptx save (12700 EMU to
    // the point, DCK-006). This writer's own page is 960x540pt, left as
    // the default.
    let page_size = (page_pt != DEFAULT_PAGE_PT).then_some((page_pt.0 * 12700.0, page_pt.1 * 12700.0));

    // Absence stays empty (draw-time Sans): never Sans at import (DCK-006).
    let doc_font = parse_default_graphic_font(&styles).unwrap_or_default();

    let charts = read_chart_objects(&mut zip, &mut budget);

    // Second pass: the master pages, then the slides that name them.
    // Stable ids minted once at import (DCK-005): one counter for the
    // whole package, shared by every `parse_pages` call below.
    let mut fresh = 1u64;
    let mut masters: Vec<MasterSlide> = Vec::new();
    let mut master_idx_by_name: std::collections::HashMap<String, usize> = Default::default();
    let text = text_scale(&styles, page_pt);
    if ours {
        table_defs.written_with(crate::odp_table::DocumentText { font: doc_font.clone(), size_pt: 18.0 * page_pt.0 / 720.0 });
    }
    let mut master_pages = {
        let mut resolve = |href: &str| extract_picture(href, &mut zip, &mut budget);
        parse_pages(&styles, "style:master-page", &text_looks, &text_defs, &graphic_defs, &table_defs, scale, &mut resolve, &charts, &mut fresh)?
    };
    scale_page_text(&mut master_pages, text, ours);
    let fill_picture = |name: &str, zip: &mut zip::ZipArchive<std::fs::File>, budget: &mut ZipBudget| images.get(name).and_then(|href| extract_picture(href, zip, budget));
    for page in &mut master_pages {
        let (color, paint) = master_styles.background(page.style.as_deref(), &graphic_defs, scale, &mut |name| fill_picture(name, &mut zip, &mut budget));
        (page.slide.background, page.slide.background_gradient, page.slide.background_picture) = (color, paint.gradient, paint.picture);
    }
    // Layouts (odp_layouts): the page layouts, each master's own (or, in a
    // file we didn't write, every one), and the master pages that are a
    // layout's look.
    let page_layouts = crate::odp_layouts::read_page_layouts(&styles, scale);
    let tagged = page_layouts.iter().any(|p| p.master.is_some());
    let mut looks: Vec<Page> = Vec::new();
    // Per master: its page layouts' style names, in its layouts' order.
    let mut layout_names: Vec<Vec<String>> = Vec::new();
    for page in master_pages {
        if page.layout_of.is_some() {
            looks.push(page);
            continue;
        }
        let style = page.slide.title.clone();
        let mine: Vec<&crate::odp_layouts::PageLayout> = page_layouts
            .iter()
            .filter(|p| if tagged { p.master.as_deref().map(decode_style_name).as_deref() == Some(style.as_str()) } else { true })
            .collect();
        layout_names.push(mine.iter().map(|p| p.name.clone()).collect());
        master_idx_by_name.insert(page.slide.title.clone(), masters.len());
        masters.push(MasterSlide {
            // Stamped with the session id below; 0 is never stored.
            id: 0,
            name: page.slide.title,
            background: page.slide.background,
            background_paint: crate::engine::BackgroundPaint { gradient: page.slide.background_gradient, picture: page.slide.background_picture },
            default_font: doc_font.clone(),
            shapes: page.slide.objects,
            // ODP has no theme parts: resolves against the default.
            theme_id: None,
            color_map: Default::default(),
            layouts: mine.into_iter().map(|p| p.layout.clone()).collect(),
        });
        // Stable master, layout and placeholder ids, minted once at
        // import from the same session space as the slides.
        let mi = masters.len() - 1;
        {
            let m = &mut masters[mi];
            m.id = fresh;
            fresh += 1;
            for l in m.layouts.iter_mut() {
                l.id = fresh;
                fresh += 1;
                for p in l.placeholders.iter_mut() {
                    p.id = fresh;
                    fresh += 1;
                }
            }
        }
    }
    // A layout's look page: the master's decorations, then the layout's.
    let mut look_slot: std::collections::HashMap<String, (usize, usize)> = Default::default();
    for page in looks {
        let Some((of, j)) = page.layout_of.clone() else { continue };
        let Some(&mi) = master_idx_by_name.get(&decode_style_name(&of)) else { continue };
        let m = &mut masters[mi];
        let own = if page.hides_master { 0 } else { m.shapes.len().min(page.slide.objects.len()) };
        if let Some(l) = m.layouts.get_mut(j) {
            l.show_master_shapes = !page.hides_master;
            l.shapes = page.slide.objects[own..].to_vec();
            l.background = (page.slide.background != m.background).then(|| page.slide.background.clone());
            look_slot.insert(page.slide.title.clone(), (mi, j));
        }
    }
    if masters.is_empty() {
        masters.push(MasterSlide {
            // Stamped by the ensure below, once, with everything else.
            id: 0,
            name: "Default".into(),
            background: "#ffffff".into(),
            default_font: doc_font.clone(),
            shapes: vec![],
            theme_id: None,
            color_map: Default::default(), background_paint: Default::default(),
            layouts: Vec::new(),
        });
    }

    let mut deck = Deck { slides: Vec::new(), masters, page_size, themes: Vec::new(), skipped_slides: Vec::new() };
    let mut slide_pages = {
        let mut resolve = |href: &str| extract_picture(href, &mut zip, &mut budget);
        parse_pages(&content, "draw:page", &text_looks, &text_defs, &graphic_defs, &table_defs, scale, &mut resolve, &charts, &mut fresh)?
    };
    scale_page_text(&mut slide_pages, text, ours);
    // A slide's page style is an automatic style of `content.xml`.
    let mut hidden = std::collections::HashSet::new();
    hidden_pages(&content, &mut hidden);
    let field_defs = crate::odp_fields::FieldDefs::read(&content, &styles);
    for (i, page) in slide_pages.into_iter().enumerate() {
        let mut slide = page.slide;
        slide.hidden = page.style.as_ref().is_some_and(|n| hidden.contains(n));
        slide.fields = field_defs.fields(page.style.as_deref(), &page.uses_fields);
        slide.fields.hide_master_objects = slide_styles.hides_objects(page.style.as_deref());
        let (color, paint) = slide_styles.background(page.style.as_deref(), &graphic_defs, scale, &mut |name| fill_picture(name, &mut zip, &mut budget));
        (slide.background, slide.background_gradient, slide.background_picture) = (color, paint.gradient, paint.picture);
        if let Some(t) = page.style.as_ref().and_then(|n| page_transition.get(n)) {
            slide.transition = *t;
        }
        // A page that names nothing gets a positional label, the same one
        // the pptx reader falls back to, so an unnamed slide does not come
        // back nameless in one format and labelled in the other. Applied
        // here rather than in `parse_pages`, which also walks master pages
        // — a master's title is its name, and "Slide 3" is not a master.
        if slide.title.trim().is_empty() {
            slide.title = format!("Slide {}", i + 1);
        }
        // Slides name their master and layout by stable id (DCK-005):
        // the (master, layout) positions above only live inside this
        // import. An unknown master falls back to the first, as an
        // out-of-range index did before.
        let named = page.uses_master.as_deref().map(decode_style_name);
        if let Some(&(mi, j)) = named.as_ref().and_then(|n| look_slot.get(n)) {
            slide.master_id = Some(deck.masters[mi].id);
            slide.layout_id = deck.masters[mi].layouts.get(j).map(|l| l.id);
        } else {
            let mi = named.and_then(|n| master_idx_by_name.get(&n).copied()).or(Some(0));
            slide.master_id = mi.map(|mi| deck.masters[mi].id);
            slide.layout_id = mi.and_then(|mi| {
                page.page_layout
                    .as_ref()
                    .and_then(|name| layout_names.get(mi)?.iter().position(|n| n == name))
            }).and_then(|j| mi.and_then(|mi| deck.masters[mi].layouts.get(j)).map(|l| l.id));
        }
        // A footer and date Impress would show empty, on a master with no
        // place for them, are nothing.
        let silent = crate::page_fields::PageFields { show_footer: true, show_date: true, hide_master_objects: slide.fields.hide_master_objects, ..Default::default() };
        if slide.fields == silent && !deck.master_of(&slide).is_some_and(places_fields) {
            (slide.fields.show_footer, slide.fields.show_date) = (false, false);
        }
        deck.slides.push(slide);
    }

    if deck.slides.is_empty() {
        deck.slides.push(Slide { hidden: false, fields: Default::default(),
            title: "Slide 1".into(),
            background: "#ffffff".into(),
            background_picture: None, background_gradient: None,
            objects: vec![],
            notes: String::new(),
            master_id: None,
            transition: Default::default(),
            builds: Vec::new(),
            ids: Default::default(),
            layout_id: None,
        });
    }
    // Safety net: anything the paths above left at 0 gets a session id
    // here, still once per document.
    crate::ops::ensure_all_ids(&mut deck.slides, &mut deck.masters);
    Ok(deck)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_page_written_as_one_element_is_still_a_slide() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty.odp");
        let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        z.start_file("mimetype", zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut z, b"application/vnd.oasis.opendocument.presentation").unwrap();
        z.start_file("content.xml", zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(
            &mut z,
            br#"<office:document-content xmlns:office="o" xmlns:draw="d"><office:body><office:presentation><draw:page draw:name="A"/><draw:page draw:name="B"></draw:page><draw:page draw:name="C"/></office:presentation></office:body></office:document-content>"#,
        )
        .unwrap();
        z.finish().unwrap();
        let deck = read(path.to_str().unwrap()).unwrap();
        assert_eq!(deck.slides.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["A", "B", "C"]);
    }

    fn round_trip(deck: &Deck) -> Deck {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.odp");
        write(deck, path.to_str().unwrap()).expect("write odp");
        read(path.to_str().unwrap()).expect("read odp")
    }

    fn text_slide(title: &str, text: &str, notes: &str) -> Slide {
        Slide { hidden: false, fields: Default::default(),
            title: title.into(),
            background: "#ffffff".into(),
            background_picture: None, background_gradient: None,
            objects: vec![SlideObject::TextBox {
                text: text.into(),
                x: 100.0,
                y: 100.0,
                w: 400.0,
                h: 60.0,
                runs: vec![],
                rotation: 0.0,
                body: Default::default(),
            }],
            notes: notes.into(),
            master_id: None,
            transition: Default::default(),
            builds: Vec::new(),
            ids: Default::default(),
            layout_id: None,
        }
    }

    #[test]
    fn text_and_order_round_trip() {
        let mut deck = Deck::new();
        deck.slides = vec![text_slide("One", "first", ""), text_slide("Two", "second", "")];
        let rt = round_trip(&deck);
        assert_eq!(rt.slides.len(), 2);
        assert!(matches!(&rt.slides[0].objects[0],
            SlideObject::TextBox { text, .. } if text == "first"));
        assert!(matches!(&rt.slides[1].objects[0],
            SlideObject::TextBox { text, .. } if text == "second"));
    }

    /// What Impress wrote, verbatim, for the probe described on the test
    /// below: a 225x75pt rect at (75, 150)pt turned 30 degrees clockwise.
    const IMPRESS_ROTATED_RECT: &str =
        "rotate (-0.523598775598299) translate (3.839cm 3.485cm)";

    /// The probe that settled the ODF convention, kept as a test.
    ///
    /// Impress was given our pptx for a 300x100 rect at (100, 200) with
    /// `rot="1800000"` (30 degrees clockwise) and converted it to odp. In
    /// its own units — our pptx writer emits 9525 EMU per model unit, so
    /// Impress reads the shape as 225x75pt at (75, 150)pt — it wrote
    /// exactly the transform asserted below.
    ///
    /// Reproducing Impress's own output is what pins both the sign and the
    /// matrix. A round trip through our own reader cannot: a mirrored
    /// convention cancels itself out and passes. The tolerance is Impress's
    /// three decimal places of centimetres, a little under 0.03pt.
    #[test]
    fn the_transform_we_write_is_the_one_impress_wrote() {
        let got = geometry(75.0, 150.0, 225.0, 75.0, 30.0);
        let terms = transform_terms(
            got.split("draw:transform=\"").nth(1).expect("no transform emitted").trim_end_matches('"'),
        )
        .expect("our own transform must parse");
        let want = transform_terms(IMPRESS_ROTATED_RECT).expect("the recorded probe must parse");
        assert_eq!(terms[0].0, "rotate");
        let angle: f64 = terms[0].1[0].parse().unwrap();
        let wanted_angle: f64 = want[0].1[0].parse().unwrap();
        assert!(
            (angle - wanted_angle).abs() < 1e-9,
            "ODF wants radians counter-clockwise where our model is degrees \
             clockwise; Impress wrote {wanted_angle} and we wrote {angle}",
        );
        assert_eq!(terms[1].0, "translate");
        let cm = |v: &str| parse_length_pt(v).unwrap() * 2.54 / 72.0;
        assert!(
            (cm(&terms[1].1[0]) - cm(&want[1].1[0])).abs() < 0.001
                && (cm(&terms[1].1[1]) - cm(&want[1].1[1])).abs() < 0.001,
            "the translate must put the shape where Impress puts it; \
             we wrote ({}cm {}cm)",
            cm(&terms[1].1[0]),
            cm(&terms[1].1[1]),
        );
        assert!(
            !got.contains("svg:x"),
            "Impress omits svg:x/svg:y on a transformed shape, and a reader \
             that prefers them would place ours unrotated: {got}",
        );
    }

    /// The reading half of the same probe: Impress's own bytes must come
    /// back as the box and the clockwise angle we started from.
    #[test]
    fn a_transform_impress_wrote_reads_back_as_its_box_and_angle() {
        let (x, y, rotation) = parse_transform(IMPRESS_ROTATED_RECT, 225.0, 75.0)
            .expect("Impress's own transform must parse");
        assert!((x - 75.0).abs() < 0.05 && (y - 150.0).abs() < 0.05, "read as ({x}, {y})");
        assert!((rotation - 30.0).abs() < 0.01, "read as {rotation} degrees");
    }

    /// A shape that is not rotated keeps plain coordinates — every reader
    /// handles those, and the decks already written stay byte-identical.
    #[test]
    fn an_unrotated_shape_keeps_plain_svg_coordinates() {
        let got = geometry(10.0, 20.0, 30.0, 40.0, 0.0);
        assert_eq!(got, "svg:x=\"10pt\" svg:y=\"20pt\" svg:width=\"30pt\" svg:height=\"40pt\"");
    }

    /// Impress writes `scale` and `skewX` for shapes we do not produce.
    /// Declining them puts the shape at its `svg:x`/`svg:y` rather than
    /// somewhere confidently wrong.
    #[test]
    fn a_transform_term_we_do_not_understand_is_declined() {
        assert!(parse_transform("scale (2 2) translate (1cm 1cm)", 10.0, 10.0).is_none());
        assert!(parse_transform("skewX (0.3)", 10.0, 10.0).is_none());
        assert!(parse_transform("rotate (", 10.0, 10.0).is_none());
        // And a translate in a unit we cannot convert, rather than treating
        // it as zero and stacking the shape in the corner.
        assert!(parse_transform("translate (3parsec 1cm)", 10.0, 10.0).is_none());
    }

    /// Rotation past a half turn, because normalising with the wrong modulo
    /// turns 315 into -45 or 45.
    #[test]
    fn a_rotation_past_a_half_turn_round_trips() {
        for rotation in [30.0, 120.0, 315.0] {
            let got = geometry(40.0, 50.0, 60.0, 70.0, rotation);
            let transform =
                got.split("draw:transform=\"").nth(1).unwrap().trim_end_matches('"').to_string();
            let (x, y, back) = parse_transform(&transform, 60.0, 70.0).unwrap();
            assert!((back - rotation).abs() < 1e-6, "{rotation} came back as {back}");
            assert!((x - 40.0).abs() < 1e-6 && (y - 50.0).abs() < 1e-6, "moved to ({x}, {y})");
        }
    }

    /// An ODF style token is not a free-text name: LibreOffice writes a
    /// space as `_20_`, and a master called "House Style" comes back as
    /// "House_20_Style" to a reader that does not unescape. The underscore
    /// escaping its own self is what keeps the decode unambiguous.
    #[test]
    fn a_master_name_survives_the_style_token_escaping() {
        for name in ["House Style", "Default", "a_b", "x-y", "déjà vu", "2026 Q1"] {
            let token = encode_style_name(name);
            assert!(
                token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                "{name:?} encoded to {token:?}, which is not a style token",
            );
            assert_eq!(decode_style_name(&token), name, "via {token:?}");
        }
        assert_eq!(encode_style_name("House Style"), "House_20_Style");
        assert_eq!(encode_style_name("a_b"), "a_5f_b");
        assert_eq!(encode_style_name(""), "Default", "an unnamed master still needs a token");
    }

    /// A token from elsewhere that is not escaped at all, or is escaped in
    /// a way we do not recognise, has to come back as itself rather than
    /// losing characters.
    #[test]
    fn an_unescaped_style_token_decodes_to_itself() {
        assert_eq!(decode_style_name("Standard"), "Standard");
        assert_eq!(decode_style_name("a_b"), "a_b");
        assert_eq!(decode_style_name("trailing_"), "trailing_");
    }

    /// The master page has to name the background style it defines, and
    /// the slide has to name the master — three references that have to
    /// agree or the deck comes back with a white default.
    /// Impress writes a notes layout beside the slide one, and the notes
    /// layout is A4 *portrait*. Taking the first `style:page-layout` read a
    /// landscape slide as 1.21x wider and 0.48x shorter — non-uniformly
    /// wrong, where the bug it was meant to fix was at least uniform. The
    /// layout the first `style:master-page` names is the slides'.
    #[test]
    fn the_page_size_comes_from_the_layout_the_master_names() {
        let xml = "<office:document-styles xmlns:office=\"o\" xmlns:style=\"s\" \
             xmlns:fo=\"f\">\
             <office:automatic-styles>\
             <style:page-layout style:name=\"PM2\">\
             <style:page-layout-properties fo:page-width=\"595pt\" \
             fo:page-height=\"842pt\"/></style:page-layout>\
             <style:page-layout style:name=\"PM1\">\
             <style:page-layout-properties fo:page-width=\"720pt\" \
             fo:page-height=\"405pt\"/></style:page-layout>\
             </office:automatic-styles>\
             <office:master-styles>\
             <style:master-page style:name=\"Default\" \
             style:page-layout-name=\"PM1\"/>\
             </office:master-styles></office:document-styles>";
        assert_eq!(
            parse_page_size_pt(xml),
            Some((720.0, 405.0)),
            "the A4 notes layout was read instead of the slide's"
        );
    }

    /// No master, no size: the caller falls back rather than guessing one.
    #[test]
    fn a_document_naming_no_layout_reads_as_none() {
        assert_eq!(parse_page_size_pt("<office:document-styles xmlns:office=\"o\"/>"), None);
        assert_eq!(parse_page_size_pt(""), None);
    }

    /// Our own page size must map one point to one model unit, or every
    /// document we wrote before this shifts.
    #[test]
    fn our_own_page_size_is_the_identity() {
        let (w, h) = DEFAULT_PAGE_PT;
        assert!((960.0 / w - 1.0).abs() < 1e-12);
        assert!((540.0 / h - 1.0).abs() < 1e-12);
    }

    #[test]
    fn styles_xml_ties_the_master_its_background_and_the_slide_together() {
        let deck = Deck {
            masters: vec![MasterSlide {
                id: 0,
                name: "House Style".into(),
                background: "#204060".into(),
                default_font: "Sans".into(),
                shapes: vec![],
                theme_id: None,
                color_map: Default::default(), background_paint: Default::default(),
                layouts: Vec::new(),
            }],
            slides: vec![Slide { hidden: false, fields: Default::default(),
                title: "one".into(),
                background: String::new(),
                background_picture: None, background_gradient: None,
                objects: vec![],
                notes: String::new(),
                master_id: None,
                transition: Default::default(),
                builds: Vec::new(),
                ids: Default::default(),
                layout_id: None,
            }],
            page_size: None,
            themes: Vec::new(),
            skipped_slides: Vec::new(),
        };
        let styles = styles_xml(&deck, &mut Vec::new()).unwrap();
        assert!(styles.contains("draw:fill-color=\"#204060\""), "{styles}");
        assert!(styles.contains("style:name=\"House_20_Style\""), "{styles}");
        assert!(styles.contains("draw:style-name=\"mdp1\""), "{styles}");
        assert!(
            content_xml(&deck, &mut Vec::new())
                .unwrap()
                .contains("draw:master-page-name=\"House_20_Style\""),
            "the slide must name its master, or every slide lands on the first",
        );
    }

    /// A tiny valid PNG, inline so the tests need no fixture file.
    fn a_png() -> &'static [u8] {
        &[
            0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a,
            0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0, 0, 2, 0, 0, 0, 2, 8, 2, 0, 0, 0,
            0xfd, 0xd4, 0x9a, 0x73,
            0, 0, 0, 21, b'I', b'D', b'A', b'T', 0x78, 0x9c, 0x62, 0xfa, 0xcf, 0xc0, 0xc0,
            0xf0, 0x1f, 0x88, 0xff, 0x33, 0x30, 0x30, 0x00, 0x00, 0x00, 0xff, 0xff,
            0x03, 0x00, 0x2b, 0x11, 0x04, 0xf9,
            0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
        ]
    }

    fn deck_with_picture(path: &str) -> Deck {
        Deck {
            masters: vec![MasterSlide {
                id: 0,
                name: "Default".into(),
                background: "#ffffff".into(),
                default_font: "Sans".into(),
                shapes: vec![],
                theme_id: None,
                color_map: Default::default(), background_paint: Default::default(),
                layouts: Vec::new(),
            }],
            slides: vec![Slide { hidden: false, fields: Default::default(),
                title: "p".into(),
                background: String::new(),
                background_picture: None, background_gradient: None,
                objects: vec![SlideObject::Image {
                    path: path.to_string(),
                    x: 10.0,
                    y: 20.0,
                    w: 30.0,
                    h: 40.0,
                    rotation: 0.0, crop: Default::default()
                }],
                notes: String::new(),
                master_id: None,
                transition: Default::default(),
                builds: Vec::new(),
                ids: Default::default(),
                layout_id: None,
            }],
            page_size: None,
            themes: Vec::new(),
            skipped_slides: Vec::new(),
        }
    }

    /// The manifest has to name the picture. Bytes in the archive that the
    /// manifest does not list are a part a conforming reader never opens,
    /// which is indistinguishable from having dropped the picture — and it
    /// is the failure a round-trip test through our own reader would miss,
    /// because our reader goes straight to the href.
    #[test]
    fn a_picture_is_listed_in_the_manifest_and_present_in_the_archive() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("dot.png");
        std::fs::write(&src, a_png()).unwrap();
        let bytes = write_bytes(&deck_with_picture(src.to_str().unwrap())).unwrap();

        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let names: Vec<String> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
        assert!(
            names.iter().any(|n| n == "Pictures/image1.png"),
            "the picture is not in the archive: {names:?}",
        );

        let mut manifest = String::new();
        std::io::Read::read_to_string(
            &mut zip.by_name("META-INF/manifest.xml").unwrap(),
            &mut manifest,
        )
        .unwrap();
        assert!(
            manifest.contains("manifest:full-path=\"Pictures/image1.png\"")
                && manifest.contains("manifest:media-type=\"image/png\""),
            "the manifest does not declare the picture: {manifest}",
        );
    }

    /// The extension and the declared type have to agree, or the package
    /// says PNG about a JPEG. The writer keeps the source's extension
    /// rather than calling everything `.png`, as the pptx writer once did.
    #[test]
    fn a_pictures_declared_type_matches_its_extension() {
        for (name, ext, media_type) in [
            ("a.png", "png", "image/png"),
            ("a.jpg", "jpg", "image/jpeg"),
            ("a.JPEG", "jpg", "image/jpeg"),
            ("a.gif", "gif", "image/gif"),
            ("a.svg", "svg", "image/svg+xml"),
            // Not a picture extension we know: labelled PNG rather than
            // refusing the save, since the alternative is losing the deck.
            ("a.qqq", "png", "image/png"),
            ("noextension", "png", "image/png"),
        ] {
            assert_eq!(media_type_for(name), (ext, media_type), "for {name}");
        }
    }

    /// A second picture must not overwrite the first. Naming parts after
    /// the source file would collide the moment two pictures shared a
    /// name, which is why they are numbered by position instead.
    #[test]
    fn two_pictures_get_two_parts() {
        let dir = tempfile::tempdir().unwrap();
        // Deliberately the same file name in different directories, which
        // is the collision a source-derived name would hit.
        let (a, b) = (dir.path().join("one"), dir.path().join("two"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let (p1, p2) = (a.join("dot.png"), b.join("dot.png"));
        std::fs::write(&p1, a_png()).unwrap();
        std::fs::write(&p2, a_png()).unwrap();

        let mut deck = deck_with_picture(p1.to_str().unwrap());
        deck.slides[0].objects.push(SlideObject::Image {
            path: p2.to_string_lossy().to_string(),
            x: 50.0,
            y: 60.0,
            w: 30.0,
            h: 40.0,
            rotation: 0.0, crop: Default::default()
        });
        let bytes = write_bytes(&deck).unwrap();
        let zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let pictures: Vec<String> =
            zip.file_names().map(|n| n.unwrap().into_owned()).filter(|n| n.starts_with("Pictures/")).collect();
        assert_eq!(pictures.len(), 2, "expected two picture parts, got {pictures:?}");
    }

    /// A missing source file fails the save rather than writing a deck with
    /// a picture-shaped hole in it. That matches the pptx writer, which has
    /// always refused, and it is the honest answer for a format whose
    /// promise is that a save keeps what the deck had.
    #[test]
    fn a_picture_whose_file_is_gone_fails_the_save() {
        let err = write_bytes(&deck_with_picture("/nonexistent/dot.png")).unwrap_err();
        assert!(err.contains("Cannot open image"), "unhelpful error: {err}");
    }

    /// Where an unpacked picture lands must not be steerable by the
    /// document — the gh-268 failure, where the pptx reader built
    /// `/tmp/decks_img_<id>.<ext>` out of document-supplied pieces.
    ///
    /// This asserts the property rather than the guard. Rejecting an href
    /// with `../` in it reads like the security check and is not one: a
    /// zip lookup is a name lookup, so `../` resolves to "no such entry"
    /// with or without the guard, and a test feeding it paths that are not
    /// in the package would pass whether or not the guard existed. What
    /// actually keeps this safe is that the *destination* is a fresh
    /// temporary file and the href only ever selects which archive entry
    /// to read — so that is what is checked: the path we hand back carries
    /// nothing from the document, and it is not the source file either.
    #[test]
    fn an_unpacked_picture_lands_where_the_document_cannot_choose() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("distinctive-name.png");
        std::fs::write(&src, a_png()).unwrap();
        let path = dir.path().join("deck.odp");
        write(&deck_with_picture(src.to_str().unwrap()), path.to_str().unwrap()).unwrap();

        let back = read(path.to_str().unwrap()).unwrap();
        let [SlideObject::Image { path: unpacked, .. }] = back.slides[0].objects.as_slice()
        else {
            panic!("expected one picture, got {:?}", back.slides[0].objects)
        };
        assert_ne!(unpacked, &src.to_string_lossy().to_string(), "the source was reused");
        assert!(
            !unpacked.contains("distinctive-name") && !unpacked.contains("image1"),
            "the unpacked path is derived from the document: {unpacked}",
        );
        #[expect(clippy::disallowed_methods, reason = "compares a path with the temp directory, creates nothing")]
        let base = std::env::temp_dir();
        assert!(
            std::path::Path::new(unpacked).starts_with(base),
            "the picture was unpacked outside the temp dir: {unpacked}",
        );
        assert_eq!(std::fs::read(unpacked).unwrap(), a_png(), "wrong bytes unpacked");
    }

    /// Reopening a deck reuses the picture it already unpacked instead of
    /// leaving another file in the temp dir every time (#455), and the
    /// file lives in the process's private media cache.
    #[test]
    fn reopening_a_deck_does_not_unpack_its_picture_again() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("pic.png");
        std::fs::write(&src, a_png()).unwrap();
        let path = dir.path().join("deck.odp");
        write(&deck_with_picture(src.to_str().unwrap()), path.to_str().unwrap()).unwrap();

        let unpacked = |deck: &Deck| match deck.slides[0].objects.as_slice() {
            [SlideObject::Image { path, .. }] => path.clone(),
            other => panic!("expected one picture, got {other:?}"),
        };
        let first = unpacked(&read(path.to_str().unwrap()).unwrap());
        for _ in 0..5 {
            assert_eq!(unpacked(&read(path.to_str().unwrap()).unwrap()), first);
        }
        let cache = suite_common_core::media_cache::process_dir().unwrap();
        assert!(std::path::Path::new(&first).starts_with(&cache), "{first} not in {cache:?}");
    }

    /// An href naming a part the package does not contain yields nothing,
    /// rather than a picture-shaped object pointing at an empty file.
    #[test]
    fn an_href_naming_no_part_yields_no_picture() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("dot.png");
        std::fs::write(&src, a_png()).unwrap();
        let path = dir.path().join("deck.odp");
        write(&deck_with_picture(src.to_str().unwrap()), path.to_str().unwrap()).unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let mut budget = ZipBudget::default();
        assert!(extract_picture("Pictures/absent.png", &mut zip, &mut budget).is_none());
        assert!(extract_picture("", &mut zip, &mut budget).is_none());
    }

    #[test]
    fn geometry_round_trips() {
        let mut deck = Deck::new();
        deck.slides = vec![Slide { hidden: false, fields: Default::default(),
            title: "g".into(),
            background: "#ffffff".into(),
            background_picture: None, background_gradient: None,
            objects: vec![
                SlideObject::Rect { x: 240.0, y: 180.0, w: 320.0, h: 120.0, rotation: 0.0 },
                SlideObject::Circle { x: 500.0, y: 300.0, r: 80.0, rotation: 0.0 },
            ],
            notes: String::new(),
            master_id: None,
            transition: Default::default(),
            builds: Vec::new(),
            ids: Default::default(),
            layout_id: None,
        }];
        let rt = round_trip(&deck);
        let close = |a: f64, b: f64| (a - b).abs() < 0.1;
        let Some(SlideObject::Rect { x, y, w, h, .. }) = rt.slides[0]
            .objects
            .iter()
            .find(|o| matches!(o, SlideObject::Rect { .. }))
        else {
            panic!("rect lost: {:?}", rt.slides[0].objects)
        };
        assert!(close(*x, 240.0) && close(*y, 180.0) && close(*w, 320.0) && close(*h, 120.0));
        let Some(SlideObject::Circle { x, y, r, .. }) = rt.slides[0]
            .objects
            .iter()
            .find(|o| matches!(o, SlideObject::Circle { .. }))
        else {
            panic!("circle lost")
        };
        assert!(close(*x, 500.0) && close(*y, 300.0) && close(*r, 80.0));
    }

    #[test]
    fn styled_runs_round_trip() {
        let mut deck = Deck::new();
        deck.slides = vec![Slide { hidden: false, fields: Default::default(),
            title: "s".into(),
            background: "#ffffff".into(),
            background_picture: None, background_gradient: None,
            objects: vec![SlideObject::TextBox {
                text: "plain bold".into(),
                x: 10.0,
                y: 10.0,
                w: 300.0,
                h: 50.0,
                runs: vec![
                    Run { text: "plain ".into(), style: RunStyle::default() },
                    Run {
                        text: "bold".into(),
                        style: RunStyle {
                            bold: true,
                            font_size_hp: Some(48),
                            color: Some("cc0000".into()),
                            ..Default::default()
                        },
                    },
                ],
                rotation: 0.0,
                body: Default::default(),
            }],
            notes: String::new(),
            master_id: None,
            transition: Default::default(),
            builds: Vec::new(),
            ids: Default::default(),
            layout_id: None,
        }];
        let rt = round_trip(&deck);
        let SlideObject::TextBox { runs, .. } = &rt.slides[0].objects[0] else { panic!() };
        let bold = runs.iter().find(|r| r.style.bold).expect("bold run lost");
        assert_eq!(bold.text, "bold");
        assert_eq!(bold.style.font_size_hp, Some(48));
        assert_eq!(bold.style.color.as_deref(), Some("cc0000"));
    }

    #[test]
    fn notes_round_trip() {
        let mut deck = Deck::new();
        deck.slides = vec![text_slide("n", "body", "remember the joke")];
        let rt = round_trip(&deck);
        assert_eq!(rt.slides[0].notes, "remember the joke");
        // The notes frame must not leak into the slide's objects.
        assert_eq!(rt.slides[0].objects.len(), 1);
    }

    #[test]
    fn background_round_trips() {
        let mut deck = Deck::new();
        let mut s = text_slide("bg", "x", "");
        s.background = "#e8f0fe".into();
        deck.slides = vec![s];
        let rt = round_trip(&deck);
        assert_eq!(rt.slides[0].background, "#e8f0fe");
    }

    #[test]
    fn multiline_text_round_trips() {
        let mut deck = Deck::new();
        deck.slides = vec![text_slide("m", "line one\nline two", "")];
        let rt = round_trip(&deck);
        assert!(matches!(&rt.slides[0].objects[0],
            SlideObject::TextBox { text, .. } if text == "line one\nline two"));
    }
    // ── Pure helpers ─────────────────────────────────────────────────────

    #[test]
    fn esc_escapes_xml_specials() {
        assert_eq!(esc("a&b<c>d\"e"), "a&amp;b&lt;c&gt;d&quot;e");
        assert_eq!(esc("plain"), "plain");
        assert_eq!(esc(""), "");
    }

    #[test]
    fn text_style_emits_attribute_per_flag() {
        let st = RunStyle {
            bold: true,
            italic: true,
            underline: true,
            strikethrough: true,
            ..Default::default()
        };
        let out = text_style(&st);
        assert!(out.contains("fo:font-weight=\"bold\""), "got {out}");
        assert!(out.contains("fo:font-style=\"italic\""), "got {out}");
        assert!(
            out.contains("style:text-underline-style=\"solid\""),
            "got {out}"
        );
        assert!(
            out.contains("style:text-line-through-style=\"solid\""),
            "got {out}"
        );
    }

    #[test]
    fn text_style_size_color_and_default() {
        assert_eq!(text_style(&RunStyle::default()), "");
        let st = RunStyle {
            font_size_hp: Some(24), // 24 half-points = 12pt
            color: Some("ff0000".into()),
            ..Default::default()
        };
        let out = text_style(&st);
        assert!(out.contains("fo:font-size=\"16pt\""), "12pt on ten inches is 16pt on the default 960pt page: got {out}");
        assert!(out.contains("fo:color=\"#ff0000\""), "got {out}");
    }

    #[test]
    fn parse_length_pt_converts_supported_units() {
        assert_eq!(parse_length_pt("12pt"), Some(12.0));
        assert!((parse_length_pt("1cm").unwrap() - 72.0 / 2.54).abs() < 1e-9);
        assert!((parse_length_pt("10mm").unwrap() - 72.0 / 25.4 * 10.0).abs() < 1e-9);
        assert_eq!(parse_length_pt("1in"), Some(72.0));
        // Whitespace is trimmed before parsing.
        assert!((parse_length_pt(" 2.5cm ").unwrap() - 2.5 * 72.0 / 2.54).abs() < 1e-9);
    }

    #[test]
    fn parse_length_pt_rejects_garbage() {
        assert_eq!(parse_length_pt("12px"), None); // unknown unit
        assert_eq!(parse_length_pt("abc"), None); // non-numeric
        assert_eq!(parse_length_pt("pt"), None); // missing number
        assert_eq!(parse_length_pt(""), None);
        assert_eq!(parse_length_pt("1.5CM"), None); // units are case-sensitive
    }

    /// ODP wrote coordinates as `{x:.2}pt`, so 2 cm — 56.692913 pt — was
    /// stored as "56.69pt" and read back as 56.69. Every object shifted on
    /// every save, and the shift was one-directional, so it accumulated.
    ///
    /// Rust's default float formatting emits the shortest string that parses
    /// back to the identical f64, so full precision is also the shortest
    /// faithful representation — this is not a "write more digits" hack.
    #[test]
    fn a_two_centimetre_offset_survives_an_odp_round_trip_exactly() {
        let two_cm = 2.0 * 72.0 / 2.54;
        let deck = deck_with_box("geometry", two_cm);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("geometry.odp");
        write(&deck, path.to_str().unwrap()).expect("write odp");
        let back = read(path.to_str().unwrap()).expect("read odp");

        let (x, y) = crate::undo::obj_position(&back.slides[0].objects[0]);
        assert!(
            (x - two_cm).abs() < 1e-9 && (y - two_cm).abs() < 1e-9,
            "drifted: wrote ({two_cm}, {two_cm}), read ({x}, {y})"
        );
    }

    /// The accumulating half: repeated saves must not walk the geometry.
    #[test]
    fn odp_geometry_does_not_drift_across_repeated_saves() {
        let start = 2.0 * 72.0 / 2.54;
        let mut deck = deck_with_box("drift", start);
        let dir = tempfile::tempdir().unwrap();
        for generation in 0..8 {
            let path = dir.path().join(format!("gen{generation}.odp"));
            write(&deck, path.to_str().unwrap()).expect("write");
            deck = read(path.to_str().unwrap()).expect("read");
        }
        let (x, y) = crate::undo::obj_position(&deck.slides[0].objects[0]);
        assert!(
            (x - start).abs() < 1e-9 && (y - start).abs() < 1e-9,
            "drifted over eight saves: {start} -> ({x}, {y})"
        );
    }

    /// One slide holding a single text box at (`at`, `at`).
    fn deck_with_box(text: &str, at: f64) -> Deck {
        Deck {
            slides: vec![Slide { hidden: false, fields: Default::default(),
                title: String::new(),
                background: String::new(),
                background_picture: None, background_gradient: None,
                notes: String::new(),
                master_id: None,
                objects: vec![SlideObject::TextBox {
                    text: text.into(),
                    x: at, y: at, w: 200.0, h: 50.0,
                    rotation: 0.0,
                    runs: vec![],
                    body: Default::default(),
                }],
                transition: Default::default(),
                builds: Vec::new(),
                ids: Default::default(),
                layout_id: None,
            }],
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod default_font_tests {
    use super::parse_default_graphic_font;

    /// Two families carry a font and the graphic one is second, so a reader
    /// that answers with the first `style:text-properties` in the part
    /// returns the paragraph font instead. Ordering them this way is the
    /// whole point of the fixture.
    #[test]
    fn the_graphic_family_is_read_not_whichever_comes_first() {
        let xml = "<office:styles>\
            <style:default-style style:family=\"paragraph\">\
            <style:text-properties style:font-name=\"Paragraph Face\"/>\
            </style:default-style>\
            <style:default-style style:family=\"graphic\">\
            <style:text-properties style:font-name=\"Graphic Face\"/>\
            </style:default-style></office:styles>";
        assert_eq!(parse_default_graphic_font(xml).as_deref(), Some("Graphic Face"));
    }

    #[test]
    fn a_document_with_no_graphic_default_answers_nothing() {
        let xml = "<office:styles><style:default-style style:family=\"paragraph\">\
            <style:text-properties style:font-name=\"Paragraph Face\"/>\
            </style:default-style></office:styles>";
        assert_eq!(parse_default_graphic_font(xml), None);
        assert_eq!(parse_default_graphic_font(""), None);
    }

    #[test]
    fn a_blank_font_name_is_no_answer_rather_than_a_blank_one() {
        let xml = "<style:default-style style:family=\"graphic\">\
            <style:text-properties style:font-name=\"\"/></style:default-style>";
        assert_eq!(parse_default_graphic_font(xml), None);
    }

    /// The writer has to declare the face it references: a reference to an
    /// undeclared font is something a conforming reader may ignore, and
    /// Impress declares one in `office:font-face-decls` for exactly this
    /// reason.
    #[test]
    fn the_written_styles_declare_the_font_they_reference() {
        use crate::engine::{Deck, MasterSlide};
        let deck = Deck {
            slides: vec![],
            masters: vec![MasterSlide {
                id: 0,
                name: "M".into(),
                background: "#ffffff".into(),
                default_font: "Liberation Serif".into(),
                shapes: vec![],
                theme_id: None,
                color_map: Default::default(), background_paint: Default::default(),
                layouts: Vec::new(),
            }],
            page_size: None,
            themes: Vec::new(),
            skipped_slides: Vec::new(),
        };
        let xml = super::styles_xml(&deck, &mut Vec::new()).unwrap();
        assert!(
            xml.contains("<office:font-face-decls>")
                && xml.contains("style:font-face style:name=\"Liberation Serif\""),
            "the face should be declared: {xml}"
        );
        assert!(
            xml.contains("style:font-name=\"Liberation Serif\""),
            "and referenced: {xml}"
        );
    }

    /// A master naming nothing must not write `style:font-name=""` — an
    /// empty family is a different request from no family, and it is what
    /// the raw field would have produced.
    #[test]
    fn a_master_with_no_font_writes_the_fallback_not_an_empty_name() {
        use crate::engine::{Deck, MasterSlide};
        let deck = Deck {
            slides: vec![],
            masters: vec![MasterSlide {
                id: 0,
                name: "M".into(),
                background: "#ffffff".into(),
                default_font: "   ".into(),
                shapes: vec![],
                theme_id: None,
                color_map: Default::default(), background_paint: Default::default(),
                layouts: Vec::new(),
            }],
            page_size: None,
            themes: Vec::new(),
            skipped_slides: Vec::new(),
        };
        let xml = super::styles_xml(&deck, &mut Vec::new()).unwrap();
        assert!(!xml.contains("style:font-name=\"\""), "no empty font name: {xml}");
        assert!(
            xml.contains(&format!("style:font-name=\"{}\"", MasterSlide::DEFAULT_FONT)),
            "the fallback should be written: {xml}"
        );
    }
}
