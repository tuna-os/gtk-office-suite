// layout::pango — the production shaper, and the one Cairo painter for a
// `RenderTree` (ADR 0010). Screen, print and PDF all draw through
// `Painter::draw_page`, so they cannot disagree.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Pango and Cairo are not GTK: this runs headless, in tests, in a worker
// thread, or into a `cairo::PdfSurface`.
//
// Units: the Pango context is set to 72 dpi, so one Pango device unit is
// one point and the tree needs no conversion. Metrics hinting is off, so
// line breaks and line heights do not change with zoom — the page is laid
// out once, in points, and only scaled for display.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use pango::prelude::*;

use super::{paragraph_request, request_key, Item, LayoutOptions, LineBox, Look, RenderTree, ShapeCache, ShapeRequest, Shaper, Source};
use crate::model::{Alignment, Document, Paragraph, VertAlign};

/// Pango's fixed-point scale.
const SCALE: f64 = pango::SCALE as f64;

/// A smart chip's label size relative to the text around it.
const CHIP_TEXT_SCALE: f64 = 0.92;

fn to_pt(units: i32) -> f64 {
    f64::from(units) / SCALE
}

fn to_units(pt: f64) -> i32 {
    (pt * SCALE).round() as i32
}

/// A shaper backed by Pango through a Cairo font map, at 72 dpi. It keeps
/// the Pango layout of each paragraph it shapes (by `request_key`), so
/// drawing a page reuses the layout its lines came from.
pub struct PangoShaper {
    context: pango::Context,
    layouts: HashMap<u64, pango::Layout>,
}

impl Default for PangoShaper {
    fn default() -> Self {
        Self::new()
    }
}

/// `pt` to the nearest twip (1/20pt), Writer's layout unit.
fn twips(pt: f64) -> f64 {
    (pt * 20.0).round() / 20.0
}

/// A family as Pango is asked for it: a fixed-pitch East Asian face
/// (MS Gothic and its kin) falls back to the monospace face where it is
/// not installed, as Writer substitutes it by its pitch. The opt-out
/// form's ☐ boxes are 20pt MS Gothic: Writer draws them in DejaVu Sans
/// Mono, and fontconfig's own pick, a proportional face, drew them half
/// as large again.
fn with_fallback(family: &str) -> std::borrow::Cow<'_, str> {
    const FIXED: [&str; 6] = ["ms gothic", "ms mincho", "nsimsun", "mingliu", "gulimche", "batangche"];
    if FIXED.contains(&family.to_ascii_lowercase().as_str()) {
        format!("{family},monospace").into()
    } else {
        family.into()
    }
}

/// The ascent and descent, in points, of `family` itself at `size_pt`,
/// whatever face draws a given character: what a line set in it is as tall
/// as. Writer sizes a line by the font a portion asks for, so a list label
/// in Noto Sans Symbols makes its line as tall as Noto Sans Symbols is,
/// though that face has no "\u{25cf}" and another draws it
/// (bullet-symbol-font-line-height). Shaping the label instead measured the
/// fallback face's line, a third shorter.
pub(super) fn face_metrics_pt(family: &str, size_pt: f64) -> Option<(f64, f64)> {
    thread_local! {
        static SHAPER: PangoShaper = PangoShaper::new();
    }
    SHAPER.with(|s| {
        let mut desc = pango::FontDescription::new();
        desc.set_family(&with_fallback(family));
        desc.set_size(to_units(size_pt));
        let font = s.context.load_font(&desc)?;
        let m = font.metrics(None);
        let (a, d) = (to_pt(m.ascent()), to_pt(m.descent()));
        (a.is_finite() && d.is_finite() && a > 0.0).then_some((a, d))
    })
}

impl PangoShaper {
    pub fn new() -> Self {
        let font_map = pangocairo::FontMap::new();
        let context = font_map.create_context();
        pangocairo::functions::context_set_resolution(&context, 72.0);
        let mut options = cairo::FontOptions::new().expect("cairo font options");
        options.set_hint_metrics(cairo::HintMetrics::Off);
        options.set_hint_style(cairo::HintStyle::None);
        // Greyscale, like print and like LibreOffice: subpixel colour
        // fringes belong to one screen, not to the page.
        options.set_antialias(cairo::Antialias::Gray);
        pangocairo::functions::context_set_font_options(&context, Some(&options));
        // Positions in fractional points, not rounded to whole units.
        context.set_round_glyph_positions(false);
        Self { context, layouts: HashMap::new() }
    }

    /// A small label (a smart chip's, a footnote reference's number) in
    /// the paragraph's font at `size_pt`: what the shaper measures and the
    /// painter draws.
    fn label(&self, label: &str, font: &pango::FontDescription, size_pt: f64) -> pango::Layout {
        let layout = pango::Layout::new(&self.context);
        let mut font = font.clone();
        font.set_size(to_units(size_pt));
        layout.set_font_description(Some(&font));
        layout.set_text(label);
        layout
    }

    /// How far text set in `style` is raised (or, negative, lowered) by its
    /// `position_hp`, in points: what Writer moves it and grows its line
    /// by. Writer keeps the shift as a whole percent of the font size and
    /// takes that share of the font's height, cut to a whole twip: 12pt
    /// Arial lowered half a point moves 11 twips, not 10. `base` is the
    /// paragraph's font, at the size a run without its own has.
    fn shift_pt(&self, style: &crate::model::RunStyle, base: &pango::FontDescription) -> f64 {
        let Some(hp) = style.position_hp.filter(|&hp| hp != 0) else { return 0.0 };
        let pt = f64::from(hp) / 2.0;
        let mut desc = base.clone();
        if let Some(family) = &style.font_family {
            desc.set_family(&with_fallback(family));
        }
        if let Some(size) = style.font_size_hp {
            desc.set_size(to_units(f64::from(size) / 2.0));
        }
        let size = to_pt(desc.size());
        if size <= 0.0 {
            return pt;
        }
        let height = (to_pt(self.context.metrics(Some(&desc), None).height()) * 20.0).round();
        let percent = (pt * 100.0 / size).round();
        (height * percent / 100.0).trunc() / 20.0
    }

    /// Installed family names, lowercased: what `Typeset` checks the
    /// document's families against for missing-font reporting.
    fn family_names(&self) -> HashSet<String> {
        self.context.list_families().iter().map(|f| f.name().to_string().to_lowercase()).collect()
    }

    /// The Pango layout of one paragraph, exactly as the engine shapes it.
    #[expect(clippy::too_many_lines)] // baseline (#2269): remove when split
    pub fn layout(&self, req: &ShapeRequest<'_>) -> pango::Layout {
        let layout = pango::Layout::new(&self.context);
        let mut base = pango::FontDescription::new();
        base.set_family(if req.code { "Liberation Mono" } else { &req.defaults.font_family });
        let mut size = req.defaults.font_size_pt;
        // A blank paragraph is as tall as its own (empty) run's font, set
        // below over its look: a blank heading whose style sets 11pt is an
        // 11pt line, not its level's 12pt (the vessel declaration's answer
        // box, two blank Heading 3 lines, stood 2.1pt tall).
        let blank = req.runs.iter().all(|r| r.text.is_empty() && !super::is_object(r)).then(|| req.runs.first().map(|r| &r.style)).flatten();
        // A heading's look: the document's own heading style if it has
        // one (family, size, weight, slant, colour), else bold and scaled.
        let mut heading_color = None;
        if let Some(level) = req.heading {
            size = req.defaults.heading_size_pt(level);
            match req.defaults.heading_style(level) {
                Some(h) => {
                    if let Some(f) = &h.font_family {
                        base.set_family(f);
                    }
                    if h.bold {
                        base.set_weight(pango::Weight::Bold);
                    }
                    if h.italic {
                        base.set_style(pango::Style::Italic);
                    }
                    heading_color = h.color.as_deref().and_then(parse_hex);
                }
                None => base.set_weight(pango::Weight::Bold),
            }
        }
        // Title, Subtitle and block quotes (a heading level wins, above).
        if req.heading.is_none() {
            let themed = req.defaults.title_style(req.look);
            size = themed.and_then(|t| t.font_size_hp).map_or(size * req.look.scale(), |hp| f64::from(hp) / 2.0);
            if let Some(color) = themed.and_then(|t| t.color.as_deref()) {
                heading_color = parse_hex(color);
            }
            match req.look {
                Look::Title => base.set_weight(pango::Weight::Bold),
                Look::Subtitle if themed.is_none() => heading_color = Some((0x6666, 0x6666, 0x6666)),
                Look::Quote => base.set_style(pango::Style::Italic),
                Look::Body | Look::Subtitle => {}
            }
        }
        if let Some(st) = blank {
            if let Some(hp) = st.font_size_hp {
                size = f64::from(hp) / 2.0;
            }
            if let Some(f) = &st.font_family {
                base.set_family(&with_fallback(f));
            }
        }
        base.set_size(to_units(size));
        layout.set_font_description(Some(&base));

        let mut text = String::new();
        let attrs = pango::AttrList::new();
        // Word 2013's smart justify (`LayoutOptions::justify_shrinks`): a
        // justified line may shrink each space between words by a quarter
        // to fit one more word, as Writer does for such a file. Each space
        // is shaped that much narrower, so lines break where Writer's do;
        // justification then stretches every line but the last back to
        // the margin. Byte range and how much narrower, in points.
        let shrink = req.alignment == Alignment::Justify && req.defaults.justify_shrinks;
        let mut shrunk: Vec<(u32, u32, f64)> = Vec::new();
        if let Some((r, g, b)) = heading_color {
            attrs.insert(pango::AttrColor::new_foreground(r, g, b));
        }
        let mut decorations = 0;
        for run in req.runs {
            let start = text.len() as u32;
            if super::is_object(run) {
                // An image is one object char holding its box open; the
                // painter draws the picture into it (layout_text). A
                // footnote reference is one too, with no size yet.
                text.push(super::OBJECT);
                let rect = if run.style.chip.is_some() {
                    // A chip holds its pill open: the label's width plus
                    // padding and gaps, the label's own ascent and descent.
                    let run_size = run.style.font_size_hp.map_or(size, |hp| f64::from(hp) / 2.0);
                    let label = self.label(&run.text, &base, run_size * CHIP_TEXT_SCALE);
                    let (_, logical) = label.extents();
                    let w = to_pt(logical.width()) + 2.0 * (super::CHIP_PAD_PT + super::CHIP_GAP_PT);
                    pango::Rectangle::new(0, -label.baseline(), to_units(w), logical.height())
                } else if let Some(n) = run.style.footnote {
                    // A footnote reference holds its superscript number's
                    // width; it is drawn raised, so it adds no height.
                    let run_size = run.style.font_size_hp.map_or(size, |hp| f64::from(hp) / 2.0);
                    let label = self.label(&(n + 1).to_string(), &base, run_size * super::NOTE_REF_SCALE);
                    let (_, logical) = label.extents();
                    pango::Rectangle::new(0, 0, logical.width(), 0)
                } else if run.style.image_anchor.is_some() {
                    // A floating picture or text box takes no room in its
                    // line, but holds the line open as an empty one is: a
                    // paragraph holding only one is a line tall in Writer
                    // and Word, not none (the opt-out form's answer boxes
                    // each sit in a paragraph of their own). The line is
                    // the paragraph mark's, whose size and font the reader
                    // gives the run.
                    let run_size = run.style.font_size_hp.map_or(size, |hp| f64::from(hp) / 2.0);
                    let mut desc = base.clone();
                    if let Some(family) = &run.style.font_family {
                        desc.set_family(&with_fallback(family));
                    }
                    let label = self.label(" ", &desc, run_size);
                    let (_, logical) = label.extents();
                    pango::Rectangle::new(0, -label.baseline(), 0, logical.height())
                } else {
                    let (w, h) = if run.style.image.is_some() { super::inline_size_pt(run) } else { (0.0, 0.0) };
                    pango::Rectangle::new(0, -to_units(h), to_units(w), to_units(h))
                };
                let mut a: pango::Attribute = pango::AttrShape::new(&rect, &rect).into();
                a.set_start_index(start);
                a.set_end_index(text.len() as u32);
                attrs.insert(a);
                continue;
            }
            text.push_str(&run.text);
            let end = text.len() as u32;
            if start == end {
                continue;
            }
            let add = |mut a: pango::Attribute| {
                a.set_start_index(start);
                a.set_end_index(end);
                attrs.insert(a);
            };
            // Underline, strike and colours, which Pango applies line by
            // line from the whole list (`MAX_DECORATIONS`).
            let mut decorate = |a: pango::Attribute| {
                if decorations < MAX_DECORATIONS {
                    decorations += 1;
                    add(a);
                }
            };
            let st = &run.style;
            if st.bold {
                add(pango::AttrInt::new_weight(pango::Weight::Bold).into());
            } else if st.regular {
                add(pango::AttrInt::new_weight(pango::Weight::Normal).into());
            }
            if st.italic {
                add(pango::AttrInt::new_style(pango::Style::Italic).into());
            } else if st.upright {
                add(pango::AttrInt::new_style(pango::Style::Normal).into());
            }
            if st.caps {
                add(pango::AttrInt::new_text_transform(pango::TextTransform::Uppercase).into());
            }
            // Writer and Word kern only what asks for it.
            if !st.kerned {
                add(pango::AttrFontFeatures::new("kern 0").into());
            }
            // Marked, not drawn by Pango: `show_line` draws it where
            // Writer does (see `writer_underline`).
            if st.underline || st.link.is_some() {
                decorate(underline_marker());
            }
            if st.strikethrough {
                decorate(pango::AttrInt::new_strikethrough(true).into());
            }
            if let Some(family) = &st.font_family {
                add(pango::AttrString::new_family(&with_fallback(family)).into());
            }
            if st.code {
                add(pango::AttrString::new_family("Liberation Mono").into());
            }
            let run_size = st.font_size_hp.map_or(size, |hp| f64::from(hp) / 2.0);
            if st.font_size_hp.is_some() {
                add(pango::AttrSize::new(to_units(run_size)).into());
            }
            if let Some(tw) = st.letter_spacing_tw {
                add(pango::AttrInt::new_letter_spacing(to_units(f64::from(tw) / 20.0)).into());
            }
            if shrink && run.text.contains(' ') {
                let mut desc = base.clone();
                if let Some(family) = &st.font_family {
                    desc.set_family(&with_fallback(family));
                }
                if st.code {
                    desc.set_family("Liberation Mono");
                }
                if st.bold {
                    desc.set_weight(pango::Weight::Bold);
                } else if st.regular {
                    desc.set_weight(pango::Weight::Normal);
                }
                let space = to_pt(self.label(" ", &desc, run_size).extents().1.width());
                let room = MAX_SHRUNK_SPACES.saturating_sub(shrunk.len());
                for (at, _) in run.text.match_indices(' ').take(room) {
                    let at = start + at as u32;
                    shrunk.push((at, at + 1, space * JUSTIFY_SHRINK));
                }
            }
            // `shape` grows the line by as much, as LibreOffice does.
            if st.position_hp.is_some() {
                add(pango::AttrInt::new_rise(to_units(self.shift_pt(st, &base))).into());
            }
            if let Some((r, g, b)) = st.color.as_deref().and_then(parse_hex) {
                decorate(pango::AttrColor::new_foreground(r, g, b).into());
            } else if st.link.is_some() {
                decorate(pango::AttrColor::new_foreground(0x1a1a, 0x5f5f, 0xb4b4).into());
            }
            if st.highlight {
                decorate(pango::AttrColor::new_background(0xffff, 0xffff, 0x0000).into());
            }
            match st.vert_align {
                // 58% size, raised a third / lowered a sixth of the line,
                // as LibreOffice and Word draw them.
                Some(VertAlign::Superscript) => {
                    add(pango::AttrFloat::new_scale(0.58).into());
                    add(pango::AttrInt::new_rise(to_units(run_size * 0.33)).into());
                }
                Some(VertAlign::Subscript) => {
                    add(pango::AttrFloat::new_scale(0.58).into());
                    add(pango::AttrInt::new_rise(-to_units(run_size * 0.14)).into());
                }
                None => {}
            }
            // A tracked change, as Word and LibreOffice show one: in its
            // author's colour, an insertion underlined, a deletion struck
            // through. Last, so it wins over the run's own colour.
            if let Some(rev) = &st.revision {
                let (r, g, b) = crate::track::author_color(&rev.author);
                decorate(pango::AttrColor::new_foreground(r, g, b).into());
                match rev.kind {
                    crate::model::RevisionKind::Insert => decorate(underline_marker()),
                    crate::model::RevisionKind::Delete => decorate(pango::AttrInt::new_strikethrough(true).into()),
                }
            }
        }
        // Spaces ending a paragraph take no width. Pango lets spaces hang
        // past the margin where it breaks a line, but not at the end of the
        // text, so a last line that fits to the margin without its trailing
        // space was wrapped a word early (render-lab letters/indents: the
        // fixture's paragraphs end in a space, as typed text often does).
        // Word and LibreOffice let them hang. A zero-size shape keeps the
        // chars, so offsets are unchanged.
        let body = text.trim_end_matches([' ', '\t']);
        if !body.trim().is_empty() && body.len() < text.len() {
            let zero = pango::Rectangle::new(0, 0, 0, 0);
            let mut a: pango::Attribute = pango::AttrShape::new(&zero, &zero).into();
            a.set_start_index(body.len() as u32);
            a.set_end_index(text.len() as u32);
            attrs.insert(a);
        }
        // Writer keeps the path separators in a URL with what follows:
        // a slash is not a word-wrap opportunity. Pango otherwise fits a
        // URL prefix beside the preceding prose, shortening narrow table
        // cells (the social housing dictionary's Notes column). Keep the
        // original bytes for carets and selection; hyphens and emergency
        // character wrapping still provide breaks in long paths.
        for (at, _) in text.match_indices('/').take(MAX_UNBROKEN_SLASHES) {
            if let Some(next) = text[at + 1..].chars().next() {
                let mut a: pango::Attribute = pango::AttrInt::new_allow_breaks(false).into();
                a.set_start_index(at as u32);
                a.set_end_index((at + 1 + next.len_utf8()) as u32);
                attrs.insert(a);
            }
        }
        // A word broken because it is longer than its line breaks bare, as
        // Writer breaks it: Pango otherwise draws a hyphen at the break
        // (the Crime Supervisor form's "Supervisor-" over "s", #2655).
        let mut a: pango::Attribute = pango::AttrInt::new_insert_hyphens(false).into();
        a.set_start_index(0);
        a.set_end_index(text.len() as u32);
        attrs.insert(a);
        layout.set_text(&text);
        layout.set_attributes(Some(&attrs));
        // A negative first-line indent is a hanging one: the first line
        // starts left of the text box (Word's w:hanging). Pango reads a
        // negative indent differently, leaving the first line in place and
        // indenting the others, so the layout is widened by the hang and
        // line_boxes shifts every line back by it. Without that, a
        // paragraph indented 72pt with a 72pt hang drew its first line at
        // 72pt and the rest at 144pt instead of at 0pt and 72pt.
        let hang = hang_pt(req);
        // Stretched text is shaped in a box as much narrower, and drawn
        // stretched back (`super::text_scale`): lengths here are the
        // layout's own, unstretched.
        let scale = super::text_scale(req.runs);
        layout.set_width(to_units((req.width_pt.max(1.0) + hang) / scale));
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_alignment(match req.alignment {
            Alignment::Center => pango::Alignment::Center,
            Alignment::Right => pango::Alignment::Right,
            _ => pango::Alignment::Left,
        });
        layout.set_justify(req.alignment == Alignment::Justify);
        set_indent_and_tabs(&layout, req, scale);
        let attrs = normalize_forced_line_breaks(&layout, attrs, &mut shrunk);
        let attrs = if shrunk.is_empty() { attrs } else { shrink_spaces(&layout, &attrs, &shrunk) };
        carry_line_end_tabs(&layout, &attrs);
        layout
    }
}

/// The one place a Letters layout gets its indent and tab stops (#2999):
/// Pango steps from stop to stop through the indent to place a tab, so both
/// come from a request `paragraph_request_at` or `header_footer_tabs` has
/// bounded. `scale` is how much the text is drawn stretched across.
#[expect(clippy::disallowed_methods, reason = "the one place a layout gets its indent and tab stops, both bounded (#2999)")]
fn set_indent_and_tabs(layout: &pango::Layout, req: &ShapeRequest<'_>, scale: f64) {
    layout.set_indent(to_units(req.first_line_indent_pt / scale));
    if req.right_tab {
        let mut tabs = pango::TabArray::new(1, false);
        tabs.set_tab(0, pango::TabAlign::Right, to_units(req.width_pt / scale));
        layout.set_tabs(Some(&tabs));
    } else if !req.tab_stops.is_empty() {
        let mut tabs = pango::TabArray::new(req.tab_stops.len() as i32, false);
        for (i, t) in req.tab_stops.iter().enumerate() {
            let align = match t.align {
                crate::model::TabAlign::Center => pango::TabAlign::Center,
                crate::model::TabAlign::Right => pango::TabAlign::Right,
                crate::model::TabAlign::Decimal => pango::TabAlign::Decimal,
                crate::model::TabAlign::Left => pango::TabAlign::Left,
            };
            tabs.set_tab(i as i32, align, to_units(t.pos_pt / scale));
        }
        layout.set_tabs(Some(&tabs));
    }
}

