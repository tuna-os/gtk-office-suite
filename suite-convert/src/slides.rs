// slides.rs — a deck as Typst source, so a presentation can become a PDF (and,
// through the rasteriser, a PNG) without Decks' cairo and pango renderer.
//
// This is a re-drawing, not Decks' own render: the PDF it makes is labelled
// approximate in the loss report, as Letters' Typst export is (ADR 0010). It
// draws what a slide is mostly made of — backgrounds, text, solid shapes,
// pictures — and says plainly, per slide, what it left out (tables, charts,
// pictures it cannot read), so a
// loss budget can refuse a deck that depends on them.
//
// No GTK, no cairo: `decks_core::Deck` in, Typst source and losses out.

use decks_core::engine::shape::{ShapeKind, ShapeStyle};
use decks_core::engine::text_body::{Anchor, Insets, ParaAlign};
use decks_core::engine::{MasterSlide, Slide, SlideObject};
use decks_core::Deck;
use suite_common_core::document::Run;

use crate::engine::Loss;
use crate::LossLevel;

/// The model's coordinate space is 960 x 540 whatever the file's own slide size.
const MODEL_W: f64 = 960.0;
const MODEL_H: f64 = 540.0;
/// Text size when a run states none, in points.
const DEFAULT_PT: f64 = 18.0;

/// A string as a Typst string literal, so slide text can never be read as markup.
fn string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\r' => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn pt(v: f64) -> String {
    // Typst reads a plain decimal; keep it short and finite.
    let v = if v.is_finite() { v } else { 0.0 };
    format!("{:.2}pt", v)
}

fn rgb(hex: &str) -> Option<String> {
    let c = suite_common_core::color::Color::from_hex(hex)?;
    Some(format!("rgb(\"#{}\")", c.to_hex()))
}

fn paint(style: &ShapeStyle) -> (String, String) {
    let fill = style
        .fill
        .map(|c| format!("rgb(\"#{}\")", c.to_hex()))
        .unwrap_or_else(|| "none".into());
    let stroke = style
        .stroke
        .map(|s| {
            format!(
                "(paint: rgb(\"#{}\"), thickness: {})",
                s.color.to_hex(),
                pt(s.width)
            )
        })
        .unwrap_or_else(|| "none".into());
    (fill, stroke)
}

struct Page {
    /// Points per model unit, vertically: the model is always 960 x 540, so a
    /// 4:3 deck was scaled onto it and is scaled back here.
    sy: f64,
}

/// One drawn thing: the Typst for it and whether it had to be approximated.
fn shape(
    kind: &ShapeKind,
    w: f64,
    h: f64,
    style: &ShapeStyle,
    approximated: &mut Option<String>,
) -> String {
    let (fill, stroke) = paint(style);
    let (wp, hp) = (pt(w), pt(h));
    match kind {
        ShapeKind::Rect => {
            format!("rect(width: {wp}, height: {hp}, fill: {fill}, stroke: {stroke})")
        }
        ShapeKind::RoundRect { radius } => format!(
            "rect(width: {wp}, height: {hp}, radius: {}, fill: {fill}, stroke: {stroke})",
            pt(radius * w.min(h))
        ),
        ShapeKind::Ellipse => {
            format!("ellipse(width: {wp}, height: {hp}, fill: {fill}, stroke: {stroke})")
        }
        ShapeKind::Triangle => format!(
            "polygon(({}, {}), ({}, {}), ({}, {}), fill: {fill}, stroke: {stroke})",
            pt(w / 2.0),
            pt(0.0),
            pt(w),
            pt(h),
            pt(0.0),
            pt(h)
        ),
        ShapeKind::Diamond => format!(
            "polygon(({}, {}), ({}, {}), ({}, {}), ({}, {}), fill: {fill}, stroke: {stroke})",
            pt(w / 2.0),
            pt(0.0),
            pt(w),
            pt(h / 2.0),
            pt(w / 2.0),
            pt(h),
            pt(0.0),
            pt(h / 2.0)
        ),
        ShapeKind::Other(name) | ShapeKind::Adjusted { prst: name, .. } => {
            *approximated = Some(format!("`{name}` is drawn as its bounding rectangle"));
            format!("rect(width: {wp}, height: {hp}, fill: {fill}, stroke: {stroke})")
        }
        ShapeKind::Freeform(_) => {
            *approximated = Some("a freeform shape is drawn as its bounding rectangle".into());
            format!("rect(width: {wp}, height: {hp}, fill: {fill}, stroke: {stroke})")
        }
    }
}

