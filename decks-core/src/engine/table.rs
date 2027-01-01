// table.rs — a table on a slide: its grid, its cells, and how it is painted.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// A pptx table is a `p:graphicFrame` holding an `a:tbl`: a column grid, rows
// with heights, and cells with rich text and optional fills. The deck reader
// used to skip graphic frames entirely, so a slide's table simply wasn't there
// (render lab `decks/table`). Its look comes from a table style: PowerPoint's
// default, "Medium Style 2 - Accent 1", has an accent-filled header row with
// white bold text, banded tinted rows and white rules. The model keeps the
// style flags, and `cell_paint` resolves them into what each cell draws.

use super::shape::{Color, ColorModulation};
use suite_common_core::document::Run;

/// One cell: its styled text and, when the file says so, its own fill. A
/// merged cell spans more than one column or row (`a:tc gridSpan`,
/// `rowSpan`); each cell it covers is still in the grid, marked `covered`
/// (`hMerge`, `vMerge`), as DrawingML keeps them.
#[derive(Clone, Debug, Default, PartialEq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct TableCell {
    pub runs: Vec<Run>,
    pub fill: Option<Color>,
    /// Columns the cell spans; 0 and 1 are one.
    #[serde(default)]
    pub col_span: u32,
    /// Rows the cell spans; 0 and 1 are one.
    #[serde(default)]
    pub row_span: u32,
    /// Covered by a merged cell before it.
    #[serde(default)]
    pub covered: bool,
    /// The cell's own text margins (`a:tcPr marL/marT/marR/marB`), left,
    /// top, right and bottom in model units; None takes the table's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margins: Option<(f64, f64, f64, f64)>,
    /// Each paragraph's style, in order (`a:p/a:pPr`): its alignment,
    /// bullet and indents. Empty is every paragraph plain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paras: Vec<super::text_body::ParaStyle>,
    /// Where the text sits down the cell (`a:tcPr anchor`).
    #[serde(default, skip_serializing_if = "is_top")]
    pub anchor: super::text_body::Anchor,
    /// The cell says it has no fill (`a:tcPr/a:noFill`): the table style's
    /// fill or band doesn't paint it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_fill: bool,
    /// Its own edges, left, right, top and bottom (`a:tcPr/a:lnL`, `lnR`,
    /// `lnT`, `lnB`), drawn over the style's rules; `None` where the cell
    /// states none.
    #[serde(default, skip_serializing_if = "no_edges")]
    pub edges: [Option<CellEdge>; 4],
}

/// One edge a cell states: a line in `color`, `width_pt` wide, or with no
/// colour an explicit no-line (`a:ln*` holding `a:noFill`).
#[derive(Clone, Copy, Debug, PartialEq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct CellEdge {
    pub color: Option<Color>,
    pub width_pt: f64,
}

fn no_edges(e: &[Option<CellEdge>; 4]) -> bool {
    e.iter().all(Option::is_none)
}

fn is_top(a: &super::text_body::Anchor) -> bool {
    *a == super::text_body::Anchor::Top
}

impl TableCell {
    pub fn text(&self) -> String {
        self.runs.iter().map(|r| r.text.as_str()).collect()
    }

    /// The columns and rows the cell spans, each at least one.
    pub fn span(&self) -> (usize, usize) {
        (self.col_span.max(1) as usize, self.row_span.max(1) as usize)
    }
}

/// How far past its frame a table's rows, grown to their text, may reach and
/// still be held to the frame's height (`TableData::laid_out_rows`).
/// The same bound holds a frame taller than rows that grew: past it the
/// frame is out of date and isn't fitted.
const FRAME_OVERSHOOT: f64 = 1.2;
const UNIFORM_GROWTH_SPREAD: f64 = 0.05;

