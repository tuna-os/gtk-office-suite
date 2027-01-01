//! text_body.rs — how a text box lays out its paragraphs.
//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! A `SlideObject::TextBox` holds its text as runs, with paragraphs split on
//! `'\n'`. What each paragraph looks like — alignment, list level, bullet,
//! indents, spacing — and where the text sits in its box (vertical anchor,
//! insets) is a [`TextBody`]. Readers resolve it from the file, including
//! everything a pptx placeholder inherits from its layout and master (see
//! `text_xml.rs`); the canvas draws it; the writers write it back.
//!
//! All lengths are model units: the 960-wide slide, 96 per inch, so one
//! point is 4/3 of a unit.

use suite_common_core::document::{Run, RunStyle};

/// Horizontal alignment of a paragraph.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub enum ParaAlign {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

impl ParaAlign {
    /// From a DrawingML `algn` value.
    pub fn from_drawingml(v: &str) -> Option<Self> {
        Some(match v {
            "l" => ParaAlign::Left,
            "ctr" => ParaAlign::Center,
            "r" => ParaAlign::Right,
            "just" | "dist" | "justLow" | "thaiDist" => ParaAlign::Justify,
            _ => return None,
        })
    }

    /// As a DrawingML `algn` value.
    pub fn to_drawingml(self) -> &'static str {
        match self {
            ParaAlign::Left => "l",
            ParaAlign::Center => "ctr",
            ParaAlign::Right => "r",
            ParaAlign::Justify => "just",
        }
    }

    /// As an ODF `fo:text-align` value.
    pub fn to_odf(self) -> &'static str {
        match self {
            ParaAlign::Left => "start",
            ParaAlign::Center => "center",
            ParaAlign::Right => "end",
            ParaAlign::Justify => "justify",
        }
    }

    /// From an ODF `fo:text-align` value.
    pub fn from_odf(v: &str) -> Option<Self> {
        Some(match v {
            "start" | "left" => ParaAlign::Left,
            "center" => ParaAlign::Center,
            "end" | "right" => ParaAlign::Right,
            "justify" => ParaAlign::Justify,
            _ => return None,
        })
    }
}

/// The marker in front of a paragraph.
#[derive(Clone, Debug, Default, PartialEq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub enum Bullet {
    #[default]
    None,
    /// A literal character (`a:buChar`), e.g. `•` or `–`.
    Char(String),
    /// An automatic number (`a:buAutoNum`): the DrawingML scheme name
    /// (`arabicPeriod`, `alphaLcParenR`, …) and the first number.
    AutoNum { scheme: String, start: u32 },
}

/// Space above or below a paragraph.
#[derive(Clone, Copy, Debug, PartialEq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub enum Spacing {
    /// Model units (already scaled onto the model's slide).
    Units(f64),
    /// A fraction of the paragraph's line height (`a:spcPct` / 100000).
    Lines(f64),
}

impl Default for Spacing {
    fn default() -> Self {
        Spacing::Units(0.0)
    }
}

impl Spacing {
    /// In model units, for a paragraph whose first line is `line` units
    /// tall.
    pub fn resolve(self, line: f64) -> f64 {
        match self {
            Spacing::Units(u) => u,
            Spacing::Lines(f) => f * line,
        }
    }
}

/// How text sits at a tab stop (`a:tab algn`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub enum TabAlign {
    #[default]
    Left,
    Center,
    Right,
    Decimal,
}

impl TabAlign {
    /// From a DrawingML `algn` value.
    pub fn from_drawingml(v: &str) -> Option<Self> {
        Some(match v {
            "l" => TabAlign::Left,
            "ctr" => TabAlign::Center,
            "r" => TabAlign::Right,
            "dec" => TabAlign::Decimal,
            _ => return None,
        })
    }

    /// As a DrawingML `algn` value.
    pub fn to_drawingml(self) -> &'static str {
        match self {
            TabAlign::Left => "l",
            TabAlign::Center => "ctr",
            TabAlign::Right => "r",
            TabAlign::Decimal => "dec",
        }
    }
}

/// An explicit tab stop (`a:pPr/a:tabLst/a:tab`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct TabStop {
    /// In model units, as Impress measures it: from the box's inner left
    /// edge in a paragraph with a bullet or number, from `margin_left` in
    /// one without.
    pub pos: f64,
    pub align: TabAlign,
}

/// One paragraph's layout.
#[derive(Clone, Debug, Default, PartialEq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct ParaStyle {
    pub align: ParaAlign,
    /// List level, 0-based (`a:pPr lvl`).
    pub level: u8,
    pub bullet: Bullet,
    /// Left edge of the text, from the box's inner left edge.
    pub margin_left: f64,
    /// Space kept clear at the right of the box's inner edge (`a:pPr
    /// marR`): the lines wrap short of it, and a right-aligned line ends
    /// there. PDF-converted decks right-align table figures with it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub margin_right: f64,
    /// First-line offset from `margin_left`; negative is a hanging indent,
    /// where a bullet sits.
    pub indent: f64,
    pub space_before: Spacing,
    pub space_after: Spacing,
    /// How the marker is drawn, where it differs from the text.
    pub marker: MarkerStyle,
    /// Line spacing (`a:lnSpc`): `Lines` a fraction of single spacing
    /// (90% is 0.9), `Units` an exact line pitch in model units. None is
    /// no statement (single spacing, or what the paragraph inherits).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_spacing: Option<Spacing>,
    /// An empty paragraph's look (`a:endParaRPr` over the inherited run
    /// properties): with no run of its own, it is this tall. A blank line
    /// set at 8 pt between 20 pt paragraphs is a small gap, not a line of
    /// the text before it. `None` follows the run its break was written in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_run: Option<suite_common_core::document::RunStyle>,
    /// The distance between default tab stops (`a:pPr defTabSz`), where
    /// the file states one; `None` is one inch of the model slide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_size: Option<f64>,
    /// The explicit tab stops, in order of position; the default stops
    /// resume after the last.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tab_stops: Vec<TabStop>,
    /// Its lines are as tall as the font makes them, as in a deck made in
    /// Impress (`style:font-independent-line-spacing="false"`), rather than
    /// 1.2 times the type's size as in one from PowerPoint.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub font_line: bool,
    /// The file states an `indent`, at any level, for a paragraph with
    /// `tab_stops`. Only they need to know: see `draws_tab_stops`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub indent_stated: bool,
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

impl ParaStyle {
    /// The default tab stops' interval when the file states none: one inch,
    /// as PowerPoint and Impress use (`defTabSz` 914400 EMU), on the
    /// model's ten-inch slide.
    pub const DEFAULT_TAB: f64 = 96.0;

    /// The shortest interval default tab stops are set at, in model units
    /// (about 0.005 in). Pango finds a tab's stop by counting stops from
    /// the line's start, so a line costs its width over the interval: at
    /// the 10 EMU a file may state that was 900,000 steps for a line as
    /// wide as the slide, and seconds for a box of a few thousand lines.
    pub const MIN_TAB: f64 = 0.5;

    /// The distance between this paragraph's default tab stops: the
    /// file's, no shorter than `MIN_TAB`, and one inch where it states
    /// none.
    pub fn tab_interval(&self) -> f64 {
        self.tab_interval_in(FileTextFactor::default())
    }

    /// The same, where the file states none, one inch of the slide of the
    /// file the box was read from (`file`), as Impress sets them: on the
    /// overpayment dashboard's 14-inch slide (#1407) an inch of the
    /// model's ten-inch slide was 1.4 of the file's, a tab after "ESDC"
    /// ran past the box's edge, and the axis labels after it wrapped
    /// under the first ones. The model's `None` is left as it is, so a
    /// deck saved and read back keeps the paragraph it had.
    pub fn tab_interval_in(&self, file: FileTextFactor) -> f64 {
        match self.tab_size {
            Some(size) if size > 0.0 => size.max(Self::MIN_TAB),
            _ => Self::DEFAULT_TAB * file.get(),
        }
    }

    /// A stop further on than this, in model units, is not laid out.
    const MAX_TAB_POS: f64 = 100_000.0;

    /// Whether `tab_stops` are drawn. Impress draws them in every paragraph
    /// with a bullet or number, and in one without only where no level
    /// states an `indent`, 0 included (measured on LibreOffice 24.2 and
    /// 26.2, #2992). The second rule looks like a bug in its pptx import; we
    /// follow it because Impress is the reference. To stop following it,
    /// return true here.
    ///
    /// Asked of the paragraph as it is now, so that an edit and a reopened
    /// save agree: a non-zero `indent` is always saved.
    pub fn draws_tab_stops(&self) -> bool {
        self.bullet != Bullet::None || (!self.indent_stated && self.indent == 0.0)
    }

    /// The stops a layout of this paragraph sets, in model units from where
    /// its text starts, `margin_left`: the explicit ones, then the next two
    /// default stops, whose gap the layout repeats from there on (as Pango
    /// does with a tab array's last two). Both kinds are counted from the
    /// same origin (`TabStop::pos`), so a paragraph with a bullet or number
    /// needs them even with no explicit stop. A stop left of the text is
    /// left out. Empty where the layout's one repeating default stop will do.
    pub fn tab_stops_to_set(&self, file: FileTextFactor) -> Vec<TabStop> {
        self.tab_stops_every(self.tab_interval_in(file))
    }

