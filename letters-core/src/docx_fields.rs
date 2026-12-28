// SPDX-License-Identifier: GPL-3.0-or-later
//
// docx_fields.rs — page-number fields in .docx headers and footers.
//
// The model's header and footer are text templates in which "{page}" and
// "{total}" stand for the page number and page count; the layout engine
// fills them per page (`layout::page_field_text`). In .docx they are Word
// fields: PAGE and NUMPAGES, simple (`w:fldSimple`) or complex
// (`w:fldChar` begin / `w:instrText` / separate / result / end). rdocx
// reads a header's text with each field's cached result ("1"), which put
// the same number on every page, and wrote "{page}" as literal text.

use std::collections::HashMap;
use std::rc::Rc;

/// "{page}" / "{total}" for a field instruction, if it is one of those.
fn placeholder(instr: &str) -> Option<&'static str> {
    match instr.split_whitespace().next()?.to_ascii_uppercase().as_str() {
        "PAGE" => Some("{page}"),
        "NUMPAGES" | "SECTIONPAGES" => Some("{total}"),
        _ => None,
    }
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// The attribute `attr` of the tag starting at `xml[at..]`.
fn attr(xml: &str, at: usize, attr: &str) -> Option<String> {
    let tag = &xml[at..at + xml[at..].find('>')?];
    let key = format!("{attr}=\"");
    let v = tag.find(&key)? + key.len();
    Some(unescape(&tag[v..v + tag[v..].find('"')?]))
}

/// A text box's text: its paragraphs' runs, joined by '\n'.
fn box_text(xml: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut i = 0;
    while let Some(off) = xml[i..].find('<') {
        let at = i + off;
        let rest = &xml[at..];
        let tag_end = at + rest.find('>').map_or(rest.len(), |e| e + 1);
        if rest.starts_with("<w:p>") || rest.starts_with("<w:p ") {
            lines.push(String::new());
        } else if (rest.starts_with("<w:t>") || rest.starts_with("<w:t ")) && !xml[at..tag_end].ends_with("/>") {
            let close = xml[tag_end..].find("</w:t>").map_or(tag_end, |c| tag_end + c);
            if lines.is_empty() {
                lines.push(String::new());
            }
            lines.last_mut().unwrap().push_str(&unescape(&xml[tag_end..close]));
            i = close;
            continue;
        }
        i = tag_end;
    }
    lines.retain(|l| !l.trim().is_empty());
    lines.join("\n")
}

/// A header or footer part's text as a template: paragraphs joined by
/// '\n', PAGE and NUMPAGES fields as "{page}" and "{total}", their cached
/// results dropped. `None` when the part holds no such field (rdocx's own
/// reading is then used as it is).
pub fn template(part_xml: &str) -> Option<String> {
    let (text, found, _) = walk(part_xml);
    found.then_some(text)
}

/// A header or footer part's text as `template` reads it, whether or not
/// it holds a page field: a section's own header or footer, which rdocx
/// reads only for the document's last section.
#[cfg(test)]
pub(crate) fn story_text(part_xml: &str) -> String {
    walk(part_xml).0
}

/// A header or footer part's text as `story_text` reads it, with each of
/// its lines' alignment, look and tab stops (`styles_xml` for what their
/// paragraph styles give them).
pub(crate) fn story(part_xml: &str, styles_xml: &str) -> (String, Vec<crate::model::HfLine>) {
    let (text, _, starts) = walk(part_xml);
    // Each helper below once searched the whole part before a paragraph
    // for each paragraph, so a part of many paragraphs took time as their
    // square (#2696). The tags they look for are found once, and what a
    // box, a row or a style gives is worked out once for each.
    let marks = Marks::new(part_xml);
    let mut styles = Styles::new(styles_xml);
    let mut boxes: HashMap<usize, BoxPlace> = HashMap::new();
    let mut rows = RowCells::default();
    let lines = starts
        .into_iter()
        .map(|at| {
            let mut line = line_of(part_xml, at, &mut styles);
            let anchor = marks.box_anchor(at);
            let place = anchor.map(|(a, end)| *boxes.entry(a).or_insert_with(|| BoxPlace::of(&part_xml[a..end])));
            // A text box's line sits across the page as the box does, and
            // floats where the box is on the page.
            if let Some(a) = place.and_then(|p| p.alignment) {
                // The box keeps the width its extent gives, and sets the
                // paragraph's own alignment inside it.
                if let Some(w) = place.and_then(|p| p.width) {
                    line.float_width_pt = Some(w);
                    line.float_text_alignment = line.alignment;
                }
                line.alignment = a;
            }
            line.float = place.and_then(|p| p.float);
            if line.float.is_none() {
                line.float_width_pt = None;
                line.float_text_alignment = Default::default();
            }
            if anchor.is_none() {
                line.cell = rows.cell(part_xml, &marks, at);
            }
            line
        })
        .collect();
    (text, lines)
}

/// Where a part's tags that `story`'s helpers look for are, each list in
/// order. Like those helpers it reads the part as text, so a tag inside a
/// comment counts.
struct Marks {
    /// `<wp:anchor` followed by a space or `>`.
    anchors: Vec<usize>,
    anchor_closes: Vec<usize>,
    boxes: Vec<usize>,
    /// `<w:tbl` followed by `>` (`tables_bare`) or a space (`tables_attr`).
    tables_bare: Vec<usize>,
    tables_attr: Vec<usize>,
    /// `</w:tbl` followed by `>` or a space; `</w:tbl>` alone.
    table_closes: Vec<usize>,
    table_ends: Vec<usize>,
    /// Any tag that starts `<w:tc`.
    cell_tags: Vec<usize>,
    rows_bare: Vec<usize>,
    rows_attr: Vec<usize>,
    row_ends: Vec<usize>,
    len: usize,
}

impl Marks {
    fn new(xml: &str) -> Self {
        let at = |tag: &str| xml.match_indices(tag).map(|(i, _)| i).collect::<Vec<_>>();
        let followed = |tag: &str, next: &[u8]| {
            xml.match_indices(tag).map(|(i, _)| i).filter(|i| xml.as_bytes().get(i + tag.len()).is_some_and(|b| next.contains(b))).collect::<Vec<_>>()
        };
        Self {
            anchors: followed("<wp:anchor", b" >"),
            anchor_closes: at("</wp:anchor>"),
            boxes: at("<w:txbxContent>"),
            tables_bare: at("<w:tbl>"),
            tables_attr: at("<w:tbl "),
            table_closes: followed("</w:tbl", b" >"),
            table_ends: at("</w:tbl>"),
            cell_tags: at("<w:tc"),
            rows_bare: at("<w:tr>"),
            rows_attr: at("<w:tr "),
            row_ends: at("</w:tr>"),
            len: xml.len(),
        }
    }

    /// The start and end of the `wp:anchor` element the text box whose
    /// paragraph starts at `at` is in (as `box_anchor` finds it).
    fn box_anchor(&self, at: usize) -> Option<(usize, usize)> {
        let a = last_before(&self.anchors, at)?;
        if first_from(&self.anchor_closes, a).is_some_and(|c| c < at) || !first_from(&self.boxes, a).is_some_and(|b| b < at) {
            return None;
        }
        Some((a, first_from(&self.anchor_closes, at).unwrap_or(self.len)))
    }
}

/// The last of the ordered `marks` before `at`.
fn last_before(marks: &[usize], at: usize) -> Option<usize> {
    marks.partition_point(|&m| m < at).checked_sub(1).map(|i| marks[i])
}

/// The first of the ordered `marks` at or after `at`.
fn first_from(marks: &[usize], at: usize) -> Option<usize> {
    marks.get(marks.partition_point(|&m| m < at)).copied()
}

/// Where a text box puts its lines: across the page, how wide, and
/// against the page's top or bottom.
#[derive(Clone, Copy)]
struct BoxPlace {
    alignment: Option<crate::model::Alignment>,
    width: Option<f64>,
    float: Option<crate::model::HfFloat>,
}

impl BoxPlace {
    fn of(anchor: &str) -> Self {
        Self { alignment: box_alignment(anchor), width: box_width(anchor), float: box_float(anchor) }
    }
}

/// The cells of the rows `story` has met, each worked out once.
#[derive(Default)]
struct RowCells {
    /// By the table's start and end: its grid, indent and cell margins.
    tables: HashMap<(usize, usize), Option<TableLook>>,
    /// By the table's and the row's start and end: each cell's span in the
    /// part and the cell it makes, or none where the row has text in more
    /// or fewer than one cell.
    rows: HashMap<(usize, usize, usize, usize), Option<Vec<CellSpan>>>,
}

/// A cell's start and end in the part, and the cell it makes.
type CellSpan = (usize, usize, Option<crate::model::HfCell>);

struct TableLook {
    grid: Vec<f64>,
    /// `edges[k]` is the width of the first `k` grid columns together.
    edges: Vec<f64>,
    indent: f64,
    /// The left and right cell margins the table's `w:tblCellMar` sets.
    /// Read once here: a row asks for them for each of its cells.
    margins: (Option<f64>, Option<f64>),
}

impl RowCells {
    /// The table cell the paragraph starting at `part_xml[at..]` is set
    /// in, as `table_cell` finds it.
    fn cell(&mut self, part_xml: &str, marks: &Marks, at: usize) -> Option<crate::model::HfCell> {
        let count = |m: &[usize]| m.partition_point(|&i| i < at);
        if count(&marks.tables_bare) + count(&marks.tables_attr) != count(&marks.table_closes) + 1 || last_before(&marks.cell_tags, at).is_none() {
            return None;
        }
        let tbl_at = last_before(&marks.tables_bare, at).or_else(|| last_before(&marks.tables_attr, at))?;
        let row_at = last_before(&marks.rows_bare, at).into_iter().chain(last_before(&marks.rows_attr, at)).max()?;
        if row_at < tbl_at {
            return None;
        }
        let row_end = first_from(&marks.row_ends, at)?;
        let tbl_end = first_from(&marks.table_ends, at)?;
        let look = self.tables.entry((tbl_at, tbl_end)).or_insert_with(|| TableLook::of(part_xml, tbl_at, tbl_end));
        let cells = self
            .rows
            .entry((tbl_at, tbl_end, row_at, row_end))
            .or_insert_with(|| row_cells(part_xml, row_at, row_end, look.as_ref()))
            .as_ref()?;
        let mine = cells.partition_point(|&(start, _, _)| start < at).checked_sub(1)?;
        let (start, end, cell) = cells[mine];
        (start < at && at < end).then_some(cell).flatten()
    }
}

