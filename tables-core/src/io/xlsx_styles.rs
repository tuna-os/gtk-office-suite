// xlsx_styles.rs — the cell styles an xlsx workbook declares in styles.xml.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// A cell names a style by index (`<c s="3">`). Style 3 is the fourth `<xf>` in
// `<cellXfs>`, which points at a number format, a font and a fill by id, and may
// carry its own `<alignment>`. This resolves each `<xf>` into the model's
// NumberFormat and CellStyle.

use super::numfmt::{builtin_code, kind_for_code};
use crate::sheet::{BorderStyle, CellBorder, CellProtection};
use crate::style::{CellStyle, HAlign, Rgb, VAlign};
use suite_common_core::format::NumberFormat;

/// One resolved `<xf>`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct XfStyle {
    pub format: NumberFormat,
    pub style: CellStyle,
    pub border: CellBorder,
    pub protection: CellProtection,
}

#[derive(Clone, Debug, Default)]
struct Font {
    family: Option<String>,
    size: Option<f64>,
    bold: bool,
    italic: bool,
    underline: bool,
    strikethrough: bool,
    color: Option<Rgb>,
}

fn xml_attr<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    let needle = format!(" {attr}=\"");
    let start = tag.find(&needle)? + needle.len();
    tag[start..].split('"').next()
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

/// The contents of `<name ...>...</name>` (or the empty-element tag) blocks
/// inside `xml`, in order: `(attributes, body)`.
fn elements<'a>(xml: &'a str, name: &str) -> Vec<(&'a str, &'a str)> {
    let open = format!("<{name}");
    let close = format!("</{name}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find(&open) {
        let after = &rest[i + open.len()..];
        // `<font` must not match `<fonts`.
        if !after.starts_with([' ', '>', '/']) {
            rest = after;
            continue;
        }
        let tag_end = after.find('>').unwrap_or(after.len());
        let attrs = &after[..tag_end];
        if attrs.ends_with('/') {
            out.push((attrs, ""));
            rest = &after[tag_end.min(after.len())..];
            continue;
        }
        let body_start = (tag_end + 1).min(after.len());
        let body_end = after[body_start..].find(&close).map_or(after.len(), |j| body_start + j);
        out.push((attrs, &after[body_start..body_end]));
        rest = &after[body_end..];
    }
    out
}

/// The body of the first `<name>...</name>` block.
fn block<'a>(xml: &'a str, name: &str) -> &'a str {
    elements(xml, name).first().map_or("", |e| e.1)
}

/// A boolean font property such as `<b/>` or `<b val="0"/>`.
fn flag(font: &str, name: &str) -> bool {
    elements(font, name)
        .first()
        .is_some_and(|(attrs, _)| !matches!(xml_attr(&format!(" {attrs}"), "val"), Some("0") | Some("false")))
}

/// Colours of the default Office theme, by theme index (`<color theme="n">`):
/// lt1, dk1, lt2, dk2, the six accents, hyperlink and followed hyperlink.
const THEME: [Rgb; 12] = [
    Rgb(0xFF, 0xFF, 0xFF),
    Rgb(0x00, 0x00, 0x00),
    Rgb(0xE7, 0xE6, 0xE6),
    Rgb(0x44, 0x54, 0x6A),
    Rgb(0x44, 0x72, 0xC4),
    Rgb(0xED, 0x7D, 0x31),
    Rgb(0xA5, 0xA5, 0xA5),
    Rgb(0xFF, 0xC0, 0x00),
    Rgb(0x5B, 0x9B, 0xD5),
    Rgb(0x70, 0xAD, 0x47),
    Rgb(0x05, 0x63, 0xC1),
    Rgb(0x95, 0x4F, 0x72),
];

thread_local! {
    /// The palette of the workbook whose styles are being read
    /// (`parse_cell_styles_with_theme`): its own theme's, else Office's.
    static PALETTE: std::cell::Cell<[Rgb; 12]> = const { std::cell::Cell::new(THEME) };
}

/// A workbook's theme colours (`xl/theme/theme1.xml`'s `a:clrScheme`) by
/// theme index: lt1, dk1, lt2, dk2, then accent1–6, hlink and folHlink.
/// The scheme lists them dk1, lt1, dk2, lt2, …; a cell's `theme="0"` is lt1. Office's where the
/// scheme is missing or a colour can't be read.
pub fn theme_palette(theme_xml: &str) -> [Rgb; 12] {
    let mut out = THEME;
    let Some(scheme) = theme_xml.split("<a:clrScheme").nth(1).and_then(|s| s.split("</a:clrScheme>").next()) else {
        return out;
    };
    let read = |name: &str| -> Option<Rgb> {
        let body = scheme.split(&format!("<a:{name}>")).nth(1)?.split(&format!("</a:{name}>")).next()?;
        let attrs = |tag: &str| body.split(tag).nth(1).map(|t| format!(" {}", t.split('>').next().unwrap_or("")));
        if let Some(a) = attrs("<a:srgbClr") {
            return Rgb::from_hex(xml_attr(&a, "val")?);
        }
        // A system colour carries the value it last had.
        Rgb::from_hex(xml_attr(&attrs("<a:sysClr")?, "lastClr")?)
    };
    let names = ["lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink"];
    for (slot, name) in out.iter_mut().zip(names) {
        if let Some(c) = read(name) {
            *slot = c;
        }
    }
    out
}

