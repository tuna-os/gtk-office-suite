// grid_render.rs — Cairo grid drawing for the spreadsheet canvas.
use libadwaita as adw;
use gtk4::cairo::Context;
use gtk4::pango::{self, EllipsizeMode};
use std::cell::RefCell;
use std::rc::Rc;
use tables_core::sheet::{SheetModel, CellBorder, BorderStyle, SortDirection, col_label};

/// Auto-fit column width to content using PangoLayout text measurement.
/// Lives here (not tables-core) because it needs Cairo/Pango to measure.
pub fn auto_fit_column(cr: &Context, sheet: &mut SheetModel, col: usize, _scroll_x: f64) {
    suite_common::use_ui_font_rendering(cr);
    let layout = text_layout(cr);
    let mut max_w: f64 = 30.0;
    let label = col_label(col);
    layout.set_text(&label);
    let (tw, _) = layout.pixel_size();
    max_w = max_w.max(tw as f64 + 16.0);
    for r in 0..sheet.rows {
        let val = sheet.cell(r, col);
        if val.is_empty() { continue; }
        layout.set_text(val);
        let (tw, _) = layout.pixel_size();
        max_w = max_w.max(tw as f64 + 12.0);
    }
    sheet.set_col_width(col, max_w.clamp(30.0, 500.0));
}

// Header geometry is tables-core's: hit-testing, the accessibility grid and
// the render lab's crop all measure from the same constants. A private copy
// here drifted once (50/26 vs the core's values) and put every cell 10 px
// right of where everything else thought it was.
use tables_core::sheet::{calc_optimal_row_px, CALC_STD_ROW_PX, COL_HEADER_HEIGHT, ROW_HEADER_WIDTH};
const HEADER_BG: (f64, f64, f64) = (0.95, 0.95, 0.95);
const HEADER_BG_DARK: (f64, f64, f64) = (0.25, 0.25, 0.25);
const GRID_LINE: (f64, f64, f64) = (0.85, 0.85, 0.85);
/// Calc's link colour (svtools' default "Links", #000080).
const LINK: (f64, f64, f64) = (0.0, 0.0, 128.0 / 255.0);
const LINK_DARK: (f64, f64, f64) = (0.45, 0.62, 1.0);
const GRID_LINE_DARK: (f64, f64, f64) = (0.35, 0.35, 0.35);
const CANVAS_BG: (f64, f64, f64) = (0.5, 0.5, 0.5);
const CANVAS_BG_DARK: (f64, f64, f64) = (0.15, 0.15, 0.15);
const CELL_BG: (f64, f64, f64) = (1.0, 1.0, 1.0);
const CELL_BG_DARK: (f64, f64, f64) = (0.18, 0.18, 0.18);
const HEADER_TEXT: (f64, f64, f64) = (0.3, 0.3, 0.3);
const HEADER_TEXT_DARK: (f64, f64, f64) = (0.8, 0.8, 0.8);
const RANGE_WASH: (f64, f64, f64) = (0.8, 0.85, 0.95);
const RANGE_WASH_DARK: (f64, f64, f64) = (0.16, 0.24, 0.36);
const BORDER_LINE: (f64, f64, f64) = (0.0, 0.0, 0.0);
const BORDER_LINE_DARK: (f64, f64, f64) = (0.85, 0.85, 0.85);

pub fn draw_border_edges(cr: &Context, x: f64, y: f64, w: f64, h: f64, border: &CellBorder, is_dark: bool) {
    // An edge is stroked on the pixel just before it, where the gridline
    // is; for the sheet's first column and row that pixel is the heading's
    // last, outside the cells' clip, so column A's left border and row 1's
    // top one were never drawn. The fruit and vegetable aid scheme's tables
    // start in column A, and Calc boxes them (#1334). At the headings, the
    // edge's line goes on the cells' first pixel instead.
    let top = if (y - COL_HEADER_HEIGHT).abs() < 0.5 { y + 1.0 } else { y };
    let left = if (x - ROW_HEADER_WIDTH).abs() < 0.5 { x + 1.0 } else { x };
    draw_border_line(cr, &border.top, border.color, x, top, x + w, top, is_dark);
    draw_border_line(cr, &border.bottom, border.color, x, y + h, x + w, y + h, is_dark);
    draw_border_line(cr, &border.left, border.color, left, y, left, y + h, is_dark);
    draw_border_line(cr, &border.right, border.color, x + w, y, x + w, y + h, is_dark);
}

/// Where to stroke a line `width` px wide so it lands on whole pixels
/// along the cell edge at `edge` (a whole-pixel coordinate): an odd width is
/// centred half a pixel in, on the pixel row just inside the edge, where
/// the gridline is; an even one straddles the edge. A line centred on the
/// edge itself would smear across two half-covered pixel rows.
fn crisp(edge: f64, width: f64) -> f64 {
    if (width.round() as i64) % 2 == 1 { edge.round() - 0.5 } else { edge.round() }
}

/// A layout for cell text on `cr`, its glyphs at their fractional
/// positions, as Calc lays text out (and as Letters' and Decks' text is):
/// Pango otherwise rounds each glyph's advance to a whole pixel, so a long
/// cell's text drifts wide by up to half a pixel a glyph and wraps, or
/// spills, a word Calc keeps. Cells and the widths fitted to them measure
/// alike.
fn text_layout(cr: &Context) -> pango::Layout {
    let layout = pangocairo::functions::create_layout(cr);
    layout.context().set_round_glyph_positions(false);
    layout.context_changed();
    layout
}

/// A font's "0" in twips as the grid draws it: in the face the font
/// system falls back to for a family it doesn't have, which is the face
/// LibreOffice measures a workbook's column unit in (#1333). Measured at a
/// hundred times the size, so no hinting rounds it.
pub fn digit_twips(family: &str, size: f64) -> Option<f64> {
    if !size.is_finite() || size <= 0.0 || size > 4000.0 {
        return None;
    }
    let surface = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 1, 1).ok()?;
    let cr = Context::new(&surface).ok()?;
    let layout = text_layout(&cr);
    let mut font = pango::FontDescription::new();
    font.set_family(family);
    font.set_size((size * 100.0 * pango::SCALE as f64) as i32);
    layout.set_font_description(Some(&font));
    layout.set_text("0");
    // Pango's cairo font map lays out at 96 dpi, so the width is in pixels;
    // a pixel is 15 twips.
    let (width, _) = layout.size();
    (width > 0).then_some(width as f64 / pango::SCALE as f64 * 15.0 / 100.0)
}

/// A header label (column letter or row number) in the UI font at 9 pt,
/// small enough for a 20 px header.
fn header_layout(cr: &Context, text: &str) -> pango::Layout {
    let layout = pangocairo::functions::create_layout(cr);
    let mut font = layout.context().font_description().unwrap_or_default();
    // Chrome, not document: the GNOME UI face, whatever the cairo
    // context's default happens to be (serif in a bare container).
    font.set_family("Adwaita Sans, Cantarell, Sans");
    font.set_size(9 * pango::SCALE);
    layout.set_font_description(Some(&font));
    layout.set_text(text);
    layout
}

/// Draw a header label with its left edge at `x`, centred vertically on `mid_y`.
fn draw_pango_text(cr: &Context, text: &str, x: f64, mid_y: f64) {
    let layout = header_layout(cr, text);
    cr.move_to(x, mid_y - layout.pixel_size().1 as f64 / 2.0);
    pangocairo::functions::show_layout(cr, &layout);
}

fn pango_text_width(cr: &Context, text: &str) -> f64 {
    header_layout(cr, text).pixel_size().0 as f64
}

/// A cell's border with the edges inside its merged block taken off: a
/// merge draws as one cell, so only the block's outline shows, as in Excel
/// and Calc. The EWCO claim form's notes box (B4:E13) is bordered cell by
/// cell, and drew its inner lines through the merged text.
fn block_edges(border: &CellBorder, merge: Option<(usize, usize, usize, usize)>, r: usize, c: usize) -> CellBorder {
    let mut b = border.clone();
    if let Some((mr, mc, rs, cs)) = merge {
        if r != mr {
            b.top = BorderStyle::None;
        }
        if c != mc {
            b.left = BorderStyle::None;
        }
        if r + 1 != mr + rs.max(1) {
            b.bottom = BorderStyle::None;
        }
        if c + 1 != mc + cs.max(1) {
            b.right = BorderStyle::None;
        }
    }
    b
}

#[allow(clippy::too_many_arguments)]
fn draw_border_line(cr: &Context, style: &BorderStyle, color: (f64, f64, f64), x1: f64, y1: f64, x2: f64, y2: f64, is_dark: bool) {
    if *style == BorderStyle::None { return; }
    // The border's own colour; the default black follows the theme so a
    // black border stays visible on the dark canvas.
    let c = if color == (0.0, 0.0, 0.0) { if is_dark { BORDER_LINE_DARK } else { BORDER_LINE } } else { color };
    let width = style.width_px();
    cr.save().unwrap();
    cr.set_source_rgb(c.0, c.1, c.2);
    cr.set_line_width(width);
    match style {
        BorderStyle::Dotted => cr.set_dash(&[1.0, 2.0], 0.0),
        BorderStyle::Dashed => cr.set_dash(&[4.0, 2.0], 0.0),
        _ => cr.set_dash(&[], 0.0),
    }
    // Extend along the line to cover the corner squares a crossing edge of
    // the same weight fills, so boxed cells have closed corners.
    let (lead, trail) = ((width / 2.0).ceil(), (width / 2.0).floor());
    let (x1, y1, x2, y2) = if y1 == y2 {
        (x1.round() - lead, crisp(y1, width), x2.round() + trail, crisp(y2, width))
    } else {
        (crisp(x1, width), y1.round() - lead, crisp(x2, width), y2.round() + trail)
    };
    if *style == BorderStyle::Double {
        // Two 1 px lines with a 1 px gap, as Excel draws a double border.
        cr.set_line_width(1.0);
        let (dx, dy) = if y1 == y2 { (0.0, 1.0) } else { (1.0, 0.0) };
        for k in [-1.0, 1.0] {
            cr.move_to(x1 + k * dx, y1 + k * dy);
            cr.line_to(x2 + k * dx, y2 + k * dy);
        }
    } else {
        cr.move_to(x1, y1);
        cr.line_to(x2, y2);
    }
    cr.stroke().unwrap();
    cr.restore().unwrap();
}

/// A small filled triangle in a column header showing which way it's
/// sorted (#113's "visible criteria" — the standard spreadsheet
/// convention). `(cx, cy)` is the arrow's center.
fn draw_sort_arrow(cr: &Context, cx: f64, cy: f64, dir: SortDirection, color: (f64, f64, f64)) {
    let half_w = 4.0;
    let half_h = 3.0;
    cr.save().unwrap();
    cr.set_source_rgb(color.0, color.1, color.2);
    match dir {
        SortDirection::Ascending => {
            cr.move_to(cx - half_w, cy + half_h);
            cr.line_to(cx + half_w, cy + half_h);
            cr.line_to(cx, cy - half_h);
        }
        SortDirection::Descending => {
            cr.move_to(cx - half_w, cy - half_h);
            cr.line_to(cx + half_w, cy - half_h);
            cr.line_to(cx, cy + half_h);
        }
    }
    cr.close_path();
    cr.fill().unwrap();
    cr.restore().unwrap();
}


/// Space between a cell's left edge and left-aligned text, and between
/// right-aligned text and its right edge. Measured on Calc's print of the
/// render lab's fixtures (tables/values, tables/fills): left-aligned text
/// starts about 1.5 px in, right-aligned text ends about 3 px in, of which a
/// pixel or so is the glyphs' own side bearing. A symmetric 2 px put every
/// left-aligned value 1.5 px right of Calc's.
const CELL_PAD_LEFT: f64 = 1.0;
const CELL_PAD_RIGHT: f64 = 2.0;
/// Space between a cell's bottom edge and the bottom of bottom-aligned text
/// (the layout's descent line), and the top edge and top-aligned text.
const CELL_PAD_V: f64 = 2.0;

/// The Pango layout for a cell's text in its style: font, weight, slant,
/// underline and strikethrough, alignment, and wrapping within `width`.
/// Pango attributes for each run of a rich-text cell that has a font of
/// its own: the EWCO claim form's title is a bold line over a small italic
/// version, one cell drawn as one font until runs were read. Such a run
/// states its whole font, so one with no colour is in the automatic text
/// colour `auto`, not the cell's: Calc draws the black first line of the
/// NBS CHIS template's notice above its red second line, where the cell's
/// own font is red (#1337).
fn run_attributes(attrs: &pango::AttrList, runs: &[tables_core::sheet::TextRun], cell_font: &pango::FontDescription, auto: Option<(f64, f64, f64)>) {
    let mut start = 0u32;
    for run in runs {
        let end = start + run.text.len() as u32;
        if let Some(f) = &run.font {
            let mut font = cell_font.clone();
            if let Some(family) = &f.family {
                font.set_family(family);
            }
            if let Some(size) = f.size {
                font.set_size((size * pango::SCALE as f64) as i32);
            }
            font.set_weight(if f.bold { pango::Weight::Bold } else { pango::Weight::Normal });
            font.set_style(if f.italic { pango::Style::Italic } else { pango::Style::Normal });
            let ranged = |mut a: pango::Attribute| {
                a.set_start_index(start);
                a.set_end_index(end);
                attrs.insert(a);
            };
            ranged(pango::AttrFontDesc::new(&font).into());
            ranged(pango::AttrInt::new_underline(if f.underline { pango::Underline::Single } else { pango::Underline::None }).into());
            ranged(pango::AttrInt::new_strikethrough(f.strikethrough).into());
            if let Some((r, g, b)) = f.color.map(|c| c.to_f64()).or(auto) {
                let c16 = |v: f64| (v * 65535.0).round() as u16;
                ranged(pango::AttrColor::new_foreground(c16(r), c16(g), c16(b)).into());
            }
        }
        start = end;
    }
}

/// A drawing-layer text box at `rect`: its fill (none leaves the cells
/// showing), then its paragraphs in the sheet's default font with each
/// run's own, wrapped within the insets and clipped to the box. Text
/// without a colour of its own is black on a filled box and the grid's
/// text colour on an unfilled one.
fn draw_text_box(cr: &Context, sheet: &SheetModel, text_box: &tables_core::sheet::SheetTextBox, rect: CellRect, text_color: (f64, f64, f64)) {
    let (x, y, w, h) = rect;
    cr.save().unwrap();
    cr.rectangle(x, y, w, h);
    cr.clip();
    if let Some(fill) = text_box.fill {
        let (r, g, b) = fill.to_f64();
        cr.set_source_rgb(r, g, b);
        cr.paint().unwrap();
    }
    let mut runs: Vec<tables_core::sheet::TextRun> = Vec::new();
    for (i, paragraph) in text_box.paragraphs.iter().enumerate() {
        if i > 0 {
            runs.push(tables_core::sheet::TextRun { text: "\n".into(), font: None });
        }
        runs.extend(paragraph.iter().cloned());
    }
    let text: String = runs.iter().map(|r| r.text.as_str()).collect();
    let layout = text_layout(cr);
    let mut font = layout.context().font_description().unwrap_or_default();
    font.set_family(&sheet.default_font_family);
    font.set_size((sheet.default_font_size * pango::SCALE as f64) as i32);
    layout.set_font_description(Some(&font));
    let (r, g, b) = if text_box.fill.is_some() { (0.0, 0.0, 0.0) } else { text_color };
    let attrs = pango::AttrList::new();
    run_attributes(&attrs, &runs, &font, Some((r, g, b)));
    layout.set_attributes(Some(&attrs));
    layout.set_text(&text);
    let (left, top, right, _) = text_box.insets_px;
    layout.set_width(((w - left - right).max(1.0) * pango::SCALE as f64) as i32);
    layout.set_wrap(pango::WrapMode::WordChar);
    cr.set_source_rgb(r, g, b);
    cr.move_to(x + left, y + top);
    pangocairo::functions::show_layout(cr, &layout);
    cr.restore().unwrap();
}

