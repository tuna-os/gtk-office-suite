//! odp_looks.rs — the look an odp's styles give text, and which style wins.
//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! A run's look is said in up to four places: its span's `text` style, its
//! paragraph's `paragraph` style, its frame's `graphic` or `presentation`
//! style, and the document's default graphic style, each inheriting through
//! `style:parent-style-name`. The nearest statement wins.
//!
//! A deck converted from another format states everything on spans. One
//! made in Impress states next to nothing there: a title is 44 pt and
//! centred because its frame's style descends from the master's
//! `Default-title`, and an outline's second level is 28 pt because of
//! `Default-outline2`, which nothing in `content.xml` names.

use std::collections::HashMap;

use quick_xml::events::{BytesStart, Event};
use suite_common_core::document::{RunStyle, VertAlign};

use crate::odp::{attr_of as attr, parse_length_pt};

/// The most parents a style is followed through, for ones that name each
/// other.
const MAX_PARENTS: usize = 16;

/// Two families may use one name, so a style is kept under both.
pub(crate) fn style_key(family: &str, name: &str) -> String {
    format!("{family}:{name}")
}

/// The key of the style a shape or frame is drawn with: its graphic style,
/// or a placeholder's presentation one.
pub(crate) fn frame_key(e: &BytesStart) -> Option<String> {
    attr(e, "draw:style-name")
        .map(|n| style_key("graphic", &n))
        .or_else(|| attr(e, "presentation:style-name").map(|n| style_key("presentation", &n)))
}

/// The style list level `level` (0-based) takes in an outline whose style
/// chain has reached `key`: Impress keeps one per level, `Default-outline1`
/// to `9`, and a frame descends from the first.
fn outline_key(key: &str, level: u8) -> Option<String> {
    let base = key.strip_prefix("presentation:")?.strip_suffix("-outline1")?;
    (level > 0).then(|| style_key("presentation", &format!("{base}-outline{}", level + 1)))
}

/// Style `key` and its parents, nearest first, for a paragraph at list
/// level `level`. `parent_of` is `None` for a style there isn't.
pub(crate) fn chain(key: String, level: u8, parent_of: impl Fn(&str) -> Option<Option<String>>) -> Vec<String> {
    let (mut out, mut next, mut level) = (Vec::new(), Some(key), level);
    while let Some(mut key) = next.take().filter(|_| out.len() < MAX_PARENTS) {
        // Its parents are the levels above it: taken once.
        if let Some(own) = outline_key(&key, level).filter(|k| parent_of(k).is_some()) {
            (key, level) = (own, 0);
        }
        let Some(parent) = parent_of(&key) else { break };
        out.push(key);
        next = parent;
    }
    out
}

/// What a style says of text, each only where stated.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TextProps {
    pub size_hp: Option<u16>,
    pub size_cpt: Option<u32>,
    pub color: Option<String>,
    /// The colour is the reader's choice (`style:use-window-font-color`),
    /// whatever an ancestor names.
    pub auto_color: bool,
    pub font: Option<String>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    /// `fo:background-color`; the inner `None` is a stated "transparent".
    pub highlight: Option<Option<String>>,
    pub caps: Option<bool>,
    pub small_caps: Option<bool>,
    /// The inner `None` is a stated "on the line".
    pub position: Option<Option<VertAlign>>,
    /// `fo:letter-spacing`, in hundredths of a point.
    pub spacing_cpt: Option<i32>,
}

