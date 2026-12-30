// sections.rs — documents whose parts have different pages (LET-005S).
// SPDX-License-Identifier: GPL-3.0-or-later
//
// A report with a landscape appendix, a two-column middle or a part with
// its own header is several sections: runs of whole paragraphs, each with
// its own page size, margins, columns, header and footer. Word stores each
// section's properties in a `w:sectPr` at its end; ODF names a master page
// on the paragraph that starts it. Here they are `Document::sections`.
//
// The contract:
//
// - `sections` is empty for a document of one section (every document
//   before LET-005S, and every file without a section break): its page is
//   `Document::page`, its header and footer the document's. Nothing about
//   such a document changes, so a single-section file saves byte for byte
//   as it did.
// - Otherwise the sections' ranges start at paragraph 0, follow one
//   another without gaps and end at the last paragraph; none is empty, no
//   two share an id, and none starts inside a table (a table never splits
//   across a section break). `Document::page` mirrors the first section's
//   geometry, so whatever reads "the page" reads the first page's.
// - A section's `header`/`footer` of `None` continues the one before it
//   (Word's "link to previous"); the first section's falls back to the
//   document's own (`Document::header`, its pictures and alignment).
//   `Some("")` is a section with no header. Pictures make a story the
//   section's own too: `None` with pictures reads as "" (`own_story`).
// - Ids are stable: an id is never given again once used
//   (`Document::next_section_id`), and an undo puts the vector back
//   verbatim (`edit::apply`).
// - Paragraph edits keep the sections following them (`splice`): text
//   inserted inside a section stays in it; deleting the break between two
//   sections' paragraphs joins them, the earlier one's page winning.

use serde::{Deserialize, Serialize};

use crate::edit::{self, Op};
use crate::model::{Document, HfLine, PageGeometry, Run};

/// Paragraphs `start..end` of the document (indexes into
/// `Document::paragraphs`, end exclusive).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParagraphRange {
    pub start: usize,
    pub end: usize,
}

impl ParagraphRange {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }

    pub fn contains(&self, para: usize) -> bool {
        (self.start..self.end).contains(&para)
    }
}

/// One section: its paragraphs, its page, and its own header and footer
/// text (`None` continues the section before's, see `own_story`), pictures,
/// and each line of the text
/// (`Document::header_lines`' like, empty where the file keeps none).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DocSection {
    pub id: u32,
    pub range: ParagraphRange,
    pub geometry: PageGeometry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footer: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub header_lines: Vec<HfLine>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub footer_lines: Vec<HfLine>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub header_pictures: Vec<Run>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub footer_pictures: Vec<Run>,
}

/// Whether `sections` is a valid section list for `doc`'s paragraphs (see
/// the contract above). An empty list always is.
pub fn is_valid(doc: &Document, sections: &[DocSection]) -> bool {
    if sections.is_empty() {
        return true;
    }
    let mut at = 0;
    let mut ids = std::collections::HashSet::new();
    for s in sections {
        if s.range.start != at || s.range.is_empty() || !ids.insert(s.id) {
            return false;
        }
        if at > 0 && in_table(doc, at) {
            return false;
        }
        at = s.range.end;
    }
    at == doc.paragraphs.len()
}

/// Whether paragraph `para` continues the table the paragraph before it
/// is in: a section cannot start there.
fn in_table(doc: &Document, para: usize) -> bool {
    let table = |i: usize| doc.paragraphs.get(i).and_then(|p| p.style.table_cell).map(|c| c.table);
    para > 0 && table(para).is_some() && table(para) == table(para - 1)
}

/// Where a section that would start at `para` starts: there, or at the
/// first row of the table `para` is inside.
fn outside_table(doc: &Document, mut para: usize) -> usize {
    while in_table(doc, para) {
        para -= 1;
    }
    para
}

/// The index into `doc.sections` of the section holding paragraph `para`
/// (0 for a document of one section).
pub fn section_of(doc: &Document, para: usize) -> usize {
    doc.sections.iter().position(|s| s.range.contains(para)).unwrap_or_else(|| doc.sections.len().saturating_sub(1))
}

