// row_fit.rs — how tall a row becomes when a workbook opens.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// The auto-fit rule, after Calc's. Only measuring a cell's text needs a text
// stack, so that is left to the caller through `CellTextMeasure`.

use crate::sheet::{calc_optimal_row_px, SheetModel, CALC_STD_ROW_PX, ROW_HEIGHT};

/// A cell's displayed text, laid out in the cell's style in a given width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellTextMetrics {
    /// Lines the text runs to (one for a cell that does not wrap).
    pub lines: i32,
    /// Height of the whole block of lines in px, unrounded.
    pub block_px: f64,
    /// The same height in whole pixels.
    pub block_whole_px: f64,
    /// The line height in px from the face's own metrics (line gap
    /// included), as Calc measures a line; `None` if the face has none.
    pub face_line_px: Option<f64>,
    /// The cell's font size in points.
    pub size_pt: f64,
    /// The resolution the text is laid out at.
    pub dpi: f64,
}

/// The text measurement `fit_rows_to_content` needs. `text` is what cell
/// (`r`, `c`) displays, and `width` the width in px it is drawn in.
pub trait CellTextMeasure {
    fn measure(&self, sheet: &SheetModel, r: usize, c: usize, text: &str, width: f64) -> CellTextMetrics;

    /// The width in px of the same text at `size_pt`, laid out unbounded.
    fn unwrapped_width(&self, sheet: &SheetModel, r: usize, c: usize, text: &str, width: f64, size_pt: f64) -> f64;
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
/// What any other grown row adds (an xlsx row with no height of its own
/// holding one larger-font line). Taking Calc's 2 here too turned
/// july-2026-fiscal-risks' Tier A red in CI.
const GROW_ROW_PAD: f64 = 6.0;
/// Calc sizes a wrapped cell's row from its text at a font rounded up to
/// whole pixels, plus its cell margins, though it draws the text at the true
/// size: a heading that fits on one line can still get a two-line row
/// (render-real MenB heading, #1875: 16 pt Arial Bold is 889 px at 22 px
/// against a 893 px column, where it draws 879 px).
const CALC_FIT_MARGIN: f64 = 5.5;

/// Whether one line in a cell's own font size fits a row of `row_px` as
/// Calc fits it (`calc_optimal_row_px`), so the row needn't grow for it.
fn one_line_fits_row(font_size: Option<f64>, row_px: f64) -> bool {
    font_size.is_some_and(|size| calc_optimal_row_px(size) <= row_px + 0.5)
}

/// The height a grown wrapped row needs when its face's line matches
/// Calc's: lines x the face's line height, with no pad.
fn wrapped_row_need(lines: i32, face_line_px: f64) -> f64 {
    lines.max(1) as f64 * face_line_px
}

/// The height `lines` broken wrapped lines need in a refit row (an xlsx
/// row with `ht` but no `customHeight`): `lines` x the face's line height, plus
/// `WRAP_ROW_PAD` when the font is under 12 pt and its line is shorter than
/// Calc's (fails `line_matches_calc`). At 12 pt and above, the face's line
/// (18.4 px for Liberation Sans 12) already clears Calc's wrapped line pitch
/// (`menb` rows 3-5, `schedule-of-musts` row 11), whereas 11 pt faces
/// (`fruit-and-vegetable` row 24 in DejaVu Sans 11) fall 3-4 px short.
/// Calc's second-line wrap (`calc_fit_needs_second_line`) takes
/// `wrapped_row_need(2, face)` with no pad, matching `fit_rows_to_content`.
fn padded_wrapped_need(lines: i32, face_line_px: f64, size_pt: f64, dpi: f64) -> f64 {
    let pad = if size_pt < 12.0 && !line_matches_calc(face_line_px, size_pt, dpi) {
        WRAP_ROW_PAD
    } else {
        0.0
    };
    wrapped_row_need(lines, face_line_px) + pad
}

/// Whether a line of `line_h_px` for a `size_pt` font at `dpi` is as tall as
/// Calc's: at least 1.2 x the font size in px. A non-positive dpi is read as
/// 96.
fn line_matches_calc(line_h_px: f64, size_pt: f64, dpi: f64) -> bool {
    let dpi = if dpi > 0.0 { dpi } else { 96.0 };
    let size_px = size_pt * dpi / 72.0;
    size_px > 0.0 && line_h_px >= size_px * 1.2
}

/// Whether text on one line, measured at Calc's whole-pixel font size (see
/// `CALC_FIT_MARGIN`), fills a column of `col_w` px.
fn calc_fit_needs_second_line(
    measure: &impl CellTextMeasure,
    sheet: &SheetModel,
    (r, c): (usize, usize),
    text: &str,
    col_w: f64,
    m: &CellTextMetrics,
) -> bool {
    let size_px = m.size_pt * m.dpi / 72.0;
    if m.lines != 1 || size_px <= 0.0 || size_px.fract() == 0.0 {
        return false;
    }
    let rounded_pt = size_px.ceil() * 72.0 / m.dpi;
    measure.unwrapped_width(sheet, r, c, text, col_w, rounded_pt) + CALC_FIT_MARGIN > col_w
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
        let sheet_default_row = grow;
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
            // One line in a font no larger than the sheet's default already
            // sits in a row at the default height, and Calc leaves the row
            // as it is: Arial 11 rows under openpyxl's Calibri 11 default
            // are 20 px in Calc, where the grown row's padding made them 23
            // (tables/unheaded-bordered-musts, #1939).
            if !fit && m.lines <= 1 && !style.font_size.is_some_and(|s| s > sheet.default_font_size) {
                continue;
            }
            // Nor does one line in a larger font that Calc's optimal height
            // still fits in the row as it is: 12 pt needs 20 px, so the 12 pt
            // Arial rows of avian-influenza and exceptional-learning, under
            // an 11 pt default and a 15.5 or 15 pt row, are 20 px in Calc,
            // where growing them for the font made them 24.
            if !fit && m.lines <= 1 && one_line_fits_row(style.font_size, sheet.row_heights[r]) {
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
            if sheet_default_row && !fit && style.wrap && calc_fit_needs_second_line(measure, sheet, (r, c), &text, width, &m) {
                if let Some(face) = m.face_line_px {
                    need = need.max(wrapped_row_need(2, face));
                    continue;
                }
            }
            if grow && !fit && m.lines <= 1 {
                if style.font_size.is_some_and(|s| s > sheet.default_font_size) {
                    need = need.max(m.block_px + FIT_ROW_PAD);
                }
                continue;
            }
            if !fit && m.lines > 1 {
                if let Some(face) = m.face_line_px {
                    if line_matches_calc(face, m.size_pt, m.dpi) {
                        need = need.max(wrapped_row_need(m.lines, face));
                        continue;
                    }
                }
            }
            if fit && m.lines <= 1 {
                need = need.max(calc_optimal_row_px(m.size_pt));
                continue;
            }
            let pad = if fit {
                FIT_ROW_PAD
            } else if m.lines > 1 {
                WRAP_ROW_PAD
            } else {
                GROW_ROW_PAD
            };
            // A fitted row measures the line unrounded: Pango's 16.9 px
            // line is 17 once rounded, and Calc's 18.4 px row then came
            // out 19 (#2724), half a pixel a row, three rows over a page.
            let line = if fit { m.block_px } else { m.block_whole_px };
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
        // A face with no metrics leaves the row as it is.
        let Some(face) = m.face_line_px else { continue };
        if calc_fit_needs_second_line(measure, sheet, (r, c), &text, width, &m) {
            need = need.max(wrapped_row_need(2, face));
        } else if m.lines > 1 {
            need = need.max(padded_wrapped_need(m.lines, face, m.size_pt, m.dpi));
        }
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
                    .map(|p| (self.unwrapped_width(sheet, r, c, p, width, size_pt) / width).ceil().max(1.0) as i32)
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
                face_line_px: Some(line_px),
                size_pt,
                dpi: 96.0,
            }
        }

