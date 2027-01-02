//! text_render.rs — draw a text box's paragraphs: alignment, indents,
//! bullets and numbers, spacing, and the vertical anchor.
//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The geometry is decided in decks-core (`ParaStyle::geometry`,
//! `Anchor::offset`, `markers`); this lays it out with Pango, one layout per
//! paragraph, because each paragraph has its own alignment, indent and
//! marker, and the anchor needs the block's height before anything is drawn.

use crate::canvas::{set_styled_text, with_attributes};
use decks_core::engine::text_body::{bounded_runs, markers, paragraph_lead_styles, paragraphs, MAX_SPACED_LINES};
use decks_core::engine::text_body::FileTextFactor;
use decks_core::engine::{fit_like_impress, Autofit, Insets, ParaAlign, ParaGeometry, ParaStyle, Run, TabAlign, TextBody};
use gtk4::{cairo, pango};

/// A layout for slide text on `cr`, its glyphs at their fractional
/// positions. Pango otherwise rounds each glyph's advance to a whole pixel,
/// so a line's width drifts by up to half a pixel a glyph: a 24pt heading
/// that fits its box in Impress with 2px to spare wrapped its last word
/// (measures-to-improve-hr-and-pay slide 4). Impress lays text out on
/// unrounded positions, as Letters' shaper does.
fn text_layout(cr: &cairo::Context) -> pango::Layout {
    let layout = pangocairo::functions::create_layout(cr);
    layout.context().set_round_glyph_positions(false);
    layout.context_changed();
    layout
}

/// The one place a Decks layout gets its indent and tab stops (#2999):
/// Pango steps from stop to stop through the indent to place a tab, so the
/// stops are set no closer than `ParaGeometry::tab_interval` allows for it.
/// `indent` is the layout's, and `g` its geometry, `k` pixels a model unit.
/// The stops are the paragraph's explicit ones (`a:tabLst`), then one every
/// `defTabSz`, as Impress sets them (`ParaStyle::layout_tab_stops`).
/// Pango's own are eight spaces apart.
#[expect(clippy::disallowed_methods, reason = "the one place a layout gets its indent and tab stops, both bounded (#2999)")]
fn set_indent_and_tabs(layout: &pango::Layout, st: &ParaStyle, file: FileTextFactor, k: f64, g: &ParaGeometry, indent: f64) {
    layout.set_indent((indent * pango::SCALE as f64) as i32);
    let stops = st.layout_tab_stops(file, k, g, indent);
    let mut tabs = pango::TabArray::new(stops.len() as i32, false);
    for (i, stop) in stops.iter().enumerate() {
        let align = match stop.align {
            TabAlign::Left => pango::TabAlign::Left,
            TabAlign::Center => pango::TabAlign::Center,
            TabAlign::Right => pango::TabAlign::Right,
            TabAlign::Decimal => pango::TabAlign::Decimal,
        };
        tabs.set_tab(i as i32, align, (stop.pos * k * pango::SCALE as f64) as i32);
    }
    layout.set_tabs(Some(&tabs));
}

/// Whether OpenSymbol is installed and draws `c`: Impress's stand-in for
/// Wingdings. Asked once per character.
fn opensymbol_draws(c: char) -> bool {
    use pango::prelude::{FontExt, FontMapExt};
    thread_local! {
        static SEEN: std::cell::RefCell<std::collections::HashMap<char, bool>> = Default::default();
    }
    SEEN.with(|seen| {
        *seen.borrow_mut().entry(c).or_insert_with(|| {
            let map = pangocairo::FontMap::default();
            let font = map.load_font(&map.create_context(), &pango::FontDescription::from_string("OpenSymbol 12"));
            font.is_some_and(|f| f.describe().family().is_some_and(|fam| fam.as_str() == "OpenSymbol") && f.has_char(c))
        })
    })
}

/// The text a bullet `label` in `font` draws and the family it asks for
/// (None: the text's own). A Wingdings bullet draws as Impress draws it, in
/// the OpenSymbol glyph Impress recodes it to, where OpenSymbol has it. A
/// Wingdings "§" is a small square there; the text font's U+25AA drew it
/// twice as wide, against the words after it (the delegated-authorities
/// report, #1398). Otherwise a Wingdings or Symbol
/// bullet draws as the Unicode glyph it shows, in the text's font: those
/// fonts aren't installed.
fn marker_glyph(font: Option<&str>, label: &str) -> (String, Option<String>) {
    use decks_core::engine::symbol_font::{opensymbol_bullet, unicode_bullet};
    match (opensymbol_bullet(font, label).filter(|c| opensymbol_draws(*c)), unicode_bullet(font, label)) {
        (Some(c), _) => (c.to_string(), Some("OpenSymbol".to_string())),
        (None, Some(glyph)) => (glyph.to_string(), None),
        (None, None) => (label.to_string(), font.map(str::to_string)),
    }
}

/// The style a bullet or number draws in: the paragraph's first run's, with
/// the marker's own font, size and colour over it. A marker's size keeps the
/// hundredths of a point it works out to (75% of 6.56 pt is 4.92 pt, not the
/// half-point 5), as a run's does.
fn marker_run_style(
    first: &decks_core::engine::RunStyle,
    ms: &decks_core::engine::MarkerStyle,
    marker_font: Option<String>,
    text_pt: f64,
) -> decks_core::engine::RunStyle {
    let mut style = decks_core::engine::RunStyle {
        bold: false,
        italic: false,
        underline: false,
        link: None,
        link_paint: None,
        font_family: marker_font.or(first.font_family.clone()),
        color: ms.color.clone().or(first.color.clone()),
        ..first.clone()
    };
    if let Some(pt) = ms.size.map(|s| s.points(text_pt)) {
        style.font_size_hp = Some((pt * 2.0).round().max(1.0) as u16);
        style.font_size_cpt = Some((pt * 100.0).round().max(1.0) as u32);
    }
    style
}

/// How far a centred or right-aligned layout's first line starts to the
/// right of where a left-aligned one would, in pixels; 0 for any other.
fn aligned_shift(layout: &pango::Layout) -> f64 {
    if layout.is_justify() || layout.alignment() == pango::Alignment::Left || layout.text().is_empty() {
        return 0.0;
    }
    let (_, logical) = layout.iter().line_extents();
    let left = layout.indent().max(0);
    f64::from((logical.x() - left).max(0)) / f64::from(pango::SCALE)
}

/// A bullet or number: its layout, left edge, and how far below the
/// paragraph's top it starts so that the two baselines line up.
struct Marker {
    layout: pango::Layout,
    x: f64,
    dy: f64,
}

/// One paragraph, laid out and placed relative to the box's inner origin.
struct Placed {
    layout: pango::Layout,
    marker: Option<Marker>,
    x: f64,
    y: f64,
}

/// A box's insets where it states none, across and down, in model units
/// (`Insets::DRAWINGML`, #1392).
const DEFAULT_INSET: (f64, f64) = (Insets::DRAWINGML.left, Insets::DRAWINGML.top);

/// Canvas pixels per model unit on each axis: equal on 16:9 slides and in the
/// 16:9 editor, distinct on exports of slides of another shape (`Chrome::Export`),
/// where vertical insets/margins stored in Y model units (`scale.y`) must
/// take the vertical slide factor (`slide_h / 540.0`).
#[derive(Clone, Copy, Debug)]
pub struct Scale {
    pub x: f64,
    pub y: f64,
}

impl From<f64> for Scale {
    fn from(s: f64) -> Self {
        Self { x: s, y: s }
    }
}

impl From<(f64, f64)> for Scale {
    fn from((x, y): (f64, f64)) -> Self {
        Self { x, y }
    }
}

/// Lay out a styled text box in the canvas rectangle `(x, y, w, h)` and
/// return the paragraph layouts with their positions, in canvas pixels.
/// `scale` is canvas pixels per model unit.
fn place(
    cr: &cairo::Context,
    text: &str,
    runs: &[Run],
    body: &TextBody,
    rect: (f64, f64, f64, f64),
    scale: impl Into<Scale>,
    desc: &pango::FontDescription,
) -> Vec<Placed> {
    place_with(cr, (text, runs), body, rect, scale.into(), desc, Pitch::Slide)
}

/// `place`, its lines spaced by `pitch`; `(text, runs)` is the box's text.
fn place_with(
    cr: &cairo::Context,
    (text, runs): (&str, &[Run]),
    body: &TextBody,
    rect: (f64, f64, f64, f64),
    scale: impl Into<Scale>,
    desc: &pango::FontDescription,
    pitch: Pitch,
) -> Vec<Placed> {
    let scale = scale.into();
    let file = place_fitted(cr, (text, runs), body, rect, scale, desc, pitch);
    if body.columns.is_none() || (body.text_factor.stretch() - 1.0).abs() < 1e-9 || stands_in_box(body, (rect.2, rect.3), scale, file.1) {
        return file.0;
    }
    // Columns as tall as the file's can run out of the model's box: a third
    // past it from a 4:3 slide, where the slide's foot cuts their last lines
    // off, or over the title when they are anchored to the box's foot. Such
    // a box breaks its columns at its own height, unless that leaves its
    // text taller still.
    let mut own = body.clone();
    own.text_factor.stretch = None;
    let own = place_fitted(cr, (text, runs), &own, rect, scale, desc, pitch);
    if own.1 < file.1 {
        own.0
    } else {
        file.0
    }
}

/// Whether text `content_h` tall, anchored as `body` says, stays between the
/// top and bottom edges of its box: it may run into the box's insets, but
/// not out of an oval's text rectangle.
fn stands_in_box(body: &TextBody, (bw, bh): (f64, f64), scale: Scale, content_h: f64) -> bool {
    let (_, t, _, b) = insets(body, (bw, bh), scale);
    let (_, ft, _, fb) = body.frame.as_ref().map_or((0.0, 0.0, 0.0, 0.0), |f| f.kind.text_inset(bw, bh));
    let top = t + body.anchor.offset(bh - t - b, content_h);
    top >= ft && top + content_h <= bh - fb
}

/// `place_with` at the one column height `column_height` gives `body`,
/// shrunk to it where the box shrinks its text, and how tall the text is.
fn place_fitted(
    cr: &cairo::Context,
    (text, runs): (&str, &[Run]),
    body: &TextBody,
    rect: (f64, f64, f64, f64),
    scale: Scale,
    desc: &pango::FontDescription,
    pitch: Pitch,
) -> (Vec<Placed>, f64) {
    // A `normAutofit` box is measured, not trusted: the file's
    // `fontScale`/`lnSpcReduction` are the last editor's stale cache (see
    // `shrink_font_to_fit`'s note), so the fit is recomputed from full size and
    // only ever shrinks.
    // Impress's search (`fit_like_impress`): it closes the line spacing
    // before it shrinks the type further, and measures the text 0.5 mm
    // (1.89 model units at 96 per inch) short.
    // A box of more lines than a slide holds fits at no scale, and each
    // trial of the search would lay them all out again (#2999).
    let breaks = text.matches([decks_core::engine::LINE_BREAK, '\n']).count();
    let fit = match body.autofit.filter(|_| breaks <= MAX_SPACED_LINES) {
        Some(_) => {
            // Columns fill to the file's height, so the fit is to that too.
            let room = column_height(body, content_box(body, (rect.2, rect.3), scale).1);
            // The box's type in the file's own points, not the model's
            // scaled sizes.
            let base_pt = runs
                .iter()
                .find(|r| !r.text.trim().is_empty())
                .and_then(|r| r.style.size_pt())
                .map(|pt| {
                    let k = body.text_factor.get();
                    // To the hundredth of a point the file gave it, so the
                    // fit's whole points are its own.
                    (pt / k * 100.0).round() / 100.0
                });
            Some(fit_like_impress(room, 0.5 / 25.4 * decks_core::engine::MODEL_UNITS_PER_INCH * scale.x, body.fit_base_pt(base_pt), body.autofit, &mut |trial| {
                place_inner(cr, text, runs, body, rect, scale, desc, Some(trial), pitch).1
            }))
        }
        None => None,
    };
    place_inner(cr, text, runs, body, rect, scale, desc, fit, pitch)
}

/// The box's inner size after its insets, in canvas pixels.
fn content_box(body: &TextBody, (bw, bh): (f64, f64), scale: Scale) -> (f64, f64) {
    let (l, t, r, b) = insets(body, (bw, bh), scale);
    ((bw - l - r).max(8.0), bh - t - b)
}

/// How far down the text of a box `inner_h` tall inside its insets runs.
/// In columns that is the box's height for its type in the file, which the
/// model's 16:9 slide shortens on one of another shape
/// (`FileTextFactor::stretch`): Impress breaks the columns there, and
/// shrinks a shrink-to-fit box's text to it. One column keeps the box's own.
/// `place_with` clears the stretch where the text would leave the box.
fn column_height(body: &TextBody, inner_h: f64) -> f64 {
    if body.columns.is_some() {
        inner_h * body.text_factor.stretch()
    } else {
        inner_h
    }
}

/// The box's insets in canvas pixels: its own, inside the text rectangle
/// of the shape it is drawn on, as an oval's text wraps inside the oval.
fn insets(body: &TextBody, (bw, bh): (f64, f64), scale: Scale) -> (f64, f64, f64, f64) {
    let (l, t, r, b) = match body.insets {
        Some(i) => (i.left * scale.x, i.top * scale.y, i.right * scale.x, i.bottom * scale.y),
        None => (DEFAULT_INSET.0 * scale.x, DEFAULT_INSET.1 * scale.y, DEFAULT_INSET.0 * scale.x, DEFAULT_INSET.1 * scale.y),
    };
    let (fl, ft, fr, fb) = body.frame.as_ref().map_or((0.0, 0.0, 0.0, 0.0), |f| f.kind.text_inset(bw, bh));
    (l + fl, t + ft, r + fr, b + fb)
}

/// A single line's height on a slide, in the type's size (see
/// `place_inner`).
const SINGLE_LINE: f64 = 1.2;

/// What a single line's pitch is measured from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pitch {
    /// A slide's text box: 1.2 times the type's size, whatever the font,
    /// as PowerPoint and Impress space it (#1584).
    Slide,
    /// A table cell: the font's own ascent and descent, as Impress spaces
    /// a cell's lines. Arial at 14 pt in the HR-to-Pay deck's annex
    /// tables stood 21 px apart in Impress (1.12 of its 18.7 px size)
    /// where 1.2 put them 22.4 apart, and the tables ran off the slide.
    Font,
    /// How tall a table row grows: `Font`, each line a `cell_line`. Lines
    /// are drawn at `Font`'s pitch.
    Row,
}

/// A font's vertical metrics from its OS/2 table, as fractions of the
/// type's size: `(line height, ascent)`. Impress takes a font's line from
/// the OS/2 win metrics (usWinAscent + usWinDescent), or from the typo
/// metrics plus the line gap where the font sets USE_TYPO_METRICS. Pango's
/// own ascent and descent come from hhea, which leaves the line gap out:
/// Carlito's line is 1.0 of its size there and 1.22 in Impress (#1393).
fn os2_line(font: &pango::Font) -> Option<(f64, f64)> {
    use pango::glib::translate::ToGlibPtr;
    use std::os::raw::{c_char, c_uint, c_void};
    #[link(name = "harfbuzz")]
    extern "C" {
        fn hb_font_get_face(font: *mut c_void) -> *mut c_void;
        fn hb_face_reference_table(face: *const c_void, tag: c_uint) -> *mut c_void;
        fn hb_blob_get_data(blob: *mut c_void, len: *mut c_uint) -> *const c_char;
        fn hb_blob_destroy(blob: *mut c_void);
    }
    let table = |tag: &[u8; 4]| -> Option<Vec<u8>> {
        let hb = unsafe { pango::ffi::pango_font_get_hb_font(font.to_glib_none().0) };
        if hb.is_null() {
            return None;
        }
        let tag = u32::from_be_bytes(*tag);
        // SAFETY: `hb` is the font's own harfbuzz font, alive as long as
        // `font`; the blob's data is copied before the blob is released.
        unsafe {
            let face = hb_font_get_face(hb.cast_mut().cast());
            let blob = hb_face_reference_table(face, tag);
            let mut len: c_uint = 0;
            let data = hb_blob_get_data(blob, &mut len);
            let bytes = (!data.is_null() && len > 0).then(|| std::slice::from_raw_parts(data.cast::<u8>(), len as usize).to_vec());
            hb_blob_destroy(blob);
            bytes
        }
    };
    let (head, os2) = (table(b"head")?, table(b"OS/2")?);
    let be16 = |t: &[u8], at: usize| t.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let upem = f64::from(be16(&head, 18)?);
    if upem <= 0.0 || os2.len() < 78 {
        return None;
    }
    let signed = |at: usize| be16(&os2, at).map(|v| f64::from(v as i16));
    let unsigned = |at: usize| be16(&os2, at).map(f64::from);
    if be16(&os2, 62)? & (1 << 7) != 0 {
        let (asc, desc, gap) = (signed(68)?, signed(70)?, signed(72)?);
        Some(((asc - desc + gap) / upem, asc / upem))
    } else {
        let (asc, desc) = (unsigned(74)?, unsigned(76)?);
        Some(((asc + desc) / upem, asc / upem))
    }
}

/// The first line's font's own line, `(height, ascent)` in pixels for type
/// `size_px` tall: the font's OS/2 line (`os2_line`), or where that cannot
/// be read Pango's ascent and descent unrounded. A cairo context hints
/// metrics to whole pixels, which put Inter's 29.04 px lines at 18 pt 30 px
/// apart; measured at 1000 px the rounding is lost.
fn font_line(layout: &pango::Layout, size_px: f64) -> Option<(f64, f64)> {
    let run = layout.line_readonly(0)?.runs().into_iter().next()?;
    let font = run.item().analysis().font();
    if let Some((h, a)) = os2_line(&font) {
        return Some((h * size_px, a * size_px));
    }
    let mut d = pango::prelude::FontExt::describe(&font);
    d.set_absolute_size(1000.0 * pango::SCALE as f64);
    let m = layout.context().metrics(Some(&d), None);
    let k = size_px / 1000.0 / pango::SCALE as f64;
    Some(((m.ascent() + m.descent()) as f64 * k, m.ascent() as f64 * k))
}

/// A single line's height and baseline depth under `pitch`, `or` where the
/// font cannot be measured. `pixel` is a 96 DPI pixel of the file's page.
fn single_line(pitch: Pitch, layout: &pango::Layout, size_px: f64, pixel: f64, or: (f64, f64)) -> (f64, f64) {
    if pitch == Pitch::Slide {
        return (SINGLE_LINE * size_px, size_px);
    }
    let (height, ascent) = font_line(layout, size_px).unwrap_or(or);
    (if pitch == Pitch::Row { cell_line(height, pixel) } else { height }, ascent)
}

/// A table row's line for a font whose own line is `height`, where `pixel`
/// is a 96 DPI pixel of the file's page: the next whole pixel when that is
/// at most half a pixel more, else `height`. LibreOffice 24.2 sets 14 pt
/// Arial 21 px apart (the font's 20.86) and 28 pt Carlito 46 (45.6), so 24
/// one-line rows drifted 4 px short (#3403), but 18 pt Carlito no less than
/// the font's 29.3. A fit to those measurements, not Impress's known rule.
fn cell_line(height: f64, pixel: f64) -> f64 {
    if pixel > 0.0 { height.max((height / pixel).round() * pixel) } else { height }
}

/// The first line's top shift and height under an exact pitch of `units`
/// pixels (or the plain line where there is none or it cannot be
/// measured), setting the layout's spacing for the lines after it. `line`
/// is the first line's `(height, ascent, type size)` in pixels; `reduction`
/// what a shrunk box takes off a plain line, as a fraction of it.
fn exact_line(layout: &pango::Layout, units: Option<f64>, line: (f64, f64, f64), pitch: Pitch, reduction: f64) -> (f64, f64) {
    let (line_h, ascent, size_px) = line;
    let reduction = reduction * line_h;
    let Some(exact_px) = units.filter(|_| line_h > 0.0) else {
        return (0.0, line_h - reduction);
    };
    // An exact pitch is already the shrunk box's (`units`): Impress
    // scales a fixed line height by the box's spacing scale alone.
    // Pango's factor multiplies the font's own line height, not the
    // line's rounded extents: from those the ethical-review deck's wrapped
    // bullet stood 11.7 pt under its first line in the PDF where Impress
    // draws 16.57.
    let font_h = layout.line_readonly(0).map_or(0, |l| l.height()) as f64 / pango::SCALE as f64;
    let font_h = if font_h > 0.0 { font_h } else { line_h };
    layout.set_line_spacing((exact_px / font_h) as f32);
    // PowerPoint and Impress give the first line the same pitch, and move
    // its baseline by what the pitch differs from a single line, as Impress
    // adds it to the line's ascent: under single it comes off above the
    // text (the ethical-review deck's 16.57 pt lines of 20 pt type, which
    // used to keep a whole 24 pt, overflowed the box and shrank type that
    // Impress draws at full size). The baseline stands where a single
    // line's would, by the same measure as a proportional line: one size
    // down a line 1.2 sizes tall on a slide. Taken from Pango's own line,
    // the ethical-review deck's bullets sat 3 pt high under each heading.
    if size_px <= 0.0 {
        return (exact_px - line_h, exact_px);
    }
    let (single, single_base) = if pitch == Pitch::Slide { (SINGLE_LINE * size_px, size_px) } else { font_line(layout, size_px).unwrap_or((line_h, ascent)) };
    let baseline = exact_px - (single - single_base);
    (baseline - ascent, exact_px)
}