/// A table's grid and content. Geometry is in model units; column widths
/// and row heights are as the file states them (the drawn table scales them
/// to its box, as PowerPoint does when the two disagree).
#[derive(Clone, Debug, Default, PartialEq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct TableData {
    pub col_widths: Vec<f64>,
    pub row_heights: Vec<f64>,
    pub rows: Vec<Vec<TableCell>>,
    /// `a:tblPr firstRow`: the first row is a header.
    pub first_row: bool,
    /// `a:tblPr bandRow`: alternate rows are banded.
    pub band_row: bool,
    /// `a:tblPr firstCol`: the first column is drawn as the header is.
    #[serde(default)]
    pub first_col: bool,
    /// Impress fits the rows to the table's frame: a text box that grows
    /// to hold its text (`a:spAutoFit`) comes before the table on its
    /// slide. See `laid_out_rows`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fills_frame: bool,
    /// The accent colour the table style is built from (the theme's
    /// accent 1 for the default style).
    pub accent: Option<Color>,
    /// Cell text insets (left/right, top/bottom) in model units. `None`:
    /// DrawingML's 0.1in and 0.05in on our own 10-inch slide. A reader
    /// sets it for the slide it read, since on a wider slide those
    /// inches are fewer model units (render lab `decks/table`: the text
    /// sat 3 px right of and below LibreOffice's).
    pub cell_margins: Option<(f64, f64)>,
    /// The table style it names (`a:tableStyleId`), one of PowerPoint's
    /// built-in styles by its GUID; `None` is the default, "Medium Style 2
    /// - Accent 1". `accent` is that style's colour.
    #[serde(default)]
    pub style_id: Option<String>,
    /// What the package's own definition of that style (`ppt/tableStyles.xml`)
    /// says of the header row's and the first column's weight
    /// (`a:firstRow/a:tcTxStyle b="on"`, `a:firstCol`). `None` where the
    /// package doesn't define the style: its built-in look then applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_bold: Option<(bool, bool)>,
    /// Model units per point of the type in the file the table was read
    /// from, as a text box records it (`TextBody::text_factor`): its cells
    /// break lines as Impress measures the file's sizes.
    #[serde(skip)]
    pub text_factor: super::text_body::FileTextFactor,
}

/// The default table style's GUID: "Medium Style 2 - Accent 1".
pub const DEFAULT_STYLE_ID: &str = "{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}";

/// The families of PowerPoint's built-in table styles this model draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StyleFamily {
    /// Plain cells, no rules: "No Style, No Grid".
    NoStyle,
    /// Plain cells in a black grid: "No Style, Table Grid".
    TableGrid,
    /// Rules above and below, a ruled header, tinted bands.
    LightStyle1,
    /// A box in the colour, a filled header.
    LightStyle2,
    /// A grid in the colour, a bold header, tinted bands.
    LightStyle3,
    /// Tinted cells in a white grid under a filled header (the default).
    MediumStyle2,
    /// White and grey bands between heavy rules, a filled header.
    MediumStyle3,
}

/// A built-in table style by its GUID: its family, and the theme colour it
/// is built from ("dk1" for a family's plain style, "accent1".."accent6"
/// for its accented ones). The GUIDs are PowerPoint's, in the order its
/// gallery lists them, plain style first.
pub fn builtin_style(id: &str) -> Option<(StyleFamily, &'static str)> {
    const SLOTS: [&str; 7] = ["dk1", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6"];
    const FAMILIES: [(StyleFamily, [&str; 7]); 5] = [
        (StyleFamily::LightStyle1, [
            "9D7B26C5-4107-4FEC-AEDC-1716B250A1EF", "3B4B98B0-60AC-42C2-AFA5-B58CD77FA1E5", "0E3FDE45-AF77-4B5C-9715-49D594BDF05E",
            "C083E6E3-FA7D-4D7B-A595-EF9225AFEA82", "D27102A9-8310-4765-A935-A1911B00CA55", "5FD0F851-EC5A-4D38-B0AD-8093EC10F338",
            "68D230F3-CF80-4859-8CE7-A43EE81993B5",
        ]),
        (StyleFamily::LightStyle2, [
            "7E9639D4-E3E2-4D34-9284-5A2195B3D0D7", "69012ECD-51FC-41F1-AA8D-1B2483CD663E", "72833802-FEF1-4C79-8D5D-14CF1EAF98D9",
            "F2DE63D5-997A-4646-A377-4702673A728D", "17292A2E-F333-43FB-9621-5CBBE7FDCDCB", "5A111915-BE36-4E01-A7E5-04B1672EAD32",
            "912C8C85-51F0-491E-9774-3900AFEF0FD7",
        ]),
        (StyleFamily::LightStyle3, [
            "616DA210-FB5B-4158-B5E0-FEB733F419BA", "BC89EF96-8CEA-46FF-86C4-4CE0E7609802", "5DA37D80-6434-44D0-A028-1B22A696006F",
            "8799B23B-EC83-4686-B30A-512413B5E67A", "ED083AE6-46FA-4A59-8FB0-9F97EB10719F", "BDBED569-4797-4DF1-A0F4-6AAB3CD982D8",
            "E8B1032C-EA38-4F05-BA0D-38AFFFC7BED3",
        ]),
        (StyleFamily::MediumStyle2, [
            "073A0DAA-6AF3-43AB-8588-CEC1D06C72B9", "5C22544A-7EE6-4342-B048-85BDC9FD1C3A", "21E4AEA4-8DFA-4A89-87EB-49C32662AFE0",
            "F5AB1C69-6EDB-4FF4-983F-18BD219EF322", "00A15C55-8517-42AA-B614-E9B94910E393", "7DF18680-E054-41AD-8BC1-D1AEF772440D",
            "93296810-A885-4BE3-A3E7-6D5BEEA58F35",
        ]),
        (StyleFamily::MediumStyle3, [
            "8EC20E35-A176-4012-BC5E-935CFFF8708E", "6E25E649-3F16-4E02-A733-19D2CDBF48F0", "85BE263C-DBD7-4A20-BB59-AAB30ACAA65A",
            "EB344D84-9AFB-497E-A393-DC336BA19D2E", "EB9631B5-78F2-41C9-869B-9F39066F8104", "74C1A8A3-306A-4EB7-A6B1-4F7E0EB9C5D6",
            "2A488322-F2BA-4B5B-9748-0D474271808F",
        ]),
    ];
    let guid = id.trim().trim_start_matches('{').trim_end_matches('}').to_ascii_uppercase();
    match guid.as_str() {
        "2D5ABB26-0587-4C30-8999-92F81FD0307C" => return Some((StyleFamily::NoStyle, "dk1")),
        "5940675A-B579-460E-94D1-54222C63F5DA" => return Some((StyleFamily::TableGrid, "dk1")),
        _ => {}
    }
    FAMILIES.iter().find_map(|(family, ids)| ids.iter().position(|g| *g == guid).map(|i| (*family, SLOTS[i])))
}

/// The widths (points) Impress draws a built-in style's 1 pt and 2 pt
/// rules at, measured from its PDFs on slides 10, 13.33 and 20 in wide.
const RULE_PT: f64 = 0.85;
const HEAVY_RULE_PT: f64 = 1.75;

/// The rules a table style draws: their colour and width (points on the
/// model's slide), and where. `header` is the width of the rule under a header row, if any.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rules {
    pub color: Color,
    pub width_pt: f64,
    pub outer: bool,
    pub top_bottom: bool,
    pub inside_h: bool,
    pub inside_v: bool,
    pub header: Option<f64>,
}

