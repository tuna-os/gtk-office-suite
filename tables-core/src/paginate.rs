// paginate.rs — split a sheet's printed range into pages, as Calc prints it.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// GTK-free. The render lab's Tables dump uses it to write one image per
// printed page (#1619), so it can be compared with the pages LibreOffice's
// PDF has, instead of one used-range rectangle standing in for page 1.

use crate::export::{print_scale, printed_range};
use crate::sheet::{SheetModel, ROW_HEADER_WIDTH};
use std::collections::BTreeSet;

/// Grid pixels (1/96 in) per millimetre.
const PX_PER_MM: f64 = 96.0 / 25.4;
/// Height of the column letters Calc prints at the top of each page when
/// headings are on: a fixed 12.8 pt (`PRINT_HEADER_HEIGHT` in Calc's
/// printfun.cxx), not a grid row. Measured against Calc 26.2 by moving the
/// top margin in 0.01 in steps: the 63rd 16 px row drops between 0.51 in
/// and 0.52 in, which puts the heading between 16.6 and 17.6 px.
const PRINT_HEADING_HEIGHT: f64 = 12.8 * 96.0 / 72.0;

/// One printed page: the inclusive row and column span it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageTile {
    pub row_start: usize,
    pub row_end: usize,
    pub col_start: usize,
    pub col_end: usize,
}

/// Rounding slack, in pixels: a sheet scaled to fit fills its area exactly.
const FIT_SLACK: f64 = 1e-6;

/// Cut a run of lines (index `first + i`, length `lens[i]`, a hidden line
/// has length 0) into spans that each fit `limit(start)`, the room a span
/// starting at line `start` has, also splitting before any index in
/// `breaks`; a line longer than the limit gets a span of its own.
fn runs(
    first: usize,
    lens: &[f64],
    breaks: &BTreeSet<usize>,
    limit: impl Fn(usize) -> f64,
) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = first;
    let mut used = 0.0;
    for (i, &len) in lens.iter().enumerate() {
        let at = first + i;
        if at > start && (breaks.contains(&at) || used + len > limit(start) + FIT_SLACK) {
            out.push((start, at - 1));
            start = at;
            used = 0.0;
        }
        used += len;
    }
    if !lens.is_empty() {
        out.push((start, first + lens.len() - 1));
    }
    out
}

/// The manual breaks that split a direction: none when the sheet is fitted
/// to `fitted` pages that way (`0` means no limit), as Calc prints it.
fn manual(breaks: &BTreeSet<usize>, fitted: Option<u32>) -> &BTreeSet<usize> {
    static NONE: BTreeSet<usize> = BTreeSet::new();
    if fitted.is_some_and(|pages| pages > 0) { &NONE } else { breaks }
}

/// The narrowest page, in grid pixels, that holds columns `widths` on at
/// most `pages` pages, each column whole.
pub(crate) fn narrowest_page(widths: &[f64], pages: u32) -> f64 {
    let (mut low, mut high) = (0.0, widths.iter().sum::<f64>());
    for _ in 0..64 {
        let mid = (low + high) / 2.0;
        // Search without the allowance `runs` adds, so that it is still
        // there for the rounding of this width to a scale and back.
        if runs(0, widths, &BTreeSet::new(), |_| mid - FIT_SLACK).len() > pages as usize {
            low = mid;
        } else {
            high = mid;
        }
    }
    high
}

