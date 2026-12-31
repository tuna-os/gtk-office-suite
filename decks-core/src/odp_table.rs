//! odp_table.rs — a slide's table in ODF: its grid, and the styles its
//! cells are painted by.
//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! A table is a `draw:frame` holding a `table:table`: columns and rows whose
//! sizes are in `table-column`/`table-row` styles, and cells whose fill,
//! padding, anchor, borders and text defaults are in a `table-cell` style. A
//! cell takes the first style named by itself, its row
//! (`table:default-cell-style-name`) or its column. Under that lies the
//! table's template (`table:template-name`), which names a style per part of
//! the table (first row, bands, body...).
//!
//! ODF has none of DrawingML's built-in table styles, so a table is read as
//! "No Style" with each cell's look stated on it, and written the same way:
//! what the style paints is resolved into every cell's own style
//! ([`TableStyles`]).
//!
//! `odp.rs` walks the pages and reads the cells' paragraphs, as it does a
//! text box's; [`TableReader`] collects them.

use crate::engine::shape::Color;
use crate::engine::table::{CellEdge, TableCell, TableData};
use crate::engine::text_body::{Anchor, ParaAlign, ParaStyle};
use crate::odp::{attr_of as attr, parse_length_pt};
use quick_xml::events::{BytesStart, Event};
use std::collections::HashMap;
use std::ops::Range;
use suite_common_core::document::{Run, RunStyle};

/// "No Style, No Grid": the cells' own looks are all there is.
const NO_STYLE_ID: &str = "{2D5ABB26-0587-4C30-8999-92F81FD0307C}";

/// The most cells a table is read with. Repeat counts are the document's
/// word, and a few bytes can ask for billions.
const MAX_CELLS: usize = 20_000;
const MAX_COLUMNS: usize = 1_000;
/// The most text (bytes) repeats may add; past it they are blank.
const MAX_REPEATED_TEXT: usize = 1 << 20;

/// Impress's padding where a cell states none: 0.25 cm across, 0.125 down.
const PADDING_PT: (f64, f64) = (0.25 / 2.54 * 72.0, 0.125 / 2.54 * 72.0);

/// How much heavier than stated Impress draws a cell's border: it takes the
/// width's hundredths of a millimetre for twips (LibreOffice 24.2 draws a
/// 1 pt border 1.75 pt wide and a 3 pt one 5.3). What its author saw is
/// what we draw, and we state a width that Impress draws as ours.
const BORDER_DRAWN: f64 = 2540.0 / 1440.0;

// ── Styles ───────────────────────────────────────────────────────────

/// What a style says of text, each only where stated.
#[derive(Clone, Debug, Default)]
struct TextProps {
    size_hp: Option<u16>,
    size_cpt: Option<u32>,
    color: Option<String>,
    font: Option<String>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
}

impl TextProps {
    fn read(&mut self, e: &BytesStart) {
        if let Some(pt) = attr(e, "fo:font-size").and_then(|v| parse_length_pt(&v)).filter(|pt| *pt > 0.0) {
            self.size_hp = Some((pt * 2.0).round() as u16);
            let cpt = (pt * 100.0).round() as u32;
            self.size_cpt = (!cpt.is_multiple_of(50)).then_some(cpt);
        }
        if let Some(c) = attr(e, "fo:color").as_deref().and_then(crate::odp_graphics::color) {
            self.color = Some(c.to_hex().to_lowercase());
        }
        let font = attr(e, "fo:font-family").or_else(|| attr(e, "style:font-name"));
        if let Some(f) = font.map(|f| f.trim().trim_matches('\'').to_string()).filter(|f| !f.is_empty()) {
            self.font = Some(f);
        }
        self.bold = attr(e, "fo:font-weight").map(|v| v == "bold").or(self.bold);
        self.italic = attr(e, "fo:font-style").map(|v| v == "italic").or(self.italic);
        self.underline = attr(e, "style:text-underline-style").map(|v| v != "none").or(self.underline);
    }

    fn over(&mut self, base: &TextProps) {
        if self.size_hp.is_none() {
            (self.size_hp, self.size_cpt) = (base.size_hp, base.size_cpt);
        }
        self.color = self.color.take().or_else(|| base.color.clone());
        self.font = self.font.take().or_else(|| base.font.clone());
        self.bold = self.bold.or(base.bold);
        self.italic = self.italic.or(base.italic);
        self.underline = self.underline.or(base.underline);
    }