/// A cell's indent in pixels: each level is three spaces of the workbook's
/// default font, whatever the cell's own font, as LibreOffice draws it
/// (10 px for Calibri 11).
fn indent_px(cr: &Context, sheet: &SheetModel, levels: u8) -> f64 {
    if levels == 0 {
        return 0.0;
    }
    let layout = text_layout(cr);
    let mut font = layout.context().font_description().unwrap_or_default();
    font.set_family(&sheet.default_font_family);
    font.set_size((sheet.default_font_size * pango::SCALE as f64) as i32);
    layout.set_font_description(Some(&font));
    layout.set_text("   ");
    f64::from(levels) * layout.size().0 as f64 / pango::SCALE as f64
}

/// `auto` is the automatic text colour, for runs with a font but no colour
/// of their own; `None` where only the layout's size matters.
fn cell_layout(cr: &Context, sheet: &SheetModel, r: usize, c: usize, text: &str, width: f64, auto: Option<(f64, f64, f64)>) -> pango::Layout {
    use tables_core::style::HAlign;
    let style = &sheet.styles[r][c];
    let layout = text_layout(cr);
    let mut font = layout.context().font_description().unwrap_or_default();
    font.set_family(style.font_family.as_deref().unwrap_or(&sheet.default_font_family));
    let size = style.font_size.unwrap_or(sheet.default_font_size);
    font.set_size((size * pango::SCALE as f64) as i32);
    if style.bold {
        font.set_weight(pango::Weight::Bold);
    }
    if style.italic {
        font.set_style(pango::Style::Italic);
    }
    layout.set_font_description(Some(&font));
    let attrs = pango::AttrList::new();
    if style.underline {
        attrs.insert(pango::AttrInt::new_underline(pango::Underline::Single));
    }
    if style.strikethrough {
        attrs.insert(pango::AttrInt::new_strikethrough(true));
    }
    if let Some(runs) = sheet.rich_runs(r, c, text) {
        run_attributes(&attrs, runs, &font, auto);
    }
    layout.set_attributes(Some(&attrs));
    // A cell that does not wrap shows one line, and single-paragraph mode
    // draws each line break in it as a visible ↵. A trailing break, as in
    // "Tables 2a & 2b\n" (#3232, dpas), shows nothing in Calc or Excel, so
    // it is left out; the rich runs above still match the stored text.
    let shown = if style.wrap { text } else { text.trim_end_matches(['\r', '\n']) };
    layout.set_text(shown);
    layout.set_width(
        ((width - CELL_PAD_LEFT - CELL_PAD_RIGHT - indent_px(cr, sheet, style.indent)).max(1.0) * pango::SCALE as f64) as i32,
    );
    if style.wrap {
        layout.set_wrap(pango::WrapMode::WordChar);
    } else {
        layout.set_ellipsize(EllipsizeMode::End);
        layout.set_single_paragraph_mode(true);
    }
    layout.set_alignment(match sheet.resolved_h_align(r, c) {
        HAlign::Center => pango::Alignment::Center,
        HAlign::Right => pango::Alignment::Right,
        _ => pango::Alignment::Left,
    });
    layout
}

/// Where a cell's text layout starts, for text `text_h` px tall in a row
/// `rh` px tall at `cy`. Bottom-aligned text keeps its descent line
/// CELL_PAD_V above the cell's bottom even when the line box (ascent +
/// descent, 18 px for Calibri 11) leaves less than that above it in a 20 px
/// row: the ascent's empty top overflows into the clip, as in Calc and
/// Excel. Clamping the layout to the cell's top instead pushed every
/// default-height row's text 1–2 px down.
fn cell_text_top(v_align: tables_core::style::VAlign, cy: f64, rh: f64, text_h: f64) -> f64 {
    use tables_core::style::VAlign;
    match v_align {
        VAlign::Top => cy + CELL_PAD_V,
        VAlign::Center => cy + (rh - text_h) / 2.0,
        VAlign::Bottom => cy + rh - text_h - CELL_PAD_V,
    }
}

/// A cell's value through its number format and style, clipped to `rect`
/// (x, y, w, h). Clipping and ellipsizing keep long values inside their
/// cell; wrapped cells break across lines instead.
/// A cell's `(x, y, width, height)` on screen.
type CellRect = (f64, f64, f64, f64);

fn draw_cell_text(cr: &Context, sheet: &SheetModel, r: usize, c: usize, rect: (f64, f64, f64, f64), color: (f64, f64, f64)) {
    use tables_core::style::HAlign;
    let val = sheet.cell(r, c);
    if val.is_empty() {
        return;
    }
    let (cx, cy, cw, rh) = rect;
    let style = &sheet.styles[r][c];
    // A hyperlinked cell draws in the link colour, whatever its own: Calc
    // shows a cell's URL field in navy, over the blue an xlsx or ods
    // Hyperlink style gives it (render-real `record-of-non-lethal-actions`,
    // `exceptional-learning-support`). On the dark canvas, a light blue.
    let link = sheet.links.contains_key(&(r, c)).then_some(if color.0 + color.1 + color.2 < 1.5 { LINK } else { LINK_DARK });
    let (red, green, blue) = link.unwrap_or_else(|| style.color.map_or(color, |c| c.to_f64()));
    cr.set_source_rgb(red, green, blue);
    let formatted = sheet.formats[r][c].format(val);
    let auto = Some(link.unwrap_or(color));
    let mut layout = cell_layout(cr, sheet, r, c, &formatted, cw, auto);
    // A number that doesn't fit is never truncated: a clipped "1,234,56…"
    // reads as a different number. Calc shows ### instead (Excel fills the
    // cell with #; Calc's form is the reference here).
    if sheet.aligns_right(r, c) && !style.wrap && layout.is_ellipsized() {
        layout = cell_layout(cr, sheet, r, c, "###", cw, auto);
    }
    // Text that doesn't fit is cut at the cell's edge, as Calc and Excel
    // cut it, not ended with "…": the ellipsis took the place of the last
    // characters too, so a postcode a hair too wide showed as "NR10 3…"
    // where Calc shows "NR10 3AQ" (render-real `norfolk-public-review`).
    // Laid out unbounded and placed by its alignment; the clip below cuts it.
    let indent = indent_px(cr, sheet, style.indent);
    let mut placed = None;
    if !style.wrap && layout.is_ellipsized() {
        layout.set_ellipsize(EllipsizeMode::None);
        layout.set_width(-1);
        let text_w = layout.size().0 as f64 / pango::SCALE as f64;
        placed = Some(match sheet.resolved_h_align(r, c) {
            HAlign::Center => cx + (cw - text_w) / 2.0,
            HAlign::Right => cx + cw - CELL_PAD_RIGHT - text_w,
            _ => cx + CELL_PAD_LEFT + indent,
        });
    }
    // The layout's exact logical height, not rounded up to whole pixels.
    let text_h = layout.size().1 as f64 / pango::SCALE as f64;
    let y = cell_text_top(style.v_align, cy, rh, text_h);
    let x = placed.unwrap_or(if sheet.resolved_h_align(r, c) == HAlign::Right { cx + CELL_PAD_LEFT } else { cx + CELL_PAD_LEFT + indent });
    cr.save().unwrap();
    cr.rectangle(cx + 1.0, cy + 1.0, (cw - 2.0).max(1.0), (rh - 2.0).max(1.0));
    cr.clip();
    cr.move_to(x, y);
    pangocairo::functions::show_layout(cr, &layout);
    cr.restore().unwrap();
}

/// What a row Calc refits (an ods optimal-height row) adds to its text's
/// line height, in pixels. Calc fits an 11 pt row to 13.78 pt (18.4 px) and
/// a 20 pt one to 24.44 pt (32.6 px), whatever the face (LibreOffice 24.2,
/// Liberation Sans, Serif and Carlito alike): Pango's lines for those sizes
/// are 16.9 and 30.6 px.
const FIT_ROW_PAD: f64 = 1.5;
/// What a grown row adds for wrapped lines (an xlsx row with no height of its
/// own holding multi-line wrapped text): Calc draws 11 pt Arial wrapped rows
/// at 36 / 53 / 70 px for 2 / 3 / 4 lines where Pango's pixel height is
/// 33 / 50 / 66 px (tables/unheaded-bordered-musts, #1939).
const WRAP_ROW_PAD: f64 = 3.0;
/// Whether one line in a cell's own font size fits a row of `row_px` as
/// Calc fits it (`calc_optimal_row_px`), so the row needn't grow for it.
fn one_line_fits_row(font_size: Option<f64>, row_px: f64) -> bool {
    font_size.is_some_and(|size| calc_optimal_row_px(size) <= row_px + 0.5)
}
/// What any other grown row adds (an xlsx row with no height of its own
/// holding one larger-font line). Taking Calc's 2 here too turned
/// july-2026-fiscal-risks' Tier A red in CI.
const GROW_ROW_PAD: f64 = 6.0;

/// The line height in px of the face the layout resolves to, from the face's
/// own metrics (line gap included), the way Calc measures a line. Some Pango
/// builds leave the gap out of the layout's lines (Carlito 11 comes out 1.0x),
/// so the grown row is sized from this and not from the layout.
fn face_line_px(layout: &pango::Layout) -> Option<f64> {
    let ctx = layout.context();
    let desc = layout.font_description().or_else(|| ctx.font_description())?;
    let m = ctx.metrics(Some(&desc), None);
    let units = if m.height() > 0 { m.height() } else { m.ascent() + m.descent() };
    (units > 0).then_some(units as f64 / pango::SCALE as f64)
}

/// The height a grown wrapped row needs when its face's line matches
/// Calc's: lines x the face's line height, with no pad.
fn wrapped_row_need(lines: i32, face_line_px: f64) -> f64 {
    lines.max(1) as f64 * face_line_px
}

/// The height `lines` Pango-broken wrapped lines need in a refit row (an xlsx
/// row with `ht` but no `customHeight`): `lines` x the face's line height, plus
/// `WRAP_ROW_PAD` when the font is under 12 pt and its line is shorter than
/// Calc's (fails `line_matches_calc`). At 12 pt and above, `face_line_px`
/// (18.4 px for Liberation Sans 12) already clears Calc's wrapped line pitch
/// (`menb` rows 3-5, `schedule-of-musts` row 11), whereas 11 pt faces
/// (`fruit-and-vegetable` row 24 in DejaVu Sans 11) fall 3-4 px short.
/// Calc's second-line wrap (`calc_fit_needs_second_line`) takes
/// `wrapped_row_need(2, face)` with no pad, matching `fit_rows_to_content`.
/// `None` when the layout's face has no metrics, which leaves the row as it is.
fn refit_wrapped_need(layout: &pango::Layout, lines: i32) -> Option<f64> {
    let face = face_line_px(layout)?;
    let (_, size_pt, dpi) = layout_line_metrics(layout)?;
    Some(padded_wrapped_need(lines, face, size_pt, dpi))
}

fn padded_wrapped_need(lines: i32, face_line_px: f64, size_pt: f64, dpi: f64) -> f64 {
    let pad = if size_pt < 12.0 && !line_matches_calc(face_line_px, size_pt, dpi) {
        WRAP_ROW_PAD
    } else {
        0.0
    };
    wrapped_row_need(lines, face_line_px) + pad
}

/// Calc sizes a wrapped cell's row from its text at a font rounded up to
/// whole pixels, plus its cell margins, though it draws the text at the true
/// size: a heading that fits on one line can still get a two-line row
/// (render-real MenB heading, #1875: 16 pt Arial Bold is 889 px at 22 px
/// against a 893 px column, where it draws 879 px). Whether the text, so
/// measured, fills a column of `col_w` px.
const CALC_FIT_MARGIN: f64 = 5.5;

fn calc_fit_needs_second_line(layout: &pango::Layout, col_w: f64) -> bool {
    let Some((_, size_pt, dpi)) = layout_line_metrics(layout) else { return false };
    let size_px = size_pt * dpi / 72.0;
    if layout.line_count() != 1 || size_px <= 0.0 || size_px.fract() == 0.0 {
        return false;
    }
    let Some(mut font) = layout.font_description() else { return false };
    font.set_size((size_px.ceil() * 72.0 / dpi * pango::SCALE as f64) as i32);
    let probe = layout.copy();
    probe.set_font_description(Some(&font));
    probe.set_width(-1);
    probe.pixel_size().0 as f64 + CALC_FIT_MARGIN > col_w
}

/// Per-line pixel height, font size in points and the resolution in dpi.
fn layout_line_metrics(layout: &pango::Layout) -> Option<(f64, f64, f64)> {
    let lines = layout.line_count().max(1) as f64;
    let line_h = layout.size().1 as f64 / pango::SCALE as f64 / lines;
    let size_pt = layout
        .font_description()
        .or_else(|| layout.context().font_description())
        .map(|d| d.size() as f64 / pango::SCALE as f64)?;
    let ctx = layout.context();
    let mut dpi = pangocairo::functions::context_get_resolution(&ctx);
    if dpi <= 0.0 {
        // The grid's layouts never set a context resolution (it reads -1);
        // the font map's is what Pango then renders with.
        dpi = ctx
            .font_map()
            .and_then(|m| gtk4::glib::object::Cast::downcast::<pangocairo::FontMap>(m).ok())
            .map(|m| pangocairo::prelude::PangoCairoFontMapExt::resolution(&m))
            .unwrap_or(96.0);
    }
    Some((line_h, size_pt, dpi))
}

/// The threshold maths of `pango_line_matches_calc`: a line of `line_h_px`
/// for a `size_pt` font at `dpi` is at least 1.2 x the font size in px. A
/// non-positive dpi is read as 96.
fn line_matches_calc(line_h_px: f64, size_pt: f64, dpi: f64) -> bool {
    let dpi = if dpi > 0.0 { dpi } else { 96.0 };
    let size_px = size_pt * dpi / 72.0;
    size_px > 0.0 && line_h_px >= size_px * 1.2
}

