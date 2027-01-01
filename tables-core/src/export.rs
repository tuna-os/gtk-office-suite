// export.rs — Typst export for Tables.
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::engine::TablesEngine;
use crate::sheet::SheetModel;

/// Export spreadsheet to Typst source (table format).
pub fn to_typst(ss: &TablesEngine) -> String {
    typst_table(&ss.to_grid())
}

/// Like [`to_typst`], bounded to a print area (#113) — `None` exports
/// the whole grid, same as `to_typst`.
pub fn to_typst_range(ss: &TablesEngine, range: Option<(usize, usize, usize, usize)>) -> String {
    match range {
        Some(r) => typst_table(&ss.to_grid_range(r)),
        None => to_typst(ss),
    }
}

/// Typst `#set page(...)` directive for a page setup (#113) — width/
/// height already account for orientation via `page_dimensions_mm`.
fn typst_page_directive(setup: &suite_common_core::print::PageSetup) -> String {
    let (w, h) = setup.page_dimensions_mm();
    format!(
        "#set page(width: {w}mm, height: {h}mm, margin: (top: {top}mm, bottom: {bottom}mm, left: {left}mm, right: {right}mm))\n",
        top = setup.margin_top_mm,
        bottom = setup.margin_bottom_mm,
        left = setup.margin_left_mm,
        right = setup.margin_right_mm,
    )
}

/// Like [`to_typst_range`], with an explicit page setup (#113) prepended
/// as a Typst `#set page(...)` directive.
pub fn to_typst_with_setup(
    ss: &TablesEngine,
    range: Option<(usize, usize, usize, usize)>,
    setup: &suite_common_core::print::PageSetup,
) -> String {
    format!("{}{}", typst_page_directive(setup), to_typst_range(ss, range))
}

/// Like [`to_pdf_range`], with an explicit page setup (#113).
pub fn to_pdf_with_setup(
    ss: &TablesEngine,
    range: Option<(usize, usize, usize, usize)>,
    setup: &suite_common_core::print::PageSetup,
    output_path: &str,
) -> Result<(), String> {
    suite_export::compile_pdf_to_file(&to_typst_with_setup(ss, range, setup), output_path)
}

/// The cells a sheet prints, `(top, left, bottom, right)` inclusive: its
/// print area, or else its used range and the empty cells painted past it,
/// as Calc prints it. `None` for an
/// empty sheet with no print area.
pub fn printed_range(sheet: &SheetModel) -> Option<(usize, usize, usize, usize)> {
    sheet
        .print_area
        .or_else(|| sheet.painted_extent().map(|(r, c)| (0, 0, r, c)))
}

/// Pixels on the grid (1/96 in) to millimetres on paper.
const MM_PER_PX: f64 = 25.4 / 96.0;
/// Points (1/72 in) per grid pixel.
const PT_PER_PX: f64 = 72.0 / 96.0;

/// The rows and columns of `range` that print: hidden ones don't.
fn printed_rows_cols(sheet: &SheetModel, range: (usize, usize, usize, usize)) -> (Vec<usize>, Vec<usize>) {
    let (top, left, bottom, right) = range;
    let rows = (top..=bottom.max(top)).filter(|&r| !sheet.is_row_hidden(r)).collect();
    let cols = (left..=right.max(left)).filter(|&c| !sheet.is_col_hidden(c)).collect();
    (rows, cols)
}

/// The size `range` prints at 100%, in millimetres: its visible columns'
/// widths by its visible rows' heights.
pub fn printed_size_mm(sheet: &SheetModel, range: (usize, usize, usize, usize)) -> (f64, f64) {
    let (rows, cols) = printed_rows_cols(sheet, range);
    let w: f64 = cols.iter().map(|&c| sheet.col_width(c)).sum();
    let h: f64 = rows.iter().map(|&r| sheet.row_height(r)).sum();
    (w * MM_PER_PX, h * MM_PER_PX)
}

/// The scale the sheet prints at: its page setup's scale, or the scale
/// that fits its printed range to the pages its fit-to-page asks for.
pub fn print_scale(sheet: &SheetModel) -> f64 {
    printed_range(sheet).map_or_else(|| sheet.page_setup.print_scale_for(0.0, 0.0), |range| print_scale_of(sheet, range))
}