impl TableLook {
    fn of(part_xml: &str, tbl_at: usize, tbl_end: usize) -> Option<Self> {
        let table = &part_xml[tbl_at..tbl_end];
        let grid: Vec<f64> = table
            .find("<w:tblGrid>")
            .map(|g| {
                let g = &table[g..table[g..].find("</w:tblGrid>").map_or(table.len(), |e| g + e)];
                g.match_indices("<w:gridCol").filter_map(|(c, _)| attr(g, c, "w:w").and_then(|v| v.parse::<f64>().ok())).map(|w| w / 20.0).collect()
            })
            .unwrap_or_default();
        if grid.is_empty() || grid.iter().any(|w| !w.is_finite() || *w <= 0.0) {
            return None;
        }
        let pr_start = table.find("<w:tblPr>");
        let tbl_pr = pr_start.map_or("", |p| &table[p..table[p..].find("</w:tblPr>").map_or(table.len(), |e| p + e)]);
        let indent = tbl_pr.find("<w:tblInd").and_then(|i| attr(tbl_pr, i, "w:w")).and_then(|v| v.parse::<f64>().ok()).map_or(0.0, |w| w / 20.0);
        let tbl_mar = tbl_pr.find("<w:tblCellMar>").map_or("", |m| &tbl_pr[m..]);
        let margins = (cell_margin(tbl_mar, "left"), cell_margin(tbl_mar, "right"));
        let mut edges = vec![grid[..0].iter().sum::<f64>()];
        for w in &grid {
            edges.push(edges[edges.len() - 1] + w);
        }
        Some(Self { grid, edges, indent, margins })
    }
}

/// The cells of the row at `part_xml[row_at..row_end]`, each as its span
/// and the cell it makes (`table_cell`'s reading).
fn row_cells(part_xml: &str, row_at: usize, row_end: usize, look: Option<&TableLook>) -> Option<Vec<CellSpan>> {
    let row = &part_xml[row_at..row_end];
    let mut cells: Vec<&str> = Vec::new();
    let mut i = 0;
    // One pass over the row's cell tags, in either spelling. A search for
    // each spelling from every cell's end read the rest of the row once
    // for each cell when the row held only the other one.
    for (start, _) in row.match_indices("<w:tc") {
        if start < i || !matches!(row.as_bytes().get(start + 5), Some(b'>' | b' ')) {
            continue;
        }
        let end = row[start..].find("</w:tc>").map_or(row.len(), |e| start + e);
        cells.push(&row[start..end]);
        i = end;
    }
    let has_text = |c: &str| c.contains("<w:t>") || c.contains("<w:t ");
    if cells.iter().filter(|c| has_text(c)).count() != 1 {
        return None;
    }
    let span = |c: &str| c.find("<w:gridSpan").and_then(|g| attr(c, g, "w:val")).and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).max(1);
    let mut col: usize = 0;
    let mut out = Vec::with_capacity(cells.len());
    for c in &cells {
        let start = row_at + (c.as_ptr() as usize - row.as_ptr() as usize);
        let width_cols = span(c);
        let made = look.and_then(|look| {
            // A span past the grid, however large the file makes it.
            let end = col.checked_add(width_cols).filter(|end| *end <= look.grid.len())?;
            // The cell's margins: its own, else the table's, else Word's 0.075in.
            let tc_pr = c.find("<w:tcMar>").map_or("", |p| &c[p..]);
            let left = cell_margin(tc_pr, "left").or(look.margins.0).unwrap_or(5.4);
            let right = cell_margin(tc_pr, "right").or(look.margins.1).unwrap_or(5.4);
            let x = look.indent + look.edges[col];
            let w: f64 = look.grid[col..end].iter().sum();
            Some(crate::model::HfCell { left_pt: x + left, width_pt: (w - left - right).max(1.0) })
        });
        out.push((start, start + c.len(), made));
        col = col.saturating_add(width_cols);
    }
    Some(out)
}

/// A cell margin in points: the `w:w` of the first `w:left` or `w:right`
/// (`side`) in `scope`, a `w:tcMar` or a `w:tblCellMar` and what follows it.
fn cell_margin(scope: &str, side: &str) -> Option<f64> {
    let at = scope.find(&format!("<w:{side} "))?;
    attr(scope, at, "w:w").and_then(|v| v.parse::<f64>().ok()).map(|w| w / 20.0)
}

/// The `wp:anchor` element the text box whose paragraph starts at
/// `part_xml[at..]` is in; `None` for a paragraph not in a box. The
/// reference `Marks::box_anchor` is checked against.
#[cfg(test)]
fn box_anchor(part_xml: &str, at: usize) -> Option<&str> {
    let before = &part_xml[..at];
    let anchor = before.match_indices("<wp:anchor").map(|(a, _)| a).filter(|&a| matches!(before.as_bytes().get(a + 10), Some(b' ' | b'>'))).last()?;
    if before[anchor..].contains("</wp:anchor>") || !before[anchor..].contains("<w:txbxContent>") {
        return None;
    }
    let end = part_xml[at..].find("</wp:anchor>").map_or(part_xml.len(), |e| at + e);
    Some(&part_xml[anchor..end])
}

/// How much further in from the page's edge LibreOffice draws the text of
/// a box aligned to the page's top or bottom than its inset puts it: 2mm,
/// whatever the font, the box's height or inset, the header distance or
/// the margin (LibreOffice 24.2: a top-aligned box's text 5.7pt below its
/// inset, a bottom-aligned one's foot 5.67pt above it; a box placed by
/// offset gets none). Its box is where Word puts it; only the text moves
/// (render-real `crime-supervisor-declaration-form`, whose "OFFICIAL"
/// marking stood 7px out from LibreOffice's on every page).
pub(crate) const ALIGNED_BOX_TEXT_PT: f64 = 2.0 * 72.0 / 25.4;

/// Where the text box whose paragraph starts at `part_xml[at..]` floats:
/// set against the page's top or bottom edge (`wp:positionV` from the
/// page, by alignment or offset), its text inset by the box's
/// `tIns`/`bIns`. `None` for a box placed against anything else.
fn box_float(anchor: &str) -> Option<crate::model::HfFloat> {
    use crate::model::HfFloat;
    let v_at = anchor.find("<wp:positionV")?;
    let v = &anchor[v_at..v_at + anchor[v_at..].find("</wp:positionV>")?];
    if attr(v, 0, "relativeFrom").as_deref() != Some("page") {
        return None;
    }
    let inner = |tag: &str| {
        let open = format!("<{tag}>");
        let start = v.find(&open)? + open.len();
        Some(v[start..start + v[start..].find('<')?].trim().to_string())
    };
    // The box's insets, Word's 0.05in where it gives none.
    let body = anchor.find("<wps:bodyPr").map_or("", |b| &anchor[b..]);
    let inset = |name: &str| attr(body, 0, name).and_then(|v| v.parse::<f64>().ok()).unwrap_or(45_720.0) / 12_700.0;
    match inner("wp:align").as_deref() {
        Some("top") => Some(HfFloat::Top(inset("tIns") + ALIGNED_BOX_TEXT_PT)),
        Some("bottom") => Some(HfFloat::Bottom(inset("bIns") + ALIGNED_BOX_TEXT_PT)),
        Some(_) => None,
        None => inner("wp:posOffset").and_then(|o| o.parse::<f64>().ok()).map(|o| HfFloat::Top(o / 12_700.0 + inset("tIns"))),
    }
}

/// The width in points of the text box whose paragraph starts at
/// `part_xml[at..]` (its `wp:extent`); `None` for a paragraph not in a
/// box, or a box with no usable width.
fn box_width(anchor: &str) -> Option<f64> {
    let e = anchor.find("<wp:extent")?;
    attr(anchor, e, "cx").and_then(|v| v.parse::<f64>().ok()).map(|emu| emu / 12_700.0).filter(|w| w.is_finite() && *w > 0.0)
}

/// The table cell the paragraph starting at `part_xml[at..]` is set in,
/// when it is the one cell of its row with text in a table of fixed
/// columns (`w:tblGrid`): from the text's left margin to the cell's
/// text, and its width, in points. `None` for a paragraph outside a table,
/// in a nested one, in a row with text in two cells, or in a table without
/// a grid.
#[cfg(test)]
fn table_cell(part_xml: &str, at: usize) -> Option<crate::model::HfCell> {
    let before = &part_xml[..at];
    let opens = |tag: &str, hay: &str| hay.match_indices(tag).filter(|(i, _)| matches!(hay.as_bytes().get(i + tag.len()), Some(b'>' | b' '))).count();
    if opens("<w:tbl", before) != opens("</w:tbl", before) + 1 || before.rfind("<w:tc").is_none() {
        return None;
    }
    let tbl_at = before.rfind("<w:tbl>").or_else(|| before.rfind("<w:tbl "))?;
    let row_at = before.rfind("<w:tr>").into_iter().chain(before.rfind("<w:tr ")).max()?;
    if row_at < tbl_at {
        return None;
    }
    let row_end = part_xml[at..].find("</w:tr>").map(|e| at + e)?;
    let tbl_end = part_xml[at..].find("</w:tbl>").map(|e| at + e)?;
    let (table, row) = (&part_xml[tbl_at..tbl_end], &part_xml[row_at..row_end]);
    // The cells of the row, each as its markup.
    let mut cells: Vec<&str> = Vec::new();
    let mut i = 0;
    while let Some(off) = row[i..].find("<w:tc>").into_iter().chain(row[i..].find("<w:tc ")).min() {
        let start = i + off;
        let end = row[start..].find("</w:tc>").map_or(row.len(), |e| start + e);
        cells.push(&row[start..end]);
        i = end;
    }
    let has_text = |c: &str| c.contains("<w:t>") || c.contains("<w:t ");
    if cells.iter().filter(|c| has_text(c)).count() != 1 {
        return None;
    }
    // The cell holding the paragraph: the one that spans `at`.
    let mine = cells.iter().position(|c| {
        let start = c.as_ptr() as usize - part_xml.as_ptr() as usize;
        start < at && at < start + c.len()
    })?;
    let grid: Vec<f64> = table
        .find("<w:tblGrid>")
        .map(|g| {
            let g = &table[g..table[g..].find("</w:tblGrid>").map_or(table.len(), |e| g + e)];
            g.match_indices("<w:gridCol").filter_map(|(c, _)| attr(g, c, "w:w").and_then(|v| v.parse::<f64>().ok())).map(|w| w / 20.0).collect()
        })
        .unwrap_or_default();
    if grid.is_empty() || grid.iter().any(|w| !w.is_finite() || *w <= 0.0) {
        return None;
    }
    let span = |c: &str| {
        c.find("<w:gridSpan").and_then(|g| attr(c, g, "w:val")).and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).max(1)
    };
    let col: usize = cells[..mine].iter().map(|c| span(c)).sum();
    let width_cols = span(cells[mine]);
    if col + width_cols > grid.len() {
        return None;
    }
    let tbl_pr = table.find("<w:tblPr>").map_or("", |p| &table[p..table[p..].find("</w:tblPr>").map_or(table.len(), |e| p + e)]);
    let indent = tbl_pr.find("<w:tblInd").and_then(|i| attr(tbl_pr, i, "w:w")).and_then(|v| v.parse::<f64>().ok()).map_or(0.0, |w| w / 20.0);
    // The cell's margins: its own, else the table's, else Word's 0.075in.
    let margin = |scope: &str, side: &str| {
        let tag = format!("<w:{side} ");
        let at = scope.find(&tag)?;
        attr(scope, at, "w:w").and_then(|v| v.parse::<f64>().ok()).map(|w| w / 20.0)
    };
    let tc_pr = cells[mine].find("<w:tcMar>").map_or("", |p| &cells[mine][p..]);
    let tbl_mar = tbl_pr.find("<w:tblCellMar>").map_or("", |p| &tbl_pr[p..]);
    let side = |name: &str| margin(tc_pr, name).or_else(|| margin(tbl_mar, name)).unwrap_or(5.4);
    let (left, right) = (side("left"), side("right"));
    let x = indent + grid[..col].iter().sum::<f64>();
    let w: f64 = grid[col..col + width_cols].iter().sum();
    Some(crate::model::HfCell { left_pt: x + left, width_pt: (w - left - right).max(1.0) })
}