/// The largest type each of `lines` sets, in pixels at the drawing's scale:
/// the sizes of the runs in the line (byte offsets into the paragraph's
/// text, each line after the one before), the run its break was written in
/// when it is empty, and the box's own size where a run has none. A title
/// whose small first line breaks to a large second one is spaced from the
/// small line, as Pango scales the lines after it by their own heights. The
/// runs are walked once beside the lines: a search from the first run for
/// every line cost lines times runs (#2999).
fn line_sizes_px(
    para: &[Run],
    lines: impl IntoIterator<Item = std::ops::Range<usize>>,
    end_run: Option<&decks_core::engine::RunStyle>,
    lead: Option<&decks_core::engine::RunStyle>,
    desc: &pango::FontDescription,
    text_scale: f64,
) -> Vec<f64> {
    let base = {
        let size = f64::from(desc.size()) / pango::SCALE as f64;
        if desc.is_size_absolute() { size } else { size * 96.0 / 72.0 }
    };
    let px = |s: &decks_core::engine::RunStyle| s.size_pt().map_or(base, |pt| pt * text_scale * 96.0 / 72.0);
    // The first run that reaches the line, and where its text starts.
    let (mut first, mut first_at) = (0, 0);
    lines
        .into_iter()
        .map(|line| {
            while para.get(first).is_some_and(|r| first_at + r.text.len() <= line.start) {
                first_at += para[first].text.len();
                first += 1;
            }
            let mut at = first_at;
            let mut largest: Option<f64> = None;
            for r in &para[first..] {
                if at >= line.end.max(line.start + 1) {
                    break;
                }
                at += r.text.len();
                if !r.text.is_empty() {
                    largest = Some(largest.map_or(px(&r.style), |l| l.max(px(&r.style))));
                }
            }
            largest.unwrap_or_else(|| end_run.or(para.first().map(|r| &r.style)).or(lead).map_or(base, px))
        })
        .collect()
}

/// The height of a slide paragraph's lines after its first, spaced as
/// Impress spaces them (`slide_lines`): `para` is the paragraph's runs, its
/// style and the style of the run before it; `text_scale` the scale its
/// type is drawn at and `units_scale` an exact pitch's (a shrunk box's
/// spacing scale, not its type's); `reduction` what a shrunk box takes off
/// a proportional line.
fn later_slide_lines(
    layout: &pango::Layout,
    (para, st, lead): (&[Run], &decks_core::engine::ParaStyle, Option<&decks_core::engine::RunStyle>),
    desc: &pango::FontDescription,
    (text_scale, units_scale): (f64, f64),
    reduction: f64,
) -> f64 {
    // The empty line a closing break opens keeps a whole line under a
    // proportion below 100%: Impress closes up only the lines with text,
    // so a centred title at 90% ending in `<a:br>` (the 2022-2023
    // delegated-authorities deck's slide titles) sits 3 px higher than
    // closing every line drew it.
    let text_lines = layout.line_count() - i32::from(para.last().is_some_and(|r| r.text.ends_with(decks_core::engine::LINE_BREAK)));
    let line_height = |n: usize, size: f64| match st.line_spacing {
        Some(decks_core::engine::Spacing::Units(u)) => u * units_scale,
        Some(decks_core::engine::Spacing::Lines(f)) if n as i32 >= text_lines => SINGLE_LINE * size * (f.max(1.0) * (1.0 - reduction)).max(0.1),
        Some(decks_core::engine::Spacing::Lines(f)) => SINGLE_LINE * size * (f * (1.0 - reduction)).max(0.1),
        None => SINGLE_LINE * size * (1.0 - reduction).max(0.1),
    };
    let lines = layout.lines_readonly();
    let ranges = lines.iter().map(|l| {
        let start = l.start_index().max(0) as usize;
        start..start + l.length().max(0) as usize
    });
    let sizes = line_sizes_px(para, ranges, st.end_run.as_ref(), lead, desc, text_scale);
    slide_lines(layout, &sizes, &line_height)
}

/// Spaces a slide paragraph's lines after the first as Impress does, and
/// returns their height. Each line is `height(size)` tall for the largest
/// type it sets (`sizes`, one per line) and stands its baseline 0.2 of that
/// size above its foot, the rest of the line above: so a baseline stands
/// 0.2 of the line before's size plus its own line less 0.2 of its own
/// size below the one before. Pango's line-spacing factor scales each line
/// by the line's own font instead, so a 22 pt line under a 39 pt one stood
/// 3.6 pt too close to it, and the title measured short enough that the
/// PCM deck's shrunk title kept 41 pt where Impress draws 39 (#1408).
/// Pango places a line by its logical extents, which an absolute line
/// height grows or shrinks evenly above and below the font's; each
/// line's height is solved so its baseline lands where Impress's would.
/// Lines past `MAX_SPACED_LINES` share one pitch.
fn slide_lines(layout: &pango::Layout, sizes: &[f64], height: &dyn Fn(usize, f64) -> f64) -> f64 {
    const BELOW: f64 = SINGLE_LINE - 1.0;
    let to_px = |v: i32| f64::from(v) / f64::from(pango::SCALE);
    // Each line's byte range, and the font's own ascent and descent on it,
    // read before the spacing changes (which drops these lines).
    let lines: Vec<(u32, u32, f64, f64)> = layout
        .lines_readonly()
        .iter()
        .map(|l| {
            let logical = l.extents().1;
            let ascent = -to_px(logical.y());
            let start = l.start_index().max(0) as u32;
            (start, start + l.length().max(0) as u32, ascent, to_px(logical.height()) - ascent)
        })
        .collect();
    if lines.len() < 2 || sizes.len() != lines.len() {
        return 0.0;
    }
    layout.set_line_spacing(0.0);
    // A copy: Pango keeps its lines when handed the list it already has.
    let attrs = layout.attributes().and_then(|a| a.copy()).unwrap_or_default();
    let spaced = lines.len().min(MAX_SPACED_LINES);
    // The seams reach one line further, to where the shared height starts.
    let seams = justified_seams(layout, &lines[..lines.len().min(spaced + 1)]);
    let mut more: Vec<pango::Attribute> = Vec::new();
    // A line-height attribute from line `n`'s start, or its seam, to `end`,
    // and the strip over the seam before it.
    let mut set = |n: usize, line_h: f64, end: u32| {
        let mut attr = pango::AttrInt::new_line_height_absolute((line_h * f64::from(pango::SCALE)).round() as i32);
        attr.set_start_index(seams[n].map_or(lines[n].0, |(_, after)| after));
        attr.set_end_index(end);
        more.push(attr.into());
        if let Some((before, after)) = seams[n] {
            // One unit tall: a thin strip at the middle of its font's box,
            // inside both lines' extents, so it moves neither.
            let mut seam = pango::AttrInt::new_line_height_absolute(1);
            seam.set_start_index(before);
            seam.set_end_index(after);
            more.push(seam.into());
        }
    };
    let mut below = lines[0].3;
    let mut total = 0.0;
    for (n, &(_, end, ascent, descent)) in lines.iter().enumerate().take(spaced).skip(1) {
        let own = height(n, sizes[n]);
        total += own;
        let gap = BELOW * sizes[n - 1] + own - BELOW * sizes[n];
        let line_h = 2.0 * (gap - below) - ascent + descent;
        below = (line_h - ascent + descent) / 2.0;
        set(n, line_h, seams.get(n + 1).copied().flatten().map_or(end, |(before, _)| before));
    }
    // The lines past the bound share one attribute, as tall as their pitch:
    // a height solved against the line before is not that, and repeated it
    // set them too close or too far apart. The largest of their types sizes
    // it, so that none of them overlap.
    if spaced < lines.len() {
        let own = height(spaced, sizes[spaced..].iter().copied().fold(0.0, f64::max));
        total += own * (lines.len() - spaced) as f64;
        set(spaced, own, lines[lines.len() - 1].1);
    }
    layout.set_attributes(Some(&with_attributes(Some(attrs), more)));
    total
}

/// Where a justified paragraph's line-height attributes meet around each
/// break after its first line (`lines` by byte range): from the end of the
/// line before's text, before its trailing space, to after the next line's
/// first character; None where a break is not after a space, or the line
/// after it is no more than that character.
///
/// Pango 1.52 justifies a line that breaks where its attributes change as
/// if its trailing space still took room: the line it measured when it
/// broke there still counts the space it then drops. Each line ended one
/// space short of the right margin, and the future delivery deck's
/// justified overview read ragged by 4 pt against Impress's (#1392).
fn justified_seams(layout: &pango::Layout, lines: &[(u32, u32, f64, f64)]) -> Vec<Option<(u32, u32)>> {
    let mut seams = vec![None; lines.len()];
    if !layout.is_justify() {
        return seams;
    }
    let text = layout.text();
    let text = text.as_str();
    let slice = |a: u32, b: u32| text.get(a as usize..b as usize).unwrap_or("");
    for n in 1..lines.len() {
        let (before, (start, end)) = (slice(lines[n - 1].0, lines[n - 1].1), (lines[n].0, lines[n].1));
        let space = before.len() - before.trim_end().len();
        let first = slice(start, end).chars().next().map_or(0, char::len_utf8);
        if space > 0 && first > 0 && slice(start, end).trim_end().len() > first {
            seams[n] = Some((start - space as u32, start + first as u32));
        }
    }
    seams
}

/// `runs` sized so that a shrunk box's `font_k` draws each at the whole
/// point of its file's type (`k` model points to the file's point) nearest
/// its scaled size (`TextBody::shrunk_pt`), as Impress rounds every run's size and
/// not only the first: 28 pt at 80.4% draws at 23, not 22 (#3010).
/// Measured with the unrounded 22.75 a title shrank a point further than
/// Impress's (#1408).
fn round_run_sizes(runs: &[Run], font_k: f64, body: &TextBody) -> Vec<Run> {
    let k = body.text_factor.get();
    runs.iter()
        .map(|r| {
            let mut r = r.clone();
            if let Some(pt) = r.style.size_pt() {
                let drawn = body.shrunk_pt(pt / k, font_k) * k;
                let cpt = (drawn / font_k * 100.0).round().max(1.0);
                r.style.font_size_cpt = Some(cpt as u32);
                r.style.font_size_hp = Some((cpt / 50.0).round().min(f64::from(u16::MAX)) as u16);
            }
            r
        })
        .collect()
}

/// The size Impress measures type of `pt` points at when it breaks lines.
/// It lays a slide's text out on a 600 dpi reference device, where the
/// font's height, already in whole hundredths of a millimetre, is a whole
/// number of pixels: 14 pt is 494 hundredths, 116.69 pixels, measured as
/// 117 (14.04 pt). Measured against LibreOffice 24.2, a line of 14 pt Arial
/// wraps unless its box is 0.29% wider than the line, 20 pt (167 pixels
/// for 166.77) 0.2%; 12, 18 and 24 pt, whole pixels already, wrap only
/// when they overrun, and 13, 16 and 28 pt, rounded down, fit 0.1% over.
/// Drawn, the type keeps its own size.
fn measured_pt(pt: f64) -> f64 {
    let mm100 = (pt * 2540.0 / 72.0).round();
    let px = (mm100 * 600.0 / 2540.0).round();
    if px > 0.0 { px * 72.0 / 600.0 } else { pt }
}

/// What a manual line break after a space is shown as: Pango breaks no
/// line before a line separator, so it counted the space and wrapped the
/// word before it ("Dayforce TA " over a break wrapped "TA" in a box
/// "Dayforce TA" fits, backlog-reduction deck, slide 2). Impress lets the
/// space hang past the edge as at any line's end, and the break after it
/// then opens an empty line of its own. A letter before a paragraph break,
/// the separator's three bytes in all, allows a break after the space and
/// leaves every byte where the text has it; `hide_openers` draws it as
/// nothing.
const OPENER: &str = "\u{e9}\n";

/// `para`'s runs with each line break after a space shown as `OPENER`,
/// and the byte offsets of those openers: the first `MAX_SPACED_LINES` of
/// them, the breaks after those left as they are.
fn open_breaks(para: &[Run]) -> (Vec<Run>, Vec<u32>) {
    let (mut at, mut offset, mut prev) = (Vec::new(), 0, None);
    let runs = para
        .iter()
        .map(|r| {
            let mut text = String::with_capacity(r.text.len());
            for c in r.text.chars() {
                if c == decks_core::engine::LINE_BREAK && prev == Some(' ') && at.len() < MAX_SPACED_LINES {
                    at.push((offset + text.len()) as u32);
                    text.push_str(OPENER);
                } else {
                    text.push(c);
                }
                prev = Some(c);
            }
            offset += text.len();
            Run { text, style: r.style.clone() }
        })
        .collect();
    (runs, at)
}

/// `runs` set as `layout`'s text, their openers at `at` hidden.
fn show(layout: &pango::Layout, runs: &[Run], at: &[u32], scale: f64) {
    let text: String = runs.iter().map(|r| r.text.as_str()).collect();
    set_styled_text(layout, &text, runs, scale);
    hide_openers(layout, at);
}

/// The openers at `at` drawn as nothing and as tall as their line, so a
/// line they open is empty but whole. One Pango unit wide, not none: Pango
/// breaks before nothing that takes no room, and the opener would ride
/// the line the space overran.
fn hide_openers(layout: &pango::Layout, at: &[u32]) {
    if at.is_empty() {
        return;
    }
    let mut more: Vec<pango::Attribute> = Vec::new();
    // The openers are in the text's order, as the lines are: one walk over
    // the lines places them all.
    let mut openers = at.iter().copied().peekable();
    let mut iter = layout.iter();
    while let Some(end) = iter.line_readonly().map(|l| (l.start_index() + l.length()) as u32) {
        while let Some(i) = openers.next_if(|&i| i < end) {
            let logical = iter.line_extents().1;
            let ink = pango::Rectangle::new(0, 0, 0, 0);
            let room = pango::Rectangle::new(0, logical.y() - iter.baseline(), 1, logical.height());
            let mut a: pango::Attribute = pango::AttrShape::new(&ink, &room).into();
            a.set_start_index(i);
            a.set_end_index(i + 2);
            more.push(a);
            // Its run's character spacing would take it below nothing too.
            let mut tight: pango::Attribute = pango::AttrInt::new_letter_spacing(0).into();
            tight.set_start_index(i);
            tight.set_end_index(i + 2);
            more.push(tight);
        }
        if !iter.next_line() {
            break;
        }
    }
    let attrs = layout.attributes().and_then(|a| a.copy());
    layout.set_attributes(Some(&with_attributes(attrs, more)));
}

/// How much wider than drawn Impress measures `para`'s type
/// (`measured_pt`), its runs weighed by length: `font_k` is a shrunk box's
/// scale and `k` model points per point of the file's type, the size
/// Impress sees.
fn measure_ratio(para: &[Run], font_k: f64, k: f64) -> f64 {
    let (mut sum, mut chars) = (0.0, 0.0);
    for r in para {
        let (Some(pt), n) = (r.style.size_pt(), r.text.chars().count() as f64) else { continue };
        let file_pt = pt / k * font_k;
        if file_pt > 0.0 && n > 0.0 {
            sum += measured_pt(file_pt) / file_pt * n;
            chars += n;
        }
    }
    if chars > 0.0 { sum / chars } else { 1.0 }
}

/// `st` with its end mark sized as a shrunk box draws it: an empty
/// paragraph's line takes the box's font scale as its runs do, rounded to
/// the nearest point (editeng's `SeekCursor` for the empty line).
fn round_end_mark(mut st: decks_core::engine::ParaStyle, fit: Option<Autofit>, body: &TextBody) -> decks_core::engine::ParaStyle {
    if let (Some(a), Some(end)) = (fit.filter(|a| a.font_scale < 1.0), st.end_run.as_mut()) {
        let mark = [Run { text: String::new(), style: end.clone() }];
        *end = round_run_sizes(&mark, a.font_scale, body)[0].style.clone();
    }
    st
}

/// A paragraph's height as `place_inner` counts it (`h` in whole pixels,
/// its first line `first_h`), unrounded, as Impress measures. Whole pixels
/// per line put a box that just holds its lines over at a small zoom and
/// pushed the rest on a column: the overpayment dashboard's three 6.56 pt
/// lines in a 23.9 pt box (#1407).
fn unrounded_height(layout: &pango::Layout, first_h: f64, h: f64) -> f64 {
    layout.line_readonly(0).map_or(h, |l| {
        let first = l.extents().1.height() as f64 / pango::SCALE as f64;
        first_h + layout.size().1 as f64 / pango::SCALE as f64 - first
    })
}

/// Widen `layout` from the box's `width` to its longest line, for a box that
/// does not wrap (`wrap="none"`): its lines end only where the text does.
/// A line longer than the box runs out of it as Impress grows such a box,
/// from its left edge, both sides of its centre or its right edge, as the
/// paragraph is aligned. Returns how far left of the box the layout starts.
fn unwrap(layout: &pango::Layout, width: f64, align: ParaAlign) -> f64 {
    layout.set_width(-1);
    let natural = layout.size().0 as f64 / pango::SCALE as f64;
    let overhang = (natural - width).max(0.0);
    layout.set_width(((width + overhang) * pango::SCALE as f64).ceil() as i32 + 1);
    overhang
        * match align {
            ParaAlign::Center => 0.5,
            ParaAlign::Right => 1.0,
            ParaAlign::Left | ParaAlign::Justify => 0.0,
        }
}