/// [`print_scale`] for a `range` other than the sheet's printed one.
pub fn print_scale_of(sheet: &SheetModel, range: (usize, usize, usize, usize)) -> f64 {
    let (w, h) = printed_size_mm(sheet, range);
    let scale = sheet.page_setup.print_scale_for(w, h);
    // Whole columns go on a page (#2839), so fitting to several pages wide
    // can need them smaller than their total width alone does.
    let Some((wide @ 2.., _)) = sheet.page_setup.fit_to_pages else {
        return scale;
    };
    let widths: Vec<f64> = printed_rows_cols(sheet, range).1.iter().map(|&c| sheet.col_width(c)).collect();
    let page = crate::paginate::narrowest_page(&widths, wide) * MM_PER_PX;
    let (area_w, _) = sheet.page_setup.content_area_mm();
    if page > 0.0 && area_w > 0.0 {
        scale.min(area_w / page).max(suite_common_core::print::MIN_PRINT_SCALE)
    } else {
        scale
    }
}

/// Typst source for printing `sheet`, the engine's active sheet: the
/// printed range with its column widths, text and padding all at the
/// sheet's print scale, under its page setup. Hidden rows and columns are
/// left out, as a print leaves them out. Columns that do not fit across one
/// page follow on later pages (#2839), down and then across as Calc prints.
pub fn to_typst_for_sheet(ss: &TablesEngine, sheet: &SheetModel) -> String {
    to_typst_for_sheet_in(ss, sheet, &crate::header_footer::PrintContext::now(&sheet.name))
}

/// [`to_typst_for_sheet`] with the header and footer fields (date, time,
/// sheet and file name) given.
pub fn to_typst_for_sheet_in(ss: &TablesEngine, sheet: &SheetModel, ctx: &crate::header_footer::PrintContext) -> String {
    let setup = &sheet.page_setup;
    let mut out = typst_page_directive(setup);
    // The sheet's header and footer, in the page's top and bottom margins
    // on every page (#2901).
    let furniture: Vec<String> = [("header", &sheet.print_header), ("footer", &sheet.print_footer)]
        .into_iter()
        .filter_map(|(slot, code)| crate::header_footer::to_typst(code, ctx).map(|t| format!("{slot}: {t}")))
        .collect();
    if !furniture.is_empty() {
        out.push_str(&format!("#set page({})\n", furniture.join(", ")));
    }
    let Some(range) = printed_range(sheet) else {
        return out;
    };
    let scale = print_scale(sheet);
    let (rows, cols) = printed_rows_cols(sheet, range);
    // Print title rows (#2922) repeat at the top of every page, as a
    // repeating table header: in their place when the printed rows hold
    // them (Typst repeats a header from where it stands onwards), or
    // first when they lie above the printed range.
    let titles: Vec<usize> = sheet
        .print_title_rows
        .map(|(t0, t1)| (t0..=t1).filter(|&r| !sheet.is_row_hidden(r)).collect())
        .unwrap_or_default();
    out.push_str(&format!(
        "#set text(size: {})\n#set table(inset: {})\n",
        typst_pt(sheet.default_font_size * scale),
        typst_pt(5.0 * scale),
    ));
    // They repeat only where they fit on a page (#2984). Typst does not
    // break a header: one taller than the page is laid out whole on every
    // page, running off its foot, with one row of the sheet under it and
    // out of sight, so the pages and the work grow with the rows times the
    // title rows. Title rows that do not fit are rows like the others:
    // they print once, where they stand, and break over pages. Only Typst
    // knows how tall they are (a row is as tall as its wrapped text), so
    // it measures them, the same rows in the same columns, which it allows
    // only in a context.
    let table = if titles.is_empty() {
        "#table("
    } else {
        let (_, area_h) = setup.content_area_mm();
        out.push_str(&format!(
            "#let print-titles(columns, ..rows) = if measure(table(columns: columns, ..rows)).height < {} {{ (table.header(..rows),) }} else {{ rows.pos() }}\n",
            typst_pt(area_h / MM_PER_PX * PT_PER_PX),
        ));
        "#context table("
    };
    let groups = crate::paginate::column_runs(sheet, range.1, range.3)
        .into_iter()
        .map(|(first, last)| cols.iter().copied().filter(|c| (first..=last).contains(c)).collect::<Vec<_>>())
        // Calc prints no page for a run with nothing in it.
        .filter(|group| group.iter().any(|&c| rows.iter().any(|&r| !ss.cell(r, c).is_empty())));
    for (page, cols) in groups.enumerate() {
        if page > 0 {
            out.push_str("#pagebreak()\n");
        }
        let widths: Vec<String> = cols
            .iter()
            .map(|&c| typst_pt(sheet.col_width(c) * PT_PER_PX * scale))
            .collect();
        out.push_str(&format!("{table}\n  columns: ({},),\n", widths.join(", ")));
        let row_cells = |r: usize| {
            // Each value as the grid shows it, in the cell's format (#3650).
            let shown = |c: usize| {
                let value = ss.cell(r, c);
                match sheet.formats.get(r).and_then(|row| row.get(c)) {
                    Some(format) => format.format(&value),
                    None => value,
                }
            };
            let cells: Vec<String> = cols.iter().map(|&c| escape_typst_cell(&shown(c))).collect();
            format!("[{}],", cells.join("], ["))
        };
        let header = |rows: &[usize]| {
            format!("  ..print-titles(({},),\n{}  ),\n", widths.join(", "), rows.iter().map(|&r| format!("    {}\n", row_cells(r))).collect::<String>())
        };
        let in_place = !titles.is_empty() && titles.iter().all(|t| rows.contains(t));
        if !in_place && !titles.is_empty() && titles.iter().all(|&t| t < range.0) {
            out.push_str(&header(&titles));
        }
        for &r in &rows {
            if in_place && titles.contains(&r) {
                if r == titles[0] {
                    out.push_str(&header(&titles));
                }
                continue;
            }
            out.push_str("  ");
            out.push_str(&row_cells(r));
            out.push('\n');
        }
        out.push_str(")\n");
    }
    out
}

