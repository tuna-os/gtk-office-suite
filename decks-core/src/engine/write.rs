// write.rs — pptx writing: write_pptx_bytes + shape writers.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Split out of engine.rs (issue #247).

use super::model::*;
use super::notes::notes_slide_xml;

use std::fs::File;
use std::io::{Read, Write};
use zip::write::SimpleFileOptions;
use quick_xml::events::{Event, BytesStart, BytesEnd, BytesDecl, BytesText};
use quick_xml::Writer;
use suite_common_core::document::{LinkPaint, Run, RunStyle};
use super::text_body::{Anchor, Bullet, Insets, MarkerSize, ParaAlign, ParaStyle, Spacing, TextBody};

/// A slide's text hyperlinks: each link target's relationship id
/// (#1998). A run whose target is missing here (a master's or layout's,
/// which keep no links) is written unlinked.
type LinkRels = std::collections::HashMap<String, String>;

/// Where a shape sits and how far it is turned — the bounding box in points
/// plus a rotation in degrees.
///
/// Grouped rather than passed as five loose `f64`s because threading
/// rotation through made three of these writers exceed clippy's argument
/// limit, and the honest fix for "too many arguments" is fewer arguments,
/// not an `allow` (two of them carried one already). A named box also stops
/// the circle call site being read as a centre: `Placement::of_circle`
/// converts once, where the geometry is known.
#[derive(Clone, Copy)]
struct Placement {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    rotation: f64,
}

impl Placement {
    /// A circle's model form is a centre and a radius; its `a:xfrm` is the
    /// bounding box, like every other shape's.
    fn of_circle(cx: f64, cy: f64, r: f64, rotation: f64) -> Self {
        Placement { x: cx - r, y: cy - r, w: 2.0 * r, h: 2.0 * r, rotation }
    }
}

/// Emit a shape's `a:xfrm`: position, size, and rotation when there is any.
///
/// Four call sites wrote these six lines identically, which is how rotation
/// came to be missing from all of them at once — the model has carried a
/// `rotation` for every object since the rotate gesture landed, and the pptx
/// writer emitted none of it while the odp writer did. Rotating a shape and
/// saving as pptx (the format an unsaved deck defaults to, so also the format
/// its crash snapshot uses) silently discarded the rotation.
///
/// OOXML measures `rot` in sixtieth-thousandths of a degree, positive
/// clockwise, and omits the attribute entirely for an unrotated shape —
/// writing `rot="0"` everywhere would be valid but would rewrite every
/// existing file's shapes on the next save for no reason.
fn write_xfrm<W: std::io::Write>(
    writer: &mut Writer<W>,
    at: Placement,
) -> Result<(), quick_xml::Error> {
    write_xfrm_flipped(writer, at, (false, false))
}

/// `a:xfrm`, mirrored as `(flip_h, flip_v)` say.
fn write_xfrm_flipped<W: std::io::Write>(
    writer: &mut Writer<W>,
    at: Placement,
    (flip_h, flip_v): (bool, bool),
) -> Result<(), quick_xml::Error> {
    let Placement { x, y, w, h, rotation } = at;
    let mut xfrm = BytesStart::new("a:xfrm");
    if rotation.is_finite() && rotation.abs() > f64::EPSILON {
        let rot = (rotation.rem_euclid(360.0) * 60_000.0).round() as i64;
        if rot != 0 {
            xfrm.push_attribute(("rot", rot.to_string().as_str()));
        }
    }
    if flip_h {
        xfrm.push_attribute(("flipH", "1"));
    }
    if flip_v {
        xfrm.push_attribute(("flipV", "1"));
    }
    writer.write_event(Event::Start(xfrm))?;

    let mut off = BytesStart::new("a:off");
    off.push_attribute(("x", emu(x).as_str()));
    off.push_attribute(("y", emu_y(y).as_str()));
    writer.write_event(Event::Empty(off))?;

    let mut ext = BytesStart::new("a:ext");
    ext.push_attribute(("cx", emu(w).as_str()));
    ext.push_attribute(("cy", emu_y(h).as_str()));
    writer.write_event(Event::Empty(ext))?;

    writer.write_event(Event::End(BytesEnd::new("a:xfrm")))?;
    Ok(())
}

// EMU per model unit across and down, for the deck being written: the
// deck's own size (`Deck.page_size`, DCK-006) over the model's 960x540.
// `write_pptx_bytes` sets it for the length of one write.
thread_local! {
    static TO_EMU: std::cell::Cell<(f64, f64)> = const { std::cell::Cell::new((9525.0, 9525.0)) };
}

/// Sets `TO_EMU` for one write, and puts the default back after it.
struct PageScale;

impl PageScale {
    fn set(deck: &Deck) -> PageScale {
        // The deck's own size (DCK-006): never a first-master fallback.
        let (cx, cy) = deck.page_emu();
        TO_EMU.with(|t| t.set((cx / 960.0, cy / 540.0)));
        PageScale
    }
}

impl Drop for PageScale {
    fn drop(&mut self) {
        TO_EMU.with(|t| t.set((9525.0, 9525.0)));
    }
}

/// The slide size written to `p:sldSz`.
fn slide_size_emu() -> (i64, i64) {
    let (x, y) = TO_EMU.with(|t| t.get());
    ((960.0 * x).round() as i64, (540.0 * y).round() as i64)
}

/// EMU for a length across the slide (or one with no direction), in model
/// units. The readers scale such lengths by the slide's width.
fn emu(v: f64) -> String {
    ((v * TO_EMU.with(|t| t.get().0)).round() as i64).to_string()
}

/// EMU for a length down the slide, in model units.
fn emu_y(v: f64) -> String {
    ((v * TO_EMU.with(|t| t.get().1)).round() as i64).to_string()
}

/// A text size (a font size, a spacing or a bullet size in points), from
/// the model's slide to the file's: the inverse of
/// `SlideScale::text_factor`, which the readers apply.
fn file_size(hp: f64) -> f64 {
    hp * TO_EMU.with(|t| t.get().0) / 9525.0
}

/// `a:bodyPr` with the box's insets and anchor, where they aren't the
/// defaults.
fn write_body_pr<W: std::io::Write>(writer: &mut Writer<W>, body: &TextBody) -> Result<(), quick_xml::Error> {
    let mut b = BytesStart::new("a:bodyPr");
    // `None` is drawn at `Insets::DRAWINGML`, which is DrawingML's own
    // default only on a ten-inch slide: on any other, say it, so the file
    // reopens (here and in PowerPoint) inset as it was drawn.
    let ins = body.insets.or_else(|| {
        let d = Insets::DRAWINGML;
        (emu(d.left) != "91440" || emu_y(d.top) != "45720").then_some(d)
    });
    if let Some(i) = ins {
        b.push_attribute(("lIns", emu(i.left).as_str()));
        b.push_attribute(("tIns", emu_y(i.top).as_str()));
        b.push_attribute(("rIns", emu(i.right).as_str()));
        b.push_attribute(("bIns", emu_y(i.bottom).as_str()));
    }
    // A placeholder states its anchor even at the top: it would inherit
    // its master's (a title's is often the middle).
    if body.anchor != Anchor::Top || body.placeholder.is_some() {
        b.push_attribute(("anchor", body.anchor.to_drawingml()));
    }
    if body.no_wrap {
        b.push_attribute(("wrap", "none"));
    }
    if let Some(turn) = body.turn {
        b.push_attribute(("vert", turn.to_drawingml()));
    }
    if let Some(cols) = body.columns {
        b.push_attribute(("numCol", cols.count.to_string().as_str()));
        if cols.gap > 0.0 {
            b.push_attribute(("spcCol", emu(cols.gap).as_str()));
        }
    }
    let Some(fit) = body.autofit else {
        // A box that grows to hold its text says so: its columns break
        // where the text needs, and a table after it fills its frame.
        if body.grows {
            writer.write_event(Event::Start(b))?;
            writer.write_event(Event::Empty(BytesStart::new("a:spAutoFit")))?;
            writer.write_event(Event::End(BytesEnd::new("a:bodyPr")))?;
        } else {
            writer.write_event(Event::Empty(b))?;
        }
        return Ok(());
    };
    writer.write_event(Event::Start(b))?;
    let mut n = BytesStart::new("a:normAutofit");
    let per = |v: f64| ((v * 100_000.0).round() as i64).to_string();
    if (fit.font_scale - 1.0).abs() > 1e-9 {
        n.push_attribute(("fontScale", per(fit.font_scale).as_str()));
    }
    if fit.line_reduction.abs() > 1e-9 {
        n.push_attribute(("lnSpcReduction", per(fit.line_reduction).as_str()));
    }
    writer.write_event(Event::Empty(n))?;
    writer.write_event(Event::End(BytesEnd::new("a:bodyPr")))?;
    Ok(())
}

/// `a:pPr` for a paragraph whose style isn't the default. Everything is
/// written out, bullets included: the box is written as a plain text box,
/// which inherits none of the placeholder styles it may have been read
/// from.
///
/// A placeholder's paragraphs are always written in full, defaults too: a
/// placeholder inherits its master's body style (bullets, indents), which a
/// plain box of ours never asked for.
fn write_para_pr<W: std::io::Write>(writer: &mut Writer<W>, st: &ParaStyle, placeholder: bool) -> Result<(), quick_xml::Error> {
    // The end mark is written after the runs (`write_end_para`), not here.
    if (ParaStyle { end_run: None, ..st.clone() }) == ParaStyle::default() && !placeholder {
        return Ok(());
    }
    let mut p = BytesStart::new("a:pPr");
    if st.margin_left != 0.0 || placeholder {
        p.push_attribute(("marL", emu(st.margin_left).as_str()));
    }
    if st.margin_right != 0.0 {
        p.push_attribute(("marR", emu(st.margin_right).as_str()));
    }
    if st.level != 0 {
        p.push_attribute(("lvl", st.level.to_string().as_str()));
    }
    // Stating an `indent`, 0 included, can leave tab stops undrawn
    // (`ParaStyle::draws_tab_stops`): a paragraph with stops must not gain
    // one, and keeps the one it had.
    if st.indent != 0.0 || st.indent_stated || (placeholder && st.tab_stops.is_empty()) {
        p.push_attribute(("indent", emu(st.indent).as_str()));
    }
    if st.align != ParaAlign::Left || placeholder {
        p.push_attribute(("algn", st.align.to_drawingml()));
    }
    if let Some(tab) = st.tab_size {
        p.push_attribute(("defTabSz", emu(tab).as_str()));
    }
    writer.write_event(Event::Start(p))?;
    // CT_TextParagraphProperties order: lnSpc, spcBef, spcAft. A stated
    // line spacing is written whatever it is, 100% included.
    if let Some(line) = st.line_spacing {
        let (el, val) = match line {
            Spacing::Units(u) => ("a:spcPts", (file_size(u) * 72.0 / 96.0 * 100.0).round() as i64),
            Spacing::Lines(f) => ("a:spcPct", (f * 100_000.0).round() as i64),
        };
        writer.write_event(Event::Start(BytesStart::new("a:lnSpc")))?;
        let mut e = BytesStart::new(el);
        e.push_attribute(("val", val.to_string().as_str()));
        writer.write_event(Event::Empty(e))?;
        writer.write_event(Event::End(BytesEnd::new("a:lnSpc")))?;
    }
    for (name, sp) in [("a:spcBef", st.space_before), ("a:spcAft", st.space_after)] {
        let (el, val) = match sp {
            Spacing::Units(u) if u != 0.0 => ("a:spcPts", (file_size(u) * 72.0 / 96.0 * 100.0).round() as i64),
            Spacing::Lines(f) if f != 0.0 => ("a:spcPct", (f * 100_000.0).round() as i64),
            _ => continue,
        };
        writer.write_event(Event::Start(BytesStart::new(name)))?;
        let mut e = BytesStart::new(el);
        e.push_attribute(("val", val.to_string().as_str()));
        writer.write_event(Event::Empty(e))?;
        writer.write_event(Event::End(BytesEnd::new(name)))?;
    }
    // CT_TextParagraphProperties order: buClr, buSz*, buFont, then the
    // bullet itself.
    if st.bullet != Bullet::None {
        let m = &st.marker;
        if let Some(c) = &m.color {
            writer.write_event(Event::Start(BytesStart::new("a:buClr")))?;
            let mut clr = BytesStart::new("a:srgbClr");
            clr.push_attribute(("val", c.to_uppercase().as_str()));
            writer.write_event(Event::Empty(clr))?;
            writer.write_event(Event::End(BytesEnd::new("a:buClr")))?;
        }
        match m.size {
            Some(MarkerSize::Relative(f)) => {
                let mut e = BytesStart::new("a:buSzPct");
                e.push_attribute(("val", ((f * 100_000.0).round() as i64).to_string().as_str()));
                writer.write_event(Event::Empty(e))?;
            }
            Some(MarkerSize::Points(p)) => {
                let mut e = BytesStart::new("a:buSzPts");
                e.push_attribute(("val", ((file_size(p) * 100.0).round() as i64).to_string().as_str()));
                writer.write_event(Event::Empty(e))?;
            }
            None => {}
        }
        if let Some(f) = m.font.as_deref().filter(|f| !f.trim().is_empty()) {
            let mut e = BytesStart::new("a:buFont");
            e.push_attribute(("typeface", f));
            writer.write_event(Event::Empty(e))?;
        }
    }
    match &st.bullet {
        Bullet::None => writer.write_event(Event::Empty(BytesStart::new("a:buNone")))?,
        Bullet::Char(c) => {
            let mut e = BytesStart::new("a:buChar");
            e.push_attribute(("char", c.as_str()));
            writer.write_event(Event::Empty(e))?;
        }
        Bullet::AutoNum { scheme, start } => {
            let mut e = BytesStart::new("a:buAutoNum");
            e.push_attribute(("type", scheme.as_str()));
            if *start != 1 {
                e.push_attribute(("startAt", start.to_string().as_str()));
            }
            writer.write_event(Event::Empty(e))?;
        }
    }
    if !st.tab_stops.is_empty() {
        writer.write_event(Event::Start(BytesStart::new("a:tabLst")))?;
        for tab in &st.tab_stops {
            let mut e = BytesStart::new("a:tab");
            e.push_attribute(("pos", emu(tab.pos).as_str()));
            e.push_attribute(("algn", tab.align.to_drawingml()));
            writer.write_event(Event::Empty(e))?;
        }
        writer.write_event(Event::End(BytesEnd::new("a:tabLst")))?;
    }
    writer.write_event(Event::End(BytesEnd::new("a:pPr")))?;
    Ok(())
}