#[allow(clippy::too_many_arguments)]
fn place_inner(
    cr: &cairo::Context,
    text: &str,
    runs: &[Run],
    body: &TextBody,
    rect: (f64, f64, f64, f64),
    scale: impl Into<Scale>,
    desc: &pango::FontDescription,
    fit: Option<Autofit>,
    pitch: Pitch,
) -> (Vec<Placed>, f64) {
    let scale = scale.into();
    let (bx, by, bw, bh) = rect;
    let floored = fit.filter(|a| a.font_scale < 1.0).map(|a| round_run_sizes(runs, a.font_scale, body));
    let runs = floored.as_deref().unwrap_or(runs);
    let (l, t, r, b) = insets(body, (bw, bh), scale);
    let box_w = (bw - l - r).max(8.0);
    let inner_h = bh - t - b;
    // Text set in columns (`numCol`) wraps to one column's width and runs
    // on into the next when it reaches the bottom, as PowerPoint and
    // Impress fill them. A paragraph moves whole to the next column.
    let (count, gap) = body.columns.map_or((1usize, 0.0), |c| (c.count.max(1) as usize, c.gap * scale.x));
    let inner_w = ((box_w - gap * (count - 1) as f64) / count as f64).max(8.0);
    let column_h = column_height(body, inner_h);
    let paras: Vec<Vec<Run>> = if runs.is_empty() {
        text.split('\n').map(|p| vec![Run { text: p.to_string(), style: Default::default() }]).collect()
    } else {
        paragraphs(runs).into_iter().map(bounded_runs).collect()
    };
    let lead = paragraph_lead_styles(runs);
    let styles: Vec<_> = (0..paras.len()).map(|i| round_end_mark(body.para(i), fit, body)).collect();
    let empty: Vec<bool> = paras.iter().map(|p| p.iter().all(|r| r.text.trim().is_empty())).collect();
    let marks = markers(&styles, &empty);

    // The recomputed fit draws every size smaller; a plain box draws at
    // full size with default line spacing.
    // Impress also rounds a shrunk box's type to whole points; the model's
    // sizes are the slide's, scaled to its 960 units, so that rounding (at
    // most half a point) is not repeated here.
    let font_k = fit.map_or(1.0, |a| a.font_scale);
    // A shrunk box closes the space between its paragraphs as it closes
    // its lines: Impress draws a 10 pt `spcBef` at 9 pt where it takes
    // 10% off the line spacing. Left whole, a box that fits at 15 pt with
    // 90% spacing in Impress measured too tall here, and was drawn at 14
    // pt at full spacing, its lines wrapped elsewhere (the inclusion
    // committee deck's annex).
    let spacing_k = 1.0 - fit.map_or(0.0, |a| a.line_reduction);
    let text_scale = scale.x * font_k;
    let mut desc = desc.clone();
    if font_k != 1.0 {
        desc.set_absolute_size(desc.size() as f64 * font_k);
    }
    let desc = &desc;

    let mut placed = Vec::new();
    let mut sizes = Vec::new();
    for (i, (para, st)) in paras.iter().zip(&styles).enumerate() {
        let para_text: String = para.iter().map(|r| r.text.as_str()).collect();
        let g = st.geometry(inner_w, scale.x, marks[i].is_some());
        let layout = text_layout(cr);
        layout.set_font_description(Some(desc));
        // Impress breaks lines as its 600 dpi reference device measures the
        // type, a little wider or narrower than it draws it: wrapping at the
        // width that measure leaves breaks where Impress does, a justified
        // paragraph's too.
        let ratio = measure_ratio(para, font_k, body.text_factor.get());
        layout.set_width((g.text_width / ratio * pango::SCALE as f64) as i32);
        layout.set_wrap(pango::WrapMode::WordChar);
        set_indent_and_tabs(&layout, st, body.text_factor, scale.x, &g, g.first_indent);
        // The paragraph's own line spacing is set below, once the line's
        // own height is known.
        let fraction = if let Some(decks_core::engine::Spacing::Lines(f)) = st.line_spacing { Some(f) } else { None };
        match st.align {
            ParaAlign::Left => layout.set_alignment(pango::Alignment::Left),
            ParaAlign::Center => layout.set_alignment(pango::Alignment::Center),
            ParaAlign::Right => layout.set_alignment(pango::Alignment::Right),
            ParaAlign::Justify => layout.set_justify(true),
        }
        // An empty paragraph still has its runs' height: give it a space,
        // in the run its break was written in.
        if para_text.is_empty() {
            let mut style = st
                .end_run
                .clone()
                .or_else(|| para.first().map(|r| r.style.clone()))
                .or_else(|| lead.get(i).cloned().flatten())
                .unwrap_or_default();
            // Impress highlights nothing on an empty line.
            (style.highlight, style.highlight_color) = (false, None);
            set_styled_text(&layout, " ", &[Run { text: " ".into(), style }], text_scale);
        } else if para_text.ends_with(decks_core::engine::LINE_BREAK) {
            // A break that ends the paragraph starts a line of its own,
            // empty but as tall as the text before it: PowerPoint and
            // Impress count it, so a centred title ending in `<a:br/>`
            // sits half a line higher. Pango ends the paragraph at a final
            // line separator; a zero-width space after it opens that line.
            // That line is set in the paragraph's end mark where it has
            // one, as the two draw it, else in the break's own run.
            let (mut runs, opened) = open_breaks(para);
            if let Some(mut style) = st.end_run.clone() {
                (style.highlight, style.highlight_color) = (false, None);
                runs.push(Run { text: "\u{200B}".into(), style });
            } else if let Some(last) = runs.last_mut() {
                last.text.push('\u{200B}');
            }
            show(&layout, &runs, &opened, text_scale);
        } else {
            let (runs, opened) = open_breaks(para);
            show(&layout, &runs, &opened, text_scale);
        }
        let overhang = if body.no_wrap { unwrap(&layout, g.text_width, st.align) } else { 0.0 };
        // A paragraph spaced by its font is, on a slide too.
        let pitch = if pitch == Pitch::Slide && st.font_line { Pitch::Font } else { pitch };
        let line_h = layout
            .line_readonly(0)
            .map(|line| line.pixel_extents().1.height() as f64)
            .unwrap_or(0.0);
        // Impress spaces a slide's lines by the type's size, not the
        // font's: a single line is 1.2 times the size tall with its
        // baseline one size down, whatever the font (Arial, Calibri and
        // Times at 18, 36 and 72 pt all measure so, from a pptx or an odp).
        // Pango's own pitch is the font's ascent and descent, 1.12 of the
        // size for Arial, and the pay-centre deck's 36 pt outline drew
        // 54 px apart where Impress draws 57.5 (#1584).
        let first_line = layout.line_readonly(0).map_or(0..usize::MAX, |l| {
            let start = l.start_index().max(0) as usize;
            start..start + l.length().max(0) as usize
        });
        let size_px = line_sizes_px(para, [first_line], st.end_run.as_ref(), lead.get(i).and_then(|r| r.as_ref()), desc, text_scale)[0];
        let ascent = layout.baseline() as f64 / pango::SCALE as f64;
        // An empty paragraph keeps its own line spacing whole in a shrunk
        // box: Impress lays its line out apart from the others
        // (`CreateAndInsertEmptyLine`), with the paragraph's proportional
        // or fixed spacing and not the box's spacing scale, so a blank
        // line in a box at 80% stands a fifth of a line taller than the
        // text around it closes (#3010).
        let (line_k, line_reduction) = if para_text.is_empty() { (1.0, 0.0) } else { (spacing_k, fit.map_or(0.0, |a| a.line_reduction)) };
        let exact = matches!(st.line_spacing, Some(decks_core::engine::Spacing::Units(_)));
        let (top, first_h) = if exact || line_h <= 0.0 || size_px <= 0.0 {
            let units = match st.line_spacing {
                Some(decks_core::engine::Spacing::Units(u)) => Some(u * scale.x * line_k),
                _ => None,
            };
            exact_line(&layout, units, (line_h, ascent, size_px), pitch, line_reduction)
        } else {
            // The paragraph's own spacing (a:lnSpc 90% is 0.9 of single),
            // times a shrunk box's spacing scale, as Impress multiplies
            // them (90% in a box at 80% is 72%).
            let fraction = (fraction.unwrap_or(1.0) * line_k).max(0.1);
            // A single line, and its baseline's depth in it (`Pitch`).
            let (single, single_base) = single_line(pitch, &layout, size_px, scale.x * body.text_factor.get(), (line_h, ascent));
            // Pango's factor multiplies the height the font gives a line
            // (its line gap included), not the line's extents.
            let font_line = layout.line_readonly(0).map_or(0, |l| l.height()) as f64 / pango::SCALE as f64;
            let font_line = if font_line > 0.0 { font_line } else { line_h };
            layout.set_line_spacing((fraction * single / font_line) as f32);
            // The first line takes the same pitch: more than single goes
            // above it, as a paragraph at 130% stands 30% of a line further
            // from the one before it (the CNSC deck's outline), and less
            // than single comes off above it. Impress lifts a 36 pt line at
            // 90% by 4.9 pt and at 80% by 8.3 pt (a tenth and a fifth of
            // its 43.2 pt line are 4.3 and 8.6); the ethical-review deck's
            // title at 90% drew 6 px low when the first line was left whole.
            // A shrunk box's reduction comes off it likewise.
            let whole = single * fraction;
            let baseline = whole - (single - single_base);
            (baseline - ascent, whole)
        };
        // Space above the first paragraph is not drawn: the inset is the
        // box's top margin, as PowerPoint lays it out.
        //
        // A percentage (`spcPct`) is of the type's size, as LibreOffice
        // imports it (20% of 36 pt is 7.2 pt, where 20% of its 43.2 pt line
        // stood 1.4 pt further apart), and of its size before a shrunk box
        // scales it: Impress makes it a distance at import and the box's
        // spacing scale alone closes it, so a box shrunk to a quarter keeps
        // that 7.2 pt at 90% where taking it of the shrunk line left 2 pt
        // and drew 9 pt type where Impress fits 6 (#3010).
        let before = if i > 0 { st.space_before.resolve(size_px / font_k / scale.x) * scale.x * spacing_k } else { 0.0 };
        // The marker takes the first run's font, size and colour unless it
        // has its own, and sits on the first line's baseline.
        let marker = marks[i].as_ref().zip(g.marker_x).map(|(label, mx)| {
            let ml = text_layout(cr);
            ml.set_font_description(Some(desc));
            let first = para.first().map(|r| r.style.clone()).unwrap_or_default();
            let text_pt = first.size_pt().unwrap_or(18.0);
            let ms = &st.marker;
            let (label, marker_font) = marker_glyph(ms.font.as_deref(), label);
            let label = &label;
            let mut style = marker_run_style(&first, ms, marker_font, text_pt);
            // Impress highlights a number with its first run, not a bullet.
            if matches!(st.bullet, decks_core::engine::Bullet::Char(_)) {
                (style.highlight, style.highlight_color) = (false, None);
            }
            set_styled_text(&ml, label, &[Run { text: label.clone(), style }], text_scale);
            // A marker wider than the room it hangs in pushes the first
            // line past it, as LibreOffice lays it out: a bullet with no
            // margin to hang in (marL 0) otherwise sits on the text.
            let overlap = mx + ml.pixel_extents().1.width() as f64 - g.text_x;
            if overlap > 0.0 {
                set_indent_and_tabs(&layout, st, body.text_factor, scale.x, &g, g.first_indent + overlap);
            }
            let dy = (layout.baseline() - ml.baseline()) as f64 / pango::SCALE as f64;
            Marker { layout: ml, x: mx, dy }
        });
        // A centred or right-aligned paragraph's marker moves with its
        // first line, as PowerPoint and Impress draw it: it hangs the
        // indent's distance before the line's text, not at the paragraph's
        // margin (the 2024-06-12 HR and pay report's centred, ticked last
        // line, whose tick sat a whole half-line away from its text).
        let marker = marker.map(|m| Marker { x: m.x + aligned_shift(&layout), ..m });
        // The paragraph's height as Impress counts it: its first line,
        // then Pango's pitch for each line after, unrounded. The layout's
        // pixel height rounds to the nearest pixel and a line's pixel
        // extents round outward, so where the font is not hinted (a PDF,
        // or GTK's own unhinted text) they differ and every paragraph came
        // up a pixel short: the HR pay report's 15 pt bullets drew 17 pt
        // apart where Impress draws 18, 11 pt high by the slide's foot
        // (#1385).
        //
        // A slide's lines after the first are spaced as Impress spaces
        // them, each by the largest type it sets (`slide_lines`).
        let h = if pitch == Pitch::Slide && line_h > 0.0 && size_px > 0.0 {
            let lead = lead.get(i).and_then(|r| r.as_ref());
            first_h + later_slide_lines(&layout, (para, st, lead), desc, (text_scale, scale.x * spacing_k), fit.map_or(0.0, |a| a.line_reduction))
        } else {
            unrounded_height(&layout, first_h, first_h + layout.pixel_size().1 as f64 - line_h)
        };
        let marker = marker.map(|m| Marker { x: m.x - overhang, ..m });
        // The last paragraph's space after is not the text's: Impress
        // counts a paragraph's lower spacing "not in the last" (editeng's
        // `CalcHeight`), so a box's text ends at its last line, where it
        // fits a shrunk box and anchors a centred or bottom one.
        let after = if i + 1 < paras.len() { st.space_after.resolve(size_px / font_k / scale.x) * scale.x * spacing_k } else { 0.0 };
        placed.push(Placed { layout, marker, x: g.text_x - overhang, y: top });
        sizes.push((before, h, after));
    }
    let (slots, content_h) = column_slots(&sizes, count, column_h, body.grows);
    for (p, (column, y)) in placed.iter_mut().zip(slots) {
        let col_x = column as f64 * (inner_w + gap);
        p.x += col_x;
        p.y += y;
        if let Some(m) = p.marker.as_mut() {
            m.x += col_x;
        }
    }
    let dy = body.anchor.offset(inner_h, content_h);
    for p in &mut placed {
        p.x += bx + l;
        p.y += by + t + dy;
        if let Some(m) = p.marker.as_mut() {
            m.x += bx + l;
        }
    }
    (placed, content_h)
}

/// Where each paragraph of `sizes` (its space before, its height, then
/// its space after) goes in `count` columns `column_h` tall: its column
/// and its top in it, then how far down the tallest column runs. A
/// paragraph moves whole to the next column when it would run past the
/// column's foot, unless it heads its column or the column is the last,
/// and heading a column it drops its space before.
///
/// A box that grows to hold its text (`a:spAutoFit`) grows its columns
/// too: where its last column would run past its foot, the columns are
/// the shortest that hold the text. PowerPoint saves such a box at the
/// height its text fits, so its columns break there; breaking them at
/// the box as saved sent the monthly HR and pay report's sixth-slide
/// paragraph on to the second column, whose last line then ran 15 px out
/// of the box, where PowerPoint and Impress keep it in the first.
fn column_slots(sizes: &[(f64, f64, f64)], count: usize, column_h: f64, grows: bool) -> (Vec<(usize, f64)>, f64) {
    let fill = |limit: f64| {
        let (mut column, mut y, mut tallest) = (0usize, 0.0f64, 0.0f64);
        let mut slots = Vec::with_capacity(sizes.len());
        for &(before, h, after) in sizes {
            y += before;
            if column + 1 < count && y > 0.0 && y + h > limit {
                (tallest, column, y) = (tallest.max(y), column + 1, 0.0);
            }
            slots.push((column, y));
            y += h + after;
        }
        (slots, y.max(tallest), y)
    };
    let (slots, content_h, last) = fill(column_h);
    if !grows || count < 2 || last <= column_h + 1e-6 {
        return (slots, content_h);
    }
    // A column's foot can only fall at the end of a run of paragraphs:
    // try each such height, shortest first.
    let mut heights: Vec<f64> = Vec::new();
    for i in 0..sizes.len() {
        let mut run = 0.0;
        for (k, &(before, h, after)) in sizes[i..].iter().enumerate() {
            if k > 0 {
                run += before;
            }
            if run + h > column_h {
                heights.push(run + h);
            }
            run += h + after;
        }
    }
    heights.sort_by(f64::total_cmp);
    heights
        .into_iter()
        .map(|limit| (limit, fill(limit)))
        .find(|(limit, (_, _, last))| *last <= limit + 1e-6)
        .map_or((slots, content_h), |(_, (s, c, _))| (s, c))
}

/// The height a text body needs laid out `w` canvas pixels wide, its
/// insets included: what a table row grows to so its cells' text fits,
/// its lines sized as a cell's row counts them (`Pitch::Row`).
pub fn text_body_height(
    cr: &cairo::Context,
    text: &str,
    runs: &[Run],
    body: &TextBody,
    w: f64,
    scale: impl Into<Scale>,
    desc: &pango::FontDescription,
) -> f64 {
    let scale = scale.into();
    let (_, t, _, b) = insets(body, (w, 0.0), scale);
    place_inner(cr, text, runs, body, (0.0, 0.0, w, 0.0), scale, desc, None, Pitch::Row).1 + t + b
}

/// Draw `layout` at `(x, y)`, its highlights and underlines painted here.
/// Pango's own background fills a line's whole pitch, so spaced lines ran
/// into one block where Impress paints each as tall as its font. The
/// underlines are drawn here too, where Impress draws them (`underline`).
fn show_highlighted(cr: &cairo::Context, layout: &pango::Layout, x: f64, y: f64) {
    cr.move_to(x, y);
    let Some(attrs) = layout.attributes().and_then(|a| a.copy()) else {
        return pangocairo::functions::show_layout(cr, layout);
    };
    let backgrounds = attrs.filter(|a| a.type_() == pango::AttrType::Background);
    let underlines = attrs.filter(|a| a.type_() == pango::AttrType::Underline);
    if backgrounds.is_none() && underlines.is_none() {
        return pangocairo::functions::show_layout(cr, layout);
    }
    if let Some(backgrounds) = backgrounds {
        let _ = cr.save();
        for ((bx, by, bw, bh), c) in highlight_rects(layout, &backgrounds.attributes()) {
            cr.set_source_rgb(f64::from(c.red()) / 65535.0, f64::from(c.green()) / 65535.0, f64::from(c.blue()) / 65535.0);
            cr.rectangle(x + bx, y + by, bw, bh);
            let _ = cr.fill();
        }
        let _ = cr.restore();
    }
    let plain = layout.copy();
    plain.set_attributes(Some(&attrs));
    cr.move_to(x, y);
    pangocairo::functions::show_layout(cr, &plain);
    if underlines.is_some() {
        draw_underlines(cr, layout, x, y);
    }
}

/// The fonts whose own underline Impress ignores: VCL's
/// `FontsDontUseUnderlineMetrics` in LibreOffice 24.2 (tdf#152267,
/// tdf#154235), the faces standing in for Arial, Times New Roman and
/// Courier New.
const FONTS_WITHOUT_UNDERLINE_METRICS: [&str; 3] = ["Liberation Serif", "Liberation Sans", "Liberation Mono"];

/// Where Impress draws a run's single underline: (top below the baseline,
/// thickness, whether it is put on whole pixels), in the font's units.
///
/// VCL takes a font's own underline position and thickness (`post`, as
/// Pango does), except for `FONTS_WITHOUT_UNDERLINE_METRICS`: for those it
/// centres the rule half the font's descent below the baseline and makes
/// it a quarter of the descent thick, a descent over a third of the
/// ascent counting as that third (`ImplFontMetricData::
/// ImplInitTextLineSize`, the rule Letters follows for Writer in
/// `writer_underline`). Measured in LibreOffice 24.2.7.2, Arial (Liberation
/// Sans) from 11 to 32 pt, bold and regular alike: centred 0.11 em below
/// the baseline, 0.055 em thick, where its descent (0.212 em) gives 0.106
/// and 0.053. Liberation Sans Bold's own underline is on the baseline
/// (-0.001 em), so Pango's ran through an underlined bold line's
/// descenders, and OCR could no longer read the line.
fn underline(family: &str, metrics: &pango::FontMetrics) -> (f64, f64, bool) {
    let px = |v: i32| f64::from(v) / f64::from(pango::SCALE);
    if !FONTS_WITHOUT_UNDERLINE_METRICS.contains(&family) {
        return (-px(metrics.underline_position()), px(metrics.underline_thickness()), false);
    }
    let (ascent, descent) = (px(metrics.ascent()), px(metrics.descent()));
    let d = if descent > 0.0 { descent } else { ascent / 10.0 };
    let thickness = (if 3.0 * d > ascent { ascent / 3.0 } else { d }) / 4.0;
    (d / 2.0 - thickness / 2.0, thickness, true)
}

/// Fill the underline of each underlined run of `layout`, drawn at
/// `(x, y)`: where `underline` puts it about the run's (raised or lowered)
/// baseline, in the run's colour, else the current source.
fn draw_underlines(cr: &cairo::Context, layout: &pango::Layout, x: f64, y: f64) {
    use pango::prelude::FontExt;
    let px = |v: i32| f64::from(v) / f64::from(pango::SCALE);
    let mut iter = layout.iter();
    loop {
        if let Some(line) = iter.line_readonly() {
            let baseline = y + px(iter.baseline());
            let mut run_x = x + px(iter.line_extents().1.x());
            for run in line.runs() {
                let width = px(run.glyph_string().width());
                let item = run.item();
                let attrs = item.analysis().extra_attrs();
                let int = |t: pango::AttrType| {
                    attrs.iter().filter_map(move |a| a.downcast_ref::<pango::AttrInt>().filter(|i| i.type_() == t)).map(|i| i.value())
                };
                if int(pango::AttrType::Underline).next_back().is_some_and(|u| u != 0) {
                    let font = item.analysis().font();
                    let family = font.describe().family().map(|f| f.to_string()).unwrap_or_default();
                    let (below, thickness, snapped) = underline(&family, &font.metrics(None));
                    let rise: f64 = int(pango::AttrType::Rise).map(px).sum();
                    // The last foreground wins, as Pango applies them.
                    let colour = attrs
                        .iter()
                        .rev()
                        .find_map(|a| a.downcast_ref::<pango::AttrColor>().filter(|c| c.type_() == pango::AttrType::Foreground))
                        .map(|c| c.color());
                    let _ = cr.save();
                    if let Some(c) = colour {
                        cr.set_source_rgb(f64::from(c.red()) / 65535.0, f64::from(c.green()) / 65535.0, f64::from(c.blue()) / 65535.0);
                    }
                    cr.new_path();
                    let top = baseline - rise + below;
                    let (top, height) = if snapped { snap_rule(cr, top, thickness) } else { (top, thickness) };
                    cr.rectangle(run_x, top, width, height);
                    let _ = cr.fill();
                    let _ = cr.restore();
                }
                run_x += width;
            }
        }
        if !iter.next_line() {
            break;
        }
    }
}

/// A horizontal rule `thickness` tall at `top`, put on whole device pixels
/// when drawn to pixels, as VCL puts an underline: (top, height) in user
/// space. A thin rule left between two pixel rows would be drawn as two
/// pale ones. PDF and other vector targets keep the exact position.
fn snap_rule(cr: &cairo::Context, top: f64, thickness: f64) -> (f64, f64) {
    let raster = matches!(cr.target().type_(), cairo::SurfaceType::Image | cairo::SurfaceType::Recording);
    let ((_, y0), (_, y1)) = (cr.user_to_device(0.0, top), cr.user_to_device(0.0, top + thickness));
    if !raster || !(y0.is_finite() && y1.is_finite()) || y1 <= y0 {
        return (top, thickness);
    }
    let d0 = y0.round();
    let d1 = y1.round().max(d0 + 1.0);
    match (cr.device_to_user(0.0, d0), cr.device_to_user(0.0, d1)) {
        (Ok((_, u0)), Ok((_, u1))) => (u0, u1 - u0),
        _ => (top, thickness),
    }
}

/// The bands `backgrounds` paint on `layout`, relative to its origin: one
/// for each highlighted run on each line, from its font's ascent to its
/// descent about its (raised or lowered) baseline.
fn highlight_rects(layout: &pango::Layout, backgrounds: &[pango::Attribute]) -> Vec<((f64, f64, f64, f64), pango::Color)> {
    use pango::prelude::FontExt;
    let px = |v: i32| f64::from(v) / f64::from(pango::SCALE);
    // Each kind is one to a run, in the text's order and apart: a search by
    // halves, as a search from the first for every drawn run costs drawn
    // runs times highlights (#2999).
    fn covering(attrs: &[pango::Attribute], at: usize) -> Option<&pango::Attribute> {
        let after = attrs.partition_point(|a| a.start_index() as usize <= at);
        attrs[..after].last().filter(|a| at < a.end_index() as usize)
    }
    let colour_at = |at: usize| covering(backgrounds, at).and_then(|a| a.downcast_ref::<pango::AttrColor>()).map(|a| a.color());
    let rises: Vec<_> = layout.attributes().map(|a| a.attributes()).unwrap_or_default().into_iter().filter(|a| a.type_() == pango::AttrType::Rise).collect();
    let text = layout.text();
    let text = text.as_str();
    // The spaces that end a paragraph hang with no width
    // (`hang_trailing_spaces`); Impress highlights them all the same.
    let kept = text.trim_end_matches([' ', '\t', '\u{a0}']).len();
    let hung: String = text[kept..].chars().filter(|c| *c != '\t').collect();
    let mut rects = Vec::new();
    let mut iter = layout.iter();
    loop {
        if let Some(run) = iter.run_readonly() {
            let item = run.item();
            let (start, end) = (item.offset() as usize, (item.offset() + item.length()) as usize);
            let logical = iter.run_extents().1;
            let after = colour_at(kept).filter(|_| end == kept && !hung.is_empty());
            // A hidden opener or a hung space takes no room to speak of.
            if logical.width() > 1 && (colour_at(start).is_some() || after.is_some()) {
                let font = item.analysis().font();
                let metrics = font.metrics(None);
                let rise = covering(&rises, start)
                    .and_then(|a| a.downcast_ref::<pango::AttrInt>())
                    .map_or(0, |a| a.value());
                let top = px(iter.baseline() - rise - metrics.ascent());
                let height = px(metrics.ascent() + metrics.descent());
                if let Some(colour) = colour_at(start) {
                    rects.push(((px(logical.x()), top, px(logical.width()), height), colour));
                }
                if let Some(colour) = after {
                    let space = pango::Layout::new(&layout.context());
                    space.set_font_description(Some(&font.describe_with_absolute_size()));
                    space.set_text(&hung);
                    let left = px(logical.x() + logical.width());
                    rects.push(((left, top, px(space.extents().1.width()), height), colour));
                }
            }
        }
        if !iter.next_run() {
            break;
        }
    }
    rects
}

