//! odp_text.rs — a text box's paragraph layout in ODF: paragraph styles,
//! lists, and the frame's anchor and padding.
//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The pptx side is `engine/text_xml.rs` (read) and `engine/write.rs`
//! (write). In ODF the same things live in three kinds of automatic style:
//!
//! - a `style:family="paragraph"` style: `fo:text-align`, `fo:margin-left`,
//!   `fo:text-indent`, `fo:margin-top`/`-bottom`;
//! - a `text:list-style`, one level per list depth: a bullet character
//!   (`text:list-level-style-bullet`) or a number format
//!   (`text:list-level-style-number`), and the level's indents. A
//!   paragraph's list level is how deeply its `text:list` elements nest;
//! - a `style:family="graphic"` style on the frame:
//!   `draw:textarea-vertical-align` and `fo:padding-*`. Its own paragraph
//!   properties lie under the paragraph's: Impress keeps a master's there.
//!
//! Lengths are written in points; the odp writer's page is 960 x 540 pt, so
//! one model unit is one point, as for geometry.
//!
//! Not carried: spacing given as a fraction of a line (`Spacing::Lines`),
//! which ODF paragraph margins can't express. It is written as nothing and
//! read back as zero.

use crate::engine::text_body::{Anchor, Autofit, Bullet, Insets, MarkerSize, MarkerStyle, ParaAlign, ParaStyle, Spacing, TextBody};
use crate::odp_looks::{chain, style_key};
use std::collections::HashMap;

fn pt(v: f64) -> String {
    format!("{}pt", (v * 1e4).round() / 1e4)
}

/// One list level's marker and indents.
#[derive(Clone, Debug, PartialEq)]
struct Level {
    level: u8,
    bullet: Bullet,
    margin_left: f64,
    indent: f64,
    marker: MarkerStyle,
    /// The indents add to the paragraph's own, as ODF's older way of
    /// placing a label (`text:space-before`, `text:min-label-width`) does;
    /// otherwise the paragraph's replace them.
    adds: bool,
}

/// The automatic styles a part's text boxes need, named under a prefix in
/// first-use order.
#[derive(Default)]
pub(crate) struct TextStyles {
    prefix: String,
    paras: Vec<ParaStyle>,
    lists: Vec<Vec<Level>>,
    /// The distinct `frame_props`.
    frames: Vec<String>,
}

fn index_of<T: PartialEq + Clone>(list: &mut Vec<T>, item: &T) -> usize {
    match list.iter().position(|x| x == item) {
        Some(i) => i + 1,
        None => {
            list.push(item.clone());
            list.len()
        }
    }
}

/// ODF's `style:num-format`/`num-prefix`/`num-suffix` for a DrawingML
/// auto-number scheme.
fn num_format(scheme: &str) -> (&'static str, &'static str, &'static str) {
    let fmt = if scheme.starts_with("alphaLc") {
        "a"
    } else if scheme.starts_with("alphaUc") {
        "A"
    } else if scheme.starts_with("romanLc") {
        "i"
    } else if scheme.starts_with("romanUc") {
        "I"
    } else {
        "1"
    };
    let (prefix, suffix) = if scheme.ends_with("ParenBoth") {
        ("(", ")")
    } else if scheme.ends_with("ParenR") {
        ("", ")")
    } else if scheme.ends_with("Plain") {
        ("", "")
    } else {
        ("", ".")
    };
    (fmt, prefix, suffix)
}

/// The DrawingML scheme for an ODF number format, the inverse of
/// `num_format` for the schemes it produces.
fn scheme_of(fmt: &str, prefix: &str, suffix: &str) -> String {
    let base = match fmt {
        "a" => "alphaLc",
        "A" => "alphaUc",
        "i" => "romanLc",
        "I" => "romanUc",
        _ => "arabic",
    };
    let tail = match (prefix, suffix) {
        ("(", ")") => "ParenBoth",
        (_, ")") => "ParenR",
        (_, "") => "Plain",
        _ => "Period",
    };
    format!("{base}{tail}")
}