/// The pages `sheet` prints on: its printed range cut by the page's
/// printable area at the print scale, in Calc's default order (down the
/// first run of columns, then across). Empty for a sheet with nothing to
/// print. A sheet that fits is one page.
pub fn pages(sheet: &SheetModel) -> Vec<PageTile> {
    let Some((top, left, bottom, right)) = printed_range(sheet) else {
        return Vec::new();
    };
    let (bottom, right) = (bottom.max(top), right.max(left));
    let scale = print_scale(sheet);
    let (area_w_mm, area_h_mm) = sheet.page_setup.content_area_mm();
    // The area in grid pixels at 100%: content is drawn `scale` times as big
    // on paper, so `1/scale` as much of it fits.
    let (mut area_w, mut area_h) = (area_w_mm * PX_PER_MM / scale, area_h_mm * PX_PER_MM / scale);
    // Printed headings repeat the column letters at the top of every
    // page, a 12.8 pt strip, so a page holds that much less (#2749),
    // and the row numbers down its left, the row-header column the page
    // image draws (grid_render::render_page_png), so it holds that much
    // less width: two columns that just fit without it print apart (#2829).
    if sheet.print_headings {
        area_h -= PRINT_HEADING_HEIGHT;
        area_w -= ROW_HEADER_WIDTH;
    }
    if !(area_w > 0.0 && area_h > 0.0) {
        return vec![PageTile { row_start: top, row_end: bottom, col_start: left, col_end: right }];
    }
    let heights: Vec<f64> = (top..=bottom)
        .map(|r| if sheet.is_row_hidden(r) { 0.0 } else { sheet.row_height(r) })
        .collect();
    let widths: Vec<f64> = (left..=right)
        .map(|c| if sheet.is_col_hidden(c) { 0.0 } else { sheet.col_width(c) })
        .collect();
    // A page that starts below the print title rows repeats them at its
    // top, so it has that much less room for its own (#2922).
    let titles_h: f64 = sheet
        .print_title_rows
        .map_or(0.0, |(t0, t1)| (t0..=t1).filter(|&r| !sheet.is_row_hidden(r)).map(|r| sheet.row_height(r)).sum());
    let row_limit = |start: usize| if title_rows(sheet, start).is_some() { area_h - titles_h } else { area_h };
    let (wide, tall) = sheet.page_setup.fit_to_pages.unzip();
    let (row_runs, col_runs) = (
        runs(top, &heights, manual(&sheet.row_breaks, tall), row_limit),
        runs(left, &widths, manual(&sheet.col_breaks, wide), |_| area_w),
    );
    let mut out = Vec::with_capacity(row_runs.len() * col_runs.len());
    for &(col_start, col_end) in &col_runs {
        for &(row_start, row_end) in &row_runs {
            out.push(PageTile { row_start, row_end, col_start, col_end });
        }
    }
    out
}

/// The column spans the PDF export puts on pages of their own: as [`pages`]
/// cuts them, but with no room taken for printed headings, which the export
/// does not draw. Rows are left to Typst, which breaks its tables itself.
pub(crate) fn column_runs(sheet: &SheetModel, left: usize, right: usize) -> Vec<(usize, usize)> {
    let area_w = sheet.page_setup.content_area_mm().0 * PX_PER_MM / print_scale(sheet);
    let widths: Vec<f64> = (left..=right.max(left))
        .map(|c| if sheet.is_col_hidden(c) { 0.0 } else { sheet.col_width(c) })
        .collect();
    let area_w = if area_w > 0.0 { area_w } else { f64::INFINITY };
    let wide = sheet.page_setup.fit_to_pages.map(|(wide, _)| wide);
    runs(left, &widths, manual(&sheet.col_breaks, wide), |_| area_w)
}

/// The pages a workbook prints, in order: each visible sheet's [`pages`],
/// sheet by sheet in workbook order, as `(sheet index, page)`. A sheet
/// `hidden` marks (by index) prints nothing, and neither does an empty one.
pub fn workbook_pages<'a>(
    sheets: impl IntoIterator<Item = &'a SheetModel>,
    hidden: &[bool],
) -> Vec<(usize, PageTile)> {
    sheets
        .into_iter()
        .enumerate()
        .filter(|&(i, _)| hidden.get(i) != Some(&true))
        .flat_map(|(i, sheet)| pages(sheet).into_iter().map(move |tile| (i, tile)))
        .collect()
}

/// The print title rows (`SheetModel::print_title_rows`) a page whose
/// own rows start at `row_start` repeats above them: the titles, when
/// they end above that row, as Calc prints them (#2922). A page that
/// shows the title rows in their place, or starts above them, repeats
/// nothing.
pub fn title_rows(sheet: &SheetModel, row_start: usize) -> Option<(usize, usize)> {
    sheet.print_title_rows.filter(|&(_, last)| last < row_start)
}