    /// Put these under a run's own `style`. `said` is what its span states:
    /// a span may say "not bold", which `RunStyle` can't tell from silence.
    fn under(&self, style: &mut RunStyle, said: Option<&TextProps>) {
        if style.font_size_hp.is_none() {
            (style.font_size_hp, style.font_size_cpt) = (self.size_hp, self.size_cpt);
        }
        style.color = style.color.take().or_else(|| self.color.clone());
        style.font_family = style.font_family.take().or_else(|| self.font.clone());
        style.bold = said.and_then(|s| s.bold).or(self.bold).unwrap_or(style.bold);
        style.italic = said.and_then(|s| s.italic).or(self.italic).unwrap_or(style.italic);
        style.underline = said.and_then(|s| s.underline).or(self.underline).unwrap_or(style.underline);
    }
}

/// A cell, graphic, paragraph or text style, as far as a cell needs it.
/// Lengths are in points.
#[derive(Clone, Debug, Default)]
struct CellStyle {
    parent: Option<String>,
    /// `draw:fill`: "none", "solid", "gradient"...
    fill: Option<String>,
    fill_color: Option<Color>,
    gradient: Option<String>,
    /// `draw:opacity="0%"`: a fill that paints nothing.
    clear: Option<bool>,
    anchor: Option<Anchor>,
    /// Left, top, right, bottom.
    padding: [Option<f64>; 4],
    /// Left, right, top, bottom, as `TableCell::edges`; the inner `None` is
    /// a stated "no line".
    borders: [Option<Option<CellEdge>>; 4],
    align: Option<ParaAlign>,
    text: TextProps,
}

/// `fo:border`'s "0.48pt solid #ffffff": `None` for no line.
fn border(v: &str) -> Option<CellEdge> {
    let mut edge = CellEdge { color: Some(Color(0, 0, 0)), width_pt: 0.5 };
    for word in v.split_whitespace() {
        if matches!(word, "none" | "hidden") {
            return None;
        } else if let Some(c) = crate::odp_graphics::color(word) {
            edge.color = Some(c);
        } else if let Some(w) = parse_length_pt(word) {
            edge.width_pt = w;
        }
    }
    edge.width_pt *= BORDER_DRAWN;
    (edge.width_pt > 0.0).then_some(edge)
}

impl CellStyle {
    /// Take one properties element. LibreOffice puts a cell's fill and
    /// padding in graphic properties and its borders in paragraph ones; ODF
    /// has `style:table-cell-properties` for them.
    fn read(&mut self, e: &BytesStart) {
        self.fill = attr(e, "draw:fill").or(self.fill.take());
        self.fill_color = attr(e, "draw:fill-color").as_deref().and_then(crate::odp_graphics::color).or(self.fill_color);
        self.gradient = attr(e, "draw:fill-gradient-name").or(self.gradient.take());
        self.clear = attr(e, "draw:opacity").map(|v| v.trim() == "0%").or(self.clear);
        if e.name().as_ref() == "style:table-cell-properties" {
            if let Some(v) = attr(e, "fo:background-color") {
                self.fill_color = crate::odp_graphics::color(&v).or(self.fill_color);
                self.fill = Some(if v == "transparent" { "none" } else { "solid" }.to_string());
            }
        }
        self.anchor = attr(e, "draw:textarea-vertical-align")
            .or_else(|| attr(e, "style:vertical-align"))
            .and_then(|v| match v.as_str() {
                "top" => Some(Anchor::Top),
                "middle" => Some(Anchor::Middle),
                "bottom" => Some(Anchor::Bottom),
                _ => None,
            })
            .or(self.anchor);
        let len = |n: &str| attr(e, n).and_then(|v| parse_length_pt(&v));
        for (pad, n) in self.padding.iter_mut().zip(["fo:padding-left", "fo:padding-top", "fo:padding-right", "fo:padding-bottom"]) {
            *pad = len(n).or_else(|| len("fo:padding")).or(*pad);
        }
        for (edge, n) in self.borders.iter_mut().zip(["fo:border-left", "fo:border-right", "fo:border-top", "fo:border-bottom"]) {
            *edge = attr(e, n).or_else(|| attr(e, "fo:border")).map(|v| border(&v)).or(*edge);
        }
        // Borders are one property to Impress: a style that states one edge
        // has no line on the rest, whatever is under it.
        if self.borders.iter().any(Option::is_some) {
            for edge in &mut self.borders {
                edge.get_or_insert(None);
            }
        }
        self.align = attr(e, "fo:text-align").and_then(|v| ParaAlign::from_odf(&v)).or(self.align);
    }

    fn over(&mut self, base: &CellStyle) {
        self.fill = self.fill.take().or_else(|| base.fill.clone());
        self.fill_color = self.fill_color.or(base.fill_color);
        self.gradient = self.gradient.take().or_else(|| base.gradient.clone());
        self.clear = self.clear.or(base.clear);
        self.anchor = self.anchor.or(base.anchor);
        for (a, b) in self.padding.iter_mut().zip(base.padding) {
            *a = a.or(b);
        }
        for (a, b) in self.borders.iter_mut().zip(base.borders) {
            *a = a.or(b);
        }
        self.align = self.align.or(base.align);
        self.text.over(&base.text);
    }
}