    /// Every stop a renderer sets on the layout of this paragraph, in model
    /// units: `tab_stops_to_set`, or the one default stop the layout repeats,
    /// at the interval `geometry` bounds for a line indented `indent` (the
    /// layout's indent, hanging when negative). `geometry` and `indent` are
    /// in the renderer's unit, `k` of them to a model unit.
    pub fn layout_tab_stops(&self, file: FileTextFactor, k: f64, geometry: &ParaGeometry, indent: f64) -> Vec<TabStop> {
        let interval = geometry.tab_interval(self.tab_interval_in(file) * k, indent) / k;
        let mut stops = self.tab_stops_every(interval);
        if stops.is_empty() {
            // One stop: Pango repeats its distance from the line's start.
            stops.push(TabStop { pos: interval, align: TabAlign::Left });
        }
        stops
    }

    /// `tab_stops_to_set`, its default stops `interval` apart.
    fn tab_stops_every(&self, interval: f64) -> Vec<TabStop> {
        let marked = self.bullet != Bullet::None;
        if !self.draws_tab_stops() || (!marked && self.tab_stops.is_empty()) {
            return Vec::new();
        }
        // Where the text starts, measured as the stops are.
        let start = if marked { self.margin_left } else { 0.0 };
        // Past any slide, two stops would land on one of the layout's
        // positions, leaving it no gap to repeat.
        let interval = interval.min(Self::MAX_TAB_POS);
        let stops = || self.tab_stops.iter().copied().filter(|t| t.pos <= Self::MAX_TAB_POS);
        let last = stops().fold(start, |m, t| m.max(t.pos));
        let next = (last / interval).floor() + 1.0;
        stops()
            .chain([next, next + 1.0].map(|n| TabStop { pos: n * interval, align: TabAlign::Left }))
            .map(|t| TabStop { pos: t.pos - start, ..t })
            .filter(|t| t.pos >= 0.0)
            .collect()
    }
}

/// A bullet's own font, size and colour (`a:buFont`, `a:buSzPct` or
/// `a:buSzPts`, `a:buClr`). Each `None` follows the paragraph's first run,
/// which is also what the `*Tx` elements say. A bullet character is drawn
/// in its own font: the default template's "•" is Arial's, a good deal
/// smaller than the body font's.
#[derive(Clone, Debug, Default, PartialEq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct MarkerStyle {
    pub font: Option<String>,
    pub size: Option<MarkerSize>,
    /// `RRGGBB`, lower case.
    pub color: Option<String>,
}

/// A marker's size.
#[derive(Clone, Copy, Debug, PartialEq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub enum MarkerSize {
    /// A fraction of the text's size (`buSzPct` / 100000).
    Relative(f64),
    /// Points on the model's slide (`buSzPts` / 100, scaled).
    Points(f64),
}

impl MarkerSize {
    /// The marker's size in points for text `text_pt` points tall.
    pub fn points(self, text_pt: f64) -> f64 {
        match self {
            MarkerSize::Relative(f) => text_pt * f,
            MarkerSize::Points(p) => p,
        }
    }
}

/// Where the block of text sits vertically in its box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub enum Anchor {
    #[default]
    Top,
    Middle,
    Bottom,
}

impl Anchor {
    pub fn from_drawingml(v: &str) -> Option<Self> {
        Some(match v {
            "t" => Anchor::Top,
            "ctr" => Anchor::Middle,
            "b" => Anchor::Bottom,
            _ => return None,
        })
    }
    pub fn to_drawingml(self) -> &'static str {
        match self {
            Anchor::Top => "t",
            Anchor::Middle => "ctr",
            Anchor::Bottom => "b",
        }
    }
}

/// Inner margins of a text box, in model units.
#[derive(Clone, Copy, Debug, PartialEq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Insets {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl Insets {
    /// DrawingML's defaults: 0.1in left and right, 0.05in top and bottom,
    /// on the model's 96-to-the-inch slide. A box with `insets: None` is
    /// drawn at these, as PowerPoint and Impress inset every text body.
    pub const DRAWINGML: Insets = Insets { left: 9.6, top: 4.8, right: 9.6, bottom: 4.8 };

    /// Whether these are `DRAWINGML`, to well under a thousandth of a
    /// point: what a file states and a reader scales back can differ from
    /// it in the last bits.
    pub fn is_drawingml(&self) -> bool {
        let d = Self::DRAWINGML;
        [(self.left, d.left), (self.top, d.top), (self.right, d.right), (self.bottom, d.bottom)]
            .iter()
            .all(|(a, b)| (a - b).abs() < 1e-6)
    }
}

/// Shrink-on-overflow as the file states it (`a:normAutofit`): the
/// application that last laid the box out found the text too big and
/// recorded by how much it drew it smaller. Kept as stated rather than
/// applied to the run sizes, so the sizes the author chose survive a save.
#[derive(Clone, Copy, Debug, PartialEq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Autofit {
    /// Multiplier on every run's size (`fontScale` / 100000).
    pub font_scale: f64,
    /// Fraction taken off the line spacing (`lnSpcReduction` / 100000).
    pub line_reduction: f64,
}

impl Autofit {
    /// Nothing shrunk: the box autofits, but its text currently fits.
    pub fn is_identity(&self) -> bool {
        (self.font_scale - 1.0).abs() < 1e-9 && self.line_reduction.abs() < 1e-9
    }
}

