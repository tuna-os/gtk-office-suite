// save.rs — xlsx export (sheets -> xlsx bytes/file).
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Split out of io.rs (issue #247).

// io.rs — Spreadsheet file I/O: xlsx/ods/csv/tsv import, xlsx export.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Extracted from tables/src/window.rs so it is unit-testable without GTK.

use crate::engine::{TablesEngine, TypedValue};
use crate::sheet::SheetModel;

/// Save sheet data to an XLSX file. Numbers are written as numbers,
/// everything else as strings; formulas (from `engine`, first sheet)
/// are written as real formulas so they survive into other suites.
pub fn save_sheets_to_xlsx(path: &str, sheets: &[SheetModel]) -> Result<(), String> {
    save_sheets_to_xlsx_with_engine(path, sheets, None)
}

/// Save a workbook and retain captured unsupported package members. Existing
/// generated members win, so a changed supported part cannot be overwritten
/// by stale opaque bytes.
pub fn save_sheets_to_xlsx_with_opaque(
    path: &str,
    sheets: &[SheetModel],
    engine: Option<&TablesEngine>,
    opaque: &suite_common_core::interop::OpaquePackage,
) -> Result<(), String> {
    save_sheets_to_xlsx_with_engine(path, sheets, engine)?;
    opaque.append_to(path)
}

pub fn save_sheets_to_xlsx_with_engine(
    path: &str,
    sheets: &[SheetModel],
    engine: Option<&TablesEngine>,
) -> Result<(), String> {
    let bytes = save_sheets_to_xlsx_bytes(sheets, engine)?;
    suite_common_core::atomic_save::atomic_write_bytes(std::path::Path::new(path), &bytes)
}

/// The text to save for a non-formula cell: the engine's editable input.
/// An empty input means no input — either a truly empty cell (the blank
/// path below) or a derived spill cell, whose displayed value must not be
/// flattened into a constant that would block the spill on reload.
/// (Formula cells never reach here: they save through `formula_at`.)
fn save_value_text(engine: &TablesEngine, sheet: usize, row: usize, col: usize) -> String {
    engine.editable_input_at(sheet, row, col)
}

/// Render the workbook to an in-memory xlsx buffer without touching disk —
/// shared by the real save path (which then writes it atomically) and
/// autosave (which writes it into a crash-recovery snapshot slot instead).
#[expect(clippy::too_many_lines)] // baseline (#2269): remove when split
pub fn save_sheets_to_xlsx_bytes(
    sheets: &[SheetModel],
    engine: Option<&TablesEngine>,
) -> Result<Vec<u8>, String> {
    use rust_xlsxwriter::{Formula, Workbook};
    let mut workbook = Workbook::new();
    // The workbook's default font (font 0) is the first sheet's, so a sheet
    // from Calc (Liberation Sans 10) reopens with that default, and a cell
    // typed into it later is drawn in it too. Excel's 64 px x 20 px cell
    // metrics are kept either way: they are this app's column-width model.
    let wb_font = sheets
        .first()
        .map(|sh| (sh.default_font_family.clone(), sh.default_font_size))
        .unwrap_or((crate::sheet::DEFAULT_FONT_FAMILY.to_string(), crate::sheet::DEFAULT_FONT_SIZE));
    if wb_font != (crate::sheet::DEFAULT_FONT_FAMILY.to_string(), crate::sheet::DEFAULT_FONT_SIZE) {
        let format = rust_xlsxwriter::Format::new().set_font_name(&wb_font.0).set_font_size(wb_font.1);
        workbook
            .set_default_format(&format, crate::sheet::ROW_HEIGHT as u32, crate::sheet::COL_WIDTH as u32)
            .map_err(|e| format!("Default font: {e}"))?;
    }
    for (si, sh) in sheets.iter().enumerate() {
        let sheet = workbook.add_worksheet();
        sheet
            .set_name(&sh.name)
            .map_err(|e| format!("Sheet name: {}", e))?;
        for r in 0..sh.rows {
            let h = sh.row_height(r);
            if (h - crate::sheet::ROW_HEIGHT).abs() > f64::EPSILON {
                sheet
                    .set_row_height_pixels(r as u32, h as u32)
                    .map_err(|e| format!("Row height: {}", e))?;
            }
        }

        // Cells covered by a merge are written by merge_range below.
        let mut merged: std::collections::HashSet<(usize, usize)> =
            std::collections::HashSet::new();
        for (mr, mc, rows, cols) in &sh.merges {
            for r in *mr..mr + *rows {
                for c in *mc..mc + *cols {
                    merged.insert((r, c));
                }
            }
        }

        for r in 0..sh.rows {
            for c in 0..sh.cols {
                if merged.contains(&(r, c)) {
                    continue;
                }
                if let Some(eng) = engine {
                    if let Some(f) = eng.formula_at(si, r, c) {
                        // Cache the computed value alongside the formula:
                        // consumers that skip recalc-on-load (LibreOffice
                        // included) show the right result immediately.
                        let cached = eng.cell_at(si, r, c);
                        let formula = Formula::new(&f).set_result(&cached);
                        let format = cell_format(&sh.formats[r][c], &with_sheet_font(&sh.styles[r][c], sh, &wb_font), &sh.borders[r][c], &sh.cell_protections[r][c]);
                        // A formula that spills is an array formula in the
                        // file. rust_xlsxwriter makes the newer dynamic
                        // functions (SEQUENCE, FILTER...) one itself, but
                        // not TRANSPOSE, MMULT or array arithmetic, which
                        // classic Excel and Calc evaluate in a single cell
                        // unless told otherwise: the spill came back as its
                        // first value (#1659). Only the anchor is written;
                        // the cells it derives stay empty so they cannot
                        // block the spill on reopening (TBL-006).
                        let (row, col) = (r as u32, c as u16);
                        match (&format, eng.is_spill_anchor(si, r, c)) {
                            (Some(format), true) => sheet.write_dynamic_array_formula_with_format(row, col, row, col, formula, format),
                            (None, true) => sheet.write_dynamic_array_formula(row, col, row, col, formula),
                            (Some(format), false) => sheet.write_formula_with_format(row, col, formula, format),
                            (None, false) => sheet.write_formula(row, col, formula),
                        }
                        .map_err(|e| format!("Write error: {}", e))?;
                        continue;
                    }
                }
                // The value from the engine's editable input, not the
                // projection: displayed text written back as input would
                // flatten formulas — and spill results — into constants
                // that block the spill on reload. Without a live engine
                // the projection is all there is (the engine-less save
                // path), and plain values round-trip identically either
                // way.
                let owned;
                let val = match engine {
                    Some(eng) => {
                        owned = save_value_text(eng, si, r, c);
                        &owned
                    }
                    None => &sh.data[r][c],
                };
                if val.is_empty() {
                    // An empty cell can still be styled: a boxed or filled
                    // blank is part of what the sheet looks like. Most empty
                    // cells are plain, and are skipped before building a
                    // format (performance_budgets' dense save).
                    if sh.styles[r][c].is_default() && sh.borders[r][c].is_none()
                        && sh.cell_protections[r][c].locked && !sh.cell_protections[r][c].hidden_formula
                    {
                        continue;
                    }
                    if let Some(f) = cell_format(&sh.formats[r][c], &with_sheet_font(&sh.styles[r][c], sh, &wb_font), &sh.borders[r][c], &sh.cell_protections[r][c]) {
                        sheet.write_blank(r as u32, c as u16, &f).map_err(|e| format!("Write error: {}", e))?;
                    }
                    continue;
                }
                let format = cell_format(&sh.formats[r][c], &with_sheet_font(&sh.styles[r][c], sh, &wb_font), &sh.borders[r][c], &sh.cell_protections[r][c]);
                // Write the value with the type the engine holds, not a
                // type re-guessed from its text (#1980): a text cell
                // holding "00123" used to come back as the number 123,
                // "2024-01-15" as a date serial, and a boolean was never
                // written as one. The engine-less path has no types to
                // consult — the projection is all it has — so it keeps
                // the text inference below.
                match engine.map(|eng| eng.typed_value_at(si, r, c)) {
                    Some(TypedValue::Number(n)) => {
                        match &format {
                            Some(f) => sheet.write_number_with_format(r as u32, c as u16, n, f),
                            None => sheet.write_number(r as u32, c as u16, n),
                        }
                        .map_err(|e| format!("Write error: {}", e))?;
                    }
                    Some(TypedValue::Boolean(b)) => {
                        match &format {
                            Some(f) => sheet.write_boolean_with_format(r as u32, c as u16, b, f),
                            None => sheet.write_boolean(r as u32, c as u16, b),
                        }
                        .map_err(|e| format!("Write error: {}", e))?;
                    }
                    Some(TypedValue::Text(text)) => {
                        // The typed string itself, not the editable
                        // input: for text that looks like a number the
                        // input carries Excel's "'" text marker
                        // ("'00123"), which is an editing convention,
                        // not part of the value — writing it would put
                        // the apostrophe in the saved cell.
                        write_text(sheet, sh, r, c, &text, format.as_ref(), &wb_font)?;
                    }
                    Some(TypedValue::Empty) => {
                        match &format {
                            Some(f) => sheet.write_string_with_format(r as u32, c as u16, val, f),
                            None => sheet.write_string(r as u32, c as u16, val),
                        }
                        .map_err(|e| format!("Write error: {}", e))?;
                    }
                    None => {
                        // Rust's f64::from_str accepts "inf"/"infinity"/"nan"
                        // (any case, optionally signed) as valid floats — but a
                        // user typing that text almost certainly means literal
                        // text, not IEEE-754 infinity/NaN, and no spreadsheet
                        // app treats it as numeric by default. Writing it as a
                        // number here round-trips as "INF" (calamine's own
                        // float formatting) on reopen, silently corrupting the
                        // cell — caught by tables-core/tests/it/property.rs.
                        if let Some(n) = val.parse::<f64>().ok().filter(|n| n.is_finite()) {
                            match &format {
                                Some(f) => sheet.write_number_with_format(r as u32, c as u16, n, f),
                                None => sheet.write_number(r as u32, c as u16, n),
                            }
                            .map_err(|e| format!("Write error: {}", e))?;
                        } else {
                            write_text(sheet, sh, r, c, val, format.as_ref(), &wb_font)?;
                        }
                    }
                }
            }
        }

        for (mr, mc, rows, cols) in &sh.merges {
            let (lr, lc) = (mr + (*rows).max(1) - 1, mc + (*cols).max(1) - 1);
            let val = match engine {
                Some(eng) => save_value_text(eng, si, *mr, *mc),
                None => sh.data[*mr][*mc].clone(),
            };
            let format = cell_format(&sh.formats[*mr][*mc], &with_sheet_font(&sh.styles[*mr][*mc], sh, &wb_font), &sh.borders[*mr][*mc], &sh.cell_protections[*mr][*mc]).unwrap_or_default();
            sheet
                .merge_range(
                    *mr as u32,
                    *mc as u16,
                    lr as u32,
                    lc as u16,
                    &val,
                    &format,
                )
                .map_err(|e| format!("Merge error: {}", e))?;
            if let Some(eng) = engine {
                if let Some(formula) = eng.formula_at(si, *mr, *mc) {
                    sheet.write_formula_with_format(
                        *mr as u32, *mc as u16,
                        Formula::new(&formula).set_result(eng.cell_at(si, *mr, *mc)),
                        &format,
                    ).map_err(|e| format!("Write error: {}", e))?;
                } else {
                    // merge_range writes its value as a string, always:
                    // an anchor whose engine value is a number or a
                    // boolean needs the typed write over it, or the
                    // merged total reopens as text (#1980). A text
                    // anchor is already what merge_range wrote.
                    match eng.typed_value_at(si, *mr, *mc) {
                        TypedValue::Number(n) => {
                            sheet.write_number_with_format(*mr as u32, *mc as u16, n, &format)
                                .map_err(|e| format!("Write error: {}", e))?;
                        }
                        TypedValue::Boolean(b) => {
                            sheet.write_boolean_with_format(*mr as u32, *mc as u16, b, &format)
                                .map_err(|e| format!("Write error: {}", e))?;
                        }
                        _ => {}
                    }
                }
            }
            // merge_range applies the anchor's format to every covered blank.
            // Keep that appearance, but not its potentially different locks.
            let anchor = &sh.cell_protections[*mr][*mc];
            for (r, protection_row) in sh.cell_protections.iter().enumerate().take(lr + 1).skip(*mr) {
                for (c, protection) in protection_row.iter().enumerate().take(lc + 1).skip(*mc) {
                    if protection == anchor {
                        continue;
                    }
                    let cell_format = if protection.locked { format.clone().set_locked() } else { format.clone().set_unlocked() };
                    let cell_format = if protection.hidden_formula { cell_format.set_hidden() } else { cell_format.unset_hidden() };
                    sheet.write_blank(r as u32, c as u16, &cell_format)
                        .map_err(|e| format!("Write error: {}", e))?;
                }
            }
        }
        // A sheet that turned its gridlines off keeps them off (#3304).
        // Its headings flag is not written: the writer has no
        // showRowColHeaders, so a saved copy shows headings again.
        if sh.show_gridlines == Some(false) {
            sheet.set_screen_gridlines(false);
        }
        if sh.frozen_rows > 0 || sh.frozen_cols > 0 {
            sheet
                .set_freeze_panes(sh.frozen_rows as u32, sh.frozen_cols as u16)
                .map_err(|e| format!("Freeze error: {}", e))?;
        }
        for c in 0..sh.cols {
            let w = sh.col_width(c);
            if (w - tables_core_default_col_width()).abs() > 0.5 {
                // In pixels: the writer applies Excel's own character-width
                // conversion; props.rs reads widths as LibreOffice draws
                // them, so the writer is asked for the width that reads
                // back as `w`.
                sheet
                    .set_column_width_pixels(c as u16, super::props::xlsx_writer_pixels(w).max(1.0) as u32)
                    .map_err(|e| format!("Width error: {}", e))?;
            }
        }

        // Row/column hiding (#113): every hidden row is written hidden,
        // whether a filter or a manual hide put it there. A ranged filter
        // additionally writes its autoFilter range and value criteria
        // below, so reopening restores the definition (and Clear Filter
        // works); a rangeless session filter has no autoFilter form and
        // reopens as manual hides, which the loss ledger reports.
        for r in 0..sh.rows {
            if sh.is_row_hidden(r) {
                sheet
                    .set_row_hidden(r as u32)
                    .map_err(|e| format!("Hide row error: {}", e))?;
            }
        }
        for c in 0..sh.cols {
            if sh.is_col_hidden(c) {
                sheet
                    .set_column_hidden(c as u16)
                    .map_err(|e| format!("Hide column error: {}", e))?;
            }
        }

        // Explicit filter persistence (TBL-003): the autoFilter range plus
        // one value-list column per criterion, listing the values shown.
        // The header row is the range's top row by OOXML semantics, and
        // the reader excludes it the same way.
        if let Some(def) = &sh.filter {
            if let Some((r0, c0, r1, c1)) = def.range {
                sheet
                    .autofilter(r0 as u32, c0 as u16, r1 as u32, c1 as u16)
                    .map_err(|e| format!("Filter error: {e}"))?;
                for criterion in &def.columns {
                    if criterion.col < c0 || criterion.col > c1 {
                        continue;
                    }
                    let mut shown: Vec<String> = def
                        .distinct_values(sh, criterion.col)
                        .into_iter()
                        .filter(|v| !criterion.hidden.contains(v))
                        .collect();
                    shown.sort();
                    let mut condition = rust_xlsxwriter::FilterCondition::new();
                    if shown.iter().any(|v| v.is_empty()) {
                        condition = condition.add_list_blanks_filter();
                    }
                    for value in shown.iter().filter(|v| !v.is_empty()) {
                        condition = condition.add_list_filter(value.as_str());
                    }
                    sheet
                        .filter_column(criterion.col as u16, &condition)
                        .map_err(|e| format!("Filter error: {e}"))?;
                }
            }
        }

        if !sh.print_header.is_empty() {
            sheet.set_header(&sh.print_header);
        }
        if !sh.print_footer.is_empty() {
            sheet.set_footer(&sh.print_footer);
        }
        if sh.print_headings {
            sheet.set_print_headings(true);
        }

        // Print area (#113).
        if let Some((pr0, pc0, pr1, pc1)) = sh.print_area {
            sheet
                .set_print_area(pr0 as u32, pc0 as u16, pr1 as u32, pc1 as u16)
                .map_err(|e| format!("Print area error: {}", e))?;
        }
        // Print titles (#2922): rows and columns every page repeats.
        if let Some((r0, r1)) = sh.print_title_rows {
            sheet.set_repeat_rows(r0 as u32, r1 as u32).map_err(|e| format!("Print titles error: {}", e))?;
        }
        if let Some((c0, c1)) = sh.print_title_cols {
            sheet.set_repeat_columns(c0 as u16, c1 as u16).map_err(|e| format!("Print titles error: {}", e))?;
        }
        // Manual page breaks (#2922): 0-based indices before which a page starts.
        let row_breaks: Vec<u32> = sh
            .row_breaks
            .iter()
            .copied()
            .filter(|&r| r > 0 && r < crate::sheet::SHEET_MAX_ROWS)
            .filter_map(|r| u32::try_from(r).ok())
            .take(1023)
            .collect();
        sheet.set_page_breaks(&row_breaks).map_err(|e| format!("Page break error: {}", e))?;
        let col_breaks: Vec<u32> = sh
            .col_breaks
            .iter()
            .copied()
            .filter(|&c| c > 0 && c < crate::sheet::SHEET_MAX_COLS)
            .filter_map(|c| u32::try_from(c).ok())
            .take(1023)
            .collect();
        sheet.set_vertical_page_breaks(&col_breaks).map_err(|e| format!("Page break error: {}", e))?;

        // Page setup (#113): the page-setup dialog only ever offers these
        // four sizes (see tables/src/window.rs's size_names), so Custom
        // — otherwise unreachable from the UI — falls back to A4.
        {
            use suite_common_core::print::{Orientation, PageSize};
            let paper_size = match sh.page_setup.size {
                PageSize::Letter => 1,
                PageSize::A3 => 8,
                PageSize::A4 | PageSize::Custom { .. } => 9,
                PageSize::Legal => 5,
            };
            sheet.set_paper_size(paper_size);
            match sh.page_setup.orientation {
                Orientation::Landscape => {
                    sheet.set_landscape();
                }
                Orientation::Portrait => {
                    sheet.set_portrait();
                }
            }
            let mm_to_in = |mm: f64| mm / 25.4;
            sheet.set_margins(
                mm_to_in(sh.page_setup.margin_left_mm),
                mm_to_in(sh.page_setup.margin_right_mm),
                mm_to_in(sh.page_setup.margin_top_mm),
                mm_to_in(sh.page_setup.margin_bottom_mm),
                -1.0, // header/footer margins: leave at Excel's own default
                -1.0,
            );
            // Fit-to-page wins over a scale: Excel ignores `scale` while
            // `fitToPage` is set. 100% is the default, so it is not written.
            if let Some((wide, tall)) = sh.page_setup.fit_to_pages {
                let pages = |n: u32| u16::try_from(n).unwrap_or(u16::MAX);
                sheet.set_print_fit_to_pages(pages(wide), pages(tall));
            } else {
                let pct = (sh.page_setup.scale * 100.0).round();
                if (10.0..=400.0).contains(&pct) && pct != 100.0 {
                    sheet.set_print_scale(pct as u16);
                }
            }
        }

        // Priority order (TBL-003): the writer numbers rules in the order
        // they are added, so a stored priority must be written first.
        let mut rules: Vec<&crate::sheet::CondRule> = sh.cond_rules.iter().collect();
        rules.sort_by_key(|rule| rule.priority);
        for rule in rules {
            use crate::sheet::CondOp;
            use rust_xlsxwriter::{ConditionalFormatCell, ConditionalFormatCellRule as R, Format};
            let cf_rule = match rule.op {
                CondOp::Greater => R::GreaterThan(rule.value),
                CondOp::Less => R::LessThan(rule.value),
                CondOp::Equal => R::EqualTo(rule.value),
                CondOp::Between => {
                    R::Between(rule.value.min(rule.value2), rule.value.max(rule.value2))
                }
            };
            let fmt = Format::new().set_background_color(rust_xlsxwriter::Color::RGB(
                u32::from_str_radix(&rule.fill, 16).unwrap_or(0xFFFF00),
            ));
            let cf = ConditionalFormatCell::new()
                .set_rule(cf_rule)
                .set_format(fmt);
            let (r0, c0, r1, c1) = rule.range;
            sheet
                .add_conditional_format(r0 as u32, c0 as u16, r1 as u32, c1 as u16, &cf)
                .map_err(|e| format!("Conditional format error: {}", e))?;
        }

        // Data validation, one range per run of cells down a column that
        // share a rule. A regex has no xlsx form and isn't written.
        for c in 0..sh.cols {
            let mut r = 0;
            while r < sh.rows {
                let Some(rule) = sh.validations[r][c].as_ref() else {
                    r += 1;
                    continue;
                };
                let mut end = r;
                while end + 1 < sh.rows && sh.validations[end + 1][c].as_ref() == Some(rule) {
                    end += 1;
                }
                if let Some(dv) = xlsx_validation(rule) {
                    sheet
                        .add_data_validation(r as u32, c as u16, end as u32, c as u16, &dv)
                        .map_err(|e| format!("Data validation error: {e}"))?;
                }
                r = end + 1;
            }
        }

        // Cell notes: Excel's notes (the legacy comments part), which Calc
        // reads as comments.
        for (r, row) in sh.notes.iter().enumerate() {
            for (c, note) in row.iter().enumerate() {
                if let Some(text) = note.as_deref().filter(|t| !t.is_empty()) {
                    let note = rust_xlsxwriter::Note::new(text).add_author_prefix(false);
                    sheet
                        .insert_note(r as u32, c as u16, &note)
                        .map_err(|e| format!("Note error: {e}"))?;
                }
            }
        }

        // Pictures at their anchor cell and offset, at the size they were
        // drawn: a saved workbook used to drop every logo it opened with.
        // A picture whose bytes rust_xlsxwriter can't read (EMF, a corrupt
        // file) is left out rather than failing the save.
        for pic in &sh.pictures {
            let Ok(image) = rust_xlsxwriter::Image::new_from_buffer(&pic.data) else { continue };
            let image = image.set_scale_to_size(pic.width_px.max(1.0), pic.height_px.max(1.0), false);
            let (dx, dy) = (pic.offset_px.0.max(0.0).round() as u32, pic.offset_px.1.max(0.0).round() as u32);
            // Left out, as an unreadable one is, rather than failing the
            // whole save over a picture (a cell past the sheet's limits).
            let _ = sheet.insert_image_with_offset(pic.anchor.0 as u32, pic.anchor.1 as u16, &image, dx, dy);
        }

        for ch in &sh.charts {
            use crate::sheet::{ChartKind, LegendPosition};
            use rust_xlsxwriter::{Chart, ChartLegendPosition, ChartType as XType};
            let mut chart = Chart::new(match ch.kind {
                ChartKind::Bar => XType::Column,
                ChartKind::Line => XType::Line,
                ChartKind::Pie => XType::Pie,
                ChartKind::Scatter => XType::Scatter,
                ChartKind::Area => XType::Area,
            });

            // The canonical series vector is the single source: the legacy
            // `cat`/`val` mirror the first series (TBL-002), so writing the
            // canonical form writes both.
            for s in ch.canonical_series() {
                let series = chart.add_series();
                if !s.name.trim().is_empty() {
                    // A plain string is not a range: the writer stores it
                    // as a literal `<tx><v>` name, which the reader takes
                    // back verbatim.
                    series.set_name(s.name.as_str());
                }
                if let Some(hex) = s.color.as_deref().filter(|c| is_chart_hex(c)) {
                    series.set_format(
                        rust_xlsxwriter::ChartFormat::new()
                            .set_solid_fill(rust_xlsxwriter::ChartSolidFill::new().set_color(hex)),
                    );
                }
                series.set_categories((
                    sh.name.as_str(),
                    s.cat.0 as u32,
                    s.cat.1 as u16,
                    s.cat.2 as u32,
                    s.cat.1 as u16,
                ));
                series.set_values((
                    sh.name.as_str(),
                    s.val.0 as u32,
                    s.val.1 as u16,
                    s.val.2 as u32,
                    s.val.1 as u16,
                ));
            }

            if !ch.title.is_empty() {
                chart.title().set_name(&ch.title);
            }
            if let Some(x_title) = &ch.x_axis_title {
                chart.x_axis().set_name(x_title);
            }
            if let Some(y_title) = &ch.y_axis_title {
                chart.y_axis().set_name(y_title);
            }
            match ch.legend_position {
                LegendPosition::None => chart.legend().set_hidden(),
                LegendPosition::Top => chart.legend().set_position(ChartLegendPosition::Top),
                LegendPosition::Bottom => chart.legend().set_position(ChartLegendPosition::Bottom),
                LegendPosition::Left => chart.legend().set_position(ChartLegendPosition::Left),
                LegendPosition::Right => chart.legend().set_position(ChartLegendPosition::Right),
            };
            // Real size: the writer lays the chart out as a two-cell anchor
            // over the sheet's own geometry, which the reader inverts back
            // to these pixels (TBL-002). Missing sizes fall back to the
            // writer default both ways.
            if ch.width_px.is_finite() && ch.width_px > 0.0 {
                chart.set_width(ch.width_px.round().clamp(1.0, 20_000.0) as u32);
            }
            if ch.height_px.is_finite() && ch.height_px > 0.0 {
                chart.set_height(ch.height_px.round().clamp(1.0, 20_000.0) as u32);
            }

            sheet
                .insert_chart(ch.anchor.0 as u32, ch.anchor.1 as u16, &chart)
                .map_err(|e| format!("Chart error: {}", e))?;
        }

        // The writer places the element; a sheet it cannot describe (an
        // unprotected sheet still holding permissions) is patched below.
        if super::sheet_protection::needs_element(&sh.protection) {
            sheet.protect_with_options(&super::sheet_protection::writer_options(&sh.protection));
        }
    }
    // Named ranges (#113): all workbook-scoped in this app today (no
    // per-sheet-scoped names yet), so each gets a plain global
    // definition — rust_xlsxwriter strips the leading '=' before
    // writing, matching the '=' -free form our own formula string and
    // calamine's own read-back both use.
    if let Some(eng) = engine {
        for dn in &eng.model.workbook.defined_names {
            workbook
                .define_name(&dn.name, &format!("={}", dn.formula))
                .map_err(|e| format!("Defined name error: {}", e))?;
        }
    }
    let bytes = workbook
        .save_to_buffer()
        .map_err(|e| format!("Save error: {}", e))?;
    super::sheet_protection::patch_package(bytes, sheets)
}

/// Whether `color` is a plain six-digit hex fill the chart writer can
/// emit as sRGB (TBL-002). Theme and indexed colors have no hex to keep.
fn is_chart_hex(color: &str) -> bool {
    let hex = color.strip_prefix('#').unwrap_or(color);
    hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A validation rule in xlsx's terms, or `None` where it has none (a
/// regex, an empty list, a list longer than Excel's 255 characters, a
/// range with no bounds).
fn xlsx_validation(rule: &crate::sheet::ValidationRule) -> Option<rust_xlsxwriter::DataValidation> {
    use crate::sheet::ValidationRule as V;
    use rust_xlsxwriter::{DataValidation, DataValidationRule as R};
    fn bounded<T: rust_xlsxwriter::IntoDataValidationValue + Copy>(min: Option<T>, max: Option<T>) -> Option<R<T>> {
        match (min, max) {
            (Some(a), Some(b)) => Some(R::Between(a, b)),
            (Some(a), None) => Some(R::GreaterThanOrEqualTo(a)),
            (None, Some(b)) => Some(R::LessThanOrEqualTo(b)),
            (None, None) => None,
        }
    }
    let clamp = |v: i64| v.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    match rule {
        V::List(items) if !items.is_empty() => DataValidation::new().allow_list_strings(items).ok(),
        V::List(_) | V::Regex(_) => None,
        V::WholeNumber { min, max } => bounded(min.map(clamp), max.map(clamp)).map(|r| DataValidation::new().allow_whole_number(r)),
        V::Decimal { min, max } => bounded(*min, *max).map(|r| DataValidation::new().allow_decimal_number(r)),
        V::TextLength { min, max } => {
            let len = |v: usize| v.min(u32::MAX as usize) as u32;
            bounded(min.map(len), max.map(len)).map(|r| DataValidation::new().allow_text_length(r))
        }
    }
}

/// The xlsx format a cell is written with: its number format and its
/// CellStyle, or `None` when both are the defaults.
/// `style` with the sheet's default font spelled out when that isn't
/// Calibri 11. rust_xlsxwriter's Format fonts default to Calibri 11 rather
/// than to the workbook's default, so a styled cell (bold, a fill…) that
/// relies on a Liberation Sans default would otherwise be written in
/// Calibri. Spelled out, it matches font 0 and reads back as "no font of
/// its own"; `wb_font` is font 0, which a later sheet may differ from.
fn with_sheet_font<'a>(
    style: &'a crate::style::CellStyle,
    sh: &SheetModel,
    wb_font: &(String, f64),
) -> std::borrow::Cow<'a, crate::style::CellStyle> {
    use crate::sheet::{DEFAULT_FONT_FAMILY, DEFAULT_FONT_SIZE};
    let own = |family: &str, size: f64| family != DEFAULT_FONT_FAMILY || (size - DEFAULT_FONT_SIZE).abs() > f64::EPSILON;
    let spell = own(&sh.default_font_family, sh.default_font_size) || sh.default_font_family != wb_font.0;
    let family_differs = spell && style.font_family.is_none();
    let size_differs = spell && style.font_size.is_none();
    if !family_differs && !size_differs {
        return std::borrow::Cow::Borrowed(style);
    }
    let mut s = style.clone();
    if family_differs {
        s.font_family = Some(sh.default_font_family.clone());
    }
    if size_differs {
        s.font_size = Some(sh.default_font_size);
    }
    std::borrow::Cow::Owned(s)
}

