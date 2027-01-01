// table_style.rs — table styles: a header, bands and a total row for a
// range of cells, in one of the suite's themes.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// docs/DESIGN-UI.md, "Table styles (banded rows, header emphasis) as named
// presets, built on the cell-style model". A style is ordinary cell
// formatting (fill, colour, bold, borders), so every file format keeps it
// and any cell can still be changed afterwards. Its colours are the suite's
// (`suite_common_core::themes`), which is also how a later style, or none,
// knows what an earlier one put there and leaves the author's own bold and
// borders alone.

use crate::sheet::{BorderStyle, CellBorder, SheetModel};
use crate::style::{CellStyle, Rgb};
use suite_common_core::themes::{SuiteTheme, THEMES};

/// Which parts of the table the style sets off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableParts {
    pub header: bool,
    pub bands: bool,
    pub total: bool,
}

impl Default for TableParts {
    fn default() -> Self {
        TableParts { header: true, bands: true, total: false }
    }
}

type Range = (usize, usize, usize, usize);

fn color(hex: &str) -> Rgb {
    Rgb::from_hex(hex).unwrap_or(Rgb(0, 0, 0))
}

/// The table a style is for: the selection, or when that is one cell, the
/// block of filled cells around it (Excel's current region). Never past the
/// last cell with anything in it, so a whole column selected is its data.
/// `None` where there is nothing to style.
pub fn target(sheet: &SheetModel) -> Option<Range> {
    let (rows, cols) = sheet.used_extent().map(|(r, c)| (r + 1, c + 1))?;
    let (mut r0, mut c0, mut r1, mut c1) = sheet.selection_block();
    if sheet.has_range_selection() {
        (r1, c1) = (r1.min(rows - 1), c1.min(cols - 1));
        return (r0 <= r1 && c0 <= c1).then_some((r0, c0, r1, c1));
    }
    let filled = |r: usize, c: usize| r < rows && c < cols && !sheet.cell(r, c).is_empty();
    loop {
        // The ring around the block, corners included.
        let (top, left) = (r0.saturating_sub(1), c0.saturating_sub(1));
        let across = |r: usize| (left..=c1 + 1).any(|c| filled(r, c));
        let down = |c: usize| (top..=r1 + 1).any(|r| filled(r, c));
        let grown = (
            if r0 > 0 && across(r0 - 1) { r0 - 1 } else { r0 },
            if c0 > 0 && down(c0 - 1) { c0 - 1 } else { c0 },
            if across(r1 + 1) { r1 + 1 } else { r1 },
            if down(c1 + 1) { c1 + 1 } else { c1 },
        );
        if grown == (r0, c0, r1, c1) {
            break;
        }
        (r0, c0, r1, c1) = grown;
    }
    // Started on an empty cell beside a table: its empty edge is not part
    // of the table.
    while r0 < r1 && (c0..=c1).all(|c| !filled(r0, c)) {
        r0 += 1;
    }
    while r1 > r0 && (c0..=c1).all(|c| !filled(r1, c)) {
        r1 -= 1;
    }
    while c0 < c1 && (r0..=r1).all(|r| !filled(r, c0)) {
        c0 += 1;
    }
    while c1 > c0 && (r0..=r1).all(|r| !filled(r, c1)) {
        c1 -= 1;
    }
    (r0..=r1).any(|r| (c0..=c1).any(|c| filled(r, c))).then_some((r0, c0, r1, c1))
}

/// The table style the table at the selection has, and which parts of it,
/// so a chooser opens on it. `None` for a table without one.
pub fn current(sheet: &SheetModel) -> Option<(&'static SuiteTheme, TableParts)> {
    let (r0, c0, r1, _) = target(sheet)?;
    let look = |r: usize| (&sheet.styles[r][c0], &sheet.borders[r][c0]);
    THEMES.iter().find_map(|t| {
        let ruled = |r: usize| look(r).1.color == color(t.accent).to_f64();
        let header = look(r0).0.fill == Some(color(t.strong));
        let total = r1 > r0 && look(r1).0.bold && look(r1).0.color == Some(color(t.strong)) && ruled(r1);
        let bands = (r0..=r1 - usize::from(total)).any(|r| look(r).0.fill == Some(color(t.tint)));
        (header || bands || total).then_some((t, TableParts { header, bands, total }))
    })
}

/// The parts to offer for a table that has no style yet: a total row when
/// its last row sums the ones above it. `input` is what a cell holds as
/// typed, formulas included.
pub fn suggested(sheet: &SheetModel, input: impl Fn(usize, usize) -> String) -> TableParts {
    let sums = |v: String| {
        let v = v.to_ascii_uppercase();
        v.starts_with("=SUM(") || v.starts_with("=SUBTOTAL(")
    };
    let total = target(sheet).is_some_and(|(r0, c0, r1, c1)| r1 > r0 && (c0..=c1).any(|c| sums(input(r1, c))));
    TableParts { total, ..Default::default() }
}