/// The `a:p` paragraphs of a text body: styled runs when present (shared
/// Run/RunStyle with Letters), else one default-styled run of `text`.
fn write_paragraphs<W: std::io::Write>(
    writer: &mut Writer<W>,
    text: &str,
    runs: &[Run],
    body: &TextBody,
    links: &LinkRels,
) -> Result<(), quick_xml::Error> {
    // Emit styled runs when present (shared Run/RunStyle with Letters);
    // otherwise a single default-styled run with the plain text.
    let plain: Vec<Run>;
    let effective: &[Run] = if runs.is_empty() {
        plain = vec![Run { text: text.to_string(), style: RunStyle::default() }];
        &plain
    } else {
        runs
    };
    // One `a:p` per paragraph. A line break is a paragraph break in
    // DrawingML, not a character: writing the whole box as one `a:p` with a
    // newline inside its `a:t` is what the odp writer used to do, and ODF
    // collapsed it to a space. LibreOffice happens to read a newline here
    // as a break, so this survived a round trip either way — which is
    // precisely why it needed fixing rather than measuring once and
    // trusting.
    let mut para = 0usize;
    // Whether the open paragraph has a run: an empty one writes its end
    // mark's size, which is how tall PowerPoint sets it.
    let mut wrote = false;
    writer.write_event(Event::Start(BytesStart::new("a:p")))?;
    write_para_pr(writer, &body.para(0), body.placeholder.is_some())?;
    for (run, piece, starts_paragraph) in effective.iter().flat_map(|run| {
        let mut parts = run.text.split('\n').enumerate().peekable();
        std::iter::from_fn(move || {
            parts.next().map(|(i, piece)| (run, piece.to_string(), i > 0))
        })
    }) {
        if starts_paragraph {
            write_end_para(writer, &body.para(para), wrote)?;
            wrote = false;
            writer.write_event(Event::End(BytesEnd::new("a:p")))?;
            writer.write_event(Event::Start(BytesStart::new("a:p")))?;
            para += 1;
            write_para_pr(writer, &body.para(para), body.placeholder.is_some())?;
        }
        if piece.is_empty() {
            continue;
        }
        // A line break inside the paragraph (`LINE_BREAK`) is an `a:br`
        // between runs of the same look, not a character in `a:t`.
        for (k, line) in piece.split(crate::engine::LINE_BREAK).enumerate() {
            if k > 0 {
                writer.write_event(Event::Empty(BytesStart::new("a:br")))?;
            }
            if !line.is_empty() {
                write_run(writer, &run.style, line, links)?;
                wrote = true;
            }
        }
    }
    write_end_para(writer, &body.para(para), wrote)?;
    writer.write_event(Event::End(BytesEnd::new("a:p")))?;
    Ok(())
}

/// An empty paragraph's `a:endParaRPr`, with the size it was read with.
fn write_end_para<W: std::io::Write>(writer: &mut Writer<W>, st: &ParaStyle, wrote: bool) -> Result<(), quick_xml::Error> {
    let Some(hp) = st.end_run.as_ref().and_then(|r| r.size_pt()).map(|pt| pt * 2.0).filter(|_| !wrote) else { return Ok(()) };
    let mut end = BytesStart::new("a:endParaRPr");
    end.push_attribute(("lang", "en-US"));
    end.push_attribute(("sz", ((file_size(hp) * 50.0).round() as u32).to_string().as_str()));
    writer.write_event(Event::Empty(end))?;
    Ok(())
}

/// One `a:r`: `text` in the look `style` gives it.
///
/// A run that is a master's slide-number mark is the field again (`a:fld`),
/// which PowerPoint fills in; as plain text every slide would show the mark.
fn write_run<W: std::io::Write>(writer: &mut Writer<W>, style: &RunStyle, text: &str, links: &LinkRels) -> Result<(), quick_xml::Error> {
    let mut run = BytesStart::new("a:r");
    if text == crate::page_fields::SLIDE_NUMBER_MARK {
        run = BytesStart::new("a:fld");
        run.push_attribute(("id", "{B6F15528-21DE-4FAA-801E-634DDDAF4B2B}"));
        run.push_attribute(("type", "slidenum"));
    }
    let end = run.to_end().into_owned();
    writer.write_event(Event::Start(run))?;
    let mut r_pr = BytesStart::new("a:rPr");
    r_pr.push_attribute(("lang", "en-US"));
    // The exact size where the reader kept one: a 19 pt run on a
    // 13.33-inch deck was saved back as 19.33 pt (sz 1933) from the half
    // points it had been rounded to.
    let sz = (file_size(style.size_pt().map_or(36.0, |pt| pt * 2.0)) * 50.0).round() as u32;
    r_pr.push_attribute(("sz", sz.to_string().as_str()));
    if style.bold { r_pr.push_attribute(("b", "1")); } else if style.regular { r_pr.push_attribute(("b", "0")); }
    if style.italic { r_pr.push_attribute(("i", "1")); }
    if style.underline { r_pr.push_attribute(("u", "sng")); } else if style.no_underline { r_pr.push_attribute(("u", "none")); }
    if style.strikethrough { r_pr.push_attribute(("strike", "sngStrike")); }
    if style.caps { r_pr.push_attribute(("cap", "all")); } else if style.small_caps { r_pr.push_attribute(("cap", "small")); }
    // Character spacing, back onto the file's slide as the size is.
    if let Some(spc) = style.letter_spacing_cpt.filter(|s| *s != 0) {
        r_pr.push_attribute(("spc", (file_size(f64::from(spc))).round().to_string().as_str()));
    }
    // PowerPoint's own superscript and subscript shifts.
    match style.vert_align {
        Some(suite_common_core::document::VertAlign::Superscript) => r_pr.push_attribute(("baseline", "30000")),
        Some(suite_common_core::document::VertAlign::Subscript) => r_pr.push_attribute(("baseline", "-25000")),
        None => {}
    }
    let family = style.font_family.as_deref().map(str::trim).filter(|f| !f.is_empty());
    let link = style.link.as_ref().and_then(|target| links.get(target));
    if style.color.is_some() || style.highlight_color.is_some() || family.is_some() || link.is_some() {
        writer.write_event(Event::Start(r_pr))?;
        // CT_TextCharacterProperties order: the fill, the highlight, then a:latin.
        for (tag, color) in [("a:solidFill", &style.color), ("a:highlight", &style.highlight_color)] {
            let Some(color) = color else { continue };
            writer.write_event(Event::Start(BytesStart::new(tag)))?;
            let mut clr = BytesStart::new("a:srgbClr");
            clr.push_attribute(("val", color.to_uppercase().as_str()));
            writer.write_event(Event::Empty(clr))?;
            writer.write_event(Event::End(BytesEnd::new(tag)))?;
        }
        if let Some(family) = family {
            let mut latin = BytesStart::new("a:latin");
            latin.push_attribute(("typeface", family));
            writer.write_event(Event::Empty(latin))?;
        }
        // ... then the click's hyperlink, after the fonts.
        if let Some(rel) = link {
            let mut click = BytesStart::new("a:hlinkClick");
            click.push_attribute(("r:id", rel.as_str()));
            if style.link_paint == Some(LinkPaint::Text) {
                writer.write_event(Event::Start(click))?;
                write_keep_text_colour(writer)?;
                writer.write_event(Event::End(BytesEnd::new("a:hlinkClick")))?;
            } else {
                writer.write_event(Event::Empty(click))?;
            }
        }
        writer.write_event(Event::End(BytesEnd::new("a:rPr")))?;
    } else {
        writer.write_event(Event::Empty(r_pr))?;
    }
    writer.write_event(Event::Start(BytesStart::new("a:t")))?;
    // `BytesText::new` escapes: escaping here as well saved "R&D" as
    // "R&amp;D", once more on every save.
    writer.write_event(Event::Text(BytesText::new(text)))?;
    writer.write_event(Event::End(BytesEnd::new("a:t")))?;
    writer.write_event(Event::End(end))?;
    Ok(())
}

/// The `a:extLst` of a link drawn in its text's colour.
fn write_keep_text_colour<W: std::io::Write>(writer: &mut Writer<W>) -> Result<(), quick_xml::Error> {
    writer.write_event(Event::Start(BytesStart::new("a:extLst")))?;
    let mut ext = BytesStart::new("a:ext");
    ext.push_attribute(("uri", "{A12FA001-AC4F-418D-AE19-62706E023703}"));
    writer.write_event(Event::Start(ext))?;
    let mut clr = BytesStart::new("ahyp:hlinkClr");
    clr.push_attribute(("xmlns:ahyp", "http://schemas.microsoft.com/office/drawing/2018/hyperlinkcolor"));
    clr.push_attribute(("val", "tx"));
    writer.write_event(Event::Empty(clr))?;
    writer.write_event(Event::End(BytesEnd::new("a:ext")))?;
    writer.write_event(Event::End(BytesEnd::new("a:extLst")))?;
    Ok(())
}

/// `p:nvPr` for a placeholder box: `p:cNvSpPr` locks (as PowerPoint writes
/// them, against grouping) and `p:ph` with its type and index. A box or
/// place that remembers its source identity (`ty`) writes that back, so
/// the identity round-trips; otherwise the role's own type is written.
fn write_placeholder_nv<W: std::io::Write>(
    writer: &mut Writer<W>,
    ty: &str,
    ph_idx: Option<u32>,
) -> Result<(), quick_xml::Error> {
    writer.write_event(Event::Start(BytesStart::new("p:cNvSpPr")))?;
    let mut locks = BytesStart::new("a:spLocks");
    locks.push_attribute(("noGrp", "1"));
    writer.write_event(Event::Empty(locks))?;
    writer.write_event(Event::End(BytesEnd::new("p:cNvSpPr")))?;
    writer.write_event(Event::Start(BytesStart::new("p:nvPr")))?;
    let mut ph = BytesStart::new("p:ph");
    ph.push_attribute(("type", ty));
    if let Some(i) = ph_idx {
        ph.push_attribute(("idx", i.to_string().as_str()));
    }
    writer.write_event(Event::Empty(ph))?;
    writer.write_event(Event::End(BytesEnd::new("p:nvPr")))?;
    Ok(())
}