/// A text cell, run by run when it is rich text.
fn write_text(
    sheet: &mut rust_xlsxwriter::Worksheet,
    sh: &SheetModel,
    r: usize,
    c: usize,
    text: &str,
    format: Option<&rust_xlsxwriter::Format>,
    wb_font: &(String, f64),
) -> Result<(), String> {
    let (row, col) = (r as u32, c as u16);
    let written = match sh.rich_runs(r, c, text) {
        Some(runs) => {
            let cell_style = with_sheet_font(&sh.styles[r][c], sh, wb_font);
            let formats: Vec<rust_xlsxwriter::Format> = runs.iter().map(|run| run_format(run.font.as_ref(), &cell_style, wb_font)).collect();
            let parts: Vec<(&rust_xlsxwriter::Format, &str)> =
                formats.iter().zip(runs).filter(|(_, run)| !run.text.is_empty()).map(|(f, run)| (f, run.text.as_str())).collect();
            match format {
                Some(f) => sheet.write_rich_string_with_format(row, col, &parts, f),
                None => sheet.write_rich_string(row, col, &parts),
            }
        }
        None => match format {
            Some(f) => sheet.write_string_with_format(row, col, text, f),
            None => sheet.write_string(row, col, text),
        },
    };
    written.map(|_| ()).map_err(|e| format!("Write error: {}", e))
}

