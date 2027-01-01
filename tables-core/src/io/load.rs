// load.rs — xlsx/ods/csv/tsv import into the engine.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Split out of io.rs (issue #247).

use super::props::{parse_print_titles, parse_sheet_qualified_range, read_sheet_props_from_ods_within, read_sheet_props_from_xlsx};

// io.rs — Spreadsheet file I/O: xlsx/ods/csv/tsv import, xlsx export.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Extracted from tables/src/window.rs so it is unit-testable without GTK.

use crate::engine::TablesEngine;
use crate::sheet::SheetModel;
use calamine::{open_workbook, Data, Reader};

fn data_to_string(cell: &Data) -> String {
    match cell {
        Data::String(s) => s.clone(),
        Data::Float(f) => f.to_string(),
        Data::Int(i) => i.to_string(),
        Data::Bool(b) => b.to_string(),
        Data::DateTime(d) => d.to_string(),
        // An ods date (`office:date-value`) arrives as ISO text; it becomes
        // the serial number an xlsx date is, so formats and formulas treat
        // both alike. It used to fall through to "" and the date was lost.
        Data::DateTimeIso(s) => super::ods_numfmt::iso_to_serial(s).map_or_else(|| s.clone(), |n| n.to_string()),
        Data::Error(e) => format!("#{}", e),
        _ => String::new(),
    }
}

/// Put a file's cell into the engine: its text as text (never parsed as a
/// number, boolean or formula), anything else as its value.
fn put_data(engine: &mut TablesEngine, row: usize, col: usize, cell: &Data) -> Result<(), String> {
    match cell {
        Data::String(s) if !s.is_empty() => engine.put_cell_literal_text(row, col, s),
        other => engine.put_cell_text(row, col, &data_to_string(other)),
    }
}

/// Grid size needed to hold `range` *at its own coordinates*, as (rows, cols).
///
/// `height()`/`width()` describe how big the range is, not where it sits. A
/// sheet whose only content is D4 has height 1 and width 1, but needs a 4x4
/// grid — treating the size as the extent silently drops every cell that is
/// not in the top-left corner (#324, and the "flaky" unicode property test in
/// #377/#371/#358 which only ever failed on grids that left A1 empty).
fn range_extent<T: calamine::CellType>(range: &calamine::Range<T>) -> (usize, usize) {
    match range.end() {
        Some((row, col)) => (row as usize + 1, col as usize + 1),
        None => (0, 0),
    }
}

/// One xlsx worksheet's values and formulas, refused before calamine builds
/// its ranges when they would reach further than a sheet may open at.
/// calamine's `worksheet_range` and `worksheet_formula` allocate every cell
/// of the bounding box (`Range::from_sparse`), so a file holding A1 and
/// XFD1048576 alone would ask for 17 billion cells (#1983). The cells are
/// streamed here instead, their extent checked, and only then made ranges.
fn read_xlsx_sheet<RS: std::io::Read + std::io::Seek>(
    book: &mut calamine::Xlsx<RS>,
    name: &str,
) -> Result<(calamine::Range<Data>, calamine::Range<String>), String> {
    use calamine::{Cell, DataRef, XlsxError};
    let sheet_err = |e: XlsxError| format!("Cannot read sheet: {e}");
    let mut values: Vec<Cell<Data>> = Vec::new();
    match book.worksheet_cells_reader(name) {
        Ok(mut reader) => {
            while let Some(cell) = reader.next_cell().map_err(sheet_err)? {
                if !matches!(cell.get_value(), DataRef::Empty) {
                    values.push(Cell::new(cell.get_position(), Data::from(cell.get_value().clone())));
                }
            }
        }
        // A chartsheet or dialog sheet: no cells, as calamine treats it.
        Err(XlsxError::NotAWorksheet(_)) => return Ok((calamine::Range::default(), calamine::Range::default())),
        Err(e) => return Err(sheet_err(e)),
    }
    let mut formulas: Vec<Cell<String>> = Vec::new();
    {
        let mut reader = book.worksheet_cells_reader(name).map_err(|e| format!("Cannot read formulas: {e}"))?;
        while let Some(cell) = reader.next_formula().map_err(|e| format!("Cannot read formulas: {e}"))? {
            if !cell.get_value().is_empty() {
                formulas.push(cell);
            }
        }
    }
    let reach = values
        .iter()
        .map(Cell::get_position)
        .chain(formulas.iter().map(Cell::get_position))
        .fold((0usize, 0usize), |(rows, cols), (r, c)| (rows.max(r as usize + 1), cols.max(c as usize + 1)));
    crate::sheet::check_cell_budget([(
        name,
        reach.0.max(crate::sheet::DEFAULT_ROWS),
        reach.1.max(crate::sheet::DEFAULT_COLS),
    )])?;
    // calamine 0.39 refuses a sparse range past its own cell limit
    // (RUSTSEC-2026-0628); the budget above is the tighter one, so this
    // only reports what it says.
    let too_big = |e: calamine::CellLimitExceeded| format!("Cannot read sheet {name}: {e}");
    Ok((
        calamine::Range::from_sparse(values).map_err(too_big)?,
        calamine::Range::from_sparse(formulas).map_err(too_big)?,
    ))
}

/// Import a value-only range (xls, or an xlsx without formulas) into the
/// engine at its own coordinates. A cell the engine rejects fails the
/// import with its coordinates rather than landing a workbook that is
/// silently missing content.
fn load_range_into_engine(
    range: &calamine::Range<Data>,
    engine: &mut TablesEngine,
) -> Result<(usize, usize), String> {
    // `rows()` yields the range's own rows, so its indices are relative to
    // `start()`. Writing them straight to the engine would shift a sheet whose
    // content begins at B2 up and left into A1.
    // Only the cells that hold something: the engine starts empty, so
    // writing "" to every blank in the bounding box was all cost (#1983).
    let (row0, col0) = range.start().unwrap_or((0, 0));
    for (r, c, cell) in range.used_cells() {
        put_data(engine, row0 as usize + r, col0 as usize + c, cell)
            .map_err(|e| format!("import {e}"))?;
    }
    engine.evaluate();
    let (rows, cols) = range_extent(range);
    Ok((rows.max(1), cols.max(1)))
}

/// Import values plus formulas into the engine: formulas (with the `=`
/// IronCalc parses) as inputs, plain values as text. Same failure
/// contract as [`load_range_into_engine`]: a rejected cell fails the
/// import rather than landing partial content.
fn load_xlsx_ranges_into_engine(
    values: &calamine::Range<Data>,
    formulas: &calamine::Range<String>,
    engine: &mut TablesEngine,
) -> Result<(usize, usize), String> {
    // Absolute extents, not range sizes: the ranges are addressed in
    // absolute sheet coordinates, so the bounds must be too.
    let (value_rows, value_cols) = range_extent(values);
    let (formula_rows, formula_cols) = range_extent(formulas);
    let rows = value_rows.max(formula_rows);
    let cols = value_cols.max(formula_cols);
    // Only the cells that hold something. This used to visit every cell of
    // the rectangle from A1 to the farthest one, writing "" into the blanks:
    // a file whose one cell sits near XFD1048576 meant billions of engine
    // writes (#1983). A cell with a formula loads as the formula, any other
    // as its value.
    let (vr0, vc0) = values.start().unwrap_or((0, 0));
    // A formula over another workbook (`'[1]Sheet'!A1`) can't be
    // recalculated without it: it loads as the value the file cached for
    // it, as Excel and Calc show it until the link is updated, rather than
    // as #REF!. The package scan reports the link as not carried.
    let live = |f: &String| !f.is_empty() && !names_another_workbook(f);
    for (r, c, cell) in values.used_cells() {
        let (row, col) = (vr0 + r as u32, vc0 + c as u32);
        if formulas.get_value((row, col)).is_some_and(live) {
            continue;
        }
        put_data(engine, row as usize, col as usize, cell).map_err(|e| format!("import {e}"))?;
    }
    let (fr0, fc0) = formulas.start().unwrap_or((0, 0));
    for (r, c, formula) in formulas.used_cells() {
        if !live(formula) {
            continue;
        }
        let input = if formula.starts_with('=') {
            formula.to_string()
        } else {
            format!("={formula}")
        };
        engine.put_cell_text(fr0 as usize + r, fc0 as usize + c, &input)
            .map_err(|e| format!("import {e}"))?;
    }
    engine.evaluate();
    Ok((rows.max(1), cols.max(1)))
}

/// Whether a formula refers to another workbook: an external reference's
/// index in brackets (`[1]Sheet1!A1`, `'[2]Q1:Q4'!B2`), outside any string
/// and not after a name, where brackets index a table's column
/// (`Sales[2024]`).
fn names_another_workbook(formula: &str) -> bool {
    let b = formula.as_bytes();
    let mut in_string = false;
    for i in 0..b.len() {
        match b[i] {
            b'"' => in_string = !in_string,
            b'[' if !in_string => {
                let after_name = i > 0 && (b[i - 1].is_ascii_alphanumeric() || matches!(b[i - 1], b'_' | b'.' | b']' | b'['));
                let digits = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
                if !after_name && digits > 0 && b.get(i + 1 + digits) == Some(&b']') {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// A file's merges, each cut to the part of it inside `sheet`, as a merge
/// made in the app must be (`controller::ops`, `Op::Merge`). A file can
/// state a merge of the whole grid in forty bytes, and the writer, the
/// export and the used range walk every cell a merge covers: the sheet
/// opened, and the first save ran out of memory. A merge left with one
/// cell is no merge.
fn merges_within(sheet: &SheetModel, merges: &[(usize, usize, usize, usize)]) -> Vec<(usize, usize, usize, usize)> {
    merges
        .iter()
        .filter(|(r, c, _, _)| *r < sheet.rows && *c < sheet.cols)
        .map(|&(r, c, rows, cols)| (r, c, rows.min(sheet.rows - r), cols.min(sheet.cols - c)))
        .filter(|&(_, _, rows, cols)| rows > 1 || cols > 1)
        .collect()
}

/// `.xlsb` is a binary container, not the XML package the xlsx reader
/// parses; it used to be handed to that reader anyway and fail with a bare
/// "Cannot open file" (#1206).
const XLSB_UNSUPPORTED: &str = "Tables cannot open Excel binary workbooks (.xlsb). \
     Save it as .xlsx in Excel or LibreOffice, then open that.";

/// Load a spreadsheet file into the engine. Returns (rows, cols).
pub fn load_file_into_engine(
    path: &str,
    engine: &mut TablesEngine,
) -> Result<(usize, usize), String> {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    match ext.as_str() {
        // Legacy BIFF .xls is not an OOXML package; opening it as Xlsx fails
        // with a confusing "cannot open" rather than reading the file.
        "xls" => {
            let mut wb: calamine::Xls<_> =
                open_workbook(path).map_err(|e| format!("Cannot open file: {}", e))?;
            let sheet_names = wb.sheet_names().to_vec();
            if sheet_names.is_empty() {
                return Err("No sheets found".into());
            }
            let range = wb
                .worksheet_range(&sheet_names[0])
                .map_err(|e| format!("Cannot read sheet: {}", e))?;
            load_range_into_engine(&range, engine)
        }
        "xlsb" => Err(XLSB_UNSUPPORTED.to_string()),
        "xlsx" | "xlsm" => {
            let mut wb: calamine::Xlsx<_> =
                open_workbook(path).map_err(|e| format!("Cannot open file: {}", e))?;
            let sheet_names = wb.sheet_names().to_vec();
            if sheet_names.is_empty() {
                return Err("No sheets found".into());
            }
            let (range, formulas) = read_xlsx_sheet(&mut wb, &sheet_names[0])?;
            load_xlsx_ranges_into_engine(&range, &formulas, engine)
        }
        "ods" => {
            let mut wb: calamine::Ods<_> =
                open_workbook(path).map_err(|e| format!("Cannot open file: {}", e))?;
            let sheet_names = wb.sheet_names().to_vec();
            if sheet_names.is_empty() {
                return Err("No sheets found".into());
            }
            let range = wb
                .worksheet_range(&sheet_names[0])
                .map_err(|e| format!("Cannot read sheet: {}", e))?;
            let formulas = wb
                .worksheet_formula(&sheet_names[0])
                .map_err(|e| format!("Cannot read formulas: {}", e))?;
            load_xlsx_ranges_into_engine(&range, &super::odf_formula::a1_formulas(&formulas), engine)
        }
        // The name says which delimiter; only a file misnamed as a workbook
        // has its delimiter guessed (load_text_workbook).
        "csv" | "tsv" => load_delimited_into_engine(path, Some(if ext == "tsv" { '\t' } else { ',' }), engine),
        _ => Err(format!("Unsupported format: .{}", ext)),
    }
}

/// Load a delimited text file into the engine: comma-separated unless
/// `delim` says otherwise or, with none given, the first line is plainly
/// tab- or semicolon-separated. Text that is not UTF-8 is read as Latin-1,
/// as the GOV.UK statistics CSVs are (ISO-8859-1).
fn load_delimited_into_engine(
    path: &str,
    delim: Option<char>,
    engine: &mut TablesEngine,
) -> Result<(usize, usize), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Cannot read file: {}", e))?;
    let content = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(e) => e.into_bytes().iter().map(|&b| b as char).collect(),
    };
    let delim = delim.unwrap_or_else(|| guess_delimiter(&content));
    let records = parse_delimited(&content, delim);
    let mut max_cols = 0usize;
    for (r, cols) in records.iter().enumerate() {
        max_cols = max_cols.max(cols.len());
        for (c, val) in cols.iter().enumerate() {
            engine
                .put_cell_text(r, c, val)
                .map_err(|e| format!("import {e}"))?;
        }
    }
    engine.evaluate();
    Ok((records.len().max(1), max_cols.max(1)))
}

/// The delimiter a text table's first record uses most, outside quoted
/// fields: comma, tab or semicolon, comma when none. A header such as
/// `"Tags (a; b; c)",Count` is comma-separated.
fn guess_delimiter(content: &str) -> char {
    let mut counts = [0usize; 3];
    let mut quoted = false;
    for ch in content.chars() {
        match ch {
            '"' => quoted = !quoted,
            '\n' | '\r' if !quoted => break,
            ',' if !quoted => counts[0] += 1,
            '\t' if !quoted => counts[1] += 1,
            ';' if !quoted => counts[2] += 1,
            _ => {}
        }
    }
    let delims = [',', '\t', ';'];
    let best = (0..3).max_by_key(|&i| (counts[i], i == 0)).unwrap_or(0);
    if counts[best] == 0 { ',' } else { delims[best] }
}

/// What a file holds, by its first bytes, whatever its name says.
#[derive(Debug, PartialEq)]
enum Content {
    /// A zip package: xlsx, xlsm or ods.
    Zip,
    /// An OLE compound file: a legacy .xls.
    Ole,
    /// Anything else, read as delimited text.
    Text,
}

fn sniff(path: &str) -> Option<Content> {
    use std::io::Read;
    let mut head = [0u8; 512];
    let n = std::fs::File::open(path).ok()?.read(&mut head).ok()?;
    let head = &head[..n];
    Some(if head.starts_with(b"PK\x03\x04") {
        Content::Zip
    } else if head.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) {
        Content::Ole
    } else if head.iter().find(|b| !b.is_ascii_whitespace()).is_none_or(|&b| b == b'<') {
        // Empty, or markup (an HTML error page saved under the download's
        // name, a flat XML document): not a table of text, so the file is
        // opened as its name says and fails there with a load error.
        return None;
    } else if head.iter().any(|&b| b == 0 || (b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0c))) {
        // Binary: a corrupt, truncated or zero-filled download. Opened as
        // its name says, it fails with a load error rather than showing a
        // sheet of junk that a save would write over the file.
        return None;
    } else {
        Content::Text
    })
}

/// Parse CSV/TSV text into records of fields, following RFC 4180 (#1979):
/// a field wrapped in double quotes may contain the delimiter, newlines,
/// and `""` for a literal quote. The previous import split each physical
/// line on the delimiter and stripped quote characters, which shredded
/// exactly those fields — `"Smith, John"` became two cells and a quoted
/// multi-line note became several rows.
///
/// Deliberate leniencies, kept from the old importer and from what real
/// files do: a UTF-8 BOM is skipped; whitespace around an *unquoted*
/// field is trimmed (quoted content is kept exactly); padding between a
/// closing quote and the delimiter is ignored. A quote only opens a
/// field when it is the field's first character; anywhere else it is
/// literal text. LF and CRLF both end a record, and a trailing record
/// separator does not invent a final empty record.
fn parse_delimited(content: &str, delim: char) -> Vec<Vec<String>> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut record: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut in_quotes = false;
    let mut closed_quote = false;
    let mut touched = false;
    let mut chars = content.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                    closed_quote = true;
                }
            } else {
                field.push(ch);
            }
            continue;
        }
        if closed_quote {
            if ch == delim {
                record.push(std::mem::take(&mut field));
                quoted = false;
                closed_quote = false;
            } else if ch == '\n' || ch == '\r' {
                if ch == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                record.push(std::mem::take(&mut field));
                records.push(std::mem::take(&mut record));
                quoted = false;
                closed_quote = false;
                touched = false;
            }
            // Anything else after a closing quote is padding; ignored.
            continue;
        }
        match ch {
            '"' if field.is_empty() && !quoted => {
                in_quotes = true;
                quoted = true;
                touched = true;
            }
            c if c == delim => {
                record.push(finish_field(&mut field, quoted));
                quoted = false;
                touched = true;
            }
            '\n' | '\r' => {
                if ch == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                record.push(finish_field(&mut field, quoted));
                records.push(std::mem::take(&mut record));
                quoted = false;
                touched = false;
            }
            _ => {
                field.push(ch);
                touched = true;
            }
        }
    }
    // A final record with no trailing separator still counts; a trailing
    // separator (or empty input) does not invent one.
    if touched || !record.is_empty() || !field.is_empty() {
        record.push(finish_field(&mut field, quoted));
        records.push(record);
    }
    records
}