/// Shrink-to-fit for a `normAutofit` box: the largest font scale in
/// (0, 1] whose content, measured by `measure`, fits in `inner_h`.
///
/// The stored `fontScale`/`lnSpcReduction` are one application's stale
/// cache, recomputed on the next edit there and recomputed on every open
/// in LibreOffice (which is why a stated 62.5% can disagree with what
/// Impress draws). Measuring with our own engine and shrinking only on
/// overflow converges with LibreOffice by construction, and never grows
/// text: a box that fits at full size keeps its sizes. The caller passes
/// `measure` (scale to content height); the search itself is GTK-free.
pub fn shrink_font_to_fit(inner_h: f64, measure: &mut dyn FnMut(f64) -> f64) -> f64 {
    if measure(1.0) <= inner_h {
        return 1.0;
    }
    let mut lo = 0.01;
    let mut hi = 1.0;
    for _ in 0..10 {
        let mid = (lo + hi) / 2.0;
        if measure(mid) <= inner_h {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Shrink-to-fit for a `normAutofit` box as Impress computes it
/// (LibreOffice 24.2, `SdrTextObj::autoFitTextForCompatibility`): ten
/// halvings of the font scale between 0 and 100%, each candidate's font
/// height floored to 0.1 pt for the search (`base_pt`, the box's default
/// size in the file's points, [`TextBody::fit_base_pt`]) and laid out with
/// each run rounded to the nearest whole point ([`TextBody::shrunk_pt`]), as
/// editeng's `roundToNearestPt` draws it (a
/// 44 pt title in a 140.9 pt box is drawn at 41 pt, where 41.8 fits),
/// and at each one the line spacing tried at 100%, 90% and 80% until the
/// text fits. The answer is the tightest combination that fits (the
/// smallest box-to-text ratio of at least 1), else the closest. The text's
/// height is measured `allowance` shorter (Impress's 0.5 mm), so text that
/// overflows by less than that is not shrunk.
///
/// A file that keeps its type at full size and only closes the line
/// spacing (`normAutofit lnSpcReduction` with no `fontScale`) keeps that,
/// when the text fits so: Impress drew the backlog deck's 22 pt bullets at
/// 22 pt with their lines 10% closer, where the search below, which never
/// tries the full size with closer lines, shrank them to 21 pt (#2689).
///
/// `measure` lays the text out at a font scale and line-spacing reduction
/// and returns its height in the units of `inner_h`. Unlike
/// [`shrink_font_to_fit`], which scales the font alone, this settles on the
/// sizes Impress draws: on a title with a trailing break Impress keeps
/// 39 pt (88.5% of 44 pt) and closes the spacing, where scaling the font
/// alone took it to 33 pt.
pub fn fit_like_impress(inner_h: f64, allowance: f64, base_pt: Option<f64>, stored: Option<Autofit>, measure: &mut dyn FnMut(Autofit) -> f64) -> Autofit {
    let fit_of = |h: f64| if h - allowance > 0.0 { inner_h / (h - allowance) } else { f64::INFINITY };
    let full = Autofit { font_scale: 1.0, line_reduction: 0.0 };
    let first = fit_of(measure(full));
    if first >= 1.0 {
        return full;
    }
    if let Some(kept) = stored.filter(|a| a.font_scale >= 0.999 && a.line_reduction > 0.0 && a.line_reduction <= 0.2) {
        let kept = Autofit { font_scale: 1.0, ..kept };
        if fit_of(measure(kept)) >= 1.0 {
            return kept;
        }
    }
    // Impress keeps the font height in hundredths of a millimetre, so its
    // 0.1 pt steps are taken from 20.0126 pt for a 20 pt run (#3010).
    let base_pt = base_pt.map(|b| (b * 2540.0 / 72.0).round() * 72.0 / 2540.0);
    let (mut lo, mut hi) = (0.0_f64, 100.0_f64);
    let (mut best, mut best_fit) = (Autofit { font_scale: 0.01, line_reduction: 0.0 }, first);
    for _ in 0..10 {
        let mid = lo + (hi - lo) * 0.5;
        let scale = match base_pt.filter(|b| *b > 0.0) {
            Some(b) => ((b * mid / 100.0 * 10.0).floor() / 10.0) / b * 100.0,
            None => mid,
        };
        let mut fit = 0.0;
        for spacing in [100.0, 90.0, 80.0] {
            if fit >= 1.0 {
                continue;
            }
            // Impress lays each candidate out at the scale's 0.1 pt step;
            // the drawing rounds each run to the nearest whole point.
            let font_scale = (scale / 100.0).min(1.0);
            let trial = Autofit { font_scale: font_scale.max(0.01), line_reduction: 1.0 - spacing / 100.0 };
            fit = fit_of(measure(trial));
            if spacing == 100.0 {
                if fit > 1.0 {
                    lo = scale;
                } else {
                    hi = scale;
                }
            }
            // Impress measures in whole hundredths of a millimetre, so two
            // layouts the same height tie, and the first one tried stays:
            // the 80 pt box's 15 pt at 80% over 12 pt at full spacing, which
            // our unrounded layout measured a hair shorter. A tenth of a
            // percent is within that rounding on any box worth fitting.
            const TIE: f64 = 1e-3;
            if (best_fit < 1.0 && fit > best_fit + TIE) || (fit >= 1.0 && fit < best_fit - TIE) {
                best = trial;
                best_fit = fit;
            }
        }
    }
    best
}

/// Model units per point of the type in the file a box was read from, in
/// thousandths (750 on a 13.33-inch pptx; `None` is 1). It records where
/// the box came from, not what it holds: the same box read back from our
/// own pptx of an odp deck carries 907 where the odp read gave none, as
/// its file's points differ. So it compares equal to any other, prints as
/// `_`, and is not saved; a reader sets it and the fit reads it.
///
/// `stretch` is that factor over the one the box's height took, also in
/// thousandths (`None` is 1): the model's slide is always 16:9, so on a
/// file's slide of another shape a box comes out shorter for its type
/// than the file made it, 1.079 on the overpayment dashboard's (#1407).
#[derive(Clone, Copy, Default)]
pub struct FileTextFactor {
    pub type_size: Option<u16>,
    pub stretch: Option<u16>,
}

impl FileTextFactor {
    /// The factor as a number, 1 where none was recorded.
    pub fn get(self) -> f64 {
        Self::number(self.type_size)
    }

    /// The stretch as a number, 1 where none was recorded.
    pub fn stretch(self) -> f64 {
        Self::number(self.stretch)
    }

    fn number(thousandths: Option<u16>) -> f64 {
        thousandths.filter(|k| *k > 0).map_or(1.0, |k| f64::from(k) / 1000.0)
    }

    /// The factor for a box drawn in a slide frame `w` by `h`: a frame of
    /// the file's own shape (a PDF export's page) gives the box back the
    /// height the 16:9 model took, so no stretch is left in it.
    pub fn in_frame(self, (w, h): (f64, f64)) -> Self {
        let stretch = self.stretch() * (540.0 / 960.0) / (h / w);
        FileTextFactor { stretch: Some(Self::thousandths(stretch)), ..self }
    }

    /// `k` in the thousandths the fields hold.
    pub fn thousandths(k: f64) -> u16 {
        (k * 1000.0).round().clamp(1.0, f64::from(u16::MAX)) as u16
    }
}

impl PartialEq for FileTextFactor {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for FileTextFactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("_")
    }
}

/// A text box's paragraph layout and placement.
///
/// `paras` runs parallel to the box's paragraphs (its text split on
/// `'\n'`). It may be shorter — an editor that adds a line doesn't have to
/// invent a style for it — and a paragraph without an entry is laid out
/// like the last one that has one, or plainly if there is none. An empty
/// `TextBody` is a plain box: every paragraph left-aligned, no bullets,
/// the canvas's own small inset, text from the top.
#[derive(Clone, Debug, Default, PartialEq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct TextBody {
    pub paras: Vec<ParaStyle>,
    pub anchor: Anchor,
    /// `None`: the canvas's default inset.
    pub insets: Option<Insets>,
    /// `Some` when the box shrinks text on overflow.
    pub autofit: Option<Autofit>,
    /// The layout placeholder the box fills (decks_core::layouts), if any.
    pub placeholder: Option<crate::layouts::Placeholder>,
    /// The source placeholder the box was read from (DCK-006): the `p:ph`
    /// type and `idx` as written, so `layouts::arrange` matches the box
    /// back to its place by stable identity rather than by nth body
    /// alone. `None` for authored boxes and formats without indices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder_key: Option<crate::layouts::PlaceholderKey>,
    /// The shape the text sits in, drawn under it: a filled or outlined
    /// box holding text (PowerPoint's shape with text, a navy tile with
    /// white figures). `None` is a bare text box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<Frame>,
    /// The text set in columns (`a:bodyPr numCol`, `spcCol`): their count
    /// and the space between them in model units. `None` is one column.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<Columns>,
    /// Model units per point of the type in the file the box was read
    /// from, where the reader scaled the slide onto the model's
    /// (`SlideScale::text_factor`): Impress shrinks a box's type in whole
    /// points of the file's sizes, so the fit needs them. See
    /// [`FileTextFactor`]: it is where the box came from, not what it is.
    #[serde(skip)]
    pub text_factor: FileTextFactor,
    /// `a:bodyPr wrap="none"`: lines end only at paragraph ends and line
    /// breaks, never at the box's width. A line longer than the box runs
    /// out of it on the side its alignment leaves open.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_wrap: bool,
    /// The box grows to hold its text (`a:spAutoFit`). Set in columns,
    /// its columns are as tall as the text needs where the box as saved
    /// would not hold it; a table after it on the slide fills its frame
    /// (`TableData::fills_frame`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub grows: bool,
    /// The text set on its side (`a:bodyPr vert`): its lines run down the
    /// box (`Turn::Clockwise`, `vert`) or up it (`Turn::Anticlockwise`,
    /// `vert270`), each inset staying on its side of the box. `None` is
    /// horizontal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<Turn>,
}

/// Which way a text body's lines are turned in their box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub enum Turn {
    /// A quarter turn clockwise (`vert`): the lines read downwards.
    Clockwise,
    /// A quarter turn anticlockwise (`vert270`): the lines read upwards.
    Anticlockwise,
}

impl Turn {
    /// From `a:bodyPr vert`: `Some(None)` for horizontal (`horz`), `None`
    /// for the East Asian and WordArt settings, which are not drawn.
    pub fn from_drawingml(v: &str) -> Option<Option<Turn>> {
        match v {
            "horz" => Some(None),
            "vert" => Some(Some(Turn::Clockwise)),
            "vert270" => Some(Some(Turn::Anticlockwise)),
            _ => None,
        }
    }

    pub fn to_drawingml(self) -> &'static str {
        match self {
            Turn::Clockwise => "vert",
            Turn::Anticlockwise => "vert270",
        }
    }

    /// The angle, in radians clockwise, the lines are turned by.
    pub fn radians(self) -> f64 {
        match self {
            Turn::Clockwise => std::f64::consts::FRAC_PI_2,
            Turn::Anticlockwise => -std::f64::consts::FRAC_PI_2,
        }
    }

    /// `insets`, given on the box's sides, on the turned lines' sides: the
    /// lines' top is the box's right when turned clockwise.
    pub fn insets(self, i: Insets) -> Insets {
        match self {
            Turn::Clockwise => Insets { left: i.top, top: i.right, right: i.bottom, bottom: i.left },
            Turn::Anticlockwise => Insets { left: i.bottom, top: i.left, right: i.top, bottom: i.right },
        }
    }
}

/// A text body's columns.
#[derive(Clone, Copy, Debug, PartialEq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Columns {
    /// Two or more.
    pub count: u8,
    /// The gap between two columns, in model units.
    pub gap: f64,
}

/// A text box's own shape: its preset and how it is painted.
#[derive(Clone, Debug, PartialEq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Frame {
    pub kind: super::shape::ShapeKind,
    pub style: super::shape::ShapeStyle,
}

impl TextBody {
    /// Whether the box is a plain text box, filling no placeholder.
    pub fn is_text_box(&self) -> bool {
        self.placeholder.is_none() && self.placeholder_key.is_none()
    }

    /// The size [`fit_like_impress`] takes its 0.1 pt steps from, in a box
    /// whose first sized text is `first_run`. A plain text box's is its own
    /// default, 18 pt, whatever its text states: stepping from a 26 pt first
    /// run tried 74.96% for 75%, which fitted where 75% does not, and drew
    /// the text two points larger than Impress (#3343).
    ///
    /// A placeholder other than a title steps from 32 pt, Impress's own
    /// outline size, whatever its master says. Measured on LibreOffice
    /// 24.2.7.2 (#3010), a body placeholder of 40 pt runs drew the same at
    /// 140 box heights whether its master's level-1 default was 18, 32, 44
    /// or 60 pt, and stepping from 32 pt matched 128 of those heights
    /// against 129 from the first run: a tie. The inclusion committee deck's
    /// annex breaks it. Its 17, 16 and 13 pt runs are drawn at 14, 14 and
    /// 11 pt at 90% spacing. From 32 pt the search tries 81.25%, which
    /// draws those sizes; from the first run's 17 pt it tries 80.59%, which
    /// draws the 13 pt bullets at 10. A title is still stepped from its
    /// first run: stepping from 44 pt moved no fixture's verdict.
    pub fn fit_base_pt(&self, first_run: Option<f64>) -> Option<f64> {
        let title = matches!(self.placeholder, Some(crate::layouts::Placeholder::Title));
        first_run.map(|pt| if self.is_text_box() { 18.0 } else if title { pt } else { 32.0 })
    }