/// Grow each row to fit cells that need more than the default height (a
/// wrapped cell, or a font size of its own), unless the row already has a
/// height of its own (anything other than the default), as spreadsheets
/// auto-fit rows on open. Measured with Pango off-screen.
pub fn fit_rows_to_content(sheet: &mut SheetModel) {
    let Ok(surface) = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 1, 1) else { return };
    let Ok(cr) = Context::new(&surface) else { return };
    // Measure with the options the grid draws with, or rows fit a
    // different text than the one shown.
    suite_common::use_ui_font_rendering(&cr);
    // A row the file asks to fit (an ods optimal-height row) is as tall as
    // its tallest cell's text, larger or smaller than the height it
    // stored; an empty one keeps that height. Hampshire's postcode list
    // stores 15.76 pt on every row and Calc draws 13.9 pt; mining
    // remediation's 10 pt Arial rows, under an 11 pt default style, are 17
    // px in Calc, and its empty rows keep their stored 12.75 pt.
    for r in 0..sheet.rows {
        if sheet.refit_rows.contains(&r) {
            sheet.row_heights[r] = refit_row_px(&cr, sheet, r);
            continue;
        }
        if sheet.kept_rows.contains(&r) {
            continue;
        }
        let fit = sheet.fit_rows.contains(&r);
        let grow = sheet.grow_rows.contains(&r);
        let sheet_default_row = grow;
        let at_builtin = (sheet.row_heights[r] - tables_core::sheet::ROW_HEIGHT).abs() <= 0.5;
        let own_height = !grow && !at_builtin;
        // A sheet default equal to the built-in height changes nothing: such
        // a row grows as it always did, to a larger font as well as to
        // wrapped lines (cell-fonts' 20 pt rows, print-fit-page).
        let grow = grow && !at_builtin;
        if !fit && own_height {
            continue;
        }
        let mut need = if fit { 0.0 } else { sheet.row_heights[r] };
        for c in 0..sheet.cols {
            let style = &sheet.styles[r][c];
            if !(fit || style.wrap || style.font_size.is_some()) || sheet.cell(r, c).is_empty() {
                continue;
            }
            let width = match sheet.merge_covering(r, c) {
                Some((mr, mc, 1, cs)) if mr == r && mc == c => {
                    (mc..mc + cs.max(1)).map(|col| sheet.col_width(col)).sum()
                }
                Some(_) => continue, // A multi-row merge shares its height across rows.
                None => sheet.col_width(c),
            };
            let text = sheet.formats[r][c].format(sheet.cell(r, c));
            let layout = cell_layout(&cr, sheet, r, c, &text, width, None);
            // One line in a font no larger than the sheet's default already
            // sits in a row at the default height, and Calc leaves the row
            // as it is: Arial 11 rows under openpyxl's Calibri 11 default
            // are 20 px in Calc, where the grown row's padding made them 23
            // (tables/unheaded-bordered-musts, #1939).
            if !fit && layout.line_count() <= 1 && !style.font_size.is_some_and(|s| s > sheet.default_font_size) {
                continue;
            }
            // Nor does one line in a larger font that Calc's optimal height
            // still fits in the row as it is: 12 pt needs 20 px, so the 12 pt
            // Arial rows of avian-influenza and exceptional-learning, under
            // an 11 pt default and a 15.5 or 15 pt row, are 20 px in Calc,
            // where growing them for the font made them 24.
            if !fit && layout.line_count() <= 1 && one_line_fits_row(style.font_size, sheet.row_heights[r]) {
                continue;
            }
            // A row at the sheet's own default grows by the grown row's
            // padding only for text that wraps onto more lines: that
            // padding would make every one-line row taller than Calc draws
            // it (planning-inspectorate, ukhsa-gpc). One line in a larger
            // font than the default still doesn't fit, so Calc fits that
            // row to the line with its own small pad: ukhsa-gpc's 12 pt
            // Arial rows are 20 px in Calc, where its 14.5 pt default is
            // 19.3 (#2430). Never shorter than the row already is.
            if sheet_default_row && !fit && style.wrap && calc_fit_needs_second_line(&layout, width) {
                if let Some(face) = face_line_px(&layout) {
                    need = need.max(wrapped_row_need(2, face));
                    continue;
                }
            }
            if grow && !fit && layout.line_count() <= 1 {
                if style.font_size.is_some_and(|s| s > sheet.default_font_size) {
                    let line = layout.size().1 as f64 / pango::SCALE as f64;
                    need = need.max(line + FIT_ROW_PAD);
                }
                continue;
            }
            if !fit && layout.line_count() > 1 {
                if let (Some(face), Some((_, size_pt, dpi))) = (face_line_px(&layout), layout_line_metrics(&layout)) {
                    if line_matches_calc(face, size_pt, dpi) {
                        need = need.max(wrapped_row_need(layout.line_count(), face));
                        continue;
                    }
                }
            }
            if fit && layout.line_count() <= 1 {
                if let Some((_, size_pt, _)) = layout_line_metrics(&layout) {
                    need = need.max(calc_optimal_row_px(size_pt));
                    continue;
                }
            }
            let pad = if fit {
                FIT_ROW_PAD
            } else if layout.line_count() > 1 {
                WRAP_ROW_PAD
            } else {
                GROW_ROW_PAD
            };
            // A fitted row measures the line unrounded: Pango's 16.9 px
            // line is 17 once rounded, and Calc's 18.4 px row then came
            // out 19 (#2724), half a pixel a row, three rows over a page.
            let line = if fit { layout.size().1 as f64 / pango::SCALE as f64 } else { layout.pixel_size().1 as f64 };
            need = need.max(line + pad);
            if fit {
                need = need.max(CALC_STD_ROW_PX);
            }
        }
        if need > 0.0 {
            sheet.row_heights[r] = need;
        }
    }
    // The file's request is met once, on open: from here the fitted heights
    // are the sheet's own, so a height set by hand survives the next fit (a
    // format change refits), and an inserted row doesn't refit the wrong
    // one (review on #2389).
    sheet.fit_rows.clear();
    sheet.grow_rows.clear();
    sheet.refit_rows.clear();
    sheet.kept_rows.clear();
}

/// The height Calc refits an xlsx row sized without `customHeight` to: one
/// line of the largest font any of its cells is styled in, empty cells and
/// unstyled ones (the sheet's default font) included, never under the
/// height the row starts at (the sheet's default), grown for a wrapped
/// cell's lines. LibreOffice 26.2 converting the real Tables corpus gives
/// exactly that for 110 of 137 such rows (the rest mostly wrap), and keeps
/// the sheet default for rows with no `ht` at all. dpas's contents rows
/// store 15.5 pt, are styled in Arial 12 and come out 15.0 pt; they had
/// stayed at the sheet's 14.5 pt default (#3232).
fn refit_row_px(cr: &Context, sheet: &SheetModel, r: usize) -> f64 {
    let largest = (0..sheet.cols)
        .map(|c| sheet.styles[r][c].font_size.unwrap_or(sheet.default_font_size))
        .fold(sheet.default_font_size, f64::max);
    let mut need = calc_optimal_row_px(largest).max(sheet.row_heights[r]);
    for c in 0..sheet.cols {
        let style = &sheet.styles[r][c];
        if !style.wrap || sheet.cell(r, c).is_empty() {
            continue;
        }
        let width = match sheet.merge_covering(r, c) {
            Some((mr, mc, 1, cs)) if mr == r && mc == c => (mc..mc + cs.max(1)).map(|col| sheet.col_width(col)).sum(),
            Some(_) => continue,
            None => sheet.col_width(c),
        };
        let text = sheet.formats[r][c].format(sheet.cell(r, c));
        let layout = cell_layout(cr, sheet, r, c, &text, width, None);
        if calc_fit_needs_second_line(&layout, width) {
            if let Some(face) = face_line_px(&layout) {
                need = need.max(wrapped_row_need(2, face));
            }
        } else if layout.line_count() > 1 {
            if let Some(wrapped) = refit_wrapped_need(&layout, layout.line_count()) {
                need = need.max(wrapped);
            }
        }
    }
    // Whole pixels, as Calc draws a row on screen: a fractional height
    // left every row below a fraction off, and the sheet's last edge
    // between two pixels (ukhsa's capture took in the border under it).
    need.round()
}

/// Size each column that holds text to its widest cell, as Calc's CSV
/// import does: a delimited text file carries no widths, and at the
/// default width most of a statistics table's text is cut off. Only the
/// first rows are measured so a large file still opens quickly; empty
/// columns keep the default width.
pub fn fit_columns_to_content(sheet: &mut SheetModel) {
    const MEASURED_ROWS: usize = 2000;
    let Ok(surface) = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 1, 1) else { return };
    let Ok(cr) = Context::new(&surface) else { return };
    suite_common::use_ui_font_rendering(&cr);
    let layout = text_layout(&cr);
    for c in 0..sheet.cols {
        let mut widest: Option<f64> = None;
        for r in 0..sheet.rows.min(MEASURED_ROWS) {
            if sheet.cell(r, c).is_empty() {
                continue;
            }
            layout.set_text(&sheet.formats[r][c].format(sheet.cell(r, c)));
            let w = layout.pixel_size().0 as f64 + 12.0;
            widest = Some(widest.map_or(w, |m: f64| m.max(w)));
        }
        if let Some(w) = widest {
            sheet.set_col_width(c, w);
        }
    }
}

/// Scroll so the selection's moving end (the active cell, or the far
/// corner a Shift+arrow is extending) is on screen, frozen panes
/// included, then tell the accessibility tree where the cells now are.
pub fn follow_selection(ga: &crate::grid_area::GridArea, sheet: &SheetModel, h: &gtk4::Adjustment, v: &gtk4::Adjustment) {
    use gtk4::prelude::{AdjustmentExt, WidgetExt};
    let view = (ga.width() as f64, ga.height() as f64);
    if view.0 > 0.0 && view.1 > 0.0 {
        let target = tables_core::sheet::scroll_into_view(sheet.sel_end_row, sheet.sel_end_col, (h.value(), v.value()), view, sheet);
        for (adj, value) in [(h, target.0), (v, target.1)] {
            // The scroll range was a fixed guess; a far cell widens it.
            if value > adj.upper() - adj.page_size() {
                adj.set_upper(value + adj.page_size());
            }
            if (adj.value() - value).abs() > 0.5 {
                adj.set_value(value);
            }
        }
    }
    ga.set_geometry(sheet, (h.value(), v.value()));
}

/// The top-left cell to scroll a frozen sheet's saved view to. In the
/// render lab's dump that is where Calc's printed page 1 starts instead:
/// the print area's first cell, or no scroll at all without one
/// (`restore_saved_view`).
fn view_to_restore(
    saved: Option<(usize, usize)>, dumping: bool, print_area: Option<(usize, usize, usize, usize)>,
) -> Option<(usize, usize)> {
    if !dumping {
        return saved;
    }
    saved.and(print_area.map(|(top, left, _, _)| (top, left)))
}

/// Scroll to where the file's saved view left the active sheet
/// (`SheetModel::view_top_left`), once, the first time it is shown.
///
/// The render lab's dump is scored against LibreOffice's printed page 1,
/// which starts at the print area whatever view the file was saved with,
/// and at the sheet's first row without one. So the dump scrolls to the
/// print area's first cell, which the frozen fixture saves as its view too,
/// and otherwise not at all: avian-influenza-in-wild-birds is saved
/// scrolled to row 1058 with no print area, and its dump showed week 9
/// against the page's week 1 (words 0.55).
pub fn restore_saved_view(state: &Rc<RefCell<crate::window::AppState>>, h: &gtk4::Adjustment, v: &gtk4::Adjustment) {
    let (x, y) = {
        let st = state.borrow();
        let mut sheet = st.sheet_mut();
        let saved = sheet.view_top_left.take();
        let dumping = suite_common::render_dump::active();
        let Some((r, c)) = view_to_restore(saved, dumping, sheet.print_area) else { return };
        tables_core::sheet::scroll_to_top_left(r, c, &sheet)
    };
    use gtk4::prelude::AdjustmentExt;
    h.set_value(x);
    v.set_value(y);
}