/// Draw a text box whose `body` carries paragraph styles, in the current
/// source colour for runs that name none.
#[allow(clippy::too_many_arguments)]
pub fn draw_text_body(
    cr: &cairo::Context,
    text: &str,
    runs: &[Run],
    body: &TextBody,
    rect: (f64, f64, f64, f64),
    scale: impl Into<Scale>,
    desc: &pango::FontDescription,
    pitch: Pitch,
) {
    let scale = scale.into();
    // Text on its side is laid out in the box turned a quarter, about its
    // centre, each inset kept on its side of the box (`Turn::insets`).
    if let Some(turn) = body.turn {
        let (x, y, w, h) = rect;
        let turned = TextBody { insets: Some(turn.insets(body.insets.unwrap_or(Insets::DRAWINGML))), turn: None, ..body.clone() };
        let _ = cr.save();
        cr.translate(x + w / 2.0, y + h / 2.0);
        cr.rotate(turn.radians());
        draw_text_body(cr, text, runs, &turned, (-h / 2.0, -w / 2.0, h, w), Scale { x: scale.y, y: scale.x }, desc, pitch);
        let _ = cr.restore();
        return;
    }
    for p in place_with(cr, (text, runs), body, rect, scale, desc, pitch) {
        if let Some(m) = &p.marker {
            show_highlighted(cr, &m.layout, m.x, p.y + m.dy);
        }
        show_highlighted(cr, &p.layout, p.x, p.y);
    }
}

/// One laid-out stretch of a box's text: a layout, where it is drawn, and
/// which bytes of the box's text it shows.
struct Stretch {
    layout: pango::Layout,
    x: f64,
    y: f64,
    start: usize,
    len: usize,
}

/// The box's text as the canvas lays it out (DCK-007): one stretch per
/// paragraph.
#[allow(clippy::too_many_arguments)]
fn stretches(
    cr: &cairo::Context,
    text: &str,
    runs: &[Run],
    body: &TextBody,
    rect: (f64, f64, f64, f64),
    scale: f64,
    desc: &pango::FontDescription,
) -> Vec<Stretch> {
    let mut start = 0;
    place(cr, text, runs, body, rect, scale, desc)
        .into_iter()
        .zip(text.split('\n'))
        .map(|(p, para)| {
            let s = Stretch { layout: p.layout, x: p.x, y: p.y, start, len: para.len() };
            start += para.len() + 1;
            s
        })
        .collect()
}

/// Rectangles (canvas pixels, in the box's unrotated frame) covering bytes
/// `start..end` of the box's text, line by line; for a caret, one thin
/// bar where the next character goes.
#[allow(clippy::too_many_arguments)]
pub fn range_rects(
    cr: &cairo::Context,
    text: &str,
    runs: &[Run],
    body: &TextBody,
    rect: (f64, f64, f64, f64),
    scale: f64,
    desc: &pango::FontDescription,
    (start, end): (usize, usize),
) -> Vec<(f64, f64, f64, f64)> {
    let k = pango::SCALE as f64;
    let mut out = Vec::new();
    for s in stretches(cr, text, runs, body, rect, scale, desc) {
        let (ps, pe) = (s.start, s.start + s.len);
        if start == end {
            if (ps..=pe).contains(&start) {
                let (strong, _) = s.layout.cursor_pos((start - ps) as i32);
                out.push((s.x + strong.x() as f64 / k, s.y + strong.y() as f64 / k, 1.5, (strong.height() as f64 / k).max(1.0)));
                break;
            }
            continue;
        }
        if end <= ps || start > pe {
            continue;
        }
        let (a, b) = ((start.max(ps) - ps) as i32, (end.min(pe) - ps) as i32);
        let mut iter = s.layout.iter();
        loop {
            if let Some(line) = iter.line_readonly() {
                let (_, logical) = iter.line_extents();
                let (ls, le) = (line.start_index(), line.start_index() + line.length());
                let top = s.y + logical.y() as f64 / k;
                let height = logical.height() as f64 / k;
                if a < le && b > ls {
                    for pair in line.x_ranges(a.max(ls), b.min(le)).chunks(2) {
                        if let [x0, x1] = pair {
                            out.push((s.x + *x0 as f64 / k, top, (*x1 - *x0) as f64 / k, height));
                        }
                    }
                } else if s.len == 0 {
                    // A selected empty paragraph: a sliver, so the
                    // selection visibly spans it.
                    out.push((s.x + logical.x() as f64 / k, top, 4.0, height));
                }
            }
            if !iter.next_line() {
                break;
            }
        }
    }
    out
}

/// The byte offset of the box's text nearest the canvas point `(px, py)`
/// in the box's unrotated frame: where a click puts the caret.
#[allow(clippy::too_many_arguments)]
pub fn offset_at(
    cr: &cairo::Context,
    text: &str,
    runs: &[Run],
    body: &TextBody,
    rect: (f64, f64, f64, f64),
    scale: f64,
    desc: &pango::FontDescription,
    (px, py): (f64, f64),
) -> usize {
    let all = stretches(cr, text, runs, body, rect, scale, desc);
    // The paragraph under the point, else the last one above it.
    let Some(s) = all
        .iter()
        .rev()
        .find(|s| py >= s.y)
        .or(all.first())
    else {
        return 0;
    };
    let k = pango::SCALE as f64;
    let (_, index, trailing) = s.layout.xy_to_index(((px - s.x) * k) as i32, ((py - s.y) * k) as i32);
    let para = &text[s.start..s.start + s.len];
    let mut at = (index.max(0) as usize).min(para.len());
    while !para.is_char_boundary(at) {
        at -= 1;
    }
    let at = para[at..].char_indices().nth(trailing.max(0) as usize).map_or(para.len(), |(i, _)| at + i);
    s.start + at
}

#[cfg(test)]
mod tests {
    use super::*;
    use decks_core::engine::{Anchor, Bullet, ParaStyle, RunStyle, TabStop};