/// `c` with a SpreadsheetML tint: toward white by `tint` when positive,
/// toward black when negative, on the colour's HSL lightness.
fn tinted(c: Rgb, tint: f64) -> Rgb {
    if tint == 0.0 || !tint.is_finite() {
        return c;
    }
    let (r, g, b) = (c.0 as f64 / 255.0, c.1 as f64 / 255.0, c.2 as f64 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) / 2.0;
    let d = max - min;
    let (h, s) = if d == 0.0 {
        (0.0, 0.0)
    } else {
        let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
        let h = if max == r { (g - b) / d + if g < b { 6.0 } else { 0.0 } } else if max == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
        (h / 6.0, s)
    };
    let l = if tint < 0.0 { l * (1.0 + tint) } else { l * (1.0 - tint) + tint };
    let hue = |p: f64, q: f64, mut t: f64| {
        if t < 0.0 { t += 1.0 }
        if t > 1.0 { t -= 1.0 }
        if t < 1.0 / 6.0 { p + (q - p) * 6.0 * t } else if t < 0.5 { q } else if t < 2.0 / 3.0 { p + (q - p) * (2.0 / 3.0 - t) * 6.0 } else { p }
    };
    let (r, g, b) = if s == 0.0 {
        (l, l, l)
    } else {
        let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
        let p = 2.0 * l - q;
        (hue(p, q, h + 1.0 / 3.0), hue(p, q, h), hue(p, q, h - 1.0 / 3.0))
    };
    let byte = |v: f64| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    Rgb(byte(r), byte(g), byte(b))
}

/// Excel's legacy indexed palette (`<color indexed="n"/>`, 0–63) as
/// Calc reads it. 64 and 65 are the system's text and window colours, which
/// is what no colour at all means here.
const INDEXED: [u32; 64] = [
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, //
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, //
    0x800000, 0x008000, 0x000080, 0x808000, 0x800080, 0x008080, 0xC0C0C0, 0x808080, //
    0x9999FF, 0x993366, 0xFFFFCC, 0xCCFFFF, 0x660066, 0xFF8080, 0x0066CC, 0xCCCCFF, //
    0x000080, 0xFF00FF, 0xFFFF00, 0x00FFFF, 0x800080, 0x800000, 0x008080, 0x0000FF, //
    0x00CCFF, 0xCCFFFF, 0xCCFFCC, 0xFFFF99, 0x99CCFF, 0xFF99CC, 0xCC99FF, 0xFFCC99, //
    0x3366FF, 0x33CCCC, 0x99CC00, 0xFFCC00, 0xFF9900, 0xFF6600, 0x666699, 0x969696, //
    0x003366, 0x339966, 0x003300, 0x333300, 0x993300, 0x993366, 0x333399, 0x333333,
];

thread_local! {
    /// The indexed palette of the workbook whose styles are being read: its
    /// own `<colors><indexedColors>` where it has them, else Excel's.
    static INDEXED_PALETTE: std::cell::RefCell<Vec<Rgb>> = std::cell::RefCell::new(default_indexed());
}

fn default_indexed() -> Vec<Rgb> {
    INDEXED.iter().map(|v| Rgb((v >> 16) as u8, (v >> 8) as u8, *v as u8)).collect()
}

/// A workbook's own indexed palette (`styles.xml` `<colors><indexedColors>`),
/// else Excel's default one.
fn indexed_palette(styles_xml: &str) -> Vec<Rgb> {
    let own: Vec<Rgb> = elements(block(block(styles_xml, "colors"), "indexedColors"), "rgbColor")
        .into_iter()
        .filter_map(|(a, _)| Rgb::from_hex(xml_attr(&format!(" {a}"), "rgb")?))
        .collect();
    if own.is_empty() {
        default_indexed()
    } else {
        own
    }
}