    /// The whole points the box, shrunk to `font_scale`, draws `pt` point
    /// type at. Impress keeps a font's height in whole hundredths of a
    /// millimetre and rounds the scaled height to one before taking the
    /// nearest point: in a text box 22 pt at 75% is 582, 16.498 pt, drawn at
    /// 16 (#3343). A placeholder's is rounded from the points themselves:
    /// the PCM deck's title, 48 pt at 38.5/48, is drawn at 39 (#3010), and
    /// the scale Impress had there is not known closer than that.
    pub fn shrunk_pt(&self, pt: f64, font_scale: f64) -> f64 {
        let drawn = if self.is_text_box() {
            let mm100 = (pt * 2540.0 / 72.0).round();
            (mm100 * font_scale).round() * 72.0 / 2540.0
        } else {
            pt * font_scale
        };
        drawn.round().max(1.0)
    }

    /// Nothing but defaults: drawn and written exactly as a box was before
    /// paragraph styles existed.
    pub fn is_plain(&self) -> bool {
        self.anchor == Anchor::Top
            && self.insets.is_none()
            && self.autofit.is_none()
            && self.columns.is_none()
            && !self.no_wrap
            && self.turn.is_none()
            && self.paras.iter().all(|p| *p == ParaStyle::default())
    }

    /// The style of paragraph `i`.
    pub fn para(&self, i: usize) -> ParaStyle {
        self.paras.get(i).or(self.paras.last()).cloned().unwrap_or_default()
    }
}

/// Where a paragraph's text and marker go across its box, in the box's
/// inner coordinates (after the insets), in whatever unit `inner_w` is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParaGeometry {
    /// Left edge the text layout is placed at.
    pub text_x: f64,
    /// Wrap width of the text layout.
    pub text_width: f64,
    /// Pango-style first-line indent relative to `text_x`: positive
    /// indents the first line; negative is a hanging indent (the first line
    /// at `text_x`, the rest `-first_indent` further right).
    pub first_indent: f64,
    /// Where the marker's left edge goes, when there is one.
    pub marker_x: Option<f64>,
}

impl ParaStyle {
    /// The paragraph's horizontal geometry in a box `inner_w` wide, with
    /// `scale` converting model units to the caller's. With a marker, the
    /// marker hangs at `margin_left + indent` and every text line starts
    /// at `margin_left` (DrawingML's hanging bullet). Without one, the
    /// first line starts at `margin_left + indent`, the rest at
    /// `margin_left`.
    pub fn geometry(&self, inner_w: f64, scale: f64, has_marker: bool) -> ParaGeometry {
        let mar = self.margin_left * scale;
        let ind = self.indent * scale;
        let inner_w = inner_w - (self.margin_right * scale).max(0.0);
        if has_marker {
            return ParaGeometry {
                text_x: mar,
                text_width: (inner_w - mar).max(1.0),
                first_indent: 0.0,
                marker_x: Some((mar + ind).max(0.0)),
            };
        }
        let first = mar + ind;
        let text_x = mar.min(first).max(0.0);
        ParaGeometry {
            text_x,
            text_width: (inner_w - text_x).max(1.0),
            // Pango's negative indent is exactly the hanging case.
            first_indent: if ind >= 0.0 { ind } else { -(mar - text_x) },
            marker_x: None,
        }
    }
}

impl ParaGeometry {
    /// The most default tab stops a line is let to cross. Pango finds a
    /// tab's stop by counting stops from the layout's edge, and the indent
    /// is part of that count (the first line's, or with a hanging indent
    /// that of every line after it), so a line costs its reach (the indent
    /// and the wrap width) over the interval. `ParaStyle::MIN_TAB` bounds
    /// that for a line as wide as the slide, but the indent and the box
    /// are the file's to state as well: an indent past what Pango holds,
    /// with the interval at its floor, put four million stops in front of
    /// the first tab of every paragraph, or of every line after a break.
    pub const MAX_TAB_STOPS: f64 = 4096.0;

    /// The interval to set default tab stops at for this geometry:
    /// `interval`, or a longer one where a line indented `indent` (the
    /// Pango indent, hanging when negative) would cross more than
    /// `MAX_TAB_STOPS` of them. Both are in the geometry's own unit. No
    /// slide-sized box with a stated interval comes near it: at `MIN_TAB`
    /// it takes a line two slides long.
    pub fn tab_interval(&self, interval: f64, indent: f64) -> f64 {
        let reach = self.text_width.max(0.0) + indent.abs();
        interval.max(reach / Self::MAX_TAB_STOPS)
    }
}

impl Anchor {
    /// How far down the box the block of text starts, for content
    /// `content_h` tall in a box `inner_h` tall. Text that overflows a
    /// centred box overflows both ways, as PowerPoint and Impress draw it.
    pub fn offset(self, inner_h: f64, content_h: f64) -> f64 {
        match self {
            Anchor::Top => 0.0,
            Anchor::Middle => (inner_h - content_h) / 2.0,
            Anchor::Bottom => inner_h - content_h,
        }
    }
}

/// The most pieces one layout's underlines are cut into at tabs. Pango
/// keeps an attribute for each piece, and its layout takes time that grows
/// with the square of their count: a 5 KB .pptx whose one underlined run
/// holds 32,000 tabs took 8.8 s to lay out once, against 0.07 s with the
/// run underlined whole, and a box that shrinks to fit is laid out up to
/// 31 times. At 1,024 pieces a layout takes about a hundredth of a second.
pub const MAX_UNDERLINE_SPANS: usize = 1024;

/// The most runs of one paragraph a layout is given. Pango's layout takes
/// time that grows with the square of the styled runs, and with its lines
/// times its attributes: 32,000 runs, each with a size and a colour, took
/// 3.5 s to lay out once, and a box that shrinks to fit is laid out up to
/// 31 times (#2999). 1,024 runs on lines of their own take under 0.1 s.
pub const MAX_STYLED_RUNS: usize = 1024;

/// The most lines a paragraph is taken to hold: a slide has room for a few
/// hundred, and the file states how many breaks there are (#2999). It bounds
/// the lines spaced one by one and the breaks after a space that hang the
/// space, which take attributes of their own in the layout. A paragraph of
/// more breaks than this is laid out in one run, and a box of more is not
/// searched for a fit.
pub const MAX_SPACED_LINES: usize = 1024;

/// One paragraph's `runs` as it is laid out: no more than
/// `MAX_STYLED_RUNS`, and one where it breaks more than `MAX_SPACED_LINES`
/// times, as every line costs every attribute. The text of the runs past
/// that joins the last one, in its style, so that the layout is measured,
/// spaced and drawn by the same runs. The joined run is no link or field,
/// which no line breaks inside.
pub fn bounded_runs(mut runs: Vec<Run>) -> Vec<Run> {
    let breaks: usize = runs.iter().map(|r| r.text.matches(crate::engine::LINE_BREAK).count()).sum();
    let most = if breaks > MAX_SPACED_LINES { 1 } else { MAX_STYLED_RUNS };
    if runs.len() > most {
        let rest: String = runs.drain(most..).map(|r| r.text).collect();
        if let Some(last) = runs.last_mut() {
            last.text.push_str(&rest);
            (last.style.link, last.style.link_paint, last.style.field) = (None, None, false);
        }
    }
    runs
}

/// The byte ranges of an underlined run's `text` to underline: the text
/// between its tabs, empty ranges left out, as Impress underlines no tab.
/// `left` is how many ranges the layout may still take, and this run's are
/// taken off it. A run with more ranges than are left is underlined whole,
/// its tabs too, as every run was before tabs were left out (#3007); `left`
/// then stays as it is, since one range costs no more than the run does.
/// The count is the layout's and not the run's, so that a paragraph of
/// many runs cannot add up what one run may not hold.
pub fn underline_spans(text: &str, left: &mut usize) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut from = 0;
    for (at, _) in text.match_indices('\t').chain(std::iter::once((text.len(), ""))) {
        if at > from {
            if spans.len() == *left {
                return vec![(0, text.len())];
            }
            spans.push((from, at));
        }
        from = at + 1;
    }
    *left -= spans.len();
    spans
}

/// `runs` cut into paragraphs at every `'\n'`, the breaks themselves
/// dropped. There is always at least one (possibly empty) paragraph, and
/// `n` newlines make `n + 1` paragraphs, as `text.split('\n')` does.
pub fn paragraphs(runs: &[Run]) -> Vec<Vec<Run>> {
    let mut out: Vec<Vec<Run>> = vec![Vec::new()];
    for run in runs {
        let mut pieces = run.text.split('\n').peekable();
        while let Some(piece) = pieces.next() {
            if !piece.is_empty() {
                if let Some(cur) = out.last_mut() {
                    cur.push(Run { text: piece.to_string(), style: run.style.clone() });
                }
            }
            if pieces.peek().is_some() {
                out.push(Vec::new());
            }
        }
    }
    out
}

