// ods_styles.rs — the cell styles an ods spreadsheet declares in content.xml.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// A cell names an automatic style (`<table:table-cell table:style-name="ce3">`),
// and `ce3` is a `<style:style style:family="table-cell">` whose
// table-cell, paragraph and text properties carry the fill, borders, wrap,
// alignment and font. This resolves each into the model's CellStyle and
// CellBorder, the ODF twin of xlsx_styles.rs.
//
// The number format comes from the style's data style (ods_numfmt.rs), and
// the document's default font from styles.xml (`document_default_font`).
// Not read (yet): other named parent styles in styles.xml.

use super::XfStyle;
use crate::sheet::{BorderStyle, CellBorder};
use suite_common_core::format::NumberFormat;
use crate::style::{CellStyle, HAlign, Rgb, VAlign};
use std::collections::HashMap;

/// Attribute `name` of a tag's attribute text. The name must follow
/// whitespace, so `fo:border` doesn't match inside `fo:border-top` and
/// `style:name` doesn't match `style:parent-style-name`.
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=\"");
    let mut from = 0;
    while let Some(i) = tag[from..].find(&needle) {
        let at = from + i;
        if at > 0 && tag.as_bytes()[at - 1].is_ascii_whitespace() {
            return tag[at + needle.len()..].split('"').next();
        }
        from = at + needle.len();
    }
    None
}

/// The opening tag `<name ...>` (attributes only) of the first `name`
/// element in `xml`, if any.
fn first_tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("<{name}");
    let mut rest = xml;
    while let Some(i) = rest.find(&needle) {
        let after = &rest[i + needle.len()..];
        if after.starts_with([' ', '\n', '\t', '\r', '/', '>']) {
            // A leading space so `attr` finds the first attribute too.
            let end = after.find('>').unwrap_or(after.len());
            return Some(&after[..end]);
        }
        rest = after;
    }
    None
}

fn color(v: &str) -> Option<Rgb> {
    Rgb::from_hex(v.trim().strip_prefix('#')?)
}

/// Font size in points from an ODF length (`11pt`, `0.5cm`, ...).
fn points(v: &str) -> Option<f64> {
    const UNITS: [(&str, f64); 5] = [("pt", 1.0), ("in", 72.0), ("cm", 72.0 / 2.54), ("mm", 72.0 / 25.4), ("px", 0.75)];
    let v = v.trim();
    let (n, per_pt) = UNITS.iter().find_map(|&(unit, k)| v.strip_suffix(unit).map(|n| (n, k)))?;
    let p = n.trim().parse::<f64>().ok()? * per_pt;
    (p.is_finite() && p > 0.0 && p < 1000.0).then_some(p)
}

/// One `fo:border*` value, `"0.74pt solid #000000"`, as an edge style and
/// colour. Calc writes a thin line as 0.74pt or less, medium around 1.76pt
/// and thick 2.49pt, so the weight is binned at 1.25pt and 2.25pt.
fn edge(v: &str) -> (BorderStyle, Option<Rgb>) {
    let mut width = None;
    let mut kind = None;
    let mut rgb = None;
    for part in v.split_whitespace() {
        if part == "none" || part == "hidden" {
            return (BorderStyle::None, None);
        } else if part.starts_with('#') {
            rgb = color(part);
        } else if let Some(p) = points(part) {
            width = Some(p);
        } else {
            kind = Some(part);
        }
    }
    let style = match kind {
        Some("double") => BorderStyle::Double,
        Some("dotted") => BorderStyle::Dotted,
        Some("dashed" | "dash-dot" | "dash-dot-dot" | "fine-dashed") => BorderStyle::Dashed,
        _ => match width.unwrap_or(0.75) {
            w if w < 1.25 => BorderStyle::Solid,
            w if w < 2.25 => BorderStyle::Medium,
            _ => BorderStyle::Thick,
        },
    };
    (style, rgb)
}

