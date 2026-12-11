// paginate.rs — split a sheet's printed range into pages, as Calc prints it.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// GTK-free. The render lab's Tables dump uses it to write one image per
// printed page (#1619), so it can be compared with the pages LibreOffice's
// PDF has, instead of one used-range rectangle standing in for page 1.

use crate::export::{print_scale, printed_range};
use crate::sheet::{SheetModel, ROW_HEADER_WIDTH, ROW_HEIGHT};

/// Grid pixels (1/96 in) per millimetre.
const PX_PER_MM: f64 = 96.0 / 25.4;

/// One printed page: the inclusive row and column span it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageTile {
    pub row_start: usize,
    pub row_end: usize,
    pub col_start: usize,
    pub col_end: usize,
}

/// Cut a run of lines (index `first + i`, length `lens[i]`, a hidden line
/// has length 0) into spans that each fit `limit`; a line longer than
/// `limit` gets a span of its own.
fn runs(first: usize, lens: &[f64], limit: f64) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = first;
    let mut used = 0.0;
    for (i, &len) in lens.iter().enumerate() {
        let at = first + i;
        if at > start && used + len > limit {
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
    // page, a standard-height row, so a page holds one row fewer (#2749),
    // and the row numbers down its left, the row-header column the page
    // image draws (grid_render::render_page_png), so it holds that much
    // less width: two columns that just fit without it print apart (#2829).
    if sheet.print_headings {
        area_h -= ROW_HEIGHT;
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
    let (row_runs, col_runs) = (runs(top, &heights, area_h), runs(left, &widths, area_w));
    let mut out = Vec::with_capacity(row_runs.len() * col_runs.len());
    for &(col_start, col_end) in &col_runs {
        for &(row_start, row_end) in &row_runs {
            out.push(PageTile { row_start, row_end, col_start, col_end });
        }
    }
    out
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
}