fn color(attrs: &str) -> Option<Rgb> {
    let attrs = format!(" {attrs}");
    let base = if let Some(rgb) = xml_attr(&attrs, "rgb") {
        Rgb::from_hex(rgb)?
    } else if let Some(index) = xml_attr(&attrs, "indexed") {
        let index: usize = index.parse().ok()?;
        INDEXED_PALETTE.with(|p| p.borrow().get(index).copied())?
    } else {
        let theme: usize = xml_attr(&attrs, "theme")?.parse().ok()?;
        PALETTE.with(|p| p.get()).get(theme).copied()?
    };
    let tint = xml_attr(&attrs, "tint").and_then(|t| t.parse::<f64>().ok()).unwrap_or(0.0);
    Some(tinted(base, tint))
}

fn parse_font(body: &str) -> Font {
    let val = |name: &str| elements(body, name).first().and_then(|(a, _)| xml_attr(&format!(" {a}"), "val").map(str::to_string));
    Font {
        family: val("name").map(|v| unescape(&v)),
        size: val("sz").and_then(|v| v.parse().ok()).filter(|s: &f64| s.is_finite() && *s > 0.0 && *s < 1000.0),
        bold: flag(body, "b"),
        italic: flag(body, "i"),
        underline: elements(body, "u")
            .first()
            .is_some_and(|(a, _)| xml_attr(&format!(" {a}"), "val") != Some("none")),
        strikethrough: flag(body, "strike"),
        color: elements(body, "color").first().and_then(|(a, _)| color(a)),
    }
}

/// Each shared string's runs, in order, for the ones that are rich text
/// (`<si>` of `<r>` runs); plain strings are `None`.
pub fn rich_shared_strings(sst_xml: &str) -> Vec<Option<Vec<crate::sheet::TextRun>>> {
    use crate::sheet::{RunFont, TextRun};
    elements(sst_xml, "si")
        .into_iter()
        .map(|(_, body)| {
            let runs = elements(body, "r");
            if runs.is_empty() {
                return None;
            }
            let runs: Vec<TextRun> = runs
                .into_iter()
                .map(|(_, run)| {
                    // Line ends as an XML reader hands them over (the
                    // cell's value has "\n" where the file has CR LF).
                    let text = elements(run, "t").iter().map(|(_, t)| unescape(t).replace("\r\n", "\n").replace('\r', "\n")).collect();
                    let font = elements(run, "rPr").first().map(|(_, props)| {
                        let f = parse_font(props);
                        // A run names its font `rFont`, a style `name`.
                        let family = f.family.or_else(|| {
                            elements(props, "rFont").first().and_then(|(a, _)| xml_attr(&format!(" {a}"), "val").map(unescape))
                        });
                        RunFont { family, size: f.size, bold: f.bold, italic: f.italic, underline: f.underline, strikethrough: f.strikethrough, color: f.color }
                    });
                    TextRun { text, font }
                })
                .collect();
            // Runs that all use the cell's font are just its text.
            runs.iter().any(|r| r.font.is_some()).then_some(runs)
        })
        .collect()
}

/// Every shared-string cell of a worksheet, 0-based `(row, col, index)`.
pub fn shared_string_cells(sheet_xml: &str) -> Vec<(usize, usize, usize)> {
    let Some(data) = sheet_xml.split("<sheetData").nth(1) else { return Vec::new() };
    let data = data.split("</sheetData>").next().unwrap_or("");
    data.split("<c ")
        .skip(1)
        .filter_map(|chunk| {
            let tag_end = chunk.find('>')?;
            let tag = format!(" {}", &chunk[..tag_end]);
            if xml_attr(&tag, "t") != Some("s") || tag.ends_with('/') {
                return None;
            }
            let (r, c) = crate::sheet::parse_cell_ref(xml_attr(&tag, "r")?)?;
            let body = chunk[tag_end..].split("</c>").next()?;
            let v = body.split("<v>").nth(1)?.split("</v>").next()?;
            Some((r, c, v.trim().parse().ok()?))
        })
        .collect()
}

/// A solid pattern fill's colour; other patterns and "none" are no fill.
fn parse_fill(body: &str) -> Option<Rgb> {
    let (attrs, inner) = *elements(body, "patternFill").first()?;
    if xml_attr(&format!(" {attrs}"), "patternType") != Some("solid") {
        return None;
    }
    elements(inner, "fgColor").first().and_then(|(a, _)| color(a))
}

/// An xlsx border edge style (`<left style="thin">`) in the model's terms.
/// Hairlines draw as thin lines; the dash-dot family draws dashed.
fn edge_style(style: Option<&str>) -> BorderStyle {
    match style {
        None | Some("none") => BorderStyle::None,
        Some("medium") => BorderStyle::Medium,
        Some("thick") => BorderStyle::Thick,
        Some("double") => BorderStyle::Double,
        Some("dotted") => BorderStyle::Dotted,
        Some("dashed" | "mediumDashed" | "dashDot" | "mediumDashDot" | "dashDotDot" | "mediumDashDotDot" | "slantDashDot") => {
            BorderStyle::Dashed
        }
        // thin, hair, and anything newer we don't know: a thin line.
        Some(_) => BorderStyle::Solid,
    }
}

