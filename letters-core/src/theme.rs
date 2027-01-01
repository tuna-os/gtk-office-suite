// theme.rs — document themes: one choice that sets a document's fonts,
// heading colours, title and spacing together.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// The colours and fonts are the suite's (`suite_common_core::themes`), so a
// report can match its slides and its spreadsheet. A theme has three parts:
//
// - the body font and the six heading looks, which are the document's own
//   (`Document::base_font`, `heading_styles`) and which every format keeps;
// - the Title's and Subtitle's looks, which follow from the first part:
//   a document whose fonts and headings are a theme's *is* in that theme
//   (`of`), so it needs no field of its own and survives a save as .docx
//   or .odt and a pass through another application;
// - paragraph spacing, rules and bands (`Dress`), which are ordinary
//   paragraph properties, set by the paragraph's `Role`.
//
// A theme fills in what a paragraph does not set itself: spacing the author
// chose stays, and taking a theme off removes only what it put there.

use crate::edit::{self, MarkKey, Op};
use crate::model::{BaseFont, BorderStyle, Document, ListKind, ParaBorder, ParaBorders, ParaStyle, RunStyle};
use suite_common_core::themes::{SuiteTheme, THEMES};

/// Body text, in half-points: 11pt.
const BODY_HP: u16 = 22;
/// Headings 1 to 6, in half-points.
const HEADING_HP: [u16; 6] = [40, 30, 26, 24, 22, 22];

/// The themes a document can take, in the order the chooser lists them.
pub fn themes() -> &'static [SuiteTheme] {
    &THEMES
}

fn base_font(t: &SuiteTheme) -> BaseFont {
    BaseFont { family: Some(t.font.into()), size_hp: Some(BODY_HP) }
}

fn heading_styles(t: &SuiteTheme) -> Vec<RunStyle> {
    HEADING_HP
        .iter()
        .enumerate()
        .map(|(i, &hp)| RunStyle {
            bold: true,
            italic: i == 5,
            font_size_hp: Some(hp),
            color: Some(match i {
                0 | 1 => t.strong,
                5 => t.muted,
                _ => t.ink,
            }
            .into()),
            ..Default::default()
        })
        .collect()
}

/// Whether two colours are one, in whichever case a file spells them.
fn same_color(a: &Option<String>, b: &Option<String>) -> bool {
    a.as_deref().unwrap_or("").eq_ignore_ascii_case(b.as_deref().unwrap_or(""))
}

/// The theme `doc` is in: the one whose body font and heading looks it has.
pub fn of(doc: &Document) -> Option<&'static SuiteTheme> {
    let family = doc.base_font.family.as_deref()?;
    THEMES.iter().find(|t| {
        t.font == family
            && doc.base_font.size_hp == Some(BODY_HP)
            && doc.heading_styles.len() == HEADING_HP.len()
            && doc.heading_styles.iter().zip(heading_styles(t)).all(|(has, wants)| {
                // A reader may name the body's family on a heading too.
                has.font_family.as_deref().is_none_or(|f| f == t.font)
                    && (has.bold, has.italic, has.font_size_hp) == (wants.bold, wants.italic, wants.font_size_hp)
                    && same_color(&has.color, &wants.color)
            })
    })
}

/// How a theme sets its title off from the text below it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Heading {
    /// A thick bar at its left, as its slides mark their titles.
    Bar,
    /// White text on a band of the theme's deep colour.
    Band,
    /// Coloured text on a pale band.
    Tint,
    /// A rule under it.
    Rule,
}

fn title_shape(t: &SuiteTheme) -> Heading {
    match t.name {
        "Midnight" | "Orchid" => Heading::Band,
        "Evergreen" | "Blossom" => Heading::Tint,
        "Lagoon" | "Sandstone" => Heading::Rule,
        _ => Heading::Bar,
    }
}

/// The looks of a theme's Title and Subtitle.
pub fn title_styles(t: &SuiteTheme) -> [RunStyle; 2] {
    let (title, subtitle) = match title_shape(t) {
        Heading::Band => ("FFFFFF", "FFFFFF"),
        _ => (t.strong, t.muted),
    };
    [
        RunStyle { bold: true, font_size_hp: Some(56), color: Some(title.into()), ..Default::default() },
        RunStyle { font_size_hp: Some(28), color: Some(subtitle.into()), ..Default::default() },
    ]
}

/// What a paragraph is, as far as a theme cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Title,
    Subtitle,
    Heading(u8),
    Quote,
    Body,
    Item,
    /// A table's cell, code, a table of contents entry: left as it is.
    Other,
}

