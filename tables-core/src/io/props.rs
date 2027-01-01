// props.rs — per-sheet xlsx properties: hidden rows/cols, page setup.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Split out of io.rs (issue #247).

// io.rs — Spreadsheet file I/O: xlsx/ods/csv/tsv import, xlsx export.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Extracted from tables/src/window.rs so it is unit-testable without GTK.

use suite_common_core::zip_guard::{BoundedArchive, ZipBudget};


/// Per-sheet presentation state (#113) that calamine doesn't expose:
/// hidden rows/columns and page setup. Read directly from each sheet's
/// own XML part, resolved by name through workbook.xml + the workbook's
/// rels (not just "sheet1.xml" — unlike [[read_charts_from_xlsx]]/
/// [[read_cond_rules_from_xlsx]]'s existing single-sheet shortcut, this
/// is used by the real multi-sheet "Open File" path, where getting the
/// wrong sheet's hidden rows would be a correctness bug, not just a
/// missing-feature gap).
#[derive(Default, Debug, PartialEq)]
pub struct SheetXlsxProps {
    pub hidden_rows: std::collections::HashSet<usize>,
    pub hidden_cols: std::collections::HashSet<usize>,
    pub page_setup: Option<suite_common_core::print::PageSetup>,
    /// `<printOptions headings="1">`: the row and column headings print.
    pub print_headings: bool,
    /// `<headerFooter>`'s `<oddHeader>` and `<oddFooter>`, unescaped.
    pub print_header: String,
    pub print_footer: String,
    /// Explicitly-sized columns and rows, in pixels, 0-based — only the
    /// ones the file marks as custom, so a sheet of default-width columns
    /// produces an empty map rather than a row of defaults.
    pub col_widths: std::collections::HashMap<usize, f64>,
    pub row_heights: std::collections::HashMap<usize, f64>,
    /// Rows the file asks to be fitted to their content on open (an ods
    /// row style with `style:use-optimal-row-height="true"`), 0-based.
    pub fit_rows: std::collections::HashSet<usize>,
    /// Rows an xlsx gives a height (`ht`) but not as its own (no
    /// `customHeight`), in pixels, 0-based: Calc refits them on open.
    pub refit_rows: std::collections::HashMap<usize, f64>,
    /// Worksheet default row height in pixels, including rows absent from
    /// sheetData. Explicit row heights override this value.
    pub default_row_height: Option<f64>,
    /// Worksheet default column width in pixels (`<sheetFormatPr
    /// defaultColWidth="...">`). Explicit column widths override this value.
    pub default_col_width: Option<f64>,
    /// Manual row and column page breaks (0-based indices *before* which a
    /// new printed page starts).
    pub row_breaks: std::collections::BTreeSet<usize>,
    pub col_breaks: std::collections::BTreeSet<usize>,
    /// `(frozen_rows, frozen_cols)` from a frozen `<pane>`, absent when
    /// the sheet has no split or a merely *split* (draggable) one, which
    /// this app has no model for and must not silently read as frozen.
    pub frozen: Option<(usize, usize)>,
    /// The sheet's own view flags, absent when the file doesn't say: row
    /// and column headings (xlsx `showRowColHeaders`, ods
    /// `HasColumnRowHeaders`) and gridlines (`showGridLines`, `ShowGrid`).
    pub show_headings: Option<bool>,
    pub show_gridlines: Option<bool>,
    /// The workbook's default cell font, `(family, points)`.
    pub default_font: Option<(String, f64)>,
    /// The frozen pane's saved scroll position: the `(row, col)` of its
    /// `topLeftCell`, when that isn't simply the cell after the freeze.
    pub pane_top_left: Option<(usize, usize)>,
    /// Merged ranges as `(row, col, rowspan, colspan)` — the shape
    /// `SheetModel::merges` uses, so the caller assigns it directly.
    pub merges: Vec<(usize, usize, usize, usize)>,
    /// Resolved cell styles, including protection, 0-based `(row, col, style)`.
    /// Cells whose resolved style equals the model defaults are absent.
    pub cell_styles: Vec<(usize, usize, super::XfStyle)>,
    /// Hyperlinked cells, 0-based `(row, col, target)`; the target is the
    /// URL, or the place in the workbook for an internal link.
    pub links: Vec<(usize, usize, String)>,
    /// Cells whose shared string is rich text, 0-based `(row, col, runs)`.
    pub rich_text: Vec<(usize, usize, std::sync::Arc<[crate::sheet::TextRun]>)>,
    /// Cell notes, 0-based `(row, col, text)`: xlsx's `comments` part,
    /// ODF's `office:annotation`.
    pub notes: Vec<(usize, usize, String)>,
    /// Data validation, 0-based inclusive `(top, left, bottom, right)`
    /// ranges and what they allow.
    pub validations: Vec<((usize, usize, usize, usize), ValidationSource)>,
    /// An imported worksheet `<autoFilter>` in file terms (TBL-003): its
    /// range and, per filtered column, the values the file lists plus
    /// whether blanks show. `load.rs` resolves these against the loaded
    /// cells into a `FilterDef` (hidden = distinct − shown), so the
    /// derived visibility matches the file's without storing row numbers.
    /// Unsupported column constructs (top-N, dates, colors, customs) are
    /// absent here; the loss scan reports them instead.
    pub auto_filter: Option<SheetAutoFilter>,
    /// Modeled `<sheetProtection>` state. Credentials that the writer cannot
    /// preserve are reported by source-loss detection, not stored as a hash.
    pub protection: crate::sheet::SheetProtection,
}

/// An imported worksheet `<autoFilter>` in file terms: its range and, per
/// filtered column, the absolute column, the values the file lists and
/// whether blanks show (TBL-003).
#[derive(Default, Debug, Clone, PartialEq)]
pub struct SheetAutoFilter {
    pub range: (usize, usize, usize, usize),
    /// (absolute column, shown values, blanks shown).
    pub columns: Vec<(usize, std::collections::HashSet<String>, bool)>,
}

/// A validation as the file states it. A list can name its items or a
/// range holding them; a range is resolved against the loaded cells.
#[derive(Debug, Clone, PartialEq)]
pub enum ValidationSource {
    Rule(crate::sheet::ValidationRule),
    /// Items read from `sheet!range` (`None`: the validated sheet).
    ListRange(Option<String>, (usize, usize, usize, usize)),
}

/// `A1:B3` or `A1` to 0-based `(top, left, bottom, right)`.
fn parse_area(s: &str) -> Option<(usize, usize, usize, usize)> {
    let s = s.replace('$', "");
    let (a, b) = s.split_once(':').unwrap_or((s.as_str(), s.as_str()));
    let (r0, c0) = crate::sheet::parse_cell_ref(a.trim())?;
    let (r1, c1) = crate::sheet::parse_cell_ref(b.trim())?;
    Some((r0.min(r1), c0.min(c1), r0.max(r1), c0.max(c1)))
}

/// A list's source formula: `"a,b,c"` (the items, quoted) or a range,
/// maybe on another sheet (`Sheet2!$A$1:$A$3`, `'My sheet'!A1:A3`).
fn list_source(formula: &str) -> Option<ValidationSource> {
    let f = formula.trim().trim_start_matches('=');
    if let Some(inner) = f.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        let items: Vec<String> = inner.replace("\"\"", "\"").split(',').map(|i| i.trim().to_string()).filter(|i| !i.is_empty()).collect();
        return Some(ValidationSource::Rule(crate::sheet::ValidationRule::List(items.into())));
    }
    let (sheet, range) = match f.rsplit_once('!') {
        Some((s, r)) => (Some(s.trim_matches('\'').replace("''", "'")), r),
        None => (None, f),
    };
    Some(ValidationSource::ListRange(sheet, parse_area(range)?))
}

/// An ODF validation condition (`table:condition`, unescaped) as a rule:
/// `of:cell-content-is-in-list("a";"b")` or a range, and whole numbers,
/// decimals and text lengths between bounds.
pub(super) fn odf_validation(condition: &str) -> Option<ValidationSource> {
    use crate::sheet::ValidationRule;
    let c = condition.trim().trim_start_matches("of:").trim_start_matches("oooc:");
    let args = |name: &str| -> Option<Vec<String>> {
        let inner = c.split(name).nth(1)?.strip_prefix('(')?;
        let inner = &inner[..inner.rfind(')')?];
        // Arguments are separated by `;` (or `,`, which Calc writes in
        // some conditions), but not inside a quoted item.
        let mut out = Vec::new();
        let (mut current, mut quoted) = (String::new(), false);
        for ch in inner.chars() {
            match ch {
                '"' => {
                    quoted = !quoted;
                    current.push(ch);
                }
                ';' | ',' if !quoted => out.push(std::mem::take(&mut current).trim().to_string()),
                _ => current.push(ch),
            }
        }
        out.push(current.trim().to_string());
        Some(out)
    };
    if let Some(items) = args("cell-content-is-in-list") {
        if let [only] = items.as_slice() {
            if let Some(range) = only.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
                // `[.$D$1:.$D$3]` or `[$Other.$A$1:.$A$3]`.
                let (first, last) = range.split_once(':').unwrap_or((range, range));
                let (sheet, a) = first.rsplit_once('.').unwrap_or(("", first));
                let b = last.rsplit('.').next().unwrap_or(last);
                let sheet = sheet.trim_start_matches('$').trim_matches('\'');
                let sheet = (!sheet.is_empty()).then(|| sheet.to_string());
                return Some(ValidationSource::ListRange(sheet, parse_area(&format!("{a}:{b}"))?));
            }
        }
        let items: Vec<String> = items.into_iter().map(|i| i.trim_matches('"').replace("\"\"", "\"")).filter(|i| !i.is_empty()).collect();
        return Some(ValidationSource::Rule(ValidationRule::List(items.into())));
    }
    let between = |name: &str| -> Option<(Option<String>, Option<String>)> {
        let a = args(name)?;
        Some((a.first().cloned(), a.get(1).cloned()))
    };
    if let Some((lo, hi)) = between("cell-content-text-length-is-between") {
        return Some(ValidationSource::Rule(ValidationRule::TextLength { min: lo.and_then(|v| v.parse().ok()), max: hi.and_then(|v| v.parse().ok()) }));
    }
    let (lo, hi) = between("cell-content-is-between")?;
    if c.contains("cell-content-is-whole-number") {
        // Calc may write a whole bound as "10" or "10.0".
        let whole = |v: Option<String>| v.and_then(|v| v.trim().parse::<f64>().ok()).map(|f| f as i64);
        Some(ValidationSource::Rule(ValidationRule::WholeNumber { min: whole(lo), max: whole(hi) }))
    } else if c.contains("cell-content-is-decimal-number") {
        Some(ValidationSource::Rule(ValidationRule::Decimal { min: lo.and_then(|v| v.parse().ok()), max: hi.and_then(|v| v.parse().ok()) }))
    } else {
        None
    }
}

/// Every `<dataValidation>` of a sheet's XML that this app has a rule for:
/// lists, whole numbers, decimals and text lengths, with the bounds of
/// `between`, `>=`, `<=` and `=`.
pub(super) fn parse_xlsx_validations(xml: &str) -> Vec<((usize, usize, usize, usize), ValidationSource)> {
    use crate::sheet::ValidationRule;
    let mut out = Vec::new();
    for dv in xml.split("<dataValidation ").skip(1) {
        let tag = dv.split('>').next().unwrap_or("");
        let body = dv.split("</dataValidation>").next().unwrap_or("");
        let formula = |n: &str| -> Option<String> {
            let open = format!("<formula{n}>");
            Some(unescape(body.split(&open).nth(1)?.split(&format!("</formula{n}>")).next()?))
        };
        let (f1, f2) = (formula("1"), formula("2"));
        let op = xml_attr(tag, "operator").unwrap_or("between");
        fn bounds<T: std::str::FromStr + Copy>(op: &str, f1: &Option<String>, f2: &Option<String>) -> Option<(Option<T>, Option<T>)> {
            let v = |f: &Option<String>| f.as_deref().and_then(|s| s.trim().parse::<T>().ok());
            match op {
                "between" => Some((v(f1), v(f2))),
                "greaterThanOrEqual" => Some((v(f1), None)),
                "lessThanOrEqual" => Some((None, v(f1))),
                "equal" => Some((v(f1), v(f1))),
                _ => None,
            }
        }
        let source = match xml_attr(tag, "type") {
            Some("list") => f1.as_deref().and_then(list_source),
            Some("whole") => bounds::<i64>(op, &f1, &f2).map(|(min, max)| ValidationSource::Rule(ValidationRule::WholeNumber { min, max })),
            Some("decimal") => bounds::<f64>(op, &f1, &f2).map(|(min, max)| ValidationSource::Rule(ValidationRule::Decimal { min, max })),
            Some("textLength") => bounds::<usize>(op, &f1, &f2).map(|(min, max)| ValidationSource::Rule(ValidationRule::TextLength { min, max })),
            _ => None,
        };
        let Some(source) = source else { continue };
        for area in xml_attr(tag, "sqref").unwrap_or("").split_whitespace().filter_map(parse_area) {
            if area.2 < crate::sheet::SHEET_MAX_ROWS && area.3 < crate::sheet::SHEET_MAX_COLS {
                out.push((area, source.clone()));
            }
        }
    }
    out
}

/// Whether a `<filterColumn>` body holds a construct Tables cannot model:
/// top-N, dynamic/date-group, color/icon or custom filters. Value lists
/// (`<filters><filter val="…"/>`) are admitted; these are not, and the
/// loss scan reports each one specifically (TBL-003).
fn has_unsupported_filter(body: &str) -> bool {
    ["<customFilters", "<dynamicFilter", "<top10", "<dateGroupItem", "<colorFilter", "<iconFilter"]
        .iter()
        .any(|needle| body.contains(needle))
}

/// A worksheet `<autoFilter>` as value criteria, if the part has one:
/// the range plus each admitted value-filter column (absolute column,
/// listed values, blanks shown). Columns with unsupported constructs
/// are left out for the loss scan to report. A bare range with no
/// admitted columns still comes back (filter buttons, no criteria).
pub(super) fn parse_auto_filter(xml: &str) -> Option<SheetAutoFilter> {
    // Tolerate a namespace prefix on the element itself (`<x:autoFilter`);
    // inner elements stay strict, as the rest of this reader is.
    let at = xml.find("<autoFilter").or_else(|| xml.find(":autoFilter"))?;
    let tag = &xml[at..];
    let head = tag.split('>').next().unwrap_or("");
    let reference = xml_attr(head, "ref")?;
    let (r0, c0, r1, c1) = parse_area(reference)?;
    if r1 >= crate::sheet::SHEET_MAX_ROWS || c1 >= crate::sheet::SHEET_MAX_COLS {
        return None;
    }
    let mut out = SheetAutoFilter { range: (r0, c0, r1, c1), columns: Vec::new() };
    if head.trim_end().ends_with('/') {
        return Some(out);
    }
    let body = tag.split("</autoFilter>").next().unwrap_or("");
    let body = body.split_once('>').map(|(_, rest)| rest).unwrap_or("");
    for column in body.split("<filterColumn ").skip(1) {
        let head = column.split('>').next().unwrap_or("");
        let Some(relative) = xml_attr(head, "colId").and_then(|v| v.parse::<usize>().ok()) else { continue };
        let inner = column.split("</filterColumn>").next().unwrap_or("");
        if has_unsupported_filter(inner) {
            continue;
        }
        let Some(filters) = inner.split("<filters").nth(1) else { continue };
        let filters_head = filters.split('>').next().unwrap_or("");
        let show_blanks = xml_bool_attr(filters_head, "blank");
        let mut shown = std::collections::HashSet::new();
        for filter in inner.split("<filter ").skip(1) {
            let tag = filter.split('>').next().unwrap_or("");
            if let Some(val) = xml_attr(tag, "val") {
                shown.insert(unescape(val));
            }
        }
        out.columns.push((c0 + relative, shown, show_blanks));
    }
    Some(out)
}

/// XML text to plain text: the five named entities and numeric character
/// references (Calc writes a note's line break as `&#10;`).
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let Some(end) = tail.find(';').filter(|&e| e <= 10) else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let entity = &tail[1..end];
        let ch = match entity {
            "quot" => Some('"'),
            "apos" => Some('\''),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .map(|h| u32::from_str_radix(h, 16))
                .or_else(|| entity.strip_prefix('#').map(str::parse::<u32>))
                .and_then(Result::ok)
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The text of every `<t>` (or `<a:t>`, `<text:span>`…) run inside `xml`,
/// in order: what a note says, without its formatting.
fn runs_text(xml: &str, run: &str) -> String {
    let (open, close) = (format!("<{run}"), format!("</{run}>"));
    let mut out = String::new();
    for piece in xml.split(&open).skip(1) {
        // `<t>` or `<t xml:space="preserve">`, but not `<text>`.
        let Some(rest) = piece.strip_prefix('>').or_else(|| piece.strip_prefix(' ').and_then(|p| p.split_once('>').map(|x| x.1))) else {
            continue;
        };
        out.push_str(&unescape(rest.split(&close).next().unwrap_or("")));
    }
    out
}

/// What one sheet's link cells may hold, targets included. Each cell of a
/// linked range gets the target, and a file can name the same wide range
/// any number of times: the cells past this are left without their link.
const MAX_LINK_BYTES: usize = 64 << 20;

/// A worksheet's `<hyperlink ref=".." r:id=".."/>` cells, each with its
/// target: the URL its relationship names, else its `location`. A range
/// links every cell in it, up to [`MAX_LINK_BYTES`] for the sheet.
pub(super) fn parse_xlsx_hyperlinks(xml: &str, rels: &std::collections::HashMap<String, String>) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut room = MAX_LINK_BYTES;
    let Some(block) = xml.split("<hyperlinks>").nth(1) else { return out };
    for tag in block.split("</hyperlinks>").next().unwrap_or("").split("<hyperlink ").skip(1) {
        let tag = tag.split('>').next().unwrap_or("");
        let Some(range) = xml_attr(tag, "ref") else { continue };
        let target = xml_attr(tag, "r:id")
            .and_then(|id| rels.get(id))
            .map(|t| unescape(t))
            .or_else(|| xml_attr(tag, "location").map(unescape))
            .unwrap_or_default();
        let (first, last) = range.split_once(':').unwrap_or((range, range));
        let (Some((r0, c0)), Some((r1, c1))) = (crate::sheet::parse_cell_ref(first), crate::sheet::parse_cell_ref(last)) else { continue };
        // A link over a whole column is not a cell of its own each.
        if r1.saturating_sub(r0) > 10_000 || c1.saturating_sub(c0) > 1_000 {
            continue;
        }
        let cost = std::mem::size_of::<(usize, usize, String)>() + target.len();
        for r in r0..=r1.min(crate::sheet::SHEET_MAX_ROWS - 1) {
            for c in c0..=c1.min(crate::sheet::SHEET_MAX_COLS - 1) {
                if cost > room {
                    return out;
                }
                room -= cost;
                out.push((r, c, target.clone()));
            }
        }
    }
    out
}