/// A placeholder's `p:ph idx`: none for a title, 1 for a subtitle, and
/// the n-th body (from 0) n + 1. A layout and its slides number alike.
pub(crate) fn placeholder_idx(role: crate::layouts::Placeholder, nth_body: u32) -> Option<u32> {
    match role {
        crate::layouts::Placeholder::Title => None,
        crate::layouts::Placeholder::Subtitle => Some(1),
        crate::layouts::Placeholder::Body => Some(nth_body + 1),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn write_text_box<W: std::io::Write>(
    writer: &mut Writer<W>,
    id: usize,
    name_idx: usize,
    at: Placement,
    text: &str,
    runs: &[Run],
    body: &TextBody,
    ph_idx: Option<u32>,
    links: &LinkRels,
) -> Result<(), quick_xml::Error> {
    let held = crate::page_fields::field_of(body);
    writer.write_event(Event::Start(BytesStart::new("p:sp")))?;

    // nvSpPr
    writer.write_event(Event::Start(BytesStart::new("p:nvSpPr")))?;
    let mut c_nv_pr = BytesStart::new("p:cNvPr");
    c_nv_pr.push_attribute(("id", id.to_string().as_str()));
    let name = match body.placeholder.or(held) {
        Some(role) => format!("{role:?} {name_idx}"),
        None => format!("TextBox {name_idx}"),
    };
    c_nv_pr.push_attribute(("name", name.as_str()));
    writer.write_event(Event::Empty(c_nv_pr))?;

    match body.placeholder {
        Some(role) => {
            // The box's source identity writes back when it has one, so
            // the identity round-trips; otherwise the role's own type.
            let (ty, idx) = match body.placeholder_key.as_ref().filter(|k| !k.ty.is_empty()) {
                Some(k) => (k.ty.as_str(), k.idx.or(ph_idx)),
                None => (role.to_pptx(), ph_idx),
            };
            write_placeholder_nv(writer, ty, idx)?
        }
        // A slide's own number, footer or date keeps saying which it is.
        None if held.is_some() => {
            let key = body.placeholder_key.as_ref();
            write_placeholder_nv(writer, held.map_or("", |f| f.to_pptx()), key.and_then(|k| k.idx))?
        }
        None => {
            let mut c_nv_sp_pr = BytesStart::new("p:cNvSpPr");
            c_nv_sp_pr.push_attribute(("txBox", "1"));
            writer.write_event(Event::Empty(c_nv_sp_pr))?;
            writer.write_event(Event::Empty(BytesStart::new("p:nvPr")))?;
        }
    }
    writer.write_event(Event::End(BytesEnd::new("p:nvSpPr")))?;

    // spPr
    writer.write_event(Event::Start(BytesStart::new("p:spPr")))?;
    write_xfrm(writer, at)?;

    // A box with a shape of its own is that shape, painted; a bare one a
    // plain rectangle.
    match &body.frame {
        Some(frame) => write_geometry_and_paint(writer, &frame.kind, &frame.style)?,
        None => {
            let mut prst_geom = BytesStart::new("a:prstGeom");
            prst_geom.push_attribute(("prst", "rect"));
            writer.write_event(Event::Start(prst_geom))?;
            writer.write_event(Event::Empty(BytesStart::new("a:avLst")))?;
            writer.write_event(Event::End(BytesEnd::new("a:prstGeom")))?;
        }
    }

    writer.write_event(Event::End(BytesEnd::new("p:spPr")))?;

    // txBody
    writer.write_event(Event::Start(BytesStart::new("p:txBody")))?;
    write_body_pr(writer, body)?;
    writer.write_event(Event::Empty(BytesStart::new("a:lstStyle")))?;

    write_paragraphs(writer, text, runs, body, links)?;
    writer.write_event(Event::End(BytesEnd::new("p:txBody")))?;

    writer.write_event(Event::End(BytesEnd::new("p:sp")))?;
    Ok(())
}

fn write_rect<W: std::io::Write>(
    writer: &mut Writer<W>,
    id: usize,
    name_idx: usize,
    at: Placement,
) -> Result<(), quick_xml::Error> {
    writer.write_event(Event::Start(BytesStart::new("p:sp")))?;

    // nvSpPr
    writer.write_event(Event::Start(BytesStart::new("p:nvSpPr")))?;
    let mut c_nv_pr = BytesStart::new("p:cNvPr");
    c_nv_pr.push_attribute(("id", id.to_string().as_str()));
    c_nv_pr.push_attribute(("name", format!("Rectangle {}", name_idx).as_str()));
    writer.write_event(Event::Empty(c_nv_pr))?;
    writer.write_event(Event::Empty(BytesStart::new("p:cNvSpPr")))?;
    writer.write_event(Event::Empty(BytesStart::new("p:nvPr")))?;
    writer.write_event(Event::End(BytesEnd::new("p:nvSpPr")))?;

    // spPr
    writer.write_event(Event::Start(BytesStart::new("p:spPr")))?;
    write_xfrm(writer, at)?;

    let mut prst_geom = BytesStart::new("a:prstGeom");
    prst_geom.push_attribute(("prst", "rect"));
    writer.write_event(Event::Start(prst_geom))?;
    writer.write_event(Event::Empty(BytesStart::new("a:avLst")))?;
    writer.write_event(Event::End(BytesEnd::new("a:prstGeom")))?;

    writer.write_event(Event::Start(BytesStart::new("a:solidFill")))?;
    let mut srgb = BytesStart::new("a:srgbClr");
    srgb.push_attribute(("val", "4A90E2"));
    writer.write_event(Event::Empty(srgb))?;
    writer.write_event(Event::End(BytesEnd::new("a:solidFill")))?;

    writer.write_event(Event::End(BytesEnd::new("p:spPr")))?;

    writer.write_event(Event::End(BytesEnd::new("p:sp")))?;
    Ok(())
}

fn write_circle<W: std::io::Write>(
    writer: &mut Writer<W>,
    id: usize,
    name_idx: usize,
    at: Placement,
) -> Result<(), quick_xml::Error> {
    writer.write_event(Event::Start(BytesStart::new("p:sp")))?;

    // nvSpPr
    writer.write_event(Event::Start(BytesStart::new("p:nvSpPr")))?;
    let mut c_nv_pr = BytesStart::new("p:cNvPr");
    c_nv_pr.push_attribute(("id", id.to_string().as_str()));
    c_nv_pr.push_attribute(("name", format!("Circle {}", name_idx).as_str()));
    writer.write_event(Event::Empty(c_nv_pr))?;
    writer.write_event(Event::Empty(BytesStart::new("p:cNvSpPr")))?;
    writer.write_event(Event::Empty(BytesStart::new("p:nvPr")))?;
    writer.write_event(Event::End(BytesEnd::new("p:nvSpPr")))?;

    // spPr
    writer.write_event(Event::Start(BytesStart::new("p:spPr")))?;
    write_xfrm(writer, at)?;

    let mut prst_geom = BytesStart::new("a:prstGeom");
    prst_geom.push_attribute(("prst", "ellipse"));
    writer.write_event(Event::Start(prst_geom))?;
    writer.write_event(Event::Empty(BytesStart::new("a:avLst")))?;
    writer.write_event(Event::End(BytesEnd::new("a:prstGeom")))?;

    writer.write_event(Event::Start(BytesStart::new("a:solidFill")))?;
    let mut srgb = BytesStart::new("a:srgbClr");
    srgb.push_attribute(("val", "E04F32"));
    writer.write_event(Event::Empty(srgb))?;
    writer.write_event(Event::End(BytesEnd::new("a:solidFill")))?;

    writer.write_event(Event::End(BytesEnd::new("p:spPr")))?;

    writer.write_event(Event::End(BytesEnd::new("p:sp")))?;
    Ok(())
}

/// A preset shape with its own fill and outline (`SlideObject::Shape`).
fn write_shape<W: std::io::Write>(
    writer: &mut Writer<W>,
    id: usize,
    name_idx: usize,
    at: Placement,
    kind: &super::shape::ShapeKind,
    style: &super::shape::ShapeStyle,
) -> Result<(), quick_xml::Error> {
    writer.write_event(Event::Start(BytesStart::new("p:sp")))?;
    writer.write_event(Event::Start(BytesStart::new("p:nvSpPr")))?;
    let mut c_nv_pr = BytesStart::new("p:cNvPr");
    c_nv_pr.push_attribute(("id", id.to_string().as_str()));
    c_nv_pr.push_attribute(("name", format!("Shape {}", name_idx).as_str()));
    writer.write_event(Event::Empty(c_nv_pr))?;
    writer.write_event(Event::Empty(BytesStart::new("p:cNvSpPr")))?;
    writer.write_event(Event::Empty(BytesStart::new("p:nvPr")))?;
    writer.write_event(Event::End(BytesEnd::new("p:nvSpPr")))?;

    writer.write_event(Event::Start(BytesStart::new("p:spPr")))?;
    write_xfrm(writer, at)?;
    write_geometry_and_paint(writer, kind, style)?;
    writer.write_event(Event::End(BytesEnd::new("p:spPr")))?;
    writer.write_event(Event::End(BytesEnd::new("p:sp")))?;
    Ok(())
}

/// A shape's preset geometry, fill and outline, inside its `p:spPr`.
#[expect(clippy::too_many_lines)] // baseline (#2269): remove when split
fn write_geometry_and_paint<W: std::io::Write>(
    writer: &mut Writer<W>,
    kind: &super::shape::ShapeKind,
    style: &super::shape::ShapeStyle,
) -> Result<(), quick_xml::Error> {
    use super::shape::ShapeKind;
    if let ShapeKind::Freeform(paths) = kind {
        // Its own paths, written as they were read.
        let geom = super::freeform::to_cust_geom(paths);
        writer.write_event(Event::Text(quick_xml::events::BytesText::from_escaped(geom.as_str())))?;
    } else {
        let mut prst_geom = BytesStart::new("a:prstGeom");
        prst_geom.push_attribute(("prst", kind.prst()));
        writer.write_event(Event::Start(prst_geom))?;
        writer.write_event(Event::Start(BytesStart::new("a:avLst")))?;
        if let ShapeKind::RoundRect { radius } = kind {
            let mut gd = BytesStart::new("a:gd");
            gd.push_attribute(("name", "adj"));
            gd.push_attribute(("fmla", format!("val {}", (radius * 100_000.0).round() as i64).as_str()));
            writer.write_event(Event::Empty(gd))?;
        }
        if let ShapeKind::Adjusted { adjust, .. } = kind {
            for (name, value) in adjust {
                let mut gd = BytesStart::new("a:gd");
                gd.push_attribute(("name", name.as_str()));
                gd.push_attribute(("fmla", format!("val {}", value.round() as i64).as_str()));
                writer.write_event(Event::Empty(gd))?;
            }
        }
        writer.write_event(Event::End(BytesEnd::new("a:avLst")))?;
        writer.write_event(Event::End(BytesEnd::new("a:prstGeom")))?;
    }

    // The fill's opacity, as its colour's a:alpha (none when opaque).
    let fill_alpha = style.fill_alpha.filter(|a| *a < 1.0);
    let alpha_el = |writer: &mut Writer<W>| -> Result<(), quick_xml::Error> {
        if let Some(a) = fill_alpha {
            let mut el = BytesStart::new("a:alpha");
            el.push_attribute(("val", ((a * 100_000.0).round() as i64).to_string().as_str()));
            writer.write_event(Event::Empty(el))?;
        }
        Ok(())
    };
    // An outline's preset dash, after its fill as CT_LineProperties orders
    // them; nothing for a solid line, DrawingML's default.
    let write_dash = |writer: &mut Writer<W>, stroke: Option<super::shape::Stroke>| -> Result<(), quick_xml::Error> {
        if let Some(dash) = stroke.map(|s| s.dash).filter(|d| !d.is_solid()) {
            let mut el = BytesStart::new("a:prstDash");
            el.push_attribute(("val", dash.drawingml()));
            writer.write_event(Event::Empty(el))?;
        }
        Ok(())
    };
    // `fill` adds the fill's opacity; an outline's colour has none.
    let solid = |writer: &mut Writer<W>, color: super::shape::Color, fill: bool| -> Result<(), quick_xml::Error> {
        writer.write_event(Event::Start(BytesStart::new("a:solidFill")))?;
        let mut srgb = BytesStart::new("a:srgbClr");
        srgb.push_attribute(("val", color.to_hex().as_str()));
        if fill && fill_alpha.is_some() {
            writer.write_event(Event::Start(srgb))?;
            alpha_el(writer)?;
            writer.write_event(Event::End(BytesEnd::new("a:srgbClr")))?;
        } else {
            writer.write_event(Event::Empty(srgb))?;
        }
        writer.write_event(Event::End(BytesEnd::new("a:solidFill")))?;
        Ok(())
    };
    // A carried colour reference (DCK-006): the statement the file made,
    // literal or theme token, written back instead of the resolved cache
    // so a save keeps the live link rather than freezing the colour.
    // `fill` adds the fill's opacity; an outline's colour has none.
    let solid_ref = |writer: &mut Writer<W>, r: &super::theme::ColorRef, fill: bool| -> Result<(), quick_xml::Error> {
        let alpha = if fill { fill_alpha } else { None };
        writer.write_event(Event::Start(BytesStart::new("a:solidFill")))?;
        match r {
            super::theme::ColorRef::Rgb(hex) => {
                let mut srgb = BytesStart::new("a:srgbClr");
                srgb.push_attribute(("val", hex.to_uppercase().as_str()));
                if alpha.is_some() {
                    writer.write_event(Event::Start(srgb))?;
                    alpha_el(writer)?;
                    writer.write_event(Event::End(BytesEnd::new("a:srgbClr")))?;
                } else {
                    writer.write_event(Event::Empty(srgb))?;
                }
            }
            super::theme::ColorRef::Theme(t) => {
                let mut clr = BytesStart::new("a:schemeClr");
                clr.push_attribute(("val", t.slot.as_str()));
                if t.mods.is_empty() && alpha.is_none() {
                    writer.write_event(Event::Empty(clr))?;
                } else {
                    writer.write_event(Event::Start(clr))?;
                    for m in &t.mods {
                        let mut mod_el = BytesStart::new(m.xml_name());
                        mod_el.push_attribute(("val", m.value().to_string().as_str()));
                        writer.write_event(Event::Empty(mod_el))?;
                    }
                    if alpha.is_some() {
                        alpha_el(writer)?;
                    }
                    writer.write_event(Event::End(BytesEnd::new("a:schemeClr")))?;
                }
            }
        }
        writer.write_event(Event::End(BytesEnd::new("a:solidFill")))?;
        Ok(())
    };
    match (&style.fill_src, &style.gradient, style.fill) {
        (_, Some(g), _) => {
            writer.write_event(Event::Start(BytesStart::new("a:gradFill")))?;
            writer.write_event(Event::Start(BytesStart::new("a:gsLst")))?;
            for stop in &g.stops {
                let mut gs = BytesStart::new("a:gs");
                gs.push_attribute(("pos", ((stop.pos * 100_000.0).round() as i64).to_string().as_str()));
                writer.write_event(Event::Start(gs))?;
                let mut srgb = BytesStart::new("a:srgbClr");
                srgb.push_attribute(("val", stop.color.to_hex().as_str()));
                writer.write_event(Event::Empty(srgb))?;
                writer.write_event(Event::End(BytesEnd::new("a:gs")))?;
            }
            writer.write_event(Event::End(BytesEnd::new("a:gsLst")))?;
            let mut lin = BytesStart::new("a:lin");
            lin.push_attribute(("ang", ((g.angle * 60_000.0).round() as i64).to_string().as_str()));
            lin.push_attribute(("scaled", "0"));
            writer.write_event(Event::Empty(lin))?;
            writer.write_event(Event::End(BytesEnd::new("a:gradFill")))?;
        }
        (Some(super::theme::FillSrc::Color(r)), None, _) => solid_ref(writer, r, true)?,
        (Some(super::theme::FillSrc::NoFill), None, _) => writer.write_event(Event::Empty(BytesStart::new("a:noFill")))?,
        (None, None, Some(c)) => solid(writer, c, true)?,
        (None, None, None) => writer.write_event(Event::Empty(BytesStart::new("a:noFill")))?,
    }
    let mut ln = BytesStart::new("a:ln");
    match (&style.stroke_src, style.stroke) {
        (Some(super::theme::StrokeSrc::Color(r)), stroke) => {
            // The carried line colour; the width is the resolved one, or
            // DrawingML's default when nothing stated any.
            let w = stroke.map(|s| s.width).unwrap_or(9525.0 / TO_EMU.with(|t| t.get().0));
            ln.push_attribute(("w", emu(w).as_str()));
            writer.write_event(Event::Start(ln))?;
            solid_ref(writer, r, false)?;
            write_dash(writer, stroke)?;
            writer.write_event(Event::End(BytesEnd::new("a:ln")))?;
        }
        (Some(super::theme::StrokeSrc::NoLine), _) | (None, None) => {
            writer.write_event(Event::Start(ln))?;
            writer.write_event(Event::Empty(BytesStart::new("a:noFill")))?;
            writer.write_event(Event::End(BytesEnd::new("a:ln")))?;
        }
        (None, Some(stroke)) => {
            // Model units, as write_xfrm writes coordinates.
            ln.push_attribute(("w", emu(stroke.width).as_str()));
            writer.write_event(Event::Start(ln))?;
            solid(writer, stroke.color, false)?;
            write_dash(writer, Some(stroke))?;
            writer.write_event(Event::End(BytesEnd::new("a:ln")))?;
        }
    }
    // The effects, after the outline as CT_ShapeProperties orders them, in
    // CT_EffectList's order: the glow, then the outer shadow (#2332).
    if style.glow.is_some() || style.shadow.is_some() {
        writer.write_event(Event::Start(BytesStart::new("a:effectLst")))?;
    }
    let color_alpha = |writer: &mut Writer<W>, color: super::shape::Color, a: f64| -> Result<(), quick_xml::Error> {
        let mut srgb = BytesStart::new("a:srgbClr");
        srgb.push_attribute(("val", color.to_hex().as_str()));
        writer.write_event(Event::Start(srgb))?;
        let mut alpha = BytesStart::new("a:alpha");
        alpha.push_attribute(("val", ((a * 100_000.0).round() as i64).to_string().as_str()));
        writer.write_event(Event::Empty(alpha))?;
        writer.write_event(Event::End(BytesEnd::new("a:srgbClr")))?;
        Ok(())
    };
    if let Some(g) = style.glow {
        let mut glow = BytesStart::new("a:glow");
        glow.push_attribute(("rad", emu(g.radius).as_str()));
        writer.write_event(Event::Start(glow))?;
        color_alpha(writer, g.color, g.alpha)?;
        writer.write_event(Event::End(BytesEnd::new("a:glow")))?;
    }
    if let Some(sh) = style.shadow {
        let dist = sh.dx.hypot(sh.dy);
        let dir = sh.dy.atan2(sh.dx).to_degrees().rem_euclid(360.0);
        let mut el = BytesStart::new("a:outerShdw");
        el.push_attribute(("blurRad", emu(sh.blur).as_str()));
        el.push_attribute(("dist", emu(dist).as_str()));
        el.push_attribute(("dir", ((dir * 60_000.0).round() as i64).to_string().as_str()));
        el.push_attribute(("algn", "ctr"));
        el.push_attribute(("rotWithShape", if sh.rotate_with_shape { "1" } else { "0" }));
        writer.write_event(Event::Start(el))?;
        color_alpha(writer, sh.color, sh.alpha)?;
        writer.write_event(Event::End(BytesEnd::new("a:outerShdw")))?;
    }
    if style.glow.is_some() || style.shadow.is_some() {
        writer.write_event(Event::End(BytesEnd::new("a:effectLst")))?;
    }
    Ok(())
}

/// A table as a `p:graphicFrame` holding an `a:tbl`, in PowerPoint's
/// default table style ("Medium Style 2 - Accent 1"), which is the style
/// the model's `cell_paint` draws. Column widths and row heights are the
/// fitted ones, so the grid fills the frame exactly.
fn write_table<W: std::io::Write>(
    writer: &mut Writer<W>,
    id: usize,
    name_idx: usize,
    at: Placement,
    table: &super::table::TableData,
    links: &LinkRels,
) -> Result<(), quick_xml::Error> {
    writer.write_event(Event::Start(BytesStart::new("p:graphicFrame")))?;
    writer.write_event(Event::Start(BytesStart::new("p:nvGraphicFramePr")))?;
    let mut c_nv_pr = BytesStart::new("p:cNvPr");
    c_nv_pr.push_attribute(("id", id.to_string().as_str()));
    c_nv_pr.push_attribute(("name", format!("Table {}", name_idx).as_str()));
    writer.write_event(Event::Empty(c_nv_pr))?;
    writer.write_event(Event::Start(BytesStart::new("p:cNvGraphicFramePr")))?;
    let mut locks = BytesStart::new("a:graphicFrameLocks");
    locks.push_attribute(("noGrp", "1"));
    writer.write_event(Event::Empty(locks))?;
    writer.write_event(Event::End(BytesEnd::new("p:cNvGraphicFramePr")))?;
    writer.write_event(Event::Empty(BytesStart::new("p:nvPr")))?;
    writer.write_event(Event::End(BytesEnd::new("p:nvGraphicFramePr")))?;

    writer.write_event(Event::Start(BytesStart::new("p:xfrm")))?;
    let mut off = BytesStart::new("a:off");
    off.push_attribute(("x", emu(at.x).as_str()));
    off.push_attribute(("y", emu_y(at.y).as_str()));
    writer.write_event(Event::Empty(off))?;
    let mut ext = BytesStart::new("a:ext");
    ext.push_attribute(("cx", emu(at.w).as_str()));
    ext.push_attribute(("cy", emu_y(at.h).as_str()));
    writer.write_event(Event::Empty(ext))?;
    writer.write_event(Event::End(BytesEnd::new("p:xfrm")))?;

    writer.write_event(Event::Start(BytesStart::new("a:graphic")))?;
    let mut data = BytesStart::new("a:graphicData");
    data.push_attribute(("uri", "http://schemas.openxmlformats.org/drawingml/2006/table"));
    writer.write_event(Event::Start(data))?;
    writer.write_event(Event::Start(BytesStart::new("a:tbl")))?;
    let mut tbl_pr = BytesStart::new("a:tblPr");
    if table.first_row {
        tbl_pr.push_attribute(("firstRow", "1"));
    }
    if table.band_row {
        tbl_pr.push_attribute(("bandRow", "1"));
    }
    if table.first_col {
        tbl_pr.push_attribute(("firstCol", "1"));
    }
    writer.write_event(Event::Start(tbl_pr))?;
    writer.write_event(Event::Start(BytesStart::new("a:tableStyleId")))?;
    let style_id = table.style_id.as_deref().unwrap_or(super::table::DEFAULT_STYLE_ID);
    writer.write_event(Event::Text(BytesText::new(style_id)))?;
    writer.write_event(Event::End(BytesEnd::new("a:tableStyleId")))?;
    writer.write_event(Event::End(BytesEnd::new("a:tblPr")))?;

    // The rows at their stated heights, as they are drawn, not stretched
    // to a taller frame.
    let (cols, _) = table.fitted(at.w, at.h);
    let rows = table.stated_rows(at.w, at.h);
    writer.write_event(Event::Start(BytesStart::new("a:tblGrid")))?;
    for w in &cols {
        let mut col = BytesStart::new("a:gridCol");
        col.push_attribute(("w", emu(*w).as_str()));
        writer.write_event(Event::Empty(col))?;
    }
    writer.write_event(Event::End(BytesEnd::new("a:tblGrid")))?;
    let owners = table.owners();
    for (r, h) in rows.iter().enumerate() {
        let mut tr = BytesStart::new("a:tr");
        tr.push_attribute(("h", emu_y(*h).as_str()));
        writer.write_event(Event::Start(tr))?;
        for c in 0..cols.len() {
            let cell = table.rows.get(r).and_then(|row| row.get(c)).cloned().unwrap_or_default();
            // A merged cell's span, and each cell it covers marked by the
            // way it is covered: from the left, or from above.
            let mut tc = BytesStart::new("a:tc");
            let owner = owners.get(r).and_then(|o| o.get(c)).copied().unwrap_or((r, c));
            if owner == (r, c) {
                let (cs, rs) = cell.span();
                if cs > 1 {
                    tc.push_attribute(("gridSpan", cs.to_string().as_str()));
                }
                if rs > 1 {
                    tc.push_attribute(("rowSpan", rs.to_string().as_str()));
                }
            } else {
                if owner.1 < c {
                    tc.push_attribute(("hMerge", "1"));
                }
                if owner.0 < r {
                    tc.push_attribute(("vMerge", "1"));
                }
            }
            writer.write_event(Event::Start(tc))?;
            writer.write_event(Event::Start(BytesStart::new("a:txBody")))?;
            writer.write_event(Event::Empty(BytesStart::new("a:bodyPr")))?;
            writer.write_event(Event::Empty(BytesStart::new("a:lstStyle")))?;
            // The cell's paragraph styles (alignment, bullets, indents).
            let body = TextBody { paras: cell.paras.clone(), ..TextBody::default() };
            write_paragraphs(writer, &cell.text(), &cell.runs, &body, links)?;
            writer.write_event(Event::End(BytesEnd::new("a:txBody")))?;
            // The cell's own margins, as it stated them.
            let mut tc_pr = BytesStart::new("a:tcPr");
            if cell.anchor != super::text_body::Anchor::Top {
                tc_pr.push_attribute(("anchor", cell.anchor.to_drawingml()));
            }
            if let Some((l, t, r, b)) = cell.margins {
                for (k, v) in [("marL", emu(l)), ("marR", emu(r)), ("marT", emu_y(t)), ("marB", emu_y(b))] {
                    tc_pr.push_attribute((k, v.as_str()));
                }
            }
            // Its own edges, then its fill, in the schema's order.
            let edges: Vec<_> = ["a:lnL", "a:lnR", "a:lnT", "a:lnB"].into_iter().zip(cell.edges).filter_map(|(k, e)| Some((k, e?))).collect();
            if edges.is_empty() && cell.fill.is_none() && !cell.no_fill {
                writer.write_event(Event::Empty(tc_pr))?;
            } else {
                writer.write_event(Event::Start(tc_pr))?;
                let solid = |writer: &mut Writer<W>, color: super::shape::Color| -> quick_xml::Result<()> {
                    writer.write_event(Event::Start(BytesStart::new("a:solidFill")))?;
                    let mut srgb = BytesStart::new("a:srgbClr");
                    srgb.push_attribute(("val", color.to_hex().as_str()));
                    writer.write_event(Event::Empty(srgb))?;
                    writer.write_event(Event::End(BytesEnd::new("a:solidFill")))?;
                    Ok(())
                };
                for (k, e) in edges {
                    let mut ln = BytesStart::new(k);
                    ln.push_attribute(("w", ((e.width_pt * 12700.0).round() as i64).to_string().as_str()));
                    writer.write_event(Event::Start(ln))?;
                    match e.color {
                        Some(color) => solid(writer, color)?,
                        None => writer.write_event(Event::Empty(BytesStart::new("a:noFill")))?,
                    }
                    writer.write_event(Event::End(BytesEnd::new(k)))?;
                }
                match cell.fill {
                    Some(fill) => solid(writer, fill)?,
                    None if cell.no_fill => writer.write_event(Event::Empty(BytesStart::new("a:noFill")))?,
                    None => {}
                }
                writer.write_event(Event::End(BytesEnd::new("a:tcPr")))?;
            }
            writer.write_event(Event::End(BytesEnd::new("a:tc")))?;
        }
        writer.write_event(Event::End(BytesEnd::new("a:tr")))?;
    }
    writer.write_event(Event::End(BytesEnd::new("a:tbl")))?;
    writer.write_event(Event::End(BytesEnd::new("a:graphicData")))?;
    writer.write_event(Event::End(BytesEnd::new("a:graphic")))?;
    writer.write_event(Event::End(BytesEnd::new("p:graphicFrame")))?;
    Ok(())
}

/// A chart: a graphic frame naming its chart part by `rel_id`.
fn write_chart_frame<W: std::io::Write>(
    writer: &mut Writer<W>,
    id: usize,
    name_idx: usize,
    rel_id: &str,
    at: Placement,
) -> Result<(), quick_xml::Error> {
    writer.write_event(Event::Start(BytesStart::new("p:graphicFrame")))?;
    writer.write_event(Event::Start(BytesStart::new("p:nvGraphicFramePr")))?;
    let mut c_nv_pr = BytesStart::new("p:cNvPr");
    c_nv_pr.push_attribute(("id", id.to_string().as_str()));
    c_nv_pr.push_attribute(("name", format!("Chart {}", name_idx).as_str()));
    writer.write_event(Event::Empty(c_nv_pr))?;
    writer.write_event(Event::Empty(BytesStart::new("p:cNvGraphicFramePr")))?;
    writer.write_event(Event::Empty(BytesStart::new("p:nvPr")))?;
    writer.write_event(Event::End(BytesEnd::new("p:nvGraphicFramePr")))?;

    // Unrotated, as a table's frame is: PowerPoint doesn't rotate a
    // graphic frame.
    writer.write_event(Event::Start(BytesStart::new("p:xfrm")))?;
    let mut off = BytesStart::new("a:off");
    off.push_attribute(("x", emu(at.x).as_str()));
    off.push_attribute(("y", emu_y(at.y).as_str()));
    writer.write_event(Event::Empty(off))?;
    let mut ext = BytesStart::new("a:ext");
    ext.push_attribute(("cx", emu(at.w).as_str()));
    ext.push_attribute(("cy", emu_y(at.h).as_str()));
    writer.write_event(Event::Empty(ext))?;
    writer.write_event(Event::End(BytesEnd::new("p:xfrm")))?;

    writer.write_event(Event::Start(BytesStart::new("a:graphic")))?;
    let mut data = BytesStart::new("a:graphicData");
    data.push_attribute(("uri", super::chart::CHART_NS));
    writer.write_event(Event::Start(data))?;
    let mut chart = BytesStart::new("c:chart");
    chart.push_attribute(("xmlns:c", super::chart::CHART_NS));
    chart.push_attribute(("r:id", rel_id));
    writer.write_event(Event::Empty(chart))?;
    writer.write_event(Event::End(BytesEnd::new("a:graphicData")))?;
    writer.write_event(Event::End(BytesEnd::new("a:graphic")))?;
    writer.write_event(Event::End(BytesEnd::new("p:graphicFrame")))?;
    Ok(())
}

fn write_image<W: std::io::Write>(
    writer: &mut Writer<W>,
    id: usize,
    name_idx: usize,
    rel_id: &str,
    at: Placement,
    crop: &crate::engine::Crop,
) -> Result<(), quick_xml::Error> {
    writer.write_event(Event::Start(BytesStart::new("p:pic")))?;

    // nvPicPr
    writer.write_event(Event::Start(BytesStart::new("p:nvPicPr")))?;
    let mut c_nv_pr = BytesStart::new("p:cNvPr");
    c_nv_pr.push_attribute(("id", id.to_string().as_str()));
    c_nv_pr.push_attribute(("name", format!("Image {}", name_idx).as_str()));
    writer.write_event(Event::Empty(c_nv_pr))?;
    writer.write_event(Event::Empty(BytesStart::new("p:cNvPicPr")))?;
    writer.write_event(Event::Empty(BytesStart::new("p:nvPr")))?;
    writer.write_event(Event::End(BytesEnd::new("p:nvPicPr")))?;

    // blipFill
    writer.write_event(Event::Start(BytesStart::new("p:blipFill")))?;
    let mut blip = BytesStart::new("a:blip");
    blip.push_attribute(("r:embed", rel_id));
    writer.write_event(Event::Empty(blip))?;
    if !crop.is_none() {
        // Each side in thousandths of a percent of the source.
        let mut src = BytesStart::new("a:srcRect");
        for (key, v) in [("l", crop.left), ("t", crop.top), ("r", crop.right), ("b", crop.bottom)] {
            if v != 0.0 {
                src.push_attribute((key, ((v * 100_000.0).round() as i64).to_string().as_str()));
            }
        }
        writer.write_event(Event::Empty(src))?;
    }
    writer.write_event(Event::Start(BytesStart::new("a:stretch")))?;
    writer.write_event(Event::Empty(BytesStart::new("a:fillRect")))?;
    writer.write_event(Event::End(BytesEnd::new("a:stretch")))?;
    writer.write_event(Event::End(BytesEnd::new("p:blipFill")))?;

    // spPr
    writer.write_event(Event::Start(BytesStart::new("p:spPr")))?;
    write_xfrm_flipped(writer, at, (crop.flip_h, crop.flip_v))?;

    let mut prst_geom = BytesStart::new("a:prstGeom");
    prst_geom.push_attribute(("prst", "rect"));
    writer.write_event(Event::Start(prst_geom))?;
    writer.write_event(Event::Empty(BytesStart::new("a:avLst")))?;
    writer.write_event(Event::End(BytesEnd::new("a:prstGeom")))?;

    writer.write_event(Event::End(BytesEnd::new("p:spPr")))?;

    writer.write_event(Event::End(BytesEnd::new("p:pic")))?;
    Ok(())
}

// ── Slide masters ────────────────────────────────────────────────────
//
// Decks *reads* a master from an imported deck and renders it — the canvas
// and the sidebar thumbnails both consult it — but neither writer emitted
// one, so every save handed the reader a package with no master and the
// reader synthesised a white default in its place. An imported deck lost
// its design on the first save, not only on recovery.
//
// A pptx master is three parts, not one. `p:sldMaster` carries the
// decorations and the colour map; a `p:sldLayout` sits between it and the
// slides, and it is the layout a slide relates to. The reader walks exactly
// that chain (slide rels -> slideLayout -> its rels -> slideMaster), so all
// three have to be present and related for a master to come back.
//
// Decorations go on the master and the layout's shape tree is left empty:
// the reader concatenates both, so writing the shapes twice would double
// them on every save.

/// The empty group-shape prelude every `p:spTree` opens with.
fn write_group_prelude<W: std::io::Write>(
    writer: &mut Writer<W>,
) -> Result<(), quick_xml::Error> {
    writer.write_event(Event::Start(BytesStart::new("p:nvGrpSpPr")))?;
    let mut c_nv_pr = BytesStart::new("p:cNvPr");
    c_nv_pr.push_attribute(("id", "1"));
    c_nv_pr.push_attribute(("name", ""));
    writer.write_event(Event::Empty(c_nv_pr))?;
    writer.write_event(Event::Empty(BytesStart::new("p:cNvGrpSpPr")))?;
    writer.write_event(Event::Empty(BytesStart::new("p:nvPr")))?;
    writer.write_event(Event::End(BytesEnd::new("p:nvGrpSpPr")))?;

    writer.write_event(Event::Start(BytesStart::new("p:grpSpPr")))?;
    writer.write_event(Event::Start(BytesStart::new("a:xfrm")))?;
    for (tag, a, b) in [
        ("a:off", "x", "y"),
        ("a:ext", "cx", "cy"),
        ("a:chOff", "x", "y"),
        ("a:chExt", "cx", "cy"),
    ] {
        let mut e = BytesStart::new(tag);
        e.push_attribute((a, "0"));
        e.push_attribute((b, "0"));
        writer.write_event(Event::Empty(e))?;
    }
    writer.write_event(Event::End(BytesEnd::new("a:xfrm")))?;
    writer.write_event(Event::End(BytesEnd::new("p:grpSpPr")))?;
    Ok(())
}

/// Emit `p:bg` for an explicit colour, white included: an explicit white
/// background is not the absence of one (DCK-006), and Impress preserves
/// an explicit `p:bg`. Only an empty (absent) or unparseable background
/// is left out, so a deck that never set one is not rewritten with one.
fn write_background<W: std::io::Write>(
    writer: &mut Writer<W>,
    background: &str,
) -> Result<(), quick_xml::Error> {
    let bg = background.trim_start_matches('#');
    if bg.len() != 6 {
        return Ok(());
    }
    writer.write_event(Event::Start(BytesStart::new("p:bg")))?;
    writer.write_event(Event::Start(BytesStart::new("p:bgPr")))?;
    writer.write_event(Event::Start(BytesStart::new("a:solidFill")))?;
    let mut clr = BytesStart::new("a:srgbClr");
    clr.push_attribute(("val", bg.to_uppercase().as_str()));
    writer.write_event(Event::Empty(clr))?;
    writer.write_event(Event::End(BytesEnd::new("a:solidFill")))?;
    writer.write_event(Event::Empty(BytesStart::new("a:effectLst")))?;
    writer.write_event(Event::End(BytesEnd::new("p:bgPr")))?;
    writer.write_event(Event::End(BytesEnd::new("p:bg")))?;
    Ok(())
}

/// `p:bg` for a picture stretched over the slide (relationship `rel_id`),
/// its `a:fillRect` insets in thousandths of a percent and omitted when
/// the picture fills the slide exactly, as PowerPoint writes it.
fn background_picture_xml(rel_id: &str, fill: &crate::engine::FillRect) -> String {
    let inset = |name: &str, v: f64| {
        let v = (v * 100_000.0).round() as i64;
        if v == 0 { String::new() } else { format!(" {name}=\"{v}\"") }
    };
    format!(
        "<p:bg><p:bgPr><a:blipFill dpi=\"0\" rotWithShape=\"1\"><a:blip r:embed=\"{rel_id}\"/><a:srcRect/>\
         <a:stretch><a:fillRect{}{}{}{}/></a:stretch></a:blipFill><a:effectLst/></p:bgPr></p:bg>",
        inset("l", fill.left),
        inset("t", fill.top),
        inset("r", fill.right),
        inset("b", fill.bottom),
    )
}

/// Write a master's decoration shapes.
///
/// Images are skipped: they would need a media part and a relationship per
/// master, and the master reader parses `p:sp` only, so writing one would
/// be a part nothing reads. Text, rects and circles are what it reads, and
/// they are what this writes.
/// A master's or layout's pictures as they are written: each is the part's
/// relationship `rId{first_rel + k}` to its media part (`images`).
struct PartPictures<'a> {
    first_rel: usize,
    targets: Vec<String>,
    images: &'a mut PptxMedia,
}

impl PartPictures<'_> {
    /// The relationship id for a picture of the file at `path`.
    fn add(&mut self, path: &str) -> String {
        self.targets.push(self.images.target(path));
        format!("rId{}", self.first_rel + self.targets.len() - 1)
    }
}

