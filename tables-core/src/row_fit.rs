// row_fit.rs — how tall a row becomes when a workbook opens.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// The auto-fit rule, after Calc's. Only measuring a cell's text needs a text
// stack, so that is left to the caller through `CellTextMeasure`.

use crate::sheet::{calc_optimal_row_px, SheetModel, ROW_HEIGHT};

/// A cell's displayed text, laid out in the cell's style in a given width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellTextMetrics {
    /// Lines the text runs to (one for a cell that does not wrap).
    pub lines: i32,
    /// Height of the whole block of lines in px, unrounded.
    pub block_px: f64,
    /// The same height in whole pixels.
    pub block_whole_px: f64,
    /// One line in px as Calc counts it (`calc_wrapped_line_px`); `None` if
    /// the face has no metrics.
    pub calc_line_px: Option<f64>,
    /// The cell's font size in points.
    pub size_pt: f64,
    /// The resolution the text is laid out at.
    pub dpi: f64,
}

/// The text measurement `fit_rows_to_content` needs. `text` is what cell
/// (`r`, `c`) displays, and `width` the width in px it is drawn in.
pub trait CellTextMeasure {
    fn measure(&self, sheet: &SheetModel, r: usize, c: usize, text: &str, width: f64) -> CellTextMetrics;

    /// The lines the same text wraps to at `size_pt` when it is broken at
    /// `text_px`, less the cell's indent; its padding is already taken off.
    fn wrapped_lines(&self, sheet: &SheetModel, r: usize, c: usize, text: &str, text_px: f64, size_pt: f64) -> i32;
}

/// What a row at the sheet's default height adds to one line in a larger
/// font, in pixels. Calc fits an 11 pt row to 13.78 pt (18.4 px) and
/// a 20 pt one to 24.44 pt (32.6 px), whatever the face (LibreOffice 24.2,
/// Liberation Sans, Serif and Carlito alike): Pango's lines for those sizes
/// are 16.9 and 30.6 px.
const FIT_ROW_PAD: f64 = 1.5;
/// What Calc adds to a row's wrapped lines, above and below them together.
const WRAP_ROW_PAD: f64 = 1.8;
/// What any other grown row adds (an xlsx row with no height of its own
/// holding one larger-font line). Taking Calc's 2 here too turned
/// july-2026-fiscal-risks' Tier A red in CI.
const GROW_ROW_PAD: f64 = 6.0;
/// Calc breaks a wrapped cell's lines, when it sizes the row, in text
/// measured at the font rounded to whole pixels and in a column narrower
/// than the one it draws in: a line wraps once its width at that size, times
/// `CALC_WRAP_SCALE`, plus `CALC_WRAP_MARGIN` px, passes the column. The
/// scale is fitted to 89 lines of Arial, Calibri, DejaVu Sans, Noto Sans and
/// Cambria at 8 to 18 pt (LibreOffice 24.2); Calc's own limit scatters about
/// it by 6 px in a few hundred, so no margin suits every line; this one
/// keeps both `wrap-wide-default-font`'s heading (two lines) and
/// `wrapped-row-without-custom-height` (two, not three). A row can so be
/// taller than the lines it shows:
/// competition-in-uk-electricity-markets' cover note is
/// 1156 px of 12 pt Calibri in a 1174 px column, drawn on one line in a row
/// of two.
const CALC_WRAP_SCALE: f64 = 1.029;
const CALC_WRAP_MARGIN: f64 = 3.7;

/// Whether one line in a cell's own font size fits a row of `row_px` as
/// Calc fits it (`calc_optimal_row_px`), so the row needn't grow for it.
fn one_line_fits_row(font_size: Option<f64>, row_px: f64) -> bool {
    font_size.is_some_and(|size| calc_optimal_row_px(size) <= row_px + 0.5)
}