/// Export `sheet` to PDF at its print scale and page setup — see
/// [`to_typst_for_sheet`].
pub fn to_pdf_for_sheet(ss: &TablesEngine, sheet: &SheetModel, output_path: &str) -> Result<(), String> {
    suite_export::compile_pdf_to_file(&to_typst_for_sheet(ss, sheet), output_path)
}

/// A length in points, as Typst writes one.
fn typst_pt(pt: f64) -> String {
    format!("{}pt", (pt * 100.0).round() / 100.0)
}

/// Escape a table cell so that its content is literal text, never Typst
/// markup (#2839): `@`, `<`, `*`, `//`, a leading `-` or `1.` and the rest
/// all start with ASCII punctuation, and a backslash before any of it
/// prints the character itself. Spaces and line breaks are left as they are.
pub fn escape_typst_cell(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn typst_table(grid: &[Vec<String>]) -> String {
    let columns = grid.iter().map(Vec::len).max().unwrap_or(0).max(1);
    let mut out = format!("#table(\n  columns: {columns},\n");
    for row in grid {
        out.push_str("  [");
        let cells: Vec<String> = row.iter().map(|s| escape_typst_cell(s)).collect();
        out.push_str(&cells.join("], ["));
        out.push_str("],\n");
    }
    out.push_str(")\n");
    out
}

/// Export to PDF via the in-process Typst engine.
pub fn to_pdf(ss: &TablesEngine, output_path: &str) -> Result<(), String> {
    suite_export::compile_pdf_to_file(&to_typst(ss), output_path)
}

/// Like [`to_pdf`], bounded to a print area (#113).
pub fn to_pdf_range(
    ss: &TablesEngine,
    range: Option<(usize, usize, usize, usize)>,
    output_path: &str,
) -> Result<(), String> {
    suite_export::compile_pdf_to_file(&to_typst_range(ss, range), output_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_typst_range_with_none_matches_the_whole_grid() {
        let mut e = TablesEngine::new(3, 3).unwrap();
        e.set_cell_text(0, 0, "a").unwrap();
        e.set_cell_text(2, 2, "z").unwrap();
        assert_eq!(to_typst_range(&e, None), to_typst(&e));
    }

    /// Print title rows (#2922) become a repeating table header: where
    /// they stand when the sheet prints them, first when they lie above
    /// the print area, and nowhere when the sheet has none.
    #[test]
    fn print_title_rows_repeat_as_a_table_header() {
        let mut ss = TablesEngine::new(6, 1).unwrap();
        let mut sheet = SheetModel::new("Sheet1", 6, 1, 0);
        for (r, row) in sheet.data.iter_mut().enumerate() {
            ss.set_cell_text(r, 0, &format!("r{r}")).unwrap();
            row[0] = format!("r{r}");
        }
        let plain = to_typst_for_sheet(&ss, &sheet);
        assert!(!plain.contains("table.header"), "{plain}");

        sheet.print_title_rows = Some((1, 1));
        let src = to_typst_for_sheet(&ss, &sheet);
        let at = |needle: &str| src.find(needle).unwrap_or_else(|| panic!("{needle} in {src}"));
        assert!(at("[r0]") < at("..print-titles(("), "{src}");
        assert!(at("..print-titles((") < at("[r1]") && at("[r1]") < at("[r2]"), "{src}");
        assert_eq!(src.matches("[r1]").count(), 1, "{src}");

        sheet.print_area = Some((3, 0, 5, 0));
        let src = to_typst_for_sheet(&ss, &sheet);
        let at = |needle: &str| src.find(needle).unwrap_or_else(|| panic!("{needle} in {src}"));
        assert!(at("..print-titles((") < at("[r1]") && at("[r1]") < at("[r3]"), "{src}");
        assert!(!src.contains("[r0]") && !src.contains("[r2]"), "{src}");
        let dir = tempfile::tempdir().unwrap();
        suite_export::compile_pdf_to_file(&src, dir.path().join("titles.pdf").to_str().unwrap()).expect("a header Typst compiles");
    }

    /// Title rows repeat only where they fit on a page (#2984). Typst lays
    /// a header taller than the page out whole on every page, with one row
    /// of the sheet under it: 600 title rows over 600 more took 4 GB and
    /// aborted. They print once instead, as rows like the others, so the
    /// sheet takes the pages it takes without them. One row is enough to
    /// be taller than a page when its text is long, which only Typst can
    /// tell.
    #[test]
    fn print_title_rows_taller_than_a_page_do_not_repeat() {
        let pages = |first: &str, titles: Option<(usize, usize)>| {
            let mut ss = TablesEngine::new(120, 1).unwrap();
            let mut sheet = SheetModel::new("Sheet1", 120, 1, 0);
            for (r, row) in sheet.data.iter_mut().enumerate() {
                let text = if r == 0 { first.to_string() } else { format!("r{r}") };
                ss.set_cell_text(r, 0, &text).unwrap();
                row[0] = text;
            }
            sheet.print_title_rows = titles;
            let pdf = suite_export::compile_pdf(&to_typst_for_sheet(&ss, &sheet)).expect("the sheet compiles");
            let marker = b"/Type/Page";
            pdf.windows(marker.len() + 1).filter(|w| w.starts_with(marker) && w[marker.len()] != b's').count()
        };
        let plain = pages("r0", None);
        assert!(plain > 1, "the sheet takes more than a page: {plain}");
        assert!(pages("r0", Some((0, 19))) > plain, "title rows that fit repeat, and take room on every page");
        assert_eq!(pages("r0", Some((0, 59))), plain, "sixty title rows are taller than the page");
        let long = "word ".repeat(2000);
        assert_eq!(pages(&long, Some((0, 0))), pages(&long, None), "one title row of long text is taller than the page");
    }

    #[test]
    fn to_typst_range_bounds_to_the_print_area() {
        let mut e = TablesEngine::new(4, 4).unwrap();
        e.set_cell_text(0, 0, "in").unwrap();
        e.set_cell_text(3, 3, "out").unwrap();
        let bounded = to_typst_range(&e, Some((0, 0, 1, 1)));
        assert!(bounded.contains("in"));
        assert!(!bounded.contains("out"));
        // 2x2 range -> 2 table rows, not the full 4.
        assert_eq!(bounded.matches("],\n").count(), 2);
    }

    #[test]
    fn to_typst_with_setup_prepends_a_page_directive() {
        use suite_common_core::print::{Orientation, PageSetup};
        let mut e = TablesEngine::new(2, 2).unwrap();
        e.set_cell_text(0, 0, "hi").unwrap();
        let landscape = PageSetup { orientation: Orientation::Landscape, ..PageSetup::default() };
        let out = to_typst_with_setup(&e, None, &landscape);
        assert!(out.starts_with("#set page("));
        // Landscape A4: 297mm wide, 210mm tall (swapped from portrait).
        assert!(out.contains("width: 297"));
        assert!(out.contains("height: 210"));
        assert!(out.contains("#table("), "table body still present after the directive");
    }

    #[test]
    fn typst_table_emits_cells_in_row_major_order() {
        let mut e = TablesEngine::new(2, 2).unwrap();
        e.set_cell_text(0, 0, "r1c1").unwrap();
        e.set_cell_text(0, 1, "r1c2").unwrap();
        e.set_cell_text(1, 0, "r2c1").unwrap();
        e.set_cell_text(1, 1, "r2c2").unwrap();
        let out = to_typst(&e);
        // Cells stay in row-major order even though the column count is
        // currently wrong (see issue #176).
        assert!(
            out.contains("[r1c1], [r1c2],"),
            "row 1 not row-major: {out}"
        );
        assert!(
            out.contains("[r2c1], [r2c2],"),
            "row 2 not row-major: {out}"
        );
    }

    #[test]
    fn typst_table_single_cell_grid_is_a_valid_table() {
        let mut e = TablesEngine::new(1, 1).unwrap();
        e.set_cell_text(0, 0, "solo").unwrap();
        let out = to_typst(&e);
        assert!(out.starts_with("#table("), "missing table header: {out}");
        assert!(out.contains("[solo]"), "cell missing: {out}");
        assert!(
            out.trim_end().ends_with(')'),
            "missing closing paren: {out}"
        );
    }

    /// #176: multi-column grids declare the real column count (it used to
    /// be hardcoded to 1, so every sheet exported as a single column).
    #[test]
    fn typst_table_multi_column_grid_declares_real_column_count() {
        let mut e = TablesEngine::new(2, 3).unwrap();
        e.set_cell_text(0, 0, "r1c1").unwrap();
        e.set_cell_text(0, 1, "r1c2").unwrap();
        e.set_cell_text(0, 2, "r1c3").unwrap();
        e.set_cell_text(1, 0, "r2c1").unwrap();
        let out = to_typst(&e);
        assert!(
            out.contains("columns: 3"),
            "typst export bug #176: multi-column grid emitted as single column — got {out:?}"
        );
    }

    #[test]
    fn escape_typst_cell_escapes_special_characters() {
        assert_eq!(escape_typst_cell("hello"), "hello");
        assert_eq!(escape_typst_cell(r"a\b"), r"a\\b");
        assert_eq!(escape_typst_cell("[brackets]"), r"\[brackets\]");
        assert_eq!(
            escape_typst_cell("#nonexistent_function()"),
            r"\#nonexistent\_function\(\)"
        );
        assert_eq!(escape_typst_cell(r"\\#test"), r"\\\\\#test");
        assert_eq!(escape_typst_cell("a@b.c < 1. é\n- 2"), "a\\@b\\.c \\< 1\\. é\n\\- 2");
    }

    #[test]
    fn typst_table_escapes_cell_specials_and_compiles_to_pdf() {
        let mut e = TablesEngine::new(3, 1).unwrap();
        e.set_cell_text(0, 0, "#nonexistent_function()").unwrap();
        e.set_cell_text(1, 0, "[brackets]").unwrap();
        e.set_cell_text(2, 0, r"\\#test").unwrap();

        let out = to_typst(&e);
        assert!(
            out.contains(r"[\#nonexistent\_function\(\)]"),
            "function call syntax not escaped: {out}"
        );
        assert!(
            out.contains(r"[\[brackets\]]"),
            "brackets not escaped: {out}"
        );
        assert!(
            out.contains(r"[\\\\\#test]"),
            "backslashes and hash not escaped: {out}"
        );

        let pdf = suite_export::compile_pdf(&out)
            .expect("Typst PDF compilation must succeed with escaped cell content");
        assert!(pdf.starts_with(b"%PDF-"), "output is not a valid PDF");
        assert!(pdf.len() > 500, "suspiciously small PDF");
    }

    /// A sheet's header and footer go on every page of its PDF, with
    /// Typst counting the pages (#2901); a sheet with neither sets no
    /// header or footer.
    #[test]
    fn a_sheets_header_and_footer_print_on_its_pages() {
        let mut e = TablesEngine::new(120, 1).unwrap();
        let mut sheet = SheetModel::new("Claims", 120, 1, 0);
        for (r, row) in sheet.data.iter_mut().enumerate().take(120) {
            e.set_cell_text(r, 0, &format!("row {r}")).unwrap();
            row[0] = format!("row {r}");
        }
        let ctx = crate::header_footer::PrintContext { sheet_name: "Claims".into(), date: "11/12/2026".into(), ..Default::default() };
        assert!(!to_typst_for_sheet_in(&e, &sheet, &ctx).contains("header:"), "no header or footer set");
        sheet.print_header = "&CQuarterly *claims*".into();
        sheet.print_footer = "&L&D&C&A&RPage &P of &N".into();
        let out = to_typst_for_sheet_in(&e, &sheet, &ctx);
        assert!(out.contains(r##"header: { set text(size: 10pt); grid("##), "{out}");
        assert!(out.contains(r##"align(center, [#"Quarterly *claims*"])"##), "{out}");
        assert!(out.contains(r##"align(left, [#"11/12/2026"]), align(center, [#"Claims"])"##), "{out}");
        let pdf = suite_export::compile_pdf(&out).expect("the header and footer compile");
        assert!(pdf.starts_with(b"%PDF-"));
    }

    use crate::sheet::{COL_WIDTH, ROW_HEIGHT};
    use suite_common_core::print::{Orientation, PageSetup};

    /// A 5 × 4 grid like the render lab's `tables/print-scale` fixture.
    fn values_sheet(setup: PageSetup) -> (TablesEngine, SheetModel) {
        let mut e = TablesEngine::new(5, 4).unwrap();
        for r in 0..5 {
            for c in 0..4 {
                e.set_cell_text(r, c, &format!("{}", (r + 1) * 10 + c + 1)).unwrap();
            }
        }
        let mut sheet = SheetModel::new("S", 30, 10, 0);
        sheet.sync_from_engine(&e);
        sheet.page_setup = setup;
        (e, sheet)
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    /// The printed range is the used range unless a print area is set,
    /// as Calc prints: trailing empty rows and columns are not paper.
    #[test]
    fn the_printed_range_is_the_print_area_or_else_the_used_range() {
        let (_, mut sheet) = values_sheet(PageSetup::default());
        assert_eq!(printed_range(&sheet), Some((0, 0, 4, 3)));
        sheet.print_area = Some((1, 1, 2, 2));
        assert_eq!(printed_range(&sheet), Some((1, 1, 2, 2)));
        let empty = SheetModel::new("E", 10, 10, 0);
        assert_eq!(printed_range(&empty), None);
    }

    #[test]
    fn hidden_columns_take_no_width_on_paper() {
        let (_, mut sheet) = values_sheet(PageSetup::default());
        let (w, h) = printed_size_mm(&sheet, (0, 0, 4, 3));
        assert!(close(w, 4.0 * COL_WIDTH * 25.4 / 96.0), "{w}");
        assert!(close(h, 5.0 * ROW_HEIGHT * 25.4 / 96.0), "{h}");
        sheet.hidden_cols.insert(1);
        let (w, _) = printed_size_mm(&sheet, (0, 0, 4, 3));
        assert!(close(w, 3.0 * COL_WIDTH * 25.4 / 96.0), "{w}");
    }

    /// A sheet set to print at 46% (#1336) exports its columns, text and
    /// padding at 46%, not at 100%.
    #[test]
    fn a_sheet_exports_at_its_print_scale() {
        let (e, sheet) = values_sheet(PageSetup { scale: 0.46, ..PageSetup::default() });
        assert!(close(print_scale(&sheet), 0.46));
        let out = to_typst_for_sheet(&e, &sheet);
        let col = typst_pt(COL_WIDTH * 0.75 * 0.46);
        assert!(out.contains(&format!("columns: ({col}, {col}, {col}, {col},)")), "{out}");
        assert!(out.contains(&format!("#set text(size: {})", typst_pt(sheet.default_font_size * 0.46))), "{out}");
        assert!(out.contains(&format!("#set table(inset: {})", typst_pt(5.0 * 0.46))), "{out}");
        assert!(out.contains("[11], [12], [13], [14],"), "{out}");
        assert!(out.contains("[51], [52], [53], [54],"), "{out}");
    }

    /// Fit to one page wide shrinks a sheet wider than the page until its
    /// columns fill the printable width, whatever the stored scale says.
    #[test]
    fn a_sheet_fitted_to_one_page_wide_fills_the_printable_width() {
        let setup = PageSetup {
            orientation: Orientation::Landscape,
            scale: 0.62,
            fit_to_pages: Some((1, 0)),
            ..PageSetup::default()
        };
        let (e, mut sheet) = values_sheet(setup);
        for c in 0..4 {
            sheet.col_widths[c] = 400.0;
        }
        let scale = print_scale(&sheet);
        let (area_w, _) = sheet.page_setup.content_area_mm();
        assert!(close(4.0 * 400.0 * 25.4 / 96.0 * scale, area_w), "scale {scale}");
        assert!(scale < 0.62, "fit, not the stored scale: {scale}");
        let out = to_typst_for_sheet(&e, &sheet);
        assert!(out.contains(&format!("columns: ({},", typst_pt(400.0 * 0.75 * scale))), "{out}");
    }

    /// A sheet wider than the page prints every column, each run of columns
    /// on pages of its own; fitted to one page wide it stays on one (#2839).
    /// poppler, an independent reader, does the reading.
    #[test]
    fn a_wide_sheet_prints_every_column_across_pages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide.pdf");
        let pages = |setup: PageSetup, headings: bool| {
            let mut ss = TablesEngine::new(2, 12).unwrap();
            for c in 0..12 {
                ss.set_cell_text(0, c, &format!("col{c:02}")).unwrap();
            }
            let mut sheet = SheetModel::new("S", 2, 12, 0);
            sheet.sync_from_engine(&ss);
            sheet.col_widths[..12].fill(200.0);
            sheet.page_setup = setup;
            sheet.print_headings = headings;
            to_pdf_for_sheet(&ss, &sheet, path.to_str().unwrap()).unwrap();
            let out = std::process::Command::new("pdftotext").arg(&path).arg("-").output().ok()?;
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            // pdftotext ends every page with a form feed.
            Some(text.split_terminator('\u{c}').map(str::to_string).collect::<Vec<_>>())
        };
        // A4 portrait holds three 200 px columns across.
        let Some(got) = pages(PageSetup::default(), false) else { return };
        assert_eq!(got.len(), 4, "{got:?}");
        for c in 0..12 {
            assert!(got[c / 3].contains(&format!("col{c:02}")), "col{c:02}: {got:?}");
        }
        // Printed headings are not drawn here, so they take no width.
        for headings in [false, true] {
            let fitted = PageSetup { fit_to_pages: Some((1, 0)), ..PageSetup::default() };
            let got = pages(fitted, headings).unwrap();
            assert_eq!(got.len(), 1, "headings {headings}: {got:?}");
            assert!(got[0].contains("col00") && got[0].contains("col11"), "{got:?}");
        }
    }

    /// A run of columns with nothing in it takes no page, as Calc prints.
    #[test]
    fn a_blank_run_of_columns_takes_no_page() {
        let mut ss = TablesEngine::new(1, 2).unwrap();
        ss.set_cell_text(0, 1, "far").unwrap();
        let mut sheet = SheetModel::new("S", 1, 2, 0);
        sheet.sync_from_engine(&ss);
        sheet.col_widths[..2].fill(500.0);
        let src = to_typst_for_sheet(&ss, &sheet);
        assert!(src.contains("[far]") && !src.contains("#pagebreak"), "{src}");
        assert_eq!(src.matches("#table(").count(), 1, "{src}");
    }

    #[test]
    fn hidden_rows_and_columns_are_left_out_of_the_export() {
        let (e, mut sheet) = values_sheet(PageSetup::default());
        sheet.hidden_cols.insert(1);
        sheet.hidden_rows_manual.insert(0);
        let out = to_typst_for_sheet(&e, &sheet);
        assert!(!out.contains("[11]"), "hidden row printed: {out}");
        assert!(out.contains("[21], [23], [24],"), "hidden column printed: {out}");
    }

    #[test]
    fn a_scaled_sheet_compiles_to_a_pdf_and_an_empty_one_to_a_blank_page() {
        let (e, sheet) = values_sheet(PageSetup { scale: 0.46, ..PageSetup::default() });
        let pdf = suite_export::compile_pdf(&to_typst_for_sheet(&e, &sheet)).expect("scaled sheet compiles");
        assert!(pdf.starts_with(b"%PDF-"));
        let empty = SheetModel::new("E", 10, 10, 0);
        let pdf = suite_export::compile_pdf(&to_typst_for_sheet(&TablesEngine::new(1, 1).unwrap(), &empty))
            .expect("empty sheet compiles");
        assert!(pdf.starts_with(b"%PDF-"));
    }

    /// A typed `$5` is money, as in Calc: the grid and the PDF (which is
    /// also what prints) show the sheet's format, not the bare value
    /// (#3650). poppler does the reading.
    #[test]
    fn a_typed_currency_amount_prints_as_currency() {
        let mut wc = crate::controller::WorkbookController::new(4, 1).unwrap();
        for (r, input) in ["$5", "-$12.5", "7"].iter().enumerate() {
            wc.edit_cell(r, 0, *input);
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("money.pdf");
        let state = wc.state.borrow();
        to_pdf_for_sheet(&state.engine, &state.sheet(), path.to_str().unwrap()).unwrap();
        let Ok(out) = std::process::Command::new("pdftotext").arg(&path).arg("-").output() else { return };
        let text = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = text.split_whitespace().collect();
        assert_eq!(lines, ["$5.00", "-$12.50", "7"]);
    }

    /// Cell text is text, never Typst markup (#2839): each of these either
    /// failed to compile or printed as something else. Both export paths,
    /// and a repeated title row, print it verbatim. poppler does the reading.
    #[test]
    fn cell_text_prints_verbatim_and_never_as_markup() {
        let cells = [
            "a@example.org", "<tag>", "a < b", "*", "**bold**", "snake_case", "_x_", "$5", "`", "/* x",
            "x // y", "http://x.test", "-5", "--- ...", "~", "= total", "+ plus", "- minus", "/ term: x",
            "1. item", "\"quoted\" 'single'", "#f() [b] a\\b", "<label> @ref", "first\n- second", "",
        ];
        let mut ss = TablesEngine::new(cells.len(), 1).unwrap();
        for (r, text) in cells.iter().enumerate() {
            // The apostrophe enters it as text, not as a number or formula.
            let input = if text.is_empty() { String::new() } else { format!("'{text}") };
            ss.set_cell_text(r, 0, &input).unwrap();
        }
        let mut sheet = SheetModel::new("S", cells.len(), 1, 0);
        sheet.sync_from_engine(&ss);
        sheet.col_widths[0] = 400.0;
        sheet.print_title_rows = Some((0, 0));

        let dir = tempfile::tempdir().unwrap();
        let whole = dir.path().join("whole.pdf");
        let by_sheet = dir.path().join("sheet.pdf");
        to_pdf(&ss, whole.to_str().unwrap()).expect("to_pdf compiles cell text");
        to_pdf_for_sheet(&ss, &sheet, by_sheet.to_str().unwrap()).expect("the sheet export compiles cell text");

        for path in [whole, by_sheet] {
            // Skipped where poppler is not installed.
            let Ok(out) = std::process::Command::new("pdftotext").arg("-raw").arg(&path).arg("-").output() else { return };
            let text = String::from_utf8_lossy(&out.stdout).replace('\u{c}', "");
            let got: Vec<&str> = text.lines().collect();
            // A single line break in a cell prints as a space.
            let want: Vec<String> = cells.iter().filter(|c| !c.is_empty()).map(|c| c.replace('\n', " ")).collect();
            assert_eq!(got, want, "{}", path.display());
        }
    }
}