/// The font of one run of a rich-text cell; a run without a font of its
/// own writes the cell's, as Excel reads a run with no `rPr`.
fn run_format(font: Option<&crate::sheet::RunFont>, cell: &crate::style::CellStyle, wb_font: &(String, f64)) -> rust_xlsxwriter::Format {
    use rust_xlsxwriter::{Color, Format, FormatUnderline};
    let own = crate::sheet::RunFont {
        family: cell.font_family.clone(),
        size: cell.font_size,
        bold: cell.bold,
        italic: cell.italic,
        underline: cell.underline,
        strikethrough: cell.strikethrough,
        color: cell.color,
    };
    let font = font.unwrap_or(&own);
    let mut f = Format::new()
        .set_font_name(font.family.as_deref().unwrap_or(&wb_font.0))
        .set_font_size(font.size.unwrap_or(wb_font.1));
    if font.bold {
        f = f.set_bold();
    }
    if font.italic {
        f = f.set_italic();
    }
    if font.underline {
        f = f.set_underline(FormatUnderline::Single);
    }
    if font.strikethrough {
        f = f.set_font_strikethrough();
    }
    if let Some(c) = font.color {
        f = f.set_font_color(Color::RGB(((c.0 as u32) << 16) | ((c.1 as u32) << 8) | c.2 as u32));
    }
    f
}