impl TextProps {
    /// Take one `style:text-properties` over what is already here.
    pub(crate) fn read(&mut self, e: &BytesStart) {
        if let Some(pt) = attr(e, "fo:font-size").and_then(|v| parse_length_pt(&v)).filter(|pt| *pt > 0.0) {
            self.size_hp = Some((pt * 2.0).round() as u16);
            let cpt = (pt * 100.0).round() as u32;
            self.size_cpt = (!cpt.is_multiple_of(50)).then_some(cpt);
        }
        if let Some(c) = attr(e, "fo:color").as_deref().and_then(crate::odp_graphics::color) {
            self.color = Some(c.to_hex().to_lowercase());
        }
        if attr(e, "style:use-window-font-color").as_deref() == Some("true") {
            (self.color, self.auto_color) = (None, true);
        }
        let font = attr(e, "fo:font-family").or_else(|| attr(e, "style:font-name"));
        if let Some(f) = font.map(|f| f.trim().trim_matches('\'').to_string()).filter(|f| !f.is_empty()) {
            self.font = Some(f);
        }
        self.bold = attr(e, "fo:font-weight").map(|v| v == "bold" || v.parse::<u16>().is_ok_and(|w| w >= 600)).or(self.bold);
        self.italic = attr(e, "fo:font-style").map(|v| v == "italic" || v == "oblique").or(self.italic);
        self.underline = attr(e, "style:text-underline-style").map(|v| v != "none").or(self.underline);
        self.strike = attr(e, "style:text-line-through-style").map(|v| v != "none").or(self.strike);
        if let Some(v) = attr(e, "fo:background-color") {
            self.highlight = Some(crate::odp_graphics::color(&v).map(|c| c.to_hex().to_lowercase()));
        }
        self.caps = attr(e, "fo:text-transform").map(|v| v == "uppercase").or(self.caps);
        self.small_caps = attr(e, "fo:font-variant").map(|v| v == "small-caps").or(self.small_caps);
        if let Some(v) = attr(e, "style:text-position") {
            // "super 58%", "33% 58%", "-8%", or "0% 100%" for none.
            let shift = v.split_whitespace().next().unwrap_or_default();
            self.position = Some(match shift.trim_end_matches('%').parse::<f64>() {
                _ if shift == "super" => Some(VertAlign::Superscript),
                _ if shift == "sub" => Some(VertAlign::Subscript),
                Ok(p) if p > 0.0 => Some(VertAlign::Superscript),
                Ok(p) if p < 0.0 => Some(VertAlign::Subscript),
                _ => None,
            });
        }
        if let Some(v) = attr(e, "fo:letter-spacing") {
            self.spacing_cpt = Some(parse_length_pt(&v).map_or(0, |pt| (pt * 100.0).round() as i32));
        }
    }

    /// Fill what this leaves unsaid from `base`.
    pub(crate) fn over(&mut self, base: &TextProps) {
        if self.size_hp.is_none() {
            (self.size_hp, self.size_cpt) = (base.size_hp, base.size_cpt);
        }
        if self.color.is_none() && !self.auto_color {
            (self.color, self.auto_color) = (base.color.clone(), base.auto_color);
        }
        self.font = self.font.take().or_else(|| base.font.clone());
        self.bold = self.bold.or(base.bold);
        self.italic = self.italic.or(base.italic);
        self.underline = self.underline.or(base.underline);
        self.strike = self.strike.or(base.strike);
        self.highlight = self.highlight.take().or_else(|| base.highlight.clone());
        self.caps = self.caps.or(base.caps);
        self.small_caps = self.small_caps.or(base.small_caps);
        self.position = self.position.or(base.position);
        self.spacing_cpt = self.spacing_cpt.or(base.spacing_cpt);
    }

    /// Put these under a run's own `style`. `said` is what its span states:
    /// a span may say "not bold", which `RunStyle` can't tell from silence.
    pub(crate) fn under(&self, style: &mut RunStyle, said: Option<&TextProps>) {
        if style.font_size_hp.is_none() {
            (style.font_size_hp, style.font_size_cpt) = (self.size_hp, self.size_cpt);
        }
        style.color = style.color.take().or_else(|| self.color.clone());
        style.font_family = style.font_family.take().or_else(|| self.font.clone());
        style.bold = said.and_then(|s| s.bold).or(self.bold).unwrap_or(style.bold);
        style.italic = said.and_then(|s| s.italic).or(self.italic).unwrap_or(style.italic);
        style.underline = said.and_then(|s| s.underline).or(self.underline).unwrap_or(style.underline);
        style.strikethrough = said.and_then(|s| s.strike).or(self.strike).unwrap_or(style.strikethrough);
        style.caps = said.and_then(|s| s.caps).or(self.caps).unwrap_or(style.caps);
        style.small_caps = said.and_then(|s| s.small_caps).or(self.small_caps).unwrap_or(style.small_caps);
        if let Some(color) = self.highlight.clone().filter(|_| said.is_none_or(|s| s.highlight.is_none())) {
            (style.highlight, style.highlight_color) = (color.is_some(), color);
        }
        if let Some(position) = self.position.filter(|_| said.is_none_or(|s| s.position.is_none())) {
            style.vert_align = position;
        }
    }

    fn run_style(self) -> RunStyle {
        let highlight_color = self.highlight.flatten();
        RunStyle {
            bold: self.bold == Some(true),
            italic: self.italic == Some(true),
            underline: self.underline == Some(true),
            strikethrough: self.strike == Some(true),
            caps: self.caps == Some(true),
            small_caps: self.small_caps == Some(true),
            highlight: highlight_color.is_some(),
            highlight_color,
            font_family: self.font,
            font_size_hp: self.size_hp,
            font_size_cpt: self.size_cpt,
            color: self.color,
            vert_align: self.position.flatten(),
            letter_spacing_cpt: self.spacing_cpt.filter(|s| *s != 0),
            ..Default::default()
        }
    }
}