/// The field is finished: quoted content is kept exactly as it appeared
/// between the quotes; unquoted content keeps the old importer's trim.
fn finish_field(field: &mut String, quoted: bool) -> String {
    let value = std::mem::take(field);
    if quoted { value } else { value.trim().to_string() }
}

/// Load every XLSX worksheet into one calculation engine, preserving sheet
/// names/order and formula inputs. CSV/ODS remain single-sheet imports.
/// Put each sheet's validations on its cells. A list that names a range
/// takes the values in it now (Tables keeps a list's items, not where they
/// came from); a range on a sheet that doesn't exist is dropped.
/// A sheet's validations as the file states them: `(sheet index, [(range, source)])`.
type SheetValidations = (usize, Vec<((usize, usize, usize, usize), super::props::ValidationSource)>);

/// Which sheet a list is read for, the sheet it names, and the area.
type ListRangeKey = (usize, Option<String>, (usize, usize, usize, usize));

fn apply_validations(sheets: &mut [SheetModel], per_sheet: &[SheetValidations]) {
    use super::props::ValidationSource;
    use crate::sheet::ValidationRule;
    // One read per distinct source range, shared by every cell that names it.
    let mut range_cache: std::collections::HashMap<ListRangeKey, ValidationRule> = std::collections::HashMap::new();
    for (index, list) in per_sheet {
        for ((top, left, bottom, right), source) in list {
            let rule = match source {
                ValidationSource::Rule(rule) => rule.clone(),
                ValidationSource::ListRange(sheet, area) if range_cache.contains_key(&(*index, sheet.clone(), *area)) => {
                    range_cache[&(*index, sheet.clone(), *area)].clone()
                }
                ValidationSource::ListRange(sheet, area) => {
                    let (r0, c0, r1, c1) = area;
                    let from = match sheet {
                        Some(name) => sheets.iter().position(|s| s.name == *name),
                        None => Some(*index),
                    };
                    let Some(from) = from else { continue };
                    let s = &sheets[from];
                    let items: Vec<String> = (*r0..=(*r1).min(s.rows.saturating_sub(1)))
                        .flat_map(|r| (*c0..=(*c1).min(s.cols.saturating_sub(1))).map(move |c| (r, c)))
                        .map(|(r, c)| s.cell(r, c).to_string())
                        .filter(|v| !v.is_empty())
                        .collect();
                    let rule = ValidationRule::List(items.into());
                    range_cache.insert((*index, sheet.clone(), *area), rule.clone());
                    rule
                }
            };
            let s = &mut sheets[*index];
            for r in *top..=(*bottom).min(s.rows.saturating_sub(1)) {
                for c in *left..=(*right).min(s.cols.saturating_sub(1)) {
                    s.validations[r][c] = Some(rule.clone());
                }
            }
        }
    }
}