/// The document's default cell font, `(family, points)`: the text
/// properties of styles.xml's `Default` table-cell style, else of the
/// table-cell default style. A file that names only a family or only a size
/// keeps it and takes the other from Calc's own default (Liberation Sans,
/// 10 pt); one that names neither has no default of its own: `None`.
pub fn document_default_font(styles_xml: &str) -> Option<(String, f64)> {
    let faces = font_faces(styles_xml);
    let named = styles_xml.split("<style:style").skip(1).find(|b| {
        let head = format!(" {}", b.split('>').next().unwrap_or(""));
        attr(&head, "style:name") == Some("Default") && attr(&head, "style:family") == Some("table-cell")
    });
    let fallback = styles_xml.split("<style:default-style").skip(1).find(|b| {
        let head = format!(" {}", b.split('>').next().unwrap_or(""));
        attr(&head, "style:family") == Some("table-cell")
    });
    let size_of = |t: &str| attr(t, "fo:font-size").and_then(points);
    let bodies = [named.map(|b| style_body(b, "</style:style>")), fallback.map(|b| style_body(b, "</style:default-style>"))];
    let texts: Vec<&str> = bodies.into_iter().flatten().filter_map(|b| first_tag(b, "style:text-properties")).collect();
    let family = texts.iter().find_map(|t| font_family(t, &faces));
    let size = texts.iter().find_map(|t| size_of(t));
    if family.is_none() && size.is_none() {
        return None;
    }
    Some((family.unwrap_or_else(|| "Liberation Sans".into()), size.unwrap_or(10.0)))
}

/// A style's own body, from the text after its tag's name: up to `close`
/// (a pretty-printed file puts a newline, not a space, before the next
/// style's attributes). A self-closing style (`<style:style .../>`) has
/// none: reading on to `close` would take the next style's properties
/// (bics-sectoral-consumption-estimates' plain ce1 became bold and
/// right-aligned like the ce2 after it, #2724).
fn style_body<'a>(block: &'a str, close: &str) -> &'a str {
    match block.split_once('>') {
        Some((head, rest)) if !head.trim_end().ends_with('/') => rest.split(close).next().unwrap_or(""),
        _ => "",
    }
}

/// A font family without the quotes LibreOffice puts round a name with a
/// space in it: `&apos;Liberation Sans&apos;`, `&quot;Aptos Narrow&quot;`.
fn unquote_family(family: &str) -> String {
    family.replace("&apos;", "").replace("&quot;", "").replace(['\'', '"'], "")
}

/// The family a `style:text-properties` tag names: its `style:font-name`,
/// resolved through `faces`, else its `fo:font-family`.
fn font_family(text: &str, faces: &HashMap<String, String>) -> Option<String> {
    attr(text, "style:font-name")
        .map(|n| faces.get(n).cloned().unwrap_or_else(|| n.to_string()))
        .or_else(|| attr(text, "fo:font-family").map(unquote_family))
}

/// Font face name → family, from `office:font-face-decls`.
fn font_faces(xml: &str) -> HashMap<String, String> {
    xml.split("<style:font-face")
        .skip(1)
        .filter_map(|f| {
            let tag = format!(" {}", f.split('>').next()?);
            let name = attr(&tag, "style:name")?;
            let family = unquote_family(attr(&tag, "svg:font-family").unwrap_or(name));
            Some((name.to_string(), family.trim().to_string()))
        })
        .collect()
}

/// Style name → resolved style for every `table-cell` automatic style;
/// `data_styles` (from ods_numfmt::parse_data_styles) supply the number
/// formats they name.
pub fn parse_ods_cell_styles(content_xml: &str, data_styles: &HashMap<String, NumberFormat>) -> HashMap<String, XfStyle> {
    let faces = font_faces(content_xml);

    let mut out = HashMap::new();
    for block in content_xml.split("<style:style").skip(1) {
        let head = format!(" {}", block.split('>').next().unwrap_or(""));
        if attr(&head, "style:family") != Some("table-cell") {
            continue;
        }
        let Some(name) = attr(&head, "style:name") else { continue };
        let body = style_body(block, "</style:style>");
        let cell = first_tag(body, "style:table-cell-properties").unwrap_or("");
        let para = first_tag(body, "style:paragraph-properties").unwrap_or("");
        let text = first_tag(body, "style:text-properties").unwrap_or("");

        let mut style = CellStyle {
            font_family: font_family(text, &faces),
            font_size: attr(text, "fo:font-size").and_then(points),
            bold: matches!(attr(text, "fo:font-weight"), Some("bold" | "600" | "700" | "800" | "900")),
            italic: matches!(attr(text, "fo:font-style"), Some("italic" | "oblique")),
            underline: attr(text, "style:text-underline-style").is_some_and(|v| v != "none"),
            strikethrough: attr(text, "style:text-line-through-style").is_some_and(|v| v != "none"),
            color: attr(text, "fo:color").and_then(color).filter(|c| *c != Rgb(0, 0, 0)),
            fill: attr(cell, "fo:background-color").and_then(color),
            wrap: attr(cell, "fo:wrap-option") == Some("wrap"),
            ..CellStyle::default()
        };
        style.h_align = match attr(para, "fo:text-align") {
            Some("start" | "left") => HAlign::Left,
            Some("center") => HAlign::Center,
            Some("end" | "right") => HAlign::Right,
            _ => HAlign::General,
        };
        style.v_align = match attr(cell, "style:vertical-align") {
            Some("top") => VAlign::Top,
            Some("middle") => VAlign::Center,
            _ => VAlign::Bottom,
        };

        let all = attr(cell, "fo:border").map(edge);
        let side = |s: &str| attr(cell, &format!("fo:border-{s}")).map(edge).or_else(|| all.clone());
        let (top, bottom, left, right) = (side("top"), side("bottom"), side("left"), side("right"));
        let rgb = [&top, &bottom, &left, &right]
            .iter()
            .find_map(|e| e.as_ref().filter(|(s, _)| *s != BorderStyle::None).and_then(|(_, c)| *c))
            .unwrap_or(Rgb(0, 0, 0));
        let pick = |e: Option<(BorderStyle, Option<Rgb>)>| e.map_or(BorderStyle::None, |(s, _)| s);
        let border = CellBorder {
            top: pick(top),
            bottom: pick(bottom),
            left: pick(left),
            right: pick(right),
            color: rgb.to_f64(),
        };
        let format = attr(&head, "style:data-style-name").and_then(|n| data_styles.get(n)).cloned().unwrap_or_default();
        let protection = attr(cell, "style:cell-protect").map(cell_protect).unwrap_or_default();
        out.insert(name.to_string(), XfStyle { format, style, border, protection });
    }
    out
}