/// How the text box whose paragraph starts at `part_xml[at..]` is
/// aligned across the page or margins (`wp:positionH`'s `wp:align`);
/// `None` for a paragraph not in a box, or a box placed by offset.
fn box_alignment(anchor: &str) -> Option<crate::model::Alignment> {
    use crate::model::Alignment;
    let h = anchor;
    let h = &h[h.find("<wp:positionH")?..];
    let h = &h[..h.find("</wp:positionH>")?];
    let v = &h[h.find("<wp:align>")? + "<wp:align>".len()..];
    match &v[..v.find('<')?] {
        "center" => Some(Alignment::Center),
        "right" | "outside" => Some(Alignment::Right),
        "left" | "inside" => Some(Alignment::Left),
        _ => None,
    }
}

/// The walk behind `template`, `story_text` and `story`: the part's text,
/// whether it held a PAGE or NUMPAGES field, and where in `part_xml` the
/// paragraph each line of the text is starts.
fn walk(part_xml: &str) -> (String, bool, Vec<usize>) {
    // A part must end in a paragraph, so a table last in it is followed by
    // an empty one (as the writer adds); that one is not a line.
    let part_xml = match part_xml.rfind("</w:tbl>") {
        Some(t) => {
            let after = part_xml[t + "</w:tbl>".len()..].trim_start();
            let tail = after.strip_prefix("<w:p/>").or_else(|| after.strip_prefix("<w:p></w:p>"));
            if tail.is_some_and(|rest| rest.trim_start().starts_with("</")) { &part_xml[..t + "</w:tbl>".len()] } else { part_xml }
        }
        None => part_xml,
    };
    let mut out = String::new();
    let mut found = false;
    let mut starts: Vec<usize> = Vec::new();
    let mut paragraphs = 0;
    // Where the current paragraph's text starts in `out`.
    let mut para_start = 0;
    // Inside a complex field: collecting its instruction until `separate`,
    // then skipping its result until `end`.
    let mut complex: Option<(String, bool)> = None;
    let mut i = 0;
    while let Some(off) = part_xml[i..].find('<') {
        let at = i + off;
        let rest = &part_xml[at..];
        let name_end = rest.find([' ', '>', '/']).unwrap_or(rest.len());
        let name = &rest[1..name_end];
        let tag_end = at + rest.find('>').map_or(rest.len(), |e| e + 1);
        match name {
            // A text box floats over the header or footer. The part cannot
            // float it, so its text becomes a line of its own ahead of the
            // paragraph that anchors it, rather than running into that
            // paragraph's text; a fallback is a second copy of it.
            "w:txbxContent" | "mc:Fallback" if !rest[..rest.find('>').unwrap_or(0)].ends_with('/') => {
                let close = format!("</{name}>");
                let inner_end = part_xml[tag_end..].find(&close).map_or(part_xml.len(), |c| tag_end + c);
                if name == "w:txbxContent" {
                    let text = box_text(&part_xml[tag_end..inner_end]);
                    if !text.is_empty() {
                        out.insert_str(para_start, &format!("{text}\n"));
                        para_start += text.len() + 1;
                        // Its lines ahead of the paragraph that anchors it.
                        let own = paragraph_spans(&part_xml[tag_end..inner_end])
                            .into_iter()
                            .filter(|r| !box_text(&part_xml[tag_end + r.start..tag_end + r.end]).is_empty())
                            .map(|r| tag_end + r.start);
                        let at = starts.len().saturating_sub(1);
                        starts.splice(at..at, own);
                    }
                }
                i = (inner_end + close.len()).min(part_xml.len());
                continue;
            }
            "w:p" => {
                if paragraphs > 0 {
                    out.push('\n');
                }
                paragraphs += 1;
                para_start = out.len();
                starts.push(at);
            }
            "w:fldSimple" => {
                let instr = attr(part_xml, at, "w:instr").unwrap_or_default();
                if let Some(p) = placeholder(&instr) {
                    found = true;
                    out.push_str(p);
                    // Skip the cached result.
                    if !rest[..rest.find('>').unwrap_or(0)].ends_with('/') {
                        let close = part_xml[tag_end..].find("</w:fldSimple>").map_or(part_xml.len(), |c| tag_end + c + "</w:fldSimple>".len());
                        i = close;
                        continue;
                    }
                }
            }
            "w:fldChar" => match attr(part_xml, at, "w:fldCharType").as_deref() {
                Some("begin") => complex = Some((String::new(), false)),
                Some("separate") => {
                    if let Some((instr, in_result)) = complex.as_mut() {
                        if let Some(p) = placeholder(instr) {
                            found = true;
                            out.push_str(p);
                            *in_result = true;
                        } else {
                            // Not ours: show its result as text.
                            complex = None;
                        }
                    }
                }
                Some("end") => complex = None,
                _ => {}
            },
            "w:instrText" => {
                let close = part_xml[tag_end..].find("</w:instrText>").map_or(tag_end, |c| tag_end + c);
                if let Some((instr, _)) = complex.as_mut() {
                    instr.push_str(&unescape(&part_xml[tag_end..close]));
                }
                i = close;
                continue;
            }
            "w:t" if !rest[..rest.find('>').unwrap_or(0)].ends_with('/') => {
                let close = part_xml[tag_end..].find("</w:t>").map_or(tag_end, |c| tag_end + c);
                if !complex.as_ref().is_some_and(|c| c.1) {
                    out.push_str(&unescape(&part_xml[tag_end..close]));
                }
                i = close;
                continue;
            }
            // A run's tab; a tab stop's definition has a position.
            "w:tab" if attr(part_xml, at, "w:pos").is_none() => out.push('\t'),
            _ => {}
        }
        i = tag_end;
    }
    (out, found, starts)
}

/// Turn "{page}" and "{total}" in a written header or footer part's text
/// into PAGE and NUMPAGES fields.
pub fn fields(part_xml: &str) -> String {
    let field = |instr: &str| {
        format!(
            "</w:t></w:r><w:fldSimple w:instr=\" {instr} \"><w:r><w:t>1</w:t></w:r></w:fldSimple><w:r><w:t xml:space=\"preserve\">"
        )
    };
    part_xml
        .replace("<w:t>", "<w:t xml:space=\"preserve\">")
        .replace("{page}", &field("PAGE"))
        .replace("{total}", &field("NUMPAGES"))
}

/// The package paths of the default header and footer parts
/// ("word/header1.xml"): the first section's references, resolved
/// through the document's relationships. A document of one section has
/// one set of section properties, so this is its header and footer; in a
/// document of several the first section's are the document's own
/// (`Document::header`, its pictures and alignment).
pub fn default_parts(document_xml: &str, rels_xml: &str) -> (Option<String>, Option<String>) {
    let Some(first) = section_properties(document_xml).into_iter().next() else { return (None, None) };
    let sect = &document_xml[first];
    let part = |element: &str| default_reference(sect, element).and_then(|id| relationship_target(rels_xml, &id));
    (part("w:headerReference"), part("w:footerReference"))
}

/// The package paths of the first page's own header and footer parts,
/// when the first section gives its first page its own (`w:titlePg`):
/// `None` for a document whose first page has the others' header and
/// footer; a part of `None` within is a first page without one.
pub fn first_page_parts(document_xml: &str, rels_xml: &str) -> Option<(Option<String>, Option<String>)> {
    let first = section_properties(document_xml).into_iter().next()?;
    let sect = &document_xml[first];
    let at = sect.find("<w:titlePg").filter(|&at| matches!(sect.as_bytes().get(at + 10), Some(b' ' | b'/' | b'>')))?;
    if matches!(attr(sect, at, "w:val").as_deref(), Some("0" | "false" | "off")) {
        return None;
    }
    let part = |element: &str| typed_reference(sect, element, "first").and_then(|id| relationship_target(rels_xml, &id));
    Some((part("w:headerReference"), part("w:footerReference")))
}

/// Where each `w:sectPr` element of `document_xml` is, in document order
/// (the sections' own: paragraph-level ones, then the body's last). The
/// old value a `w:sectPrChange` holds is inside its section's element and
/// is not one of them.
pub(crate) fn section_properties(document_xml: &str) -> Vec<std::ops::Range<usize>> {
    const CLOSE: &str = "</w:sectPr>";
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(off) = document_xml[from..].find("<w:sectPr") {
        let at = from + off;
        // `<w:sectPrChange` is not a section's element.
        if !matches!(document_xml.as_bytes().get(at + 9), Some(b' ' | b'>' | b'/')) {
            from = at + 9;
            continue;
        }
        let Some(open_end) = document_xml[at..].find('>').map(|e| at + e + 1) else { break };
        if document_xml[..open_end].ends_with("/>") {
            found.push(at..open_end);
            from = open_end;
            continue;
        }
        // A change's own `w:sectPr` closes first: the section's element
        // closes after the change does.
        let first_close = document_xml[open_end..].find(CLOSE).map(|c| open_end + c);
        let change = document_xml[open_end..]
            .find("<w:sectPrChange")
            .map(|c| open_end + c)
            .filter(|&c| first_close.is_some_and(|close| c < close));
        let search = change.and_then(|c| document_xml[c..].find("</w:sectPrChange>").map(|e| c + e)).unwrap_or(open_end);
        let Some(close) = document_xml[search..].find(CLOSE).map(|c| search + c + CLOSE.len()) else { break };
        found.push(at..close);
        from = close;
    }
    found
}