/// How much of its width a space between words may give up on a justified
/// line, in Word 2013's smart justify: a quarter, as Writer 24.2 measures
/// (`JustifyLinesWithShrinking`; #2526).
const JUSTIFY_SHRINK: f64 = 0.25;

/// The most spaces in one paragraph shaped narrower. Each is an attribute
/// Pango reads for every line (see `MAX_DECORATIONS`); later ones keep
/// their width.
const MAX_SHRUNK_SPACES: usize = 8192;

/// `layout` with the spaces in `shrunk` narrower, so its lines break as a
/// justified line that may shrink its spaces does. Its last line is not
/// justified, so it keeps whole spaces where it still fits with them, as
/// Writer draws it. Returns the attributes it settled on.
fn shrink_spaces(layout: &pango::Layout, attrs: &pango::AttrList, shrunk: &[(u32, u32, f64)]) -> pango::AttrList {
    // The two in start order, so each insert appends: Pango walks its list
    // to place an attribute that starts before the last one, which costs
    // the spaces times the attributes (#3655). `shrunk` is in order.
    let with = |upto: u32| {
        let list = pango::AttrList::new();
        let mut spaces = shrunk.iter().take_while(|(s, _, _)| *s < upto).peekable();
        let narrow = |&(s, e, pt): &(u32, u32, f64)| {
            let mut a: pango::Attribute = pango::AttrInt::new_letter_spacing(-to_units(pt)).into();
            a.set_start_index(s);
            a.set_end_index(e);
            a
        };
        for held in attrs.attributes() {
            while let Some(space) = spaces.next_if(|(s, _, _)| *s < held.start_index()) {
                list.insert(narrow(space));
            }
            list.insert(held);
        }
        spaces.for_each(|space| list.insert(narrow(space)));
        list
    };
    let all = with(u32::MAX);
    layout.set_attributes(Some(&all));
    let starts = |l: &pango::Layout| l.lines_readonly().iter().map(|x| x.start_index()).collect::<Vec<_>>();
    let breaks = starts(layout);
    let Some(&last) = breaks.last() else { return all };
    let relaxed = with(last as u32);
    layout.set_attributes(Some(&relaxed));
    if starts(layout) == breaks {
        relaxed
    } else {
        layout.set_attributes(Some(&all));
        all
    }
}

/// The most `/` in one paragraph kept with what follows. Pango counts from
/// the start of the text to each such range, so they cost their number times
/// its length (#3655); the `/` past these may end a line.
const MAX_UNBROKEN_SLASHES: usize = 2048;

/// The most underline, strike and colour attributes in one paragraph. Pango
/// reads the whole list of them for every line, so they cost their number
/// times the lines (#3655); the runs past these are drawn without.
const MAX_DECORATIONS: usize = 4096;

/// Beyond this many forced breaks, keep them as line separators rather than
/// Pango paragraph ends. Each paragraph end otherwise reprocesses every run
/// attribute, making a paragraph with many short runs quadratic.
const MAX_PANGO_PARAGRAPH_BREAKS: usize = 64;

/// The text `carry_line_end_tabs` may lay out again over all its passes:
/// 64 of them on 8 KiB, a paragraph of some four pages.
const TAB_CARRY_BYTES: usize = 64 * 8 * 1024;

/// Keep unusually many hard breaks in one Pango paragraph. A trailing
/// newline remains the paragraph end; the other breaks stay one character
/// apiece, preserving document offsets, while their byte indices are remapped.
fn normalize_forced_line_breaks(
    layout: &pango::Layout,
    attrs: pango::AttrList,
    shrunk: &mut [(u32, u32, f64)],
) -> pango::AttrList {
    const SEP: char = '\u{2028}';
    let text = layout.text();
    let all_breaks: Vec<usize> = text.match_indices('\n').map(|(at, _)| at).collect();
    if all_breaks.len() <= MAX_PANGO_PARAGRAPH_BREAKS {
        return attrs;
    }
    let breaks = &all_breaks[..all_breaks.len() - usize::from(text.ends_with('\n'))];

    let mut carried =
        String::with_capacity(text.len().saturating_add(breaks.len().saturating_mul(2)));
    let mut from = 0;
    for &at in breaks {
        carried.push_str(&text[from..at]);
        carried.push(SEP);
        from = at + 1;
    }
    carried.push_str(&text[from..]);

    let index_after_breaks = |index: u32| {
        if index == u32::MAX {
            index
        } else {
            let before = breaks.partition_point(|&at| at < index as usize);
            index.saturating_add((before * (SEP.len_utf8() - 1)) as u32)
        }
    };
    for (start, end, _) in shrunk {
        *start = index_after_breaks(*start);
        *end = index_after_breaks(*end);
    }
    let normalized = pango::AttrList::new();
    for mut attr in attrs.attributes() {
        attr.set_start_index(index_after_breaks(attr.start_index()));
        attr.set_end_index(index_after_breaks(attr.end_index()));
        normalized.insert(attr);
    }

    layout.set_text(&carried);
    layout.set_attributes(Some(&normalized));
    normalized
}

/// A tab that would reach past the margin starts the next line, as Writer
/// and Word lay one out: the text after it then starts at the next line's
/// first stop. Pango never breaks before a tab (a tab only allows a break
/// after it), so it hangs the tab at the end of the line instead. Where a
/// wrapped line ends in a tab after a space, that space becomes a line
/// separator (U+2028), which breaks before the tab: one char for one, so
/// char offsets are unchanged, and every reader of the layout maps its
/// byte offsets through its own text. The audit-committee minutes'
/// "appointed on 1 <tab>February" wrapped each line after it a word late.
fn carry_line_end_tabs(layout: &pango::Layout, attrs: &pango::AttrList) {
    const SEP: char = '\u{2028}';
    // Each pass lays the whole paragraph out again, so a long one gets
    // fewer: all 64 up to `TAB_CARRY_BYTES / 64` bytes of text (#3655).
    let passes = (TAB_CARRY_BYTES / layout.text().len().max(1)).clamp(1, 64);
    for _ in 0..passes {
        let text = layout.text().to_string();
        let lines = layout.lines_readonly();
        let space = lines.iter().take(lines.len().saturating_sub(1)).find_map(|line| {
            let end = (line.start_index() + line.length()) as usize;
            let body = text.get(..end)?.strip_suffix('\t')?;
            (body.len() > line.start_index() as usize && body.ends_with(' ')).then(|| body.len() - 1)
        });
        let Some(at) = space else { return };
        let mut carried = text;
        carried.replace_range(at..at + 1, SEP.encode_utf8(&mut [0; 4]));
        attrs.update(at as i32, 1, SEP.len_utf8() as i32);
        layout.set_text(&carried);
        layout.set_attributes(Some(attrs));
    }
}

/// "RRGGBB" to 16-bit channels, via the canonical shared colour
/// (`suite_common_core::color::Color`). Behaviour on the inputs
/// Letters produces (6-digit RRGGBB, optional '#') is unchanged; the
/// shared parser additionally trims whitespace and accepts AARRGGBB,
/// which Letters' model never emits.
fn parse_hex(hex: &str) -> Option<(u16, u16, u16)> {
    suite_common_core::color::Color::from_hex(hex).map(|c| c.to_u16())
}

/// Lines of a layout as `LineBox`es, with char (not byte) offsets.
/// How far a paragraph's first line hangs left of its text box (a
/// negative first-line indent), in points.
fn hang_pt(req: &ShapeRequest<'_>) -> f64 {
    (-req.first_line_indent_pt).max(0.0)
}

/// Where each of `line`'s glyph runs starts reading, by byte index: its
/// left edge, or its right one where it runs right to left. An inline object
/// is a run of its own, so this is its `index_to_x`, which counts the
/// paragraph's chars from the start at every call (#3655).
fn run_edges(line: &pango::LayoutLine) -> Vec<(i32, i32)> {
    let mut x = 0;
    let mut out: Vec<(i32, i32)> = line
        .runs()
        .iter()
        .map(|run| {
            let item = run.item();
            let width = run.glyph_string().width();
            let edge = if item.analysis().level() % 2 == 0 { x } else { x + width };
            x += width;
            (item.offset(), edge)
        })
        .collect();
    out.sort_unstable_by_key(|&(at, _)| at);
    out
}

/// The lines of `layout`, placed relative to the text box: `hang` is what
/// `layout` widened it by for a hanging first line (`hang_pt`), `scale`
/// how much its text is drawn stretched across (`super::text_scale`).
fn line_boxes(layout: &pango::Layout, hang: f64, scale: f64) -> Vec<LineBox> {
    let text = layout.text();
    // Lines come in order, so each count goes on from the last: counted from
    // the start each time, they cost the lines times the text (#3655).
    let mut counted = (0, 0);
    let mut char_at = |byte: i32| {
        let byte = (byte.max(0) as usize).min(text.len());
        if byte < counted.0 {
            counted = (0, 0);
        }
        counted = (byte, counted.1 + text[counted.0..byte].chars().count());
        counted.1
    };
    // Inline objects: (char index, byte index).
    let objects: Vec<(usize, i32)> = text
        .char_indices()
        .enumerate()
        .filter(|(_, (_, c))| *c == super::OBJECT)
        .map(|(ci, (bi, _))| (ci, bi as i32))
        .collect();
    let mut out = Vec::new();
    let mut iter = layout.iter();
    loop {
        let (_, logical) = iter.line_extents();
        let baseline = iter.baseline();
        if let Some(line) = iter.line_readonly() {
            let start = line.start_index();
            let (cs, ce) = (char_at(start), char_at(start + line.length()));
            let on = &objects[objects.partition_point(|&(ci, _)| ci < cs)..];
            let on = &on[..on.partition_point(|&(ci, _)| ci < ce)];
            let lefts = if on.is_empty() { Vec::new() } else { run_edges(&line) };
            out.push(LineBox {
                objects: on
                    .iter()
                    .map(|&(ci, bi)| {
                        let x = lefts.binary_search_by_key(&bi, |&(at, _)| at).map_or_else(|_| line.index_to_x(bi, false), |i| lefts[i].1);
                        (ci, to_pt(logical.x() + x) * scale - hang)
                    })
                    .collect(),
                start: cs,
                end: ce,
                x_pt: to_pt(logical.x()) * scale - hang,
                width_pt: to_pt(logical.width()) * scale,
                ascent_pt: to_pt(baseline - logical.y()),
                descent_pt: to_pt(logical.y() + logical.height() - baseline),
                text_pt: None,
            });
        }
        if !iter.next_line() {
            break;
        }
    }
    out
}

impl Shaper for PangoShaper {
    fn shape(&mut self, req: &ShapeRequest<'_>) -> Vec<LineBox> {
        let layout = self.layout(req);
        self.layouts.insert(request_key(req), layout.clone());
        let mut lines = line_boxes(&layout, hang_pt(req), super::text_scale(req.runs));
        // A line is as tall as the font's ascent, descent *and* line gap,
        // as LibreOffice and Word space lines (Liberation Serif 12pt:
        // 13.8pt); Pango's logical extents leave the gap out. The gap is
        // the text's own font's: a paragraph of 14pt Arial in a Calibri
        // document has Arial's (render-lab `real-salary-template`).
        if let Some(mut desc) = layout.font_description() {
            // A blank paragraph's is its empty run's, as its height is; one
            // holding only floating objects, the mark's its runs carry.
            let text = req.runs.iter().find(|r| !r.text.is_empty() && !super::is_object(r));
            let blank = || req.runs.iter().find(|r| !super::is_object(r));
            let floating = || req.runs.iter().find(|r| r.style.image_anchor.is_some());
            if let Some(run) = text.or_else(blank).or_else(floating) {
                if let Some(f) = &run.style.font_family {
                    desc.set_family(&with_fallback(f));
                }
                if let Some(hp) = run.style.font_size_hp {
                    desc.set_size(to_units(f64::from(hp) / 2.0));
                }
            }
            let objects = super::object_runs(req.runs);
            let picture = |ch| super::object_at(req.runs, &objects, ch).is_some_and(|r| r.style.image.is_some() && r.style.image_anchor.is_none());
            let m = self.context.metrics(Some(&desc), None);
            let gap = to_pt(m.height() - m.ascent() - m.descent()).max(0.0);
            for l in &mut lines {
                l.descent_pt += gap;
                // A line holding an inline picture: its text's own height,
                // which proportional spacing scales (`LineBox::text_height`).
                if l.objects.iter().any(|&(ch, _)| picture(ch)) {
                    l.text_pt = Some(to_pt(m.height()));
                }
            }
        }
        // Raised or lowered text (`position_hp`) grows its line by as much
        // as it moves (`shift_pt`), as LibreOffice draws it; Pango (since
        // 1.50) sizes a line by its fonts alone.
        let base = layout.font_description().unwrap_or_default();
        let mut at = 0;
        let shifts: Vec<(usize, usize, f64)> = req
            .runs
            .iter()
            .map(|r| {
                let n = r.text.chars().count();
                at += n;
                (at - n, at, self.shift_pt(&r.style, &base))
            })
            .filter(|&(_, _, pt)| pt != 0.0)
            .collect();
        for l in &mut lines {
            // In run order: only those on this line are read.
            let from = shifts.partition_point(|&(_, e, _)| e <= l.start);
            let on = shifts[from..].iter().take_while(|&&(s, _, _)| s < l.end.max(l.start + 1));
            let (up, down) = on.fold((0.0f64, 0.0f64), |(u, d), &(_, _, pt)| (u.max(pt), d.max(-pt)));
            l.ascent_pt += up;
            l.descent_pt += down;
            // Writer lays a line out in whole twips: its height is rounded
            // to the nearest 1/20pt (Inter 12pt: 290.4 twips drawn 14.5pt,
            // Carlito 11pt: 268.6 drawn 13.45pt). Unrounded, a page of
            // 12pt Inter ran 0.02pt a line long, and the audit-committee
            // minutes' 7.1 missed the foot of page 2 by 0.29pt.
            let height = l.ascent_pt + l.descent_pt;
            l.descent_pt += twips(height) - height;
        }
        lines
    }
}

/// A document laid out with Pango, ready to draw: the `RenderTree` plus
/// what drawing it needs. `draw_page` is the one routine that paints a
/// page, onto any Cairo context — a widget snapshot, a print context or a
/// PDF surface. The context's user space must be the page in points (scale
/// it for zoom before calling).
pub struct Typeset {
    doc: Document,
    /// Each paragraph's list number (`lists::ordinals`), as the engine
    /// shaped it.
    ordinals: Vec<u32>,
    opts: LayoutOptions,
    tree: RenderTree,
    shaper: PangoShaper,
    /// Shaped paragraphs kept for the next `update`.
    shapes: ShapeCache,
    /// Layouts made for drawing that the shaper did not keep (a paragraph's
    /// lines came from the shape cache), by request key.
    cache: RefCell<HashMap<u64, pango::Layout>>,
    /// Decoded pictures by path. `update` keeps only the ones the new
    /// layout still shows, so the cache is bounded by the document rather
    /// than by the session (#1992).
    images: RefCell<HashMap<String, CachedImage>>,
    loader: Box<ImageLoader>,
    /// The `LiveModel` revision this was laid out from (0 = unpinned, as in
    /// tests that build documents by hand). Print, thumbnails, PDF and
    /// headless export carry the revision they drew.
    revision: u64,
}

/// A decoded picture and the file it was decoded from, as it was then: a
/// file replaced or repaired at the same path is decoded again.
struct CachedImage {
    stamp: Option<FileStamp>,
    surface: Option<cairo::ImageSurface>,
}

/// A file's length and modification time: what tells a cached picture
/// it is out of date.
type FileStamp = (u64, Option<std::time::SystemTime>);

fn file_stamp(path: &str) -> Option<FileStamp> {
    std::fs::metadata(path).ok().map(|m| (m.len(), m.modified().ok()))
}

/// Decodes the image at a path for drawing.
type ImageLoader = dyn Fn(&str) -> Option<cairo::ImageSurface>;

/// A place in the document's text: paragraph index and char offset in its
/// layout text (`layout::layout_text`: an image is one char).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextPos {
    pub para: usize,
    pub offset: usize,
}

/// A piece of a selection: (page, x, top, width, height) in points.
pub type SelectionRect = (usize, f64, f64, f64, f64);

/// A comment's margin mark: width and height in points.
pub const COMMENT_MARK_PT: (f64, f64) = (12.0, 10.0);

/// An open comment thread on the pages, as a view shows it (print and PDF
/// do not, as LibreOffice's do not): the rectangles its text covers, and
/// a spot in the right margin beside its first line.
#[derive(Clone, Debug, PartialEq)]
pub struct CommentMark {
    pub id: u32,
    pub author: String,
    /// Comments in the thread, the first included.
    pub count: usize,
    /// Where its text starts.
    pub from: TextPos,
    pub rects: Vec<SelectionRect>,
    pub page: usize,
    /// The margin spot's left and top, in points on `page`.
    pub x_pt: f64,
    pub y_pt: f64,
}

/// A caret's box, in points on page `page`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Caret {
    pub page: usize,
    pub x_pt: f64,
    pub top_pt: f64,
    pub height_pt: f64,
}

/// One body line on a page, as hit-testing needs it.
struct LineRef {
    para: usize,
    line: usize,
    box_x: f64,
    box_w: f64,
    x: f64,
    top: f64,
    baseline: f64,
    height: f64,
    start: usize,
    end: usize,
}

/// The path of a bullet at `x` on `baseline` for text of `size` points:
/// a disc 0.31 em across, its centre 0.28 em above the baseline. A path of
/// its own: after text, the current point is where that text was drawn
/// from, and an arc from there is joined to it by a line.
fn bullet_path(cr: &cairo::Context, x: f64, baseline: f64, size: f64) {
    let r = size * 0.155;
    cr.new_path();
    cr.arc(x + r, baseline - size * 0.28, r, 0.0, std::f64::consts::TAU);
}

/// How far a double border's inner hairline sits from its outer one: one
/// full edge width toward the box's centre.
fn edge_offset((x0, y0): (f64, f64), (x1, y1): (f64, f64), bounds: (f64, f64, f64, f64), by: f64) -> (f64, f64) {
    let (left, top, right, bottom) = bounds;
    let (dx, dy) = ((left + right) / 2.0 - (x0 + x1) / 2.0, (top + bottom) / 2.0 - (y0 + y1) / 2.0);
    let len = (dx * dx + dy * dy).sqrt().max(1e-6);
    (dx / len * by, dy / len * by)
}

/// Fill a tab's gap `from..to` with leader glyph `glyph` (`w` points
/// wide) as Writer does (`SwTabPortion::Paint`): as many whole glyphs as
/// fit, packed at their own advance from the tab's start, the remainder
/// left before the text.
fn fill_leader(cr: &cairo::Context, glyph: &pango::LayoutLine, from: f64, to: f64, w: f64, baseline_pt: f64) {
    let n = ((to - from) / w + 1e-6).floor().max(0.0) as usize;
    for k in 0..n {
        cr.move_to(from + k as f64 * w, baseline_pt);
        pangocairo::functions::show_layout_line(cr, glyph);
    }
}

/// Marks a run underlined. Pango's own underline sits where the font's
/// underline position says, which is closer to the letters and thinner
/// than Writer's; `show_line` and `show_layout` draw it Writer's way
/// instead, from this marker in the run's attributes.
fn underline_marker() -> pango::Attribute {
    pango::AttrColor::new_underline_color(0, 0, 0).into()
}

/// Where Writer draws a single underline, from the run font's ascent and
/// descent in points: (centre below the baseline, thickness), in points.
/// VCL works in tenths of a point here (`ImplFontMetricData::
/// ImplInitTextLineSize`), so this does too, with its integer division.
fn writer_underline(ascent_pt: f64, descent_pt: f64) -> (f64, f64) {
    let a = (ascent_pt * 10.0).round() as i64;
    let mut d = (descent_pt * 10.0).round() as i64;
    if d <= 0 {
        d = (a / 10).max(1);
    }
    let dl = if 3 * d > a { a / 3 } else { d };
    let t = ((dl * 25 + 50) / 100).max(1);
    let c = d / 2 + 1;
    (c as f64 / 10.0, t as f64 / 10.0)
}