/// The table styles of an odp package (content.xml and styles.xml both read
/// in).
#[derive(Debug, Default)]
pub(crate) struct TableDefs {
    /// By family, then name.
    styles: HashMap<String, HashMap<String, CellStyle>>,
    /// Column widths and row heights by style name (points).
    widths: HashMap<String, f64>,
    heights: HashMap<String, f64>,
    /// Template → its part ("first-row") → cell style.
    templates: HashMap<String, HashMap<String, String>>,
    /// In a file of ours, the font and size every cell style repeats from
    /// the document's defaults ([`DocumentText`]): no statement of the cell's.
    repeated: Option<DocumentText>,
}

/// The document's default font and text size (points on its page). Impress
/// doesn't give them to a table's cells, as it does a text box, so each cell
/// style repeats them.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DocumentText {
    pub(crate) font: String,
    pub(crate) size_pt: f64,
}

impl TableDefs {
    /// These are the styles of a file Decks wrote with `defaults`.
    pub(crate) fn written_with(&mut self, defaults: DocumentText) {
        self.repeated = Some(defaults);
    }


    pub(crate) fn read(&mut self, xml: &str) {
        let mut reader = quick_xml::Reader::from_str(xml);
        let mut cur: Option<(String, String)> = None; // (family, name)
        let mut template: Option<String> = None;
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.name().as_ref() {
                    "style:style" => {
                        cur = attr(&e, "style:family")
                            .filter(|f| matches!(f.as_str(), "table-cell" | "graphic" | "paragraph" | "text" | "table-column" | "table-row"))
                            .zip(attr(&e, "style:name"));
                        if let Some((family, name)) = &cur {
                            self.styles.entry(family.clone()).or_default().insert(
                                name.clone(),
                                CellStyle { parent: attr(&e, "style:parent-style-name"), ..Default::default() },
                            );
                        }
                    }
                    "style:table-column-properties" => {
                        if let (Some((_, name)), Some(w)) = (&cur, attr(&e, "style:column-width").and_then(|v| parse_length_pt(&v))) {
                            self.widths.insert(name.clone(), w);
                        }
                    }
                    "style:table-row-properties" => {
                        let h = attr(&e, "style:row-height").or_else(|| attr(&e, "style:min-row-height"));
                        if let (Some((_, name)), Some(h)) = (&cur, h.and_then(|v| parse_length_pt(&v))) {
                            self.heights.insert(name.clone(), h);
                        }
                    }
                    tag @ ("style:graphic-properties" | "loext:graphic-properties" | "style:table-cell-properties"
                    | "style:paragraph-properties" | "style:text-properties") => {
                        let style = cur.as_ref().and_then(|(f, n)| self.styles.get_mut(f)?.get_mut(n));
                        match style {
                            Some(style) if tag == "style:text-properties" => style.text.read(&e),
                            Some(style) => style.read(&e),
                            None => {}
                        }
                    }
                    "table:table-template" => template = attr(&e, "table:name").or_else(|| attr(&e, "text:style-name")),
                    tag => {
                        if let (Some(t), Some(part)) = (&template, tag.strip_prefix("table:")) {
                            if let Some(style) = attr(&e, "table:style-name").or_else(|| attr(&e, "text:style-name")) {
                                self.templates.entry(t.clone()).or_default().insert(part.to_string(), style);
                            }
                        }
                    }
                },
                Ok(Event::End(e)) => match e.name().as_ref() {
                    "style:style" => cur = None,
                    "table:table-template" => template = None,
                    _ => {}
                },
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
    }

    fn style(&self, family: &str, name: &str) -> Option<&CellStyle> {
        self.styles.get(family)?.get(name)
    }

    /// Style `name` with its parents under it. Impress names the graphic
    /// style "standard" for the cells of a table with no style of its own.
    fn cell_style(&self, name: &str) -> CellStyle {
        let Some(family) = ["table-cell", "graphic"].into_iter().find(|f| self.style(f, name).is_some()) else {
            return CellStyle::default();
        };
        let mut out = CellStyle::default();
        let mut next = Some(name);
        // Bounded, for parents that name each other.
        for _ in 0..16 {
            let Some(style) = next.and_then(|n| self.style(family, n)) else { break };
            out.over(style);
            next = style.parent.as_deref();
        }
        out
    }