/// What a shape's own element says of the text in it.
#[derive(Default)]
pub(crate) struct ShapeText {
    /// `draw:text-style-name`.
    style: Option<String>,
    /// A drawn shape, not a text box or placeholder (`draw:frame`).
    drawn: bool,
}

impl ShapeText {
    pub(crate) fn of(e: &quick_xml::events::BytesStart) -> Self {
        ShapeText { style: attr(e, "draw:text-style-name"), drawn: e.name().as_ref() != "draw:frame" }
    }
}

/// How a body is placed in its frame, as graphic properties; empty for one
/// that states nothing. A placeholder says it is at the top: unsaid,
/// Impress centres a title and a subtitle.
pub(crate) fn frame_props(body: &TextBody) -> String {
    let mut props = String::new();
    if body.anchor == Anchor::Top && body.insets.is_none() && !body.no_wrap && body.autofit.is_none() && body.placeholder.is_none() {
        return props;
    }
    let va = match body.anchor {
        Anchor::Top => "top",
        Anchor::Middle => "middle",
        Anchor::Bottom => "bottom",
    };
    props.push_str(&format!(" draw:textarea-vertical-align=\"{va}\""));
    if body.no_wrap {
        props.push_str(" draw:auto-grow-width=\"true\" fo:wrap-option=\"no-wrap\"");
    }
    if body.autofit.is_some() {
        props.push_str(" draw:auto-grow-height=\"false\" draw:fit-to-size=\"false\" style:shrink-to-fit=\"true\"");
    }
    if let Some(ins) = body.insets {
        props.push_str(&format!(
            " fo:padding-left=\"{}\" fo:padding-top=\"{}\" fo:padding-right=\"{}\" fo:padding-bottom=\"{}\"",
            pt(crate::odp::page_x(ins.left)),
            pt(crate::odp::page_y(ins.top)),
            pt(crate::odp::page_x(ins.right)),
            pt(crate::odp::page_y(ins.bottom))
        ));
    }
    props
}

impl TextStyles {
    pub(crate) fn new(prefix: &str) -> Self {
        TextStyles { prefix: prefix.to_string(), ..Default::default() }
    }

    fn para_name(&mut self, st: &ParaStyle) -> Option<String> {
        // Level and bullet belong to the list; the rest to the paragraph.
        let key = ParaStyle { level: 0, bullet: Bullet::None, end_run: None, ..st.clone() };
        if key == ParaStyle::default() {
            return None;
        }
        Some(format!("{}P{}", self.prefix, index_of(&mut self.paras, &key)))
    }

    fn list_name(&mut self, levels: Vec<Level>) -> String {
        format!("{}L{}", self.prefix, index_of(&mut self.lists, &levels))
    }

    /// The graphic style for a text frame, when its body states an anchor,
    /// insets, unwrapped lines or shrinking.
    pub(crate) fn frame_name(&mut self, body: &TextBody) -> Option<String> {
        let props = frame_props(body);
        (!props.is_empty()).then(|| format!("{}F{}", self.prefix, index_of(&mut self.frames, &props)))
    }