/// The relationship id of the `default` reference `element`
/// (`w:headerReference`, `w:footerReference`) in a section's properties.
pub(crate) fn default_reference(sect_xml: &str, element: &str) -> Option<String> {
    typed_reference(sect_xml, element, "default")
}

/// The relationship id of the reference `element` of type `kind`
/// ("default", "first", "even") in a section's properties.
fn typed_reference(sect_xml: &str, element: &str, kind: &str) -> Option<String> {
    let mut from = 0;
    while let Some(off) = sect_xml[from..].find(&format!("<{element} ")) {
        let at = from + off;
        if attr(sect_xml, at, "w:type").as_deref() == Some(kind) {
            return attr(sect_xml, at, "r:id");
        }
        from = at + 1;
    }
    None
}

/// The package path of the part relationship `id` of
/// `word/document.xml` names ("word/header1.xml").
pub(crate) fn relationship_target(rels_xml: &str, id: &str) -> Option<String> {
    let mut from = 0;
    while let Some(off) = rels_xml[from..].find("<Relationship ") {
        let at = from + off;
        if attr(rels_xml, at, "Id").as_deref() == Some(id) {
            let target = attr(rels_xml, at, "Target")?;
            return Some(match target.strip_prefix('/') {
                Some(abs) => abs.to_string(),
                None => format!("word/{target}"),
            });
        }
        from = at + 1;
    }
    None
}

/// How a header or footer part's text is aligned: its first paragraph
/// with text (a text box's is not the part's), by its own `w:jc` or its
/// paragraph style's (`styles_xml`, through the styles it is based on).
pub fn alignment(part_xml: &str, styles_xml: &str) -> crate::model::Alignment {
    use crate::model::Alignment;
    let jc = |v: &str| match v {
        "center" => Some(Alignment::Center),
        "right" | "end" => Some(Alignment::Right),
        "both" | "distribute" => Some(Alignment::Justify),
        "left" | "start" => Some(Alignment::Left),
        _ => None,
    };
    // The text boxes and fallbacks out, as `template` leaves them out.
    let xml = without_boxes(part_xml);
    let mut from = 0;
    while let Some(off) = xml[from..].find("<w:p") {
        let at = from + off;
        from = at + 4;
        if !matches!(xml.as_bytes().get(at + 4), Some(b' ' | b'>')) {
            continue;
        }
        let end = xml[at..].find("</w:p>").map_or(xml.len(), |e| at + e);
        let para = &xml[at..end];
        let has_text = para.match_indices("<w:t").any(|(t, _)| {
            let tag_end = para[t..].find('>').map_or(para.len(), |e| t + e + 1);
            matches!(para.as_bytes().get(t + 4), Some(b' ' | b'>')) && para[tag_end..].find('<').is_some_and(|c| !para[tag_end..tag_end + c].trim().is_empty())
        });
        if !has_text {
            continue;
        }
        let ppr = para.find("<w:pPr>").map_or("", |p| &para[p..p + para[p..].find("</w:pPr>").unwrap_or(0)]);
        if let Some(a) = ppr.find("<w:jc ").and_then(|j| attr(ppr, j, "w:val")).and_then(|v| jc(&v)) {
            return a;
        }
        let style = ppr.find("<w:pStyle ").and_then(|p| attr(ppr, p, "w:val"));
        return style_chain(styles_xml, style).iter().find_map(|def| def.find("<w:jc ").and_then(|j| attr(def, j, "w:val")).and_then(|v| jc(&v))).unwrap_or(Alignment::Left);
    }
    Alignment::Left
}

/// A part with its text boxes' contents and its fallbacks (a second copy
/// of a text box) taken out.
fn without_boxes(part_xml: &str) -> String {
    let mut xml = String::with_capacity(part_xml.len());
    let mut rest = part_xml;
    while let Some((at, open)) = first_tag(rest, 0, &["<w:txbxContent>", "<mc:Fallback>"]) {
        xml.push_str(&rest[..at]);
        let close = format!("</{}", &open[1..]);
        rest = rest[at..].find(&close).map_or("", |c| &rest[at + c..]);
    }
    xml.push_str(rest);
    xml
}

/// `styles.xml` with each style chain `line_of` asks for looked up once,
/// not once for each paragraph that names it.
struct Styles<'s> {
    xml: &'s str,
    chains: HashMap<Option<String>, Vec<&'s str>>,
    default_chain: Option<Vec<&'s str>>,
    defaults: Option<&'s str>,
    /// What each chain gives a paragraph, by the style's id.
    looks: HashMap<Option<String>, Rc<ChainLook>>,
    default_look: Option<Rc<ChainLook>>,
}

impl<'s> Styles<'s> {
    fn new(xml: &'s str) -> Self {
        Self { xml, chains: HashMap::new(), default_chain: None, defaults: None, looks: HashMap::new(), default_look: None }
    }

    /// `style_chain` for `id`.
    fn chain(&mut self, id: Option<String>) -> Vec<&'s str> {
        let xml = self.xml;
        self.chains.entry(id).or_insert_with_key(|id| style_chain(xml, id.clone())).clone()
    }

    /// The default paragraph style's chain.
    fn default_chain(&mut self) -> Vec<&'s str> {
        let xml = self.xml;
        self.default_chain.get_or_insert_with(|| style_chain(xml, default_paragraph_style(xml))).clone()
    }

    /// What the chain of style `id` gives a paragraph.
    fn look(&mut self, id: Option<String>) -> Rc<ChainLook> {
        if let Some(look) = self.looks.get(&id) {
            return look.clone();
        }
        let look = Rc::new(ChainLook::of(&self.chain(id.clone()), self.defaults()));
        self.looks.insert(id, look.clone());
        look
    }

    /// What the default paragraph style's chain gives a paragraph.
    fn default_look(&mut self) -> Rc<ChainLook> {
        if let Some(look) = &self.default_look {
            return look.clone();
        }
        let look = Rc::new(ChainLook::of(&self.default_chain(), self.defaults()));
        self.default_look = Some(look.clone());
        look
    }

    /// The document's paragraph defaults (`w:pPrDefault`).
    fn defaults(&mut self) -> &'s str {
        let xml = self.xml;
        self.defaults.get_or_insert_with(|| xml.find("<w:pPrDefault>").map_or("", |d| &xml[d..d + xml[d..].find("</w:pPrDefault>").unwrap_or(0)]))
    }
}

/// The definitions of paragraph style `id` and the styles it is based on,
/// its own first.
fn style_chain(styles_xml: &str, id: Option<String>) -> Vec<&str> {
    let mut chain = Vec::new();
    let mut style = id;
    // A loop of styles based on each other ends.
    for _ in 0..8 {
        let Some(id) = style.take() else { break };
        let Some(s_at) = styles_xml.find(&format!("w:styleId=\"{id}\"")) else { break };
        let s_end = styles_xml[s_at..].find("</w:style>").map_or(styles_xml.len(), |e| s_at + e);
        let def = &styles_xml[s_at..s_end];
        chain.push(def);
        style = def.find("<w:basedOn ").and_then(|b| attr(def, b, "w:val"));
    }
    chain
}

/// Where each paragraph of `xml` is, its own and not those of a text box
/// inside it, in order.
fn paragraph_spans(xml: &str) -> Vec<std::ops::Range<usize>> {
    let mut spans = Vec::new();
    let mut from = 0;
    while let Some(off) = xml[from..].find("<w:p") {
        let at = from + off;
        if !matches!(xml.as_bytes().get(at + 4), Some(b' ' | b'>' | b'/')) {
            from = at + 4;
            continue;
        }
        let end = paragraph_end(xml, at);
        spans.push(at..end);
        from = end;
    }
    spans
}

/// The first place at or after `from` where one of `tags` starts, and
/// which. Each of `tags` starts with `<`, so one walk over the part's
/// tags finds it. A search for each of them instead reads to the part's
/// end, from every place it is asked, when only the others are left: a
/// paragraph of many `w:ptab` and one closing tag took time as the square
/// of its length.
fn first_tag<'t>(xml: &str, from: usize, tags: &[&'t str]) -> Option<(usize, &'t str)> {
    let mut i = from;
    while let Some(off) = xml[i..].find('<') {
        let at = i + off;
        if let Some(tag) = tags.iter().find(|tag| xml[at..].starts_with(**tag)) {
            return Some((at, tag));
        }
        i = at + 1;
    }
    None
}

/// Where the paragraph starting at `xml[at..]` ends, past the paragraphs
/// of any text box in it.
fn paragraph_end(xml: &str, at: usize) -> usize {
    let open_end = xml[at..].find('>').map_or(xml.len(), |e| at + e + 1);
    if xml[..open_end].ends_with("/>") {
        return open_end;
    }
    let mut depth = 1;
    let mut i = open_end;
    while let Some(t) = first_tag(xml, i, &["<w:p", "</w:p>"]).map(|(t, _)| t) {
        if xml[t..].starts_with("</w:p>") {
            depth -= 1;
            i = t + 6;
            if depth == 0 {
                return i;
            }
        } else {
            let tag_end = xml[t..].find('>').map_or(xml.len(), |e| t + e + 1);
            if matches!(xml.as_bytes().get(t + 4), Some(b' ' | b'>')) && !xml[..tag_end].ends_with("/>") {
                depth += 1;
            }
            i = tag_end;
        }
    }
    xml.len()
}

/// What a chain of style definitions gives a paragraph before its own
/// properties are read. A definition can be as long as the file likes and
/// every paragraph of a part may name the same style, so a chain is read
/// once (`Styles::look`), not once for each paragraph: 8,000 paragraphs
/// under a 240 KB default style took 5.6 s.
#[derive(Default)]
struct ChainLook {
    alignment: Option<crate::model::Alignment>,
    /// The chain's tab stops, the most basic style's first, not yet sorted.
    tab_stops: Vec<crate::model::TabStop>,
    look: crate::model::RunStyle,
    /// The top and the bottom border's gap, where the chain sets one.
    gaps: [Option<f64>; 2],
    /// `w:before`, `w:after` and `w:line` (`SPACING`), each as the nearest
    /// of the chain and the document's defaults sets it.
    spacing: [Option<(String, Option<String>)>; 3],
}

