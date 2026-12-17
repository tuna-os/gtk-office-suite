// row_fit.rs — how tall a row becomes when a workbook opens.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// `io::load_workbook` only marks rows: `grow_rows` (an xlsx row at the
// sheet's default height) and `fit_rows` (an ods optimal-height row). This
// decides their heights, as Calc does on open. The rule is GTK-free; only
// measuring a cell's text needs a font system, so the caller supplies that
// through `CellTextMeasure` (the window's is Pango, laid out as the grid
// draws the cell).

use crate::sheet::{SheetModel, ROW_HEIGHT};

/// What a row Calc refits (an ods optimal-height row) adds to its text's
/// line height, in pixels. Calc fits an 11 pt row to 13.78 pt (18.4 px) and
/// a 20 pt one to 24.44 pt (32.6 px), whatever the face (LibreOffice 24.2,
/// Liberation Sans, Serif and Carlito alike): Pango's lines for those sizes
/// are 16.9 and 30.6 px.
pub const FIT_ROW_PAD: f64 = 2.0;
/// What any other grown row adds (an xlsx row with no height of its own
/// holding wrapped or resized text). Taking Calc's 2 here too turned
/// july-2026-fiscal-risks' Tier A red in CI.
pub const GROW_ROW_PAD: f64 = 6.0;

/// A cell's text as laid out in its cell, in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextExtent {
    /// How many lines the text takes at the cell's width.
    pub lines: usize,
    /// The first line's exact logical height.
    pub first_line_height: f64,
    /// The whole block's logical height, in whole pixels.
    pub block_height: f64,
}