#[expect(clippy::too_many_lines)] // baseline (#2269): remove when split
pub fn load_xlsx_workbook(path: &str) -> Result<(TablesEngine, Vec<SheetModel>), String> {
    let mut book: calamine::Xlsx<_> =
        open_workbook(path).map_err(|e| format!("Cannot open file: {e}"))?;
    let names = book.sheet_names().to_vec();
    if names.is_empty() {
        return Err("No sheets found".into());
    }

    let mut source = Vec::with_capacity(names.len());
    let mut max_rows = 1usize;
    let mut max_cols = 1usize;
    let mut extents = Vec::with_capacity(names.len());
    for name in &names {
        let (values, formulas) = read_xlsx_sheet(&mut book, name)?;
        let (value_rows, value_cols) = range_extent(&values);
        let (formula_rows, formula_cols) = range_extent(&formulas);
        extents.push((value_rows.max(formula_rows), value_cols.max(formula_cols)));
        source.push((values, formulas));
    }

    let sheet_props = read_sheet_props_from_xlsx(path, &names);
    // Calamine's value/formula ranges omit blank styled cells. Protection
    // on those cells still needs a model slot and an editable engine cell.
    for (name, extent) in names.iter().zip(extents.iter_mut()) {
        if let Some(props) = sheet_props.get(name) {
            for (r, c, _) in &props.cell_styles {
                *extent = (extent.0.max(r + 1), extent.1.max(c + 1));
            }
        }
        max_rows = max_rows.max(extent.0);
        max_cols = max_cols.max(extent.1);
    }
    // Every sheet at the size it opens at, before the engine or any model
    // is sized from them (#1983): styling alone can reach far past the
    // values.
    crate::sheet::check_cell_budget(names.iter().zip(&extents).map(|(name, &(rows, cols))| {
        (name.as_str(), rows.max(crate::sheet::DEFAULT_ROWS), cols.max(crate::sheet::DEFAULT_COLS))
    }))?;

    // Same floor as every other load path: a small workbook must still open
    // onto a usable grid rather than one sized exactly to its content (#447).
    let max_rows = max_rows.max(crate::sheet::DEFAULT_ROWS);
    let max_cols = max_cols.max(crate::sheet::DEFAULT_COLS);
    let mut engine = TablesEngine::new(max_rows, max_cols)?;
    engine.rename_sheet(0, &names[0])?;
    for name in names.iter().skip(1) {
        engine.add_sheet(name)?;
    }

    let mut sheets = Vec::with_capacity(names.len());
    for (index, ((values, formulas), name)) in source.into_iter().zip(names.iter()).enumerate() {
        engine.set_active_sheet(index)?;
        let (rows, cols) = load_xlsx_ranges_into_engine(&values, &formulas, &mut engine)?;
        let (rows, cols) = sheet_props.get(name).map_or((rows, cols), |props| {
            props.cell_styles.iter().fold((rows, cols), |(rows, cols), (r, c, _)| {
                (rows.max(r + 1), cols.max(c + 1))
            })
        });
        let sheet_id = engine.sheet_id_at(index).unwrap_or(index as u32);
        let mut sheet = SheetModel::new(
            name,
            rows.max(crate::sheet::DEFAULT_ROWS),
            cols.max(crate::sheet::DEFAULT_COLS),
            sheet_id,
        );
        sheet.sync_from_engine(&engine);
        if let Some(props) = sheet_props.get(name) {
            // An imported value filter becomes an explicit definition
            // whose derived rows are filter hides; every other hidden row
            // the file holds is a manual hide. Clearing the filter then
            // restores the same semantics it had before the save, while a
            // rangeless session filter still reopens as manual hides (the
            // writer has no autoFilter form for it — see save.rs).
            if let Some(raw) = &props.auto_filter {
                sheet.filter = Some(crate::sheet::FilterDef::from_shown_values(raw.range, &raw.columns, &sheet));
                sheet.recompute_filter();
            }
            *sheet.hidden_rows_manual = props.hidden_rows.difference(&sheet.hidden_rows).copied().collect();
            *sheet.hidden_cols = props.hidden_cols.clone();
            if let Some(setup) = &props.page_setup {
                sheet.page_setup = setup.clone();
            }
            sheet.print_headings = props.print_headings;
            sheet.print_header = props.print_header.clone();
            sheet.print_footer = props.print_footer.clone();
            if let Some((family, size)) = &props.default_font {
                (sheet.default_font_family, sheet.default_font_size) = (family.clone(), *size);
            }
            // Layout the writer has always emitted and the reader used to
            // throw away: column widths, row heights, frozen panes and
            // merges. Every one of them survived a save and vanished on
            // reopen — and, because a crash snapshot is the same xlsx bytes,
            // vanished from recovered work too.
            //
            // Indices are clamped to this grid rather than trusted: the
            // sheet is sized from its cell content, so a file can legally
            // name a width for a column past the last one holding data.
            if let Some(px) = props.default_col_width {
                sheet.col_widths.fill(px);
            }
            for (&c, &px) in &props.col_widths {
                if c < sheet.col_widths.len() {
                    sheet.col_widths[c] = px;
                }
            }
            sheet.row_breaks = props.row_breaks.iter().copied().filter(|&r| r > 0 && r < sheet.rows).collect();
            sheet.col_breaks = props.col_breaks.iter().copied().filter(|&c| c > 0 && c < sheet.cols).collect();
            if let Some(px) = props.default_row_height {
                sheet.row_heights.fill(px);
                // A row at the sheet's default has no height of its own:
                // it still grows to fit wrapped text, as Excel and Calc
                // fit a row without `customHeight` (schedule-of-musts'
                // three-line requirement row, drawn one line tall).
                sheet.grow_rows = (0..sheet.rows).filter(|r| !props.row_heights.contains_key(r)).collect();
            }
            for (&r, &px) in &props.row_heights {
                if r < sheet.row_heights.len() {
                    sheet.row_heights[r] = px;
                }
            }
            // Refitted from the sheet's default, which Calc never goes
            // under (air-safety's 8 pt rows stay at its 15 pt default).
            let floor = props.default_row_height.unwrap_or(crate::sheet::ROW_HEIGHT);
            for &r in props.refit_rows.keys() {
                if r < sheet.row_heights.len() {
                    sheet.row_heights[r] = floor;
                    sheet.refit_rows.insert(r);
                    sheet.grow_rows.remove(&r);
                }
            }
            sheet.show_headings = props.show_headings.unwrap_or(true);
            sheet.show_gridlines = props.show_gridlines;
            if let Some((rows, cols)) = props.frozen {
                sheet.frozen_rows = rows.min(sheet.rows);
                sheet.frozen_cols = cols.min(sheet.cols);
                sheet.view_top_left =
                    props.pane_top_left.filter(|&(r, c)| r < sheet.rows && c < sheet.cols);
            }
            // Cell styles: number format, font, fill, alignment and wrap.
            // The reader used to ignore them all, so every value showed raw
            // (0.153 for 15.3%) in one plain left-aligned font.
            for (r, c, x) in &props.cell_styles {
                if *r < sheet.rows && *c < sheet.cols {
                    sheet.formats[*r][*c] = x.format.clone();
                    sheet.styles[*r][*c] = x.style.clone();
                    sheet.borders[*r][*c] = x.border.clone();
                    sheet.cell_protections[*r][*c] = x.protection.clone();
                }
            }
            for (r, c, target) in &props.links {
                if *r < sheet.rows && *c < sheet.cols {
                    sheet.links.insert((*r, *c), target.clone());
                }
            }
            for (r, c, runs) in &props.rich_text {
                if *r < sheet.rows && *c < sheet.cols {
                    sheet.rich_text.insert((*r, *c), runs.clone());
                }
            }
            for (r, c, note) in &props.notes {
                if *r < sheet.rows && *c < sheet.cols {
                    sheet.notes[*r][*c] = Some(note.clone());
                }
            }
            sheet.merges = merges_within(&sheet, &props.merges);
            sheet.protection = props.protection.clone();
        }
        sheets.push(sheet);
    }
    engine.set_active_sheet(0)?;
    let validations: Vec<_> = names
        .iter()
        .enumerate()
        .filter_map(|(i, n)| sheet_props.get(n).map(|p| (i, p.validations.clone())))
        .collect();
    apply_validations(&mut sheets, &validations);
    // Named ranges (#113): calamine reads each <definedName>'s raw text
    // content, which is already in the '='-free "Sheet1!$A$1:$A$3" form
    // this app's own defined_names formulas use — no reformatting needed.
    // `_xlnm.Print_Area` is a built-in defined name (not a user-facing
    // one) that OOXML uses to store each sheet's print area — routed to
    // `SheetModel::print_area` instead of `new_defined_name`.
    for (name, formula) in book.defined_names() {
        if name == "_xlnm.Print_Area" {
            if let Some((sheet_name, r0, c0, r1, c1)) = parse_sheet_qualified_range(formula) {
                if let Some(sheet) = sheets.iter_mut().find(|s| s.name == sheet_name) {
                    // Inside the sheet, as a merge is (`merges_within`):
                    // the export walks every cell of it.
                    if r0 < sheet.rows && c0 < sheet.cols {
                        sheet.print_area = Some((r0, c0, r1.min(sheet.rows - 1), c1.min(sheet.cols - 1)));
                    }
                }
            }
            continue;
        }
        // `_xlnm.Print_Titles`, the rows and columns every printed page
        // repeats (#2922), likewise belongs to its sheet.
        if name == "_xlnm.Print_Titles" {
            if let Some((sheet_name, rows, cols)) = parse_print_titles(formula) {
                if let Some(sheet) = sheets.iter_mut().find(|s| s.name == sheet_name) {
                    sheet.print_title_rows = rows.filter(|&(r0, _)| r0 < sheet.rows).map(|(r0, r1)| (r0, r1.min(sheet.rows - 1)));
                    sheet.print_title_cols = cols.filter(|&(c0, _)| c0 < sheet.cols).map(|(c0, c1)| (c0, c1.min(sheet.cols - 1)));
                }
            }
            continue;
        }
        let _ = engine.model.new_defined_name(name, None, formula);
    }
    // Charts resolve to their owning worksheet through the
    // workbook→worksheet→drawing→chart relationship chain (TBL-002): a
    // later sheet's charts land on that sheet, and unsupported content is
    // reported by the reader and the package scan rather than silently
    // moved or dropped. Conditional-formatting rules resolve the same way
    // (TBL-003): each rule lands on the worksheet that owns it, with its
    // comparison, range, threshold(s), fill and priority intact. Unknown
    // expressions, styles and stop-if-true flags are skipped with a reader
    // note and reported by the package scan instead of approximated.
    for (owner, spec) in super::read_charts_detailed(path, &sheets).0 {
        if let Some(sheet) = sheets.iter_mut().find(|s| s.name == owner) {
            sheet.charts.push(spec);
        }
    }
    for (owner, picture) in super::read_pictures(path, &sheets) {
        if let Some(sheet) = sheets.iter_mut().find(|s| s.name == owner) {
            sheet.pictures.push(picture);
        }
    }
    for (owner, text_box) in super::read_text_boxes(path, &sheets) {
        if let Some(sheet) = sheets.iter_mut().find(|s| s.name == owner) {
            sheet.text_boxes.push(text_box);
        }
    }
    for (owner, rule) in super::read_cond_rules_detailed(path).0 {
        if let Some(sheet) = sheets.iter_mut().find(|s| s.name == owner) {
            sheet.cond_rules.push(rule);
        }
    }
    for sheet in sheets.iter_mut() {
        sheet.cond_rules.sort_by_key(|rule| rule.priority);
    }
    Ok((engine, sheets))
}

/// Load any supported spreadsheet file into a fresh engine plus one
/// [`SheetModel`] per sheet.
///
/// This is the entry point widget code should use. CLI open, the open dialog,
/// and drag-and-drop all need identical format coverage, and duplicating the
/// extension dispatch at each call site is exactly how `.ods` and `.xls` ended
/// up openable from the command line but not from the file dialog.
///
/// Multi-sheet formats keep every sheet and its producer-supplied name;
/// single-table formats (csv/tsv) yield one sheet named `Sheet1`.
pub fn load_workbook(path: &str) -> Result<(TablesEngine, Vec<SheetModel>), String> {
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    // A file is read as what it holds when its name says otherwise, as
    // LibreOffice does: a GOV.UK statistics download served as .xlsx is a
    // Latin-1 CSV, and opened as a workbook it showed nothing at all.
    let workbook = matches!(extension.as_str(), "xlsx" | "xlsm" | "xls" | "ods");
    match (sniff(path), extension.as_str()) {
        (Some(Content::Text), _) if workbook => return load_text_workbook(path),
        (Some(Content::Ole), ext) if ext != "xls" && workbook => return load_xls_workbook(path),
        (Some(Content::Zip), "xls") => return load_xlsx_workbook(path),
        _ => {}
    }
    match extension.as_str() {
        "xlsb" => Err(XLSB_UNSUPPORTED.to_string()),
        "xlsx" | "xlsm" => load_xlsx_workbook(path),
        "xls" => load_xls_workbook(path),
        "ods" => load_ods_workbook(path),
        _ => load_single_sheet(path),
    }
}

/// Whether `load_workbook` reads `path` as delimited text: a .csv or .tsv,
/// or text named as a workbook. Such a file carries no column widths, so
/// Tables sizes its columns to their contents as Calc's CSV import does.
pub fn is_delimited_text(path: &str) -> bool {
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "csv" | "tsv" => true,
        "xlsx" | "xlsm" | "xls" | "ods" => sniff(path) == Some(Content::Text),
        _ => false,
    }
}

/// A delimited text file named as a workbook, as one sheet.
fn load_text_workbook(path: &str) -> Result<(TablesEngine, Vec<SheetModel>), String> {
    use crate::sheet::{DEFAULT_COLS, DEFAULT_ROWS};
    let mut engine = TablesEngine::new(DEFAULT_ROWS, DEFAULT_COLS)?;
    let (rows, cols) = load_delimited_into_engine(path, None, &mut engine)?;
    engine.rows = engine.rows.max(rows);
    engine.cols = engine.cols.max(cols);
    crate::sheet::check_cell_budget([("Sheet1", engine.rows, engine.cols)])?;
    let sheet_id = engine.sheet_id_at(0).unwrap_or(0);
    let mut sheet = SheetModel::new("Sheet1", engine.rows, engine.cols, sheet_id);
    sheet.sync_from_engine(&engine);
    Ok((engine, vec![sheet]))
}

/// Fallback for formats that carry a single unnamed table (csv/tsv).
fn load_single_sheet(path: &str) -> Result<(TablesEngine, Vec<SheetModel>), String> {
    use crate::sheet::{DEFAULT_COLS, DEFAULT_ROWS};
    let mut engine = TablesEngine::new(DEFAULT_ROWS, DEFAULT_COLS)?;
    let (rows, cols) = load_file_into_engine(path, &mut engine)?;
    // `to_grid` only walks `engine.rows`/`engine.cols`, so a file taller or
    // wider than the default grid would otherwise be silently truncated.
    engine.rows = engine.rows.max(rows);
    engine.cols = engine.cols.max(cols);
    crate::sheet::check_cell_budget([("Sheet1", engine.rows, engine.cols)])?;
    let sheet_id = engine.sheet_id_at(0).unwrap_or(0);
    let mut sheet = SheetModel::new("Sheet1", engine.rows, engine.cols, sheet_id);
    sheet.sync_from_engine(&engine);
    Ok((engine, vec![sheet]))
}

fn build_named_workbook(source: Vec<(String, calamine::Range<Data>)>)
    -> Result<(TablesEngine, Vec<SheetModel>), String>
{
    build_named_workbook_with_formulas(source.into_iter().map(|(n, r)| (n, r, None)).collect())
}

/// `build_named_workbook`, with each sheet's formulas (in A1 syntax) where
/// the format has them: a cell with a formula is loaded as that formula,
/// any other as its value.
fn build_named_workbook_with_formulas(source: Vec<(String, calamine::Range<Data>, Option<calamine::Range<String>>)>)
    -> Result<(TablesEngine, Vec<SheetModel>), String>
{
    if source.is_empty() {
        return Err("No sheets found".into());
    }
    // Floor the grid at the default editing size. Sizing purely to content
    // gives a three-row sheet for a three-row file, with nowhere to type: the
    // user cannot click, navigate to, or scroll to a cell past the last one
    // that already holds data (#447). Every other load path has always applied
    // this floor; the workbook loaders did not.
    use crate::sheet::{DEFAULT_COLS, DEFAULT_ROWS};
    let extent = |range: &calamine::Range<Data>, formulas: &Option<calamine::Range<String>>| {
        let (r, c) = range_extent(range);
        let (fr, fc) = formulas.as_ref().map_or((0, 0), range_extent);
        (r.max(fr), c.max(fc))
    };
    let max_rows = source.iter().map(|(_, range, f)| extent(range, f).0).max()
        .unwrap_or(0).max(DEFAULT_ROWS);
    let max_cols = source.iter().map(|(_, range, f)| extent(range, f).1).max()
        .unwrap_or(0).max(DEFAULT_COLS);
    let names: Vec<String> = source.iter().map(|(name, _, _)| name.clone()).collect();
    crate::sheet::check_cell_budget(source.iter().map(|(name, range, f)| {
        let (rows, cols) = extent(range, f);
        (name.as_str(), rows.max(DEFAULT_ROWS), cols.max(DEFAULT_COLS))
    }))?;
    let mut engine = TablesEngine::new(max_rows.max(1), max_cols.max(1))?;
    engine.rename_sheet(0, &names[0])?;
    for name in names.iter().skip(1) {
        engine.add_sheet(name)?;
    }
    let mut sheets = Vec::with_capacity(source.len());
    for (index, (name, range, formulas)) in source.into_iter().enumerate() {
        engine.set_active_sheet(index)?;
        let (rows, cols) = match &formulas {
            Some(f) => load_xlsx_ranges_into_engine(&range, f, &mut engine)?,
            None => load_range_into_engine(&range, &mut engine)?,
        };
        let sheet_id = engine.sheet_id_at(index).unwrap_or(index as u32);
        let mut sheet = SheetModel::new(&name, rows.max(DEFAULT_ROWS), cols.max(DEFAULT_COLS), sheet_id);
        sheet.sync_from_engine(&engine);
        sheets.push(sheet);
    }
    engine.set_active_sheet(0)?;
    Ok((engine, sheets))
}

/// Whether `sheet` is Calc's cached copy of another workbook's sheet, kept
/// for an external link: hidden, and named for the link,
/// `'file:///…/book.xlsm'#Sheet1`. It isn't one of this workbook's sheets.
/// Calc neither shows nor prints it, and its name can't name a sheet here
/// (a `/` and `:`, and often past 31 characters): opening a workbook with
/// one used to fail outright, "Invalid name for a sheet", on a gov.uk annual
/// report with 17 sheets and 86 of these (#1200). A save drops them, and
/// says so (loss.rs).
fn is_link_cache(sheet: &calamine::Sheet) -> bool {
    sheet.visible != calamine::SheetVisible::Visible && sheet.name.starts_with('\'') && sheet.name.contains("'#")
}