    /// The template's style for the cell at (`r`, `c`) of `rows` x `cols`,
    /// by Impress's order: rows' ends, columns' ends, bands, the body. The
    /// first row is an even one.
    fn template_style(&self, t: &Look, (r, c): (usize, usize), (rows, cols): (usize, usize)) -> Option<&str> {
        let parts = self.templates.get(t.template.as_deref()?)?;
        let band = |i: usize, even: &'static str, odd: &'static str| if i.is_multiple_of(2) { even } else { odd };
        [
            (t.first_row && r == 0, "first-row"),
            (t.last_row && r + 1 == rows, "last-row"),
            (t.first_col && c == 0, "first-column"),
            (t.last_col && c + 1 == cols, "last-column"),
            (t.band_rows, band(r, "even-rows", "odd-rows")),
            (t.band_cols, band(c, "even-columns", "odd-columns")),
            (true, "body"),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .find_map(|(_, part)| parts.get(part).map(String::as_str))
    }
}

// ── Reading ──────────────────────────────────────────────────────────

/// A `table:table`'s template and which of its parts apply.
#[derive(Debug, Default)]
struct Look {
    template: Option<String>,
    first_row: bool,
    last_row: bool,
    first_col: bool,
    last_col: bool,
    band_rows: bool,
    band_cols: bool,
}

/// One cell as the page walker read it.
#[derive(Clone, Debug, Default)]
struct RawCell {
    style: Option<String>,
    span: (u32, u32),
    covered: bool,
    repeat: usize,
    runs: Vec<Run>,
    paras: Vec<ParaStyle>,
    /// Each paragraph's style name and its first run.
    para_styles: Vec<(Option<String>, usize)>,
    /// The runs inside each `text:span`, and its style name.
    spans: Vec<(Range<usize>, Option<String>)>,
}

#[derive(Debug, Default)]
struct RawRow {
    height: f64,
    default_style: Option<String>,
    repeat: usize,
    cells: Vec<RawCell>,
}

/// Collects one `table:table` while the page walker goes through it.
#[derive(Debug, Default)]
pub(crate) struct TableReader {
    look: Look,
    /// `table:table`s open. A table inside a cell gives the cell its text.
    depth: usize,
    /// Width (points) and default cell style.
    columns: Vec<(f64, Option<String>)>,
    rows: Vec<RawRow>,
    cell: Option<RawCell>,
}

fn repeat(e: &BytesStart, name: &str) -> usize {
    attr(e, name).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(1).max(1)
}

impl TableReader {
    pub(crate) fn new(e: &BytesStart) -> Self {
        let on = |n: &str| attr(e, n).as_deref() == Some("true");
        TableReader {
            look: Look {
                template: attr(e, "table:template-name"),
                first_row: on("table:use-first-row-styles"),
                last_row: on("table:use-last-row-styles"),
                first_col: on("table:use-first-column-styles"),
                last_col: on("table:use-last-column-styles"),
                band_rows: on("table:use-banding-rows-styles"),
                band_cols: on("table:use-banding-columns-styles"),
            },
            depth: 1,
            ..Default::default()
        }
    }

    /// An element of the table's structure opens. True when it is a cell,
    /// whose paragraphs follow.
    pub(crate) fn start(&mut self, e: &BytesStart, defs: &TableDefs) -> bool {
        if e.name().as_ref() == "table:table" {
            self.depth += 1;
        }
        if self.depth > 1 {
            return false;
        }
        match e.name().as_ref() {
            "table:table-column" => {
                let width = attr(e, "table:style-name").and_then(|n| defs.widths.get(&n).copied()).unwrap_or(0.0);
                let col = (width.max(0.0), attr(e, "table:default-cell-style-name"));
                let n = repeat(e, "table:number-columns-repeated").min(MAX_COLUMNS - self.columns.len());
                self.columns.extend(std::iter::repeat_n(col, n));
                false
            }
            "table:table-row" => {
                self.rows.push(RawRow {
                    height: attr(e, "table:style-name").and_then(|n| defs.heights.get(&n).copied()).unwrap_or(0.0).max(0.0),
                    default_style: attr(e, "table:default-cell-style-name"),
                    repeat: repeat(e, "table:number-rows-repeated"),
                    cells: Vec::new(),
                });
                false
            }
            tag @ ("table:table-cell" | "table:covered-table-cell") => {
                let span = |n: &str| repeat(e, n).min(MAX_COLUMNS) as u32;
                self.cell = Some(RawCell {
                    style: attr(e, "table:style-name"),
                    span: (span("table:number-columns-spanned"), span("table:number-rows-spanned")),
                    covered: tag == "table:covered-table-cell",
                    repeat: repeat(e, "table:number-columns-repeated"),
                    ..Default::default()
                });
                true
            }
            _ => false,
        }
    }