/// The package's `ppt/media` parts. A file is stored once however many
/// slides, layouts and masters show it, and each part is named with the
/// picture's real extension, so a JPEG is not a `.png` part (#1984).
#[derive(Default)]
struct PptxMedia {
    /// Source path and part name (`image3.jpg`), in first-use order.
    parts: Vec<(String, String)>,
    by_path: std::collections::HashMap<String, usize>,
}

impl PptxMedia {
    /// The relationship target (`../media/imageN.ext`) for the picture at
    /// `path`, adding its part the first time the file is seen.
    fn target(&mut self, path: &str) -> String {
        let i = match self.by_path.get(path) {
            Some(&i) => i,
            None => {
                let (ext, _) = crate::image_px::media_type(path);
                self.parts.push((path.to_string(), format!("image{}.{ext}", self.parts.len() + 1)));
                self.by_path.insert(path.to_string(), self.parts.len() - 1);
                self.parts.len() - 1
            }
        };
        format!("../media/{}", self.parts[i].1)
    }
}

fn write_master_shapes<W: std::io::Write>(
    writer: &mut Writer<W>,
    shapes: &[SlideObject],
    pictures: &mut PartPictures<'_>,
) -> Result<(), quick_xml::Error> {
    for (j, obj) in shapes.iter().enumerate() {
        let id = 2 + j;
        match obj {
            SlideObject::TextBox { text, x, y, w, h, runs, rotation, body } => write_text_box(
                writer,
                id,
                j + 1,
                Placement { x: *x, y: *y, w: *w, h: *h, rotation: *rotation },
                text,
                runs,
                body,
                None,
                &LinkRels::new(),
            )?,
            SlideObject::Rect { x, y, w, h, rotation } => write_rect(
                writer,
                id,
                j + 1,
                Placement { x: *x, y: *y, w: *w, h: *h, rotation: *rotation },
            )?,
            SlideObject::Circle { x, y, r, rotation } => {
                write_circle(writer, id, j + 1, Placement::of_circle(*x, *y, *r, *rotation))?
            }
            SlideObject::Shape { kind, x, y, w, h, rotation, style } => write_shape(
                writer,
                id,
                j + 1,
                Placement { x: *x, y: *y, w: *w, h: *h, rotation: *rotation },
                kind,
                style,
            )?,
            SlideObject::Table { x, y, w, h, rotation, table } => write_table(
                writer,
                id,
                j + 1,
                Placement { x: *x, y: *y, w: *w, h: *h, rotation: *rotation },
                table,
                &LinkRels::new(),
            )?,
            SlideObject::Image { path, x, y, w, h, rotation, crop } => {
                let rel = pictures.add(path);
                write_image(writer, id, j + 1, &rel, Placement { x: *x, y: *y, w: *w, h: *h, rotation: *rotation }, crop)?
            }
            SlideObject::Chart { .. } => {}
        }
    }
    Ok(())
}