fn role(s: &ParaStyle) -> Role {
    use crate::layout::Look;
    if s.table_cell.is_some() || s.toc.is_some() || s.html_block {
        return Role::Other;
    }
    if let Some(level) = s.heading {
        return Role::Heading(level.clamp(1, 6));
    }
    if s.code_block.is_some() {
        return Role::Other;
    }
    match crate::layout::paragraph_look(s) {
        Look::Title => Role::Title,
        Look::Subtitle => Role::Subtitle,
        Look::Quote => Role::Quote,
        Look::Body if s.list == ListKind::None => Role::Body,
        Look::Body => Role::Item,
    }
}

/// The paragraph properties a theme gives a role; the defaults are none.
#[derive(Clone, Debug, PartialEq)]
struct Dress {
    before: f64,
    after: f64,
    line: f32,
    shading: Option<String>,
    borders: ParaBorders,
}

impl Default for Dress {
    fn default() -> Self {
        Dress { before: 0.0, after: 0.0, line: 1.0, shading: None, borders: ParaBorders::default() }
    }
}

fn edge(color: &str, width_pt: f64, space_pt: f64) -> Option<ParaBorder> {
    Some(ParaBorder { style: BorderStyle::Single, color: color.into(), width_pt, space_pt })
}

fn dress(t: &SuiteTheme, role: Role) -> Dress {
    // A band is shaded inside a border of its own colour, which stands it
    // off the text on every side. The Title's and the Subtitle's are the
    // same, so the two join into one box, here and in Word and Writer.
    let band = |color: &str| ParaBorders { top: edge(color, 6.0, 4.0), bottom: edge(color, 6.0, 4.0), left: edge(color, 6.0, 6.0), right: edge(color, 6.0, 6.0) };
    match role {
        Role::Title | Role::Subtitle => {
            let (shading, borders) = match title_shape(t) {
                Heading::Band => (Some(t.strong.to_string()), band(t.strong)),
                Heading::Tint => (Some(t.tint.to_string()), band(t.tint)),
                Heading::Bar => (None, ParaBorders { left: edge(t.accent, 4.5, 10.0), ..Default::default() }),
                Heading::Rule => (None, ParaBorders { bottom: edge(t.accent, 1.5, 6.0), ..Default::default() }),
            };
            Dress { after: if role == Role::Title { 6.0 } else { 18.0 }, shading, borders, ..Default::default() }
        }
        Role::Heading(level) => {
            let (before, after) = match level {
                1 => (20.0, 8.0),
                2 => (16.0, 6.0),
                _ => (12.0, 4.0),
            };
            Dress { before, after, ..Default::default() }
        }
        Role::Quote => Dress { before: 4.0, after: 10.0, line: 1.15, borders: ParaBorders { left: edge(t.accent, 3.0, 10.0), ..Default::default() }, ..Default::default() },
        Role::Body => Dress { after: 8.0, line: 1.15, ..Default::default() },
        Role::Item => Dress { after: 4.0, line: 1.15, ..Default::default() },
        Role::Other => Dress::default(),
    }
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.03
}

/// Whether two sets of borders are the same rules, whatever their gaps:
/// the .odt reader does not keep a paragraph border's gap.
fn same_borders(a: &ParaBorders, b: &ParaBorders) -> bool {
    let same = |a: &Option<ParaBorder>, b: &Option<ParaBorder>| match (a, b) {
        (Some(a), Some(b)) => a.style == b.style && a.color.eq_ignore_ascii_case(&b.color) && near(a.width_pt, b.width_pt),
        (None, None) => true,
        _ => false,
    };
    same(&a.top, &b.top) && same(&a.left, &b.left) && same(&a.bottom, &b.bottom) && same(&a.right, &b.right)
}

/// `style` with what `old` put on it taken off and `new` put where it
/// then says nothing. A length read back from a file may be a hair off.
fn redressed(style: &ParaStyle, old: &Dress, new: &Dress) -> ParaStyle {
    let none = Dress::default();
    let mut s = style.clone();
    // The space around a paragraph is one choice: an author's 12pt after
    // keeps its nothing before.
    let spaced = |s: &ParaStyle, d: &Dress| near(s.space_before_pt, d.before) && near(s.space_after_pt, d.after);
    if spaced(&s, old) || spaced(&s, &none) {
        (s.space_before_pt, s.space_after_pt) = (new.before, new.after);
    }
    let lined = |s: &ParaStyle, d: &Dress| s.line_height.is_none() && (s.line_spacing - d.line).abs() < 0.005;
    if lined(&s, old) || lined(&s, &none) {
        s.line_spacing = new.line;
    }
    let shaded = |s: &ParaStyle, d: &Dress| same_color(&s.shading, &d.shading) && same_borders(&s.borders, &d.borders);
    if shaded(&s, old) || shaded(&s, &none) {
        s.shading.clone_from(&new.shading);
        s.borders.clone_from(&new.borders);
    }
    s
}

fn is_title(r: Role) -> bool {
    matches!(r, Role::Title | Role::Subtitle)
}