    /// A paragraph opens in the open cell, which has `runs` runs so far.
    pub(crate) fn paragraph(&mut self, style: Option<String>, runs: usize) {
        if let Some(cell) = self.cell.as_mut() {
            cell.para_styles.push((style, runs));
        }
    }

    /// A span of style `style` opens (`true`) or closes in the open cell.
    pub(crate) fn span(&mut self, opens: bool, style: Option<String>, runs: usize) {
        let Some(cell) = self.cell.as_mut() else { return };
        if opens {
            cell.spans.push((runs..usize::MAX, style));
        } else if let Some((range, _)) = cell.spans.iter_mut().rev().find(|(r, _)| r.end == usize::MAX) {
            range.end = runs;
        }
    }

    /// The open cell closes, with the paragraphs read in it.
    pub(crate) fn end_cell(&mut self, lines: &[String], mut runs: Vec<Run>, paras: Vec<ParaStyle>) {
        let (Some(mut cell), Some(row)) = (self.cell.take(), self.rows.last_mut()) else { return };
        // Blank paragraphs before the first run have no run to hold their
        // breaks; a cell's text is its runs alone, so they get one.
        let held: usize = runs.iter().map(|r| r.text.matches('\n').count()).sum();
        let blank = lines.len().saturating_sub(1).saturating_sub(held);
        if blank > 0 && !runs.is_empty() {
            runs.insert(0, Run::plain("\n".repeat(blank)));
            for (_, at) in &mut cell.para_styles {
                *at += 1;
            }
            for (range, _) in &mut cell.spans {
                *range = range.start + 1..range.end.saturating_add(1);
            }
        }
        cell.runs = runs;
        cell.paras = paras;
        row.cells.push(cell);
    }

    /// An element of the table's structure closes. True when it was the
    /// table itself.
    pub(crate) fn end(&mut self, tag: &str) -> bool {
        if tag == "table:table" {
            self.depth -= 1;
        }
        self.depth == 0
    }

    /// Whether `tag` closes the cell being read (not one of a table in it).
    pub(crate) fn closes_cell(&self, tag: &str) -> bool {
        self.depth == 1 && self.cell.is_some() && matches!(tag, "table:table-cell" | "table:covered-table-cell")
    }