/// The `p:clrMap` a `p:sldMaster` is required to carry.
///
/// Identity mapping: it names the theme slots the master's colours come
/// from, and `theme_part_xml` writes those slots with the conventional
/// Office values, so mapping each to itself is what the two agree on.
/// (This said "the suite has no theme, so there is nothing to remap" until
/// the theme part existed.)
const CLR_MAP: &str = "<p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" \
     accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" \
     accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/>";

const PART_NS: [(&str, &str); 3] = [
    ("xmlns:a", "http://schemas.openxmlformats.org/drawingml/2006/main"),
    ("xmlns:r", "http://schemas.openxmlformats.org/officeDocument/2006/relationships"),
    ("xmlns:p", "http://schemas.openxmlformats.org/presentationml/2006/main"),
];

/// The `p:clrMap` for `master`: its own colour map when it states one,
/// else the identity mapping above, byte-identical to what the writer
/// has always emitted.
fn clr_map_xml(master: &MasterSlide) -> String {
    if master.color_map.is_empty() {
        return CLR_MAP.to_string();
    }
    // The twelve presentation names in schema order, each to the slot
    // the master maps it to, or to itself when it maps nothing.
    let names = ["bg1", "tx1", "bg2", "tx2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink"];
    let mut out = String::from("<p:clrMap");
    for name in names {
        let slot = master.color_map.get(name).map(String::as_str).unwrap_or(name);
        out.push_str(&format!(" {name}=\"{slot}\""));
    }
    out.push_str("/>");
    out
}

/// `ppt/theme/themeN.xml` — where a pptx keeps a master's colours and its
/// default font.
///
/// OOXML has no "default font" attribute on a master: the body font lives
/// in the theme's `a:fontScheme/a:minorFont`, and the heading font in
/// `a:majorFont`. Decks models one font per master, so both are written
/// from it — writing only `minorFont` would leave a reader that consults
/// the major font (headings) falling back to something else, which is a
/// silent half-carry of the kind this row keeps collecting.
///
/// A theme is also **required** rather than optional: ECMA-376 gives every
/// `p:sldMaster` exactly one theme relationship, and until now the writer
/// emitted masters with none. Impress opened those packages anyway, which
/// is why nothing caught it.
///
/// A master that names a retained theme (`Deck.themes`) writes that
/// theme's own slots, fonts and name back (DCK-006); any other master
/// writes the conventional slots and its own font, as before. Either way
/// `a:clrScheme` and `a:fmtScheme` are present because a `a:themeElements`
/// missing either is rejected outright by stricter readers.
fn theme_part_xml(master: &MasterSlide, retained: Option<&super::theme::Theme>) -> String {
    let name = retained.map(|t| t.name.as_str()).unwrap_or(master.name.as_str());
    let scheme = match retained {
        Some(t) => {
            // The part's own slots, in schema order; dk1/lt1 keep the
            // conventional system colours when the part states the
            // default values for them, so a round trip through a package
            // that used them does not churn the bytes.
            let slot = |slot: &str, sys: Option<&str>| -> String {
                let hex = t.colors.get(slot).map(String::as_str).unwrap_or("");
                match (slot, hex, sys) {
                    ("dk1", "000000", Some(_)) | ("lt1", "FFFFFF", Some(_)) => sys.unwrap_or_default().to_string(),
                    _ if hex.len() == 6 => format!("<a:srgbClr val=\"{hex}\"/>"),
                    _ => sys.unwrap_or_default().to_string(),
                }
            };
            let dk1 = "<a:sysClr val=\"windowText\" lastClr=\"000000\"/>";
            let lt1 = "<a:sysClr val=\"window\" lastClr=\"FFFFFF\"/>";
            let slots = ["dk1", "lt1", "dk2", "lt2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink"];
            slots
                .iter()
                .map(|s| {
                    let sys = match *s {
                        "dk1" => Some(dk1),
                        "lt1" => Some(lt1),
                        _ => None,
                    };
                    format!("<{s}>{}</{s}>", slot(s, sys))
                })
                .collect::<String>()
        }
        None => "<a:dk1><a:sysClr val=\"windowText\" lastClr=\"000000\"/></a:dk1>\
         <a:lt1><a:sysClr val=\"window\" lastClr=\"FFFFFF\"/></a:lt1>\
         <a:dk2><a:srgbClr val=\"44546A\"/></a:dk2>\
         <a:lt2><a:srgbClr val=\"E7E6E6\"/></a:lt2>\
         <a:accent1><a:srgbClr val=\"4472C4\"/></a:accent1>\
         <a:accent2><a:srgbClr val=\"ED7D31\"/></a:accent2>\
         <a:accent3><a:srgbClr val=\"A5A5A5\"/></a:accent3>\
         <a:accent4><a:srgbClr val=\"FFC000\"/></a:accent4>\
         <a:accent5><a:srgbClr val=\"5B9BD5\"/></a:accent5>\
         <a:accent6><a:srgbClr val=\"70AD47\"/></a:accent6>\
         <a:hlink><a:srgbClr val=\"0563C1\"/></a:hlink>\
         <a:folHlink><a:srgbClr val=\"954F72\"/></a:folHlink>"
            .to_string(),
    };
    // The retained fonts, or the master's own font for both schemes.
    let (major, minor) = match retained {
        Some(t) => (
            t.major_font.as_deref().unwrap_or(master.font_family()),
            t.minor_font.as_deref().unwrap_or(master.font_family()),
        ),
        None => (master.font_family(), master.font_family()),
    };
    let (major, minor) = (quick_xml::escape::escape(major), quick_xml::escape::escape(minor));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         name=\"{name}\"><a:themeElements>\
         <a:clrScheme name=\"Office\">{scheme}</a:clrScheme>\
         <a:fontScheme name=\"Office\">\
         <a:majorFont><a:latin typeface=\"{major}\"/><a:ea typeface=\"\"/>\
         <a:cs typeface=\"\"/></a:majorFont>\
         <a:minorFont><a:latin typeface=\"{minor}\"/><a:ea typeface=\"\"/>\
         <a:cs typeface=\"\"/></a:minorFont>\
         </a:fontScheme>\
         <a:fmtScheme name=\"Office\">\
         <a:fillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>\
         <a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>\
         <a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:fillStyleLst>\
         <a:lnStyleLst><a:ln><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln>\
         <a:ln><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln>\
         <a:ln><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln></a:lnStyleLst>\
         <a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle>\
         <a:effectStyle><a:effectLst/></a:effectStyle>\
         <a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst>\
         <a:bgFillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>\
         <a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>\
         <a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:bgFillStyleLst>\
         </a:fmtScheme></a:themeElements></a:theme>",
        name = quick_xml::escape::escape(name),
    )
}

