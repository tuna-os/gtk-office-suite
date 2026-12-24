// SPDX-License-Identifier: GPL-3.0-or-later
//
// docx_numbering.rs — the tab stop a numbering level sets after its label.
//
// A level's `w:pPr/w:tabs` says where the text after the label starts.
// rdocx reads it but gives no getter for it (`NumberingLevel` and
// `ListLevel` carry the indents only), so it is scanned from
// `word/numbering.xml` here.

use quick_xml::events::{BytesStart, Event};
use std::collections::HashMap;
use suite_common_core::zip_guard::{BoundedArchive, ZipBudget};

/// Each list level's own tab stop, in points from the paragraph's left
/// edge.
#[derive(Default)]
pub(crate) struct LevelTabs {
    /// By abstract definition id and level.
    definitions: HashMap<(u32, u32), f64>,
    /// List instance id to its abstract definition's.
    instances: HashMap<u32, u32>,
    /// The levels an instance replaces (a `w:lvlOverride` holding a
    /// `w:lvl`), by instance id and level: the replacement's stop, `None`
    /// where it has none.
    replaced: HashMap<(u32, u32), Option<f64>>,
}

impl LevelTabs {
    /// The stops of the file at `path`; none when it has no numbering part
    /// or one that cannot be read.
    pub(crate) fn read(path: &str) -> Self {
        std::fs::File::open(path)
            .ok()
            .and_then(|f| zip::ZipArchive::new(f).ok())
            .map(|mut zip| zip.optional_part_to_string("word/numbering.xml", &mut ZipBudget::default()))
            .and_then(|xml| Self::scan(&xml).ok())
            .unwrap_or_default()
    }

    /// The stop of level `level` of list instance `num_id`: its
    /// replacement's, else its definition's.
    pub(crate) fn stop_pt(&self, num_id: u32, level: u32) -> Option<f64> {
        if let Some(own) = self.replaced.get(&(num_id, level)) {
            return *own;
        }
        self.definitions.get(&(*self.instances.get(&num_id)?, level)).copied()
    }

    fn scan(xml: &str) -> Result<Self, quick_xml::Error> {
        let mut reader = quick_xml::Reader::from_str(xml);
        let mut out = Self::default();
        // The definition, instance and replaced level the scan is inside.
        let (mut definition, mut instance, mut replacing) = (None, None, None);
        // The level it is inside, and the stop found there so far.
        let mut level: Option<(u32, Option<f64>)> = None;
        // Inside a tracked change's old properties, which are not the level's.
        let mut in_change = false;
        loop {
            let event = reader.read_event()?;
            match &event {
                Event::Eof => return Ok(out),
                Event::Start(e) => match e.name().as_ref() {
                    "w:abstractNum" => definition = number(e, "w:abstractNumId"),
                    "w:num" => instance = number(e, "w:numId"),
                    "w:lvlOverride" => replacing = number(e, "w:ilvl"),
                    "w:lvl" => level = number(e, "w:ilvl").map(|l| (l, None)),
                    "w:pPrChange" => in_change = true,
                    _ => {}
                },
                Event::End(e) => match e.name().as_ref() {
                    "w:abstractNum" => definition = None,
                    "w:num" => instance = None,
                    "w:lvlOverride" => replacing = None,
                    "w:pPrChange" => in_change = false,
                    "w:lvl" => {
                        let Some((own, stop)) = level.take() else { continue };
                        if let (Some(num), Some(l)) = (instance, replacing) {
                            out.replaced.insert((num, l), stop);
                        } else if let (Some(def), Some(stop)) = (definition, stop) {
                            out.definitions.insert((def, own), stop);
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
            if let Event::Start(e) | Event::Empty(e) = &event {
                match (e.name().as_ref(), &mut level) {
                    ("w:abstractNumId", None) => {
                        if let (Some(num), Some(def)) = (instance, number(e, "w:val")) {
                            out.instances.insert(num, def);
                        }
                    }
                    ("w:tab", Some((_, stop))) if !in_change && attr(e, "w:val").as_deref() != Some("clear") => {
                        *stop = attr(e, "w:pos").and_then(|v| v.trim().parse::<f64>().ok()).map(|twips| twips / 20.0);
                    }
                    _ => {}
                }
            }
        }
    }
}

fn attr(e: &BytesStart<'_>, key: &str) -> Option<String> {
    e.attributes().with_checks(false).flatten().find(|a| a.key.as_ref() == key).map(|a| a.value.to_string())
}

fn number(e: &BytesStart<'_>, key: &str) -> Option<u32> {
    attr(e, key)?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An instance's own level wins over its definition's, one without a
    /// stop too; a start override alone replaces nothing.
    #[test]
    fn a_levels_tab_follows_its_instance() {
        let tab = |pos: u32| format!("<w:pPr><w:tabs><w:tab w:val=\"num\" w:pos=\"{pos}\"/></w:tabs></w:pPr>");
        let xml = format!(
            "<w:numbering><w:abstractNum w:abstractNumId=\"7\"><w:lvl w:ilvl=\"0\">{}</w:lvl><w:lvl w:ilvl=\"1\">{}</w:lvl><w:lvl w:ilvl=\"2\"/></w:abstractNum>\
             <w:num w:numId=\"1\"><w:abstractNumId w:val=\"7\"/></w:num>\
             <w:num w:numId=\"2\"><w:abstractNumId w:val=\"7\"/>\
             <w:lvlOverride w:ilvl=\"0\"><w:startOverride w:val=\"3\"/><w:lvl w:ilvl=\"0\">{}</w:lvl></w:lvlOverride>\
             <w:lvlOverride w:ilvl=\"1\"><w:lvl w:ilvl=\"1\"><w:start w:val=\"1\"/></w:lvl></w:lvlOverride></w:num>\
             <w:num w:numId=\"3\"><w:abstractNumId w:val=\"7\"/><w:lvlOverride w:ilvl=\"0\"><w:startOverride w:val=\"3\"/></w:lvlOverride></w:num></w:numbering>",
            tab(360),
            tab(720),
            tab(380),
        );
        let tabs = LevelTabs::scan(&xml).unwrap();
        let of = |num| [0, 1, 2].map(|l| tabs.stop_pt(num, l));
        assert_eq!(of(1), [Some(18.0), Some(36.0), None]);
        assert_eq!(of(2), [Some(19.0), None, None]);
        assert_eq!(of(3), [Some(18.0), Some(36.0), None]);
        assert_eq!(of(4), [None; 3]);
    }
}