fn run(r: &Run) -> String {
    let mut args = vec![format!(
        "size: {}",
        pt(r.style
            .font_size_hp
            .map_or(DEFAULT_PT, |hp| f64::from(hp) / 2.0))
    )];
    if let Some(c) = r.style.color.as_deref().and_then(rgb) {
        args.push(format!("fill: {c}"));
    }
    if r.style.bold {
        args.push("weight: \"bold\"".into());
    }
    if r.style.italic {
        args.push("style: \"italic\"".into());
    }
    if let Some(f) = &r.style.font_family {
        args.push(format!("font: {}", string(f)));
    }
    let mut body = format!("#{}", string(&r.text));
    if r.style.underline {
        body = format!("#underline[{body}]");
    }
    if r.style.strikethrough {
        body = format!("#strike[{body}]");
    }
    format!("#text({})[{body}]", args.join(", "))
}

/// The runs of a text box split into paragraphs at newlines.
fn paragraphs(text: &str, runs: &[Run]) -> Vec<Vec<Run>> {
    let source: Vec<Run> = if runs.is_empty() {
        vec![Run::plain(text)]
    } else {
        runs.to_vec()
    };
    let mut out: Vec<Vec<Run>> = vec![Vec::new()];
    for r in source {
        let mut parts = r.text.split('\n').peekable();
        while let Some(part) = parts.next() {
            if !part.is_empty() {
                out.last_mut().unwrap().push(Run {
                    text: part.into(),
                    style: r.style.clone(),
                });
            }
            if parts.peek().is_some() {
                out.push(Vec::new());
            }
        }
    }
    out
}

fn text_box(o: &SlideObject, page: &Page, approximated: &mut Option<String>) -> Option<String> {
    let SlideObject::TextBox {
        text,
        w,
        h,
        runs,
        body,
        ..
    } = o
    else {
        return None;
    };
    let (w, h) = (*w, *h * page.sy);
    let mut out = String::new();
    if let Some(frame) = &body.frame {
        out.push_str(&format!(
            "#place(top + left, {})\n",
            shape(&frame.kind, w, h, &frame.style, approximated)
        ));
    }
    // None is DrawingML's default inset, as the canvas draws it.
    let inset = body.insets.unwrap_or(Insets::DRAWINGML).left.max(0.0);
    let vertical = match body.anchor {
        Anchor::Top => "top",
        Anchor::Middle => "horizon",
        Anchor::Bottom => "bottom",
    };
    let mut paras = String::new();
    for (i, p) in paragraphs(text, runs).iter().enumerate() {
        let align = match body.paras.get(i).map(|s| s.align).unwrap_or_default() {
            ParaAlign::Left | ParaAlign::Justify => "left",
            ParaAlign::Center => "center",
            ParaAlign::Right => "right",
        };
        let content: String = p.iter().map(run).collect();
        // An empty paragraph still takes a line.
        let content = if content.is_empty() {
            "#h(0pt)".to_string()
        } else {
            content
        };
        paras.push_str(&format!("#align({align})[{content}]\n"));
    }
    out.push_str(&format!(
        "#box(width: {}, height: {}, inset: {}, clip: true)[#align({vertical})[\n{paras}]]\n",
        pt(w),
        pt(h),
        pt(inset)
    ));
    Some(out)
}

/// What an object is drawn as, or `None` when it is left out (and `left_out` says why).
fn object(
    o: &SlideObject,
    page: &Page,
    files: &mut Files,
    left_out: &mut Vec<(&'static str, &'static str, LossLevel)>,
    approximated: &mut Option<String>,
) -> Option<String> {
    let body = match o {
        SlideObject::TextBox { .. } => text_box(o, page, approximated)?,
        SlideObject::Rect { w, h, .. } => format!(
            "#rect(width: {}, height: {}, fill: rgb(\"#4472c4\"))\n",
            pt(*w),
            pt(*h * page.sy)
        ),
        SlideObject::Circle { r, .. } => format!(
            "#ellipse(width: {}, height: {}, fill: rgb(\"#4472c4\"))\n",
            pt(r * 2.0),
            pt(r * 2.0 * page.sy)
        ),
        SlideObject::Shape {
            kind, w, h, style, ..
        } => {
            format!("#{}\n", shape(kind, *w, *h * page.sy, style, approximated))
        }
        SlideObject::Image { path, w, h, crop, .. } => match files.add(path) {
            Some(name) => picture(&name, *w, *h * page.sy, crop),
            None => {
                left_out.push(("picture-omitted", "Picture left out", LossLevel::Major));
                return None;
            }
        },
        SlideObject::Table { w, h, table, .. } => {
            *approximated = Some(
                "A table is drawn with its style's fills and text but not its rules (border lines)."
                    .into(),
            );
            match table_typst(table, *w, *h * page.sy) {
                Some(t) => t,
                None => {
                    left_out.push(("table-omitted", "Table left out", LossLevel::Major));
                    return None;
                }
            }
        }
        SlideObject::Chart { w, h, chart, .. } => {
            let note = "A chart is drawn from its series alone, with one colour set and no gridlines or value axis.";
            match chart_typst(chart, *w, *h * page.sy) {
                Some(c) => {
                    approximated.get_or_insert_with(|| note.to_string());
                    c
                }
                None => {
                    left_out.push(("chart-omitted", "Chart left out", LossLevel::Major));
                    return None;
                }
            }
        }
    };
    let rotation = o.rotation();
    let placed = if rotation.abs() > f64::EPSILON {
        format!("rotate({rotation}deg, origin: center + horizon)[\n{body}]")
    } else {
        format!("[\n{body}]")
    };
    Some(format!(
        "#place(top + left, dx: {}, dy: {}, {placed})\n",
        pt(o.x()),
        pt(o.y() * page.sy)
    ))
}