/// Load every ODS sheet while retaining the names supplied by the producer.
pub fn load_ods_workbook(path: &str) -> Result<(TablesEngine, Vec<SheetModel>), String> {
    let mut book: calamine::Ods<_> = open_workbook(path)
        .map_err(|e| format!("Cannot open file: {e}"))?;
    let names: Vec<String> = book
        .sheets_metadata()
        .iter()
        .filter(|sheet| !is_link_cache(sheet))
        .map(|sheet| sheet.name.clone())
        .collect();
    let mut source = Vec::with_capacity(names.len());
    for name in names {
        let range = book.worksheet_range(&name)
            .map_err(|e| format!("Cannot read sheet: {e}"))?;
        // Formulas too, in A1 syntax: before this an .ods lost every formula
        // to its cached value on opening (odf_formula.rs).
        let formulas = book.worksheet_formula(&name)
            .map_err(|e| format!("Cannot read formulas: {e}"))?;
        source.push((name, range, Some(super::odf_formula::a1_formulas(&formulas))));
    }
    let (engine, mut sheets) = build_named_workbook_with_formulas(source)?;

    // The same layout the xlsx reader learned in #716. calamine reports
    // cell values only, so without this an .ods opened here lost every
    // column width, row height and merge it declared — the identical
    // defect, in the reader nobody went back to.
    //
    // Indices are clamped to this grid for the same reason as there: the
    // sheet is sized from its cell content, and a file can legally name a
    // width for a column past the last one holding data.
    let sizes = sheets.iter().map(|s| (s.name.clone(), (s.rows, s.cols))).collect();
    let props = read_sheet_props_from_ods_within(path, Some(&sizes));
    for sheet in &mut sheets {
        let Some(p) = props.get(&sheet.name) else { continue };
        if let Some(setup) = &p.page_setup {
            sheet.page_setup = setup.clone();
        }
        sheet.print_header = p.print_header.clone();
        sheet.print_footer = p.print_footer.clone();
        sheet.show_headings = p.show_headings.unwrap_or(true);
        sheet.show_gridlines = p.show_gridlines;
        if let Some((family, size)) = &p.default_font {
            (sheet.default_font_family, sheet.default_font_size) = (family.clone(), *size);
        }
        for (&c, &px) in &p.col_widths {
            if c < sheet.col_widths.len() {
                sheet.col_widths[c] = px;
            }
        }
        sheet.fit_rows = p.fit_rows.iter().copied().filter(|&r| r < sheet.rows).collect();
        for (&r, &px) in &p.row_heights {
            if r < sheet.row_heights.len() {
                sheet.row_heights[r] = px;
            }
        }
        sheet.merges = merges_within(sheet, &p.merges);
        // Rows and columns the file hides (`table:visibility`), as Calc
        // draws them: a collapsed row or column takes no space. ods has no
        // autofilter definition here, so every hide is a manual one.
        *sheet.hidden_rows_manual = p.hidden_rows.iter().copied().filter(|&r| r < sheet.rows).collect();
        *sheet.hidden_cols = p.hidden_cols.iter().copied().filter(|&c| c < sheet.cols).collect();
        sheet.row_breaks = p.row_breaks.iter().copied().filter(|&r| r > 0 && r < sheet.rows).collect();
        sheet.col_breaks = p.col_breaks.iter().copied().filter(|&c| c > 0 && c < sheet.cols).collect();
        // Number formats, cell styles, borders and cell protection, as the
        // xlsx reader applies them, and the sheet's protection (TBL-005).
        for (r, c, x) in &p.cell_styles {
            if *r < sheet.rows && *c < sheet.cols {
                sheet.formats[*r][*c] = x.format.clone();
                sheet.styles[*r][*c] = x.style.clone();
                sheet.borders[*r][*c] = x.border.clone();
                sheet.cell_protections[*r][*c] = x.protection.clone();
            }
        }
        // The height an optimal-height row stores is Calc's last fit, not
        // what it fits now: fit the one-line rows here, so a reader of the
        // model that opens no window (the page model, headless conversion)
        // sees the heights Calc prints with (#2922).
        sheet.fit_unwrapped_rows(|r| p.row_heights.contains_key(&r));
        sheet.protection = p.protection.clone();
        for (r, c, target) in &p.links {
            if *r < sheet.rows && *c < sheet.cols {
                sheet.links.insert((*r, *c), target.clone());
            }
        }
        for (r, c, note) in &p.notes {
            if *r < sheet.rows && *c < sheet.cols {
                sheet.notes[*r][*c] = Some(note.clone());
            }
        }
    }
    let validations: Vec<_> = sheets
        .iter()
        .enumerate()
        .filter_map(|(i, s)| props.get(&s.name).map(|p| (i, p.validations.clone())))
        .collect();
    apply_validations(&mut sheets, &validations);
    Ok((engine, sheets))
}

/// Load every legacy XLS sheet while retaining names and cell values.
pub fn load_xls_workbook(path: &str) -> Result<(TablesEngine, Vec<SheetModel>), String> {
    let mut book: calamine::Xls<_> = open_workbook(path)
        .map_err(|e| format!("Cannot open file: {e}"))?;
    let names = book.sheet_names().to_vec();
    let mut source = Vec::with_capacity(names.len());
    for name in names {
        let range = book.worksheet_range(&name)
            .map_err(|e| format!("Cannot read sheet: {e}"))?;
        source.push((name, range));
    }
    build_named_workbook(source)
}

/// Spreadsheet import with a structured compatibility report and opaque
/// package members retained for a subsequent safe save.
pub fn load_xlsx_workbook_with_report(path: &str) -> Result<(TablesEngine, Vec<SheetModel>, suite_common_core::interop::CompatibilityReport, suite_common_core::interop::OpaquePackage), String> {
    let (engine, sheets) = load_xlsx_workbook(path)?;
    let opaque = suite_common_core::interop::OpaquePackage::capture(path, &["[Content_Types].xml", "_rels/.rels", "xl/workbook.xml", "xl/_rels/workbook.xml.rels"])?;
    let mut report = suite_common_core::interop::CompatibilityReport::new("xlsx");
    for name in opaque.part_names() {
        report.record(suite_common_core::interop::UnsupportedFeature::new("uninterpreted-package-part", "Uninterpreted package part", name, suite_common_core::interop::FeatureDisposition::OpaquePassThrough, "will be copied through on an opaque save"));
    }
    Ok((engine, sheets, report, opaque))
}

#[cfg(test)]
mod tests {
    use super::*;
    use calamine::Cell;

    /// A range from its cells; the tests' handful never meets calamine's
    /// cell limit.
    fn sparse<T: calamine::CellType>(cells: Vec<Cell<T>>) -> calamine::Range<T> {
        calamine::Range::from_sparse(cells).expect("a few cells are under calamine's limit")
    }