#[allow(clippy::too_many_arguments)]
#[expect(clippy::too_many_lines)] // baseline (#2269): remove when split
pub fn draw_grid(
    cr: &Context, state: &Rc<RefCell<crate::window::AppState>>,
    width: f64, height: f64, scroll_x: f64, scroll_y: f64, show_gridlines: bool,
    formula_refs: &[(usize, usize, usize, usize)], accent: (f64, f64, f64),
) {
    suite_common::use_ui_font_rendering(cr);
    let st = state.borrow();
    let sheet = &st.sheets[st.active_sheet].borrow();
    // A sheet that turns its headings off draws none and starts its cells
    // at the widget's edge (#3304).
    let (row_hw, col_hh) = (tables_core::sheet::row_header_width(sheet), tables_core::sheet::col_header_height(sheet));
    let show_gridlines = sheet.show_gridlines.unwrap_or(show_gridlines);
    let is_dark = adw::StyleManager::default().is_dark();
    let hdr_bg = if is_dark { HEADER_BG_DARK } else { HEADER_BG };
    let hdr_text = if is_dark { HEADER_TEXT_DARK } else { HEADER_TEXT };
    let grid_line = if is_dark { GRID_LINE_DARK } else { GRID_LINE };
    let cell_bg = if is_dark { CELL_BG_DARK } else { CELL_BG };
    let cell_text = suite_common::canvas_foreground(is_dark);
    // Editing chrome (selection wash, outline, fill handle) is not document
    // content; the render lab's capture leaves it out, as it does the caret.
    // The headless --export-pdf hook sets GTK_OFFICE_EXPORT_PDF (not the
    // render-dump dir), so it hides chrome the same way: the Calc reference
    // never shows a selection.
    let show_selection = !suite_common::render_dump::active()
        && std::env::var_os(suite_common::render_dump::EXPORT_PDF_ENV).is_none();
    let range_wash = if is_dark { RANGE_WASH_DARK } else { RANGE_WASH };
    let canvas_bg = if is_dark { CANVAS_BG_DARK } else { CANVAS_BG };

    // Background
    cr.set_source_rgb(canvas_bg.0, canvas_bg.1, canvas_bg.2);
    cr.rectangle(0.0, 0.0, width, height);
    cr.fill().unwrap();

    // Corner cell — same shade as the headers, not the canvas grey.
    cr.set_source_rgb(hdr_bg.0, hdr_bg.1, hdr_bg.2);
    cr.rectangle(0.0, 0.0, row_hw, col_hh);
    cr.fill().unwrap();

    // Column headers
    cr.save().unwrap();
    cr.rectangle(row_hw, 0.0, width - row_hw, col_hh);
    cr.clip();
    cr.set_source_rgb(hdr_bg.0, hdr_bg.1, hdr_bg.2);
    cr.rectangle(row_hw, 0.0, width, col_hh);
    cr.fill().unwrap();
    // Hidden columns (#113) collapse to zero width, which visible_cols
    // accounts for. Frozen columns' labels stay put; scrolled ones are
    // clipped where they pass under them.
    let (left, top) = (tables_core::sheet::scrolled_left(sheet), tables_core::sheet::scrolled_top(sheet));
    // Visible columns once per frame, with their x: computing col_x per
    // column re-summed every column to its left, quadratic in the sheet.
    let vis_cols = tables_core::sheet::visible_cols(scroll_x, width, sheet);
    let vis_rows = tables_core::sheet::visible_rows(scroll_y, height, sheet);
    for &(c, cx) in vis_cols.iter().filter(|_| sheet.show_headings) {
        let cw = sheet.col_width(c);
        let frozen = c < sheet.frozen_cols;
        cr.save().unwrap();
        if !frozen {
            cr.rectangle(left, 0.0, width - left, col_hh);
            cr.clip();
        }
        let label = col_label(c);
        cr.set_source_rgb(hdr_text.0, hdr_text.1, hdr_text.2);
        let text_width = pango_text_width(cr, &label);
        draw_pango_text(cr, &label, cx + (cw - text_width) / 2.0, col_hh / 2.0);
        // Sort indicator (#113: "visible criteria" — a small triangle
        // pointing the sort direction, standard spreadsheet convention).
        if let Some((sc, dir)) = sheet.sorted_col {
            if sc == c {
                draw_sort_arrow(cr, cx + cw - 12.0, col_hh / 2.0, dir, hdr_text);
            }
        }
        cr.set_source_rgb(grid_line.0, grid_line.1, grid_line.2);
        cr.set_line_width(0.5);
        cr.move_to(cx + cw, 0.0);
        cr.line_to(cx + cw, col_hh);
        cr.stroke().unwrap();
        cr.restore().unwrap();
    }
    cr.restore().unwrap();

    // Row headers
    cr.save().unwrap();
    cr.rectangle(0.0, col_hh, row_hw, height - col_hh);
    cr.clip();
    cr.set_source_rgb(hdr_bg.0, hdr_bg.1, hdr_bg.2);
    cr.rectangle(0.0, col_hh, row_hw, height);
    cr.fill().unwrap();
    // Hidden rows (#113 filtering) collapse to zero height; visible_rows
    // walks the rows once to place each one that shows.
    for &(r, ry) in vis_rows.iter().filter(|_| sheet.show_headings) {
        cr.save().unwrap();
        if r >= sheet.frozen_rows {
            cr.rectangle(0.0, top, row_hw, height - top);
            cr.clip();
        }
        cr.set_source_rgb(hdr_text.0, hdr_text.1, hdr_text.2);
        let label = (r + 1).to_string();
        let text_width = pango_text_width(cr, &label);
        draw_pango_text(cr, &label, row_hw - 6.0 - text_width, ry + sheet.row_height(r) / 2.0);
        cr.restore().unwrap();
    }
    cr.restore().unwrap();

    // Cells, in four panes: the scrolling one, then the frozen rows, the
    // frozen columns and their corner over it. Each pane draws only its own
    // cells, clipped to its own area, so a scrolled cell never shows
    // through a frozen one. Without frozen panes the last three are empty.
    let panes = [
        (false, false, (left, top, width - left, height - top)),
        (true, false, (left, col_hh, width - left, top - col_hh)),
        (false, true, (row_hw, top, left - row_hw, height - top)),
        (true, true, (row_hw, col_hh, left - row_hw, top - col_hh)),
    ];
    let span = |from: usize, n: usize, size: &dyn Fn(usize) -> f64| (from..from + n.max(1)).map(size).sum::<f64>();
    for (frozen_r, frozen_c, (px, py, pw, ph)) in panes {
    if pw <= 0.0 || ph <= 0.0 { continue; }
    let in_pane = |r: usize, c: usize| (r < sheet.frozen_rows) == frozen_r && (c < sheet.frozen_cols) == frozen_c;
    cr.save().unwrap();
    cr.rectangle(px, py, pw, ph);
    cr.clip();
    let mut bordered: Vec<(f64, f64, f64, f64, CellBorder)> = Vec::new();
    // Text spilling into empty neighbours is drawn after every cell of the
    // pane, or their backgrounds would paint over it.
    let mut spilled: Vec<(usize, usize, CellRect)> = Vec::new();
    for &(r, cy) in &vis_rows {
        if (r < sheet.frozen_rows) != frozen_r { continue; }
        let rh = sheet.row_height(r);
        for &(c, cx) in &vis_cols {
            if (c < sheet.frozen_cols) != frozen_c { continue; }
            let cw = sheet.col_width(c);
            let is_sel = show_selection && r == sheet.selected_row && c == sheet.selected_col;
            let (sr0, sc0, sr1, sc1) = sheet.selection_block();
            let in_range = show_selection && r >= sr0 && r <= sr1 && c >= sc0 && c <= sc1;
            let border = &sheet.borders[r][c];

            // Cell bg — selection wash wins; else a matching
            // conditional-formatting rule paints its fill.
            let cond_fill = sheet.cond_rules.iter().find_map(|rule| {
                if !rule.contains(r, c) {
                    return None;
                }
                let v: f64 = sheet.data[r][c].parse().ok()?;
                if rule.matches(v) { Some(rule.fill.clone()) } else { None }
            });
            if in_range {
                cr.set_source_rgb(range_wash.0, range_wash.1, range_wash.2);
            } else if let Some(hex) = cond_fill {
                let p = |i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(255) as f64 / 255.0;
                if hex.len() >= 6 {
                    cr.set_source_rgb(p(0), p(2), p(4));
                } else {
                    cr.set_source_rgb(cell_bg.0, cell_bg.1, cell_bg.2);
                }
            } else if let Some(fill) = sheet.styles[r][c].fill {
                let (fr, fg, fb) = fill.to_f64();
                cr.set_source_rgb(fr, fg, fb);
            } else {
                cr.set_source_rgb(cell_bg.0, cell_bg.1, cell_bg.2);
            }
            // On whole pixels: a row 66.95 pt tall leaves every row after
            // it on a half pixel, and two antialiased half-covered edges
            // let the dark canvas through as a grey seam between each pair
            // of filled cells (render-real `ewco-claim-form`).
            let (x0, y0) = (cx.round(), cy.round());
            cr.rectangle(x0, y0, (cx + cw).round() - x0, (cy + rh).round() - y0);
            cr.fill().unwrap();

            // A merged block draws as one cell: no gridlines inside it, and
            // its anchor's value across the whole block (second pass below).
            let merge = sheet.merge_covering(r, c);
            let (right_edge, bottom_edge) = match merge {
                Some((mr, mc, rs, cs)) => (c + 1 == mc + cs.max(1), r + 1 == mr + rs.max(1)),
                None => (true, true),
            };

            // Grid line: a crisp 1 px hairline on the cell's last pixel row
            // and column. Stroked half a pixel wide on the edge itself, it
            // smeared over two pixels and the next cell's fill covered one,
            // leaving a line about 4% grey that barely showed.
            if show_gridlines {
                cr.set_source_rgb(grid_line.0, grid_line.1, grid_line.2);
                cr.set_line_width(1.0);
                if right_edge {
                    cr.move_to(crisp(cx + cw, 1.0), cy.round());
                    cr.line_to(crisp(cx + cw, 1.0), (cy + rh).round());
                    cr.stroke().unwrap();
                }
                if bottom_edge {
                    cr.move_to(cx.round(), crisp(cy + rh, 1.0));
                    cr.line_to((cx + cw).round(), crisp(cy + rh, 1.0));
                    cr.stroke().unwrap();
                }
            }

            // Cell borders are drawn after every cell's background: a 2 or
            // 3 px edge reaches into the neighbouring cell, whose fill
            // would otherwise paint over it.
            if !border.is_none() {
                bordered.push((cx, cy, cw, rh, block_edges(border, merge, r, c)));
            }

            // Active cell border (a merged block's is the selection outline)
            if is_sel && sheet.merge_covering(r, c).is_none() {
                cr.set_source_rgb(accent.0, accent.1, accent.2);
                cr.set_line_width(2.0);
                cr.rectangle(cx, cy, cw, rh);
                cr.stroke().unwrap();
            }

            // Text — through the cell's number format and a bounded Pango
            // layout.  Clipping/ellipsizing keeps long values inside their
            // cell while still allowing readable text when a column grows.
            if merge.is_none() {
                // Left-aligned text runs on over the empty cells after it
                // (Calc and Excel do; it used to be cut to "Amou…" in a
                // column a header just overflowed — render lab
                // tables/edited-journey). Only within this pane.
                let pos = vis_cols.iter().position(|&(vc, _)| vc == c).unwrap_or(0);
                let after: Vec<usize> = vis_cols[pos + 1..].iter().map(|&(vc, _)| vc)
                    .take_while(|&vc| (vc < sheet.frozen_cols) == frozen_c).collect();
                // In sheet columns: hidden ones are not in `after`, but the
                // text runs on past them.
                let n = sheet.overflow_span(r, c, after.last().map_or(0, |&last| last - c));
                // overflow_span counts sheet columns; hidden ones are not in
                // vis_cols and add no width.
                let extra: f64 = (c + 1..=c + n).filter(|&k| !sheet.is_col_hidden(k)).map(|k| sheet.col_width(k)).sum();
                if extra > 0.0 {
                    spilled.push((r, c, (cx, cy, cw + extra, rh)));
                } else {
                    draw_cell_text(cr, sheet, r, c, (cx, cy, cw, rh), cell_text);
                }
            }
            if sheet.notes[r][c].is_some() {
                crate::notes::draw_marker(cr, cx, cy, cw);
            }
            if is_sel && crate::validation_list::shows_arrow(sheet, r, c) {
                crate::validation_list::draw_arrow(cr, (cx, cy, cw, rh), is_dark);
            }
        }
    }
    for &(r, c, rect) in &spilled {
        draw_cell_text(cr, sheet, r, c, rect, cell_text);
    }
    for (x, y, w, h, border) in &bordered {
        draw_border_edges(cr, *x, *y, *w, *h, border, is_dark);
    }
    // Merged blocks: the anchor's value across the whole block, drawn after
    // every cell so the covered cells' backgrounds can't paint over it.
    for &(mr, mc, rs, cs) in sheet.merges.iter().filter(|m| in_pane(m.0, m.1)) {
        let x = tables_core::sheet::col_x(mc, scroll_x, sheet);
        let y = tables_core::sheet::row_y(mr, scroll_y, sheet);
        let w = span(mc, cs, &|c| if sheet.is_col_hidden(c) { 0.0 } else { sheet.col_width(c) });
        let h = span(mr, rs, &|r| if sheet.is_row_hidden(r) { 0.0 } else { sheet.row_height(r) });
        if x > width || y > height || x + w < row_hw || y + h < col_hh {
            continue;
        }
        draw_cell_text(cr, sheet, mr, mc, (x, y, w, h), cell_text);
    }
    // Pictures float above the cells at their anchor (offset into it),
    // under the charts, scaled to the size the file gives them.
    for picture in sheet.pictures.iter().filter(|p| in_pane(p.anchor.0, p.anchor.1)) {
        let x = tables_core::sheet::col_x(picture.anchor.1, scroll_x, sheet) + picture.offset_px.0;
        let y = tables_core::sheet::row_y(picture.anchor.0, scroll_y, sheet) + picture.offset_px.1;
        let (w, h) = (picture.width_px, picture.height_px);
        if x > width || y > height || x + w < row_hw || y + h < col_hh {
            continue;
        }
        let Some(surface) = picture_surface(&picture.data) else {
            continue;
        };
        let (iw, ih) = (surface.width() as f64, surface.height() as f64);
        if iw < 1.0 || ih < 1.0 {
            continue;
        }
        cr.save().unwrap();
        cr.translate(x, y);
        cr.scale(w / iw, h / ih);
        cr.set_source_surface(&surface, 0.0, 0.0).unwrap();
        cr.source().set_filter(gtk4::cairo::Filter::Good);
        cr.paint().unwrap();
        cr.restore().unwrap();
    }
    // Text boxes float above the cells and pictures, as Calc draws a
    // drawing-layer shape: the box's fill, then its paragraphs wrapped
    // inside its insets, clipped to the box (the air-safety form's yellow
    // notice, #1338).
    for text_box in sheet.text_boxes.iter().filter(|b| in_pane(b.anchor.0, b.anchor.1)) {
        let x = tables_core::sheet::col_x(text_box.anchor.1, scroll_x, sheet) + text_box.offset_px.0;
        let y = tables_core::sheet::row_y(text_box.anchor.0, scroll_y, sheet) + text_box.offset_px.1;
        let (w, h) = (text_box.width_px, text_box.height_px);
        if w < 1.0 || h < 1.0 || x > width || y > height || x + w < row_hw || y + h < col_hh {
            continue;
        }
        draw_text_box(cr, sheet, text_box, (x, y, w, h), cell_text);
    }
    // Charts float above the cells at their anchor. They were read from
    // xlsx and saved back, but only ever drawn in the chart dialog's preview
    // (render lab `tables/chart`).
    for chart in sheet.charts.iter().filter(|ch| in_pane(ch.anchor.0, ch.anchor.1)) {
        let x = tables_core::sheet::col_x(chart.anchor.1, scroll_x, sheet);
        let y = tables_core::sheet::row_y(chart.anchor.0, scroll_y, sheet);
        let (w, h) = (chart.width_px.round() as i32, chart.height_px.round() as i32);
        if w < 1 || h < 1 || x > width || y > height || x + chart.width_px < row_hw || y + chart.height_px < col_hh {
            continue;
        }
        // Every series, as the file names them: a chart of two series used to
        // draw its first alone.
        let (categories, plotted) = chart.plot(sheet);
        let series: Vec<crate::charts::Series> = plotted.iter().map(|(name, values)| crate::charts::Series { name: Some(name), values }).collect();
        use tables_core::sheet::LegendPosition;
        let decor = crate::charts::Decor {
            title: &chart.title,
            x_title: chart.x_axis_title.as_deref(),
            y_title: chart.y_axis_title.as_deref(),
            legend: match chart.legend_position {
                LegendPosition::None => crate::charts::LegendPos::None,
                LegendPosition::Top => crate::charts::LegendPos::Top,
                LegendPosition::Bottom => crate::charts::LegendPos::Bottom,
                LegendPosition::Left => crate::charts::LegendPos::Left,
                LegendPosition::Right => crate::charts::LegendPos::Right,
            },
        };
        let surface = crate::charts::render_chart_decorated(&categories, &series, chart.kind, w, h, &decor);
        cr.set_source_surface(&surface, x.round(), y.round()).unwrap();
        cr.paint().unwrap();
        cr.set_source_rgb(grid_line.0, grid_line.1, grid_line.2);
        cr.set_line_width(1.0);
        cr.rectangle(x.round() + 0.5, y.round() + 0.5, w as f64 - 1.0, h as f64 - 1.0);
        cr.stroke().unwrap();
    }
    cr.restore().unwrap();
    }

    // The freeze lines: where the frozen panes end, through the headers,
    // as Calc draws them, so it's clear what stays put.
    cr.set_source_rgb(hdr_text.0, hdr_text.1, hdr_text.2);
    cr.set_line_width(1.0);
    if sheet.frozen_cols > 0 {
        cr.move_to(crisp(left, 1.0), 0.0);
        cr.line_to(crisp(left, 1.0), height);
        cr.stroke().unwrap();
    }
    if sheet.frozen_rows > 0 {
        cr.move_to(0.0, crisp(top, 1.0));
        cr.line_to(width, crisp(top, 1.0));
        cr.stroke().unwrap();
    }

    // Selection range outline (2px accent around the whole rectangle).
    let (sr0, sc0, sr1, sc1) = sheet.selection_block();
    let px_x = |col: usize| -> f64 { tables_core::sheet::col_x(col, scroll_x, sheet) };
    let right_of = |col: usize| -> f64 { px_x(col) + sheet.col_width(col) };
    let x0 = px_x(sc0);
    let x1 = right_of(sc1);
    let y0 = tables_core::sheet::row_y(sr0, scroll_y, sheet);
    let y1 = tables_core::sheet::row_y(sr1, scroll_y, sheet) + sheet.row_height(sr1);
    cr.save().unwrap();
    cr.rectangle(row_hw, col_hh, width - row_hw, height - col_hh);
    cr.clip();
    if show_selection {
        cr.set_source_rgb(accent.0, accent.1, accent.2);
        cr.set_line_width(2.0);
        cr.rectangle(x0, y0, x1 - x0, y1 - y0);
        cr.stroke().unwrap();

        // Fill handle (#113): a small solid square at the selection's
        // bottom-right corner, same shared geometry hit_fill_handle() tests
        // presses against — see tables_core::sheet::fill_handle_center.
        cr.rectangle(
            x1 - tables_core::sheet::FILL_HANDLE_HALF,
            y1 - tables_core::sheet::FILL_HANDLE_HALF,
            tables_core::sheet::FILL_HANDLE_HALF * 2.0,
            tables_core::sheet::FILL_HANDLE_HALF * 2.0,
        );
        cr.fill().unwrap();
    }

    // Print area (#113): a dashed border around the range PDF export
    // will use, same convention as Excel/Sheets — print_area only ever
    // affected the export bounds before this, with no on-screen way to
    // see what was set. Editing chrome like the selection: a print never
    // shows its own print-area border, so the render lab leaves it out.
    if let Some((pr0, pc0, pr1, pc1)) = sheet.print_area.filter(|_| show_selection) {
        let px0 = px_x(pc0);
        let px1 = right_of(pc1);
        let py0 = tables_core::sheet::row_y(pr0, scroll_y, sheet);
        let py1 = tables_core::sheet::row_y(pr1, scroll_y, sheet) + sheet.row_height(pr1);
        cr.set_source_rgb(hdr_text.0, hdr_text.1, hdr_text.2);
        cr.set_line_width(1.5);
        cr.set_dash(&[4.0, 3.0], 0.0);
        cr.rectangle(px0, py0, px1 - px0, py1 - py0);
        cr.stroke().unwrap();
        cr.set_dash(&[], 0.0);
    }

    // Formula reference highlighting (#113): outline each cell/range the
    // formula being edited refers to, cycling through a fixed palette in
    // order of appearance — same convention as Excel/Sheets.
    for (i, &(fr0, fc0, fr1, fc1)) in formula_refs.iter().enumerate() {
        // The same colour as the reference's token in the formula bar.
        let (r, g, b) = tables_core::formula_edit::REF_COLORS[i % tables_core::formula_edit::REF_COLORS.len()];
        let color = (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
        let fx0 = px_x(fc0);
        let fx1 = right_of(fc1);
        let fy0 = tables_core::sheet::row_y(fr0, scroll_y, sheet);
        let fy1 = tables_core::sheet::row_y(fr1, scroll_y, sheet) + sheet.row_height(fr1);
        cr.set_source_rgb(color.0, color.1, color.2);
        cr.set_line_width(1.5);
        cr.rectangle(fx0, fy0, fx1 - fx0, fy1 - fy0);
        cr.stroke().unwrap();
    }

    cr.restore().unwrap();
}

/// The last row and column a print or the render-dump takes in: the used
/// range, and the empty columns its text overflows into, measured in the
/// font the cell is drawn in (`tables/hyperlink-overflow-unheaded`, #1620).
/// A cell the view at (`scroll_x`, `scroll_y`) has scrolled under a frozen
/// pane is not drawn, so it widens nothing.
pub fn printed_extent(sheet: &SheetModel, scroll_x: f64, scroll_y: f64) -> Option<(usize, usize)> {
    use tables_core::sheet::{col_x, row_y, scrolled_left, scrolled_top};
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1).ok()?;
    let cr = Context::new(&surface).ok()?;
    suite_common::use_ui_font_rendering(&cr);
    sheet.extent_with_overflow(|r, c| {
        let under_cols = c >= sheet.frozen_cols && col_x(c, scroll_x, sheet) + sheet.col_width(c) <= scrolled_left(sheet);
        let under_rows = r >= sheet.frozen_rows && row_y(r, scroll_y, sheet) + sheet.row_height(r) <= scrolled_top(sheet);
        if under_cols || under_rows {
            return 0.0;
        }
        let formatted = sheet.formats[r][c].format(sheet.cell(r, c));
        let layout = cell_layout(&cr, sheet, r, c, &formatted, sheet.col_width(c), None);
        layout.set_ellipsize(EllipsizeMode::None);
        layout.set_width(-1);
        let text_w = layout.size().0 as f64 / pango::SCALE as f64;
        CELL_PAD_LEFT + indent_px(&cr, sheet, sheet.styles[r][c].indent) + text_w
    })
}