    /// The `text:p`s (and lists) of a box. `inner[i]` is paragraph `i`'s
    /// already-written content.
    pub(crate) fn paragraphs(&mut self, body: &TextBody, inner: &[String]) -> String {
        let styles: Vec<ParaStyle> = (0..inner.len()).map(|i| body.para(i)).collect();
        let mut out = String::new();
        let mut i = 0;
        while i < inner.len() {
            if styles[i].bullet == Bullet::None {
                out.push_str(&self.p(&styles[i], &inner[i]));
                i += 1;
                continue;
            }
            // A block of consecutive list paragraphs is one list.
            let end = (i..inner.len()).find(|&j| styles[j].bullet == Bullet::None).unwrap_or(inner.len());
            let mut levels: Vec<Level> = Vec::new();
            for st in &styles[i..end] {
                if !levels.iter().any(|l| l.level == st.level) {
                    levels.push(Level {
                        level: st.level,
                        bullet: st.bullet.clone(),
                        margin_left: st.margin_left,
                        indent: st.indent,
                        marker: st.marker.clone(),
                        adds: false,
                    });
                }
            }
            levels.sort_by_key(|l| l.level);
            let name = self.list_name(levels);
            out.push_str(&format!("<text:list text:style-name=\"{name}\">"));
            // item_open[d]: the list at depth d+1 has an open list-item.
            let mut item_open: Vec<bool> = vec![false];
            for j in i..end {
                let target = styles[j].level as usize + 1;
                while item_open.len() > target {
                    if item_open.pop() == Some(true) {
                        out.push_str("</text:list-item>");
                    }
                    out.push_str("</text:list>");
                }
                if item_open.len() == target && item_open.last() == Some(&true) {
                    out.push_str("</text:list-item>");
                    if let Some(open) = item_open.last_mut() {
                        *open = false;
                    }
                }
                while item_open.len() < target {
                    if let Some(open) = item_open.last_mut() {
                        if !*open {
                            out.push_str("<text:list-item>");
                            *open = true;
                        }
                    }
                    out.push_str("<text:list>");
                    item_open.push(false);
                }
                out.push_str("<text:list-item>");
                out.push_str(&self.p(&styles[j], &inner[j]));
                if let Some(open) = item_open.last_mut() {
                    *open = true;
                }
            }
            while let Some(open) = item_open.pop() {
                if open {
                    out.push_str("</text:list-item>");
                }
                out.push_str("</text:list>");
            }
            i = end;
        }
        out
    }

    fn p(&mut self, st: &ParaStyle, inner: &str) -> String {
        match self.para_name(st) {
            Some(n) => format!("<text:p text:style-name=\"{n}\">{inner}</text:p>"),
            None => format!("<text:p>{inner}</text:p>"),
        }
    }

    /// The declarations, for `office:automatic-styles`.
    pub(crate) fn declare(&self) -> String {
        let mut out = String::new();
        for (i, st) in self.paras.iter().enumerate() {
            // The left is said too: unsaid, Impress centres a title.
            let mut props = format!(" fo:text-align=\"{}\"", st.align.to_odf());
            if st.margin_left != 0.0 {
                props.push_str(&format!(" fo:margin-left=\"{}\"", pt(crate::odp::page_x(st.margin_left))));
            }
            if st.indent != 0.0 {
                props.push_str(&format!(" fo:text-indent=\"{}\"", pt(crate::odp::page_x(st.indent))));
            }
            match st.line_spacing {
                Some(Spacing::Lines(f)) => props.push_str(&format!(" fo:line-height=\"{}%\"", (f * 100.0).round())),
                Some(Spacing::Units(u)) if u > 0.0 => props.push_str(&format!(" fo:line-height=\"{}\"", pt(crate::odp::page_x(u)))),
                _ => {}
            }
            if st.font_line {
                props.push_str(" style:font-independent-line-spacing=\"false\"");
            }
            for (attr, sp) in [("fo:margin-top", st.space_before), ("fo:margin-bottom", st.space_after)] {
                if let Spacing::Units(u) = sp {
                    if u != 0.0 {
                        props.push_str(&format!(" {attr}=\"{}\"", pt(crate::odp::page_x(u))));
                    }
                }
            }
            out.push_str(&format!(
                "<style:style style:name=\"{}P{}\" style:family=\"paragraph\"><style:paragraph-properties{props}/></style:style>",
                self.prefix,
                i + 1
            ));
        }
        for (i, levels) in self.lists.iter().enumerate() {
            out.push_str(&format!("<text:list-style style:name=\"{}L{}\">", self.prefix, i + 1));
            for l in levels {
                let props = format!(
                    "<style:list-level-properties text:list-level-position-and-space-mode=\"label-alignment\">\
                     <style:list-level-label-alignment text:label-followed-by=\"listtab\" \
                     fo:margin-left=\"{}\" fo:text-indent=\"{}\"/></style:list-level-properties>",
                    pt(crate::odp::page_x(l.margin_left)),
                    pt(crate::odp::page_x(l.indent))
                );
                let n = l.level + 1;
                // The bullet's own font and colour, and its size relative
                // to the text (ODF has no absolute bullet size: points are
                // written as nothing).
                let mut tp = String::new();
                if let Some(f) = l.marker.font.as_deref() {
                    tp.push_str(&format!(" fo:font-family=\"{}\"", crate::odp::esc(f)));
                }
                if let Some(c) = l.marker.color.as_deref() {
                    tp.push_str(&format!(" fo:color=\"#{c}\""));
                }
                let text_props = if tp.is_empty() { String::new() } else { format!("<style:text-properties{tp}/>") };
                let rel = match l.marker.size {
                    Some(MarkerSize::Relative(f)) => format!(" text:bullet-relative-size=\"{}%\"", (f * 100.0).round()),
                    _ => String::new(),
                };
                match &l.bullet {
                    Bullet::Char(c) => out.push_str(&format!(
                        "<text:list-level-style-bullet text:level=\"{n}\" text:bullet-char=\"{}\"{rel}>{props}{text_props}</text:list-level-style-bullet>",
                        crate::odp::esc(c)
                    )),
                    Bullet::AutoNum { scheme, start } => {
                        let (fmt, prefix, suffix) = num_format(scheme);
                        out.push_str(&format!(
                            "<text:list-level-style-number text:level=\"{n}\" style:num-format=\"{fmt}\" \
                             style:num-prefix=\"{prefix}\" style:num-suffix=\"{suffix}\" text:start-value=\"{start}\">{props}</text:list-level-style-number>"
                        ))
                    }
                    Bullet::None => {}
                }
            }
            out.push_str("</text:list-style>");
        }
        for (i, props) in self.frames.iter().enumerate() {
            // The same again as a presentation style, for a placeholder
            // frame (which Impress reads as one only with such a style).
            for (suffix, family) in [("", "graphic"), ("pr", "presentation")] {
                out.push_str(&format!(
                    "<style:style style:name=\"{}F{}{suffix}\" style:family=\"{family}\"><style:graphic-properties draw:fill=\"none\" draw:stroke=\"none\"{props}/></style:style>",
                    self.prefix,
                    i + 1
                ));
            }
        }
        out
    }
}