    /// The table, in a frame of `size` points on a page whose points are
    /// `scale` model units.
    pub(crate) fn finish(
        mut self,
        defs: &TableDefs,
        text: &crate::odp_text::TextDefs,
        graphics: &crate::odp_graphics::GraphicDefs,
        size: (f64, f64),
        scale: (f64, f64),
    ) -> Option<TableData> {
        // The columns the table declares; a table that declares none has as
        // many as its longest row.
        if self.columns.is_empty() {
            let n = self.rows.iter().map(|r| r.cells.iter().fold(0usize, |n, c| n.saturating_add(c.repeat))).max().unwrap_or(0);
            self.columns = vec![(0.0, None); n.min(MAX_COLUMNS)];
        }
        let cols = self.columns.len();
        if cols == 0 || self.rows.is_empty() {
            return None;
        }
        let max_rows = (MAX_CELLS / cols).max(1);
        let rows: Vec<&RawRow> = self.rows.iter().flat_map(|r| std::iter::repeat_n(r, r.repeat.min(max_rows))).take(max_rows).collect();
        let grid = (rows.len(), cols);
        let mut row_heights: Vec<f64> = rows.iter().map(|r| r.height).collect();
        let mut col_widths: Vec<f64> = self.columns.iter().map(|c| c.0).collect();
        fill_frame(&mut col_widths, size.0);
        fill_frame(&mut row_heights, size.1);

        // Cells share a handful of styles: resolve each once.
        let mut looks: HashMap<(Option<&str>, Option<&str>), CellStyle> = HashMap::new();
        let mut out = Vec::with_capacity(rows.len());
        let mut repeated = 0usize;
        for (r, row) in rows.iter().enumerate() {
            let mut cells: Vec<TableCell> = Vec::with_capacity(cols);
            for raw in &row.cells {
                let bytes: usize = if raw.repeat > 1 || row.repeat > 1 { raw.runs.iter().map(|r| r.text.len()).sum() } else { 0 };
                for _ in 0..raw.repeat.min(cols - cells.len()) {
                    let c = cells.len();
                    repeated = repeated.saturating_add(bytes);
                    if repeated > MAX_REPEATED_TEXT && bytes > 0 {
                        cells.push(TableCell::default());
                        continue;
                    }
                    if raw.covered {
                        cells.push(TableCell { covered: true, ..Default::default() });
                        continue;
                    }
                    let own = raw.style.as_deref().or(row.default_style.as_deref()).or(self.columns[c].1.as_deref());
                    let under = defs.template_style(&self.look, (r, c), grid);
                    let style = looks.entry((own, under)).or_insert_with(|| {
                        let mut s = own.map(|n| defs.cell_style(n)).unwrap_or_default();
                        if let Some(t) = under {
                            s.over(&defs.cell_style(t));
                        }
                        if let Some(d) = &defs.repeated {
                            s.text.font = s.text.font.take().filter(|f| *f != d.font);
                            if s.text.size_hp.is_some_and(|hp| hp == (d.size_pt * 2.0).round() as u16) {
                                (s.text.size_hp, s.text.size_cpt) = (None, None);
                            }
                        }
                        s
                    });
                    cells.push(raw.resolve(style, defs, text, graphics, scale));
                }
            }
            // Every row as long as the grid: the canvas places a cell's
            // edges by its column (#2605).
            cells.resize(cols, TableCell::default());
            out.push(cells);
        }
        Some(TableData {
            // Points, not model units: the drawn rows are the stated ones in
            // the columns' units (`TableData::stated_rows`).
            col_widths,
            row_heights,
            rows: out,
            first_row: self.look.first_row,
            band_row: self.look.band_rows,
            first_col: self.look.first_col,
            accent: None,
            cell_margins: Some((PADDING_PT.0 * scale.0, PADDING_PT.1 * scale.1)),
            style_id: Some(NO_STYLE_ID.to_string()),
            file_bold: None,
            text_factor: Default::default(),
        })
    }
}

/// Fit column widths or row heights to the frame's `total`, which is what
/// Impress draws: those left at zero (its "optimal" ones) share what the
/// stated ones leave, then all scale alike.
fn fill_frame(sizes: &mut [f64], total: f64) {
    if total <= 0.0 {
        return;
    }
    let unset = sizes.iter().filter(|s| **s <= 0.0).count();
    if unset > 0 {
        let share = (total - sizes.iter().sum::<f64>()).max(0.0) / unset as f64;
        for s in sizes.iter_mut().filter(|s| **s <= 0.0) {
            *s = share;
        }
    }
    let sum: f64 = sizes.iter().sum();
    if sum > 0.0 {
        for s in sizes.iter_mut() {
            *s *= total / sum;
        }
    }
}

impl RawCell {
    /// The cell under its resolved `style`.
    fn resolve(
        &self,
        style: &CellStyle,
        defs: &TableDefs,
        text: &crate::odp_text::TextDefs,
        graphics: &crate::odp_graphics::GraphicDefs,
        scale: (f64, f64),
    ) -> TableCell {
        // A paragraph's own text properties, over the cell's.
        let para_text = |i: usize| -> TextProps {
            let mut t = self
                .para_styles
                .get(i)
                .and_then(|(n, _)| defs.style("paragraph", n.as_deref()?))
                .map(|p| p.text.clone())
                .unwrap_or_default();
            t.over(&style.text);
            t
        };
        let mut runs = self.runs.clone();
        for (i, run) in runs.iter_mut().enumerate() {
            let para = self.para_styles.iter().rposition(|(_, at)| *at <= i).unwrap_or(0);
            let said = self.spans.iter().rev().find(|(r, _)| r.contains(&i)).and_then(|(_, n)| defs.style("text", n.as_deref()?));
            para_text(para).under(&mut run.style, said.map(|s| &s.text));
        }
        let mut paras = self.paras.clone();
        for (i, para) in paras.iter_mut().enumerate() {
            let (name, at) = self.para_styles.get(i).cloned().unwrap_or_default();
            if !text.states_align(name.as_deref()) {
                para.align = style.align.unwrap_or(para.align);
            }
            // A blank paragraph is as tall as the text it would hold.
            let next = self.para_styles.get(i + 1).map_or(self.runs.len(), |(_, n)| *n);
            if at >= next {
                let mut end = RunStyle::default();
                para_text(i).under(&mut end, None);
                para.end_run = end.font_size_hp.is_some().then_some(end);
            }
        }
        if paras.iter().all(|p| *p == ParaStyle::default()) {
            paras.clear();
        }
        let fill = match style.fill.as_deref() {
            _ if style.clear == Some(true) => None,
            Some("solid") | None => style.fill_color,
            Some("gradient") => style.gradient.as_deref().and_then(|g| graphics.gradient_mean(g)),
            _ => None,
        };
        let pad = |i: usize, d: f64, k: f64| style.padding[i].unwrap_or(d) * k;
        TableCell {
            runs,
            fill,
            col_span: self.span.0,
            row_span: self.span.1,
            covered: false,
            margins: style.padding.iter().any(Option::is_some).then(|| {
                (
                    pad(0, PADDING_PT.0, scale.0),
                    pad(1, PADDING_PT.1, scale.1),
                    pad(2, PADDING_PT.0, scale.0),
                    pad(3, PADDING_PT.1, scale.1),
                )
            }),
            paras,
            anchor: style.anchor.unwrap_or_default(),
            no_fill: false,
            edges: style.borders.map(Option::flatten),
        }
    }
}

// ── Writing ──────────────────────────────────────────────────────────

fn pt(v: f64) -> String {
    format!("{}pt", (v * 1e4).round() / 1e4)
}

/// The automatic styles a part's tables need: each family's distinct
/// contents, named under a prefix in first-use order.
#[derive(Debug, Default)]
pub(crate) struct TableStyles {
    prefix: String,
    columns: Vec<String>,
    rows: Vec<String>,
    cells: Vec<String>,
    document: DocumentText,
}

fn named(list: &mut Vec<String>, prefix: &str, kind: &str, body: String) -> String {
    let i = list.iter().position(|b| *b == body).unwrap_or_else(|| {
        list.push(body);
        list.len() - 1
    });
    format!("{prefix}{kind}{}", i + 1)
}

/// The edges cell (`r`, `c`) is drawn with, left, right, top and bottom:
/// its own, else the rules the table's style draws there.
fn drawn_edges(table: &TableData, (r, c): (usize, usize), (rows, cols): (usize, usize)) -> [Option<CellEdge>; 4] {
    let cell = &table.rows[r][c];
    let (cs, rs) = cell.span();
    let (first_col, last_col) = (c == 0, c + cs >= cols);
    let (first_row, last_row) = (r == 0, r + rs >= rows);
    let rules = table.rules();
    let line = |on: bool, width: Option<f64>| -> Option<CellEdge> {
        let rules = rules.as_ref().filter(|_| on)?;
        Some(CellEdge { color: Some(rules.color), width_pt: width.unwrap_or(rules.width_pt) })
    };
    let rule = |pick: fn(&crate::engine::table::Rules) -> bool| rules.as_ref().is_some_and(pick);
    let (outer, across) = (rule(|r| r.outer), rule(|r| r.outer || r.top_bottom));
    let (inside_h, inside_v) = (rule(|r| r.inside_h), rule(|r| r.inside_v));
    let header = rules.as_ref().and_then(|r| r.header);
    let under_header = |at: usize| header.filter(|_| at == 1);
    let styled = [
        line(if first_col { outer } else { inside_v }, None),
        line(if last_col { outer } else { inside_v }, None),
        line(if first_row { across } else { inside_h || under_header(r).is_some() }, under_header(r)),
        line(if last_row { across } else { inside_h || under_header(r + rs).is_some() }, under_header(r + rs)),
    ];
    std::array::from_fn(|i| cell.edges[i].or(styled[i]).filter(|e| e.color.is_some()))
}

impl TableStyles {
    pub(crate) fn new(prefix: &str, document: DocumentText) -> Self {
        TableStyles { prefix: prefix.to_string(), document, ..Default::default() }
    }