/// Render the printed range to a PDF at `path`: one page sized to the export
/// rect in points at the sheet's print scale — the headless `--export-pdf` hook
/// (docs/TABLES-EXPORT-PARITY.md). The rect is the render-dump one (the far
/// edge of [`printed_extent`] clipped to the viewport `width`/`height`), drawn
/// through `draw_grid` with the restored scroll offsets and `show_gridlines =
/// false`, like the Calc reference (fixtures print without gridlines). A
/// fit-to-page sheet with no print area is not clipped: its scale holds the
/// whole range. An empty sheet is an error, mirroring Decks' "no slides to
/// export" rather than an empty PDF.
#[allow(clippy::too_many_arguments)]
pub fn render_sheet_pdf(
    state: &Rc<RefCell<crate::window::AppState>>,
    scroll_x: f64, scroll_y: f64, width: f64, height: f64,
    accent: (f64, f64, f64), path: &std::path::Path,
) -> Result<(), String> {
    let (w, h, scale) = {
        let st = state.borrow();
        let sheet = st.sheet();
        let Some((r, c)) = printed_extent(&sheet, scroll_x, scroll_y) else {
            return Err("no cells to export".to_string());
        };
        let far_w = tables_core::sheet::col_x(c, scroll_x, &sheet) + sheet.col_width(c);
        let far_h = tables_core::sheet::row_y(r, scroll_y, &sheet) + sheet.row_height(r);
        let range = sheet.print_area.unwrap_or((0, 0, r, c));
        let scale = tables_core::export::print_scale_of(&sheet, range);
        // A fitted page is scaled to hold the whole range, so it is not cut
        // at the window's edge.
        if sheet.page_setup.fit_to_pages.is_some() && sheet.print_area.is_none() {
            (far_w, far_h, scale)
        } else {
            (far_w.min(width), far_h.min(height), scale)
        }
    };
    if w <= 0.0 || h <= 0.0 {
        return Err("no cells to export".to_string());
    }
    // PDF points are 1/72in; the grid draws in 1/96in pixels. The sheet
    // prints at its page setup's scale, or the one its fit-to-page needs,
    // as Calc prints it (`tables/print-scale`: 46%).
    let pt = 72.0 / 96.0 * scale;
    let (page_w, page_h) = (w * pt, h * pt);
    let surface = cairo::PdfSurface::new(page_w, page_h, path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    // PDF 1.4 like Decks' export: no compressed object streams, so the
    // page tree is plain text a test can count.
    surface.restrict(cairo::PdfVersion::_1_4).map_err(|e| e.to_string())?;
    let cr = Context::new(&surface).map_err(|e| e.to_string())?;
    cr.save().map_err(|e| e.to_string())?;
    cr.scale(pt, pt);
    draw_grid(&cr, state, w, h, scroll_x, scroll_y, false, &[], accent);
    cr.restore().map_err(|e| e.to_string())?;
    cr.show_page().map_err(|e| e.to_string())?;
    drop(cr);
    surface.finish();
    match surface.status() {
        Ok(()) => Ok(()),
        Err(e) => Err(format!("cannot write {}: {e}", path.display())),
    }
}

/// One printed page of the sheet (`tables_core::paginate::pages`) as a PNG,
/// drawn through the grid path at the sheet's print scale, headings
/// included: the render lab's Tier A image for page `tile` (#1619).
pub fn render_page_png(
    state: &Rc<RefCell<crate::window::AppState>>,
    tile: tables_core::paginate::PageTile,
    accent: (f64, f64, f64), path: &std::path::Path,
) -> Result<(), String> {
    // `titles`: where the print title rows this page repeats start and
    // their height (#2922), drawn between the column headings and the
    // page's own rows.
    let (w, body_h, scroll_x, scroll_y, titles, scale) = {
        let st = state.borrow();
        let sheet = st.sheet();
        let (cols, rows) = (sheet.col_prefix(), sheet.row_prefix());
        let at = |p: &[f64], i: usize| p[i.min(p.len() - 1)];
        let (x0, x1) = (at(&cols, tile.col_start), at(&cols, tile.col_end + 1));
        let (y0, y1) = (at(&rows, tile.row_start), at(&rows, tile.row_end + 1));
        let titles = tables_core::paginate::title_rows(&sheet, tile.row_start)
            .map(|(t0, t1)| (at(&rows, t0), at(&rows, t1 + 1) - at(&rows, t0)))
            .filter(|&(_, th)| th > 0.0);
        (tables_core::sheet::row_header_width(&sheet) + (x1 - x0), y1 - y0, x0, y0, titles, tables_core::export::print_scale(&sheet))
    };
    // A printed page has no frozen panes: draw_grid would otherwise put
    // the frozen rows and columns at the top and left of every page.
    // Unfrozen while the page draws, then put back.
    let frozen = {
        let st = state.borrow();
        let mut sheet = st.sheet_mut();
        (std::mem::take(&mut sheet.frozen_rows), std::mem::take(&mut sheet.frozen_cols))
    };
    let drawn = draw_page_png(state, accent, path, PageDraw { w, body_h, scroll_x, scroll_y, titles, scale });
    {
        let st = state.borrow();
        let mut sheet = st.sheet_mut();
        (sheet.frozen_rows, sheet.frozen_cols) = frozen;
    }
    drawn
}

/// One page as [`render_page_png`] measured it, in grid pixels.
struct PageDraw {
    /// The page's width, row headings included.
    w: f64,
    /// The height of the page's own rows.
    body_h: f64,
    scroll_x: f64,
    scroll_y: f64,
    /// The repeated print title rows: where they start and their height.
    titles: Option<(f64, f64)>,
    scale: f64,
}

/// The drawing half of [`render_page_png`].
fn draw_page_png(
    state: &Rc<RefCell<crate::window::AppState>>,
    accent: (f64, f64, f64),
    path: &std::path::Path,
    page: PageDraw,
) -> Result<(), String> {
    let PageDraw { w, body_h, scroll_x, scroll_y, titles, scale } = page;
    let title_h = titles.map_or(0.0, |(_, th)| th);
    let col_hh = tables_core::sheet::col_header_height(&state.borrow().sheet());
    let h = col_hh + title_h + body_h;
    let (iw, ih) = ((w * scale).ceil() as i32, (h * scale).ceil() as i32);
    if iw <= 0 || ih <= 0 {
        return Err("empty page".to_string());
    }
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, iw, ih).map_err(|e| e.to_string())?;
    let cr = Context::new(&surface).map_err(|e| e.to_string())?;
    cr.scale(scale, scale);
    match titles {
        None => draw_grid(&cr, state, w, h, scroll_x, scroll_y, false, &[], accent),
        Some((title_y, title_h)) => {
            // The headings and the title rows, then the page's own rows
            // below them, each clipped to its band so neither draws its
            // edge into the other.
            cr.save().map_err(|e| e.to_string())?;
            cr.rectangle(0.0, 0.0, w, col_hh + title_h);
            cr.clip();
            draw_grid(&cr, state, w, col_hh + title_h, scroll_x, title_y, false, &[], accent);
            cr.restore().map_err(|e| e.to_string())?;
            cr.save().map_err(|e| e.to_string())?;
            cr.rectangle(0.0, col_hh + title_h, w, body_h);
            cr.clip();
            cr.translate(0.0, title_h);
            draw_grid(&cr, state, w, col_hh + body_h, scroll_x, scroll_y, false, &[], accent);
            cr.restore().map_err(|e| e.to_string())?;
        }
    }
    drop(cr);
    let mut file = std::fs::File::create(path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    surface.write_to_png(&mut file).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    /// The app scrolls to the saved view (avian-influenza is saved at row
    /// 1058). The render lab's dump starts where Calc's page 1 does: at the
    /// print area (the frozen fixture's E20), or at the top without one.
    #[test]
    fn the_dump_starts_where_the_printed_page_does() {
        let area = Some((19, 4, 38, 8));
        assert_eq!(super::view_to_restore(Some((1057, 0)), false, None), Some((1057, 0)));
        assert_eq!(super::view_to_restore(Some((1057, 0)), true, None), None);
        assert_eq!(super::view_to_restore(Some((19, 4)), true, area), Some((19, 4)));
        assert_eq!(super::view_to_restore(Some((1, 1)), true, area), Some((19, 4)));
        assert_eq!(super::view_to_restore(None, true, area), None);
        assert_eq!(super::view_to_restore(None, false, None), None);
    }

    /// The grid measures a font's "0" as LibreOffice does, unhinted, in
    /// twips, so it scales with the size exactly: whatever face the font
    /// system draws "Sans" in, its "0" at 22 pt is twice its "0" at 11 pt,
    /// and between a third and two thirds of an em (#1333). Where the
    /// metric-compatible faces are installed, as in the render lab, their
    /// outline advances: Carlito's 1038/2048 em is 111.5 twips at 11 pt,
    /// Liberation Sans's 1139/2048 is 133.5 at 12 pt.
    #[test]
    fn a_digit_is_measured_in_twips() {
        use pango::prelude::{FontFamilyExt, FontMapExt};
        let sans = super::digit_twips("Sans", 11.0).unwrap();
        let double = super::digit_twips("Sans", 22.0).unwrap();
        assert!((double - 2.0 * sans).abs() < 0.2, "{sans} {double}");
        assert!(sans > 220.0 / 3.0 && sans < 440.0 / 3.0, "{sans}");
        let installed: Vec<String> = pangocairo::FontMap::default().list_families().iter().map(|f| f.name().to_string()).collect();
        for (family, size, twips) in [("Carlito", 11.0, 111.5), ("Liberation Sans", 12.0, 133.5)] {
            if installed.iter().any(|name| name == family) {
                let measured = super::digit_twips(family, size).unwrap();
                assert!((measured - twips).abs() < 0.2, "{family}: {measured}");
            }
        }
        assert_eq!(super::digit_twips("Sans", 0.0), None);
        assert_eq!(super::digit_twips("Sans", f64::NAN), None);
    }

    /// A run with a font of its own but no colour is in the automatic
    /// colour, not left to the cell's (#1337); a run with no font of its own
    /// gets no attributes, and one with a colour keeps it.
    #[test]
    fn a_run_without_a_colour_of_its_own_is_in_the_automatic_colour() {
        use tables_core::sheet::{RunFont, TextRun};
        let runs = [
            TextRun { text: "black ".into(), font: Some(RunFont { size: Some(16.0), ..RunFont::default() }) },
            TextRun { text: "cell ".into(), font: None },
            TextRun { text: "red".into(), font: Some(RunFont { color: tables_core::style::Rgb::from_hex("FF0000"), ..RunFont::default() }) },
        ];
        let attrs = pango::AttrList::new();
        run_attributes(&attrs, &runs, &pango::FontDescription::from_string("Sans 10"), Some((0.0, 0.0, 0.0)));
        let colours: Vec<(u32, u32, u16)> = attrs
            .attributes()
            .into_iter()
            .filter_map(|a| a.downcast_ref::<pango::AttrColor>().map(|c| (a.start_index(), a.end_index(), c.color().red())))
            .collect();
        assert_eq!(colours, [(0, 6, 0), (11, 14, 65535)]);
    }

    /// #3120: an indent level is three spaces of the workbook's default
    /// font, whatever the cell's own size, as LibreOffice draws it. Two
    /// levels of 10 pt Liberation Sans are 22 px; a fixed 21 px each drew
    /// the July 2026 fiscal-risks contents list 42 px in.
    #[test]
    fn an_indent_level_is_three_spaces_of_the_default_font() {
        fn ink_left(indent: u8) -> usize {
            let mut sheet = SheetModel::new("S", 1, 1, 0);
            sheet.default_font_family = "Liberation Sans".into();
            sheet.default_font_size = 10.0;
            sheet.data[0][0] = "Hxx".into();
            sheet.styles[0][0].indent = indent;
            sheet.styles[0][0].font_size = Some(16.0);
            let mut surface = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 200, 40).unwrap();
            let cr = Context::new(&surface).unwrap();
            draw_cell_text(&cr, &sheet, 0, 0, (0.0, 0.0, 200.0, 40.0), (0.0, 0.0, 0.0));
            drop(cr);
            let stride = surface.stride() as usize;
            let data = surface.data().unwrap();
            (0..200).find(|x| (0..40).any(|y| data[y * stride + x * 4 + 3] > 64)).expect("the text is drawn")
        }
        let shift = ink_left(2) - ink_left(0);
        assert!((21..=24).contains(&shift), "two levels moved the text {shift} px");
    }

    /// An xlsx row refitted on open, as Calc does (#3232): one line of the
    /// largest font any cell is styled in, an empty cell's included, in
    /// whole pixels, never under the default it starts at.
    #[test]
    fn a_refit_row_takes_its_largest_styled_font() {
        let mut sheet = SheetModel::new("S", 2, 2, 0);
        sheet.default_font_size = 11.0;
        sheet.data[0][0] = "x".into();
        // An empty cell in Arial 12 sets the row: dpas's contents rows.
        sheet.styles[0][1].font_size = Some(12.0);
        // An 8 pt row stays at the 19 px default: air-safety's form rows.
        sheet.styles[1][0].font_size = Some(8.0);
        for r in 0..2 {
            sheet.row_heights[r] = 19.0;
            sheet.refit_rows.insert(r);
        }
        fit_rows_to_content(&mut sheet);
        assert_eq!(sheet.row_heights[0], 20.0, "15.0 pt, Calc's height for Arial 12");
        assert_eq!(sheet.row_heights[1], 19.0);
        assert!(sheet.refit_rows.is_empty(), "fitted once");
    }

    /// A one-cell sheet whose row is refitted on open: wrapped text in
    /// `family` 11 pt, in a column `col_w` wide, the row stored at 19 px.
    fn refit_sheet(text: &str, family: &str, col_w: f64) -> SheetModel {
        let mut sheet = SheetModel::new("S", 1, 1, 0);
        sheet.set_col_width(0, col_w);
        sheet.default_font_size = 11.0;
        sheet.data[0][0] = text.into();
        sheet.styles[0][0].font_family = Some(family.into());
        sheet.styles[0][0].font_size = Some(11.0);
        sheet.styles[0][0].wrap = true;
        sheet.row_heights[0] = 19.0;
        sheet.refit_rows.insert(0);
        sheet
    }

    fn measuring_context() -> Context {
        let surface = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 1, 1).unwrap();
        let cr = Context::new(&surface).unwrap();
        suite_common::use_ui_font_rendering(&cr);
        cr
    }

    /// The row height Calc gives `lines` Pango-broken wrapped lines of the face
    /// the cell resolves to: padded by `WRAP_ROW_PAD` only under 12 pt when
    /// that face's line is shorter than Calc's.
    fn expected_refit_px(sheet: &SheetModel, text: &str, lines: i32) -> f64 {
        let layout = super::cell_layout(&measuring_context(), sheet, 0, 0, text, sheet.col_width(0), None);
        let face = super::face_line_px(&layout).expect("face metrics");
        let (_, size_pt, dpi) = super::layout_line_metrics(&layout).expect("line metrics");
        super::padded_wrapped_need(lines, face, size_pt, dpi).max(19.0).round()
    }

    /// The pad a refit wrapped row gets, which no installed font is needed to
    /// check: 11 pt pads only when `line_matches_calc` is false (`fruit-and-vegetable`
    /// row 24), while 12 pt stays unpadded (`menb` rows 3-5 at 2 lines,
    /// `schedule-of-musts` row 11 at 3 lines) even when `line_matches_calc` is false.
    #[test]
    fn a_refit_wrapped_need_is_padded_only_for_a_short_face() {
        assert_eq!(super::padded_wrapped_need(2, 18.0, 11.0, 96.0), 36.0);
        assert_eq!(super::padded_wrapped_need(2, 17.0, 11.0, 96.0), 37.0);
        assert_eq!(super::padded_wrapped_need(3, 17.0, 11.0, 96.0), 54.0);
        // Regressed 12 pt Arial cases (Liberation Sans 12 face_line_px = 18.3984375 px):
        assert_eq!(super::padded_wrapped_need(2, 18.3984375, 12.0, 96.0).round(), 37.0);
        assert_eq!(super::padded_wrapped_need(3, 18.3984375, 12.0, 96.0).round(), 55.0);
    }

    /// An xlsx refit row (`ht` without `customHeight`) holding a paragraph
    /// with a line break is as tall as Calc's wrapped rows, padded like them
    /// (fit_rows_to_content's grown rows) instead of 3-4 px short.
    #[test]
    fn a_refit_row_with_a_line_break_gets_the_wrapped_row_height() {
        let text = "first line\nsecond line";
        for family in ["Liberation Sans", "DejaVu Sans", "Carlito"] {
            let mut sheet = refit_sheet(text, family, 200.0);
            let expected = expected_refit_px(&sheet, text, 2);
            fit_rows_to_content(&mut sheet);
            assert_eq!(sheet.row_heights[0], expected, "{family}");
            assert!(sheet.refit_rows.is_empty(), "fitted once");
        }
    }

    /// A refit row holding one paragraph that Pango fits on one line in a
    /// column Calc's whole-pixel font measure overfills, so Calc wraps it to
    /// two: unpadded (`wrapped_row_need(2, face)`), matching
    /// `fit_rows_to_content`'s Calc-second-line branch.
    #[test]
    fn a_refit_row_calc_wraps_to_a_second_line_gets_the_wrapped_row_height() {
        let text = "Quantity of fresh fruit and vegetables marketed";
        for family in ["Liberation Sans", "DejaVu Sans", "Carlito"] {
            let wide = refit_sheet(text, family, 10_000.0);
            let layout = super::cell_layout(&measuring_context(), &wide, 0, 0, text, 10_000.0, None);
            // The widest the column can be and still have Pango fit one line.
            let col_w = layout.pixel_size().0 as f64 + super::CELL_PAD_LEFT + super::CELL_PAD_RIGHT;
            let mut sheet = refit_sheet(text, family, col_w);
            assert_eq!(sheet.col_width(0), col_w, "{family}: the column is not clamped");
            let layout = super::cell_layout(&measuring_context(), &sheet, 0, 0, text, col_w, None);
            assert_eq!(layout.line_count(), 1, "{family}: Pango fits one line");
            assert!(super::calc_fit_needs_second_line(&layout, col_w), "{family}: Calc wraps it");
            let face = super::face_line_px(&layout).expect("face metrics");
            let expected = super::wrapped_row_need(2, face).max(19.0).round();
            fit_rows_to_content(&mut sheet);
            assert_eq!(sheet.row_heights[0], expected, "{family}");
        }
    }

    /// Regression pins from run 52468270468 (`menb` rows 3-5, 2-line Arial 12;
    /// `schedule-of-musts` row 11, 3-line Arial 12): at 12 pt, Calc's wrapped
    /// line pitch stays at 17 px/line so `face_line_px` (18.4 px) already clears
    /// it without `WRAP_ROW_PAD` (37 px and 55 px, not 40 px and 58 px).
    #[test]
    fn a_12pt_refit_row_keeps_its_unpadded_wrapped_height() {
        for (lines, text) in [
            (2, "line one\nline two"),
            (3, "line one\nline two\nline three"),
        ] {
            let mut sheet = refit_sheet(text, "Arial", 200.0);
            sheet.default_font_size = 12.0;
            sheet.styles[0][0].font_size = Some(12.0);
            let layout = super::cell_layout(&measuring_context(), &sheet, 0, 0, text, 200.0, None);
            let face = super::face_line_px(&layout).expect("face metrics");
            let expected = super::wrapped_row_need(lines, face).max(19.0).round();
            fit_rows_to_content(&mut sheet);
            assert_eq!(sheet.row_heights[0], expected, "Arial 12 {lines} lines");
        }
    }

    /// An optimal-height row is fitted once, on open: a height set by hand
    /// afterwards survives the next fit.
    #[test]
    fn an_optimal_row_is_fitted_once() {
        let mut sheet = SheetModel::new("S", 2, 1, 0);
        sheet.data[0][0] = "text".into();
        sheet.row_heights[0] = 48.0;
        sheet.fit_rows.insert(0);
        fit_rows_to_content(&mut sheet);
        assert!(sheet.row_heights[0] < 30.0, "fitted to its text: {}", sheet.row_heights[0]);
        assert!(sheet.fit_rows.is_empty(), "the request is met");
        sheet.row_heights[0] = 40.0;
        fit_rows_to_content(&mut sheet);
        assert_eq!(sheet.row_heights[0], 40.0, "a height set by hand stays");
    }

    /// #2724: an ods optimal-height row of one Arial 11 line (stored
    /// 14.25 pt = 19 px, as in bics-sectoral-consumption-estimates) fits to
    /// Calc's 18.4 px, not the 19 px stored (the line is not rounded up).
    #[test]
    fn an_optimal_one_line_row_pitch_matches_calc() {
        let mut sheet = SheetModel::new("S", 3, 1, 0);
        sheet.default_font_family = "Arial".into();
        sheet.default_font_size = 11.0;
        for r in 0..3 {
            sheet.data[r][0] = format!("Sector {r}");
            sheet.row_heights[r] = 19.0;
            sheet.fit_rows.insert(r);
        }
        fit_rows_to_content(&mut sheet);
        for r in 0..3 {
            // Calc's 18.4 px where the lab's fonts give a 16.9 px line; a
            // line a little shorter (other fonts) still stays under the
            // stored 19, which rounding the line up to 17 + 2 reached.
            let h = sheet.row_heights[r];
            assert!((17.5..18.7).contains(&h), "row {r}: {h}");
        }
    }

    /// #2922: Calc's ODS import refits only the first 201 optimal-height
    /// rows that store a height. The loader's `fit_unwrapped_rows` leaves the rest out of
    /// `fit_rows`, so the grid's fit on open (this function, through
    /// `attach_xlsx_sidecars`) keeps their stored height too, and the page
    /// model, which runs after it, sees what Calc prints.
    #[test]
    fn rows_past_calcs_ods_refit_limit_keep_their_stored_height_on_open() {
        let rows = tables_core::sheet::CALC_ODS_OPTIMAL_ROW_LIMIT + 60;
        let mut sheet = SheetModel::new("S", rows, 1, 0);
        sheet.default_font_family = "Arial".into();
        sheet.default_font_size = 11.0;
        for r in 0..rows {
            sheet.data[r][0] = format!("Row {r}");
            sheet.row_heights[r] = 21.0;
            sheet.fit_rows.insert(r);
        }
        sheet.fit_unwrapped_rows(|_| true);
        fit_rows_to_content(&mut sheet);
        for r in 0..tables_core::sheet::CALC_ODS_OPTIMAL_ROW_LIMIT {
            assert!(sheet.row_heights[r] < 19.0, "row {r} is fitted: {}", sheet.row_heights[r]);
        }
        for r in tables_core::sheet::CALC_ODS_OPTIMAL_ROW_LIMIT..rows {
            assert_eq!(sheet.row_heights[r], 21.0, "row {r} keeps its stored height");
        }
    }

    /// #2922: 15 pt, a common stored height, is also the built-in row
    /// height, which the grid reads as "no height of its own" and grows. A
    /// row that keeps its stored height, past Calc's refit limit or sized by
    /// the author, stays at it under a larger font or wrapped text.
    #[test]
    fn stored_rows_at_the_builtin_height_are_not_grown_on_open() {
        let limit = tables_core::sheet::CALC_ODS_OPTIMAL_ROW_LIMIT;
        let stored = tables_core::sheet::ROW_HEIGHT;
        // An author's height (not optimal), then two optimal rows past the limit.
        let rows = [3, limit + 1, limit + 2];
        let mut sheet = SheetModel::new("S", limit + 3, 1, 0);
        sheet.default_font_family = "Arial".into();
        sheet.default_font_size = 11.0;
        for r in rows {
            sheet.row_heights[r] = stored;
        }
        sheet.data[rows[0]][0] = "a long line of text that wraps in a narrow column".into();
        sheet.styles[rows[0]][0].wrap = true;
        sheet.data[rows[1]][0] = "Large".into();
        sheet.styles[rows[1]][0].font_size = Some(24.0);
        sheet.data[rows[2]][0] = sheet.data[rows[0]][0].clone();
        sheet.styles[rows[2]][0].wrap = true;
        sheet.fit_rows.extend([rows[1], rows[2]]);
        sheet.fit_unwrapped_rows(|r| rows.contains(&r));
        fit_rows_to_content(&mut sheet);
        for r in rows {
            assert_eq!(sheet.row_heights[r], stored, "row {r} keeps its stored height");
        }
        // Only on open: a later format change grows the row as before.
        fit_rows_to_content(&mut sheet);
        for r in rows {
            assert!(sheet.row_heights[r] > stored, "row {r}: {}", sheet.row_heights[r]);
        }
    }

    /// #3232: Calc fits a one-line optimal-height row by the font's size,
    /// whatever the face, and never under its 12.8 pt standard row. HMT's
    /// core tables put 9 pt Montserrat (drawn in Inter) in such rows and
    /// Calc prints them 17.07 px apart, where Inter's line and the pad came
    /// to about 16 px and a page held rows Calc's didn't.
    #[test]
    fn an_optimal_row_fits_calcs_height_for_its_size_not_the_face() {
        for (face, size, want) in [
            ("Inter", 9.0, 17.09),
            ("Arial", 8.0, 17.09),
            ("Inter", 11.0, 18.40),
            ("DejaVu Sans", 14.0, 23.13),
            ("Liberation Sans", 20.0, 32.62),
        ] {
            let mut sheet = SheetModel::new("S", 1, 1, 0);
            sheet.default_font_family = face.into();
            sheet.default_font_size = size;
            sheet.data[0][0] = "Core Treasury 321".into();
            sheet.row_heights[0] = 19.3;
            sheet.fit_rows.insert(0);
            fit_rows_to_content(&mut sheet);
            let h = sheet.row_heights[0];
            assert!((h - want).abs() <= 0.1, "{face} {size} pt: {h} px, Calc {want}");
        }
        assert!((calc_optimal_row_px(36.0) - 57.75).abs() <= 0.1);
    }

    /// One line of 12 pt text needs the 20 px Calc gives it, so a 20 px row
    /// keeps its height (avian-influenza's rows were 24); 14 pt still grows
    /// it, as the titles of the wide-unheaded fixtures do in Calc.
    #[test]
    fn a_larger_font_that_still_fits_the_row_does_not_grow_it() {
        assert!(one_line_fits_row(Some(12.0), 20.0));
        assert!(!one_line_fits_row(Some(14.0), 20.0));
        assert!(!one_line_fits_row(None, 20.0));
        let mut sheet = SheetModel::new("S", 1, 2, 0);
        sheet.data[0][0] = "Week 1 (2025)".into();
        sheet.styles[0][0].font_size = Some(12.0);
        sheet.data[0][1] = "Title".into();
        sheet.grow_rows.insert(0);
        fit_rows_to_content(&mut sheet);
        assert_eq!(sheet.row_heights[0], tables_core::sheet::ROW_HEIGHT);
        sheet.styles[0][1].font_size = Some(14.0);
        sheet.grow_rows.insert(0);
        fit_rows_to_content(&mut sheet);
        assert!(sheet.row_heights[0] > tables_core::sheet::ROW_HEIGHT + 1.0, "{}", sheet.row_heights[0]);
    }

    /// A sheet default at the built-in height (openpyxl's 15 pt) leaves a
    /// row growing as it always did: a 20 pt line makes it taller, though it
    /// is one line (the cell-fonts fixture went amber when it didn't).
    #[test]
    fn a_row_at_the_built_in_default_still_grows_to_a_larger_font() {
        let mut sheet = SheetModel::new("S", 1, 1, 0);
        sheet.data[0][0] = "Big".into();
        sheet.styles[0][0].font_size = Some(20.0);
        sheet.grow_rows.insert(0);
        fit_rows_to_content(&mut sheet);
        assert!(
            sheet.row_heights[0] > tables_core::sheet::ROW_HEIGHT + 1.0,
            "a 20 pt line grows the row: {}",
            sheet.row_heights[0]
        );
    }

    /// A row at the built-in default holding one line in a font no larger
    /// than the sheet's default (Arial 11 under a Calibri 11 default) keeps
    /// its height, as in Calc (tables/unheaded-bordered-musts, #1939); a
    /// wrapped cell that runs onto more lines still grows its row.
    #[test]
    fn a_row_at_the_built_in_default_keeps_one_default_size_line() {
        let mut sheet = SheetModel::new("S", 2, 1, 0);
        sheet.set_col_width(0, 60.0);
        sheet.default_font_size = 11.0;
        sheet.data[0][0] = "2.3".into();
        sheet.styles[0][0].font_family = Some("Arial".into());
        sheet.styles[0][0].font_size = Some(11.0);
        sheet.data[1][0] = "Ensure decisions about executive pay follow a robust evidence-based process".into();
        sheet.styles[1][0].font_size = Some(11.0);
        sheet.styles[1][0].wrap = true;
        sheet.grow_rows.extend([0, 1]);
        fit_rows_to_content(&mut sheet);
        assert_eq!(sheet.row_heights[0], tables_core::sheet::ROW_HEIGHT, "one 11 pt line");
        assert!(sheet.row_heights[1] > 40.0, "wrapped lines still grow: {}", sheet.row_heights[1]);
    }

    /// A grown row holding wrapped lines adds WRAP_ROW_PAD (3 px) to Pango's
    /// pixel height rather than GROW_ROW_PAD (6 px), keeping multi-row
    /// wrapped sheets aligned with Calc (#1939).
    #[test]
    fn a_wrapped_row_grows_with_wrap_pad() {
        let text = "first line\nsecond line";
        let mut sheet = SheetModel::new("S", 1, 1, 0);
        sheet.set_col_width(0, 200.0);
        sheet.data[0][0] = text.into();
        sheet.styles[0][0].font_family = Some("Arial".into());
        sheet.styles[0][0].font_size = Some(11.0);
        sheet.styles[0][0].wrap = true;
        sheet.grow_rows.insert(0);
        let surface = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 1, 1).unwrap();
        let cr = gtk4::cairo::Context::new(&surface).unwrap();
        suite_common::use_ui_font_rendering(&cr);
        let layout = super::cell_layout(&cr, &sheet, 0, 0, text, 200.0, None);
        let (_, size_pt, dpi) = super::layout_line_metrics(&layout).expect("line metrics");
        if super::face_line_px(&layout).is_some_and(|face| super::line_matches_calc(face, size_pt, dpi)) {
            // Such a face takes the unpadded path (`wrapped_row_need`).
            eprintln!("skipping: the face Arial resolves to matches Calc's line");
            return;
        }
        let lines = layout.pixel_size().1 as f64;
        fit_rows_to_content(&mut sheet);
        assert_eq!(sheet.row_heights[0], lines + super::WRAP_ROW_PAD);
    }

    /// A row at the sheet's own default height (xlsx `defaultRowHeight`, no
    /// `customHeight`) grows to fit its wrapped cell, as one at the
    /// built-in default does; a row the file sized itself keeps its height.
    #[test]
    fn a_row_at_the_sheets_default_grows_to_its_wrapped_text() {
        let mut sheet = SheetModel::new("S", 3, 1, 0);
        sheet.set_col_width(0, 60.0);
        for r in 0..3 {
            sheet.data[r][0] = "Ensure decisions about executive pay follow a robust evidence-based process".into();
            sheet.styles[r][0].wrap = true;
            sheet.row_heights[r] = 18.7;
        }
        // A wrapped cell that fits on one line leaves its row as it is.
        sheet.data[2][0] = "2.3".into();
        sheet.grow_rows.extend([0, 2]);
        fit_rows_to_content(&mut sheet);
        assert!(sheet.row_heights[0] > 40.0, "grown to its lines: {}", sheet.row_heights[0]);
        assert_eq!(sheet.row_heights[1], 18.7, "a height of its own stays");
        assert_eq!(sheet.row_heights[2], 18.7, "one line already sits in the row");
        assert!(sheet.grow_rows.is_empty(), "read once, on open");
    }

    /// A row at the sheet's own default (xlsx `defaultRowHeight` 14.5 pt,
    /// no `customHeight`) holding one line in a larger font grows to that
    /// line with Calc's small pad, not the wrapped row's: ukhsa-gpc's 12 pt
    /// Arial rows are 20 px in Calc (#2430). Default-size text leaves it.
    #[test]
    fn a_default_height_row_fits_one_larger_line_with_the_small_pad() {
        let mut sheet = SheetModel::new("S", 2, 1, 0);
        sheet.set_col_width(0, 300.0);
        sheet.data[0][0] = "05-08-2026".into();
        sheet.styles[0][0].font_family = Some("Liberation Sans".into());
        sheet.styles[0][0].font_size = Some(12.0);
        sheet.data[1][0] = "plain".into();
        sheet.default_font_size = 11.0;
        let default = 14.5 * 96.0 / 72.0;
        sheet.row_heights.fill(default);
        sheet.grow_rows.extend([0, 1]);
        fit_rows_to_content(&mut sheet);
        let h = sheet.row_heights[0];
        assert!(h > default && h < default + 3.0, "one 12 pt line, small pad: {h}");
        assert_eq!(sheet.row_heights[1], default, "default-size text fits already");
    }

    /// Calc sizes a wrapped heading's row from its text at a font rounded up
    /// to whole pixels, so one that draws on one line in a column still gets
    /// a two-line row (tables/wrap-wide-default-font, #1875).
    #[test]
    fn a_wrapped_line_that_fits_only_at_its_true_size_gets_a_two_line_row() {
        two_line_row_at_default(12.0 * 96.0 / 72.0 * 1.2);
    }

    /// The same at openpyxl's 15 pt default row, which is the built-in
    /// height: the fixture's real case, where the row must still be fit.
    #[test]
    fn the_two_line_row_fit_holds_at_the_built_in_row_height() {
        two_line_row_at_default(tables_core::sheet::ROW_HEIGHT);
    }

    fn two_line_row_at_default(default: f64) {
        let text = "Young adult programme coverage for participating regions up to the end of September";
        let make = |col: f64| {
            let mut sheet = SheetModel::new("S", 2, 1, 0);
            sheet.default_font_family = "Arial".into();
            sheet.default_font_size = 12.0;
            sheet.data[0][0] = text.into();
            sheet.styles[0][0].font_size = Some(16.0);
            sheet.styles[0][0].bold = true;
            sheet.styles[0][0].wrap = true;
            sheet.col_widths[0] = col; // past set_col_width's 500 px clamp
            sheet.row_heights.fill(default);
            sheet.grow_rows.extend([0, 1]);
            sheet
        };
        let surface = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 1, 1).unwrap();
        let cr = Context::new(&surface).unwrap();
        suite_common::use_ui_font_rendering(&cr);
        let probe = make(10000.0);
        let layout = cell_layout(&cr, &probe, 0, 0, text, 10000.0, None);
        let col = layout.pixel_size().0 as f64 + CELL_PAD_LEFT + CELL_PAD_RIGHT + 3.0;
        let mut tight = make(col);
        let mut roomy = make(10000.0);
        fit_rows_to_content(&mut tight);
        fit_rows_to_content(&mut roomy);
        assert!(
            tight.row_heights[0] > roomy.row_heights[0] * 1.5,
            "tight {} vs roomy {}",
            tight.row_heights[0],
            roomy.row_heights[0]
        );
    }

    /// A picture's size is read from its header, and a huge one is refused
    /// before it is decoded: a few bytes of PNG can declare 60000 x 60000.
    #[test]
    fn an_oversized_picture_is_refused_from_its_header() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&60_000u32.to_be_bytes());
        png.extend_from_slice(&60_000u32.to_be_bytes());
        png.extend_from_slice(&[8, 2, 0, 0, 0]);
        assert_eq!(super::picture_size(&png), Some((60_000, 60_000)));
        assert!(super::decode_picture(&png).is_none(), "refused unread");
        let gif = [b"GIF89a".as_slice(), &[10, 0, 20, 0]].concat();
        assert_eq!(super::picture_size(&gif), Some((10, 20)));
        let mut bmp = vec![0u8; 26];
        bmp[..2].copy_from_slice(b"BM");
        bmp[18..22].copy_from_slice(&30i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&(-40i32).to_le_bytes());
        assert_eq!(super::picture_size(&bmp), Some((30, 40)), "a top-down BMP's negative height");
        // SOI, an APP0 of length 4, then SOF0: precision, height 7, width 9.
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, 0xC0, 0, 11, 8, 0, 7, 0, 9];
        assert_eq!(super::picture_size(&jpeg), Some((9, 7)));
        assert_eq!(super::picture_size(b"not a picture"), None);
    }

    use super::*;
    use tables_core::style::VAlign;

    #[test]
    fn a_merged_block_keeps_only_its_outline() {
        let boxed = CellBorder::all(BorderStyle::Solid, (0.0, 0.0, 0.0));
        let block = Some((3, 1, 10, 4)); // B4:E13
        let inner = block_edges(&boxed, block, 6, 2);
        assert!(inner.is_none(), "a cell inside the block draws no edge");
        let corner = block_edges(&boxed, block, 3, 1);
        assert_eq!((corner.top, corner.left), (BorderStyle::Solid, BorderStyle::Solid));
        assert_eq!((corner.bottom, corner.right), (BorderStyle::None, BorderStyle::None));
        let far = block_edges(&boxed, block, 12, 4);
        assert_eq!((far.bottom, far.right), (BorderStyle::Solid, BorderStyle::Solid));
        assert_eq!(block_edges(&boxed, None, 6, 2), boxed, "an unmerged cell keeps all four");
    }

    /// Calibri 11's line box (17.9 px) in a 20 px row: bottom-aligned text
    /// starts just above the row, leaving its descent line 2 px clear of the
    /// bottom, rather than being clamped down to the row's top.
    #[test]
    fn bottom_aligned_text_keeps_its_bottom_margin_in_a_default_row() {
        let top = cell_text_top(VAlign::Bottom, 100.0, 20.0, 17.9);
        assert!((top - 100.1).abs() < 1e-9, "{top}");
        assert_eq!(cell_text_top(VAlign::Top, 100.0, 20.0, 17.9), 100.0 + CELL_PAD_V);
        assert!((cell_text_top(VAlign::Center, 100.0, 20.0, 18.0) - 101.0).abs() < 1e-9);
    }

    /// Column A's left border and row 1's top one are drawn on the cells'
    /// first pixels, inside the clip that keeps the headings clear, not on
    /// the headings' last pixels where the clip took them (#1334). A border
    /// anywhere else stays on the pixel before its edge, with the gridline.
    #[test]
    fn the_first_columns_and_rows_borders_are_drawn_inside_the_cells() {
        let all = CellBorder::all(BorderStyle::Solid, (0.0, 0.0, 0.0));
        let (w, h) = (100, 60);
        let surface = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::Rgb24, w, h).unwrap();
        {
            let cr = Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            cr.rectangle(ROW_HEADER_WIDTH, COL_HEADER_HEIGHT, w as f64, h as f64);
            cr.clip();
            draw_border_edges(&cr, ROW_HEADER_WIDTH, COL_HEADER_HEIGHT, 30.0, 20.0, &all, false);
            draw_border_edges(&cr, ROW_HEADER_WIDTH + 30.0, COL_HEADER_HEIGHT + 20.0, 20.0, 10.0, &all, false);
        }
        let stride = surface.stride() as usize;
        let data = surface.take_data().unwrap();
        let dark = |x: f64, y: f64| data[y as usize * stride + x as usize * 4] < 128;
        let (x0, y0) = (ROW_HEADER_WIDTH, COL_HEADER_HEIGHT);
        assert!(dark(x0, y0 + 10.0), "column A's left border");
        assert!(dark(x0 + 15.0, y0), "row 1's top border");
        assert!(dark(x0 + 29.0, y0 + 25.0), "an inner left border stays before its edge");
        assert!(!dark(x0 + 30.0, y0 + 25.0));
        assert!(dark(x0 + 40.0, y0 + 19.0), "an inner top border stays before its edge");
    }

    /// Text too wide for its cell is cut at the cell's edge, as Calc and
    /// Excel cut it, not ended with "…": the letters run on to the edge.
    #[test]
    fn text_too_wide_for_its_cell_is_cut_at_the_edge_not_ellipsized() {
        let mut sheet = SheetModel::new("S", 4, 4, 0);
        *sheet.cell_mut(0, 0) = "WWWWWWWWWWWW".into();
        let (w, h) = (60, 24);
        let surface = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::Rgb24, w, h).unwrap();
        {
            let cr = Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            draw_cell_text(&cr, &sheet, 0, 0, (0.0, 0.0, w as f64, h as f64), (0.0, 0.0, 0.0));
        }
        let stride = surface.stride() as usize;
        let data = surface.take_data().unwrap();
        let dark = |x: usize, y: usize| data[y * stride + x * 4] < 128;
        // The last columns inside the clip: a W's strokes reach well above
        // the baseline there, where an ellipsis would leave only dots.
        let inked_rows = (0..h as usize).filter(|&y| (w as usize - 6..w as usize - 2).any(|x| dark(x, y))).count();
        assert!(inked_rows >= 6, "the text stops short of the edge: {inked_rows} rows inked at the right");
    }

    /// A sheet picture's file decodes to its own pixel size, once: a second
    /// redraw gets the same surface back, and bytes that aren't an image
    /// give none rather than failing the draw.
    #[test]
    fn a_sheet_picture_decodes_once() {
        let img = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 7, 3).unwrap();
        let mut png = Vec::new();
        img.write_to_png(&mut png).unwrap();
        let data: std::sync::Arc<[u8]> = png.into();
        let first = picture_surface(&data).expect("a PNG decodes");
        assert_eq!((first.width(), first.height()), (7, 3));
        let again = picture_surface(&data).unwrap();
        assert_eq!(first.to_raw_none(), again.to_raw_none(), "decoded once");
        let junk: std::sync::Arc<[u8]> = b"not an image".to_vec().into();
        assert!(picture_surface(&junk).is_none());
    }

    #[test]
    fn wrapped_merged_cells_fit_to_the_merged_width() {
        suite_common::gtk_test::run(|| {
            let text = "word ".repeat(48);
            let mut narrow = SheetModel::new("S", 1, 2, 0);
            narrow.set_col_width(0, 80.0);
            *narrow.cell_mut(0, 0) = text.clone();
            narrow.styles[0][0].wrap = true;

            let mut merged = SheetModel::new("S", 1, 2, 0);
            merged.set_col_width(0, 80.0);
            merged.set_col_width(1, 80.0);
            *merged.cell_mut(0, 0) = text;
            merged.styles[0][0].wrap = true;
            merged.merges.push((0, 0, 1, 2));

            fit_rows_to_content(&mut narrow);
            fit_rows_to_content(&mut merged);
            assert!(
                merged.row_height(0) < narrow.row_height(0),
                "merged cell row should fit the combined width: merged={}, unmerged={}",
                merged.row_height(0),
                narrow.row_height(0),
            );
        });
    }

    /// tables/wrap-merged (#1553): where Pango's line height equals Calc's
    /// (Carlito), a wrapped merged cell's row is exactly its text's height,
    /// with no grown-row pad.
    #[test]
    fn line_matches_calc_thresholds() {
        assert!(line_matches_calc(18.0, 11.0, 96.0));
        assert!(!line_matches_calc(16.9, 11.0, 96.0));
    }

    #[test]
    fn line_matches_calc_ignores_an_unset_resolution() {
        // A dpi of -1 must not make the size negative (and so always false).
        assert!(line_matches_calc(18.0, 11.0, -1.0));
        assert!(line_matches_calc(18.0, 11.0, 0.0));
        assert!(!line_matches_calc(16.9, 11.0, -1.0));
    }

    #[test]
    fn a_trailing_line_break_in_an_unwrapped_cell_draws_nothing() {
        suite_common::gtk_test::run(|| {
            let surface = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 1, 1).unwrap();
            let cr = Context::new(&surface).unwrap();
            suite_common::use_ui_font_rendering(&cr);
            let mut sheet = SheetModel::new("S", 1, 1, 0);
            *sheet.cell_mut(0, 0) = "Tables 2a & 2b\n".into();
            let broken = cell_layout(&cr, &sheet, 0, 0, "Tables 2a & 2b\n", 400.0, None);
            let plain = cell_layout(&cr, &sheet, 0, 0, "Tables 2a & 2b", 400.0, None);
            assert_eq!(broken.text(), "Tables 2a & 2b");
            assert_eq!(broken.pixel_size(), plain.pixel_size(), "no ↵ glyph after the text");
            // A wrapped cell keeps its line break: it starts a second line.
            sheet.styles[0][0].wrap = true;
            let wrapped = cell_layout(&cr, &sheet, 0, 0, "Tables 2a & 2b\nmore", 400.0, None);
            assert_eq!(wrapped.line_count(), 2);
        });
    }

    #[test]
    fn wrapped_merged_row_has_no_pad_when_pango_line_matches_calc() {
        suite_common::gtk_test::run(|| {
            let mut sheet = SheetModel::new("S", 1, 2, 0);
            sheet.set_col_width(0, 80.0);
            sheet.set_col_width(1, 80.0);
            *sheet.cell_mut(0, 0) = "word ".repeat(48);
            sheet.styles[0][0].wrap = true;
            sheet.styles[0][0].font_family = Some("Carlito".into());
            sheet.styles[0][0].font_size = Some(11.0);
            sheet.merges.push((0, 0, 1, 2));

            let surface = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 1, 1).unwrap();
            let cr = Context::new(&surface).unwrap();
            suite_common::use_ui_font_rendering(&cr);
            let width = sheet.col_width(0) + sheet.col_width(1);
            let text = sheet.formats[0][0].format(sheet.cell(0, 0));
            let layout = cell_layout(&cr, &sheet, 0, 0, &text, width, None);
            let resolved = layout
                .context()
                .font_map()
                .zip(layout.font_description())
                .and_then(|(m, d)| gtk4::pango::prelude::FontMapExt::load_font(&m, &layout.context(), &d))
                .and_then(|f| gtk4::pango::prelude::FontExt::describe(&f).family().map(|f| f.to_string()));
            if !resolved.as_deref().is_some_and(|f| f.eq_ignore_ascii_case("Carlito")) || layout.line_count() <= 1 {
                eprintln!("skipping: Carlito does not resolve (got {resolved:?}) or the text doesn't wrap");
                return;
            }
            let face = face_line_px(&layout).expect("face metrics");
            let expected = wrapped_row_need(layout.line_count(), face);

            fit_rows_to_content(&mut sheet);
            assert!(
                (sheet.row_height(0) - expected).abs() <= 0.5,
                "row height {} should equal the layout height {} with no pad",
                sheet.row_height(0),
                expected,
            );
        });
    }

    #[test]
    fn wrapped_row_need_is_lines_times_the_face_line() {
        assert_eq!(wrapped_row_need(4, 18.0), 72.0);
        assert_eq!(wrapped_row_need(0, 18.0), 18.0);
        // Carlito 11 at 96 dpi: a 14.67 px font, an 18 px face line.
        assert!(line_matches_calc(18.0, 11.0, 96.0));
        // Liberation's 1.15 line keeps the pad.
        assert!(!line_matches_calc(16.9, 11.0, 96.0));
    }

    fn export_state() -> Rc<RefCell<crate::window::AppState>> {
        let controller = tables_core::controller::WorkbookController::new(
            tables_core::sheet::DEFAULT_ROWS,
            tables_core::sheet::DEFAULT_COLS,
        )
        .expect("controller");
        controller.state.clone()
    }

    /// The headless `--export-pdf` PDF is the rendered sheet: one PDF page
    /// sized to the used-range rect in points, with the sheet's text in it.
    /// `draw_grid` reads the theme through libadwaita, so this runs on the
    /// GTK test thread: under Xvfb in CI, a declared skip when display-less.
    #[test]
    fn the_pdf_export_is_one_page_sized_to_the_used_range() {
        suite_common::gtk_test::run(|| {
            let state = export_state();
            {
                let st = state.borrow();
                let mut sheet = st.sheet_mut();
                *sheet.cell_mut(0, 0) = "Hello export".into();
                *sheet.cell_mut(1, 2) = "42".into();
            }
            // The rect the export draws: used far edge clipped to the viewport.
            let (w, h) = {
                let st = state.borrow();
                let sheet = st.sheet();
                let (r, c) = sheet.used_extent().expect("two values");
                assert_eq!((r, c), (1, 2));
                let far_w = tables_core::sheet::col_x(c, 0.0, &sheet) + sheet.col_width(c);
                let far_h = tables_core::sheet::row_y(r, 0.0, &sheet) + sheet.row_height(r);
                (far_w.min(5000.0), far_h.min(5000.0))
            };
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().to_path_buf();
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("out.pdf");
            render_sheet_pdf(&state, 0.0, 0.0, 5000.0, 5000.0, (0.2, 0.4, 0.8), &path)
                .expect("export the used range");
            let bytes = std::fs::read(&path).unwrap();
            assert!(bytes.starts_with(b"%PDF"), "a real PDF");
            assert!(bytes.len() > 1000, "text and pages take space: {}", bytes.len());
            let text = String::from_utf8_lossy(&bytes);
            let page_objects = text.matches("/Type /Page").count() - text.matches("/Type /Pages").count();
            assert_eq!(page_objects, 1, "one PDF page for the sheet");
            // /MediaBox is the rect in points (pixels x 72/96); Cairo may
            // print fractional points, so parse rather than match text.
            let mb = text.find("/MediaBox").expect("a sized page");
            let box_text = text[mb..].split(']').next().expect("a closed MediaBox");
            let nums: Vec<f64> = box_text
                .split(|ch: char| !(ch.is_ascii_digit() || ch == '.'))
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse().ok())
                .collect();
            assert!(nums.len() >= 4, "a four-number MediaBox: {mb}");
            let (mw, mh) = (nums[nums.len() - 2], nums[nums.len() - 1]);
            assert!((mw - w * 72.0 / 96.0).abs() < 0.01, "page width {mw} for rect {w}");
            assert!((mh - h * 72.0 / 96.0).abs() < 0.01, "page height {mh} for rect {h}");
            // That the sheet's text lands on the page is checked by rasterising
            // the PDF (pdftoppm) and looking, not here: Cairo may subset fonts.
        });
    }

    /// The page's `/MediaBox` width and height in points.
    fn media_box(bytes: &[u8]) -> (f64, f64) {
        let text = String::from_utf8_lossy(bytes);
        let mb = text.find("/MediaBox").expect("a sized page");
        let nums: Vec<f64> = text[mb..]
            .split(']')
            .next()
            .expect("a closed MediaBox")
            .split(|ch: char| !(ch.is_ascii_digit() || ch == '.'))
            .filter_map(|s| s.parse().ok())
            .collect();
        (nums[nums.len() - 2], nums[nums.len() - 1])
    }

    /// Calc prints the columns a cell's text runs on over, so the export
    /// is as wide as that text, not cut at the last column holding a value
    /// (`tables/hyperlink-overflow-unheaded`, #1620).
    #[test]
    fn the_pdf_export_takes_in_text_that_overflows_the_used_range() {
        suite_common::gtk_test::run(|| {
            let state = export_state();
            *state.borrow().sheet_mut().cell_mut(0, 0) = "overflowing text ".repeat(20);
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("out.pdf");
            render_sheet_pdf(&state, 0.0, 0.0, 5000.0, 5000.0, (0.2, 0.4, 0.8), &path).expect("export");
            let (page_w, _) = media_box(&std::fs::read(&path).unwrap());
            let st = state.borrow();
            let sheet = st.sheet();
            let one_column = tables_core::sheet::col_x(0, 0.0, &sheet) + sheet.col_width(0);
            // 340 characters are far wider than five default columns in any face.
            let five = one_column + 4.0 * sheet.col_width(0);
            assert!(page_w > five * 72.0 / 96.0, "page width {page_w} stops short of the text");
        });
    }

    /// The export of a sheet holding `text` in one cell, after `set` has
    /// changed it: the page's size in points.
    fn export_size(cell: (usize, usize), text: &str, scroll_x: f64, width: f64, set: impl FnOnce(&mut SheetModel)) -> (f64, f64) {
        let state = export_state();
        {
            let st = state.borrow();
            let mut sheet = st.sheet_mut();
            *sheet.cell_mut(cell.0, cell.1) = text.into();
            set(&mut sheet);
        }
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("out.pdf");
        render_sheet_pdf(&state, scroll_x, 0.0, width, 5000.0, (0.2, 0.4, 0.8), &path).expect("export");
        media_box(&std::fs::read(&path).unwrap())
    }

    /// The points `cols` default columns and the row headings take.
    fn columns_pt(cols: usize) -> f64 {
        (ROW_HEADER_WIDTH + cols as f64 * tables_core::sheet::COL_WIDTH) * 72.0 / 96.0
    }

    #[test]
    fn the_pdf_export_cuts_overflowing_text_at_the_print_area() {
        suite_common::gtk_test::run(|| {
            let (w, _) = export_size((1, 1), &"overflowing text ".repeat(20), 0.0, 5000.0, |s| {
                s.print_area = Some((0, 0, 1, 1));
            });
            assert!((w - columns_pt(2)).abs() < 0.01, "page width {w} runs past the print area");
        });
    }

    /// Fit-to-page scales the columns the text runs on over too, and the
    /// page holds all of them whatever the window's width.
    #[test]
    fn a_fitted_export_with_overflowing_text_is_no_wider_than_its_paper() {
        suite_common::gtk_test::run(|| {
            let text = "overflowing text ".repeat(12);
            let fit = |s: &mut SheetModel| s.page_setup.fit_to_pages = Some((1, 1));
            let (w, h) = export_size((1, 1), &text, 0.0, 300.0, fit);
            let setup = export_state().borrow().sheet().page_setup.clone();
            let paper = setup.page_dimensions_mm().0 * 72.0 / 25.4;
            assert!(w <= paper, "page width {w} is wider than the paper {paper}");
            // The page's shape is the whole range's: far wider than the two
            // rows are tall, where a 300 px window's cut would not be.
            assert!(w / h > 8.0, "page {w} x {h} stops short of the text");
        });
    }

    #[test]
    fn overflow_from_a_frozen_column_adds_no_blank_columns() {
        suite_common::gtk_test::run(|| {
            let (w, _) = export_size((1, 0), &"overflowing text ".repeat(20), 0.0, 5000.0, |s| s.frozen_cols = 1);
            assert!((w - columns_pt(1)).abs() < 0.01, "page width {w} has columns the text is not drawn in");
        });
    }

    /// A cell the view has scrolled under the frozen pane draws nothing.
    #[test]
    fn a_scrolled_away_cell_widens_nothing() {
        suite_common::gtk_test::run(|| {
            let scroll = 2.0 * tables_core::sheet::COL_WIDTH;
            let (w, _) = export_size((1, 1), &"overflowing text ".repeat(20), scroll, 5000.0, |s| {
                s.frozen_cols = 1;
                *s.cell_mut(0, 3) = "x".into();
            });
            assert!((w - columns_pt(2)).abs() < 0.01, "page width {w} widened for text that is not drawn");
        });
    }

    /// Text runs on past hidden columns into the ones shown after them.
    #[test]
    fn overflowing_text_is_drawn_past_hidden_columns() {
        suite_common::gtk_test::run(|| {
            let state = export_state();
            {
                let st = state.borrow();
                let mut sheet = st.sheet_mut();
                *sheet.cell_mut(0, 0) = "MMMM".repeat(20);
                for c in 1..5 {
                    sheet.hidden_cols.insert(c);
                }
                // Not under the selection outline.
                sheet.selected_row = 5;
                sheet.sel_end_row = 5;
            }
            let col = tables_core::sheet::COL_WIDTH;
            let (w, h) = ((ROW_HEADER_WIDTH + 3.0 * col) as i32, 60);
            let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h).unwrap();
            {
                let cr = Context::new(&surface).unwrap();
                draw_grid(&cr, &state, w.into(), h.into(), 0.0, 0.0, false, &[], (0.2, 0.4, 0.8));
            }
            let stride = surface.stride() as usize;
            let data = surface.data().unwrap();
            let top = COL_HEADER_HEIGHT as usize;
            let dark = (top + 2..top + 18).any(|y| {
                ((ROW_HEADER_WIDTH + col) as usize + 4..w as usize - 4).any(|x| data[y * stride + x * 4] < 100)
            });
            assert!(dark, "no text past the first column");
        });
    }

    /// A sheet set to print at 46% (`tables/print-scale`, #1336) exports at
    /// 46%: the same cells on a page 0.46 times the size, drawn smaller.
    #[test]
    fn the_pdf_export_is_drawn_at_the_sheets_print_scale() {
        suite_common::gtk_test::run(|| {
            let state = export_state();
            {
                let st = state.borrow();
                let mut sheet = st.sheet_mut();
                *sheet.cell_mut(0, 0) = "Scaled".into();
                *sheet.cell_mut(2, 3) = "34".into();
            }
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().to_path_buf();
            std::fs::create_dir_all(&dir).unwrap();
            let full = dir.join("full.pdf");
            render_sheet_pdf(&state, 0.0, 0.0, 5000.0, 5000.0, (0.2, 0.4, 0.8), &full).expect("export at 100%");
            state.borrow().sheet_mut().page_setup.scale = 0.46;
            let scaled = dir.join("scaled.pdf");
            render_sheet_pdf(&state, 0.0, 0.0, 5000.0, 5000.0, (0.2, 0.4, 0.8), &scaled).expect("export at 46%");
            let (fw, fh) = media_box(&std::fs::read(&full).unwrap());
            let (sw, sh) = media_box(&std::fs::read(&scaled).unwrap());
            assert!((sw - fw * 0.46).abs() < 0.01, "width {sw} at 46% of {fw}");
            assert!((sh - fh * 0.46).abs() < 0.01, "height {sh} at 46% of {fh}");
        });
    }

    #[test]
    fn exporting_an_empty_sheet_is_an_error_not_an_empty_pdf() {
        let state = export_state();
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let err = render_sheet_pdf(&state, 0.0, 0.0, 5000.0, 5000.0, (0.2, 0.4, 0.8), &dir.join("out.pdf"))
            .unwrap_err();
        assert!(err.contains("no cells"), "{err}");
    }
}