// ── Reading ──────────────────────────────────────────────────────────

/// What a paragraph style says, as far as the model carries it.
#[derive(Clone, Debug, Default, PartialEq)]
struct ParaDef {
    /// The parent's key.
    parent: Option<String>,
    align: Option<ParaAlign>,
    margin_left: Option<f64>,
    indent: Option<f64>,
    top: Option<f64>,
    bottom: Option<f64>,
    /// `fo:line-height`: a fraction of single spacing, or an exact pitch
    /// (pt).
    line: Option<Line>,
    /// `style:font-independent-line-spacing`.
    font_independent: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Line {
    Of(f64),
    Exact(f64),
}

impl ParaDef {
    fn read(&mut self, e: &quick_xml::events::BytesStart) {
        self.align = attr(e, "fo:text-align").and_then(|v| ParaAlign::from_odf(&v)).or(self.align);
        self.margin_left = len(e, "fo:margin-left").or(self.margin_left);
        self.indent = len(e, "fo:text-indent").or(self.indent);
        self.top = len(e, "fo:margin-top").or(self.top);
        self.bottom = len(e, "fo:margin-bottom").or(self.bottom);
        self.font_independent = attr(e, "style:font-independent-line-spacing").map(|v| v == "true").or(self.font_independent);
        if let Some(v) = attr(e, "fo:line-height") {
            self.line = match v.trim().strip_suffix('%') {
                Some(p) => crate::engine::file_number(p).map(|p| Line::Of(p / 100.0)),
                None => crate::odp::parse_length_pt(&v).filter(|pt| *pt > 0.0).map(Line::Exact),
            };
        }
    }