/// The layout parts a deck is written with, in part order: for each master,
/// one per layout, or (a master without layouts) one empty blank layout,
/// `(master, layout)`.
fn layout_parts(deck: &Deck) -> Vec<(usize, Option<usize>)> {
    deck.masters
        .iter()
        .enumerate()
        .flat_map(|(k, m)| {
            let n = m.layouts.len();
            if n == 0 { vec![(k, None)] } else { (0..n).map(|j| (k, Some(j))).collect() }
        })
        .collect()
}

/// The layout part (1-based, as named) a slide on master `k`, layout
/// `layout`, relates to. A slide with no layout on a master with layouts
/// takes the first.
fn layout_part_of(parts: &[(usize, Option<usize>)], k: usize, layout: Option<usize>) -> Option<usize> {
    let want = |p: &(usize, Option<usize>)| p.0 == k && (p.1 == layout || p.1.is_none());
    parts
        .iter()
        .position(want)
        .or_else(|| parts.iter().position(|p| p.0 == k))
        .map(|i| i + 1)
}

/// `ppt/slideMasters/slideMasterN.xml` — the decorations and the colour map.
/// Its layouts are `layouts` (their part numbers), as `rId1..`.
fn master_part_xml(master: &MasterSlide, layouts: &[usize], pictures: &mut PartPictures<'_>) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut writer = Writer::new(std::io::Cursor::new(&mut out));
        writer
            .write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), Some("yes"))))
            .map_err(|e| e.to_string())?;
        let mut root = BytesStart::new("p:sldMaster");
        for (k, v) in PART_NS {
            root.push_attribute((k, v));
        }
        writer.write_event(Event::Start(root)).map_err(|e| e.to_string())?;
        let mut c_sld = BytesStart::new("p:cSld");
        c_sld.push_attribute(("name", master.name.as_str()));
        writer.write_event(Event::Start(c_sld)).map_err(|e| e.to_string())?;
        write_background(&mut writer, &master.background).map_err(|e| e.to_string())?;
        writer.write_event(Event::Start(BytesStart::new("p:spTree"))).map_err(|e| e.to_string())?;
        write_group_prelude(&mut writer).map_err(|e| e.to_string())?;
        write_master_shapes(&mut writer, &master.shapes, pictures).map_err(|e| e.to_string())?;
        writer.write_event(Event::End(BytesEnd::new("p:spTree"))).map_err(|e| e.to_string())?;
        writer.write_event(Event::End(BytesEnd::new("p:cSld"))).map_err(|e| e.to_string())?;
        writer.write_event(Event::End(BytesEnd::new("p:sldMaster"))).map_err(|e| e.to_string())?;
    }
    let mut xml = out;
    // The colour map and the layout list are fixed text; splicing them in
    // after the tree keeps the event writer to the parts that vary.
    let close = b"</p:sldMaster>";
    let at = xml.len() - close.len();
    // Layout ids share one space with the masters' (from 2147483648) and
    // must be unique in the package: the part number keeps them so.
    let ids: String = layouts
        .iter()
        .enumerate()
        .map(|(i, n)| format!("<p:sldLayoutId id=\"{}\" r:id=\"rId{}\"/>", 2_147_483_648u64 + 1000 + *n as u64, i + 1))
        .collect();
    let tail = format!("{}<p:sldLayoutIdLst>{ids}</p:sldLayoutIdLst>", clr_map_xml(master));
    xml.splice(at..at, tail.into_bytes());
    Ok(xml)
}

/// `ppt/slideLayouts/slideLayoutN.xml` — the part a slide actually relates
/// to. For a master without layouts it is empty on purpose (see the module
/// note above) and carries the master's name and background, so a reader
/// that consults the layout first still sees them. A layout of the model
/// (decks_core::layouts) is written as itself: its kind, name, own
/// background and decorations, and a placeholder per place.
fn layout_part_xml(master: &MasterSlide, layout: Option<&crate::layouts::Layout>, pictures: &mut PartPictures<'_>) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut writer = Writer::new(std::io::Cursor::new(&mut out));
        writer
            .write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), Some("yes"))))
            .map_err(|e| e.to_string())?;
        let mut root = BytesStart::new("p:sldLayout");
        for (k, v) in PART_NS {
            root.push_attribute((k, v));
        }
        root.push_attribute(("type", layout.map_or("blank", |l| l.kind.to_pptx())));
        root.push_attribute(("preserve", "1"));
        if layout.is_some_and(|l| !l.show_master_shapes) {
            root.push_attribute(("showMasterSp", "0"));
        }
        writer.write_event(Event::Start(root)).map_err(|e| e.to_string())?;
        let mut c_sld = BytesStart::new("p:cSld");
        c_sld.push_attribute(("name", layout.map_or(master.name.as_str(), |l| l.name.as_str())));
        writer.write_event(Event::Start(c_sld)).map_err(|e| e.to_string())?;
        match layout {
            None => write_background(&mut writer, &master.background).map_err(|e| e.to_string())?,
            Some(l) => {
                if let Some(bg) = &l.background {
                    write_background(&mut writer, bg).map_err(|e| e.to_string())?;
                }
            }
        }
        writer.write_event(Event::Start(BytesStart::new("p:spTree"))).map_err(|e| e.to_string())?;
        write_group_prelude(&mut writer).map_err(|e| e.to_string())?;
        if let Some(l) = layout {
            write_master_shapes(&mut writer, &l.shapes, pictures).map_err(|e| e.to_string())?;
            let mut bodies = 0u32;
            for (j, p) in l.placeholders.iter().enumerate() {
                let idx = placeholder_idx(p.role, bodies);
                if p.role == crate::layouts::Placeholder::Body {
                    bodies += 1;
                }
                write_layout_placeholder(&mut writer, 1000 + j, p, idx).map_err(|e| e.to_string())?;
            }
        }
        writer.write_event(Event::End(BytesEnd::new("p:spTree"))).map_err(|e| e.to_string())?;
        writer.write_event(Event::End(BytesEnd::new("p:cSld"))).map_err(|e| e.to_string())?;
        writer.write_event(Event::End(BytesEnd::new("p:sldLayout"))).map_err(|e| e.to_string())?;
    }
    let mut xml = out;
    let close = b"</p:sldLayout>";
    let at = xml.len() - close.len();
    xml.splice(at..at, b"<p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>".to_vec());
    Ok(xml)
}

/// One placeholder of a layout: its place and nothing else, so a slide's
/// box that fills it takes all its look from itself.
fn write_layout_placeholder<W: std::io::Write>(
    writer: &mut Writer<W>,
    id: usize,
    p: &crate::layouts::LayoutPlaceholder,
    ph_idx: Option<u32>,
) -> Result<(), quick_xml::Error> {
    writer.write_event(Event::Start(BytesStart::new("p:sp")))?;
    writer.write_event(Event::Start(BytesStart::new("p:nvSpPr")))?;
    let mut c_nv_pr = BytesStart::new("p:cNvPr");
    c_nv_pr.push_attribute(("id", id.to_string().as_str()));
    c_nv_pr.push_attribute(("name", format!("{:?} Placeholder {id}", p.role).as_str()));
    writer.write_event(Event::Empty(c_nv_pr))?;
    // The place's source identity writes back when it has one, so the
    // identity round-trips; otherwise the role's own type and index.
    let ty = if p.source_ty.is_empty() { p.role.to_pptx() } else { p.source_ty.as_str() };
    write_placeholder_nv(writer, ty, p.source_idx.or(ph_idx))?;
    writer.write_event(Event::End(BytesEnd::new("p:nvSpPr")))?;
    writer.write_event(Event::Start(BytesStart::new("p:spPr")))?;
    write_xfrm(writer, Placement { x: p.x, y: p.y, w: p.w, h: p.h, rotation: 0.0 })?;
    writer.write_event(Event::End(BytesEnd::new("p:spPr")))?;
    writer.write_event(Event::Start(BytesStart::new("p:txBody")))?;
    writer.write_event(Event::Empty(BytesStart::new("a:bodyPr")))?;
    writer.write_event(Event::Empty(BytesStart::new("a:lstStyle")))?;
    writer.write_event(Event::Start(BytesStart::new("a:p")))?;
    writer.write_event(Event::Empty(BytesStart::new("a:endParaRPr")))?;
    writer.write_event(Event::End(BytesEnd::new("a:p")))?;
    writer.write_event(Event::End(BytesEnd::new("p:txBody")))?;
    writer.write_event(Event::End(BytesEnd::new("p:sp")))?;
    Ok(())
}

/// A slide's `p:transition`, after `p:cSld`. Magic Move is PowerPoint's
/// Morph, which lives in the 2015 namespace: written as
/// `mc:AlternateContent` with a fade Fallback, as PowerPoint writes it, so
/// a reader that doesn't know Morph (LibreOffice) still dissolves.
fn transition_xml(t: Transition) -> Option<String> {
    let plain = |kind: &str| format!("<p:transition spd=\"med\"><p:{kind}/></p:transition>");
    Some(match t {
        Transition::None => return None,
        Transition::Fade => plain("fade"),
        Transition::Push => "<p:transition spd=\"med\"><p:push dir=\"l\"/></p:transition>".into(),
        Transition::Wipe => "<p:transition spd=\"med\"><p:wipe dir=\"r\"/></p:transition>".into(),
        Transition::MagicMove => "<mc:AlternateContent xmlns:mc=\"http://schemas.openxmlformats.org/markup-compatibility/2006\">\
            <mc:Choice xmlns:p159=\"http://schemas.microsoft.com/office/powerpoint/2015/09/main\" Requires=\"p159\">\
            <p:transition spd=\"slow\"><p159:morph option=\"byObject\"/></p:transition></mc:Choice>\
            <mc:Fallback><p:transition spd=\"slow\"><p:fade/></p:transition></mc:Fallback></mc:AlternateContent>"
            .into(),
    })
}

/// A relationships part carrying `(kind, target)` in order, numbered from
/// `rId1`.
///
/// Order is load-bearing for a master: `master_part_xml` names its layout
/// as `rId1` in fixed text, so the layout has to come first and the theme
/// after it.
const IMAGE_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
const HYPERLINK_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink";

fn rels_part(rels: &[(&str, &str)]) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n",
    );
    for (i, (kind, target)) in rels.iter().enumerate() {
        out.push_str(&format!(
            "  <Relationship Id=\"rId{}\" \
             Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}\" \
             Target=\"{target}\"/>\n",
            i + 1
        ));
    }
    out.push_str("</Relationships>");
    out
}

pub fn write_pptx(path: &str, deck: &Deck) -> Result<(), String> {
    let bytes = write_pptx_bytes(deck)?;
    suite_common_core::atomic_save::atomic_write_bytes(std::path::Path::new(path), &bytes)
}