/// Notes from an xlsx `comments` part: `<comment ref="B2"><text>…</text>`.
pub(super) fn parse_xlsx_comments(xml: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    for comment in xml.split("<comment ").skip(1) {
        let tag = comment.split('>').next().unwrap_or("");
        let Some((r, c)) = xml_attr(tag, "ref").and_then(crate::sheet::parse_cell_ref) else { continue };
        if r >= crate::sheet::SHEET_MAX_ROWS || c >= crate::sheet::SHEET_MAX_COLS {
            continue;
        }
        let body = comment.split("</comment>").next().unwrap_or("");
        let text = runs_text(body, "t");
        if !text.is_empty() {
            out.push((r, c, text));
        }
    }
    out
}

/// The note in an ODF cell's `office:annotation`, its paragraphs joined by
/// newlines; the author and date elements are left out.
fn odf_annotation(cell: &str) -> Option<String> {
    let body = cell.split("<office:annotation").nth(1)?.split("</office:annotation>").next()?;
    let paras: Vec<String> = split_elements(body, "text:p")
        .into_iter()
        .map(|p| {
            let inner = p.split_once('>').map_or("", |x| x.1).split("</text:p>").next().unwrap_or("");
            // Drop markup (spans, line breaks) and keep the text.
            let mut text = String::new();
            let mut in_tag = false;
            for ch in inner.chars() {
                match ch {
                    '<' => in_tag = true,
                    '>' => in_tag = false,
                    _ if !in_tag => text.push(ch),
                    _ => {}
                }
            }
            unescape(&text)
        })
        .collect();
    let text = paras.join("\n");
    (!text.is_empty()).then_some(text)
}

/// xlsx stores a column width in character units of the default font's
/// digit width (the stored number includes the cell padding). LibreOffice
/// draws `<col width="w">` as w times the width of the default font's "0",
/// kept in whole twips: Calibri 11 (Carlito) is 111 twips, 7.4 px, so 60 is
/// 444 px; Arial 12 is 133 twips, 60 is 532 px. Measured in LibreOffice
/// 24.2 for widths 2 to 60 in Calibri 11 and 14, Arial 10 and 12 and Times
/// 12 (#1949). Excel's own rule (whole-pixel digits plus padding) draws the
/// same columns about 5% narrower, which is what this reader used to do: a
/// 119-character column came out 833 px where LibreOffice prints 880.
const TWIPS_PER_CHAR: f64 = 111.0;
/// Twips in a 96 dpi pixel.
const TWIPS_PER_PIXEL: f64 = 15.0;
/// Row heights are stored in points; 96dpi pixels are 0.75pt each.
const POINTS_PER_PIXEL: f64 = 0.75;

#[cfg(test)]
fn width_chars_to_pixels(chars: f64) -> f64 {
    width_chars_to_pixels_with(chars, TWIPS_PER_CHAR)
}

fn width_chars_to_pixels_with(chars: f64, twips_per_char: f64) -> f64 {
    (chars.max(0.0) * twips_per_char / TWIPS_PER_PIXEL).round()
}

/// The pixel width the xlsx writer must ask for so that a column it saves
/// reads back (here and in LibreOffice) at `px`. The writer converts by
/// Excel's 7 px digit, the default font it writes being Calibri 11.
pub(crate) fn xlsx_writer_pixels(px: f64) -> f64 {
    (px * 7.0 * TWIPS_PER_PIXEL / TWIPS_PER_CHAR).round()
}

/// The width of the workbook's default font's "0" in twips: the unit every
/// `<col width>` is measured in. Fonts we have no advance for count as
/// Calibri 11 (#1325). The advances are LibreOffice's metric-compatible
/// fonts' (Carlito, Liberation Sans and Serif, DejaVu Sans for Verdana),
/// to the nearest twip. Carlito's is its hinted advance, a little under
/// the outline's 1038/2048 em: LibreOffice measures 111 twips at 11 pt
/// (the outline says 111.5) and 142 at 14 pt.
fn max_digit_width(font: Option<&(String, f64)>) -> f64 {
    let Some((family, size)) = font else { return TWIPS_PER_CHAR };
    if !size.is_finite() || *size <= 0.0 {
        return TWIPS_PER_CHAR;
    }
    let digit_em = match family.to_ascii_lowercase().as_str() {
        "calibri" | "carlito" => 1037.0 / 2048.0,
        "arial" | "liberation sans" | "helvetica" => 1139.0 / 2048.0,
        // Families the GNOME runtime (and so the shipped app, and the
        // render lab's LibreOffice) draws in DejaVu Sans: Microsoft 365's
        // Aptos theme fonts among them. Counting them as Calibri drew an
        // Aptos Narrow workbook's 60-character column 442 px wide where
        // LibreOffice draws 557.
        "verdana" | "dejavu sans" | "tahoma" | "aptos" | "aptos narrow" | "aptos display" => 1303.0 / 2048.0,
        "times new roman" | "liberation serif" => 0.5,
        _ => {
            return DIGIT_MEASURER
                .get()
                .and_then(|measure| measure(family, *size))
                .filter(|twips| twips.is_finite() && *twips > 0.0)
                .map_or(TWIPS_PER_CHAR, |twips| twips.round().clamp(60.0, 400.0))
        }
    };
    (size * 20.0 * digit_em).round().clamp(60.0, 400.0)
}

/// Measures a font's "0" in twips as the font system draws it, falling
/// back as it does for a family it doesn't have.
pub type DigitMeasurer = fn(&str, f64) -> Option<f64>;

static DIGIT_MEASURER: std::sync::OnceLock<DigitMeasurer> = std::sync::OnceLock::new();

/// Let the app measure the default fonts the table in
/// [`max_digit_width`] doesn't know. LibreOffice measures a column's unit
/// in whatever face it draws the default font in, so a workbook whose
/// default is a font nobody has (the OBR's Futura Bk BT) is measured in
/// the fallback face: Noto Sans's "0" is 126 twips at 11 pt, so a
/// 119-character column is 1000 px, where counting it as Calibri drew
/// 881 (#1333). Without a measurer (tests, tools) such fonts count as
/// Calibri 11. The first measurer set is kept.
pub fn set_digit_width_measurer(measure: DigitMeasurer) {
    let _ = DIGIT_MEASURER.set(measure);
}

/// A row height in points as Calc lays it out: in whole pixels, rounded
/// down. Calc prints a 14.5 pt default row 19 px tall (not 19.33), a 20 pt
/// one 26 and a 23.5 pt custom one 31 (LibreOffice 24.2, measured from
/// its PDF at 96 dpi), so a sheet of 14.5 pt rows drifted a third of a
/// pixel a row from Calc's page (fruit-and-vegetable-aid's 40 rows, 13 px).
fn height_points_to_pixels(points: f64) -> f64 {
    // To hundredths first, so 15 pt (exactly 20 px) never floors to 19 on
    // a rounding error, and an absurd height still overflows to infinity
    // for the caller to refuse.
    ((points / POINTS_PER_PIXEL * 100.0).round() / 100.0).floor()
}

fn xml_attr<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    let needle = format!("{attr}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = tag[start..].find('"')? + start;
    Some(&tag[start..end])
}

/// OOXML boolean attributes are legal as either "1"/"0" or "true"/"false"
/// — our own writer emits "1", but LibreOffice's re-saved xlsx uses
/// "true", so a strict `== Some("1")` check silently drops hidden
/// rows/cols on a Calc round trip.
fn xml_bool_attr(tag: &str, attr: &str) -> bool {
    matches!(xml_attr(tag, attr), Some("1") | Some("true"))
}

/// name → target for each `<Relationship Id="rIdN" Target="...">` in a
/// `.rels` part. Shared with the chart reader, which resolves the same
/// workbook→worksheet→drawing→chart chain (TBL-002).
pub(crate) fn parse_rels(xml: &str) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    for tag in xml.split("<Relationship ").skip(1) {
        let tag = tag.split('>').next().unwrap_or("");
        if let (Some(id), Some(target)) = (xml_attr(tag, "Id"), xml_attr(tag, "Target")) {
            out.insert(id.to_string(), target.to_string());
        }
    }
    out
}

/// sheet name → XML part path (e.g. "xl/worksheets/sheet2.xml"), via
/// workbook.xml's `<sheet name=".." r:id="rIdN">` and the workbook's own
/// rels part.
fn resolve_sheet_parts(
    zip: &mut zip::ZipArchive<std::fs::File>,
    budget: &mut ZipBudget,
) -> std::collections::HashMap<String, String> {
    let Ok(workbook_xml) = zip.part_to_string("xl/workbook.xml", budget) else {
        return std::collections::HashMap::new();
    };
    let Ok(rels_xml) = zip.part_to_string("xl/_rels/workbook.xml.rels", budget) else {
        return std::collections::HashMap::new();
    };
    let rels = parse_rels(&rels_xml);

    let mut out = std::collections::HashMap::new();
    let Some(sheets_block) = workbook_xml.split("<sheets>").nth(1) else {
        return out;
    };
    let sheets_block = sheets_block.split("</sheets>").next().unwrap_or("");
    for tag in sheets_block.split("<sheet ").skip(1) {
        let tag = tag.split('>').next().unwrap_or("");
        let Some(name) = xml_attr(tag, "name") else { continue };
        // The r:id attribute's literal text is "r:id" regardless of
        // namespace prefix binding — real-world xlsx writers don't vary
        // this in practice.
        let Some(rid) = xml_attr(tag, "r:id") else { continue };
        if let Some(target) = rels.get(rid) {
            let target = target.trim_start_matches("/xl/").trim_start_matches("xl/");
            out.insert(name.to_string(), format!("xl/{target}"));
        }
    }
    out
}

/// Read hidden rows/columns and page setup for every sheet in `names`,
/// keyed by sheet name.
#[expect(clippy::too_many_lines)] // baseline (#2269): remove when split
pub fn read_sheet_props_from_xlsx(
    path: &str,
    names: &[String],
) -> std::collections::HashMap<String, SheetXlsxProps> {
    let mut out = std::collections::HashMap::new();
    let Ok(f) = std::fs::File::open(path) else {
        return out;
    };
    let Ok(mut zip) = zip::ZipArchive::new(f) else {
        return out;
    };
    // Bounded reads: best-effort must not extend to decompressing whatever
    // an untrusted package asks for (#442).
    let mut budget = ZipBudget::default();
    if budget.check_entry_count(zip.len()).is_err() {
        return out;
    }
    let parts = resolve_sheet_parts(&mut zip, &mut budget);
    let styles_xml = zip.optional_part_to_string("xl/styles.xml", &mut budget);
    let theme_xml = zip.optional_part_to_string("xl/theme/theme1.xml", &mut budget);
    let xf_styles = super::xlsx_styles::parse_cell_styles_with_theme(&styles_xml, &theme_xml);
    let default_font = super::xlsx_styles::default_font(&styles_xml);
    // After the styles: a run's theme colours resolve against the palette
    // they set.
    // Shared: every cell that names a rich string points at its one list of
    // runs. A copy for each cell is the cells times the runs.
    let rich_strings: Vec<Option<std::sync::Arc<[crate::sheet::TextRun]>>> =
        super::xlsx_styles::rich_shared_strings(&zip.optional_part_to_string("xl/sharedStrings.xml", &mut budget))
            .into_iter()
            .map(|runs| runs.map(Into::into))
            .collect();

    for name in names {
        let Some(part) = parts.get(name) else { continue };
        let Ok(xml) = zip.part_to_string(part, &mut budget) else {
            continue;
        };

        let mut props = SheetXlsxProps {
            cell_styles: super::numfmt::cell_style_indices(&xml)
                .into_iter()
                .filter(|&(r, c, _)| r < crate::sheet::SHEET_MAX_ROWS && c < crate::sheet::SHEET_MAX_COLS)
                .filter_map(|(r, c, s)| xf_styles.get(s).map(|x| (r, c, x.clone())))
                .filter(|(_, _, x)| *x != super::XfStyle::default())
                .collect(),
            default_font: default_font.clone(),
            rich_text: if rich_strings.iter().any(Option::is_some) {
                super::xlsx_styles::shared_string_cells(&xml)
                    .into_iter()
                    .filter(|&(r, c, _)| r < crate::sheet::SHEET_MAX_ROWS && c < crate::sheet::SHEET_MAX_COLS)
                    .filter_map(|(r, c, i)| Some((r, c, rich_strings.get(i)?.clone()?)))
                    .collect()
            } else {
                Vec::new()
            },
            ..SheetXlsxProps::default()
        };

        let mut default_col_width_chars = None;
        if let Some(tag) = xml.split("<sheetFormatPr ").nth(1) {
            let tag = tag.split('>').next().unwrap_or("");
            props.default_row_height = xml_attr(tag, "defaultRowHeight")
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|h| h.is_finite() && *h >= 0.0)
                .map(height_points_to_pixels)
                .filter(|h| h.is_finite());
            default_col_width_chars = xml_attr(tag, "defaultColWidth")
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|w| w.is_finite() && *w > 0.0);
        }

        let mdw = max_digit_width(default_font.as_ref());
        props.default_col_width = default_col_width_chars
            .map(|w| width_chars_to_pixels_with(w, mdw))
            .filter(|w| w.is_finite() && *w > 0.0);
        if let Some(cols_block) = xml.split("<cols>").nth(1) {
            let cols_block = cols_block.split("</cols>").next().unwrap_or("");
            for tag in cols_block.split("<col ").skip(1) {
                let tag = tag.split('>').next().unwrap_or("").trim_end_matches('/');
                let hidden = xml_bool_attr(tag, "hidden");
                // A `<col>` run carries a width, a hidden flag, or both, so
                // neither one may short-circuit the other. This loop used to
                // `continue` on anything not hidden, which is how every
                // custom column width in a saved workbook was read back as
                // the default.
                let custom_width = xml_bool_attr(tag, "customWidth");
                if !hidden && !custom_width {
                    continue;
                }
                let min: Option<usize> = xml_attr(tag, "min").and_then(|v| v.parse().ok());
                let max: Option<usize> = xml_attr(tag, "max").and_then(|v| v.parse().ok());
                if let (Some(min), Some(max)) = (min, max) {
                    // Columns are 1-based, so 0 is not a column: it used to
                    // underflow `c - 1` (a panic in debug, `usize::MAX` in
                    // release, which then recorded a nonsense hidden column).
                    // And the range is clamped to the grid's own width: a
                    // file claiming 4 billion hidden columns is not
                    // describing a spreadsheet, and looping over it hangs
                    // rather than refusing (#442).
                    let first = min.max(1);
                    let last = max.min(crate::sheet::SHEET_MAX_COLS);
                    let width = if custom_width {
                        xml_attr(tag, "width")
                            .and_then(|v| v.parse::<f64>().ok())
                            .filter(|w| w.is_finite() && *w >= 0.0)
                            .map(|w| width_chars_to_pixels_with(w, mdw))
                    } else {
                        None
                    };
                    for c in first..=last {
                        if hidden {
                            props.hidden_cols.insert(c - 1); // 1-based → 0-based
                        }
                        if let Some(px) = width {
                            props.col_widths.insert(c - 1, px);
                        }
                    }
                }
            }
        }

        if let Some(data_block) = xml.split("<sheetData>").nth(1) {
            let data_block = data_block.split("</sheetData>").next().unwrap_or("");
            for tag in data_block.split("<row ").skip(1) {
                let tag = tag.split('>').next().unwrap_or("").trim_end_matches('/');
                let hidden = xml_bool_attr(tag, "hidden");
                let custom_height = xml_bool_attr(tag, "customHeight");
                let height = || {
                    xml_attr(tag, "ht")
                        .and_then(|v| v.parse::<f64>().ok())
                        .filter(|h| h.is_finite() && *h >= 0.0)
                        .map(height_points_to_pixels)
                };
                if !hidden && !custom_height && height().is_none() {
                    continue;
                }
                if let Some(r) = xml_attr(tag, "r").and_then(|v| v.parse::<usize>().ok()) {
                    // Rows are 1-based for the same reason, with the same
                    // underflow if a file says row 0.
                    if (1..=crate::sheet::SHEET_MAX_ROWS).contains(&r) {
                        if hidden {
                            props.hidden_rows.insert(r - 1); // 1-based → 0-based
                        }
                        if let Some(px) = height() {
                            if custom_height {
                                props.row_heights.insert(r - 1, px);
                            } else if !hidden {
                                props.refit_rows.insert(r - 1, px);
                            }
                        }
                    }
                }
            }
        }

        // The sheet's view flags (#3304): a contents sheet or a form turns
        // its headings and gridlines off to read as a page.
        if let Some(tag) = xml.split("<sheetView ").nth(1) {
            let tag = tag.split('>').next().unwrap_or("");
            let flag = |attr: &str| xml_attr(tag, attr).map(|v| !matches!(v, "0" | "false"));
            props.show_headings = flag("showRowColHeaders");
            props.show_gridlines = flag("showGridLines");
        }

        // `<pane state="frozen">` — split panes are a different feature
        // (draggable, not locked) and this app models only frozen ones, so a
        // plain `<pane>` without that state is left alone rather than read
        // as a freeze the user never asked for.
        if let Some(tag) = xml.split("<pane ").nth(1) {
            let tag = tag.split('>').next().unwrap_or("").trim_end_matches('/');
            if matches!(xml_attr(tag, "state"), Some("frozen") | Some("frozenSplit")) {
                let axis = |attr: &str| {
                    xml_attr(tag, attr)
                        .and_then(|v| v.parse::<f64>().ok())
                        .filter(|n| n.is_finite() && *n >= 0.0)
                        .map(|n| n as usize)
                        .unwrap_or(0)
                };
                // ySplit counts frozen *rows*, xSplit frozen *columns* —
                // the opposite pairing to the (rows, cols) order below, and
                // an easy thing to transpose silently.
                let (rows, cols) = (axis("ySplit"), axis("xSplit"));
                if rows > 0 || cols > 0 {
                    props.frozen = Some((
                        rows.min(crate::sheet::SHEET_MAX_ROWS),
                        cols.min(crate::sheet::SHEET_MAX_COLS),
                    ));
                    props.pane_top_left = xml_attr(tag, "topLeftCell")
                        .and_then(crate::sheet::parse_cell_ref)
                        .filter(|&(r, c)| (r, c) != (rows, cols));
                }
            }
        }

        if let Some(tag) = super::sheet_protection::tags(&xml).next() {
            props.protection = super::sheet_protection::parse(&super::sheet_protection::attributes(tag));
        }

        if let Some(block) = xml.split("<mergeCells").nth(1) {
            let block = block.split("</mergeCells>").next().unwrap_or("");
            for tag in block.split("<mergeCell ").skip(1) {
                let tag = tag.split('>').next().unwrap_or("").trim_end_matches('/');
                let Some(reference) = xml_attr(tag, "ref") else { continue };
                let reference = reference.replace('$', "");
                let (a, b) = match reference.split_once(':') {
                    Some(pair) => pair,
                    // A one-cell "merge" spans nothing; keeping it would put
                    // a 1x1 entry in the model for no reason.
                    None => continue,
                };
                let (Some((r0, c0)), Some((r1, c1))) = (
                    crate::sheet::parse_cell_ref(a),
                    crate::sheet::parse_cell_ref(b),
                ) else {
                    continue;
                };
                // Written either way round in principle, so normalise rather
                // than trusting top-left-first.
                let (top, left) = (r0.min(r1), c0.min(c1));
                let (bottom, right) = (r0.max(r1), c0.max(c1));
                if bottom >= crate::sheet::SHEET_MAX_ROWS || right >= crate::sheet::SHEET_MAX_COLS {
                    continue;
                }
                props.merges.push((top, left, bottom - top + 1, right - left + 1));
            }
        }

        // `<sheetPr><pageSetUpPr fitToPage="1"/>` switches the sheet from
        // printing at `<pageSetup scale>` to fitting fitToWidth × fitToHeight
        // pages. A sheet can set it with no `<pageSetup>` at all.
        // `<pageSetUpPr>` is only legal inside `<sheetPr>`.
        props.page_setup = parse_xlsx_page_setup(&xml);
        props.row_breaks = parse_xlsx_breaks(&xml, "rowBreaks");
        props.col_breaks = parse_xlsx_breaks(&xml, "colBreaks");

        props.print_headings = xml
            .split("<printOptions")
            .nth(1)
            .is_some_and(|tag| xml_bool_attr(tag.split('>').next().unwrap_or(""), "headings"));

        if let Some(hf) = xml.split("<headerFooter").nth(1) {
            let hf = hf.split("</headerFooter>").next().unwrap_or(hf);
            let part = |name: &str| {
                hf.split(&format!("<{name}>"))
                    .nth(1)
                    .and_then(|t| t.split(&format!("</{name}>")).next())
                    .map(unescape)
                    .unwrap_or_default()
            };
            props.print_header = part("oddHeader");
            props.print_footer = part("oddFooter");
        }

        props.validations = parse_xlsx_validations(&xml);
        props.auto_filter = parse_auto_filter(&xml);

        // Notes: the sheet's rels name its comments part.
        let (dir, file) = part.rsplit_once('/').unwrap_or(("", part.as_str()));
        let rels_part = format!("{dir}/_rels/{file}.rels");
        let rels_xml = zip.part_to_string(&rels_part, &mut budget).ok();
        props.links = parse_xlsx_hyperlinks(&xml, &rels_xml.as_deref().map(parse_rels).unwrap_or_default());
        if let Some(rels_xml) = rels_xml {
            for rel in rels_xml.split("<Relationship ").skip(1) {
                let rel = rel.split('>').next().unwrap_or("");
                if !xml_attr(rel, "Type").is_some_and(|t| t.ends_with("/comments")) {
                    continue;
                }
                let Some(target) = xml_attr(rel, "Target") else { continue };
                let target = if let Some(abs) = target.strip_prefix('/') {
                    abs.to_string()
                } else {
                    // Relative to the sheet part's folder: "../comments1.xml".
                    let mut path: Vec<&str> = dir.split('/').collect();
                    for seg in target.split('/') {
                        match seg {
                            ".." => {
                                path.pop();
                            }
                            "." => {}
                            s => path.push(s),
                        }
                    }
                    path.join("/")
                };
                if let Ok(comments) = zip.part_to_string(&target, &mut budget) {
                    props.notes.extend(parse_xlsx_comments(&comments));
                }
            }
        }

        out.insert(name.clone(), props);
    }
    out
}