    fn ctx() -> cairo::Context {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 400, 400).unwrap();
        cairo::Context::new(&surface).unwrap()
    }

    fn desc() -> pango::FontDescription {
        let mut d = pango::FontDescription::from_string("Sans");
        d.set_absolute_size(12.0 * pango::SCALE as f64);
        d
    }

    fn runs(text: &str) -> Vec<Run> {
        vec![Run { text: text.into(), style: RunStyle::default() }]
    }

    /// A space underlined in red in `family` at 40 px, drawn at (10, 10):
    /// the pixel rows the rule covers, and the run's font's family,
    /// metrics and baseline.
    fn underlined_space(family: &str) -> (Vec<usize>, String, pango::FontMetrics, f64) {
        use pango::prelude::FontExt;
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 300, 100).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let layout = pangocairo::functions::create_layout(&cr);
        let mut d = pango::FontDescription::from_string(family);
        d.set_absolute_size(40.0 * pango::SCALE as f64);
        layout.set_font_description(Some(&d));
        layout.set_text(" ");
        let attrs = pango::AttrList::new();
        attrs.insert(pango::AttrInt::new_underline(pango::Underline::Single));
        attrs.insert(pango::AttrColor::new_foreground(65535, 0, 0));
        layout.set_attributes(Some(&attrs));
        show_highlighted(&cr, &layout, 10.0, 10.0);
        drop(cr);
        let font = layout.line_readonly(0).unwrap().runs()[0].item().analysis().font();
        let family = font.describe().family().map(|f| f.to_string()).unwrap_or_default();
        let baseline = 10.0 + f64::from(layout.baseline()) / f64::from(pango::SCALE);
        let stride = surface.stride() as usize;
        let data = surface.take_data().unwrap();
        let rows = (0..100).filter(|y| data[y * stride + 4 * 12 + 2] > 64).collect();
        (rows, family, font.metrics(None), baseline)
    }

    /// Liberation Sans, Impress's Arial, is underlined by its descent, on
    /// whole pixel rows, half its descent below the baseline: not on the
    /// baseline, where its bold face's own underline is.
    #[test]
    fn a_liberation_face_is_underlined_by_its_descent() {
        if !font_installed("Liberation Sans") {
            eprintln!("skipping: Liberation Sans not installed");
            return;
        }
        let (rows, family, metrics, baseline) = underlined_space("Liberation Sans Bold");
        assert_eq!(family, "Liberation Sans");
        let px = |v: i32| f64::from(v) / f64::from(pango::SCALE);
        let (below, thickness, snapped) = underline(&family, &metrics);
        assert!(snapped);
        let d = px(metrics.descent());
        assert!((below + thickness / 2.0 - d / 2.0).abs() < 1e-9 && (thickness - d / 4.0).abs() < 1e-9, "{below} {thickness} {d}");
        assert!(below > 2.0 * -px(metrics.underline_position()).max(0.1), "{below} vs the font's own");
        let top = (baseline + below).round() as usize;
        let bottom = ((baseline + below + thickness).round() as usize).max(top + 1);
        assert_eq!(rows, (top..bottom).collect::<Vec<_>>());
    }

    /// Any other face is underlined where it says, as Pango would.
    #[test]
    fn another_face_is_underlined_where_it_says() {
        if !font_installed("DejaVu Sans") {
            eprintln!("skipping: DejaVu Sans not installed");
            return;
        }
        let (rows, family, metrics, baseline) = underlined_space("DejaVu Sans");
        assert_eq!(family, "DejaVu Sans");
        let px = |v: i32| f64::from(v) / f64::from(pango::SCALE);
        assert_eq!(underline(&family, &metrics), (-px(metrics.underline_position()), px(metrics.underline_thickness()), false));
        let (top, bottom) = (baseline - px(metrics.underline_position()), baseline - px(metrics.underline_position()) + px(metrics.underline_thickness()));
        assert!(!rows.is_empty() && rows.iter().all(|&y| y as f64 + 1.0 > top && (y as f64) < bottom), "{rows:?} in {top}..{bottom}");
    }

    /// Text on its side runs along the box's height, turned the way it
    /// says: a box as tall as the text is long holds it on one line.
    #[test]
    fn turned_text_runs_along_the_boxs_height() {
        use decks_core::engine::Turn;
        let ink = |turn: Option<Turn>| {
            let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 400, 400).unwrap();
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(0.0, 0.0, 0.0);
            let body = TextBody { turn, ..Default::default() };
            draw_text_body(&cr, "Capabilities", &runs("Capabilities"), &body, (180.0, 20.0, 40.0, 360.0), 1.0, &desc(), Pitch::Slide);
            drop(cr);
            let stride = surface.stride() as usize;
            let data = surface.take_data().unwrap();
            let inked: Vec<(usize, usize)> = (0..400)
                .flat_map(|y| (0..400).map(move |x| (x, y)))
                .filter(|&(x, y)| data[y * stride + 4 * x + 3] > 128)
                .collect();
            let (xs, ys): (Vec<usize>, Vec<usize>) = inked.into_iter().unzip();
            (*xs.iter().min().unwrap(), *xs.iter().max().unwrap(), *ys.iter().min().unwrap(), *ys.iter().max().unwrap())
        };
        for turn in [Turn::Clockwise, Turn::Anticlockwise] {
            let (x0, x1, y0, y1) = ink(Some(turn));
            assert!(y1 - y0 > 3 * (x1 - x0), "{turn:?}: {x0}..{x1} x {y0}..{y1}");
            assert!(x0 >= 180 && x1 < 220, "{turn:?} stays in its box: {x0}..{x1}");
        }
        // Level, the word wraps down the narrow box a few letters a line.
        let (x0, x1, y0, y1) = ink(None);
        assert!(x1 - x0 < 45 && y1 - y0 > 30, "{x0}..{x1} x {y0}..{y1}");
    }


    /// Lays `runs` out in a box `w` wide, as the canvas does.
    fn placed(runs: &[Run], w: f64) -> Vec<Placed> {
        let text: String = runs.iter().map(|r| r.text.as_str()).collect();
        place(&ctx(), &text, runs, &TextBody::default(), (0.0, 0.0, w, 400.0), 1.0, &desc())
    }

    fn sized(text: &str, pt: u16) -> Run {
        Run { text: text.into(), style: RunStyle { font_size_hp: Some(pt * 2), ..Default::default() } }
    }

    /// #2999: the text past the styled runs a layout takes is spaced by the
    /// size it is drawn at. Drawn at the box's size and spaced by its own,
    /// its lines overlapped.
    #[test]
    fn lines_past_the_styled_runs_are_spaced_by_their_drawn_size() {
        let runs = vec![sized("word ", 4); decks_core::engine::text_body::MAX_STYLED_RUNS + 900];
        let all = placed(&runs, 300.0);
        let layout = &all[0].layout;
        let mut iter = layout.iter();
        let mut baselines = vec![iter.baseline()];
        while iter.next_line() {
            baselines.push(iter.baseline());
        }
        let gaps: Vec<i32> = baselines.windows(2).map(|w| w[1] - w[0]).collect();
        let (low, high) = (*gaps.iter().min().unwrap(), *gaps.iter().max().unwrap());
        assert!(high - low <= pango::SCALE, "lines {low} to {high} units apart");
    }

    /// #2999: the lines past `MAX_SPACED_LINES` keep the pitch of those
    /// before them, and the height measured is the height drawn: a box
    /// anchored at its foot keeps its last line there.
    #[test]
    fn lines_past_the_spaced_lines_keep_the_pitch_and_the_foot() {
        use decks_core::engine::text_body::{Anchor, MAX_SPACED_LINES};
        use decks_core::engine::{ParaStyle, Spacing};
        let br = decks_core::engine::LINE_BREAK;
        let broken = |n: usize| vec![sized(&format!("x{br}").repeat(n - 1), 12), sized("x", 12)];
        let wrapped = |n: usize| vec![sized(&"wwwwwwwwww ".repeat(n), 12)];
        for spacing in [None, Some(0.9), Some(1.5)] {
            let para = ParaStyle { line_spacing: spacing.map(Spacing::Lines), ..Default::default() };
            let body = TextBody { anchor: Anchor::Bottom, paras: vec![para], ..Default::default() };
            let baselines = |runs: &[Run], w: f64| {
                let text: String = runs.iter().map(|r| r.text.as_str()).collect();
                let all = place(&ctx(), &text, runs, &body, (0.0, 0.0, w, 400.0), 1.0, &desc());
                let mut iter = all[0].layout.iter();
                let mut out = Vec::new();
                loop {
                    out.push(all[0].y + f64::from(iter.baseline()) / f64::from(pango::SCALE));
                    if !iter.next_line() {
                        return out;
                    }
                }
            };
            for (what, runs, short, w) in [
                ("broken", broken(MAX_SPACED_LINES + 200), broken(10), 300.0),
                ("wrapped", wrapped(MAX_SPACED_LINES + 200), wrapped(10), 90.0),
            ] {
                let long = baselines(&runs, w);
                assert!(long.len() > MAX_SPACED_LINES + 100, "{what}: {} lines", long.len());
                let pitch = long[1] - long[0];
                // Under single spacing the lines before the bound already
                // alternate between two pitches, so there only those after
                // it are compared, and the foot is not.
                let even = spacing != Some(0.9);
                for (n, gap) in long.windows(2).map(|p| p[1] - p[0]).enumerate().skip(1) {
                    if !even && n <= MAX_SPACED_LINES {
                        continue;
                    }
                    // One line, where the shared height takes over, may be a
                    // few pixels off.
                    let slack = if n + 1 == MAX_SPACED_LINES { 5.0 } else { 0.5 };
                    assert!((gap - pitch).abs() <= slack, "{what} {spacing:?} line {n}: {gap} for {pitch}");
                }
                if even {
                    let (foot, short_foot) = (long[long.len() - 1], *baselines(&short, w).last().unwrap());
                    assert!((foot - short_foot).abs() <= 5.0, "{what} {spacing:?}: last line at {foot}, not {short_foot}");
                }
            }
        }
    }

    /// #2999: larger type past `MAX_SPACED_LINES` sizes the pitch the lines
    /// there share, so that none of them overlap.
    #[test]
    fn larger_type_past_the_spaced_lines_does_not_overlap() {
        let small = "wwwwwwwwww ".repeat(decks_core::engine::text_body::MAX_SPACED_LINES + 100);
        let runs = [sized(&small, 12), sized(&"ww ".repeat(20), 36)];
        let all = placed(&runs, 90.0);
        let mut iter = all[0].layout.iter();
        let mut baselines = Vec::new();
        loop {
            baselines.push(f64::from(iter.baseline()) / f64::from(pango::SCALE));
            if !iter.next_line() {
                break;
            }
        }
        // A 36 pt line is 57.6 px tall.
        let last = baselines[baselines.len() - 1] - baselines[baselines.len() - 2];
        assert!(last >= 57.0, "{last}");
    }

    /// #2999: many runs on many lines add a bounded count of attributes to
    /// the layout, and lose no text.
    #[test]
    fn very_many_runs_on_very_many_lines_add_a_bounded_count_of_attributes() {
        let br = decks_core::engine::LINE_BREAK;
        let runs: Vec<Run> = (0..20_000).map(|i| sized(&format!("x {br}"), 10 + i % 2)).collect();
        let all = placed(&runs, 300.0);
        let layout = &all[0].layout;
        assert_eq!(layout.text().matches('x').count(), runs.len());
        let attrs = layout.attributes().unwrap().attributes();
        for kind in [pango::AttrType::Size, pango::AttrType::AbsoluteLineHeight, pango::AttrType::Shape] {
            let n = attrs.iter().filter(|a| a.type_() == kind).count();
            assert!(n <= decks_core::engine::text_body::MAX_STYLED_RUNS + 2, "{n} {kind:?} attributes");
        }
    }

    /// #2999: a box of more lines than a slide holds is not searched for a
    /// fit, which lays it out over and over; no scale would fit it.
    #[test]
    fn a_box_of_more_lines_than_a_slide_holds_is_not_searched_for_a_fit() {
        let br = decks_core::engine::LINE_BREAK;
        let runs = [sized(&format!("x{br}").repeat(decks_core::engine::text_body::MAX_SPACED_LINES + 1), 20)];
        let body = TextBody { autofit: Some(Autofit { font_scale: 1.0, line_reduction: 0.0 }), ..Default::default() };
        let size = |body: &TextBody| {
            let all = place(&ctx(), &runs[0].text, &runs, body, (0.0, 0.0, 300.0, 400.0), 1.0, &desc());
            let attrs = all[0].layout.attributes().unwrap().attributes();
            let size = attrs.iter().find_map(|a| a.downcast_ref::<pango::AttrSize>().map(|a| a.size()));
            size.unwrap()
        };
        assert_eq!(size(&body), size(&TextBody::default()));
    }

    /// A space before a manual line break hangs past the box's edge, as
    /// Impress lets it: "Dayforce TA" keeps its line in a box it fits, and
    /// the break then opens an empty line of its own before "award", as
    /// LibreOffice 24.2 lays out the backlog-reduction deck's slide 2. In
    /// a box the space fits too, the break is an ordinary one. The text
    /// keeps its bytes where they were, for the caret and selection.
    #[test]
    fn a_space_before_a_line_break_hangs() {
        let body = TextBody { insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let placed = |t: &str, w: f64| place_inner(&ctx(), t, &runs(t), &body, (0.0, 0.0, w, 400.0), 1.0, &desc(), None, Pitch::Slide);
        let place = |t: &str, w: f64| placed(t, w).0.remove(0);
        let line = place("Dayforce TA", 4000.0);
        let w = f64::from(line.layout.line_readonly(0).unwrap().extents().1.width()) / f64::from(pango::SCALE);
        let three = placed("Dayforce TA\u{2028}x\u{2028}award", 4000.0).1;
        let text = "Dayforce TA \u{2028}award ";
        let tight = place(text, w + 1.0);
        assert_eq!(tight.layout.text().len(), text.len(), "the bytes stay where they were");
        let lines = lines_of(&tight);
        assert_eq!(lines[0], "Dayforce TA ", "the space hangs: {lines:?}");
        assert_eq!(lines.len(), 3, "an empty line opens: {lines:?}");
        assert!((placed(text, w + 1.0).1 - three).abs() < 0.01, "three whole lines: {} for {three}", placed(text, w + 1.0).1);
        assert_eq!(lines_of(&place(text, w + 10.0)).len(), 2, "room for the space: an ordinary break");
        // Set tight, as the deck's run is (`spc="-15"`): the spacing does
        // not take the break below nothing, where it would stay on the line.
        let tight_run = |t: &str| vec![Run { text: t.into(), style: RunStyle { letter_spacing_cpt: Some(-15), ..Default::default() } }];
        let spaced = place_inner(&ctx(), "Dayforce TA", &tight_run("Dayforce TA"), &body, (0.0, 0.0, 4000.0, 400.0), 1.0, &desc(), None, Pitch::Slide).0;
        let w = f64::from(spaced[0].layout.line_readonly(0).unwrap().extents().1.width()) / f64::from(pango::SCALE);
        let p = place_inner(&ctx(), text, &tight_run(text), &body, (0.0, 0.0, w + 1.0, 400.0), 1.0, &desc(), None, Pitch::Slide).0;
        assert_eq!(lines_of(&p[0]).len(), 3, "spaced, an empty line opens: {:?}", lines_of(&p[0]));
    }

    fn lines_of(p: &Placed) -> Vec<String> {
        let t = p.layout.text();
        (0..p.layout.line_count())
            .filter_map(|i| p.layout.line_readonly(i))
            .map(|l| t[l.start_index() as usize..(l.start_index() + l.length()) as usize].to_string())
            .collect()
    }

    /// Lines break inside words where Impress breaks them, measured on the
    /// render-lab fixture `decks/line-break-punctuation`'s text: after a
    /// hyphen before a digit, never at a slash past the first word, never
    /// between a full stop and a number. A word too long for its line still
    /// fills it, the slash that fits included.
    #[test]
    fn lines_break_inside_words_where_impress_breaks_them() {
        let body = TextBody { insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let mono = |t: &str| vec![Run { text: t.into(), style: RunStyle { font_size_hp: Some(24), font_family: Some("monospace".into()), ..Default::default() } }];
        let place = |t: &str, w: f64| place(&ctx(), t, &mono(t), &body, (0.0, 0.0, w, 400.0), 1.0, &desc()).remove(0);
        let em = f64::from(place("0000000000", 4000.0).layout.line_readonly(0).unwrap().extents().1.width()) / f64::from(pango::SCALE) / 10.0;
        for (text, chars, want) in [
            ("in 2018-2019", 9.6, vec!["in 2018-", "2019"]),
            ("zzz COVID-19", 11.6, vec!["zzz COVID-", "19"]),
            ("zzz abcd/efgh", 10.6, vec!["zzz ", "abcd/efgh"]),
            ("abcd/efgh zzz", 6.6, vec!["abcd/", "efgh ", "zzz"]),
            ("zzz abcd /efgh", 11.6, vec!["zzz abcd ", "/efgh"]),
            ("zzz No.5678", 8.6, vec!["zzz ", "No.5678"]),
            ("zzz abcd/efgh/ijkl", 10.6, vec!["zzz ", "abcd/efgh/", "ijkl"]),
            ("zzz abcd/efgh/ijkl", 9.6, vec!["zzz ", "abcd/efgh", "/ijkl"]),
        ] {
            let placed = place(text, chars * em);
            assert_eq!(placed.layout.text().as_str(), text, "the bytes stay where they were");
            assert_eq!(lines_of(&placed), want, "{text:?} in {chars} characters");
        }
    }

    /// A linked run breaks nowhere inside, as Impress lays out its link
    /// field: a URL that doesn't fit after "See" starts the next line
    /// whole, rather than breaking at its first hyphen or slash.
    #[test]
    fn a_linked_run_moves_to_the_next_line_whole() {
        let link = RunStyle { link: Some("https://example.org/x".into()), ..Default::default() };
        let url = "example.org/pupil-and-voice";
        let runs = vec![
            Run { text: "See ".into(), style: RunStyle::default() },
            Run { text: url.into(), style: link },
            Run { text: " end.".into(), style: RunStyle::default() },
        ];
        let text: String = runs.iter().map(|r| r.text.as_str()).collect();
        let body = TextBody { insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let placed = place(&ctx(), &text, &runs, &body, (0.0, 0.0, 175.0, 200.0), 1.0, &desc());
        let lines = lines_of(&placed[0]);
        assert!(lines.iter().any(|l| l.contains(url)), "the link whole on one line: {lines:?}");
        // Unlinked, the same text breaks inside it.
        let plain = place(&ctx(), &text, &super::tests::runs(&text), &body, (0.0, 0.0, 175.0, 200.0), 1.0, &desc());
        let plain_lines = lines_of(&plain[0]);
        assert!(!plain_lines.iter().any(|l| l.contains(url)), "plain text breaks at its hyphens: {plain_lines:?}");
    }

    /// A field stands on one line however narrow its box, as Impress lays
    /// out a slide number: "13" in a box narrower than it runs past the
    /// box, where the same text as a plain run breaks between its digits
    /// (LibreOffice 24.2.7.2, boxes from 8 to 20.3 px wide).
    #[test]
    fn a_field_breaks_nowhere() {
        let body = TextBody { insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let lines = |field: bool| {
            let runs = vec![Run { text: "13".into(), style: RunStyle { field, ..Default::default() } }];
            let wide = place(&ctx(), "13", &runs, &body, (0.0, 0.0, 400.0, 200.0), 1.0, &desc());
            let w = f64::from(wide[0].layout.line_readonly(0).unwrap().extents().1.width()) / f64::from(pango::SCALE);
            lines_of(&place(&ctx(), "13", &runs, &body, (0.0, 0.0, w * 0.9, 200.0), 1.0, &desc())[0])
        };
        assert_eq!(lines(true), ["13"], "the field whole");
        assert_eq!(lines(false), ["1", "3"], "plain text breaks");
    }

    /// A link longer than its line still breaks, a character at a time,
    /// as Impress breaks a field it can't fit: it never runs past the box.
    #[test]
    fn a_link_longer_than_its_line_still_breaks() {
        let link = RunStyle { link: Some("https://example.org/x".into()), ..Default::default() };
        let url = "https://www.gov.uk/government/publications/parent-pupil-and-learner-voice-omnibus-surveys";
        let runs = vec![Run { text: "See ".into(), style: RunStyle::default() }, Run { text: url.into(), style: link }];
        let text: String = runs.iter().map(|r| r.text.as_str()).collect();
        let body = TextBody { insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let placed = place(&ctx(), &text, &runs, &body, (0.0, 0.0, 240.0, 300.0), 1.0, &desc());
        let lines = lines_of(&placed[0]);
        let (w, _) = placed[0].layout.pixel_size();
        assert!(lines.len() > 2, "broken over lines: {lines:?}");
        assert!(w <= 241, "within the box: {w}");
        // As Impress breaks a field: on a line of its own, then a full
        // line at a time, not back at its last slash or hyphen.
        assert_eq!(lines[0], "See ", "{lines:?}");
        assert_eq!(lines[1..].concat(), url);
        for i in 1..lines.len() - 1 {
            let line_w = placed[0].layout.line_readonly(i as i32).unwrap().pixel_extents().1.width();
            assert!(line_w > 225, "line {i} full: {line_w} px, {lines:?}");
        }
    }

    /// A paragraph at 150% stands half a line further from the one before
    /// it, its first line included, as PowerPoint and Impress set it.
    #[test]
    fn proportional_spacing_gives_the_first_line_its_share() {
        use decks_core::engine::Spacing;
        let at = |spacing: Option<Spacing>| {
            let para = ParaStyle { line_spacing: spacing, ..Default::default() };
            let body = TextBody {
                paras: vec![para.clone(), para],
                insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }),
                ..Default::default()
            };
            let placed = place(&ctx(), "One\nTwo", &runs("One\nTwo"), &body, (0.0, 0.0, 300.0, 200.0), 1.0, &desc());
            (placed[0].y, placed[1].y)
        };
        let (a0, a1) = at(None);
        let (b0, b1) = at(Some(Spacing::Lines(1.5)));
        let line = a1 - a0;
        assert!(line > 0.0);
        assert!((b0 - a0 - line * 0.5).abs() < 1.0, "the first line gains half a line above it: {a0} {b0} {line}");
        assert!((b1 - b0 - line * 1.5).abs() < 1.0, "the next paragraph is a line and a half on: {b0} {b1} {line}");
    }

    /// Lines stand 1.2 times the type's size apart, the first baseline one
    /// size down, whatever the font: Impress measures a slide's lines so
    /// for Arial, Calibri and Times alike, where the fonts' own heights
    /// differ (#1584).
    #[test]
    fn lines_are_spaced_by_the_type_size_not_the_font() {
        for family in ["DejaVu Sans", "DejaVu Serif", "Liberation Sans"] {
            if !font_installed(family) {
                eprintln!("skipping {family}: not installed");
                continue;
            }
            let mut d = pango::FontDescription::from_string(family);
            d.set_absolute_size(40.0 * pango::SCALE as f64);
            let body = TextBody { insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
            let text = format!("One{}Two\nThree", decks_core::engine::LINE_BREAK);
            let placed = place(&ctx(), &text, &runs(&text), &body, (0.0, 0.0, 380.0, 380.0), 1.0, &d);
            let baseline = |p: &Placed, line: usize| {
                let mut iter = p.layout.iter();
                for _ in 0..line {
                    iter.next_line();
                }
                p.y + iter.baseline() as f64 / pango::SCALE as f64
            };
            let first = baseline(&placed[0], 0);
            assert!((first - 40.0).abs() < 0.5, "{family}: the first baseline is one size down: {first}");
            let second = baseline(&placed[0], 1);
            assert!((second - first - 48.0).abs() < 0.5, "{family}: a line is 1.2 sizes on: {}", second - first);
            let third = baseline(&placed[1], 0);
            assert!((third - second - 48.0).abs() < 0.5, "{family}: so is the next paragraph's: {}", third - second);
        }
    }

    /// A table cell's lines stand the font's own height apart, its first
    /// baseline the font's ascent down, as Impress lays out a cell: 14 pt
    /// Arial (Liberation Sans) 1.12 sizes apart, not a slide's 1.2.
    #[test]
    fn a_table_cells_lines_are_spaced_by_the_font() {
        if !font_installed("Liberation Sans") {
            eprintln!("skipping: Liberation Sans not installed");
            return;
        }
        let mut d = pango::FontDescription::from_string("Liberation Sans");
        d.set_absolute_size(40.0 * pango::SCALE as f64);
        let body = TextBody { insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let text = format!("One{}Two\nThree", decks_core::engine::LINE_BREAK);
        let placed = place_with(&ctx(), (&text, &runs(&text)), &body, (0.0, 0.0, 380.0, 380.0), 1.0, &d, Pitch::Font);
        // Liberation Sans's hhea ascent and descent: 1854 and 434 of 2048.
        let (line, ascent) = (40.0 * 2288.0 / 2048.0, 40.0 * 1854.0 / 2048.0);
        let baseline = |p: &Placed, n: usize| {
            let mut iter = p.layout.iter();
            for _ in 0..n {
                iter.next_line();
            }
            p.y + iter.baseline() as f64 / pango::SCALE as f64
        };
        let first = baseline(&placed[0], 0);
        assert!((first - ascent).abs() < 0.5, "the first baseline is the ascent down: {first} vs {ascent}");
        let second = baseline(&placed[0], 1);
        assert!((second - first - line).abs() < 0.5, "a line is the font's height on: {}", second - first);
        let third = baseline(&placed[1], 0);
        assert!((third - second - line).abs() < 0.5, "so is the next paragraph's: {}", third - second);
    }

    /// A table cell's line is the font's OS/2 win height, not hhea's:
    /// Carlito's 1.22 sizes (Impress), Liberation Sans's 1.12 (#1393).
    #[test]
    fn a_table_cells_line_is_the_os2_height() {
        for (family, want) in [("Carlito", 2500.0 / 2048.0), ("Liberation Sans", 2288.0 / 2048.0)] {
            if !std::path::Path::new("/usr/share/fonts").exists() || !font_installed(family) {
                eprintln!("skipping {family}: not installed");
                continue;
            }
            let mut d = pango::FontDescription::from_string(family);
            d.set_absolute_size(40.0 * pango::SCALE as f64);
            let body = TextBody { insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
            let text = format!("One{}Two", decks_core::engine::LINE_BREAK);
            let placed = place_with(&ctx(), (&text, &runs(&text)), &body, (0.0, 0.0, 380.0, 380.0), 1.0, &d, Pitch::Font);
            let mut iter = placed[0].layout.iter();
            let first = iter.baseline() as f64 / pango::SCALE as f64;
            iter.next_line();
            let pitch = iter.baseline() as f64 / pango::SCALE as f64 - first;
            assert!((pitch / 40.0 - want).abs() < 0.03, "{family}: a line is {} sizes", pitch / 40.0);
        }
    }

    /// Impress sets 14 pt Arial (18.67 px at 96 DPI) cell lines 21 px
    /// apart, not the font's 20.86 (#3403). Drawn at 4x, that is 84 px. On
    /// a 13.33-inch file (the tall slide) the model's type is three
    /// quarters of the file's and so is the file's pixel: 21 of them are
    /// 63 px, where the model's own pixel would give 64.
    #[test]
    fn a_14pt_table_cells_line_is_21_px_at_96_dpi() {
        use decks_core::engine::text_body::FileTextFactor;
        if !font_installed("Liberation Sans") {
            eprintln!("skipping: Liberation Sans not installed");
            return;
        }
        for (type_size, half_points, want) in [(None, 28, 84.0), (Some(750), 21, 63.0)] {
            let mut d = pango::FontDescription::from_string("Liberation Sans");
            d.set_absolute_size(56.0 / 3.0 * pango::SCALE as f64);
            let body = TextBody {
                insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }),
                text_factor: FileTextFactor { type_size, stretch: None },
                ..Default::default()
            };
            let text = ["x"; 21].join("\n");
            let mut sized = runs(&text);
            sized[0].style.font_size_hp = Some(half_points);
            let height = text_body_height(&ctx(), &text, &sized, &body, 2000.0, 4.0, &d);
            assert!((height / 21.0 - want).abs() < 0.05, "{type_size:?}: a line is {} px", height / 21.0);
            // Only the row is sized so: the lines are drawn at the font's
            // own pitch, as moving them lost a real deck's line to OCR.
            let drawn = place_inner(&ctx(), &text, &sized, &body, (0.0, 0.0, 2000.0, 0.0), 4.0, &d, None, Pitch::Font).1;
            assert!(drawn / 21.0 < want - 0.3, "{type_size:?}: drawn {} px apart", drawn / 21.0);
        }
    }

    /// A row's line is only ever rounded up, by half a pixel at most: 18 pt
    /// Carlito keeps its 29.3 px, which Impress draws no shorter (#3403).
    #[test]
    fn a_cells_line_is_never_rounded_down() {
        for (height, pixel, want) in [(20.86, 1.0, 21.0), (45.6, 1.0, 46.0), (29.3, 1.0, 29.3), (62.56, 3.0, 63.0), (20.86, 0.0, 20.86)] {
            let got = cell_line(height, pixel);
            assert!((got - want).abs() < 1e-9, "{height} at {pixel}: {got}");
        }
    }

    fn font_installed(family: &str) -> bool {
        let layout = text_layout(&ctx());
        layout.set_font_description(Some(&pango::FontDescription::from_string(family)));
        layout.set_text("x");
        layout.line_readonly(0).and_then(|l| l.runs().into_iter().next()).is_some_and(|r| {
            pango::prelude::FontExt::describe(&r.item().analysis().font()).family().is_some_and(|f| f.eq_ignore_ascii_case(family))
        })
    }

    /// Below single spacing the first line is lifted too: at 80% a 40 px
    /// line's baseline is 0.8 × 48 − 8 = 30.4 px down and the next 38.4 px
    /// on, as Impress sets a pptx paragraph at 80%.
    #[test]
    fn less_than_single_spacing_lifts_the_first_line_too() {
        use decks_core::engine::Spacing;
        if !font_installed("DejaVu Sans") {
            eprintln!("skipping: DejaVu Sans not installed");
            return;
        }
        let mut d = pango::FontDescription::from_string("DejaVu Sans");
        d.set_absolute_size(40.0 * pango::SCALE as f64);
        let para = ParaStyle { line_spacing: Some(Spacing::Lines(0.8)), ..Default::default() };
        let body = TextBody { paras: vec![para], insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let text = format!("One{}Two", decks_core::engine::LINE_BREAK);
        let placed = place(&ctx(), &text, &runs(&text), &body, (0.0, 0.0, 380.0, 380.0), 1.0, &d);
        let mut iter = placed[0].layout.iter();
        let first = placed[0].y + iter.baseline() as f64 / pango::SCALE as f64;
        iter.next_line();
        let second = placed[0].y + iter.baseline() as f64 / pango::SCALE as f64;
        assert!((first - 30.4).abs() < 0.5, "{first}");
        assert!((second - first - 38.4).abs() < 0.5, "{}", second - first);
    }

    /// An exact pitch under single spaces paragraphs by that pitch too, not
    /// by the type's single line: 40 px type at an exact 30 px stands 30
    /// px from the paragraph before it, where the first line used to keep
    /// its whole single height and the box overflowed (the ethical-review
    /// deck's 16.57 pt lines of 20 pt type).
    #[test]
    fn an_exact_pitch_under_single_spaces_each_paragraphs_first_line() {
        use decks_core::engine::Spacing;
        if !font_installed("DejaVu Sans") {
            eprintln!("skipping: DejaVu Sans not installed");
            return;
        }
        let mut d = pango::FontDescription::from_string("DejaVu Sans");
        d.set_absolute_size(40.0 * pango::SCALE as f64);
        let para = ParaStyle { line_spacing: Some(Spacing::Units(30.0)), ..Default::default() };
        let body = TextBody { paras: vec![para.clone(), para], insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let placed = place(&ctx(), "One\nTwo", &runs("One\nTwo"), &body, (0.0, 0.0, 380.0, 380.0), 1.0, &d);
        let baseline = |p: &Placed| p.y + p.layout.iter().baseline() as f64 / pango::SCALE as f64;
        let step = baseline(&placed[1]) - baseline(&placed[0]);
        assert!((step - 30.0).abs() < 0.5, "{step}");
    }

    /// A title whose small first line breaks to a large one is spaced by
    /// each line's own size: 20 px then 40 px type stand 1.2 × 40 apart
    /// (baseline to baseline, near enough), not stretched by the larger
    /// size from the smaller line's height (the quarterly-update deck's
    /// title, #1584).
    #[test]
    fn a_small_first_line_is_spaced_by_its_own_size() {
        let body = TextBody { insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let small = RunStyle { font_size_hp: Some(30), ..Default::default() };
        let big = RunStyle { font_size_hp: Some(60), ..Default::default() };
        let br = decks_core::engine::LINE_BREAK;
        let runs = vec![Run { text: format!("Small{br}"), style: small }, Run { text: "Big".into(), style: big }];
        let text: String = runs.iter().map(|r| r.text.as_str()).collect();
        // 15 pt and 30 pt at scale 1: 20 px and 40 px.
        let placed = place(&ctx(), &text, &runs, &body, (0.0, 0.0, 380.0, 380.0), 1.0, &desc());
        let mut iter = placed[0].layout.iter();
        let first = placed[0].y + iter.baseline() as f64 / pango::SCALE as f64;
        iter.next_line();
        let second = placed[0].y + iter.baseline() as f64 / pango::SCALE as f64;
        assert!((first - 20.0).abs() < 0.5, "the first baseline is its own size down: {first}");
        assert!(second - first < 1.2 * 40.0 + 2.0 && second - first > 40.0, "{}", second - first);
    }

    /// A break that ends the paragraph opens an empty line as tall as the
    /// text: a centred title ending in `<a:br/>` sits half a line higher,
    /// as Impress draws it (21.6 pt higher for 36 pt text, measured).
    #[test]
    fn a_trailing_break_is_a_line_of_its_own() {
        let body = TextBody { anchor: Anchor::Middle, insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let (plain, plain_h) = place_inner(
            &ctx(),
            "Title",
            &runs("Title"),
            &body,
            (0.0, 0.0, 300.0, 200.0),
            1.0,
            &desc(),
            None,
            Pitch::Slide,
        );
        let broken = format!("Title{}", decks_core::engine::LINE_BREAK);
        let (with, with_h) = place_inner(
            &ctx(),
            &broken,
            &runs(&broken),
            &body,
            (0.0, 0.0, 300.0, 200.0),
            1.0,
            &desc(),
            None,
            Pitch::Slide,
        );
        assert_eq!(with[0].layout.line_count(), 2, "the break's empty line");
        let baseline = |p: &Placed| p.y + f64::from(p.layout.baseline()) / f64::from(pango::SCALE);
        let shift = baseline(&plain[0]) - baseline(&with[0]);
        assert!(
            (shift - (with_h - plain_h) / 2.0).abs() < 0.5,
            "half a line higher: {shift}"
        );
    }

    /// The empty line a closing break opens is as tall as the paragraph's
    /// end mark where it has one, as PowerPoint and Impress draw it: a
    /// 20 pt line breaking to a 10 pt end mark is half as tall again.
    #[test]
    fn a_trailing_breaks_line_is_as_tall_as_the_end_mark() {
        let broken = format!("Twenty{}", decks_core::engine::LINE_BREAK);
        let big = vec![Run { text: broken.clone(), style: RunStyle { font_size_hp: Some(40), ..Default::default() } }];
        let height = |end: Option<RunStyle>| {
            let body = TextBody {
                paras: vec![ParaStyle { end_run: end, ..Default::default() }],
                insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }),
                ..Default::default()
            };
            let (_, h) = place_fitted(&ctx(), (&broken, &big), &body, (0.0, 0.0, 400.0, 400.0), 1.0.into(), &desc(), Pitch::Slide);
            h
        };
        let own = height(None);
        let small = height(Some(RunStyle { font_size_hp: Some(20), ..Default::default() }));
        let line = |pt: f64| pt * 96.0 / 72.0 * SINGLE_LINE;
        assert!((own - small - (line(20.0) - line(10.0))).abs() < 1.5, "the break's line: {own} at its own size, {small} at the end mark's");
    }

    /// Under a proportion below 100%, Impress closes up the lines with
    /// text but not the empty one a closing break opens: a two-line
    /// paragraph ending in `<a:br>` at 90% is a tenth of one line
    /// shorter than at 100%, not of two.
    #[test]
    fn a_closing_breaks_line_keeps_a_whole_line_at_90_percent() {
        let broken = format!("Twenty{}", decks_core::engine::LINE_BREAK);
        let big = vec![Run { text: broken.clone(), style: RunStyle { font_size_hp: Some(40), ..Default::default() } }];
        let height = |f: f64| {
            let body = TextBody {
                paras: vec![ParaStyle { line_spacing: Some(decks_core::engine::Spacing::Lines(f)), ..Default::default() }],
                insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }),
                ..Default::default()
            };
            place_fitted(&ctx(), (&broken, &big), &body, (0.0, 0.0, 400.0, 400.0), 1.0.into(), &desc(), Pitch::Slide).1
        };
        let line = 20.0 * 96.0 / 72.0 * SINGLE_LINE;
        let closed = height(1.0) - height(0.9);
        assert!((closed - 0.1 * line).abs() < 0.75, "closed up by {closed}, a tenth of one {line} line is {}", 0.1 * line);
    }

    fn marked(text: &str) -> Run {
        let style = RunStyle { highlight: true, highlight_color: Some("b2e0f1".into()), font_size_hp: Some(40), ..Default::default() };
        Run { text: text.into(), style }
    }

    /// Draw `runs` on white and return, for each pixel row, how many pixels
    /// are exactly the highlight's colour.
    fn band_rows(runs: &[Run], body: &TextBody, w: f64) -> Vec<usize> {
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 600, 600).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            cr.set_source_rgb(0.0, 0.0, 0.0);
            let text: String = runs.iter().map(|r| r.text.as_str()).collect();
            draw_text_body(&cr, &text, runs, body, (10.0, 10.0, w, 580.0), 1.0, &desc(), Pitch::Slide);
        }
        surface.flush();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let want = 0xFFB2_E0F1u32.to_ne_bytes();
        (0..600).map(|y| data[y * stride..y * stride + 2400].chunks(4).filter(|p| *p == want).count()).collect()
    }

    /// The heights of the separate bands in `rows`.
    fn bands(rows: &[usize]) -> Vec<usize> {
        rows.split(|n| *n == 0).filter(|b| !b.is_empty()).map(<[usize]>::len).collect()
    }

    /// Impress paints a highlight as tall as its font, not as the line's
    /// pitch: at double or exact spacing, white stays between the lines.
    #[test]
    fn a_highlight_leaves_the_line_spacing_unpainted() {
        use decks_core::engine::Spacing;
        let text = ["alpha", "bravo", "charlie"].join(&decks_core::engine::LINE_BREAK.to_string());
        for spacing in [Spacing::Lines(1.5), Spacing::Lines(2.0), Spacing::Units(60.0)] {
            let body = TextBody { paras: vec![ParaStyle { line_spacing: Some(spacing), ..Default::default() }], ..Default::default() };
            let got = bands(&band_rows(&[marked(&text)], &body, 500.0));
            // 20 pt type is 26.7 px, its font at most 1.4 of that tall.
            assert_eq!(got.len(), 3, "{spacing:?}: {got:?}");
            assert!(got.iter().all(|h| (24..=38).contains(h)), "{spacing:?}: {got:?}");
        }
    }

    /// Impress paints behind the spaces that end a paragraph too.
    #[test]
    fn a_highlight_covers_the_spaces_that_end_a_paragraph() {
        let width = |t: &str| band_rows(&[marked(t)], &TextBody::default(), 500.0).into_iter().max().unwrap();
        assert!(width("alpha    ") > width("alpha") + 10, "{} {}", width("alpha    "), width("alpha"));
    }

    /// An empty paragraph draws nothing behind it in Impress, wherever its
    /// look comes from: its end mark, its own run or the run before it.
    #[test]
    fn an_empty_paragraph_has_no_highlight() {
        let end = marked("").style;
        let body = TextBody { paras: vec![ParaStyle { end_run: Some(end), ..Default::default() }; 2], ..Default::default() };
        let plain = Run::plain("a\n\nb");
        assert_eq!(bands(&band_rows(&[plain], &body, 500.0)), Vec::<usize>::new(), "end mark");
        let got = bands(&band_rows(&[marked("a"), Run::plain("\n\nb")], &TextBody::default(), 500.0));
        assert_eq!(got.len(), 1, "the run before: {got:?}");
        let got = bands(&band_rows(&[Run::plain("a\n"), marked(""), Run::plain("\nb")], &TextBody::default(), 500.0));
        assert_eq!(got, Vec::<usize>::new(), "its own run");
    }

    /// As Impress: an automatic number takes the first run's highlight, a
    /// character bullet does not.
    #[test]
    fn only_a_number_takes_the_runs_highlight() {
        let auto = Bullet::AutoNum { scheme: "arabicPeriod".into(), start: 1 };
        for (bullet, want) in [(Bullet::Char("•".into()), false), (auto, true)] {
            let para = ParaStyle { margin_left: 30.0, indent: -30.0, bullet: bullet.clone(), ..Default::default() };
            let body = TextBody { paras: vec![para], ..Default::default() };
            let placed = place(&ctx(), "One", &[marked("One")], &body, (0.0, 0.0, 300.0, 100.0), 1.0, &desc());
            let attrs = placed[0].marker.as_ref().expect("a marker").layout.attributes().unwrap().attributes();
            assert_eq!(attrs.iter().any(|a| a.type_() == pango::AttrType::Background), want, "{bullet:?}");
        }
    }

    /// A tab goes to the file's stop, measured from the paragraph's margin;
    /// past the last one, to the next default stop (#2992).
    #[test]
    fn tabs_go_to_the_explicit_stops_then_the_default_ones() {
        // Where each character of the paragraph's line starts and ends.
        let at = |text: &str, stops: &[(f64, TabAlign)], ignored: bool| {
            let para = ParaStyle {
                margin_left: 10.0,
                tab_size: Some(40.0),
                tab_stops: stops.iter().map(|&(pos, align)| TabStop { pos, align }).collect(),
                indent_stated: ignored,
                ..Default::default()
            };
            let zero = Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
            let body = TextBody { paras: vec![para], insets: Some(zero), ..Default::default() };
            let placed = place(&ctx(), text, &runs(text), &body, (0.0, 0.0, 600.0, 100.0), 2.0, &desc());
            move |i: usize| {
                let p = &placed[0];
                let r = p.layout.index_to_pos(i as i32);
                let px = |v: i32| v as f64 / pango::SCALE as f64;
                (p.x + px(r.x()), p.x + px(r.x() + r.width()))
            }
        };
        let near = |got: f64, want: f64| assert!((got - want).abs() < 1.0, "{got} != {want}");
        // The margin is at 20 px, so a stop 67 units on is at 154 px; the
        // defaults are every 80 px from the margin.
        let left = at("A\tB\tC\tD", &[(67.0, TabAlign::Left)], false);
        near(left(2).0, 154.0);
        near(left(4).0, 180.0);
        near(left(6).0, 260.0);
        let two = at("A\tB\tC", &[(67.0, TabAlign::Left), (150.0, TabAlign::Left)], false);
        near(two(4).0, 320.0);
        near(at("A\tB", &[(100.0, TabAlign::Right)], false)(2).1, 220.0);
        let centred = at("A\tB", &[(100.0, TabAlign::Center)], false)(2);
        near((centred.0 + centred.1) / 2.0, 220.0);
        // Pango centres the decimal point on its stop (Impress starts it
        // there, half a point's width further right).
        let dot = at("A\t12.5", &[(100.0, TabAlign::Decimal)], false)(4);
        near((dot.0 + dot.1) / 2.0, 220.0);
        near(at("A\tB", &[(67.0, TabAlign::Left)], true)(2).0, 100.0);
    }

    /// A bulleted paragraph's stops, and the default ones after them, are
    /// measured from the box's edge, a stated `indent` or not (#2992).
    #[test]
    fn a_bulleted_paragraphs_tab_stops_are_from_the_boxs_edge() {
        for indent in [-10.0, 0.0] {
            for bullet in [Bullet::Char("•".into()), Bullet::AutoNum { scheme: "arabicPeriod".into(), start: 1 }] {
                let para = ParaStyle {
                    margin_left: 30.0,
                    indent,
                    indent_stated: true,
                    bullet,
                    tab_size: Some(40.0),
                    tab_stops: [-20.0, 67.0].map(|pos| TabStop { pos, align: TabAlign::Left }).to_vec(),
                    ..Default::default()
                };
                let zero = Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
                let body = TextBody { paras: vec![para], insets: Some(zero), ..Default::default() };
                let text = "A\tB\tC";
                let placed = place(&ctx(), text, &runs(text), &body, (0.0, 0.0, 600.0, 100.0), 2.0, &desc());
                let at = |i: i32| placed[0].x + placed[0].layout.index_to_pos(i).x() as f64 / pango::SCALE as f64;
                for (i, want) in [(2, 134.0), (4, 160.0)] {
                    assert!((at(i) - want).abs() < 1.0, "indent {indent}: {} != {want}", at(i));
                }
                // With no stop of its own, the default ones: B at 120 px, not
                // 120 px on from the margin at 60. Far enough out that the
                // marker, which pushes the text along at indent 0, cannot
                // reach it in any font.
                let mut body = body.clone();
                body.paras[0].tab_stops.clear();
                body.paras[0].tab_size = Some(60.0);
                let placed = place(&ctx(), text, &runs(text), &body, (0.0, 0.0, 600.0, 100.0), 2.0, &desc());
                let b = placed[0].x + placed[0].layout.index_to_pos(2).x() as f64 / pango::SCALE as f64;
                assert!((b - 120.0).abs() < 1.0, "indent {indent}: {b} != 120");
            }
        }
    }

    #[test]
    fn a_bulleted_paragraph_draws_its_marker_in_the_hanging_indent() {
        let body = TextBody {
            paras: vec![ParaStyle { margin_left: 20.0, indent: -20.0, bullet: Bullet::Char("•".into()), ..Default::default() }],
            insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }),
            ..Default::default()
        };
        let placed = place(&ctx(), "One", &runs("One"), &body, (10.0, 10.0, 300.0, 100.0), 1.0, &desc());
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].x, 30.0, "text at the margin");
        let m = placed[0].marker.as_ref().expect("a marker");
        assert_eq!(m.x, 10.0, "marker at margin + indent");
        assert_eq!(m.layout.text().as_str(), "•");
        assert_eq!(m.dy, 0.0, "same size, same baseline");
    }

    /// PowerPoint and Impress hang a centred or right-aligned paragraph's
    /// marker the indent's distance before its first line, not at the
    /// paragraph's margin.
    #[test]
    fn a_centred_paragraphs_marker_moves_with_its_text() {
        for (align, name) in [(ParaAlign::Center, "centred"), (ParaAlign::Right, "right-aligned"), (ParaAlign::Left, "left")] {
            let body = TextBody {
                paras: vec![ParaStyle { align, margin_left: 20.0, indent: -20.0, bullet: Bullet::Char("•".into()), ..Default::default() }],
                insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }),
                ..Default::default()
            };
            let placed = place(&ctx(), "One", &runs("One"), &body, (10.0, 10.0, 300.0, 100.0), 1.0, &desc());
            let p = &placed[0];
            let (_, ink) = p.layout.iter().line_extents();
            let text_x = p.x + f64::from(ink.x()) / f64::from(pango::SCALE);
            let m = p.marker.as_ref().expect("a marker");
            assert!((text_x - m.x - 20.0).abs() < 0.01, "{name}: marker {} and text {text_x} are not the indent apart", m.x);
            if align == ParaAlign::Left {
                assert_eq!(m.x, 10.0, "a left-aligned marker stays at margin + indent");
            } else {
                assert!(m.x > 100.0, "{name}: the marker stayed at {}", m.x);
            }
        }
    }

    #[test]
    fn a_smaller_marker_in_its_own_font_sits_on_the_texts_baseline() {
        use decks_core::engine::{MarkerSize, MarkerStyle};
        let body = TextBody {
            paras: vec![ParaStyle {
                bullet: Bullet::Char("•".into()),
                marker: MarkerStyle { font: Some("Serif".into()), size: Some(MarkerSize::Relative(0.5)), color: None },
                ..Default::default()
            }],
            insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }),
            ..Default::default()
        };
        let big = vec![Run { text: "One".into(), style: RunStyle { font_size_hp: Some(64), ..Default::default() } }];
        let placed = place(&ctx(), "One", &big, &body, (0.0, 0.0, 300.0, 100.0), 1.0, &desc());
        let m = placed[0].marker.as_ref().expect("a marker");
        let base = |l: &pango::Layout| l.baseline() as f64 / pango::SCALE as f64;
        assert!(base(&m.layout) < base(&placed[0].layout), "the marker is smaller");
        assert!((m.dy + base(&m.layout) - base(&placed[0].layout)).abs() < 1e-9, "baselines line up");
        let attrs = m.layout.attributes().expect("styled");
        assert!(attrs.attributes().iter().any(|a| a.type_() == pango::AttrType::Family), "its own font");
    }

    #[test]
    fn an_overflowing_autofit_box_shrinks_its_text_to_fit() {
        let big = vec![Run { text: "a\nb".into(), style: RunStyle { font_size_hp: Some(96), ..Default::default() } }];
        let plain = TextBody { insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let fit = TextBody { autofit: Some(Autofit { font_scale: 0.5, line_reduction: 0.2 }), ..plain.clone() };
        let rect = (0.0, 0.0, 300.0, 40.0);
        let block = |p: &[Placed]| p.last().map(|l| l.y + l.layout.pixel_size().1 as f64).unwrap_or(0.0);
        let a = place(&ctx(), "a\nb", &big, &plain, rect, 1.0, &desc());
        assert!(block(&a) > 40.0, "the unshrunk block overflows: {}", block(&a));
        let b = place(&ctx(), "a\nb", &big, &fit, rect, 1.0, &desc());
        // Fitted as Impress fits it: its lines' pitch, spacing closed to
        // as little as 80%, within the box and Impress's 0.5 mm (1.89 px
        // here); the last line's glyphs may reach below by what the
        // closed spacing took off it.
        let last = b.last().unwrap().layout.pixel_size().1 as f64;
        assert!(block(&b) <= 40.0 + 1.9 + 0.2 * last, "the recomputed fit fits: {} (last line {last})", block(&b));
        assert!(block(&b) < block(&a) / 3.0, "shrunk, not clipped: {} from {}", block(&b), block(&a));
        assert!(b[1].y - b[0].y < a[1].y - a[0].y, "its lines are closer");
    }

    /// A shrunk box closes its spacing as Impress does: the spacing scale
    /// takes 10% off the space before a paragraph and off an exact pitch,
    /// and the type's scale leaves the pitch alone. Two 30 px lines 20 px
    /// apart stand 50 px apart whole and 45 px at a 90% spacing scale,
    /// whatever size the type is drawn at.
    #[test]
    fn a_shrunk_boxs_spacing_takes_the_spacing_scale_alone() {
        use decks_core::engine::Spacing;
        let para = ParaStyle { line_spacing: Some(Spacing::Units(30.0)), space_before: Spacing::Units(20.0), ..Default::default() };
        let body = TextBody { paras: vec![para.clone(), para], insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let runs = vec![Run { text: "a\nb".into(), style: RunStyle { font_size_hp: Some(30), ..Default::default() } }];
        let gap = |fit: Option<Autofit>| {
            let (placed, _) = place_inner(&ctx(), "a\nb", &runs, &body, (0.0, 0.0, 300.0, 300.0), 1.0, &desc(), fit, Pitch::Slide);
            placed[1].y - placed[0].y
        };
        assert!((gap(None) - 50.0).abs() < 0.01, "{}", gap(None));
        for font_scale in [1.0, 0.8] {
            let closed = gap(Some(Autofit { font_scale, line_reduction: 0.1 }));
            assert!((closed - 45.0).abs() < 0.01, "{closed} at type scale {font_scale}");
        }
    }

    /// A percentage of space before is of the type's size, not its line,
    /// and of its size before a shrunk box scales it, as LibreOffice turns
    /// it into a distance at import (#3010): 20% of 15 pt is 3 pt (4 px)
    /// at full size and in a box drawn at 60%.
    #[test]
    fn a_percent_of_space_before_is_of_the_unshrunk_size() {
        use decks_core::engine::Spacing;
        let para = ParaStyle { space_before: Spacing::Lines(0.2), ..Default::default() };
        let body = TextBody { paras: vec![para.clone(), para], insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let runs = vec![Run { text: "a\nb".into(), style: RunStyle { font_size_hp: Some(30), ..Default::default() } }];
        let gap = |fit: Option<Autofit>| {
            let (placed, _) = place_inner(&ctx(), "a\nb", &runs, &body, (0.0, 0.0, 300.0, 300.0), 1.0, &desc(), fit, Pitch::Slide);
            placed[1].y - placed[0].y
        };
        // A 20 px (15 pt) line 1.2 sizes tall, then 4 px.
        assert!((gap(None) - 28.0).abs() < 0.01, "{}", gap(None));
        // At 60% the line is 9 pt (12 px), 14.4 px tall; the 4 px stays.
        let shrunk = gap(Some(Autofit { font_scale: 0.6, line_reduction: 0.0 }));
        assert!((shrunk - 18.4).abs() < 0.01, "{shrunk}");
    }

    /// An empty paragraph keeps its line whole in a box whose spacing is
    /// closed: Impress lays the empty line out with the paragraph's own
    /// spacing and not the box's spacing scale (`CreateAndInsertEmptyLine`),
    /// so from the first line to the third only the first closes (#3010).
    #[test]
    fn an_empty_paragraphs_line_is_not_closed_with_the_box() {
        let body = TextBody { insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let runs = vec![Run { text: "a\n\nb".into(), style: RunStyle { font_size_hp: Some(30), ..Default::default() } }];
        let span = |reduction: f64| {
            let fit = Some(Autofit { font_scale: 1.0, line_reduction: reduction });
            let (placed, _) = place_inner(&ctx(), "a\n\nb", &runs, &body, (0.0, 0.0, 300.0, 300.0), 1.0, &desc(), fit, Pitch::Slide);
            placed[2].y - placed[0].y
        };
        // Two 24 px lines whole; at 80% the first line gives up 4.8 px and
        // the empty one none.
        assert!((span(0.0) - span(0.2) - 4.8).abs() < 0.01, "{} {}", span(0.0), span(0.2));
    }

    /// A body of four 32 pt lines with a blank paragraph between each, whose
    /// unsized end marks inherit that size, 6 pt before every paragraph, on
    /// a 13.33 in slide (`decks/autofit-blank-lines`). LibreOffice 24.2
    /// draws it at 20 pt with lines 10% closer, 56.5, 56.5 and 56 pt apart.
    /// The blank lines keep their own spacing and round to whole points:
    /// unrounded, the fit took 19 pt at full spacing (#3010).
    #[test]
    fn shrunk_blank_paragraphs_are_as_tall_as_impress_draws_them() {
        use decks_core::engine::text_body::FileTextFactor;
        use decks_core::engine::Spacing;
        use decks_core::layouts::Placeholder;
        let style = RunStyle { font_size_hp: Some(48), font_family: Some("Liberation Sans".into()), ..Default::default() };
        let para = ParaStyle { space_before: Spacing::Units(6.0), ..Default::default() };
        let blank = ParaStyle { end_run: Some(style.clone()), ..para.clone() };
        let body = TextBody {
            paras: (0..7).map(|i| if i % 2 == 0 { para.clone() } else { blank.clone() }).collect(),
            insets: Some(Insets { left: 7.2, top: 3.6, right: 7.2, bottom: 3.6 }),
            autofit: Some(Autofit { font_scale: 1.0, line_reduction: 0.0 }),
            placeholder: Some(Placeholder::Body),
            text_factor: FileTextFactor { type_size: Some(750), stretch: None },
            ..Default::default()
        };
        let text = "Alpha line of text\n\nBravo line of text\n\nCharlie line of text\n\nDelta line of text";
        let runs = vec![Run { text: text.into(), style }];
        let placed = place(&ctx(), text, &runs, &body, (0.0, 0.0, 820.0, 200.0), 1.0, &desc());
        for (pair, impress) in [(0, 56.5), (2, 56.5), (4, 56.0)] {
            let gap = placed[pair + 2].y - placed[pair].y;
            assert!((gap - impress).abs() < 0.75, "{gap} where Impress draws {impress}");
        }
    }

    #[test]
    fn a_stale_autofit_cache_is_recomputed_not_honoured() {
        let big = vec![Run { text: "a\nb".into(), style: RunStyle { font_size_hp: Some(48), ..Default::default() } }];
        let plain = TextBody { insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let stale = TextBody { autofit: Some(Autofit { font_scale: 0.5, line_reduction: 0.2 }), ..plain.clone() };
        let rect = (0.0, 0.0, 300.0, 300.0);
        let a = place(&ctx(), "a\nb", &big, &plain, rect, 1.0, &desc());
        let b = place(&ctx(), "a\nb", &big, &stale, rect, 1.0, &desc());
        assert_eq!(b[0].y, a[0].y, "text that fits is drawn at full size, not at the cached half");
        assert_eq!(b[0].layout.pixel_size(), a[0].layout.pixel_size());
    }

    #[test]
    fn a_middle_anchored_box_centres_its_block() {
        let body = TextBody {
            anchor: Anchor::Middle,
            insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }),
            ..Default::default()
        };
        let placed = place(&ctx(), "a", &runs("a"), &body, (0.0, 0.0, 300.0, 200.0), 1.0, &desc());
        // A 12 px line is 14.4 tall, its baseline 12 down.
        let baseline = placed[0].y + placed[0].layout.baseline() as f64 / pango::SCALE as f64;
        assert!((baseline - ((200.0 - 14.4) / 2.0 + 12.0)).abs() < 1e-6, "{baseline}");
    }

    #[test]
    fn each_paragraph_takes_its_own_alignment_and_stacks_below_the_last() {
        let body = TextBody {
            paras: vec![
                ParaStyle { align: ParaAlign::Center, ..Default::default() },
                ParaStyle { align: ParaAlign::Right, ..Default::default() },
            ],
            ..Default::default()
        };
        let placed = place(&ctx(), "a\nb", &runs("a\nb"), &body, (0.0, 0.0, 300.0, 200.0), 1.0, &desc());
        assert_eq!(placed[0].layout.alignment(), pango::Alignment::Center);
        assert_eq!(placed[1].layout.alignment(), pango::Alignment::Right);
        assert!(placed[1].y > placed[0].y);
        assert_eq!(placed[0].x, DEFAULT_INSET.0, "no insets stated: DrawingML's 0.1 inch");
    }

    /// A box that does not wrap (`wrap="none"`) keeps a line longer than
    /// itself whole, and a centred one runs out of both sides alike: the
    /// children's survey deck's "NATURAL ENVIRONMENT" label, a hair wider
    /// than its box, stays on one line in Impress.
    #[test]
    fn a_box_that_does_not_wrap_keeps_a_long_line_whole() {
        let zero = Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
        let text = "a line far longer than its box";
        let centred = vec![ParaStyle { align: ParaAlign::Center, ..Default::default() }];
        let wrapping = TextBody { paras: centred.clone(), insets: Some(zero), ..Default::default() };
        let placed = place(&ctx(), text, &runs(text), &wrapping, (0.0, 0.0, 40.0, 200.0), 1.0, &desc());
        assert!(placed[0].layout.line_count() > 1, "a wrapping box breaks it");

        let body = TextBody { paras: centred, insets: Some(zero), no_wrap: true, ..Default::default() };
        let placed = place(&ctx(), text, &runs(text), &body, (0.0, 0.0, 40.0, 200.0), 1.0, &desc());
        let layout = &placed[0].layout;
        assert_eq!(layout.line_count(), 1);
        let (ink, _) = layout.pixel_extents();
        let (left, right) = (placed[0].x + ink.x() as f64, placed[0].x + (ink.x() + ink.width()) as f64);
        assert!(right - left > 40.0, "{left}..{right}");
        assert!(((0.0 - left) - (right - 40.0)).abs() <= 2.0, "centred on the box: {left}..{right}");

        let short = place(&ctx(), "a", &runs("a"), &body, (0.0, 0.0, 40.0, 200.0), 1.0, &desc());
        assert_eq!(short[0].x, 0.0, "a line that fits is aligned in the box as before");
    }

    /// A bullet with no margin to hang in (marL 0, a negative indent)
    /// sits at the box's edge and its first line starts after it, not under
    /// it (the pay-centre innovation deck's Wingdings squares).
    #[test]
    fn a_bullet_with_no_room_to_hang_pushes_its_first_line_over() {
        let zero = Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
        let body = TextBody {
            paras: vec![ParaStyle { margin_left: 0.0, indent: -30.0, bullet: Bullet::Char("•".into()), ..Default::default() }],
            insets: Some(zero),
            ..Default::default()
        };
        let placed = place(&ctx(), "text", &runs("text"), &body, (0.0, 0.0, 300.0, 200.0), 1.0, &desc());
        let m = placed[0].marker.as_ref().expect("a marker");
        assert_eq!(m.x, 0.0);
        let width = m.layout.pixel_extents().1.width();
        assert!(width > 0);
        assert_eq!(placed[0].layout.indent(), width * pango::SCALE, "the first line starts after the bullet");
    }

    /// An oval's text wraps inside the oval, in its inscribed rectangle,
    /// as PowerPoint and LibreOffice lay it out (the pay-centre innovation
    /// deck's call-outs ran over the oval's edges).
    #[test]
    fn an_ovals_text_sits_in_its_inscribed_rectangle() {
        use decks_core::engine::shape::{ShapeKind, ShapeStyle};
        use decks_core::engine::text_body::Frame;
        let zero = Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
        let oval = TextBody { insets: Some(zero), frame: Some(Frame { kind: ShapeKind::Ellipse, style: ShapeStyle::default() }), ..Default::default() };
        let placed = place(&ctx(), "a", &runs("a"), &oval, (0.0, 0.0, 400.0, 200.0), 1.0, &desc());
        let inset = 200.0 * (1.0 - std::f64::consts::FRAC_1_SQRT_2);
        assert!((placed[0].x - inset).abs() < 0.01, "{} vs {inset}", placed[0].x);
        assert_eq!(content_box(&oval, (400.0, 200.0), 1.0.into()).0, 400.0 - 2.0 * inset);
        let square = TextBody { frame: Some(Frame { kind: ShapeKind::Rect, style: ShapeStyle::default() }), ..oval };
        assert_eq!(place(&ctx(), "a", &runs("a"), &square, (0.0, 0.0, 400.0, 200.0), 1.0, &desc())[0].x, 0.0, "a rectangle's is its box");
    }

    /// DCK-007: the editor's caret, selection and click placement are
    /// measured on the layouts the canvas draws, plain or styled.
    #[test]
    fn a_selection_and_a_click_measure_the_text_the_canvas_draws() {
        let zero = Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
        let body = TextBody { paras: vec![ParaStyle::default(), ParaStyle { margin_left: 30.0, ..Default::default() }], insets: Some(zero), ..Default::default() };
        let text = "Alpha Beta\nGamma";
        let runs = runs(text);
        let rect = (10.0, 10.0, 300.0, 200.0);
        let caret = range_rects(&ctx(), text, &runs, &body, rect, 1.0, &desc(), (11, 11));
        assert_eq!(caret.len(), 1, "{caret:?}");
        assert!((caret[0].0 - 40.0).abs() < 0.5, "the second paragraph starts at its margin: {caret:?}");
        let sel = range_rects(&ctx(), text, &runs, &body, rect, 1.0, &desc(), (6, 10));
        assert_eq!(sel.len(), 1, "{sel:?}");
        assert!(sel[0].0 > 10.0 && sel[0].2 > 0.0 && sel[0].1 < caret[0].1, "{sel:?}");
        assert!(range_rects(&ctx(), text, &runs, &body, rect, 1.0, &desc(), (6, 13)).len() >= 2, "a selection across the break covers both");
        let (x, y, w, h) = sel[0];
        let at = offset_at(&ctx(), text, &runs, &body, rect, 1.0, &desc(), (x + w / 2.0, y + h / 2.0));
        assert!((6..=10).contains(&at), "{at}");
        let at = offset_at(&ctx(), text, &runs, &body, rect, 1.0, &desc(), (caret[0].0 + 1.0, caret[0].1 + caret[0].3 / 2.0));
        assert!(at >= 11, "{at}");
        // The plain path: one layout at the default inset.
        let plain = TextBody::default();
        let r = range_rects(&ctx(), text, &runs, &plain, rect, 1.0, &desc(), (0, 5));
        assert_eq!(r.len(), 1, "{r:?}");
        assert!((r[0].0 - (10.0 + DEFAULT_INSET.0)).abs() < 0.5, "{r:?}");
    }

    /// #1397's figure tiles: two blank paragraphs written at 14pt lead a
    /// 14pt figure in a box whose default is larger. The blank lines are
    /// the figure's height, so it sits where three 14pt lines put it.
    #[test]
    fn a_leading_blank_paragraph_is_as_tall_as_the_run_it_was_written_in() {
        let small = RunStyle { font_size_hp: Some(14), ..Default::default() };
        let mut big = desc();
        big.set_absolute_size(36.0 * pango::SCALE as f64);
        let body = TextBody { paras: vec![ParaStyle::default(); 3], ..Default::default() };
        let blank = place(&ctx(), "\n\n6", &[Run { text: "\n\n6".into(), style: small.clone() }], &body, (0.0, 0.0, 300.0, 300.0), 1.0, &big);
        let full = place(&ctx(), "4\n5\n6", &[Run { text: "4\n5\n6".into(), style: small }], &body, (0.0, 0.0, 300.0, 300.0), 1.0, &big);
        assert_eq!(blank.len(), 3);
        assert!((blank[2].y - full[2].y).abs() < 1e-9, "blank {} vs text {}", blank[2].y, full[2].y);
    }

    /// A Wingdings bullet draws in OpenSymbol's glyph only where
    /// OpenSymbol has it; else as the Unicode glyph in the text's font.
    #[test]
    fn a_wingdings_bullet_falls_back_where_opensymbol_lacks_its_glyph() {
        assert!(!opensymbol_draws('\u{E8FF}'), "a code point OpenSymbol leaves empty");
        let (square, family) = marker_glyph(Some("Wingdings"), "§");
        if opensymbol_draws('\u{E46F}') {
            assert_eq!((square.as_str(), family.as_deref()), ("\u{E46F}", Some("OpenSymbol")));
        } else {
            assert_eq!((square.as_str(), family), ("\u{25AA}", None));
        }
        assert_eq!(marker_glyph(Some("Symbol"), "\u{B7}"), ("\u{2022}".to_string(), None));
        assert_eq!(marker_glyph(Some("Arial"), "-"), ("-".to_string(), Some("Arial".to_string())));
    }

    /// A bullet sized as a percentage of 6.56 pt type (the overpayment
    /// dashboard's captions, #1407) is 4.92 pt, not the half point 5.
    #[test]
    fn marker_size_keeps_hundredths_of_a_point() {
        use decks_core::engine::{LinkPaint, MarkerSize, MarkerStyle, RunStyle};
        let first = RunStyle {
            font_size_hp: Some(13),
            font_size_cpt: Some(656),
            link: Some("https://example.org".into()),
            link_paint: Some(LinkPaint::Theme("003764".into())),
            color: Some("2a2d41".into()),
            underline: true,
            ..Default::default()
        };
        let ms = MarkerStyle {
            size: Some(MarkerSize::Relative(0.75)),
            color: Some("c00000".into()),
            ..Default::default()
        };
        let style = marker_run_style(&first, &ms, None, first.size_pt().unwrap());
        assert!((style.size_pt().unwrap() - 4.92).abs() < 1e-9, "{:?}", style.size_pt());
        assert!(style.link.is_none() && style.link_paint.is_none());
        assert_eq!(style.color.as_deref(), Some("c00000"));
        let plain = marker_run_style(&first, &MarkerStyle::default(), None, 6.56);
        assert_eq!(plain.size_pt(), Some(6.56));
        assert!(plain.link.is_none() && plain.link_paint.is_none());
    }

    /// The overpayment dashboard's three-column caption (#1407), its box
    /// `kx` model units per point across and `ky` down.
    fn dashboard_caption(kx: f64, ky: f64) -> (&'static str, TextBody) {
        use decks_core::engine::{Columns, Insets};
        let text = "Top right: Title: Progress by Stream\nVertical stacked bar chart for each stream, with each bar showing the following proportions :\nCompleted (dark blue)\nTo Validate (light blue)\nPending Client Response (orange)\nResponse Received (yellow)\nResponse In Progress (gray)";
        let body = TextBody {
            anchor: Anchor::Middle,
            insets: Some(Insets { left: 3.93 * kx, top: 1.966 * ky, right: 3.93 * kx, bottom: 1.966 * ky }),
            columns: Some(Columns { count: 3, gap: 0.0 }),
            ..Default::default()
        };
        (text, body)
    }

    /// How many paragraphs the caption sets in each column, and their tops.
    fn caption_columns(text: &str, body: &TextBody, (kx, ky): (f64, f64), scale: f64) -> (Vec<usize>, Vec<f64>) {
        let mut d = pango::FontDescription::from_string("Liberation Sans");
        d.set_absolute_size(6.56 * kx * scale * pango::SCALE as f64);
        let placed = place(&ctx(), text, &runs(text), body, (0.0, 0.0, 552.96 * kx * scale, 27.81 * ky * scale), scale, &d);
        let mut xs: Vec<f64> = placed.iter().map(|p| p.x.round()).collect();
        xs.dedup();
        let per_column = xs.iter().map(|x| placed.iter().filter(|p| p.x.round() == *x).count()).collect();
        (per_column, placed.iter().map(|p| p.y).collect())
    }

    /// The monthly HR and pay report's sixth slide: two columns of
    /// paragraphs whose first holds its eighth paragraph only a little
    /// taller than the box as saved. A box that grows to hold its text
    /// keeps it there, where the second column would otherwise run out of
    /// the box; a box of fixed size moves it on, as before.
    #[test]
    fn a_growing_box_grows_its_columns_to_hold_its_text() {
        // Before, height, after: column one's eight paragraphs come to
        // 593.6 in a 591.4 column.
        let col_one = [2.0, 3.0, 2.0, 2.0, 3.0, 3.0, 3.0, 3.0];
        let col_two = [3.0, 2.0, 3.0, 2.0, 3.0, 4.0, 2.0];
        let sizes: Vec<(f64, f64, f64)> = col_one.iter().chain(&col_two).map(|lines| (0.0, lines * 25.6, 8.0)).collect();
        let column_of = |grows| column_slots(&sizes, 2, 591.4, grows).0.iter().map(|s| s.0).collect::<Vec<_>>();
        let grown = column_of(true);
        assert_eq!(grown.iter().filter(|c| **c == 0).count(), 8, "{grown:?}");
        let fixed = column_of(false);
        assert_eq!(fixed.iter().filter(|c| **c == 0).count(), 7, "{fixed:?}");
        // Text that fits keeps the saved height's breaks.
        let short: Vec<_> = sizes[..10].to_vec();
        assert_eq!(column_slots(&short, 2, 591.4, true).0, column_slots(&short, 2, 591.4, false).0);
    }

    /// A box set in columns that just holds its lines fills each column
    /// at every zoom, as Impress does: the overpayment dashboard's caption
    /// (#1407) puts three 6.56 pt lines in a 23.9 pt box, and whole pixels
    /// per line pushed its second paragraph on a column at a small zoom,
    /// piled the bullets in the last one and lifted the text off the box.
    #[test]
    fn columns_fill_to_the_box_at_any_zoom() {
        let k = 960.0 / 1008.0; // model units per point of this slide
        let (text, body) = dashboard_caption(k, k);
        for scale in [1.0, 1.3333, 1.7, 2.0] {
            let (per_column, tops) = caption_columns(text, &body, (k, k), scale);
            assert_eq!(per_column, vec![2, 3, 2], "paragraphs per column at {scale}");
            assert!(tops.iter().all(|y| *y >= 0.0), "inside the box at {scale}: {tops:?}");
        }
    }

    /// The same caption on the dashboard's own slide, which is not 16:9:
    /// its box's height takes a smaller factor onto the model's slide than
    /// its type does, so three lines the file's box holds outgrew it, the
    /// bullets piled up in the last column and the text rose over the
    /// title (#1407). The columns break where they do in the file.
    #[test]
    fn columns_break_as_in_the_file_on_a_slide_of_another_shape() {
        use decks_core::engine::text_body::FileTextFactor;
        // Model units per point, across and down, of a 1008 x 612 pt slide.
        let (kx, ky) = (960.0 / 1008.0, 540.0 / 612.0);
        let (text, mut body) = dashboard_caption(kx, ky);
        body.text_factor = FileTextFactor { type_size: Some(714), stretch: Some(1079) };
        for scale in [1.0, 1.3333, 1.7, 2.0] {
            assert_eq!(caption_columns(text, &body, (kx, ky), scale).0, vec![2, 3, 2], "paragraphs per column at {scale}");
        }
    }

    /// A shrink-to-fit box set in columns is fitted to the height its
    /// columns run to, not to the shorter one the model's 16:9 slide gives
    /// it: on a 4:3 slide a list that fits the file's box at full size
    /// filled its first column past the model's box, and was shrunk until
    /// it all stood in that column (#1407). At every length it is drawn as
    /// in the file's own box, down to one that overflows both columns and
    /// does shrink. (The box's foot inset has room for the longer columns;
    /// `columns_never_leave_the_box_for_the_files_breaks` has none.)
    #[test]
    fn a_shrink_to_fit_box_in_columns_is_fitted_to_the_files_height() {
        use decks_core::engine::{text_body::FileTextFactor, Columns};
        const LINE: f64 = 14.4; // 12 units of type, 1.2 to the line
        const FOOT: f64 = 3.0 * LINE;
        let mut d = pango::FontDescription::from_string("Liberation Sans");
        d.set_absolute_size(12.0 * pango::SCALE as f64);
        // How many items the first column takes, and how far apart.
        let list = |items: usize, lines_tall: f64, stretch: Option<u16>| {
            let text = vec!["Item"; items].join("\n");
            let body = TextBody {
                insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: FOOT }),
                columns: Some(Columns { count: 2, gap: 0.0 }),
                autofit: Some(Autofit { font_scale: 1.0, line_reduction: 0.0 }),
                text_factor: FileTextFactor { type_size: None, stretch },
                ..Default::default()
            };
            let placed = place(&ctx(), &text, &runs(&text), &body, (0.0, 0.0, 400.0, lines_tall * LINE + FOOT), 1.0, &d);
            (placed.iter().filter(|p| p.x < 200.0).count(), placed[1].y - placed[0].y)
        };
        for (items, first) in [(10, 10), (12, 10), (14, 10), (16, 10), (20, 10)] {
            let (in_first, pitch) = list(items, 7.6, Some(1333));
            assert_eq!(in_first, first, "of {items} items in the first column");
            assert!((pitch - LINE).abs() < 0.01, "{items} items at full size: {pitch} apart");
        }
        for items in [10, 12, 16, 20, 26] {
            let (drawn, file) = (list(items, 7.6, Some(1333)), list(items, 7.6 * 4.0 / 3.0, None));
            assert_eq!(drawn.0, file.0, "{items} items split as in the file's box");
            // The stretch is kept in thousandths, so a fit that does shrink
            // can settle a hair apart.
            assert!((drawn.1 - file.1).abs() < 0.05, "{items} items: {} apart, {} in the file's box", drawn.1, file.1);
        }
        assert!(list(26, 7.6, Some(1333)).1 < LINE - 0.5, "text that overflows the file's box still shrinks");
    }

    /// Columns as tall as the file's are drawn only where they stand in the
    /// model's box, or where its own breaks leave the text no shorter: from
    /// a 4:3 slide they ran a third past the box, off the slide's foot, and
    /// over its title when anchored to the foot (#1407). So the text never
    /// reaches further out of its box than the box's own breaks take it.
    #[test]
    fn columns_never_leave_the_box_for_the_files_breaks() {
        use decks_core::engine::{text_body::FileTextFactor, Columns, Insets};
        const LINE: f64 = 14.4; // 12 units of type, 1.2 to the line
        const BOX: f64 = 12.1 * LINE;
        let mut d = pango::FontDescription::from_string("Liberation Sans");
        d.set_absolute_size(12.0 * pango::SCALE as f64);
        // How many items the first column takes, and where the ink of them
        // all starts and ends.
        let list = |items: usize, anchor: Anchor, shrinks: bool, stretch: Option<u16>| {
            let text = vec!["Item"; items].join("\n");
            let body = TextBody {
                anchor,
                insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }),
                columns: Some(Columns { count: 2, gap: 0.0 }),
                autofit: shrinks.then_some(Autofit { font_scale: 1.0, line_reduction: 0.0 }),
                text_factor: FileTextFactor { type_size: None, stretch },
                ..Default::default()
            };
            let placed = place(&ctx(), &text, &runs(&text), &body, (0.0, 0.0, 400.0, BOX), 1.0, &d);
            let ink = |p: &Placed| {
                let ink = p.layout.pixel_extents().0;
                (p.y + f64::from(ink.y()), p.y + f64::from(ink.y() + ink.height()))
            };
            let (top, foot) = placed.iter().map(ink).fold((f64::MAX, f64::MIN), |a, b| (a.0.min(b.0), a.1.max(b.1)));
            (placed.iter().filter(|p| p.x < 200.0).count(), top, foot)
        };
        // The file's 4:3 box holds 16 lines, the model's 12.
        for shrinks in [false, true] {
            for (items, first) in [(12, 12), (20, 12), (24, 12)] {
                assert_eq!(list(items, Anchor::Top, shrinks, Some(1333)).0, first, "of {items} items, shrinks {shrinks}");
            }
        }
        assert_eq!(list(32, Anchor::Top, false, Some(1333)).0, 16, "20 in the last column stand taller than the file's 16");
        // A slide wider than 16:9: nine lines in the file's box.
        assert_eq!(list(20, Anchor::Top, false, Some(750)).0, 9, "11 in the last column still stand in the box");
        assert_eq!(list(22, Anchor::Top, false, Some(750)).0, 12, "13 would not");
        for stretch in [750, 1079, 1333] {
            for anchor in [Anchor::Top, Anchor::Middle, Anchor::Bottom] {
                for (items, shrinks) in (6..40).step_by(3).flat_map(|n| [(n, false), (n, true)]) {
                    let (_, top, foot) = list(items, anchor, shrinks, Some(stretch));
                    let (_, own_top, own_foot) = list(items, anchor, shrinks, None);
                    let what = format!("{items} items, {anchor:?}, shrinks {shrinks}, stretch {stretch}");
                    assert!(top >= own_top.min(0.0) - 0.01, "{what}: top at {top}, {own_top} by the box's own breaks");
                    assert!(foot <= own_foot.max(BOX) + 0.01, "{what}: foot at {foot}, {own_foot} by the box's own breaks");
                }
            }
        }
    }

    /// An oval's text wraps inside the oval, so columns that would run past
    /// that rectangle are out of the box even where its insets have room.
    #[test]
    fn columns_in_an_oval_keep_to_its_text_rectangle() {
        use decks_core::engine::{shape::{ShapeKind, ShapeStyle}, text_body::{FileTextFactor, Frame}, Columns, Insets};
        let mut d = pango::FontDescription::from_string("Liberation Sans");
        d.set_absolute_size(12.0 * pango::SCALE as f64);
        let text = ["I"; 12].join("\n");
        let body = TextBody {
            insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }),
            columns: Some(Columns { count: 2, gap: 0.0 }),
            text_factor: FileTextFactor { type_size: None, stretch: Some(1150) },
            frame: Some(Frame { kind: ShapeKind::Ellipse, style: ShapeStyle::default() }),
            ..Default::default()
        };
        // 8.1 lines inside the oval, 9.3 in the file's.
        let placed = place(&ctx(), &text, &runs(&text), &body, (0.0, 0.0, 400.0, 8.1 * 14.4 / std::f64::consts::FRAC_1_SQRT_2), 1.0, &d);
        assert_eq!(placed.iter().filter(|p| p.x < 200.0).count(), 8);
    }

    /// A paragraph is as tall as Impress counts it on a surface whose
    /// font is not hinted, as a PDF's is: the HR pay report's single-line
    /// 15 pt bullets (11.25 pt on the model's slide) stand 18 pt apart in
    /// its export, as Impress puts them, at any zoom (#1385). The layout's
    /// height rounded to the nearest pixel and the line's extents rounded
    /// outward, and took a pixel off every paragraph.
    #[test]
    fn single_line_paragraphs_keep_their_pitch_where_type_is_unhinted() {
        let surface = cairo::PdfSurface::for_stream(720.0, 405.0, Vec::<u8>::new()).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let text = "Line one\nLine two\nLine three";
        let style = RunStyle { font_size_hp: Some(23), font_size_cpt: Some(1125), font_family: Some("Liberation Sans".into()), ..Default::default() };
        let body = TextBody { paras: vec![ParaStyle::default(); 3], ..Default::default() };
        for scale in [0.75, 1.0, 1.3333, 2.0] {
            let mut d = pango::FontDescription::from_string("Liberation Sans");
            d.set_absolute_size(15.0 * scale * pango::SCALE as f64);
            let placed = place(&cr, text, &[Run { text: text.into(), style: style.clone() }], &body, (0.0, 0.0, 900.0 * scale, 500.0 * scale), scale, &d);
            for pair in placed.windows(2) {
                let pitch = (pair[1].y - pair[0].y) / scale;
                assert!((pitch - 18.0).abs() < 1e-6, "pitch {pitch} at {scale}");
            }
        }
    }
    /// An exact pitch holds between a paragraph's own lines on an unhinted
    /// surface too: Pango scales the font's line, not the line's rounded
    /// extents, and the ethical-review deck's wrapped bullet stood 11.7 pt
    /// under its first line in the PDF where Impress draws 16.57.
    #[test]
    fn an_exact_pitch_holds_between_wrapped_lines_where_type_is_unhinted() {
        use decks_core::engine::Spacing;
        let surface = cairo::PdfSurface::for_stream(720.0, 405.0, Vec::<u8>::new()).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let br = decks_core::engine::LINE_BREAK;
        let text = format!("Internal policies{br}aids etc.");
        let style = RunStyle { font_size_hp: Some(40), font_family: Some("Liberation Sans".into()), ..Default::default() };
        let para = ParaStyle { line_spacing: Some(Spacing::Units(16.57 * 96.0 / 72.0)), ..Default::default() };
        let body = TextBody { paras: vec![para], ..Default::default() };
        for scale in [0.75, 1.0, 1.3333] {
            let mut d = pango::FontDescription::from_string("Liberation Sans");
            d.set_absolute_size(20.0 * 96.0 / 72.0 * scale * pango::SCALE as f64);
            let placed = place(&cr, &text, &[Run { text: text.clone(), style: style.clone() }], &body, (0.0, 0.0, 900.0 * scale, 500.0 * scale), scale, &d);
            let mut iter = placed[0].layout.iter();
            let first = iter.baseline() as f64 / pango::SCALE as f64;
            iter.next_line();
            let second = iter.baseline() as f64 / pango::SCALE as f64;
            let pitch = (second - first) / scale * 72.0 / 96.0;
            assert!((pitch - 16.57).abs() < 0.05, "pitch {pitch} pt at {scale}");
        }
    }

    /// An exact pitch moves a line's baseline by what it differs from a
    /// single line, from where a single line's baseline stands on a slide
    /// (one size down a line 1.2 sizes tall): 40 px type at an exact 30 px
    /// has its baseline 30 − 8 = 22 px down, as Impress places it. Taken
    /// from the font's own descent the ethical-review deck's bullets sat
    /// 3 pt high under each heading.
    #[test]
    fn an_exact_pitch_keeps_a_single_lines_baseline_depth() {
        use decks_core::engine::Spacing;
        if !font_installed("DejaVu Sans") {
            eprintln!("skipping: DejaVu Sans not installed");
            return;
        }
        let mut d = pango::FontDescription::from_string("DejaVu Sans");
        d.set_absolute_size(40.0 * pango::SCALE as f64);
        let style = RunStyle { font_size_hp: Some(60), ..Default::default() };
        for exact in [30.0, 60.0] {
            let para = ParaStyle { line_spacing: Some(Spacing::Units(exact)), ..Default::default() };
            let body = TextBody { paras: vec![para], insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
            let placed = place(&ctx(), "One", &[Run { text: "One".into(), style: style.clone() }], &body, (0.0, 0.0, 380.0, 380.0), 1.0, &d);
            let baseline = placed[0].y + placed[0].layout.iter().baseline() as f64 / pango::SCALE as f64;
            assert!((baseline - (exact - 8.0)).abs() < 0.5, "{baseline} at {exact}");
        }
    }
    /// A line under a larger one stands where Impress puts it: the larger
    /// line keeps 0.2 of its own size below its baseline, and the smaller
    /// line's baseline comes its own spaced line, less 0.2 of its size,
    /// under that. 40 px then 20 px type at 90% stand 8 + 20 − 2.4 =
    /// 25.6 px apart and the paragraph is 0.9 × 1.2 × 60 = 64.8 px tall,
    /// where Pango's factor scaled the second line by its own font and the
    /// PCM deck's title measured 4 pt short (#1408).
    #[test]
    fn a_line_under_a_larger_one_is_spaced_from_the_larger_ones_foot() {
        use decks_core::engine::Spacing;
        let br = decks_core::engine::LINE_BREAK;
        for family in ["DejaVu Sans", "Liberation Sans"] {
            if !font_installed(family) {
                eprintln!("skipping {family}: not installed");
                continue;
            }
            let style = |hp: u16| RunStyle { font_size_hp: Some(hp), font_family: Some(family.into()), ..Default::default() };
            let rs = vec![Run { text: format!("Big{br}"), style: style(60) }, Run { text: format!("small{br}small"), style: style(30) }];
            let text: String = rs.iter().map(|r| r.text.as_str()).collect();
            let para = ParaStyle { line_spacing: Some(Spacing::Lines(0.9)), ..Default::default() };
            let body = TextBody { paras: vec![para], insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
            // 30 pt and 15 pt at scale 1: 40 px and 20 px.
            let (placed, h) = place_inner(&ctx(), &text, &rs, &body, (0.0, 0.0, 600.0, 400.0), 1.0, &desc(), None, Pitch::Slide);
            let mut iter = placed[0].layout.iter();
            let mut baselines = vec![];
            loop {
                baselines.push(placed[0].y + iter.baseline() as f64 / pango::SCALE as f64);
                if !iter.next_line() {
                    break;
                }
            }
            assert!((baselines[0] - 35.2).abs() < 0.5, "{family}: {baselines:?}");
            assert!((baselines[1] - baselines[0] - 25.6).abs() < 0.5, "{family}: {baselines:?}");
            assert!((baselines[2] - baselines[1] - 21.6).abs() < 0.5, "{family}: {baselines:?}");
            assert!((h - 0.9 * 1.2 * 80.0).abs() < 0.5, "{family}: {h}");
        }
    }

    /// The last paragraph's space after is not part of the text: Impress
    /// counts a paragraph's lower spacing "not in the last", so text
    /// anchored to a box's foot ends at its last line, and a centred box
    /// centres its lines alone. A paragraph's space after still parts it
    /// from the next.
    #[test]
    fn the_last_paragraphs_space_after_is_not_the_texts() {
        use decks_core::engine::Spacing;
        let font = desc();
        let para = ParaStyle { space_after: Spacing::Units(20.0), ..Default::default() };
        let body = |anchor: Anchor, n: usize| TextBody { anchor, paras: vec![para.clone(); n], insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let one = place_inner(
            &ctx(),
            "One",
            &runs("One"),
            &body(Anchor::Top, 1),
            (0.0, 0.0, 300.0, 300.0),
            1.0,
            &font,
            None,
            Pitch::Slide,
        );
        let two = place_inner(
            &ctx(),
            "One\nTwo",
            &runs("One\nTwo"),
            &body(Anchor::Top, 2),
            (0.0, 0.0, 300.0, 300.0),
            1.0,
            &font,
            None,
            Pitch::Slide,
        );
        let line = one.1;
        assert!(
            (two.0[1].y - two.0[0].y - line - 20.0).abs() < 0.5,
            "the space after still parts paragraphs"
        );
        assert!(
            (two.1 - 2.0 * line - 20.0).abs() < 0.5,
            "two lines and one gap: {} for {line}",
            two.1
        );
        let foot = place_inner(
            &ctx(),
            "One",
            &runs("One"),
            &body(Anchor::Bottom, 1),
            (0.0, 0.0, 300.0, 300.0),
            1.0,
            &font,
            None,
            Pitch::Slide,
        );
        let baseline =
            foot.0[0].y + f64::from(foot.0[0].layout.baseline()) / f64::from(pango::SCALE);
        let type_size = f64::from(font.size()) / f64::from(pango::SCALE);
        assert!(
            (baseline + line - type_size - 300.0).abs() < 0.5,
            "the line sits on the box's foot: {}",
            baseline + line - type_size
        );
    }

    /// A line breaks where Impress's 600 dpi measure breaks it
    /// (`measured_pt`): in a box 0.15% wider than the line, 14 pt (measured
    /// as 14.04) wraps its last word and 18 pt (150 pixels, exact) keeps
    /// it, as LibreOffice 24.2 lays both out; 13 pt (measured as 12.96)
    /// keeps it in a box 0.1% narrower than the line.
    #[test]
    fn a_line_breaks_where_impress_measures_it() {
        let line = "enterprise deployment of this scale and magnitude requires a robust";
        let text = format!("{line} next");
        let body = TextBody { insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let run = |t: &str, hp: u16| vec![Run { text: t.into(), style: RunStyle { font_size_hp: Some(hp), font_family: Some("Liberation Sans".into()), ..Default::default() } }];
        let first_line = |hp: u16, slack: f64| {
            let wide = place_inner(&ctx(), line, &run(line, hp), &body, (0.0, 0.0, 4000.0, 400.0), 1.0, &desc(), None, Pitch::Slide).0;
            let w = f64::from(wide[0].layout.line_readonly(0).unwrap().extents().1.width()) / f64::from(pango::SCALE);
            let placed = place_inner(&ctx(), &text, &run(&text, hp), &body, (0.0, 0.0, w * (1.0 + slack), 400.0), 1.0, &desc(), None, Pitch::Slide).0;
            let l = placed[0].layout.line_readonly(0).unwrap();
            text[..(l.start_index() + l.length()) as usize].trim_end().to_string()
        };
        assert!(!first_line(28, 0.0015).ends_with("robust"), "14 pt wraps");
        assert!(first_line(36, 0.0015).ends_with("robust"), "18 pt fits");
        assert!(first_line(26, -0.001).ends_with("robust"), "13 pt fits");
    }

    /// A justified paragraph breaks where Impress measures its lines, as a
    /// left-aligned one does: "from" fits 14 pt Arial's line in the
    /// future-delivery deck's 986 px box as Pango measures it, and wraps
    /// as LibreOffice measures it, 0.29% wider. Left whole, every line
    /// after took a word from the next and the slide's text ran four
    /// lines short.
    #[test]
    fn a_justified_line_breaks_where_impress_measures_it() {
        let line = "enterprise deployment of this scale and magnitude requires a robust";
        let text = format!("{line} next words after it");
        let style = RunStyle { font_size_hp: Some(28), font_family: Some("Liberation Sans".into()), ..Default::default() };
        let body = |align| TextBody { paras: vec![ParaStyle { align, ..Default::default() }], insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
        let wide = place_inner(&ctx(), line, &[Run { text: line.into(), style: style.clone() }], &body(ParaAlign::Left), (0.0, 0.0, 4000.0, 400.0), 1.0, &desc(), None, Pitch::Slide).0;
        let w = f64::from(wide[0].layout.line_readonly(0).unwrap().extents().1.width()) / f64::from(pango::SCALE);
        for align in [ParaAlign::Left, ParaAlign::Justify] {
            let placed = place_inner(&ctx(), &text, &[Run { text: text.clone(), style: style.clone() }], &body(align), (0.0, 0.0, w * 1.0015, 400.0), 1.0, &desc(), None, Pitch::Slide).0;
            let first = placed[0].layout.line_readonly(0).unwrap();
            let first = text[..(first.start_index() + first.length()) as usize].trim_end().to_string();
            assert!(!first.ends_with("robust"), "{align:?} wraps its last word: {first:?}");
        }
    }

    /// A justified paragraph's wrapped lines run to the right margin, its
    /// spaced lines after the first included: Pango justified a line that
    /// broke where their line heights changed as if its dropped trailing
    /// space still took room, and each ended a space short (#1392). The
    /// lines keep the baselines they had. The margin is where Impress's
    /// measure puts it (`measured_pt`): 14 pt measured as 14.04 justifies
    /// to 299.1 px of a 300 px box, as LibreOffice ends its lines short of
    /// the box (at 1007 px where the future-delivery deck's box ends at
    /// 1010.7).
    #[test]
    fn justified_lines_reach_the_margin_and_keep_their_baselines() {
        use decks_core::engine::Spacing;
        let text = "The Departmental Readiness and Deployment workstream encompasses multiple elements that will support the successful business transformation and deployment of the Dayforce solution across departments within the GC.";
        let style = RunStyle { font_size_hp: Some(28), font_family: Some("Liberation Sans".into()), ..Default::default() };
        let rs = vec![Run { text: text.into(), style }];
        let place = |align: ParaAlign| {
            let para = ParaStyle { align, line_spacing: Some(Spacing::Lines(0.9)), ..Default::default() };
            let body = TextBody { paras: vec![para], insets: Some(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 }), ..Default::default() };
            place_inner(&ctx(), text, &rs, &body, (0.0, 0.0, 300.0, 400.0), 1.0, &desc(), None, Pitch::Slide).0.remove(0).layout
        };
        let (just, left) = (place(ParaAlign::Justify), place(ParaAlign::Left));
        let lines = just.lines_readonly();
        assert!(lines.len() >= 3, "wraps: {}", lines.len());
        for line in &lines[..lines.len() - 1] {
            let drawn: i32 = line.runs().iter().map(|r| r.glyph_string().width()).sum();
            let margin = 300.0 / (measured_pt(14.0) / 14.0);
            assert!((f64::from(drawn) / f64::from(pango::SCALE) - margin).abs() < 0.1, "a line {drawn} of {margin} px");
        }
        let baselines = |l: &pango::Layout| {
            let mut iter = l.iter();
            let mut b = vec![iter.baseline()];
            while iter.next_line() {
                b.push(iter.baseline());
            }
            b
        };
        assert_eq!(baselines(&just), baselines(&left));
    }

    /// A shrunk box draws every run at the whole point of its file's type
    /// nearest its scaled size, as Impress rounds each run's size: its
    /// search lands the PCM deck's title on 38.5 pt of 48 (80.21%), and its
    /// 48, 28 and 14 pt runs draw at 39, 22 and 11 pt (on a 13.33-inch
    /// deck, whose model points are three quarters of the file's). 28 pt at
    /// 81.25% rounds up to 23, where flooring drew 22.
    #[test]
    fn a_shrunk_box_rounds_each_runs_size_to_the_nearest_point() {
        let run = |cpt: u32| Run { text: "x".into(), style: RunStyle { font_size_hp: Some((cpt / 50) as u16), font_size_cpt: Some(cpt), ..Default::default() } };
        let title = TextBody {
            placeholder: Some(decks_core::layouts::Placeholder::Title),
            text_factor: decks_core::engine::text_body::FileTextFactor { type_size: Some(750), stretch: None },
            ..Default::default()
        };
        let k = 0.75;
        for (scale, want) in [(38.5 / 48.0, [39.0, 22.0, 11.0]), (0.8125, [39.0, 23.0, 11.0])] {
            let rounded = round_run_sizes(&[run(3600), run(2100), run(1050)], scale, &title);
            let drawn: Vec<f64> = rounded.iter().map(|r| r.style.size_pt().unwrap() * scale / k).collect();
            for (got, want) in drawn.iter().zip(want) {
                assert!((got - want).abs() < 0.01, "{drawn:?}");
            }
        }
    }

    /// The two bold 18 pt titles of the #1395 pulse-check dashboard's slide 3
    /// wrap where LibreOffice wraps them (measured on the render-lab fixture
    /// `decks/autofit-wrapped-titles`): whole words, "Areas of" over
    /// "Improvements" and "Topics Employees want" over "to learn about",
    /// in boxes 1828572 and 2382055 EMU wide with the default insets.
    #[test]
    fn narrow_bold_titles_wrap_at_the_words_libreoffice_wraps_at() {
        if !font_installed("Carlito") {
            eprintln!("skipping: Carlito not installed");
            return;
        }
        let emu_px = |emu: f64| emu / 9525.0;
        for (text, width, want) in [
            ("Areas of Improvements", 1_828_572.0, vec!["Areas of ", "Improvements"]),
            ("Topics Employees want to learn about", 2_382_055.0, vec!["Topics Employees want ", "to learn about"]),
        ] {
            let style = RunStyle { font_size_hp: Some(36), font_family: Some("Carlito".into()), bold: true, ..Default::default() };
            let rs = vec![Run { text: text.into(), style }];
            let body = TextBody { paras: vec![ParaStyle { align: ParaAlign::Center, ..Default::default() }], ..Default::default() };
            let placed = place(&ctx(), text, &rs, &body, (0.0, 0.0, emu_px(width), 400.0), 1.0, &desc());
            assert_eq!(lines_of(&placed[0]), want, "{text}");
        }
    }

    /// The slide-3 titles of the #1395 pulse-check dashboard in Liberation
    /// Sans Bold (what LibreOffice substitutes for the deck's Aptos),
    /// measured with `soffice --convert-to pdf`: a word wider than its box
    /// breaks inside the word ("Strength" over "s"), the rest at spaces.
    #[test]
    fn overlong_word_breaks_where_libreoffice_breaks_it() {
        if !font_installed("Liberation Sans") {
            eprintln!("skipping: Liberation Sans not installed");
            return;
        }
        let emu_px = |emu: f64| emu / 9525.0;
        for (text, width, want) in [
            ("Strengths", 1_227_537.0, vec!["Strength", "s"]),
            ("Areas of Improvements", 1_828_572.0, vec!["Areas of ", "Improvements"]),
            ("Topics Employees want to learn about", 2_382_055.0, vec!["Topics Employees ", "want to learn about"]),
        ] {
            let style = RunStyle { font_size_hp: Some(36), font_family: Some("Liberation Sans".into()), bold: true, ..Default::default() };
            let rs = vec![Run { text: text.into(), style }];
            let body = TextBody { paras: vec![ParaStyle { align: ParaAlign::Center, ..Default::default() }], ..Default::default() };
            let placed = place(&ctx(), text, &rs, &body, (0.0, 0.0, emu_px(width), 400.0), 1.0, &desc());
            assert_eq!(lines_of(&placed[0]), want, "{text}");
        }
    }

    /// LibreOffice 26.2.7.3 breaks the slide-3 Aptos titles, rendered as
    /// DejaVu Sans Bold, inside words that are wider than their boxes.
    #[test]
    fn overlong_words_break_where_libreoffice_breaks_them_in_dejavu_sans() {
        if !font_installed("DejaVu Sans") {
            eprintln!("skipping: DejaVu Sans not installed");
            return;
        }
        let emu_px = |emu: f64| emu / 9525.0;
        let insets = Insets { left: 9.6, top: 9.6, right: 9.6, bottom: 9.6 };
        for (text, width, want) in [
            ("Strengths", 1_227_537.0, vec!["Strengt", "hs"]),
            ("Areas of Improvements", 1_828_572.0, vec!["Areas of ", "Improvemen", "ts"]),
            ("Topics Employees want to learn about", 2_382_055.0, vec!["Topics ", "Employees want ", "to learn about"]),
        ] {
            let style = RunStyle { font_size_hp: Some(36), font_family: Some("DejaVu Sans".into()), bold: true, ..Default::default() };
            let rs = vec![Run { text: text.into(), style }];
            let body = TextBody { paras: vec![ParaStyle { align: ParaAlign::Center, ..Default::default() }], insets: Some(insets), ..Default::default() };
            let placed = place(&ctx(), text, &rs, &body, (0.0, 0.0, emu_px(width), 400.0), 1.0, &desc());
            assert_eq!(lines_of(&placed[0]), want, "{text}");
        }
    }

    /// Top and bottom insets are stored in Y model units (`scale.y`), so on
    /// an export whose Y scale differs from X (`Chrome::Export` on a 4:3
    /// slide) `text_body_height` scales them with `scale.y`.
    #[test]
    fn vertical_insets_scale_with_y_scale() {
        let body = TextBody {
            insets: Some(Insets { left: 7.2, top: 2.7, right: 7.2, bottom: 2.7 }),
            ..Default::default()
        };
        let rs = runs("T15 r1");
        let h_16_9 = text_body_height(
            &ctx(),
            "T15 r1",
            &rs,
            &TextBody { insets: Some(Insets { left: 7.2, top: 3.6, right: 7.2, bottom: 3.6 }), ..Default::default() },
            186.67,
            (4.0 / 3.0, 4.0 / 3.0),
            &desc(),
        );
        let h_4_3 = text_body_height(&ctx(), "T15 r1", &rs, &body, 186.67, (4.0 / 3.0, 16.0 / 9.0), &desc());
        assert!((h_4_3 - h_16_9).abs() < 1e-9, "4:3 {h_4_3} vs 16:9 {h_16_9}");
    }
}