impl TableData {
    /// For each grid position, the cell drawn there: the merged cell that
    /// covers it, or its own. Indexed `[row][col]`.
    pub fn owners(&self) -> Vec<Vec<(usize, usize)>> {
        let rows = self.rows.len();
        // A grid the file declares is drawn whole, so bound it.
        const MAX_GRID: usize = 1_000_000;
        let cols = self.rows.iter().map(Vec::len).max().unwrap_or(0);
        let rows = rows.min(MAX_GRID.checked_div(cols).unwrap_or(rows));
        let mut owner: Vec<Vec<(usize, usize)>> = (0..rows).map(|r| (0..cols).map(|c| (r, c)).collect()).collect();
        for (r, row) in self.rows.iter().enumerate().take(rows) {
            for (c, cell) in row.iter().enumerate() {
                if cell.covered || owner[r][c] != (r, c) {
                    continue;
                }
                let (cs, rs) = cell.span();
                for row in owner.iter_mut().skip(r).take(rs) {
                    for at in row.iter_mut().skip(c).take(cs) {
                        *at = (r, c);
                    }
                }
            }
        }
        owner
    }

    /// `cell_margins`, defaulted.
    pub fn margins(&self) -> (f64, f64) {
        self.cell_margins.unwrap_or((9.6, 4.8))
    }
}

/// How one cell is painted under the table style.
#[derive(Clone, Copy, Debug, PartialEq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct CellPaint {
    pub fill: Option<Color>,
    pub text: Color,
    pub bold: bool,
}

impl TableData {
    /// The style's family; an unknown style is drawn as the default.
    pub fn family(&self) -> StyleFamily {
        self.style_id.as_deref().and_then(builtin_style).map_or(StyleFamily::MediumStyle2, |(f, _)| f)
    }

