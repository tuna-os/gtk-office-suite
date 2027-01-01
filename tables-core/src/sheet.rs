// sheet.rs — Spreadsheet data model and cell types (extracted from window.rs).

use crate::engine::TablesEngine;
use suite_common_core::format::NumberFormat;

pub const DEFAULT_ROWS: usize = 100;
pub const DEFAULT_COLS: usize = 26;

/// The spreadsheet grid's own limits, from the XLSX specification. Used to
/// bound what a file is allowed to claim: a worksheet declaring a hidden
/// column range up to 4,294,967,296 is not describing a spreadsheet, and a
/// reader that loops over it hangs instead of refusing (#442).
pub const SHEET_MAX_ROWS: usize = 1_048_576;
pub const SHEET_MAX_COLS: usize = 16_384;

/// The most cells one opened sheet may span, counted over its whole grid
/// (rows × columns, from A1, with the default floor). A [`SheetModel`] keeps
/// eight dense per-cell matrices, about 210 bytes a cell before any text,
/// so this is roughly 2 GB of model: a 380,000-row sheet at the default 26
/// columns. A file whose content or styling reaches further is refused with
/// a message instead of hanging or running out of memory while it opens
/// (#1983). A sparse model would let this go.
pub const MAX_SHEET_CELLS: usize = 10_000_000;
/// The most cells a whole opened workbook may span, its sheets together.
pub const MAX_WORKBOOK_CELLS: usize = 20_000_000;

/// Refuse a workbook whose sheets, at the sizes they would open at, span
/// more cells than [`MAX_SHEET_CELLS`] each or [`MAX_WORKBOOK_CELLS`]
/// together. Checked before anything is allocated for them.
pub fn check_cell_budget<'a>(sheets: impl IntoIterator<Item = (&'a str, usize, usize)>) -> Result<(), String> {
    let mut total = 0usize;
    for (name, rows, cols) in sheets {
        let cells = rows.saturating_mul(cols);
        if cells > MAX_SHEET_CELLS {
            return Err(format!(
                "Sheet \"{name}\" is too large to open: it reaches {rows} rows by {cols} columns \
                 ({cells} cells), and Tables opens sheets of up to {MAX_SHEET_CELLS} cells."
            ));
        }
        total = total.saturating_add(cells);
    }
    if total > MAX_WORKBOOK_CELLS {
        return Err(format!(
            "This workbook is too large to open: its sheets span {total} cells together, \
             and Tables opens workbooks of up to {MAX_WORKBOOK_CELLS} cells."
        ));
    }
    Ok(())
}
/// Grid metrics at 100% zoom, those of a default Excel/Calc sheet: 15 pt
/// rows (20 px at 96 DPI) and 8.43-character columns (64 px: Calibri 11's
/// 7 px maximum digit width, as io/props.rs assumes for xlsx widths). The
/// grid used to be 90x28, which drew every workbook 1.4x the size
/// LibreOffice prints it (render lab `scale`).
pub const ROW_HEIGHT: f64 = 20.0;
pub const COL_WIDTH: f64 = 64.0;
pub const ROW_HEADER_WIDTH: f64 = 40.0;
pub const COL_HEADER_HEIGHT: f64 = 20.0;
/// The default cell font, the one xlsx workbooks declare as font 0.
/// Fontconfig maps it to the metric-compatible Carlito where Calibri itself
/// isn't installed.
pub const DEFAULT_FONT_FAMILY: &str = "Calibri";
/// Points.
pub const DEFAULT_FONT_SIZE: f64 = 11.0;

/// Calc's standard row height, 0.178 in (12.8 pt): the least it fits an
/// optimal-height row with text to, however small the font. HMT's core
/// tables set 9 pt text in such rows and Calc prints them 12.8 pt apart,
/// where the line and pad came to about 16 px (#3232).
pub const CALC_STD_ROW_PX: f64 = 0.178 * 96.0;

/// How many rows of an ODS sheet, by position, LibreOffice's import refits
/// to optimal height whatever they store; from this index on a row keeps the
/// height the file stored, and only a row with none is still fitted.
/// LibreOffice 26.2 converting ods to fods refits indices 0..=200 of a sheet
/// of optimal-height rows with a stored height and keeps it from 201, and
/// refits all 400 of 400 such rows with no stored height (#2922).
/// real-hampshire-public-review-additional-postcodes shows the limit: 249
/// optimal rows stored at 15.76 pt (21 px), printed 50/50/50/50/44/5 by
/// Calc, where fitting every row gives 50/50/50/50/49. That split, and
/// tables/paginated-ods-optimal-height-long's, come out the same for a limit
/// of 200 or 201, so the row itself is measured from the converted file. The
/// render-parity run on CI's 24.2 checks the page split for that version.
pub const CALC_ODS_OPTIMAL_ROW_LIMIT: usize = 201;