fn cell_format(
    nf: &suite_common_core::format::NumberFormat,
    style: &crate::style::CellStyle,
    border: &crate::sheet::CellBorder,
    protection: &crate::sheet::CellProtection,
) -> Option<rust_xlsxwriter::Format> {
    use crate::sheet::BorderStyle;
    use crate::style::{HAlign, VAlign};
    use rust_xlsxwriter::{Color, Format, FormatAlign, FormatBorder, FormatUnderline};
    let code = xlsx_num_format(nf);
    if code.is_none() && style.is_default() && border.is_none() && protection.locked && !protection.hidden_formula {
        return None;
    }
    let rgb = |c: crate::style::Rgb| Color::RGB(((c.0 as u32) << 16) | ((c.1 as u32) << 8) | c.2 as u32);
    let mut f = Format::new();
    if !protection.locked {
        f = f.set_unlocked();
    }
    if protection.hidden_formula {
        f = f.set_hidden();
    }
    if !border.is_none() {
        let edge = |s: &BorderStyle| match s {
            BorderStyle::None => FormatBorder::None,
            BorderStyle::Solid => FormatBorder::Thin,
            BorderStyle::Medium => FormatBorder::Medium,
            BorderStyle::Thick => FormatBorder::Thick,
            BorderStyle::Dotted => FormatBorder::Dotted,
            BorderStyle::Dashed => FormatBorder::Dashed,
            BorderStyle::Double => FormatBorder::Double,
        };
        let to_u8 = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let (r, g, b) = border.color;
        let color = rgb(crate::style::Rgb(to_u8(r), to_u8(g), to_u8(b)));
        f = f
            .set_border_top(edge(&border.top))
            .set_border_bottom(edge(&border.bottom))
            .set_border_left(edge(&border.left))
            .set_border_right(edge(&border.right))
            .set_border_color(color);
    }
    if let Some(code) = code {
        f = f.set_num_format(&code);
    }
    if let Some(family) = &style.font_family {
        f = f.set_font_name(family);
    }
    if let Some(size) = style.font_size {
        f = f.set_font_size(size);
    }
    if style.bold {
        f = f.set_bold();
    }
    if style.italic {
        f = f.set_italic();
    }
    if style.underline {
        f = f.set_underline(FormatUnderline::Single);
    }
    if style.strikethrough {
        f = f.set_font_strikethrough();
    }
    if let Some(c) = style.color {
        f = f.set_font_color(rgb(c));
    }
    if let Some(c) = style.fill {
        f = f.set_background_color(rgb(c));
    }
    match style.h_align {
        HAlign::General => {}
        HAlign::Left => f = f.set_align(FormatAlign::Left),
        HAlign::Center => f = f.set_align(FormatAlign::Center),
        HAlign::Right => f = f.set_align(FormatAlign::Right),
    }
    match style.v_align {
        VAlign::Bottom => {}
        VAlign::Top => f = f.set_align(FormatAlign::Top),
        VAlign::Center => f = f.set_align(FormatAlign::VerticalCenter),
    }
    if style.wrap {
        f = f.set_text_wrap();
    }
    if style.indent > 0 {
        f = f.set_indent(style.indent);
    }
    Some(f)
}