/// Each paragraph's opening run style: the run its first character — or,
/// for a blank paragraph, its break — was written in. `paragraphs` keeps
/// no run for a blank paragraph, so this is what sizes its line: the empty
/// 14pt paragraphs leading a figure tile are 14pt lines, not lines in the
/// deck's default size (#1397).
pub fn paragraph_lead_styles(runs: &[Run]) -> Vec<Option<RunStyle>> {
    let mut out: Vec<Option<RunStyle>> = vec![None];
    for run in runs {
        let mut pieces = run.text.split('\n').peekable();
        while pieces.next().is_some() {
            if let Some(last @ None) = out.last_mut() {
                *last = Some(run.style.clone());
            }
            if pieces.peek().is_some() {
                out.push(None);
            }
        }
    }
    out
}

/// The marker drawn before each paragraph, if any: the bullet character,
/// or the automatic number counted within a run of numbered paragraphs at
/// the same level. An empty paragraph shows no marker (and a numbered one
/// doesn't count), which is what PowerPoint and Impress do.
pub fn markers(styles: &[ParaStyle], empty: &[bool]) -> Vec<Option<String>> {
    // Next number per level; a paragraph at a shallower level, or one
    // without numbering at the same level, restarts the deeper counts.
    let mut counters: Vec<Option<u32>> = vec![None; 10];
    styles
        .iter()
        .enumerate()
        .map(|(i, st)| {
            let lvl = (st.level as usize).min(9);
            if empty.get(i).copied().unwrap_or(false) {
                return None;
            }
            for c in counters.iter_mut().skip(lvl + 1) {
                *c = None;
            }
            match &st.bullet {
                Bullet::None => {
                    counters[lvl] = None;
                    None
                }
                Bullet::Char(c) => {
                    counters[lvl] = None;
                    Some(c.clone())
                }
                Bullet::AutoNum { scheme, start } => {
                    let n = counters[lvl].unwrap_or(*start);
                    counters[lvl] = Some(n.saturating_add(1));
                    Some(autonum_label(scheme, n))
                }
            }
        })
        .collect()
}

/// A number in a DrawingML auto-number scheme (ECMA-376 20.1.10.61).
pub fn autonum_label(scheme: &str, n: u32) -> String {
    let body = if scheme.starts_with("alphaLc") {
        alpha(n).to_lowercase()
    } else if scheme.starts_with("alphaUc") {
        alpha(n)
    } else if scheme.starts_with("romanLc") {
        roman(n).to_lowercase()
    } else if scheme.starts_with("romanUc") {
        roman(n)
    } else {
        n.to_string()
    };
    if scheme.ends_with("ParenBoth") {
        format!("({body})")
    } else if scheme.ends_with("ParenR") {
        format!("{body})")
    } else if scheme.ends_with("Plain") {
        body
    } else if scheme.ends_with("Minus") {
        format!("- {body} -")
    } else {
        format!("{body}.")
    }
}

fn alpha(n: u32) -> String {
    // A..Z, then AA..ZZ (repeated letter), as Office numbers lists.
    // Capped: `startAt` comes from the file, and the label grows with it.
    let n = n.clamp(1, 26 * 26) - 1;
    let letter = (b'A' + (n % 26) as u8) as char;
    letter.to_string().repeat((n / 26 + 1) as usize)
}