/// The height Calc fits an optimal-height row of one line of `size_pt`
/// text to, in px. LibreOffice 26.2 converting the file headless gives
/// 1.18 x the size + 0.84 pt whatever the face (Liberation Sans, Inter,
/// Carlito, DejaVu Sans, IPAGothic and Loma alike, from 10.5 to 36 pt,
/// within 0.05 pt), never under the standard row.
pub fn calc_optimal_row_px(size_pt: f64) -> f64 {
    ((1.18 * size_pt + 0.84) * 96.0 / 72.0).max(CALC_STD_ROW_PX)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub enum SortDirection { Ascending, Descending }

/// One edge of a cell border. `Solid` is a thin (1 px) line; `Medium` and
/// `Thick` are Excel's 2 px and 3 px solid lines.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub enum BorderStyle { None, Solid, Dotted, Dashed, Double, Medium, Thick }

impl BorderStyle {
    /// Line width in pixels at 100% zoom, as Excel and Calc draw it.
    pub fn width_px(&self) -> f64 {
        match self {
            BorderStyle::None => 0.0,
            BorderStyle::Solid | BorderStyle::Dotted | BorderStyle::Dashed => 1.0,
            BorderStyle::Medium => 2.0,
            BorderStyle::Thick | BorderStyle::Double => 3.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub enum ValidationRule {
    /// Shared: a range of cells points at one list, not one copy each.
    List(std::sync::Arc<[String]>),
    WholeNumber { min: Option<i64>, max: Option<i64> },
    Decimal { min: Option<f64>, max: Option<f64> },
    TextLength { min: Option<usize>, max: Option<usize> },
    Regex(String),
}

impl ValidationRule {
    pub fn validate(&self, value: &str) -> bool {
        match self {
            ValidationRule::List(items) => items.is_empty() || items.iter().any(|i| i == value),
            ValidationRule::WholeNumber { min, max } => {
                value.parse::<i64>().ok().is_some_and(|v| {
                    min.is_none_or(|m| v >= m) && max.is_none_or(|m| v <= m)
                })
            }
            ValidationRule::Decimal { min, max } => {
                value.parse::<f64>().ok().is_some_and(|v| {
                    min.is_none_or(|m| v >= m) && max.is_none_or(|m| v <= m)
                })
            }
            ValidationRule::TextLength { min, max } => {
                let len = value.len();
                min.is_none_or(|m| len >= m) && max.is_none_or(|m| len <= m)
            }
            ValidationRule::Regex(pattern) => {
                regex::Regex::new(pattern).is_ok_and(|re| re.is_match(value))
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub struct CellBorder {
    pub top: BorderStyle, pub bottom: BorderStyle,
    pub left: BorderStyle, pub right: BorderStyle,
    pub color: (f64, f64, f64),
}

impl CellBorder {
    pub fn none() -> Self {
        Self { top: BorderStyle::None, bottom: BorderStyle::None,
               left: BorderStyle::None, right: BorderStyle::None, color: (0.0, 0.0, 0.0) }
    }
    pub fn all(style: BorderStyle, color: (f64, f64, f64)) -> Self {
        Self { top: style.clone(), bottom: style.clone(), left: style.clone(), right: style, color }
    }
    pub fn outline(style: BorderStyle, color: (f64, f64, f64)) -> Self {
        Self { top: style.clone(), bottom: style.clone(), left: style.clone(), right: style, color }
    }
}

impl Default for CellBorder {
    fn default() -> Self { Self::none() }
}

impl CellBorder {
    /// No edge drawn.
    pub fn is_none(&self) -> bool {
        [&self.top, &self.bottom, &self.left, &self.right].iter().all(|s| **s == BorderStyle::None)
    }
}

pub fn col_label(c: usize) -> String {
    let mut n = c; let mut s = String::new();
    loop { let d = (n % 26) as u8; s.insert(0, (b'A' + d) as char); n /= 26; if n == 0 { break; } n -= 1; }
    s
}

/// A cell ("B2") or a range ("A1:C3", either corner first), as the name box
/// takes them: 0-based `(top, left, bottom, right)`.
pub fn parse_cell_or_range(s: &str) -> Option<(usize, usize, usize, usize)> {
    let cell = |t: &str| parse_cell_ref(t.trim());
    if let Some((a, b)) = s.split_once(':') {
        let ((r0, c0), (r1, c1)) = (cell(a)?, cell(b)?);
        return Some((r0.min(r1), c0.min(c1), r0.max(r1), c0.max(c1)));
    }
    cell(s).map(|(r, c)| (r, c, r, c))
}

/// Parse a cell reference like "A1", "b3", "AA10" → (row, col), 0-based.
/// `None` past the sheet's last column (`XFD`) or last row, so text from
/// the name box or a file can't overflow or point outside the grid.
pub fn parse_cell_ref(s: &str) -> Option<(usize, usize)> {
    let s = s.trim();
    let letters: String = s.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    let digits = &s[letters.len()..];
    if letters.is_empty() || digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut col: usize = 0;
    for ch in letters.chars() {
        col = col
            .checked_mul(26)?
            .checked_add(ch.to_ascii_uppercase() as usize - 'A' as usize + 1)?;
        if col > SHEET_MAX_COLS {
            return None;
        }
    }
    let row: usize = digits.parse().ok()?;
    if row == 0 || row > SHEET_MAX_ROWS {
        return None;
    }
    Some((row - 1, col - 1))
}

/// Parse a defined-name formula like `"Sheet1!$D$3"` or
/// `"Sheet1!$A$1:$B$3"` — the exact shape `WorkbookController::define_name`
/// writes — back into a `(top, left, bottom, right)` selection rect,
/// 0-based inclusive. `None` for anything this app doesn't itself
/// generate (multi-sheet ranges, unparseable formulas).
pub fn parse_defined_name_range(formula: &str) -> Option<(usize, usize, usize, usize)> {
    let refs = formula.rsplit('!').next()?;
    let mut parts = refs.split(':');
    let (r0, c0) = parse_cell_ref(&parts.next()?.replace('$', ""))?;
    match parts.next() {
        Some(second) => {
            let (r1, c1) = parse_cell_ref(&second.replace('$', ""))?;
            Some((r0.min(r1), c0.min(c1), r0.max(r1), c0.max(c1)))
        }
        None => Some((r0, c0, r0, c0)),
    }
}

/// One cell/range reference found inside a formula, for reference
/// highlighting while editing (#113) — a colored outline drawn around
/// each referenced cell/range, the standard spreadsheet convention.
#[derive(Debug, Clone, PartialEq)]
pub struct FormulaRef {
    /// `None` means the same sheet the formula lives on. `Some(name)`
    /// for an explicit `Sheet2!A1`-style prefix — recognized so the
    /// parser doesn't misfire on it, but only same-sheet references are
    /// meaningful to highlight (the other sheet isn't visible).
    pub sheet_name: Option<String>,
    /// (top, left, bottom, right), 0-based inclusive.
    pub rect: (usize, usize, usize, usize),
    /// The raw matched text of a single-cell reference (e.g. "A1" or
    /// "Tax1"), `$` signs stripped — `None` for a range (a defined name
    /// can't be a range in this app). Lets callers with access to a
    /// defined-names list exclude a match that's actually a name that
    /// happens to look like a cell ref, which this pure parser can't do
    /// on its own.
    pub single_cell_text: Option<String>,
}

/// Find every cell/range reference in formula text (leading `=` optional
/// — works on either `"=A1+B2"` or `"A1+B2"`). A simple regex scan, not
/// a real tokenizer: guards against the two collisions that matter in
/// practice — a function call like `LOG10(` (an ident that happens to
/// look like a cell ref, followed immediately by `(`) is excluded, but
/// disambiguating a defined name that happens to look like a cell ref
/// (e.g. a name literally called `Tax1`) needs the caller's own
/// defined-names list, which this pure parser doesn't have access to.
pub fn parse_formula_references(formula: &str) -> Vec<FormulaRef> {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r"(?:('(?:[^']|'')+'|[A-Za-z_][A-Za-z0-9_.]*)!)?(\$?[A-Za-z]{1,3}\$?[0-9]+)(?::(\$?[A-Za-z]{1,3}\$?[0-9]+))?",
        )
        .unwrap()
    });

    let mut out = Vec::new();
    for cap in re.captures_iter(formula) {
        let whole = cap.get(0).unwrap();
        if formula[whole.end()..].starts_with('(') {
            continue; // a function call, e.g. LOG10(...), not a cell ref
        }
        let sheet_name = cap.get(1).map(|m| m.as_str().trim_matches('\'').replace("''", "'"));
        let first_text = cap.get(2).unwrap().as_str().replace('$', "");
        let Some((r0, c0)) = parse_cell_ref(&first_text) else {
            continue;
        };
        let (r1, c1, single_cell_text) = match cap.get(3) {
            Some(m) => match parse_cell_ref(&m.as_str().replace('$', "")) {
                Some(rc) => (rc.0, rc.1, None),
                None => continue,
            },
            None => (r0, c0, Some(first_text)),
        };
        out.push(FormulaRef {
            sheet_name,
            rect: (r0.min(r1), c0.min(c1), r0.max(r1), c0.max(c1)),
            single_cell_text,
        });
    }
    out
}

/// Summary statistics over the numeric cells of a selection: the quick
/// summary in the status bar (Numbers' and Sheets' "Sum · Average · …").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SelectionStats {
    /// Cells in the selection containing a parseable number.
    pub count: usize,
    pub sum: f64,
    pub avg: f64,
    pub min: f64,
    pub max: f64,
    /// Non-empty cells, numbers or not (Excel's "Count", Sheets' "Count A").
    pub values: usize,
}

/// One distinct value in a column, for the column menu's filter list.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnValue {
    /// The value as the cell shows it ("" for blank cells).
    pub text: String,
    /// How many rows hold it.
    pub rows: usize,
    /// Whether any of those rows is showing now (not filtered or hidden).
    pub shown: bool,
}

// ── Tracked fields and the geometry cache (#1282) ───────────────────────
//
// Where a row is on screen is the sum of the heights of the visible rows
// above it. Summing them for each lookup made a frame at the bottom of a
// tall sheet cost a pass over every row; prefix sums make it a lookup and a
// binary search. They have to be rebuilt whenever a height or a hidden set
// changes, and those fields are public and written in dozens of places, so
// rather than route every write through a setter each field is `Tracked`:
// any mutable access stamps it with a fresh version, and the cache is
// rebuilt when the versions it was built from are no longer the fields'.

static NEXT_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_version() -> u64 {
    NEXT_VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// A value whose every mutable access gives it a new version, unique
/// across all values, so a replaced value can never pass for the old one.
/// Reads go through `Deref` as if it were the value itself.
#[derive(Clone, Debug)]
pub struct Tracked<T> {
    value: T,
    version: u64,
}

impl<T> Tracked<T> {
    pub fn new(value: T) -> Self {
        Tracked { value, version: next_version() }
    }

    /// The version of the current value.
    pub fn version(&self) -> u64 {
        self.version
    }
}

impl<T: Default> Default for Tracked<T> {
    fn default() -> Self {
        Tracked::new(T::default())
    }
}

impl<T> From<T> for Tracked<T> {
    fn from(value: T) -> Self {
        Tracked::new(value)
    }
}

impl<T> std::ops::Deref for Tracked<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> std::ops::DerefMut for Tracked<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.version = next_version();
        &mut self.value
    }
}

impl<T: PartialEq> PartialEq for Tracked<T> {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

impl<'a, T> IntoIterator for &'a Tracked<T>
where
    &'a T: IntoIterator,
{
    type Item = <&'a T as IntoIterator>::Item;
    type IntoIter = <&'a T as IntoIterator>::IntoIter;
    fn into_iter(self) -> Self::IntoIter {
        (&self.value).into_iter()
    }
}

/// `prefix[i]` is the total size of the visible lines before line `i`
/// (hidden lines count as zero), for `i` in `0..=count`; `key` is what it
/// was built from.
#[derive(Clone, Debug, Default)]
struct Prefix {
    key: (usize, u64, u64, u64),
    prefix: std::rc::Rc<Vec<f64>>,
}

#[derive(Clone, Debug, Default)]
struct GeometryCache {
    rows: std::cell::RefCell<Option<Prefix>>,
    cols: std::cell::RefCell<Option<Prefix>>,
}

impl SheetModel {
    /// Prefix sums of the visible row heights: `row_prefix()[r]` is how far
    /// row `r` starts below the first row, at no scroll.
    pub fn row_prefix(&self) -> std::rc::Rc<Vec<f64>> {
        let key = (self.rows, self.row_heights.version(), self.hidden_rows.version(), self.hidden_rows_manual.version());
        let mut slot = self.geometry.rows.borrow_mut();
        if let Some(p) = slot.as_ref().filter(|p| p.key == key) {
            return p.prefix.clone();
        }
        let prefix = std::rc::Rc::new(prefix_sums(self.rows, |r| if self.is_row_hidden(r) { 0.0 } else { self.row_height(r) }));
        *slot = Some(Prefix { key, prefix: prefix.clone() });
        prefix
    }

    /// Column analog of [`Self::row_prefix`].
    pub fn col_prefix(&self) -> std::rc::Rc<Vec<f64>> {
        let key = (self.cols, self.col_widths.version(), self.hidden_cols.version(), 0);
        let mut slot = self.geometry.cols.borrow_mut();
        if let Some(p) = slot.as_ref().filter(|p| p.key == key) {
            return p.prefix.clone();
        }
        let prefix = std::rc::Rc::new(prefix_sums(self.cols, |c| if self.is_col_hidden(c) { 0.0 } else { self.col_width(c) }));
        *slot = Some(Prefix { key, prefix: prefix.clone() });
        prefix
    }
}

fn prefix_sums(count: usize, size: impl Fn(usize) -> f64) -> Vec<f64> {
    let mut out = Vec::with_capacity(count + 1);
    let mut at = 0.0;
    out.push(at);
    for i in 0..count {
        at += size(i);
        out.push(at);
    }
    out
}

/// The first line whose far edge is past `offset` (content space), or
/// `None` past the last: a binary search, since the prefix only grows.
fn line_at_offset(offset: f64, prefix: &[f64]) -> Option<usize> {
    let count = prefix.len().saturating_sub(1);
    let i = prefix[1..].partition_point(|&end| end <= offset);
    (i < count && offset >= 0.0).then_some(i)
}

// ── Screen geometry ─────────────────────────────────────────────────────
//
// Frozen panes: the first `frozen_rows` rows and `frozen_cols` columns stay
// put while the rest of the sheet scrolls under them. So a row's screen
// position depends on which side of the freeze it is on: frozen rows never
// move, and scrolled rows move by `scroll_y` and are hidden where they pass
// under the frozen band (`scrolled_top`). Every function here takes
// widget-local coordinates and the scroll offsets, and the renderer, the
// hit-testers and the render lab all go through them, so a cell is where
// it's drawn and drawn where it's clicked.

/// Width of the frozen columns (hidden ones count as zero).
pub fn frozen_width(sheet: &SheetModel) -> f64 {
    (0..sheet.frozen_cols.min(sheet.cols)).filter(|&c| !sheet.is_col_hidden(c)).map(|c| sheet.col_width(c)).sum()
}

/// Width of the row headings as drawn: none on a sheet that turns its
/// headings off (xlsx `showRowColHeaders="0"`, ods `HasColumnRowHeaders`).
pub fn row_header_width(sheet: &SheetModel) -> f64 {
    if sheet.show_headings { ROW_HEADER_WIDTH } else { 0.0 }
}

/// Height of the column headings as drawn; see [[row_header_width]].
pub fn col_header_height(sheet: &SheetModel) -> f64 {
    if sheet.show_headings { COL_HEADER_HEIGHT } else { 0.0 }
}

/// Height of the frozen rows (hidden ones count as zero).
pub fn frozen_height(sheet: &SheetModel) -> f64 {
    (0..sheet.frozen_rows.min(sheet.rows)).filter(|&r| !sheet.is_row_hidden(r)).map(|r| sheet.row_height(r)).sum()
}

/// Screen x where the scrolling columns start: the right edge of the
/// frozen ones. Scrolled columns left of it are under the frozen band.
pub fn scrolled_left(sheet: &SheetModel) -> f64 {
    row_header_width(sheet) + frozen_width(sheet)
}

/// Screen y where the scrolling rows start.
pub fn scrolled_top(sheet: &SheetModel) -> f64 {
    col_header_height(sheet) + frozen_height(sheet)
}

/// The scroll offsets that put `(row, col)` at the top-left of the
/// scrolling pane, right after the frozen rows and columns: how a file's
/// saved view (`<pane topLeftCell>`) is restored.
pub fn scroll_to_top_left(row: usize, col: usize, sheet: &SheetModel) -> (f64, f64) {
    let x = col_x(col, 0.0, sheet) - scrolled_left(sheet);
    let y = row_y(row, 0.0, sheet) - scrolled_top(sheet);
    (x.max(0.0), y.max(0.0))
}

/// Screen x-coordinate of the left edge of `col`, in widget-local
/// (scroll-adjusted) space — column analog of [[row_y]]: sums each
/// preceding visible column's own width, hidden columns collapsing to
/// zero. Frozen columns don't scroll. Shared by the renderer and
/// hit-testers.
pub fn col_x(col: usize, scroll_x: f64, sheet: &SheetModel) -> f64 {
    let x = row_header_width(sheet) + sheet.col_prefix()[col.min(sheet.cols)];
    if col >= sheet.frozen_cols { x - scroll_x } else { x }
}

/// The column under widget x, or `None` over the row header or past the
/// last column. Over the frozen band it is a frozen column even where a
/// scrolled one is underneath.
pub fn col_at(x: f64, scroll_x: f64, sheet: &SheetModel) -> Option<usize> {
    if x < row_header_width(sheet) {
        return None;
    }
    let off = x - row_header_width(sheet);
    if off < frozen_width(sheet) { col_at_content_offset(off, sheet) } else { col_at_content_offset(off + scroll_x, sheet) }
}

/// The row under widget y; see [[col_at]].
pub fn row_at(y: f64, scroll_y: f64, sheet: &SheetModel) -> Option<usize> {
    if y < col_header_height(sheet) {
        return None;
    }
    let off = y - col_header_height(sheet);
    if off < frozen_height(sheet) { row_at_content_offset(off, sheet) } else { row_at_content_offset(off + scroll_y, sheet) }
}

/// Whether column `c` shows at all: not hidden, and if it scrolls, not
/// entirely under the frozen band.
pub fn col_on_screen(c: usize, scroll_x: f64, sheet: &SheetModel) -> bool {
    !sheet.is_col_hidden(c) && (c < sheet.frozen_cols || col_x(c, scroll_x, sheet) + sheet.col_width(c) > scrolled_left(sheet))
}

/// Row analog of [[col_on_screen]].
pub fn row_on_screen(r: usize, scroll_y: f64, sheet: &SheetModel) -> bool {
    !sheet.is_row_hidden(r) && (r < sheet.frozen_rows || row_y(r, scroll_y, sheet) + sheet.row_height(r) > scrolled_top(sheet))
}

/// How far the scrolling pane can scroll: the content past the frozen
/// panes, less the part of the view it already fills. `view` is the grid
/// widget's `(width, height)`.
pub fn max_scroll(view: (f64, f64), sheet: &SheetModel) -> (f64, f64) {
    let content_w = col_x(sheet.cols, 0.0, sheet) - scrolled_left(sheet);
    let content_h = row_y(sheet.rows, 0.0, sheet) - scrolled_top(sheet);
    let pane_w = view.0 - scrolled_left(sheet);
    let pane_h = view.1 - scrolled_top(sheet);
    ((content_w - pane_w).max(0.0), (content_h - pane_h).max(0.0))
}

/// The scroll offsets that bring cell `(row, col)` fully into a view of
/// `view` = `(width, height)` px, changing each as little as possible:
/// a cell above or left of the scrolling pane scrolls to its edge, one
/// past the far side scrolls just far enough to show all of it, and one
/// already on screen (or frozen, which is always on screen) leaves the
/// scroll alone. Keyboard navigation and name-box jumps go through this,
/// so the active cell never walks off screen.
pub fn scroll_into_view(row: usize, col: usize, scroll: (f64, f64), view: (f64, f64), sheet: &SheetModel) -> (f64, f64) {
    let fit = |start: f64, size: f64, pane_start: f64, pane_end: f64, scroll: f64| {
        if start < pane_start {
            scroll - (pane_start - start)
        } else if start + size > pane_end && size <= pane_end - pane_start {
            scroll + (start + size - pane_end)
        } else if start + size > pane_end {
            // Bigger than the pane: show its start.
            scroll + (start - pane_start)
        } else {
            scroll
        }
    };
    let (mut sx, mut sy) = scroll;
    if col < sheet.cols && col >= sheet.frozen_cols && !sheet.is_col_hidden(col) {
        sx = fit(col_x(col, sx, sheet), sheet.col_width(col), scrolled_left(sheet), view.0, sx);
    }
    if row < sheet.rows && row >= sheet.frozen_rows && !sheet.is_row_hidden(row) {
        sy = fit(row_y(row, sy, sheet), sheet.row_height(row), scrolled_top(sheet), view.1, sy);
    }
    (sx.max(0.0), sy.max(0.0))
}

/// Where each of the first `n` columns is on screen, `(x, width)` in
/// widget coordinates: what the accessibility tree reports as each cell's
/// bounds, so a screen reader or magnifier follows the scroll and the
/// freeze, as the drawing does.
pub fn col_spans(n: usize, scroll_x: f64, sheet: &SheetModel) -> Vec<(f64, f64)> {
    spans_along(n.min(sheet.cols), sheet.frozen_cols, row_header_width(sheet), scroll_x,
        |c| if sheet.is_col_hidden(c) { 0.0 } else { sheet.col_width(c) })
}

/// [[col_x]] / [[row_y]] for each of the first `n`, with a running sum
/// rather than re-summing from the start for each one.
fn spans_along(n: usize, frozen: usize, start: f64, scroll: f64, size: impl Fn(usize) -> f64) -> Vec<(f64, f64)> {
    let mut at = start;
    (0..n)
        .map(|i| {
            let len = size(i);
            let pos = if i >= frozen { at - scroll } else { at };
            at += len;
            (pos, len)
        })
        .collect()
}

/// Row analog of [[col_spans]]: `(y, height)` for each of the first `n`.
pub fn row_spans(n: usize, scroll_y: f64, sheet: &SheetModel) -> Vec<(f64, f64)> {
    spans_along(n.min(sheet.rows), sheet.frozen_rows, col_header_height(sheet), scroll_y,
        |r| if sheet.is_row_hidden(r) { 0.0 } else { sheet.row_height(r) })
}

/// The columns that show in a view `width` px wide at `scroll_x`, left to
/// right, each with its screen x: exactly the columns for which
/// [[col_on_screen]] holds and [[col_x]] is not past `width`, frozen ones
/// first. The renderer once called a summing [[col_x]] for every row and
/// column of every frame, quadratic in the sheet's size; this looks the
/// first one up and walks only what is on screen.
pub fn visible_cols(scroll_x: f64, width: f64, sheet: &SheetModel) -> Vec<(usize, f64)> {
    visible_along(sheet.frozen_cols, row_header_width(sheet), scrolled_left(sheet), scroll_x, width,
        |c| sheet.is_col_hidden(c), &sheet.col_prefix())
}

/// Row analog of [[visible_cols]].
pub fn visible_rows(scroll_y: f64, height: f64, sheet: &SheetModel) -> Vec<(usize, f64)> {
    visible_along(sheet.frozen_rows, col_header_height(sheet), scrolled_top(sheet), scroll_y, height,
        |r| sheet.is_row_hidden(r), &sheet.row_prefix())
}

/// The lines that show: the frozen ones, then from the first scrolled line
/// that reaches past `pane_start` (found by binary search on the prefix
/// sums, #1282) until one starts past `extent`. So a frame costs the same
/// at the bottom of a million-row sheet as at the top.
fn visible_along(
    frozen: usize, start: f64, pane_start: f64, scroll: f64, extent: f64,
    hidden: impl Fn(usize) -> bool, prefix: &[f64],
) -> Vec<(usize, f64)> {
    let count = prefix.len() - 1;
    let frozen = frozen.min(count);
    let mut out = Vec::new();
    for (i, &before) in prefix.iter().enumerate().take(frozen) {
        if hidden(i) {
            continue;
        }
        let pos = start + before;
        if pos > extent {
            return out;
        }
        out.push((i, pos));
    }
    let first = frozen + prefix[frozen + 1..].partition_point(|&end| start + end - scroll <= pane_start);
    for (i, &before) in prefix.iter().enumerate().take(count).skip(first) {
        if hidden(i) {
            continue;
        }
        let pos = start + before - scroll;
        if pos > extent {
            break;
        }
        out.push((i, pos));
    }
    out
}

/// Column analog of [[row_at_content_offset]].
fn col_at_content_offset(offset: f64, sheet: &SheetModel) -> Option<usize> {
    line_at_offset(offset, &sheet.col_prefix())
}

/// The column whose right edge is within 5 px of widget `(x, y)` in the
/// column header, for resizing.
pub fn hit_col_divider(x: f64, y: f64, scroll_x: f64, sheet: &SheetModel) -> Option<usize> {
    if !sheet.show_headings { return None; }
    if !(0.0..=col_header_height(sheet)).contains(&y) || x < row_header_width(sheet) { return None; }
    visible_cols(scroll_x, x + 5.0, sheet)
        .into_iter()
        .find(|&(c, cx)| (x - (cx + sheet.col_width(c))).abs() < 5.0)
        .map(|(c, _)| c)
}

/// Row-header equivalent of [[hit_col_divider]]: `(x, y)` widget-local,
/// `y` scroll-adjusted via `scroll_y` since (unlike the fixed column
/// header strip) the row header scrolls vertically with the content.
/// Hidden rows contribute no divider (their height collapses to zero).
pub fn hit_row_divider(x: f64, y: f64, scroll_y: f64, sheet: &SheetModel) -> Option<usize> {
    if !sheet.show_headings { return None; }
    if !(0.0..=row_header_width(sheet)).contains(&x) || y < col_header_height(sheet) { return None; }
    visible_rows(scroll_y, y + 5.0, sheet)
        .into_iter()
        .find(|&(r, ry)| (y - (ry + sheet.row_height(r))).abs() < 5.0)
        .map(|(r, _)| r)
}

/// Half-width in pixels of the fill-handle hit zone (issue #113) — a
/// small square at the selection's bottom-right corner. Slightly larger
/// than the drawn handle itself so it's easy to grab with a mouse.
pub const FILL_HANDLE_HALF: f64 = 5.0;

/// Screen position of the fill-handle's center, given the selection's
/// bottom-right cell `(bottom, right)` and current scroll offsets.
/// Shared by the renderer (draws it) and the hit-tester (checks presses
/// against it), so they can never disagree about where it is.
pub fn fill_handle_center(
    bottom: usize,
    right: usize,
    scroll_x: f64,
    scroll_y: f64,
    sheet: &SheetModel,
) -> (f64, f64) {
    let x = col_x(right, scroll_x, sheet) + sheet.col_width(right);
    let y = row_y(bottom, scroll_y, sheet) + sheet.row_height(bottom);
    (x, y)
}

/// Whether `(x, y)` (widget-local, not scroll-adjusted) presses the fill
/// handle of a selection ending at `(bottom, right)`.
pub fn hit_fill_handle(
    x: f64,
    y: f64,
    bottom: usize,
    right: usize,
    scroll_x: f64,
    scroll_y: f64,
    sheet: &SheetModel,
) -> bool {
    let (hx, hy) = fill_handle_center(bottom, right, scroll_x, scroll_y, sheet);
    (x - hx).abs() <= FILL_HANDLE_HALF && (y - hy).abs() <= FILL_HANDLE_HALF
}

/// Screen y-coordinate of the top of `row`, in widget-local (scroll-
/// adjusted) space — sums each preceding visible row's own height
/// (hidden rows collapse to zero, per-row heights per [[SheetModel::row_height]]).
/// Shared by the renderer and hit-testers so they can never disagree
/// about where a row actually falls on screen.
pub fn row_y(row: usize, scroll_y: f64, sheet: &SheetModel) -> f64 {
    let y = col_header_height(sheet) + sheet.row_prefix()[row.min(sheet.rows)];
    if row >= sheet.frozen_rows { y - scroll_y } else { y }
}

/// Inverse of the row-position half of [[row_y]]: the row whose visible
/// band contains content-space offset `offset` (i.e. `y - COL_HEADER_HEIGHT`
/// at zero scroll), or `None` past the last visible row.
fn row_at_content_offset(offset: f64, sheet: &SheetModel) -> Option<usize> {
    line_at_offset(offset, &sheet.row_prefix())
}

/// The `(col, row)` under widget-local `(x, y)`, frozen panes and scroll
/// included, or `None` over the headers or past the sheet.
pub fn xy_to_cell(x: f64, y: f64, scroll_x: f64, scroll_y: f64, sheet: &SheetModel) -> Option<(usize, usize)> {
    Some((col_at(x, scroll_x, sheet)?, row_at(y, scroll_y, sheet)?))
}

/// A cell-value conditional-formatting rule (ADR 0003 §4): when a
/// numeric cell in `range` satisfies the comparison, paint `fill`.
///
/// `priority` is the OOXML rule priority (1 is evaluated first); rules
/// are kept sorted by it, so the first matching rule in `cond_rules` is
/// the one the renderer paints (TBL-003).
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub struct CondRule {
    /// (first_row, first_col, last_row, last_col), zero-based inclusive.
    pub range: (usize, usize, usize, usize),
    pub op: CondOp,
    pub value: f64,
    /// Upper bound, used by Between only.
    pub value2: f64,
    /// Fill color as RRGGBB hex (no '#').
    pub fill: String,
    /// OOXML `priority` (1 first); rules sort by this, stable.
    pub priority: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub enum CondOp {
    Greater,
    Less,
    Equal,
    Between,
}

impl CondRule {
    /// Does `v` satisfy this rule?
    pub fn matches(&self, v: f64) -> bool {
        match self.op {
            CondOp::Greater => v > self.value,
            CondOp::Less => v < self.value,
            CondOp::Equal => (v - self.value).abs() < 1e-9,
            CondOp::Between => v >= self.value.min(self.value2) && v <= self.value.max(self.value2),
        }
    }

    /// Is (row, col) inside this rule's range?
    pub fn contains(&self, row: usize, col: usize) -> bool {
        let (r0, c0, r1, c1) = self.range;
        row >= r0 && row <= r1 && col >= c0 && col <= c1
    }
}

/// One filtered column of an explicit filter definition (TBL-003): the
/// rows whose formatted value in `col` is in `hidden` are hidden, rows
/// showing any other value stay visible. Values compare as displayed
/// (the same formatted text the column menu lists), so a number and the
/// text spelling it match — the documented numeric-vs-text equality.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub struct FilterColumn {
    pub col: usize,
    /// Formatted values hidden in this column; empty hides nothing.
    pub hidden: std::collections::HashSet<String>,
}

/// An explicit filter definition (TBL-003): the range it covers and one
/// criterion per filtered column. `hidden_rows` is derived from this
/// (see [[FilterDef::derive_hidden]]); manual hides stay independent in
/// `hidden_rows_manual`, so clearing a filter never reveals a row the
/// user deliberately hid.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub struct FilterDef {
    /// (first_row, first_col, last_row, last_col), zero-based inclusive.
    /// `None` is a whole-sheet session filter with no header: every
    /// non-blank row is data, as the pre-TBL-003 filters behaved. A ranged
    /// filter treats its top row as a label header that is never hidden.
    pub range: Option<(usize, usize, usize, usize)>,
    /// One entry per filtered column; all of them must let a row through
    /// for it to stay visible.
    pub columns: Vec<FilterColumn>,
}

impl FilterDef {
    /// The rows this definition hides on `sheet`: every non-blank row of
    /// the data area (the range below its header, or the whole sheet for
    /// a rangeless filter) that any active column criterion hides. A row
    /// with no data anywhere has nothing to filter on and stays visible.
    pub fn derive_hidden(&self, sheet: &SheetModel) -> std::collections::HashSet<usize> {
        let mut out = std::collections::HashSet::new();
        // A column whose hidden set is empty hides nothing: skip it rather
        // than format its every cell (#1994).
        let criteria: Vec<&FilterColumn> =
            self.columns.iter().filter(|c| c.col < sheet.cols && !c.hidden.is_empty()).collect();
        let Some(rows) = self.data_rows(sheet) else { return out };
        if criteria.is_empty() {
            return out;
        }
        for r in rows {
            let hide = criteria
                .iter()
                .any(|criterion| criterion.hidden.contains(&sheet.formats[r][criterion.col].format(sheet.cell(r, criterion.col))));
            // Only a row the criteria would hide needs the blank check: a
            // row with no data anywhere stays visible. Most rows pass the
            // criteria, so most rows are never scanned across (#1994).
            if hide && !row_is_blank(sheet, r, criteria[0].col) {
                out.insert(r);
            }
        }
        out
    }

    /// The distinct formatted values in `col` over the data area (blank
    /// rows excluded), in first-seen order: what a filter round-trips
    /// through a value list, and what the column menu lists.
    pub fn distinct_values(&self, sheet: &SheetModel, col: usize) -> Vec<String> {
        let mut out = Vec::new();
        if col >= sheet.cols {
            return out;
        }
        let Some(rows) = self.data_rows(sheet) else { return out };
        // A set beside the list: a column of 50 000 different values used
        // to compare each new one against all those before it (#1994).
        let mut seen = std::collections::HashSet::new();
        for r in rows {
            if row_is_blank(sheet, r, col) {
                continue;
            }
            let text = sheet.formats[r][col].format(sheet.cell(r, col));
            if !seen.contains(&text) {
                seen.insert(text.clone());
                out.push(text);
            }
        }
        out
    }

    /// The rows of the data area on `sheet`: below a ranged filter's
    /// header, or the whole sheet for a rangeless one; `None` when there
    /// are none.
    fn data_rows(&self, sheet: &SheetModel) -> Option<std::ops::RangeInclusive<usize>> {
        if sheet.rows == 0 {
            return None;
        }
        let (r0, _, r1, _) = self.range.unwrap_or((0, 0, sheet.rows - 1, sheet.cols.saturating_sub(1)));
        // A ranged filter's top row is its label header: explicitly
        // excluded from evaluation, never hidden by the filter.
        let first = if self.range.is_some() { r0.saturating_add(1) } else { r0 };
        let last = r1.min(sheet.rows - 1);
        (first <= last).then_some(first..=last)
    }

    /// Short human text for the native filter controls: the range in A1
    /// notation and how many columns carry criteria.
    pub fn description(&self) -> String {
        let range = match self.range {
            Some((r0, c0, r1, c1)) => format!("{}{}:{}{}", col_label(c0), r0 + 1, col_label(c1), r1 + 1),
            None => "whole sheet".to_string(),
        };
        let cols = self.columns.len();
        format!("{} · {} filtered column{}", range, cols, if cols == 1 { "" } else { "s" })
    }

    /// Build the definition an imported value filter means on `sheet`:
    /// `shown` holds each column's values the file lists (plus whether
    /// blanks show), and the hidden sets are whatever distinct values
    /// remain — computed against the loaded cells, so the derived
    /// visibility matches the file's without storing its row numbers.
    pub fn from_shown_values(
        range: (usize, usize, usize, usize),
        shown: &[(usize, std::collections::HashSet<String>, bool)],
        sheet: &SheetModel,
    ) -> FilterDef {
        let probe = FilterDef { range: Some(range), columns: Vec::new() };
        let columns = shown
            .iter()
            .filter(|(col, _, _)| *col < SHEET_MAX_COLS)
            .map(|(col, values, show_blanks)| {
                let mut hidden: std::collections::HashSet<String> = probe
                    .distinct_values(sheet, *col)
                    .into_iter()
                    .filter(|v| !values.contains(v))
                    .collect();
                if !show_blanks {
                    hidden.insert(String::new());
                }
                FilterColumn { col: *col, hidden }
            })
            .collect();
        FilterDef { range: Some(range), columns }
    }
}

/// Whether row `r` holds no data in any column. `first` is checked
/// before the rest: a filter asks about its criterion column, which is
/// usually filled, so a data row is told apart in one probe. The answer
/// is the same as scanning the row from the left.
fn row_is_blank(sheet: &SheetModel, r: usize, first: usize) -> bool {
    sheet.cell(r, first).is_empty() && (0..sheet.cols).all(|c| sheet.cell(r, c).is_empty())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub enum LegendPosition {
    None,
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub struct ChartSeries {
    pub name: String,
    /// Category range: (first_row, col, last_row)
    pub cat: (usize, usize, usize),
    /// Values range: (first_row, col, last_row)
    pub val: (usize, usize, usize),
    pub color: Option<String>,
}

/// A picture floating over a sheet (`xdr:pic` in a drawing part), as it
/// was read: drawn over the cells and written back on save at the same
/// anchor, offset and size. Pictures the reader skips (hidden, grouped,
/// not PNG/JPEG/GIF/BMP) and shapes are not kept; the package scan says so.
#[derive(Clone, Debug, PartialEq)]
pub struct SheetPicture {
    /// The cell its top-left corner sits in, (row, col).
    pub anchor: (usize, usize),
    /// Its corner's offset into that cell, in pixels.
    pub offset_px: (f64, f64),
    pub width_px: f64,
    pub height_px: f64,
    /// The image file's bytes (PNG, JPEG, GIF…), shared between copies.
    pub data: std::sync::Arc<[u8]>,
}

/// A text box floating over a sheet (`xdr:sp` holding a `txBody` in a
/// drawing part), as it was read: its fill and paragraphs drawn over the
/// cells. It isn't written back on save; the package scan still lists
/// shapes among what isn't kept.
#[derive(Clone, Debug, PartialEq)]
pub struct SheetTextBox {
    /// The cell its top-left corner sits in, (row, col).
    pub anchor: (usize, usize),
    /// Its corner's offset into that cell, in pixels.
    pub offset_px: (f64, f64),
    pub width_px: f64,
    pub height_px: f64,
    /// A solid fill (`a:solidFill` of an sRGB colour); None draws none.
    pub fill: Option<crate::style::Rgb>,
    /// The text's insets from the box's edges in pixels: left, top, right,
    /// bottom (DrawingML's defaults are 0.1 in across and 0.05 in down).
    pub insets_px: (f64, f64, f64, f64),
    /// Its paragraphs, each a run of pieces with their own font.
    pub paragraphs: Vec<Vec<TextRun>>,
}

/// One embedded chart: kind, title, series, axes, legend, and placement.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub struct ChartSpec {
    pub kind: ChartKind,
    pub title: String,
    pub x_axis_title: Option<String>,
    pub y_axis_title: Option<String>,
    pub legend_position: LegendPosition,
    pub series: Vec<ChartSeries>,
    /// Primary category range (for backwards compatibility / single series)
    pub cat: (usize, usize, usize),
    /// Primary values range (for backwards compatibility / single series)
    pub val: (usize, usize, usize),
    /// Anchor cell (row, col) of top-left corner
    pub anchor: (usize, usize),
    pub width_px: f64,
    pub height_px: f64,
}

impl ChartSpec {
    /// A single-series chart from one category/value range: the canonical
    /// series vector holds the series and the legacy `cat`/`val` mirror
    /// it, so readers, the writer and callers never hold two copies that
    /// can disagree (TBL-002).
    pub fn single_series(
        kind: ChartKind,
        title: String,
        cat: (usize, usize, usize),
        val: (usize, usize, usize),
        anchor: (usize, usize),
        width_px: f64,
        height_px: f64,
    ) -> ChartSpec {
        ChartSpec {
            kind,
            title,
            x_axis_title: None,
            y_axis_title: None,
            legend_position: LegendPosition::Right,
            series: vec![ChartSeries { name: String::new(), cat, val, color: None }],
            cat,
            val,
            anchor,
            width_px,
            height_px,
        }
    }

    /// The chart a selection asks for, or `None` when it holds nothing to plot.
    ///
    /// A selection of one column plots that column's numbers over the labels
    /// in the sheet's first column, as the dialog has always done. A
    /// selection of two or more columns is a table: its left column holds
    /// the categories and each column to its right is a series. When the
    /// top row of those series is text, it names them and the numbers start
    /// below it; otherwise the series are unnamed and every row is data. A
    /// column with no number in it is not a series.
    pub fn from_selection(
        sheet: &SheetModel,
        block: (usize, usize, usize, usize),
        kind: ChartKind,
        anchor: (usize, usize),
        width_px: f64,
        height_px: f64,
    ) -> Option<ChartSpec> {
        let (r0, c0, r1, c1) = block;
        let is_number = |r: usize, c: usize| sheet.cell(r, c).trim().parse::<f64>().is_ok();
        let series = if c1 == c0 {
            let first = (0..sheet.rows).find(|&r| is_number(r, c0))?;
            let last = (0..sheet.rows).rev().find(|&r| is_number(r, c0))?;
            vec![ChartSeries { name: String::new(), cat: (first, 0, last), val: (first, c0, last), color: None }]
        } else {
            let value_cols = c0 + 1..=c1;
            // A text cell above the numbers of any value column is a header row.
            let header = value_cols.clone().any(|c| {
                let t = sheet.cell(r0, c).trim();
                !t.is_empty() && !is_number(r0, c)
            });
            let first = if header { r0 + 1 } else { r0 };
            if first > r1 {
                return None;
            }
            value_cols
                .filter(|&c| (first..=r1).any(|r| is_number(r, c)))
                .map(|c| ChartSeries {
                    name: if header { sheet.cell(r0, c).trim().to_string() } else { String::new() },
                    cat: (first, c0, r1),
                    val: (first, c, r1),
                    color: None,
                })
                .collect()
        };
        let first = series.first()?.clone();
        Some(ChartSpec {
            kind,
            title: String::new(),
            x_axis_title: None,
            y_axis_title: None,
            legend_position: LegendPosition::Right,
            cat: first.cat,
            val: first.val,
            series,
            anchor,
            width_px,
            height_px,
        })
    }

    /// The anchor cell as the name box writes it ("H12").
    pub fn placement_label(&self) -> String {
        format!("{}{}", col_label(self.anchor.1), self.anchor.0 + 1)
    }

    /// Move the chart's top-left corner to the cell `text` names ("H12").
    /// Returns `false`, leaving the chart where it was, when `text` is not a
    /// cell inside the sheet.
    pub fn place_at(&mut self, text: &str) -> bool {
        match parse_cell_ref(text) {
            Some(anchor) => {
                self.anchor = anchor;
                true
            }
            None => false,
        }
    }

    /// A column range `(first_row, col, last_row)` as the chart dialog shows
    /// it: "B2:B10".
    pub fn range_label(range: (usize, usize, usize)) -> String {
        let (r0, c, r1) = range;
        format!("{}{}:{}{}", col_label(c), r0 + 1, col_label(c), r1 + 1)
    }

    /// The column range `text` names ("B2:B10", top to bottom in one
    /// column), or `None`: a series reads one column, as `ChartSeries` keeps
    /// it, so a range across columns or upside down is not one.
    pub fn parse_range(text: &str) -> Option<(usize, usize, usize)> {
        let (a, b) = text.split_once(':')?;
        let ((r0, c0), (r1, c1)) = (parse_cell_ref(a)?, parse_cell_ref(b)?);
        (c0 == c1 && r0 <= r1).then_some((r0, c0, r1))
    }

    /// The series the chart holds, made explicit: a legacy chart's single
    /// `cat`/`val` becomes its one series, so the editors below act on one
    /// list, and the legacy mirror follows the first.
    fn series_mut(&mut self) -> &mut Vec<ChartSeries> {
        if self.series.is_empty() {
            self.series = self.canonical_series();
        }
        &mut self.series
    }

    fn mirror_primary(&mut self) {
        if let Some(first) = self.series.first() {
            (self.cat, self.val) = (first.cat, first.val);
        }
    }

    /// Rename series `i`; an empty name shows as LibreOffice shows an
    /// untitled series ("Column B").
    pub fn rename_series(&mut self, i: usize, name: &str) {
        if let Some(s) = self.series_mut().get_mut(i) {
            s.name = name.to_string();
        }
    }

    /// Point series `i`'s values at the range `text` names; `false`, and no
    /// change, when it names none (see `parse_range`).
    pub fn set_series_values(&mut self, i: usize, text: &str) -> bool {
        let Some(val) = Self::parse_range(text) else { return false };
        let ok = self.series_mut().get_mut(i).map(|s| s.val = val).is_some();
        self.mirror_primary();
        ok
    }

    /// The categories every series is plotted against: the first series'
    /// range, which the others share as Excel's category axis does.
    pub fn categories_label(&self) -> String {
        Self::range_label(self.primary_ranges().0)
    }

    /// Plot every series against the categories `text` names; `false`, and
    /// no change, when it names no column range.
    pub fn set_categories(&mut self, text: &str) -> bool {
        let Some(cat) = Self::parse_range(text) else { return false };
        for s in self.series_mut() {
            s.cat = cat;
        }
        self.mirror_primary();
        true
    }

    /// Add a series: the column right of the last one, over the same rows,
    /// untitled. Returns its index.
    pub fn add_series(&mut self) -> usize {
        let series = self.series_mut();
        let last = series.last().cloned().unwrap_or(ChartSeries { name: String::new(), cat: (0, 0, 0), val: (0, 1, 0), color: None });
        let (r0, c, r1) = last.val;
        series.push(ChartSeries { name: String::new(), cat: last.cat, val: (r0, (c + 1).min(SHEET_MAX_COLS - 1), r1), color: None });
        self.mirror_primary();
        self.series.len() - 1
    }

    /// Remove series `i`, keeping at least one: a chart plots something.
    pub fn remove_series(&mut self, i: usize) -> bool {
        let series = self.series_mut();
        if series.len() < 2 || i >= series.len() {
            return false;
        }
        series.remove(i);
        self.mirror_primary();
        true
    }

    /// Whether this chart covers the centre of cell (`row`, `col`) on `sheet`.
    /// The chart is a rectangle of `width_px` by `height_px` hung from its
    /// anchor cell's top-left corner, so it covers whichever cells lie under
    /// it, as it does on screen.
    pub fn covers_cell(&self, sheet: &SheetModel, row: usize, col: usize) -> bool {
        let (x0, y0) = (col_x(self.anchor.1, 0.0, sheet), row_y(self.anchor.0, 0.0, sheet));
        let cx = col_x(col, 0.0, sheet) + sheet.col_width(col) / 2.0;
        let cy = row_y(row, 0.0, sheet) + sheet.row_height(row) / 2.0;
        cx >= x0 && cx < x0 + self.width_px && cy >= y0 && cy < y0 + self.height_px
    }

    /// Every admitted series, in file order. The legacy `cat`/`val` are a
    /// mirror of the first series, not a second copy: a chart built before
    /// the series vector existed (empty `series`) reads through it.
    pub fn canonical_series(&self) -> Vec<ChartSeries> {
        if self.series.is_empty() {
            vec![ChartSeries { name: String::new(), cat: self.cat, val: self.val, color: None }]
        } else {
            self.series.clone()
        }
    }

    /// The first series' ranges: what a single-series plot draws and what
    /// the legacy `cat`/`val` mirror.
    pub fn primary_ranges(&self) -> ((usize, usize, usize), (usize, usize, usize)) {
        self.series.first().map_or((self.cat, self.val), |s| (s.cat, s.val))
    }

    /// The name a single series is shown under: its own, else the one
    /// LibreOffice gives an untitled series, "Column B".
    pub fn series_name(&self) -> String {
        match self.series.first() {
            Some(s) if !s.name.trim().is_empty() => s.name.clone(),
            _ => format!("Column {}", col_label(self.primary_ranges().1.1)),
        }
    }

    /// What the chart plots, read from the sheet: the categories (the first
    /// series' labels) and every series, each under its name and with a
    /// value per row of its range. A value that isn't a number plots as 0, as
    /// in Excel, and a series is named as `series_name` names a single one.
    pub fn plot(&self, sheet: &SheetModel) -> (Vec<String>, Vec<(String, Vec<f64>)>) {
        let all = self.canonical_series();
        let categories = all.first().map_or_else(Vec::new, |s| (s.val.0..=s.val.2).map(|r| sheet.cell(s.cat.0 + (r - s.val.0), s.cat.1).to_string()).collect());
        let series = all
            .iter()
            .map(|s| {
                let name = if s.name.trim().is_empty() { format!("Column {}", col_label(s.val.1)) } else { s.name.clone() };
                let values = (s.val.0..=s.val.2)
                    .map(|r| sheet.cell(r, s.val.1).trim().parse::<f64>().ok().filter(|v| v.is_finite()).unwrap_or(0.0))
                    .collect();
                (name, values)
            })
            .collect();
        (categories, series)
    }

    /// The (category, value) points a single-series chart plots, read from
    /// the sheet. A value that isn't a number plots as 0, as in Excel.
    pub fn points(&self, sheet: &SheetModel) -> Vec<(String, f64)> {
        let (cat, val) = self.primary_ranges();
        let (r0, vc, r1) = val;
        (r0..=r1)
            .map(|r| {
                let label = sheet.cell(cat.0 + (r - r0), cat.1).to_string();
                let v = sheet.cell(r, vc).trim().parse::<f64>().ok().filter(|v| v.is_finite()).unwrap_or(0.0);
                (label, v)
            })
            .collect()
    }
}

// The chart kinds and their value axis are shared with Decks' charts
// (suite_common_core::charts); re-exported here where Tables has always
// named them.
pub use suite_common_core::charts::{nice_axis, ChartKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub enum PivotAggFunc {
    Sum,
    Count,
    Average,
    Min,
    Max,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub struct PivotField {
    pub col_index: usize,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub struct PivotDataField {
    pub col_index: usize,
    pub name: String,
    pub func: PivotAggFunc,
}

/// Pivot Table specification model.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub struct PivotTableSpec {
    pub name: String,
    /// Source data range: (top, left, bottom, right), 0-based inclusive
    pub source_range: (usize, usize, usize, usize),
    /// Destination anchor (row, col)
    pub target_cell: (usize, usize),
    pub row_fields: Vec<PivotField>,
    pub col_fields: Vec<PivotField>,
    pub data_fields: Vec<PivotDataField>,
    /// Rows and columns of the table last written at `target_cell`, so a
    /// refresh can clear what the new table no longer covers. (0, 0)
    /// before the pivot is first written.
    #[cfg_attr(feature = "collab", serde(default))]
    pub extent: (usize, usize),
}

impl PivotAggFunc {
    /// Every summary, in the order Calc's and Excel's pivot dialogs list them.
    pub const ALL: [PivotAggFunc; 5] =
        [PivotAggFunc::Sum, PivotAggFunc::Count, PivotAggFunc::Average, PivotAggFunc::Min, PivotAggFunc::Max];

    /// The name a dialog shows for it.
    pub fn label(self) -> &'static str {
        match self {
            PivotAggFunc::Sum => "Sum",
            PivotAggFunc::Count => "Count",
            PivotAggFunc::Average => "Average",
            PivotAggFunc::Min => "Min",
            PivotAggFunc::Max => "Max",
        }
    }
}

impl PivotTableSpec {
    /// The fields a pivot over `range` can group or summarize by: one per
    /// column of the range, named by its first (header) row, or by its
    /// column letter where that cell is empty. Empty when the range has no
    /// row under the header, since a pivot needs data to summarize.
    pub fn source_fields(sheet: &SheetModel, range: (usize, usize, usize, usize)) -> Vec<String> {
        let (r0, c0, r1, c1) = range;
        if r1 <= r0 || c1 < c0 {
            return Vec::new();
        }
        (c0..=c1)
            .map(|c| {
                let text = sheet.data.get(r0).and_then(|row| row.get(c)).map(|s| s.trim()).unwrap_or("");
                if text.is_empty() { format!("Column {}", col_label(c)) } else { text.to_string() }
            })
            .collect()
    }

    /// A pivot over `range` with rows grouped by field `row`, optionally
    /// split into columns by field `column`, summarizing field `value` with
    /// `func`. Fields are offsets into the range's columns, as
    /// [`Self::source_fields`] lists them. It is placed at `target`, or
    /// by default ([`Self::default_target`]) two columns right of the range,
    /// level with its header. `None` when a field is out of range, the range
    /// has no data rows, or `target` lies inside the range, which the pivot
    /// would overwrite.
    pub fn from_choice(
        sheet: &SheetModel,
        range: (usize, usize, usize, usize),
        row: usize,
        column: Option<usize>,
        value: usize,
        func: PivotAggFunc,
        target: Option<(usize, usize)>,
    ) -> Option<Self> {
        let target = target.unwrap_or_else(|| Self::default_target(range));
        let (r0, c0, r1, c1) = range;
        if (r0..=r1).contains(&target.0) && (c0..=c1).contains(&target.1) {
            return None;
        }
        let fields = Self::source_fields(sheet, range);
        let field = |i: usize| fields.get(i).map(|name| PivotField { col_index: range.1 + i, name: name.clone() });
        let row_field = field(row)?;
        let col_fields = match column {
            Some(i) => vec![field(i)?],
            None => Vec::new(),
        };
        let value_field = field(value)?;
        Some(PivotTableSpec {
            name: format!("Pivot{}", sheet.pivot_tables.len() + 1),
            source_range: range,
            target_cell: target,
            row_fields: vec![row_field],
            col_fields,
            data_fields: vec![PivotDataField { col_index: value_field.col_index, name: value_field.name, func }],
            extent: (0, 0),
        })
    }

    /// Where a pivot over `range` goes unless placed elsewhere: two columns
    /// to its right, level with its header row.
    pub fn default_target(range: (usize, usize, usize, usize)) -> (usize, usize) {
        (range.0, range.3 + 2)
    }
}

/// Cell protection settings.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
pub struct CellProtection {
    pub locked: bool,
    pub hidden_formula: bool,
}

impl Default for CellProtection {
    fn default() -> Self {
        Self { locked: true, hidden_formula: false }
    }
}

/// Sheet protection: whether the sheet is protected and what a protected
/// sheet still allows. One `allow_*` per OOXML `<sheetProtection>`
/// permission (`io/sheet_protection.rs` maps each to its attribute, whose
/// value means the inverse: *disallowed*). Protection is a restriction on
/// this app's editing commands, never encryption.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "collab", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "collab", serde(default))]
pub struct SheetProtection {
    pub protected: bool,
    pub password_hash: Option<String>,
    pub allow_select_locked: bool,
    pub allow_select_unlocked: bool,
    pub allow_format_cells: bool,
    pub allow_format_columns: bool,
    pub allow_format_rows: bool,
    pub allow_insert_columns: bool,
    pub allow_insert_rows: bool,
    pub allow_insert_hyperlinks: bool,
    pub allow_delete_columns: bool,
    pub allow_delete_rows: bool,
    pub allow_sort: bool,
    pub allow_autofilter: bool,
    pub allow_pivot_tables: bool,
    /// Charts and other drawing objects.
    pub allow_edit_objects: bool,
    pub allow_edit_scenarios: bool,
}

impl Default for SheetProtection {
    /// What protecting a sheet allows unless the user says otherwise:
    /// Excel's and Calc's defaults — selecting cells, nothing else.
    fn default() -> Self {
        Self {
            protected: false,
            password_hash: None,
            allow_select_locked: true,
            allow_select_unlocked: true,
            allow_format_cells: false,
            allow_format_columns: false,
            allow_format_rows: false,
            allow_insert_columns: false,
            allow_insert_rows: false,
            allow_insert_hyperlinks: false,
            allow_delete_columns: false,
            allow_delete_rows: false,
            allow_sort: false,
            allow_autofilter: false,
            allow_pivot_tables: false,
            allow_edit_objects: false,
            allow_edit_scenarios: false,
        }
    }
}

/// The font of one run of a rich-text cell. A run with a font of its own
/// (xlsx `<rPr>`) states all of it; one without uses the cell's.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct RunFont {
    pub family: Option<String>,
    /// Points.
    pub size: Option<f64>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub color: Option<crate::style::Rgb>,
}

/// Move a map keyed by (row, col) with its cells when rows (`rows`) or
/// columns are inserted (`delta` > 0) or deleted (< 0) at `at`; deleted
/// cells' entries go with them.
fn shift_cell_keys<V>(map: &mut std::collections::HashMap<(usize, usize), V>, rows: bool, at: usize, delta: isize) {
    if map.is_empty() {
        return;
    }
    let old = std::mem::take(map);
    for ((r, c), v) in old {
        let k = if rows { r } else { c };
        let moved = if k < at {
            Some(k)
        } else if delta < 0 && k < at + delta.unsigned_abs() {
            None
        } else {
            k.checked_add_signed(delta)
        };
        if let Some(k) = moved {
            map.insert(if rows { (k, c) } else { (r, k) }, v);
        }
    }
}

/// One piece of a rich-text cell's value.
#[derive(Clone, Debug, PartialEq)]
pub struct TextRun {
    pub text: String,
    pub font: Option<RunFont>,
}

#[derive(Clone)]
pub struct SheetModel {
    pub name: String,
    /// Calculated values as display text: a read-only projection of the
    /// engine, refreshed by `sync_from_engine_at`, never another formula
    /// engine. Editable content (inputs, formulas) lives in IronCalc;
    /// writing this text back as input silently flattens formulas and
    /// spill results into constants.
    pub data: Vec<Vec<String>>,
    pub rows: usize,
    pub cols: usize,
    pub selected_row: usize,
    pub selected_col: usize,
    /// Far corner of the selection rectangle (equals selected_* for a
    /// single-cell selection). Kept valid by select_cell/extend_selection.
    pub sel_end_row: usize,
    pub sel_end_col: usize,
    pub col_widths: Tracked<Vec<f64>>,
    /// Per-row heights (#113), mirroring col_widths — a row not yet
    /// resized uses ROW_HEIGHT (see row_height()).
    pub row_heights: Tracked<Vec<f64>>,
    pub formulas: Vec<Vec<bool>>,
    /// Cells whose value is text, typed or computed, even where it reads
    /// as a number: a file's text cell "1041" sits at the left like any
    /// other text, as Calc and Excel show it.
    pub text: Vec<Vec<bool>>,
    pub formats: Vec<Vec<NumberFormat>>,
    /// Font, fill, alignment and wrap per cell (crate::style).
    pub styles: Vec<Vec<crate::style::CellStyle>>,
    pub sorted_col: Option<(usize, SortDirection)>,
    pub borders: Vec<Vec<CellBorder>>,
    pub frozen_rows: usize,
    pub frozen_cols: usize,
    /// The font a cell with no font of its own is drawn in: the workbook's
    /// default (xlsx font 0, an ods document's Default cell style).
    /// Calibri 11 for a new sheet, as Excel's; Calc's own files default to
    /// Liberation Sans 10.
    pub default_font_family: String,
    pub default_font_size: f64,
    /// Where the file's view left the scrolling pane: the `(row, col)` at
    /// its top-left (`<pane topLeftCell>`). The window scrolls there when
    /// it first shows the sheet, then clears it. View state, not content.
    pub view_top_left: Option<(usize, usize)>,
    pub merges: Vec<(usize, usize, usize, usize)>,
    /// Charts anchored on this sheet, persisted into xlsx (ADR 0003 §3).
    pub charts: Vec<ChartSpec>,
    /// Pictures floating over this sheet, as read from xlsx.
    pub pictures: Vec<SheetPicture>,
    /// Text boxes floating over this sheet, as read from xlsx.
    pub text_boxes: Vec<SheetTextBox>,
    /// Pivot tables defined on this sheet.
    pub pivot_tables: Vec<PivotTableSpec>,
    /// Sheet protection status.
    pub protection: SheetProtection,
    pub cell_protections: Vec<Vec<CellProtection>>,
    /// Conditional-formatting rules (ADR 0003 §4).
    pub cond_rules: Vec<CondRule>,
    pub validations: Vec<Vec<Option<ValidationRule>>>,
    /// Cell notes (Excel's notes, Calc's comments): plain text shown on
    /// hover, marked by a red corner.
    pub notes: Vec<Vec<Option<String>>>,
    /// Rows the file asked to be fitted to their content when it is opened
    /// (an ods optimal-height row): fitted to every cell's text, the
    /// sheet's default font included, not only wrapped or resized cells.
    /// Read once, on open; the fitted heights are what the sheet keeps.
    pub fit_rows: std::collections::HashSet<usize>,
    /// Rows with no height of their own, at a sheet default the file sets
    /// (xlsx `defaultRowHeight` without `customHeight`): grown on open to
    /// fit a wrapped or resized cell, as a row at the built-in default is.
    /// Read once, on open, like `fit_rows`.
    pub grow_rows: std::collections::HashSet<usize>,
    /// Rows an xlsx sized without making the height its own (`ht` without
    /// `customHeight`): refitted on open, as Calc does, to the largest font
    /// any of their cells is styled in, empty cells included, and grown
    /// further for wrapped lines. Read once, on open, like `fit_rows`.
    pub refit_rows: std::collections::HashSet<usize>,
    /// Rows that keep the height the file stores (an ods row sized by its
    /// author, or one past Calc's refit limit): not grown on open, even at
    /// the built-in height, which otherwise reads as "no height of its
    /// own". Read once, on open, like `fit_rows`.
    pub kept_rows: std::collections::HashSet<usize>,
    /// Cells whose text is styled piece by piece (xlsx rich text: a bold
    /// title over a small italic version line), keyed by (row, col). Drawn
    /// only while the cell still shows exactly these runs' text, so an edit
    /// falls back to the cell's own style. Shared: the cells that name one
    /// shared string point at one list of runs, not at a copy each.
    pub rich_text: std::collections::HashMap<(usize, usize), std::sync::Arc<[TextRun]>>,
    /// Hyperlinked cells and their targets, keyed by (row, col).
    pub links: std::collections::HashMap<(usize, usize), String>,
    /// The explicit filter definition (TBL-003), if the sheet has one.
    /// `hidden_rows` below is derived from it; the definition is what
    /// persists (xlsx autoFilter), undoes and clears as one.
    pub filter: Option<FilterDef>,
    /// Rows currently hidden by a column-value filter (#113). Purely a
    /// display concern — data, formulas, and formatting for a hidden row
    /// are untouched; rendering and hit-testing are expected to skip
    /// indices in this set. Derived from `filter` (see
    /// [[SheetModel::recompute_filter]]); the pre-TBL-003 dialog filter
    /// still writes it directly as a session-only filter.
    pub hidden_rows: Tracked<std::collections::HashSet<usize>>,
    /// Rows/columns manually hidden by the user (#113 "row/column
    /// hiding"), independent of `hidden_rows`'s filter — clearing a
    /// filter must not reveal a row the user deliberately hid, and vice
    /// versa. `is_row_hidden`/`is_col_hidden` fold both concepts together
    /// for rendering/hit-testing, which don't need to distinguish why a
    /// row or column is hidden, only that it is.
    pub hidden_rows_manual: Tracked<std::collections::HashSet<usize>>,
    pub hidden_cols: Tracked<std::collections::HashSet<usize>>,
    /// Print area (#113): (top, left, bottom, right), 0-based inclusive.
    /// `None` means "print the whole used range" (export's existing
    /// default). Purely an export-time concern — doesn't affect editing.
    pub print_area: Option<(usize, usize, usize, usize)>,
    /// Rows printed at the top of every page, `(first, last)` 0-based
    /// inclusive (xlsx `_xlnm.Print_Titles`, `'Sheet'!$4:$4`), and columns
    /// printed at the left of every page (`'Sheet'!$A:$A`), as Calc and
    /// Excel print them (#2922). Export-time only, like `print_area`.
    pub print_title_rows: Option<(usize, usize)>,
    pub print_title_cols: Option<(usize, usize)>,
    /// Manual row and column page breaks: 0-based indices *before* which a
    /// new printed page starts (`row_breaks` = xlsx `<rowBreaks>`, ODF
    /// `fo:break-before`/`after="page"`). Indices `0` are ignored.
    pub row_breaks: std::collections::BTreeSet<usize>,
    pub col_breaks: std::collections::BTreeSet<usize>,
    /// Page orientation/size/margins for PDF export (#113).
    pub page_setup: suite_common_core::print::PageSetup,
    /// Print the row and column headings (xlsx `<printOptions
    /// headings="1">`). Each printed page then gives a row to the column
    /// letters, as Calc and Excel print it.
    pub print_headings: bool,
    /// Whether the grid shows row and column headings on screen. A sheet
    /// made to read as a page (a contents sheet, a form) turns them off:
    /// xlsx `<sheetView showRowColHeaders="0">`, ods `HasColumnRowHeaders`.
    pub show_headings: bool,
    /// The sheet's own gridline setting (xlsx `showGridLines`, ods
    /// `ShowGrid`); `None` follows the app's preference.
    pub show_gridlines: Option<bool>,
    /// The printed page header and footer, in Excel's `&`-code form
    /// (`&L…&C…&R…` sections, `&P &N &D &T &A &F` fields; see
    /// [`crate::header_footer`]): empty prints none (#2901).
    pub print_header: String,
    pub print_footer: String,
    /// Stable IronCalc worksheet identity. Unlike the sheet's position in
    /// `WorkbookState::sheets`, this never changes when other sheets are
    /// added, deleted, or reordered — undo commands key off this instead of
    /// a positional index so they keep targeting the right sheet.
    pub sheet_id: u32,
    /// Prefix sums of the row heights and column widths, rebuilt when a
    /// size or hidden set it was built from has changed (#1282).
    geometry: GeometryCache,
}

fn insert_matrix_rows<T: Default>(matrix: &mut Vec<Vec<T>>, at: usize, count: usize, cols: usize) {
    matrix.splice(at..at, (0..count).map(|_| (0..cols).map(|_| T::default()).collect()));
}

fn delete_matrix_rows<T>(matrix: &mut Vec<Vec<T>>, at: usize, end: usize) {
    matrix.drain(at..end);
}

fn insert_matrix_cols<T: Default>(matrix: &mut [Vec<T>], at: usize, count: usize) {
    for row in matrix {
        row.splice(at..at, std::iter::repeat_with(T::default).take(count));
    }
}

fn delete_matrix_cols<T>(matrix: &mut [Vec<T>], at: usize, end: usize) {
    for row in matrix { row.drain(at..end); }
}

fn shift_set(values: &std::collections::HashSet<usize>, at: usize, delta: isize)
    -> std::collections::HashSet<usize>
{
    values.iter().map(|&value| {
        if value >= at { value.checked_add_signed(delta).unwrap_or(at) } else { value }
    }).collect()
}

fn shift_breaks(values: &std::collections::BTreeSet<usize>, at: usize, delta: isize)
    -> std::collections::BTreeSet<usize>
{
    values.iter().filter_map(|&value| {
        if value < at {
            Some(value)
        } else if delta >= 0 {
            Some(value + delta as usize)
        } else {
            let del = delta.unsigned_abs();
            if value >= at + del { Some(value - del) } else { (at > 0).then_some(at) }
        }
    }).collect()
}

impl SheetModel {
    pub fn new(name: &str, rows: usize, cols: usize, sheet_id: u32) -> Self {
        SheetModel {
            name: name.to_string(),
            data: vec![vec![String::new(); cols]; rows],
            rows, cols,
            selected_row: 0, selected_col: 0,
            sel_end_row: 0, sel_end_col: 0,
            col_widths: vec![COL_WIDTH; cols].into(),
            row_heights: vec![ROW_HEIGHT; rows].into(),
            formulas: vec![vec![false; cols]; rows],
            text: vec![vec![false; cols]; rows],
            formats: vec![vec![NumberFormat::default(); cols]; rows],
            styles: vec![vec![crate::style::CellStyle::default(); cols]; rows],
            sorted_col: None,
            borders: vec![vec![CellBorder::none(); cols]; rows],
            frozen_rows: 0, frozen_cols: 0, view_top_left: None,
            default_font_family: DEFAULT_FONT_FAMILY.to_string(), default_font_size: DEFAULT_FONT_SIZE,
            merges: Vec::new(),
            charts: Vec::new(),
            fit_rows: std::collections::HashSet::new(),
            grow_rows: std::collections::HashSet::new(),
            refit_rows: std::collections::HashSet::new(),
            kept_rows: std::collections::HashSet::new(),
            pictures: Vec::new(),
            text_boxes: Vec::new(),
            rich_text: std::collections::HashMap::new(),
            links: std::collections::HashMap::new(),
            pivot_tables: Vec::new(),
            protection: SheetProtection::default(),
            cell_protections: vec![vec![CellProtection::default(); cols]; rows],
            cond_rules: Vec::new(),
            validations: vec![vec![None; cols]; rows],
            notes: vec![vec![None; cols]; rows],
            filter: None,
            hidden_rows: Default::default(),
            hidden_rows_manual: Default::default(),
            hidden_cols: Default::default(),
            print_area: None,
            print_title_rows: None,
            print_title_cols: None,
            row_breaks: std::collections::BTreeSet::new(),
            col_breaks: std::collections::BTreeSet::new(),
            page_setup: suite_common_core::print::PageSetup::default(),
            print_headings: false,
            show_headings: true,
            show_gridlines: None,
            print_header: String::new(),
            print_footer: String::new(),
            sheet_id,
            geometry: GeometryCache::default(),
        }
    }

    /// Insert blank rows while preserving every row-oriented sheet feature.
    /// Keeping this operation in the model prevents the UI and importers from
    /// silently shifting values without shifting their formats or metadata.
    /// Move rich text with its cells when rows (`rows`) or columns are
    /// inserted (`delta` > 0) or deleted (< 0) at `at`; deleted cells'
    /// runs go with them.
    fn shift_rich_text(&mut self, rows: bool, at: usize, delta: isize) {
        shift_cell_keys(&mut self.rich_text, rows, at, delta);
        shift_cell_keys(&mut self.links, rows, at, delta);
    }

    /// The cell's styled runs, if it has them and still shows their text.
    pub fn rich_runs(&self, r: usize, c: usize, shown: &str) -> Option<&[TextRun]> {
        let runs = self.rich_text.get(&(r, c))?;
        let mut rest = shown;
        for run in runs.iter() {
            rest = rest.strip_prefix(run.text.as_str())?;
        }
        rest.is_empty().then_some(&runs[..])
    }

    pub fn insert_rows(&mut self, at: usize, count: usize) {
        assert!(at <= self.rows);
        if count == 0 { return; }
        self.shift_rich_text(true, at, count as isize);
        insert_matrix_rows(&mut self.data, at, count, self.cols);
        insert_matrix_rows(&mut self.formulas, at, count, self.cols);
        insert_matrix_rows(&mut self.text, at, count, self.cols);
        insert_matrix_rows(&mut self.formats, at, count, self.cols);
        insert_matrix_rows(&mut self.styles, at, count, self.cols);
        insert_matrix_rows(&mut self.borders, at, count, self.cols);
        insert_matrix_rows(&mut self.cell_protections, at, count, self.cols);
        insert_matrix_rows(&mut self.validations, at, count, self.cols);
        insert_matrix_rows(&mut self.notes, at, count, self.cols);
        self.row_heights.splice(at..at, std::iter::repeat_n(ROW_HEIGHT, count));
        self.rows += count;
        self.shift_row_metadata(at, count as isize);
    }

    pub fn delete_rows(&mut self, at: usize, count: usize) {
        assert!(at <= self.rows && count <= self.rows - at);
        if count == 0 { return; }
        let end = at + count;
        self.shift_rich_text(true, at, -(count as isize));
        delete_matrix_rows(&mut self.data, at, end);
        delete_matrix_rows(&mut self.formulas, at, end);
        delete_matrix_rows(&mut self.text, at, end);
        delete_matrix_rows(&mut self.formats, at, end);
        delete_matrix_rows(&mut self.styles, at, end);
        delete_matrix_rows(&mut self.borders, at, end);
        delete_matrix_rows(&mut self.cell_protections, at, end);
        delete_matrix_rows(&mut self.validations, at, end);
        delete_matrix_rows(&mut self.notes, at, end);
        self.row_heights.drain(at..end);
        self.rows -= count;
        self.shift_row_metadata(at, -(count as isize));
    }

    /// Insert blank columns and shift ranges, anchors, validations and
    /// conditional formatting with the cells they describe.
    pub fn insert_cols(&mut self, at: usize, count: usize) {
        assert!(at <= self.cols);
        if count == 0 { return; }
        self.shift_rich_text(false, at, count as isize);
        insert_matrix_cols(&mut self.data, at, count);
        insert_matrix_cols(&mut self.formulas, at, count);
        insert_matrix_cols(&mut self.text, at, count);
        insert_matrix_cols(&mut self.formats, at, count);
        insert_matrix_cols(&mut self.styles, at, count);
        insert_matrix_cols(&mut self.borders, at, count);
        insert_matrix_cols(&mut self.cell_protections, at, count);
        insert_matrix_cols(&mut self.validations, at, count);
        insert_matrix_cols(&mut self.notes, at, count);
        self.col_widths.splice(at..at, std::iter::repeat_n(COL_WIDTH, count));
        self.cols += count;
        self.shift_col_metadata(at, count as isize);
    }

    pub fn delete_cols(&mut self, at: usize, count: usize) {
        assert!(at <= self.cols && count <= self.cols - at);
        if count == 0 { return; }
        let end = at + count;
        self.shift_rich_text(false, at, -(count as isize));
        delete_matrix_cols(&mut self.data, at, end);
        delete_matrix_cols(&mut self.formulas, at, end);
        delete_matrix_cols(&mut self.text, at, end);
        delete_matrix_cols(&mut self.formats, at, end);
        delete_matrix_cols(&mut self.styles, at, end);
        delete_matrix_cols(&mut self.borders, at, end);
        delete_matrix_cols(&mut self.cell_protections, at, end);
        delete_matrix_cols(&mut self.validations, at, end);
        delete_matrix_cols(&mut self.notes, at, end);
        self.col_widths.drain(at..end);
        self.cols -= count;
        self.shift_col_metadata(at, -(count as isize));
    }

    fn shift_row_metadata(&mut self, at: usize, delta: isize) {
        let shift = |value: &mut usize| {
            if *value >= at { *value = value.checked_add_signed(delta).unwrap_or(at); }
        };
        shift(&mut self.selected_row); shift(&mut self.sel_end_row);
        *self.hidden_rows = shift_set(&self.hidden_rows, at, delta);
        *self.hidden_rows_manual = shift_set(&self.hidden_rows_manual, at, delta);
        self.row_breaks = shift_breaks(&self.row_breaks, at, delta);
        // (row, col, rowspan, colspan): only the anchor row moves. Shifting
        // field 2 as if it were an end row stretched every merge below an
        // inserted row.
        for range in &mut self.merges { shift(&mut range.0); }
        for rule in &mut self.cond_rules { shift(&mut rule.range.0); shift(&mut rule.range.2); }
        for chart in &mut self.charts {
            shift(&mut chart.anchor.0); shift(&mut chart.cat.0); shift(&mut chart.cat.2);
            shift(&mut chart.val.0); shift(&mut chart.val.2);
            for series in &mut chart.series {
                shift(&mut series.cat.0); shift(&mut series.cat.2);
                shift(&mut series.val.0); shift(&mut series.val.2);
            }
        }
        for pivot in &mut self.pivot_tables {
            shift(&mut pivot.source_range.0); shift(&mut pivot.source_range.2);
            shift(&mut pivot.target_cell.0);
        }
        if let Some(area) = &mut self.print_area { shift(&mut area.0); shift(&mut area.2); }
        if let Some(titles) = &mut self.print_title_rows { shift(&mut titles.0); shift(&mut titles.1); }
        // The filter range moves with its rows (TBL-007 will own general
        // range transforms; this matches what cond rules already do). The
        // derived hidden rows are recomputed by the controller op, not
        // shifted here.
        if let Some(def) = &mut self.filter {
            if let Some(range) = &mut def.range { shift(&mut range.0); shift(&mut range.2); }
        }
    }

    fn shift_col_metadata(&mut self, at: usize, delta: isize) {
        let shift = |value: &mut usize| {
            if *value >= at { *value = value.checked_add_signed(delta).unwrap_or(at); }
        };
        shift(&mut self.selected_col); shift(&mut self.sel_end_col);
        *self.hidden_cols = shift_set(&self.hidden_cols, at, delta);
        self.col_breaks = shift_breaks(&self.col_breaks, at, delta);
        for range in &mut self.merges { shift(&mut range.1); }
        for rule in &mut self.cond_rules { shift(&mut rule.range.1); shift(&mut rule.range.3); }
        for chart in &mut self.charts {
            shift(&mut chart.anchor.1); shift(&mut chart.cat.1); shift(&mut chart.val.1);
            for series in &mut chart.series { shift(&mut series.cat.1); shift(&mut series.val.1); }
        }
        for pivot in &mut self.pivot_tables {
            shift(&mut pivot.source_range.1); shift(&mut pivot.source_range.3);
            shift(&mut pivot.target_cell.1);
            for field in &mut pivot.row_fields { shift(&mut field.col_index); }
            for field in &mut pivot.col_fields { shift(&mut field.col_index); }
            for field in &mut pivot.data_fields { shift(&mut field.col_index); }
        }
        if let Some(area) = &mut self.print_area { shift(&mut area.1); shift(&mut area.3); }
        if let Some(titles) = &mut self.print_title_cols { shift(&mut titles.0); shift(&mut titles.1); }
        if let Some(def) = &mut self.filter {
            if let Some(range) = &mut def.range { shift(&mut range.1); shift(&mut range.3); }
            for criterion in &mut def.columns { shift(&mut criterion.col); }
        }
    }

    /// Whether `row` should be skipped by rendering/hit-testing — hidden
    /// either by the active filter or by a manual hide.
    pub fn is_row_hidden(&self, row: usize) -> bool {
        self.hidden_rows.contains(&row) || self.hidden_rows_manual.contains(&row)
    }

    /// Re-derive `hidden_rows` from the explicit filter definition, if
    /// any. Manual hides are untouched. Called after every authorized
    /// cell/row change lands (controller ops recompute inside the same
    /// op application, so undo restores definition and visibility
    /// together) and after import sets a definition.
    pub fn recompute_filter(&mut self) {
        if let Some(def) = &self.filter {
            *self.hidden_rows = def.derive_hidden(self);
        }
    }

    /// Whether `col` should be skipped by rendering/hit-testing.
    pub fn is_col_hidden(&self, col: usize) -> bool {
        self.hidden_cols.contains(&col)
    }

    /// Collapse the selection to a single cell.
    pub fn select_cell(&mut self, r: usize, c: usize) {
        self.selected_row = r;
        self.selected_col = c;
        self.sel_end_row = r;
        self.sel_end_col = c;
    }

    /// Extend the selection rectangle from the anchor to (r, c).
    pub fn extend_selection(&mut self, r: usize, c: usize) {
        self.sel_end_row = r;
        self.sel_end_col = c;
    }

    /// Normalized selection rectangle: (row0, col0, row1, col1), inclusive.
    pub fn selection_rect(&self) -> (usize, usize, usize, usize) {
        (
            self.selected_row.min(self.sel_end_row),
            self.selected_col.min(self.sel_end_col),
            self.selected_row.max(self.sel_end_row).min(self.rows.saturating_sub(1)),
            self.selected_col.max(self.sel_end_col).min(self.cols.saturating_sub(1)),
        )
    }

    /// True when more than one cell is selected.
    pub fn has_range_selection(&self) -> bool {
        self.selected_row != self.sel_end_row || self.selected_col != self.sel_end_col
    }

    /// Sum/avg/count over numeric cells in the selection. Formula cells
    /// count through their displayed value when it parses as a number.
    /// Over the cells a person can see: rows filtered out or hidden, and
    /// hidden columns, don't count, as in Excel and Sheets.
    pub fn selection_stats(&self) -> SelectionStats {
        let (r0, c0, r1, c1) = self.selection_rect();
        let (mut count, mut values) = (0usize, 0usize);
        let (mut sum, mut min, mut max) = (0f64, f64::INFINITY, f64::NEG_INFINITY);
        for r in (r0..=r1).filter(|&r| !self.is_row_hidden(r)) {
            for c in (c0..=c1).filter(|&c| !self.is_col_hidden(c)) {
                let text = self.cell(r, c).trim();
                if !text.is_empty() {
                    values += 1;
                }
                if let Ok(v) = text.parse::<f64>() {
                    count += 1;
                    sum += v;
                    min = min.min(v);
                    max = max.max(v);
                }
            }
        }
        let avg = if count > 0 { sum / count as f64 } else { 0.0 };
        if count == 0 {
            (min, max) = (0.0, 0.0);
        }
        SelectionStats { count, sum, avg, min, max, values }
    }

    /// The distinct values in column `col` over the rows holding anything,
    /// numbers in numeric order before text in case-insensitive order,
    /// blanks last: the column menu's filter list.
    pub fn column_values(&self, col: usize) -> Vec<ColumnValue> {
        // (value as shown, the cell's own value to order by)
        let mut out: Vec<(ColumnValue, String)> = Vec::new();
        for r in (0..self.rows).filter(|&r| (0..self.cols).any(|c| !self.cell(r, c).is_empty())) {
            let raw = self.cell(r, col).trim().to_string();
            let text = self.formats[r][col].format(&raw);
            let shown = !self.is_row_hidden(r);
            match out.iter_mut().find(|(v, _)| v.text == text) {
                Some((v, _)) => {
                    v.rows += 1;
                    v.shown |= shown;
                }
                None => out.push((ColumnValue { text, rows: 1, shown }, raw)),
            }
        }
        // Ordered by the value, not how it's shown: $1,234.50 after 15.3%.
        let key = |raw: &String| (raw.is_empty(), raw.parse::<f64>().is_err(), raw.to_lowercase());
        out.sort_by(|(_, a), (_, b)| match (a.parse::<f64>(), b.parse::<f64>()) {
            (Ok(x), Ok(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
            _ => key(a).cmp(&key(b)),
        });
        out.into_iter().map(|(v, _)| v).collect()
    }

    /// The status-bar text for a range selection: the range, then the quick
    /// summary when it holds numbers ("A1:B2  ·  Sum 3  ·  Avg 1.50  ·  Min
    /// 1  ·  Max 2  ·  Count 2"). Empty for a single cell.
    pub fn selection_status(&self) -> String {
        if !self.has_range_selection() {
            return String::new();
        }
        let fmt = |v: f64| {
            if v.fract() == 0.0 && v.abs() < 1e15 { format!("{}", v as i64) } else { format!("{v:.2}") }
        };
        let (r0, c0, r1, c1) = self.selection_rect();
        let range = format!("{}{}:{}{}", col_label(c0), r0 + 1, col_label(c1), r1 + 1);
        let stats = self.selection_stats();
        if stats.count == 0 {
            return range;
        }
        format!(
            "{}  ·  Sum {}  ·  Avg {}  ·  Min {}  ·  Max {}  ·  Count {}",
            range,
            fmt(stats.sum),
            fmt(stats.avg),
            fmt(stats.min),
            fmt(stats.max),
            stats.count
        )
    }

    /// The cell's displayed value: read-only projection text for render,
    /// stats, filters and copy. The editable input (formula-preserving)
    /// lives in the engine; see `WorkbookState::cell_input` and
    /// `TablesEngine::input_at`. Never write this text back as input.
    pub fn cell(&self, r: usize, c: usize) -> &str {
        if r < self.rows && c < self.cols { &self.data[r][c] } else { "" }
    }

    /// Last row and column holding a value, or `None` for an empty sheet.
    /// This is the extent LibreOffice prints (and the render lab crops
    /// our grid to, so both show the same cells).
    pub fn used_extent(&self) -> Option<(usize, usize)> {
        let mut extent: Option<(usize, usize)> = None;
        let mut grow = |r: usize, c: usize| {
            let (er, ec) = extent.unwrap_or((0, 0));
            extent = Some((er.max(r), ec.max(c)));
        };
        for (r, row) in self.data.iter().enumerate() {
            if let Some(c) = row.iter().rposition(|v| !v.is_empty()) {
                grow(r, c);
            }
        }
        // A merged block is printed whole even where only its anchor holds
        // a value (render lab `tables/merged`: one value, A1:C2).
        for &(r, c, rs, cs) in &self.merges {
            grow(r + rs.max(1) - 1, c + cs.max(1) - 1);
        }
        // So is a chart, over the cells it floats above.
        for chart in &self.charts {
            let (r, c) = self.chart_extent(chart);
            grow(r, c);
        }
        extent
    }

    /// [`used_extent`](Self::used_extent), widened to the empty cells past
    /// it that draw a fill or a border, by Calc's rules (`ScTable::
    /// GetPrintArea`): a box's empty last row prints, but formatting that
    /// runs on alike for `PAINTED_ROWS_STOP` rows or `PAINTED_COLS_STOP`
    /// columns past the data is a formatted row or column, not content.
    pub fn painted_extent(&self) -> Option<(usize, usize)> {
        const PAINTED_ROWS_STOP: usize = 84;
        const PAINTED_COLS_STOP: usize = 30;
        let used = self.used_extent();
        let look = |r: usize, c: usize| {
            let b = &self.borders[r][c];
            (self.styles[r][c].fill, &b.top, &b.bottom, &b.left, &b.right)
        };
        let none = &BorderStyle::None;
        let nothing = (None, none, none, none, none);
        // Each column's last painted row.
        let last_painted: Vec<Option<usize>> = (0..self.cols)
            .map(|c| {
                if self.is_col_hidden(c) {
                    return None;
                }
                let last_data = (0..self.rows).rposition(|r| !self.data[r][c].is_empty()).unwrap_or(0);
                let (mut r, mut last) = (last_data, None);
                while r < self.rows {
                    let here = look(r, c);
                    let end = (r..self.rows).take_while(|&k| look(k, c) == here).last().unwrap_or(r);
                    if end - r.max(last_data) >= PAINTED_ROWS_STOP {
                        break;
                    }
                    if here != nothing {
                        last = Some(end);
                    }
                    r = end + 1;
                }
                last
            })
            .collect();
        let data_cols = used.map_or(0, |(_, c)| c + 1);
        let alike = |a: usize, b: usize| (0..self.rows).all(|r| look(r, a) == look(r, b));
        let mut col_end = self.cols;
        let mut c = data_cols;
        while c < self.cols {
            let end = (c + 1..self.cols).take_while(|&k| alike(c, k)).last().unwrap_or(c);
            if end + 1 - c >= PAINTED_COLS_STOP {
                col_end = c;
                break;
            }
            c = end + 1;
        }
        last_painted[..col_end]
            .iter()
            .enumerate()
            .filter_map(|(c, r)| r.map(|r| (r, c)))
            .fold(used, |extent, (r, c)| Some(extent.map_or((r, c), |(er, ec)| (er.max(r), ec.max(c)))))
    }

    /// [`painted_extent`](Self::painted_extent), widened to the last column any
    /// cell's text runs on into: Calc prints those empty columns too. A
    /// print area is not widened (it cuts the text at its edge), and text in
    /// a frozen column widens only as far as the pane it is drawn in.
    /// `text_width(r, c)` is the width that cell's text needs, padding
    /// included, in pixels; it is asked only of a cell that may overflow.
    pub fn extent_with_overflow(&self, mut text_width: impl FnMut(usize, usize) -> f64) -> Option<(usize, usize)> {
        let (last_row, mut last_col) = self.painted_extent()?;
        if self.print_area.is_some() {
            return Some((last_row, last_col));
        }
        for r in (0..=last_row).filter(|&r| !self.is_row_hidden(r)) {
            // Only a row's last value has empty cells running to the edge.
            let Some(c) = self.data.get(r).and_then(|row| row.iter().rposition(|v| !v.is_empty())) else {
                continue;
            };
            let limit = if c < self.frozen_cols { self.frozen_cols - c - 1 } else { self.cols };
            let span = self.overflow_span(r, c, limit);
            // A number too wide for its cell shows ###, it does not run on.
            if span == 0 || self.is_col_hidden(c) || self.aligns_right(r, c) {
                continue;
            }
            let need = text_width(r, c);
            let mut covered = self.col_width(c);
            for k in (c + 1..=c + span).filter(|&k| !self.is_col_hidden(k)) {
                if covered >= need {
                    break;
                }
                covered += self.col_width(k);
                last_col = last_col.max(k);
            }
        }
        Some((last_row, last_col))
    }

    /// The last row and column a chart covers, from its anchor and pixel
    /// size over this sheet's row heights and column widths.
    pub fn chart_extent(&self, chart: &ChartSpec) -> (usize, usize) {
        let (ar, ac) = chart.anchor;
        let mut c = ac;
        let mut w = self.col_width(c);
        while w < chart.width_px && c + 1 < self.cols {
            c += 1;
            w += self.col_width(c);
        }
        let mut r = ar;
        let mut h = self.row_height(r);
        while h < chart.height_px && r + 1 < self.rows {
            r += 1;
            h += self.row_height(r);
        }
        (r, c)
    }

    /// The selection as drawn: `selection_rect` grown to take in every merged
    /// block it touches, as spreadsheets select a merge whole. The renderer
    /// and the fill-handle hit-test both use it, so the handle is pressed
    /// where it is drawn.
    pub fn selection_block(&self) -> (usize, usize, usize, usize) {
        let (mut r0, mut c0, mut r1, mut c1) = self.selection_rect();
        loop {
            let mut grew = false;
            for &(mr, mc, rs, cs) in &self.merges {
                let (er, ec) = (mr + rs.max(1) - 1, mc + cs.max(1) - 1);
                let touches = mr <= r1 && er >= r0 && mc <= c1 && ec >= c0;
                if touches && (mr < r0 || mc < c0 || er > r1 || ec > c1) {
                    (r0, c0, r1, c1) = (r0.min(mr), c0.min(mc), r1.max(er), c1.max(ec));
                    grew = true;
                }
            }
            if !grew {
                return (r0, c0, r1, c1);
            }
        }
    }

    /// Fit the rows the file asks to be fitted (`fit_rows`) whose text
    /// cannot wrap, as Calc does on open: one line of the largest font in
    /// the row, never under its standard row (`calc_optimal_row_px`). A
    /// row with a wrapped cell, or one whose text has a line break, needs
    /// the text measured, which only the grid's font stack can do, so it
    /// is left in `fit_rows` for the grid to fit; so is an empty row,
    /// which keeps its stored height, and a cell in a multi-row merge,
    /// which shares its height across rows. The fitted rows stay in
    /// `fit_rows` too: the grid fits them again on open and gets the same
    /// height. Without this, every consumer that doesn't open a window (the
    /// page model, headless conversion) sees the stored height Calc wrote
    /// at its last fit, 15.76 pt on hampshire's 11 pt rows where Calc fits
    /// 13.8 pt (#2922).
    ///
    /// From row `CALC_ODS_OPTIMAL_ROW_LIMIT` on, Calc's ODS import keeps a
    /// stored height (`has_stored_height`), so such a row is removed from
    /// `fit_rows` as well, or the grid would refit it. A row with no stored
    /// height is fitted wherever it is. Every row with a stored height and
    /// no fit to come is recorded in `kept_rows`.
    pub fn fit_unwrapped_rows(&mut self, has_stored_height: impl Fn(usize) -> bool) {
        self.fit_rows.retain(|&r| r < CALC_ODS_OPTIMAL_ROW_LIMIT || !has_stored_height(r));
        self.kept_rows = (0..self.rows).filter(|&r| has_stored_height(r) && !self.fit_rows.contains(&r)).collect();
        let mut rows: Vec<usize> = self
            .fit_rows
            .iter()
            .copied()
            .filter(|&r| r < self.rows)
            .collect();
        rows.sort_unstable();
        for r in rows {
            let mut need = 0.0_f64;
            let mut wraps = false;
            for c in 0..self.cols {
                if self.cell(r, c).is_empty() {
                    continue;
                }
                // A multi-row merge shares its height across its rows.
                if self.merge_covering(r, c).is_some_and(|(mr, mc, rs, _)| rs != 1 || mr != r || mc != c) {
                    continue;
                }
                let style = &self.styles[r][c];
                // Text with a line break of its own is several lines even
                // unwrapped, and needs measuring like a wrapped cell.
                if style.wrap || self.cell(r, c).contains('\n') {
                    wraps = true;
                    break;
                }
                need = need.max(calc_optimal_row_px(style.font_size.unwrap_or(self.default_font_size)));
            }
            if !wraps && need > 0.0 {
                self.row_heights[r] = need;
            }
        }
    }

    /// The merged block `(row, col, rowspan, colspan)` covering cell
    /// (`r`, `c`), if any. The first cell is the block's anchor: it holds
    /// the value and is drawn across the whole block.
    pub fn merge_covering(&self, r: usize, c: usize) -> Option<(usize, usize, usize, usize)> {
        self.merges
            .iter()
            .copied()
            .find(|&(mr, mc, rs, cs)| (mr..mr + rs.max(1)).contains(&r) && (mc..mc + cs.max(1)).contains(&c))
    }

    /// Where the cell's value sits across its cell: its own alignment, or
    /// for `General` the spreadsheet rule, numbers (and dates, which are
    /// numbers) right and text left. Never `General`.
    pub fn resolved_h_align(&self, r: usize, c: usize) -> crate::style::HAlign {
        use crate::style::HAlign;
        let own = if r < self.rows && c < self.cols { self.styles[r][c].h_align } else { HAlign::General };
        match own {
            HAlign::General if self.aligns_right(r, c) => HAlign::Right,
            HAlign::General => HAlign::Left,
            other => other,
        }
    }

    /// How many columns to the right of `(r, c)` its text may spill into:
    /// the run of empty, unmerged cells that follows it, as spreadsheets
    /// let a left-aligned label overflow rather than cut it off. Zero for
    /// anything that must stay in its cell: an empty or merged cell,
    /// wrapped text, a number (which shows ### instead), or text aligned
    /// other than left. `limit` bounds the scan (the visible columns).
    pub fn overflow_span(&self, r: usize, c: usize, limit: usize) -> usize {
        use crate::style::HAlign;
        if r >= self.rows || c >= self.cols || self.cell(r, c).is_empty() || self.styles[r][c].wrap
            || self.merge_covering(r, c).is_some() || self.resolved_h_align(r, c) != HAlign::Left
        {
            return 0;
        }
        let end = self.cols.min(c + 1 + limit);
        (c + 1..end)
            .take_while(|&n| self.cell(r, n).is_empty() && self.merge_covering(r, n).is_none())
            .count()
    }

    /// The column left of `first`, and not left of `from`, whose text in row
    /// `r` runs on into `first`: a printed page or a scrolled view that
    /// starts there draws its end. A hidden column's text runs nowhere.
    pub fn overflow_source(&self, r: usize, first: usize, from: usize) -> Option<usize> {
        let c = (from..first)
            .rev()
            .find(|&c| !self.cell(r, c).is_empty())
            .filter(|&c| !self.is_col_hidden(c))?;
        (self.overflow_span(r, c, first - c) == first - c).then_some(c)
    }

    /// Whether the value is a number under the "General" alignment rule
    /// (numbers right, text left).
    pub fn aligns_right(&self, r: usize, c: usize) -> bool {
        let raw = self.cell(r, c).trim();
        let text = r < self.rows
            && c < self.cols
            && (self.text[r][c] || self.formats[r][c].kind == suite_common_core::format::NumberFormatKind::Text);
        !text && !raw.is_empty() && raw.parse::<f64>().is_ok_and(f64::is_finite)
    }

    pub fn cell_mut(&mut self, r: usize, c: usize) -> &mut String {
        &mut self.data[r][c]
    }

    pub fn is_formula(&self, r: usize, c: usize) -> bool {
        r < self.rows && c < self.cols && self.formulas[r][c]
    }

    /// The chart on this sheet that covers cell (`row`, `col`): the topmost,
    /// that is the last drawn, when several overlap it.
    pub fn chart_at_cell(&self, row: usize, col: usize) -> Option<usize> {
        self.charts.iter().rposition(|c| c.covers_cell(self, row, col))
    }

    pub fn col_width(&self, c: usize) -> f64 {
        if c < self.col_widths.len() { self.col_widths[c] } else { COL_WIDTH }
    }

    pub fn set_col_width(&mut self, c: usize, w: f64) {
        if c < self.col_widths.len() { self.col_widths[c] = w.clamp(30.0, 500.0); }
    }

    pub fn row_height(&self, r: usize) -> f64 {
        if r < self.row_heights.len() { self.row_heights[r] } else { ROW_HEIGHT }
    }

    pub fn set_row_height(&mut self, r: usize, h: f64) {
        if r < self.row_heights.len() { self.row_heights[r] = h.clamp(12.0, 300.0); }
    }

    pub fn toggle_sort(&mut self, col: usize) {
        use SortDirection::*;
        let new_dir = match self.sorted_col {
            Some((c, Ascending)) if c == col => Descending,
            Some((c, Descending)) if c == col => { self.sorted_col = None; return; }
            _ => Ascending,
        };
        self.sorted_col = Some((col, new_dir));
        let mut indices: Vec<usize> = (0..self.rows).collect();
        indices.sort_by(|&a, &b| {
            let va = self.data[a][col].parse::<f64>().ok().unwrap_or(0.0);
            let vb = self.data[b][col].parse::<f64>().ok().unwrap_or(0.0);
            if new_dir == Ascending { va.partial_cmp(&vb).unwrap_or(std::cmp::Ordering::Equal) }
            else { vb.partial_cmp(&va).unwrap_or(std::cmp::Ordering::Equal) }
        });
        let old = std::mem::take(&mut self.data);
        self.data = indices.iter().map(|&old_r| old[old_r].clone()).collect();
        // A value's text flag goes with it.
        let old = std::mem::take(&mut self.text);
        self.text = indices.iter().map(|&old_r| old[old_r].clone()).collect();
    }

    pub fn toggle_merge(&mut self) {
        let r = self.selected_row; let c = self.selected_col;
        let pos = self.merges.iter().position(|&(mr, mc, _, _)| mr == r && mc == c);
        if let Some(p) = pos { self.merges.remove(p); }
        else { self.merges.push((r, c, 2, 2)); }
    }

    #[allow(clippy::needless_range_loop)]
    pub fn sync_from_engine_at(&mut self, engine: &TablesEngine, sheet: usize) {
        for r in 0..self.rows {
            for c in 0..self.cols {
                self.data[r][c] = engine.cell_at(sheet, r, c);
                self.formulas[r][c] = engine.has_formula_at(sheet, r, c);
                self.text[r][c] = engine.is_text_at(sheet, r, c);
            }
        }
    }

    /// Re-read this sheet's values from the engine's active sheet: for a
    /// freshly loaded sheet right after its `set_active_sheet`, and
    /// anywhere else the sheet is known to be active. Prefer
    /// [`Self::sync_from_engine_at`] with an explicit sheet — and
    /// `WorkbookState::sync_all_sheets` after any engine write — so a
    /// formula on another sheet follows its precedent in the same
    /// operation, not when that sheet is next visited.
    pub fn sync_from_engine(&mut self, engine: &TablesEngine) {
        self.sync_from_engine_at(engine, engine.active_sheet());
    }
}

#[cfg(test)]
mod filter_tests {
    use super::*;
    use std::collections::HashSet;

    fn col(col: usize, hidden: &[&str]) -> FilterColumn {
        FilterColumn { col, hidden: hidden.iter().map(|s| s.to_string()).collect() }
    }

    /// #1994 made the blank-row check lazy; what it decides must not move.
    #[test]
    fn a_filter_hides_matching_rows_and_never_a_blank_one() {
        let mut s = SheetModel::new("t", 6, 4, 0);
        // Row 0 header; row 1 "a"; row 2 blank everywhere; row 3 data only
        // past the criterion column; row 4 "b"; row 5 "a" with a lead blank.
        s.data[0][1] = "Kind".into();
        s.data[1][1] = "a".into();
        s.data[3][3] = "x".into();
        s.data[4][1] = "b".into();
        s.data[5][1] = "a".into();
        s.data[5][3] = "y".into();
        let ranged = FilterDef { range: Some((0, 0, 5, 3)), columns: vec![col(1, &["a", ""])] };
        let hidden = ranged.derive_hidden(&s);
        // Row 3 has data, its criterion cell is blank and blanks are hidden;
        // row 2 is blank everywhere and stays; the header is never hidden.
        assert_eq!(hidden, HashSet::from([1, 3, 5]));
        let rangeless = FilterDef { range: None, columns: vec![col(1, &["Kind"])] };
        assert_eq!(rangeless.derive_hidden(&s), HashSet::from([0]));
        // A criterion with nothing hidden, or past the last column, hides nothing.
        let idle = FilterDef { range: Some((0, 0, 5, 3)), columns: vec![col(1, &[]), col(9, &["a"])] };
        assert!(idle.derive_hidden(&s).is_empty());
    }

    #[test]
    fn distinct_values_keep_first_seen_order_and_skip_blank_rows() {
        let mut s = SheetModel::new("t", 7, 3, 0);
        for (r, v) in [(0, "Head"), (1, "b"), (2, "a"), (3, "b"), (5, ""), (6, "c")] {
            s.data[r][0] = v.into();
        }
        // Row 5 has data elsewhere, so its blank value is listed; row 4 is
        // blank everywhere and is not.
        s.data[5][2] = "z".into();
        let def = FilterDef { range: Some((0, 0, 6, 2)), columns: Vec::new() };
        assert_eq!(def.distinct_values(&s, 0), vec!["b", "a", "", "c"]);
        assert!(def.distinct_values(&s, 7).is_empty());
        let header_only = FilterDef { range: Some((0, 0, 0, 2)), columns: Vec::new() };
        assert!(header_only.distinct_values(&s, 0).is_empty());
    }
}

#[cfg(test)]
mod used_extent_tests {
    use super::*;

    #[test]
    fn the_name_box_takes_a_cell_or_a_range_either_way_round() {
        assert_eq!(parse_cell_or_range("B2"), Some((1, 1, 1, 1)));
        assert_eq!(parse_cell_or_range("A1:C3"), Some((0, 0, 2, 2)));
        assert_eq!(parse_cell_or_range("c3:a1"), Some((0, 0, 2, 2)));
        assert_eq!(parse_cell_or_range("Total"), None);
    }

    #[test]
    fn numbers_align_right_and_text_left() {
        let mut s = SheetModel::new("t", 4, 4, 0);
        s.data[0][0] = "12.5".into();
        s.data[0][1] = "-3".into();
        s.data[0][2] = "abc".into();
        s.data[0][3] = "12".into();
        s.formats[0][3] = suite_common_core::format::NumberFormat::new(suite_common_core::format::NumberFormatKind::Text);
        assert!(s.aligns_right(0, 0) && s.aligns_right(0, 1));
        assert!(!s.aligns_right(0, 2), "text stays left");
        assert!(!s.aligns_right(0, 3), "a number formatted as text is text");
        assert!(!s.aligns_right(1, 0), "empty");
        use crate::style::HAlign;
        assert_eq!(s.resolved_h_align(0, 0), HAlign::Right);
        assert_eq!(s.resolved_h_align(0, 2), HAlign::Left);
        s.styles[0][0].h_align = HAlign::Center;
        s.styles[0][2].h_align = HAlign::Right;
        assert_eq!(s.resolved_h_align(0, 0), HAlign::Center, "an explicit alignment wins");
        assert_eq!(s.resolved_h_align(0, 2), HAlign::Right);
    }

    /// Calc prints a box's empty last row and column, but not a fill that
    /// runs on down or across the sheet.
    #[test]
    fn painted_empty_cells_past_the_data_print() {
        use crate::style::Rgb;
        let mut s = SheetModel::new("t", 200, 60, 0);
        s.data[1][1] = "Contents".into();
        assert_eq!(s.painted_extent(), Some((1, 1)));
        s.borders[3][1].bottom = BorderStyle::Solid;
        s.styles[0][2].fill = Some(Rgb(1, 2, 3));
        assert_eq!(s.painted_extent(), Some((3, 2)));
        assert_eq!(s.used_extent(), Some((1, 1)), "nothing new holds a value");
        for row in &mut s.styles[10..100] {
            row[1].fill = Some(Rgb(1, 2, 3));
        }
        assert_eq!(s.painted_extent(), Some((3, 2)), "a filled column");
        for style in &mut s.styles[0][5..40] {
            style.fill = Some(Rgb(1, 2, 3));
        }
        assert_eq!(s.painted_extent(), Some((3, 2)), "a filled row");
        assert_eq!(SheetModel::new("t", 5, 5, 0).painted_extent(), None);
    }

    #[test]
    fn overflowing_text_widens_the_printed_range() {
        let mut s = SheetModel::new("t", 4, 10, 0);
        s.data[0][0] = "label".into();
        s.data[1][1] = "a long link".into();
        let width = s.col_width(1);
        assert_eq!(s.extent_with_overflow(|_, _| width), Some((1, 1)), "text that fits");
        assert_eq!(s.extent_with_overflow(|r, _| if r == 1 { width * 2.5 } else { 0.0 }), Some((1, 3)));
        assert_eq!(s.extent_with_overflow(|_, _| 1e9), Some((1, 9)), "never past the sheet");
        s.styles[1][1].wrap = true;
        assert_eq!(s.extent_with_overflow(|r, _| if r == 1 { 1e9 } else { 0.0 }), Some((1, 1)), "wrapped text stays in its cell");
    }

    /// Calc widens only the automatic used range: a print area cuts the text
    /// at its edge.
    #[test]
    fn a_print_area_is_not_widened() {
        let mut s = SheetModel::new("t", 4, 10, 0);
        s.data[1][1] = "a long link".into();
        s.print_area = Some((0, 0, 1, 1));
        assert_eq!(s.extent_with_overflow(|_, _| 1e9), Some((1, 1)));
    }

    /// Text is drawn only up to the edge of the frozen pane it is in.
    #[test]
    fn overflow_from_a_frozen_column_stops_at_the_pane_edge() {
        let mut s = SheetModel::new("t", 4, 10, 0);
        s.data[1][0] = "a long title".into();
        s.frozen_cols = 1;
        assert_eq!(s.extent_with_overflow(|_, _| 1e9), Some((1, 0)));
        s.frozen_cols = 3;
        assert_eq!(s.extent_with_overflow(|_, _| 1e9), Some((1, 2)));
    }

    /// Calc shows ### for a number too wide for its cell, however aligned.
    #[test]
    fn a_left_aligned_number_does_not_widen_the_range() {
        let mut s = SheetModel::new("t", 4, 10, 0);
        s.data[0][0] = "123456789012345".into();
        s.styles[0][0].h_align = crate::style::HAlign::Left;
        assert_eq!(s.extent_with_overflow(|_, _| 1e9), Some((0, 0)));
    }

    #[test]
    fn a_merge_extends_the_used_range_and_covers_its_block() {
        let mut s = SheetModel::new("t", 10, 10, 0);
        s.data[0][0] = "Merged".into();
        s.merges.push((0, 0, 2, 3)); // A1:C2
        assert_eq!(s.used_extent(), Some((1, 2)));
        assert_eq!(s.merge_covering(1, 2), Some((0, 0, 2, 3)));
        assert_eq!(s.merge_covering(0, 0), Some((0, 0, 2, 3)));
        assert_eq!(s.merge_covering(2, 0), None);
        assert_eq!(s.merge_covering(0, 3), None);
        // Selecting the anchor selects the whole block.
        s.select_cell(0, 0);
        assert_eq!(s.selection_block(), (0, 0, 1, 2));
        s.select_cell(5, 5);
        assert_eq!(s.selection_block(), (5, 5, 5, 5));
    }

    #[test]
    fn a_chart_extends_the_used_range_over_the_cells_it_covers() {
        let mut s = SheetModel::new("t", 40, 20, 0);
        s.data[0][0] = "x".into();
        let chart = ChartSpec {
            kind: ChartKind::Bar,
            title: String::new(),
            x_axis_title: None,
            y_axis_title: None,
            legend_position: LegendPosition::Right,
            series: Vec::new(),
            cat: (0, 0, 3),
            val: (0, 1, 3),
            anchor: (1, 3),
            width_px: COL_WIDTH * 2.5,
            height_px: ROW_HEIGHT * 4.0,
        };
        // Three columns cover 2.5 widths; four rows exactly cover four heights.
        assert_eq!(s.chart_extent(&chart), (4, 5));
        s.charts.push(chart);
        assert_eq!(s.used_extent(), Some((4, 5)));
    }

    #[test]
    fn value_axes_use_round_steps_with_headroom() {
        assert_eq!(nice_axis(9.0), (10.0, 1.0));
        assert_eq!(nice_axis(10.0), (12.0, 2.0));
        assert_eq!(nice_axis(47.0), (50.0, 5.0));
        assert_eq!(nice_axis(0.8), (0.9, 0.1));
        assert_eq!(nice_axis(0.0), (1.0, 0.2));
    }

    #[test]
    fn chart_points_pair_categories_with_numeric_values() {
        let mut s = SheetModel::new("t", 10, 5, 0);
        for (i, (k, v)) in [("Q1", "3"), ("Q2", "7"), ("Q3", "n/a"), ("Q4", "9")].iter().enumerate() {
            s.data[i][0] = (*k).into();
            s.data[i][1] = (*v).into();
        }
        let chart = ChartSpec {
            kind: ChartKind::Bar,
            title: String::new(),
            x_axis_title: None,
            y_axis_title: None,
            legend_position: LegendPosition::Right,
            series: Vec::new(),
            cat: (0, 0, 3),
            val: (0, 1, 3),
            anchor: (0, 3),
            width_px: 100.0,
            height_px: 100.0,
        };
        assert_eq!(
            chart.points(&s),
            vec![("Q1".into(), 3.0), ("Q2".into(), 7.0), ("Q3".into(), 0.0), ("Q4".into(), 9.0)]
        );
    }

    #[test]
    fn empty_sheet_has_no_extent() {
        assert_eq!(SheetModel::new("t", 5, 5, 0).used_extent(), None);
    }

    #[test]
    fn extent_is_last_row_and_last_column_independently() {
        let mut s = SheetModel::new("t", 10, 10, 0);
        s.data[4][1] = "a".into();
        s.data[2][6] = "b".into();
        assert_eq!(s.used_extent(), Some((4, 6)));
    }
}

#[cfg(test)]
mod selection_tests {
    /// A sheet that turns its headings off (#3304) starts its cells at the
    /// widget's edge, and has no heading to hit.
    #[test]
    fn a_sheet_without_headings_starts_at_the_edge() {
        let mut s = SheetModel::new("S", 3, 3, 0);
        s.show_headings = false;
        assert_eq!(col_x(0, 0.0, &s), 0.0);
        assert_eq!(row_y(0, 0.0, &s), 0.0);
        assert_eq!(col_at(1.0, 0.0, &s), Some(0));
        assert_eq!(row_at(1.0, 0.0, &s), Some(0));
        assert_eq!(hit_col_divider(COL_WIDTH, 0.0, 0.0, &s), None);
        assert_eq!(hit_row_divider(0.0, ROW_HEIGHT, 0.0, &s), None);
        assert_eq!(visible_cols(0.0, COL_WIDTH * 2.0, &s)[0], (0, 0.0));
        s.show_headings = true;
        assert_eq!(col_x(0, 0.0, &s), ROW_HEADER_WIDTH);
        assert_eq!(row_y(0, 0.0, &s), COL_HEADER_HEIGHT);
    }

    use super::*;

    fn sheet() -> SheetModel {
        let mut s = SheetModel::new("t", 10, 10, 0);
        s.data[1][1] = "10".into();
        s.data[1][2] = "20".into();
        s.data[2][1] = "x".into();
        s.data[2][2] = " 30 ".into();
        s
    }

    #[test]
    fn structural_row_edits_preserve_parallel_cell_state_and_ranges() {
        let mut s = sheet();
        s.formulas[1][1] = true;
        s.formats[1][1] = NumberFormat::new(suite_common_core::format::NumberFormatKind::Percent(1));
        s.merges.push((1, 1, 2, 2));
        s.cond_rules.push(CondRule {
            range: (1, 1, 2, 2), op: CondOp::Greater, value: 1.0, value2: 0.0,
            fill: "ff0000".into(), priority: 1,
        });
        s.select_cell(1, 1);
        s.insert_rows(1, 2);
        assert_eq!(s.rows, 12);
        assert_eq!(s.data[3][1], "10");
        assert!(s.formulas[3][1]);
        assert_eq!(s.merges[0], (3, 1, 2, 2), "the anchor moves; the span doesn't");
        assert_eq!(s.cond_rules[0].range, (3, 1, 4, 2));
        assert_eq!((s.selected_row, s.selected_col), (3, 1));
        // Remove the two rows just inserted at index 1, not the row the
        // value was shifted onto.
        s.delete_rows(1, 2);
        assert_eq!(s.rows, 10);
        assert_eq!(s.data[1][1], "10");
        assert!(s.formulas[1][1]);
    }

    #[test]
    fn structural_column_edits_shift_widths_and_chart_ranges() {
        let mut s = sheet();
        s.set_col_width(1, 140.0);
        s.charts.push(ChartSpec {
            kind: ChartKind::Line, title: String::new(), x_axis_title: None,
            y_axis_title: None, legend_position: LegendPosition::None,
            series: Vec::new(), cat: (0, 1, 3), val: (0, 2, 3), anchor: (0, 1),
            width_px: 300.0, height_px: 200.0,
        });
        s.insert_cols(1, 2);
        assert_eq!(s.cols, 12);
        assert_eq!(s.col_width(3), 140.0);
        assert_eq!(s.charts[0].anchor.1, 3);
        assert_eq!(s.charts[0].cat.1, 3);
        assert_eq!(s.charts[0].val.1, 4);
        s.delete_cols(2, 2);
        assert_eq!(s.charts[0].anchor.1, 1);
    }

    #[test]
    fn fill_handle_hit_test_centers_on_selection_corner() {
        let s = sheet();
        let (hx, hy) = fill_handle_center(2, 2, 0.0, 0.0, &s);
        assert!(hit_fill_handle(hx, hy, 2, 2, 0.0, 0.0, &s));
        assert!(hit_fill_handle(hx + FILL_HANDLE_HALF, hy - FILL_HANDLE_HALF, 2, 2, 0.0, 0.0, &s));
        assert!(!hit_fill_handle(hx + FILL_HANDLE_HALF + 1.0, hy, 2, 2, 0.0, 0.0, &s));
        assert!(!hit_fill_handle(hx, hy + FILL_HANDLE_HALF + 1.0, 2, 2, 0.0, 0.0, &s));
    }

    #[test]
    fn fill_handle_center_tracks_scroll_offset() {
        let s = sheet();
        let (x0, y0) = fill_handle_center(2, 2, 0.0, 0.0, &s);
        let (x1, y1) = fill_handle_center(2, 2, 20.0, 15.0, &s);
        assert_eq!(x1, x0 - 20.0);
        assert_eq!(y1, y0 - 15.0);
    }

    #[test]
    fn row_height_defaults_to_row_height_constant_and_is_settable() {
        let mut s = sheet();
        assert_eq!(s.row_height(0), ROW_HEIGHT);
        s.set_row_height(0, 60.0);
        assert_eq!(s.row_height(0), 60.0);
        assert_eq!(s.row_height(1), ROW_HEIGHT, "other rows unaffected");
    }

    #[test]
    fn row_height_clamps_to_a_sane_range() {
        let mut s = sheet();
        s.set_row_height(0, 1.0);
        assert_eq!(s.row_height(0), 12.0);
        s.set_row_height(0, 10_000.0);
        assert_eq!(s.row_height(0), 300.0);
    }

    #[test]
    fn hit_row_divider_finds_the_boundary_between_rows() {
        let s = sheet();
        // Row 0's default height is ROW_HEIGHT, so its bottom boundary
        // sits at COL_HEADER_HEIGHT + ROW_HEIGHT.
        let y = COL_HEADER_HEIGHT + ROW_HEIGHT;
        assert_eq!(hit_row_divider(ROW_HEADER_WIDTH / 2.0, y, 0.0, &s), Some(0));
        assert_eq!(hit_row_divider(ROW_HEADER_WIDTH / 2.0, y + ROW_HEIGHT / 2.0, 0.0, &s), None, "mid-row is no boundary");
    }

    #[test]
    fn hit_row_divider_outside_the_row_header_column_is_none() {
        let s = sheet();
        let y = COL_HEADER_HEIGHT + ROW_HEIGHT;
        assert_eq!(hit_row_divider(ROW_HEADER_WIDTH + 5.0, y, 0.0, &s), None);
    }

    /// Frozen panes stay put while the rest scrolls under them: row 0 and
    /// column 0 frozen, scrolled so the pane starts at E20 (as a saved
    /// `<pane topLeftCell="E20">` view asks).
    #[test]
    fn frozen_rows_and_columns_stay_put_while_the_rest_scrolls() {
        let mut s = SheetModel::new("f", 40, 10, 0);
        s.frozen_rows = 1;
        s.frozen_cols = 1;
        let (sx, sy) = scroll_to_top_left(19, 4, &s);
        assert_eq!((sx, sy), (3.0 * COL_WIDTH, 18.0 * ROW_HEIGHT));
        // Frozen: where they always are.
        assert_eq!(row_y(0, sy, &s), COL_HEADER_HEIGHT);
        assert_eq!(col_x(0, sx, &s), ROW_HEADER_WIDTH);
        // The scrolled pane starts right after them, at E20.
        assert_eq!(row_y(19, sy, &s), scrolled_top(&s));
        assert_eq!(col_x(4, sx, &s), scrolled_left(&s));
        assert_eq!(scrolled_top(&s), COL_HEADER_HEIGHT + ROW_HEIGHT);
        // Rows 1..19 and columns B..D are under the frozen band.
        assert!(row_on_screen(0, sy, &s) && row_on_screen(19, sy, &s));
        assert!(!row_on_screen(1, sy, &s) && !row_on_screen(18, sy, &s));
        assert!(col_on_screen(0, sx, &s) && col_on_screen(4, sx, &s) && !col_on_screen(3, sx, &s));
        // Clicks land on what is drawn there.
        let mid = |a: f64, b: f64| (a + b) / 2.0;
        let (x_a, x_e) = (mid(ROW_HEADER_WIDTH, scrolled_left(&s)), scrolled_left(&s) + 5.0);
        let (y_1, y_20) = (mid(COL_HEADER_HEIGHT, scrolled_top(&s)), scrolled_top(&s) + 5.0);
        assert_eq!(xy_to_cell(x_a, y_1, sx, sy, &s), Some((0, 0)));
        assert_eq!(xy_to_cell(x_e, y_20, sx, sy, &s), Some((4, 19)));
        assert_eq!(xy_to_cell(x_a, y_20, sx, sy, &s), Some((0, 19)));
        assert_eq!(xy_to_cell(x_e, y_1, sx, sy, &s), Some((4, 0)));
        // A resize handle sits on the drawn edge, not the unscrolled one.
        assert_eq!(hit_col_divider(scrolled_left(&s) + COL_WIDTH, 5.0, sx, &s), Some(4));
        assert_eq!(hit_row_divider(5.0, scrolled_top(&s) + ROW_HEIGHT, sy, &s), Some(19));
    }

    /// Arrowing past the bottom-right of the view scrolls just far enough to
    /// show the new cell; arrowing back above the scrolled pane scrolls up
    /// to it; frozen cells never scroll the view.
    #[test]
    fn the_active_cell_is_scrolled_into_view() {
        let mut s = SheetModel::new("v", 100, 30, 0);
        // A view showing 4 columns and 10 rows of cells past the headers.
        let view = (ROW_HEADER_WIDTH + 4.0 * COL_WIDTH, COL_HEADER_HEIGHT + 10.0 * ROW_HEIGHT);
        assert_eq!(scroll_into_view(3, 3, (0.0, 0.0), view, &s), (0.0, 0.0), "already on screen");
        assert_eq!(scroll_into_view(10, 4, (0.0, 0.0), view, &s), (COL_WIDTH, ROW_HEIGHT), "one past each edge");
        assert_eq!(scroll_into_view(2, 1, (5.0 * COL_WIDTH, 50.0 * ROW_HEIGHT), view, &s), (COL_WIDTH, 2.0 * ROW_HEIGHT));
        // Frozen row 0 and column 0: they never move the view, and the
        // scrolling pane's top edge is below them.
        s.frozen_rows = 1;
        s.frozen_cols = 1;
        let scrolled = (5.0 * COL_WIDTH, 50.0 * ROW_HEIGHT);
        assert_eq!(scroll_into_view(0, 0, scrolled, view, &s), scrolled);
        let (sx, sy) = scroll_into_view(1, 1, scrolled, view, &s);
        assert_eq!((sx, sy), (0.0, 0.0));
        assert_eq!(row_y(1, sy, &s), scrolled_top(&s), "row 2 lands just under the frozen row");
        // After a jump, the cell is on screen whatever the start.
        let (sx, sy) = scroll_into_view(80, 20, (0.0, 0.0), view, &s);
        assert!(row_y(80, sy, &s) >= scrolled_top(&s) && row_y(80, sy, &s) + ROW_HEIGHT <= view.1);
        assert!(col_x(20, sx, &s) >= scrolled_left(&s) && col_x(20, sx, &s) + COL_WIDTH <= view.0);
        let (mx, my) = max_scroll(view, &s);
        assert!(sx <= mx && sy <= my, "within the scrollable range");
    }

    #[test]
    fn accessible_bounds_follow_the_scroll_and_the_freeze() {
        let mut s = SheetModel::new("a", 10, 10, 0);
        s.frozen_cols = 1;
        s.set_row_height(1, 40.0);
        let cols = col_spans(3, 2.0 * COL_WIDTH, &s);
        assert_eq!(cols[0], (ROW_HEADER_WIDTH, COL_WIDTH), "frozen: unscrolled");
        assert_eq!(cols[1].0, ROW_HEADER_WIDTH + COL_WIDTH - 2.0 * COL_WIDTH, "scrolled off to the left");
        let rows = row_spans(3, 0.0, &s);
        assert_eq!(rows[1], (COL_HEADER_HEIGHT + ROW_HEIGHT, 40.0), "its own height");
        assert_eq!(rows[2].0, COL_HEADER_HEIGHT + ROW_HEIGHT + 40.0);
    }

    /// Without frozen panes, horizontal scrolling moves every column: the
    /// click handlers used to add the scroll to x and then pass the scroll
    /// again, so any scrolled click landed that far to the right.
    #[test]
    fn a_click_after_scrolling_right_lands_on_the_drawn_cell() {
        let s = SheetModel::new("s", 10, 10, 0);
        let x = col_x(3, 2.0 * COL_WIDTH, &s) + 5.0;
        assert_eq!(xy_to_cell(x, COL_HEADER_HEIGHT + 5.0, 2.0 * COL_WIDTH, 0.0, &s), Some((3, 0)));
    }

    #[test]
    fn prefix_geometry_matches_summing_and_follows_direct_writes() {
        // The cached prefix sums (#1282) against the definition they
        // replace, before and after writes that go straight to the public
        // fields rather than through a setter: each must invalidate it.
        fn summed_y(row: usize, s: &SheetModel) -> f64 {
            COL_HEADER_HEIGHT + (0..row.min(s.rows)).filter(|&r| !s.is_row_hidden(r)).map(|r| s.row_height(r)).sum::<f64>()
        }
        fn summed_x(col: usize, s: &SheetModel) -> f64 {
            ROW_HEADER_WIDTH + (0..col.min(s.cols)).filter(|&c| !s.is_col_hidden(c)).map(|c| s.col_width(c)).sum::<f64>()
        }
        let check = |s: &SheetModel| {
            for r in 0..=s.rows {
                assert_eq!(row_y(r, 0.0, s), summed_y(r, s), "row {r}");
            }
            for c in 0..=s.cols {
                assert_eq!(col_x(c, 0.0, s), summed_x(c, s), "col {c}");
            }
            for y in (0..(summed_y(s.rows, s) as i64 + 30)).step_by(3) {
                let off = y as f64;
                let linear = (0..s.rows).find(|&r| !s.is_row_hidden(r) && off >= summed_y(r, s) - COL_HEADER_HEIGHT && off < summed_y(r, s) - COL_HEADER_HEIGHT + s.row_height(r));
                assert_eq!(row_at_content_offset(off, s), linear, "offset {off}");
            }
        };
        let mut s = SheetModel::new("S", 12, 6, 0);
        check(&s);
        s.row_heights[3] = 50.0;
        check(&s);
        s.hidden_rows.insert(5);
        s.hidden_rows_manual.insert(0);
        check(&s);
        s.col_widths[2] = 200.0;
        s.hidden_cols.insert(4);
        check(&s);
        s.insert_rows(2, 3);
        check(&s);
        s.delete_rows(0, 1);
        s.frozen_rows = 2;
        check(&s);
        let copy = s.clone();
        s.hidden_rows.clear();
        check(&s);
        check(&copy);
    }

    #[test]
    fn row_y_accounts_for_a_resized_row_above() {
        let mut s = sheet();
        let y_before = row_y(3, 0.0, &s);
        s.set_row_height(1, ROW_HEIGHT * 2.0);
        let y_after = row_y(3, 0.0, &s);
        assert_eq!(y_after, y_before + ROW_HEIGHT);
    }

    #[test]
    fn xy_to_cell_accounts_for_a_resized_row_above() {
        let mut s = sheet();
        s.set_row_height(0, ROW_HEIGHT * 2.0);
        // Row 0 now spans 2x the normal height, so a y just past one
        // normal ROW_HEIGHT still lands in row 0, not row 1.
        let y = COL_HEADER_HEIGHT + ROW_HEIGHT * 1.5;
        let x = ROW_HEADER_WIDTH + 5.0;
        assert_eq!(xy_to_cell(x, y, 0.0, 0.0, &s), Some((0, 0)));
    }

    #[test]
    fn row_y_collapses_hidden_rows_to_zero_height() {
        let mut s = sheet();
        let y_before = row_y(3, 0.0, &s);
        s.hidden_rows.insert(1);
        let y_after = row_y(3, 0.0, &s);
        assert_eq!(y_after, y_before - ROW_HEIGHT);
    }

    #[test]
    fn xy_to_cell_skips_hidden_rows() {
        let mut s = sheet();
        s.hidden_rows.insert(1);
        // Screen slot 1 (second visible row) is now data row 2, not 1.
        let y = COL_HEADER_HEIGHT + ROW_HEIGHT * 1.5;
        let x = ROW_HEADER_WIDTH + 5.0;
        assert_eq!(xy_to_cell(x, y, 0.0, 0.0, &s), Some((0, 2)));
    }

    #[test]
    fn xy_to_cell_past_the_last_visible_row_is_none() {
        let s = sheet();
        let y = COL_HEADER_HEIGHT + ROW_HEIGHT * (s.rows as f64 + 5.0);
        let x = ROW_HEADER_WIDTH + 5.0;
        assert_eq!(xy_to_cell(x, y, 0.0, 0.0, &s), None);
    }

    #[test]
    fn fill_handle_center_accounts_for_hidden_rows_above() {
        let mut s = sheet();
        let (_, y_before) = fill_handle_center(2, 2, 0.0, 0.0, &s);
        s.hidden_rows.insert(1);
        let (_, y_after) = fill_handle_center(2, 2, 0.0, 0.0, &s);
        assert_eq!(y_after, y_before - ROW_HEIGHT);
    }

    #[test]
    fn col_x_collapses_hidden_cols_to_zero_width() {
        let mut s = sheet();
        let x_before = col_x(3, 0.0, &s);
        s.hidden_cols.insert(1);
        let x_after = col_x(3, 0.0, &s);
        assert_eq!(x_after, x_before - COL_WIDTH);
    }

    #[test]
    fn xy_to_cell_skips_hidden_cols() {
        let mut s = sheet();
        s.hidden_cols.insert(1);
        // Screen slot 1 (second visible col) is now data col 2, not 1.
        let x = ROW_HEADER_WIDTH + COL_WIDTH * 1.5;
        let y = COL_HEADER_HEIGHT + 5.0;
        assert_eq!(xy_to_cell(x, y, 0.0, 0.0, &s), Some((2, 0)));
    }

    #[test]
    fn fill_handle_center_accounts_for_hidden_cols_to_the_left() {
        let mut s = sheet();
        let (x_before, _) = fill_handle_center(2, 2, 0.0, 0.0, &s);
        s.hidden_cols.insert(1);
        let (x_after, _) = fill_handle_center(2, 2, 0.0, 0.0, &s);
        assert_eq!(x_after, x_before - COL_WIDTH);
    }

    #[test]
    fn is_row_hidden_is_true_for_either_filter_or_manual_hide() {
        let mut s = sheet();
        assert!(!s.is_row_hidden(1));
        s.hidden_rows_manual.insert(1);
        assert!(s.is_row_hidden(1));
        s.hidden_rows_manual.remove(&1);
        s.hidden_rows.insert(1);
        assert!(s.is_row_hidden(1));
    }

    #[test]
    fn manually_hiding_a_row_does_not_affect_the_filter_set_and_vice_versa() {
        // Regression guard: clearing a filter must not reveal a row the
        // user deliberately hid, and hiding a row manually must not be
        // undone by clearing an unrelated filter.
        let mut s = sheet();
        s.hidden_rows_manual.insert(1);
        s.hidden_rows.insert(2);
        assert!(!s.hidden_rows.contains(&1));
        assert!(!s.hidden_rows_manual.contains(&2));
    }

    #[test]
    fn select_cell_collapses_range() {
        let mut s = sheet();
        s.extend_selection(5, 5);
        assert!(s.has_range_selection());
        s.select_cell(2, 2);
        assert!(!s.has_range_selection());
        assert_eq!(s.selection_rect(), (2, 2, 2, 2));
    }

    #[test]
    fn selection_rect_normalizes_and_clamps() {
        let mut s = sheet();
        s.select_cell(4, 4);
        s.extend_selection(1, 99);
        assert_eq!(s.selection_rect(), (1, 4, 4, 9));
    }

    #[test]
    fn stats_over_numeric_cells_only() {
        let mut s = sheet();
        s.select_cell(1, 1);
        s.extend_selection(2, 2);
        let st = s.selection_stats();
        assert_eq!(st.count, 3);
        assert_eq!(st.sum, 60.0);
        assert_eq!(st.avg, 20.0);
    }

    #[test]
    fn the_status_bar_reads_range_then_stats() {
        let mut s = sheet();
        s.select_cell(1, 1);
        assert_eq!(s.selection_status(), "", "a single cell has no range status");
        s.extend_selection(2, 2);
        assert_eq!(s.selection_status(), "B2:C3  ·  Sum 60  ·  Avg 20  ·  Min 10  ·  Max 30  ·  Count 3");
        // A filtered-out row drops out of the summary.
        s.hidden_rows.insert(2);
        assert_eq!(s.selection_status(), "B2:C3  ·  Sum 30  ·  Avg 15  ·  Min 10  ·  Max 20  ·  Count 2");
        s.hidden_rows.clear();
        s.select_cell(5, 5);
        s.extend_selection(6, 6);
        assert_eq!(s.selection_status(), "F6:G7", "no numbers, just the range");
    }

    #[test]
    fn column_values_list_each_value_once_in_order() {
        let mut s = SheetModel::new("v", 6, 2, 0);
        for (r, v) in ["pear", "10", "Apple", "0.5", "pear"].iter().enumerate() {
            s.data[r][0] = (*v).into();
        }
        s.data[5][1] = "x".into(); // row 5 holds something, but not in column 0
        s.formats[3][0] = suite_common_core::format::NumberFormat::new(suite_common_core::format::NumberFormatKind::Percent(0));
        s.hidden_rows.insert(0);
        let got: Vec<(String, usize, bool)> = s.column_values(0).into_iter().map(|v| (v.text, v.rows, v.shown)).collect();
        assert_eq!(
            got,
            [("50%".into(), 1, true), ("10".into(), 1, true), ("Apple".into(), 1, true), ("pear".into(), 2, true), ("".into(), 1, true)],
            "shown formatted, ordered by value"
        );
    }

    #[test]
    fn stats_empty_selection() {
        let mut s = sheet();
        s.select_cell(5, 5);
        let st = s.selection_stats();
        assert_eq!(st.count, 0);
        assert_eq!(st.sum, 0.0);
        assert_eq!(st.avg, 0.0);
    }

    /// The chart dialog's series rows (#1658): ranges read and written as
    /// "B2:B4", renamed, re-ranged, added and removed series, the legacy
    /// `cat`/`val` mirroring the first throughout.
    #[test]
    fn a_charts_series_are_edited_by_name_and_range() {
        let mut chart = ChartSpec::single_series(ChartKind::Bar, "T".into(), (1, 0, 3), (1, 1, 3), (6, 0), 480.0, 280.0);
        assert_eq!(ChartSpec::range_label((1, 1, 3)), "B2:B4");
        assert_eq!(ChartSpec::parse_range("b2:B4"), Some((1, 1, 3)));
        assert_eq!(ChartSpec::parse_range("B4:B2"), None, "upside down");
        assert_eq!(ChartSpec::parse_range("B2:C4"), None, "across columns");
        assert_eq!(ChartSpec::parse_range("B2"), None);

        chart.rename_series(0, "Sales");
        assert_eq!(chart.add_series(), 1);
        assert_eq!(chart.series[1].val, (1, 2, 3), "the next column, over the same rows");
        assert_eq!(chart.series[1].cat, (1, 0, 3));
        chart.rename_series(1, "Plan");
        assert!(chart.set_series_values(1, "D2:D4"));
        assert!(!chart.set_series_values(1, "D2:E4"));
        assert_eq!(chart.series[1].val, (1, 3, 3), "a bad range changes nothing");
        assert!(chart.set_categories("A3:A5"));
        assert!(chart.series.iter().all(|s| s.cat == (2, 0, 4)), "every series shares the categories");
        assert_eq!(chart.categories_label(), "A3:A5");
        assert_eq!((chart.cat, chart.val), ((2, 0, 4), (1, 1, 3)), "the legacy mirror follows the first series");

        assert!(chart.remove_series(0));
        assert_eq!(chart.series.len(), 1);
        assert_eq!(chart.series[0].name, "Plan");
        assert_eq!(chart.val, (1, 3, 3), "the mirror moves to the new first series");
        assert!(!chart.remove_series(0), "a chart keeps one series");
    }

    /// A chart from before the series vector (empty `series`) is edited as
    /// its one series, not beside it.
    #[test]
    fn a_legacy_charts_one_series_is_edited_in_place() {
        let mut chart = ChartSpec::single_series(ChartKind::Line, String::new(), (0, 0, 2), (0, 1, 2), (4, 0), 480.0, 280.0);
        chart.series.clear();
        chart.rename_series(0, "Only");
        assert_eq!(chart.series.len(), 1);
        assert_eq!((chart.series[0].cat, chart.series[0].val), ((0, 0, 2), (0, 1, 2)));
        assert_eq!(chart.series_name(), "Only");
    }

    #[test]
    fn parse_cell_refs() {
        assert_eq!(parse_cell_ref("A1"), Some((0, 0)));
        assert_eq!(parse_cell_ref("b3"), Some((2, 1)));
        assert_eq!(parse_cell_ref("AA10"), Some((9, 26)));
        // The grid's last cell parses; one past it in either direction,
        // or enough letters to overflow usize, does not (#1988).
        assert_eq!(parse_cell_ref("XFD1048576"), Some((SHEET_MAX_ROWS - 1, SHEET_MAX_COLS - 1)));
        assert_eq!(parse_cell_ref("XFE1"), None);
        assert_eq!(parse_cell_ref("A1048577"), None);
        assert_eq!(parse_cell_ref("ZZZZZZZZZZZZZZ1"), None);
        assert_eq!(parse_cell_ref(&format!("{}1", "Z".repeat(64))), None);
        assert_eq!(parse_cell_or_range("A1:ZZZZZZZZZZZZZZ1"), None);
        assert_eq!(parse_cell_ref(" C7 "), Some((6, 2)));
        assert_eq!(parse_cell_ref("A0"), None);
        assert_eq!(parse_cell_ref("1A"), None);
        assert_eq!(parse_cell_ref(""), None);
        assert_eq!(parse_cell_ref("hello"), None);
    }

    #[test]
    fn parse_defined_name_range_single_cell() {
        assert_eq!(parse_defined_name_range("Sheet1!$D$3"), Some((2, 3, 2, 3)));
    }

    #[test]
    fn parse_defined_name_range_a_rectangle() {
        assert_eq!(parse_defined_name_range("Sheet1!$A$1:$B$3"), Some((0, 0, 2, 1)));
    }

    #[test]
    fn parse_defined_name_range_rejects_garbage() {
        assert_eq!(parse_defined_name_range("not a range"), None);
        assert_eq!(parse_defined_name_range(""), None);
    }

    #[test]
    fn parse_formula_references_finds_single_cells() {
        let refs = parse_formula_references("=A1+B2*3");
        assert_eq!(refs.len(), 2);
        assert_eq!(
            refs[0],
            FormulaRef { sheet_name: None, rect: (0, 0, 0, 0), single_cell_text: Some("A1".into()) }
        );
        assert_eq!(
            refs[1],
            FormulaRef { sheet_name: None, rect: (1, 1, 1, 1), single_cell_text: Some("B2".into()) }
        );
    }

    #[test]
    fn parse_formula_references_finds_a_range() {
        let refs = parse_formula_references("=SUM(A1:A3)");
        assert_eq!(
            refs,
            vec![FormulaRef { sheet_name: None, rect: (0, 0, 2, 0), single_cell_text: None }]
        );
    }

    #[test]
    fn parse_formula_references_handles_absolute_refs() {
        let refs = parse_formula_references("=$A$1*2");
        assert_eq!(
            refs,
            vec![FormulaRef { sheet_name: None, rect: (0, 0, 0, 0), single_cell_text: Some("A1".into()) }]
        );
    }

    #[test]
    fn parse_formula_references_recognizes_a_cross_sheet_reference() {
        let refs = parse_formula_references("=Sheet2!A1+1");
        assert_eq!(
            refs,
            vec![FormulaRef {
                sheet_name: Some("Sheet2".to_string()),
                rect: (0, 0, 0, 0),
                single_cell_text: Some("A1".into()),
            }]
        );
    }

    #[test]
    fn parse_formula_references_exposes_raw_text_for_defined_name_disambiguation() {
        // "Tax1" parses as a syntactically valid cell ref (col "TAX", row
        // 1), but callers with a defined-names list can check
        // single_cell_text against it to tell the difference.
        let refs = parse_formula_references("=Tax1*2");
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].single_cell_text.as_deref(), Some("Tax1"));
    }

    #[test]
    fn parse_formula_references_does_not_mistake_a_function_call_for_a_ref() {
        // LOG10( looks like a cell ref (3 letters + digits) followed by
        // an open paren — a function call, not a reference to cell LOG10.
        let refs = parse_formula_references("=LOG10(100)");
        assert!(refs.is_empty(), "{refs:?}");
    }

    #[test]
    fn parse_formula_references_of_plain_text_is_empty() {
        assert!(parse_formula_references("hello world").is_empty());
        assert!(parse_formula_references("").is_empty());
    }

    #[test]
    fn col_label_round_trips_through_parse() {
        for c in [0usize, 1, 25, 26, 27, 51, 52, 701, 702] {
            let label = format!("{}1", col_label(c));
            assert_eq!(parse_cell_ref(&label), Some((0, c)), "col {c} label {label}");
        }
    }
}

#[cfg(test)]
mod sort_tests {
    use super::*;

    #[test]
    fn rich_text_follows_its_cell_and_gives_way_to_an_edit() {
        let mut s = SheetModel::new("t", 4, 4, 0);
        let runs = vec![
            TextRun { text: "Title\n".into(), font: None },
            TextRun { text: "v2".into(), font: Some(RunFont { italic: true, ..RunFont::default() }) },
        ];
        s.rich_text.insert((1, 1), runs.into());
        assert!(s.rich_runs(1, 1, "Title\nv2").is_some());
        assert!(s.rich_runs(1, 1, "Edited").is_none(), "an edited cell draws in its own style");
        s.insert_rows(0, 2);
        s.insert_cols(1, 1);
        assert!(s.rich_runs(3, 2, "Title\nv2").is_some(), "the runs move with the cell");
        s.links.insert((5, 0), "https://example.org".into());
        s.delete_rows(3, 1);
        assert!(s.rich_text.is_empty(), "a deleted cell's runs go with it");
        assert!(s.links.contains_key(&(4, 0)), "a link moves with its cell");
    }

    #[test]
    fn toggle_sort_does_not_panic_and_sorts() {
        let mut s = SheetModel::new("t", 3, 2, 0);
        s.data[0][0] = "3".into();
        s.data[1][0] = "1".into();
        s.data[2][0] = "2".into();
        s.toggle_sort(0);
        let col: Vec<&str> = (0..3).map(|r| s.cell(r, 0)).collect();
        assert_eq!(col, vec!["1", "2", "3"]);
        s.toggle_sort(0);
        let col: Vec<&str> = (0..3).map(|r| s.cell(r, 0)).collect();
        assert_eq!(col, vec!["3", "2", "1"]);
    }

    /// visible_rows/cols and the spans place exactly what the per-index
    /// functions do, across hidden, frozen, resized and scrolled sheets.
    #[test]
    fn visible_lists_and_spans_match_the_per_index_geometry() {
        let mut s = SheetModel::new("v", 60, 30, 0);
        for r in [3, 4, 17, 40] { s.hidden_rows.insert(r); }
        for c in [2, 9] { s.hidden_cols.insert(c); }
        s.set_row_height(5, 80.0);
        s.set_row_height(22, 14.0);
        s.set_col_width(7, 300.0);
        for (fr, fc) in [(0, 0), (2, 1), (6, 3)] {
            s.frozen_rows = fr;
            s.frozen_cols = fc;
            for scroll in [0.0, 13.0, 250.0, 900.0] {
                for extent in [300.0, 700.0, 2_000.0] {
                    let want_r: Vec<(usize, f64)> = (0..s.rows)
                        .filter(|&r| row_on_screen(r, scroll, &s))
                        .map(|r| (r, row_y(r, scroll, &s)))
                        .take_while(|&(_, y)| y <= extent)
                        .collect();
                    assert_eq!(visible_rows(scroll, extent, &s), want_r, "rows fr={fr} scroll={scroll} extent={extent}");
                    let want_c: Vec<(usize, f64)> = (0..s.cols)
                        .filter(|&c| col_on_screen(c, scroll, &s))
                        .map(|c| (c, col_x(c, scroll, &s)))
                        .take_while(|&(_, x)| x <= extent)
                        .collect();
                    assert_eq!(visible_cols(scroll, extent, &s), want_c, "cols fc={fc} scroll={scroll} extent={extent}");
                }
                let rows: Vec<(f64, f64)> = (0..s.rows)
                    .map(|r| (row_y(r, scroll, &s), if s.is_row_hidden(r) { 0.0 } else { s.row_height(r) }))
                    .collect();
                assert_eq!(row_spans(s.rows, scroll, &s), rows);
                let cols: Vec<(f64, f64)> = (0..s.cols)
                    .map(|c| (col_x(c, scroll, &s), if s.is_col_hidden(c) { 0.0 } else { s.col_width(c) }))
                    .collect();
                assert_eq!(col_spans(s.cols, scroll, &s), cols);
            }
        }
    }

    #[test]
    fn left_aligned_text_overflows_into_the_empty_cells_after_it() {
        use crate::style::HAlign;
        let mut s = SheetModel::new("o", 3, 6, 0);
        *s.cell_mut(0, 0) = "A long label".into();
        *s.cell_mut(0, 3) = "next".into();
        assert_eq!(s.overflow_span(0, 0, 10), 2, "B1 and C1 are empty; D1 stops it");
        assert_eq!(s.overflow_span(0, 0, 1), 1, "bounded by the visible columns");
        assert_eq!(s.overflow_span(0, 3, 10), 2, "the last text runs to the sheet's edge");
        assert_eq!(s.overflow_span(0, 1, 10), 0, "an empty cell has nothing to spill");
        *s.cell_mut(1, 0) = "12345".into();
        assert_eq!(s.overflow_span(1, 0, 10), 0, "a number shows ### rather than overflowing");
        *s.cell_mut(2, 0) = "wrapped".into();
        s.styles[2][0].wrap = true;
        assert_eq!(s.overflow_span(2, 0, 10), 0, "wrapped text stays in its cell");
        s.styles[2][0].wrap = false;
        s.styles[2][0].h_align = HAlign::Center;
        assert_eq!(s.overflow_span(2, 0, 10), 0, "only left-aligned text spills right");
        s.styles[2][0].h_align = HAlign::Left;
        s.merges.push((2, 2, 1, 2));
        assert_eq!(s.overflow_span(2, 0, 10), 1, "a merged block stops the run");
    }

    /// A page, or a view, that starts at column D still shows the end of
    /// A's text (#2922: Schedule of musts).
    #[test]
    fn overflowing_text_reaches_into_a_window_that_starts_past_its_cell() {
        let mut s = SheetModel::new("o", 3, 6, 0);
        *s.cell_mut(0, 0) = "A long label".into();
        assert_eq!(s.overflow_source(0, 3, 0), Some(0));
        assert_eq!(s.overflow_source(0, 3, 1), None, "not from left of the pane");
        assert_eq!(s.overflow_source(0, 0, 0), None, "nothing is left of A");
        *s.cell_mut(0, 3) = "own".into();
        assert_eq!(s.overflow_source(0, 3, 0), None, "D has text of its own");
        *s.cell_mut(1, 0) = "A long label".into();
        *s.cell_mut(1, 1) = "12345".into();
        assert_eq!(s.overflow_source(1, 3, 0), None, "B stops A and does not spill itself");
        *s.cell_mut(2, 0) = "A long label".into();
        s.hidden_cols.insert(1);
        assert_eq!(s.overflow_source(2, 3, 0), Some(0), "past a hidden empty column");
        s.hidden_cols.insert(0);
        assert_eq!(s.overflow_source(2, 2, 0), None, "a hidden column's text stays hidden");
    }

}

#[cfg(test)]
mod row_fit_tests {
    use super::*;

    /// Heights LibreOffice 26.2 gave optimal rows of one line, measured:
    /// literals, not the formula, so a change to the rule shows here.
    #[test]
    fn calc_fits_one_line_rows_to_its_measured_heights() {
        assert!((calc_optimal_row_px(11.0) - 18.4).abs() <= 0.05);
        assert!((calc_optimal_row_px(20.0) - 32.6).abs() <= 0.05);
        assert!((calc_optimal_row_px(36.0) - 57.75).abs() <= 0.1);
    }

    #[test]
    fn small_fonts_fit_no_lower_than_calcs_standard_row() {
        assert!((CALC_STD_ROW_PX - 17.088).abs() < 1e-9);
        assert_eq!(calc_optimal_row_px(9.0), CALC_STD_ROW_PX);
        assert_eq!(calc_optimal_row_px(10.0), CALC_STD_ROW_PX);
    }

    fn fit_sheet() -> SheetModel {
        let mut s = SheetModel::new("S", 4, 2, 0);
        s.fit_rows.extend([0, 1, 2, 3]);
        for r in 0..4 {
            s.row_heights[r] = 21.0;
        }
        s
    }

    #[test]
    fn an_optimal_row_fits_its_largest_font() {
        let mut s = fit_sheet();
        s.data[0][0] = "a".into();
        s.data[0][1] = "b".into();
        s.styles[0][1].font_size = Some(20.0);
        s.fit_unwrapped_rows(|_| true);
        assert!((s.row_heights[0] - 32.6).abs() <= 0.05, "{}", s.row_heights[0]);
        assert!(s.fit_rows.contains(&0), "the grid still fits it on open");
    }

    #[test]
    fn rows_calc_fits_by_measuring_keep_their_stored_height() {
        let mut s = fit_sheet();
        s.data[0][0] = "a long wrapped cell".into();
        s.styles[0][0].wrap = true;
        s.data[1][0] = "x".into();
        s.merges.push((1, 0, 2, 1));
        // Row 2 is empty, row 3 isn't in `fit_rows`.
        s.data[3][0] = "x".into();
        s.fit_rows.remove(&3);
        s.fit_unwrapped_rows(|_| true);
        assert_eq!(*s.row_heights, vec![21.0; 4]);
    }

    #[test]
    fn a_row_with_a_line_break_in_unwrapped_text_keeps_its_stored_height() {
        let mut s = fit_sheet();
        s.data[0][0] = "a\nb\nc".into();
        s.data[0][1] = "x".into();
        assert!(!s.styles[0][0].wrap);
        s.fit_unwrapped_rows(|_| true);
        assert_eq!(s.row_heights[0], 21.0);
    }

    #[test]
    fn calcs_ods_optimal_height_import_keeps_stored_heights_from_row_202() {
        // #2922: LibreOffice's ODS import refits indices 0..=200 and keeps
        // the stored height from 201, except on a row that stored none.
        let mut s = SheetModel::new("S", 260, 2, 0);
        s.fit_rows.extend(0..260);
        for r in 0..260 {
            s.row_heights[r] = 21.0;
            s.data[r][0] = "x".into();
        }
        // Row index 230 stored no height.
        s.fit_unwrapped_rows(|r| r != 230);
        let fitted = |r: usize| r <= 200 || r == 230;
        for r in 0..260 {
            let want = if fitted(r) { calc_optimal_row_px(11.0) } else { 21.0 };
            assert_eq!(s.row_heights[r], want, "row {r}");
            // The grid fits whatever is left in `fit_rows` on open, so the
            // rows Calc doesn't refit must not be left there.
            assert_eq!(s.fit_rows.contains(&r), fitted(r), "row {r}");
            assert_eq!(s.kept_rows.contains(&r), !fitted(r), "row {r}");
        }
    }
}