    /// The paint of cell (`r`, `c`) under the table's style. A cell's own
    /// fill wins. "Medium Style 2", the default: the header row is the
    /// accent with white bold text, banded rows alternate accent tints (40%
    /// and 20%), and all other cells use the lighter tint. The other
    /// families as PowerPoint draws them: see `StyleFamily`.
    pub fn cell_paint(&self, r: usize, c: usize) -> CellPaint {
        let accent = self.accent.unwrap_or(Color(0x44, 0x72, 0xC4));
        let own = self.rows.get(r).and_then(|row| row.get(c)).and_then(|cell| cell.fill);
        // The first column, when the style marks it, is drawn as the header
        // row is (Office's table styles: the accent with white bold text in
        // the medium styles, bold in the light ones).
        // Impress paints a marked first column as the header only in the
        // medium styles; in the light ones it is a body (or banded) cell
        // (LibreOffice 24.2, Light Style 1-3 with firstCol).
        let medium = matches!(self.family(), StyleFamily::MediumStyle2 | StyleFamily::MediumStyle3);
        let header = (self.first_row && r == 0) || (medium && self.first_col && c == 0);
        let banded = !header && self.band_row && (if self.first_row { r.saturating_sub(1) } else { r }) % 2 == 0 && !(self.first_row && r == 0);
        let black = Color(0, 0, 0);
        let white = Color(255, 255, 255);
        // A band in the colour at 20% over white (`alpha val="20000"`).
        let wash = |c: Color| {
            let mix = |v: u8| (f64::from(v) * 0.2 + 255.0 * 0.8).round() as u8;
            Color(mix(c.0), mix(c.1), mix(c.2))
        };
        // Impress bolds the header row and a marked first column in Light
        // Style 1 only; Light Style 2 and 3 and Medium Style 2 and 3 keep
        // the body's weight there (LibreOffice 24.2, verified from its PDF's
        // fonts), so in those only a run's own `b="1"` makes header text
        // bold. PowerPoint bolds them all; the render lab's reference is
        // Impress.
        // A package that defines the style itself is drawn as it says:
        // Impress reads `ppt/tableStyles.xml`, and PowerPoint's own Medium
        // Style 2 there bolds the header (the PMC Vanguard deck).
        let bold = match self.file_bold {
            Some((row, col)) => (row && self.first_row && r == 0) || (col && self.first_col && c == 0),
            None => self.family() == StyleFamily::LightStyle1 && ((self.first_row && r == 0) || (self.first_col && c == 0)),
        };
        let (fill, text, _office_bold) = match self.family() {
            StyleFamily::MediumStyle2 => (
                Some(if header { accent } else if banded { accent.tint(40_000) } else { accent.tint(20_000) }),
                if header { white } else { black },
                header,
            ),
            StyleFamily::MediumStyle3 => (
                Some(if header { accent } else if banded { wash(black) } else { white }),
                if header { white } else { black },
                header,
            ),
            StyleFamily::LightStyle1 | StyleFamily::LightStyle3 => (banded.then(|| wash(accent)), black, header),
            StyleFamily::LightStyle2 => (header.then_some(accent), if header { white } else { black }, header),
            StyleFamily::NoStyle | StyleFamily::TableGrid => (None, black, false),
        };
        let stated_none = self.rows.get(r).and_then(|row| row.get(c)).is_some_and(|cell| cell.no_fill);
        CellPaint { fill: if stated_none { None } else { own.or(fill) }, text, bold }
    }

    /// The rules the table's style draws between and around its cells. The
    /// heavy ones (a header's, "Medium Style 3"'s) are heavy only where the
    /// package defines the style, as in Impress.
    pub fn rules(&self) -> Option<Rules> {
        let accent = self.accent.unwrap_or(Color(0x44, 0x72, 0xC4));
        let k = self.text_factor.get();
        let thin = RULE_PT * k;
        let heavy = if self.file_bold.is_some() { HEAVY_RULE_PT * k } else { thin };
        let none = Rules { color: accent, width_pt: thin, outer: false, top_bottom: false, inside_h: false, inside_v: false, header: None };
        let header = |w: f64| self.first_row.then_some(w);
        Some(match self.family() {
            StyleFamily::NoStyle => return None,
            StyleFamily::TableGrid => Rules { color: Color(0, 0, 0), outer: true, inside_h: true, inside_v: true, ..none },
            StyleFamily::MediumStyle2 => Rules { color: Color(255, 255, 255), inside_h: true, inside_v: true, ..none },
            StyleFamily::MediumStyle3 => Rules { color: Color(0, 0, 0), width_pt: heavy, top_bottom: true, header: header(heavy), ..none },
            StyleFamily::LightStyle1 => Rules { top_bottom: true, header: header(thin), ..none },
            StyleFamily::LightStyle2 => Rules { outer: true, ..none },
            StyleFamily::LightStyle3 => Rules { outer: true, inside_h: true, inside_v: true, header: header(heavy), ..none },
        })
    }

    /// The rows' stated heights for a grid `w` wide, in the units of its
    /// columns; with no columns or no heights stated, the frame's `h`
    /// shared out evenly.
    pub fn stated_rows(&self, w: f64, h: f64) -> Vec<f64> {
        let col_sum: f64 = self.col_widths.iter().sum();
        let row_sum: f64 = self.row_heights.iter().sum();
        if col_sum > 0.0 && row_sum > 0.0 {
            self.row_heights.iter().map(|r| r * w / col_sum).collect()
        } else {
            self.fitted(w, h).1
        }
    }