/// Render the deck to an in-memory .pptx buffer without touching disk —
/// shared by the real save path (above) and autosave snapshots.
#[expect(clippy::too_many_lines)] // baseline (#2269): remove when split
pub fn write_pptx_bytes(deck: &Deck) -> Result<Vec<u8>, String> {
    // Every length below goes back onto the deck's own slide size.
    let _page = PageScale::set(deck);
    // Built fully in memory, then placed atomically — see
    // suite_common_core::atomic_save and odp::write for why.
    let buf = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(buf);

    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o755);

    // Track images to add to ppt/media/
    let mut images_to_add = PptxMedia::default();
    // Chart parts, numbered through the deck in slide and object order.
    let mut charts: Vec<String> = Vec::new();
    let chart_total = deck
        .slides
        .iter()
        .flat_map(|s| &s.objects)
        .filter(|o| matches!(o, SlideObject::Chart { .. }))
        .count();

    // 1. Write [Content_Types].xml
    let mut content_types = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n\
           <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n\
           <Default Extension=\"xml\" ContentType=\"application/xml\"/>\n\
           <Default Extension=\"png\" ContentType=\"image/png\"/>\n\
           <Default Extension=\"jpeg\" ContentType=\"image/jpeg\"/>\n\
           <Default Extension=\"jpg\" ContentType=\"image/jpeg\"/>\n\
           <Default Extension=\"gif\" ContentType=\"image/gif\"/>\n\
           <Default Extension=\"svg\" ContentType=\"image/svg+xml\"/>\n\
           <Default Extension=\"webp\" ContentType=\"image/webp\"/>\n\
           <Default Extension=\"bmp\" ContentType=\"image/bmp\"/>\n\
           <Default Extension=\"tiff\" ContentType=\"image/tiff\"/>\n\
           <Default Extension=\"emf\" ContentType=\"image/x-emf\"/>\n\
           <Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/>\n"
    );
    for (i, slide) in deck.slides.iter().enumerate() {
        content_types.push_str(&format!(
            "  <Override PartName=\"/ppt/slides/slide{}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>\n",
            i + 1
        ));
        if !slide.notes.is_empty() {
            content_types.push_str(&format!(
                "  <Override PartName=\"/ppt/notesSlides/notesSlide{}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml\"/>\n",
                i + 1
            ));
        }
    }
    let parts = layout_parts(deck);
    for k in 0..deck.masters.len() {
        content_types.push_str(&format!(
            "  <Override PartName=\"/ppt/slideMasters/slideMaster{n}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml\"/>\n\
             \x20 <Override PartName=\"/ppt/theme/theme{n}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.theme+xml\"/>\n",
            n = k + 1
        ));
    }
    for n in 1..=parts.len() {
        content_types.push_str(&format!(
            "  <Override PartName=\"/ppt/slideLayouts/slideLayout{n}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml\"/>\n"
        ));
    }
    for n in 1..=chart_total {
        content_types.push_str(&format!(
            "  <Override PartName=\"/ppt/charts/chart{n}.xml\" ContentType=\"{}\"/>\n",
            super::chart::CHART_CONTENT_TYPE
        ));
    }
    content_types.push_str("</Types>");
    zip.start_file("[Content_Types].xml", options).map_err(|e| e.to_string())?;
    zip.write_all(content_types.as_bytes()).map_err(|e| e.to_string())?;

    // 2. Write _rels/.rels
    let rels =
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n\
           <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"ppt/presentation.xml\"/>\n\
         </Relationships>";
    zip.start_file("_rels/.rels", options).map_err(|e| e.to_string())?;
    zip.write_all(rels.as_bytes()).map_err(|e| e.to_string())?;

    // 3. Write ppt/presentation.xml
    let mut presentation = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <p:presentation xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"\n\
                         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"\n\
                         xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">\n\
           <p:sldMasterIdLst>\n"
    );
    // The schema orders p:sldMasterIdLst before p:sldIdLst, and the master
    // relationship ids follow the slides' so the slide loop above keeps
    // rId1..rIdN.
    for k in 0..deck.masters.len() {
        presentation.push_str(&format!(
            "    <p:sldMasterId id=\"{}\" r:id=\"rId{}\"/>\n",
            2_147_483_648u64 + k as u64,
            deck.slides.len() + 1 + k,
        ));
    }
    presentation.push_str("  </p:sldMasterIdLst>\n  <p:sldIdLst>\n");
    for i in 0..deck.slides.len() {
        presentation.push_str(&format!(
            "    <p:sldId id=\"{}\" r:id=\"rId{}\"/>\n",
            256 + i,
            i + 1
        ));
    }
    let (cx, cy) = slide_size_emu();
    presentation.push_str(&format!(
        "  </p:sldIdLst>\n\
           <p:sldSz cx=\"{cx}\" cy=\"{cy}\"/>\n\
           <p:notesSz cx=\"6858000\" cy=\"9144000\"/>\n\
         </p:presentation>"
    ));
    zip.start_file("ppt/presentation.xml", options).map_err(|e| e.to_string())?;
    zip.write_all(presentation.as_bytes()).map_err(|e| e.to_string())?;

    // 4. Write ppt/_rels/presentation.xml.rels
    let mut pres_rels = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n"
    );
    for i in 0..deck.slides.len() {
        pres_rels.push_str(&format!(
            "  <Relationship Id=\"{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{}.xml\"/>\n",
            format_args!("rId{}", i + 1),
            i + 1
        ));
    }
    for k in 0..deck.masters.len() {
        pres_rels.push_str(&format!(
            "  <Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"slideMasters/slideMaster{}.xml\"/>\n",
            deck.slides.len() + 1 + k,
            k + 1,
        ));
    }
    pres_rels.push_str("</Relationships>");
    zip.start_file("ppt/_rels/presentation.xml.rels", options).map_err(|e| e.to_string())?;
    zip.write_all(pres_rels.as_bytes()).map_err(|e| e.to_string())?;

    // 5. Write each slide using quick-xml Writer
    for (i, slide) in deck.slides.iter().enumerate() {
        let mut slide_data = Vec::new();
        let mut slide_rels = Vec::new();
        {
            let mut writer = Writer::new(std::io::Cursor::new(&mut slide_data));

            // Write declaration
            writer.write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), Some("yes")))).map_err(|e| e.to_string())?;

            // Open p:sld
            let mut sld = BytesStart::new("p:sld");
            sld.push_attribute(("xmlns:a", "http://schemas.openxmlformats.org/drawingml/2006/main"));
            sld.push_attribute(("xmlns:r", "http://schemas.openxmlformats.org/officeDocument/2006/relationships"));
            sld.push_attribute(("xmlns:p", "http://schemas.openxmlformats.org/presentationml/2006/main"));
            // PowerPoint's "Hide Slide"; a shown slide writes nothing, so a
            // deck with none hidden is written as before.
            if slide.hidden {
                sld.push_attribute(("show", "0"));
            }
            if slide.fields.hide_master_objects {
                sld.push_attribute(("showMasterSp", "0"));
            }
            writer.write_event(Event::Start(sld)).map_err(|e| e.to_string())?;

            // The slide's name, which is what `Slide::title` is. The master
            // and layout parts above have always written theirs here; the
            // slide's was left off, so a deck's slide names survived a .odp
            // save (`draw:page/@draw:name`) and were destroyed by a .pptx
            // one — and pptx is the format an unsaved deck is snapshotted
            // in, so crash recovery lost every one of them.
            //
            // Omitted rather than written empty when there is no name: the
            // attribute is optional, and `name=""` would be a claim that
            // the slide is called nothing rather than that it is unnamed.
            let mut c_sld = BytesStart::new("p:cSld");
            if !slide.title.trim().is_empty() {
                c_sld.push_attribute(("name", slide.title.as_str()));
            }
            writer.write_event(Event::Start(c_sld)).map_err(|e| e.to_string())?;

            // Slide background when the slide states one, white included:
            // an explicit white slide on a coloured master stays white
            // (DCK-006), and Impress preserves an explicit p:bg. A picture
            // is written as PowerPoint writes one: a stretched blip fill
            // with its `a:fillRect`, the picture a media part of its own.
            let bg = slide.background.trim_start_matches('#');
            if let Some(pic) = &slide.background_picture {
                let rel_id = format!("rId{}", slide_rels.len() + 1);
                slide_rels.push((rel_id.clone(), IMAGE_REL, images_to_add.target(&pic.path)));
                writer.get_mut().write_all(background_picture_xml(&rel_id, &pic.fill).as_bytes()).map_err(|e| e.to_string())?;
            } else if bg.len() == 6 {
                writer.write_event(Event::Start(BytesStart::new("p:bg"))).map_err(|e| e.to_string())?;
                writer.write_event(Event::Start(BytesStart::new("p:bgPr"))).map_err(|e| e.to_string())?;
                writer.write_event(Event::Start(BytesStart::new("a:solidFill"))).map_err(|e| e.to_string())?;
                let mut clr = BytesStart::new("a:srgbClr");
                clr.push_attribute(("val", bg.to_uppercase().as_str()));
                writer.write_event(Event::Empty(clr)).map_err(|e| e.to_string())?;
                writer.write_event(Event::End(BytesEnd::new("a:solidFill"))).map_err(|e| e.to_string())?;
                writer.write_event(Event::Empty(BytesStart::new("a:effectLst"))).map_err(|e| e.to_string())?;
                writer.write_event(Event::End(BytesEnd::new("p:bgPr"))).map_err(|e| e.to_string())?;
                writer.write_event(Event::End(BytesEnd::new("p:bg"))).map_err(|e| e.to_string())?;
            }

            writer.write_event(Event::Start(BytesStart::new("p:spTree"))).map_err(|e| e.to_string())?;

            // Group properties
            writer.write_event(Event::Start(BytesStart::new("p:nvGrpSpPr"))).map_err(|e| e.to_string())?;
            let mut c_nv_pr = BytesStart::new("p:cNvPr");
            c_nv_pr.push_attribute(("id", "1"));
            c_nv_pr.push_attribute(("name", ""));
            writer.write_event(Event::Empty(c_nv_pr)).map_err(|e| e.to_string())?;
            writer.write_event(Event::Empty(BytesStart::new("p:cNvGrpSpPr"))).map_err(|e| e.to_string())?;
            writer.write_event(Event::Empty(BytesStart::new("p:nvPr"))).map_err(|e| e.to_string())?;
            writer.write_event(Event::End(BytesEnd::new("p:nvGrpSpPr"))).map_err(|e| e.to_string())?;

            writer.write_event(Event::Start(BytesStart::new("p:grpSpPr"))).map_err(|e| e.to_string())?;
            writer.write_event(Event::Start(BytesStart::new("a:xfrm"))).map_err(|e| e.to_string())?;

            let mut off = BytesStart::new("a:off");
            off.push_attribute(("x", "0"));
            off.push_attribute(("y", "0"));
            writer.write_event(Event::Empty(off)).map_err(|e| e.to_string())?;

            let mut ext = BytesStart::new("a:ext");
            ext.push_attribute(("cx", "0"));
            ext.push_attribute(("cy", "0"));
            writer.write_event(Event::Empty(ext)).map_err(|e| e.to_string())?;

            let mut ch_off = BytesStart::new("a:chOff");
            ch_off.push_attribute(("x", "0"));
            ch_off.push_attribute(("y", "0"));
            writer.write_event(Event::Empty(ch_off)).map_err(|e| e.to_string())?;

            let mut ch_ext = BytesStart::new("a:chExt");
            ch_ext.push_attribute(("cx", "0"));
            ch_ext.push_attribute(("cy", "0"));
            writer.write_event(Event::Empty(ch_ext)).map_err(|e| e.to_string())?;

            writer.write_event(Event::End(BytesEnd::new("a:xfrm"))).map_err(|e| e.to_string())?;
            writer.write_event(Event::End(BytesEnd::new("p:grpSpPr"))).map_err(|e| e.to_string())?;

            // The slide's text hyperlinks, one external relationship per
            // target (#1998), numbered after the background picture's.
            let mut links = LinkRels::new();
            for obj in &slide.objects {
                let runs: Vec<&Run> = match obj {
                    SlideObject::TextBox { runs, .. } => runs.iter().collect(),
                    SlideObject::Table { table, .. } => table.rows.iter().flatten().flat_map(|c| c.runs.iter()).collect(),
                    _ => Vec::new(),
                };
                for target in runs.into_iter().filter_map(|r| r.style.link.as_ref()) {
                    if !target.is_empty() && !links.contains_key(target) {
                        let rel_id = format!("rId{}", slide_rels.len() + 1);
                        slide_rels.push((rel_id.clone(), HYPERLINK_REL, target.clone()));
                        links.insert(target.clone(), rel_id);
                    }
                }
            }

            // The number, footer and date an ODP slide takes from its
            // master (page_fields): text boxes of the slide's own, under the
            // rest, which is how a pptx slide holds them.
            let at = crate::page_fields::SlidePosition::of(i, &deck.slides);
            let layout = deck.layout_of(slide);
            let master = deck.master_of(slide).filter(|_| layout.is_none_or(|l| l.show_master_shapes));
            let frames = master.into_iter().flat_map(|m| &m.shapes).chain(layout.into_iter().flat_map(|l| &l.shapes));
            let fields = frames
                .filter_map(|o| crate::page_fields::held_on_slide(o, &slide.fields, at));
            for (k, field) in fields.enumerate() {
                if let SlideObject::TextBox { text, x, y, w, h, runs, rotation, body } = &field {
                    let n = slide.objects.len() + k;
                    write_text_box(&mut writer, 2 + n, n + 1, Placement { x: *x, y: *y, w: *w, h: *h, rotation: *rotation }, text, runs, body, None, &links).map_err(|e| e.to_string())?;
                }
            }

            let mut bodies = 0u32;
            for (j, obj) in slide.objects.iter().enumerate() {
                let id = 2 + j;
                match obj {
                    SlideObject::TextBox { text, x, y, w, h, runs, rotation, body } => {
                        let ph_idx = body.placeholder.and_then(|role| placeholder_idx(role, bodies));
                        if body.placeholder == Some(crate::layouts::Placeholder::Body) {
                            bodies += 1;
                        }
                        write_text_box(&mut writer, id, j + 1, Placement { x: *x, y: *y, w: *w, h: *h, rotation: *rotation }, text, runs, body, ph_idx, &links).map_err(|e| e.to_string())?;
                    }
                    SlideObject::Rect { x, y, w, h, rotation } => {
                        write_rect(&mut writer, id, j + 1, Placement { x: *x, y: *y, w: *w, h: *h, rotation: *rotation }).map_err(|e| e.to_string())?;
                    }
                    SlideObject::Circle { x, y, r, rotation } => {
                        write_circle(&mut writer, id, j + 1, Placement::of_circle(*x, *y, *r, *rotation)).map_err(|e| e.to_string())?;
                    }
                    SlideObject::Shape { kind, x, y, w, h, rotation, style } => {
                        write_shape(&mut writer, id, j + 1, Placement { x: *x, y: *y, w: *w, h: *h, rotation: *rotation }, kind, style).map_err(|e| e.to_string())?;
                    }
                    SlideObject::Table { x, y, w, h, rotation, table } => {
                        write_table(&mut writer, id, j + 1, Placement { x: *x, y: *y, w: *w, h: *h, rotation: *rotation }, table, &links).map_err(|e| e.to_string())?;
                    }
                    SlideObject::Image { path, x, y, w, h, rotation, crop } => {
                        let rel_id = format!("rId{}", slide_rels.len() + 1);
                        slide_rels.push((rel_id.clone(), IMAGE_REL, images_to_add.target(path)));

                        write_image(&mut writer, id, j + 1, &rel_id, Placement { x: *x, y: *y, w: *w, h: *h, rotation: *rotation }, crop).map_err(|e| e.to_string())?;
                    }
                    SlideObject::Chart { x, y, w, h, rotation, chart } => {
                        // The text size back onto the file's slide, as
                        // a run's is (`file_size`).
                        let mut chart = chart.clone();
                        let back = |v: u32| file_size(v as f64).round().max(1.0) as u32;
                        chart.text_size = chart.text_size.map(back);
                        if let Some(t) = chart.title.as_mut() {
                            t.size = t.size.map(back);
                        }
                        charts.push(super::chart::chart_space_xml(&chart));
                        let rel_id = format!("rId{}", slide_rels.len() + 1);
                        slide_rels.push((rel_id.clone(), super::chart::CHART_REL, format!("../charts/chart{}.xml", charts.len())));
                        write_chart_frame(&mut writer, id, j + 1, &rel_id, Placement { x: *x, y: *y, w: *w, h: *h, rotation: *rotation }).map_err(|e| e.to_string())?;
                    }
                }
            }

            writer.write_event(Event::End(BytesEnd::new("p:spTree"))).map_err(|e| e.to_string())?;
            writer.write_event(Event::End(BytesEnd::new("p:cSld"))).map_err(|e| e.to_string())?;
            if let Some(xml) = transition_xml(slide.transition) {
                writer.get_mut().write_all(xml.as_bytes()).map_err(|e| e.to_string())?;
            }
            // Builds, after the transition as CT_Slide orders them; shapes
            // are numbered 2 + index above, so each build's stable object
            // id maps back to its cNvPr id here.
            let spid = |id: u64| slide.ids.objects.iter().position(|o| *o == id).map(|j| 2 + j as u32).unwrap_or(0);
            if let Some(xml) = super::timing::timing_xml(&slide.builds, spid) {
                writer.get_mut().write_all(xml.as_bytes()).map_err(|e| e.to_string())?;
            }
            writer.write_event(Event::End(BytesEnd::new("p:sld"))).map_err(|e| e.to_string())?;
        }

        let slide_path = format!("ppt/slides/slide{}.xml", i + 1);
        zip.start_file(&slide_path, options).map_err(|e| e.to_string())?;
        zip.write_all(&slide_data).map_err(|e| e.to_string())?;

        // Write slide relationships (images, speaker notes, and the
        // slideLayout that leads to this slide's master). The layout
        // relationship is what makes the master reachable at all, so this
        // part is now written for every slide rather than only for slides
        // that carry an image or notes.
        let has_notes = !slide.notes.is_empty();
        // The slide's master and layout, resolved by stable id (DCK-005);
        // the (master, layout) positions below only live inside this
        // write. An unknown master id falls back to the first master, as
        // an out-of-range index did before.
        let layout = slide
            .master_id
            .and_then(|id| deck.masters.iter().position(|m| m.id == id))
            .or(if deck.masters.is_empty() { None } else { Some(0) })
            .and_then(|k| {
                let j = slide.layout_id.and_then(|id| deck.masters[k].layouts.iter().position(|l| l.id == id));
                layout_part_of(&parts, k, j.or_else(|| deck.masters[k].plain_layout()))
            });
        if !slide_rels.is_empty() || has_notes || layout.is_some() {
            let mut rels_str = String::from(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
                 <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n"
            );
            let mut max_rel = 0usize;
            for (rel_id, kind, target) in &slide_rels {
                if let Some(n) = rel_id.strip_prefix("rId").and_then(|n| n.parse::<usize>().ok()) {
                    max_rel = max_rel.max(n);
                }
                // A link's target is an address, outside the package.
                let (target, mode) = if *kind == HYPERLINK_REL {
                    (quick_xml::escape::escape(target.as_str()).into_owned(), " TargetMode=\"External\"")
                } else {
                    (target.clone(), "")
                };
                rels_str.push_str(&format!(
                    "  <Relationship Id=\"{}\" Type=\"{}\" Target=\"{}\"{}/>\n",
                    rel_id, kind, target, mode
                ));
            }
            if has_notes {
                max_rel += 1;
                rels_str.push_str(&format!(
                    "  <Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide\" Target=\"../notesSlides/notesSlide{}.xml\"/>\n",
                    max_rel, i + 1
                ));
            }
            if let Some(k) = layout {
                max_rel += 1;
                rels_str.push_str(&format!(
                    "  <Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout{}.xml\"/>\n",
                    max_rel, k
                ));
            }
            rels_str.push_str("</Relationships>");

            let rels_path = format!("ppt/slides/_rels/slide{}.xml.rels", i + 1);
            zip.start_file(&rels_path, options).map_err(|e| e.to_string())?;
            zip.write_all(rels_str.as_bytes()).map_err(|e| e.to_string())?;
        }

        if has_notes {
            let notes_path = format!("ppt/notesSlides/notesSlide{}.xml", i + 1);
            zip.start_file(&notes_path, options).map_err(|e| e.to_string())?;
            zip.write_all(notes_slide_xml(&slide.notes).as_bytes()).map_err(|e| e.to_string())?;
        }
    }

    // 6. Write the masters and their layouts
    for (k, master) in deck.masters.iter().enumerate() {
        let n = k + 1;
        zip.start_file(format!("ppt/slideMasters/slideMaster{n}.xml"), options)
            .map_err(|e| e.to_string())?;
        let mine: Vec<usize> = parts.iter().enumerate().filter(|(_, p)| p.0 == k).map(|(i, _)| i + 1).collect();
        // Its pictures' relationships follow its layouts' and its theme's.
        let mut pictures = PartPictures { first_rel: mine.len() + 2, targets: Vec::new(), images: &mut images_to_add };
        zip.write_all(&master_part_xml(master, &mine, &mut pictures)?).map_err(|e| e.to_string())?;
        zip.start_file(format!("ppt/slideMasters/_rels/slideMaster{n}.xml.rels"), options)
            .map_err(|e| e.to_string())?;
        // Layouts first: master_part_xml names them rId1.. in order.
        let targets: Vec<String> = mine.iter().map(|m| format!("../slideLayouts/slideLayout{m}.xml")).collect();
        let theme_target = format!("../theme/theme{n}.xml");
        let mut rels: Vec<(&str, &str)> = targets.iter().map(|t| ("slideLayout", t.as_str())).collect();
        rels.push(("theme", &theme_target));
        rels.extend(pictures.targets.iter().map(|t| ("image", t.as_str())));
        zip.write_all(rels_part(&rels).as_bytes()).map_err(|e| e.to_string())?;

        zip.start_file(format!("ppt/theme/theme{n}.xml"), options).map_err(|e| e.to_string())?;
        zip.write_all(theme_part_xml(master, deck.theme_of(master)).as_bytes()).map_err(|e| e.to_string())?;

        for m in &mine {
            let layout = parts[m - 1].1.and_then(|j| master.layouts.get(j));
            zip.start_file(format!("ppt/slideLayouts/slideLayout{m}.xml"), options)
                .map_err(|e| e.to_string())?;
            let mut pictures = PartPictures { first_rel: 2, targets: Vec::new(), images: &mut images_to_add };
            zip.write_all(&layout_part_xml(master, layout, &mut pictures)?).map_err(|e| e.to_string())?;
            zip.start_file(format!("ppt/slideLayouts/_rels/slideLayout{m}.xml.rels"), options)
                .map_err(|e| e.to_string())?;
            let master_target = format!("../slideMasters/slideMaster{n}.xml");
            let mut rels = vec![("slideMaster", master_target.as_str())];
            rels.extend(pictures.targets.iter().map(|t| ("image", t.as_str())));
            zip.write_all(rels_part(&rels).as_bytes()).map_err(|e| e.to_string())?;
        }
    }

    // 7. The chart parts the slides name.
    for (k, xml) in charts.iter().enumerate() {
        zip.start_file(format!("ppt/charts/chart{}.xml", k + 1), options).map_err(|e| e.to_string())?;
        zip.write_all(xml.as_bytes()).map_err(|e| e.to_string())?;
    }

    // 8. Write image media files in ppt/media/
    for (img_path, name) in &images_to_add.parts {
        let zip_img_path = format!("ppt/media/{name}");
        let mut img_file = File::open(img_path)
            .map_err(|e| format!("Cannot open image {}: {}", img_path, e))?;
        let mut buffer = Vec::new();
        img_file.read_to_end(&mut buffer).map_err(|e| e.to_string())?;

        // Stored, as odp::write does: a picture is already compressed, so
        // deflating it again spends time (≈90 ms a photo in a debug build,
        // most of an image-heavy deck's save, #1208) to grow the archive.
        let media = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .unix_permissions(0o755);
        zip.start_file(&zip_img_path, media).map_err(|e| e.to_string())?;
        zip.write_all(&buffer).map_err(|e| e.to_string())?;
    }

    zip.finish().map_err(|e| e.to_string()).map(|c| c.into_inner())
}