/// The page of the section holding paragraph `para`: the section's, or
/// for a document of one section its page (`None`: the application's).
pub fn page_at(doc: &Document, para: usize) -> Option<PageGeometry> {
    match doc.sections.get(section_of(doc, para)) {
        Some(s) => Some(s.geometry),
        None => doc.page,
    }
}

/// The sections as layout runs them: each one's paragraphs and page. A
/// document of one section is one run over every paragraph on its own page
/// or `default_page`.
pub fn runs(doc: &Document, default_page: PageGeometry) -> Vec<(ParagraphRange, PageGeometry)> {
    if doc.sections.is_empty() {
        return vec![(ParagraphRange::new(0, doc.paragraphs.len()), doc.page.unwrap_or(default_page))];
    }
    doc.sections.iter().map(|s| (s.range, s.geometry)).collect()
}

/// Section `s`'s own header (`header`) or footer text, "" for one that is
/// pictures alone, or `None` when it continues the one before. Its text,
/// lines and pictures all go by this.
pub fn own_story(s: &DocSection, header: bool) -> Option<&str> {
    let (text, pictures) = if header { (&s.header, &s.header_pictures) } else { (&s.footer, &s.footer_pictures) };
    text.as_deref().or((!pictures.is_empty()).then_some(""))
}

/// The section whose own header or footer shows on section `k`'s pages;
/// `None` for the document's.
fn owner(doc: &Document, k: usize, header: bool) -> Option<&DocSection> {
    let upto = (k + 1).min(doc.sections.len());
    doc.sections[..upto].iter().rev().find(|s| own_story(s, header).is_some())
}

/// The header text on section `k`'s pages, and whether it is the
/// document's own (`Document::header`).
pub fn header(doc: &Document, k: usize) -> (Option<&str>, bool) {
    owner(doc, k, true).map_or((doc.header.as_deref(), true), |s| (own_story(s, true), false))
}

/// The footer text on section `k`'s pages, and whether it is the
/// document's own.
pub fn footer(doc: &Document, k: usize) -> (Option<&str>, bool) {
    owner(doc, k, false).map_or((doc.footer.as_deref(), true), |s| (own_story(s, false), false))
}

/// The lines of the header (`header`) or footer text on section `k`'s
/// pages: those of the section whose own text shows there, or the
/// document's.
pub fn lines(doc: &Document, k: usize, header: bool) -> &[HfLine] {
    match owner(doc, k, header) {
        Some(s) if header => &s.header_lines,
        Some(s) => &s.footer_lines,
        None if header => &doc.header_lines,
        None => &doc.footer_lines,
    }
}

/// The pictures of the header (`header`) or footer on section `k`'s pages:
/// those of the section whose own story shows there, or the document's.
pub fn pictures(doc: &Document, k: usize, header: bool) -> &[Run] {
    match owner(doc, k, header) {
        Some(s) if header => &s.header_pictures,
        Some(s) => &s.footer_pictures,
        None if header => &doc.header_pictures,
        None => &doc.footer_pictures,
    }
}

/// Follow a change to the paragraph list: paragraphs `at..at + removed`
/// replaced by `inserted` new ones (`edit::apply` calls it for every op
/// that adds or removes paragraphs). Sections after the change move with
/// it; one that started inside the replaced paragraphs, after the first,
/// joins the section before it (its break was deleted); sections left
/// without paragraphs go, and a break that would fall inside a table moves
/// to the table's first row.
pub(crate) fn splice(doc: &mut Document, at: usize, removed: usize, inserted: usize) {
    if doc.sections.is_empty() {
        return;
    }
    let starts: Vec<(usize, usize)> = doc
        .sections
        .iter()
        .enumerate()
        .filter_map(|(k, s)| {
            let start = s.range.start;
            if k == 0 {
                Some((k, 0))
            } else if start <= at {
                Some((k, start))
            } else if start < at + removed {
                None
            } else {
                Some((k, start - removed + inserted))
            }
        })
        .collect();
    rebuild(doc, starts);
}