/// Whether a cell is dressed as some theme's header or total.
fn emphasised(s: &CellStyle) -> bool {
    s.bold && THEMES.iter().any(|t| s.color == Some(color(t.strong)) || (s.fill == Some(color(t.strong)) && s.color == Some(Rgb(255, 255, 255))))
}

/// `style` and `border` without what a table style put there.
fn bare(style: &CellStyle, border: &CellBorder) -> (CellStyle, CellBorder) {
    let mut s = style.clone();
    if emphasised(&s) {
        s.bold = false;
        s.color = None;
    }
    if THEMES.iter().any(|t| s.fill == Some(color(t.strong)) || s.fill == Some(color(t.tint))) {
        s.fill = None;
    }
    if THEMES.iter().any(|t| s.color == Some(color(t.ink))) {
        s.color = None;
    }
    let ours = THEMES.iter().any(|t| border.color == color(t.accent).to_f64());
    (s, if ours { CellBorder::none() } else { border.clone() })
}

/// The look of the cell in row `row` of a table `rows` tall, in `theme`
/// (`None`: no table style), from the one it has.
pub fn cell_look(theme: Option<&SuiteTheme>, parts: TableParts, row: usize, rows: usize, style: &CellStyle, border: &CellBorder) -> (CellStyle, CellBorder) {
    let (mut s, mut b) = bare(style, border);
    let Some(t) = theme else { return (s, b) };
    let last = row + 1 == rows;
    let header = parts.header && row == 0;
    let total = parts.total && last && !header;
    if header {
        s.fill = Some(color(t.strong));
        s.color = Some(Rgb(255, 255, 255));
        s.bold = true;
    } else if total {
        // Its deep colour needs the pale fill to read in the dark style.
        s.fill = Some(color(t.tint));
        s.color = Some(color(t.strong));
        s.bold = true;
    } else {
        // The first row of data is plain, the next is banded.
        let nth = row - usize::from(parts.header);
        // A fill of the author's own, a highlighted cell, stays.
        if parts.bands && nth % 2 == 1 && s.fill.is_none() {
            s.fill = Some(color(t.tint));
            // Dark text on the pale band, in the dark style too.
            s.color = s.color.or(Some(color(t.ink)));
        }
    }
    let rule = |b: &mut CellBorder| b.color = color(t.accent).to_f64();
    if last {
        b.bottom = BorderStyle::Medium;
        rule(&mut b);
    }
    if total {
        b.top = BorderStyle::Solid;
        rule(&mut b);
    }
    (s, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::WorkbookController;

    /// A 5x3 table at B2, with a note apart from it at F9.
    fn workbook() -> WorkbookController {
        let mut c = WorkbookController::new(20, 10).unwrap();
        for r in 1..=5 {
            for col in 1..=3 {
                c.edit_cell(r, col, format!("{r}{col}"));
            }
        }
        c.edit_cell(8, 5, "note");
        c
    }

    fn select(c: &WorkbookController, (r0, c0): (usize, usize), (r1, c1): (usize, usize)) {
        let state = c.state.borrow();
        let mut s = state.sheet_mut();
        (s.selected_row, s.selected_col, s.sel_end_row, s.sel_end_col) = (r0, c0, r1, c1);
    }

    fn at(c: &WorkbookController, r: usize, col: usize) -> (CellStyle, CellBorder) {
        let state = c.state.borrow();
        let s = state.sheet();
        (s.styles[r][col].clone(), s.borders[r][col].clone())
    }

    fn reach(c: &WorkbookController) -> Option<Range> {
        target(&c.state.borrow().sheet())
    }

    #[test]
    fn one_cell_stands_for_the_table_around_it() {
        let c = workbook();
        for cell in [(1, 1), (3, 2), (5, 3), (6, 4), (0, 0)] {
            select(&c, cell, cell);
            assert_eq!(reach(&c), Some((1, 1, 5, 3)), "{cell:?}");
        }
        select(&c, (15, 8), (15, 8));
        assert_eq!(reach(&c), None, "nothing around it");
        select(&c, (2, 1), (3, 2));
        assert_eq!(reach(&c), Some((2, 1, 3, 2)), "a selection is taken as it is");
        select(&c, (0, 2), (19, 2));
        assert_eq!(reach(&c), Some((0, 2, 8, 2)), "a whole column ends with the data");
        assert_eq!(reach(&WorkbookController::new(4, 4).unwrap()), None);
    }

    #[test]
    fn a_style_is_one_undo_step_over_the_table() {
        let mut c = workbook();
        select(&c, (3, 2), (3, 2));
        let before: Vec<_> = (0..7).map(|r| at(&c, r, 2)).collect();
        let t = &THEMES[2];
        assert!(c.apply_table_style(Some(t), TableParts { header: true, bands: true, total: true }));
        let (header, _) = at(&c, 1, 1);
        assert_eq!((header.fill, header.color, header.bold), (Some(color(t.strong)), Some(Rgb(255, 255, 255)), true));
        let fills: Vec<Option<Rgb>> = (2..=5).map(|r| at(&c, r, 1).0.fill).collect();
        assert_eq!(fills, [None, Some(color(t.tint)), None, Some(color(t.tint))], "bands start on the second row of data; the total is filled too");
        let (total, border) = at(&c, 5, 3);
        assert!(total.bold && total.color == Some(color(t.strong)));
        assert_eq!((border.top, border.bottom), (BorderStyle::Solid, BorderStyle::Medium));
        assert!(at(&c, 8, 5).0.is_default(), "nothing past the table changes");
        assert_eq!(c.undo_description(), Some("Table Style"));
        assert!(c.undo());
        assert_eq!((0..7).map(|r| at(&c, r, 2)).collect::<Vec<_>>(), before);
    }

    /// Trying every style, then none, is as if none had been tried, and the
    /// author's own bold, colour and border come through.
    #[test]
    fn a_style_leaves_nothing_of_the_one_before() {
        let mut c = workbook();
        select(&c, (3, 2), (3, 2));
        c.format_selection("Mine", |s| (s.bold, s.italic, s.color) = (true, true, Some(Rgb(1, 2, 3))));
        c.border_selection(crate::controller::BorderPreset::All, BorderStyle::Dashed, (1.0, 0.0, 0.0));
        let all = |c: &WorkbookController| -> Vec<_> { (0..8).flat_map(|r| (0..6).map(move |col| (r, col))).map(|(r, col)| at(c, r, col)).collect() };
        let before = all(&c);
        for (i, t) in THEMES.iter().enumerate() {
            let parts = TableParts { header: i % 2 == 0, bands: i % 3 != 0, total: i % 2 == 1 };
            c.apply_table_style(Some(t), parts);
            let (mine, border) = at(&c, 3, 2);
            assert!(mine.bold && mine.italic && mine.color == Some(Rgb(1, 2, 3)));
            assert_eq!(border.top, BorderStyle::Dashed);
            let mut fresh = workbook();
            select(&fresh, (3, 2), (3, 2));
            fresh.apply_table_style(Some(t), parts);
            assert_eq!(at(&c, 5, 1), at(&fresh, 5, 1), "{}: no trace of the last style", t.name);
            assert_eq!(at(&c, 1, 1), at(&fresh, 1, 1), "{}", t.name);
        }
        c.apply_table_style(None, TableParts::default());
        assert_eq!(all(&c), before);
    }

    #[test]
    fn the_style_a_table_has_is_known_again() {
        let mut c = workbook();
        select(&c, (3, 2), (3, 2));
        assert_eq!(current(&c.state.borrow().sheet()), None);
        for t in &THEMES {
            for parts in [TableParts::default(), TableParts { header: false, bands: true, total: true }, TableParts { header: true, bands: false, total: true }] {
                c.apply_table_style(Some(t), parts);
                assert_eq!(current(&c.state.borrow().sheet()), Some((t, parts)), "{}", t.name);
            }
        }
        c.apply_table_style(None, TableParts::default());
        assert_eq!(current(&c.state.borrow().sheet()), None);
    }

    #[test]
    fn a_summed_last_row_is_offered_as_a_total() {
        let mut c = workbook();
        select(&c, (3, 2), (3, 2));
        let (_, _, last, _) = target(&c.state.borrow().sheet()).unwrap();
        c.edit_cell(last, 2, "9");
        assert!(!c.suggested_table_parts().total);
        c.edit_cell(last, 2, "=sum(C2:C3)");
        assert!(c.suggested_table_parts().total);
    }

    #[test]
    fn an_empty_sheet_has_nothing_to_style() {
        let mut c = WorkbookController::new(4, 4).unwrap();
        assert!(!c.apply_table_style(Some(&THEMES[0]), TableParts::default()));
        assert!(!c.can_undo());
    }

    #[test]
    fn a_style_survives_xlsx() {
        let mut c = workbook();
        select(&c, (3, 2), (3, 2));
        c.apply_table_style(Some(&THEMES[6]), TableParts { header: true, bands: true, total: true });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.xlsx");
        let sheets: Vec<SheetModel> = c.state.borrow().sheets.iter().map(|s| s.borrow().clone()).collect();
        crate::io::save_sheets_to_xlsx(path.to_str().unwrap(), &sheets).unwrap();
        let (_, back) = crate::io::load_xlsx_workbook(path.to_str().unwrap()).unwrap();
        for r in 1..=5 {
            let (style, border) = at(&c, r, 2);
            let got = &back[0].styles[r][2];
            assert_eq!((got.fill, got.color, got.bold), (style.fill, style.color, style.bold), "row {r}");
            let edges = &back[0].borders[r][2];
            assert_eq!((&edges.top, &edges.bottom), (&border.top, &border.bottom), "row {r}");
        }
    }
}