/// A decoded picture beside a handle on the bytes it was decoded from.
type DecodedPicture = (std::sync::Weak<[u8]>, Option<gtk4::cairo::ImageSurface>);

thread_local! {
    /// Decoded sheet pictures, by the address of their shared bytes: a
    /// redraw paints them again without decoding the file each frame.
    static PICTURES: std::cell::RefCell<std::collections::HashMap<usize, DecodedPicture>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// A sheet picture's image as a cairo surface, decoded once.
fn picture_surface(data: &std::sync::Arc<[u8]>) -> Option<gtk4::cairo::ImageSurface> {
    let key = std::sync::Arc::as_ptr(data) as *const u8 as usize;
    PICTURES.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((weak, surface)) = cache.get(&key) {
            if weak.upgrade().is_some_and(|d| std::sync::Arc::ptr_eq(&d, data)) {
                return surface.clone();
            }
        }
        // Forget the pictures whose sheets are gone.
        cache.retain(|_, (weak, _)| weak.strong_count() > 0);
        let surface = decode_picture(data);
        cache.insert(key, (std::sync::Arc::downgrade(data), surface.clone()));
        surface
    })
}

/// The most pixels a worksheet picture may decode to: a few bytes of PNG
/// can declare tens of thousands of pixels a side, and the decode (and the
/// surface after it) would then ask for gigabytes on the UI thread. The
/// same budget Lifafa's logo decoder keeps (`MAX_PIXELS`, 2048 x 2048).
const MAX_PICTURE_PIXELS: i64 = 4_194_304;