/// Draw `line` at the current point (its baseline origin), as
/// `pangocairo::functions::show_layout_line` does, then its underlines.
fn show_line(cr: &cairo::Context, line: &pango::LayoutLine) {
    let origin = cr.current_point().unwrap_or((0.0, 0.0));
    pangocairo::functions::show_layout_line(cr, line);
    draw_underlines(cr, line, origin.0, origin.1);
}

/// Draw `layout` at the current point (its top left), as
/// `pangocairo::functions::show_layout` does, then its underlines.
fn show_layout(cr: &cairo::Context, layout: &pango::Layout) {
    let (x0, y0) = cr.current_point().unwrap_or((0.0, 0.0));
    pangocairo::functions::show_layout(cr, layout);
    let mut it = layout.iter();
    loop {
        if let Some(line) = it.line_readonly() {
            let x = to_pt(it.line_extents().1.x());
            let baseline = to_pt(it.baseline());
            draw_underlines(cr, &line, x0 + x, y0 + baseline);
        }
        if !it.next_line() {
            break;
        }
    }
}

/// Fill each marked run's underline under `line`, whose baseline starts
/// at (`x`, `baseline`): centred `writer_underline` below the run's
/// (risen) baseline, in the run's colour, else the current source.
fn draw_underlines(cr: &cairo::Context, line: &pango::LayoutLine, x: f64, baseline: f64) {
    let mut run_x = x;
    for run in line.runs() {
        let width = to_pt(run.glyph_string().width());
        let item = run.item();
        let attrs = item.analysis().extra_attrs();
        if attrs.iter().any(|a| a.type_() == pango::AttrType::UnderlineColor) {
            let metrics = item.analysis().font().metrics(None);
            let (centre, thickness) = writer_underline(to_pt(metrics.ascent()), to_pt(metrics.descent()));
            let rise = attrs
                .iter()
                .filter_map(|a| a.downcast_ref::<pango::AttrInt>().filter(|i| i.type_() == pango::AttrType::Rise))
                .map(|i| to_pt(i.value()))
                .sum::<f64>();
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
            let (top, height) = snap_rule(cr, baseline - rise + centre - thickness / 2.0, thickness);
            cr.rectangle(run_x, top, width, height);
            let _ = cr.fill();
            let _ = cr.restore();
        }
        run_x += width;
    }
}

/// A horizontal rule `thickness` tall at `top`, put on whole device pixels
/// when drawn to pixels: (top, height) in user space. Writer snaps its
/// underlines so, and a thin rule left between two pixel rows is drawn as
/// two half-strength ones, much paler than its colour (the links in
/// sma-positive-result-call-checklist read as light blue). The page view
/// draws into the recording surface of a GTK Cairo node, in logical
/// pixels, replayed onto pixels later; that counts as pixels too. PDF,
/// print and other vector targets keep the exact position.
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

/// The built-in image loader: PNG through Cairo.
fn load_png(path: &str) -> Option<cairo::ImageSurface> {
    let mut f = std::fs::File::open(path).ok()?;
    cairo::ImageSurface::create_from_png(&mut f).ok()
}

impl Typeset {
    /// Lay `doc` out into pages.
    pub fn new(doc: Document, opts: LayoutOptions) -> Self {
        let mut shaper = PangoShaper::new();
        let mut shapes = ShapeCache::default();
        let opts = opts.for_document(&doc);
        let tree = super::relayout(&doc, &opts, &mut shaper, &mut shapes);
        shapes.prune();
        let ordinals = crate::lists::ordinals(doc.paragraphs.iter().map(|p| &p.style));
        Self {
            doc,
            ordinals,
            opts,
            tree,
            shaper,
            shapes,
            cache: RefCell::new(HashMap::new()),
            images: RefCell::new(HashMap::new()),
            loader: Box::new(load_png),
            revision: 0,
        }
    }

    pub fn tree(&self) -> &RenderTree {
        &self.tree
    }

    /// Where each page starts, as a character offset in the document's
    /// text (`RenderTree::page_breaks`).
    pub fn page_breaks(&self) -> Vec<usize> {
        self.tree.page_breaks(&self.doc)
    }

    /// Lay out `doc` in place of the current document, re-shaping only the
    /// paragraphs that changed (ADR 0010 stage 3c). Returns how many were
    /// shaped. The revision is unpinned (0) until the caller pins the new
    /// document's with `set_revision`: an updated tree must never claim the
    /// old revision.
    pub fn update(&mut self, doc: Document, opts: LayoutOptions) -> usize {
        self.opts = opts.for_document(&doc);
        self.tree = super::relayout(&doc, &self.opts, &mut self.shaper, &mut self.shapes);
        self.ordinals = crate::lists::ordinals(doc.paragraphs.iter().map(|p| &p.style));
        self.doc = doc;
        self.revision = 0;
        let shaped = self.shapes.misses;
        self.shapes.prune();
        let keep: std::collections::HashSet<u64> = self.shapes.keys().copied().collect();
        self.shaper.layouts.retain(|k, _| keep.contains(k));
        self.cache.borrow_mut().clear();
        // Pictures the document no longer shows go; the rest stay decoded.
        let shown: std::collections::HashSet<&str> = self
            .tree
            .pages
            .iter()
            .flat_map(|p| &p.items)
            .filter_map(|i| match i {
                Item::Image { src, .. } => Some(src.as_str()),
                _ => None,
            })
            .collect();
        self.images.borrow_mut().retain(|src, _| shown.contains(src.as_str()));
        shaped
    }

    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// Pin the `LiveModel` revision this layout was drawn from (LET-004).
    pub fn set_revision(&mut self, revision: u64) {
        self.revision = revision;
    }

    /// The pinned revision (0 = unpinned).
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Families the document asks for that Pango has no face for, one
    /// sorted list per page (LET-004): Pango substitutes silently, so the
    /// export names the substituting family per page in the log instead of
    /// failing — a test fails only where its fixture requires the missing
    /// face.
    pub fn missing_fonts_by_page(&self) -> Vec<Vec<String>> {
        // Pango's CSS generics always resolve through fontconfig; only a
        // named family with no installed face substitutes silently.
        const GENERIC: [&str; 3] = ["sans", "serif", "monospace"];
        let installed = self.shaper.family_names();
        let mut out: Vec<Vec<String>> = Vec::with_capacity(self.tree.pages.len());
        for page in &self.tree.pages {
            let mut fams: HashSet<String> = HashSet::new();
            let mut add = |p: &Paragraph| {
                fams.insert(self.opts.font_family.clone());
                if p.style.code_block.is_some() {
                    fams.insert("Liberation Mono".to_string());
                }
                if let Some(level) = p.style.heading {
                    if let Some(f) = self.opts.heading_style(level).and_then(|h| h.font_family.clone()) {
                        fams.insert(f);
                    }
                }
                fams.extend(p.runs.iter().filter_map(|r| r.style.font_family.clone()));
            };
            for item in &page.items {
                match item {
                    Item::Line { source: Source::Paragraph(p) | Source::Repeat(p), .. }
                    | Item::Marker { para: p, .. }
                    | Item::Chip { para: p, .. }
                    | Item::NoteRef { para: p, .. } => {
                        if let Some(p) = self.doc.paragraphs.get(*p) {
                            add(p);
                        }
                    }
                    Item::Line { source: Source::Footnote(n), .. } => {
                        add(&super::note_paragraph(&self.doc, *n, &self.opts));
                    }
                    // Headers, footers, rules, images and cell boxes draw in
                    // the base family or no text at all: the base is pinned
                    // below.
                    _ => {}
                }
            }
            // The base family underlies every page (headers, footers, the
            // footnote area): report it missing wherever it is asked for.
            fams.insert(self.opts.font_family.clone());
            let mut missing: Vec<String> = fams
                .into_iter()
                .filter(|f| {
                    let lower = f.to_lowercase();
                    !GENERIC.contains(&lower.as_str()) && !installed.contains(&lower)
                })
                .collect();
            missing.sort();
            out.push(missing);
        }
        out
    }

    /// Decode images with `loader` (path to a Cairo surface) rather than
    /// the built-in PNG-only one. The app passes one backed by GdkTexture,
    /// which reads every format it can show.
    pub fn set_image_loader(&mut self, loader: impl Fn(&str) -> Option<cairo::ImageSurface> + 'static) {
        self.loader = Box::new(loader);
    }

    /// A smart chip: a rounded pill in the chip's colour with its label,
    /// shaped as `PangoShaper::layout` measured it.
    fn draw_chip(&self, cr: &cairo::Context, para: usize, ch: usize, x: f64, baseline: f64) {
        let Some(p) = self.doc.paragraphs.get(para) else { return };
        let Some(run) = super::run_at(&p.runs, ch) else { return };
        let Some(chip) = &run.style.chip else { return };
        // The paragraph's own font, as the shaper used it.
        let req = paragraph_request(p, 1000.0, &self.opts);
        let base = self.shaper.layout(&ShapeRequest { runs: &[], ..req });
        let font = base.font_description().unwrap_or_default();
        let size = run.style.font_size_hp.map_or(to_pt(font.size()), |hp| f64::from(hp) / 2.0);
        let label = self.shaper.label(&run.text, &font, size * CHIP_TEXT_SCALE);
        let (_, logical) = label.extents();
        let (w, h) = (to_pt(logical.width()) + 2.0 * super::CHIP_PAD_PT, to_pt(logical.height()));
        let (left, top) = (x + super::CHIP_GAP_PT, baseline - to_pt(label.baseline()));
        // Google's chip colours, light enough to print.
        let (fill, ink) = match chip.kind {
            crate::chips::ChipKind::Date => ((0.91, 0.94, 0.99), (0.10, 0.34, 0.71)),
            crate::chips::ChipKind::Person => ((0.93, 0.93, 0.93), (0.13, 0.13, 0.13)),
            crate::chips::ChipKind::Link => ((0.90, 0.96, 0.92), (0.09, 0.42, 0.22)),
        };
        let r = h / 2.0;
        let _ = cr.save();
        cr.new_sub_path();
        cr.arc(left + r, top + r, r, std::f64::consts::FRAC_PI_2, 3.0 * std::f64::consts::FRAC_PI_2);
        cr.arc(left + w - r, top + r, r, -std::f64::consts::FRAC_PI_2, std::f64::consts::FRAC_PI_2);
        cr.close_path();
        cr.set_source_rgb(fill.0, fill.1, fill.2);
        let _ = cr.fill();
        cr.set_source_rgb(ink.0, ink.1, ink.2);
        cr.move_to(left + super::CHIP_PAD_PT, top);
        show_layout(cr, &label);
        let _ = cr.restore();
    }

    /// A footnote reference: the note's number, superscript, as the shaper
    /// measured it.
    fn draw_note_ref(&self, cr: &cairo::Context, para: usize, ch: usize, x: f64, baseline: f64) {
        let Some(p) = self.doc.paragraphs.get(para) else { return };
        let Some(run) = super::run_at(&p.runs, ch) else { return };
        let Some(n) = run.style.footnote else { return };
        let req = paragraph_request(p, 1000.0, &self.opts);
        let base = self.shaper.layout(&ShapeRequest { runs: &[], ..req });
        let font = base.font_description().unwrap_or_default();
        let size = run.style.font_size_hp.map_or(to_pt(font.size()), |hp| f64::from(hp) / 2.0);
        let label = self.shaper.label(&(n + 1).to_string(), &font, size * super::NOTE_REF_SCALE);
        let _ = cr.save();
        cr.move_to(x, baseline - size * super::NOTE_REF_RISE - to_pt(label.baseline()));
        show_layout(cr, &label);
        let _ = cr.restore();
    }

    /// The decoded picture at `src`, from the cache while its file is
    /// unchanged. A failure is kept only while the file it failed on is
    /// there unchanged, so a picture that was missing, or is fixed in
    /// place, shows on the next draw (#1992).
    fn image(&self, src: &str) -> Option<cairo::ImageSurface> {
        // A Markdown image can name a device, and a loader that reads its
        // file whole (GTK's does) would never finish reading /dev/zero.
        if crate::picture_source::is_not_a_file(src) {
            return None;
        }
        let stamp = file_stamp(src);
        let mut images = self.images.borrow_mut();
        if let Some(hit) = images.get(src) {
            if hit.stamp == stamp && (hit.surface.is_some() || stamp.is_some()) {
                return hit.surface.clone();
            }
        }
        let surface = (self.loader)(src);
        if surface.is_some() || stamp.is_some() {
            images.insert(src.to_string(), CachedImage { stamp, surface: surface.clone() });
        } else {
            images.remove(src);
        }
        surface
    }

    fn draw_image(&self, cr: &cairo::Context, src: &str, x: f64, y: f64, w: f64, h: f64) {
        let surface = self.image(src);
        let _ = cr.save();
        match surface {
            Some(img) if img.width() > 0 && img.height() > 0 => {
                cr.rectangle(x, y, w, h);
                cr.clip();
                cr.translate(x, y);
                cr.scale(w / f64::from(img.width()), h / f64::from(img.height()));
                let _ = cr.set_source_surface(&img, 0.0, 0.0);
                let _ = cr.paint();
            }
            // Unreadable: a light frame where it would be, not nothing.
            _ => {
                cr.set_source_rgb(0.8, 0.8, 0.8);
                cr.set_line_width(0.5);
                cr.rectangle(x, y, w, h);
                let _ = cr.stroke();
            }
        }
        let _ = cr.restore();
    }

    /// How much paragraph `para`'s text is drawn stretched across.
    fn text_scale(&self, para: usize) -> f64 {
        self.doc.paragraphs.get(para).map_or(1.0, |p| super::text_scale(&p.runs))
    }

    /// A list label's width, as the engine measured it with `shape`.
    fn label_width(&self, label: &ShapeRequest<'_>) -> f64 {
        let shaped = self.shaper.layouts.get(&request_key(label)).cloned();
        let layout = shaped.unwrap_or_else(|| self.shaper.layout(label));
        line_boxes(&layout, 0.0, super::text_scale(label.runs)).first().map_or(0.0, |l| l.width_pt)
    }

    fn paragraph_layout(&self, para: usize, box_w: f64) -> Option<pango::Layout> {
        let p = self.doc.paragraphs.get(para)?;
        // The item's own number, as the engine shaped it: a wide label
        // moves the first line.
        let ordinal = self.ordinals.get(para).copied().unwrap_or(1);
        let req = super::paragraph_request_at(p, box_w, &self.opts, ordinal, &mut |label| self.label_width(label));
        let key = request_key(&req);
        if let Some(l) = self.shaper.layouts.get(&key) {
            return Some(l.clone());
        }
        let mut cache = self.cache.borrow_mut();
        Some(cache.entry(key).or_insert_with(|| self.shaper.layout(&req)).clone())
    }

    /// Write every page to a PDF at `path`, one PDF page per laid-out page
    /// at its own size, drawn by `draw_page` — the same routine the page
    /// view and printing use, so the PDF is the Print Layout.
    pub fn write_pdf(&self, path: impl AsRef<std::path::Path>) -> Result<(), String> {
        let first = self.tree.pages.first().ok_or("no pages to write")?;
        // Missing fonts substitute silently in Pango: name the substituting
        // family per page, so an export that fell back is explicit (LET-004).
        for (index, missing) in self.missing_fonts_by_page().iter().enumerate() {
            for family in missing {
                eprintln!("letters: PDF export substitutes for missing font family '{family}' on page {}", index + 1);
            }
        }
        let surface = cairo::PdfSurface::new(first.width_pt, first.height_pt, path.as_ref())
            .map_err(|e| format!("cannot create {}: {e}", path.as_ref().display()))?;
        // PDF 1.4: readable everywhere, and no compressed object streams, so
        // the page tree is plain text a test can count.
        surface.restrict(cairo::PdfVersion::_1_4).map_err(|e| e.to_string())?;
        let cr = cairo::Context::new(&surface).map_err(|e| e.to_string())?;
        for (index, page) in self.tree.pages.iter().enumerate() {
            // A section of another size (landscape) gets its own page size.
            surface.set_size(page.width_pt, page.height_pt).map_err(|e| e.to_string())?;
            self.draw_page(&cr, index);
            cr.show_page().map_err(|e| e.to_string())?;
        }
        drop(cr);
        surface.finish();
        match surface.status() {
            Ok(()) => Ok(()),
            Err(e) => Err(format!("cannot write {}: {e}", path.as_ref().display())),
        }
    }

    /// The body line items of `page`: (paragraph, line, box width, line x,
    /// top, height, char range).
    fn body_lines(&self, page: usize) -> Vec<LineRef> {
        let Some(page) = self.tree.pages.get(page) else { return Vec::new() };
        page.items
            .iter()
            .filter_map(|i| match i {
                Item::Line { source: Source::Paragraph(p), line, box_x_pt, box_width_pt, x_pt, top_pt, baseline_pt, height_pt, start, end, .. } => {
                    Some(LineRef {
                        para: *p,
                        line: *line,
                        box_x: *box_x_pt,
                        box_w: *box_width_pt,
                        x: *x_pt,
                        top: *top_pt,
                        baseline: *baseline_pt,
                        height: *height_pt,
                        start: *start,
                        end: *end,
                    })
                }
                _ => None,
            })
            .collect()
    }

    /// The text position nearest to (`x_pt`, `y_pt`) on page `page`, in
    /// points from the page's corner: the line under the point (or the
    /// nearest one), then the character boundary nearest to it on that line.
    pub fn hit_test(&self, page: usize, x_pt: f64, y_pt: f64) -> Option<TextPos> {
        let lines = self.body_lines(page);
        // Distance from the point to a line's box, vertical first: a click
        // beside a table cell belongs to that cell's row, then its column.
        let distance = |l: &LineRef| {
            let dy = if y_pt < l.top { l.top - y_pt } else if y_pt > l.top + l.height { y_pt - l.top - l.height } else { 0.0 };
            let dx = if x_pt < l.box_x { l.box_x - x_pt } else if x_pt > l.box_x + l.box_w { x_pt - l.box_x - l.box_w } else { 0.0 };
            (dy, dx)
        };
        let best = lines.iter().min_by(|a, b| distance(a).partial_cmp(&distance(b)).unwrap_or(std::cmp::Ordering::Equal))?;
        let layout = self.paragraph_layout(best.para, best.box_w)?;
        let line = layout.line_readonly(best.line as i32)?;
        let hit = line.x_to_index(to_units((x_pt - best.x) / self.text_scale(best.para)));
        let text = layout.text();
        let byte = (hit.index().max(0) as usize).min(text.len());
        let mut offset = text[..byte].chars().count() + hit.trailing().max(0) as usize;
        // The end of a wrapped line is the start of the next one; keep the
        // caret on the line that was clicked (before its trailing space).
        let para_len = text.chars().count();
        if offset >= best.end && best.end < para_len && best.end > best.start {
            offset = best.end - 1;
        }
        Some(TextPos { para: best.para, offset: offset.min(para_len) })
    }

    /// Where the caret for `pos` is drawn: page, x, line top and height in
    /// points. The caret at a wrap point is on the later line.
    pub fn caret(&self, pos: TextPos) -> Option<Caret> {
        for (index, _) in self.tree.pages.iter().enumerate() {
            let lines = self.body_lines(index);
            let para_lines: Vec<&LineRef> = lines.iter().filter(|l| l.para == pos.para).collect();
            let Some(line) = para_lines
                .iter()
                .find(|l| pos.offset >= l.start && (pos.offset < l.end || l.start == l.end))
                .or_else(|| para_lines.iter().rev().find(|l| pos.offset == l.end))
            else {
                continue;
            };
            let layout = self.paragraph_layout(line.para, line.box_w)?;
            let pl = layout.line_readonly(line.line as i32)?;
            let text = layout.text();
            let byte = text.char_indices().nth(pos.offset).map_or(text.len(), |(b, _)| b);
            let x = to_pt(pl.index_to_x(byte as i32, false)) * self.text_scale(line.para);
            return Some(Caret { page: index, x_pt: line.x + x, top_pt: line.top, height_pt: line.height });
        }
        None
    }

    /// Rectangles covering the text from `from` to `to` (in document order),
    /// one per line piece: (page, x, top, width, height) in points.
    pub fn selection_rects(&self, from: TextPos, to: TextPos) -> Vec<SelectionRect> {
        self.line_pieces(from, to, true)
            .into_iter()
            .map(|(page, l, x, w)| (page, x, l.top, w, l.height))
            .collect()
    }

    /// Where a misspelling's wavy underline goes under the text from
    /// `from` to `to`: (page, x, baseline, width) in points, one for each
    /// line the text is on. The underline hangs below the baseline, as
    /// GtkTextView's error underline does; it is not document content, so
    /// the page view draws it and print and PDF do not.
    pub fn error_underlines(&self, from: TextPos, to: TextPos) -> Vec<(usize, f64, f64, f64)> {
        self.line_pieces(from, to, false)
            .into_iter()
            .filter(|(_, _, _, w)| *w > 0.0)
            .map(|(page, l, x, w)| (page, x, l.baseline, w))
            .collect()
    }