    /// The style cell (`r`, `c`) is painted by: what the table's own style
    /// gives it, and what the cell states over that. `width` maps a
    /// length in the model's points onto the written page's.
    fn cell_name(&mut self, table: &TableData, at: (usize, usize), grid: (usize, usize), width: fn(f64) -> f64) -> String {
        let cell = &table.rows[at.0][at.1];
        let paint = table.cell_paint(at.0, at.1);
        let fill = match paint.fill {
            Some(c) => format!("draw:fill=\"solid\" draw:fill-color=\"#{}\"", c.to_hex().to_lowercase()),
            None => "draw:fill=\"none\"".to_string(),
        };
        let anchor = match cell.anchor {
            Anchor::Top => "top",
            Anchor::Middle => "middle",
            Anchor::Bottom => "bottom",
        };
        let (mx, my) = table.margins();
        let (l, t, r, b) = cell.margins.unwrap_or((mx, my, mx, my));
        let (l, r) = (pt(crate::odp::page_x(l)), pt(crate::odp::page_x(r)));
        let (t, b) = (pt(crate::odp::page_y(t)), pt(crate::odp::page_y(b)));
        let borders: String = ["left", "right", "top", "bottom"]
            .iter()
            .zip(drawn_edges(table, at, grid))
            .map(|(side, edge)| match edge {
                Some(CellEdge { color: Some(c), width_pt }) => {
                    format!(" fo:border-{side}=\"{} solid #{}\"", pt(width(width_pt) / BORDER_DRAWN), c.to_hex().to_lowercase())
                }
                _ => format!(" fo:border-{side}=\"none\""),
            })
            .collect();
        // A blank cell's row is as tall as the text it would hold.
        let blank = cell.paras.first().and_then(|p| p.end_run.as_ref()).and_then(|r| r.size_pt()).filter(|_| cell.runs.is_empty());
        let mut text = format!(
            " fo:font-family=\"{}\" fo:font-size=\"{}pt\"",
            crate::odp::esc(&self.document.font),
            blank.map_or(self.document.size_pt, width)
        );
        if paint.text != Color(0, 0, 0) {
            text.push_str(&format!(" fo:color=\"#{}\"", paint.text.to_hex().to_lowercase()));
        }
        if paint.bold {
            text.push_str(" fo:font-weight=\"bold\"");
        }
        let body = format!(
            "<loext:graphic-properties {fill} draw:textarea-vertical-align=\"{anchor}\" fo:padding-left=\"{l}\" \
             fo:padding-top=\"{t}\" fo:padding-right=\"{r}\" fo:padding-bottom=\"{b}\"/>\
             <style:paragraph-properties{borders}/><style:text-properties{text}/>"
        );
        named(&mut self.cells, &self.prefix, "ce", body)
    }