/// Map our NumberFormat onto an xlsx number-format code, if non-default.
fn xlsx_num_format(nf: &suite_common_core::format::NumberFormat) -> Option<String> {
    super::numfmt::code_for_kind(&nf.kind)
}

/// The SheetModel default column width in px (COL_WIDTH).
fn tables_core_default_col_width() -> f64 {
    crate::sheet::COL_WIDTH
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::*;

    fn engine() -> TablesEngine {
        TablesEngine::new(20, 10).expect("engine")
    }

    fn write_temp(dir: &tempfile::TempDir, name: &str, content: &str) -> String {
        let p = dir.path().join(name);
        std::fs::write(&p, content).unwrap();
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn csv_import_basic_grid() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp(&dir, "t.csv", "a,b,c\n1,2,3\n");
        let mut e = engine();
        let (rows, cols) = load_file_into_engine(&path, &mut e).unwrap();
        assert_eq!((rows, cols), (2, 3));
        assert_eq!(e.cell(0, 0), "a");
        assert_eq!(e.cell(1, 2), "3");
    }

    #[test]
    fn csv_import_strips_quotes_and_whitespace() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp(&dir, "t.csv", "\"hello\" , world\n");
        let mut e = engine();
        load_file_into_engine(&path, &mut e).unwrap();
        assert_eq!(e.cell(0, 0), "hello");
        assert_eq!(e.cell(0, 1), "world");
    }

    #[test]
    fn tsv_import_uses_tab_delimiter() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp(&dir, "t.tsv", "x\ty\n");
        let mut e = engine();
        let (_, cols) = load_file_into_engine(&path, &mut e).unwrap();
        assert_eq!(cols, 2);
        assert_eq!(e.cell(0, 1), "y");
    }

    #[test]
    fn csv_import_quoted_fields_survive() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp(&dir, "t.csv", "\"Smith, John\",42,\"line1\nline2\"\n\"say \"\"hi\"\"\",7,x\n");
        let mut e = engine();
        let (rows, cols) = load_file_into_engine(&path, &mut e).unwrap();
        assert_eq!((rows, cols), (2, 3), "the quoted newline must not split the record");
        assert_eq!(e.cell(0, 0), "Smith, John");
        assert_eq!(e.cell(0, 1), "42");
        assert_eq!(e.cell(0, 2), "line1\nline2");
        assert_eq!(e.cell(1, 0), "say \"hi\"");
        assert_eq!(e.cell(1, 1), "7");
    }

    #[test]
    fn csv_formulas_evaluate_on_import() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp(&dir, "t.csv", "1,2,=A1+B1\n");
        let mut e = engine();
        load_file_into_engine(&path, &mut e).unwrap();
        assert_eq!(e.cell(0, 2), "3");
    }

    #[test]
    fn unsupported_extension_is_an_error() {
        let mut e = engine();
        let err = load_file_into_engine("/nonexistent/file.foo", &mut e).unwrap_err();
        assert!(err.contains("Unsupported format"));
    }

    #[test]
    fn missing_xlsx_is_an_error_not_a_panic() {
        let mut e = engine();
        assert!(load_file_into_engine("/nonexistent/file.xlsx", &mut e).is_err());
    }

    #[test]
    fn resized_row_heights_write_without_error() {
        // calamine (this app's xlsx reader) has no row-height-reading API,
        // so a full write/read round trip isn't possible yet — this
        // confirms the write side succeeds and only non-default rows
        // trigger a set_row_height_pixels call (default rows are left
        // alone rather than writing a redundant explicit height for
        // every single row).
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("row-height.xlsx");
        let mut sheet = SheetModel::new("Sheet1", 3, 2, 0);
        sheet.set_row_height(1, 60.0);
        save_sheets_to_xlsx(path.to_str().unwrap(), &[sheet]).unwrap();
        assert!(path.exists());
    }

    /// Font, fill, alignment and wrap survive a save and reopen: written
    /// through rust_xlsxwriter's Format, read back through styles.xml.
    #[test]
    fn cell_styles_round_trip_through_xlsx() {
        use crate::style::{CellStyle, HAlign, Rgb, VAlign};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("styles.xlsx").to_string_lossy().into_owned();
        let styled = CellStyle {
            font_family: Some("Liberation Serif".into()),
            font_size: Some(16.0),
            bold: true,
            italic: true,
            underline: true,
            color: Some(Rgb(0xC0, 0, 0)),
            fill: Some(Rgb(0xFF, 0xC7, 0xCE)),
            h_align: HAlign::Center,
            v_align: VAlign::Top,
            wrap: true,
            indent: 1,
            ..CellStyle::default()
        };
        let mut sheet = SheetModel::new("S", 3, 3, 0);
        sheet.data[0][0] = "styled".into();
        sheet.styles[0][0] = styled.clone();
        sheet.data[1][1] = "3.5".into();
        sheet.styles[1][1] = CellStyle { h_align: HAlign::Right, ..CellStyle::default() };
        sheet.data[2][2] = "plain".into();
        save_sheets_to_xlsx(&path, &[sheet]).unwrap();

        let (_, sheets) = crate::io::load_xlsx_workbook(&path).unwrap();
        let back = sheets[0].clone();
        assert_eq!(back.styles[0][0], styled);
        assert_eq!(back.styles[1][1].h_align, HAlign::Right);
        assert!(back.styles[2][2].is_default());
    }

    /// A sheet's pictures survive a save and reopen: same cell, offset and
    /// size, same bytes.
    #[test]
    fn pictures_round_trip_through_xlsx() {
        use crate::sheet::SheetPicture;
        // A 4x2 PNG.
        let png: std::sync::Arc<[u8]> = vec![137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 4, 0, 0, 0, 2, 8, 2, 0, 0, 0, 240, 202, 234, 52, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 71, 12, 72, 236, 255, 0, 103, 178, 7, 249, 38, 56, 227, 143, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130].into();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pic.xlsx").to_string_lossy().into_owned();
        let mut sheet = SheetModel::new("S", 6, 4, 0);
        sheet.data[0][0] = "logo below".into();
        sheet.pictures.push(SheetPicture { anchor: (2, 1), offset_px: (10.0, 4.0), width_px: 120.0, height_px: 60.0, data: png.clone() });
        save_sheets_to_xlsx(&path, &[sheet]).unwrap();

        let (_, sheets) = crate::io::load_workbook(&path).unwrap();
        let pics = &sheets[0].pictures;
        assert_eq!(pics.len(), 1, "the picture is saved");
        let p = &pics[0];
        assert_eq!(p.anchor, (2, 1));
        assert!((p.offset_px.0 - 10.0).abs() < 1.5 && (p.offset_px.1 - 4.0).abs() < 1.5, "{:?}", p.offset_px);
        assert!((p.width_px - 120.0).abs() < 1.5 && (p.height_px - 60.0).abs() < 1.5, "{} x {}", p.width_px, p.height_px);
        assert_eq!(&p.data[..], &png[..]);
    }

    /// A rich-text cell's runs survive a save and reopen.
    #[test]
    fn rich_text_round_trips_through_xlsx() {
        use crate::sheet::{RunFont, TextRun};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rich.xlsx").to_string_lossy().into_owned();
        let mut sheet = SheetModel::new("S", 2, 2, 0);
        sheet.data[0][1] = "Claim Form\nv2.5.1".into();
        let runs = vec![
            TextRun { text: "Claim Form\n".into(), font: Some(RunFont { bold: true, size: Some(14.0), ..RunFont::default() }) },
            TextRun { text: "v2.5.1".into(), font: Some(RunFont { italic: true, size: Some(10.0), family: Some("Verdana".into()), ..RunFont::default() }) },
        ];
        sheet.rich_text.insert((0, 1), runs.into());
        save_sheets_to_xlsx(&path, &[sheet]).unwrap();

        let (_, sheets) = crate::io::load_workbook(&path).unwrap();
        let back = sheets[0].rich_runs(0, 1, "Claim Form\nv2.5.1").expect("the runs read back");
        let (title, version) = (back[0].font.as_ref().unwrap(), back[1].font.as_ref().unwrap());
        assert!(title.bold && !title.italic);
        assert_eq!(title.size, Some(14.0));
        assert!(version.italic && !version.bold);
        assert_eq!((version.family.as_deref(), version.size), (Some("Verdana"), Some(10.0)));
    }

    /// #920 (tables/wrap-text): a narrow column holding a wrapped cell —
    /// the fixture's shape — survives a save and reopen with the wrap
    /// flag and Excel's pixel width intact (width 12 chars is 84 px at
    /// Calibri 11's 7 px digit width; the grid draws and auto-fits from
    /// those two values).
    #[test]
    fn narrow_wrapped_column_round_trips_through_xlsx() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wrap.xlsx").to_string_lossy().into_owned();
        let mut sheet = SheetModel::new("Sheet1", 3, 3, 0);
        sheet.data[0][0] = "This long text wraps inside a narrow cell".into();
        sheet.styles[0][0].wrap = true;
        sheet.set_col_width(0, 84.0);
        save_sheets_to_xlsx(&path, &[sheet]).unwrap();

        let (_, sheets) = crate::io::load_xlsx_workbook(&path).unwrap();
        let back = &sheets[0];
        assert!(back.styles[0][0].wrap, "wrap flag survives the round trip");
        assert_eq!(back.col_width(0), 84.0, "width 12 chars reads back as 84 px");
        assert_eq!(back.col_width(1), crate::sheet::COL_WIDTH, "untouched columns stay default");
    }

    /// Borders were neither read nor written: a boxed table opened unboxed
    /// and saved that way. Weight, colour and an empty bordered cell all
    /// survive a save and reopen now.
    /// A sheet whose default font isn't Calibri 11 (one read from Calc)
    /// keeps it through an xlsx save as the workbook's default font, so a
    /// cell typed in after reopening is drawn in it too.
    #[test]
    fn a_sheets_default_font_survives_an_xlsx_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("font.xlsx").to_string_lossy().into_owned();
        let mut sheet = SheetModel::new("S", 2, 2, 0);
        (sheet.default_font_family, sheet.default_font_size) = ("Liberation Sans".into(), 10.0);
        sheet.data[0][0] = "plain".into();
        sheet.data[1][1] = "big".into();
        sheet.styles[1][1].font_size = Some(20.0);
        save_sheets_to_xlsx(&path, &[sheet]).unwrap();

        let (_, sheets) = crate::io::load_xlsx_workbook(&path).unwrap();
        let s = &sheets[0];
        let font = |r: usize, c: usize| {
            let st = &s.styles[r][c];
            (st.font_family.clone().unwrap_or(s.default_font_family.clone()), st.font_size.unwrap_or(s.default_font_size))
        };
        assert_eq!(font(0, 0), ("Liberation Sans".into(), 10.0));
        assert_eq!(font(1, 1), ("Liberation Sans".into(), 20.0));
        assert_eq!((s.default_font_family.as_str(), s.default_font_size), ("Liberation Sans", 10.0), "the workbook default");
        assert!(s.styles[0][0].font_family.is_none(), "a plain cell relies on the default rather than naming it");
        // Our 64 px default column width still reads back as 64 px.
        assert_eq!(s.col_width(0), crate::sheet::COL_WIDTH);
    }

    #[test]
    fn cell_borders_round_trip_through_xlsx() {
        use crate::sheet::{BorderStyle, CellBorder};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("borders.xlsx").to_string_lossy().into_owned();
        let mut sheet = SheetModel::new("S", 3, 3, 0);
        sheet.data[0][0] = "boxed".into();
        sheet.borders[0][0] = CellBorder::outline(BorderStyle::Thick, (0.0, 0.0, 0.0));
        let mixed = CellBorder {
            top: BorderStyle::Solid,
            bottom: BorderStyle::Medium,
            left: BorderStyle::Dashed,
            right: BorderStyle::None,
            color: (1.0, 0.0, 0.0),
        };
        sheet.borders[1][1] = mixed.clone();
        save_sheets_to_xlsx(&path, &[sheet]).unwrap();

        let (_, sheets) = crate::io::load_xlsx_workbook(&path).unwrap();
        assert_eq!(sheets[0].borders[0][0], CellBorder::outline(BorderStyle::Thick, (0.0, 0.0, 0.0)));
        assert_eq!(sheets[0].borders[1][1], mixed, "an empty cell keeps its border");
        assert!(sheets[0].borders[2][2].is_none());
    }

    #[test]
    fn xlsx_round_trip_preserves_grid() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rt.xlsx").to_string_lossy().into_owned();

        let mut sheet = SheetModel::new("Round Trip", 3, 3, 0);
        sheet.data[0][0] = "hello".into();
        sheet.data[0][1] = "42".into();
        sheet.data[2][2] = "3.5".into();
        save_sheets_to_xlsx(&path, &[sheet]).unwrap();

        let mut e = engine();
        let (rows, cols) = load_file_into_engine(&path, &mut e).unwrap();
        assert_eq!(e.cell(0, 0), "hello");
        assert_eq!(e.cell(0, 1), "42");
        assert_eq!(e.cell(2, 2), "3.5", "the value itself, not a 2-dp rendering of it");
        assert!(rows >= 3 && cols >= 3);
    }

    #[test]
    fn xlsx_round_trip_preserves_inf_and_nan_as_text() {
        // Rust's f64::from_str accepts "inf"/"nan" (any case) as valid
        // floats, but a user typing that text means literal text, not
        // IEEE-754 infinity/NaN — regression test for the round-trip
        // corruption ("inf" -> written as numeric infinity -> read back
        // as "INF") caught by tables-core/tests/it/property.rs.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inf.xlsx").to_string_lossy().into_owned();

        let mut sheet = SheetModel::new("Sheet1", 2, 2, 0);
        sheet.data[0][0] = "inf".into();
        sheet.data[0][1] = "NaN".into();
        sheet.data[1][0] = "-Infinity".into();
        save_sheets_to_xlsx(&path, &[sheet]).unwrap();

        let mut e = engine();
        load_file_into_engine(&path, &mut e).unwrap();
        assert_eq!(e.cell(0, 0), "inf");
        assert_eq!(e.cell(0, 1), "NaN");
        assert_eq!(e.cell(1, 0), "-Infinity");
    }

    #[test]
    fn formulas_survive_as_formulas() {
        use calamine::{open_workbook, Reader};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.xlsx");

        let mut e = engine();
        e.set_cell_text(0, 0, "2").unwrap();
        e.set_cell_text(0, 1, "3").unwrap();
        e.set_cell_text(1, 0, "=A1+B1").unwrap();
        e.evaluate();
        let mut sheet = SheetModel::new("S", 3, 3, 0);
        sheet.data[0][0] = "2".into();
        sheet.data[0][1] = "3".into();
        sheet.data[1][0] = "5".into();
        save_sheets_to_xlsx_with_engine(path.to_str().unwrap(), &[sheet], Some(&e)).unwrap();

        let mut wb: calamine::Xlsx<_> = open_workbook(&path).unwrap();
        let names = wb.sheet_names().to_vec();
        let formulas = wb.worksheet_formula(&names[0]).unwrap();
        let has = formulas.rows().flatten().any(|f| f.contains("A1+B1"));
        assert!(has, "formula not written as formula");
    }

    #[test]
    fn formulas_on_each_sheet_are_written_as_formulas() {
        use calamine::{open_workbook, Reader};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("multi.xlsx");
        let mut engine = TablesEngine::new(3, 3).unwrap();
        engine.set_cell_text(0, 0, "2").unwrap();
        engine.set_cell_text(0, 1, "=A1*2").unwrap();
        engine.add_sheet("Sheet2").unwrap();
        engine.set_active_sheet(1).unwrap();
        engine.set_cell_text(0, 0, "3").unwrap();
        engine.set_cell_text(0, 1, "=A1*3").unwrap();

        let first = SheetModel::new("Sheet1", 3, 3, 0);
        let second = SheetModel::new("Sheet2", 3, 3, 1);
        save_sheets_to_xlsx_with_engine(path.to_str().unwrap(), &[first, second], Some(&engine))
            .unwrap();

        let mut book: calamine::Xlsx<_> = open_workbook(&path).unwrap();
        for (name, formula) in [("Sheet1", "A1*2"), ("Sheet2", "A1*3")] {
            let formulas = book.worksheet_formula(name).unwrap();
            assert!(formulas
                .rows()
                .flatten()
                .any(|value| value.contains(formula)));
        }
    }

    #[test]
    fn xlsx_workbook_loader_preserves_sheet_order_and_cross_sheet_formula() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("multi-load.xlsx");
        let mut engine = TablesEngine::new(3, 3).unwrap();
        engine.set_cell_text(0, 0, "4").unwrap();
        engine.add_sheet("Rates").unwrap();
        engine.set_active_sheet(1).unwrap();
        engine.set_cell_text(0, 0, "=Sheet1!A1*5").unwrap();
        engine.set_active_sheet(0).unwrap();
        let mut first = SheetModel::new("Sheet1", 3, 3, 0);
        first.sync_from_engine(&engine);
        engine.set_active_sheet(1).unwrap();
        let mut second = SheetModel::new("Rates", 3, 3, 1);
        second.sync_from_engine(&engine);
        let sheets = [first, second];
        save_sheets_to_xlsx_with_engine(path.to_str().unwrap(), &sheets, Some(&engine)).unwrap();

        let (mut loaded, sheets) = load_xlsx_workbook(path.to_str().unwrap()).unwrap();
        assert_eq!(
            sheets
                .iter()
                .map(|sheet| sheet.name.as_str())
                .collect::<Vec<_>>(),
            ["Sheet1", "Rates"]
        );
        loaded.set_active_sheet(1).unwrap();
        assert_eq!(loaded.formula(0, 0).as_deref(), Some("Sheet1!A1*5"));
        assert_eq!(loaded.cell(0, 0), "20");
    }

    /// Print titles (#2922) are read from `_xlnm.Print_Titles`, belong to
    /// their own sheet, and are written back.
    #[test]
    fn print_titles_round_trip_through_load_xlsx_workbook() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("titles.xlsx");
        let mut s1 = SheetModel::new("Sheet1", 20, 6, 0);
        s1.print_title_rows = Some((3, 3));
        s1.print_title_cols = Some((0, 1));
        let mut s2 = SheetModel::new("Costs, 2026", 20, 6, 1);
        s2.print_title_rows = Some((0, 1));
        let s3 = SheetModel::new("Plain", 4, 4, 2);
        save_sheets_to_xlsx(path.to_str().unwrap(), &[s1, s2, s3]).unwrap();

        let (_engine, sheets) = load_xlsx_workbook(path.to_str().unwrap()).unwrap();
        let get = |name: &str| sheets.iter().find(|s| s.name == name).unwrap();
        assert_eq!((get("Sheet1").print_title_rows, get("Sheet1").print_title_cols), (Some((3, 3)), Some((0, 1))));
        assert_eq!((get("Costs, 2026").print_title_rows, get("Costs, 2026").print_title_cols), (Some((0, 1)), None));
        assert_eq!((get("Plain").print_title_rows, get("Plain").print_title_cols), (None, None));
    }

    #[test]
    fn print_area_hidden_rows_and_page_setup_round_trip_through_load_xlsx_workbook() {
        use suite_common_core::print::{Orientation, PageSize};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("props.xlsx");

        let mut s1 = SheetModel::new("Sheet1", 5, 5, 0);
        s1.print_area = Some((0, 0, 2, 1));
        s1.hidden_rows_manual.insert(3);
        s1.hidden_cols.insert(4);
        s1.page_setup.size = PageSize::A3;
        s1.page_setup.orientation = Orientation::Landscape;
        s1.row_breaks.insert(2);
        s1.col_breaks.insert(1);
        let s2 = SheetModel::new("Sheet2", 4, 4, 1);
        save_sheets_to_xlsx(path.to_str().unwrap(), &[s1, s2]).unwrap();

        let (_engine, sheets) = load_xlsx_workbook(path.to_str().unwrap()).unwrap();
        let loaded_s1 = sheets.iter().find(|s| s.name == "Sheet1").unwrap();
        let loaded_s2 = sheets.iter().find(|s| s.name == "Sheet2").unwrap();

        assert_eq!(loaded_s1.print_area, Some((0, 0, 2, 1)));
        assert!(loaded_s1.is_row_hidden(3));
        assert!(loaded_s1.is_col_hidden(4));
        assert_eq!(loaded_s1.page_setup.size, PageSize::A3);
        assert_eq!(loaded_s1.page_setup.orientation, Orientation::Landscape);
        assert!(loaded_s1.row_breaks.contains(&2));
        assert!(loaded_s1.col_breaks.contains(&1));

        assert_eq!(loaded_s2.print_area, None, "Sheet2 must not inherit Sheet1's print area");
        assert!(!loaded_s2.is_row_hidden(3));
        assert!(!loaded_s2.is_col_hidden(4));
        assert!(loaded_s2.row_breaks.is_empty());
        assert!(loaded_s2.col_breaks.is_empty());
    }

    #[test]
    fn printed_headings_round_trip_per_sheet() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("headings.xlsx");
        let mut s1 = SheetModel::new("Sheet1", 3, 3, 0);
        s1.print_headings = true;
        let s2 = SheetModel::new("Sheet2", 3, 3, 1);
        save_sheets_to_xlsx(path.to_str().unwrap(), &[s1, s2]).unwrap();

        let (_engine, sheets) = load_xlsx_workbook(path.to_str().unwrap()).unwrap();
        let by_name = |n: &str| sheets.iter().find(|s| s.name == n).unwrap();
        assert!(by_name("Sheet1").print_headings);
        assert!(!by_name("Sheet2").print_headings, "Sheet2 never asked for headings");
    }

    /// A sheet's header and footer survive a save and reload as the file
    /// wrote them, `&` codes and XML specials included (#2901).
    #[test]
    fn headers_and_footers_round_trip_per_sheet() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("furniture.xlsx");
        let mut s1 = SheetModel::new("Sheet1", 3, 3, 0);
        s1.print_header = "&C&\"Arial,Bold\"Q&&A <draft>".into();
        s1.print_footer = "&L&D&RPage &P of &N".into();
        let s2 = SheetModel::new("Sheet2", 3, 3, 1);
        save_sheets_to_xlsx(path.to_str().unwrap(), &[s1, s2]).unwrap();

        let (_engine, sheets) = load_xlsx_workbook(path.to_str().unwrap()).unwrap();
        let by_name = |n: &str| sheets.iter().find(|s| s.name == n).unwrap();
        assert_eq!(by_name("Sheet1").print_header, "&C&\"Arial,Bold\"Q&&A <draft>");
        assert_eq!(by_name("Sheet1").print_footer, "&L&D&RPage &P of &N");
        assert_eq!((by_name("Sheet2").print_header.as_str(), by_name("Sheet2").print_footer.as_str()), ("", ""));
    }

    /// Print scale and fit-to-page survive a save and reload; they used to
    /// be dropped, so a sheet set to 46% or one page wide came back at 100%.
    #[test]
    fn print_scale_and_fit_to_page_round_trip_through_xlsx() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scale.xlsx");
        let setups = [(0.46, None), (1.0, Some((1, 0))), (1.0, Some((2, 3))), (1.0, None)];
        let sheets: Vec<_> = setups
            .iter()
            .enumerate()
            .map(|(i, &(scale, fit))| {
                let mut s = SheetModel::new(&format!("Sheet{}", i + 1), 3, 3, i as u32);
                s.page_setup.scale = scale;
                s.page_setup.fit_to_pages = fit;
                s
            })
            .collect();
        save_sheets_to_xlsx(path.to_str().unwrap(), &sheets).unwrap();

        let (_engine, loaded) = load_xlsx_workbook(path.to_str().unwrap()).unwrap();
        let got: Vec<_> = loaded.iter().map(|s| (s.page_setup.scale, s.page_setup.fit_to_pages)).collect();
        assert_eq!(got, setups.to_vec());
    }

    #[test]
    fn defined_names_round_trip_through_xlsx() {
        // A single-cell name, used directly in a formula, exercises both
        // that names survive round-tripping AND that the round-tripped
        // name is genuinely usable, not just bookkeeping. (A range-valued
        // name in a scalar formula context, e.g. `=Total*2` where Total
        // is a 3-cell range, hits an unrelated IronCalc implicit-
        // intersection panic — an upstream engine limitation, not
        // something this persistence slice needs to work around.)
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("names-rt.xlsx");
        let mut engine = TablesEngine::new(4, 2).unwrap();
        engine.set_cell_text(0, 0, "21").unwrap();
        engine
            .model
            .new_defined_name("Rate", None, "Sheet1!$A$1")
            .unwrap();
        engine.set_cell_text(1, 0, "=Rate*2").unwrap();
        engine.evaluate();
        let mut sheet = SheetModel::new("Sheet1", 4, 2, 0);
        sheet.sync_from_engine(&engine);
        save_sheets_to_xlsx_with_engine(path.to_str().unwrap(), &[sheet], Some(&engine)).unwrap();

        let (mut loaded, _sheets) = load_xlsx_workbook(path.to_str().unwrap()).unwrap();
        let names = &loaded.model.workbook.defined_names;
        assert_eq!(names.len(), 1);
        assert_eq!(names[0].name, "Rate");
        assert_eq!(names[0].formula, "Sheet1!$A$1");
        assert_eq!(loaded.formula(1, 0).as_deref(), Some("Rate*2"));
        loaded.evaluate();
        assert_eq!(loaded.cell(1, 0), "42");
    }

    #[test]
    fn number_formats_written_to_xlsx() {
        use suite_common_core::format::{NumberFormat, NumberFormatKind};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fmt.xlsx");
        let mut sheet = SheetModel::new("Fmt", 2, 2, 0);
        sheet.data[0][0] = "0.5".into();
        sheet.formats[0][0] = NumberFormat {
            kind: NumberFormatKind::Percent(1),
        };
        save_sheets_to_xlsx(path.to_str().unwrap(), &[sheet]).unwrap();
        // the format lives in styles.xml; presence check via zip
        let bytes = std::fs::read(&path).unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut styles = String::new();
        use std::io::Read as _;
        zip.by_name("xl/styles.xml")
            .unwrap()
            .read_to_string(&mut styles)
            .unwrap();
        assert!(
            styles.contains("0.0%"),
            "percent format missing from styles: {styles}"
        );
    }
}