/// Make `doc.sections` the sections `starts` names — (index into the
/// current sections, new first paragraph), in order — dropping empty ones
/// and moving breaks out of tables.
fn rebuild(doc: &mut Document, mut starts: Vec<(usize, usize)>) {
    let n = doc.paragraphs.len();
    let mut floor = 0;
    for (_, start) in starts.iter_mut() {
        *start = outside_table(doc, (*start).min(n)).max(floor);
        floor = *start;
    }
    let old = std::mem::take(&mut doc.sections);
    let mut out: Vec<DocSection> = Vec::with_capacity(starts.len());
    for (i, &(k, start)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(n, |next| next.1);
        if end <= start {
            continue;
        }
        let mut s = old[k].clone();
        s.range = ParagraphRange::new(start, end);
        out.push(s);
    }
    if let Some(first) = out.first_mut() {
        first.range.start = 0;
    }
    doc.sections = out;
}

/// The id the next new section takes: never one a section had before.
fn next_id(doc: &Document, sections: &[DocSection]) -> u32 {
    sections.iter().map(|s| s.id + 1).max().unwrap_or(0).max(doc.next_section_id)
}

/// The ops for Insert ▸ Section Break at sequence offset `at`: the
/// paragraph holding `at` splits there (at its start it does not; the
/// break goes before it), and a new section starts with the paragraph
/// after the split, on the page of the section it splits, continuing that
/// section's header and footer. Inside a table the break goes before the
/// table: rows never split across sections. A document of one section
/// becomes two, the first on its page or `default_page` (the application's,
/// for a document with none). `None` where no break can go: the start of
/// the document, or where a section already starts.
pub fn insert_break(doc: &Document, at: usize, default_page: PageGeometry) -> Option<Vec<Op>> {
    let (pi, po) = edit::locate(doc, at)?;
    let (split, start) = match doc.paragraphs[pi].style.table_cell {
        Some(cell) => (false, doc.table_paragraph_range(cell.table)?.0),
        None if po == 0 => (false, pi),
        None => (true, pi + 1),
    };
    if start == 0 {
        return None;
    }
    let mut ops = Vec::new();
    let mut after = doc.clone();
    if split {
        let op = edit::typing(doc, at, "\n")?;
        edit::apply(&mut after, &op).ok()?;
        ops.push(op);
    }
    let mut sections = if after.sections.is_empty() {
        vec![DocSection {
            id: after.next_section_id,
            range: ParagraphRange::new(0, after.paragraphs.len()),
            geometry: after.page.unwrap_or(default_page),
            header: None,
            footer: None,
            header_lines: Vec::new(),
            footer_lines: Vec::new(),
            header_pictures: Vec::new(),
            footer_pictures: Vec::new(),
        }]
    } else {
        after.sections.clone()
    };
    let k = sections.iter().position(|s| s.range.contains(start))?;
    if sections[k].range.start == start {
        return None;
    }
    let new = DocSection {
        id: next_id(&after, &sections),
        range: ParagraphRange::new(start, sections[k].range.end),
        geometry: sections[k].geometry,
        header: None,
        footer: None,
        header_lines: Vec::new(),
        footer_lines: Vec::new(),
        header_pictures: Vec::new(),
        footer_pictures: Vec::new(),
    };
    sections[k].range.end = start;
    sections.insert(k + 1, new);
    ops.push(Op::SetSections { sections });
    Some(ops)
}

/// The ops that take out the break before section `index` (1 or more):
/// its paragraphs join the section before, which keeps its own page,
/// header and footer. No text changes; one undo puts the break back, id
/// and all.
pub fn remove_break(doc: &Document, index: usize) -> Option<Vec<Op>> {
    if index == 0 || index >= doc.sections.len() {
        return None;
    }
    let mut sections = doc.sections.clone();
    let gone = sections.remove(index);
    sections[index - 1].range.end = gone.range.end;
    Some(vec![Op::SetSections { sections }])
}

/// The MIME type of the section breaks a Letters copy carries beside its
/// suite fragment (`fragment::MIME`), as JSON of `Vec<CarriedBreak>`. Only
/// Letters reads it; the fragment itself stays the suite's shared format.
pub const CLIPBOARD_MIME: &str = "application/x-tunaos-letters-sections+json";

/// A section break inside copied content: it comes before copied
/// paragraph `at` (1 or more), and the section it ends had this page,
/// header and footer. As in Word, a break carries the properties of the
/// section it ends: pasted, it gives them to the text before it, and the
/// text after the last one keeps the section it was pasted into.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CarriedBreak {
    pub at: usize,
    pub geometry: PageGeometry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footer: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub header_lines: Vec<HfLine>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub footer_lines: Vec<HfLine>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub header_pictures: Vec<Run>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub footer_pictures: Vec<Run>,
}