    /// Each laid-out line's piece of the text from `from` to `to`: its
    /// page, its line, and the piece's x and width in points. With
    /// `newlines`, a piece running past its paragraph's end includes the
    /// newline, a space's width, as a selection shows it.
    fn line_pieces(&self, from: TextPos, to: TextPos, newlines: bool) -> Vec<(usize, LineRef, f64, f64)> {
        let (a, b) = if (to.para, to.offset) < (from.para, from.offset) { (to, from) } else { (from, to) };
        let mut out = Vec::new();
        for index in 0..self.tree.pages.len() {
            for l in self.body_lines(index) {
                if l.para < a.para || l.para > b.para {
                    continue;
                }
                let s = if l.para == a.para { a.offset.max(l.start) } else { l.start };
                let e = if l.para == b.para { b.offset.min(l.end) } else { l.end };
                let whole_rest = newlines && l.para < b.para && l.end >= self.layout_len(l.para);
                if s > e || (s == e && !whole_rest) {
                    continue;
                }
                let Some(layout) = self.paragraph_layout(l.para, l.box_w) else { continue };
                let Some(pl) = layout.line_readonly(l.line as i32) else { continue };
                let text = layout.text();
                let byte = |c: usize| text.char_indices().nth(c).map_or(text.len(), |(b, _)| b) as i32;
                let scale = self.text_scale(l.para);
                let x0 = to_pt(pl.index_to_x(byte(s), false)) * scale;
                let mut x1 = to_pt(pl.index_to_x(byte(e), false)) * scale;
                // A selection running past the paragraph end shows its
                // newline as a space's width.
                if whole_rest {
                    x1 += 4.0;
                }
                let x = l.x + x0.min(x1);
                let w = (x1 - x0).abs();
                out.push((index, l, x, w));
            }
        }
        out
    }

    /// The page (from 0) each paragraph starts on: a table of contents'
    /// page numbers (`crate::toc::settle`). None for one with no line.
    pub fn paragraph_pages(&self) -> Vec<Option<usize>> {
        let mut out = vec![None; self.doc.paragraphs.len()];
        for (i, page) in self.tree.pages.iter().enumerate() {
            for item in &page.items {
                if let Item::Line { source: Source::Paragraph(p), .. } = item {
                    if let Some(slot) = out.get_mut(*p).filter(|s| s.is_none()) {
                        *slot = Some(i);
                    }
                }
            }
        }
        out
    }

    /// The open (unresolved) comment threads with text, in document order
    /// (`crate::comments`). Spots on one line sit side by side.
    pub fn comment_marks(&self) -> Vec<CommentMark> {
        let mut out: Vec<CommentMark> = Vec::new();
        let pos = |at: usize| crate::edit::locate(&self.doc, at).map(|(para, offset)| TextPos { para, offset });
        for t in crate::comments::threads(&self.doc) {
            let Some(a) = t.anchor.filter(|_| !t.comment.resolved) else { continue };
            let (Some(from), Some(to)) = (pos(a.start), pos(a.end)) else { continue };
            let rects = self.selection_rects(from, to);
            let Some(&(page, _, top, _, _)) = rects.first() else { continue };
            let Some(p) = self.tree.pages.get(page) else { continue };
            let mut x = (p.width_pt - p.geometry.margin_right_pt + 8.0).min(p.width_pt - 20.0);
            // Beside the spots already on this line.
            x += 16.0 * out.iter().filter(|m| m.page == page && (m.y_pt - top).abs() < 1.0).count() as f64;
            out.push(CommentMark { id: t.comment.id, author: t.comment.author, count: 1 + t.replies.len(), from, rects, page, x_pt: x, y_pt: top });
        }
        out
    }

    /// A table of contents entry's dot leader: dots across its tab's gap on
    /// `line`, from the page number back, a dot and a half apart.
    fn draw_leader(&self, cr: &cairo::Context, para: usize, layout: &pango::Layout, line: &pango::LayoutLine, x_pt: f64, baseline_pt: f64) {
        let text = layout.text();
        let Some(tab) = text.find('\t') else { return };
        let start = line.start_index().max(0) as usize;
        if tab < start || tab >= start + line.length().max(0) as usize {
            return;
        }
        let from = x_pt + to_pt(line.index_to_x(tab as i32, false));
        let to = x_pt + to_pt(line.index_to_x(tab as i32, true));
        let Some(p) = self.doc.paragraphs.get(para) else { return };
        let dot_runs = [crate::model::Run::plain(".")];
        let mut req = paragraph_request(p, 1000.0, &self.opts);
        req.runs = &dot_runs;
        req.right_tab = false;
        let dot = self.shaper.layout(&req);
        let Some(dot_line) = dot.line_readonly(0) else { return };
        let w = to_pt(dot_line.index_to_x(1, false)).max(1.0);
        fill_leader(cr, &dot_line, from, to, w, baseline_pt);
    }

    /// A tab stop's leader across its tab's gap on `line`: the stop's
    /// leader glyph (dot, hyphen, underscore, middle dot) tiled from the
    /// tab to the text, as Writer draws it. Each line's tabs consume the
    /// paragraph's stops from the first, as Word numbers them.
    fn draw_tab_leaders(&self, cr: &cairo::Context, para: usize, layout: &pango::Layout, line: &pango::LayoutLine, x_pt: f64, baseline_pt: f64) {
        let Some(p) = self.doc.paragraphs.get(para) else { return };
        if p.style.toc.is_some() {
            return;
        }
        let text = layout.text();
        let start = line.start_index().max(0) as usize;
        let end = start + line.length().max(0) as usize;
        let mut stop_idx = 0usize;
        let mut at = start;
        while let Some(rel) = text.get(at..end).and_then(|t| t.find('\t')) {
            let tab = at + rel;
            let glyph = match p.style.tab_stops_pt.get(stop_idx).map(|s| s.leader) {
                Some(crate::model::TabLeader::Dot) => ".",
                Some(crate::model::TabLeader::Hyphen) => "-",
                Some(crate::model::TabLeader::Underscore) => "_",
                Some(crate::model::TabLeader::MiddleDot) => "·",
                _ => {
                    stop_idx += 1;
                    at = tab + 1;
                    continue;
                }
            };
            stop_idx += 1;
            let from = x_pt + to_pt(line.index_to_x(tab as i32, false));
            let to = x_pt + to_pt(line.index_to_x(tab as i32, true));
            let glyph_runs = [crate::model::Run::plain(glyph)];
            let mut req = paragraph_request(p, 1000.0, &self.opts);
            req.runs = &glyph_runs;
            req.right_tab = false;
            let glyph_layout = self.shaper.layout(&req);
            let Some(glyph_line) = glyph_layout.line_readonly(0) else { at = tab + 1; continue };
            let w = to_pt(glyph_line.index_to_x(glyph.len() as i32, false)).max(1.0);
            fill_leader(cr, &glyph_line, from, to, w, baseline_pt);
            at = tab + 1;
        }
    }

    /// A paragraph's shading and borders: the fill, then each set edge
    /// as its own segment, so a box split across pages opens where the
    /// paragraph continues. Under the text, like a table cell's fill.
    fn draw_para_box(
        &self,
        cr: &cairo::Context,
        rect: (f64, f64, f64, f64),
        fill: Option<&str>,
        borders: &crate::model::ParaBorders,
        top_edge: bool,
        bottom_edge: bool,
    ) {
        let (x, mut y, w, mut h) = rect;
        use crate::model::BorderStyle;
        // Where the box goes on into the next paragraph's, both end on the
        // same whole pixel: two half-covered rows showed the paper as a
        // hairline across the joined box.
        let whole = |v: f64| {
            let (_, dy) = cr.user_to_device(0.0, v);
            cr.device_to_user(0.0, dy.round()).map_or(v, |(_, y)| y)
        };
        let (top, bottom) = (if top_edge { y } else { whole(y) }, if bottom_edge { y + h } else { whole(y + h) });
        (y, h) = (top, bottom - top);
        if let Some((r, g, b)) = fill.and_then(parse_hex) {
            let _ = cr.save();
            cr.set_source_rgb(f64::from(r) / 65535.0, f64::from(g) / 65535.0, f64::from(b) / 65535.0);
            cr.rectangle(x, y, w, h);
            let _ = cr.fill();
            let _ = cr.restore();
        }
        // Each border lies inside the box, its outer edge on the box's.
        let half = |e: &Option<crate::model::ParaBorder>| e.as_ref().map_or(0.0, |e| e.width_pt.clamp(0.25, 12.0) / 2.0);
        let (t, b, l, r) = (half(&borders.top), half(&borders.bottom), half(&borders.left), half(&borders.right));
        for (edge, (x0, y0), (x1, y1)) in [
            (borders.top.clone().filter(|_| top_edge), (x, y + t), (x + w, y + t)),
            (borders.bottom.clone().filter(|_| bottom_edge), (x, y + h - b), (x + w, y + h - b)),
            (borders.left.clone(), (x + l, y), (x + l, y + h)),
            (borders.right.clone(), (x + w - r, y), (x + w - r, y + h)),
        ] {
            let Some(edge) = edge else { continue };
            let Some((r, g, b)) = parse_hex(&edge.color) else { continue };
            let lw = edge.width_pt.clamp(0.25, 12.0);
            let _ = cr.save();
            cr.set_source_rgb(f64::from(r) / 65535.0, f64::from(g) / 65535.0, f64::from(b) / 65535.0);
            match edge.style {
                // An invisible edge only keeps its gap.
                BorderStyle::None => {}
                BorderStyle::Single => {
                    cr.set_line_width(lw);
                    cr.move_to(x0, y0);
                    cr.line_to(x1, y1);
                    let _ = cr.stroke();
                }
                BorderStyle::Dashed => {
                    cr.set_line_width(lw);
                    cr.set_dash(&[3.0 * lw, 2.0 * lw], 0.0);
                    cr.move_to(x0, y0);
                    cr.line_to(x1, y1);
                    let _ = cr.stroke();
                }
                BorderStyle::Dotted => {
                    cr.set_line_width(lw);
                    cr.set_line_cap(cairo::LineCap::Round);
                    cr.set_dash(&[0.1, 1.5 * lw], 0.0);
                    cr.move_to(x0, y0);
                    cr.line_to(x1, y1);
                    let _ = cr.stroke();
                }
                BorderStyle::Double => {
                    // Two hairlines a full width apart, centred on the
                    // edge: the outer where Word puts it, the inner
                    // inside the box.
                    let inner = lw / 3.0;
                    cr.set_line_width(inner.max(0.25));
                    let (dx, dy) = edge_offset((x0, y0), (x1, y1), (x, y, x + w, y + h), lw);
                    cr.move_to(x0, y0);
                    cr.line_to(x1, y1);
                    let _ = cr.stroke();
                    cr.move_to(x0 + dx, y0 + dy);
                    cr.line_to(x1 + dx, y1 + dy);
                    let _ = cr.stroke();
                }
            }
            let _ = cr.restore();
        }
    }

    /// Length of paragraph `para`'s layout text, in chars.
    pub fn layout_len(&self, para: usize) -> usize {
        self.doc.paragraphs.get(para).map_or(0, |p| super::layout_text(&p.runs).chars().count())
    }

    /// Draw page `index`'s content (not the paper itself). An index out of
    /// range draws nothing.
    #[expect(clippy::too_many_lines)] // baseline (#2269): remove when split
    pub fn draw_page(&self, cr: &cairo::Context, index: usize) {
        let Some(page) = self.tree.pages.get(index) else { return };
        cr.set_source_rgb(0.0, 0.0, 0.0);
        // Each double-ruled table's outline on this page: its outer edges
        // are drawn double, its inner ones as one rule twice as wide, as
        // Writer draws two touching lines between cells.
        let mut outline: HashMap<u32, (f64, f64, f64, f64)> = HashMap::new();
        for item in &page.items {
            if let Item::Cell { table, x_pt, y_pt, width_pt, height_pt, .. } = item {
                if self.doc.table_rule_double.contains(table) {
                    let b = outline.entry(*table).or_insert((f64::MAX, f64::MAX, f64::MIN, f64::MIN));
                    *b = (b.0.min(*x_pt), b.1.min(*y_pt), b.2.max(x_pt + width_pt), b.3.max(y_pt + height_pt));
                }
            }
        }
        for item in &page.items {
            match item {
                Item::Line { source: Source::Paragraph(p) | Source::Repeat(p), line, box_width_pt, x_pt, baseline_pt, .. } => {
                    let Some(layout) = self.paragraph_layout(*p, *box_width_pt) else { continue };
                    if let Some(l) = layout.line_readonly(*line as i32) {
                        // Stretched text is drawn from its line's start
                        // through a stretch across (`super::text_scale`).
                        let scale = self.text_scale(*p);
                        let (x, baseline) = if scale == 1.0 {
                            (*x_pt, *baseline_pt)
                        } else {
                            let _ = cr.save();
                            cr.translate(*x_pt, *baseline_pt);
                            cr.scale(scale, 1.0);
                            (0.0, 0.0)
                        };
                        cr.move_to(x, baseline);
                        show_line(cr, &l);
                        if self.doc.paragraphs.get(*p).is_some_and(|p| p.style.toc.is_some()) {
                            self.draw_leader(cr, *p, &layout, &l, x, baseline);
                        } else {
                            self.draw_tab_leaders(cr, *p, &layout, &l, x, baseline);
                        }
                        if scale != 1.0 {
                            let _ = cr.restore();
                        }
                    }
                }
                // The line's own text from its own left edge (`x_pt`, which
                // carries the header's alignment), laid out left, in its
                // line's look and with its tab stops.
                Item::Line { source: Source::Header | Source::Footer, text, x_pt, box_width_pt, top_pt, story_line, .. } => {
                    let style = story_line.as_ref().map(|l| l.look.clone()).unwrap_or_default();
                    let runs = [crate::model::Run { text: text.clone(), style }];
                    let req = header_footer_request(&runs, story_line.as_deref(), *box_width_pt, &self.opts);
                    let layout = self.shaper.layout(&req);
                    cr.move_to(*x_pt, *top_pt);
                    show_layout(cr, &layout);
                }
                Item::Marker { para, text, x_pt, baseline_pt } => {
                    let Some(p) = self.doc.paragraphs.get(*para) else { continue };
                    let run = super::label_run(p, text.clone());
                    let size = run.style.font_size_hp.map_or_else(
                        || p.style.heading.map_or(self.opts.font_size_pt, |l| self.opts.heading_size_pt(l)),
                        |hp| f64::from(hp) / 2.0,
                    );
                    if text.as_str() == crate::lists::BULLET.to_string() {
                        // Word's and LibreOffice's default bullet (Symbol /
                        // OpenSymbol) is a disc about 0.31 em across, its
                        // centre 0.28 em above the baseline; the "•" of a
                        // text face is smaller and varies by font. Drawn,
                        // it looks the same whatever fonts are installed.
                        let (r_, g, b) = run.style.color.as_deref().and_then(parse_hex).unwrap_or((0, 0, 0));
                        let _ = cr.save();
                        cr.set_source_rgb(f64::from(r_) / 65535.0, f64::from(g) / 65535.0, f64::from(b) / 65535.0);
                        bullet_path(cr, *x_pt, *baseline_pt, size);
                        let _ = cr.fill();
                        let _ = cr.restore();
                        continue;
                    }
                    let runs = [run];
                    let layout = self.shaper.layout(&super::label_request(p, &runs, &self.opts));
                    cr.move_to(*x_pt, *baseline_pt - to_pt(layout.baseline()));
                    show_layout(cr, &layout);
                }
                Item::Image { src, x_pt, y_pt, width_pt, height_pt, .. } => {
                    self.draw_image(cr, src, *x_pt, *y_pt, *width_pt, *height_pt);
                }
                Item::Chip { para, ch, x_pt, baseline_pt } => {
                    self.draw_chip(cr, *para, *ch, *x_pt, *baseline_pt);
                }
                Item::NoteRef { para, ch, x_pt, baseline_pt } => {
                    self.draw_note_ref(cr, *para, *ch, *x_pt, *baseline_pt);
                }
                Item::Line { source: Source::Footnote(n), line, box_width_pt, x_pt, baseline_pt, .. } => {
                    let p = super::note_paragraph(&self.doc, *n, &self.opts);
                    let layout = self.shaper.layout(&paragraph_request(&p, *box_width_pt, &self.opts));
                    if let Some(l) = layout.line_readonly(*line as i32) {
                        let _ = cr.save();
                        cr.translate(*x_pt, *baseline_pt);
                        cr.scale(super::text_scale(&p.runs), 1.0);
                        cr.move_to(0.0, 0.0);
                        show_line(cr, &l);
                        let _ = cr.restore();
                    }
                }
                Item::TextBox { x_pt, y_pt, width_pt, height_pt, text_box, .. } => {
                    let emu = |v: u32| f64::from(v) / super::EMU_PER_PT;
                    let _ = cr.save();
                    if let Some((r, g, b)) = text_box.fill.as_deref().and_then(parse_hex) {
                        cr.set_source_rgb(f64::from(r) / 65535.0, f64::from(g) / 65535.0, f64::from(b) / 65535.0);
                        cr.rectangle(*x_pt, *y_pt, *width_pt, *height_pt);
                        let _ = cr.fill();
                    }
                    // The rule's outer edge is the box's; a box thinner than
                    // its rule is a line (a form's rule), drawn along its
                    // middle.
                    if let Some(rule) = &text_box.border {
                        let (r, g, b) = parse_hex(&rule.color).unwrap_or((0, 0, 0));
                        let lw = emu(rule.width_emu).max(0.25);
                        cr.set_source_rgb(f64::from(r) / 65535.0, f64::from(g) / 65535.0, f64::from(b) / 65535.0);
                        cr.set_line_width(lw);
                        if *height_pt < lw {
                            cr.move_to(*x_pt, y_pt + height_pt / 2.0);
                            cr.line_to(x_pt + width_pt, y_pt + height_pt / 2.0);
                        } else if *width_pt < lw {
                            cr.move_to(x_pt + width_pt / 2.0, *y_pt);
                            cr.line_to(x_pt + width_pt / 2.0, y_pt + height_pt);
                        } else {
                            cr.rectangle(x_pt + lw / 2.0, y_pt + lw / 2.0, width_pt - lw, height_pt - lw);
                        }
                        let _ = cr.stroke();
                    }
                    // Its text inside its padding, a paragraph per line, in
                    // the body's look; what does not fit is clipped, as
                    // Writer clips a box that does not grow.
                    let [top, right, bottom, left] = text_box.padding_emu.map(emu);
                    let inner_w = (width_pt - left - right).max(1.0);
                    cr.rectangle(*x_pt, *y_pt, *width_pt, *height_pt);
                    cr.clip();
                    cr.set_source_rgb(0.0, 0.0, 0.0);
                    let mut y = y_pt + top;
                    for line in text_box.text.split('\n') {
                        let p = Paragraph { style: Default::default(), runs: vec![crate::model::Run::plain(line)] };
                        let layout = self.shaper.layout(&super::paragraph_request(&p, inner_w, &self.opts));
                        cr.move_to(x_pt + left, y);
                        show_layout(cr, &layout);
                        y += f64::from(layout.extents().1.height()) / f64::from(pango::SCALE);
                        if y > y_pt + height_pt - bottom {
                            break;
                        }
                    }
                    let _ = cr.restore();
                }
                Item::PageBorder { x_pt, y_pt, width_pt, height_pt, line_pt, color } => {
                    let _ = cr.save();
                    let channel = |shift: u32| f64::from((color >> shift) & 0xFF) / 255.0;
                    cr.set_source_rgb(channel(16), channel(8), channel(0));
                    cr.set_line_width(*line_pt);
                    // The box is the rule's outer edge; cairo strokes
                    // centred on the path.
                    let half = line_pt / 2.0;
                    cr.rectangle(x_pt + half, y_pt + half, width_pt - line_pt, height_pt - line_pt);
                    let _ = cr.stroke();
                    let _ = cr.restore();
                }
                Item::Rule { x_pt, y_pt, width_pt } => {
                    let _ = cr.save();
                    cr.set_line_width(0.5);
                    cr.move_to(*x_pt, *y_pt);
                    cr.line_to(*x_pt + *width_pt, *y_pt);
                    let _ = cr.stroke();
                    let _ = cr.restore();
                }
                Item::Cell { table, x_pt, y_pt, width_pt, height_pt, fill, ruled, open, .. } => {
                    // The cell's shading first, under its rule and text.
                    if let Some((r, g, b)) = fill.as_deref().and_then(parse_hex) {
                        let _ = cr.save();
                        cr.set_source_rgb(f64::from(r) / 65535.0, f64::from(g) / 65535.0, f64::from(b) / 65535.0);
                        cr.rectangle(*x_pt, *y_pt, *width_pt, *height_pt);
                        let _ = cr.fill();
                        let _ = cr.restore();
                    }
                    // A 0.5 pt rule, at least one device pixel, on whole
                    // pixels: on screen a hairline between two pixel rows
                    // was drawn as two grey rows, which blurred into the
                    // cell text. (On paper and PDF a device unit is tiny,
                    // so this changes nothing there.)
                    let (px, _) = cr.device_to_user_distance(1.0, 0.0).unwrap_or((0.5, 0.0));
                    let lw = self.doc.table_rule_widths.get(table).copied().unwrap_or(super::CELL_RULE_PT).max(px.abs());
                    let snap = |x: f64, y: f64| {
                        let (dx, dy) = cr.user_to_device(x, y);
                        let (dw, _) = cr.user_to_device_distance(lw, 0.0).unwrap_or((lw, 0.0));
                        let half = (dw.round().max(1.0) % 2.0) / 2.0;
                        cr.device_to_user(dx.round() + half, dy.round() + half).unwrap_or((x, y))
                    };
                    if !*ruled {
                        continue;
                    }
                    let (x0, y0) = snap(*x_pt, *y_pt);
                    let (x1, y1) = snap(*x_pt + *width_pt, *y_pt + *height_pt);
                    let _ = cr.save();
                    // In the table's rule colour (a light grid's grey), else
                    // black.
                    let (r, g, b) = self.doc.table_rule_colors.get(table).and_then(|c| parse_hex(c)).unwrap_or((0, 0, 0));
                    cr.set_source_rgb(f64::from(r) / 65535.0, f64::from(g) / 65535.0, f64::from(b) / 65535.0);
                    cr.set_line_width(lw);
                    if let Some(&(left, top, right, bottom)) = outline.get(table) {
                        // A double rule: two lines of the rule's width, a
                        // width apart, either side of an outer edge; an
                        // inner edge one rule twice as wide.
                        let near = |a: f64, b: f64| (a - b).abs() < 0.5;
                        let sides = [
                            (!open.top, near(*y_pt, top), (x0, y0), (x1, y0), (0.0, 1.0)),
                            (!open.right, near(*x_pt + *width_pt, right), (x1, y0), (x1, y1), (1.0, 0.0)),
                            (!open.bottom, near(*y_pt + *height_pt, bottom), (x0, y1), (x1, y1), (0.0, 1.0)),
                            (!open.left, near(*x_pt, left), (x0, y0), (x0, y1), (1.0, 0.0)),
                        ];
                        cr.set_line_cap(cairo::LineCap::Square);
                        for (shut, outer, (ax, ay), (bx, by), (nx, ny)) in sides {
                            if !shut {
                                continue;
                            }
                            if outer {
                                cr.set_line_width(lw);
                                for d in [-lw, lw] {
                                    cr.move_to(ax + nx * d, ay + ny * d);
                                    cr.line_to(bx + nx * d, by + ny * d);
                                }
                            } else {
                                // Two touching lines: at least two whole
                                // device pixels, on a pixel boundary.
                                let w = (2.0 * lw).max(2.0 * px.abs());
                                let shift = px.abs() / 2.0;
                                cr.set_line_width(w);
                                cr.move_to(ax + nx * shift, ay + ny * shift);
                                cr.line_to(bx + nx * shift, by + ny * shift);
                            }
                            let _ = cr.stroke();
                        }
                    } else if open.any() {
                        // Only the sides the cell rules; a neighbour draws
                        // a shared side it rules itself.
                        for (shut, (ax, ay), (bx, by)) in [
                            (!open.top, (x0, y0), (x1, y0)),
                            (!open.right, (x1, y0), (x1, y1)),
                            (!open.bottom, (x0, y1), (x1, y1)),
                            (!open.left, (x0, y0), (x0, y1)),
                        ] {
                            if shut {
                                cr.move_to(ax, ay);
                                cr.line_to(bx, by);
                            }
                        }
                        cr.set_line_cap(cairo::LineCap::Square);
                    } else {
                        cr.rectangle(x0, y0, x1 - x0, y1 - y0);
                    }
                    let _ = cr.stroke();
                    let _ = cr.restore();
                }
                Item::ParaBox { x_pt, y_pt, width_pt, height_pt, fill, borders, top_edge, bottom_edge, .. } => {
                    let rect = (*x_pt, *y_pt, *width_pt, *height_pt);
                    self.draw_para_box(cr, rect, fill.as_deref(), borders, *top_edge, *bottom_edge);
                }
            }
        }
    }
}