/// The `w:spacing` attributes `line_spacing` reads, in `ChainLook::spacing`'s order.
const SPACING: [&str; 3] = ["w:before", "w:after", "w:line"];

impl ChainLook {
    fn of(chain: &[&str], defaults: &str) -> Self {
        let mut tab_stops = Vec::new();
        let mut look = crate::model::RunStyle::default();
        // The most basic style first.
        for def in chain.iter().rev() {
            apply_tabs(&mut tab_stops, def);
            if let Some(r) = def.find("<w:rPr>") {
                apply_run_properties(&mut look, &def[r..r + def[r..].find("</w:rPr>").unwrap_or(0)]);
            }
        }
        Self {
            alignment: chain.iter().find_map(|def| paragraph_jc(def)),
            tab_stops,
            look,
            gaps: ["top", "bottom"].map(|side| chain.iter().find_map(|def| border_gap_in(def, side))),
            spacing: SPACING.map(|name| chain.iter().copied().chain(std::iter::once(defaults)).find_map(|x| spacing_in(x, name))),
        }
    }
}

/// The alignment `x` (a paragraph's own properties or a style's definition) sets.
fn paragraph_jc(x: &str) -> Option<crate::model::Alignment> {
    use crate::model::Alignment;
    x.find("<w:jc ").and_then(|j| attr(x, j, "w:val")).and_then(|v| match v.as_str() {
        "center" => Some(Alignment::Center),
        "right" | "end" => Some(Alignment::Right),
        "both" | "distribute" => Some(Alignment::Justify),
        "left" | "start" => Some(Alignment::Left),
        _ => None,
    })
}

/// The tab stops of `x` over `tab_stops`: each takes the place of a stop
/// already there, and one that only clears adds none.
fn apply_tabs(tab_stops: &mut Vec<crate::model::TabStop>, x: &str) {
    use crate::model::{TabAlign, TabLeader, TabStop};
    let Some(open) = x.find("<w:tabs>") else { return };
    let tabs = &x[open..open + x[open..].find("</w:tabs>").unwrap_or(0)];
    for (t, _) in tabs.match_indices("<w:tab ") {
        let Some(pos_pt) = attr(tabs, t, "w:pos").and_then(|p| p.parse::<f64>().ok()).map(|p| p / 20.0) else { continue };
        tab_stops.retain(|s| (s.pos_pt - pos_pt).abs() > 0.5);
        let align = match attr(tabs, t, "w:val").as_deref() {
            Some("right" | "end") => TabAlign::Right,
            Some("center") => TabAlign::Center,
            Some("decimal") => TabAlign::Decimal,
            Some("left" | "start") => TabAlign::Left,
            _ => continue,
        };
        let leader = match attr(tabs, t, "w:leader").as_deref() {
            Some("dot") => TabLeader::Dot,
            Some("hyphen") => TabLeader::Hyphen,
            Some("underscore") => TabLeader::Underscore,
            _ => TabLeader::None,
        };
        tab_stops.push(TabStop { pos_pt, align, leader });
    }
}

/// The first run of `para` that holds text, up to its closing tag: the
/// first `<w:r>` or `<w:r ` whose first `<w:t` before the next `</w:r>` is
/// a `w:t` tag.
fn first_text_run(para: &str) -> Option<&str> {
    // The runs are asked in order, and the closing tag and the `<w:t`
    // found for one run serve the next while they still lie ahead of it,
    // so the paragraph is read once however many runs it opens. Asking
    // each run by itself read on to the same far closing tag for each.
    let (mut close, mut text) = (None::<usize>, None::<usize>);
    for (r, _) in para.match_indices("<w:r") {
        if !matches!(para.as_bytes().get(r + 4), Some(b'>' | b' ')) {
            continue;
        }
        if close.is_none_or(|c| c < r) {
            // No closing tag from here on: no later run has one either.
            close = Some(r + para[r..].find("</w:r>")?);
        }
        if text.is_none_or(|t| t < r) {
            text = Some(r + para[r..].find("<w:t")?);
        }
        let (close, text) = (close?, text?);
        if text < close && matches!(para.as_bytes().get(text + 4), Some(b' ' | b'>')) {
            return Some(&para[r..close]);
        }
    }
    None
}

/// The line the paragraph starting at `part_xml[at..]` makes: its
/// alignment and tab stops, by its own properties or its style's, and the
/// look of its first text, by the run's own properties over its style's.
fn line_of(part_xml: &str, at: usize, styles: &mut Styles<'_>) -> crate::model::HfLine {
    let para = without_boxes(&part_xml[at..paragraph_end(part_xml, at)]);
    let ppr = para.find("<w:pPr>").map_or("", |p| &para[p..p + para[p..].find("</w:pPr>").unwrap_or(0)]);
    // The paragraph mark's own run properties are not its text's.
    let ppr_own = ppr.find("<w:rPr>").map_or(ppr, |r| &ppr[..r]);
    // What the paragraph's style gives; its own properties go over that.
    let named = styles.look(ppr.find("<w:pStyle ").and_then(|p| attr(ppr, p, "w:val")));
    let alignment = paragraph_jc(ppr_own).or(named.alignment).unwrap_or_default();
    // A paragraph's stops are its style's, the most basic first, with
    // its own added and those it clears taken away, as Word sets them.
    let mut tab_stops = named.tab_stops.clone();
    apply_tabs(&mut tab_stops, ppr_own);
    tab_stops.sort_by(|a, b| a.pos_pt.total_cmp(&b.pos_pt));
    let mut look = named.look.clone();
    if let Some(run) = first_text_run(&para) {
        if let Some(p) = run.find("<w:rPr>") {
            apply_run_properties(&mut look, &run[p..p + run[p..].find("</w:rPr>").unwrap_or(0)]);
        }
    }
    // Borders and spacing are the default paragraph style's for a
    // paragraph that names no style.
    let spaced = if ppr.contains("<w:pStyle ") { named } else { styles.default_look() };
    let gap = |k: usize, side: &str| border_gap_in(ppr_own, side).or(spaced.gaps[k]).unwrap_or(0.0);
    let (pad_above_pt, pad_below_pt) = (gap(0, "top"), gap(1, "bottom"));
    let (space_before_pt, space_after_pt, line_height) = line_spacing(|k| spacing_in(ppr_own, SPACING[k]).or_else(|| spaced.spacing[k].clone()));
    crate::model::HfLine { alignment, look, tab_stops, space_before_pt, space_after_pt, pad_above_pt, pad_below_pt, line_height, ..Default::default() }
}

/// How far a header or footer paragraph's `side` border (`w:pBdr`) stands
/// off its text, in points, by its own properties or its style's: the
/// border's gap and, when it is drawn, its width. Writer keeps the gap of
/// an invisible (`none`) border as padding: the questionnaire's Normal
/// style pads every side 31pt that way, and its empty footer stands 62pt
/// taller than its one line, pushing the page's text up with it.
/// `None` where `x` (a paragraph's own properties or a style's
/// definition) sets no such border, so the next of them is asked.
fn border_gap_in(x: &str, side: &str) -> Option<f64> {
    let open = x.find("<w:pBdr>")?;
    let pbdr = &x[open..open + x[open..].find("</w:pBdr>").unwrap_or(0)];
    let e = pbdr.find(&format!("<w:{side} "))?;
    let val = attr(pbdr, e, "w:val").unwrap_or_default();
    if val == "nil" {
        return Some(0.0);
    }
    let space = attr(pbdr, e, "w:space").and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0).clamp(0.0, 31.0);
    let width = if val == "none" { 0.0 } else { attr(pbdr, e, "w:sz").and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(4.0).max(0.0) / 8.0 };
    Some(space + width)
}

/// The `w:spacing` attribute `name` of `x`, with the same tag's
/// `w:lineRule`; `None` where `x` has no `w:spacing` or it lacks `name`.
fn spacing_in(x: &str, name: &str) -> Option<(String, Option<String>)> {
    let at = x.find("<w:spacing ")?;
    Some((attr(x, at, name)?, attr(x, at, "w:lineRule")))
}

/// A header or footer paragraph's space before and after, in points, and
/// its line height when it is exact or a minimum. `set` gives each of
/// `SPACING` as the nearest of the paragraph's own properties, its style's
/// (the default paragraph style's for a paragraph that names none) and
/// the document's defaults (its `w:pPrDefault`) sets it, as Word resolves
/// them.
fn line_spacing(set: impl Fn(usize) -> Option<(String, Option<String>)>) -> (f64, f64, Option<crate::model::LineHeight>) {
    use crate::model::LineHeight;
    let points = |k: usize| set(k).and_then(|(v, _)| v.parse::<f64>().ok()).map_or(0.0, |tw| tw / 20.0);
    let line_height = set(2).and_then(|(v, rule)| {
        let pt = v.parse::<f64>().ok()? / 20.0;
        match rule.as_deref() {
            Some("exact") => Some(LineHeight::Exact(pt)),
            Some("atLeast") => Some(LineHeight::Minimum(pt)),
            _ => None,
        }
    });
    (points(0), points(1), line_height)
}

/// The id of the document's default paragraph style ("Normal").
fn default_paragraph_style(styles_xml: &str) -> Option<String> {
    styles_xml.match_indices("<w:style ").map(|(at, _)| at).find_map(|at| {
        (attr(styles_xml, at, "w:type").as_deref() == Some("paragraph") && matches!(attr(styles_xml, at, "w:default").as_deref(), Some("1" | "true"))).then(|| attr(styles_xml, at, "w:styleId")).flatten()
    })
}