fn roman(n: u32) -> String {
    // Capped as `alpha` is. 32,767 is the largest `startAt` the schema
    // takes, and its numeral is 40 letters. Uncapped, the largest number
    // the model holds is 4.29 MB of `M`, for each numbered paragraph.
    let mut n = n.min(32_767);
    const TABLE: [(u32, &str); 13] = [
        (1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"),
        (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I"),
    ];
    let mut s = String::new();
    for (v, r) in TABLE {
        while n >= v {
            s.push_str(r);
            n -= v;
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(t: &str, bold: bool) -> Run {
        Run { text: t.into(), style: RunStyle { bold, ..Default::default() } }
    }

    /// Unstated, the default tab stops are an inch of the file's slide:
    /// 0.714 of the model's on a 14-inch slide (the overpayment dashboard,
    /// #1407), the model's own where the file's size is unrecorded. A
    /// stated interval is the file's whatever the slide.
    /// A bulleted paragraph's stops are from the box's edge, whatever its
    /// `indent`; the layout, which starts at the margin, gets none left of
    /// that and none it cannot hold (#2992).
    #[test]
    fn tab_stops_are_laid_out_from_where_the_text_starts() {
        let st = |positions: &[f64]| ParaStyle {
            margin_left: 30.0,
            indent: -30.0,
            indent_stated: true,
            bullet: Bullet::Char("•".into()),
            tab_size: Some(40.0),
            tab_stops: positions.iter().map(|&pos| TabStop { pos, ..Default::default() }).collect(),
            ..Default::default()
        };
        let at = |st: ParaStyle| st.tab_stops_to_set(FileTextFactor::default()).iter().map(|t| t.pos).collect::<Vec<_>>();
        assert_eq!(at(st(&[100.0])), [70.0, 90.0, 130.0]);
        assert_eq!(at(st(&[])), [10.0, 50.0], "no stops: the default ones, from the edge");
        // Left of the text: left out, the default stops still from the edge.
        assert_eq!(at(st(&[-500.0, 10.0])), [10.0, 50.0]);
        assert_eq!(at(st(&[1e12])), [10.0, 50.0]);
        assert_eq!(at(ParaStyle { tab_size: Some(1e12), ..st(&[100.0]) }).len(), 3);
        assert!(at(ParaStyle { tab_size: Some(1e12), ..st(&[100.0]) }).windows(2).all(|w| w[0] < w[1]));
        let plain = |positions: &[f64]| ParaStyle { bullet: Bullet::None, indent: 0.0, indent_stated: false, ..st(positions) };
        assert_eq!(at(plain(&[100.0])), [100.0, 120.0, 160.0]);
        assert_eq!(at(plain(&[-500.0])), [40.0, 80.0]);
        assert!(at(ParaStyle { indent: 5.0, ..plain(&[100.0]) }).is_empty(), "as it reopens");
    }

    #[test]
    fn an_unstated_tab_interval_is_an_inch_of_the_files_slide() {
        let wide = FileTextFactor { type_size: Some(714), stretch: None };
        assert!((ParaStyle::default().tab_interval_in(wide) - 96.0 * 0.714).abs() < 1e-9);
        assert_eq!(ParaStyle::default().tab_interval_in(FileTextFactor::default()), ParaStyle::DEFAULT_TAB);
        assert_eq!(ParaStyle { tab_size: Some(48.0), ..Default::default() }.tab_interval_in(wide), 48.0);
    }

    /// A stated tab interval is kept, but never one so short that a line
    /// holds a million stops; none stated is one inch.
    #[test]
    fn a_tab_interval_is_the_files_but_never_shorter_than_a_stop_can_be() {
        let tab = |size| ParaStyle { tab_size: size, ..Default::default() }.tab_interval();
        assert_eq!(tab(None), ParaStyle::DEFAULT_TAB);
        assert_eq!(tab(Some(48.0)), 48.0);
        assert_eq!(tab(Some(ParaStyle::MIN_TAB)), ParaStyle::MIN_TAB);
        // `defTabSz="10"`: 10 EMU is about a thousandth of a model unit.
        assert_eq!(tab(Some(10.0 / 9525.0)), ParaStyle::MIN_TAB);
        assert_eq!(tab(Some(0.0)), ParaStyle::DEFAULT_TAB);
        assert_eq!(tab(Some(f64::NAN)), ParaStyle::DEFAULT_TAB);
    }

    /// An indent or a box as long as a file may state does not put more
    /// stops in a line than `MAX_TAB_STOPS`: the interval grows instead. A
    /// paragraph of ordinary size keeps the interval it has.
    #[test]
    fn a_line_never_crosses_more_default_tab_stops_than_the_most_allowed() {
        let stops = |g: ParaGeometry, indent: f64| (g.text_width + indent.abs()) / g.tab_interval(ParaStyle::MIN_TAB, indent);
        // `indent="952500000000000"` on a ten-inch slide.
        let far = ParaStyle { indent: 1.0e11, ..Default::default() }.geometry(600.0, 1.0, false);
        assert_eq!(far.first_indent, 1.0e11);
        assert!(stops(far, far.first_indent) <= ParaGeometry::MAX_TAB_STOPS);
        // A marker with no room to hang in pushes the first line as far.
        let hung = ParaStyle { indent: 1.0e11, ..Default::default() }.geometry(600.0, 1.0, true);
        assert_eq!(hung.first_indent, 0.0);
        assert!(stops(hung, hung.marker_x.unwrap_or(0.0)) <= ParaGeometry::MAX_TAB_STOPS);
        // `marL` and a hanging `indent` as far: every line after the
        // first is indented.
        let hanging = ParaStyle { margin_left: 1.0e11, indent: -1.0e11, ..Default::default() }.geometry(600.0, 1.0, false);
        assert_eq!(hanging.first_indent, -1.0e11);
        assert!(stops(hanging, hanging.first_indent) <= ParaGeometry::MAX_TAB_STOPS);
        let wide = ParaStyle::default().geometry(1.0e11, 1.0, false);
        assert!(stops(wide, 0.0) <= ParaGeometry::MAX_TAB_STOPS);

        let plain = ParaStyle { margin_left: 36.0, indent: 36.0, ..Default::default() }.geometry(600.0, 1.0, false);
        assert_eq!(plain.tab_interval(ParaStyle::MIN_TAB, plain.first_indent), ParaStyle::MIN_TAB);
        assert_eq!(plain.tab_interval(ParaStyle::DEFAULT_TAB, plain.first_indent), ParaStyle::DEFAULT_TAB);
        assert_eq!(plain.tab_interval(ParaStyle::DEFAULT_TAB, -36.0), ParaStyle::DEFAULT_TAB);
        assert_eq!(plain.tab_interval(ParaStyle::DEFAULT_TAB, f64::NAN), ParaStyle::DEFAULT_TAB);
    }

    #[test]
    fn runs_split_into_paragraphs_at_newlines() {
        let runs = vec![run("One ", false), run("two\nThree", true), run("\n", false), run("\nFive", false)];
        let paras = paragraphs(&runs);
        let texts: Vec<String> = paras.iter().map(|p| p.iter().map(|r| r.text.as_str()).collect()).collect();
        assert_eq!(texts, ["One two", "Three", "", "Five"]);
        // The styles stay with their pieces.
        assert!(paras[0][1].style.bold && paras[1][0].style.bold && !paras[0][0].style.bold);
    }

    #[test]
    fn a_blank_paragraph_leads_with_the_run_its_break_is_in() {
        let mut big = run("\n\n6,046", true);
        big.style.font_size_hp = Some(28);
        let runs = vec![run("Tile", false), run("\n", false), big];
        let lead = paragraph_lead_styles(&runs);
        assert_eq!(lead.len(), paragraphs(&runs).len());
        assert!(!lead[0].as_ref().unwrap().bold, "Tile");
        assert!(!lead[1].as_ref().unwrap().bold, "the first blank one opens in the plain run's break");
        assert_eq!(lead[2].as_ref().unwrap().font_size_hp, Some(28), "the second in the figure's run");
        assert_eq!(lead[3].as_ref().unwrap().font_size_hp, Some(28));
    }

    #[test]
    fn no_runs_is_one_empty_paragraph() {
        assert_eq!(paragraphs(&[]).len(), 1);
    }

    /// Impress's fit, against LibreOffice 24.2's own: a 136.8 pt box of
    /// n paragraphs of 20 pt text (line pitch 1.2), laid out at whole
    /// points as Impress lays it out. 12, 13 and 14 paragraphs close the
    /// spacing to 90% rather than shrink the type further, as measured.
    /// (The counts whose search lands on a half point are left out: the
    /// model's rounding of the tie, not the search, decides them.)
    #[test]
    fn the_fit_closes_the_spacing_as_impress_does() {
        let measured = [(6, 19, 0.0), (8, 14, 0.0), (10, 11, 0.0), (12, 10, 0.1), (13, 9, 0.1), (14, 9, 0.1)];
        for (n, size, reduction) in measured {
            let got = fit_like_impress(136.8, 1.417, Some(20.0), None, &mut |a| n as f64 * (20.0 * a.font_scale).round() * 1.2 * (1.0 - a.line_reduction));
            assert_eq!((20.0 * got.font_scale).round() as u32, size, "{n} paragraphs: {got:?}");
            assert!((got.line_reduction - reduction).abs() < 1e-9, "{n} paragraphs: {got:?}");
        }
        // Text that fits keeps its sizes and spacing.
        let fits = fit_like_impress(136.8, 1.417, Some(20.0), None, &mut |a| 5.0 * 20.0 * a.font_scale * 1.2);
        assert!(fits.is_identity());
    }

    /// Impress's fit in whole points, against LibreOffice 24.2's own: the
    /// pay-centre deck's three-line 44 pt Arial title at 90% line spacing,
    /// in boxes of 110 to 150 pt (insets 7.2 pt), draws at these sizes. A
    /// tenth of a point finer, the 140 pt box took 41.8 pt where Impress
    /// draws 41.
    #[test]
    fn the_fit_shrinks_type_in_whole_points() {
        let measured = [(110.0, 32), (115.0, 33), (120.0, 35), (125.0, 36), (130.0, 38), (135.0, 39), (140.0, 41), (145.0, 42), (150.0, 44)];
        for (box_h, size) in measured {
            let got = fit_like_impress(box_h - 7.2, 1.417, Some(44.0), None, &mut |a| 3.0 * 1.2 * (44.0 * a.font_scale).round() * (0.9 - a.line_reduction));
            assert_eq!((44.0 * got.font_scale).round() as u32, size, "a {box_h} pt box: {got:?}");
        }
    }

    #[test]
    fn the_file_text_factor_is_where_a_box_came_from_not_what_it_is() {
        // An odp box and the same box read back from our pptx of it differ
        // only in the factor; the deck round-trips equal (the smoke test's
        // rich deck through talk.pptx).
        let a = TextBody::default();
        let b = TextBody { text_factor: FileTextFactor { type_size: Some(907), stretch: Some(1079) }, ..TextBody::default() };
        assert_eq!(a, b);
        assert_eq!(format!("{a:?}"), format!("{b:?}"));
        assert!((b.text_factor.get() - 0.907).abs() < 1e-9);
        assert!((a.text_factor.get() - 1.0).abs() < 1e-9);
        assert!((b.text_factor.stretch() - 1.079).abs() < 1e-9);
        assert!((a.text_factor.stretch() - 1.0).abs() < 1e-9);
    }

    /// A 16:9 frame leaves the stretch as read; one of the file's own
    /// shape has none left, so the box isn't corrected twice (#1407).
    #[test]
    fn a_frame_of_the_files_own_shape_leaves_no_stretch() {
        let read = FileTextFactor { type_size: Some(714), stretch: Some(1079) };
        assert!((read.in_frame((1280.0, 720.0)).stretch() - 1.079).abs() < 1e-9);
        let own = read.in_frame((960.0, 960.0 * 7_772_400.0 / 12_801_600.0));
        assert!((own.stretch() - 1.0).abs() < 1e-9, "{}", own.stretch());
        assert!((own.get() - 0.714).abs() < 1e-9, "the type's factor stays");
    }

    #[test]
    fn a_files_spacing_only_fit_is_kept_when_it_fits() {
        // Five 22 pt lines at 1.2 that overflow a 128 pt box at full
        // spacing (132 pt) but fit with it 10% closer (118.8 pt).
        let mut measure = |a: Autofit| 5.0 * 22.0 * a.font_scale * 1.2 * (1.0 - a.line_reduction);
        let stored = Autofit { font_scale: 1.0, line_reduction: 0.1 };
        let got = fit_like_impress(128.0, 1.417, Some(22.0), Some(stored), &mut measure);
        assert_eq!(got, stored, "full size, lines 10% closer");
        // Without it the search shrinks the type.
        let searched = fit_like_impress(128.0, 1.417, Some(22.0), None, &mut measure);
        assert!(searched.font_scale < 1.0, "{searched:?}");
        // A stored fit that no longer fits is searched past.
        let tight = fit_like_impress(100.0, 1.417, Some(22.0), Some(stored), &mut measure);
        assert!(tight.font_scale < 1.0, "{tight:?}");
    }

    /// Where several spacings fit, Impress keeps the tightest fit, with
    /// each candidate laid out at its sizes rounded to whole points: five
    /// lines of 20 pt Arial at single spacing, in boxes of 80 to 135 pt,
    /// draw at these sizes and spacings in LibreOffice 24.2 (the 85 pt box
    /// at a smaller size than the 80 pt one, which closes its spacing to
    /// 80%). The 110 pt box's 19 pt at 90% takes the search's steps from
    /// the 20.0126 pt Impress keeps for 20 pt.
    #[test]
    fn the_fit_keeps_impress_s_spacing_and_size() {
        let measured = [(80.0, 15, 0.2), (85.0, 13, 0.0), (90.0, 14, 0.0), (95.0, 14, 0.0), (100.0, 17, 0.1), (105.0, 16, 0.0), (110.0, 19, 0.1), (115.0, 18, 0.0), (120.0, 19, 0.0), (125.0, 19, 0.0), (130.0, 20, 0.0), (135.0, 20, 0.0)];
        for (box_h, size, reduction) in measured {
            let got = fit_like_impress(box_h - 7.2, 1.417, Some(20.0), None, &mut |a| 5.0 * 1.2 * (20.0 * a.font_scale).round() * (1.0 - a.line_reduction));
            assert_eq!(((20.0 * got.font_scale).round() as u32, (got.line_reduction * 10.0).round() as u32), (size, (reduction * 10.0_f64).round() as u32), "a {box_h} pt box: {got:?}");
        }
    }

    /// Models slide 12 of the real deck in #1401 (`decks/autofit-deep`):
    /// a 408 x 307 pt box of four one-line headings alternating with four
    /// ~450 character paragraphs, stored at fontScale 47500 and
    /// lnSpcReduction 20000. The search has to shrink deeply and still fit.
    #[test]
    fn the_fit_shrinks_long_paragraphs_deeply() {
        let inner_h = 307.0 - 7.2;
        let chars = [20.0_f64, 450.0, 20.0, 450.0, 20.0, 450.0, 20.0, 450.0];
        let mut measure = |a: Autofit| {
            let pt = (18.0 * a.font_scale).round();
            let lines: f64 = chars.iter().map(|c| (c * 0.5 * pt / (408.0 - 14.4)).ceil().max(1.0)).sum();
            lines * 1.2 * pt * (1.0 - a.line_reduction)
        };
        for stored in [None, Some(Autofit { font_scale: 0.475, line_reduction: 0.2 })] {
            let got = fit_like_impress(inner_h, 1.417, Some(18.0), stored, &mut measure);
            assert!(measure(got) - 1.417 <= inner_h, "fits: {got:?}");
            assert!(got.font_scale < 0.6, "deep shrink: {got:?}");
            assert!(got.font_scale > 0.3, "not needlessly small: {got:?}");
        }
    }

    /// Models slide 4 of the real deck in #1401 and the fixture
    /// `decks/autofit-over-columns` (normAutofit fontScale 55000,
    /// lnSpcReduction 20000): a 647 x 371 pt body mixing 36 pt paragraphs
    /// with 29 pt bullets (indented 36 pt), with empty paragraphs between.
    /// The search has to shrink it and still fit, so the body does not run
    /// into the column box below it.
    #[test]
    fn the_fit_shrinks_a_mixed_size_body_over_a_column_box() {
        let inner_h = 371.0 - 7.2;
        // (characters, size in pt, bulleted)
        let paras = [(101.0_f64, 36.0_f64, false), (0.0, 36.0, false), (34.0, 36.0, false), (52.0, 29.0, true), (83.0, 29.0, true), (0.0, 36.0, false), (31.0, 36.0, false), (180.0, 29.0, true), (0.0, 36.0, false), (98.0, 36.0, false)];
        let mut measure = |a: Autofit| {
            paras
                .iter()
                .map(|(chars, size, bulleted)| {
                    let pt = (size * a.font_scale).round();
                    let width = if *bulleted { 596.6 } else { 632.6 };
                    let lines = (chars * 0.5 * pt / width).ceil().max(1.0);
                    lines * 1.2 * pt * (1.0 - a.line_reduction)
                })
                .sum::<f64>()
        };
        for stored in [None, Some(Autofit { font_scale: 0.55, line_reduction: 0.2 })] {
            let got = fit_like_impress(inner_h, 1.417, Some(36.0), stored, &mut measure);
            assert!(measure(got) - 1.417 <= inner_h, "fits: {got:?}");
            assert!(got.font_scale < 0.9, "shrinks: {got:?}");
            assert!(got.font_scale > 0.3, "not needlessly small: {got:?}");
        }
    }

    /// LibreOffice 24.2 rounds a text box's run height in whole hundredths
    /// of a millimetre: 22 pt at 75% is 582, 16.498 pt, drawn at 16. A
    /// placeholder keeps the rounding the PCM deck's title was measured by.
    #[test]
    fn a_shrunk_size_is_rounded_as_impress_rounds_it() {
        let text_box = TextBody::default();
        for (pt, scale, drawn) in [(26.0, 0.75, 20.0), (22.0, 0.75, 16.0), (28.0, 0.804, 23.0), (44.0, 1.0, 44.0)] {
            assert_eq!(text_box.shrunk_pt(pt, scale), drawn, "{pt} pt at {scale}");
        }
        let title = TextBody { placeholder: Some(crate::layouts::Placeholder::Title), ..TextBody::default() };
        assert_eq!(title.shrunk_pt(48.0, 38.5 / 48.0), 39.0);
        assert_eq!(title.fit_base_pt(Some(48.0)), Some(48.0));
    }

    /// The inclusion committee deck's annex (a body placeholder of 17, 16
    /// and 13 pt runs), as LibreOffice 24.2.7.2 draws it: the 17 pt at 14
    /// and the 13 pt at 11, at 90% spacing. The search only tries a scale
    /// that draws both if it steps from 32 pt (81.25%); from the first
    /// run's 17 pt it tries 80.59%, which draws the 13 pt at 10. Here the
    /// text fits only at those sizes and spacing, or with room to spare
    /// once the 17 pt runs are 13 pt, so the tightest fit is Impress's.
    #[test]
    fn a_body_placeholder_is_fitted_from_the_outline_size() {
        let body = TextBody { placeholder: Some(crate::layouts::Placeholder::Body), ..TextBody::default() };
        assert_eq!(body.fit_base_pt(Some(17.0)), Some(32.0));
        let mut measure = |a: Autofit| {
            let (lead, bullet) = (body.shrunk_pt(17.0, a.font_scale), body.shrunk_pt(13.0, a.font_scale));
            if lead == 14.0 && bullet == 11.0 && a.line_reduction > 0.05 {
                // Closer still, the lines leave more room.
                500.0 - 100.0 * (a.line_reduction - 0.1)
            } else if lead <= 13.0 {
                470.0 - 20.0 * (13.0 - lead)
            } else {
                600.0
            }
        };
        let got = fit_like_impress(508.0, 0.0, body.fit_base_pt(Some(17.0)), None, &mut measure);
        let drawn = (body.shrunk_pt(17.0, got.font_scale), body.shrunk_pt(13.0, got.font_scale), (got.line_reduction * 10.0).round());
        assert_eq!(drawn, (14.0, 11.0, 1.0), "{got:?}");
        let from_first_run = fit_like_impress(508.0, 0.0, Some(17.0), None, &mut measure);
        assert_eq!(body.shrunk_pt(17.0, from_first_run.font_scale), 13.0, "the first run's steps miss it: {from_first_run:?}");
    }

    /// `decks/autofit-stakeholders` (#3343) against LibreOffice 24.2: a
    /// text box of a 26 pt lead over twelve lines of 22 pt type, 6 pt
    /// between paragraphs, stored at 92.5% and 20%, at five heights. Its
    /// search steps from the 18 pt a text box states no size for, so 75%
    /// is tried as such, overflows, and nothing larger is tried.
    #[test]
    fn a_text_box_is_fitted_from_its_own_default_size() {
        let body = TextBody::default();
        let measured = [(373.0, 19, 16, 0), (384.0, 20, 16, 0), (400.0, 21, 17, 0), (416.0, 22, 18, 0), (432.0, 23, 19, 0)];
        for (box_h, lead, rest, reduction) in measured {
            let mut measure = |a: Autofit| {
                let (l, r) = (body.shrunk_pt(26.0, a.font_scale), body.shrunk_pt(22.0, a.font_scale));
                // The lead wraps from 20 pt up.
                let lead_lines = if l >= 20.0 { 2.0 } else { 1.0 };
                (1.2 * (lead_lines * l + 12.0 * r) + 8.0 * 12.0) * (1.0 - a.line_reduction)
            };
            let stored = Autofit { font_scale: 0.925, line_reduction: 0.2 };
            let got = fit_like_impress(box_h - 7.2, 1.417, body.fit_base_pt(Some(26.0)), Some(stored), &mut measure);
            let drawn = (body.shrunk_pt(26.0, got.font_scale) as u32, body.shrunk_pt(22.0, got.font_scale) as u32, (got.line_reduction * 10.0).round() as u32);
            assert_eq!(drawn, (lead, rest, reduction), "a {box_h} pt box: {got:?}");
        }
    }

    /// Five 20 pt paragraphs with 6 pt before and after each, in boxes of
    /// 100 to 200 pt, against LibreOffice 24.2: the space above the first
    /// and below the last is not counted.
    #[test]
    fn the_fit_counts_the_space_between_paragraphs_as_impress_does() {
        let sizes = [9, 10, 9, 10, 11, 11, 15, 13, 14, 15, 16, 16, 17, 18, 19, 20, 20, 20, 20, 20, 20];
        let body = TextBody::default();
        for (n, size) in sizes.into_iter().enumerate() {
            let box_h = 100.0 + 5.0 * n as f64;
            let got = fit_like_impress(box_h - 7.2, 1.417, body.fit_base_pt(Some(20.0)), None, &mut |a| (6.0 * body.shrunk_pt(20.0, a.font_scale) + 48.0) * (1.0 - a.line_reduction));
            let reduction = match n { 0 | 1 | 6 => 1, _ => 0 };
            assert_eq!((body.shrunk_pt(20.0, got.font_scale) as u32, (got.line_reduction * 10.0).round() as u32), (size, reduction), "a {box_h} pt box: {got:?}");
        }
    }

    #[test]
    fn fitting_text_keeps_full_size() {
        let got = shrink_font_to_fit(100.0, &mut |s| 60.0 * s);
        assert_eq!(got, 1.0, "never grows, never shrinks what fits");
    }

    #[test]
    fn overflowing_text_shrinks_to_just_fit() {
        // Content 140 units tall at full size in a 100-unit box.
        let got = shrink_font_to_fit(100.0, &mut |s| 140.0 * s);
        assert!((got - 100.0 / 140.0).abs() < 0.01, "fills the box: {got}");
        assert!(got <= 1.0);
    }

    #[test]
    fn hopeless_overflow_clamps_at_the_floor() {
        let got = shrink_font_to_fit(1.0, &mut |s| 1000.0 * s);
        assert_eq!(got, 0.01);
    }

    #[test]
    fn a_missing_paragraph_style_repeats_the_last() {
        let body = TextBody {
            paras: vec![ParaStyle { align: ParaAlign::Center, ..Default::default() }],
            ..Default::default()
        };
        assert_eq!(body.para(3).align, ParaAlign::Center);
        assert_eq!(TextBody::default().para(0), ParaStyle::default());
        assert!(TextBody::default().is_plain());
        assert!(!body.is_plain());
    }

    #[test]
    fn bullets_and_numbers_are_counted_per_level() {
        let num = |lvl| ParaStyle {
            level: lvl,
            bullet: Bullet::AutoNum { scheme: "arabicPeriod".into(), start: 1 },
            ..Default::default()
        };
        let dash = ParaStyle { level: 1, bullet: Bullet::Char("–".into()), ..Default::default() };
        let styles = [num(0), num(1), num(1), dash, num(0), num(1), ParaStyle::default()];
        let empty = [false; 7];
        let got = markers(&styles, &empty);
        assert_eq!(
            got,
            [Some("1."), Some("1."), Some("2."), Some("–"), Some("2."), Some("1."), None]
                .map(|s| s.map(String::from))
        );
    }

    #[test]
    fn an_empty_paragraph_has_no_marker() {
        let b = ParaStyle { bullet: Bullet::Char("•".into()), ..Default::default() };
        assert_eq!(markers(&[b.clone(), b], &[true, false]), [None, Some("•".to_string())]);
    }

    #[test]
    fn autonumber_schemes() {
        assert_eq!(autonum_label("arabicPeriod", 3), "3.");
        assert_eq!(autonum_label("arabicParenR", 3), "3)");
        assert_eq!(autonum_label("alphaLcParenBoth", 2), "(b)");
        assert_eq!(autonum_label("alphaUcPeriod", 28), "BB.");
        assert_eq!(autonum_label("romanUcPeriod", 14), "XIV.");
        assert_eq!(autonum_label("romanLcPeriod", 4), "iv.");
        assert_eq!(autonum_label("arabicPlain", 7), "7");
    }

    /// The first number comes from the file (`startAt`, `text:start-value`),
    /// a collaborator or a recovery snapshot: none of them may make a label
    /// long, or a count that overflows.
    #[test]
    fn the_largest_number_makes_a_short_label_and_counts_no_further() {
        for scheme in ["romanUcPeriod", "romanLcParenBoth", "alphaUcPeriod", "arabicPeriod"] {
            assert!(autonum_label(scheme, u32::MAX).len() <= 64, "{scheme}");
        }
        assert_eq!(autonum_label("romanUcPeriod", 1994), "MCMXCIV.");
        let top = ParaStyle { bullet: Bullet::AutoNum { scheme: "arabicPeriod".into(), start: u32::MAX }, ..Default::default() };
        let last = Some("4294967295.".to_string());
        assert_eq!(markers(&[top.clone(), top], &[false, false]), [last.clone(), last]);
    }

    /// A right margin (`marR`) narrows the lines from the right, marker
    /// or none: a right-aligned figure ends short of the box's edge, as
    /// the overpayment dashboard's chart table sets its "0%" (#1407).
    #[test]
    fn a_right_margin_narrows_the_lines() {
        let st = ParaStyle { margin_left: 10.0, margin_right: 5.0, ..Default::default() };
        assert_eq!(st.geometry(100.0, 2.0, false).text_width, 70.0);
        assert_eq!(st.geometry(100.0, 2.0, true).text_width, 70.0);
    }

    #[test]
    fn a_bullet_hangs_in_the_indent_and_the_text_starts_at_the_margin() {
        let st = ParaStyle { margin_left: 36.0, indent: -36.0, ..Default::default() };
        let g = st.geometry(500.0, 2.0, true);
        assert_eq!(g, ParaGeometry { text_x: 72.0, text_width: 428.0, first_indent: 0.0, marker_x: Some(0.0) });
    }

    #[test]
    fn without_a_marker_a_negative_indent_hangs_the_other_lines() {
        let st = ParaStyle { margin_left: 36.0, indent: -36.0, ..Default::default() };
        let g = st.geometry(500.0, 1.0, false);
        // First line at 0, the rest at 36.
        assert_eq!((g.text_x, g.first_indent, g.marker_x), (0.0, -36.0, None));
        let st = ParaStyle { margin_left: 10.0, indent: 20.0, ..Default::default() };
        let g = st.geometry(500.0, 1.0, false);
        assert_eq!((g.text_x, g.text_width, g.first_indent), (10.0, 490.0, 20.0));
    }

    #[test]
    fn a_marker_size_is_relative_to_the_text_or_absolute() {
        assert_eq!(MarkerSize::Relative(0.75).points(32.0), 24.0);
        assert_eq!(MarkerSize::Points(10.0).points(32.0), 10.0);
    }

    #[test]
    fn the_anchor_places_the_block() {
        assert_eq!(Anchor::Top.offset(100.0, 40.0), 0.0);
        assert_eq!(Anchor::Middle.offset(100.0, 40.0), 30.0);
        assert_eq!(Anchor::Bottom.offset(100.0, 40.0), 60.0);
        assert_eq!(Anchor::Middle.offset(100.0, 140.0), -20.0);
    }

    #[test]
    fn alignment_and_anchor_names_round_trip() {
        for a in [ParaAlign::Left, ParaAlign::Center, ParaAlign::Right, ParaAlign::Justify] {
            assert_eq!(ParaAlign::from_drawingml(a.to_drawingml()), Some(a));
            assert_eq!(ParaAlign::from_odf(a.to_odf()), Some(a));
        }
        for a in [Anchor::Top, Anchor::Middle, Anchor::Bottom] {
            assert_eq!(Anchor::from_drawingml(a.to_drawingml()), Some(a));
        }
        assert_eq!(Spacing::Lines(0.2).resolve(50.0), 10.0);
        assert_eq!(Spacing::Units(7.0).resolve(50.0), 7.0);
    }

    #[test]
    fn a_runs_spans_between_tabs_leave_the_tabs_out() {
        let spans = |text: &str| {
            let mut left = MAX_UNDERLINE_SPANS;
            underline_spans(text, &mut left)
        };
        assert_eq!(spans("UL\t"), [(0, 2)]);
        assert_eq!(spans("A\tB"), [(0, 1), (2, 3)]);
        assert_eq!(spans("\t\t"), []);
        assert_eq!(spans(""), []);
        assert_eq!(spans("a  b"), [(0, 4)], "spaces are underlined");
    }

    /// A paragraph is laid out in a bounded count of runs, whatever the
    /// file holds, with all its text (#2999).
    #[test]
    fn a_paragraph_is_laid_out_in_a_bounded_count_of_runs() {
        let within = vec![Run::plain("a"); MAX_STYLED_RUNS];
        assert_eq!(bounded_runs(within.clone()), within);
        let mut over = within;
        over.last_mut().unwrap().style = RunStyle { bold: true, field: true, link: Some("u".into()), ..Default::default() };
        over.extend([Run::plain("b"), Run::plain("c")]);
        let out = bounded_runs(over);
        assert_eq!(out.len(), MAX_STYLED_RUNS);
        let last = &out[MAX_STYLED_RUNS - 1];
        assert_eq!(last.text, "abc");
        assert_eq!(last.style, RunStyle { bold: true, ..Default::default() });
    }

    /// A paragraph of more breaks than a slide holds lines is laid out in
    /// one run: each of its lines costs each of the layout's attributes.
    #[test]
    fn a_paragraph_of_more_lines_than_a_slide_holds_is_laid_out_in_one_run() {
        let br = crate::engine::LINE_BREAK;
        let lines = |n: usize| vec![Run::plain("a"), Run::plain(String::from(br).repeat(n))];
        assert_eq!(bounded_runs(lines(MAX_SPACED_LINES)).len(), 2);
        let out = bounded_runs(lines(MAX_SPACED_LINES + 1));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].text.chars().count(), MAX_SPACED_LINES + 2);
    }

    /// One layout's underlines are cut into a bounded count of pieces,
    /// whatever the file holds: a run with more tabs than that is
    /// underlined whole, and the runs before it count against the runs
    /// after. Pango's layout slows with the square of the pieces, so a
    /// 5 KB .pptx of one underlined run and 32,000 tabs took 8.8 s for each
    /// layout of its box (#2999).
    #[test]
    fn a_layouts_underlines_are_cut_into_a_bounded_count_of_pieces() {
        let many = "a\t".repeat(1_000_000);
        let mut left = MAX_UNDERLINE_SPANS;
        assert_eq!(underline_spans(&many, &mut left), [(0, many.len())]);
        assert_eq!(left, MAX_UNDERLINE_SPANS, "a run underlined whole takes nothing off the count");

        // The count is shared by the runs of one layout: each run here is
        // small, and together they get no more pieces than one run would.
        let mut pieces = 0;
        for _ in 0..1_000 {
            pieces += underline_spans("a\tb\tc\td\te\tf\tg\th", &mut left).len();
        }
        assert_eq!(pieces, MAX_UNDERLINE_SPANS + (1_000 - MAX_UNDERLINE_SPANS / 8), "eight to a run, then one");
        assert_eq!(left, 0);
        assert_eq!(underline_spans("a\tb", &mut left), [(0, 3)], "nothing is left: the run is underlined whole");

        // A run that fits exactly is cut; one piece more is not.
        let fits = "a\t".repeat(MAX_UNDERLINE_SPANS);
        let mut left = MAX_UNDERLINE_SPANS;
        assert_eq!(underline_spans(&fits, &mut left).len(), MAX_UNDERLINE_SPANS);
        assert_eq!(left, 0);
        let mut left = MAX_UNDERLINE_SPANS;
        assert_eq!(underline_spans(&format!("{fits}a"), &mut left), [(0, fits.len() + 1)]);
    }
}