/// One `<border>`: its four edges, and the colour of the first edge that
/// names one (the model has one colour per cell border). `start`/`end` are
/// the ISO 29500 names for left/right.
fn parse_border(body: &str) -> CellBorder {
    let mut edge_color = None;
    let mut edge = |names: &[&str]| {
        let Some((attrs, inner)) = names.iter().find_map(|n| elements(body, n).into_iter().next()) else {
            return BorderStyle::None;
        };
        let style = edge_style(xml_attr(&format!(" {attrs}"), "style"));
        if style != BorderStyle::None && edge_color.is_none() {
            edge_color = elements(inner, "color").first().and_then(|(a, _)| color(a));
        }
        style
    };
    let (left, right, top, bottom) = (edge(&["left", "start"]), edge(&["right", "end"]), edge(&["top"]), edge(&["bottom"]));
    let (r, g, b) = edge_color.unwrap_or(Rgb(0, 0, 0)).to_f64();
    CellBorder { top, bottom, left, right, color: (r, g, b) }
}

/// The workbook's default font, font 0, as `(family, points)`.
pub fn default_font(styles_xml: &str) -> Option<(String, f64)> {
    let font = elements(block(styles_xml, "fonts"), "font").into_iter().next().map(|(_, b)| parse_font(b))?;
    Some((font.family?, font.size?))
}

/// Protection is a complete XF component: omitted attributes on a present
/// `<protection>` use OOXML's locked=true, hidden=false defaults.
fn parse_protection(body: &str) -> Option<CellProtection> {
    let (attrs, _) = *elements(body, "protection").first()?;
    Some(CellProtection {
        locked: !matches!(xml_attr(attrs, "locked"), Some("0" | "false")),
        hidden_formula: matches!(xml_attr(attrs, "hidden"), Some("1" | "true")),
    })
}

/// Every cell style (`cellXfs` order) in styles.xml.
/// `parse_cell_styles`, with theme colours from the workbook's own theme
/// (`theme_palette`). A fill Excel names as "accent 1, lighter 60%" drew in
/// Office's blue-and-orange theme whatever the workbook's theme was, and
/// untinted: a teal header drew orange (render-real
/// `july-2026-fiscal-risks-and-sustainability-charts`).
pub fn parse_cell_styles_with_theme(styles_xml: &str, theme_xml: &str) -> Vec<XfStyle> {
    PALETTE.with(|p| p.set(theme_palette(theme_xml)));
    let out = parse_cell_styles(styles_xml);
    PALETTE.with(|p| p.set(THEME));
    out
}

pub fn parse_cell_styles(styles_xml: &str) -> Vec<XfStyle> {
    INDEXED_PALETTE.with(|p| *p.borrow_mut() = indexed_palette(styles_xml));
    let out = parse_cell_styles_in_palette(styles_xml);
    INDEXED_PALETTE.with(|p| *p.borrow_mut() = default_indexed());
    out
}