    /// Row heights for a grid `w` wide in a frame `h` tall, given what
    /// each cell's text needs (`needed(row, col, cell_width)`).
    ///
    /// Rows start at the heights the file states, in the units of its
    /// columns, and each grows to the text of its one-row cells: a height
    /// in a table is a least height, which PowerPoint and Impress grow to
    /// fit what wraps. They are not first stretched to the frame:
    /// PowerPoint stores the frame at the size its rows grew to, so
    /// stretching the stated heights to it and then growing them again
    /// for their text doubled a header row (#1409).
    ///
    /// Impress sizes an imported table by its rows and ignores the frame's
    /// height (LibreOffice's tdf#90403), unless the table `fills_frame`:
    /// a text box before it on the slide grows to hold its text, and the
    /// rows are then scaled alike to the frame. That split every table
    /// measured in LibreOffice 24.2.7.2, 9 that fill and 13 that stop
    /// short (`docs/DECKS-TABLE-ROW-HEIGHTS.md`, #3085): the status
    /// report's guideline tables have only their title before them and
    /// stop short, 20 pt above their frames. A frame more than
    /// `FRAME_OVERSHOOT` past the rows is out of date and is not filled.
    /// A table made taller here has its rows scaled with it
    /// (`scale_rows`).
    pub fn laid_out_rows(&self, w: f64, h: f64, mut needed: impl FnMut(usize, usize, f64) -> Option<f64>) -> Vec<f64> {
        let (cols, _) = self.fitted(w, h);
        let stated = self.stated_rows(w, h);
        let mut rows = stated.clone();
        let owners = self.owners();
        let owner = |r: usize, c: usize| owners.get(r).and_then(|o| o.get(c)).copied().unwrap_or((r, c));
        for (r, row_h) in rows.iter_mut().enumerate() {
            for c in 0..cols.len() {
                let Some(cell) = self.rows.get(r).and_then(|row| row.get(c)) else { continue };
                // A merged cell over several rows does not grow one.
                if owner(r, c) != (r, c) || cell.span().1 != 1 {
                    continue;
                }
                let cw: f64 = cols.iter().skip(c).take(cell.span().0).sum();
                if let Some(need) = needed(r, c, cw) {
                    *row_h = row_h.max(need);
                }
            }
        }
        let natural: f64 = rows.iter().sum();
        let growth: Vec<f64> = rows.iter().zip(&stated).map(|(r, s)| r - s).collect();
        let uniform_growth = growth.len() > 1 && growth.iter().all(|g| *g > 1e-6) && {
            let min = growth.iter().copied().fold(f64::INFINITY, f64::min);
            let max = growth.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            max - min <= growth.iter().sum::<f64>() / growth.len() as f64 * UNIFORM_GROWTH_SPREAD
        };
        if self.fills_frame && natural < h && h <= natural * FRAME_OVERSHOOT {
            // The PMC Vanguard deck's annex tables, whose frames PowerPoint
            // stored at the height their rows grew to.
            let k = h / natural;
            for row_h in &mut rows {
                *row_h *= k;
            }
        } else if !uniform_growth
            && natural > h
            && natural <= h * FRAME_OVERSHOOT
            && h > stated.iter().sum::<f64>() * (1.0 + 1e-6)
        {
            // Rows a little taller than the frame are our text measuring a
            // little taller than PowerPoint's, which stored the frame at the
            // height the rows grew to: they keep their shares and the
            // frame's height, rather than push a dashboard's last rows off
            // the slide (the 2018 overpayment deck). Text far past the frame
            // is a frame that is out of date, and grows the table.
            let k = h / natural;
            for row_h in &mut rows {
                *row_h *= k;
            }
        }
        rows
    }

    /// Scale the stated row heights by `k`: a table's frame made `k` times
    /// as tall, and its rows with it.
    pub fn scale_rows(&mut self, k: f64) {
        if k.is_finite() && k > 0.0 {
            for r in &mut self.row_heights {
                *r *= k;
            }
        }
    }