/// The section breaks inside `start..end` (sequence offsets) of `doc`, as
/// a copy of that range carries them: `at` counts the copied paragraphs
/// (`edit::slice`), the first being the one holding `start`.
pub fn carried(doc: &Document, start: usize, end: usize) -> Vec<CarriedBreak> {
    let (Some((first, _)), Some((last, _))) = (edit::locate(doc, start), edit::locate(doc, end)) else { return Vec::new() };
    doc.sections
        .windows(2)
        .filter(|pair| (first + 1..=last).contains(&pair[1].range.start))
        .map(|pair| CarriedBreak {
            at: pair[1].range.start - first,
            geometry: pair[0].geometry,
            header: pair[0].header.clone(),
            footer: pair[0].footer.clone(),
            header_lines: pair[0].header_lines.clone(),
            footer_lines: pair[0].footer_lines.clone(),
            header_pictures: pair[0].header_pictures.clone(),
            footer_pictures: pair[0].footer_pictures.clone(),
        })
        .collect()
}

/// The `SetSections` that puts copied section breaks back when `content`
/// is pasted at sequence offset `at` of `doc` (as `Op::Insert` inserts it;
/// `doc` is the document before the insert). Each break splits the
/// section it lands in: the part before it is a new section with the
/// break's page, header and footer; the part after keeps the section's
/// own, and its id. A break that would land inside a table goes before
/// it. `None` with no break to put back, or when the insert does not
/// apply. A document of one section becomes sections, the first on its
/// page or `default_page`.
pub fn paste(doc: &Document, at: usize, content: &[crate::model::Paragraph], breaks: &[CarriedBreak], default_page: PageGeometry) -> Option<Op> {
    let (pi, _) = edit::locate(doc, at)?;
    let mut after = doc.clone();
    edit::apply(&mut after, &Op::Insert { at, content: content.to_vec() }).ok()?;
    let mut sections = if after.sections.is_empty() {
        vec![DocSection {
            id: after.next_section_id,
            range: ParagraphRange::new(0, after.paragraphs.len()),
            geometry: after.page.unwrap_or(default_page),
            header: None,
            footer: None,
            header_lines: Vec::new(),
            footer_lines: Vec::new(),
            header_pictures: Vec::new(),
            footer_pictures: Vec::new(),
        }]
    } else {
        after.sections.clone()
    };
    let mut id = next_id(&after, &sections);
    let mut placed = false;
    for b in breaks.iter().filter(|b| b.at > 0 && b.at < content.len()) {
        let start = outside_table(&after, pi + b.at);
        let Some(k) = sections.iter().position(|s| s.range.contains(start)) else { continue };
        if sections[k].range.start == start {
            continue;
        }
        let before = DocSection {
            id,
            range: ParagraphRange::new(sections[k].range.start, start),
            geometry: b.geometry,
            header: b.header.clone(),
            footer: b.footer.clone(),
            header_lines: b.header_lines.clone(),
            footer_lines: b.footer_lines.clone(),
            header_pictures: b.header_pictures.clone(),
            footer_pictures: b.footer_pictures.clone(),
        };
        id += 1;
        placed = true;
        sections[k].range.start = start;
        sections.insert(k, before);
    }
    placed.then_some(Op::SetSections { sections })
}

/// The ops for Page Setup with the caret in paragraph `para`: the page of
/// the section holding it becomes `geometry` (`SetSections`), or for a
/// document of one section the document's page (`SetPage`). None when it
/// already is.
pub fn set_page_at(doc: &Document, para: usize, geometry: PageGeometry) -> Vec<Op> {
    if doc.sections.is_empty() {
        return if doc.page == Some(geometry) { Vec::new() } else { vec![Op::SetPage { page: Some(geometry) }] };
    }
    let k = section_of(doc, para);
    if doc.sections[k].geometry == geometry {
        return Vec::new();
    }
    let mut sections = doc.sections.clone();
    sections[k].geometry = geometry;
    vec![Op::SetSections { sections }]
}

#[cfg(test)]
mod tests;