    fn over(&mut self, base: &ParaDef) {
        self.align = self.align.or(base.align);
        self.margin_left = self.margin_left.or(base.margin_left);
        self.indent = self.indent.or(base.indent);
        self.top = self.top.or(base.top);
        self.bottom = self.bottom.or(base.bottom);
        self.line = self.line.or(base.line);
        self.font_independent = self.font_independent.or(base.font_independent);
    }
}

/// How a style places a frame's text.
#[derive(Clone, Copy, Debug, Default)]
struct FrameDef {
    anchor: Option<Anchor>,
    /// Left, top, right, bottom (pt).
    pad: [Option<f64>; 4],
    no_wrap: Option<bool>,
    shrinks: Option<bool>,
    /// `draw:textarea-horizontal-align="center"`.
    centres: Option<bool>,
}

impl FrameDef {
    fn read(&mut self, e: &quick_xml::events::BytesStart) {
        self.anchor = attr(e, "draw:textarea-vertical-align")
            .and_then(|v| match v.as_str() {
                "top" => Some(Anchor::Top),
                "middle" => Some(Anchor::Middle),
                "bottom" => Some(Anchor::Bottom),
                _ => None,
            })
            .or(self.anchor);
        for (pad, name) in self.pad.iter_mut().zip(["fo:padding-left", "fo:padding-top", "fo:padding-right", "fo:padding-bottom"]) {
            *pad = len(e, name).or_else(|| len(e, "fo:padding")).or(*pad);
        }
        self.no_wrap = attr(e, "fo:wrap-option").map(|v| v == "no-wrap").or(self.no_wrap);
        self.centres = attr(e, "draw:textarea-horizontal-align").map(|v| v == "center").or(self.centres);
        // LibreOffice says it with an attribute of its own, or a value of
        // ODF's.
        let fit = attr(e, "draw:fit-to-size").map(|v| v == "shrink-to-fit").filter(|on| *on);
        self.shrinks = fit.or_else(|| attr(e, "style:shrink-to-fit").map(|v| v == "true")).or(self.shrinks);
    }

    fn over(&mut self, base: &FrameDef) {
        self.anchor = self.anchor.or(base.anchor);
        for (a, b) in self.pad.iter_mut().zip(base.pad) {
            *a = a.or(b);
        }
        self.no_wrap = self.no_wrap.or(base.no_wrap);
        self.shrinks = self.shrinks.or(base.shrinks);
        self.centres = self.centres.or(base.centres);
    }
}

/// Text-layout styles a document defines, by name.
#[derive(Debug, Default)]
pub(crate) struct TextDefs {
    /// By `odp_looks::style_key`: a paragraph style's, or a frame's for the
    /// paragraphs in it.
    paras: HashMap<String, ParaDef>,
    /// List style → level (0-based) → level definition.
    lists: HashMap<String, HashMap<u8, Level>>,
    /// By key, a graphic or presentation style's.
    frames: HashMap<String, FrameDef>,
    /// Whether Decks wrote the file.
    ours: bool,
}

fn attr(e: &quick_xml::events::BytesStart, name: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.as_ref() == name)
        .and_then(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|v| v.into_owned()))
}

fn len(e: &quick_xml::events::BytesStart, name: &str) -> Option<f64> {
    attr(e, name).and_then(|v| crate::odp::parse_length_pt(&v))
}

impl TextDefs {
    /// For a file Decks wrote (`ours`), or another.
    pub(crate) fn new(ours: bool) -> Self {
        TextDefs { ours, ..Default::default() }
    }