/// The request that draws a header's or footer's line again: its text laid
/// out left, in its line's look and with its tab stops.
fn header_footer_request<'a>(runs: &'a [crate::model::Run], line: Option<&crate::model::HfLine>, box_width_pt: f64, opts: &'a LayoutOptions) -> ShapeRequest<'a> {
    ShapeRequest {
        runs,
        heading: None,
        code: false,
        look: Look::Body,
        alignment: Alignment::Left,
        width_pt: box_width_pt,
        first_line_indent_pt: 0.0,
        tab_stops: super::header_footer_tabs(line, box_width_pt),
        right_tab: false,
        defaults: opts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_forced_breaks_keep_one_paragraph_indent_and_justify_lines() {
        let opts = LayoutOptions::default();
        let runs: Vec<Run> = (0..100)
            .map(|i| Run {
                text: "a b\n".into(),
                style: crate::model::RunStyle {
                    bold: i % 2 == 0,
                    ..Default::default()
                },
            })
            .collect();
        let req = ShapeRequest {
            runs: &runs,
            heading: None,
            code: false,
            look: Look::Body,
            alignment: Alignment::Justify,
            width_pt: 120.0,
            first_line_indent_pt: 12.0,
            tab_stops: Vec::new(),
            right_tab: false,
            defaults: &opts,
        };
        let layout = PangoShaper::new().layout(&req);
        let lines = line_boxes(&layout, 0.0, 1.0);

        assert_eq!(lines.len(), 101);
        assert!(
            (lines[0].x_pt - 12.0).abs() < 0.5,
            "first line indent: {}",
            lines[0].x_pt
        );
        assert!(
            lines[1].x_pt.abs() < 0.5,
            "later line indent: {}",
            lines[1].x_pt
        );
        assert!(
            lines[98].width_pt > lines[99].width_pt + 30.0,
            "forced lines are justified, final paragraph line is not: {} and {}",
            lines[98].width_pt,
            lines[99].width_pt
        );
        assert_eq!((lines[99].start, lines[99].end), (396, 399));
        assert_eq!((lines[100].start, lines[100].end), (400, 400));
        let weight = |line| {
            layout.line_readonly(line).unwrap().runs()[0]
                .item()
                .analysis()
                .font()
                .describe()
                .weight()
        };
        assert_eq!(weight(0), pango::Weight::Bold);
        assert_eq!(weight(1), pango::Weight::Normal);
    }

    /// `line_boxes` places inline objects from the line's runs (#3655):
    /// where `index_to_pos` puts them, in every alignment and direction.
    #[test]
    fn inline_objects_are_placed_where_pango_puts_them() {
        use crate::model::Run;
        let mut object = Run::plain("");
        object.style.image = Some("/nonexistent".into());
        object.style.image_extent_emu = Some((127_000, 127_000));
        let mut doc = Document::from_plain_text("x");
        doc.paragraphs[0].runs = ["some words ", "\u{5e9}\u{5dc}\u{5d5}\u{5dd} ", "more\tand "]
            .iter()
            .cycle()
            .take(60)
            .flat_map(|text| [Run::plain(*text), object.clone(), Run::plain("\u{5d0}\u{5d1}"), object.clone()])
            .collect();
        let opts = LayoutOptions::default();
        for alignment in [Alignment::Left, Alignment::Center, Alignment::Right, Alignment::Justify] {
            doc.paragraphs[0].style.alignment = alignment;
            let layout = PangoShaper::new().layout(&paragraph_request(&doc.paragraphs[0], 300.0, &opts));
            let text = layout.text();
            let mut placed = 0;
            for line in line_boxes(&layout, 0.0, 1.0) {
                for (ch, x) in line.objects {
                    let byte = text.char_indices().nth(ch).expect("the object's char").0;
                    let pango = to_pt(layout.index_to_pos(byte as i32).x());
                    assert!((x - pango).abs() < 1e-6, "{alignment:?}, char {ch}: {x} and {pango}");
                    placed += 1;
                }
            }
            assert_eq!(placed, 120, "{alignment:?}");
        }
    }


    /// A header's line is drawn with the tab stops it was measured with
    /// (#2999), also one set in a cell narrower than the header, or in a
    /// floating box.
    #[test]
    fn a_header_line_is_drawn_with_the_tab_stops_it_was_measured_with() {
        use crate::model::{HfCell, HfFloat, HfLine, TabStop};
        struct Stops(Vec<Vec<TabStop>>);
        impl Shaper for Stops {
            fn shape(&mut self, req: &ShapeRequest<'_>) -> Vec<LineBox> {
                if req.runs.iter().any(|r| r.text.contains('\t')) {
                    self.0.push(req.tab_stops.clone());
                }
                crate::layout::MonoShaper.shape(req)
            }
        }
        // A gap of 0.2pt: over the floor of a 100pt line, under that of a
        // page-wide one.
        let tab_stops = vec![TabStop::left(-1.0), TabStop::left(20.0), TabStop::left(20.2)];
        let cell = HfLine { tab_stops: tab_stops.clone(), cell: Some(HfCell { left_pt: 0.0, width_pt: 100.0 }), ..Default::default() };
        let boxed = HfLine { tab_stops: tab_stops.clone(), float: Some(HfFloat::Top(20.0)), float_width_pt: Some(100.0), ..Default::default() };
        let plain = HfLine { tab_stops, ..Default::default() };
        for line in [cell, boxed, plain] {
            let opts = LayoutOptions::default();
            let mut d = doc(1, "x");
            d.header = Some("\tOFSI".into());
            d.header_lines = vec![line];
            let mut measured = Stops(Vec::new());
            let tree = layout(&d, &opts, &mut measured);
            let drawn = tree.pages[0].items.iter().find_map(|item| match item {
                Item::Line { source: Source::Header, box_width_pt, story_line, .. } => {
                    Some(header_footer_request(&[], story_line.as_deref(), *box_width_pt, &opts).tab_stops)
                }
                _ => None,
            });
            assert_eq!(drawn.as_ref(), measured.0.first(), "{:?}", d.header_lines[0]);
        }
    }

    /// A fixed-pitch East Asian face falls back to the monospace face, as
    /// Writer substitutes it: the opt-out form's 20pt MS Gothic boxes. A
    /// proportional face asks for itself alone.
    #[test]
    fn a_fixed_pitch_east_asian_face_falls_back_to_monospace() {
        assert_eq!(with_fallback("MS Gothic"), "MS Gothic,monospace");
        assert_eq!(with_fallback("ms mincho"), "ms mincho,monospace");
        assert_eq!(with_fallback("Arial"), "Arial");
    }
    use crate::layout::layout;
    use crate::model::{Paragraph, Run};

    fn doc(n: usize, text: &str) -> Document {
        let mut d = Document::new();
        d.paragraphs = (0..n).map(|_| Paragraph { style: Default::default(), runs: vec![Run::plain(text)] }).collect();
        d
    }

    /// A list label drawn in a face of its own makes its line as tall as
    /// that face needs, as Writer lays the label out as part of the line:
    /// items labelled in DejaVu Sans (taller than the body's Liberation
    /// Serif) stand further apart than items labelled in the body face,
    /// and what follows them starts lower.
    #[test]
    fn a_label_in_a_taller_face_makes_its_line_taller() {
        let baselines = |face: Option<&str>| {
            let mut d = doc(3, "item");
            for p in &mut d.paragraphs[..2] {
                p.style.list = crate::model::ListKind::Bullet;
                p.style.list_label = Some(crate::model::ListLabel { prefix: "o".into(), format: crate::model::NumberFormat::None, suffix: String::new() });
                p.style.list_label_font = face.map(str::to_string);
            }
            let t = Typeset::new(d, LayoutOptions::default());
            t.tree().pages[0]
                .items
                .iter()
                .filter_map(|i| match i {
                    Item::Line { source: Source::Paragraph(k), line: 0, baseline_pt, .. } => Some((*k, *baseline_pt)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let plain = baselines(None);
        let tall = baselines(Some("DejaVu Sans"));
        assert_eq!(plain.len(), 3);
        assert_eq!(tall.len(), 3);
        // The second item's line is taller, so its baseline is further
        // from the first's, and everything after it is lower.
        let gap = |b: &[(usize, f64)]| b[1].1 - b[0].1;
        assert!(gap(&tall) > gap(&plain) + 0.05, "a DejaVu Sans label did not make its line taller: {plain:?} {tall:?}");
        assert!(tall[2].1 > plain[2].1 + 0.1, "the paragraph after the list did not move down: {plain:?} {tall:?}");
        assert!(tall[0].1 >= plain[0].1, "the first item's baseline moved up: {plain:?} {tall:?}");
    }

    /// The lines of a list item reading `text` at a line spacing of
    /// `multiple`, its label in `face` (the body's when `None`), and how
    /// tall its first line stands.
    fn item_lines(text: &str, face: Option<&str>, multiple: f32, top: bool) -> (Vec<LineBox>, f64) {
        let mut p = Paragraph { style: Default::default(), runs: vec![Run::plain(text)] };
        p.style.list = crate::model::ListKind::Bullet;
        p.style.list_label = Some(crate::model::ListLabel { prefix: "o".into(), format: crate::model::NumberFormat::None, suffix: String::new() });
        p.style.list_label_font = face.map(str::to_string);
        p.style.line_spacing = multiple;
        p.style.text_align_top = top;
        let lines = super::super::shape_paragraph(&p, 400.0, &LayoutOptions::default(), &mut PangoShaper::new(), 1).lines;
        let height = super::super::line_height(&p, &lines[0]);
        (lines, height)
    }

    /// The first line of an item that wraps, and how tall it stands.
    fn item_first_line(face: Option<&str>, multiple: f32, top: bool) -> (LineBox, f64) {
        let (lines, height) = item_lines(&"words that wrap ".repeat(20), face, multiple, top);
        assert!(lines.len() >= 2, "the item did not wrap");
        (lines[0].clone(), height)
    }

    /// How tall an item that fits on one line stands.
    fn one_line_item(face: Option<&str>, multiple: f32, top: bool) -> f64 {
        let (lines, height) = item_lines("one line", face, multiple, top);
        assert_eq!(lines.len(), 1, "the item wrapped");
        height
    }

    /// Writer scales the whole of a paragraph's only line, a taller
    /// label's extra height with it: the space after a paragraph's last
    /// line follows that line's full height.
    #[test]
    fn line_spacing_scales_a_one_line_labelled_item_whole() {
        let mut wrong = Vec::new();
        for top in [false, true] {
            let full = one_line_item(Some("DejaVu Sans"), 1.0, top);
            assert!(full > one_line_item(None, 1.0, top) + 0.1, "top {top}: the label added nothing");
            for multiple in [0.8f32, 1.15, 2.0] {
                let got = one_line_item(Some("DejaVu Sans"), multiple, top);
                if (got - f64::from(multiple) * full).abs() >= 0.06 {
                    wrong.push(format!("top {top}: {multiple} of a {full}pt line is {got}pt"));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// On an item that wraps, line spacing over 100% adds a share of the
    /// height of the first line's text, not of the line as a taller label
    /// grew it, as Writer does (`letters/bullet-symbol-font-line-height`):
    /// a labelled line grows by as much as an unlabelled one, wherever the
    /// label's extra goes.
    #[test]
    fn line_spacing_does_not_scale_a_taller_labels_extra_height() {
        let mut wrong = Vec::new();
        for top in [false, true] {
            for multiple in [1.15, 2.0] {
                let grown = |face| item_first_line(face, multiple, top).1 - item_first_line(face, 1.0, top).1;
                let (plain, tall) = (grown(None), grown(Some("DejaVu Sans")));
                if (tall - plain).abs() >= 0.06 {
                    wrong.push(format!("top {top}: {multiple} adds {tall}pt to a labelled line, {plain}pt to a plain one"));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// Below 100% Writer scales the whole line, a taller label's extra
    /// height with it.
    #[test]
    fn line_spacing_below_100_percent_scales_a_labelled_line_whole() {
        for top in [false, true] {
            let (_, full) = item_first_line(Some("DejaVu Sans"), 1.0, top);
            let (_, tight) = item_first_line(Some("DejaVu Sans"), 0.8, top);
            assert!((tight - 0.8 * full).abs() < 0.06, "top {top}: 80% of a {full}pt line is {tight}pt");
        }
    }

    /// At 100% a taller label adds its own extra height and no more.
    #[test]
    fn a_label_adds_only_its_own_extra_height_at_single_spacing() {
        let (up, down) = face_metrics_pt("DejaVu Sans", LayoutOptions::default().font_size_pt).unwrap();
        for top in [false, true] {
            let (text, plain) = item_first_line(None, 1.0, top);
            let (_, tall) = item_first_line(Some("DejaVu Sans"), 1.0, top);
            let want = if top { text.natural_height().max(up + down) } else { text.ascent_pt.max(up) + text.descent_pt.max(down) };
            assert!(tall > plain + 0.1, "top {top}: the label added nothing: {plain} {tall}");
            assert!((tall - want).abs() < 0.01, "top {top}: the labelled line is {tall}pt, not {want}pt");
        }
    }

    /// Text set to the top of its line (`w:textAlignment top`) keeps the
    /// body's ascent when a taller label grows the line: the first item's
    /// baseline stays where an unlabelled one would be, and the extra
    /// height still pushes what follows down.
    #[test]
    fn a_top_aligned_item_puts_its_labels_extra_height_below() {
        let baselines = |face: Option<&str>, top: bool| {
            let mut d = doc(3, "item");
            for p in &mut d.paragraphs[..2] {
                p.style.list = crate::model::ListKind::Bullet;
                p.style.list_label = Some(crate::model::ListLabel { prefix: "o".into(), format: crate::model::NumberFormat::None, suffix: String::new() });
                p.style.list_label_font = face.map(str::to_string);
                p.style.text_align_top = top;
            }
            let t = Typeset::new(d, LayoutOptions::default());
            t.tree().pages[0]
                .items
                .iter()
                .filter_map(|i| match i {
                    Item::Line { source: Source::Paragraph(_), line: 0, baseline_pt, .. } => Some(*baseline_pt),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let plain = baselines(None, true);
        let centred = baselines(Some("DejaVu Sans"), false);
        let top = baselines(Some("DejaVu Sans"), true);
        assert!((top[0] - plain[0]).abs() < 0.01, "the first baseline moved: {plain:?} {top:?}");
        assert!(centred[0] > top[0] + 0.05, "a label above the text was not lower than one below: {centred:?} {top:?}");
        assert!(top[2] > plain[2] + 0.1, "the label's height went nowhere: {plain:?} {top:?}");
        // Top-aligned, the line is as tall as the taller of text and label;
        // on a shared baseline, as tall as the larger ascent and descent.
        assert!(top[1] - top[0] <= centred[1] - centred[0] + 0.01, "a top-aligned line grew past a baseline-aligned one: {centred:?} {top:?}");
        // The label's own top is the line's top, so its baseline sits
        // below the text's by the difference in ascents; on a shared
        // baseline it sits on the text's.
        let marker_drop = |top: bool| {
            let mut d = doc(2, "item");
            d.paragraphs[0].style.list = crate::model::ListKind::Bullet;
            d.paragraphs[0].style.list_label = Some(crate::model::ListLabel { prefix: "o".into(), format: crate::model::NumberFormat::None, suffix: String::new() });
            d.paragraphs[0].style.list_label_font = Some("DejaVu Sans".into());
            d.paragraphs[0].style.text_align_top = top;
            let t = Typeset::new(d, LayoutOptions::default());
            let items = &t.tree().pages[0].items;
            let line = items.iter().find_map(|i| match i {
                Item::Line { source: Source::Paragraph(0), line: 0, baseline_pt, .. } => Some(*baseline_pt),
                _ => None,
            });
            let marker = items.iter().find_map(|i| match i {
                Item::Marker { para: 0, baseline_pt, .. } => Some(*baseline_pt),
                _ => None,
            });
            marker.unwrap() - line.unwrap()
        };
        assert!(marker_drop(false).abs() < 0.01, "a baseline-aligned label left the text's baseline: {}", marker_drop(false));
        assert!(marker_drop(true) > 0.05, "a top-aligned taller label stayed on the text's baseline: {}", marker_drop(true));
    }

    /// A table of contents laid out: each page number ends at the right
    /// margin, a dot leader fills the gap, and the numbers are the pages
    /// the headings are really on.
    #[test]
    fn a_table_of_contents_has_page_numbers_at_the_margin() {
        let mut d = crate::toc::sample_document();
        let t = Typeset::new(d.clone(), LayoutOptions::default());
        let ops = crate::toc::update(&d, &t.paragraph_pages());
        crate::edit::apply_all(&mut d, &ops).unwrap();
        assert!(ops.is_empty(), "the sample's pages are the layout's: {:?}", d.paragraphs.iter().map(|p| p.text()).collect::<Vec<_>>());
        let t = Typeset::new(d.clone(), LayoutOptions::default());
        let page = &t.tree().pages[0];
        let right = page.width_pt - page.geometry.margin_right_pt;
        for p in 0..4 {
            let end = t.caret(TextPos { para: p, offset: t.layout_len(p) }).unwrap();
            assert!((end.x_pt - right).abs() < 1.0, "entry {p} ends at {} not {right}", end.x_pt);
        }
        // Dots drawn between title and number.
        let surface = cairo::ImageSurface::create(cairo::Format::Rgb24, page.width_pt as i32, page.height_pt as i32).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            t.draw_page(&cr, 0);
        }
        let start = t.caret(TextPos { para: 0, offset: "Introduction".len() }).unwrap();
        let data = surface.take_data().unwrap();
        let stride = page.width_pt as usize * 4;
        let dark = (start.x_pt as usize + 20..right as usize - 20)
            .filter(|&x| (start.top_pt as usize..(start.top_pt + start.height_pt) as usize).any(|y| data[y * stride + x * 4] < 128))
            .count();
        assert!(dark > 20, "a leader across the gap: {dark} dark columns");
    }

    /// #1992: the picture cache holds what the document shows, decodes a
    /// file once while it is unchanged, retries a picture that was missing,
    /// and decodes again a file replaced at the same path.
    #[test]
    fn the_picture_cache_follows_the_document_and_its_files() {
        use std::cell::Cell;
        use std::rc::Rc;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pic.png");
        let src = path.to_str().unwrap().to_string();
        let with_picture = |src: &str| {
            let mut d = doc(1, "x");
            d.paragraphs[0].runs.push(Run {
                text: "\u{FFFC}".into(),
                style: crate::model::RunStyle { image: Some(src.into()), image_extent_emu: Some((914_400, 914_400)), ..Default::default() },
            });
            d
        };
        let loads = Rc::new(Cell::new(0));
        let mut t = Typeset::new(with_picture(&src), LayoutOptions::default());
        let counted = loads.clone();
        t.set_image_loader(move |p| {
            counted.set(counted.get() + 1);
            std::fs::read(p).ok().map(|_| cairo::ImageSurface::create(cairo::Format::ARgb32, 2, 2).unwrap())
        });
        let draw = |t: &Typeset| {
            let surface = cairo::ImageSurface::create(cairo::Format::Rgb24, 10, 10).unwrap();
            t.draw_page(&cairo::Context::new(&surface).unwrap(), 0);
        };
        // Missing: tried on every draw, so it shows once it arrives.
        draw(&t);
        draw(&t);
        assert_eq!(loads.get(), 2);
        assert!(t.images.borrow().is_empty(), "a failure on a missing file is not kept");
        std::fs::write(&path, b"one").unwrap();
        draw(&t);
        draw(&t);
        assert_eq!(loads.get(), 3, "decoded once while the file is unchanged");
        assert!(t.images.borrow()[&src].surface.is_some());
        // Replaced at the same path: decoded again.
        std::fs::write(&path, b"second").unwrap();
        draw(&t);
        assert_eq!(loads.get(), 4);
        // An edit that keeps the picture keeps it decoded; one that drops
        // it drops it from the cache.
        t.update(with_picture(&src), LayoutOptions::default());
        assert_eq!(t.images.borrow().len(), 1);
        draw(&t);
        assert_eq!(loads.get(), 4);
        t.update(doc(1, "x"), LayoutOptions::default());
        assert!(t.images.borrow().is_empty(), "a picture the document no longer shows is let go");
    }

    /// A picture whose path names a device never reaches the loader: the
    /// page view's loader reads the file whole, and /dev/zero has no end.
    #[cfg(unix)]
    #[test]
    fn a_device_named_as_a_picture_is_not_decoded() {
        use std::cell::Cell;
        use std::rc::Rc;
        let mut d = doc(1, "x");
        d.paragraphs[0].runs.push(Run {
            text: "\u{FFFC}".into(),
            style: crate::model::RunStyle { image: Some("/dev/zero".into()), image_extent_emu: Some((914_400, 914_400)), ..Default::default() },
        });
        let loads = Rc::new(Cell::new(0));
        let mut t = Typeset::new(d, LayoutOptions::default());
        let counted = loads.clone();
        t.set_image_loader(move |_| {
            counted.set(counted.get() + 1);
            None
        });
        let surface = cairo::ImageSurface::create(cairo::Format::Rgb24, 10, 10).unwrap();
        t.draw_page(&cairo::Context::new(&surface).unwrap(), 0);
        assert_eq!(loads.get(), 0);
    }

    /// A bullet is a disc and nothing else: its path starts at the disc,
    /// not with a line from wherever the text before it left the current
    /// point. The UK NSC form's bullets each trailed a hairline back to the
    /// line above in the PDF (an image draws the empty sliver as nothing).
    #[test]
    fn a_bullets_path_is_its_disc_alone() {
        let surface = cairo::ImageSurface::create(cairo::Format::Rgb24, 100, 100).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        // Where the text before it was drawn from.
        cr.move_to(5.0, 10.0);
        bullet_path(&cr, 40.0, 60.0, 12.0);
        let path = cr.copy_path().unwrap();
        let segments: Vec<cairo::PathSegment> = path.iter().collect();
        assert!(matches!(segments.first(), Some(cairo::PathSegment::MoveTo((x, _))) if *x > 40.0), "{segments:?}");
        assert!(!segments.iter().any(|s| matches!(s, cairo::PathSegment::LineTo(_))), "a line in the bullet's path: {segments:?}");
    }

    /// Space before does not ride a page break onto the next page: past
    /// the first paragraph, Word and LibreOffice start each page at the
    /// margin (render-lab letters/toc drew a heading with 24pt before
    /// 24pt too low on page 2). The document's own first paragraph keeps
    /// its space (render-lab letters/headings), and mid-page it applies.
    #[test]
    fn space_before_is_dropped_at_the_top_of_a_page() {
        use crate::layout::Source;
        let top = LayoutOptions::default().page.margin_top_pt;
        let first_top = |t: &Typeset, page: usize, para: usize| {
            t.tree().pages[page]
                .lines()
                .filter_map(|l| match l {
                    Item::Line { source: Source::Paragraph(p), top_pt, .. } if *p == para => Some(*top_pt),
                    _ => None,
                })
                .next()
                .unwrap()
        };
        let mut d = doc(3, "body");
        for p in d.paragraphs.iter_mut() {
            p.style.space_before_pt = 24.0;
        }
        d.paragraphs[2].style.page_break_before = true;
        let t = Typeset::new(d, LayoutOptions::default());
        assert_eq!(t.tree().pages.len(), 2);
        assert!((first_top(&t, 0, 0) - (top + 24.0)).abs() < 0.01, "the document's first paragraph keeps its space");
        assert!(first_top(&t, 0, 1) - top - 24.0 > 20.0, "mid-page the space applies after two lines: {}", first_top(&t, 0, 1));
        assert!((first_top(&t, 1, 2) - top).abs() < 0.01, "after the break it starts at the margin");
    }

    /// Open threads with text are marked where their text is, with a spot
    /// in the right margin; a resolved one is not.
    #[test]
    fn comment_marks_cover_open_threads_beside_their_text() {
        let d = crate::comments::sample_document();
        let t = Typeset::new(d, LayoutOptions::default());
        let marks = t.comment_marks();
        assert_eq!(marks.iter().map(|m| (m.id, m.count)).collect::<Vec<_>>(), [(1, 2), (2, 1)], "comment 4 is resolved");
        let page = &t.tree().pages[0];
        let body_right = page.width_pt - page.geometry.margin_right_pt;
        for m in &marks {
            assert!(m.x_pt >= body_right && m.x_pt + 12.0 <= page.width_pt, "in the margin: {m:?}");
            assert!(m.rects.iter().all(|r| r.0 == 0 && r.1 + r.3 <= body_right + 0.5));
        }
        assert_eq!(marks[0].y_pt, marks[1].y_pt, "both on the first line");
        assert!(marks[1].x_pt > marks[0].x_pt, "side by side");
    }

    /// A hanging indent (Word's `w:ind w:left="1440" w:hanging="1440"`)
    /// starts the first line at the margin and the wrapped lines at the
    /// left indent, as with the fallback shaper. Pango reads a negative
    /// indent as "indent the other lines", and drew the first line at 72pt
    /// and the rest at 144pt.
    #[test]
    fn a_hanging_indent_starts_the_first_line_left_of_the_others() {
        let opts = LayoutOptions::default();
        let mut d = doc(1, "Question 1: Do you agree with the proposal to introduce a three-month time limit for applications for permission to appeal by interested persons who are not the recipient?");
        d.paragraphs[0].style.left_indent_pt = 72.0;
        d.paragraphs[0].style.first_line_indent_pt = -72.0;
        let t = layout(&d, &opts, &mut PangoShaper::new());
        let xs: Vec<f64> = t.pages[0].lines().map(|l| match l { Item::Line { x_pt, .. } => *x_pt, _ => unreachable!() }).collect();
        assert!(xs.len() >= 2, "the paragraph wraps: {xs:?}");
        let margin = t.pages[0].lines().next().map(|l| match l { Item::Line { box_x_pt, .. } => *box_x_pt - 72.0, _ => 0.0 }).unwrap();
        assert!((xs[0] - margin).abs() < 0.5, "first line at the margin {margin}: {xs:?}");
        for x in &xs[1..] {
            assert!((x - (margin + 72.0)).abs() < 0.5, "wrapped lines at the 72pt indent: {xs:?}");
        }
    }

    /// A list item whose level's tab comes before its indent starts its
    /// first line there, and that line is as much wider. Its marker, and a
    /// tab in its text, stay where they are without one.
    #[test]
    fn a_list_levels_tab_before_the_indent_moves_only_the_first_lines_start() {
        let lay = |tab: Option<f64>, text: &str| {
            let mut d = doc(1, text);
            let st = &mut d.paragraphs[0].style;
            st.list = crate::model::ListKind::Numbered;
            st.left_indent_pt = 2.25;
            st.list_tab_pt = tab;
            let typeset = Typeset::new(d, LayoutOptions::default());
            let t = typeset.tree();
            let marker = t.pages[0].items.iter().find_map(|i| match i { Item::Marker { x_pt, .. } => Some(*x_pt), _ => None }).unwrap();
            let xs: Vec<f64> = t.pages[0].lines().map(|l| match l { Item::Line { x_pt, .. } => *x_pt, _ => unreachable!() }).collect();
            let after_tab = text.find('\t').map(|at| typeset.caret(TextPos { para: 0, offset: at + 1 }).unwrap().x_pt);
            (marker, xs, after_tab)
        };
        let text = "word ".repeat(60);
        let ((plain_marker, plain, _), (marker, xs, _)) = (lay(None, &text), lay(Some(18.0), &text));
        assert!(xs.len() >= 2, "{xs:?}");
        assert!((plain[0] - xs[0] - 2.25).abs() < 0.05, "{plain:?} {xs:?}");
        assert!((plain[1] - xs[1]).abs() < 0.05, "{plain:?} {xs:?}");
        assert_eq!(marker, plain_marker);
        let (plain, moved) = (lay(None, "a\tb").2.unwrap(), lay(Some(18.0), "a\tb").2.unwrap());
        assert!((plain - moved).abs() < 0.05, "the text after a tab: {plain} {moved}");
    }

    /// A number's width is its font's: "2.1" overruns a quarter-inch
    /// hanging in a wide face and its text starts at the next tab stop, but
    /// fits in a narrower one. The text is drawn on the lines placed.
    #[test]
    fn a_number_wider_than_its_hanging_in_its_own_font_tabs_its_text_on() {
        for (family, start) in [("Liberation Mono", 36.0), ("Liberation Sans", 18.0)] {
            let mut d = doc(1, &"word ".repeat(60));
            d.paragraphs[0].runs[0].style.font_family = Some(family.into());
            let st = &mut d.paragraphs[0].style;
            st.list = crate::model::ListKind::Numbered;
            st.list_label = Some(crate::model::ListLabel { prefix: "2.".into(), ..Default::default() });
            let typeset = Typeset::new(d, LayoutOptions::default());
            let left = typeset.tree().pages[0].items.iter().find_map(|i| match i { Item::Marker { x_pt, .. } => Some(*x_pt), _ => None }).unwrap();
            let lines = typeset.body_lines(0);
            assert!(lines.len() >= 2, "{family}: wraps");
            assert!((lines[0].x - left - start).abs() < 0.05, "{family}: {} {left}", lines[0].x);
            assert!((lines[1].x - left - 18.0).abs() < 0.05, "{family}: {} {left}", lines[1].x);
            // Drawing shapes the paragraph again; its lines are the same.
            let drawn = typeset.paragraph_layout(0, lines[0].box_w).unwrap();
            let breaks: Vec<usize> = drawn.lines_readonly().iter().map(|l| l.start_index() as usize).collect();
            assert_eq!(breaks, lines.iter().map(|l| l.start).collect::<Vec<_>>(), "{family}");
        }
    }

    /// Text lowered from its baseline (`w:position`) grows its line by as
    /// much, as LibreOffice draws it: the business appointment rules'
    /// Normal lowers every run half a point, and its lines stand 14.35pt
    /// apart where plain 12pt Arial's stand 13.8pt.
    #[test]
    fn lowered_text_grows_its_line() {
        let opts = LayoutOptions::default();
        let height = |position_hp: Option<i32>| {
            let mut d = doc(1, "Lowered");
            d.paragraphs[0].runs[0].style.position_hp = position_hp;
            let t = layout(&d, &opts, &mut PangoShaper::new());
            let line = t.pages[0].lines().next().map(|l| match l { Item::Line { height_pt, .. } => *height_pt, _ => 0.0 }).unwrap();
            line
        };
        let (plain, lowered) = (height(None), height(Some(-2)));
        assert!((lowered - plain - 1.0).abs() < 0.1, "{plain} {lowered}");
    }

    /// The line grows by Writer's own measure, not by the shift itself:
    /// the shift as a whole percent of the font size, of the font's
    /// height, cut to a whole twip. The business appointment rules' lines
    /// (12pt Arial lowered half a point) stand 287 twips apart, not 286,
    /// which adds up down a page. Growth measured in LibreOffice 24.2.
    #[test]
    fn a_shifted_lines_growth_is_writers() {
        let opts = LayoutOptions { font_family: "Liberation Sans".into(), ..LayoutOptions::default() };
        let height = |size_hp: u16, position_hp: Option<i32>| {
            let mut d = doc(1, "Shifted");
            let style = &mut d.paragraphs[0].runs[0].style;
            style.font_size_hp = Some(size_hp);
            style.position_hp = position_hp;
            let t = layout(&d, &opts, &mut PangoShaper::new());
            let line = t.pages[0].lines().next().map(|l| match l { Item::Line { height_pt, .. } => *height_pt, _ => 0.0 }).unwrap();
            (line * 20.0).round() as i32
        };
        // (size in half-points, position in half-points, growth in twips)
        let measured = [
            (18, -1, 12), (18, -2, 22), (18, -6, 68), (20, -1, 11), (20, -2, 23), (22, -1, 12), (22, 3, 35),
            (24, -1, 11), (24, -2, 22), (24, -3, 35), (24, 1, 11), (28, -1, 12), (28, -6, 67),
        ];
        for (size, position, growth) in measured {
            assert_eq!(height(size, Some(position)) - height(size, None), growth, "{size} half-points shifted {position}");
        }
    }

    /// A proportionally spaced line is its text's height times a whole
    /// percent, cut (not rounded) to a whole twip, as Writer spaces it: 11pt
    /// Arial (253 twips) at `w:line="276"` stands 290 twips, not 290.95.
    /// Kept, the part of a twip each line added put the last lines of the
    /// tribunal questionnaire's pages a pixel or more low (#1616). Pitches
    /// measured in LibreOffice 24.2 over 20 lines each, in the Liberation
    /// fonts only: the test lane installs no Carlito.
    #[test]
    fn a_proportional_lines_height_is_cut_to_a_whole_twip() {
        let pitch = |family: &str, size_hp: u16, line: u16| {
            let mut d = doc(2, "Spaced");
            for p in &mut d.paragraphs {
                p.style.line_spacing = f32::from(line) / 240.0;
                p.runs[0].style.font_family = Some(family.into());
                p.runs[0].style.font_size_hp = Some(size_hp);
            }
            let t = layout(&d, &LayoutOptions::default(), &mut PangoShaper::new());
            let tops: Vec<f64> = t.pages[0].lines().map(|l| match l { Item::Line { top_pt, .. } => *top_pt, _ => 0.0 }).collect();
            (tops[1] - tops[0]) * 20.0
        };
        // (font, size in half-points, `w:line`, twips from line to line)
        let measured = [
            ("Liberation Sans", 22, 240, 253.0), ("Liberation Sans", 22, 259, 273.0), ("Liberation Sans", 22, 276, 290.0),
            ("Liberation Sans", 22, 360, 379.0), ("Liberation Sans", 22, 480, 506.0), ("Liberation Sans", 24, 259, 298.0),
            ("Liberation Sans", 24, 276, 317.0), ("Liberation Sans", 28, 276, 370.0),
            ("Liberation Serif", 26, 276, 343.0),
            // Below single spacing too.
            ("Liberation Sans", 22, 216, 227.0), ("Liberation Sans", 24, 192, 220.0),
        ];
        for (family, size, line, twips) in measured {
            let got = pitch(family, size, line);
            assert!((got - twips).abs() < 1e-6, "{family} {size} half-points at {line}/240: {got}, Writer {twips}");
        }
    }

    #[test]
    fn pango_lines_have_real_metrics_and_partition_the_text() {
        let opts = LayoutOptions::default();
        let text = "The quick brown fox jumps over the lazy dog. ".repeat(12);
        let d = doc(1, text.trim_end());
        let t = layout(&d, &opts, &mut PangoShaper::new());
        let lines: Vec<&Item> = t.pages[0].lines().collect();
        assert!(lines.len() >= 4, "a long paragraph wraps: {}", lines.len());
        let mut joined = String::new();
        for l in &lines {
            let Item::Line { text, height_pt, .. } = l else { unreachable!() };
            // Liberation Serif 12pt: about 13.8pt per line.
            assert!((12.0..16.0).contains(height_pt), "line height {height_pt}");
            joined.push_str(text);
        }
        assert_eq!(joined, text.trim_end());
    }

    #[test]
    fn the_painter_draws_ink_where_the_tree_puts_lines() {
        let opts = LayoutOptions::default();
        let typeset = Typeset::new(doc(3, "Hello, page."), opts);
        let page = &typeset.tree().pages[0];
        let (w, h) = (page.width_pt.ceil() as i32, page.height_pt.ceil() as i32);
        let surface = cairo::ImageSurface::create(cairo::Format::Rgb24, w, h).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            typeset.draw_page(&cr, 0);
        }
        surface.flush();
        let stride = surface.stride() as usize;
        let data = surface.take_data().unwrap();
        let dark = |x0: usize, y0: usize, x1: usize, y1: usize| {
            (y0..y1).any(|y| (x0..x1).any(|x| data[y * stride + x * 4] < 128))
        };
        // Ink inside the first line's box, none above the top margin.
        assert!(dark(72, 72, 160, 86), "no text drawn in the first line box");
        assert!(!dark(0, 0, w as usize, 70), "ink above the top margin");
    }

    /// Proportional line spacing scales a line's text, not an inline
    /// picture on it: at 150% a line holding a 100pt chart is the chart and
    /// half a line of text tall, as Writer lays it out (measured: 6.9pt more
    /// than at 100% for 12pt text), not half as tall again as the chart.
    #[test]
    fn proportional_spacing_scales_the_text_not_an_inline_picture() {
        use crate::model::{Run, RunStyle};
        let heights = |spacing: f32| {
            let mut d = doc(3, "x");
            d.paragraphs[1].style.line_spacing = spacing;
            d.paragraphs[1].runs = vec![Run { text: String::new(), style: RunStyle { image: Some("/nonexistent.png".into()), image_extent_emu: Some((914_400, 100 * 12_700)), ..Default::default() } }];
            let t = Typeset::new(d, LayoutOptions::default());
            let tops: Vec<f64> = t.tree().pages[0].lines().map(|l| match l { Item::Line { top_pt, .. } => *top_pt, _ => 0.0 }).collect();
            tops[2] - tops[1]
        };
        let text_line = {
            let t = Typeset::new(doc(2, "x"), LayoutOptions::default());
            let tops: Vec<f64> = t.tree().pages[0].lines().map(|l| match l { Item::Line { top_pt, .. } => *top_pt, _ => 0.0 }).collect();
            tops[1] - tops[0]
        };
        let (single, half_again) = (heights(1.0), heights(1.5));
        assert!(single >= 100.0, "the picture's line is at least the picture: {single}");
        assert!((half_again - single - text_line / 2.0).abs() < 0.01, "150% adds half a text line ({}), not half the picture: {single} -> {half_again}", text_line / 2.0);
    }

    /// Only a run that asks for kerning is kerned, as Writer and Word draw
    /// it: "AVAVAV" in Liberation Sans is narrower kerned.
    #[test]
    /// Text set at 105% (ODF's `style:text-scale`) is drawn 5% wider, as
    /// Writer draws it, and wraps as much sooner (#2530).
    fn stretched_text_is_wider_and_wraps_sooner() {
        let opts = LayoutOptions::default();
        let shaper = PangoShaper::new();
        let lines = |pct: Option<u16>, text: &str, width_pt: f64| {
            let style = crate::model::RunStyle { text_scale_pct: pct, bold: true, font_family: Some("Liberation Sans".into()), ..Default::default() };
            let runs = [Run { text: text.into(), style }];
            let req = ShapeRequest {
                runs: &runs,
                heading: None,
                code: false,
                look: Look::Body,
                alignment: Alignment::Left,
                width_pt,
                first_line_indent_pt: 0.0,
                tab_stops: Vec::new(),
                right_tab: false,
                defaults: &opts,
            };
            line_boxes(&shaper.layout(&req), 0.0, crate::layout::text_scale(&runs))
        };
        let plain = lines(None, "PARTICULARS OF VESSEL", 400.0)[0].width_pt;
        let wide = lines(Some(105), "PARTICULARS OF VESSEL", 400.0)[0].width_pt;
        assert!((wide - plain * 1.05).abs() < 0.5, "plain {plain} wide {wide}");
        // A box the plain line just fits: stretched, it no longer does.
        assert_eq!(lines(None, "PARTICULARS OF VESSEL", plain + 1.0).len(), 1);
        assert_eq!(lines(Some(105), "PARTICULARS OF VESSEL", plain + 1.0).len(), 2);
    }

    #[test]
    /// A justified line in a Word 2013 file may shrink its spaces by a
    /// quarter to keep one more word, as Writer lays it out; its last line
    /// keeps whole spaces (#2526).
    fn a_justified_line_may_shrink_its_spaces_to_fit() {
        let shaper = PangoShaper::new();
        let text = "a b c d e f g h i j k";
        let style = crate::model::RunStyle { font_family: Some("Liberation Sans".into()), ..Default::default() };
        let runs = [Run { text: format!("{text} XXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX"), style: style.clone() }];
        let natural = {
            let opts = LayoutOptions { font_family: "Liberation Sans".into(), ..LayoutOptions::default() };
            let one = [Run { text: text.into(), style: style.clone() }];
            let req = ShapeRequest { runs: &one, heading: None, code: false, look: Look::Body, alignment: Alignment::Left, width_pt: 400.0, first_line_indent_pt: 0.0, tab_stops: Vec::new(), right_tab: false, defaults: &opts };
            line_boxes(&shaper.layout(&req), 0.0, 1.0)[0].width_pt
        };
        let space = 569.0 / 2048.0 * 12.0;
        // Narrower than the words with whole spaces, wider than with every
        // space a quarter narrower.
        let width = natural - 10.0 * space * 0.2;
        let first_line = |shrinks: bool, alignment: Alignment| {
            let opts = LayoutOptions { font_family: "Liberation Sans".into(), justify_shrinks: shrinks, ..LayoutOptions::default() };
            let req = ShapeRequest { runs: &runs, heading: None, code: false, look: Look::Body, alignment, width_pt: width, first_line_indent_pt: 0.0, tab_stops: Vec::new(), right_tab: false, defaults: &opts };
            let layout = shaper.layout(&req);
            let line = layout.line_readonly(0).unwrap();
            layout.text()[..(line.start_index() + line.length()) as usize].trim_end().to_string()
        };
        assert_eq!(first_line(true, Alignment::Justify), text, "kept on the line by shrinking");
        assert_eq!(first_line(false, Alignment::Justify), "a b c d e f g h i j", "an older file wraps it");
        assert_eq!(first_line(true, Alignment::Left), "a b c d e f g h i j", "only a justified line shrinks");
        // A last line that fits with whole spaces has them.
        let opts = LayoutOptions { font_family: "Liberation Sans".into(), justify_shrinks: true, ..LayoutOptions::default() };
        let last = [Run { text: text.into(), style }];
        let req = ShapeRequest { runs: &last, heading: None, code: false, look: Look::Body, alignment: Alignment::Justify, width_pt: 400.0, first_line_indent_pt: 0.0, tab_stops: Vec::new(), right_tab: false, defaults: &opts };
        let w = line_boxes(&shaper.layout(&req), 0.0, 1.0)[0].width_pt;
        assert!((w - natural).abs() < 0.01, "last line {w} natural {natural}");
    }

    #[test]
    fn only_a_kerned_run_is_kerned() {
        let opts = LayoutOptions::default();
        let shaper = PangoShaper::new();
        let width = |kerned: bool| {
            let style = crate::model::RunStyle { kerned, font_family: Some("Liberation Sans".into()), ..Default::default() };
            let runs = [Run { text: "AVAVAV".into(), style }];
            let req = ShapeRequest {
                runs: &runs,
                heading: None,
                code: false,
                look: Look::Body,
                alignment: Alignment::Left,
                width_pt: 400.0,
                first_line_indent_pt: 0.0,
                tab_stops: Vec::new(),
                right_tab: false,
                defaults: &opts,
            };
            line_boxes(&shaper.layout(&req), 0.0, 1.0)[0].width_pt
        };
        assert!(width(true) + 1.0 < width(false), "kerned {} unkerned {}", width(true), width(false));
    }

    /// A tab that would reach the margin starts the next line, as Writer
    /// and Word lay it out, rather than hanging at the end of this one: the
    /// audit-committee minutes' "appointed on 1 <tab>February" wrapped each
    /// line after it a word late. However far along the tab falls, no
    /// wrapped line ends in it, and some placement moves it down a line.
    #[test]
    fn a_tab_that_reaches_the_margin_starts_the_next_line() {
        let opts = LayoutOptions::default();
        let shaper = PangoShaper::new();
        let mut carried = 0;
        for n in 1..40 {
            let text = format!("{}\tafter the tab", "word ".repeat(n));
            let runs = [Run::plain(text.clone())];
            let stops = (1..6).map(|i| crate::model::TabStop::left(36.0 * f64::from(i))).collect();
            let req = ShapeRequest {
                runs: &runs,
                heading: None,
                code: false,
                look: Look::Body,
                alignment: Alignment::Left,
                width_pt: 200.0,
                first_line_indent_pt: 0.0,
                tab_stops: stops,
                right_tab: false,
                defaults: &opts,
            };
            let lines = line_boxes(&shaper.layout(&req), 0.0, 1.0);
            let chars: Vec<char> = text.chars().collect();
            for l in &lines[..lines.len() - 1] {
                assert_ne!(chars[l.end - 1], '\t', "a wrapped line ends in the tab ({n} words): {lines:?}");
            }
            carried += lines.iter().skip(1).filter(|l| chars[l.start] == '\t').count();
        }
        assert!(carried > 0, "no placement carried the tab to the next line");
    }

    /// A line is a whole number of twips tall, rounded as Writer rounds it:
    /// 10pt DejaVu Sans (232.8 twips) is drawn 11.65pt, as LibreOffice
    /// spaces its lines.
    #[test]
    fn a_line_is_a_whole_number_of_twips() {
        let opts = LayoutOptions::default();
        let mut shaper = PangoShaper::new();
        let style = crate::model::RunStyle { font_family: Some("DejaVu Sans".into()), font_size_hp: Some(20), ..Default::default() };
        let runs = [Run { text: "word ".repeat(80), style }];
        let req = ShapeRequest {
            runs: &runs,
            heading: None,
            code: false,
            look: Look::Body,
            alignment: Alignment::Left,
            width_pt: 300.0,
            first_line_indent_pt: 0.0,
            tab_stops: Vec::new(),
            right_tab: false,
            defaults: &opts,
        };
        let lines = Shaper::shape(&mut shaper, &req);
        assert!(lines.len() > 2);
        for l in &lines {
            let h = l.ascent_pt + l.descent_pt;
            assert!((h - 11.65).abs() < 1e-9, "{h}");
        }
    }

    /// A paragraph holding only a floating picture or text box is as tall
    /// as an empty one, as in Writer and Word: it used to be half a point
    /// tall, which drew the opt-out form's labels up against the answer
    /// boxes their paragraphs float.
    #[test]
    fn a_paragraph_holding_only_a_floating_object_is_a_line_tall() {
        use crate::model::{ImageAnchor, Run, RunStyle, TextBox};
        let heights = |runs: Vec<Run>| {
            let mut d = doc(3, "x");
            d.paragraphs[1].runs = runs;
            let t = Typeset::new(d, LayoutOptions::default());
            t.tree().pages[0].lines().map(|l| match l { Item::Line { height_pt, .. } => *height_pt, _ => 0.0 }).collect::<Vec<f64>>()
        };
        let empty = heights(vec![Run::plain("")]);
        let boxed = Run { text: String::new(), style: RunStyle { text_box: Some(Box::new(TextBox { extent_emu: (914_400, 914_400), ..Default::default() })), image_anchor: Some(ImageAnchor::default()), ..Default::default() } };
        let picture = Run { text: String::new(), style: RunStyle { image: Some("/nonexistent.png".into()), image_extent_emu: Some((914_400, 914_400)), image_anchor: Some(ImageAnchor::default()), ..Default::default() } };
        assert_eq!(heights(vec![boxed]), empty, "a text box's paragraph");
        assert_eq!(heights(vec![picture.clone()]), empty, "a floating picture's");
        // Sized by its mark, the line is that mark's blank line: font too.
        let mark = RunStyle { font_size_hp: Some(56), font_family: Some("Liberation Mono".into()), ..Default::default() };
        let blank = heights(vec![Run { text: String::new(), style: mark.clone() }]);
        let marked = Run { style: RunStyle { font_size_hp: mark.font_size_hp, font_family: mark.font_family.clone(), ..picture.style }, ..picture };
        assert_eq!(heights(vec![marked]), blank, "a picture's paragraph with a 28pt mono mark");
    }

    /// A text box is drawn as Writer draws one: its fill, its rule and its
    /// text inside its padding, where the tree puts it.
    #[test]
    fn the_painter_draws_a_text_box_filled_ruled_and_written() {
        use crate::model::{AnchorFrame, BoxRule, ImageAnchor, Run, RunStyle, TextBox};
        let mut d = doc(1, "x");
        d.paragraphs[0].runs.push(Run {
            text: String::new(),
            style: RunStyle {
                text_box: Some(Box::new(TextBox {
                    extent_emu: (200 * 12_700, 60 * 12_700),
                    border: Some(BoxRule { width_emu: 2 * 12_700, color: "000000".into() }),
                    fill: Some("FFFF00".into()),
                    padding_emu: [6 * 12_700; 4],
                    text: "Inside the box\nand a second line".into(),
                })),
                image_anchor: Some(ImageAnchor { h_from: AnchorFrame::Page, x_emu: 200 * 12_700, v_from: AnchorFrame::Page, y_emu: 300 * 12_700, ..Default::default() }),
                ..Default::default()
            },
        });
        let typeset = Typeset::new(d, LayoutOptions::default());
        let page = &typeset.tree().pages[0];
        let (w, h) = (page.width_pt.ceil() as i32, page.height_pt.ceil() as i32);
        let surface = cairo::ImageSurface::create(cairo::Format::Rgb24, w, h).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            typeset.draw_page(&cr, 0);
        }
        surface.flush();
        let stride = surface.stride() as usize;
        let data = surface.take_data().unwrap();
        // Rgb24 is B, G, R, X in memory.
        let px = |x: usize, y: usize| (data[y * stride + x * 4 + 2], data[y * stride + x * 4 + 1], data[y * stride + x * 4]);
        let dark = |x0: usize, y0: usize, x1: usize, y1: usize| (y0..y1).filter(|&y| (x0..x1).any(|x| px(x, y).0 < 128)).count();
        assert_eq!(px(201, 330), (0, 0, 0), "its rule on the left edge");
        assert_eq!(px(398, 330), (0, 0, 0), "and the right");
        assert_eq!(px(390, 355), (255, 255, 0), "filled inside");
        assert_eq!(px(195, 330), (255, 255, 255), "nothing outside it");
        assert!(dark(208, 306, 392, 320) > 4, "its first line inside the padding");
        assert!(dark(208, 320, 392, 340) > 4, "and its second below it");
        assert_eq!(dark(0, 0, w as usize, 70), 0, "no ink above the top margin");
    }

    /// Clicking a laid-out character finds it, and its caret is drawn where
    /// the click was: hit-testing and caret placement are inverse.
    #[test]
    fn hit_test_and_caret_are_inverse() {
        let text = "The quick brown fox jumps over the lazy dog. ".repeat(6);
        let mut d = doc(4, text.trim_end());
        d.paragraphs[1].style.alignment = crate::model::Alignment::Center;
        // Stretched text, drawn wider than shaped (#2530).
        d.paragraphs[3].style.alignment = crate::model::Alignment::Center;
        d.paragraphs[3].runs[0].style.text_scale_pct = Some(120);
        let t = Typeset::new(d, LayoutOptions::default());
        for (para, offset) in [(0, 0), (0, 10), (0, 100), (1, 57), (2, 200), (3, 0), (3, 57), (3, 200)] {
            let c = t.caret(TextPos { para, offset }).expect("a caret");
            let hit = t.hit_test(c.page, c.x_pt + 0.1, c.top_pt + c.height_pt / 2.0).expect("a hit");
            assert_eq!(hit, TextPos { para, offset }, "caret {c:?}");
        }
        // A click in the left margin lands at the start of that line; one
        // far below the text, on the last line.
        let first = t.caret(TextPos { para: 0, offset: 0 }).unwrap();
        assert_eq!(t.hit_test(0, 10.0, first.top_pt + 2.0), Some(TextPos { para: 0, offset: 0 }));
        let below = t.hit_test(0, 1000.0, 800.0).unwrap();
        assert_eq!(below.para, 3);
        // The caret at the end of a paragraph is after its last char.
        let len = t.layout_len(3);
        let end = t.caret(TextPos { para: 3, offset: len }).unwrap();
        let before = t.caret(TextPos { para: 3, offset: len - 1 }).unwrap();
        assert!(end.x_pt > before.x_pt);
    }

    #[test]
    fn a_selection_covers_whole_lines_between_its_ends() {
        let text = "The quick brown fox jumps over the lazy dog. ".repeat(6);
        let t = Typeset::new(doc(2, text.trim_end()), LayoutOptions::default());
        let rects = t.selection_rects(TextPos { para: 0, offset: 4 }, TextPos { para: 1, offset: 9 });
        let lines0 = t.tree().pages[0].lines().filter(|i| matches!(i, Item::Line { source: Source::Paragraph(0), .. })).count();
        assert_eq!(rects.len(), lines0 + 1, "every line of the first paragraph, and one of the second");
        assert!(rects[0].1 > 72.0, "starts after 'The '");
        assert!(rects.iter().all(|r| r.3 > 0.0));
        // Reversed ends select the same text.
        assert_eq!(rects, t.selection_rects(TextPos { para: 1, offset: 9 }, TextPos { para: 0, offset: 4 }));
    }

    /// A misspelling's underline sits under its word, on its line's
    /// baseline, as wide as the word: one span per line it is on (#1894).
    #[test]
    fn an_error_underline_spans_its_word_on_the_baseline() {
        let t = Typeset::new(doc(1, "teh quik brown fox"), LayoutOptions::default());
        let word = t.selection_rects(TextPos { para: 0, offset: 4 }, TextPos { para: 0, offset: 8 });
        let spans = t.error_underlines(TextPos { para: 0, offset: 4 }, TextPos { para: 0, offset: 8 });
        assert_eq!(spans.len(), 1, "one line: {spans:?}");
        let (page, x, baseline, w) = spans[0];
        let (rpage, rx, top, rw, h) = word[0];
        assert_eq!((page, x, w), (rpage, rx, rw), "under exactly the word 'quik'");
        assert!(baseline > top && baseline < top + h, "on the line's baseline: {top} {baseline} {h}");
        assert!(t.error_underlines(TextPos { para: 0, offset: 4 }, TextPos { para: 0, offset: 4 }).is_empty(), "an empty range has no underline");
        // A word broken across lines gets a span on each.
        let long = "word ".repeat(40) + "misspeled";
        let t = Typeset::new(doc(2, &long), LayoutOptions::default());
        let spans = t.error_underlines(TextPos { para: 0, offset: 0 }, TextPos { para: 1, offset: 3 });
        assert!(spans.len() >= 3, "every line of the first paragraph and one of the second: {}", spans.len());
        assert!(spans.iter().all(|s| s.3 > 0.0));
    }

    #[test]
    fn url_paths_wrap_at_hyphens_instead_of_slashes() {
        let text = "glossary https://www.gov.uk/guidance/housing-statistics-and-england-housing-survey-glossary/a-to-z";
        let p = crate::model::Paragraph {
            runs: vec![crate::model::Run::plain(text)],
            ..Default::default()
        };
        let opts = LayoutOptions { font_family: "Liberation Sans".into(), font_size_pt: 11.0, ..Default::default() };
        let mut shaper = PangoShaper::new();
        let prefix = crate::model::Paragraph {
            runs: vec![crate::model::Run::plain("https://www.gov.uk/guidance/housing-")],
            ..Default::default()
        };
        // Measure the font actually available, so the test exercises the
        // break policy rather than depending on Carlito being installed.
        let width = shaper.shape(&super::super::paragraph_request(&prefix, 1000.0, &opts))[0].width_pt + 0.05;
        let req = super::super::paragraph_request(&p, width, &opts);
        let lines = shaper.shape(&req);
        let chars: Vec<_> = text.chars().collect();
        let strings: Vec<String> = lines.iter().map(|l| chars[l.start..l.end].iter().collect()).collect();
        assert_eq!(strings[0].trim_end(), "glossary", "the URL starts on its own line: {strings:?}");
        assert!(strings[1].ends_with("housing-"), "hyphens remain break opportunities: {strings:?}");
        assert_eq!(strings.concat(), text, "shaping preserves text offsets");

        // A path without hyphens still wraps at characters when it is
        // wider than the column, including beside multibyte text.
        let p = crate::model::Paragraph {
            runs: vec![crate::model::Run::plain("é https://example.org/abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyz")],
            ..Default::default()
        };
        let lines = shaper.shape(&super::super::paragraph_request(&p, 90.0, &opts));
        assert!(lines.len() > 2);
        assert!(lines.iter().all(|l| l.width_pt <= 90.1));
        assert_eq!(lines.last().unwrap().end, p.text().chars().count());
    }

    /// A paragraph's trailing space hangs past the margin: a last line
    /// that fits without it is not wrapped a word early (render-lab
    /// letters/indents).
    #[test]
    fn a_trailing_space_does_not_wrap_the_last_line() {
        let opts = LayoutOptions::default();
        let line = "lazy dog. Pack my box with five dozen liquor jugs. How vexingly quick daft zebras jump.";
        let mut shaper = PangoShaper::new();
        let runs = [crate::model::Run::plain(line)];
        fn req<'a>(runs: &'a [crate::model::Run], w: f64, opts: &'a LayoutOptions) -> ShapeRequest<'a> {
            ShapeRequest {
                runs,
                heading: None,
                code: false,
                look: Look::Body,
                alignment: Alignment::Left,
                width_pt: w,
                first_line_indent_pt: 0.0,
                tab_stops: Vec::new(),
                right_tab: false,
                defaults: opts,
            }
        }
        let width = shaper.shape(&req(&runs, 1000.0, &opts))[0].width_pt;
        let spaced = [crate::model::Run::plain(format!("{line} "))];
        let lines = shaper.shape(&req(&spaced, width + 0.05, &opts));
        assert_eq!(lines.len(), 1, "the trailing space wrapped the line");
        assert!(lines[0].natural_height() > 10.0);
        // A paragraph of spaces only keeps its line height.
        let blank = [crate::model::Run::plain("   ")];
        assert!(shaper.shape(&req(&blank, 100.0, &opts))[0].natural_height() > 10.0);
    }

    /// Updating after an edit re-shapes the edited paragraph only, and
    /// draws and hit-tests the same as a fresh layout.
    #[test]
    fn update_reshapes_only_what_changed() {
        let text = "The quick brown fox jumps over the lazy dog. ".repeat(4);
        let mut d = doc(50, text.trim_end());
        let mut t = Typeset::new(d.clone(), LayoutOptions::default());
        let op = crate::edit::typing(&d, crate::edit::paragraph_start(&d, 20) + 3, "abc").unwrap();
        crate::edit::apply(&mut d, &op).unwrap();
        assert_eq!(t.update(d.clone(), LayoutOptions::default()), 1);
        let fresh = Typeset::new(d, LayoutOptions::default());
        assert_eq!(t.tree(), fresh.tree());
        let pos = TextPos { para: 20, offset: 5 };
        assert_eq!(t.caret(pos), fresh.caret(pos));
    }

    /// The PDF is the laid-out pages: as many PDF pages as the tree has,
    /// each at the page's size in points. (The render lab rasterises this
    /// same PDF and compares it with the on-screen page view pixel by
    /// pixel: `print_agreement`.)
    #[test]
    fn the_pdf_has_the_trees_pages_at_their_size() {
        let geometry = crate::model::PageGeometry { width_pt: 612.0, height_pt: 792.0, ..Default::default() };
        let mut d = doc(120, "One line of body text.");
        d.page = Some(geometry);
        let typeset = Typeset::new(d, LayoutOptions::default());
        let pages = typeset.tree().pages.len();
        assert!(pages >= 3, "120 lines take several pages: {pages}");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.pdf");
        typeset.write_pdf(&path).expect("write pdf");
        let bytes = std::fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        let page_objects = text.matches("/Type /Page").count() - text.matches("/Type /Pages").count();
        assert_eq!(page_objects, pages, "one PDF page per laid-out page");
        assert!(text.contains("/MediaBox [ 0 0 612 792 ]"), "pages keep their size in points");
    }

    /// A family nothing provides is reported on the pages that ask for it,
    /// and only there: Pango substitutes silently, so the export names the
    /// substituting family per page instead of failing (LET-004). Only the
    /// fixture's own missing face is asserted — the runner's installed
    /// faces are its business.
    #[test]
    fn missing_fonts_name_the_substituting_family_per_page() {
        let text = "The quick brown fox jumps over the lazy dog. ".repeat(4);
        let mut d = doc(40, text.trim_end());
        d.paragraphs[0].runs[0].style.font_family = Some("No Such Family XYZ".into());
        let t = Typeset::new(d, LayoutOptions::default());
        assert!(t.tree().pages.len() >= 2, "the document runs to several pages");
        let missing = t.missing_fonts_by_page();
        assert_eq!(missing.len(), t.tree().pages.len());
        assert!(missing[0].contains(&"No Such Family XYZ".to_string()), "page 1 names its missing face: {missing:?}");
        for rest in &missing[1..] {
            assert!(!rest.contains(&"No Such Family XYZ".to_string()), "no other page asks for it: {missing:?}");
        }
    }

    /// Combining marks shape with their base character through the
    /// shared shaper: the caret steps over the cluster, never into it.
    #[test]
    fn combining_marks_shape_with_their_base_character() {
        // "e" plus a combining acute: two chars, one cluster.
        let d = doc(1, "cafe\u{301} au lait");
        let t = Typeset::new(d, LayoutOptions::default());
        assert_eq!(t.tree().pages[0].lines().count(), 1);
        let before = t.caret(TextPos { para: 0, offset: 3 }).expect("caret before the cluster");
        let after = t.caret(TextPos { para: 0, offset: 5 }).expect("caret after the cluster");
        assert!(after.x_pt > before.x_pt, "the cluster takes room: {} -> {}", before.x_pt, after.x_pt);
    }

    /// CJK text shapes through the shared shaper without panic — in a
    /// face Pango substitutes where none is installed — and the caret
    /// advances across it.
    #[test]
    fn cjk_text_shapes_and_takes_caret_steps() {
        let d = doc(1, "日本語のテスト");
        let t = Typeset::new(d, LayoutOptions::default());
        assert_eq!(t.tree().pages.len(), 1);
        assert_eq!(t.tree().pages[0].lines().count(), 1);
        let start = t.caret(TextPos { para: 0, offset: 0 }).expect("caret at the start");
        let end = t.caret(TextPos { para: 0, offset: 7 }).expect("caret at the end");
        assert!(end.x_pt > start.x_pt + 10.0, "seven CJK characters take room: {} -> {}", start.x_pt, end.x_pt);
    }

    /// A line's gap is its text's own font's: 14pt Liberation Sans in a
    /// document whose body font is 11pt Carlito stands as tall
    /// as it does in a Liberation Sans 14pt document (Writer measures the
    /// line by the text's font; `real-salary-template`'s Arial lines were
    /// a line gap short each).
    #[test]
    fn a_lines_gap_is_its_texts_own_fonts() {
        let height = |d: Document, o: LayoutOptions| -> f64 {
            let t = Typeset::new(d, o);
            t.tree().pages[0].items.iter().find_map(|i| match i { Item::Line { height_pt, .. } => Some(*height_pt), _ => None }).unwrap()
        };
        let mut styled = doc(1, "");
        styled.paragraphs[0].runs = vec![Run {
            text: "Arial text".into(),
            style: crate::model::RunStyle { font_family: Some("Liberation Sans".into()), font_size_hp: Some(28), ..Default::default() },
        }];
        let in_carlito = height(styled, LayoutOptions { font_family: "Carlito".into(), font_size_pt: 11.0, ..Default::default() });
        let native = height(doc(1, "Arial text"), LayoutOptions { font_family: "Liberation Sans".into(), font_size_pt: 14.0, ..Default::default() });
        assert!((in_carlito - native).abs() < 0.05, "{in_carlito} vs {native}");
    }

    /// A blank paragraph is as tall as its own empty run's font (an
    /// imported 14pt blank line), not the body size.
    #[test]
    fn a_blank_paragraph_is_as_tall_as_its_own_font() {
        let mut d = doc(2, "");
        d.paragraphs[0].runs = vec![];
        d.paragraphs[1].runs = vec![Run { text: String::new(), style: crate::model::RunStyle { font_size_hp: Some(56), ..Default::default() } }];
        let t = Typeset::new(d, LayoutOptions::default());
        let h: Vec<f64> = t.tree().pages[0]
            .items
            .iter()
            .filter_map(|i| match i { Item::Line { height_pt, .. } => Some(*height_pt), _ => None })
            .collect();
        assert!(h[1] > h[0] * 2.0, "a 28pt blank line under a 12pt one: {h:?}");
        // A blank heading is its own run's size too, not its level's: the
        // vessel declaration's answer box holds two blank 11pt Heading 3s.
        let mut d = doc(2, "");
        for p in &mut d.paragraphs {
            p.style.heading = Some(3);
            p.runs = vec![Run { text: String::new(), style: crate::model::RunStyle { font_size_hp: Some(22), ..Default::default() } }];
        }
        d.paragraphs[1].runs[0].style.font_size_hp = None;
        let t = Typeset::new(d, LayoutOptions::default());
        let h: Vec<f64> = t.tree().pages[0].items.iter().filter_map(|i| match i { Item::Line { height_pt, .. } => Some(*height_pt), _ => None }).collect();
        assert!(h[0] < h[1], "an 11pt blank heading under its level's size: {h:?}");
    }

    /// Tab leaders and paragraph boxes draw without panic: leaders
    /// across the tab's gap, the box under the text.
    #[test]
    fn tab_leaders_and_paragraph_boxes_draw() {
        let mut d = doc(1, "one\ttwo");
        d.paragraphs[0].style.tab_stops_pt = vec![crate::model::TabStop {
            pos_pt: 200.0,
            align: crate::model::TabAlign::Left,
            leader: crate::model::TabLeader::Dot,
        }];
        d.paragraphs[0].style.shading = Some("D9D9D9".into());
        let t = Typeset::new(d, LayoutOptions::default());
        let page = &t.tree().pages[0];
        assert!(page.items.iter().any(|i| matches!(i, Item::ParaBox { .. })), "a box under the shaded line");
        let surface = cairo::ImageSurface::create(cairo::Format::Rgb24, page.width_pt as i32, page.height_pt as i32).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.paint().unwrap();
        t.draw_page(&cr, 0);
    }

    /// Two paragraphs in one box are one unbroken fill at any zoom.
    #[test]
    fn joined_paragraph_boxes_leave_no_hairline() {
        let mut d = Document::from_plain_text("one\ntwo");
        let side = Some(crate::model::ParaBorder { style: crate::model::BorderStyle::Single, color: "000000".into(), width_pt: 3.0, space_pt: 4.0 });
        for p in &mut d.paragraphs {
            p.style.shading = Some("000000".into());
            p.style.borders.left.clone_from(&side);
            p.runs[0].text = " ".into();
        }
        let t = Typeset::new(d, LayoutOptions::default());
        let boxes: Vec<(f64, f64, f64)> =
            t.tree().pages[0].items.iter().filter_map(|i| match i { Item::ParaBox { x_pt, y_pt, height_pt, .. } => Some((*x_pt, *y_pt, *height_pt)), _ => None }).collect();
        assert_eq!(boxes.len(), 2);
        for zoom in [0.67, 1.0, 1.1, 1.33, 1.7] {
            let mut surface = cairo::ImageSurface::create(cairo::Format::Rgb24, 400, 400).unwrap();
            {
                let cr = cairo::Context::new(&surface).unwrap();
                cr.set_source_rgb(1.0, 1.0, 1.0);
                cr.paint().unwrap();
                cr.scale(zoom, zoom);
                t.draw_page(&cr, 0);
            }
            let stride = surface.stride() as usize;
            let data = surface.data().unwrap();
            let x = ((boxes[0].0 + 20.0) * zoom) as usize;
            let (from, to) = (boxes[0].1 * zoom, (boxes[1].1 + boxes[1].2) * zoom);
            for row in from.ceil() as usize + 1..to.floor() as usize - 1 {
                assert_eq!(data[row * stride + x * 4], 0, "row {row} at zoom {zoom}");
            }
        }
    }

    /// An underlined word ("mmmm", no descenders) drawn at 8 px per point:
    /// the dark pixel rows below its baseline, inside the word's columns,
    /// with the run's (centre, thickness) from `writer_underline` and the
    /// baseline, all in points.
    fn underline_rows(bold: bool) -> (Vec<usize>, f64, (f64, f64), f64) {
        let mut d = doc(1, "mmmm");
        d.paragraphs[0].runs[0].style.underline = true;
        d.paragraphs[0].runs[0].style.bold = bold;
        let t = Typeset::new(d, LayoutOptions::default());
        let page = &t.tree().pages[0];
        let (baseline, box_width) = page
            .items
            .iter()
            .find_map(|i| match i {
                Item::Line { source: Source::Paragraph(0), baseline_pt, box_width_pt, .. } => Some((*baseline_pt, *box_width_pt)),
                _ => None,
            })
            .unwrap();
        let layout = t.paragraph_layout(0, box_width).unwrap();
        let line = layout.line_readonly(0).unwrap();
        let run = &line.runs()[0];
        let attrs = run.item().analysis().extra_attrs();
        assert!(!attrs.iter().any(|a| a.type_() == pango::AttrType::Underline), "Pango must not draw its own underline too");
        let metrics = run.item().analysis().font().metrics(None);
        let expected = writer_underline(to_pt(metrics.ascent()), to_pt(metrics.descent()));

        let start = t.caret(TextPos { para: 0, offset: 0 }).unwrap();
        let end = t.caret(TextPos { para: 0, offset: 4 }).unwrap();
        let scale = 8.0;
        let (w, h) = ((page.width_pt * scale) as i32, ((baseline + 6.0) * scale) as i32);
        let surface = cairo::ImageSurface::create(cairo::Format::Rgb24, w, h).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            cr.scale(scale, scale);
            t.draw_page(&cr, 0);
        }
        let stride = surface.stride() as usize;
        let data = surface.take_data().unwrap();
        let cols = (start.x_pt * scale) as usize + 2..(end.x_pt * scale) as usize - 2;
        let dark: Vec<usize> = ((baseline * scale) as usize - 4..h as usize)
            .filter(|&y| cols.clone().any(|x| data[y * stride + x * 4] < 128))
            .collect();
        (dark, baseline, expected, scale)
    }

    /// A single underline sits where Writer draws it
    /// (`ImplFontMetricData::ImplInitTextLineSize`): centred half the
    /// descent plus 0.1pt below the baseline, a quarter of the descent
    /// thick. Pango's own sits where the font says, nearer the letters.
    #[test]
    fn the_underline_sits_where_writer_draws_it() {
        let (dark, baseline, (centre, thickness), scale) = underline_rows(false);
        // The rows below the baseline that are ink: the underline alone.
        let below: Vec<usize> = dark.into_iter().filter(|&y| y as f64 >= (baseline + 0.3) * scale).collect();
        assert!(!below.is_empty(), "no underline drawn");
        let (top, bottom) = (below[0] as f64 / scale, (below[below.len() - 1] + 1) as f64 / scale);
        let want = (baseline + centre - thickness / 2.0, baseline + centre + thickness / 2.0);
        assert!((top - want.0).abs() <= 1.0 / scale + 1e-9 && (bottom - want.1).abs() <= 1.0 / scale + 1e-9,
            "underline at {top}..{bottom}pt, Writer draws it at {}..{}pt", want.0, want.1);
        assert_eq!(below.len(), below[below.len() - 1] - below[0] + 1, "one solid rule: {below:?}");
    }

    /// A bold underline does not crowd its letters: paper between the
    /// letters' feet and the rule, as much as Writer leaves (the rule's
    /// centre less half its thickness), whatever the bold face's own
    /// underline position says.
    #[test]
    fn a_bold_underline_leaves_a_gap_under_the_letters() {
        let (dark, baseline, (centre, thickness), scale) = underline_rows(true);
        let base = (baseline * scale) as usize;
        let rule = dark.iter().copied().find(|&y| y > base + 1).expect("an underline below the letters");
        let clear = (base..rule).filter(|y| !dark.contains(y)).count();
        assert!(clear > 0, "no gap between letters and underline: {dark:?}");
        let gap = rule as f64 / scale - baseline;
        assert!(gap >= centre - thickness / 2.0 - 1.0 / scale, "rule {gap}pt under the baseline, Writer leaves {}pt", centre - thickness / 2.0);
    }

    /// On screen, an underline is whole pixel rows of its full colour, as
    /// Writer draws it, wherever the line's baseline falls: at 96 DPI and
    /// a fractional offset, a rule left between two rows came out as two
    /// half-strength grey rows (links in sma-positive-result-call-checklist
    /// read light blue).
    #[test]
    fn an_underline_on_screen_is_solid_pixel_rows() {
        let mut d = doc(1, "mmmm");
        d.paragraphs[0].runs[0].style.underline = true;
        let t = Typeset::new(d, LayoutOptions::default());
        let page = &t.tree().pages[0];
        let baseline = page
            .items
            .iter()
            .find_map(|i| match i {
                Item::Line { source: Source::Paragraph(0), baseline_pt, .. } => Some(*baseline_pt),
                _ => None,
            })
            .unwrap();
        let start = t.caret(TextPos { para: 0, offset: 0 }).unwrap();
        let end = t.caret(TextPos { para: 0, offset: 4 }).unwrap();
        let scale = 96.0 / 72.0;
        // Straight onto pixels, and as the page view draws: into a GTK
        // Cairo node's recording surface, replayed onto pixels.
        for (offset, recorded) in [0.0, 0.25, 0.5, 0.75].into_iter().flat_map(|o| [(o, false), (o, true)]) {
            let (w, h) = ((page.width_pt * scale) as i32, ((baseline + 8.0) * scale) as i32 + 2);
            let surface = cairo::ImageSurface::create(cairo::Format::Rgb24, w, h).unwrap();
            {
                let cr = cairo::Context::new(&surface).unwrap();
                cr.set_source_rgb(1.0, 1.0, 1.0);
                cr.paint().unwrap();
                if recorded {
                    let rec = cairo::RecordingSurface::create(cairo::Content::ColorAlpha, None).unwrap();
                    {
                        let rc = cairo::Context::new(&rec).unwrap();
                        rc.translate(0.0, offset);
                        rc.scale(scale, scale);
                        t.draw_page(&rc, 0);
                    }
                    cr.set_source_surface(&rec, 0.0, 0.0).unwrap();
                    cr.paint().unwrap();
                } else {
                    cr.translate(0.0, offset);
                    cr.scale(scale, scale);
                    t.draw_page(&cr, 0);
                }
            }
            let stride = surface.stride() as usize;
            let data = surface.take_data().unwrap();
            let cols = (start.x_pt * scale) as usize + 2..(end.x_pt * scale) as usize - 2;
            let below = ((baseline + 0.5) * scale + offset).ceil() as usize..h as usize;
            // Rows where the rule is: every column of the word inked.
            let rule: Vec<usize> = below.filter(|&y| cols.clone().all(|x| data[y * stride + x * 4] < 200)).collect();
            assert!(!rule.is_empty(), "offset {offset} (recorded: {recorded}): no underline row");
            for &y in &rule {
                let darkest = cols.clone().map(|x| data[y * stride + x * 4]).max().unwrap();
                assert!(darkest < 40, "offset {offset} (recorded: {recorded}): underline row {y} is grey ({darkest}), not solid");
            }
        }
    }

    /// Writer's underline numbers, in its tenths of a point: Liberation
    /// Serif 12pt (ascent 10.9, descent 2.6) and a font with no descent.
    #[test]
    fn writer_underline_follows_vcl_arithmetic() {
        assert_eq!(writer_underline(10.9, 2.6), (1.4, 0.7));
        // No descent: a tenth of the ascent stands in for it.
        assert_eq!(writer_underline(10.0, 0.0), (0.6, 0.3));
    }

    /// A dot leader as Writer fills it: whole dots packed at their own
    /// advance from the tab's start (render-lab `letters/tab-leaders`),
    /// not spaced out and pulled back from the text.
    #[test]
    fn dot_leaders_pack_from_the_tab_start() {
        let mut d = doc(1, "one\ttwo");
        d.paragraphs[0].style.tab_stops_pt = vec![crate::model::TabStop {
            pos_pt: 300.0,
            align: crate::model::TabAlign::Right,
            leader: crate::model::TabLeader::Dot,
        }];
        let t = Typeset::new(d, LayoutOptions::default());
        let page = &t.tree().pages[0];
        let tab = t.caret(TextPos { para: 0, offset: 3 }).unwrap();
        let two = t.caret(TextPos { para: 0, offset: 4 }).unwrap();
        // Drawn at 8 px per point, so a dot's advance is many pixels.
        let scale = 8.0;
        let (w, h) = ((page.width_pt * scale) as i32, ((tab.top_pt + tab.height_pt + 2.0) * scale) as i32);
        let surface = cairo::ImageSurface::create(cairo::Format::Rgb24, w, h).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            cr.scale(scale, scale);
            t.draw_page(&cr, 0);
        }
        let stride = surface.stride() as usize;
        let data = surface.take_data().unwrap();
        let rows = (tab.top_pt * scale) as usize..((tab.top_pt + tab.height_pt) * scale) as usize;
        let inked = |x: usize| rows.clone().any(|y| data[y * stride + x * 4] < 128);
        // Dot starts (ink after paper) between the tab and the next word.
        let (from, to) = ((tab.x_pt * scale) as usize + 1, (two.x_pt * scale) as usize - 1);
        let starts: Vec<usize> = (from..to).filter(|&x| inked(x) && !inked(x - 1)).collect();
        assert!(starts.len() > 20, "{starts:?}");
        let pitch = (starts[starts.len() - 1] - starts[0]) as f64 / (starts.len() - 1) as f64 / scale;
        let dot = {
            let runs = [Run::plain(".")];
            let mut req = super::super::paragraph_request(&t.doc.paragraphs[0], 1000.0, &t.opts);
            req.runs = &runs;
            to_pt(t.shaper.layout(&req).line_readonly(0).unwrap().index_to_x(1, false))
        };
        assert!((pitch - dot).abs() < 0.1, "dots every {pitch}pt, a dot is {dot}pt");
        assert!((starts[0] as f64 / scale - tab.x_pt) < dot, "the first dot opens the gap: {} vs {}", starts[0] as f64 / scale, tab.x_pt);
    }
}