/// The height in px Calc gives one line of wrapped text for its row: the
/// face's ascent and descent at `size_pt` rounded to a whole-pixel size, each
/// then rounded to whole pixels. `ascent`, `descent` and `gap` are in ems. A
/// face that keeps part of its line in `gap` (the GNOME runtime's Carlito,
/// 0.22 em) has another ascent in Calc, so only the whole line is rounded,
/// down: 19 px for 12 pt Calibri either way. A usual sliver of a gap
/// (Liberation Sans, 0.03 em) is left out, as Calc leaves it out.
pub fn calc_wrapped_line_px(ascent: f64, descent: f64, gap: f64, size_pt: f64, dpi: f64) -> f64 {
    let dpi = if dpi > 0.0 { dpi } else { 96.0 };
    let px = (size_pt * dpi / 72.0).round();
    if has_line_gap(ascent, descent, gap) {
        ((ascent + descent + gap) * px).floor()
    } else {
        (ascent * px).round() + (descent * px).round()
    }
}

/// Whether a face keeps enough of its line height in its line gap that lines
/// drawn without it look squeezed.
pub fn has_line_gap(ascent: f64, descent: f64, gap: f64) -> bool {
    gap > 0.1 * (ascent + descent)
}

/// The row height Calc gives `lines` lines of wrapped text. With
/// `calc_wrapped_line_px` it matches LibreOffice 24.2 to 0.6 px for two to
/// four lines of Arial, Calibri, DejaVu Sans, Noto Sans, Times New Roman,
/// Cambria and Courier New at 13 sizes from 8 to 24 pt. `None` without face
/// metrics.
fn wrapped_row_need(lines: i32, m: &CellTextMetrics) -> Option<f64> {
    m.calc_line_px.map(|line| f64::from(lines.max(1)) * line + WRAP_ROW_PAD)
}

/// How many lines Calc counts for a wrapped cell when it sizes the row (see
/// `CALC_WRAP_SCALE`), never fewer than it draws.
fn calc_line_count(
    measure: &impl CellTextMeasure,
    sheet: &SheetModel,
    (r, c): (usize, usize),
    text: &str,
    col_w: f64,
    m: &CellTextMetrics,
) -> i32 {
    let lines = m.lines.max(1);
    let size_px = m.size_pt * m.dpi / 72.0;
    if size_px <= 0.0 {
        return lines;
    }
    let rounded_pt = size_px.round() * 72.0 / m.dpi;
    let text_px = ((col_w - CALC_WRAP_MARGIN) / CALC_WRAP_SCALE).max(1.0);
    measure.wrapped_lines(sheet, r, c, text, text_px, rounded_pt).max(lines)
}

/// The width cell (`r`, `c`) draws its text in: its column's, or its merged
/// block's. `None` for a cell a merge hides, and for a multi-row merge, which
/// shares its height across rows.
fn text_width(sheet: &SheetModel, r: usize, c: usize) -> Option<f64> {
    match sheet.merge_covering(r, c) {
        Some((mr, mc, 1, cs)) if mr == r && mc == c => Some((mc..mc + cs.max(1)).map(|col| sheet.col_width(col)).sum()),
        Some(_) => None,
        None => Some(sheet.col_width(c)),
    }
}