    /// Column widths and row heights scaled so the grid fills a `w`×`h` box.
    pub fn fitted(&self, w: f64, h: f64) -> (Vec<f64>, Vec<f64>) {
        let fit = |sizes: &[f64], total: f64| -> Vec<f64> {
            let sum: f64 = sizes.iter().sum();
            if sum <= 0.0 {
                let n = sizes.len().max(1) as f64;
                return vec![total / n; sizes.len()];
            }
            sizes.iter().map(|s| s / sum * total).collect()
        };
        (fit(&self.col_widths, w), fit(&self.row_heights, h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(first_row: bool, band_row: bool) -> TableData {
        TableData {
            col_widths: vec![1.0, 1.0, 2.0],
            row_heights: vec![1.0; 4],
            rows: vec![vec![TableCell::default(); 3]; 4],
            first_row,
            band_row,
            first_col: false,
            fills_frame: false,
            accent: Some(Color(0x4F, 0x81, 0xBD)),
            cell_margins: None,
            style_id: None,
            file_bold: None,
            text_factor: Default::default(),
        }
    }

    /// PowerPoint's built-in styles by GUID, as its gallery orders them:
    /// each family's plain style in dark 1, then its six accents.
    #[test]
    fn built_in_styles_are_known_by_their_guid() {
        assert_eq!(builtin_style(DEFAULT_STYLE_ID), Some((StyleFamily::MediumStyle2, "accent1")));
        assert_eq!(builtin_style("{616DA210-FB5B-4158-B5E0-FEB733F419BA}"), Some((StyleFamily::LightStyle3, "dk1")));
        assert_eq!(builtin_style("{6e25e649-3f16-4e02-a733-19d2cdbf48f0}"), Some((StyleFamily::MediumStyle3, "accent1")));
        assert_eq!(builtin_style("{93296810-A885-4BE3-A3E7-6D5BEEA58F35}"), Some((StyleFamily::MediumStyle2, "accent6")));
        assert_eq!(builtin_style("{2D5ABB26-0587-4C30-8999-92F81FD0307C}"), Some((StyleFamily::NoStyle, "dk1")));
        assert_eq!(builtin_style("{00000000-0000-0000-0000-000000000000}"), None);
    }

    /// "Light Style 3": no fill but a 20% wash on banded rows, a bold
    /// header, and a grid in the style's colour with a heavier rule under
    /// the header.
    #[test]
    fn light_style_3_is_a_grid_with_washed_bands() {
        let mut t = table(true, true);
        t.style_id = Some("{616DA210-FB5B-4158-B5E0-FEB733F419BA}".into());
        t.accent = Some(Color(0, 0, 0));
        let header = t.cell_paint(0, 0);
        assert_eq!((header.fill, header.bold), (None, false), "Impress keeps the header's weight");
        assert_eq!(t.cell_paint(1, 0).fill, Some(Color(204, 204, 204)), "the first band");
        assert_eq!(t.cell_paint(2, 0).fill, None);
        let rules = t.rules().unwrap();
        assert!(rules.outer && rules.inside_h && rules.inside_v && rules.header.is_some());
    }

    /// Impress draws every rule of a built-in style the package doesn't
    /// define at one width, the header's too, and gives the header's its
    /// weight where the package does. On a slide wider than the model's
    /// the rules shrink with it, as the type does (render lab
    /// `decks/table-numeric-cells`: 1.8 px rules against Impress's 1.1,
    /// and a 3.6 px one under the header).
    #[test]
    fn style_rules_are_as_wide_as_impress_draws_them() {
        use crate::engine::text_body::FileTextFactor;
        let mut t = table(true, true);
        t.style_id = Some("{5DA37D80-6434-44D0-A028-1B22A696006F}".into());
        let widths = |t: &TableData| t.rules().map(|r| (r.width_pt, r.header)).unwrap();
        assert_eq!(widths(&t), (0.85, Some(0.85)), "the package doesn't define the style");
        t.file_bold = Some((true, false));
        assert_eq!(widths(&t), (0.85, Some(1.75)), "it does");
        t.text_factor.type_size = Some(FileTextFactor::thousandths(0.75));
        assert_eq!(widths(&t), (0.85 * 0.75, Some(1.75 * 0.75)), "on a 13.33 in slide");
    }

    /// "No Style, No Grid" draws nothing but the text.
    #[test]
    fn no_style_draws_no_fill_and_no_rules() {
        let mut t = table(true, true);
        t.style_id = Some("{2D5ABB26-0587-4C30-8999-92F81FD0307C}".into());
        assert_eq!(t.cell_paint(0, 0), CellPaint { fill: None, text: Color(0, 0, 0), bold: false });
        assert_eq!(t.rules(), None);
    }

    #[test]
    fn rows_keep_their_stated_heights_and_grow_to_their_text() {
        // Two 10-unit rows in a 40-unit frame, the first needing 30 for its
        // text: 30 and 10, as Impress lays them, not the stated heights
        // stretched to 20 each and then grown to 30 (50 in all).
        let mut t = table(false, false);
        t.col_widths = vec![100.0];
        t.row_heights = vec![10.0, 10.0];
        t.rows = vec![vec![TableCell::default()], vec![TableCell::default()]];
        let rows = t.laid_out_rows(100.0, 40.0, |r, _, _| (r == 0).then_some(30.0));
        assert_eq!(rows, vec![30.0, 10.0]);
        // Grown a little past the frame (44 in 40), they keep their shares
        // and the frame's height; far past it (60 in 40), the table grows.
        let rows = t.laid_out_rows(100.0, 40.0, |r, _, _| (r == 0).then_some(34.0));
        assert!((rows[0] - 34.0 * 40.0 / 44.0).abs() < 1e-9 && (rows.iter().sum::<f64>() - 40.0).abs() < 1e-9, "{rows:?}");
        let rows = t.laid_out_rows(100.0, 40.0, |r, _, _| (r == 0).then_some(50.0));
        assert_eq!(rows, vec![50.0, 10.0]);
        // A frame no taller than the stated rows (a generator's, not
        // PowerPoint's grown one) says nothing of the grown height: the
        // rows that fit keep their stated heights, never squeezed below
        // them (#1393's permission tables, whose header wraps).
        t.row_heights = vec![20.0, 20.0];
        let rows = t.laid_out_rows(100.0, 40.0, |r, _, _| (r == 0).then_some(26.0));
        assert_eq!(rows, vec![26.0, 20.0]);
        t.row_heights = vec![10.0, 10.0];
        // A frame a little taller than rows that grew (40 in 44) leaves
        // the rest empty, unless the table fills its frame: then the rows
        // are each scaled alike to it. One far taller (40 in 60) is out of
        // date and leaves the rest empty, as rows that fit as stated do.
        let rows = t.laid_out_rows(100.0, 44.0, |r, _, _| (r == 0).then_some(30.0));
        assert_eq!(rows, vec![30.0, 10.0]);
        t.fills_frame = true;
        let rows = t.laid_out_rows(100.0, 44.0, |r, _, _| (r == 0).then_some(30.0));
        assert!((rows[0] - 33.0).abs() < 1e-9 && (rows[1] - 11.0).abs() < 1e-9, "{rows:?}");
        let rows = t.laid_out_rows(100.0, 60.0, |r, _, _| (r == 0).then_some(30.0));
        assert_eq!(rows, vec![30.0, 10.0]);
        let rows = t.laid_out_rows(100.0, 60.0, |r, _, _| (r == 0).then_some(8.0));
        assert_eq!(rows, vec![10.0, 10.0]);
        // The stated heights are in the columns' units.
        let rows = t.laid_out_rows(50.0, 10.0, |_, _, _| None);
        assert_eq!(rows, vec![5.0, 5.0]);
    }

    #[test]
    fn similarly_grown_rows_keep_their_natural_heights_near_a_frame() {
        let mut t = table(false, false);
        t.col_widths = vec![140.0];
        t.row_heights = vec![30.0; 7];
        t.rows = vec![vec![TableCell::default()]; 7];

        for needed in [38.5, 42.0] {
            let rows = t.laid_out_rows(140.0, 285.6, |_, _, _| Some(needed));
            assert_eq!(rows, vec![needed; 7], "{rows:?}");
        }
    }

    /// `decks/table-height-real-copy` slide 5: a growing text box comes
    /// before the table, which fills its frame in LibreOffice 24.2.7.2.
    #[test]
    fn unevenly_grown_real_copy_rows_fit_a_nearby_frame() {
        let mut t = table(false, false);
        t.fills_frame = true;
        t.col_widths = vec![1.0];
        t.row_heights = vec![20.0; 6];
        t.rows = vec![vec![TableCell::default()]; 6];
        let needs = [64.5, 26.52, 26.52, 26.52, 26.52, 26.52];
        let rows = t.laid_out_rows(1.0, 208.8, |r, _, _| Some(needs[r]));
        let scale = 208.8 / 197.1;
        for (row, need) in rows.iter().zip(needs) {
            assert!((row - need * scale).abs() < 1e-9, "{rows:?}");
        }
        assert!((rows.iter().sum::<f64>() - 208.8).abs() < 1e-9, "{rows:?}");
    }

    /// The PMC Vanguard deck's annex tables follow growing titles, and
    /// fill their frames.
    #[test]
    fn unevenly_grown_rows_fit_a_vanguard_sized_frame() {
        let mut t = table(false, false);
        t.fills_frame = true;
        t.col_widths = vec![1.0];
        t.row_heights = vec![20.0; 4];
        t.rows = vec![vec![TableCell::default()]; 4];
        // Synthetic uneven requirements with the measured Vanguard 4 sum
        // and frame; this pins the fit rule, not that deck's individual rows.
        let needs = [40.0, 85.0, 100.0, 85.3];
        let rows = t.laid_out_rows(1.0, 331.2, |r, _, _| Some(needs[r]));
        let scale = 331.2 / 310.3;
        for (row, need) in rows.iter().zip(needs) {
            assert!((row - need * scale).abs() < 1e-9, "{rows:?}");
        }
    }

    /// The status report's guideline tables (Monthly 11 and 12) have only
    /// a title that does not grow before them: LibreOffice 24.2.7.2 draws
    /// their rows at their own heights, 20 pt and more above the frame.
    #[test]
    fn a_table_after_no_growing_box_stops_short_of_its_frame() {
        let mut t = table(false, false);
        t.col_widths = vec![1.0];
        t.row_heights = vec![105.0, 322.0];
        t.rows = vec![vec![TableCell::default()]; 2];
        let needs = [105.0, 345.0];
        let rows = t.laid_out_rows(1.0, 476.9, |r, _, _| Some(needs[r]));
        assert_eq!(rows, needs.to_vec());
    }

    #[test]
    fn cell_margins_default_to_drawingmls_on_the_models_slide() {
        let mut t = table(false, false);
        assert_eq!(t.margins(), (9.6, 4.8));
        t.cell_margins = Some((7.2, 3.6));
        assert_eq!(t.margins(), (7.2, 3.6));
    }

    #[test]
    fn the_header_row_is_the_accent_with_white_text() {
        let t = table(true, true);
        let p = t.cell_paint(0, 1);
        assert_eq!((p.fill, p.text, p.bold), (Some(Color(0x4F, 0x81, 0xBD)), Color(255, 255, 255), false), "white, not bold, as Impress draws it");
    }

    /// A first column the style marks is drawn as the header row is: the
    /// HR-to-Pay go-live deck's module tables (30 such tables in the real
    /// decks).
    #[test]
    fn a_marked_first_column_is_drawn_as_the_header() {
        let t = TableData { first_col: true, ..table(true, true) };
        let header = t.cell_paint(0, 1);
        assert_eq!(t.cell_paint(2, 0), header, "a body row's first cell is the header's paint");
        assert_ne!(t.cell_paint(2, 1), header, "the rest of the row is a body cell");
        assert_ne!(table(true, true).cell_paint(2, 0), header, "unmarked, the first column is a body cell");
    }

    /// In the light styles Impress draws a marked first column as a body
    /// cell, banded with its row (LibreOffice 24.2).
    #[test]
    fn the_light_styles_leave_the_first_column_a_body_cell() {
        let light = |id: &str| TableData { first_col: true, style_id: Some(id.into()), accent: Some(Color(0, 0, 0)), ..table(true, true) };
        let l3 = light("{616DA210-FB5B-4158-B5E0-FEB733F419BA}");
        assert_eq!(l3.cell_paint(1, 0), l3.cell_paint(1, 1), "the first column bands with its row");
        assert_eq!(l3.cell_paint(1, 0).fill, Some(Color(204, 204, 204)));
        let l2 = light("{7E9639D4-E3E2-4D34-9284-5A2195B3D0D7}");
        assert_eq!(l2.cell_paint(2, 0), l2.cell_paint(2, 1), "no header paint down the first column");
        let l1 = TableData { accent: Some(Color(0x4F, 0x81, 0xBD)), ..light("{3B4B98B0-60AC-42C2-AFA5-B58CD77FA1E5}") };
        assert_eq!(l1.cell_paint(1, 0).fill, l1.cell_paint(1, 1).fill, "Light Style 1 too");
        assert!(l1.cell_paint(0, 1).bold && l1.cell_paint(1, 0).bold, "Light Style 1 alone bolds its header and first column");
        assert!(!l1.cell_paint(1, 1).bold && !l2.cell_paint(0, 1).bold && !l3.cell_paint(0, 1).bold);
        assert_eq!(l1.cell_paint(1, 1).fill, Some(Color(220, 230, 242)), "the band is the accent at 20%");
    }

    #[test]
    fn body_rows_band_between_two_tints() {
        let t = table(true, true);
        let (a, b, c) = (t.cell_paint(1, 0).fill, t.cell_paint(2, 0).fill, t.cell_paint(3, 0).fill);
        assert_ne!(a, b, "banded rows differ");
        assert_eq!(a, c, "and alternate");
        // Without banding every body row is the same.
        let t = table(true, false);
        assert_eq!(t.cell_paint(1, 0).fill, t.cell_paint(2, 0).fill);
    }

    /// A package that defines its style says how heavy the header is: the
    /// PMC Vanguard deck's own Medium Style 2 bolds it, where the built-in
    /// look (as Impress draws it without the definition) keeps it regular.
    #[test]
    fn the_packages_own_style_decides_the_headers_weight() {
        let mut t = table(true, true);
        assert!(!t.cell_paint(0, 0).bold, "built in, Medium Style 2 keeps the weight");
        t.file_bold = Some((true, false));
        assert!(t.cell_paint(0, 0).bold, "the file's firstRow b=on");
        assert!(!t.cell_paint(1, 0).bold, "a body cell stays regular");
    }

    #[test]
    fn a_cell_that_states_no_fill_is_not_banded() {
        let mut t = table(true, true);
        t.rows[1][0].no_fill = true;
        assert_eq!(t.cell_paint(1, 0).fill, None);
        assert!(t.cell_paint(1, 1).fill.is_some(), "its neighbour keeps the band");
    }

    #[test]
    fn a_cell_fill_of_its_own_wins() {
        let mut t = table(true, true);
        t.rows[2][1].fill = Some(Color(1, 2, 3));
        assert_eq!(t.cell_paint(2, 1).fill, Some(Color(1, 2, 3)));
    }

    #[test]
    fn the_grid_scales_to_the_box() {
        let (cols, rows) = table(true, true).fitted(400.0, 200.0);
        assert_eq!(cols, vec![100.0, 100.0, 200.0]);
        assert_eq!(rows, vec![50.0; 4]);
    }
}
