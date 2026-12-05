//! List-style parsing: labels, kinds, faces and indents per list level.
// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

/// One list level's position: (where its text starts, how far its marker
/// hangs before that text), see `list_style_indents`.
pub(super) type ListLevelIndent = Option<(f64, Option<f64>)>;

/// `list_style_indents` by `text:list-style` name.
pub(super) type ListIndentMap = std::collections::HashMap<String, Vec<ListLevelIndent>>;

/// Each `style:font-face` in `xml`: its family by its name.
pub(super) fn font_face_families(xml: &str) -> std::collections::HashMap<String, String> {
    let mut out: std::collections::HashMap<String, String> = Default::default();
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) if e.name().as_ref() == "style:font-face" => {
                if let (Some(n), Some(f)) = (attr_val(&e, "style:name"), attr_val(&e, "svg:font-family")) {
                    out.insert(n, f.trim_matches(|c| c == '\'' || c == '"').to_string());
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

/// A label face the model keeps: not a symbol face. Writer's OpenSymbol
/// and Word's Symbol, Wingdings and Webdings hold their bullets at
/// private-use points the reader already maps to Unicode glyphs
/// (`docx::level_font` leaves the same faces out).
pub(super) fn kept_label_face(face: String) -> Option<String> {
    let lower = face.trim().to_ascii_lowercase();
    let symbol = ["symbol", "wingdings", "webdings", "opensymbol", "starsymbol"].iter().any(|s| lower.starts_with(s));
    (!symbol && !lower.is_empty()).then_some(face)
}

/// Each `text:list-style` in `xml`: the label of each numbered level that
/// has one other than "N." (`style:num-prefix`, `style:num-format` and
/// `style:num-suffix`), by level, 0-based.
pub(super) fn list_style_labels(xml: &str) -> std::collections::HashMap<String, Vec<Option<ListLabel>>> {
    let mut out: std::collections::HashMap<String, Vec<Option<ListLabel>>> = Default::default();
    let mut reader = Reader::from_str(xml);
    let mut current: Option<String> = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.name().as_ref() {
                "text:list-style" => current = attr_val(&e, "style:name"),
                "text:list-level-style-number" => {
                    let (Some(style), Some(level)) = (current.as_ref(), attr_val(&e, "text:level").and_then(|l| l.parse::<usize>().ok())) else { continue };
                    if !(1..=10).contains(&level) {
                        continue;
                    }
                    let format = match attr_val(&e, "style:num-format").as_deref() {
                        Some("a") => NumberFormat::LowerLetter,
                        Some("A") => NumberFormat::UpperLetter,
                        Some("i") => NumberFormat::LowerRoman,
                        Some("I") => NumberFormat::UpperRoman,
                        Some("") | None => NumberFormat::None,
                        _ => NumberFormat::Decimal,
                    };
                    let label = ListLabel {
                        prefix: attr_val(&e, "style:num-prefix").unwrap_or_default(),
                        format,
                        suffix: attr_val(&e, "style:num-suffix").unwrap_or_default(),
                    };
                    let labels = out.entry(style.clone()).or_default();
                    if labels.len() < level {
                        labels.resize(level, None);
                    }
                    labels[level - 1] = (label != ListLabel { suffix: ".".into(), ..Default::default() }).then_some(label);
                }
                _ => {}
            },
            Ok(Event::End(e)) if e.name().as_ref() == "text:list-style" => current = None,
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

/// Each `text:list-style` in `xml`: whether each of its levels is numbered,
/// by level (1-based in the file, 0-based here). LibreOffice names the list
/// styles it writes "WWNum1", "L2"…, so the kind can't be read off the name.
pub(super) fn list_style_kinds(xml: &str) -> std::collections::HashMap<String, Vec<ListKind>> {
    let mut out: std::collections::HashMap<String, Vec<ListKind>> = Default::default();
    let mut reader = Reader::from_str(xml);
    let mut current: Option<String> = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.name().as_ref() {
                "text:list-style" => current = attr_val(&e, "style:name"),
                name @ ("text:list-level-style-number" | "text:list-level-style-bullet" | "text:list-level-style-image") => {
                    let (Some(style), Some(level)) = (current.as_ref(), attr_val(&e, "text:level").and_then(|l| l.parse::<usize>().ok())) else { continue };
                    let kinds = out.entry(style.clone()).or_default();
                    if (1..=10).contains(&level) {
                        if kinds.len() < level {
                            kinds.resize(level, ListKind::Bullet);
                        }
                        // A number level with no digits is still a label
                        // when it has text: Word's "2.1" with no number.
                        let has_text = |a: &str| attr_val(&e, a).is_some_and(|t| !t.is_empty());
                        let numbered = name == "text:list-level-style-number"
                            && (has_text("style:num-format") || has_text("style:num-prefix") || has_text("style:num-suffix"));
                        kinds[level - 1] = if numbered { ListKind::Numbered } else { ListKind::Bullet };
                    }
                }
                _ => {}
            },
            Ok(Event::End(e)) if e.name().as_ref() == "text:list-style" => current = None,
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

/// Each `text:list-style` in `xml`: where each level names its label's
/// face (`LabelFace`), by level, 0-based. The level's own text properties
/// win over its text style's.
pub(super) fn list_style_faces(xml: &str) -> std::collections::HashMap<String, Vec<Option<LabelFace>>> {
    let mut out: std::collections::HashMap<String, Vec<Option<LabelFace>>> = Default::default();
    let mut reader = Reader::from_str(xml);
    let mut current: Option<String> = None;
    let mut level: Option<usize> = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.name().as_ref() {
                "text:list-style" => current = attr_val(&e, "style:name"),
                "text:list-level-style-number" | "text:list-level-style-bullet" | "text:list-level-style-image" => {
                    level = attr_val(&e, "text:level").and_then(|l| l.parse::<usize>().ok()).filter(|l| (1..=10).contains(l));
                    let (Some(style), Some(l)) = (current.as_ref(), level) else { continue };
                    let levels = out.entry(style.clone()).or_default();
                    if levels.len() < l {
                        levels.resize(l, None);
                    }
                    levels[l - 1] = attr_val(&e, "text:style-name").map(LabelFace::Style);
                }
                "style:text-properties" => {
                    let (Some(style), Some(l)) = (current.as_ref(), level) else { continue };
                    let face = attr_val(&e, "style:font-name").or_else(|| attr_val(&e, "fo:font-family"));
                    // An empty level element has no end to close it, so the
                    // level may be one an earlier list style named: this
                    // style may hold fewer.
                    if let (Some(face), Some(slot)) = (face, out.get_mut(style).and_then(|levels| levels.get_mut(l - 1))) {
                        *slot = Some(LabelFace::Own(face));
                    }
                }
                _ => {}
            },
            Ok(Event::End(e)) => match e.name().as_ref() {
                "text:list-style" => current = None,
                "text:list-level-style-number" | "text:list-level-style-bullet" | "text:list-level-style-image" => level = None,
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

/// Each `text:list-style` in `xml`: where each level puts its text, in
/// points from the paragraph's indent (`fo:margin-left` of its
/// label-alignment properties, Word's 0.5in for a first level), by level,
/// 0-based, with how far its marker hangs before that text (the negated
/// `fo:text-indent`, Word's 0.5in for a "1.1" level) where it says.
/// None where a level declares no position.
pub(super) fn list_style_indents(xml: &str) -> ListIndentMap {
    let mut out: ListIndentMap = Default::default();
    let mut reader = Reader::from_str(xml);
    let mut current: Option<String> = None;
    let mut level: Option<usize> = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.name().as_ref() {
                "text:list-style" => current = attr_val(&e, "style:name"),
                "text:list-level-style-number" | "text:list-level-style-bullet" | "text:list-level-style-image" => {
                    level = attr_val(&e, "text:level").and_then(|l| l.parse::<usize>().ok()).filter(|l| (1..=10).contains(l));
                }
                "style:list-level-label-alignment" => {
                    let (Some(style), Some(l)) = (current.as_ref(), level) else { continue };
                    if let Some(margin) = attr_val(&e, "fo:margin-left").and_then(|v| parse_length_pt(&v)) {
                        let levels = out.entry(style.clone()).or_default();
                        if levels.len() < l {
                            levels.resize(l, None);
                        }
                        let hanging = attr_val(&e, "fo:text-indent").and_then(|v| parse_length_pt(&v)).map(|t| (-t).max(0.0));
                        levels[l - 1] = Some((margin, hanging));
                    }
                }
                _ => {}
            },
            Ok(Event::End(e)) if e.name().as_ref() == "text:list-style" => current = None,
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}