/// Set `sheet` to print at 100%, dropping its print scale and fit to
/// page and nothing else. For the render lab's paged dump only, whose
/// LibreOffice reference is printed that way (lo_render.py's
/// `unscaled_copy`, #2922); the app's print and export keep both.
pub fn print_unscaled(sheet: &mut SheetModel) {
    sheet.page_setup.scale = 1.0;
    sheet.page_setup.fit_to_pages = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use suite_common_core::print::PageSetup;

    fn sheet(rows: usize, cols: usize, setup: PageSetup) -> SheetModel {
        let mut s = SheetModel::new("S", rows, cols, 0);
        for row in s.data.iter_mut().take(rows) {
            for cell in row.iter_mut().take(cols) {
                *cell = "x".into();
            }
        }
        s.page_setup = setup;
        s
    }

    #[test]
    fn a_workbook_prints_its_sheets_in_order() {
        let setup = PageSetup::default;
        let sheets = [sheet(3, 2, setup()), sheet(200, 3, setup()), sheet(4, 2, setup())];
        let got = workbook_pages(&sheets, &[false; 3]);
        let order: Vec<usize> = got.iter().map(|&(s, _)| s).collect();
        let tall = pages(&sheets[1]).len();
        assert!(tall > 1);
        let mut want = vec![0];
        want.extend(std::iter::repeat_n(1, tall));
        want.push(2);
        assert_eq!(order, want);
        let tiles: Vec<_> = got.iter().map(|&(_, t)| t).collect();
        assert_eq!(tiles, sheets.iter().flat_map(pages).collect::<Vec<_>>());
    }

    #[test]
    fn a_hidden_sheet_prints_no_page() {
        let sheets = [sheet(3, 2, PageSetup::default()), sheet(3, 2, PageSetup::default()), sheet(3, 2, PageSetup::default())];
        let order: Vec<usize> = workbook_pages(&sheets, &[false, true, false]).iter().map(|&(s, _)| s).collect();
        assert_eq!(order, [0, 2]);
        // A file whose visibility could not be read hides nothing.
        assert_eq!(workbook_pages(&sheets, &[]).len(), 3);
    }

    #[test]
    fn an_empty_sheet_prints_no_page() {
        let sheets = [SheetModel::new("Empty", 5, 4, 0), sheet(3, 2, PageSetup::default())];
        let order: Vec<usize> = workbook_pages(&sheets, &[false; 2]).iter().map(|&(s, _)| s).collect();
        assert_eq!(order, [1]);
    }

    #[test]
    fn print_unscaled_drops_only_the_scale_and_fit_to_page() {
        // #2922: the lab's LibreOffice reference prints at 100%
        // (lo_render.py's unscaled_copy), so the paged dump must too.
        let plain = PageSetup {
            size: suite_common_core::print::PageSize::Letter,
            orientation: suite_common_core::print::Orientation::Landscape,
            margin_top_mm: 19.0,
            margin_bottom_mm: 18.0,
            margin_left_mm: 7.0,
            margin_right_mm: 6.0,
            ..PageSetup::default()
        };
        let mut unscaled = sheet(130, 20, plain.clone());
        unscaled.row_breaks.insert(5);
        unscaled.col_breaks.insert(3);
        unscaled.print_title_rows = Some((3, 3));
        let want = pages(&unscaled);
        for (scale, fit_to_pages) in [(0.67, None), (1.0, Some((1, 0)))] {
            let mut s = unscaled.clone();
            s.page_setup = PageSetup { scale, fit_to_pages, ..plain.clone() };
            assert_ne!(pages(&s), want, "the file's setting changes the pages");
            print_unscaled(&mut s);
            assert_eq!(pages(&s), want);
            assert_eq!(s.page_setup, plain);
            assert_eq!((&s.row_breaks, &s.col_breaks), (&unscaled.row_breaks, &unscaled.col_breaks));
            assert_eq!(s.print_title_rows, Some((3, 3)));
        }
    }

    #[test]
    fn a_small_sheet_is_one_page() {
        let p = pages(&sheet(5, 4, PageSetup::default()));
        assert_eq!(p, vec![PageTile { row_start: 0, row_end: 4, col_start: 0, col_end: 3 }]);
    }

    #[test]
    fn an_empty_sheet_has_no_pages() {
        let s = SheetModel::new("S", 5, 4, 0);
        assert!(pages(&s).is_empty());
    }

    #[test]
    fn a_tall_sheet_runs_onto_more_pages_and_covers_every_row_once() {
        let p = pages(&sheet(200, 3, PageSetup::default()));
        assert!(p.len() > 1, "200 rows do not fit one A4 page: {p:?}");
        assert_eq!(p[0].row_start, 0);
        assert_eq!(p.last().unwrap().row_end, 199);
        for w in p.windows(2) {
            assert_eq!(w[1].row_start, w[0].row_end + 1, "no gap or overlap");
        }
    }

    #[test]
    fn print_title_rows_repeat_on_every_later_page_and_take_its_room() {
        // #2922, the Schedule of Musts' first sheet at 100%: A4 landscape
        // with 19 mm top and bottom margins is 650 px tall. Rows 1-4 are
        // 49, 61, 61 and 88 px, the rest 53; row 4 is the title row. Calc
        // prints rows 1-11 on page 1, then row 4 and ten rows on each page.
        let setup = PageSetup {
            orientation: suite_common_core::print::Orientation::Landscape,
            margin_top_mm: 19.0,
            margin_bottom_mm: 19.0,
            ..PageSetup::default()
        };
        let mut s = sheet(40, 2, setup);
        for (r, h) in [49.0, 61.0, 61.0, 88.0].into_iter().enumerate() {
            s.row_heights[r] = h;
        }
        for r in 4..40 {
            s.row_heights[r] = 53.0;
        }
        let rows = |s: &SheetModel| pages(s).iter().map(|t| (t.row_start, t.row_end)).collect::<Vec<_>>();
        assert_eq!(rows(&s)[..2], [(0, 10), (11, 22)], "without titles, page 2 holds twelve rows");
        s.print_title_rows = Some((3, 3));
        let with = rows(&s);
        assert_eq!(with[..3], [(0, 10), (11, 20), (21, 30)]);
        assert_eq!(title_rows(&s, 0), None, "page 1 shows the title row in its place");
        assert_eq!(title_rows(&s, 11), Some((3, 3)));
        // Titles above the printed range repeat on the first page too.
        s.print_area = Some((10, 0, 39, 1));
        assert_eq!(title_rows(&s, 10), Some((3, 3)));
        assert_eq!(rows(&s)[0], (10, 19), "ten 53 px rows fit under the 88 px title row");
    }

    #[test]
    fn printed_headings_take_a_row_from_every_page() {
        // #2749: 120 rows of 20 px on A4 portrait with 1 in top and bottom
        // margins. Calc fits the heading row and 45 rows on each page
        // (rows 1-45, 46-90, 91-120); without headings, 46 rows fit.
        let setup = PageSetup { margin_top_mm: 25.4, margin_bottom_mm: 25.4, ..PageSetup::default() };
        let mut s = sheet(120, 3, setup);
        let rows = |s: &SheetModel| pages(s).iter().map(|t| (t.row_start, t.row_end)).collect::<Vec<_>>();
        assert_eq!(rows(&s), vec![(0, 45), (46, 91), (92, 119)]);
        s.print_headings = true;
        assert_eq!(rows(&s), vec![(0, 44), (45, 89), (90, 119)]);
    }

    #[test]
    fn printed_headings_take_12_8_pt_not_a_grid_row() {
        // The paginated-margins fixture: 50 rows of 18 pt (24 px) on A4
        // with 0.5 in top and bottom margins leave 1026.5 px. Calc prints
        // the heading strip and 42 rows on the first page; a 20 px heading
        // row would push row 42 over.
        let setup = PageSetup { margin_top_mm: 12.7, margin_bottom_mm: 12.7, ..PageSetup::default() };
        let mut s = sheet(50, 3, setup);
        for r in 0..50 {
            s.set_row_height(r, 24.0);
        }
        s.print_headings = true;
        let rows: Vec<_> = pages(&s).iter().map(|t| (t.row_start, t.row_end)).collect();
        assert_eq!(rows, vec![(0, 41), (42, 49)]);
    }

    #[test]
    fn printed_headings_take_the_row_numbers_width_from_every_page() {
        // #2829, the paginated-columns fixture: columns 320, 299 and 425 px
        // wide on A4 portrait with openpyxl's 0.75 in side margins (about
        // 650 px across). A and B fit together, but not beside the printed
        // row numbers, so Calc prints A, B and C on a page each.
        let setup = PageSetup { margin_left_mm: 19.05, margin_right_mm: 19.05, ..PageSetup::default() };
        let mut s = sheet(40, 3, setup);
        s.col_widths[..3].copy_from_slice(&[320.0, 299.0, 425.0]);
        let cols = |s: &SheetModel| pages(s).iter().map(|t| (t.col_start, t.col_end)).collect::<Vec<_>>();
        assert_eq!(cols(&s), vec![(0, 1), (2, 2)]);
        s.print_headings = true;
        assert_eq!(cols(&s), vec![(0, 0), (1, 1), (2, 2)]);
    }

    #[test]
    fn a_smaller_print_scale_puts_more_rows_on_a_page() {
        let full = pages(&sheet(200, 3, PageSetup::default()));
        let small = pages(&sheet(200, 3, PageSetup { scale: 0.5, ..PageSetup::default() }));
        assert!(small.len() < full.len(), "{} vs {}", small.len(), full.len());
    }

    #[test]
    fn fit_to_one_page_is_one_page() {
        let setup = PageSetup { fit_to_pages: Some((1, 1)), ..PageSetup::default() };
        assert_eq!(pages(&sheet(200, 12, setup)).len(), 1);
    }

    #[test]
    fn pages_go_down_before_across() {
        let mut s = sheet(200, 12, PageSetup::default());
        for c in 0..12 {
            s.col_widths[c] = 200.0;
        }
        let p = pages(&s);
        let down = p.iter().take_while(|t| t.col_start == 0).count();
        assert!(down > 1 && p.len() > down, "{p:?}");
        assert_eq!(p[down].row_start, 0, "the next column run starts at the top");
        assert!(p[down].col_start > 0);
    }

    #[test]
    fn manual_row_and_column_breaks_split_even_when_lines_fit() {
        let mut s = sheet(10, 4, PageSetup::default());
        assert_eq!(pages(&s), vec![PageTile { row_start: 0, row_end: 9, col_start: 0, col_end: 3 }]);
        s.row_breaks.insert(4);
        s.col_breaks.insert(2);
        let p = pages(&s);
        assert_eq!(
            p,
            vec![
                PageTile { row_start: 0, row_end: 3, col_start: 0, col_end: 1 },
                PageTile { row_start: 4, row_end: 9, col_start: 0, col_end: 1 },
                PageTile { row_start: 0, row_end: 3, col_start: 2, col_end: 3 },
                PageTile { row_start: 4, row_end: 9, col_start: 2, col_end: 3 },
            ]
        );
    }

    /// As Calc prints: a manual break does not split a direction the sheet
    /// is fitted in, and still splits one it is not.
    #[test]
    fn a_fitted_direction_ignores_its_manual_breaks() {
        let tiles = |fit| {
            let mut s = sheet(10, 4, PageSetup { fit_to_pages: Some(fit), ..PageSetup::default() });
            s.row_breaks.insert(4);
            s.col_breaks.insert(2);
            let p = pages(&s);
            let cols = p.iter().filter(|t| t.row_start == 0).count();
            (p.len() / cols, cols, column_runs(&s, 0, 3).len())
        };
        // (pages down, pages across, the export's column runs)
        assert_eq!(tiles((1, 1)), (1, 1, 1));
        assert_eq!(tiles((1, 0)), (2, 1, 1));
        assert_eq!(tiles((0, 1)), (1, 2, 2));
        assert_eq!(tiles((2, 0)), (2, 1, 1));
        assert_eq!(tiles((0, 0)), (2, 2, 2));
    }

    /// The fitted scale fills the page exactly, and rounding can leave the
    /// room a hair narrower than the columns, which must not split them.
    #[test]
    fn columns_fitted_to_one_page_wide_never_spill_by_rounding() {
        // Past 500 px a column the 10% minimum scale stops the fit.
        for width in 60..500 {
            // 0.75 in side margins, openpyxl's default.
            let setup = PageSetup { margin_left_mm: 19.05, margin_right_mm: 19.05, fit_to_pages: Some((1, 0)), ..PageSetup::default() };
            let mut s = sheet(1, 12, setup);
            for (c, w) in s.col_widths[..12].iter_mut().enumerate() {
                *w = f64::from(width) + c as f64 / 7.0;
            }
            assert_eq!(column_runs(&s, 0, 11), [(0, 11)], "width {width}");
        }
    }

    /// Whole columns go on a page, so fitting to N pages wide can need a
    /// smaller scale than the total width alone does. Calc 26.2 prints
    /// these five on two pages.
    #[test]
    fn fit_to_two_pages_wide_keeps_to_two() {
        let mut s = sheet(5, 5, PageSetup { fit_to_pages: Some((2, 0)), ..PageSetup::default() });
        s.col_widths[..5].fill(355.0);
        assert_eq!(column_runs(&s, 0, 4), [(0, 2), (3, 4)]);
        assert_eq!(pages(&s).len(), 2);
    }

    /// The scale found for several pages wide must leave [`FIT_SLACK`] for
    /// the rounding on the way back to a page width, or the widest run
    /// splits and the sheet takes a page too many.
    #[test]
    fn columns_fitted_to_several_pages_wide_never_spill_by_rounding() {
        // 0.75 in side margins, openpyxl's default.
        let runs_and_pages = |sevenths: &[u32], wide: u32| {
            let setup = PageSetup { margin_left_mm: 19.05, margin_right_mm: 19.05, fit_to_pages: Some((wide, 0)), ..PageSetup::default() };
            let mut s = sheet(1, sevenths.len(), setup);
            for (c, &w) in sevenths.iter().enumerate() {
                s.col_widths[c] = f64::from(w) / 7.0;
            }
            (column_runs(&s, 0, sevenths.len() - 1).len(), pages(&s).len())
        };
        assert_eq!(runs_and_pages(&[2670, 955, 1028, 345, 1178, 2397, 2643, 1923], 2), (2, 2));
        // Sheets of 4 to 12 columns, 30 to 430 px wide, from a fixed seed.
        let mut seed = 1_u32;
        let mut next = |below: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) % below
        };
        for _ in 0..3000 {
            let sevenths: Vec<u32> = (0..4 + next(9)).map(|_| 210 + next(2800)).collect();
            for wide in [2, 3] {
                let (runs, pages) = runs_and_pages(&sevenths, wide);
                assert!(runs <= wide as usize && pages <= wide as usize, "{wide} wide, {sevenths:?}: {runs} runs, {pages} pages");
            }
        }
    }

    #[test]
    fn insert_and_delete_shift_manual_page_breaks() {
        let mut s = sheet(12, 6, PageSetup::default());
        s.row_breaks.insert(5);
        s.col_breaks.insert(3);
        s.insert_rows(2, 2);
        assert!(s.row_breaks.contains(&7) && !s.row_breaks.contains(&5));
        s.delete_rows(1, 2);
        assert!(s.row_breaks.contains(&5));
        s.insert_cols(1, 1);
        assert!(s.col_breaks.contains(&4));
        s.delete_cols(3, 2);
        assert!(s.col_breaks.contains(&3) && !s.col_breaks.contains(&4));
    }

    /// Synthetic: landscape at 67% with uniform 85 px rows (heights chosen so
    /// 11 fit; NOT measured from schedule-of-musts-2026). It pins that rows
    /// the page cannot hold move to the next page; it does not show the page
    /// model matches LibreOffice.
    #[test]
    fn tall_rows_at_a_reduced_scale_end_page_one_after_the_eleventh_row() {
        use suite_common_core::print::Orientation;
        let setup = PageSetup {
            orientation: Orientation::Landscape,
            margin_top_mm: 19.05,
            margin_bottom_mm: 19.05,
            margin_left_mm: 17.78,
            margin_right_mm: 17.78,
            scale: 0.67,
            ..PageSetup::default()
        };
        let mut s = sheet(30, 4, setup);
        // Area: (210 - 38.1) mm at 67% = ~970 px of rows; 11 x 85 fits, 12 do not.
        for r in 0..30 {
            s.row_heights[r] = 85.0;
        }
        let p = pages(&s);
        assert_eq!((p[0].row_start, p[0].row_end), (0, 10));
        assert_eq!(p[1].row_start, 11);
    }
}