    /// Collect the definitions in one part (`content.xml` or `styles.xml`).
    pub(crate) fn read(&mut self, xml: &str) {
        use quick_xml::events::Event;
        let mut reader = quick_xml::Reader::from_str(xml);
        // The key of the style:style being read, or the list style.
        let mut style: Option<String> = None;
        let mut list: Option<String> = None;
        let mut level: Option<Level> = None;
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.name().as_ref() {
                    "style:style" => {
                        let family = attr(&e, "style:family").unwrap_or_default();
                        style = attr(&e, "style:name")
                            .filter(|_| matches!(family.as_str(), "paragraph" | "graphic" | "presentation"))
                            .map(|n| style_key(&family, &n));
                        if let Some(key) = &style {
                            let parent = attr(&e, "style:parent-style-name").map(|p| style_key(&family, &p));
                            self.paras.insert(key.clone(), ParaDef { parent, ..Default::default() });
                        }
                    }
                    "text:list-style" => list = attr(&e, "style:name"),
                    "style:paragraph-properties" => {
                        if let Some(def) = style.as_ref().and_then(|k| self.paras.get_mut(k)) {
                            def.read(&e);
                        }
                    }
                    "style:graphic-properties" => {
                        if let Some(key) = &style {
                            self.frames.entry(key.clone()).or_default().read(&e);
                        }
                    }
                    tag @ ("text:list-level-style-bullet" | "text:list-level-style-number") if list.is_some() => {
                        let n = attr(&e, "text:level").and_then(|v| v.parse::<u8>().ok()).unwrap_or(1);
                        let bullet = if tag == "text:list-level-style-bullet" {
                            Bullet::Char(attr(&e, "text:bullet-char").unwrap_or_else(|| "•".into()))
                        } else if attr(&e, "style:num-format").is_some_and(|f| f.is_empty()) {
                            // A level of no number: its indents alone.
                            Bullet::None
                        } else {
                            Bullet::AutoNum {
                                scheme: scheme_of(
                                    &attr(&e, "style:num-format").unwrap_or_else(|| "1".into()),
                                    &attr(&e, "style:num-prefix").unwrap_or_default(),
                                    &attr(&e, "style:num-suffix").unwrap_or_default(),
                                ),
                                start: attr(&e, "text:start-value").and_then(|v| v.parse().ok()).unwrap_or(1),
                            }
                        };
                        let marker = MarkerStyle {
                            size: attr(&e, "text:bullet-relative-size")
                                .and_then(|v| crate::engine::file_number(v.trim_end_matches('%')))
                                .map(|p| MarkerSize::Relative(p / 100.0)),
                            ..MarkerStyle::default()
                        };
                        let l = Level { level: n.saturating_sub(1), bullet, margin_left: 0.0, indent: 0.0, marker, adds: false };
                        if let Some(list) = &list {
                            self.lists.entry(list.clone()).or_default().insert(l.level, l.clone());
                        }
                        level = Some(l);
                    }
                    "style:text-properties" if level.is_some() => {
                        if let (Some(list), Some(l)) = (&list, level.as_mut()) {
                            l.marker.font = attr(&e, "fo:font-family")
                                .or_else(|| attr(&e, "style:font-name"))
                                .map(|f| f.trim().trim_matches('\'').to_string())
                                .filter(|f| !f.is_empty());
                            l.marker.color = attr(&e, "fo:color").map(|c| c.trim_start_matches('#').to_lowercase());
                            // Impress's way of saying the marker's size.
                            let size = attr(&e, "fo:font-size").and_then(|v| crate::engine::file_number(v.strip_suffix('%')?));
                            l.marker.size = l.marker.size.take().or(size.map(|p| MarkerSize::Relative(p / 100.0)));
                            self.lists.entry(list.clone()).or_default().insert(l.level, l.clone());
                        }
                    }
                    "style:list-level-properties" => {
                        if let (Some(list), Some(l)) = (&list, level.as_mut()) {
                            let (before, label) = (len(&e, "text:space-before"), len(&e, "text:min-label-width"));
                            if before.is_some() || label.is_some() {
                                let label = label.unwrap_or(0.0);
                                (l.margin_left, l.indent, l.adds) = (before.unwrap_or(0.0) + label, -label, true);
                                self.lists.entry(list.clone()).or_default().insert(l.level, l.clone());
                            }
                        }
                    }
                    "style:list-level-label-alignment" => {
                        if let (Some(list), Some(l)) = (&list, level.as_mut()) {
                            l.margin_left = len(&e, "fo:margin-left").unwrap_or(0.0);
                            l.indent = len(&e, "fo:text-indent").unwrap_or(0.0);
                            l.adds = false;
                            self.lists.entry(list.clone()).or_default().insert(l.level, l.clone());
                        }
                    }
                    _ => {}
                },
                Ok(Event::End(e)) => match e.name().as_ref() {
                    "style:style" => style = None,
                    "text:list-style" => list = None,
                    "text:list-level-style-bullet" | "text:list-level-style-number" => level = None,
                    _ => {}
                },
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
    }