/// ODF `style:cell-protect` (ODF 1.3 §20.200): `none`, `hidden-and-protected`,
/// or a list of `protected` and `formula-hidden`. Absent means the default
/// style's `protected`, as in OOXML.
fn cell_protect(value: &str) -> crate::sheet::CellProtection {
    let tokens: Vec<&str> = value.split_whitespace().collect();
    let both = tokens.contains(&"hidden-and-protected");
    crate::sheet::CellProtection {
        locked: both || tokens.contains(&"protected"),
        hidden_formula: both || tokens.contains(&"formula-hidden"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Trimmed from what Calc writes for tables/cell-fonts, tables/fills and
    // tables/borders converted to ods.
    const CONTENT: &str = r##"<office:document-content>
      <office:font-face-decls>
        <style:font-face style:name="Calibri" svg:font-family="Calibri" style:font-family-generic="swiss"/>
        <style:font-face style:name="Liberation Serif1" svg:font-family="&apos;Liberation Serif&apos;"/>
      </office:font-face-decls>
      <office:automatic-styles>
        <style:style style:name="co1" style:family="table-column"><style:table-column-properties style:column-width="0.889in"/></style:style>
        <style:style style:name="ce1" style:family="table-cell" style:parent-style-name="Default">
          <style:text-properties style:font-name="Calibri" fo:font-size="11pt" fo:font-weight="bold"/>
        </style:style>
        <style:style style:name="ce2" style:family="table-cell" style:parent-style-name="Default">
          <style:table-cell-properties fo:background-color="#ffc7ce" fo:wrap-option="wrap" style:vertical-align="middle"/>
          <style:paragraph-properties fo:text-align="center"/>
          <style:text-properties style:font-name="Liberation Serif1" fo:font-size="20pt" fo:font-style="italic" fo:color="#c00000" style:text-underline-style="solid"/>
        </style:style>
        <style:style style:name="ce3" style:family="table-cell" style:data-style-name="N11">
          <style:table-cell-properties fo:border="0.74pt solid #000000"/>
        </style:style>
        <style:style style:name="ce4" style:family="table-cell">
          <style:table-cell-properties fo:border-bottom="2.49pt solid #0070c0" fo:border-left="0.74pt dashed #0070c0" fo:border-right="none" fo:border-top="1.76pt solid #0070c0"/>
          <style:paragraph-properties fo:text-align="end"/>
        </style:style>
      </office:automatic-styles>
    </office:document-content>"##;

    /// #2724: a self-closing style has no properties of its own; it must not
    /// take the next style's (bold, right-aligned).
    #[test]
    fn a_self_closing_style_takes_nothing_from_the_next() {
        let xml = r#"<style:style style:name="ce1" style:family="table-cell" style:parent-style-name="Default"/><style:style style:name="ce2" style:family="table-cell"><style:paragraph-properties fo:text-align="end"/><style:text-properties fo:font-weight="bold"/></style:style>"#;
        let styles = parse_ods_cell_styles(xml, &HashMap::new());
        assert!(!styles["ce1"].style.bold);
        assert_eq!(styles["ce1"].style.h_align, HAlign::General);
        assert!(styles["ce2"].style.bold);
        assert_eq!(styles["ce2"].style.h_align, HAlign::Right);
    }

    #[test]
    fn fonts_resolve_through_their_font_face() {
        let styles = parse_ods_cell_styles(CONTENT, &HashMap::new());
        assert!(!styles.contains_key("co1"), "column styles are not cell styles");
        let (s, b) = (&styles["ce1"].style, &styles["ce1"].border);
        assert_eq!(s.font_family.as_deref(), Some("Calibri"));
        assert_eq!(s.font_size, Some(11.0));
        assert!(s.bold && !s.italic);
        assert!(b.is_none());
        let s = &styles["ce2"].style;
        assert_eq!(s.font_family.as_deref(), Some("Liberation Serif"));
        assert_eq!(s.font_size, Some(20.0));
        assert!(s.italic && s.underline && !s.bold);
        assert_eq!(s.color, Some(Rgb(0xC0, 0, 0)));
    }

    #[test]
    fn fill_wrap_and_alignment_come_from_the_cell_and_paragraph_properties() {
        let styles = parse_ods_cell_styles(CONTENT, &HashMap::new());
        let s = &styles["ce2"].style;
        assert_eq!(s.fill, Some(Rgb(0xFF, 0xC7, 0xCE)));
        assert!(s.wrap);
        assert_eq!((s.h_align, s.v_align), (HAlign::Center, VAlign::Center));
        assert_eq!(styles["ce4"].style.h_align, HAlign::Right, "end is right in a left-to-right sheet");
    }

    #[test]
    fn borders_read_weight_kind_and_colour_per_side() {
        let styles = parse_ods_cell_styles(CONTENT, &HashMap::new());
        assert_eq!(styles["ce3"].border, CellBorder::outline(BorderStyle::Solid, (0.0, 0.0, 0.0)));
        let b = &styles["ce4"].border;
        assert_eq!(b.bottom, BorderStyle::Thick);
        assert_eq!(b.top, BorderStyle::Medium);
        assert_eq!(b.left, BorderStyle::Dashed);
        assert_eq!(b.right, BorderStyle::None);
        let (r, g, bl) = b.color;
        assert_eq!(((r * 255.0).round(), (g * 255.0).round(), (bl * 255.0).round()), (0.0, 112.0, 192.0));
    }

    /// Calc's own documents default to Liberation Sans 10, set on the
    /// Default cell style in styles.xml (trimmed from a Calc-saved file).
    /// LibreOffice quotes a family with a space in it either way; the quotes
    /// are not part of the name (hmt-annual-report's `&quot;Aptos Narrow&quot;`).
    #[test]
    fn a_family_is_unquoted_from_either_quote() {
        for quoted in ["&quot;Aptos Narrow&quot;", "&apos;Aptos Narrow&apos;", "'Aptos Narrow'", "Aptos Narrow"] {
            assert_eq!(unquote_family(quoted), "Aptos Narrow");
        }
    }

    #[test]
    fn the_document_default_font_comes_from_the_default_cell_style() {
        let styles = r#"<office:document-styles>
          <office:font-face-decls><style:font-face style:name="Liberation Sans" svg:font-family="&apos;Liberation Sans&apos;" style:font-family-generic="swiss"/></office:font-face-decls>
          <office:styles>
            <style:default-style style:family="table-cell"><style:text-properties style:font-name="Liberation Sans" fo:font-size="12pt"/></style:default-style>
            <style:style style:name="Default" style:family="table-cell"><style:text-properties fo:font-size="10pt"/></style:style>
          </office:styles></office:document-styles>"#;
        assert_eq!(document_default_font(styles), Some(("Liberation Sans".into(), 10.0)), "Default's size, the default style's family");
        assert_eq!(document_default_font("<office:document-styles/>"), None);

        let bare = r#"<style:default-style style:family="table-cell"/>"#;
        let default_style = |body: &str| format!(r#"<style:default-style style:family="table-cell">{body}</style:default-style>"#);
        let heading = |text: &str| format!(r#"<style:style style:name="Heading" style:family="table-cell"><style:text-properties {text}/></style:style>"#);
        let font = |family: &str, size| Some((family.to_string(), size));
        for (case, xml, expected) in [
            // Each value falls back to Calc's own by itself.
            ("family only", default_style(r#"<style:text-properties style:font-name="DejaVu Sans"/>"#), font("DejaVu Sans", 10.0)),
            (
                "fo:font-family only",
                default_style(r#"<style:text-properties fo:font-family="&apos;DejaVu Sans&apos;"/>"#),
                font("DejaVu Sans", 10.0),
            ),
            ("size only", default_style(r#"<style:text-properties fo:font-size="12pt"/>"#), font("Liberation Sans", 12.0)),
            // A self-closing style has no properties; the next style's are not its own.
            ("self-closing, then a size", format!("{bare}{}", heading(r#"fo:font-size="24pt""#)), None),
            ("self-closing, then a font", format!("{bare}{}", heading(r#"style:font-name="Impact" fo:font-size="24pt""#)), None),
            (
                "self-closing Default",
                format!(
                    r#"{}<style:style style:name="Default" style:family="table-cell"/><style:default-style style:family="graphic"><style:text-properties fo:font-size="24pt"/></style:default-style>"#,
                    default_style(r#"<style:text-properties fo:font-size="12pt"/>"#)
                ),
                font("Liberation Sans", 12.0),
            ),
            // Another property's closing tag does not end the style.
            (
                "text after a paragraph with a body",
                default_style(
                    r#"<style:paragraph-properties><style:tab-stops/></style:paragraph-properties><style:text-properties style:font-name="DejaVu Sans" fo:font-size="12pt"/>"#,
                ),
                font("DejaVu Sans", 12.0),
            ),
        ] {
            assert_eq!(document_default_font(&xml), expected, "{case}");
        }
    }

    #[test]
    fn a_cell_style_takes_the_number_format_its_data_style_names() {
        let data = super::super::ods_numfmt::parse_data_styles(
            r#"<number:percentage-style style:name="N11"><number:number number:decimal-places="1"/><number:text>%</number:text></number:percentage-style>"#,
        );
        let styles = parse_ods_cell_styles(CONTENT, &data);
        use suite_common_core::format::NumberFormatKind;
        assert_eq!(styles["ce3"].format.kind, NumberFormatKind::Percent(1));
        assert_eq!(styles["ce1"].format.kind, NumberFormatKind::General);
    }

    /// #2724, trimmed from bics-sectoral-consumption-estimates: every cell is
    /// a string ("2.9 - 4.2", "<1"), styled through Default's N0 data style
    /// (one minimum integer digit, nothing else). The data style must not
    /// turn into a number format that rewrites text, and the four cell
    /// styles keep their own alignment and weight.
    #[test]
    fn the_bics_sheet_styles_keep_text_cells_as_written() {
        let data = super::super::ods_numfmt::parse_data_styles(
            r#"<number:number-style style:name="N0"><number:number number:min-integer-digits="1"/></number:number-style>"#,
        );
        let xml = r#"<style:style style:name="ce1" style:family="table-cell" style:parent-style-name="Default" style:data-style-name="N0"/><style:style style:name="ce2" style:family="table-cell" style:parent-style-name="Default" style:data-style-name="N0"><style:table-cell-properties style:vertical-align="automatic" style:repeat-content="false"/><style:paragraph-properties fo:text-align="end" fo:margin-right="0cm"/><style:text-properties fo:font-weight="bold" style:font-weight-asian="bold" style:font-weight-complex="bold"/></style:style><style:style style:name="ce3" style:family="table-cell" style:parent-style-name="Default" style:data-style-name="N0"><style:table-cell-properties style:vertical-align="automatic" style:repeat-content="false"/><style:paragraph-properties fo:text-align="end" fo:margin-right="0cm"/></style:style><style:style style:name="ce4" style:family="table-cell" style:parent-style-name="Default" style:data-style-name="N0"><style:table-cell-properties style:vertical-align="automatic" style:repeat-content="false"/><style:paragraph-properties fo:text-align="center"/><style:text-properties fo:font-weight="bold"/></style:style>"#;
        let styles = parse_ods_cell_styles(xml, &data);
        use suite_common_core::format::NumberFormatKind;
        for name in ["ce1", "ce2", "ce3", "ce4"] {
            assert_eq!(styles[name].format.kind, NumberFormatKind::Custom("0".into()), "{name}: N0 reads as the code 0");
            for text in ["2.9 - 4.2", "<1", "1000 - 4500", "SIC07 4-digit"] {
                assert_eq!(styles[name].format.format(text), text, "{name}: a text cell shows as written");
            }
            assert_eq!(styles[name].style.v_align, VAlign::Bottom, "{name}: automatic vertical alignment sits on the baseline");
        }
        let view = |n: &str| (styles[n].style.h_align, styles[n].style.bold);
        assert_eq!(view("ce1"), (HAlign::General, false));
        assert_eq!(view("ce2"), (HAlign::Right, true));
        assert_eq!(view("ce3"), (HAlign::Right, false));
        assert_eq!(view("ce4"), (HAlign::Center, true));
    }
}