/// The ops that put `doc` in `theme`, or with `None` take it back to
/// `plain`, the body font a new document gets, with the application's own
/// headings. One undo step; empty when there is nothing to change.
pub fn apply(doc: &Document, theme: Option<&SuiteTheme>, plain: &BaseFont) -> Vec<Op> {
    let old = of(doc);
    let (base_font, heading_styles) = match theme {
        Some(t) => (base_font(t), heading_styles(t)),
        None => (plain.clone(), Vec::new()),
    };
    let mut ops = Vec::new();
    let already = theme.is_some() && old == theme;
    if !already && (&base_font, &heading_styles) != (&doc.base_font, &doc.heading_styles) {
        ops.push(Op::SetLook { base_font, heading_styles });
    }
    let mut at = 0;
    for p in &doc.paragraphs {
        let r = role(&p.style);
        let len = edit::seq_len(&p.runs);
        let wear = |t: Option<&SuiteTheme>| t.map_or_else(Dress::default, |t| dress(t, r));
        let mut style = redressed(&p.style, &wear(old), &wear(theme));
        if is_title(r) && theme.is_some() {
            // The theme's look, not the one its file gave its text.
            style.own_look = false;
            type States = fn(&RunStyle) -> bool;
            let own: [(MarkKey, States); 3] = [
                (MarkKey::Color, |s| s.color.is_some()),
                (MarkKey::FontSize, |s| s.font_size_hp.is_some()),
                (MarkKey::FontFamily, |s| s.font_family.is_some()),
            ];
            for (key, set) in own {
                if len > 0 && p.runs.iter().any(|run| set(&run.style)) {
                    ops.push(Op::Mark { start: at, end: at + len, key, value: RunStyle::default() });
                }
            }
        }
        if style != p.style {
            ops.push(Op::SetParaStyle { at, style });
        }
        at += len + 1;
    }
    ops
}

/// `ops` made by the user on `doc`, with every paragraph they restyle or
/// add dressed for what it becomes: a paragraph made a heading gets the
/// theme's space above it, and the body text typed after it does not.
/// `None` when that changes nothing, as in any document not in a theme.
pub fn follow(doc: &Document, ops: &[Op]) -> Option<Vec<Op>> {
    let restyles = |op: &Op| match op {
        Op::SetParaStyle { .. } => true,
        Op::Insert { content, .. } => content.len() > 1,
        _ => false,
    };
    if !ops.iter().any(restyles) {
        return None;
    }
    let t = of(doc)?;
    let mut scratch = doc.clone();
    let mut out = Vec::with_capacity(ops.len());
    for op in ops {
        let from = |at: usize| edit::locate(&scratch, at).map(|(p, _)| role(&scratch.paragraphs[p].style));
        let turned = |style: &ParaStyle, from: Role| {
            let to = role(style);
            if to == from { style.clone() } else { redressed(style, &dress(t, from), &dress(t, to)) }
        };
        let op = match op {
            Op::SetParaStyle { at, style } => Op::SetParaStyle { at: *at, style: from(*at).map_or_else(|| style.clone(), |f| turned(style, f)) },
            Op::Insert { at, content } if content.len() > 1 => {
                let mut content = content.clone();
                if let Some(f) = from(*at) {
                    for p in content.iter_mut().skip(1) {
                        p.style = turned(&p.style, f);
                    }
                }
                Op::Insert { at: *at, content }
            }
            other => other.clone(),
        };
        edit::apply(&mut scratch, &op).ok()?;
        out.push(op);
    }
    (out != ops).then_some(out)
}

/// After reading a file: a Title in one of the themes, whose look the file
/// states as its style, is ours again rather than the file's own, so its
/// text follows the theme, and the theme's rules stand off the text again.
pub(crate) fn recognise(doc: &mut Document) {
    let Some(t) = of(doc) else { return };
    let looks = title_styles(t);
    for p in &mut doc.paragraphs {
        let r = role(&p.style);
        let worn = dress(t, r);
        if !worn.borders.is_empty() && same_borders(&p.style.borders, &worn.borders) {
            p.style.borders = worn.borders;
        }
        let look = match r {
            Role::Title => &looks[0],
            Role::Subtitle => &looks[1],
            _ => continue,
        };
        p.style.own_look = false;
        for r in &mut p.runs {
            let s = &mut r.style;
            s.bold &= !look.bold;
            if same_color(&s.color, &look.color) {
                s.color = None;
            }
            if s.font_size_hp == look.font_size_hp {
                s.font_size_hp = None;
            }
            if s.font_family.as_deref() == Some(t.font) {
                s.font_family = None;
            }
        }
        crate::model::merge_adjacent_runs(&mut p.runs, |a, b| !crate::layout::is_object(a) && !crate::layout::is_object(b) && a.style == b.style);
    }
}

#[cfg(test)]
mod tests;