    /// Build source OOXML directly so import behavior is independent of our
    /// exporter (in particular its protection defaults and blank-cell policy).
    fn protection_fixture(styles: &str, sheets: &[(&str, &str)]) -> tempfile::TempPath {
        use std::io::Write;
        let file = tempfile::Builder::new().suffix(".xlsx").tempfile().unwrap();
        let path = file.into_temp_path();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        let mut workbook = String::from(r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>"#);
        let mut rels = String::from(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="styles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#);
        let mut types = String::from(r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>"#);
        for (index, (name, body)) in sheets.iter().enumerate() {
            let id = index + 1;
            workbook.push_str(&format!(r#"<sheet name="{name}" sheetId="{id}" r:id="s{id}"/>"#));
            rels.push_str(&format!(r#"<Relationship Id="s{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{id}.xml"/>"#));
            types.push_str(&format!(r#"<Override PartName="/xl/worksheets/sheet{id}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#));
            zip.start_file(format!("xl/worksheets/sheet{id}.xml"), options).unwrap();
            write!(zip, r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{body}</worksheet>"#).unwrap();
        }
        workbook.push_str("</sheets></workbook>");
        rels.push_str("</Relationships>");
        types.push_str("</Types>");
        for (name, content) in [
            ("[Content_Types].xml", types.as_str()),
            ("_rels/.rels", r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="book" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#),
            ("xl/workbook.xml", workbook.as_str()),
            ("xl/_rels/workbook.xml.rels", rels.as_str()),
            ("xl/styles.xml", styles),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    /// A formula over another workbook opens as the value the file cached
    /// for it, not #REF!; a formula over this workbook still recalculates,
    /// and a table's column named by a number isn't taken for a link.
    #[test]
    fn a_formula_over_another_workbook_keeps_its_cached_value() {
        let styles = r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="1"><xf/></cellXfs></styleSheet>"#;
        let body = r#"<sheetData><row r="1"><c r="A1"><v>2</v></c><c r="B1"><f>SUM('[1]1:34'!E5)</f><v>1051</v></c><c r="C1"><f>[2]Sheet1!A1*2</f><v>7</v></c><c r="D1"><f>A1*3</f><v>0</v></c></row></sheetData>"#;
        let path = protection_fixture(styles, &[("Sheet1", body)]);
        let (engine, _) = load_xlsx_workbook(path.to_str().unwrap()).unwrap();
        assert_eq!(engine.cell_at(0, 0, 1), "1051");
        assert_eq!(engine.cell_at(0, 0, 2), "7");
        assert_eq!(engine.cell_at(0, 0, 3), "6", "a formula over this workbook recalculates");
        assert!(names_another_workbook("SUM('[1]1:34'!E4)"));
        assert!(names_another_workbook("=[12]Data!B2+1"));
        assert!(!names_another_workbook("SUM(Sales[2024])"));
        assert!(!names_another_workbook("Sales[[#This Row],[Q1]]"));
        assert!(!names_another_workbook(r#"CONCAT("[1]", A1)"#));
    }

    #[test]
    fn xlsx_default_row_height_applies_to_missing_rows_and_yields_to_overrides() {
        let styles = r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="1"><xf/></cellXfs></styleSheet>"#;
        let body = r#"<sheetFormatPr defaultRowHeight="14.5"/>
            <sheetData><row r="1"><c r="A1"><v>1</v></c></row>
            <row r="3" ht="36" customHeight="1"><c r="A3"><v>3</v></c></row>
            <row r="4" hidden="1"><c r="A4"><v>4</v></c></row></sheetData>"#;
        let plain = r#"<sheetData><row r="1"><c r="A1"><v>2</v></c></row></sheetData>"#;
        let path = protection_fixture(styles, &[("Compact", body), ("Plain", plain)]);
        let (_, sheets) = load_workbook(path.to_str().unwrap()).unwrap();
        let compact = &sheets[0];
        // 14.5 pt in Calc's whole pixels, rounded down: 19, not 19.33.
        assert_eq!(compact.row_height(0), 19.0);
        assert_eq!(compact.row_height(1), 19.0, "absent row inherits the default");
        assert_eq!(compact.row_height(2), 48.0, "explicit height wins");
        assert!(compact.is_row_hidden(3));
        assert_eq!(compact.row_height(compact.rows - 1), 19.0);
        assert_eq!(sheets[1].row_height(0), crate::sheet::ROW_HEIGHT);
        // Rows at the sheet's default have no height of their own: the grid
        // grows them to wrapped text on open. The sized row keeps its own.
        assert!(compact.grow_rows.contains(&0) && compact.grow_rows.contains(&1));
        assert!(!compact.grow_rows.contains(&2), "explicit height is its own");
        assert!(sheets[1].grow_rows.is_empty(), "no sheet default: the built-in one already grows");

        // Invalid producer values must not put NaN/inf into grid geometry.
        for height in ["NaN", "inf", "-1", "garbage", "1e308"] {
            let body = format!(r#"<sheetFormatPr defaultRowHeight="{height}"/>{plain}"#);
            let path = protection_fixture(styles, &[("Invalid", &body)]);
            let props = read_sheet_props_from_xlsx(path.to_str().unwrap(), &["Invalid".into()]);
            assert_eq!(props["Invalid"].default_row_height, None, "{height}");
        }
    }

    /// A row with `ht` but no `customHeight` is not its own height: Calc
    /// refits it on open (#3232). It starts at the sheet default, to be
    /// refitted by the grid; a hidden one is only hidden.
    #[test]
    fn an_xlsx_height_without_custom_height_is_refitted() {
        let styles = r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="1"><xf/></cellXfs></styleSheet>"#;
        let body = r#"<sheetFormatPr defaultRowHeight="14.5"/>
            <sheetData><row r="1" ht="43.5"><c r="A1"><v>1</v></c></row>
            <row r="2" ht="36" customHeight="1"><c r="A2"><v>2</v></c></row>
            <row r="3" ht="30" hidden="1"><c r="A3"><v>3</v></c></row></sheetData>"#;
        let path = protection_fixture(styles, &[("S", body)]);
        let (_, sheets) = load_workbook(path.to_str().unwrap()).unwrap();
        let s = &sheets[0];
        assert!(s.refit_rows.contains(&0) && !s.grow_rows.contains(&0));
        assert_eq!(s.row_height(0), 19.0, "starts at the default, not the stored 58 px");
        assert!(!s.refit_rows.contains(&1), "customHeight keeps its height");
        assert_eq!(s.row_height(1), 48.0);
        assert!(!s.refit_rows.contains(&2) && s.is_row_hidden(2));
    }

    #[test]
    fn xlsx_imports_cell_protection_on_later_sheets_and_blank_cells() {
        use crate::sheet::CellProtection;
        let styles = r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
            <cellStyleXfs count="2"><xf/><xf><protection locked="0" hidden="1"/></xf></cellStyleXfs>
            <cellXfs count="5">
                <xf/>
                <xf applyProtection="1"><protection locked="false" hidden="false"/></xf>
                <xf applyProtection="true"><protection hidden="true"/></xf>
                <xf xfId="1" applyProtection="0"><protection locked="1" hidden="0"/></xf>
                <xf xfId="1" applyProtection="1"><protection/></xf>
            </cellXfs></styleSheet>"#;
        let blank_row = crate::sheet::DEFAULT_ROWS + 3;
        let later = format!(r#"<sheetData><row r="1">
            <c r="A1" s="1"><v>7</v></c><c r="B1" s="2"><f>1+1</f><v>2</v></c>
            <c r="C1" s="3"/><c r="D1" s="4"/>
            </row><row r="{blank_row}"><c r="B{blank_row}" s="1"/></row></sheetData>
            <sheetProtection sheet="1"/>"#);
        let path = protection_fixture(styles, &[
            ("First", r#"<sheetData><row r="1"><c r="A1"><v>3</v></c></row></sheetData>"#),
            ("Later", &later),
        ]);
        let (mut engine, sheets) = load_workbook(path.to_str().unwrap()).unwrap();
        assert_eq!(sheets[0].cell_protections[0][0], CellProtection::default());
        let later = &sheets[1];
        assert!(later.protection.protected);
        assert_eq!(later.cell_protections[0][0], CellProtection { locked: false, hidden_formula: false });
        assert_eq!(later.cell_protections[0][1], CellProtection { locked: true, hidden_formula: true });
        assert_eq!(later.cell_protections[0][2], CellProtection { locked: false, hidden_formula: true });
        assert_eq!(later.cell_protections[0][3], CellProtection::default());
        assert_eq!(later.cell_protections[blank_row - 1][1], CellProtection { locked: false, hidden_formula: false });
        assert_eq!(later.cell(blank_row - 1, 1), "");
        assert_eq!(later.cell_protections[1][0], CellProtection::default());
        assert!(engine.rows >= blank_row);
        engine.set_active_sheet(1).unwrap();
        assert_eq!(engine.input_at(1, 0, 1), "=1+1");
        engine.set_cell_text(blank_row - 1, 1, "blank input").unwrap();
        assert_eq!(engine.cell(blank_row - 1, 1), "blank input");
    }

    const PLAIN_STYLES: &str = r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="2"><xf/><xf applyProtection="1"><protection locked="0"/></xf></cellXfs></styleSheet>"#;

    #[test]
    fn a_cell_in_the_far_corner_is_refused_before_anything_dense_is_built() {
        // A1 and XFD1048576: calamine's own ranges would span 17 billion
        // cells, and the old loop wrote "" into every one (#1983).
        let path = protection_fixture(PLAIN_STYLES, &[(
            "Far",
            r#"<sheetData><row r="1"><c r="A1"><v>1</v></c></row><row r="1048576"><c r="XFD1048576"><v>2</v></c></row></sheetData>"#,
        )]);
        let err = load_workbook(path.to_str().unwrap()).err().expect("refused");
        assert!(err.contains("Sheet \"Far\" is too large to open"), "{err}");
        assert!(err.contains("1048576 rows by 16384 columns"), "{err}");
        let mut engine = TablesEngine::new(1, 1).unwrap();
        assert!(load_file_into_engine(path.to_str().unwrap(), &mut engine).unwrap_err().contains("too large"));
    }

    #[test]
    fn styling_alone_in_the_far_corner_is_refused_too() {
        let path = protection_fixture(PLAIN_STYLES, &[(
            "Styled",
            r#"<sheetData><row r="1"><c r="A1"><v>1</v></c></row><row r="1048576"><c r="XFD1048576" s="1"/></row></sheetData>"#,
        )]);
        let err = load_workbook(path.to_str().unwrap()).err().expect("refused");
        assert!(err.contains("Sheet \"Styled\" is too large to open"), "{err}");
    }

    #[test]
    fn a_lone_distant_cell_within_the_budget_loads_in_its_place() {
        let path = protection_fixture(PLAIN_STYLES, &[(
            "Tall",
            r#"<sheetData><row r="2"><c r="B2"><f>1+1</f><v>2</v></c></row><row r="50000"><c r="C50000" t="inlineStr"><is><t>last</t></is></c></row></sheetData>"#,
        )]);
        let (engine, sheets) = load_workbook(path.to_str().unwrap()).unwrap();
        assert_eq!((sheets[0].rows, sheets[0].cols), (50_000, crate::sheet::DEFAULT_COLS));
        assert_eq!(sheets[0].cell(49_999, 2), "last");
        assert_eq!(sheets[0].cell(1, 1), "2");
        assert_eq!(engine.input_at(0, 1, 1), "=1+1");
        assert_eq!(sheets[0].cell(0, 0), "");
    }

    #[test]
    fn sheets_that_fit_alone_can_still_be_too_many_together() {
        use crate::sheet::{check_cell_budget, MAX_SHEET_CELLS, MAX_WORKBOOK_CELLS};
        assert!(check_cell_budget([("A", MAX_SHEET_CELLS / 10, 10)]).is_ok());
        assert!(check_cell_budget([("A", MAX_SHEET_CELLS / 10 + 1, 10)]).unwrap_err().contains("Sheet \"A\""));
        let fits = MAX_WORKBOOK_CELLS / MAX_SHEET_CELLS;
        let sheets: Vec<_> = (0..=fits).map(|_| ("S", MAX_SHEET_CELLS / 10, 10)).collect();
        assert!(check_cell_budget(sheets).unwrap_err().contains("This workbook is too large to open"));
        assert!(check_cell_budget([("A", usize::MAX, usize::MAX)]).is_err(), "no overflow");
    }

    #[test]
    fn xlsx_imports_protection_from_style_zero() {
        use crate::sheet::CellProtection;
        let path = protection_fixture(
            r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="2">
                <xf applyProtection="1"><protection locked="0" hidden="1"/></xf><xf/>
            </cellXfs></styleSheet>"#,
            &[("Zero", r#"<sheetData><row r="1"><c r="A1"><v>1</v></c><c r="B1" s="0"/><c r="C1" s="1"/></row></sheetData>"#)],
        );
        let (_, sheets) = load_xlsx_workbook(path.to_str().unwrap()).unwrap();
        let protection = CellProtection { locked: false, hidden_formula: true };
        assert_eq!(sheets[0].cell_protections[0][0], protection);
        assert_eq!(sheets[0].cell_protections[0][1], protection);
        assert_eq!(sheets[0].cell_protections[0][2], CellProtection::default());
    }

    #[test]
    fn xlsx_imports_sheet_permission_defaults_and_boolean_values_without_credentials() {
        use crate::sheet::SheetProtection;
        let path = protection_fixture(
            r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="1"><xf/></cellXfs></styleSheet>"#,
            &[
                ("Absent", "<sheetData/>"),
                ("Defaults", r#"<sheetData/><sheetProtection sheet="true"/>"#),
                ("Legacy", r#"<sheetData/><sheetProtection sheet="1" password="CE4B" selectLockedCells="true" selectUnlockedCells="1" formatCells="false" insertRows="0" deleteRows="false"/>"#),
                ("Modern", r#"<sheetData/><sheetProtection sheet="1" algorithmName="SHA-512" hashValue="aGFzaA==" saltValue="c2FsdA==" spinCount="100000" selectLockedCells="0" selectUnlockedCells="false" formatCells="1" insertRows="true" deleteRows="1"/>"#),
                ("Disabled", r#"<sheetData/><sheetProtection sheet="false"/>"#),
                ("NoSheetFlag", "<sheetData/><sheetProtection/>"),
            ],
        );
        let (_, sheets) = load_xlsx_workbook(path.to_str().unwrap()).unwrap();
        // An element's absent `objects`/`scenarios` mean allowed (ECMA-376
        // defaults), unlike the model's defaults for a sheet with none.
        let element = SheetProtection { allow_edit_objects: true, allow_edit_scenarios: true, ..SheetProtection::default() };
        let protected = SheetProtection { protected: true, ..element.clone() };
        assert_eq!(sheets[0].protection, SheetProtection::default());
        assert_eq!(sheets[1].protection, protected);
        assert_eq!(sheets[2].protection, SheetProtection {
            protected: true,
            allow_select_locked: false,
            allow_select_unlocked: false,
            allow_format_cells: true,
            allow_insert_rows: true,
            allow_delete_rows: true,
            ..element.clone()
        });
        assert_eq!(sheets[3].protection, protected);
        assert_eq!(sheets[4].protection, element);
        assert_eq!(sheets[5].protection, element);
    }

    /// Print scale and fit-to-page come from `<pageSetup scale>` and
    /// `<sheetPr><pageSetUpPr fitToPage>`; fitToWidth/fitToHeight default to
    /// 1 and 0 means no limit. A scale outside 10–400% prints at 100%.
    #[test]
    fn xlsx_imports_print_scale_and_fit_to_page() {
        let path = protection_fixture(
            r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="1"><xf/></cellXfs></styleSheet>"#,
            &[
                ("Scaled", r#"<sheetData/><pageSetup paperSize="9" scale="46" orientation="portrait"/>"#),
                ("OneWide", r#"<sheetPr><pageSetUpPr fitToPage="1"/></sheetPr><sheetData/><pageSetup scale="62" fitToHeight="0"/>"#),
                ("FlagOnly", r#"<sheetPr><pageSetUpPr fitToPage="true"/></sheetPr><sheetData/>"#),
                ("Off", r#"<sheetPr><pageSetUpPr fitToPage="0"/></sheetPr><sheetData/><pageSetup scale="5" fitToWidth="2"/>"#),
            ],
        );
        let (_, sheets) = load_xlsx_workbook(path.to_str().unwrap()).unwrap();
        let got: Vec<_> = sheets.iter().map(|s| (s.page_setup.scale, s.page_setup.fit_to_pages)).collect();
        assert_eq!(got, vec![(0.46, None), (0.62, Some((1, 0))), (1.0, Some((1, 1))), (1.0, None)]);
    }

    // ── build_named_workbook unit tests ───────────────────────────────────

    /// Empty source must produce a clear error, not a panic.
    #[test]
    fn build_named_workbook_empty_returns_error() {
        match build_named_workbook(vec![]) {
            Err(e) => assert!(
                e.contains("No sheets"),
                "error message should mention 'No sheets', got: {e:?}"
            ),
            Ok(_) => panic!("expected Err for empty source, got Ok"),
        }
    }

    /// A single-sheet workbook retains the sheet name and all cell values.
    #[test]
    fn build_named_workbook_single_sheet_round_trips() {
        // Cell::new takes (u32 row, u32 col) position.
        let cells = vec![
            Cell::new((0, 0), Data::String("hello".into())),
            Cell::new((0, 1), Data::Float(42.0)),
            Cell::new((1, 0), Data::Bool(true)),
        ];
        let range = sparse(cells);

        let result = build_named_workbook(vec![("Alpha".into(), range)]);
        assert!(result.is_ok(), "single-sheet workbook should succeed");
        let (mut engine, sheets) = result.unwrap();

        assert_eq!(sheets.len(), 1, "expected one sheet");
        assert_eq!(sheets[0].name, "Alpha");

        engine.set_active_sheet(0).unwrap();
        assert_eq!(engine.cell(0, 0), "hello");
        assert_eq!(engine.cell(0, 1), "42"); // Float(42.0) → "42"
        assert_eq!(engine.cell(1, 0), "true");
    }

    /// A file's text cell stays text, whatever it looks like: a code
    /// column of text digits ("1041") read as numbers and showed as
    /// "1,041", and a text "TRUE" or "=x" would have become a boolean or a
    /// formula. A number stays a number.
    #[test]
    fn text_that_looks_like_a_number_stays_text() {
        let range = sparse(vec![
            Cell::new((0, 0), Data::String("1041".into())),
            Cell::new((0, 1), Data::String("TRUE".into())),
            Cell::new((0, 2), Data::String("=A1+1".into())),
            Cell::new((0, 3), Data::Float(1041.0)),
            Cell::new((0, 4), Data::String("plain".into())),
        ]);
        let (mut engine, _) = build_named_workbook(vec![("S".into(), range)]).unwrap();
        engine.set_active_sheet(0).unwrap();
        assert_eq!(engine.cell(0, 0), "1041");
        assert_eq!(engine.cell(0, 1), "TRUE");
        assert_eq!(engine.cell(0, 2), "=A1+1");
        assert!(engine.formula_at(0, 0, 2).is_none(), "a text cell is no formula");
        assert_eq!(engine.cell(0, 4), "plain");
        // Text digits sort and count as text; the number as a number.
        engine.put_cell_text(1, 0, "=ISTEXT(A1)").unwrap();
        engine.put_cell_text(1, 3, "=ISNUMBER(D1)").unwrap();
        engine.evaluate();
        assert_eq!(engine.cell(1, 0), "true", "ISTEXT(A1)");
        assert_eq!(engine.cell(1, 3), "true", "ISNUMBER(D1)");
    }

    /// Two sheets must produce two independently accessible SheetModels with
    /// correct names and cell data — none of sheet-1's cells bleed into sheet-2.
    #[test]
    fn build_named_workbook_two_sheets_isolated() {

        let range1 = sparse(vec![
            Cell::new((0, 0), Data::String("sheet1-cell".into())),
        ]);
        let range2 = sparse(vec![
            Cell::new((0, 0), Data::String("sheet2-cell".into())),
        ]);

        let result = build_named_workbook(vec![
            ("First".into(), range1),
            ("Second".into(), range2),
        ]);
        assert!(result.is_ok(), "two-sheet build should succeed");
        let (mut engine, sheets) = result.unwrap();

        assert_eq!(sheets.len(), 2);
        assert_eq!(sheets[0].name, "First");
        assert_eq!(sheets[1].name, "Second");

        engine.set_active_sheet(0).unwrap();
        assert_eq!(engine.cell(0, 0), "sheet1-cell", "sheet-1 cell must be 'sheet1-cell'");

        engine.set_active_sheet(1).unwrap();
        assert_eq!(engine.cell(0, 0), "sheet2-cell", "sheet-2 cell must be 'sheet2-cell'");
        // No bleed-over from sheet 1's content.
        assert_eq!(engine.cell(0, 1), "", "sheet-2 col-1 must be empty");
    }

    /// Engine is positioned on sheet 0 after build — not an arbitrary sheet.
    /// This is load-bearing: window.rs's open path calls engine.cell(0,0)
    /// immediately after loading without first calling set_active_sheet.
    #[test]
    fn build_named_workbook_active_sheet_is_zero_after_build() {
        let r1 = sparse(vec![Cell::new((0, 0), Data::Int(1))]);
        let r2 = sparse(vec![Cell::new((0, 0), Data::Int(2))]);
        let (engine, _sheets) =
            build_named_workbook(vec![("S1".into(), r1), ("S2".into(), r2)]).unwrap();
        // Must read sheet 0's value without an explicit set_active_sheet call.
        assert_eq!(engine.cell(0, 0), "1", "default active sheet must be 0 (S1)");
    }

    // ── load_ods_workbook integration tests ───────────────────────────────
    // Uses tables-core/tests/fixtures/two_sheets.ods, a real ODS file
    // generated by odfpy with two named sheets: "Sales" and "Config".
    // Regenerate with `python3 scripts/gen_test_fixtures.py`.

    /// The fixture is committed, so a missing one means a broken checkout.
    /// Panicking beats skipping: a test that silently passes with zero
    /// assertions is the `|| true` failure mode AGENTS.md warns about.
    fn ods_fixture() -> std::path::PathBuf {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/two_sheets.ods");
        assert!(
            path.exists(),
            "missing committed fixture {}; regenerate with \
             `python3 scripts/gen_test_fixtures.py`",
            path.display()
        );
        path
    }

    /// A minimal .ods with a visible sheet and, after it, Calc's hidden
    /// cache of a linked workbook's sheet.
    fn ods_with_link_cache(dir: &std::path::Path) -> std::path::PathBuf {
        use std::io::Write;
        let path = dir.join("linked.ods");
        let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:xlink="http://www.w3.org/1999/xlink" office:version="1.3">
<office:automatic-styles>
<style:style style:name="ta1" style:family="table"><style:table-properties table:display="true"/></style:style>
<style:style style:name="ta6" style:family="table"><style:table-properties table:display="false"/></style:style>
</office:automatic-styles>
<office:body><office:spreadsheet>
<table:table table:name="Accounts" table:style-name="ta1"><table:table-row><table:table-cell office:value-type="string"><text:p>Total</text:p></table:table-cell><table:table-cell office:value-type="float" office:value="42"><text:p>42</text:p></table:table-cell></table:table-row></table:table>
<table:table table:name="&apos;file:///C:/Users/me/Forecast%20model.xlsm&apos;#Budget" table:style-name="ta6"><table:table-source xlink:href="file:///C:/Users/me/Forecast%20model.xlsm" table:table-name="Budget" table:mode="copy-results-only"/><table:table-row><table:table-cell office:value-type="float" office:value="7"><text:p>7</text:p></table:table-cell></table:table-row></table:table>
</office:spreadsheet></office:body></office:document-content>"#;
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("mimetype", stored).unwrap();
        zip.write_all(b"application/vnd.oasis.opendocument.spreadsheet").unwrap();
        zip.start_file("META-INF/manifest.xml", stored).unwrap();
        zip.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#).unwrap();
        zip.start_file("content.xml", stored).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
        zip.finish().unwrap();
        path
    }

    /// #2724, trimmed from bics-sectoral-consumption-estimates (gov.uk): a
    /// sheet of all-text cells ("1041", "<1", "2.9 - 4.2") under bold headings
    /// merged down two rows and across four columns. Pins what the loader
    /// hands the grid: the strings as Calc displayed them, kept as text, the
    /// merges, the column widths and the fitted row heights.
    #[test]
    fn an_all_text_ods_with_merged_headings_loads_as_calc_shows_it() {
        use crate::style::HAlign;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bics.ods");
        let s = |style: &str, v: &str| format!(r#"<table:table-cell office:value-type="string" table:style-name="{style}"><text:p>{v}</text:p></table:table-cell>"#);
        let content = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0" office:version="1.4">
<office:automatic-styles>
<style:style style:name="ce1" style:family="table-cell" style:parent-style-name="Default" style:data-style-name="N0"/>
<style:style style:name="ce2" style:family="table-cell" style:parent-style-name="Default" style:data-style-name="N0"><style:paragraph-properties fo:text-align="end"/><style:text-properties fo:font-weight="bold"/></style:style>
<style:style style:name="ce3" style:family="table-cell" style:parent-style-name="Default" style:data-style-name="N0"><style:paragraph-properties fo:text-align="end"/></style:style>
<style:style style:name="ce4" style:family="table-cell" style:parent-style-name="Default" style:data-style-name="N0"><style:paragraph-properties fo:text-align="center"/><style:text-properties fo:font-weight="bold"/></style:style>
<style:style style:name="co1" style:family="table-column"><style:table-column-properties style:column-width="2.54cm"/></style:style>
<style:style style:name="co2" style:family="table-column"><style:table-column-properties style:column-width="16.906875cm"/></style:style>
<style:style style:name="co3" style:family="table-column"><style:table-column-properties style:column-width="2.27541666666667cm"/></style:style>
<style:style style:name="co4" style:family="table-column"><style:table-column-properties style:column-width="1.905cm"/></style:style>
<style:style style:name="ro1" style:family="table-row"><style:table-row-properties style:row-height="15pt" style:use-optimal-row-height="true"/></style:style>
<style:style style:name="ro2" style:family="table-row"><style:table-row-properties style:row-height="14.25pt" style:use-optimal-row-height="true"/></style:style>
</office:automatic-styles>
<office:body><office:spreadsheet><table:table table:name="Consumption_Estimates">
<table:table-column table:style-name="co1"/><table:table-column table:style-name="co2"/><table:table-column table:style-name="co3"/><table:table-column table:style-name="co4" table:number-columns-repeated="3"/>
<table:table-row table:style-name="ro1"><table:table-cell office:value-type="string" table:number-columns-spanned="1" table:number-rows-spanned="2" table:style-name="ce4"><text:p>SIC07 4-digit</text:p></table:table-cell><table:table-cell office:value-type="string" table:number-columns-spanned="1" table:number-rows-spanned="2" table:style-name="ce4"><text:p>Sector Description</text:p></table:table-cell><table:table-cell office:value-type="string" table:number-columns-spanned="4" table:number-rows-spanned="1" table:style-name="ce4"><text:p>Consumption Range (GWh)</text:p></table:table-cell><table:covered-table-cell table:number-columns-repeated="3"/></table:table-row>
<table:table-row table:style-name="ro1"><table:covered-table-cell/><table:covered-table-cell/>{h1}{h2}{h3}{h4}</table:table-row>
<table:table-row table:style-name="ro2">{a}{b}{c1}{c2}{c3}{c4}</table:table-row>
<table:table-row table:style-name="ro2">{a2}{b2}{lt}{lt}{lt}{lt}</table:table-row>
</table:table></office:spreadsheet></office:body></office:document-content>"#,
            h1 = s("ce2", "2027-2028"), h2 = s("ce2", "2028-2029"), h3 = s("ce2", "2029-2030"), h4 = s("ce2", "2030-2031"),
            a = s("ce1", "1041"), b = s("ce1", "Manufacture of oils and fats"),
            c1 = s("ce3", "2.9 - 4.2"), c2 = s("ce3", "3 - 4.3"), c3 = s("ce3", "3.1 - 4.4"), c4 = s("ce3", "3.2 - 4.6"),
            a2 = s("ce1", "1062"), b2 = s("ce1", "Manufacture of starches and starch products"), lt = s("ce3", "&lt;1"),
        );
        {
            use std::io::Write;
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            zip.start_file("mimetype", stored).unwrap();
            zip.write_all(b"application/vnd.oasis.opendocument.spreadsheet").unwrap();
            zip.start_file("META-INF/manifest.xml", stored).unwrap();
            zip.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#).unwrap();
            zip.start_file("content.xml", stored).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
            zip.finish().unwrap();
        }
        let (_engine, sheets) = load_ods_workbook(path.to_str().unwrap()).expect("the workbook opens");
        let sh = &sheets[0];
        let shown = |r: usize| (0..6).map(|c| sh.data[r][c].as_str()).collect::<Vec<_>>();
        assert_eq!(shown(0), ["SIC07 4-digit", "Sector Description", "Consumption Range (GWh)", "", "", ""]);
        assert_eq!(shown(1), ["", "", "2027-2028", "2028-2029", "2029-2030", "2030-2031"]);
        assert_eq!(shown(2), ["1041", "Manufacture of oils and fats", "2.9 - 4.2", "3 - 4.3", "3.1 - 4.4", "3.2 - 4.6"]);
        assert_eq!(shown(3)[2..], ["<1", "<1", "<1", "<1"]);
        // "1041" is text: the cell is not a number, so it stays at the left.
        assert!(sh.text[2][0] && sh.text[2][2], "text cells that read as numbers stay text");
        assert_eq!(sh.styles[2][0].h_align, HAlign::General);
        assert_eq!(sh.styles[2][2].h_align, HAlign::Right);
        assert_eq!(sh.styles[1][2].h_align, HAlign::Right);
        assert!(sh.styles[1][2].bold && !sh.styles[2][2].bold);
        assert_eq!(sh.styles[0][0].h_align, HAlign::Center);
        assert_eq!(sh.merges, vec![(0, 0, 2, 1), (0, 1, 2, 1), (0, 2, 1, 4)]);
        assert_eq!(&sh.col_widths[..6], &[96.0, 639.0, 86.0, 72.0, 72.0, 72.0]);
        // Optimal-height rows of one line are fitted on load (the stored
        // 15 pt and 14.25 pt are Calc's last fit): Calc's standard row
        // under a 10 pt font, as the grid fits them on open.
        assert_eq!(&sh.row_heights[..4], &[crate::sheet::CALC_STD_ROW_PX; 4]);
    }

    /// #2922, reduced from hampshire's postcode list: every row is optimal
    /// height with a stored 15.76 pt (21 px), and Calc fits 11 pt text to
    /// 18.4 px, so a page holds 50 rows where the stored height would
    /// hold 44. The page model reads the loaded sheet, not the window's.
    #[test]
    fn an_optimal_height_ods_paginates_on_calcs_fitted_rows() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("optimal.ods");
        let rows: String = (1..=120)
            .map(|r| format!(r#"<table:table-row table:style-name="ro1"><table:table-cell office:value-type="string"><text:p>row {r}</text:p></table:table-cell></table:table-row>"#))
            .collect();
        let content = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" office:version="1.4">
<office:automatic-styles>
<style:style style:name="ro1" style:family="table-row"><style:table-row-properties style:row-height="15.76pt" style:use-optimal-row-height="true"/></style:style>
</office:automatic-styles>
<office:body><office:spreadsheet><table:table table:name="S"><table:table-column/>{rows}</table:table></office:spreadsheet></office:body></office:document-content>"#
        );
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("mimetype", stored).unwrap();
        zip.write_all(b"application/vnd.oasis.opendocument.spreadsheet").unwrap();
        zip.start_file("META-INF/manifest.xml", stored).unwrap();
        zip.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#).unwrap();
        zip.start_file("content.xml", stored).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
        zip.finish().unwrap();
        let (_engine, sheets) = load_ods_workbook(path.to_str().unwrap()).expect("the workbook opens");
        let sh = &sheets[0];
        // No font of its own: Calc's Liberation Sans 10 sits under the
        // standard row, so the row is 0.178 in, not 15.76 pt.
        assert_eq!(sh.row_heights[0], crate::sheet::CALC_STD_ROW_PX);
        let pages = crate::paginate::pages(sh);
        assert_eq!(pages.iter().map(|p| p.row_end - p.row_start + 1).collect::<Vec<_>>(), [54, 54, 12]);
    }

    /// #2922: Calc's ODS import refits only the first 201 optimal-height
    /// rows (by position), so the page model, which reads the loaded sheet, splits later
    /// rows at their stored 21 px: fewer to a page than the fitted ones
    /// above. The rows past 201 are also left out of `fit_rows`, which the
    /// grid fits on open.
    #[test]
    fn an_optimal_height_ods_keeps_its_stored_rows_past_the_refit_limit() {
        let sh = load_optimal_rows(r#"style:row-height="15.76pt" "#);
        let limit = 201;
        assert!(sh.row_heights[..limit].iter().all(|&h| h == crate::sheet::CALC_STD_ROW_PX));
        assert!(sh.row_heights[limit..].iter().all(|&h| (h - 15.76 * 96.0 / 72.0).abs() < 0.02), "stored 15.76 pt");
        assert!(sh.fit_rows.iter().all(|&r| r < limit), "the grid must not refit the rest");
        let pages = crate::paginate::pages(&sh);
        let counts: Vec<usize> = pages.iter().map(|p| p.row_end - p.row_start + 1).collect();
        // With every row fitted, 54 rows a page would give 54/54/54/54/44.
        assert_eq!(counts, [54, 54, 54, 51, 44, 3], "rows 202 on keep their stored 21 px");
    }

    /// #2922: a row with no stored height has nothing to keep, and
    /// LibreOffice fits it wherever it is in the sheet.
    #[test]
    fn an_optimal_height_ods_row_with_no_stored_height_is_fitted_past_the_refit_limit() {
        let sh = load_optimal_rows("");
        assert!(sh.row_heights.iter().all(|&h| h == crate::sheet::CALC_STD_ROW_PX));
        assert!((0..260).all(|r| sh.fit_rows.contains(&r)), "the grid fits them all");
    }

    /// A 260-row ods of optimal-height rows, one short label each, whose row
    /// style also carries `height` (an attribute, or nothing).
    fn load_optimal_rows(height: &str) -> crate::sheet::SheetModel {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("optimal-long.ods");
        let rows: String = (1..=260)
            .map(|r| format!(r#"<table:table-row table:style-name="ro1"><table:table-cell office:value-type="string"><text:p>row {r}</text:p></table:table-cell></table:table-row>"#))
            .collect();
        let content = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" office:version="1.4">
<office:automatic-styles>
<style:style style:name="ro1" style:family="table-row"><style:table-row-properties {height}style:use-optimal-row-height="true"/></style:style>
</office:automatic-styles>
<office:body><office:spreadsheet><table:table table:name="S"><table:table-column/>{rows}</table:table></office:spreadsheet></office:body></office:document-content>"#
        );
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("mimetype", stored).unwrap();
        zip.write_all(b"application/vnd.oasis.opendocument.spreadsheet").unwrap();
        zip.start_file("META-INF/manifest.xml", stored).unwrap();
        zip.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#).unwrap();
        zip.start_file("content.xml", stored).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
        zip.finish().unwrap();
        let (_engine, mut sheets) = load_ods_workbook(path.to_str().unwrap()).expect("the workbook opens");
        sheets.remove(0)
    }

    /// Calc's hidden caches of linked workbooks aren't this workbook's
    /// sheets: it opens with its own, where it used to fail on the cache's
    /// name (#1200).
    #[test]
    fn an_ods_with_link_caches_opens_with_its_own_sheets() {
        let dir = tempfile::tempdir().unwrap();
        let path = ods_with_link_cache(dir.path());
        let (engine, sheets) = load_ods_workbook(path.to_str().unwrap()).expect("the workbook opens");
        let names: Vec<&str> = sheets.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Accounts"]);
        assert_eq!(engine.cell(0, 1), "42");
    }

    /// A row or column Calc hides (`table:visibility="collapse"`) opens
    /// hidden: the reader ignored it, so a sheet's collapsed working rows
    /// all showed (render-real `2020-deep-sea-stock`).
    #[test]
    fn an_ods_opens_with_its_hidden_rows_and_columns_hidden() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hidden.ods");
        let cell = |v: &str| format!(r#"<table:table-cell office:value-type="string"><text:p>{v}</text:p></table:table-cell>"#);
        let row = |vis: &str, v: &str| format!(r#"<table:table-row{vis}>{}{}{}</table:table-row>"#, cell(v), cell(v), cell(v));
        let content = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.3">
<office:body><office:spreadsheet><table:table table:name="S">
<table:table-column/><table:table-column table:visibility="collapse"/><table:table-column/>
{}{}{}</table:table></office:spreadsheet></office:body></office:document-content>"#,
            row("", "a"),
            row(r#" table:visibility="collapse""#, "b"),
            row("", "c"),
        );
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("mimetype", stored).unwrap();
        zip.write_all(b"application/vnd.oasis.opendocument.spreadsheet").unwrap();
        zip.start_file("META-INF/manifest.xml", stored).unwrap();
        zip.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#).unwrap();
        zip.start_file("content.xml", stored).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
        zip.finish().unwrap();
        let (_, sheets) = load_ods_workbook(path.to_str().unwrap()).expect("the workbook opens");
        let s = &sheets[0];
        assert!(s.is_row_hidden(1) && !s.is_row_hidden(0) && !s.is_row_hidden(2));
        assert!(s.is_col_hidden(1) && !s.is_col_hidden(0) && !s.is_col_hidden(2));
    }

    /// Calc's sheet protection opens protected, with its selection and
    /// row/column permissions and its cells' protect flags (TBL-005).
    #[test]
    fn ods_imports_sheet_and_cell_protection() {
        use crate::sheet::{CellProtection, SheetProtection};
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("protected.ods");
        let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:loext="urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0" office:version="1.3">
<office:automatic-styles>
<style:style style:name="ce1" style:family="table-cell"><style:table-cell-properties style:cell-protect="none"/></style:style>
<style:style style:name="ce2" style:family="table-cell"><style:table-cell-properties style:cell-protect="protected formula-hidden"/></style:style>
<style:style style:name="ce3" style:family="table-cell"><style:table-cell-properties style:cell-protect="formula-hidden"/></style:style>
</office:automatic-styles>
<office:body><office:spreadsheet>
<table:table table:name="Open"><table:table-row><table:table-cell office:value-type="float" office:value="1"><text:p>1</text:p></table:table-cell></table:table-row></table:table>
<table:table table:name="Locked" table:protected="true"><loext:table-protection loext:select-protected-cells="false" loext:select-unprotected-cells="true" loext:insert-rows="true" loext:delete-columns="true"/><table:table-row><table:table-cell table:style-name="ce1" office:value-type="float" office:value="2"><text:p>2</text:p></table:table-cell><table:table-cell table:style-name="ce2" table:formula="of:=[.A1]*3" office:value-type="float" office:value="6"><text:p>6</text:p></table:table-cell><table:table-cell table:style-name="ce3" office:value-type="float" office:value="7"><text:p>7</text:p></table:table-cell><table:table-cell office:value-type="float" office:value="8"><text:p>8</text:p></table:table-cell></table:table-row></table:table>
</office:spreadsheet></office:body></office:document-content>"#;
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("mimetype", stored).unwrap();
        zip.write_all(b"application/vnd.oasis.opendocument.spreadsheet").unwrap();
        zip.start_file("META-INF/manifest.xml", stored).unwrap();
        zip.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#).unwrap();
        zip.start_file("content.xml", stored).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
        zip.finish().unwrap();
        let (_, sheets) = load_ods_workbook(path.to_str().unwrap()).expect("the workbook opens");
        assert_eq!(sheets[0].protection, SheetProtection::default());
        assert_eq!(sheets[1].protection, SheetProtection {
            protected: true,
            allow_select_locked: false,
            allow_insert_rows: true,
            allow_delete_columns: true,
            ..SheetProtection::default()
        });
        let cells = &sheets[1].cell_protections[0];
        assert_eq!(cells[0], CellProtection { locked: false, hidden_formula: false });
        assert_eq!(cells[1], CellProtection { locked: true, hidden_formula: true });
        assert_eq!(cells[2], CellProtection { locked: false, hidden_formula: true });
        assert_eq!(cells[3], CellProtection::default());
        assert!(sheets[1].formula_hidden(0, 1));
    }

    #[test]
    fn load_ods_workbook_sheet_names_preserved() {
        let path = ods_fixture();
        let (_engine, sheets) =
            load_ods_workbook(path.to_str().unwrap()).expect("load_ods_workbook failed");
        let names: Vec<&str> = sheets.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Sales", "Config"], "sheet names: {names:?}");
    }

    #[test]
    fn load_ods_workbook_first_sheet_cell_values() {
        let path = ods_fixture();
        let (mut engine, sheets) =
            load_ods_workbook(path.to_str().unwrap()).expect("load_ods_workbook failed");
        assert!(!sheets.is_empty());
        engine.set_active_sheet(0).unwrap();
        // Row 0: "product", "qty", "price"
        assert_eq!(engine.cell(0, 0), "product");
        assert_eq!(engine.cell(0, 1), "qty");
        assert_eq!(engine.cell(0, 2), "price");
        // Row 1: "widget", "10", "2.50"
        assert_eq!(engine.cell(1, 0), "widget");
    }

    #[test]
    fn load_ods_workbook_second_sheet_accessible() {
        let path = ods_fixture();
        let (mut engine, sheets) =
            load_ods_workbook(path.to_str().unwrap()).expect("load_ods_workbook failed");
        assert!(sheets.len() >= 2, "expected at least 2 sheets, got {}", sheets.len());
        engine.set_active_sheet(1).unwrap();
        // Row 0: "key", "value"
        assert_eq!(engine.cell(0, 0), "key");
        assert_eq!(engine.cell(0, 1), "value");
        // Row 1: "tax_rate", "0.08"
        assert_eq!(engine.cell(1, 0), "tax_rate");
    }

    // ── load_xlsx_workbook_with_report integration tests ──────────────────
    // Uses tempfile + save_sheets_to_xlsx to create a clean xlsx in-process,
    // then exercises load_xlsx_workbook_with_report on it.

    /// Helper: build a minimal two-row xlsx in a temp dir and return its path
    /// as an owned String so it outlives the caller's borrow of `dir`.
    fn make_test_xlsx(dir: &tempfile::TempDir, sheet_name: &str) -> String {
        use crate::io::save_sheets_to_xlsx;
        let path = dir.path().join("test.xlsx");
        let mut sheet = SheetModel::new(sheet_name, 2, 2, 0);
        sheet.data[0][0] = "hello".into();
        sheet.data[0][1] = "world".into();
        sheet.data[1][0] = "42".into();
        sheet.data[1][1] = "99".into();
        save_sheets_to_xlsx(path.to_str().unwrap(), &[sheet])
            .expect("save_sheets_to_xlsx failed in test fixture");
        path.to_str().unwrap().to_owned()
    }

    /// Test 1: engine cells and sheet name survive a write-then-load round trip.
    #[test]
    fn load_xlsx_workbook_with_report_returns_engine_and_sheets() {
        let dir = tempfile::tempdir().unwrap();
        let path = make_test_xlsx(&dir, "MySheet");

        let (mut engine, sheets, _report, _opaque) =
            load_xlsx_workbook_with_report(&path).expect("load_xlsx_workbook_with_report failed");

        assert_eq!(sheets.len(), 1, "expected exactly one sheet");
        assert_eq!(sheets[0].name, "MySheet", "sheet name must survive round-trip");

        engine.set_active_sheet(0).unwrap();
        assert_eq!(engine.cell(0, 0), "hello");
        assert_eq!(engine.cell(0, 1), "world");
        assert_eq!(engine.cell(1, 0), "42");
        assert_eq!(engine.cell(1, 1), "99");
    }

    /// Test 2: a file we write ourselves must have no HardError features —
    /// opaque parts recorded are OpaquePassThrough only.
    #[test]
    fn load_xlsx_workbook_with_report_clean_file_has_no_warn_features() {
        let dir = tempfile::tempdir().unwrap();
        let path = make_test_xlsx(&dir, "Sheet1");

        let (_engine, _sheets, report, _opaque) =
            load_xlsx_workbook_with_report(&path).expect("load_xlsx_workbook_with_report failed");

        // A file we generated ourselves must never produce a HardError.
        assert!(
            !report.has_hard_errors(),
            "clean xlsx must have no hard errors; report: {:?}",
            report
        );

        // All recorded features (if any) must be OpaquePassThrough — no WarnOnLoss.
        use suite_common_core::interop::FeatureDisposition;
        for feature in &report.features {
            assert_eq!(
                feature.disposition,
                FeatureDisposition::OpaquePassThrough,
                "unexpected disposition {:?} for feature '{}' in clean file",
                feature.disposition,
                feature.id
            );
        }
    }

    /// Test 3: the returned OpaquePackage is valid and its length is accessible
    /// without panicking (defensive smoke test).
    #[test]
    fn load_xlsx_workbook_with_report_opaque_package_is_capturable() {
        let dir = tempfile::tempdir().unwrap();
        let path = make_test_xlsx(&dir, "Sheet1");

        let (_engine, _sheets, _report, opaque) =
            load_xlsx_workbook_with_report(&path).expect("load_xlsx_workbook_with_report failed");

        // len() must be callable and return a sensible value (>= 0 is trivially
        // true for usize, but we want to confirm no panic occurs).
        let _ = opaque.len();
        // A file generated by save_sheets_to_xlsx has no unexpected extra parts
        // beyond what is recognized, so the opaque package should be empty or
        // very small. Either way it must not fail or panic.
        assert!(opaque.len() < 1000, "suspiciously large opaque package: {}", opaque.len());
    }

    // ── load_workbook dispatch ────────────────────────────────────────────
    // One entry point for every open route. These tests pin the routing, so a
    // format that works from the CLI cannot quietly stop working in the file
    // dialog.

    #[test]
    fn load_workbook_routes_ods_to_the_multi_sheet_loader() {
        let path = ods_fixture();
        let (mut engine, sheets) =
            load_workbook(path.to_str().unwrap()).expect("load_workbook failed on .ods");
        let names: Vec<&str> = sheets.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Sales", "Config"], "ods must keep both sheet names");
        engine.set_active_sheet(1).unwrap();
        assert_eq!(engine.cell(0, 0), "key");
    }

    #[test]
    fn load_workbook_routes_xlsx_to_the_multi_sheet_loader() {
        let dir = tempfile::tempdir().unwrap();
        let path = make_test_xlsx(&dir, "MySheet");
        let (mut engine, sheets) =
            load_workbook(&path).expect("load_workbook failed on .xlsx");
        assert_eq!(sheets.len(), 1);
        assert_eq!(sheets[0].name, "MySheet", "xlsx must keep its sheet name");
        engine.set_active_sheet(0).unwrap();
        assert_eq!(engine.cell(0, 0), "hello");
    }

    #[test]
    fn load_workbook_routes_csv_to_a_single_named_sheet() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.csv");
        std::fs::write(&path, "a,b\n1,2\n").unwrap();
        let (engine, sheets) =
            load_workbook(path.to_str().unwrap()).expect("load_workbook failed on .csv");
        assert_eq!(sheets.len(), 1);
        assert_eq!(sheets[0].name, "Sheet1");
        assert_eq!(engine.cell(0, 0), "a");
        assert_eq!(engine.cell(1, 1), "2");
    }

    /// A csv taller than the default grid must not be truncated: `to_grid`
    /// only walks `engine.rows`/`engine.cols`, so the loader has to grow them.
    #[test]
    fn load_workbook_csv_taller_than_default_grid_is_not_truncated() {
        use crate::sheet::DEFAULT_ROWS;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tall.csv");
        let rows = DEFAULT_ROWS + 25;
        let body: String = (0..rows).map(|r| format!("row{r}\n")).collect();
        std::fs::write(&path, body).unwrap();

        let (engine, sheets) =
            load_workbook(path.to_str().unwrap()).expect("load_workbook failed on tall .csv");
        assert!(engine.rows >= rows, "engine grid must cover {rows} rows, got {}", engine.rows);
        assert_eq!(sheets[0].data[rows - 1][0], format!("row{}", rows - 1));
    }

    /// An unknown extension is an error the UI can show, never a panic.
    #[test]
    fn load_workbook_unknown_extension_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.bin");
        std::fs::write(&path, [0u8, 1, 2, 3]).unwrap();
        assert!(load_workbook(path.to_str().unwrap()).is_err());
    }

    /// Legacy .xls is BIFF, not an OOXML package. Handing an .ods to the xls
    /// loader must fail cleanly rather than panic — same as a corrupt file.
    #[test]
    fn load_xls_workbook_rejects_non_biff_input() {
        let path = ods_fixture();
        assert!(
            load_xls_workbook(path.to_str().unwrap()).is_err(),
            "an ODS file is not BIFF and must be rejected"
        );
    }

    // ── absolute-coordinate regressions (#324) ────────────────────────────
    // A range's height/width say how big it is, not where it sits. Both
    // loaders used to conflate the two: the xlsx path read from the wrong
    // offset and lost the data, the ods/xls path wrote range-relative indices
    // and shifted the sheet up and left. The "flaky unicode" property failure
    // in #377/#371/#358/#324 was this bug — it only ever tripped on a
    // generated grid that happened to leave A1 empty.

    /// The exact counterexample proptest minimised to in CI run 33713585584:
    /// a 4x4 grid whose only content is the bottom-right cell.
    #[test]
    fn xlsx_round_trip_keeps_a_lone_bottom_right_cell() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sparse.xlsx");
        let mut engine = TablesEngine::new(4, 4).unwrap();
        engine.set_cell_text(3, 3, "e").unwrap();
        engine.evaluate();
        let mut sheet = SheetModel::new("Sheet1", 4, 4, 0);
        sheet.sync_from_engine(&engine);
        crate::io::save_sheets_to_xlsx_with_engine(
            path.to_str().unwrap(), &[sheet], Some(&engine)
        ).unwrap();

        let (mut loaded, sheets) = load_xlsx_workbook(path.to_str().unwrap()).unwrap();
        loaded.set_active_sheet(0).unwrap();
        assert_eq!(loaded.cell(3, 3), "e", "the only populated cell must survive");
        assert!(loaded.rows >= 4 && loaded.cols >= 4, "grid must reach the populated cell");
        assert_eq!(sheets[0].data[3][3], "e", "and reach the sheet model too");
    }

    /// Content that starts away from A1 keeps its position: it is not shifted
    /// into the corner, and the empty leading cells stay empty.
    #[test]
    fn xlsx_round_trip_keeps_content_at_its_own_coordinates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("offset.xlsx");
        let mut engine = TablesEngine::new(4, 4).unwrap();
        engine.set_cell_text(1, 1, "corner").unwrap();
        engine.set_cell_text(1, 2, "right").unwrap();
        engine.set_cell_text(2, 1, "below").unwrap();
        engine.evaluate();
        let mut sheet = SheetModel::new("Sheet1", 4, 4, 0);
        sheet.sync_from_engine(&engine);
        crate::io::save_sheets_to_xlsx_with_engine(
            path.to_str().unwrap(), &[sheet], Some(&engine)
        ).unwrap();

        let (mut loaded, _sheets) = load_xlsx_workbook(path.to_str().unwrap()).unwrap();
        loaded.set_active_sheet(0).unwrap();
        assert_eq!(loaded.cell(1, 1), "corner");
        assert_eq!(loaded.cell(1, 2), "right");
        assert_eq!(loaded.cell(2, 1), "below");
        assert_eq!(loaded.cell(0, 0), "", "A1 was empty and must stay empty");
        assert_eq!(loaded.cell(1, 0), "", "column A was empty and must stay empty");
    }

    /// Same property for the ODS reader, which takes the other loader path.
    /// `offset_start.ods` has an empty first row and an empty column A.
    #[test]
    fn ods_content_is_not_shifted_into_the_corner() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/offset_start.ods");
        assert!(
            path.exists(),
            "missing committed fixture {}; regenerate with \
             `python3 scripts/gen_test_fixtures.py`",
            path.display()
        );
        let (mut engine, sheets) =
            load_ods_workbook(path.to_str().unwrap()).expect("offset_start.ods must open");
        assert_eq!(sheets[0].name, "Offset");
        engine.set_active_sheet(0).unwrap();
        assert_eq!(engine.cell(1, 1), "corner", "B2 must stay at B2");
        assert_eq!(engine.cell(1, 2), "right");
        assert_eq!(engine.cell(2, 1), "below");
        assert_eq!(engine.cell(0, 0), "", "A1 was empty and must stay empty");
    }

    /// `range_extent` reports where a range ends, not how big it is — the
    /// distinction the two loaders depend on.
    #[test]
    fn range_extent_measures_position_not_size() {
        use calamine::{Cell, Range};
        let lone_corner = sparse(vec![Cell::new((3, 3), Data::Int(1))]);
        assert_eq!(lone_corner.height(), 1, "the range itself is 1x1 ...");
        assert_eq!(range_extent(&lone_corner), (4, 4), "... but needs a 4x4 grid");

        let from_origin = sparse(vec![Cell::new((0, 0), Data::Int(1))]);
        assert_eq!(range_extent(&from_origin), (1, 1));

        let empty: Range<Data> = sparse(vec![]);
        assert_eq!(range_extent(&empty), (0, 0), "an empty range needs no grid");
    }

    // ── a loaded workbook opens onto a usable grid (#447) ─────────────────
    // Sizing the sheet to its content exactly leaves nowhere to type: a
    // three-row file gave a three-row grid, so the user could not click,
    // navigate to, or scroll to any cell past the last one holding data. The
    // corpus journeys caught it as "timed out waiting for A10 selected for
    // edit" — A10 did not exist.

    #[test]
    fn a_small_xlsx_opens_onto_a_full_size_grid() {
        use crate::sheet::{DEFAULT_COLS, DEFAULT_ROWS};
        let dir = tempfile::tempdir().unwrap();
        let path = make_test_xlsx(&dir, "Small");

        let (engine, sheets) = load_xlsx_workbook(&path).expect("load");
        assert!(
            sheets[0].rows >= DEFAULT_ROWS && sheets[0].cols >= DEFAULT_COLS,
            "sheet is {}x{}, smaller than the {DEFAULT_ROWS}x{DEFAULT_COLS} editing grid",
            sheets[0].rows, sheets[0].cols
        );
        assert!(engine.rows >= DEFAULT_ROWS, "engine grid too small: {}", engine.rows);
        // The content is still where it was.
        assert_eq!(engine.cell(0, 0), "hello");
    }

    #[test]
    fn a_small_ods_opens_onto_a_full_size_grid() {
        use crate::sheet::{DEFAULT_COLS, DEFAULT_ROWS};
        let path = ods_fixture();
        let (engine, sheets) = load_ods_workbook(path.to_str().unwrap()).expect("load");
        assert!(
            sheets[0].rows >= DEFAULT_ROWS && sheets[0].cols >= DEFAULT_COLS,
            "sheet is {}x{}, smaller than the editing grid",
            sheets[0].rows, sheets[0].cols
        );
        assert!(engine.rows >= DEFAULT_ROWS);
    }

    /// Row 9 (A10) must be addressable after opening a small file — the exact
    /// cell the corpus journey navigates to.
    #[test]
    fn cell_a10_is_addressable_after_opening_a_small_workbook() {
        let dir = tempfile::tempdir().unwrap();
        let path = make_test_xlsx(&dir, "Small");
        let (mut engine, sheets) = load_xlsx_workbook(&path).expect("load");
        assert!(sheets[0].rows > 9, "row 10 does not exist: {} rows", sheets[0].rows);
        engine.set_active_sheet(0).unwrap();
        engine.set_cell_text(9, 0, "typed into A10").unwrap();
        assert_eq!(engine.cell(9, 0), "typed into A10");
    }

    /// A workbook larger than the default grid keeps its own size rather than
    /// being clamped down to it.
    #[test]
    fn a_workbook_larger_than_the_default_grid_keeps_its_size() {
        use crate::sheet::DEFAULT_ROWS;
        use calamine::Cell;
        let tall = DEFAULT_ROWS + 40;
        let range = sparse(vec![
            Cell::new((0, 0), Data::String("top".into())),
            Cell::new((tall as u32 - 1, 0), Data::String("bottom".into())),
        ]);
        let (engine, sheets) = build_named_workbook(vec![("Tall".into(), range)]).unwrap();
        assert!(sheets[0].rows >= tall, "clamped to {} rows, need {tall}", sheets[0].rows);
        assert_eq!(engine.cell(tall - 1, 0), "bottom");
    }
    // ── parse_delimited (#1979) ──────────────────────────────────────

    #[test]
    fn delimited_quoted_fields_hold_delimiters_newlines_and_quotes() {
        let rows = parse_delimited("\"Smith, John\",42\n\"line1\nline2\",x\n\"say \"\"hi\"\"\",y", ',');
        assert_eq!(rows.len(), 3, "a quoted newline is not a record break: {rows:?}");
        assert_eq!(rows[0], vec!["Smith, John".to_string(), "42".to_string()]);
        assert_eq!(rows[1], vec!["line1\nline2".to_string(), "x".to_string()]);
        assert_eq!(rows[2], vec!["say \"hi\"".to_string(), "y".to_string()]);
    }

    #[test]
    fn delimited_keeps_the_old_importers_leniencies() {
        // BOM skipped, unquoted fields trimmed, quoted content exact,
        // padding after a closing quote ignored, CRLF a record break,
        // tab delimiter for TSV.
        assert_eq!(parse_delimited("\u{feff}a,b", ',')[0], vec!["a".to_string(), "b".to_string()]);
        assert_eq!(parse_delimited("\"hello\" , world\n", ',')[0], vec!["hello".to_string(), "world".to_string()]);
        assert_eq!(parse_delimited("\" pad \",x", ',')[0][0], " pad ");
        assert_eq!(parse_delimited("a,b\r\nc,d\r\n", ',').len(), 2);
        assert_eq!(parse_delimited("a\tb\n", '\t')[0], vec!["a".to_string(), "b".to_string()]);
        // No trailing separator: the last record still counts. Trailing
        // separator: no phantom record. Empty input: no records.
        assert_eq!(parse_delimited("a,b", ',').len(), 1);
        assert_eq!(parse_delimited("a,b\n", ',').len(), 1);
        assert!(parse_delimited("", ',').is_empty());
    }
}