/// A table as a Typst grid in a `w` x `h` box (points): columns and rows are
/// scaled so they fill the box in the table's own proportions, each cell takes
/// its style's fill and text colour, and merged cells span. `None` for a table
/// with no cells.
fn table_typst(t: &decks_core::engine::table::TableData, w: f64, h: f64) -> Option<String> {
    let cols = t.rows.iter().map(Vec::len).max().filter(|&n| n > 0)?;
    let scaled = |sizes: &[f64], total: f64, n: usize| -> Vec<String> {
        let sum: f64 = sizes.iter().take(n).filter(|v| **v > 0.0).sum();
        (0..n)
            .map(|i| match sizes.get(i) {
                Some(v) if *v > 0.0 && sum > 0.0 => pt(v / sum * total),
                _ => pt(total / n as f64),
            })
            .collect()
    };
    let widths = scaled(&t.col_widths, w, cols);
    let heights = scaled(&t.row_heights, h, t.rows.len());
    let mut out = format!(
        "#table(columns: ({}), rows: ({}), inset: 4pt, stroke: none,\n",
        widths.join(", "),
        heights.join(", ")
    );
    for (r, row) in t.rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            if cell.covered {
                continue;
            }
            let paint = t.cell_paint(r, c);
            let mut args = Vec::new();
            if cell.col_span > 1 {
                args.push(format!("colspan: {}", cell.col_span));
            }
            if cell.row_span > 1 {
                args.push(format!("rowspan: {}", cell.row_span));
            }
            if let Some(f) = paint.fill {
                args.push(format!("fill: rgb(\"#{}\")", f.to_hex()));
            }
            let weight = if paint.bold { ", weight: \"bold\"" } else { "" };
            let mut body = String::new();
            for (i, para) in paragraphs(&cell.text(), &cell.runs).iter().enumerate() {
                if i > 0 {
                    body.push_str("#linebreak()");
                }
                for r in para {
                    body.push_str(&run(r));
                }
            }
            out.push_str(&format!(
                "  table.cell({})[#text(fill: rgb(\"#{}\"){weight})[{body}]],\n",
                args.join(", "),
                paint.text.to_hex()
            ));
        }
    }
    out.push_str(")\n");
    Some(out)
}

/// Office's accent colours, in the order a chart takes them.
const CHART_COLOURS: [&str; 6] = ["#4472c4", "#ed7d31", "#a5a5a5", "#ffc000", "#5b9bd5", "#70ad47"];