/// Measures a cell's displayed text as the grid would draw it.
pub trait CellTextMeasure {
    /// Lay out `text`, the shown value of cell (`r`, `c`), in `width` pixels
    /// (the column, or a one-row merge's columns together), with the cell's
    /// style and rich-text runs from `sheet`.
    fn measure(&self, sheet: &SheetModel, r: usize, c: usize, text: &str, width: f64) -> TextExtent;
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
            let width = match sheet.merge_covering(r, c) {
                Some((mr, mc, 1, cs)) if mr == r && mc == c => {
                    (mc..mc + cs.max(1)).map(|col| sheet.col_width(col)).sum()
                }
                Some(_) => continue, // A multi-row merge shares its height across rows.
                None => sheet.col_width(c),
            };
            let text = sheet.formats[r][c].format(sheet.cell(r, c));
            let extent = measure.measure(sheet, r, c, &text, width);
            let larger = style.font_size.is_some_and(|s| s > sheet.default_font_size);
            // One line in a font no larger than the sheet's default already
            // sits in a row at the default height, and Calc leaves the row
            // as it is: Arial 11 rows under openpyxl's Calibri 11 default
            // are 20 px in Calc, where the grown row's padding made them 23
            // (tables/unheaded-bordered-musts, #1939).
            if !fit && extent.lines <= 1 && !larger {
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
            if grow && !fit && extent.lines <= 1 {
                if larger {
                    need = need.max(extent.first_line_height + FIT_ROW_PAD);
                }
                continue;
            }
            need = need.max(extent.block_height + if fit { FIT_ROW_PAD } else { GROW_ROW_PAD });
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
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A font-free measurer: every line is 1.5 px per point of the cell's
    /// font size, every character half a point's width, and a wrapped cell
    /// breaks at the width it is given.
    struct Fixed;

    impl CellTextMeasure for Fixed {
        fn measure(&self, sheet: &SheetModel, r: usize, c: usize, text: &str, width: f64) -> TextExtent {
            let style = &sheet.styles[r][c];
            let size = style.font_size.unwrap_or(sheet.default_font_size);
            let line = size * 1.5;
            let text_w = text.chars().count() as f64 * size * 0.5;
            let lines = if style.wrap { (text_w / width).ceil().max(1.0) as usize } else { 1 };
            TextExtent { lines, first_line_height: line, block_height: (lines as f64 * line).ceil() }
        }
    }

    /// 76 characters: at 11 pt, 418 px of text, so 7 lines in 60 px.
    const LONG: &str = "Ensure decisions about executive pay follow a robust evidence-based process";

    /// An optimal-height (ods) row fits its text with Calc's small pad,
    /// shorter than the height it stored; an empty one keeps that height.
    /// The request is met once, on open: a height set by hand afterwards
    /// survives the next fit.
    #[test]
    fn an_optimal_row_is_fitted_once() {
        let mut sheet = SheetModel::new("S", 2, 1, 0);
        sheet.data[0][0] = "text".into();
        sheet.row_heights[0] = 48.0;
        sheet.row_heights[1] = 17.0;
        sheet.fit_rows.extend([0, 1]);
        fit_rows_to_content(&mut sheet, &Fixed);
        assert_eq!(sheet.row_heights[0], 16.5f64.ceil() + FIT_ROW_PAD, "fitted to its one 11 pt line's block");
        assert_eq!(sheet.row_heights[1], 17.0, "an empty row keeps its stored height");
        assert!(sheet.fit_rows.is_empty(), "the request is met");
        sheet.row_heights[0] = 40.0;
        fit_rows_to_content(&mut sheet, &Fixed);
        assert_eq!(sheet.row_heights[0], 40.0, "a height set by hand stays");
    }

    /// A sheet default at the built-in height (openpyxl's 15 pt) leaves a
    /// row growing as it always did: a 20 pt line makes it taller with the
    /// grown row's pad, though it is one line (#2736).
    #[test]
    fn a_row_at_the_built_in_default_still_grows_to_a_larger_font() {
        let mut sheet = SheetModel::new("S", 1, 1, 0);
        sheet.data[0][0] = "Big".into();
        sheet.styles[0][0].font_size = Some(20.0);
        sheet.grow_rows.insert(0);
        fit_rows_to_content(&mut sheet, &Fixed);
        assert_eq!(sheet.row_heights[0], 30.0 + GROW_ROW_PAD);
    }

    /// A row at the built-in default holding one line in a font no larger
    /// than the sheet's default (Arial 11 under a Calibri 11 default) keeps
    /// its height, as in Calc (#1939, #2929); a wrapped cell that runs onto
    /// more lines still grows its row.
    #[test]
    fn a_row_at_the_built_in_default_keeps_one_default_size_line() {
        let mut sheet = SheetModel::new("S", 2, 1, 0);
        sheet.set_col_width(0, 60.0);
        sheet.default_font_size = 11.0;
        sheet.data[0][0] = "2.3".into();
        sheet.styles[0][0].font_family = Some("Arial".into());
        sheet.styles[0][0].font_size = Some(11.0);
        sheet.data[1][0] = LONG.into();
        sheet.styles[1][0].font_size = Some(11.0);
        sheet.styles[1][0].wrap = true;
        sheet.grow_rows.extend([0, 1]);
        fit_rows_to_content(&mut sheet, &Fixed);
        assert_eq!(sheet.row_heights[0], ROW_HEIGHT, "one 11 pt line");
        assert_eq!(sheet.row_heights[1], (7.0 * 16.5f64).ceil() + GROW_ROW_PAD, "wrapped lines still grow");
    }

    /// A row at the sheet's own default height (xlsx `defaultRowHeight`, no
    /// `customHeight`) grows to fit its wrapped cell, as one at the
    /// built-in default does; a row the file sized itself keeps its height,
    /// and a wrapped cell that fits on one line leaves its row (#2698).
    #[test]
    fn a_row_at_the_sheets_default_grows_to_its_wrapped_text() {
        let mut sheet = SheetModel::new("S", 3, 1, 0);
        sheet.set_col_width(0, 60.0);
        for r in 0..3 {
            sheet.data[r][0] = LONG.into();
            sheet.styles[r][0].wrap = true;
            sheet.row_heights[r] = 18.7;
        }
        sheet.data[2][0] = "2.3".into();
        sheet.grow_rows.extend([0, 2]);
        fit_rows_to_content(&mut sheet, &Fixed);
        assert_eq!(sheet.row_heights[0], (7.0 * 16.5f64).ceil() + GROW_ROW_PAD, "grown to its lines");
        assert_eq!(sheet.row_heights[1], 18.7, "a height of its own stays");
        assert_eq!(sheet.row_heights[2], 18.7, "one line already sits in the row");
        assert!(sheet.grow_rows.is_empty(), "read once, on open");
    }

    /// A row at the sheet's own default (xlsx `defaultRowHeight` 14.5 pt,
    /// no `customHeight`) holding one line in a larger font grows to that
    /// line with Calc's small pad, not the wrapped row's (#2430, #2895).
    /// Default-size text leaves it, and the fit never makes a row shorter.
    #[test]
    fn a_default_height_row_fits_one_larger_line_with_the_small_pad() {
        let mut sheet = SheetModel::new("S", 3, 1, 0);
        sheet.set_col_width(0, 300.0);
        sheet.default_font_size = 11.0;
        sheet.data[0][0] = "05-08-2026".into();
        sheet.styles[0][0].font_size = Some(12.0);
        sheet.data[1][0] = "plain".into();
        sheet.data[2][0] = "05-08-2026".into();
        sheet.styles[2][0].font_size = Some(12.0);
        let default = 14.5 * 96.0 / 72.0;
        sheet.row_heights.fill(default);
        sheet.row_heights[2] = 25.0;
        sheet.grow_rows.extend([0, 1, 2]);
        fit_rows_to_content(&mut sheet, &Fixed);
        assert_eq!(sheet.row_heights[0], 18.0 + FIT_ROW_PAD, "one 12 pt line, small pad");
        assert_eq!(sheet.row_heights[1], default, "default-size text fits already");
        assert_eq!(sheet.row_heights[2], 25.0, "never shorter than the row already is");
    }

    /// A wrapped cell merged across columns is laid out at the merge's
    /// width; a merge spanning rows leaves its rows alone.
    #[test]
    fn wrapped_merged_cells_fit_to_the_merged_width() {
        let mut sheet = SheetModel::new("S", 3, 2, 0);
        sheet.set_col_width(0, 80.0);
        sheet.set_col_width(1, 80.0);
        for r in 0..3 {
            sheet.data[r][0] = LONG.into();
            sheet.styles[r][0].wrap = true;
        }
        sheet.merges.push((0, 0, 1, 2));
        sheet.merges.push((1, 0, 2, 2));
        fit_rows_to_content(&mut sheet, &Fixed);
        // 418 px of text: 3 lines at 160 px, 6 at 80.
        assert_eq!(sheet.row_heights[0], (3.0 * 16.5f64).ceil() + GROW_ROW_PAD, "the merged width");
        assert_eq!(sheet.row_heights[1], ROW_HEIGHT, "a multi-row merge shares its height");
        assert_eq!(sheet.row_heights[2], ROW_HEIGHT, "covered by the merge above");
    }
}