fn parse_cell_styles_in_palette(styles_xml: &str) -> Vec<XfStyle> {
    let custom: std::collections::HashMap<u32, String> = elements(block(styles_xml, "numFmts"), "numFmt")
        .into_iter()
        .filter_map(|(attrs, _)| {
            let attrs = format!(" {attrs}");
            Some((xml_attr(&attrs, "numFmtId")?.parse().ok()?, unescape(xml_attr(&attrs, "formatCode")?)))
        })
        .collect();
    let fonts: Vec<Font> = elements(block(styles_xml, "fonts"), "font").into_iter().map(|(_, b)| parse_font(b)).collect();
    let fills: Vec<Option<Rgb>> = elements(block(styles_xml, "fills"), "fill").into_iter().map(|(_, b)| parse_fill(b)).collect();
    let borders: Vec<CellBorder> =
        elements(block(styles_xml, "borders"), "border").into_iter().map(|(_, b)| parse_border(b)).collect();
    let style_protections: Vec<CellProtection> = elements(block(styles_xml, "cellStyleXfs"), "xf")
        .into_iter()
        .map(|(attrs, body)| {
            if matches!(xml_attr(attrs, "applyProtection"), Some("0" | "false")) {
                CellProtection::default()
            } else {
                parse_protection(body).unwrap_or_default()
            }
        })
        .collect();
    // Font 0 is the workbook's default font: a cell on it has no font of its own.
    let default_font = fonts.first().cloned().unwrap_or_default();

    elements(block(styles_xml, "cellXfs"), "xf")
        .into_iter()
        .map(|(attrs, body)| {
            let attrs = format!(" {attrs}");
            let id = |k: &str| xml_attr(&attrs, k).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            let code = custom
                .get(&(id("numFmtId") as u32))
                .map(String::as_str)
                .or_else(|| builtin_code(id("numFmtId") as u32))
                .unwrap_or("General");
            let mut font = fonts.get(id("fontId")).cloned().unwrap_or_default();
            // Calc draws a cell font with no `<name>` in Cambria. Font 0 is
            // the default, and a cell on it has no font of its own.
            if font.family.is_none() && (1..fonts.len()).contains(&id("fontId")) {
                font.family = Some("Cambria".into());
            }
            let differs = |a: &Option<String>, b: &Option<String>| if a != b { a.clone() } else { None };
            let mut style = CellStyle {
                font_family: differs(&font.family, &default_font.family),
                font_size: if font.size != default_font.size { font.size } else { None },
                bold: font.bold,
                italic: font.italic,
                underline: font.underline,
                strikethrough: font.strikethrough,
                color: font.color.filter(|c| *c != Rgb(0, 0, 0)),
                fill: fills.get(id("fillId")).copied().flatten(),
                ..CellStyle::default()
            };
            if let Some((a, _)) = elements(body, "alignment").first() {
                let a = format!(" {a}");
                style.h_align = match xml_attr(&a, "horizontal") {
                    Some("left") => HAlign::Left,
                    Some("center") | Some("centerContinuous") => HAlign::Center,
                    Some("right") => HAlign::Right,
                    _ => HAlign::General,
                };
                style.v_align = match xml_attr(&a, "vertical") {
                    Some("top") => VAlign::Top,
                    Some("center") => VAlign::Center,
                    _ => VAlign::Bottom,
                };
                style.wrap = matches!(xml_attr(&a, "wrapText"), Some("1") | Some("true"));
                style.indent = xml_attr(&a, "indent").and_then(|v| v.parse().ok()).unwrap_or(0);
            }
            let border = borders.get(id("borderId")).cloned().unwrap_or_default();
            let inherited = xml_attr(&attrs, "xfId")
                .and_then(|v| v.parse::<usize>().ok())
                .and_then(|id| style_protections.get(id))
                .cloned()
                .unwrap_or_default();
            let protection = match xml_attr(&attrs, "applyProtection") {
                Some("0" | "false") => inherited,
                Some("1" | "true") => parse_protection(body).unwrap_or_default(),
                // Producers may omit applyProtection on a direct component.
                // Without one, use the referenced cellStyleXf.
                _ => parse_protection(body).unwrap_or(inherited),
            };
            XfStyle { format: NumberFormat::new(kind_for_code(code)), style, border, protection }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use suite_common_core::format::NumberFormatKind;

    #[test]
    fn rich_shared_strings_keep_each_runs_font() {
        // The EWCO claim form's title, trimmed.
        let sst = "<sst><si><t>plain</t></si><si><r><t xml:space=\"preserve\">Claim Form\r\n</t></r><r><rPr><i/><sz val=\"10\"/><rFont val=\"Verdana\"/></rPr><t>v2.5.1</t></r></si><si><r><t>all one</t></r></si></sst>";
        let rich = rich_shared_strings(sst);
        assert_eq!(rich.len(), 3);
        assert!(rich[0].is_none(), "a plain string has no runs");
        let runs = rich[1].as_ref().unwrap();
        assert_eq!(runs[0].text, "Claim Form\n", "line ends as the cell's value has them");
        assert!(runs[0].font.is_none(), "a run without rPr uses the cell's font");
        let f = runs[1].font.as_ref().unwrap();
        assert_eq!((f.family.as_deref(), f.size, f.italic, f.bold), (Some("Verdana"), Some(10.0), true, false));
        assert!(rich[2].is_none(), "runs that all use the cell's font are its text");
        let sheet = r#"<worksheet><sheetData><row r="1"><c r="B1" s="3" t="s"><v>1</v></c><c r="C1"><v>5</v></c><c r="D1" t="s"/></row></sheetData></worksheet>"#;
        assert_eq!(shared_string_cells(sheet), vec![(0, 1, 1)]);
    }

    #[test]
    fn protection_resolves_defaults_inheritance_and_application_flags() {
        let styles = r#"<styleSheet>
            <cellStyleXfs count="3">
                <xf/>
                <xf><protection locked="false" hidden="true"/></xf>
                <xf applyProtection="false"><protection locked="0" hidden="1"/></xf>
            </cellStyleXfs>
            <cellXfs count="10">
                <xf/>
                <xf applyProtection="1"><protection locked="0" hidden="0"/></xf>
                <xf applyProtection="true"><protection locked="true" hidden="true"/></xf>
                <xf xfId="1"/>
                <xf xfId="1" applyProtection="false"><protection locked="1" hidden="0"/></xf>
                <xf xfId="1" applyProtection="true"><protection/></xf>
                <xf xfId="1" applyProtection="1"/>
                <xf xfId="2"/>
                <xf xfId="99"/>
                <xf><protection locked="false"/></xf>
            </cellXfs>
        </styleSheet>"#;
        let actual: Vec<_> = parse_cell_styles(styles).into_iter().map(|x| x.protection).collect();
        let default = CellProtection::default();
        let unlocked = CellProtection { locked: false, hidden_formula: false };
        let hidden = CellProtection { locked: true, hidden_formula: true };
        let inherited = CellProtection { locked: false, hidden_formula: true };
        assert_eq!(actual, vec![
            default.clone(), unlocked.clone(), hidden, inherited.clone(), inherited,
            default.clone(), default.clone(), default.clone(), default, unlocked,
        ]);
    }

    const STYLES: &str = r#"<styleSheet>
      <numFmts count="1"><numFmt numFmtId="164" formatCode="0.0%"/></numFmts>
      <fonts count="3">
        <font><sz val="11"/><color theme="1"/><name val="Calibri"/></font>
        <font><b/><i val="1"/><u/><sz val="16"/><color rgb="FFC00000"/><name val="Liberation Serif"/></font>
        <font><b val="0"/><sz val="11"/><name val="Calibri"/></font>
      </fonts>
      <fills count="3">
        <fill><patternFill patternType="none"/></fill>
        <fill><patternFill patternType="gray125"/></fill>
        <fill><patternFill patternType="solid"><fgColor rgb="FFFFC7CE"/><bgColor indexed="64"/></patternFill></fill>
      </fills>
      <borders count="3">
        <border><left/><right/><top/><bottom/><diagonal/></border>
        <border><left style="thin"><color indexed="64"/></left><right style="thin"/><top style="thin"/><bottom style="thin"/><diagonal/></border>
        <border><start style="thick"><color rgb="FF0070C0"/></start><end style="medium"/><top style="dashed"/><bottom style="hair"/></border>
      </borders>
      <cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0"/></cellStyleXfs>
      <cellXfs count="6">
        <xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>
        <xf numFmtId="164" fontId="1" fillId="2" applyFont="1"/>
        <xf numFmtId="0" fontId="2" fillId="0" applyAlignment="1"><alignment horizontal="center" vertical="top" wrapText="1" indent="2"/></xf>
        <xf numFmtId="0" fontId="0" fillId="1"><alignment horizontal="right"/></xf>
        <xf numFmtId="0" fontId="0" fillId="0" borderId="1" applyBorder="1"/>
        <xf numFmtId="0" fontId="0" fillId="0" borderId="2" applyBorder="1"/>
      </cellXfs>
    </styleSheet>"#;

    #[test]
    fn the_default_xf_is_the_default_style() {
        let xfs = parse_cell_styles(STYLES);
        assert_eq!(xfs.len(), 6);
        assert!(xfs[0].border.is_none());
        assert!(xfs[0].style.is_default(), "{:?}", xfs[0].style);
        assert_eq!(xfs[0].format.kind, NumberFormatKind::General);
    }

    #[test]
    fn fonts_fills_and_formats_resolve_through_their_ids() {
        let x = &parse_cell_styles(STYLES)[1];
        assert_eq!(x.format.kind, NumberFormatKind::Percent(1));
        let s = &x.style;
        assert_eq!(s.font_family.as_deref(), Some("Liberation Serif"));
        assert_eq!(s.font_size, Some(16.0));
        assert!(s.bold && s.italic && s.underline && !s.strikethrough);
        assert_eq!(s.color, Some(Rgb(0xC0, 0, 0)));
        assert_eq!(s.fill, Some(Rgb(0xFF, 0xC7, 0xCE)));
    }

    /// An indexed colour (`indexed="10"`) is Excel's legacy palette entry,
    /// or the workbook's own where styles.xml lists one; 64 is the system
    /// text colour, so none. A run's indexed colour reads the same way.
    #[test]
    fn indexed_colours_resolve_through_the_legacy_palette() {
        let styles = |colors: &str| {
            format!(
                r#"<styleSheet><fonts count="3"><font><sz val="10"/><name val="Arial"/></font><font><color indexed="10"/><name val="Arial"/></font><font><color indexed="64"/><name val="Arial"/></font></fonts><fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill><fill><patternFill patternType="solid"><fgColor indexed="13"/><bgColor indexed="64"/></patternFill></fill></fills><cellXfs count="3"><xf fontId="0" fillId="0"/><xf fontId="1" fillId="2"/><xf fontId="2" fillId="0"/></cellXfs>{colors}</styleSheet>"#
            )
        };
        let xfs = parse_cell_styles(&styles(""));
        assert_eq!(xfs[1].style.color, Some(Rgb(0xFF, 0, 0)));
        assert_eq!(xfs[1].style.fill, Some(Rgb(0xFF, 0xFF, 0)));
        assert_eq!(xfs[2].style.color, None, "64 is the system text colour");
        let own = r#"<colors><indexedColors><rgbColor rgb="00000000"/><rgbColor rgb="00FFFFFF"/><rgbColor rgb="00FF0000"/><rgbColor rgb="0000FF00"/><rgbColor rgb="000000FF"/><rgbColor rgb="00FFFF00"/><rgbColor rgb="00FF00FF"/><rgbColor rgb="0000FFFF"/><rgbColor rgb="00000000"/><rgbColor rgb="00FFFFFF"/><rgbColor rgb="00123456"/><rgbColor rgb="0000FF00"/><rgbColor rgb="000000FF"/><rgbColor rgb="00ABCDEF"/></indexedColors></colors>"#;
        let xfs = parse_cell_styles(&styles(own));
        assert_eq!(xfs[1].style.color, Some(Rgb(0x12, 0x34, 0x56)), "the workbook's own palette");
        assert_eq!(xfs[1].style.fill, Some(Rgb(0xAB, 0xCD, 0xEF)));
        let rich = rich_shared_strings(r#"<sst><si><r><rPr><sz val="16"/></rPr><t>black</t></r><r><rPr><color indexed="10"/></rPr><t>red</t></r></si></sst>"#);
        let runs = rich[0].as_ref().unwrap();
        assert_eq!(runs[0].font.as_ref().unwrap().color, None, "no colour: the automatic one");
        assert_eq!(runs[1].font.as_ref().unwrap().color, Some(Rgb(0xFF, 0, 0)));
    }

    #[test]
    fn alignment_and_wrap_come_from_the_xf_itself() {
        let xfs = parse_cell_styles(STYLES);
        let s = &xfs[2].style;
        assert!(!s.bold, "<b val=\"0\"/> is not bold");
        assert_eq!((s.h_align, s.v_align, s.wrap, s.indent), (HAlign::Center, VAlign::Top, true, 2));
        // gray125 is a pattern, not a solid fill.
        assert_eq!(xfs[3].style.fill, None);
        assert_eq!(xfs[3].style.h_align, HAlign::Right);
    }

    #[test]
    fn font_zero_is_the_workbook_default_font() {
        assert_eq!(default_font(STYLES), Some(("Calibri".into(), 11.0)));
        assert_eq!(default_font("<styleSheet/>"), None);
    }

    /// Calc draws a cell font that has no `<name>` in Cambria (openpyxl's
    /// `Font(color=..., underline=...)`, render-lab
    /// `tables/hyperlink-overflow-unheaded`). Font 0, the workbook's default,
    /// stays no font of the cell's own.
    #[test]
    fn a_cell_font_with_no_name_is_cambria() {
        let styles = |font0: &str| {
            format!(
                r#"<styleSheet><fonts count="4">{font0}<font><color rgb="FF0563C1"/><u val="single"/></font><font><sz val="14"/><scheme val="minor"/></font><font><name val="Arial"/></font></fonts><cellXfs count="5"><xf fontId="0"/><xf fontId="1"/><xf fontId="2"/><xf fontId="3"/><xf fontId="9"/></cellXfs></styleSheet>"#
            )
        };
        let families = |font0: &str| -> Vec<Option<String>> {
            parse_cell_styles(&styles(font0)).into_iter().map(|x| x.style.font_family).collect()
        };
        let cambria = Some("Cambria".to_string());
        assert_eq!(
            families(r#"<font><name val="Calibri"/><sz val="11"/></font>"#),
            [None, cambria.clone(), cambria.clone(), Some("Arial".into()), None]
        );
        // A nameless font 0 is left alone.
        assert_eq!(families("<font/>"), [None, cambria.clone(), cambria, Some("Arial".into()), None]);
    }

    #[test]
    fn borders_resolve_through_border_id() {
        let xfs = parse_cell_styles(STYLES);
        let thin = &xfs[4].border;
        assert_eq!((&thin.left, &thin.right, &thin.top, &thin.bottom), (&BorderStyle::Solid, &BorderStyle::Solid, &BorderStyle::Solid, &BorderStyle::Solid));
        assert_eq!(thin.color, (0.0, 0.0, 0.0));
        let mixed = &xfs[5].border;
        assert_eq!(mixed.left, BorderStyle::Thick, "<start> is the left edge");
        assert_eq!(mixed.right, BorderStyle::Medium, "<end> is the right edge");
        assert_eq!(mixed.top, BorderStyle::Dashed);
        assert_eq!(mixed.bottom, BorderStyle::Solid, "a hairline draws thin");
        let (r, g, b) = mixed.color;
        assert_eq!(((r * 255.0).round(), (g * 255.0).round(), (b * 255.0).round()), (0.0, 112.0, 192.0));
    }

    /// A workbook's theme names its own colours: theme 5 (accent2) is the
    /// teal its scheme says, not Office's orange; a tint lightens or
    /// darkens it; with no theme, Office's.
    #[test]
    fn theme_colours_come_from_the_workbooks_theme() {
        let theme = r#"<a:theme><a:themeElements><a:clrScheme name="Custom 55">
            <a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1><a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1>
            <a:dk2><a:srgbClr val="CCE3E0"/></a:dk2><a:lt2><a:srgbClr val="FFFFFF"/></a:lt2>
            <a:accent1><a:srgbClr val="CCE3E0"/></a:accent1><a:accent2><a:srgbClr val="99C7C2"/></a:accent2>
            <a:accent3><a:srgbClr val="66AAA3"/></a:accent3><a:accent4><a:srgbClr val="338E85"/></a:accent4>
            <a:accent5><a:srgbClr val="006F62"/></a:accent5><a:accent6><a:srgbClr val="FFFFFF"/></a:accent6>
            </a:clrScheme></a:themeElements></a:theme>"#;
        let palette = theme_palette(theme);
        assert_eq!(palette[0], Rgb(0xFF, 0xFF, 0xFF), "theme 0 is lt1");
        assert_eq!(palette[1], Rgb(0, 0, 0), "theme 1 is dk1");
        assert_eq!(palette[5], Rgb(0x99, 0xC7, 0xC2), "theme 5 is accent2");
        let styles = r#"<styleSheet><fills count="4"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill>
            <fill><patternFill patternType="solid"><fgColor theme="5"/></patternFill></fill>
            <fill><patternFill patternType="solid"><fgColor theme="5" tint="0.5"/></patternFill></fill></fills>
            <cellXfs count="3"><xf fillId="0"/><xf fillId="2" applyFill="1"/><xf fillId="3" applyFill="1"/></cellXfs></styleSheet>"#;
        let themed = parse_cell_styles_with_theme(styles, theme);
        assert_eq!(themed[1].style.fill, Some(Rgb(0x99, 0xC7, 0xC2)));
        let lighter = themed[2].style.fill.expect("a tinted fill");
        assert!(lighter.0 > 0x99 && lighter.1 > 0xC7 && lighter.2 > 0xC2, "half-way to white: {lighter:?}");
        // The palette is the workbook's only while its styles are read.
        assert_eq!(parse_cell_styles(styles)[1].style.fill, Some(Rgb(0xED, 0x7D, 0x31)));
        assert_eq!(tinted(Rgb(0x80, 0x80, 0x80), -1.0), Rgb(0, 0, 0));
        assert_eq!(tinted(Rgb(0x80, 0x80, 0x80), 1.0), Rgb(0xFF, 0xFF, 0xFF));
    }

    #[test]
    fn hyperlink_theme_colours_resolve_and_reset_between_workbooks() {
        // The fiscal-risks introduction uses underlined theme-10 text.
        // Theme indices 10 and 11 must not fall through to default black.
        let styles = r#"<styleSheet><fonts count="2">
            <font><u/><color theme="10"/></font>
            <font><u/><color theme="11"/></font></fonts>
            <cellXfs count="2"><xf fontId="0"/><xf fontId="1"/></cellXfs></styleSheet>"#;
        let theme = r#"<a:theme><a:themeElements><a:clrScheme name="Links">
            <a:hlink><a:srgbClr val="006F62"/></a:hlink>
            <a:folHlink><a:srgbClr val="66AAA3"/></a:folHlink>
            </a:clrScheme></a:themeElements></a:theme>"#;
        let custom = parse_cell_styles_with_theme(styles, theme);
        assert_eq!(custom[0].style.color, Some(Rgb(0x00, 0x6F, 0x62)));
        assert_eq!(custom[1].style.color, Some(Rgb(0x66, 0xAA, 0xA3)));
        assert!(custom.iter().all(|xf| xf.style.underline));
        let defaults = parse_cell_styles(styles);
        assert_eq!(defaults[0].style.color, Some(Rgb(0x05, 0x63, 0xC1)));
        assert_eq!(defaults[1].style.color, Some(Rgb(0x95, 0x4F, 0x72)));
        assert_eq!(theme_palette("")[10..], THEME[10..]);
    }
}