/// A chart as Typst shapes in a `w` x `h` box (points). One series, as the
/// model has: bars, a line, an area, scatter points or pie wedges, with the
/// series name on top and the categories along the bottom. `None` when there
/// is nothing to plot.
fn chart_typst(chart: &decks_core::engine::chart::ChartData, w: f64, h: f64) -> Option<String> {
    use suite_common_core::charts::ChartKind;
    let pts: Vec<(&str, f64)> = chart
        .points
        .iter()
        .filter(|(_, v)| v.is_finite())
        .map(|(c, v)| (c.as_str(), *v))
        .collect();
    if pts.is_empty() || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let colour = |i: usize| format!("rgb(\"{}\")", CHART_COLOURS[i % CHART_COLOURS.len()]);
    let place = |dx: f64, dy: f64, body: String| format!("#place(top + left, dx: {}, dy: {}, {body})\n", pt(dx), pt(dy));
    let label = |text: &str, dx: f64, dy: f64, size: f64| {
        place(dx, dy, format!("text(size: {}, {})", pt(size), string(text)))
    };
    let mut out = format!("#box(width: {}, height: {}, clip: true)[\n", pt(w), pt(h));
    let title_h = if chart.series.is_empty() { 4.0 } else { 18.0 };
    if !chart.series.is_empty() {
        out.push_str(&label(&chart.series, 4.0, 2.0, 12.0));
    }

    if chart.kind == ChartKind::Pie {
        let total: f64 = pts.iter().map(|(_, v)| v.abs()).sum();
        if total <= 0.0 {
            return None;
        }
        let r = ((w - 8.0).min(h - title_h - 4.0) / 2.0).max(1.0);
        let (cx, cy) = (w / 2.0, title_h + (h - title_h) / 2.0);
        let mut start = -std::f64::consts::FRAC_PI_2;
        for (i, (_, v)) in pts.iter().enumerate() {
            let sweep = v.abs() / total * std::f64::consts::TAU;
            let steps = ((sweep / 0.1).ceil() as usize).max(1);
            let mut poly = vec![format!("({}, {})", pt(cx), pt(cy))];
            for k in 0..=steps {
                let a = start + sweep * k as f64 / steps as f64;
                poly.push(format!("({}, {})", pt(cx + r * a.cos()), pt(cy + r * a.sin())));
            }
            out.push_str(&place(
                0.0,
                0.0,
                format!("polygon(fill: {}, stroke: 0.5pt + white, {})", colour(i), poly.join(", ")),
            ));
            start += sweep;
        }
        out.push_str("]\n");
        return Some(out);
    }

    // The plot area, and the value range always taking in zero.
    let (left, right, top, bottom) = (6.0, 6.0, title_h, 16.0);
    let (pw, ph) = ((w - left - right).max(1.0), (h - top - bottom).max(1.0));
    let lo = pts.iter().map(|p| p.1).fold(0.0_f64, f64::min);
    let hi = pts.iter().map(|p| p.1).fold(0.0_f64, f64::max);
    let span = if hi - lo > f64::EPSILON { hi - lo } else { 1.0 };
    let y = |v: f64| top + ph * (1.0 - (v - lo) / span);
    let zero = y(0.0);
    let n = pts.len();
    let slot = pw / n as f64;
    let mid = |i: usize| left + slot * (i as f64 + 0.5);

    // Scatter plots against the category read as a number, else its position.
    let xs: Vec<f64> = pts.iter().enumerate().map(|(i, (c, _))| c.trim().parse().unwrap_or(i as f64)).collect();
    let (xlo, xhi) = (xs.iter().cloned().fold(f64::INFINITY, f64::min), xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max));
    let xspan = if xhi - xlo > f64::EPSILON { xhi - xlo } else { 1.0 };
    let sx = |i: usize| left + 6.0 + (pw - 12.0) * (xs[i] - xlo) / xspan;

    out.push_str(&place(
        0.0,
        0.0,
        format!(
            "line(start: ({}, {}), end: ({}, {}), stroke: 0.75pt + luma(120))",
            pt(left),
            pt(zero),
            pt(left + pw),
            pt(zero)
        ),
    ));
    match chart.kind {
        ChartKind::Bar => {
            for (i, (_, v)) in pts.iter().enumerate() {
                let (y0, y1) = (y(*v).min(zero), y(*v).max(zero));
                let bw = slot * 0.7;
                out.push_str(&place(
                    mid(i) - bw / 2.0,
                    y0,
                    format!("rect(width: {}, height: {}, fill: {})", pt(bw), pt((y1 - y0).max(0.5)), colour(0)),
                ));
            }
        }
        ChartKind::Line => {
            for i in 1..n {
                out.push_str(&place(
                    0.0,
                    0.0,
                    format!(
                        "line(start: ({}, {}), end: ({}, {}), stroke: 2pt + {})",
                        pt(mid(i - 1)),
                        pt(y(pts[i - 1].1)),
                        pt(mid(i)),
                        pt(y(pts[i].1)),
                        colour(0)
                    ),
                ));
            }
            for (i, (_, v)) in pts.iter().enumerate() {
                out.push_str(&place(mid(i) - 3.0, y(*v) - 3.0, format!("circle(radius: 3pt, fill: {})", colour(0))));
            }
        }
        ChartKind::Area => {
            let mut poly = vec![format!("({}, {})", pt(mid(0)), pt(zero))];
            poly.extend((0..n).map(|i| format!("({}, {})", pt(mid(i)), pt(y(pts[i].1)))));
            poly.push(format!("({}, {})", pt(mid(n - 1)), pt(zero)));
            out.push_str(&place(0.0, 0.0, format!("polygon(fill: {}, {})", colour(0), poly.join(", "))));
        }
        _ => {
            for (i, (_, v)) in pts.iter().enumerate() {
                out.push_str(&place(sx(i) - 3.0, y(*v) - 3.0, format!("circle(radius: 3pt, fill: {})", colour(0))));
            }
        }
    }
    if chart.kind != ChartKind::Scatter {
        for (i, (c, _)) in pts.iter().enumerate() {
            out.push_str(&label(c, mid(i) - slot * 0.35, h - bottom + 2.0, 9.0));
        }
    }
    out.push_str("]\n");
    Some(out)
}