    /// What paragraph style `style` says, then the frame's style `frame`
    /// (its key), each over its parents, at list level `level`.
    fn stated(&self, style: Option<&str>, frame: Option<&str>, level: u8) -> ParaDef {
        let mut out = ParaDef::default();
        let own = style.map(|n| (style_key("paragraph", n), 0));
        for (key, level) in own.into_iter().chain(frame.map(|k| (k.to_string(), level))) {
            for key in chain(key, level, |k| self.paras.get(k).map(|d| d.parent.clone())) {
                out.over(&self.paras[&key]);
            }
        }
        out
    }

    /// A paragraph's style: its paragraph style name, the key of the frame
    /// style it is under, the list style it is in (the outermost
    /// `text:list`'s) and how deep it is (0 = not in a list). `k` scales
    /// points to model units.
    pub(crate) fn para(&self, style: Option<&str>, frame: Option<&str>, list: Option<&str>, depth: usize, k: f64) -> ParaStyle {
        let level = depth.saturating_sub(1).min(8) as u8;
        let d = self.stated(style, frame, level);
        let mut st = ParaStyle {
            level,
            align: d.align.unwrap_or_default(),
            margin_left: d.margin_left.unwrap_or(0.0) * k,
            indent: d.indent.unwrap_or(0.0) * k,
            space_before: Spacing::Units(d.top.unwrap_or(0.0) * k),
            space_after: Spacing::Units(d.bottom.unwrap_or(0.0) * k),
            line_spacing: d.line.map(|l| match l {
                Line::Of(f) => Spacing::Lines(f),
                Line::Exact(pt) => Spacing::Units(pt * k),
            }),
            // Impress's own default; ours is PowerPoint's.
            font_line: !d.font_independent.unwrap_or(self.ours),
            ..ParaStyle::default()
        };
        if depth > 0 {
            if let Some(l) = list.and_then(|n| self.lists.get(n)).and_then(|ls| ls.get(&st.level)) {
                st.bullet = l.bullet.clone();
                st.marker = l.marker.clone();
                if l.adds {
                    st.margin_left += l.margin_left * k;
                    st.indent += l.indent * k;
                }
                // The paragraph's own indents win; the level's apply when
                // it states none.
                if !l.adds && d.margin_left.is_none() {
                    st.margin_left = l.margin_left * k;
                }
                if !l.adds && d.indent.is_none() {
                    st.indent = l.indent * k;
                }
            }
        }
        st
    }

    /// Whether a paragraph style states an alignment.
    pub(crate) fn states_align(&self, style: Option<&str>) -> bool {
        self.stated(style, None, 0).align.is_some()
    }

    /// What the frame style with key `style` says of its text, over its
    /// parents.
    fn frame_def(&self, style: Option<&str>) -> FrameDef {
        let mut def = FrameDef::default();
        for key in style.into_iter().flat_map(|key| chain(key.to_string(), 0, |k| self.paras.get(k).map(|d| d.parent.clone()))) {
            if let Some(f) = self.frames.get(&key) {
                def.over(f);
            }
        }
        def
    }

    /// Adds to `para`, of paragraph style `style`, what is said of the text
    /// by the shape it is in, whose frame style is `frame`.
    pub(crate) fn in_shape(&self, para: &mut ParaStyle, style: Option<&str>, frame: &Option<String>, shape: &ShapeText) {
        let frame = frame.as_deref();
        // It centres its text as a block, unless the paragraph names a side.
        if shape.drawn && self.frame_def(frame).centres == Some(true) && self.stated(style, frame, 0).align.is_none() {
            para.align = ParaAlign::Center;
        }
        // Of its own paragraph style LibreOffice takes only this: the rest
        // is the paragraphs' to say.
        if let Some(own) = shape.style.as_deref().and_then(|n| self.stated(Some(n), None, 0).font_independent) {
            para.font_line = !own;
        }
    }