#[cfg(test)]
mod tab_stop_tests {
    use super::*;
    use super::super::text_body::{TabAlign, TabStop};

    fn para_pr(st: &ParaStyle) -> String {
        let mut writer = Writer::new(Vec::new());
        write_para_pr(&mut writer, st, false).expect("write");
        String::from_utf8(writer.into_inner()).expect("utf-8")
    }

    /// A stated tab interval is written back in EMU; none states nothing.
    #[test]
    fn a_paragraphs_tab_interval_is_written_back() {
        let half_inch = ParaStyle { tab_size: Some(48.0), ..Default::default() };
        assert!(para_pr(&half_inch).contains(r#"defTabSz="457200""#), "{}", para_pr(&half_inch));
        assert!(!para_pr(&ParaStyle { align: ParaAlign::Center, ..Default::default() }).contains("defTabSz"));
    }

    /// Explicit stops are written back in EMU. An `indent` is stated only
    /// where it was, or Impress would draw none of them on reopening; live
    /// stops in a placeholder state none.
    #[test]
    fn a_paragraphs_tab_stops_are_written_back() {
        let tab_stops = vec![TabStop { pos: 48.0, align: TabAlign::Left }, TabStop { pos: 96.0, align: TabAlign::Decimal }];
        let st = ParaStyle { tab_stops, ..Default::default() };
        let mut writer = Writer::new(Vec::new());
        write_para_pr(&mut writer, &st, true).expect("write");
        let live = String::from_utf8(writer.into_inner()).expect("utf-8");
        assert!(live.contains(r#"<a:tabLst><a:tab pos="457200" algn="l"/><a:tab pos="914400" algn="dec"/></a:tabLst>"#), "{live}");
        assert!(!live.contains("indent="), "{live}");
        assert!(live.find("a:buNone") < live.find("a:tabLst"), "the schema's order: {live}");
        let ignored = para_pr(&ParaStyle { indent_stated: true, ..st });
        assert!(ignored.contains(r#"indent="0""#) && ignored.contains("a:tabLst"), "{ignored}");
    }

    /// A right margin is written back in EMU; none states nothing.
    #[test]
    fn a_paragraphs_right_margin_is_written_back() {
        let st = ParaStyle { margin_right: 48.0, align: ParaAlign::Right, ..Default::default() };
        assert!(para_pr(&st).contains(r#"marR="457200""#), "{}", para_pr(&st));
        assert!(!para_pr(&ParaStyle { align: ParaAlign::Right, ..Default::default() }).contains("marR"));
    }
}

#[cfg(test)]
mod emu_rounding_tests {
    use super::*;
    use crate::engine::parse::read_pptx;

    /// One slide holding a single text box at (`at`, `at`).
    fn deck_with_box(text: &str, at: f64, w: f64, h: f64) -> Deck {
        Deck {
            slides: vec![Slide { hidden: false, fields: Default::default(),
                title: String::new(),
                background: String::new(),
                background_picture: None, background_gradient: None,
                notes: String::new(),
                master_id: None,
                objects: vec![SlideObject::TextBox {
                    text: text.into(),
                    x: at, y: at, w, h,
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

    /// PPTX stores geometry in EMU, which are integral, so a conversion from
    /// our floating-point points is inherently lossy. It must at least be
    /// *centred*: `as i64` truncates toward zero, which loses up to a whole
    /// EMU and always in the same direction, so a deck drifts a little further
    /// up and left every time it is saved.
    ///
    /// 2 cm is 75.5905511811 pt, which is 719999.9999… EMU. Truncated that is
    /// 719999 and reads back as 75.59044…; rounded it is 720000 and reads back
    /// exactly. The file-corpus journeys compare positions for equality after
    /// a save-and-reopen, so this showed up there as every Decks fixture
    /// failing at the reopen step (#447).
    #[test]
    fn a_two_centimetre_offset_survives_a_pptx_round_trip_exactly() {
        let two_cm = 75.590_551_181_1_f64;
        let deck = deck_with_box("geometry", two_cm, 200.0, 50.0);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("emu.pptx");
        write_pptx(path.to_str().unwrap(), &deck).expect("write");
        let read_back = read_pptx(path.to_str().unwrap()).expect("read");

        let (x, y) = crate::undo::obj_position(&read_back.slides[0].objects[0]);
        assert!(
            (x - two_cm).abs() < 1e-6 && (y - two_cm).abs() < 1e-6,
            "position drifted: wrote ({two_cm}, {two_cm}), read ({x}, {y})"
        );
    }

    /// A text box with no insets of its own saves and reopens as itself,
    /// on the default ten-inch slide and on any other (an Impress 28 cm
    /// page, a 13.33" widescreen one): drawn at `Insets::DRAWINGML` either
    /// side of the save.
    #[test]
    fn a_box_without_insets_reopens_without_insets() {
        for page in [None, Some((10_080_000.0, 5_670_000.0)), Some((12_192_000.0, 6_858_000.0))] {
            let mut deck = deck_with_box("plain", 40.0, 200.0, 50.0);
            deck.page_size = page;
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("insets.pptx");
            write_pptx(path.to_str().unwrap(), &deck).expect("write");
            let read_back = read_pptx(path.to_str().unwrap()).expect("read");
            let SlideObject::TextBox { body, .. } = &read_back.slides[0].objects[0] else { panic!("a text box") };
            assert_eq!(body.insets, None, "{page:?}");
        }
    }

    /// Saving repeatedly must not walk the geometry anywhere. With truncation
    /// the error is one-directional, so it accumulates; with rounding it does
    /// not.
    #[test]
    fn geometry_does_not_drift_across_repeated_saves() {
        let start = 75.590_551_181_1_f64;
        let mut deck = deck_with_box("drift", start, 100.0, 40.0);

        let dir = tempfile::tempdir().unwrap();
        for generation in 0..8 {
            let path = dir.path().join(format!("gen{generation}.pptx"));
            write_pptx(path.to_str().unwrap(), &deck).expect("write");
            deck = read_pptx(path.to_str().unwrap()).expect("read");
        }
        let (x, y) = crate::undo::obj_position(&deck.slides[0].objects[0]);
        assert!(
            (x - start).abs() < 1e-6 && (y - start).abs() < 1e-6,
            "drifted over eight saves: {start} -> ({x}, {y})"
        );
    }
}