        fn unwrapped_width(&self, _: &SheetModel, _: usize, _: usize, text: &str, _: f64, size_pt: f64) -> f64 {
            text.chars().count() as f64 * size_pt * 96.0 / 72.0 * 0.5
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
        assert_eq!(s.row_heights[2], 3.0 * line(11.0) + FIT_ROW_PAD);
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
    /// wrapped lines grow it, padded for a face shorter than Calc's and not
    /// for one that matches it.
    #[test]
    fn one_default_size_line_keeps_the_row_and_wrapped_lines_grow_it() {
        for (face, want) in [(1.15, (3.0 * line(11.0)).ceil() + WRAP_ROW_PAD), (1.25, 3.0 * 1.25 * 11.0 * 96.0 / 72.0)] {
            let mut s = sheet(&["2.3", LONG]);
            s.styles[0][0].font_size = Some(11.0);
            s.styles[1][0].wrap = true;
            s.grow_rows.extend([0, 1]);
            fit_rows_to_content(&mut s, &Fake { line: face });
            assert_eq!(s.row_heights[0], ROW_HEIGHT, "one 11 pt line");
            assert_eq!(s.row_heights[1], want, "face {face}");
            assert!(s.grow_rows.is_empty(), "read once, on open");
        }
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
            assert_eq!(s.row_heights[0], 2.0 * line(14.0), "default {default}");
        }
    }

    /// A merged cell wraps in its block's width; a multi-row merge and a
    /// hidden cell don't size the row.
    #[test]
    fn a_merged_cell_fits_its_merged_width() {
        let fitted = |merge: Option<(usize, usize, usize, usize)>| {
            let mut s = SheetModel::new("S", 2, 2, 0);
            s.default_font_size = 11.0;
            s.set_col_width(0, 120.0);
            s.set_col_width(1, 120.0);
            s.data[0][0] = LONG.into();
            s.styles[0][0].wrap = true;
            s.merges.extend(merge);
            fit_rows_to_content(&mut s, &SHORT);
            s.row_heights[0]
        };
        assert_eq!(fitted(None), (2.0 * line(11.0)).ceil() + WRAP_ROW_PAD);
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

    /// A refit row's wrapped lines are padded as `padded_wrapped_need` says,
    /// and a line only Calc wraps gets two unpadded ones.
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
        assert_eq!(s.row_heights[1], (2.0 * line(11.0)).round());
    }

    #[test]
    fn a_wrapped_need_is_padded_only_for_a_short_face_under_12pt() {
        assert_eq!(padded_wrapped_need(2, 18.0, 11.0, 96.0), 36.0);
        assert_eq!(padded_wrapped_need(2, 17.0, 11.0, 96.0), 37.0);
        assert_eq!(padded_wrapped_need(3, 17.0, 11.0, 96.0), 54.0);
        // Liberation Sans 12's 18.398 px line.
        assert_eq!(padded_wrapped_need(2, 18.3984375, 12.0, 96.0).round(), 37.0);
        assert_eq!(padded_wrapped_need(3, 18.3984375, 12.0, 96.0).round(), 55.0);
        assert_eq!(wrapped_row_need(0, 18.0), 18.0);
    }

    #[test]
    fn line_matches_calc_thresholds_and_reads_an_unset_resolution_as_96() {
        for dpi in [96.0, 0.0, -1.0] {
            assert!(line_matches_calc(18.0, 11.0, dpi));
            assert!(!line_matches_calc(16.9, 11.0, dpi));
        }
    }
}