    /// How the frame style with key `style` places its text: a body with its
    /// anchor, insets, wrapping and shrinking, and no paragraphs yet.
    pub(crate) fn frame(&self, style: Option<&str>, k: (f64, f64)) -> TextBody {
        let def = self.frame_def(style);
        // Unsaid, Impress leaves none. A file of ours that says nothing
        // means the box's own default.
        let p = |i: usize| def.pad[i].unwrap_or(0.0);
        let said = !self.ours || def.pad.iter().any(Option::is_some);
        let insets = said.then(|| Insets { left: p(0) * k.0, top: p(1) * k.1, right: p(2) * k.0, bottom: p(3) * k.1 });
        TextBody {
            anchor: def.anchor.unwrap_or_default(),
            insets,
            // ODF keeps no factor: whoever draws the box works it out.
            autofit: (def.shrinks == Some(true)).then_some(Autofit { font_scale: 1.0, line_reduction: 0.0 }),
            no_wrap: def.no_wrap == Some(true),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bulleted(level: u8, c: &str) -> ParaStyle {
        ParaStyle {
            level,
            bullet: Bullet::Char(c.into()),
            marker: MarkerStyle {
                font: Some("Arial".into()),
                size: Some(MarkerSize::Relative(0.75)),
                color: Some("c00000".into()),
            },
            margin_left: 36.0 * (level as f64 + 1.0),
            indent: -18.0,
            ..Default::default()
        }
    }

    #[test]
    fn nested_levels_become_nested_lists_and_read_back() {
        let body = TextBody {
            paras: vec![
                ParaStyle { align: ParaAlign::Center, ..Default::default() },
                bulleted(0, "•"),
                bulleted(1, "–"),
                bulleted(0, "•"),
            ],
            anchor: Anchor::Middle,
            insets: Some(Insets { left: 9.6, top: 4.8, right: 9.6, bottom: 4.8 }),
            autofit: None,
            placeholder: None,
            placeholder_key: None,
            text_factor: Default::default(),
            frame: None,
            columns: None,
            no_wrap: false,
            grows: false,
            turn: None,
        };
        let mut w = TextStyles::new("T");
        let inner: Vec<String> = ["t", "a", "b", "c"].iter().map(|s| s.to_string()).collect();
        let xml = w.paragraphs(&body, &inner);
        assert_eq!(
            xml,
            "<text:p text:style-name=\"TP1\">t</text:p>\
             <text:list text:style-name=\"TL1\">\
             <text:list-item><text:p text:style-name=\"TP2\">a</text:p>\
             <text:list><text:list-item><text:p text:style-name=\"TP3\">b</text:p></text:list-item></text:list>\
             </text:list-item>\
             <text:list-item><text:p text:style-name=\"TP2\">c</text:p></text:list-item>\
             </text:list>"
        );
        let frame = w.frame_name(&body).expect("a frame style");

        let mut defs = TextDefs::new(true);
        defs.read(&format!("<office:automatic-styles>{}</office:automatic-styles>", w.declare()));
        let got: Vec<ParaStyle> = [(Some("TP1"), None, 0), (Some("TP2"), Some("TL1"), 1), (Some("TP3"), Some("TL1"), 2)]
            .iter()
            .map(|(s, l, d)| defs.para(*s, None, *l, *d, 1.0))
            .collect();
        assert_eq!(got[0].align, ParaAlign::Center);
        assert_eq!(got[1], body.paras[1]);
        assert_eq!(got[2], body.paras[2]);
        let read = defs.frame(Some(&style_key("graphic", &frame)), (1.0, 1.0));
        assert_eq!(read, TextBody { paras: Vec::new(), ..body });
    }

    #[test]
    fn numbering_schemes_round_trip_through_odf_formats() {
        for scheme in ["arabicPeriod", "arabicParenR", "alphaLcParenBoth", "romanUcPeriod", "alphaUcPlain"] {
            let (f, p, s) = num_format(scheme);
            assert_eq!(scheme_of(f, p, s), scheme);
        }
    }

    #[test]
    fn a_plain_body_writes_plain_paragraphs() {
        let mut w = TextStyles::new("T");
        let xml = w.paragraphs(&TextBody::default(), &["a".into(), "b".into()]);
        assert_eq!(xml, "<text:p>a</text:p><text:p>b</text:p>");
        assert_eq!(w.frame_name(&TextBody::default()), None);
        assert_eq!(w.declare(), "");
    }
}