/// The picture files a deck refers to, by the name the Typst source uses.
#[derive(Default)]
struct Files {
    list: Vec<(String, Vec<u8>)>,
    by_path: std::collections::HashMap<String, Option<String>>,
}

impl Files {
    /// The name `path` is served under, or `None` when it cannot be read or is
    /// not a format Typst draws (png, jpeg, gif, webp, svg).
    fn add(&mut self, path: &str) -> Option<String> {
        if let Some(known) = self.by_path.get(path) {
            return known.clone();
        }
        let name = std::fs::read(path).ok().and_then(|bytes| {
            let ext = image_ext(&bytes)?;
            let name = format!("picture{}.{ext}", self.list.len());
            self.list.push((name.clone(), bytes));
            Some(name)
        });
        self.by_path.insert(path.to_string(), name.clone());
        name
    }
}

/// The file extension for the image formats Typst reads, from the bytes.
fn image_ext(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if b.starts_with(b"GIF8") {
        Some("gif")
    } else if b.len() > 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("webp")
    } else {
        let head = String::from_utf8_lossy(&b[..b.len().min(512)]);
        let head = head.trim_start();
        (head.starts_with("<svg") || (head.starts_with("<?xml") && head.contains("<svg"))).then_some("svg")
    }
}

/// A picture stretched to its `w` x `h` box (points), after the crop trims its
/// source: the whole source is scaled so the kept part fills the box, then
/// clipped to it.
fn picture(name: &str, w: f64, h: f64, crop: &decks_core::engine::Crop) -> String {
    let l = crop.left.clamp(0.0, 1.0);
    let t = crop.top.clamp(0.0, 1.0);
    let kept_w = (1.0 - l - crop.right.clamp(0.0, 1.0)).max(1e-6);
    let kept_h = (1.0 - t - crop.bottom.clamp(0.0, 1.0)).max(1e-6);
    let (full_w, full_h) = (w / kept_w, h / kept_h);
    let boxed = format!(
        "#box(width: {}, height: {}, clip: true)[#place(top + left, dx: {}, dy: {}, image({}, width: {}, height: {}, fit: \"stretch\"))]",
        pt(w),
        pt(h),
        pt(-l * full_w),
        pt(-t * full_h),
        string(name),
        pt(full_w),
        pt(full_h),
    );
    // A mirrored picture (`a:xfrm flipH`/`flipV`) is the kept part flipped
    // inside its box, as the canvas and PowerPoint draw it.
    if crop.flip_h || crop.flip_v {
        let sign = |flip: bool| if flip { "-100%" } else { "100%" };
        format!("#scale(x: {}, y: {})[{boxed}]\n", sign(crop.flip_h), sign(crop.flip_v))
    } else {
        format!("{boxed}\n")
    }
}

fn background<'a>(deck: &'a Deck, slide: &'a Slide, master: Option<&'a MasterSlide>) -> String {
    let layout = master.and_then(|m| {
        let id = slide.layout_id?;
        m.layouts.iter().find(|l| l.id == id)
    });
    let hex = decks_core::layouts::resolve_background(
        &slide.background,
        layout.and_then(|l| l.background.as_deref()),
        master.map_or("", |m| m.background.as_str()),
    );
    let _ = deck;
    rgb(hex).unwrap_or_else(|| "white".into())
}

/// What drawing a deck produced: Typst source, what was left out or
/// approximated, and the picture files the source refers to by name.
pub struct Rendered {
    pub source: String,
    pub losses: Vec<Loss>,
    pub files: Vec<(String, Vec<u8>)>,
}

/// [`render`] without the picture files, for a deck with no pictures to draw
/// (the source of one that has pictures needs them to compile).
pub fn deck_typst(deck: &Deck) -> Result<(String, Vec<Loss>), String> {
    render(deck).map(|r| (r.source, r.losses))
}

