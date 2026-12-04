// ods_numfmt.rs — ODF data styles (number formats) and ODF date values.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// An ods cell style names a data style (`style:data-style-name="N11"`), and
// N11 is a `<number:percentage-style>`, `<number:currency-style>`,
// `<number:date-style>`… whose children spell the format out: decimal
// places, the currency symbol, which date parts in which order. This maps
// each onto the nearest NumberFormatKind, as numfmt.rs does for xlsx codes.
//
// Also here: calamine reports an ods date cell as an ISO string
// (`office:date-value="2023-03-15"`), where xlsx gives a serial number. The
// loader turns it into the same serial so both formats hold the same value.

use suite_common_core::format::{NumberFormat, NumberFormatKind};
use std::collections::HashMap;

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

/// `(element name, attributes, text)` for each child element of `body`, in
/// order, one level deep is enough for data styles (they don't nest).
fn children(body: &str) -> Vec<(&str, String, String)> {
    let mut out = Vec::new();
    for chunk in body.split('<').skip(1) {
        if chunk.starts_with('/') {
            continue;
        }
        let tag_end = chunk.find('>').unwrap_or(chunk.len());
        let tag = &chunk[..tag_end];
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        let text = chunk.get(tag_end + 1..).unwrap_or("");
        out.push((name, format!(" {}", tag.trim_end_matches('/')), unescape(text)));
    }
    out
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn decimals(attrs: &str) -> u8 {
    attr(attrs, "number:decimal-places").and_then(|v| v.parse().ok()).unwrap_or(0)
}

/// A strftime format for a `<number:date-style>` body, and whether it shows a
/// time of day.
fn date_format(body: &str) -> (String, bool) {
    let mut fmt = String::new();
    let mut time = false;
    for (name, attrs, text) in children(body) {
        let long = attr(&attrs, "number:style") == Some("long");
        match name {
            "number:year" => fmt.push_str(if long { "%Y" } else { "%y" }),
            "number:month" if attr(&attrs, "number:textual") == Some("true") => fmt.push_str(if long { "%B" } else { "%b" }),
            "number:month" => fmt.push_str(if long { "%m" } else { "%-m" }),
            "number:day" => fmt.push_str(if long { "%d" } else { "%-d" }),
            "number:day-of-week" => fmt.push_str(if long { "%A" } else { "%a" }),
            "number:hours" => {
                time = true;
                fmt.push_str(if long { "%H" } else { "%-H" })
            }
            "number:minutes" => {
                time = true;
                fmt.push_str("%M")
            }
            "number:seconds" => {
                time = true;
                fmt.push_str("%S")
            }
            "number:am-pm" => fmt.push_str("%p"),
            "number:text" => fmt.push_str(&text.replace('%', "%%")),
            _ => {}
        }
    }
    (fmt, time)
}

/// Every data style in `xml` (content.xml's or styles.xml's), by name.
pub fn parse_data_styles(xml: &str) -> HashMap<String, NumberFormat> {
    const KINDS: [&str; 7] = [
        "number:number-style",
        "number:percentage-style",
        "number:currency-style",
        "number:date-style",
        "number:time-style",
        "number:text-style",
        "number:boolean-style",
    ];
    let mut out = HashMap::new();
    for kind in KINDS {
        let open = format!("<{kind}");
        let close = format!("</{kind}>");
        for block in xml.split(open.as_str()).skip(1) {
            let head = format!(" {}", block.split('>').next().unwrap_or(""));
            let Some(name) = attr(&head, "style:name") else { continue };
            let body = block.split(close.as_str()).next().unwrap_or("");
            let parts = children(body);
            let part = |n: &str| parts.iter().find(|p| p.0 == n).map(|p| p.1.as_str());
            let format = match kind {
                "number:percentage-style" => Some(NumberFormatKind::Percent(part("number:number").map_or(0, decimals))),
                "number:currency-style" => {
                    let symbol = parts.iter().find(|p| p.0 == "number:currency-symbol").map(|p| p.2.clone()).unwrap_or_default();
                    Some(NumberFormatKind::Currency(symbol, part("number:number").map_or(0, decimals)))
                }
                "number:date-style" => {
                    let (fmt, time) = date_format(body);
                    Some(if time { NumberFormatKind::DateTime(fmt) } else { NumberFormatKind::Date(fmt) })
                }
                "number:text-style" => Some(NumberFormatKind::Text),
                "number:number-style" => {
                    if let Some(a) = part("number:fraction") {
                        let digits = attr(a, "number:min-denominator-digits").and_then(|v| v.parse().ok()).unwrap_or(1);
                        Some(NumberFormatKind::Fraction(digits))
                    } else if let Some(a) = part("number:scientific-number") {
                        Some(NumberFormatKind::Scientific(decimals(a)))
                    } else {
                        // Excel's `"$"#,##0.00` quotes the symbol, so Calc
                        // writes it as literal text beside the number, not
                        // as a currency-symbol: still a currency to show.
                        let symbol = parts
                            .iter()
                            .filter(|p| p.0 == "number:text")
                            .map(|p| p.2.trim())
                            .find(|t| !t.is_empty() && t.chars().all(|c| "$€£¥₹".contains(c)));
                        // A number groups its thousands only when the
                        // style says so (`number:grouping`); `Number`
                        // always does, so one without is its own code.
                        // 2574.5 in a one-decimal style drew as "2,574.5"
                        // where Calc draws "2574.5" (render-real
                        // `2020-deep-sea-stock`).
                        part("number:number").map(|a| match symbol {
                            Some(sym) => NumberFormatKind::Currency(sym.to_string(), decimals(a)),
                            None if attr(a, "number:grouping") == Some("true") => NumberFormatKind::Number(decimals(a)),
                            None => match decimals(a) {
                                0 => NumberFormatKind::Custom("0".into()),
                                d => NumberFormatKind::Custom(format!("0.{}", "0".repeat(d as usize))),
                            },
                        })
                    }
                }
                // A time of day alone, and booleans: shown as the value.
                _ => None,
            };
            if let Some(kind) = format {
                out.insert(name.to_string(), NumberFormat::new(kind));
            }
        }
    }
    // A style that hands values on to others by sign (`style:map`) is one
    // Excel code with a section per sign. HM Treasury's tables show
    // negatives as "(2)" and zero as nothing this way; read as the plain text
    // style they drew "-2" and "0" (render-real
    // `hmt-annual-report-and-accounts-core-tables-2025`).
    let codes = excel_codes(xml, &KINDS);
    for (name, maps) in style_maps(xml, &KINDS) {
        let Some(base) = codes.get(&name) else { continue };
        let target = |cond: &str| maps.iter().find(|m| m.0 == cond).and_then(|m| codes.get(&m.1)).cloned();
        let (pos, neg, zero) = (target("value()>0"), target("value()<0"), target("value()=0"));
        let non_neg = target("value()>=0");
        if pos.is_none() && neg.is_none() && zero.is_none() && non_neg.is_none() {
            continue;
        }
        let pos = pos.or_else(|| non_neg.clone()).unwrap_or_else(|| base.clone());
        // The second section drops the sign, as Calc's remaining style
        // does: its currency formats write their own "-" there.
        let neg = neg.unwrap_or_else(|| base.clone());
        // A text style's own content formats text, not numbers: a number
        // its maps don't take (HM Treasury's zero, under maps for above
        // and below zero) has no section, and Calc draws it as nothing,
        // where the file's cached text says "-". Text in such a cell
        // ("Outturn", "2021-22") shows as itself in Calc, not as the
        // style's "-".
        let text_base = xml.contains(&format!("<number:text-style style:name=\"{name}\""));
        let code = match zero.or(non_neg) {
            Some(zero) => format!("{pos};{neg};{zero}"),
            None if text_base => format!("{pos};{neg};"),
            None => format!("{pos};{neg};{base}"),
        };
        out.insert(name, NumberFormat::new(NumberFormatKind::Custom(code)));
    }
    out
}

/// `(condition, target style)` for each `style:map` of each data style.
fn style_maps(xml: &str, kinds: &[&str]) -> Vec<(String, Vec<(String, String)>)> {
    let mut out = Vec::new();
    for kind in kinds {
        let close = format!("</{kind}>");
        for block in xml.split(format!("<{kind}").as_str()).skip(1) {
            let head = format!(" {}", block.split('>').next().unwrap_or(""));
            let Some(name) = attr(&head, "style:name") else { continue };
            let body = block.split(close.as_str()).next().unwrap_or("");
            let maps: Vec<(String, String)> = children(body)
                .iter()
                .filter(|p| p.0 == "style:map")
                .filter_map(|p| {
                    let cond = unescape(attr(&p.1, "style:condition")?).replace(' ', "");
                    Some((cond, attr(&p.1, "style:apply-style-name")?.to_string()))
                })
                .collect();
            if !maps.is_empty() {
                out.push((name.to_string(), maps));
            }
        }
    }
    out
}

/// One Excel format section for each number, currency, percentage and text
/// style, from its parts in order.
fn excel_codes(xml: &str, kinds: &[&str]) -> HashMap<String, String> {
    let quote = |t: &str| if t.is_empty() || t.contains('"') { String::new() } else { format!("\"{t}\"") };
    let mut out = HashMap::new();
    for kind in kinds {
        if matches!(*kind, "number:date-style" | "number:time-style" | "number:boolean-style") {
            continue;
        }
        let close = format!("</{kind}>");
        for block in xml.split(format!("<{kind}").as_str()).skip(1) {
            let head = format!(" {}", block.split('>').next().unwrap_or(""));
            let Some(name) = attr(&head, "style:name") else { continue };
            let body = block.split(close.as_str()).next().unwrap_or("");
            let parts = children(body);
            let mut code = String::new();
            for (i, (el, attrs, text)) in parts.iter().enumerate() {
                match *el {
                    "number:text" if *kind == "number:percentage-style" && text.trim() == "%" => code.push('%'),
                    "number:text" | "number:currency-symbol" => code.push_str(&quote(text)),
                    "number:text-content" => code.push('@'),
                    "number:number" => {
                        let int = if attr(attrs, "number:grouping") == Some("true") { "#,##0" } else { "0" };
                        // Text set into the number (Calc's `(#,##0)` keeps
                        // its bracket there) goes after the whole part.
                        let embedded: String = parts[i + 1..]
                            .iter()
                            .take_while(|p| p.0 == "number:embedded-text")
                            .map(|p| quote(&p.2))
                            .collect();
                        code.push_str(int);
                        code.push_str(&embedded);
                        match decimals(attrs) {
                            0 => {}
                            d => code.push_str(&format!(".{}", "0".repeat(d as usize))),
                        }
                    }
                    _ => {}
                }
            }
            if !code.is_empty() {
                out.insert(name.to_string(), code);
            }
        }
    }
    out
}

/// An ODF date or date-time value (`2023-03-15`, `2023-03-15T12:30:00`) as
/// an Excel serial number, the form xlsx stores and the formats expect.
pub fn iso_to_serial(iso: &str) -> Option<f64> {
    use jiff::civil::{date, DateTime};
    use jiff::fmt::strtime;
    let parse = |fmt: &str| strtime::parse(fmt, iso).ok();
    let dt: DateTime = parse("%Y-%m-%dT%H:%M:%S%.f")
        .or_else(|| parse("%Y-%m-%dT%H:%M:%S"))
        .and_then(|t| t.to_datetime().ok())
        .or_else(|| parse("%Y-%m-%d").and_then(|t| t.to_date().ok()).map(|d| d.at(0, 0, 0, 0)))?;
    let epoch = date(1899, 12, 30).at(0, 0, 0, 0);
    let serial = dt.duration_since(epoch).as_millis() as f64 / 86_400_000.0;
    // Excel's fictional 1900-02-29 sits before 1900-03-01, so dates before
    // it are one serial lower than a plain day count from 1899-12-30.
    Some(if serial < 61.0 { serial - 1.0 } else { serial })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Trimmed from Calc's content.xml for the render lab's number formats,
    // converted to ods.
    const STYLES: &str = r#"<office:automatic-styles>
      <number:percentage-style style:name="N11"><number:number number:decimal-places="1" number:min-decimal-places="1" number:min-integer-digits="1"/><number:text>%</number:text></number:percentage-style>
      <number:currency-style style:name="N104P0" style:volatile="true"><number:currency-symbol number:language="en" number:country="US">$</number:currency-symbol><number:number number:decimal-places="2" number:min-integer-digits="1" number:grouping="true"/></number:currency-style>
      <number:date-style style:name="N121"><number:year number:style="long"/><number:text>-</number:text><number:month number:style="long"/><number:text>-</number:text><number:day number:style="long"/></number:date-style>
      <number:number-style style:name="N122"><number:fraction number:min-integer-digits="0" number:min-numerator-digits="1" number:min-denominator-digits="1"/></number:number-style>
      <number:number-style style:name="N153"><number:text>$</number:text><number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1" number:grouping="true"/></number:number-style>
      <number:number-style style:name="N4"><number:number number:decimal-places="2" number:min-integer-digits="1" number:grouping="true"/></number:number-style>
      <number:number-style style:name="N36"><number:number number:decimal-places="1" number:min-integer-digits="1"/></number:number-style>
      <number:date-style style:name="N50"><number:month/><number:text>/</number:text><number:day/><number:text>/</number:text><number:year/><number:text> </number:text><number:hours number:style="long"/><number:text>:</number:text><number:minutes number:style="long"/></number:date-style>
    </office:automatic-styles>"#;

    #[test]
    fn data_styles_map_to_the_nearest_kind() {
        let s = parse_data_styles(STYLES);
        assert_eq!(s["N11"].kind, NumberFormatKind::Percent(1));
        assert_eq!(s["N104P0"].kind, NumberFormatKind::Currency("$".into(), 2));
        assert_eq!(s["N121"].kind, NumberFormatKind::Date("%Y-%m-%d".into()));
        assert_eq!(s["N122"].kind, NumberFormatKind::Fraction(1));
        assert_eq!(s["N4"].kind, NumberFormatKind::Number(2));
        // No grouping in the style, none on the page: 2574.5, not 2,574.5.
        assert_eq!(s["N36"].kind, NumberFormatKind::Custom("0.0".into()));
        assert_eq!(s["N36"].format("2574.5"), "2574.5");
        assert_eq!(s["N4"].format("2574.5"), "2,574.50");
        assert_eq!(s["N50"].kind, NumberFormatKind::DateTime("%-m/%-d/%y %H:%M".into()));
        assert_eq!(s["N153"].kind, NumberFormatKind::Currency("$".into(), 2), "a quoted symbol is still a currency");
    }

    #[test]
    fn mapped_styles_become_a_section_per_sign() {
        // From HM Treasury's core tables: grouped, bracketed, a dash.
        let xml = r#"<number:number-style style:name="N36P0" style:volatile="true"><number:number number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="1" number:grouping="true"/></number:number-style>
          <number:number-style style:name="N36P1" style:volatile="true"><number:text>(</number:text><number:number number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="1" number:grouping="true"><number:embedded-text number:position="0">)</number:embedded-text></number:number></number:number-style>
          <number:text-style style:name="N36"><number:text>-</number:text><style:map style:condition="value()&gt;0" style:apply-style-name="N36P0"/><style:map style:condition="value()&lt;0" style:apply-style-name="N36P1"/></number:text-style>"#;
        let s = parse_data_styles(xml);
        // Calc draws a zero, which neither map takes, as nothing (the
        // treasury's tables show blanks where the file's cached text says
        // "-"), and the column headings' text as itself.
        assert_eq!(s["N36"].kind, NumberFormatKind::Custom("#,##0;\"(\"#,##0\")\";".into()));
        assert_eq!(s["N36"].format("1234"), "1,234");
        assert_eq!(s["N36"].format("-2"), "(2)");
        assert_eq!(s["N36"].format("0"), "");
        assert_eq!(s["N36"].format("Outturn"), "Outturn", "text shows as itself");
        // Calc's own currency style: the base is the negative, red, with
        // its own minus.
        let xml = r##"<number:currency-style style:name="N104P0" style:volatile="true"><number:currency-symbol>$</number:currency-symbol><number:number number:decimal-places="2" number:min-integer-digits="1" number:grouping="true"/></number:currency-style>
          <number:currency-style style:name="N104"><style:text-properties fo:color="#ff0000"/><number:text>-</number:text><number:currency-symbol>$</number:currency-symbol><number:number number:decimal-places="2" number:min-integer-digits="1" number:grouping="true"/><style:map style:condition="value()&gt;=0" style:apply-style-name="N104P0"/></number:currency-style>"##;
        let s = parse_data_styles(xml);
        assert_eq!(s["N104"].format("-5"), "-$5.00");
        assert_eq!(s["N104"].format("5"), "$5.00");
        assert_eq!(s["N104"].format("0"), "$0.00");
    }

    #[test]
    fn iso_dates_become_the_serials_xlsx_stores() {
        assert_eq!(iso_to_serial("2023-03-15"), Some(45000.0));
        assert_eq!(iso_to_serial("2023-03-15T12:00:00"), Some(45000.5));
        assert_eq!(iso_to_serial("1900-01-01"), Some(1.0));
        assert_eq!(iso_to_serial("1900-03-01"), Some(61.0));
        assert_eq!(iso_to_serial("not a date"), None);
    }
}