/// Worksheet `<pageSetup>`, `<pageSetUpPr fitToPage="..."/>`, and
/// `<pageMargins>` into [`PageSetup`]. Returns `None` only when all three
/// are absent; when `<pageMargins>` appears without `<pageSetup>`, margins
/// still apply onto `PageSetup::default()` (A4); when `<pageSetup>` is
/// present without `paperSize`, ECMA-376 §18.3.1.64 defaults it to Letter
/// (`1`), matching Calc (#2922).
fn parse_xlsx_page_setup(xml: &str) -> Option<suite_common_core::print::PageSetup> {
    let fit_to_page = xml
        .split("<pageSetUpPr")
        .nth(1)
        .map(|tag| xml_bool_attr(tag.split('>').next().unwrap_or(""), "fitToPage"))
        .unwrap_or(false);
    let page_setup_tag = xml.split("<pageSetup ").nth(1).map(|tag| tag.split('>').next().unwrap_or(""));
    let page_margins_tag = xml.split("<pageMargins ").nth(1).map(|tag| tag.split('>').next().unwrap_or(""));
    if page_setup_tag.is_none() && !fit_to_page && page_margins_tag.is_none() {
        return None;
    }
    let tag = page_setup_tag.unwrap_or("");
    use suite_common_core::print::{Orientation, PageSetup, PageSize};
    let mut setup = PageSetup {
        size: match xml_attr(tag, "paperSize") {
            Some("1") => PageSize::Letter,
            Some("5") => PageSize::Legal,
            Some("8") => PageSize::A3,
            Some(_) => PageSize::A4,
            None if page_setup_tag.is_some() => PageSize::Letter,
            None => PageSize::A4,
        },
        orientation: match xml_attr(tag, "orientation") {
            Some("landscape") => Orientation::Landscape,
            _ => Orientation::Portrait,
        },
        // Excel's legal range is 10–400%; anything else prints at 100%.
        scale: xml_attr(tag, "scale")
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|pct| (10..=400).contains(pct))
            .map_or(1.0, |pct| f64::from(pct) / 100.0),
        fit_to_pages: fit_to_page.then(|| {
            let pages = |attr| xml_attr(tag, attr).and_then(|v| v.parse::<u32>().ok()).unwrap_or(1);
            (pages("fitToWidth"), pages("fitToHeight"))
        }),
        ..PageSetup::default()
    };
    if let Some(m) = page_margins_tag {
        let in_to_mm = |v: &str| v.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0).map(|inches| inches * 25.4);
        if let Some(mm) = xml_attr(m, "left").and_then(in_to_mm) {
            setup.margin_left_mm = mm;
        }
        if let Some(mm) = xml_attr(m, "right").and_then(in_to_mm) {
            setup.margin_right_mm = mm;
        }
        if let Some(mm) = xml_attr(m, "top").and_then(in_to_mm) {
            setup.margin_top_mm = mm;
        }
        if let Some(mm) = xml_attr(m, "bottom").and_then(in_to_mm) {
            setup.margin_bottom_mm = mm;
        }
    }
    Some(setup)
}

/// Manual `<brk id="..." man="1"/>` indices from `<rowBreaks>` or `<colBreaks>`.
fn parse_xlsx_breaks(xml: &str, block_tag: &str) -> std::collections::BTreeSet<usize> {
    let mut out = std::collections::BTreeSet::new();
    let Some(block) = xml.split(&format!("<{block_tag}")).nth(1) else {
        return out;
    };
    let head = block.split('>').next().unwrap_or("");
    if head.ends_with('/') {
        return out;
    }
    let body = block.split(&format!("</{block_tag}>")).next().unwrap_or("");
    for tag in body.split("<brk ").skip(1) {
        let tag = tag.split('>').next().unwrap_or("");
        if !xml_bool_attr(tag, "man") {
            continue;
        }
        if let Some(id) = xml_attr(tag, "id").and_then(|v| v.parse::<usize>().ok()).filter(|&n| n > 0) {
            out.insert(id);
        }
    }
    out
}

/// A cell/range reference of the form `'Sheet Name'!$A$1:$C$5` or
/// `Sheet1!$A$1:$C$5`, as written into the `_xlnm.Print_Area` built-in
/// defined name — sheet name plus a 0-based inclusive rect.
pub(super) fn parse_sheet_qualified_range(s: &str) -> Option<(String, usize, usize, usize, usize)> {
    use crate::sheet::parse_cell_ref;
    let (sheet_part, range_part) = s.rsplit_once('!')?;
    let sheet_name = sheet_part.trim_matches('\'').replace("''", "'");
    let range = range_part.replace('$', "");
    let (a, b) = range.split_once(':').unwrap_or((range.as_str(), range.as_str()));
    let (r0, c0) = parse_cell_ref(a)?;
    let (r1, c1) = parse_cell_ref(b)?;
    Some((sheet_name, r0.min(r1), c0.min(c1), r0.max(r1), c0.max(c1)))
}

/// The sheet and the repeated rows and columns of an xlsx
/// `_xlnm.Print_Titles` defined name: `'Sheet'!$4:$4` (rows),
/// `Sheet1!$A:$B` (columns) or both, comma-separated
/// (`'Sheet'!$A:$A,'Sheet'!$1:$2`). Rows and columns are 0-based
/// inclusive spans. `None` when no part parses.
pub(super) type PrintTitles = (String, Option<(usize, usize)>, Option<(usize, usize)>);