/// Grow each row to fit cells that need more than the default height (a
/// wrapped cell, or a font size of its own), unless the row already has a
/// height of its own (anything other than the default), as spreadsheets
/// auto-fit rows on open.
pub fn fit_rows_to_content(sheet: &mut SheetModel, measure: &impl CellTextMeasure) {
    // A row the file asks to fit (an ods optimal-height row) is as tall as
    // its tallest cell's text, larger or smaller than the height it
    // stored; an empty one keeps that height. Hampshire's postcode list
    // stores 15.76 pt on every row and Calc draws 13.9 pt; mining
    // remediation's 10 pt Arial rows, under an 11 pt default style, are 17
    // px in Calc, and its empty rows keep their stored 12.75 pt.
    for r in 0..sheet.rows {
        if sheet.refit_rows.contains(&r) {
            sheet.row_heights[r] = refit_row_px(measure, sheet, r);
            continue;
        }
        if sheet.kept_rows.contains(&r) {
            continue;
        }
        let fit = sheet.fit_rows.contains(&r);
        let grow = sheet.grow_rows.contains(&r);
        let at_builtin = (sheet.row_heights[r] - ROW_HEIGHT).abs() <= 0.5;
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
            let Some(width) = text_width(sheet, r, c) else { continue };
            let text = sheet.formats[r][c].format(sheet.cell(r, c));
            let m = measure.measure(sheet, r, c, &text, width);
            // An ods row is fitted to the lines it draws: counting them as an
            // xlsx row's made supervising-panel's rows a line too tall.
            let calc_lines = match style.wrap {
                true if fit => m.lines,
                true => calc_line_count(measure, sheet, (r, c), &text, width, &m),
                false => 1,
            };
            if calc_lines > 1 {
                need = need.max(wrapped_row_need(calc_lines, &m).unwrap_or(m.block_whole_px + WRAP_ROW_PAD));
                continue;
            }
            // One line in a font no larger than the sheet's default already
            // sits in a row at the default height, and Calc leaves the row
            // as it is: Arial 11 rows under openpyxl's Calibri 11 default
            // are 20 px in Calc, where the grown row's padding made them 23
            // (tables/unheaded-bordered-musts, #1939).
            if !fit && !style.font_size.is_some_and(|s| s > sheet.default_font_size) {
                continue;
            }
            // Nor does one line in a larger font that Calc's optimal height
            // still fits in the row as it is: 12 pt needs 20 px, so the 12 pt
            // Arial rows of avian-influenza and exceptional-learning, under
            // an 11 pt default and a 15.5 or 15 pt row, are 20 px in Calc,
            // where growing them for the font made them 24.
            if !fit && one_line_fits_row(style.font_size, sheet.row_heights[r]) {
                continue;
            }
            // A row at the sheet's own default holding one line in a larger
            // font than the default is fitted to it with a small pad, as Calc
            // does: ukhsa-gpc's 12 pt Arial rows are 20 px in Calc, where its
            // 14.5 pt default is 19.3 (#2430). Never shorter than the row
            // already is.
            if grow && !fit {
                if style.font_size.is_some_and(|s| s > sheet.default_font_size) {
                    need = need.max(m.block_px + FIT_ROW_PAD);
                }
                continue;
            }
            need = need.max(if fit { calc_optimal_row_px(m.size_pt) } else { m.block_whole_px + GROW_ROW_PAD });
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
fn refit_row_px(measure: &impl CellTextMeasure, sheet: &SheetModel, r: usize) -> f64 {
    let largest = (0..sheet.cols)
        .map(|c| sheet.styles[r][c].font_size.unwrap_or(sheet.default_font_size))
        .fold(sheet.default_font_size, f64::max);
    let mut need = calc_optimal_row_px(largest).max(sheet.row_heights[r]);
    for c in 0..sheet.cols {
        if !sheet.styles[r][c].wrap || sheet.cell(r, c).is_empty() {
            continue;
        }
        let Some(width) = text_width(sheet, r, c) else { continue };
        let text = sheet.formats[r][c].format(sheet.cell(r, c));
        let m = measure.measure(sheet, r, c, &text, width);
        let lines = calc_line_count(measure, sheet, (r, c), &text, width, &m);
        // A face with no metrics leaves the row as it is.
        need = need.max(wrapped_row_need(lines, &m).unwrap_or(0.0));
    }
    // Whole pixels, as Calc draws a row on screen: a fractional height
    // left every row below a fraction off, and the sheet's last edge
    // between two pixels (ukhsa's capture took in the border under it).
    need.round()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No fonts: every character is half its size wide, lines break at any
    /// character, and a line is `line` x the size in px. 1.15 is Liberation's
    /// short line, 1.25 one that matches Calc's.
    struct Fake {
        line: f64,
    }

    const SHORT: Fake = Fake { line: 1.15 };

    impl CellTextMeasure for Fake {
        fn measure(&self, sheet: &SheetModel, r: usize, c: usize, text: &str, width: f64) -> CellTextMetrics {
            let style = &sheet.styles[r][c];
            let size_pt = style.font_size.unwrap_or(sheet.default_font_size);
            let lines = if style.wrap {
                text.split('\n')
                    .map(|p| self.wrapped_lines(sheet, r, c, p, width, size_pt))
                    .sum()
            } else {
                1
            };
            let line_px = self.line * size_pt * 96.0 / 72.0;
            let block_px = f64::from(lines) * line_px;
            CellTextMetrics {
                lines,
                block_px,
                block_whole_px: block_px.ceil(),
                calc_line_px: Some(line_px),
                size_pt,
                dpi: 96.0,
            }
        }

        fn wrapped_lines(&self, _: &SheetModel, _: usize, _: usize, text: &str, text_px: f64, size_pt: f64) -> i32 {
            text.split('\n')
                .map(|p| (p.chars().count() as f64 * size_pt * 96.0 / 72.0 * 0.5 / text_px).ceil().max(1.0) as i32)
                .sum()
        }
    }

    /// Line heights of the `SHORT` face.
    fn line(size_pt: f64) -> f64 {
        1.15 * size_pt * 96.0 / 72.0
    }

    /// A sheet of one column, 100 px wide, 11 pt by default.
    fn sheet(cells: &[&str]) -> SheetModel {
        let mut sheet = SheetModel::new("S", cells.len(), 1, 0);
        sheet.default_font_size = 11.0;
        sheet.set_col_width(0, 100.0);
        for (r, text) in cells.iter().enumerate() {
            sheet.data[r][0] = (*text).into();
        }
        sheet
    }

    /// 30 characters: three lines of 11 pt in a 100 px column.
    const LONG: &str = "abcdefghijklmnopqrstuvwxyzabcd";

    /// #2698: an ods optimal-height row is fitted to its text, shorter or
    /// taller than it stored; an empty one keeps its height. Once, on open.
    #[test]
    fn an_optimal_row_is_fitted_once() {
        let mut s = sheet(&["text", "", LONG]);
        s.styles[2][0].wrap = true;
        s.row_heights.fill(48.0);
        s.fit_rows.extend([0, 1, 2]);
        fit_rows_to_content(&mut s, &SHORT);
        assert_eq!(s.row_heights[0], calc_optimal_row_px(11.0));
        assert_eq!(s.row_heights[1], 48.0);
        assert_eq!(s.row_heights[2], 3.0 * line(11.0) + WRAP_ROW_PAD);
        assert!(s.fit_rows.is_empty(), "the request is met");
        s.row_heights[0] = 40.0;
        fit_rows_to_content(&mut s, &SHORT);
        assert_eq!(s.row_heights[0], 40.0, "a height set by hand stays");
    }

    /// #3232: a one-line optimal row takes Calc's height for its size, never
    /// under the standard row, whatever the face's line.
    #[test]
    fn an_optimal_one_line_row_takes_calcs_height_for_its_size() {
        for size in [8.0, 9.0, 11.0, 14.0, 20.0] {
            let mut s = sheet(&["x"]);
            s.default_font_size = size;
            s.fit_rows.insert(0);
            fit_rows_to_content(&mut s, &Fake { line: 1.5 });
            assert_eq!(s.row_heights[0], calc_optimal_row_px(size), "{size} pt");
        }
    }

    /// #2922: a row that keeps its stored height, even the built-in one, is
    /// not grown on open; a later format change grows it.
    #[test]
    fn a_kept_row_is_not_grown_on_open() {
        let mut s = sheet(&["Large"]);
        s.styles[0][0].font_size = Some(24.0);
        s.kept_rows.insert(0);
        fit_rows_to_content(&mut s, &SHORT);
        assert_eq!(s.row_heights[0], ROW_HEIGHT);
        fit_rows_to_content(&mut s, &SHORT);
        assert_eq!(s.row_heights[0], line(24.0).ceil() + GROW_ROW_PAD);
    }

    /// #2895: one larger line that Calc's optimal height still fits in the
    /// row leaves it; one that doesn't grows it.
    #[test]
    fn a_larger_font_that_still_fits_the_row_does_not_grow_it() {
        assert!(one_line_fits_row(Some(12.0), 20.0));
        assert!(!one_line_fits_row(Some(14.0), 20.0));
        assert!(!one_line_fits_row(None, 20.0));
        let mut s = sheet(&["Week 1"]);
        s.styles[0][0].font_size = Some(12.0);
        s.grow_rows.insert(0);
        fit_rows_to_content(&mut s, &SHORT);
        assert_eq!(s.row_heights[0], ROW_HEIGHT);
        s.styles[0][0].font_size = Some(20.0);
        s.grow_rows.insert(0);
        fit_rows_to_content(&mut s, &SHORT);
        assert_eq!(s.row_heights[0], line(20.0).ceil() + GROW_ROW_PAD);
    }

    /// #2929: one default-size line keeps the row at the default height;
    /// wrapped lines grow it.
    #[test]
    fn one_default_size_line_keeps_the_row_and_wrapped_lines_grow_it() {
        let mut s = sheet(&["2.3", LONG]);
        s.styles[0][0].font_size = Some(11.0);
        s.styles[1][0].wrap = true;
        s.grow_rows.extend([0, 1]);
        fit_rows_to_content(&mut s, &SHORT);
        assert_eq!(s.row_heights[0], ROW_HEIGHT, "one 11 pt line");
        assert_eq!(s.row_heights[1], 3.0 * line(11.0) + WRAP_ROW_PAD);
        assert!(s.grow_rows.is_empty(), "read once, on open");
    }

    /// #2430: a row at the sheet's own default holding one larger line grows
    /// with the small pad; default-size text and a row with a height of its
    /// own stay.
    #[test]
    fn a_default_height_row_fits_one_larger_line_with_the_small_pad() {
        let mut s = sheet(&["date", "plain", LONG]);
        s.styles[0][0].font_size = Some(12.0);
        s.styles[2][0].wrap = true;
        let default = 14.5 * 96.0 / 72.0;
        s.row_heights.fill(default);
        s.grow_rows.extend([0, 1]);
        fit_rows_to_content(&mut s, &SHORT);
        assert_eq!(s.row_heights[0], line(12.0) + FIT_ROW_PAD);
        assert_eq!(s.row_heights[1], default);
        assert_eq!(s.row_heights[2], default, "a height of its own");
    }

    /// #1875: text that fits on one line only at its true size gets a
    /// two-line row, at the sheet's default and at the built-in one.
    #[test]
    fn a_line_calc_wraps_gets_a_two_line_row() {
        for default in [19.3, ROW_HEIGHT] {
            // 14 pt is 18.67 px, which Calc measures at 19: 12 characters
            // are 112 px drawn and 114 px measured.
            let mut s = sheet(&["abcdefghijkl"]);
            s.styles[0][0].wrap = true;
            s.styles[0][0].font_size = Some(14.0);
            s.set_col_width(0, 118.0);
            s.row_heights.fill(default);
            s.grow_rows.insert(0);
            fit_rows_to_content(&mut s, &SHORT);
            assert_eq!(s.row_heights[0], 2.0 * line(14.0) + WRAP_ROW_PAD, "default {default}");
        }
    }

    /// A merged cell wraps in its block's width; a multi-row merge and a
    /// hidden cell don't size the row.
    #[test]
    fn a_merged_cell_fits_its_merged_width() {
        let fitted = |merge: Option<(usize, usize, usize, usize)>| {
            let mut s = SheetModel::new("S", 2, 2, 0);
            s.default_font_size = 11.0;
            s.set_col_width(0, 124.0);
            s.set_col_width(1, 124.0);
            s.data[0][0] = LONG.into();
            s.styles[0][0].wrap = true;
            s.merges.extend(merge);
            fit_rows_to_content(&mut s, &SHORT);
            s.row_heights[0]
        };
        assert_eq!(fitted(None), 2.0 * line(11.0) + WRAP_ROW_PAD);
        assert_eq!(fitted(Some((0, 0, 1, 2))), ROW_HEIGHT, "one line across both");
        assert_eq!(fitted(Some((0, 0, 2, 1))), ROW_HEIGHT, "shared across rows");
    }

    /// #3232: a refit row takes its largest styled font, an empty cell's
    /// included, in whole pixels, never under the height it starts at.
    #[test]
    fn a_refit_row_takes_its_largest_styled_font() {
        let mut s = SheetModel::new("S", 2, 2, 0);
        s.default_font_size = 11.0;
        s.data[0][0] = "x".into();
        s.styles[0][1].font_size = Some(12.0);
        s.styles[1][0].font_size = Some(8.0);
        s.row_heights.fill(19.0);
        s.refit_rows.extend([0, 1]);
        fit_rows_to_content(&mut s, &SHORT);
        assert_eq!(s.row_heights[0], calc_optimal_row_px(12.0).round());
        assert_eq!(s.row_heights[1], 19.0);
        assert!(s.refit_rows.is_empty(), "fitted once");
    }

    /// A refit row holds the lines Calc wraps its text to, drawn or not, in
    /// whole pixels.
    #[test]
    fn a_refit_row_grows_for_wrapped_lines() {
        let mut s = sheet(&["one\ntwo", "abcdefghijkl"]);
        s.set_col_width(0, 94.0);
        for r in 0..2 {
            s.styles[r][0].wrap = true;
            s.row_heights[r] = 19.0;
            s.refit_rows.insert(r);
        }
        fit_rows_to_content(&mut s, &SHORT);
        assert_eq!(s.row_heights[0], (2.0 * line(11.0) + WRAP_ROW_PAD).round());
        assert_eq!(s.row_heights[1], (2.0 * line(11.0) + WRAP_ROW_PAD).round());
    }

    /// Row heights LibreOffice 24.2.7 gives explicit lines of wrapped text in
    /// an xlsx row without `ht`: (ascent, descent, gap) in ems, size, lines, px.
    #[test]
    fn wrapped_rows_are_as_tall_as_calc_makes_them() {
        const ARIAL: (f64, f64, f64) = (0.9053, 0.2119, 0.0327);
        const CALIBRI: (f64, f64, f64) = (0.9521, 0.2686, 0.0);
        const DEJAVU: (f64, f64, f64) = (0.9282, 0.2358, 0.0);
        const NOTO: (f64, f64, f64) = (1.069, 0.293, 0.0);
        // The GNOME runtime's Carlito: the same line, split differently.
        const RUNTIME_CALIBRI: (f64, f64, f64) = (0.75, 0.25, 0.2207);
        for ((ascent, descent, gap), size_pt, lines, want) in [
            (ARIAL, 11.0, 2, 36.0),
            (ARIAL, 11.0, 4, 70.0),
            (ARIAL, 12.0, 2, 35.8),
            (ARIAL, 12.0, 3, 52.7),
            (CALIBRI, 12.0, 3, 58.7),
            (RUNTIME_CALIBRI, 12.0, 3, 58.7),
            (RUNTIME_CALIBRI, 11.0, 2, 37.8),
            (DEJAVU, 11.0, 3, 55.7),
            (NOTO, 8.0, 2, 31.8),
        ] {
            let m = CellTextMetrics {
                lines,
                block_px: 0.0,
                block_whole_px: 0.0,
                calc_line_px: Some(calc_wrapped_line_px(ascent, descent, gap, size_pt, 96.0)),
                size_pt,
                dpi: 96.0,
            };
            let got = wrapped_row_need(lines, &m).unwrap();
            assert!((got - want).abs() <= 0.3, "{size_pt} pt x {lines}: {got}, Calc {want}");
        }
        assert_eq!(calc_wrapped_line_px(0.9053, 0.2119, 0.0327, 11.0, 0.0), 17.0, "an unset resolution is 96 dpi");
    }

    /// The runtime's Carlito needs its gap put back between lines; Liberation
    /// Sans's sliver, and a face with none, are drawn as Pango spaces them.
    #[test]
    fn only_a_real_line_gap_is_put_back() {
        assert!(has_line_gap(0.75, 0.25, 0.2207));
        assert!(!has_line_gap(0.9053, 0.2119, 0.0327));
        assert!(!has_line_gap(0.9521, 0.2686, 0.0));
    }
}