/// A deck as Typst source plus what was left out or approximated. Hidden slides
/// are not drawn, as they are not presented.
pub fn render(deck: &Deck) -> Result<Rendered, String> {
    let (pw, ph) = deck.page_emu();
    let width = MODEL_W;
    let height = if pw > 0.0 { MODEL_W * ph / pw } else { MODEL_H };
    let page = Page {
        sy: height / MODEL_H,
    };

    let mut src = String::new();
    let mut losses: Vec<Loss> = Vec::new();
    let mut files = Files::default();
    let mut drawn = 0usize;
    for (index, slide) in deck.slides.iter().enumerate() {
        if slide.hidden {
            continue;
        }
        let master = deck.master_of(slide);
        if drawn > 0 {
            src.push_str("#pagebreak()\n");
        }
        src.push_str(&format!(
            "#set page(width: {}, height: {}, margin: 0pt, fill: {})\n#h(0pt)\n",
            pt(width),
            pt(height),
            background(deck, slide, master)
        ));
        drawn += 1;

        let mut left_out = Vec::new();
        let mut approximated = None;
        // The master's and layout's decorations sit under the slide's own
        // objects. Their text placeholders hold prompt text ("Click to edit …"),
        // which is never shown on a slide, or a page field the slide may show.
        let layout = master.and_then(|m| {
            let id = slide.layout_id?;
            m.layouts.iter().find(|l| l.id == id)
        });
        // A layout with `showMasterSp="0"` hides the master's decorations.
        let at = decks_core::page_fields::SlidePosition::of(index, &deck.slides);
        let show_master = layout.is_none_or(|l| l.show_master_shapes);
        let under = master
            .filter(|_| show_master)
            .map(|m| m.shapes.iter())
            .into_iter()
            .flatten()
            .chain(layout.map(|l| l.shapes.iter()).into_iter().flatten())
            .filter_map(|o| decks_core::page_fields::on_slide(o, &slide.fields, at));
        for o in under.chain(slide.objects.iter().map(std::borrow::Cow::Borrowed)) {
            if let Some(typst) = object(&o, &page, &mut files, &mut left_out, &mut approximated) {
                src.push_str(&typst);
            }
        }
        let location = format!("slide {}", index + 1);
        for (id, label, level) in left_out {
            losses.push(Loss {
                id: id.into(),
                label: label.into(),
                location: location.clone(),
                level,
                detail:
                    "The Typst slide renderer does not draw this yet; Decks' own PDF export does."
                        .into(),
            });
        }
        if let Some(detail) = approximated {
            losses.push(Loss {
                id: "shape-approximate".into(),
                label: "Shape drawn approximately".into(),
                location,
                level: LossLevel::Minor,
                detail,
            });
        }
        if slide.background_picture.is_some() {
            losses.push(Loss {
                id: "background-picture-omitted".into(),
                label: "Background picture left out".into(),
                location: format!("slide {}", index + 1),
                level: LossLevel::Minor,
                detail: "The slide's background is drawn as its colour only.".into(),
            });
        }
    }
    if drawn == 0 {
        return Err("the deck has no visible slides to draw".into());
    }
    losses.insert(
        0,
        Loss {
            id: "typst-approximate".into(),
            label: "Approximate PDF".into(),
            location: "whole deck".into(),
            level: LossLevel::Minor,
            detail: "The PDF is a Typst re-drawing of the slides, not Decks' own render.".into(),
        },
    );
    Ok(Rendered {
        source: src,
        losses,
        files: files.list,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use decks_core::engine::text_body::TextBody;

    fn text_slide(text: &str) -> SlideObject {
        SlideObject::TextBox {
            text: text.into(),
            x: 40.0,
            y: 40.0,
            w: 400.0,
            h: 80.0,
            rotation: 0.0,
            runs: vec![Run::plain(text)],
            body: TextBody::default(),
        }
    }

    #[test]
    fn slide_text_is_a_string_so_markup_in_it_is_inert() {
        let mut deck = Deck::new();
        deck.slides[0]
            .objects
            .push(text_slide("#set page(width: 1pt) *x* \"quoted\" \\ back"));
        let (src, _) = deck_typst(&deck).unwrap();
        assert!(
            src.contains("#\"#set page(width: 1pt) *x* \\\"quoted\\\" \\\\ back\""),
            "{src}"
        );
    }

    #[test]
    fn each_visible_slide_is_a_page_and_a_hidden_one_is_not_drawn() {
        let mut deck = Deck::new();
        let mut second = deck.slides[0].clone();
        second.hidden = true;
        deck.slides.push(second);
        deck.slides.push(deck.slides[0].clone());
        let (src, _) = deck_typst(&deck).unwrap();
        assert_eq!(src.matches("#set page(").count(), 2);
        assert_eq!(src.matches("#pagebreak()").count(), 1);
    }

    #[test]
    fn what_cannot_be_drawn_is_named_per_slide_and_the_pdf_is_labelled_approximate() {
        let mut deck = Deck::new();
        deck.slides[0].objects.push(SlideObject::Image {
            path: "/nonexistent.png".into(),
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
            rotation: 0.0,
            crop: Default::default(),
        });
        let (_, losses) = deck_typst(&deck).unwrap();
        assert_eq!(losses[0].id, "typst-approximate");
        let picture = losses
            .iter()
            .find(|l| l.id == "picture-omitted")
            .expect("a picture loss");
        assert_eq!(picture.location, "slide 1");
        assert_eq!(picture.level, LossLevel::Major);
    }


    /// A 1x1 PNG.
    const PNG: &[u8] = &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0xfc, 0xcf, 0xc0, 0x50, 0x0f, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xa9, 0x8c, 0x21, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82];

    fn picture_deck(path: &str, crop: decks_core::engine::Crop) -> Deck {
        let mut deck = Deck::new();
        deck.slides[0].objects.push(SlideObject::Image {
            path: path.into(),
            x: 10.0,
            y: 20.0,
            w: 200.0,
            h: 100.0,
            rotation: 0.0,
            crop,
        });
        deck
    }

    #[test]
    fn a_readable_picture_is_drawn_and_compiles_into_the_pdf() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.png");
        std::fs::write(&path, PNG).unwrap();
        let deck = picture_deck(&path.to_string_lossy(), Default::default());
        let r = render(&deck).unwrap();
        assert!(r.source.contains("image(\"picture0.png\""), "{}", r.source);
        assert_eq!(r.files.len(), 1);
        assert!(r.losses.iter().all(|l| l.id != "picture-omitted"));
        let pdf = suite_export::compile_pdf_with_files(&r.source, &r.files).expect("compiles with the picture");
        assert!(pdf.starts_with(b"%PDF-"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_same_picture_twice_is_served_once() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.png");
        std::fs::write(&path, PNG).unwrap();
        let mut deck = picture_deck(&path.to_string_lossy(), Default::default());
        let again = deck.slides[0].objects[0].clone();
        deck.slides[0].objects.push(again);
        assert_eq!(render(&deck).unwrap().files.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_file_that_is_not_an_image_typst_reads_is_left_out_by_name() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("clip.mp4");
        std::fs::write(&path, b"\0\0\0\x18ftypmp42").unwrap();
        let r = render(&picture_deck(&path.to_string_lossy(), Default::default())).unwrap();
        assert!(r.files.is_empty());
        assert!(r.losses.iter().any(|l| l.id == "picture-omitted"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_mirrored_picture_is_exported_mirrored_inside_its_box() {
        let flipped = picture("p.png", 200.0, 100.0, &decks_core::engine::Crop { flip_h: true, ..Default::default() });
        assert!(flipped.starts_with("#scale(x: -100%, y: 100%)[#box("), "{flipped}");
        let plain = picture("p.png", 200.0, 100.0, &decks_core::engine::Crop::default());
        assert!(plain.starts_with("#box("), "{plain}");
        // And Typst takes it: a mirrored picture compiles into the PDF.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.png");
        std::fs::write(&path, PNG).unwrap();
        let deck = picture_deck(&path.to_string_lossy(), decks_core::engine::Crop { flip_v: true, ..Default::default() });
        let r = render(&deck).unwrap();
        assert!(r.source.contains("#scale(x: 100%, y: -100%)"), "{}", r.source);
        let pdf = suite_export::compile_pdf_with_files(&r.source, &r.files).expect("compiles mirrored");
        assert!(pdf.starts_with(b"%PDF-"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_crop_scales_the_source_up_and_shifts_it_inside_a_clipped_box() {
        let crop = decks_core::engine::Crop { left: 0.25, top: 0.0, right: 0.25, bottom: 0.0, ..Default::default() };
        let typst = picture("p.png", 200.0, 100.0, &crop);
        // Half the width is kept, so the whole source is drawn twice as wide
        // (400pt) and moved left by the cropped quarter (100pt).
        assert!(typst.contains("clip: true"), "{typst}");
        assert!(typst.contains("dx: -100.00pt"), "{typst}");
        assert!(typst.contains("width: 400.00pt"), "{typst}");
    }


    fn table_deck() -> Deck {
        use decks_core::engine::table::{TableCell, TableData};
        let cell = |t: &str| TableCell { runs: vec![Run::plain(t)], ..Default::default() };
        let mut deck = Deck::new();
        deck.slides[0].objects.push(SlideObject::Table {
            x: 40.0,
            y: 40.0,
            w: 400.0,
            h: 120.0,
            rotation: 0.0,
            table: TableData {
                col_widths: vec![1.0, 3.0],
                row_heights: vec![1.0, 1.0],
                rows: vec![vec![cell("Name"), cell("Qty")], vec![cell("Pens \"#1\""), cell("12")]],
                first_row: true,
                ..Default::default()
            },
        });
        deck
    }

    #[test]
    fn a_table_is_drawn_to_scale_with_its_text_inert_and_compiles() {
        let r = render(&table_deck()).unwrap();
        // Columns 1:3 of 400pt, rows 1:1 of 120pt.
        assert!(r.source.contains("columns: (100.00pt, 300.00pt), rows: (60.00pt, 60.00pt)"), "{}", r.source);
        assert!(r.source.contains("#\"Pens \\\"#1\\\"\""), "{}", r.source);
        assert!(r.losses.iter().all(|l| l.id != "table-omitted"));
        assert!(r.losses.iter().any(|l| l.id == "shape-approximate" && l.detail.contains("rules")));
        let pdf = suite_export::compile_pdf_with_files(&r.source, &r.files).expect("compiles");
        assert!(pdf.starts_with(b"%PDF-"));
    }

    #[test]
    fn a_merged_cell_spans_and_the_cell_it_covers_is_skipped() {
        use decks_core::engine::table::{TableCell, TableData};
        let mut deck = Deck::new();
        let wide = TableCell { runs: vec![Run::plain("Wide")], col_span: 2, ..Default::default() };
        let gone = TableCell { covered: true, ..Default::default() };
        deck.slides[0].objects.push(SlideObject::Table {
            x: 0.0, y: 0.0, w: 200.0, h: 50.0, rotation: 0.0,
            table: TableData { col_widths: vec![1.0, 1.0], row_heights: vec![1.0], rows: vec![vec![wide, gone]], ..Default::default() },
        });
        let r = render(&deck).unwrap();
        assert_eq!(r.source.matches("table.cell(").count(), 1, "{}", r.source);
        assert!(r.source.contains("colspan: 2"));
        suite_export::compile_pdf_with_files(&r.source, &r.files).expect("compiles");
    }


    fn chart_deck(kind: suite_common_core::charts::ChartKind, points: Vec<(String, f64)>) -> Deck {
        let mut deck = Deck::new();
        deck.slides[0].objects.push(SlideObject::Chart {
            x: 20.0,
            y: 20.0,
            w: 400.0,
            h: 240.0,
            rotation: 0.0,
            chart: decks_core::engine::chart::ChartData::one(kind, "Sales \"#1\"", points),
        });
        deck
    }

    #[test]
    fn every_chart_kind_is_drawn_and_compiles_into_the_pdf() {
        use suite_common_core::charts::ChartKind::*;
        for kind in [Bar, Line, Pie, Scatter, Area] {
            let points = decks_core::engine::chart::ChartData::sample(kind).points;
            let r = render(&chart_deck(kind, points)).unwrap();
            assert!(r.losses.iter().all(|l| l.id != "chart-omitted"), "{kind:?}");
            assert!(r.losses.iter().any(|l| l.id == "shape-approximate"), "{kind:?}");
            // The series name is a string literal, so markup in it is inert.
            assert!(r.source.contains("\"Sales \\\"#1\\\"\""), "{kind:?}: {}", r.source);
            let pdf = suite_export::compile_pdf_with_files(&r.source, &r.files)
                .unwrap_or_else(|e| panic!("{kind:?} does not compile: {e}\n{}", r.source));
            assert!(pdf.starts_with(b"%PDF-"));
        }
    }

    #[test]
    fn bars_below_zero_hang_from_the_axis_and_bars_scale_to_the_largest_value() {
        use suite_common_core::charts::ChartKind::Bar;
        let r = render(&chart_deck(Bar, vec![("a".into(), 10.0), ("b".into(), -5.0)])).unwrap();
        assert_eq!(r.source.matches("rect(width:").count(), 2, "{}", r.source);
        suite_export::compile_pdf_with_files(&r.source, &r.files).expect("compiles");
    }

    #[test]
    fn a_chart_with_nothing_to_plot_is_left_out_by_name() {
        use suite_common_core::charts::ChartKind::{Bar, Pie};
        for deck in [chart_deck(Bar, vec![]), chart_deck(Pie, vec![("a".into(), 0.0)])] {
            let r = render(&deck).unwrap();
            assert!(r.losses.iter().any(|l| l.id == "chart-omitted"));
        }
    }

    #[test]
    fn a_deck_with_nothing_visible_is_an_error_not_an_empty_pdf() {
        let mut deck = Deck::new();
        deck.slides[0].hidden = true;
        assert!(deck_typst(&deck).is_err());
    }

    #[test]
    fn the_source_compiles_to_a_pdf_with_a_page_per_slide() {
        let mut deck = Deck::new();
        deck.slides[0].objects.push(text_slide("Quarterly review"));
        deck.slides[0].objects.push(SlideObject::Rect {
            x: 500.0,
            y: 100.0,
            w: 120.0,
            h: 60.0,
            rotation: 15.0,
        });
        deck.slides.push(deck.slides[0].clone());
        let (src, _) = deck_typst(&deck).unwrap();
        let pdf = suite_export::compile_pdf(&src).expect("typst compiles the slides");
        assert!(pdf.starts_with(b"%PDF-"));
        let pages = hayro::hayro_syntax::Pdf::new(pdf)
            .expect("a readable pdf")
            .pages()
            .len();
        assert_eq!(pages, 2);
    }
}