/// See [`PrintTitles`]: the sheet, then its title rows and title columns.
pub(super) fn parse_print_titles(s: &str) -> Option<PrintTitles> {
    use crate::sheet::parse_cell_ref;
    // Split on the commas between parts, not on one inside a quoted sheet
    // name (`'Costs, 2026'!$1:$1`).
    let mut parts = Vec::new();
    let (mut start, mut quoted) = (0, false);
    for (i, ch) in s.char_indices() {
        match ch {
            '\'' => quoted = !quoted,
            ',' if !quoted => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    let (mut sheet, mut rows, mut cols) = (None, None, None);
    for part in parts {
        let Some((sheet_part, span)) = part.trim().rsplit_once('!') else { continue };
        let span = span.replace('$', "");
        let (a, b) = span.split_once(':').unwrap_or((span.as_str(), span.as_str()));
        let row = |t: &str| parse_cell_ref(&format!("A{t}")).map(|(r, _)| r);
        let col = |t: &str| parse_cell_ref(&format!("{t}1")).map(|(_, c)| c);
        if let (Some(r0), Some(r1)) = (row(a), row(b)) {
            rows = Some((r0.min(r1), r0.max(r1)));
        } else if let (Some(c0), Some(c1)) = (col(a), col(b)) {
            cols = Some((c0.min(c1), c0.max(c1)));
        } else {
            continue;
        }
        sheet.get_or_insert_with(|| sheet_part.trim_matches('\'').replace("\'\'", "\'"));
    }
    Some((sheet?, rows, cols))
}

#[cfg(test)]
mod sheet_props_tests {
    use super::*;
    use crate::io::*;
    use crate::sheet::SheetModel;

    /// A frozen view saved scrolled (Excel's `<pane topLeftCell="E20">`)
    /// opens scrolled there; one saved unscrolled asks for nothing.
    #[test]
    fn a_frozen_panes_saved_scroll_position_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pane.xlsx");
        let mut wb = rust_xlsxwriter::Workbook::new();
        let ws = wb.add_worksheet().set_name("Scrolled").unwrap();
        ws.write_string(0, 0, "x").unwrap();
        ws.set_freeze_panes(1, 1).unwrap();
        ws.set_freeze_panes_top_cell(19, 4).unwrap();
        let ws = wb.add_worksheet().set_name("Plain").unwrap();
        ws.set_freeze_panes(1, 1).unwrap();
        wb.save(&path).unwrap();

        let names = vec!["Scrolled".to_string(), "Plain".to_string()];
        let props = read_sheet_props_from_xlsx(path.to_str().unwrap(), &names);
        assert_eq!(props["Scrolled"].frozen, Some((1, 1)));
        assert_eq!(props["Scrolled"].pane_top_left, Some((19, 4)));
        assert_eq!(props["Plain"].pane_top_left, None, "B2 is just the cell after the freeze");
    }

    #[test]
    fn hidden_rows_and_cols_round_trip_per_sheet() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hide.xlsx");
        let mut s1 = SheetModel::new("Sheet1", 5, 5, 0);
        s1.hidden_rows_manual.insert(1);
        s1.hidden_cols.insert(2);
        let s2 = SheetModel::new("Sheet2", 5, 5, 1);
        save_sheets_to_xlsx(path.to_str().unwrap(), &[s1, s2]).unwrap();

        let names = vec!["Sheet1".to_string(), "Sheet2".to_string()];
        let props = read_sheet_props_from_xlsx(path.to_str().unwrap(), &names);
        assert!(props["Sheet1"].hidden_rows.contains(&1));
        assert!(props["Sheet1"].hidden_cols.contains(&2));
        assert!(props["Sheet2"].hidden_rows.is_empty(), "Sheet2 must not inherit Sheet1's hides");
        assert!(props["Sheet2"].hidden_cols.is_empty());
    }

    /// The pixel widths LibreOffice draws for `<col width>` values any
    /// producer writes (openpyxl stores what the user typed), measured in
    /// LibreOffice 24.2 with Calibri 11 as the default font (#1949).
    #[test]
    fn column_widths_read_as_libreoffice_draws_them() {
        for (chars, px) in [(2.0, 15.0), (5.0, 37.0), (8.43, 62.0), (10.0, 74.0), (20.0, 148.0), (40.0, 296.0), (60.0, 444.0)] {
            assert_eq!(width_chars_to_pixels(chars), px, "{chars}");
        }
        assert_eq!(width_chars_to_pixels(0.0), 0.0);
    }

    /// Measured likewise with other default fonts: Arial 10 is 111 twips
    /// a digit, Arial 12 133, Calibri 14 142, Times New Roman 12 120.
    #[test]
    fn column_widths_scale_with_the_workbooks_default_font() {
        let tw = |f: &str, s: f64| max_digit_width(Some(&(f.to_string(), s)));
        assert_eq!(tw("Calibri", 11.0), 111.0);
        assert_eq!(tw("Arial", 10.0), 111.0);
        assert_eq!(tw("Arial", 12.0), 133.0);
        assert_eq!(tw("Calibri", 14.0), 142.0);
        assert_eq!(tw("Times New Roman", 12.0), 120.0);
        assert_eq!(tw("Unknown Font", 12.0), 111.0);
        // Aptos Narrow, Microsoft 365's default, falls back to DejaVu Sans.
        assert_eq!(tw("Aptos Narrow", 11.0), 140.0);
        assert_eq!(max_digit_width(None), 111.0);
        assert_eq!(width_chars_to_pixels_with(60.0, tw("Arial", 12.0)), 532.0);
        assert_eq!(width_chars_to_pixels_with(60.0, tw("Calibri", 14.0)), 568.0);
        assert_eq!(width_chars_to_pixels_with(60.0, tw("Times New Roman", 12.0)), 480.0);
    }

    #[test]
    fn xml_bool_attr_accepts_true_as_well_as_1() {
        // LibreOffice's own xlsx export writes hidden="true" (a legal
        // OOXML boolean per the xsd:boolean spec) rather than our
        // writer's hidden="1" — a naive `== Some("1")` check silently
        // drops every hidden row/col on a Calc round trip (caught by
        // soffice_oracle.rs's hidden_rows_and_cols_survive_calc_rewrite).
        assert!(xml_bool_attr("r=\"3\" hidden=\"true\"", "hidden"));
        assert!(xml_bool_attr("r=\"3\" hidden=\"1\"", "hidden"));
        assert!(!xml_bool_attr("r=\"3\" hidden=\"false\"", "hidden"));
        assert!(!xml_bool_attr("r=\"3\"", "hidden"));
    }

    #[test]
    fn page_setup_round_trips() {
        use suite_common_core::print::{Orientation, PageSize};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.xlsx");
        let mut s = SheetModel::new("Sheet1", 3, 3, 0);
        s.page_setup.size = PageSize::Legal;
        s.page_setup.orientation = Orientation::Landscape;
        s.page_setup.margin_left_mm = 10.0;
        save_sheets_to_xlsx(path.to_str().unwrap(), &[s]).unwrap();

        let names = vec!["Sheet1".to_string()];
        let props = read_sheet_props_from_xlsx(path.to_str().unwrap(), &names);
        let setup = props["Sheet1"].page_setup.as_ref().unwrap();
        assert_eq!(setup.size, PageSize::Legal);
        assert_eq!(setup.orientation, Orientation::Landscape);
        assert!((setup.margin_left_mm - 10.0).abs() < 0.1, "{}", setup.margin_left_mm);
    }

    /// Validations save as the sheet's dataValidations and load back onto
    /// every cell of their range; a list naming a range takes its values.
    #[test]
    fn validations_round_trip_and_a_list_range_takes_its_values() {
        use crate::sheet::ValidationRule as V;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.xlsx");
        let mut s = SheetModel::new("Sheet1", 6, 4, 0);
        #[allow(clippy::needless_range_loop)]
        for r in 0..3 {
            s.validations[r][0] = Some(V::List(vec![String::from("Red"), String::from("Green, dark"), String::from("Say \"hi\"")].into()));
        }
        s.validations[4][1] = Some(V::WholeNumber { min: Some(1), max: Some(10) });
        s.validations[5][2] = Some(V::TextLength { min: None, max: Some(5) });
        s.validations[5][3] = Some(V::Decimal { min: Some(0.5), max: None });
        save_sheets_to_xlsx(path.to_str().unwrap(), &[s]).unwrap();
        let (_, sheets) = crate::io::load_workbook(path.to_str().unwrap()).unwrap();
        let v = &sheets[0].validations;
        // Commas inside an item can't survive xlsx's inline list: Excel
        // splits on them too.
        assert_eq!(v[2][0], Some(V::List(vec![String::from("Red"), String::from("Green"), String::from("dark"), String::from("Say \"hi\"")].into())));
        assert_eq!(v[3][0], None);
        assert_eq!(v[4][1], Some(V::WholeNumber { min: Some(1), max: Some(10) }));
        assert_eq!(v[5][2], Some(V::TextLength { min: None, max: Some(5) }));
        assert_eq!(v[5][3], Some(V::Decimal { min: Some(0.5), max: None }));

        let xml = r#"<dataValidations count="1"><dataValidation type="list" allowBlank="1" sqref="B2:B3 D1"><formula1>$F$1:$F$3</formula1></dataValidation></dataValidations>"#;
        assert_eq!(
            parse_xlsx_validations(xml),
            vec![
                ((1, 1, 2, 1), ValidationSource::ListRange(None, (0, 5, 2, 5))),
                ((0, 3, 0, 3), ValidationSource::ListRange(None, (0, 5, 2, 5))),
            ]
        );
    }

    #[test]
    fn odf_conditions_read_as_rules() {
        use crate::sheet::ValidationRule as V;
        assert_eq!(
            odf_validation(r#"of:cell-content-is-in-list("Red";"Green";"Blue")"#),
            Some(ValidationSource::Rule(V::List(vec![String::from("Red"), String::from("Green"), String::from("Blue")].into())))
        );
        assert_eq!(
            odf_validation("of:cell-content-is-in-list([$Lists.$A$1:.$A$4])"),
            Some(ValidationSource::ListRange(Some("Lists".into()), (0, 0, 3, 0)))
        );
        assert_eq!(
            odf_validation("of:cell-content-is-whole-number() and of:cell-content-is-between(1;10)"),
            Some(ValidationSource::Rule(V::WholeNumber { min: Some(1), max: Some(10) }))
        );
        assert_eq!(
            odf_validation("of:cell-content-text-length-is-between(2;8)"),
            Some(ValidationSource::Rule(V::TextLength { min: Some(2), max: Some(8) }))
        );
    }

    /// Notes save as the sheet's comments part and load back onto their
    /// cells, on the right sheet of several.
    #[test]
    fn notes_round_trip_per_sheet() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.xlsx");
        let mut a = SheetModel::new("Plan", 4, 4, 0);
        a.notes[1][2] = Some("Check with Ann\nby Friday & <soon>".into());
        let mut b = SheetModel::new("Other", 4, 4, 1);
        b.notes[0][0] = Some("second sheet".into());
        save_sheets_to_xlsx(path.to_str().unwrap(), &[a, b]).unwrap();
        let (_, sheets) = crate::io::load_workbook(path.to_str().unwrap()).unwrap();
        assert_eq!(sheets[0].notes[1][2].as_deref(), Some("Check with Ann\nby Friday & <soon>"));
        assert_eq!(sheets[0].notes.iter().flatten().flatten().count(), 1);
        assert_eq!(sheets[1].notes[0][0].as_deref(), Some("second sheet"));
    }

    #[test]
    fn print_titles_parse_rows_columns_and_both() {
        assert_eq!(
            parse_print_titles("'Schedule of Musts 2026'!$4:$4"),
            Some(("Schedule of Musts 2026".to_string(), Some((3, 3)), None))
        );
        assert_eq!(parse_print_titles("Sheet1!$A:$B"), Some(("Sheet1".to_string(), None, Some((0, 1)))));
        assert_eq!(
            parse_print_titles("'Costs, 2026'!$A:$A,'Costs, 2026'!$1:$2"),
            Some(("Costs, 2026".to_string(), Some((0, 1)), Some((0, 0))))
        );
        assert_eq!(parse_print_titles("'It''s'!$2:$1"), Some(("It's".to_string(), Some((0, 1)), None)));
        assert_eq!(parse_print_titles("Sheet1!#REF!"), None);
        assert_eq!(parse_print_titles(""), None);
    }

    #[test]
    fn print_area_string_parses_sheet_and_range() {
        assert_eq!(
            parse_sheet_qualified_range("'Sheet2'!$A$1:$C$5"),
            Some(("Sheet2".to_string(), 0, 0, 4, 2))
        );
        assert_eq!(
            parse_sheet_qualified_range("Sheet1!$B$2:$B$2"),
            Some(("Sheet1".to_string(), 1, 1, 1, 1))
        );
    }

    #[test]
    fn page_margins_without_page_setup_are_not_dropped() {
        let setup = parse_xlsx_page_setup(
            r#"<worksheet><pageMargins left="0.7" right="0.7" top="0.75" bottom="0.75"/></worksheet>"#,
        )
        .expect("pageMargins present");
        assert_eq!(setup.size, suite_common_core::print::PageSize::A4);
        assert!((setup.margin_left_mm - 0.7 * 25.4).abs() < 1e-6);
        assert!((setup.margin_top_mm - 0.75 * 25.4).abs() < 1e-6);
    }

    #[test]
    fn page_setup_without_paper_size_defaults_to_letter() {
        let setup = parse_xlsx_page_setup(
            r#"<worksheet><pageSetup orientation="portrait" r:id="rId1"/></worksheet>"#,
        )
        .expect("pageSetup present");
        assert_eq!(setup.size, suite_common_core::print::PageSize::Letter);
    }

    #[test]
    fn manual_xlsx_breaks_keep_only_manual_positive_ids() {
        let xml = r#"<worksheet>
            <rowBreaks count="3" manualBreakCount="2">
                <brk id="0" max="16383" man="1"/>
                <brk id="26" max="16383" man="1"/>
                <brk id="52" max="16383"/>
            </rowBreaks>
            <colBreaks count="1" manualBreakCount="1">
                <brk id="4" max="1048575" man="1"/>
            </colBreaks>
        </worksheet>"#;
        assert_eq!(parse_xlsx_breaks(xml, "rowBreaks"), [26].into_iter().collect());
        assert_eq!(parse_xlsx_breaks(xml, "colBreaks"), [4].into_iter().collect());
    }

    /// A contents sheet turned into a page (dpas, #3304): headings and
    /// gridlines off. A sheet that says nothing leaves both to the app.
    #[test]
    fn a_sheets_headings_and_gridlines_flags_are_read() {
        let write_xlsx = |path: &std::path::Path, view: &str| {
            use std::io::Write;
            let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
            w.start_file("xl/workbook.xml", zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(br#"<workbook><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#).unwrap();
            w.start_file("xl/_rels/workbook.xml.rels", zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(br#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#).unwrap();
            w.start_file("xl/worksheets/sheet1.xml", zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(format!(r#"<worksheet><sheetViews>{view}</sheetViews></worksheet>"#).as_bytes()).unwrap();
            w.finish().unwrap();
        };
        let dir = tempfile::tempdir().unwrap();
        let read = |name: &str, view: &str| {
            let path = dir.path().join(name);
            write_xlsx(&path, view);
            let props = read_sheet_props_from_xlsx(path.to_str().unwrap(), &["S".to_string()]);
            (props["S"].show_headings, props["S"].show_gridlines)
        };
        assert_eq!(
            read("off.xlsx", r#"<sheetView showGridLines="0" showRowColHeaders="0" tabSelected="1" zoomScale="85" workbookViewId="0"/>"#),
            (Some(false), Some(false))
        );
        assert_eq!(read("on.xlsx", r#"<sheetView showGridLines="1" showRowColHeaders="true" workbookViewId="0"/>"#), (Some(true), Some(true)));
        assert_eq!(read("plain.xlsx", r#"<sheetView workbookViewId="0"/>"#), (None, None));
    }

    /// Gridlines turned off survive a save; headings cannot yet (the
    /// writer has no showRowColHeaders).
    #[test]
    fn gridlines_turned_off_survive_a_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("grid.xlsx");
        let mut off = SheetModel::new("Off", 2, 2, 0);
        off.show_gridlines = Some(false);
        let plain = SheetModel::new("Plain", 2, 2, 0);
        save_sheets_to_xlsx(path.to_str().unwrap(), &[off, plain]).unwrap();
        let (_, sheets) = load_xlsx_workbook(path.to_str().unwrap()).unwrap();
        assert_eq!(sheets[0].show_gridlines, Some(false));
        assert_ne!(sheets[1].show_gridlines, Some(false));
        assert!(sheets[0].show_headings && sheets[1].show_headings);
    }

    #[test]
    fn default_col_width_is_read_and_zero_ignored() {
        let write_xlsx = |path: &std::path::Path, col_width: &str| {
            use std::io::Write;
            let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
            w.start_file("xl/workbook.xml", zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(br#"<workbook><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#).unwrap();
            w.start_file("xl/_rels/workbook.xml.rels", zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(br#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#).unwrap();
            w.start_file("xl/worksheets/sheet1.xml", zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(format!(r#"<worksheet><sheetFormatPr defaultColWidth="{col_width}" defaultRowHeight="15"/></worksheet>"#).as_bytes()).unwrap();
            w.finish().unwrap();
        };
        let dir = tempfile::tempdir().unwrap();
        let nonzero = dir.path().join("w.xlsx");
        write_xlsx(&nonzero, "12.5");
        let props = read_sheet_props_from_xlsx(nonzero.to_str().unwrap(), &["S".to_string()]);
        let px = props["S"].default_col_width.expect("default_col_width");
        assert!((px - width_chars_to_pixels(12.5)).abs() < 1e-6, "{px}");

        let zero = dir.path().join("z.xlsx");
        write_xlsx(&zero, "0");
        let zprops = read_sheet_props_from_xlsx(zero.to_str().unwrap(), &["S".to_string()]);
        assert_eq!(zprops["S"].default_col_width, None);
    }
}

// ── ODF sheet layout ────────────────────────────────────────────────────
//
// The xlsx reader learned column widths, row heights, frozen panes and
// merges in #716, after every one of them survived a save and vanished on
// reopen. The ods reader never did: `load_ods_workbook` asks calamine for
// cell values and stops, so opening a spreadsheet someone sent as .ods
// still loses its whole layout. The data is right there — a Calc-written
// ods carries `style:column-width`, `style:row-height` and the span
// attributes — which is why this reads the same struct the xlsx path
// fills, rather than inventing a second shape for the loader to merge.

/// The text after each `<name` start tag, for elements whose tag may be
/// followed by any whitespace rather than exactly one space.
///
/// `split("<table:table ")` is the obvious thing and is wrong for a
/// pretty-printed file: a producer that writes `<style:style\n  style:...`
/// matches no delimiter at all, so the scan silently finds nothing and
/// every width, height and merge reads as absent. Calc writes compact XML,
/// which is why that failed quietly rather than loudly.
fn split_elements<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
    let needle = format!("<{name}");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find(&needle) {
        let after = &rest[i + needle.len()..];
        // `<table:table` must not match `<table:table-row`: the next byte
        // has to end the name. Defensive rather than load-bearing — a
        // spurious match carries no `table:name` and is skipped anyway —
        // and said so here rather than propped up by a contrived fixture.
        match after.chars().next() {
            Some(c) if c.is_whitespace() || c == '>' || c == '/' => out.push(after),
            _ => {}
        }
        rest = after;
    }
    out
}

/// A `<table:table>`'s protection: `table:protected`, and the permissions of
/// its `table:table-protection` (ODF 1.3 §9.1.2: the two selections) or
/// Calc's `loext:table-protection` (also row/column insert and delete).
/// Absent permissions keep the model's — Calc's — defaults. Calc's password
/// digest (`table:protection-key`) is reported by the loss scan.
fn odf_sheet_protection(head: &str, body: &str) -> crate::sheet::SheetProtection {
    let mut protection = crate::sheet::SheetProtection {
        protected: xml_bool_attr(head, "table:protected"),
        ..crate::sheet::SheetProtection::default()
    };
    let Some(start) = body.find(":table-protection") else { return protection };
    let tag = body[start..].split('>').next().unwrap_or("");
    let attrs = super::sheet_protection::attributes(tag);
    let fields: [(&str, &mut bool); 6] = [
        ("select-protected-cells", &mut protection.allow_select_locked),
        ("select-unprotected-cells", &mut protection.allow_select_unlocked),
        ("insert-columns", &mut protection.allow_insert_columns),
        ("insert-rows", &mut protection.allow_insert_rows),
        ("delete-columns", &mut protection.allow_delete_columns),
        ("delete-rows", &mut protection.allow_delete_rows),
    ];
    for (name, field) in fields {
        match attrs.get(name) {
            Some(&"true") => *field = true,
            Some(&"false") => *field = false,
            _ => {}
        }
    }
    protection
}

/// An ODF length in px at 96dpi. ODF writes an absolute unit on every
/// length, and Calc picks whichever suits the locale, so all four have to
/// be understood rather than the one that happened to appear in a fixture.
fn odf_length_to_pixels(v: &str) -> Option<f64> {
    let v = v.trim();
    let (num, per_inch) = if let Some(n) = v.strip_suffix("in") {
        (n, 1.0)
    } else if let Some(n) = v.strip_suffix("cm") {
        (n, 2.54)
    } else if let Some(n) = v.strip_suffix("mm") {
        (n, 25.4)
    } else if let Some(n) = v.strip_suffix("pt") {
        (n, 72.0)
    } else {
        // The last arm carries the `?`: a length with no unit at all is
        // not an ODF length, and ODF always writes one.
        (v.strip_suffix("px")?, 96.0)
    };
    let n: f64 = num.trim().parse().ok()?;
    let px = n / per_inch * 96.0;
    // A negative or non-finite length is a malformed file, not a shape to
    // pass on to the grid.
    (px.is_finite() && px >= 0.0).then(|| (px * 100.0).round() / 100.0)
}

/// style name → length in px, for one `style:family`.
///
/// Column and row styles live in the same `office:automatic-styles` block.
/// The family check is a guard rather than the thing doing the work: the
/// property attribute already discriminates, because only a column style
/// carries `style:column-width` and only a row style carries
/// `style:row-height`. Removing it fails no test here, and that is stated
/// rather than papered over with a fixture contrived to make it look
/// load-bearing.
fn odf_styles_by_family(xml: &str, family: &str, prop_attr: &str) -> std::collections::HashMap<String, f64> {
    let mut out = std::collections::HashMap::new();
    for block in split_elements(xml, "style:style") {
        let head = block.split('>').next().unwrap_or("");
        if xml_attr(head, "style:family") != Some(family) {
            continue;
        }
        let Some(name) = xml_attr(head, "style:name") else { continue };
        // Only this style's own body. The outer split already ends a
        // block at the next `<style:style ` — but only when that tag is
        // written with a trailing space. A pretty-printed file puts a
        // newline there instead, the split misses it, and without this
        // trim a style with no length of its own would take the next
        // one's.
        let body = block.split("</style:style>").next().unwrap_or("");
        if let Some(v) = xml_attr(body, prop_attr).and_then(odf_length_to_pixels) {
            out.insert(name.to_string(), v);
        }
    }
    out
}

/// The row styles whose height is Calc's own fit
/// (`style:use-optimal-row-height="true"`) rather than the author's.
fn odf_optimal_row_styles(xml: &str) -> Vec<String> {
    split_elements(xml, "style:style")
        .into_iter()
        .filter_map(|block| {
            let head = block.split('>').next().unwrap_or("");
            if xml_attr(head, "style:family") != Some("table-row") {
                return None;
            }
            let body = block.split("</style:style>").next().unwrap_or("");
            (xml_attr(body, "style:use-optimal-row-height") == Some("true")).then(|| xml_attr(head, "style:name").map(str::to_string)).flatten()
        })
        .collect()
}

/// Whether a `table:table-column` or `table:table-row` is hidden: ODF's
/// `table:visibility` is `collapse` for a row or column hidden by hand and
/// `filter` for one a filter hides (ODF 1.3 §19.749); both are drawn as
/// zero-size, as Calc draws them.
fn odf_hidden(tag: &str) -> bool {
    matches!(xml_attr(tag, "table:visibility"), Some("collapse" | "filter"))
}

/// A `table:number-*-repeated` count, defaulting to 1.
///
/// Capped because ODF's way of saying "the rest of the sheet is empty" is
/// a repeat count in the millions on a trailing row or column; taking it
/// literally would allocate for a sheet nobody has.
fn odf_repeat(tag: &str, attr: &str) -> usize {
    xml_attr(tag, attr)
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1)
        .min(ODF_MAX_REPEAT)
}

const ODF_MAX_REPEAT: usize = 4096;

/// Column widths, row heights and merges for every sheet in an ods,
/// keyed by sheet name.
///
/// Frozen panes are deliberately not read here: they live in
/// `settings.xml`, not `content.xml`, and Calc's own headless
/// xlsx -> ods conversion does not write them at all, so there is no
/// fixture this could be checked against. Left absent rather than guessed.
/// An ODF length in millimetres.
fn odf_length_to_mm(v: &str) -> Option<f64> {
    odf_length_to_pixels(v).map(|px| px * 25.4 / 96.0)
}

/// A `style:page-layout-properties` tag as a page setup: paper size and
/// orientation, margins, and how the sheet is scaled — `style:scale-to`
/// (a percentage) or `style:scale-to-X` / `style:scale-to-Y` (fit to that
/// many pages wide and tall, an absent one meaning no limit, as Calc
/// writes fit-to-width). Calc's older files spell the fit `loext:`.
///
/// `style:scale-to-pages` (fit to N pages in all, Calc's third mode) has
/// no exact form in [`PageSetup`]; one page is fit to 1 × 1, more keep the
/// stored scale.
///
/// [`PageSetup`]: suite_common_core::print::PageSetup
fn odf_page_setup(tag: &str) -> suite_common_core::print::PageSetup {
    use suite_common_core::print::{Orientation, PageSetup, PageSize};
    let mut setup = PageSetup::default();
    let width = xml_attr(tag, "fo:page-width").and_then(odf_length_to_mm);
    let height = xml_attr(tag, "fo:page-height").and_then(odf_length_to_mm);
    if let (Some(w), Some(h)) = (width, height) {
        // ODF gives the page as it lies; PageSetup keeps it upright and
        // turns it with the orientation.
        let (short, long) = (w.min(h), w.max(h));
        let near = |a: f64, b: f64| (a - b).abs() < 1.0;
        setup.size = [PageSize::A4, PageSize::A3, PageSize::Letter, PageSize::Legal]
            .into_iter()
            .find(|size| {
                let (sw, sh) = size.dimensions_mm();
                near(sw, short) && near(sh, long)
            })
            .unwrap_or(PageSize::Custom { width_mm: short, height_mm: long });
        setup.orientation = match xml_attr(tag, "style:print-orientation") {
            Some("landscape") => Orientation::Landscape,
            Some("portrait") => Orientation::Portrait,
            _ if w > h => Orientation::Landscape,
            _ => Orientation::Portrait,
        };
    }
    let margin = |side: &str| {
        xml_attr(tag, &format!("fo:margin-{side}"))
            .or_else(|| xml_attr(tag, "fo:margin"))
            .and_then(odf_length_to_mm)
    };
    for (side, field) in [
        ("top", &mut setup.margin_top_mm),
        ("bottom", &mut setup.margin_bottom_mm),
        ("left", &mut setup.margin_left_mm),
        ("right", &mut setup.margin_right_mm),
    ] {
        if let Some(mm) = margin(side) {
            *field = mm;
        }
    }
    // Calc's range is 10–400%, as Excel's; anything else prints at 100%.
    if let Some(pct) = xml_attr(tag, "style:scale-to")
        .and_then(|v| v.trim().trim_end_matches('%').parse::<f64>().ok())
        .filter(|pct| (10.0..=400.0).contains(pct))
    {
        setup.scale = pct / 100.0;
    }
    let pages = |axis: &str| {
        xml_attr(tag, &format!("style:scale-to-{axis}"))
            .or_else(|| xml_attr(tag, &format!("loext:scale-to-{axis}")))
            .and_then(|v| v.trim().parse::<u32>().ok())
    };
    let (x, y) = (pages("X"), pages("Y"));
    if x.is_some() || y.is_some() {
        setup.fit_to_pages = Some((x.unwrap_or(0), y.unwrap_or(0)));
    } else if xml_attr(tag, "style:scale-to-pages").and_then(|v| v.trim().parse::<u32>().ok()) == Some(1) {
        setup.fit_to_pages = Some((1, 1));
    }
    setup
}

/// Page setups by `style:style` name of each table style, through the
/// chain ODF prints a table with: the table's style names a master page
/// (Calc's "Default" when it names none), the master page names a page
/// layout in styles.xml, and the layout's properties are the setup.
/// Table styles whose page layout can't be found are absent.
struct OdfPageSetups {
    by_table_style: std::collections::HashMap<String, suite_common_core::print::PageSetup>,
    default: Option<suite_common_core::print::PageSetup>,
    /// Each master page's header and footer as Excel `&` codes, by the
    /// table styles that print with it (#2901).
    furniture_by_table_style: std::collections::HashMap<String, (String, String)>,
    default_furniture: (String, String),
}

/// An ODF header or footer's text (the inside of `<style:header>` or
/// `<style:footer>`) as an Excel header/footer string: its
/// `<style:region-left|center|right>` as the `&L`, `&C` and `&R` sections
/// (paragraphs with no region are the centre's), its page number, page
/// count, date, time, sheet and file name fields as `&P &N &D &T &A &F`,
/// and a literal `&` doubled. Calc prints a sheet with the Default master
/// page's "Sheet1" header and "Page 1" footer when the file sets nothing
/// else, so these are real content, not decoration.
fn odf_furniture_code(body: &str) -> String {
    let regions = [("style:region-left", "&L"), ("style:region-center", "&C"), ("style:region-right", "&R")];
    let mut out = String::new();
    let mut any_region = false;
    for (name, code) in regions {
        let Some(region) = split_elements(body, name).into_iter().next() else { continue };
        any_region = true;
        let head = region.split('>').next().unwrap_or("");
        if head.ends_with('/') {
            continue;
        }
        // A start tag with no `>` (the region's text cut off, or a comment
        // that only mentions the tag) has no text after it.
        let inner = region.get(head.len() + 1..).unwrap_or("").split(&format!("</{name}>")).next().unwrap_or("");
        let text = odf_text_code(inner);
        if !text.is_empty() {
            out.push_str(code);
            out.push_str(&text);
        }
    }
    if any_region {
        return out;
    }
    let text = odf_text_code(body);
    if text.is_empty() {
        String::new()
    } else {
        format!("&C{text}")
    }
}

/// The paragraphs of ODF text as one Excel header/footer section.
fn odf_text_code(xml: &str) -> String {
    let mut out = String::new();
    let mut paragraphs = 0;
    let mut rest = xml;
    // Inside a field's element its displayed value is skipped: the field
    // stands for it.
    let mut skip_until: Option<&str> = None;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            if skip_until.is_none() {
                out.push_str(&unescape(rest).replace('&', "&&"));
            }
            break;
        };
        if skip_until.is_none() && lt > 0 {
            out.push_str(&unescape(&rest[..lt]).replace('&', "&&"));
        }
        let Some(gt) = rest[lt..].find('>') else { break };
        let tag = &rest[lt + 1..lt + gt];
        rest = &rest[lt + gt + 1..];
        if let Some(end) = skip_until {
            if tag == end {
                skip_until = None;
            }
            continue;
        }
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        let closed = tag.ends_with('/');
        let field = match name {
            "text:page-number" => Some("&P"),
            "text:page-count" => Some("&N"),
            "text:date" => Some("&D"),
            "text:time" => Some("&T"),
            "text:sheet-name" => Some("&A"),
            "text:file-name" => Some(match xml_attr(tag, "text:display") {
                Some("full") => "&Z&F",
                Some("path") => "&Z",
                _ => "&F",
            }),
            _ => None,
        };
        if let Some(code) = field {
            out.push_str(code);
            if !closed {
                skip_until = Some(match name {
                    "text:page-number" => "/text:page-number",
                    "text:page-count" => "/text:page-count",
                    "text:date" => "/text:date",
                    "text:time" => "/text:time",
                    "text:sheet-name" => "/text:sheet-name",
                    _ => "/text:file-name",
                });
            }
            continue;
        }
        match name {
            "text:p" | "text:h" => {
                if paragraphs > 0 {
                    out.push('\n');
                }
                paragraphs += 1;
            }
            "text:s" => {
                let n = xml_attr(tag, "text:c").and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).min(100);
                out.push_str(&" ".repeat(n));
            }
            "text:tab" => out.push('\t'),
            "text:line-break" => out.push('\n'),
            _ => {}
        }
    }
    out.trim_end_matches('\n').to_string()
}

/// Height in mm of one line of Calc's default header text (10 pt Liberation
/// Sans, 11.17 pt from ascent to descent). An active header with an empty
/// paragraph is at least this plus its gap tall. Measured against Calc 26.2
/// with `fo:min-height="0"`: the 44th and 43rd 15 pt rows drop between gaps
/// of 0.80/0.82 in and 0.90/0.92 in, which puts the line between 3.74 and
/// 4.14 mm.
const ODF_HEADER_LINE_MM: f64 = 3.94;

/// Page height reserved in mm by `<style:header-style>` or
/// `<style:footer-style>` inside a `<style:page-layout>` whenever
/// `<style:header>` / `<style:footer>` on the master page is active (#2922).
/// `fo:min-height` already counts the inner gap (`fo:margin-bottom` for a
/// header, `fo:margin-top` for a footer), so Calc reserves the larger of it
/// and the gap plus one line of text, not their sum: with a 0.5 in
/// min-height and a 0.1 in gap it fits 48 rows of 15 pt on A4 at 0.3 in
/// margins, where the sum would leave room for 47.
fn odf_header_footer_reserve_mm(layout_body: &str, style_tag: &str, gap_attr: &str) -> f64 {
    let Some(block) = split_elements(layout_body, style_tag).into_iter().next() else {
        return 0.0;
    };
    let head = block.split('>').next().unwrap_or("");
    if head.ends_with('/') {
        return 0.0;
    }
    let inner = block.split(&format!("</{style_tag}>")).next().unwrap_or("");
    let Some(props) = split_elements(inner, "style:header-footer-properties").into_iter().next() else {
        return 0.0;
    };
    let props_tag = props.split('>').next().unwrap_or("");
    let min_h = xml_attr(props_tag, "fo:min-height").and_then(odf_length_to_mm).unwrap_or(0.0);
    let gap = xml_attr(props_tag, gap_attr)
        .or_else(|| xml_attr(props_tag, "fo:margin"))
        .and_then(odf_length_to_mm)
        .unwrap_or(0.0);
    min_h.max(gap + ODF_HEADER_LINE_MM).max(0.0)
}

/// Style names of `family` (`"table-row"` or `"table-column"`) that force a
/// page break (`(break_before, break_after)`), ignoring `"auto"`/`"inherit"`.
fn odf_break_styles(xml: &str, family: &str) -> std::collections::HashMap<String, (bool, bool)> {
    let mut out = std::collections::HashMap::new();
    for block in split_elements(xml, "style:style") {
        let head = block.split('>').next().unwrap_or("");
        if xml_attr(head, "style:family") != Some(family) {
            continue;
        }
        let Some(name) = xml_attr(head, "style:name") else { continue };
        let body = block.split("</style:style>").next().unwrap_or("");
        let before = xml_attr(body, "fo:break-before") == Some("page");
        let after = xml_attr(body, "fo:break-after") == Some("page");
        if before || after {
            out.insert(name.to_string(), (before, after));
        }
    }
    out
}

fn record_odf_breaks(
    out: &mut std::collections::BTreeSet<usize>,
    style: Option<&str>,
    styles: &std::collections::HashMap<String, (bool, bool)>,
    start: usize,
    repeat: usize,
    max: usize,
) {
    let Some(&(before, after)) = style.and_then(|s| styles.get(s)) else { return };
    let end = (start + repeat).min(max);
    if before {
        out.extend((start..end).filter(|&i| i > 0));
    }
    if after {
        out.extend((start..end).filter_map(|i| (i + 1 < max).then_some(i + 1)));
    }
}

impl OdfPageSetups {
    fn parse(content: &str, styles: &str) -> Self {
        let mut layouts = std::collections::HashMap::new();
        for xml in [styles, content] {
            for block in split_elements(xml, "style:page-layout") {
                let head = block.split('>').next().unwrap_or("");
                let Some(name) = xml_attr(head, "style:name") else { continue };
                let body = block.split("</style:page-layout>").next().unwrap_or("");
                if let Some(props) = split_elements(body, "style:page-layout-properties").first() {
                    let setup = odf_page_setup(props.split('>').next().unwrap_or(""));
                    let header_mm = odf_header_footer_reserve_mm(body, "style:header-style", "fo:margin-bottom");
                    let footer_mm = odf_header_footer_reserve_mm(body, "style:footer-style", "fo:margin-top");
                    layouts.insert(name.to_string(), (setup, header_mm, footer_mm));
                }
            }
        }
        let mut masters = std::collections::HashMap::new();
        let mut furniture = std::collections::HashMap::new();
        for block in split_elements(styles, "style:master-page") {
            let head = block.split('>').next().unwrap_or("");
            let Some(name) = xml_attr(head, "style:name") else { continue };
            let body = if head.ends_with('/') { "" } else { block.split("</style:master-page>").next().unwrap_or("") };
            let part_active = |tag: &str| {
                split_elements(body, tag)
                    .into_iter()
                    .next()
                    .is_some_and(|el| xml_attr(el.split('>').next().unwrap_or(""), "style:display") != Some("false"))
            };
            if let Some((setup, header_mm, footer_mm)) =
                xml_attr(head, "style:page-layout-name").and_then(|l| layouts.get(l))
            {
                let mut setup = setup.clone();
                if part_active("style:header") {
                    setup.margin_top_mm += header_mm;
                }
                if part_active("style:footer") {
                    setup.margin_bottom_mm += footer_mm;
                }
                masters.insert(name.to_string(), setup);
            }
            // `<style:header>` and `<style:footer>`, not `-left`/`-first`.
            let part = |tag: &str| {
                let Some(el) = split_elements(body, tag).into_iter().next() else { return String::new() };
                let el_head = el.split('>').next().unwrap_or("");
                if el_head.ends_with('/') || xml_attr(el_head, "style:display") == Some("false") {
                    return String::new();
                }
                odf_furniture_code(el.get(el_head.len() + 1..).unwrap_or("").split(&format!("</{tag}>")).next().unwrap_or(""))
            };
            furniture.insert(name.to_string(), (part("style:header"), part("style:footer")));
        }
        let mut by_table_style = std::collections::HashMap::new();
        let mut furniture_by_table_style = std::collections::HashMap::new();
        for block in split_elements(content, "style:style") {
            let head = block.split('>').next().unwrap_or("");
            if xml_attr(head, "style:family") != Some("table") {
                continue;
            }
            let Some(name) = xml_attr(head, "style:name") else { continue };
            let master = xml_attr(head, "style:master-page-name").unwrap_or("Default");
            if let Some(setup) = masters.get(master) {
                by_table_style.insert(name.to_string(), setup.clone());
            }
            if let Some(f) = furniture.get(master) {
                furniture_by_table_style.insert(name.to_string(), f.clone());
            }
        }
        let default = masters.get("Default").cloned();
        let default_furniture = furniture.get("Default").cloned().unwrap_or_default();
        OdfPageSetups { by_table_style, default, furniture_by_table_style, default_furniture }
    }

    /// The header and footer a table prints with, as Excel `&` codes.
    fn furniture_for_table(&self, head: &str) -> (String, String) {
        xml_attr(head, "table:style-name")
            .and_then(|style| self.furniture_by_table_style.get(style).cloned())
            .unwrap_or_else(|| self.default_furniture.clone())
    }

    /// The setup a table prints with, from its `<table:table>` start tag.
    fn for_table(&self, head: &str) -> Option<suite_common_core::print::PageSetup> {
        match xml_attr(head, "table:style-name") {
            Some(style) => self.by_table_style.get(style).cloned().or_else(|| self.default.clone()),
            None => self.default.clone(),
        }
    }
}

pub fn read_sheet_props_from_ods(
    path: &str,
) -> std::collections::HashMap<String, SheetXlsxProps> {
    read_sheet_props_from_ods_within(path, None)
}

/// A boolean `config:config-item` named `name` in `block`, if one is there.
fn odf_config_bool(block: &str, name: &str) -> Option<bool> {
    let rest = block.split(&format!("config:name=\"{name}\"")).nth(1)?;
    let value = rest.split('>').nth(1)?.split('<').next()?;
    Some(value.trim() != "false")
}

/// The first view's headings and gridlines flags for a table, from
/// settings.xml (#3304): the table's own entry when it has one (Calc writes
/// `ShowGrid` per table), else the view's.
fn odf_view_flags(settings: String) -> impl Fn(&str) -> (Option<bool>, Option<bool>) {
    move |table: &str| {
        let view = settings
            .split("config:name=\"Views\"")
            .nth(1)
            .and_then(|v| v.split("</config:config-item-map-indexed>").next())
            .unwrap_or("");
        let (before, tables, after) = match view.split_once("config:name=\"Tables\"") {
            Some((before, rest)) => rest.split_once("</config:config-item-map-named>").map_or((before, rest, ""), |(t, a)| (before, t, a)),
            None => (view, "", ""),
        };
        // Both files spell the name as it appears in the attribute.
        let entry = tables
            .split(&format!("<config:config-item-map-entry config:name=\"{table}\""))
            .nth(1)
            .and_then(|e| e.split("</config:config-item-map-entry>").next())
            .unwrap_or("");
        let flag = |name: &str| {
            odf_config_bool(entry, name).or_else(|| odf_config_bool(before, name)).or_else(|| odf_config_bool(after, name))
        };
        (flag("HasColumnRowHeaders"), flag("ShowGrid"))
    }
}

/// The validations `content.xml` declares, by the name cells refer to.
fn odf_named_validations(xml: &str) -> std::collections::HashMap<String, ValidationSource> {
    let mut validations = std::collections::HashMap::new();
    for v in split_elements(xml, "table:content-validation") {
        let tag = v.split('>').next().unwrap_or("");
        if let (Some(name), Some(cond)) = (xml_attr(tag, "table:name"), xml_attr(tag, "table:condition")) {
            if let Some(source) = odf_validation(&unescape(cond)) {
                validations.insert(name.to_string(), source);
            }
        }
    }
    validations
}

/// [`read_sheet_props_from_ods`], keeping to the rows and columns each
/// sheet opens at (`sizes`, by sheet name; a sheet it does not name gets
/// nothing). Without `sizes` the bound is the grid.
///
/// The bound is applied here and not by the caller, because a repeat count
/// multiplies: a row repeated 4096 times that holds one styled cell
/// repeated 4096 times is 16.7 million styles from one element, and a file
/// of a kilobyte held enough of them to end the process before the caller
/// saw a single one. Rows past the bound are not read at all: a file can
/// name 4096 more of them with every 110 bytes.
pub(super) fn read_sheet_props_from_ods_within(
    path: &str,
    sizes: Option<&std::collections::HashMap<String, (usize, usize)>>,
) -> std::collections::HashMap<String, SheetXlsxProps> {
    let mut out = std::collections::HashMap::new();
    let Ok(f) = std::fs::File::open(path) else {
        return out;
    };
    let Ok(mut zip) = zip::ZipArchive::new(f) else {
        return out;
    };
    let mut budget = ZipBudget::default();
    if budget.check_entry_count(zip.len()).is_err() {
        return out;
    }
    let Ok(xml) = zip.part_to_string("content.xml", &mut budget) else {
        return out;
    };
    let view_flags = odf_view_flags(zip.optional_part_to_string("settings.xml", &mut budget));

    let col_styles = odf_styles_by_family(&xml, "table-column", "style:column-width");
    // A row style marked optimal (`style:use-optimal-row-height="true"`)
    // states the height Calc last fitted, not one the author set: Calc
    // fits the row again on open, as an xlsx row without `customHeight` is
    // fitted. Hampshire's postcode list stores 15.76 pt on every optimal
    // row and Calc draws them at its own 13.9 pt; read as fixed, Tables'
    // grid came out 1.28x LibreOffice's.
    // The stored height stays as the row's height until it is fitted (an
    // empty row is not: mining-remediation's empty optimal rows keep their
    // stored 12.75 pt in Calc).
    let row_styles = odf_styles_by_family(&xml, "table-row", "style:row-height");
    let optimal: std::collections::HashSet<String> = odf_optimal_row_styles(&xml).into_iter().collect();
    let (col_break_styles, row_break_styles) = (odf_break_styles(&xml, "table-column"), odf_break_styles(&xml, "table-row"));
    // Data styles live in content.xml's automatic styles, and a named one
    // can be in styles.xml.
    let styles_xml = zip.optional_part_to_string("styles.xml", &mut budget);
    // No default cell font of its own: Calc's (Liberation Sans 10), not Calibri 11.
    let default_font = super::ods_styles::document_default_font(&styles_xml).or(Some(("Liberation Sans".into(), 10.0)));
    let mut data_styles = super::ods_numfmt::parse_data_styles(&styles_xml);
    data_styles.extend(super::ods_numfmt::parse_data_styles(&xml));
    let cell_styles = super::ods_styles::parse_ods_cell_styles(&xml, &data_styles);
    let page_setups = OdfPageSetups::parse(&xml, &styles_xml);

    // Validations are declared once and named by the cells they apply to.
    let validations = odf_named_validations(&xml);

    for table in split_elements(&xml, "table:table") {
        let head = table.split('>').next().unwrap_or("");
        let Some(name) = xml_attr(head, "table:name") else { continue };
        let (max_rows, max_cols) = sizes.map_or((usize::MAX, usize::MAX), |s| s.get(name).copied().unwrap_or((0, 0)));
        let (max_rows, max_cols) = (max_rows.min(crate::sheet::SHEET_MAX_ROWS), max_cols.min(crate::sheet::SHEET_MAX_COLS));
        let body = table.split("</table:table>").next().unwrap_or("");
        let mut props = SheetXlsxProps { default_font: default_font.clone(), ..SheetXlsxProps::default() };
        props.protection = odf_sheet_protection(head, body);
        props.page_setup = page_setups.for_table(head);
        (props.print_header, props.print_footer) = page_setups.furniture_for_table(head);
        let mut col_cell_style: std::collections::HashMap<usize, &str> = std::collections::HashMap::new();

        // Columns: each element covers `number-columns-repeated` of them.
        let mut col = 0usize;
        for tag in split_elements(body, "table:table-column") {
            if col >= max_cols {
                break;
            }
            let tag = tag.split('>').next().unwrap_or("");
            let repeat = odf_repeat(tag, "table:number-columns-repeated");
            let within = col..(col + repeat).min(max_cols);
            if let Some(px) = xml_attr(tag, "table:style-name").and_then(|s| col_styles.get(s)) {
                for c in within.clone() {
                    props.col_widths.insert(c, *px);
                }
            }
            if let Some(s) = xml_attr(tag, "table:default-cell-style-name") {
                for c in within.clone() {
                    col_cell_style.insert(c, s);
                }
            }
            if odf_hidden(tag) {
                props.hidden_cols.extend(within);
            }
            record_odf_breaks(
                &mut props.col_breaks,
                xml_attr(tag, "table:style-name"),
                &col_break_styles,
                col,
                repeat,
                max_cols,
            );
            col += repeat;
        }

        // Rows, and the merges the cells inside them declare. A merge is
        // written on its anchor cell as a span, and the cells it covers
        // follow as `table:covered-table-cell` — which still advance the
        // column, so they are counted rather than skipped.
        let mut row = 0usize;
        for row_block in split_elements(body, "table:table-row") {
            if row >= max_rows {
                break;
            }
            let head = row_block.split('>').next().unwrap_or("");
            let repeat = odf_repeat(head, "table:number-rows-repeated");
            let rows_within = row..(row + repeat).min(max_rows);
            if let Some(px) = xml_attr(head, "table:style-name").and_then(|s| row_styles.get(s)) {
                for r in rows_within.clone() {
                    props.row_heights.insert(r, *px);
                }
            }
            // A long repeated run is the sheet's empty tail, nothing to fit.
            if repeat <= 1000 && xml_attr(head, "table:style-name").is_some_and(|s| optimal.contains(s)) {
                props.fit_rows.extend((row..row + repeat).filter(|&r| r < crate::sheet::SHEET_MAX_ROWS));
            }
            if odf_hidden(head) {
                props.hidden_rows.extend(rows_within.clone());
            }
            record_odf_breaks(
                &mut props.row_breaks,
                xml_attr(head, "table:style-name"),
                &row_break_styles,
                row,
                repeat,
                max_rows,
            );
            let cells = row_block.split("</table:table-row>").next().unwrap_or("");
            let mut c = 0usize;
            for cell in cells.split("<table:").skip(1) {
                let is_covered = cell.starts_with("covered-table-cell");
                if !cell.starts_with("table-cell") && !is_covered {
                    continue;
                }
                let tag = cell.split('>').next().unwrap_or("");
                let cspan = odf_repeat(tag, "table:number-columns-spanned");
                let rspan = odf_repeat(tag, "table:number-rows-spanned");
                if !is_covered && (cspan > 1 || rspan > 1) {
                    props.merges.push((row, c, rspan, cspan));
                }
                if let Some(source) = xml_attr(tag, "table:content-validation-name").and_then(|n| validations.get(n)) {
                    let (bottom, right) = (row + repeat - 1, c + odf_repeat(tag, "table:number-columns-repeated") - 1);
                    if bottom < crate::sheet::SHEET_MAX_ROWS && right < crate::sheet::SHEET_MAX_COLS {
                        props.validations.push(((row, c, bottom, right), source.clone()));
                    }
                }
                // A link in the cell's own text, not in its note.
                let own_text = cell.split("<office:annotation").next().unwrap_or("");
                if let Some(link) = own_text.split("<text:a ").nth(1) {
                    if row < crate::sheet::SHEET_MAX_ROWS && c < crate::sheet::SHEET_MAX_COLS {
                        let href = xml_attr(link.split('>').next().unwrap_or(""), "xlink:href").map(unescape).unwrap_or_default();
                        props.links.push((row, c, href));
                    }
                }
                if let Some(note) = odf_annotation(cell) {
                    if row < crate::sheet::SHEET_MAX_ROWS && c < crate::sheet::SHEET_MAX_COLS {
                        props.notes.push((row, c, note));
                    }
                }
                let crepeat = odf_repeat(tag, "table:number-columns-repeated");
                // The cell's own style, else its column's default. Only
                // cells that hold a value or stand alone are styled: a
                // repeated run of empty cells is how ODF says "the rest of
                // the row/sheet", and styling each would allocate for
                // cells nobody has.
                // A short run (a few columns on a few rows) is a styled
                // block such as a border under a header, not "the rest of
                // the sheet", so it is styled too; the bound keeps the
                // allocation small.
                let has_value = tag.contains("office:value-type=");
                let short_run = crepeat * repeat <= MAX_STYLED_EMPTY_RUN;
                if has_value || short_run {
                    for column in c..(c + crepeat).min(max_cols) {
                        let style_name = xml_attr(tag, "table:style-name").or_else(|| col_cell_style.get(&column).copied());
                        let Some(x) = style_name.and_then(|n| cell_styles.get(n)) else { continue };
                        if *x == super::XfStyle::default() {
                            continue;
                        }
                        // With no sizes given the bound is the grid, which
                        // is 17 thousand million cells: a sheet opens with
                        // at most MAX_SHEET_CELLS, so no more are styled.
                        let room = crate::sheet::MAX_SHEET_CELLS.saturating_sub(props.cell_styles.len());
                        for r in rows_within.clone().take(room) {
                            props.cell_styles.push((r, column, x.clone()));
                        }
                    }
                }
                c += crepeat;
            }
            row += repeat;
        }

        (props.show_headings, props.show_gridlines) = view_flags(name);
        out.insert(name.to_string(), props);
    }
    out
}

/// Largest run of empty cells (columns x rows) that still gets its style.
const MAX_STYLED_EMPTY_RUN: usize = 16;

#[cfg(test)]
mod odf_view_flag_tests {
    use super::*;

    const SETTINGS: &str = r#"<office:document-settings><office:settings>
        <config:config-item-set config:name="ooo:view-settings">
          <config:config-item-map-indexed config:name="Views"><config:config-item-map-entry>
            <config:config-item-map-named config:name="Tables">
              <config:config-item-map-entry config:name="Contents">
                <config:config-item config:name="ShowGrid" config:type="boolean">false</config:config-item>
              </config:config-item-map-entry>
              <config:config-item-map-entry config:name="Data &amp; notes">
                <config:config-item config:name="CursorPositionX" config:type="int">0</config:config-item>
              </config:config-item-map-entry>
            </config:config-item-map-named>
            <config:config-item config:name="HasColumnRowHeaders" config:type="boolean">false</config:config-item>
            <config:config-item config:name="ShowGrid" config:type="boolean">true</config:config-item>
          </config:config-item-map-entry></config:config-item-map-indexed>
        </config:config-item-set>
        <config:config-item-set config:name="ooo:configuration-settings">
          <config:config-item config:name="HasColumnRowHeaders" config:type="boolean">true</config:config-item>
        </config:config-item-set>
      </office:settings></office:document-settings>"#;

    #[test]
    fn a_tables_own_flag_wins_over_the_views() {
        let flags = odf_view_flags(SETTINGS.to_string());
        assert_eq!(flags("Contents"), (Some(false), Some(false)));
        // The table's name as the attribute spells it; the view's flags apply.
        assert_eq!(flags("Data &amp; notes"), (Some(false), Some(true)));
        assert_eq!(flags("Absent"), (Some(false), Some(true)));
    }

    #[test]
    fn no_settings_say_nothing() {
        assert_eq!(odf_view_flags(String::new())("S"), (None, None));
    }
}

#[cfg(test)]
mod odf_tests {
    use super::*;

    #[test]
    fn xlsx_row_heights_are_calcs_whole_pixels() {
        // Measured from LibreOffice 24.2's PDF of sheets with these heights.
        for (points, px) in [(15.0, 20.0), (14.5, 19.0), (20.0, 26.0), (23.5, 31.0), (36.0, 48.0)] {
            assert_eq!(height_points_to_pixels(points), px, "{points} pt");
        }
        assert!(!height_points_to_pixels(1e308).is_finite(), "an absurd height is refused by the caller");
    }

    #[test]
    fn lengths_convert_from_every_unit_odf_uses() {
        // 96dpi: an inch is 96px, and the others are that inch restated.
        assert_eq!(odf_length_to_pixels("1in"), Some(96.0));
        assert_eq!(odf_length_to_pixels("2.54cm"), Some(96.0));
        assert_eq!(odf_length_to_pixels("25.4mm"), Some(96.0));
        assert_eq!(odf_length_to_pixels("72pt"), Some(96.0));
        assert_eq!(odf_length_to_pixels("96px"), Some(96.0));
        // Calc writes this for a 40px row; the reader must land back on it.
        assert_eq!(odf_length_to_pixels("0.4165in"), Some(39.98));
        assert_eq!(odf_length_to_pixels("garbage"), None);
        assert_eq!(odf_length_to_pixels("12"), None, "a bare number has no unit");
    }

    /// Lookups are family-scoped, which is what the loader relies on.
    ///
    /// This does not prove the family *check* is load-bearing — it is not,
    /// and a mutation removing it stays green, because only a column style
    /// carries `style:column-width` in the first place. Asserted as the
    /// behaviour the caller depends on, not as coverage of that guard.
    #[test]
    fn column_and_row_lengths_do_not_mix() {
        let xml = "<office:automatic-styles>\
            <style:style style:name=\"co1\" style:family=\"table-column\">\
            <style:table-column-properties style:column-width=\"2in\"/></style:style>\
            <style:style style:name=\"ro1\" style:family=\"table-row\">\
            <style:table-row-properties style:row-height=\"1in\"/></style:style>\
            </office:automatic-styles>";
        let cols = odf_styles_by_family(xml, "table-column", "style:column-width");
        let rows = odf_styles_by_family(xml, "table-row", "style:row-height");
        assert_eq!(cols.get("co1"), Some(&192.0));
        assert_eq!(rows.get("ro1"), Some(&96.0));
        assert_eq!(cols.get("ro1"), None);
        assert_eq!(rows.get("co1"), None);
    }

    /// A style with no length of its own must not take the next one's.
    ///
    /// The opening tags here are newline-separated, which is how a
    /// pretty-printing producer writes them — and the case the body trim
    /// exists for. With the tags space-separated the outer split bounds
    /// each block on its own and the trim cannot be seen to matter, which
    /// is how a first version of this test passed against its removal.
    #[test]
    fn a_style_does_not_borrow_the_next_styles_length() {
        let xml = "<office:automatic-styles>\n\
            <style:style\n style:name=\"co1\" style:family=\"table-column\">\n\
            <style:table-column-properties fo:break-before=\"auto\"/></style:style>\n\
            <style:style\n style:name=\"co2\" style:family=\"table-column\">\n\
            <style:table-column-properties style:column-width=\"3in\"/></style:style>\n\
            </office:automatic-styles>";
        let cols = odf_styles_by_family(xml, "table-column", "style:column-width");
        assert_eq!(
            cols.get("co1"),
            None,
            "co1 has no width of its own and must not inherit co2's"
        );
    }

    /// A pretty-printed file yields its layout at all.
    ///
    /// Not a refinement: `split("<style:style ")` matched no delimiter in
    /// a file whose tags are newline-formatted, so every width, height and
    /// merge read as absent and the sheet opened with defaults. Silent,
    /// because Calc writes compact XML and every fixture came from Calc.
    #[test]
    fn a_pretty_printed_ods_is_read_rather_than_silently_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pretty.ods");
        write_ods_fixture(
            &path,
            "<office:automatic-styles>\n\
             <style:style\n  style:name=\"co1\"\n  style:family=\"table-column\">\n\
             <style:table-column-properties\n  style:column-width=\"1.5in\"/>\n\
             </style:style>\n</office:automatic-styles>\n\
             <office:body>\n<office:spreadsheet>\n\
             <table:table\n  table:name=\"S\">\n\
             <table:table-column\n  table:style-name=\"co1\"/>\n\
             <table:table-row>\n<table:table-cell><text:p>x</text:p></table:table-cell>\n\
             </table:table-row>\n</table:table>\n\
             </office:spreadsheet>\n</office:body>",
        );
        let props = read_sheet_props_from_ods(path.to_str().unwrap());
        let s = props.get("S").expect("the sheet was not found at all");
        assert_eq!(s.col_widths.get(&0), Some(&144.0), "1.5in is 144px");
    }

    /// A row style Calc marks optimal holds Calc's last fit, not a height
    /// the author set: the row is fitted again, as Calc fits it on open.
    /// One marked not optimal keeps its height.
    #[test]
    fn an_optimal_rows_stored_height_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("o.ods");
        write_ods_fixture(
            &path,
            "<office:automatic-styles>\
             <style:style style:name=\"ro1\" style:family=\"table-row\">\
             <style:table-row-properties style:row-height=\"0.5in\" style:use-optimal-row-height=\"true\"/></style:style>\
             <style:style style:name=\"ro2\" style:family=\"table-row\">\
             <style:table-row-properties style:row-height=\"0.5in\" style:use-optimal-row-height=\"false\"/></style:style>\
             </office:automatic-styles>\
             <office:body><office:spreadsheet>\
             <table:table table:name=\"S\">\
             <table:table-column/>\
             <table:table-row table:style-name=\"ro1\"><table:table-cell office:value-type=\"string\"><text:p>fitted</text:p></table:table-cell></table:table-row>\
             <table:table-row table:style-name=\"ro2\"><table:table-cell office:value-type=\"string\"><text:p>set</text:p></table:table-cell></table:table-row>\
             </table:table></office:spreadsheet></office:body>",
        );
        let props = read_sheet_props_from_ods(path.to_str().unwrap());
        let s = props.get("S").expect("sheet S");
        assert!(s.fit_rows.contains(&0) && !s.fit_rows.contains(&1), "Calc's fit is fitted again: {:?}", s.fit_rows);
        assert_eq!(s.row_heights.get(&0), Some(&48.0), "kept until the row is fitted");
        assert_eq!(s.row_heights.get(&1), Some(&48.0), "the author's height stays");
    }

    /// ODF says "these forty columns are all like this" with a repeat
    /// count, so a reader that treats each element as one column puts
    /// every later width on the wrong index.
    #[test]
    fn repeated_columns_and_rows_land_on_every_index_they_cover() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.ods");
        write_ods_fixture(
            &path,
            "<office:automatic-styles>\
             <style:style style:name=\"co1\" style:family=\"table-column\">\
             <style:table-column-properties style:column-width=\"1in\"/></style:style>\
             <style:style style:name=\"co2\" style:family=\"table-column\">\
             <style:table-column-properties style:column-width=\"2in\"/></style:style>\
             <style:style style:name=\"ro1\" style:family=\"table-row\">\
             <style:table-row-properties style:row-height=\"0.5in\"/></style:style>\
             </office:automatic-styles>\
             <office:body><office:spreadsheet>\
             <table:table table:name=\"S\">\
             <table:table-column table:style-name=\"co1\" table:number-columns-repeated=\"3\"/>\
             <table:table-column table:style-name=\"co2\"/>\
             <table:table-row table:style-name=\"ro1\" table:number-rows-repeated=\"2\">\
             <table:table-cell office:value-type=\"string\"><text:p>x</text:p></table:table-cell>\
             </table:table-row>\
             </table:table></office:spreadsheet></office:body>",
        );
        let props = read_sheet_props_from_ods(path.to_str().unwrap());
        let s = props.get("S").expect("sheet S");
        for c in 0..3 {
            assert_eq!(s.col_widths.get(&c), Some(&96.0), "column {c}");
        }
        assert_eq!(s.col_widths.get(&3), Some(&192.0), "the fourth column");
        assert_eq!(s.row_heights.get(&0), Some(&48.0));
        assert_eq!(s.row_heights.get(&1), Some(&48.0), "the repeated row");
    }

    /// A note is the cell's `office:annotation`, paragraphs joined by
    /// newlines, without the author and date Calc writes beside it; it
    /// lands on the cell that holds it, after repeated cells.
    #[test]
    fn an_annotation_is_its_cells_note() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.ods");
        write_ods_fixture(
            &path,
            "<office:body><office:spreadsheet>\
             <table:table table:name=\"S\">\
             <table:table-row><table:table-cell table:number-columns-repeated=\"2\"/>\
             <table:table-cell office:value-type=\"float\" office:value=\"4\">\
             <office:annotation><dc:creator>Ann</dc:creator><dc:date>2026-09-25T10:00:00</dc:date>\
             <text:p>Check this</text:p><text:p>with <text:span>Bob</text:span> &amp; co</text:p></office:annotation>\
             <text:p>4</text:p></table:table-cell></table:table-row>\
             </table:table></office:spreadsheet></office:body>",
        );
        let props = read_sheet_props_from_ods(path.to_str().unwrap());
        assert_eq!(props["S"].notes, vec![(0, 2, "Check this\nwith Bob & co".to_string())]);
    }

    /// A cell whose text is a link (`text:a`) is a hyperlinked cell; a link
    /// inside its note is not.
    #[test]
    fn an_ods_link_marks_its_cell() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("l.ods");
        write_ods_fixture(
            &path,
            "<office:body><office:spreadsheet>\
             <table:table table:name=\"S\">\
             <table:table-row><table:table-cell/>\
             <table:table-cell office:value-type=\"string\"><text:p><text:a xlink:href=\"https://example.org/a?b=1&amp;c=2\">Find out more</text:a></text:p></table:table-cell>\
             <table:table-cell office:value-type=\"string\"><office:annotation><text:p><text:a xlink:href=\"https://x\">x</text:a></text:p></office:annotation><text:p>plain</text:p></table:table-cell>\
             </table:table-row></table:table></office:spreadsheet></office:body>",
        );
        let props = read_sheet_props_from_ods(path.to_str().unwrap());
        assert_eq!(props["S"].links, vec![(0, 1, "https://example.org/a?b=1&c=2".to_string())]);
    }

    #[test]
    fn xlsx_hyperlinks_mark_their_cells_with_the_target() {
        let sheet = r#"<worksheet><sheetData/><hyperlinks><hyperlink ref="B21" r:id="rId1" display="x"/><hyperlink ref="C2:C3" location="'Data'!A1"/><hyperlink ref="A:A" r:id="rId1"/></hyperlinks></worksheet>"#;
        let rels = parse_rels(r#"<Relationships><Relationship Id="rId1" Type="…/hyperlink" Target="https://www.gov.uk/x" TargetMode="External"/></Relationships>"#);
        assert_eq!(
            parse_xlsx_hyperlinks(sheet, &rels),
            vec![
                (20, 1, "https://www.gov.uk/x".to_string()),
                (1, 2, "'Data'!A1".to_string()),
                (2, 2, "'Data'!A1".to_string()),
            ],
            "a link over a whole column is not taken cell by cell"
        );
    }

    #[test]
    fn xlsx_comments_are_notes_by_cell() {
        let xml = r#"<comments><authors><author>A</author></authors><commentList>
            <comment ref="B3" authorId="0"><text><r><rPr><b/></rPr><t>Ann:</t></r><r><t xml:space="preserve">
Due &lt;Friday&gt;</t></r></text></comment>
            <comment ref="A1" authorId="0"><text><t>plain</t></text></comment></commentList></comments>"#;
        assert_eq!(
            parse_xlsx_comments(xml),
            vec![(2, 1, "Ann:\nDue <Friday>".to_string()), (0, 0, "plain".to_string())]
        );
    }

    /// A cell takes its own style, else its column's default cell style;
    /// repeated runs of empty cells are left alone.
    #[test]
    fn cell_styles_land_on_their_cells() {
        use crate::sheet::BorderStyle;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("styles.ods");
        write_ods_fixture(
            &path,
            "<office:automatic-styles>\
             <style:style style:name=\"ce1\" style:family=\"table-cell\">\
             <style:text-properties fo:font-weight=\"bold\"/></style:style>\
             <style:style style:name=\"ce2\" style:family=\"table-cell\">\
             <style:table-cell-properties fo:background-color=\"#c6efce\" fo:border=\"0.74pt solid #000000\"/></style:style>\
             </office:automatic-styles>\
             <office:body><office:spreadsheet><table:table table:name=\"S\">\
             <table:table-column table:default-cell-style-name=\"ce2\" table:number-columns-repeated=\"2\"/>\
             <table:table-column/>\
             <table:table-row>\
             <table:table-cell table:style-name=\"ce1\" office:value-type=\"string\"><text:p>b</text:p></table:table-cell>\
             <table:table-cell office:value-type=\"float\" office:value=\"2\"><text:p>2</text:p></table:table-cell>\
             <table:table-cell table:style-name=\"ce2\" table:number-columns-repeated=\"1000\"/>\
             </table:table-row>\
             </table:table></office:spreadsheet></office:body>",
        );
        let props = read_sheet_props_from_ods(path.to_str().unwrap());
        let styles = &props["S"].cell_styles;
        let at = |r: usize, c: usize| styles.iter().find(|(sr, sc, _)| (*sr, *sc) == (r, c)).map(|(_, _, x)| x);
        assert!(at(0, 0).unwrap().style.bold, "the cell's own style");
        assert!(at(0, 0).unwrap().border.is_none(), "its own style wins over the column's");
        let b = at(0, 1).expect("the column default");
        assert_eq!(b.style.fill, Some(crate::style::Rgb(0xC6, 0xEF, 0xCE)));
        assert_eq!(b.border.top, BorderStyle::Solid);
        assert_eq!(styles.len(), 2, "the repeated empty run is not expanded: {styles:?}");
    }

    /// A short run of empty styled cells (a border under a header) keeps
    /// its style; only long runs are skipped.
    #[test]
    fn short_styled_empty_runs_keep_their_border() {
        use crate::sheet::BorderStyle;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.ods");
        write_ods_fixture(
            &path,
            "<office:automatic-styles>\
             <style:style style:name=\"ce14\" style:family=\"table-cell\">\
             <style:table-cell-properties fo:border-top=\"0.74pt solid #000000\"/></style:style>\
             </office:automatic-styles>\
             <office:body><office:spreadsheet><table:table table:name=\"S\">\
             <table:table-row>\
             <table:table-cell table:style-name=\"ce14\" table:number-columns-repeated=\"2\"/>\
             </table:table-row>\
             </table:table></office:spreadsheet></office:body>",
        );
        let props = read_sheet_props_from_ods(path.to_str().unwrap());
        let styles = &props["S"].cell_styles;
        assert_eq!(styles.len(), 2, "{styles:?}");
        assert_eq!(styles[1].2.border.top, BorderStyle::Solid);
    }

    /// A merge is written as a span on its anchor and `covered-table-cell`
    /// for the rest. The covered ones still advance the column, so a
    /// reader that skips them puts later merges at the wrong column.
    #[test]
    fn a_merge_is_anchored_where_the_span_is_declared() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.ods");
        write_ods_fixture(
            &path,
            "<office:body><office:spreadsheet><table:table table:name=\"S\">\
             <table:table-row>\
             <table:table-cell/>\
             <table:table-cell table:number-columns-spanned=\"2\" \
             table:number-rows-spanned=\"3\"><text:p>a</text:p></table:table-cell>\
             <table:covered-table-cell/>\
             <table:table-cell table:number-columns-spanned=\"2\"><text:p>b</text:p></table:table-cell>\
             </table:table-row>\
             </table:table></office:spreadsheet></office:body>",
        );
        let props = read_sheet_props_from_ods(path.to_str().unwrap());
        let s = props.get("S").expect("sheet S");
        assert_eq!(
            s.merges,
            vec![(0, 1, 3, 2), (0, 3, 1, 2)],
            "the second merge is at column 3 only if the covered cell was counted"
        );
    }

    /// ODF ends a sheet with a repeat count in the millions; taking it
    /// literally would allocate for a grid nobody has.
    #[test]
    fn an_enormous_repeat_count_is_capped() {
        assert_eq!(
            odf_repeat("table:number-columns-repeated=\"16384000\"", "table:number-columns-repeated"),
            ODF_MAX_REPEAT
        );
        assert_eq!(odf_repeat("<x/>", "table:number-columns-repeated"), 1);
    }

    /// A content.xml body and a styles.xml body, as Calc splits them.
    fn write_ods_with_styles(path: &std::path::Path, body: &str, styles: &str) {
        use std::io::Write;
        let ns = "xmlns:office=\"o\" xmlns:table=\"t\" xmlns:style=\"s\" xmlns:text=\"x\" xmlns:fo=\"f\" xmlns:loext=\"l\"";
        let content = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><office:document-content {ns}>{body}</office:document-content>");
        let styles = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><office:document-styles {ns}>{styles}</office:document-styles>");
        let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, xml) in [("content.xml", content), ("styles.xml", styles)] {
            w.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(xml.as_bytes()).unwrap();
        }
        w.finish().unwrap();
    }

    /// Calc's styles.xml for two master pages: "Default" (A4 portrait,
    /// 2 cm margins, 100%) and "PM2" with the page layout properties given.
    fn styles_with_pm2(pm2_props: &str) -> String {
        format!(
            "<office:automatic-styles>\
             <style:page-layout style:name=\"Mpm1\"><style:page-layout-properties fo:page-width=\"21.001cm\" \
             fo:page-height=\"29.7cm\" style:print-orientation=\"portrait\" fo:margin-top=\"2cm\" \
             fo:margin-bottom=\"2cm\" fo:margin-left=\"2cm\" fo:margin-right=\"2cm\" style:scale-to=\"100%\"/>\
             <style:header-style/></style:page-layout>\
             <style:page-layout style:name=\"Mpm2\"><style:page-layout-properties {pm2_props}/></style:page-layout>\
             </office:automatic-styles><office:master-styles>\
             <style:master-page style:name=\"Default\" style:page-layout-name=\"Mpm1\"/>\
             <style:master-page style:name=\"PM2\" style:page-layout-name=\"Mpm2\"/>\
             </office:master-styles>"
        )
    }

    /// A master page's header and footer reach each table that prints with
    /// it as Excel `&` codes: Calc's own Default ("Sheet1" header, "Page 1"
    /// footer) and a PM2 with regions, fields, a hidden header and a
    /// literal ampersand (#2901).
    #[test]
    fn ods_headers_and_footers_read_as_excel_codes() {
        let styles = "<office:automatic-styles>\
             <style:page-layout style:name=\"Mpm1\"><style:page-layout-properties fo:page-width=\"21.001cm\" fo:page-height=\"29.7cm\"/></style:page-layout>\
             </office:automatic-styles><office:master-styles>\
             <style:master-page style:name=\"Default\" style:page-layout-name=\"Mpm1\">\
             <style:header><text:p><text:sheet-name>???</text:sheet-name></text:p></style:header>\
             <style:header-left style:display=\"false\"/>\
             <style:footer><text:p>Page <text:page-number>1</text:page-number></text:p></style:footer>\
             <style:footer-left style:display=\"false\"/></style:master-page>\
             <style:master-page style:name=\"PM2\" style:page-layout-name=\"Mpm1\">\
             <style:header style:display=\"false\"><text:p>hidden</text:p></style:header>\
             <style:footer><style:region-left><text:p><text:date style:data-style-name=\"N2\" text:date-value=\"2026-12-11\">11/12/26</text:date></text:p></style:region-left>\
             <style:region-center><text:p>Q&amp;A<text:s text:c=\"2\"/><text:file-name text:display=\"full\">a.ods</text:file-name></text:p><text:p>line two</text:p></style:region-center>\
             <style:region-right><text:p>Page <text:page-number>1</text:page-number> of <text:page-count>9</text:page-count></text:p></style:region-right></style:footer>\
             </style:master-page></office:master-styles>";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("furniture.ods");
        write_ods_with_styles(&path, TWO_TABLES, styles);
        let props = read_sheet_props_from_ods(path.to_str().unwrap());
        let plain = &props["Plain"];
        assert_eq!((plain.print_header.as_str(), plain.print_footer.as_str()), ("&C&A", "&CPage &P"));
        let scaled = &props["Scaled"];
        assert_eq!(scaled.print_header, "", "a header with display=false prints nothing");
        assert_eq!(scaled.print_footer, "&L&D&CQ&&A  &Z&F\nline two&RPage &P of &N");
    }

    /// Two tables, "Scaled" printed through master page PM2 and "Plain"
    /// with no table style (Calc's Default page).
    const TWO_TABLES: &str = "<office:automatic-styles>\
        <style:style style:name=\"ta2\" style:family=\"table\" style:master-page-name=\"PM2\">\
        <style:table-properties table:display=\"true\"/></style:style></office:automatic-styles>\
        <office:body><office:spreadsheet>\
        <table:table table:name=\"Scaled\" table:style-name=\"ta2\"><table:table-row><table:table-cell/></table:table-row></table:table>\
        <table:table table:name=\"Plain\"><table:table-row><table:table-cell/></table:table-row></table:table>\
        </office:spreadsheet></office:body>";

    fn ods_setups(pm2_props: &str) -> (PageSetup, PageSetup) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("print.ods");
        write_ods_with_styles(&path, TWO_TABLES, &styles_with_pm2(pm2_props));
        let mut props = read_sheet_props_from_ods(path.to_str().unwrap());
        let mut take = |name: &str| props.remove(name).and_then(|p| p.page_setup).expect(name);
        (take("Scaled"), take("Plain"))
    }

    use suite_common_core::print::{Orientation, PageSetup, PageSize};

    /// A sheet Calc prints at 46% on landscape A4 reads that way, through
    /// its table style's master page; the sheet beside it on the Default
    /// page keeps 100%.
    #[test]
    fn an_ods_sheets_print_scale_and_page_are_read_from_its_master_page() {
        let (scaled, plain) = ods_setups(
            "fo:page-width=\"29.7cm\" fo:page-height=\"21.001cm\" style:print-orientation=\"landscape\" \
             fo:margin-top=\"1cm\" fo:margin-bottom=\"1.5cm\" fo:margin-left=\"10mm\" fo:margin-right=\"0.5in\" \
             style:scale-to=\"46%\"",
        );
        assert_eq!(scaled.size, PageSize::A4);
        assert_eq!(scaled.orientation, Orientation::Landscape);
        assert!((scaled.scale - 0.46).abs() < 1e-9, "{}", scaled.scale);
        assert_eq!(scaled.fit_to_pages, None);
        assert!((scaled.margin_top_mm - 10.0).abs() < 0.01);
        assert!((scaled.margin_bottom_mm - 15.0).abs() < 0.01);
        assert!((scaled.margin_left_mm - 10.0).abs() < 0.01);
        assert!((scaled.margin_right_mm - 12.7).abs() < 0.01);
        assert_eq!(plain.orientation, Orientation::Portrait);
        assert!((plain.scale - 1.0).abs() < 1e-9);
        assert!((plain.margin_left_mm - 20.0).abs() < 0.01);
    }

    /// Calc's fit to width (#1349's contact list): one page wide, no limit
    /// down, the Y count simply absent.
    #[test]
    fn an_ods_fit_to_width_reads_as_one_page_wide_unlimited_tall() {
        let (scaled, _) = ods_setups("fo:page-width=\"29.7cm\" fo:page-height=\"21cm\" style:scale-to-X=\"1\"");
        assert_eq!(scaled.fit_to_pages, Some((1, 0)));
        assert_eq!(scaled.orientation, Orientation::Landscape, "wider than tall with no orientation");
        let (both, _) = ods_setups("loext:scale-to-X=\"2\" loext:scale-to-Y=\"3\"");
        assert_eq!(both.fit_to_pages, Some((2, 3)));
        let (one, _) = ods_setups("style:scale-to-pages=\"1\"");
        assert_eq!(one.fit_to_pages, Some((1, 1)));
    }

    #[test]
    fn an_ods_scale_outside_ten_to_four_hundred_percent_prints_at_100() {
        let (scaled, _) = ods_setups("style:scale-to=\"5%\"");
        assert!((scaled.scale - 1.0).abs() < 1e-9);
        let (custom, _) = ods_setups("fo:page-width=\"10cm\" fo:page-height=\"15cm\"");
        let PageSize::Custom { width_mm, height_mm } = custom.size else { panic!("{:?}", custom.size) };
        assert!((width_mm - 100.0).abs() < 0.01 && (height_mm - 150.0).abs() < 0.01, "{width_mm} × {height_mm}");
    }

    /// Calc hides a row or column by writing `table:visibility="collapse"`
    /// on it (or `filter` when a filter hid it). The reader skipped the
    /// attribute, so a statistics sheet's collapsed working rows and
    /// columns all showed (render-real `2020-deep-sea-stock`, red in every
    /// tier).
    #[test]
    fn an_ods_rows_and_columns_hidden_by_visibility_are_hidden() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.ods");
        write_ods_fixture(
            &path,
            "<office:body><office:spreadsheet>\
             <table:table table:name=\"S\">\
             <table:table-column/>\
             <table:table-column table:visibility=\"collapse\" table:number-columns-repeated=\"2\"/>\
             <table:table-column table:visibility=\"visible\"/>\
             <table:table-row><table:table-cell office:value-type=\"string\"><text:p>a</text:p></table:table-cell></table:table-row>\
             <table:table-row table:visibility=\"collapse\" table:number-rows-repeated=\"2\"><table:table-cell/></table:table-row>\
             <table:table-row table:visibility=\"filter\"><table:table-cell/></table:table-row>\
             <table:table-row><table:table-cell/></table:table-row>\
             <table:table-row table:visibility=\"collapse\" table:number-rows-repeated=\"2000000\"><table:table-cell/></table:table-row>\
             </table:table></office:spreadsheet></office:body>",
        );
        let props = read_sheet_props_from_ods(path.to_str().unwrap());
        let s = props.get("S").expect("sheet S");
        let mut cols: Vec<_> = s.hidden_cols.iter().copied().collect();
        cols.sort();
        assert_eq!(cols, [1, 2], "the collapsed pair, not the visible one after it");
        for r in [1, 2, 3] {
            assert!(s.hidden_rows.contains(&r), "row {r}");
        }
        assert!(!s.hidden_rows.contains(&0) && !s.hidden_rows.contains(&4));
        assert!(s.hidden_rows.contains(&5), "the collapsed rest of the sheet");
        assert!(s.hidden_rows.iter().all(|&r| r < crate::sheet::SHEET_MAX_ROWS), "clamped to the grid");
    }

    fn write_ods_fixture(path: &std::path::Path, body: &str) {
        use std::io::Write;
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <office:document-content xmlns:office=\"o\" xmlns:table=\"t\" \
             xmlns:style=\"s\" xmlns:text=\"x\" xmlns:fo=\"f\">{body}</office:document-content>"
        );
        let f = std::fs::File::create(path).unwrap();
        let mut w = zip::ZipWriter::new(f);
        w.start_file("content.xml", zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(xml.as_bytes()).unwrap();
        w.finish().unwrap();
    }

    /// An ODS that sets no default cell font opens in Calc's own, Liberation
    /// Sans 10, not the xlsx default (paginated-ods-header-margin); one that
    /// sets it keeps its own.
    #[test]
    fn an_ods_without_a_default_font_takes_calcs() {
        let dir = tempfile::tempdir().unwrap();
        let body = "<office:body><office:spreadsheet><table:table table:name=\"S\"><table:table-row>\
                    <table:table-cell><text:p>x</text:p></table:table-cell></table:table-row></table:table>\
                    </office:spreadsheet></office:body>";
        let bare = dir.path().join("bare.ods");
        write_ods_fixture(&bare, body);
        let props = read_sheet_props_from_ods(bare.to_str().unwrap());
        assert_eq!(props["S"].default_font, Some(("Liberation Sans".into(), 10.0)));
        let own = dir.path().join("own.ods");
        write_ods_with_styles(
            &own,
            body,
            "<office:styles><style:default-style style:family=\"table-cell\">\
             <style:text-properties style:font-name=\"DejaVu Sans\" fo:font-size=\"12pt\"/></style:default-style></office:styles>",
        );
        let props = read_sheet_props_from_ods(own.to_str().unwrap());
        assert_eq!(props["S"].default_font, Some(("DejaVu Sans".into(), 12.0)));
    }

    #[test]
    fn active_ods_header_and_footer_reserve_add_to_page_margins() {
        let styles = "<office:automatic-styles>\
             <style:page-layout style:name=\"Mpm1\">\
             <style:page-layout-properties fo:page-width=\"21.001cm\" fo:page-height=\"29.7cm\" fo:margin-top=\"0.3in\" fo:margin-bottom=\"0.3in\"/>\
             <style:header-style><style:header-footer-properties fo:min-height=\"0.45in\" fo:margin-bottom=\"0.1in\"/></style:header-style>\
             <style:footer-style><style:header-footer-properties fo:min-height=\"0.45in\" fo:margin-top=\"0in\"/></style:footer-style>\
             </style:page-layout></office:automatic-styles>\
             <office:master-styles>\
             <style:master-page style:name=\"Default\" style:page-layout-name=\"Mpm1\">\
             <style:header><text:p>H</text:p></style:header><style:footer><text:p>F</text:p></style:footer>\
             </style:master-page>\
             <style:master-page style:name=\"PM2\" style:page-layout-name=\"Mpm1\">\
             <style:header style:display=\"false\"/><style:footer style:display=\"false\"/>\
             </style:master-page></office:master-styles>";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hf_margin.ods");
        write_ods_with_styles(&path, TWO_TABLES, styles);
        let props = read_sheet_props_from_ods(path.to_str().unwrap());
        let plain = props["Plain"].page_setup.as_ref().unwrap();
        let scaled = props["Scaled"].page_setup.as_ref().unwrap();
        // The header's 0.45 in min-height covers its 0.1 in gap and a line.
        assert!((plain.margin_top_mm - 0.75 * 25.4).abs() < 0.05, "{}", plain.margin_top_mm);
        assert!((plain.margin_bottom_mm - 0.75 * 25.4).abs() < 0.05, "{}", plain.margin_bottom_mm);
        assert!((scaled.margin_top_mm - 0.3 * 25.4).abs() < 0.05, "{}", scaled.margin_top_mm);
        assert!((scaled.margin_bottom_mm - 0.3 * 25.4).abs() < 0.05, "{}", scaled.margin_bottom_mm);
    }

    #[test]
    fn ods_row_and_column_break_styles_populate_breaks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("breaks.ods");
        write_ods_fixture(
            &path,
            "<office:automatic-styles>\
             <style:style style:name=\"coBrk\" style:family=\"table-column\"><style:table-column-properties fo:break-before=\"page\"/></style:style>\
             <style:style style:name=\"roBrk\" style:family=\"table-row\"><style:table-row-properties fo:break-before=\"page\"/></style:style>\
             <style:style style:name=\"roAfter\" style:family=\"table-row\"><style:table-row-properties fo:break-after=\"page\"/></style:style>\
             </office:automatic-styles><office:body><office:spreadsheet>\
             <table:table table:name=\"S\">\
             <table:table-column/><table:table-column table:style-name=\"coBrk\"/>\
             <table:table-row><table:table-cell/></table:table-row>\
             <table:table-row table:style-name=\"roAfter\"><table:table-cell/></table:table-row>\
             <table:table-row><table:table-cell/></table:table-row>\
             <table:table-row table:style-name=\"roBrk\"><table:table-cell/></table:table-row>\
             </table:table></office:spreadsheet></office:body>",
        );
        let props = read_sheet_props_from_ods(path.to_str().unwrap());
        let s = &props["S"];
        assert_eq!(s.row_breaks, [2, 3].into_iter().collect());
        assert_eq!(s.col_breaks, [1].into_iter().collect());
    }
}

/// The sheet a workbook opens on: the one the file was left on, unless it
/// is hidden, else its first visible sheet, else the first. xlsx names it
/// with `workbookView activeTab` and hides sheets with `state="hidden"`
/// or `"veryHidden"`; ods with settings.xml's `ActiveTable` and a table
/// style's `table:display="false"`.
///
/// Every sheet used to open on the first, hidden or not: a return
/// template whose first seven sheets are hidden data opened on raw UUIDs
/// where Excel and Calc open on its Contents (render-real
/// `dpas-return-2025-to-2026-data-template`).
pub fn opening_sheet(path: &str) -> usize {
    sheet_visibility(path).map_or(0, |(active, hidden)| pick_opening(active, &hidden))
}

/// The first sheet a workbook prints: its first visible one, whichever
/// sheet it was left on. Calc's PDF export starts there, so the render
/// lab's dump shows this sheet to compare like with like; a user still
/// opens on [`opening_sheet`]. Dumping the opening sheet scored the
/// exceptional learning support form, left on its third sheet, against
/// the first sheet Calc printed (render-real, amber to red).
pub fn first_printed_sheet(path: &str) -> usize {
    sheet_visibility(path).map_or(0, |(_, hidden)| pick_opening(None, &hidden))
}

/// Whether each of the workbook's sheets is hidden, in sheet order. Empty
/// when the file says nothing about it (delimited text) or cannot be read.
pub fn hidden_sheets(path: &str) -> Vec<bool> {
    sheet_visibility(path).map_or_else(Vec::new, |(_, hidden)| hidden)
}

/// The sheet a workbook was left on and whether each sheet is hidden.
fn sheet_visibility(path: &str) -> Option<(Option<usize>, Vec<bool>)> {
    let f = std::fs::File::open(path).ok()?;
    let mut zip = zip::ZipArchive::new(f).ok()?;
    let mut budget = ZipBudget::default();
    budget.check_entry_count(zip.len()).ok()?;
    if let Ok(workbook) = zip.part_to_string("xl/workbook.xml", &mut budget) {
        Some(xlsx_opening(&workbook))
    } else if let Ok(content) = zip.part_to_string("content.xml", &mut budget) {
        let settings = zip.optional_part_to_string("settings.xml", &mut budget);
        Some(ods_opening(&content, &settings))
    } else {
        None
    }
}

/// The active sheet if it is visible, else the first visible one.
fn pick_opening(active: Option<usize>, hidden: &[bool]) -> usize {
    active
        .filter(|&i| hidden.get(i) == Some(&false))
        .or_else(|| hidden.iter().position(|h| !h))
        .unwrap_or(0)
}

/// xlsx: (activeTab, whether each sheet is hidden), in sheet order.
fn xlsx_opening(workbook: &str) -> (Option<usize>, Vec<bool>) {
    let active = workbook
        .split("<workbookView")
        .nth(1)
        .and_then(|tag| xml_attr(tag.split('>').next().unwrap_or(""), "activeTab"))
        .and_then(|v| v.parse().ok())
        .or(Some(0));
    let sheets = workbook.split("<sheets>").nth(1).and_then(|s| s.split("</sheets>").next()).unwrap_or("");
    let hidden = sheets
        .split("<sheet ")
        .skip(1)
        .map(|tag| matches!(xml_attr(tag.split('>').next().unwrap_or(""), "state"), Some("hidden") | Some("veryHidden")))
        .collect();
    (active, hidden)
}

/// ods: (ActiveTable's index, whether each table is hidden), in table order.
fn ods_opening(content: &str, settings: &str) -> (Option<usize>, Vec<bool>) {
    // Table styles that hide their table.
    let mut hiding = std::collections::HashSet::new();
    for chunk in content.split("<style:style ").skip(1) {
        let tag = chunk.split('>').next().unwrap_or("");
        if xml_attr(tag, "style:family") != Some("table") {
            continue;
        }
        let body = chunk.split("</style:style>").next().unwrap_or("");
        if body.contains("table:display=\"false\"") {
            hiding.extend(xml_attr(tag, "style:name").map(str::to_string));
        }
    }
    let mut names = Vec::new();
    let mut hidden = Vec::new();
    for chunk in content.split("<table:table ").skip(1) {
        let tag = chunk.split('>').next().unwrap_or("");
        names.push(xml_attr(tag, "table:name").unwrap_or("").to_string());
        hidden.push(xml_attr(tag, "table:style-name").is_some_and(|s| hiding.contains(s)));
    }
    let active = settings
        .split("config:name=\"ActiveTable\"")
        .nth(1)
        .and_then(|rest| rest.split('>').nth(1))
        .and_then(|rest| rest.split('<').next())
        .and_then(|name| names.iter().position(|n| n == name));
    (active, hidden)
}

#[cfg(test)]
mod opening_tests {
    use super::*;

    #[test]
    fn an_xlsx_opens_on_its_active_sheet_and_never_on_a_hidden_one() {
        let book = |view: &str, states: &[&str]| {
            let sheets: String = states.iter().enumerate().map(|(i, s)| format!("<sheet name=\"S{i}\" sheetId=\"{i}\" {s} r:id=\"rId{i}\"/>")).collect();
            format!("<workbook><bookViews><workbookView {view}/></bookViews><sheets>{sheets}</sheets></workbook>")
        };
        let pick = |xml: &str| { let (a, h) = xlsx_opening(xml); pick_opening(a, &h) };
        assert_eq!(pick(&book("activeTab=\"2\"", &["state=\"hidden\"", "", ""])), 2);
        assert_eq!(pick(&book("", &["state=\"hidden\"", "state=\"veryHidden\"", ""])), 2, "first visible when no active tab");
        assert_eq!(pick(&book("activeTab=\"0\"", &["state=\"hidden\"", "", ""])), 1, "a hidden active tab is passed over");
        assert_eq!(pick(&book("", &["", ""])), 0);
    }

    #[test]
    fn an_ods_opens_on_its_active_table_and_never_on_a_hidden_one() {
        let content = "<office:automatic-styles><style:style style:name=\"ta2\" style:family=\"table\"><style:table-properties table:display=\"false\"/></style:style>\
            <style:style style:name=\"ta1\" style:family=\"table\"><style:table-properties table:display=\"true\"/></style:style></office:automatic-styles>\
            <table:table table:name=\"Data\" table:style-name=\"ta2\"></table:table><table:table table:name=\"Front\" table:style-name=\"ta1\"></table:table>\
            <table:table table:name=\"Notes\" table:style-name=\"ta1\"></table:table>";
        let settings = |active: &str| format!("<config:config-item config:name=\"ActiveTable\" config:type=\"string\">{active}</config:config-item>");
        let pick = |s: &str| { let (a, h) = ods_opening(content, s); pick_opening(a, &h) };
        assert_eq!(pick(&settings("Notes")), 2);
        assert_eq!(pick(&settings("Data")), 1, "a hidden active table is passed over");
        assert_eq!(pick(""), 1, "no settings: the first visible table");
    }

    /// The render lab's dump compares against Calc's PDF, which starts at
    /// the first visible sheet, not the one the file was left on.
    #[test]
    fn a_workbook_prints_from_its_first_visible_sheet_wherever_it_was_left() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("left-on-third.xlsx");
        let mut w = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        w.start_file("xl/workbook.xml", zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(
            &mut w,
            br#"<workbook><bookViews><workbookView activeTab="2"/></bookViews><sheets><sheet name="Data" sheetId="1" state="hidden" r:id="rId1"/><sheet name="Rules" sheetId="2" r:id="rId2"/><sheet name="Costs" sheetId="3" r:id="rId3"/></sheets></workbook>"#,
        )
        .unwrap();
        w.finish().unwrap();
        let path = path.to_str().unwrap();
        assert_eq!(opening_sheet(path), 2, "a user opens where the file was left");
        assert_eq!(first_printed_sheet(path), 1, "printing starts at the first visible sheet");
    }
}