/// A PNG, JPEG, GIF or BMP picture's pixel size, read from its header: the
/// formats a worksheet picture is kept in. `None` for anything else.
fn picture_size(data: &[u8]) -> Option<(u32, u32)> {
    let be16 = |i: usize| data.get(i..i + 2).map(|b| u32::from(u16::from_be_bytes([b[0], b[1]])));
    let le16 = |i: usize| data.get(i..i + 2).map(|b| u32::from(u16::from_le_bytes([b[0], b[1]])));
    let be32 = |i: usize| data.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let le32 = |i: usize| data.get(i..i + 4).map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]).unsigned_abs());
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((be32(16)?, be32(20)?));
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return Some((le16(6)?, le16(8)?));
    }
    if data.starts_with(b"BM") {
        return Some((le32(18)?, le32(22)?));
    }
    if data.starts_with(&[0xFF, 0xD8]) {
        // Walk the markers to a start-of-frame (SOF0..SOF15, less DHT,
        // JPG and DAC), which holds the height then the width.
        let mut i = 2;
        while i + 4 <= data.len() {
            if data[i] != 0xFF {
                return None;
            }
            let marker = data[i + 1];
            if marker == 0xFF {
                i += 1;
                continue;
            }
            let len = be16(i + 2)? as usize;
            if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
                return Some((be16(i + 7)?, be16(i + 5)?));
            }
            i += 2 + len;
        }
    }
    None
}

fn decode_picture(data: &[u8]) -> Option<gtk4::cairo::ImageSurface> {
    use gtk4::gdk::prelude::GdkCairoContextExt;
    use gtk4::gdk_pixbuf::prelude::PixbufLoaderExt;
    // Refuse an oversized picture from its header, before any decoder
    // allocates for it (gdk-pixbuf allocates the full size even when asked
    // to scale), and one whose size can't be read.
    let (w, h) = picture_size(data)?;
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PICTURE_PIXELS as u64 {
        return None;
    }
    let loader = gtk4::gdk_pixbuf::PixbufLoader::new();
    loader.write(data).ok()?;
    loader.close().ok()?;
    let pixbuf = loader.pixbuf()?;
    let surface = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, pixbuf.width(), pixbuf.height()).ok()?;
    {
        let cr = gtk4::cairo::Context::new(&surface).ok()?;
        cr.set_source_pixbuf(&pixbuf, 0.0, 0.0);
        cr.paint().ok()?;
    }
    Some(surface)
}