    /// A `table:table` for a frame `w` by `h` model units, and the height
    /// of its rows in them: a frame Impress reads stretches its rows, which
    /// Decks and PowerPoint don't. `inner` writes a cell's paragraphs.
    pub(crate) fn table(
        &mut self,
        table: &TableData,
        (w, h): (f64, f64),
        width: fn(f64) -> f64,
        mut inner: impl FnMut(&TableCell) -> String,
    ) -> (String, f64) {
        use crate::odp::{page_x, page_y};
        let (cols, _) = table.fitted(w, h);
        // Rows are stated in the columns' units; a table that states none
        // shares out its frame, which is in the page's vertical ones.
        let stated = table.col_widths.iter().sum::<f64>() > 0.0 && table.row_heights.iter().sum::<f64>() > 0.0;
        let heights: Vec<f64> = table.stated_rows(w, h).into_iter().map(|r| if stated { page_x(r) } else { page_y(r) }).collect();
        let flags: String = [
            (table.first_row, "first-row"),
            (table.first_col, "first-column"),
            (table.band_row, "banding-rows"),
        ]
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, part)| format!(" table:use-{part}-styles=\"true\""))
        .collect();
        let mut out = format!("<table:table{flags}>");
        let grid = (table.rows.len(), table.rows.iter().map(Vec::len).max().unwrap_or(0));
        for c in 0..grid.1 {
            let style = cols.get(c).map(|w| {
                let body = format!("<style:table-column-properties style:column-width=\"{}\"/>", pt(page_x(*w)));
                format!(" table:style-name=\"{}\"", named(&mut self.columns, &self.prefix, "co", body))
            });
            out.push_str(&format!("<table:table-column{}/>", style.unwrap_or_default()));
        }
        let owners = table.owners();
        for (r, row) in table.rows.iter().enumerate() {
            let style = heights.get(r).map(|h| {
                let body = format!("<style:table-row-properties style:row-height=\"{}\"/>", pt(*h));
                format!(" table:style-name=\"{}\"", named(&mut self.rows, &self.prefix, "ro", body))
            });
            out.push_str(&format!("<table:table-row{}>", style.unwrap_or_default()));
            for (c, cell) in row.iter().enumerate() {
                // A cell a merged one covers is ODF's covered cell; the
                // merged one says how far it spans.
                if owners.get(r).and_then(|o| o.get(c)).is_some_and(|o| *o != (r, c)) {
                    out.push_str("<table:covered-table-cell/>");
                    continue;
                }
                let (cs, rs) = cell.span();
                let mut attrs = format!(" table:style-name=\"{}\"", self.cell_name(table, (r, c), grid, width));
                if cs > 1 {
                    attrs.push_str(&format!(" table:number-columns-spanned=\"{cs}\""));
                }
                if rs > 1 {
                    attrs.push_str(&format!(" table:number-rows-spanned=\"{rs}\""));
                }
                out.push_str(&format!("<table:table-cell{attrs}>{}</table:table-cell>", inner(cell)));
            }
            out.push_str("</table:table-row>");
        }
        out.push_str("</table:table>");
        let tall = heights.iter().sum::<f64>() / page_y(1.0);
        (out, if tall > 0.0 && (tall - h).abs() > h * 1e-3 { tall } else { h })
    }

    /// The declarations, for `office:automatic-styles`.
    pub(crate) fn declare(&self) -> String {
        let mut out = String::new();
        for (list, kind, family) in [(&self.columns, "co", "table-column"), (&self.rows, "ro", "table-row"), (&self.cells, "ce", "table-cell")] {
            for (i, body) in list.iter().enumerate() {
                out.push_str(&format!(
                    "<style:style style:name=\"{}{kind}{}\" style:family=\"{family}\">{body}</style:style>",
                    self.prefix,
                    i + 1
                ));
            }
        }
        out
    }
}