/// Run properties (`w:rPr`'s contents) over `look`: weight, slant, size,
/// colour and font.
fn apply_run_properties(look: &mut crate::model::RunStyle, rpr: &str) {
    let on = |tag: &str| {
        let open = format!("<{tag}");
        rpr.match_indices(&open).find(|(t, _)| matches!(rpr.as_bytes().get(t + open.len()), Some(b' ' | b'/' | b'>'))).map(|(t, _)| {
            !matches!(attr(rpr, t, "w:val").as_deref(), Some("0" | "false" | "off" | "none"))
        })
    };
    if let Some(b) = on("w:b") {
        look.bold = b;
    }
    if let Some(i) = on("w:i") {
        look.italic = i;
    }
    if let Some(sz) = rpr.find("<w:sz ").and_then(|t| attr(rpr, t, "w:val")).and_then(|v| v.parse().ok()) {
        look.font_size_hp = Some(sz);
    }
    if let Some(c) = rpr.find("<w:color ").and_then(|t| attr(rpr, t, "w:val")).filter(|c| c.len() == 6 && c.chars().all(|ch| ch.is_ascii_hexdigit())) {
        look.color = Some(c.to_lowercase());
    }
    if let Some(f) = rpr.find("<w:rFonts ").and_then(|t| attr(rpr, t, "w:ascii")) {
        look.font_family = Some(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The indexed box and cell lookups answer as the searches they
    /// replaced do (#2696), on random mixes of boxes, tables, rows, cells,
    /// grids and comments that hold their tags.
    #[test]
    fn the_indexed_lookups_answer_as_the_searches_did() {
        let pieces = [
            "<w:p><w:r><w:t>a</w:t></w:r></w:p>",
            "<w:p/>",
            "<w:tbl>",
            "<w:tbl ",
            "</w:tbl>",
            "<w:tblPr><w:tblInd w:w=\"144\"/><w:tblCellMar><w:left w:w=\"60\"/></w:tblCellMar></w:tblPr>",
            "<w:tblGrid><w:gridCol w:w=\"2000\"/><w:gridCol w:w=\"3000\"/></w:tblGrid>",
            "<w:tr>",
            "<w:tr w:rsid=\"1\">",
            "</w:tr>",
            "<w:tc>",
            "<w:tc><w:tcPr><w:gridSpan w:val=\"2\"/><w:tcMar><w:right w:w=\"40\"/></w:tcMar></w:tcPr>",
            "</w:tc>",
            "<wp:anchor>",
            "<wp:anchor distT=\"0\">",
            "</wp:anchor>",
            "<w:txbxContent>",
            "</w:txbxContent>",
            "<!--<wp:anchor><w:txbxContent>-->",
        ];
        let mut seed: u64 = 0x2696;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % n
        };
        let (mut boxes, mut cells) = (0, 0);
        for _ in 0..400 {
            let part: String = (0..next(40) + 1).map(|_| pieces[next(pieces.len())]).collect();
            let marks = Marks::new(&part);
            let mut rows = RowCells::default();
            for (at, _) in part.match_indices("<w:p") {
                assert_eq!(marks.box_anchor(at).map(|(a, e)| &part[a..e]), box_anchor(&part, at), "box at {at} in {part}");
                assert_eq!(rows.cell(&part, &marks, at), table_cell(&part, at), "cell at {at} in {part}");
                boxes += usize::from(box_anchor(&part, at).is_some());
                cells += usize::from(table_cell(&part, at).is_some());
            }
        }
        // The mixes reach both kinds of answer, not only `None`.
        assert!(boxes > 0 && cells > 0, "{boxes} boxes, {cells} cells");
    }

    // The readers `story` used before each was made to read its input
    // once. They stay here as the reference the ones above are checked
    // against, on random mixes of the tags they look for.

    fn paragraph_end_by_search(xml: &str, at: usize) -> usize {
        let open_end = xml[at..].find('>').map_or(xml.len(), |e| at + e + 1);
        if xml[..open_end].ends_with("/>") {
            return open_end;
        }
        let mut depth = 1;
        let mut i = open_end;
        while let Some(off) = xml[i..].find("<w:p").into_iter().chain(xml[i..].find("</w:p>")).min() {
            let t = i + off;
            if xml[t..].starts_with("</w:p>") {
                depth -= 1;
                i = t + 6;
                if depth == 0 {
                    return i;
                }
            } else {
                let tag_end = xml[t..].find('>').map_or(xml.len(), |e| t + e + 1);
                if matches!(xml.as_bytes().get(t + 4), Some(b' ' | b'>')) && !xml[..tag_end].ends_with("/>") {
                    depth += 1;
                }
                i = tag_end;
            }
        }
        xml.len()
    }

    fn without_boxes_by_search(part_xml: &str) -> String {
        let mut xml = String::with_capacity(part_xml.len());
        let mut rest = part_xml;
        while let Some((at, open)) = ["<w:txbxContent>", "<mc:Fallback>"].iter().filter_map(|t| rest.find(t).map(|a| (a, *t))).min() {
            xml.push_str(&rest[..at]);
            let close = format!("</{}", &open[1..]);
            rest = rest[at..].find(&close).map_or("", |c| &rest[at + c..]);
        }
        xml.push_str(rest);
        xml
    }

    fn first_text_run_by_search(para: &str) -> Option<&str> {
        let first_text = para.match_indices("<w:r>").chain(para.match_indices("<w:r ")).map(|(r, _)| r).filter(|&r| {
            let run = &para[r..r + para[r..].find("</w:r>").unwrap_or(0)];
            run.find("<w:t").is_some_and(|t| matches!(run.as_bytes().get(t + 4), Some(b' ' | b'>')))
        });
        first_text.min().map(|r| &para[r..r + para[r..].find("</w:r>").unwrap_or(0)])
    }

    fn line_of_by_search<'s>(part_xml: &str, at: usize, styles: &mut Styles<'s>) -> crate::model::HfLine {
        use crate::model::{Alignment, HfLine, RunStyle, TabAlign, TabLeader, TabStop};
        let para = without_boxes_by_search(&part_xml[at..paragraph_end_by_search(part_xml, at)]);
        let ppr = para.find("<w:pPr>").map_or("", |p| &para[p..p + para[p..].find("</w:pPr>").unwrap_or(0)]);
        // The paragraph mark's own run properties are not its text's.
        let ppr_own = ppr.find("<w:rPr>").map_or(ppr, |r| &ppr[..r]);
        let chain = styles.chain(ppr.find("<w:pStyle ").and_then(|p| attr(ppr, p, "w:val")));
        let alignment = std::iter::once(ppr_own)
            .chain(chain.iter().copied())
            .find_map(|x| {
                x.find("<w:jc ").and_then(|j| attr(x, j, "w:val")).and_then(|v| match v.as_str() {
                    "center" => Some(Alignment::Center),
                    "right" | "end" => Some(Alignment::Right),
                    "both" | "distribute" => Some(Alignment::Justify),
                    "left" | "start" => Some(Alignment::Left),
                    _ => None,
                })
            })
            .unwrap_or_default();
        // A paragraph's stops are its style's, the most basic first, with
        // its own added and those it clears taken away, as Word sets them.
        let mut tab_stops: Vec<TabStop> = Vec::new();
        for x in chain.iter().rev().copied().chain(std::iter::once(ppr_own)) {
            let Some(open) = x.find("<w:tabs>") else { continue };
            let tabs = &x[open..open + x[open..].find("</w:tabs>").unwrap_or(0)];
            for (t, _) in tabs.match_indices("<w:tab ") {
                let Some(pos_pt) = attr(tabs, t, "w:pos").and_then(|p| p.parse::<f64>().ok()).map(|p| p / 20.0) else { continue };
                tab_stops.retain(|s| (s.pos_pt - pos_pt).abs() > 0.5);
                let align = match attr(tabs, t, "w:val").as_deref() {
                    Some("right" | "end") => TabAlign::Right,
                    Some("center") => TabAlign::Center,
                    Some("decimal") => TabAlign::Decimal,
                    Some("left" | "start") => TabAlign::Left,
                    _ => continue,
                };
                let leader = match attr(tabs, t, "w:leader").as_deref() {
                    Some("dot") => TabLeader::Dot,
                    Some("hyphen") => TabLeader::Hyphen,
                    Some("underscore") => TabLeader::Underscore,
                    _ => TabLeader::None,
                };
                tab_stops.push(TabStop { pos_pt, align, leader });
            }
        }
        tab_stops.sort_by(|a, b| a.pos_pt.total_cmp(&b.pos_pt));
        let mut look = RunStyle::default();
        // The style's run properties, the most basic first.
        for def in chain.iter().rev() {
            if let Some(r) = def.find("<w:rPr>") {
                apply_run_properties(&mut look, &def[r..r + def[r..].find("</w:rPr>").unwrap_or(0)]);
            }
        }
        let first_text = para.match_indices("<w:r>").chain(para.match_indices("<w:r ")).map(|(r, _)| r).filter(|&r| {
            let run = &para[r..r + para[r..].find("</w:r>").unwrap_or(0)];
            run.find("<w:t").is_some_and(|t| matches!(run.as_bytes().get(t + 4), Some(b' ' | b'>')))
        });
        if let Some(r) = first_text.min() {
            let run = &para[r..r + para[r..].find("</w:r>").unwrap_or(0)];
            if let Some(p) = run.find("<w:rPr>") {
                apply_run_properties(&mut look, &run[p..p + run[p..].find("</w:rPr>").unwrap_or(0)]);
            }
        }
        let chain = if ppr.contains("<w:pStyle ") { chain } else { styles.default_chain() };
        let (gap_above, gap_below) = (border_gap_by_search(ppr_own, &chain, "top"), border_gap_by_search(ppr_own, &chain, "bottom"));
        let (space_before_pt, space_after_pt, line_height) = line_spacing_by_search(ppr_own, chain, styles.defaults());
        HfLine { alignment, look, tab_stops, space_before_pt, space_after_pt, pad_above_pt: gap_above, pad_below_pt: gap_below, line_height, ..Default::default() }
    }

    fn border_gap_by_search(ppr_own: &str, chain: &[&str], side: &str) -> f64 {
        for x in std::iter::once(ppr_own).chain(chain.iter().copied()) {
            let Some(open) = x.find("<w:pBdr>") else { continue };
            let pbdr = &x[open..open + x[open..].find("</w:pBdr>").unwrap_or(0)];
            let Some(e) = pbdr.find(&format!("<w:{side} ")) else { continue };
            let val = attr(pbdr, e, "w:val").unwrap_or_default();
            if val == "nil" {
                return 0.0;
            }
            let space = attr(pbdr, e, "w:space").and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0).clamp(0.0, 31.0);
            let width = if val == "none" { 0.0 } else { attr(pbdr, e, "w:sz").and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(4.0).max(0.0) / 8.0 };
            return space + width;
        }
        0.0
    }

    fn line_spacing_by_search(ppr_own: &str, chain: Vec<&str>, defaults: &str) -> (f64, f64, Option<crate::model::LineHeight>) {
        use crate::model::LineHeight;
        let sources: Vec<&str> = std::iter::once(ppr_own).chain(chain).chain(std::iter::once(defaults)).collect();
        let set = |name: &str| sources.iter().find_map(|x| x.find("<w:spacing ").and_then(|at| Some((attr(x, at, name)?, attr(x, at, "w:lineRule")))));
        let points = |name: &str| set(name).and_then(|(v, _)| v.parse::<f64>().ok()).map_or(0.0, |tw| tw / 20.0);
        let line_height = set("w:line").and_then(|(v, rule)| {
            let pt = v.parse::<f64>().ok()? / 20.0;
            match rule.as_deref() {
                Some("exact") => Some(LineHeight::Exact(pt)),
                Some("atLeast") => Some(LineHeight::Minimum(pt)),
                _ => None,
            }
        });
        (points("w:before"), points("w:after"), line_height)
    }

    /// A source of the same numbers on every run.
    fn dice(mut seed: u64) -> impl FnMut(usize) -> usize {
        move |n| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % n
        }
    }

    /// A paragraph's end, a part without its boxes and a paragraph's first
    /// text run are found as the searches they replaced found them.
    #[test]
    fn the_single_walks_answer_as_the_searches_did() {
        let pieces = [
            "<w:p>", "<w:p ", "<w:p/>", "</w:p>", "<w:pPr>", "</w:pPr>", "<w:ptab/>", "<w:proofErr w:type=\"spellEnd\"/>",
            "<w:r>", "<w:r ", "<w:r w:rsidR=\"1\">", "</w:r>", "<w:rPr><w:b/></w:rPr>", "<w:t>", "<w:t xml:space=\"preserve\">", "</w:t>",
            "<w:tab/>", "<w:tbl>", "a", "<", ">", "/>", "<w:txbxContent>", "</w:txbxContent>", "<mc:Fallback>", "</mc:Fallback>",
            "<!--<w:r><w:t>-->", "é",
        ];
        let mut next = dice(0x2779);
        let (mut ends, mut boxes, mut runs) = (0, 0, 0);
        for _ in 0..4000 {
            let part: String = (0..next(30) + 1).map(|_| pieces[next(pieces.len())]).collect();
            assert_eq!(without_boxes(&part), without_boxes_by_search(&part), "boxes of {part}");
            assert_eq!(first_text_run(&part), first_text_run_by_search(&part), "first text run of {part}");
            boxes += usize::from(without_boxes(&part) != part);
            runs += usize::from(first_text_run(&part).is_some());
            for (at, _) in part.match_indices("<w:p") {
                assert_eq!(paragraph_end(&part, at), paragraph_end_by_search(&part, at), "end of the paragraph at {at} in {part}");
                ends += usize::from(paragraph_end(&part, at) < part.len());
            }
        }
        // The mixes reach each kind of answer.
        assert!(ends > 0 && boxes > 0 && runs > 0, "{ends} ends, {boxes} boxes, {runs} runs");
    }

    /// A line made from what its style's chain was once read to give is
    /// the line the searches through every definition made.
    #[test]
    fn a_line_from_the_remembered_style_is_the_searched_one() {
        let properties = [
            "<w:jc w:val=\"center\"/>", "<w:jc w:val=\"right\"/>", "<w:jc w:val=\"odd\"/>",
            "<w:tabs><w:tab w:val=\"center\" w:pos=\"4000\"/><w:tab w:val=\"right\" w:leader=\"dot\" w:pos=\"9000\"/></w:tabs>",
            "<w:tabs><w:tab w:val=\"clear\" w:pos=\"4004\"/><w:tab w:val=\"left\" w:pos=\"720\"/></w:tabs>",
            "<w:pBdr><w:top w:val=\"single\" w:sz=\"8\" w:space=\"4\"/></w:pBdr>",
            "<w:pBdr><w:top w:val=\"nil\"/><w:bottom w:val=\"none\" w:space=\"31\"/></w:pBdr>",
            "<w:spacing w:before=\"120\"/>", "<w:spacing w:after=\"80\" w:line=\"300\" w:lineRule=\"exact\"/>", "<w:spacing w:line=\"240\" w:lineRule=\"atLeast\"/>",
            "<w:rPr><w:b/><w:sz w:val=\"28\"/></w:rPr>", "<w:rPr><w:i/><w:color w:val=\"FF0000\"/><w:rFonts w:ascii=\"Carlito\"/></w:rPr>",
        ];
        let ids = ["Normal", "Header", "Base", "Loop", "Missing"];
        let mut next = dice(0x2780);
        let some = |next: &mut dyn FnMut(usize) -> usize| (0..next(4)).map(|_| properties[next(properties.len())]).collect::<String>();
        let (mut aligned, mut stopped, mut padded, mut spaced, mut looked) = (0, 0, 0, 0, 0);
        for _ in 0..600 {
            // Styles based on each other, one of them the default, with or
            // without document defaults.
            let mut styles_xml = String::from("<w:styles>");
            if next(2) == 0 {
                styles_xml += &format!("<w:docDefaults><w:pPrDefault><w:pPr>{}</w:pPr></w:pPrDefault></w:docDefaults>", some(&mut next));
            }
            for id in &ids[..4] {
                let default = if *id == "Normal" && next(4) > 0 { " w:default=\"1\"" } else { "" };
                let based = if next(2) == 0 { format!("<w:basedOn w:val=\"{}\"/>", ids[next(ids.len())]) } else { String::new() };
                styles_xml += &format!("<w:style w:type=\"paragraph\"{default} w:styleId=\"{id}\">{based}<w:pPr>{}</w:pPr>{}</w:style>", some(&mut next), some(&mut next));
            }
            styles_xml += "</w:styles>";
            // Paragraphs that name a style or none, with their own properties.
            let mut part = String::new();
            for _ in 0..next(6) + 1 {
                let style = match next(3) {
                    0 => String::new(),
                    1 => "<w:pStyle />".to_string(),
                    _ => format!("<w:pStyle w:val=\"{}\"/>", ids[next(ids.len())]),
                };
                let run = if next(2) == 0 { "<w:r><w:rPr><w:b w:val=\"0\"/></w:rPr><w:t>a</w:t></w:r>" } else { "<w:r><w:t>a</w:t></w:r>" };
                part += &format!("<w:p><w:pPr>{style}{}</w:pPr><w:r><w:tab/></w:r>{run}</w:p>", some(&mut next));
            }
            let (mut remembered, mut searched) = (Styles::new(&styles_xml), Styles::new(&styles_xml));
            for (at, _) in part.match_indices("<w:p>") {
                let line = line_of(&part, at, &mut remembered);
                assert_eq!(line, line_of_by_search(&part, at, &mut searched), "the paragraph at {at} of {part} under {styles_xml}");
                aligned += usize::from(line.alignment != crate::model::Alignment::Left);
                stopped += usize::from(!line.tab_stops.is_empty());
                padded += usize::from(line.pad_above_pt > 0.0 || line.pad_below_pt > 0.0);
                spaced += usize::from(line.space_before_pt > 0.0 || line.line_height.is_some());
                looked += usize::from(line.look != crate::model::RunStyle::default());
            }
        }
        // The mixes reach every part of a line, not only its defaults.
        assert!(aligned > 0 && stopped > 0 && padded > 0 && spaced > 0 && looked > 0, "{aligned} {stopped} {padded} {spaced} {looked}");
    }

    /// A cell tag before the open cell's closing tag is part of that cell,
    /// as the search from each cell's end left it.
    #[test]
    fn a_cell_tag_inside_a_cell_is_not_another_cell() {
        let part = "<w:tbl><w:tblGrid><w:gridCol w:w=\"2000\"/><w:gridCol w:w=\"3000\"/></w:tblGrid><w:tr>\
                    <w:tc><w:tc><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc></w:tr></w:tbl>";
        let at = part.find("<w:p>").unwrap();
        let cell = RowCells::default().cell(part, &Marks::new(part), at);
        assert!(cell.is_some(), "the row's one cell holds the text");
        assert_eq!(cell, table_cell(part, at));
    }

    /// A cell that says it spans more columns than a number can count is
    /// past the grid, as any span too wide is; the columns after it are too.
    #[test]
    fn a_span_too_large_to_add_is_past_the_grid() {
        let part = "<w:tbl><w:tblGrid><w:gridCol w:w=\"2000\"/><w:gridCol w:w=\"3000\"/></w:tblGrid><w:tr>\
                    <w:tc><w:tcPr><w:gridSpan w:val=\"18446744073709551615\"/></w:tcPr></w:tc>\
                    <w:tc><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc></w:tr></w:tbl>";
        let at = part.find("<w:p>").unwrap();
        assert_eq!(RowCells::default().cell(part, &Marks::new(part), at), None);
    }

    #[test]
    fn simple_and_complex_page_fields_read_as_placeholders() {
        let simple = "<w:hdr><w:p><w:r><w:t xml:space=\"preserve\">Page </w:t></w:r>\
                      <w:fldSimple w:instr=\" PAGE \"><w:r><w:t>1</w:t></w:r></w:fldSimple>\
                      <w:r><w:t xml:space=\"preserve\"> of </w:t></w:r>\
                      <w:fldSimple w:instr=\"NUMPAGES \\* MERGEFORMAT\"><w:r><w:t>3</w:t></w:r></w:fldSimple></w:p></w:hdr>";
        assert_eq!(template(simple).as_deref(), Some("Page {page} of {total}"));
        let complex = "<w:ftr><w:p><w:r><w:t xml:space=\"preserve\">Draft, page </w:t></w:r>\
                       <w:r><w:fldChar w:fldCharType=\"begin\"/></w:r><w:r><w:instrText xml:space=\"preserve\"> PAGE </w:instrText></w:r>\
                       <w:r><w:fldChar w:fldCharType=\"separate\"/></w:r><w:r><w:t>7</w:t></w:r><w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p></w:ftr>";
        assert_eq!(template(complex).as_deref(), Some("Draft, page {page}"));
        // A date field is not ours: its result is kept as text, and a part
        // without page fields is left to rdocx.
        let other = "<w:hdr><w:p><w:r><w:fldChar w:fldCharType=\"begin\"/></w:r><w:r><w:instrText>DATE</w:instrText></w:r>\
                     <w:r><w:fldChar w:fldCharType=\"separate\"/></w:r><w:r><w:t>today</w:t></w:r><w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p></w:hdr>";
        assert_eq!(template(other), None);
    }

    /// Each line of a part has its own alignment, look and tab stops: a
    /// text box's line sits across the page as its box does, a line's look
    /// is its run's over its style's, and its stops its style's with its
    /// own added and cleared; a tab stop's definition is not a tab.
    #[test]
    fn a_parts_lines_each_have_their_own_alignment_look_and_stops() {
        use crate::model::{Alignment, TabAlign};
        let styles = r#"<w:styles><w:style w:type="paragraph" w:styleId="Footer"><w:basedOn w:val="Base"/>
            <w:pPr><w:tabs><w:tab w:val="center" w:pos="4513"/><w:tab w:val="right" w:pos="9026"/></w:tabs></w:pPr></w:style>
            <w:style w:type="paragraph" w:styleId="Base"><w:rPr><w:rFonts w:ascii="Arial" w:hAnsi="Arial"/><w:sz w:val="18"/></w:rPr></w:style></w:styles>"#;
        let part = r#"<w:ftr><w:p><w:pPr><w:jc w:val="right"/></w:pPr><w:r><mc:AlternateContent><mc:Choice><w:drawing><wp:anchor><wp:positionH relativeFrom="page"><wp:align>center</wp:align></wp:positionH>
            <wps:txbx><w:txbxContent><w:p><w:r><w:rPr><w:sz w:val="24"/></w:rPr><w:t>OFFICIAL</w:t></w:r></w:p></w:txbxContent></wps:txbx></wp:anchor></w:drawing></mc:Choice></mc:AlternateContent></w:r>
            <w:fldSimple w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple></w:p>
            <w:p><w:pPr><w:pStyle w:val="Footer"/><w:tabs><w:tab w:val="clear" w:pos="4513"/><w:tab w:val="right" w:pos="9638"/></w:tabs><w:rPr><w:sz w:val="40"/></w:rPr></w:pPr>
            <w:r><w:rPr><w:b/><w:color w:val="1F4E79"/></w:rPr><w:t>Ship</w:t></w:r><w:r><w:tab/></w:r><w:r><w:t>ID</w:t></w:r></w:p></w:ftr>"#;
        let (text, lines) = story(part, styles);
        assert_eq!(text, "OFFICIAL\n{page}\nShip\tID");
        assert_eq!(lines.len(), 3);
        assert_eq!((lines[0].alignment, lines[0].look.font_size_hp), (Alignment::Center, Some(24)), "the box's line, centred as its box");
        assert_eq!(lines[1].alignment, Alignment::Right);
        let ship = &lines[2];
        assert_eq!(ship.alignment, Alignment::Left);
        assert_eq!(
            (ship.look.font_family.as_deref(), ship.look.font_size_hp, ship.look.bold, ship.look.color.as_deref()),
            (Some("Arial"), Some(18), true, Some("1f4e79")),
            "its run over its style, not its paragraph mark"
        );
        let stops: Vec<(f64, TabAlign)> = ship.tab_stops.iter().map(|t| (t.pos_pt, t.align)).collect();
        assert_eq!(stops, [(451.3, TabAlign::Right), (481.9, TabAlign::Right)]);
    }

    /// A text box set against the page's top or foot floats there, its
    /// text inset by the box's own insets (Word's 0.05in where it gives
    /// none) or placed by its offset; a box against the paragraph does not.
    #[test]
    fn a_text_box_against_the_page_floats() {
        use crate::model::HfFloat;
        let part = |v: &str, body: &str| {
            format!(
                r#"<w:hdr><w:p><w:r><mc:AlternateContent><mc:Choice><w:drawing><wp:anchor distT="0"><wp:positionH relativeFrom="page"><wp:align>center</wp:align></wp:positionH>{v}
                <wps:txbx><w:txbxContent><w:p><w:r><w:t>OFFICIAL</w:t></w:r></w:p></w:txbxContent></wps:txbx>{body}</wp:anchor></w:drawing></mc:Choice></mc:AlternateContent></w:r><w:r><w:t>Title</w:t></w:r></w:p></w:hdr>"#
            )
        };
        let float = |v: &str, body: &str| story(&part(v, body), "").1.first().and_then(|l| l.float);
        let page = |inner: &str| format!(r#"<wp:positionV relativeFrom="page">{inner}</wp:positionV>"#);
        assert_eq!(float(&page("<wp:align>top</wp:align>"), r#"<wps:bodyPr tIns="190500" bIns="0"/>"#), Some(HfFloat::Top(15.0 + ALIGNED_BOX_TEXT_PT)));
        assert_eq!(float(&page("<wp:align>bottom</wp:align>"), r#"<wps:bodyPr tIns="0" bIns="190500"/>"#), Some(HfFloat::Bottom(15.0 + ALIGNED_BOX_TEXT_PT)));
        assert_eq!(float(&page("<wp:posOffset>127000</wp:posOffset>"), "<wps:bodyPr/>"), Some(HfFloat::Top(10.0 + 3.6)));
        assert_eq!(float(r#"<wp:positionV relativeFrom="paragraph"><wp:align>top</wp:align></wp:positionV>"#, "<wps:bodyPr/>"), None);
        assert_eq!(story(&part(&page("<wp:align>top</wp:align>"), "<wps:bodyPr/>"), "").1[1].float, None, "the anchoring line does not");
    }

    /// A header's alignment is its first text paragraph's, by its own
    /// `w:jc` or its style's; an empty paragraph or a text box's text
    /// before it is not that paragraph.
    #[test]
    fn a_parts_alignment_is_its_first_text_paragraphs() {
        use crate::model::Alignment;
        let styles = r#"<w:styles><w:style w:type="paragraph" w:styleId="Footer"><w:basedOn w:val="Base"/></w:style>
            <w:style w:type="paragraph" w:styleId="Base"><w:pPr><w:jc w:val="center"/></w:pPr></w:style></w:styles>"#;
        let own = r#"<w:hdr><w:p/><w:p><w:r><mc:AlternateContent><mc:Choice><w:drawing><w:txbxContent><w:p><w:pPr><w:jc w:val="left"/></w:pPr><w:r><w:t>OFFICIAL</w:t></w:r></w:p></w:txbxContent></w:drawing></mc:Choice></mc:AlternateContent></w:r></w:p>
            <w:p><w:pPr><w:jc w:val="right"/></w:pPr><w:r><w:t>FINANCE BILL</w:t></w:r></w:p></w:hdr>"#;
        assert_eq!(alignment(own, styles), Alignment::Right);
        let styled = r#"<w:ftr><w:p><w:pPr><w:pStyle w:val="Footer"/></w:pPr><w:r><w:t>OFFICIAL</w:t></w:r></w:p></w:ftr>"#;
        assert_eq!(alignment(styled, styles), Alignment::Center, "through the style it is based on");
        assert_eq!(alignment("<w:hdr><w:p><w:r><w:t>Report</w:t></w:r></w:p></w:hdr>", styles), Alignment::Left);
    }

    /// The crime-supervisor form's footer: an "OFFICIAL" text box (and its
    /// VML fallback, a second copy) in the paragraph with the page number.
    /// Its text is a line of its own, once, ahead of the page number: it
    /// used to come out as "OFFICIAL\nOFFICIAL{page}", and then not at all.
    #[test]
    fn a_text_box_is_a_line_of_its_own_and_its_fallback_is_dropped() {
        let footer = "<w:ftr><w:p><w:r><mc:AlternateContent><mc:Choice Requires=\"wps\"><w:drawing><wp:anchor><wps:txbx>\
                      <w:txbxContent><w:p><w:r><w:t>OFFICIAL</w:t></w:r></w:p></w:txbxContent></wps:txbx></wp:anchor></w:drawing></mc:Choice>\
                      <mc:Fallback><w:pict><v:textbox><w:txbxContent><w:p><w:r><w:t>OFFICIAL</w:t></w:r></w:p></w:txbxContent></v:textbox></w:pict></mc:Fallback>\
                      </mc:AlternateContent></w:r><w:fldSimple w:instr=\" PAGE \"><w:r><w:t>2</w:t></w:r></w:fldSimple></w:p>\
                      <w:p><w:r><w:t>October 2025</w:t></w:r></w:p></w:ftr>";
        assert_eq!(template(footer).as_deref(), Some("OFFICIAL\n{page}\nOctober 2025"));
    }

    #[test]
    fn placeholders_are_written_as_fields_and_read_back() {
        let written = fields("<w:hdr><w:p><w:r><w:t>Page {page} of {total}</w:t></w:r></w:p></w:hdr>");
        assert!(written.contains("<w:fldSimple w:instr=\" PAGE \">"), "{written}");
        assert!(!written.contains("{page}"));
        assert_eq!(template(&written).as_deref(), Some("Page {page} of {total}"));
    }

    /// A part without page fields is no template, but still a section's
    /// text: an empty paragraph is an explicitly empty header.
    #[test]
    fn story_text_reads_a_part_with_or_without_fields() {
        assert_eq!(story_text("<w:hdr><w:p><w:r><w:t>Appendix</w:t></w:r></w:p><w:p><w:r><w:t>Draft</w:t></w:r></w:p></w:hdr>"), "Appendix\nDraft");
        assert_eq!(story_text("<w:ftr><w:p></w:p></w:ftr>"), "");
        let fielded = fields("<w:hdr><w:p><w:r><w:t>Appendix {page}</w:t></w:r></w:p></w:hdr>");
        assert_eq!(story_text(&fielded), "Appendix {page}");
    }

    /// Each section's properties, in order, a change's old value inside
    /// its own; the default parts are the first section's.
    #[test]
    fn default_parts_are_the_first_sections() {
        let document = r#"<w:body><w:p><w:pPr><w:sectPr><w:headerReference w:type="even" r:id="rId9"/><w:headerReference w:type="default" r:id="rId1"/><w:pgSz w:w="11906" w:h="16838"/></w:sectPr></w:pPr></w:p>
            <w:p><w:pPr><w:sectPr/></w:pPr></w:p>
            <w:p/><w:sectPr><w:headerReference w:type="default" r:id="rId2"/><w:footerReference w:type="default" r:id="rId3"/><w:sectPrChange w:id="1"><w:sectPr><w:pgSz w:w="1"/></w:sectPr></w:sectPrChange></w:sectPr></w:body>"#;
        let spans = section_properties(document);
        assert_eq!(spans.len(), 3);
        assert!(document[spans[1].clone()].starts_with("<w:sectPr/>"));
        assert!(document[spans[2].clone()].ends_with("</w:sectPrChange></w:sectPr>"));
        assert_eq!(default_reference(&document[spans[0].clone()], "w:headerReference").as_deref(), Some("rId1"));
        let rels = r#"<Relationships><Relationship Id="rId1" Type="h" Target="header1.xml"/><Relationship Id="rId2" Type="h" Target="/word/header2.xml"/><Relationship Id="rId3" Type="f" Target="footer1.xml"/></Relationships>"#;
        assert_eq!(default_parts(document, rels), (Some("word/header1.xml".to_string()), None));
        assert_eq!(relationship_target(rels, "rId2").as_deref(), Some("word/header2.xml"));
    }
}