/// Where a run is: the styles its look comes from, nearest first.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Place<'a> {
    pub span: Option<&'a str>,
    pub paragraph: Option<&'a str>,
    /// The frame's [`frame_key`].
    pub frame: Option<&'a str>,
    /// The paragraph's list level, 0-based.
    pub level: u8,
}

/// The text looks of an odp package (content.xml and styles.xml both read
/// in).
#[derive(Debug, Default)]
pub(crate) struct TextLooks {
    /// By [`style_key`]: the parent's key, and what the style says.
    styles: HashMap<String, (Option<String>, TextProps)>,
    /// What drawn text is when nothing says.
    default: TextProps,
}

impl TextLooks {
    /// Collect a part's styles. `defaults` is off for a file Decks wrote,
    /// whose runs state what isn't the document's own font and size.
    pub(crate) fn read(&mut self, xml: &str, defaults: bool) {
        let mut reader = quick_xml::Reader::from_str(xml);
        let mut cur: Option<String> = None;
        let mut default = false;
        // A list style may sit inside a frame's: the looks in it are its
        // markers'.
        let mut in_list = false;
        while let Ok(event) = reader.read_event() {
            match &event {
                Event::Start(e) | Event::Empty(e) => match e.name().as_ref() {
                    "style:style" => {
                        cur = None;
                        let family = attr(e, "style:family").unwrap_or_default();
                        if !matches!(family.as_str(), "text" | "paragraph" | "graphic" | "presentation") {
                            continue;
                        }
                        let Some(name) = attr(e, "style:name") else { continue };
                        let key = style_key(&family, &name);
                        let parent = attr(e, "style:parent-style-name").map(|p| style_key(&family, &p));
                        self.styles.insert(key.clone(), (parent, TextProps::default()));
                        cur = Some(key);
                    }
                    "style:default-style" => default = defaults && attr(e, "style:family").as_deref() == Some("graphic"),
                    "text:list-style" => in_list = matches!(event, Event::Start(_)),
                    "style:text-properties" if !in_list => {
                        if let Some((_, props)) = cur.as_ref().and_then(|k| self.styles.get_mut(k)) {
                            props.read(e);
                        } else if default {
                            self.default.read(e);
                            // The master carries the document's font.
                            self.default.font = None;
                        }
                    }
                    _ => {}
                },
                Event::End(e) => match e.name().as_ref() {
                    "text:list-style" => in_list = false,
                    "style:style" => cur = None,
                    "style:default-style" => default = false,
                    _ => {}
                },
                Event::Eof => break,
                _ => {}
            }
        }
    }

    /// Fill what `out` leaves unsaid from style `key` and its parents.
    fn fill(&self, out: &mut TextProps, key: String, level: u8) {
        for key in chain(key, level, |k| self.styles.get(k).map(|(parent, _)| parent.clone())) {
            out.over(&self.styles[&key].1);
        }
    }

    /// The look of a run at `at`.
    pub(crate) fn run(&self, at: Place) -> RunStyle {
        let mut out = TextProps::default();
        for key in [at.span.map(|n| style_key("text", n)), at.paragraph.map(|n| style_key("paragraph", n))].into_iter().flatten() {
            self.fill(&mut out, key, 0);
        }
        if let Some(frame) = at.frame {
            self.fill(&mut out, frame.to_string(), at.level);
            out.over(&self.default);
        }
        out.run_style()
    }
}

/// `xml` with every `style:font-name` that names a declared face
/// (`style:font-face`) naming the face's family instead. LibreOffice numbers
/// a face when two of one family differ ("Calibri1"), and no such font
/// exists.
pub(crate) fn with_font_families(xml: String) -> String {
    let mut faces: Vec<(String, String)> = Vec::new();
    let mut reader = quick_xml::Reader::from_str(&xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.name().as_ref() {
                "style:font-face" => {
                    let family = attr(&e, "svg:font-family").unwrap_or_default();
                    let family = family.split(',').next().unwrap_or_default().trim().trim_matches(['\'', '"']).to_string();
                    if let Some(name) = attr(&e, "style:name").filter(|n| *n != family && !family.is_empty()) {
                        faces.push((name, family));
                    }
                }
                // The declarations come before any style.
                "office:styles" | "office:automatic-styles" | "office:body" => break,
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    let said = |font: &str| format!("style:font-name=\"{}\"", crate::odp::esc(font));
    faces.into_iter().fold(xml, |xml, (name, family)| xml.replace(&said(&name), &said(&family)))
}
