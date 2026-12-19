// SPDX-License-Identifier: GPL-3.0-or-later
//
// docx_controls.rs — the content controls (`w:sdt`) of a .docx part, found
// once, and those around a whole table cell or row taken off.
//
// rdocx reads a row's cells and skips a content control among them, so a
// cell inside one went with it: the tier 2/3 notification form's date and
// "Choose an item." cells were missing, and the cells after them moved left
// into their columns. `lift_cells` takes such a control off before rdocx
// reads the part, and leaves what it holds. Chips are controls too
// (docx_chips), and find theirs with the same list of tags.
//
// The part comes from the file, so the work must grow with its length and
// no faster. A search of the text for each control, and a copy of the text
// for each one changed, took a minute on a 10 KB file of 64,000 empty
// controls, and far longer when the tags were nested in a comment (#2606).
// So the tags that matter are found once, and each pass then works on that
// list: a tag is passed, matched and removed at most once.

/// The tags these passes read. `Start` stands before the first of them, so
/// the text ahead of it has a tag to belong to.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Start,
    /// `<w:sdt>` or `<w:sdt ` (with attributes).
    Open,
    /// `</w:sdt>`.
    Close,
    /// `<w:sdtContent>`.
    ContentOpen,
    /// `</w:sdtContent>`.
    ContentClose,
}

/// A tag's kind and where its text starts.
pub(crate) struct Tag {
    pub(crate) kind: Kind,
    pub(crate) at: u32,
}

impl Tag {
    /// Where the tag's text ends.
    pub(crate) fn end(&self) -> u32 {
        let len = match self.kind {
            Kind::Start => 0,
            Kind::Open => "<w:sdt>".len(),
            Kind::Close => "</w:sdt>".len(),
            Kind::ContentOpen => "<w:sdtContent>".len(),
            Kind::ContentClose => "</w:sdtContent>".len(),
        };
        self.at + len as u32
    }
}

/// No tag: an open control with no end, the end of a chain.
pub(crate) const NONE: u32 = u32::MAX;

/// The tags of `xml` in order, after a `Start`. None for a part too long
/// for its positions to be kept as `u32`: one that long is not read at all.
pub(crate) fn tags(xml: &str) -> Option<Vec<Tag>> {
    u32::try_from(xml.len()).ok()?;
    let bytes = xml.as_bytes();
    let mut tags = vec![Tag { kind: Kind::Start, at: 0 }];
    let mut from = 0;
    while let Some(found) = xml[from..].find("w:sdt") {
        let name = from + found;
        from = name + "w:sdt".len();
        let rest = &bytes[from..];
        let (lead, kinds) = if bytes[..name].ends_with(b"</") {
            (2, [None, Some(Kind::Close), Some(Kind::ContentClose)])
        } else if bytes[..name].ends_with(b"<") {
            (1, [Some(Kind::Open), Some(Kind::Open), Some(Kind::ContentOpen)])
        } else {
            continue;
        };
        let kind = if rest.starts_with(b" ") {
            kinds[0]
        } else if rest.starts_with(b">") {
            kinds[1]
        } else if rest.starts_with(b"Content>") {
            kinds[2]
        } else {
            continue;
        };
        if let Some(kind) = kind {
            tags.push(Tag { kind, at: (name - lead) as u32 });
        }
    }
    Some(tags)
}

/// Each control's start with its end and each end with its start, as the
/// text has them (`NONE` for one without), and the ends with no start, in
/// order.
pub(crate) fn ends(tags: &[Tag]) -> (Vec<u32>, Vec<u32>) {
    let mut mate = vec![NONE; tags.len()];
    let (mut stray, mut open): (Vec<u32>, Vec<u32>) = (Vec::new(), Vec::new());
    for (t, tag) in tags.iter().enumerate() {
        match tag.kind {
            Kind::Open => open.push(t as u32),
            Kind::Close => match open.pop() {
                Some(o) => {
                    mate[o as usize] = t as u32;
                    mate[t] = o;
                }
                None => stray.push(t as u32),
            },
            _ => {}
        }
    }
    (mate, stray)
}

/// The last tag at or before `t` that `down` still names, where `down[t]`
/// is `t` for such a tag and an earlier tag otherwise; the `Start` when
/// there is none. Shortens the way there, so a stretch of tags no longer
/// named is walked once, however many times it is asked about.
fn last_to(down: &mut [u32], mut t: u32) -> u32 {
    let mut found = t;
    while found != 0 && down[found as usize] != found {
        found = down[found as usize];
    }
    while t != found && down[t as usize] != found {
        t = std::mem::replace(&mut down[t as usize], found);
    }
    found
}

/// `document_xml` with each content control that wraps a whole table cell
/// or row (`<w:sdt>…<w:sdtContent><w:tc>…`) replaced by what it holds; None
/// when there is none.
///
/// Controls are taken in document order. One that is lifted is looked into
/// again, for the controls of its cell. One that is not is left, and the
/// controls inside it come next. A control with no end stops the pass.
pub(crate) fn lift_cells(document_xml: &str) -> Option<String> {
    let tags = tags(document_xml)?;
    let n = tags.len();
    let kind = |t: u32| tags[t as usize].kind;
    // `stray` is the ends with no start in what is still to be read, the
    // next on top.
    let (mut mate, mut stray) = ends(&tags);
    stray.reverse();

    // The tags still in the text, as a list: `next[t]` is `n` at the end.
    let mut next: Vec<u32> = (1..=n as u32).collect();
    let mut prev: Vec<u32> = (0..n as u32).map(|t| t.wrapping_sub(1)).collect();
    // The text after a tag, up to the next tag still there: the text that
    // followed it as written (`gap`), then that of each removed stretch's
    // last tag, chained by `gap_next` and ended at `gap_last`.
    let gap = |t: u32| {
        let end = tags.get(t as usize + 1).map_or(document_xml.len(), |next| next.at as usize);
        &document_xml[tags[t as usize].end() as usize..end]
    };
    let mut gap_next = vec![NONE; n];
    let mut gap_last: Vec<u32> = (0..n as u32).collect();
    // The first `<w:sdtContent>` after the control being looked at: the
    // controls are taken in order, so it only moves on. It passes a tag
    // that `gone` says went with a control's end.
    let mut content_open = 0u32;
    let mut gone = vec![false; n];
    // The last `</w:sdtContent>` at or before a tag (`last_to`). One that
    // went with a control's end points to the tag before it.
    let mut content_close: Vec<u32> = vec![0; n];
    for t in 1..n as u32 {
        content_close[t as usize] = if kind(t) == Kind::ContentClose { t } else { content_close[t as usize - 1] };
    }
    // Whether a cell or a row is the first thing after `<w:sdtContent>`
    // tag `t`. Kept for the last tag asked about: the controls around one
    // content all ask about it, and the text after it does not change
    // while it is still there to ask about.
    let cell_follows = |t: u32, gap_next: &[u32]| {
        let (mut head, mut len, mut g) = ([0u8; 6], 0, t);
        while len < head.len() && g != NONE {
            let text = if len == 0 { gap(g).trim_start() } else { gap(g) };
            let take = text.len().min(head.len() - len);
            head[len..len + take].copy_from_slice(&text.as_bytes()[..take]);
            len += take;
            g = gap_next[g as usize];
        }
        matches!(&head[..len], b"<w:tc>" | b"<w:tc " | b"<w:tr>" | b"<w:tr ")
    };
    let mut asked: Option<(u32, bool)> = None;

    // Take `first..=last` out of the list: the text after `last` now
    // follows the tag before `first`. Returns the tag after `last`.
    let remove = |first: u32, last: u32, next: &mut [u32], prev: &mut [u32], gap_next: &mut [u32], gap_last: &mut [u32]| {
        let (before, after) = (prev[first as usize], next[last as usize]);
        next[before as usize] = after;
        if (after as usize) < n {
            prev[after as usize] = before;
        }
        gap_next[gap_last[before as usize] as usize] = last;
        gap_last[before as usize] = gap_last[last as usize];
        after
    };

    let mut changed = false;
    let (mut freed, mut reopened): (Vec<u32>, Vec<u32>) = (Vec::new(), Vec::new());
    let mut at = next[0];
    while (at as usize) < n {
        if kind(at) != Kind::Open {
            at = next[at as usize];
            continue;
        }
        let start = at;
        let end = mate[start as usize];
        if end == NONE {
            break;
        }
        while (content_open as usize) < n && (content_open <= start || kind(content_open) != Kind::ContentOpen || gone[content_open as usize]) {
            content_open += 1;
        }
        let c0 = content_open;
        let c1 = last_to(&mut content_close, end - 1);
        let lifted = c0 < c1 && {
            let answer = match asked {
                Some((t, answer)) if t == c0 => answer,
                _ => cell_follows(c0, &gap_next),
            };
            asked = Some((c0, answer));
            answer
        };
        if !lifted {
            // The controls inside it come next, and its end is an end with
            // no start for them.
            stray.push(end);
            at = next[start as usize];
            continue;
        }
        // `start..=c0` and `c1..=end` go. A control that starts in the
        // first and ends in what is kept leaves its end with no start; one
        // that starts in what is kept and ends in the second is open again.
        let mut t = next[start as usize];
        while t != c0 {
            let m = mate[t as usize];
            if kind(t) == Kind::Open && c0 < m && m < c1 {
                freed.push(m);
            }
            t = next[t as usize];
        }
        at = remove(start, c0, &mut next, &mut prev, &mut gap_next, &mut gap_last);
        let mut t = c1;
        loop {
            match kind(t) {
                Kind::Close if t != end => {
                    let m = mate[t as usize];
                    if m != NONE && c0 < m && m < c1 {
                        reopened.push(m);
                    }
                }
                Kind::ContentOpen => gone[t as usize] = true,
                Kind::ContentClose => content_close[t as usize] = t - 1,
                _ => {}
            }
            if t == end {
                break;
            }
            t = next[t as usize];
        }
        remove(c1, end, &mut next, &mut prev, &mut gap_next, &mut gap_last);
        // An open control ends at the next end with no start, the
        // innermost first; `stray` may still hold ends already passed.
        for o in reopened.drain(..) {
            while stray.last().is_some_and(|&c| c < end) {
                stray.pop();
            }
            let close = stray.pop();
            mate[o as usize] = close.unwrap_or(NONE);
            if let Some(c) = close {
                mate[c as usize] = o;
            }
        }
        // The freed ends are in what is kept, so ahead of all the others;
        // they were found last one first.
        stray.append(&mut freed);
        changed = true;
    }
    if !changed {
        return None;
    }
    let mut out = String::with_capacity(document_xml.len());
    let mut t = 0;
    while (t as usize) < n {
        out.push_str(&document_xml[tags[t as usize].at as usize..tags[t as usize].end() as usize]);
        let mut g = t;
        while g != NONE {
            out.push_str(gap(g));
            g = gap_next[g as usize];
        }
        t = next[t as usize];
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::lift_cells;

    const CELL: &str = "<w:sdt><w:sdtContent><w:tc>c</w:tc></w:sdtContent></w:sdt>";

    #[test]
    fn a_control_around_a_cell_or_a_row_leaves_what_it_holds() {
        let row = "<w:tr><w:tc>a</w:tc><w:sdt><w:sdtPr><w:date/></w:sdtPr><w:sdtContent><w:tc>b</w:tc></w:sdtContent></w:sdt><w:tc>c</w:tc></w:tr>";
        assert_eq!(lift_cells(row).as_deref(), Some("<w:tr><w:tc>a</w:tc><w:tc>b</w:tc><w:tc>c</w:tc></w:tr>"));
        // A start tag with attributes, and space before the row.
        let table = "<w:tbl><w:sdt w:x=\"1\"><w:sdtPr/><w:sdtContent>\n <w:tr w:r=\"1\"><w:tc>a</w:tc></w:tr></w:sdtContent></w:sdt></w:tbl>";
        assert_eq!(lift_cells(table).as_deref(), Some("<w:tbl>\n <w:tr w:r=\"1\"><w:tc>a</w:tc></w:tr></w:tbl>"));
    }

    #[test]
    fn a_control_around_anything_else_stays() {
        for xml in [
            "<w:p><w:r/></w:p>",
            "<w:p><w:sdt><w:sdtContent><w:r/></w:sdtContent></w:sdt></w:p>",
            // An empty cell element is not a cell's start tag, nor is a
            // cell's properties.
            "<w:sdt><w:sdtContent><w:tc/></w:sdtContent></w:sdt>",
            "<w:sdt><w:sdtContent><w:tcPr/></w:sdtContent></w:sdt>",
            // The first content is another control's, and it is empty.
            "<w:sdt><w:sdtContent><w:sdt><w:sdtContent></w:sdtContent></w:sdt> <w:tc>a</w:tc></w:sdtContent></w:sdt>",
            // The content has no end in the control: the one before the
            // control is not its own.
            "</w:sdtContent><w:sdt><w:sdtContent><w:tc></w:sdt>",
            // Names that only start like a control's.
            "<w:sdtx><w:sdtContent><w:tc>a</w:tc></w:sdtContent></w:sdtx>",
            "<w:sdt/><w:sdtContent><w:tc>a</w:tc></w:sdtContent>",
        ] {
            assert_eq!(lift_cells(xml), None, "{xml}");
        }
    }

    /// The `letters/table-cell-content-control` fixture (#1359): a two-column
    /// grid whose second cell is a control in each of the first two rows.
    #[test]
    fn a_two_column_table_with_control_cells_keeps_two_cells_a_row() {
        let tc = |w: u32, t: &str| format!("<w:tc><w:tcPr><w:tcW w:w=\"{w}\" w:type=\"dxa\"/></w:tcPr><w:p><w:r><w:t>{t}</w:t></w:r></w:p></w:tc>");
        let sdt = |t: &str| format!("<w:sdt><w:sdtPr><w:alias w:val=\"a\"/></w:sdtPr><w:sdtContent>{}</w:sdtContent></w:sdt>", tc(5885, t));
        let rows = [
            ("Date of activity", sdt("Click or tap to enter a date.")),
            ("General Licence", sdt("Choose an item.")),
            ("Description of activity", tc(5885, "Provision of trade financing")),
        ];
        let body: String = rows.iter().map(|(l, r)| format!("<w:tr>{}{r}</w:tr>", tc(2990, l))).collect();
        let xml = format!("<w:tbl><w:tblGrid><w:gridCol w:w=\"2990\"/><w:gridCol w:w=\"5885\"/></w:tblGrid>{body}</w:tbl>");
        let lifted = lift_cells(&xml).expect("controls are lifted");
        assert!(!lifted.contains("<w:sdt"));
        let found: Vec<&str> = lifted.split("<w:tr>").skip(1).collect();
        assert_eq!(found.len(), 3);
        for (row, (left, _)) in found.iter().zip(&rows) {
            assert_eq!(row.matches("<w:tc>").count(), 2, "{row}");
            assert!(row.find(left).unwrap() < row.find("5885").unwrap());
        }
        assert!(found[0].contains("Click or tap to enter a date.</w:t>"));
        assert!(found[1].contains("Choose an item.</w:t>"));
    }

    /// A lifted control is looked into again, and so is one that stays.
    #[test]
    fn the_controls_inside_a_control_are_taken_next() {
        // A row control, a cell control in it, and a run control in the cell.
        let nested = "<w:sdt><w:sdtContent><w:tr><w:sdt><w:sdtContent><w:tc><w:p><w:sdt><w:sdtContent><w:r/></w:sdtContent></w:sdt></w:p></w:tc></w:sdtContent></w:sdt></w:tr></w:sdtContent></w:sdt>";
        assert_eq!(
            lift_cells(nested).as_deref(),
            Some("<w:tr><w:tc><w:p><w:sdt><w:sdtContent><w:r/></w:sdtContent></w:sdt></w:p></w:tc></w:tr>")
        );
        // A block control around a table stays; the cell control in it goes.
        let block = format!("<w:sdt><w:sdtContent><w:p/><w:tbl><w:tr>{CELL}</w:tr></w:tbl></w:sdtContent></w:sdt>");
        assert_eq!(
            lift_cells(&block).as_deref(),
            Some("<w:sdt><w:sdtContent><w:p/><w:tbl><w:tr><w:tc>c</w:tc></w:tr></w:tbl></w:sdtContent></w:sdt>")
        );
        // A control with nothing but a cell control in it goes with it.
        assert_eq!(lift_cells("<w:sdt><w:sdt><w:sdtContent><w:tc>a</w:tc></w:sdtContent></w:sdt></w:sdt>").as_deref(), Some("<w:tc>a</w:tc>"));
    }

    /// Tags that do not pair as elements do give what a search of the text
    /// for each control gave: the part is read as text, and a comment can
    /// hold any of them.
    #[test]
    fn tags_out_of_step_are_read_as_the_text_has_them() {
        // A control with no end stops the pass: the cell control after it stays.
        assert_eq!(
            lift_cells(&format!("{CELL}<w:sdt>{CELL}")).as_deref(),
            Some("<w:tc>c</w:tc><w:sdt><w:sdt><w:sdtContent><w:tc>c</w:tc></w:sdtContent></w:sdt>")
        );
        // An end with no start is passed.
        assert_eq!(lift_cells(&format!("</w:sdt>{CELL}")).as_deref(), Some("</w:sdt><w:tc>c</w:tc>"));
        // A control that starts in what is kept and ended in what went now
        // ends at the next end with no start.
        assert_eq!(
            lift_cells("<w:sdt><w:sdtContent><w:tc>a<w:sdt><w:sdtContent><w:tc>b</w:sdtContent>c</w:sdt>d</w:sdt><w:sdtContent><w:tc>e</w:sdtContent></w:sdt>").as_deref(),
            Some("<w:tc>a<w:tc>b<w:sdtContent><w:tc>e")
        );
        // A control that started in what went leaves its end behind.
        assert_eq!(lift_cells("<w:sdt><w:sdt>p<w:sdtContent><w:tc>a</w:sdt>b</w:sdtContent>c</w:sdt>d").as_deref(), Some("<w:tc>a</w:sdt>bd"));
    }

    /// The same, for the smallest text found for each step of the pass
    /// that a search of the text did without: which end a control open
    /// again takes, and which content tags are still there to find.
    #[test]
    fn each_step_of_the_pass_gives_what_the_search_gave() {
        for (xml, lifted) in [
            (
                "<w:sdt><w:sdt><w:sdtContent><w:tc><w:sdt><w:sdtContent><w:tr><w:sdt><w:sdtContent><w:tc></w:sdtContent></w:sdt></w:sdt></w:sdtContent></w:sdt></w:sdtContent></w:sdt>",
                "<w:tc><w:tr><w:tc>",
            ),
            (
                "<w:sdt><w:sdtContent><w:sdt><w:sdtContent><w:tr><w:sdt><w:sdtContent><w:tr></w:sdtContent></w:sdtContent></w:sdt></w:sdt></w:sdt>",
                "<w:sdt><w:sdtContent><w:tr><w:tr>",
            ),
            (
                "</w:sdt><w:sdt><w:sdtContent><w:tc><w:sdt><w:sdtContent><w:tc></w:sdtContent></w:sdt></w:sdt></w:sdtContent></w:sdt>",
                "</w:sdt><w:tc><w:tc>",
            ),
            (
                "<w:sdt><w:sdtContent><w:tc><w:sdt><w:sdtContent><w:tr></w:sdtContent></w:sdt></w:sdt></w:sdt>",
                "<w:tc><w:sdt><w:sdtContent><w:tr></w:sdt>",
            ),
            (
                "<w:sdt><w:sdtContent><w:tc><w:sdt></w:sdtContent><w:sdtContent><w:tc></w:sdt></w:sdt></w:sdtContent></w:sdt>",
                "<w:tc><w:sdt></w:sdtContent></w:sdt>",
            ),
            (
                "<w:sdt><w:sdtContent><w:tc><w:sdt><w:sdtContent><w:tc></w:sdtContent></w:sdt></w:sdt></w:sdtContent></w:sdt></w:sdt>",
                "<w:tc><w:tc></w:sdt>",
            ),
            (
                "<w:sdt><w:sdt><w:sdtContent><w:tc><w:sdt><w:sdtContent><w:tc><w:sdt></w:sdtContent></w:sdt></w:sdt><w:sdt></w:sdtContent></w:sdt></w:sdt></w:sdt><w:sdtContent><w:tr></w:sdtContent></w:sdt>",
                "<w:tc><w:tc><w:sdt><w:sdt><w:sdtContent><w:tr></w:sdtContent></w:sdt>",
            ),
            (
                "<w:sdt><w:sdt><w:sdtContent><w:tc><w:sdt><w:sdtContent><w:tr><w:sdt><w:sdtContent><w:tc></w:sdtContent></w:sdt></w:sdt></w:sdtContent></w:sdt></w:sdt></w:sdtContent></w:sdt>",
                "<w:tc><w:tr><w:tc>",
            ),
        ] {
            assert_eq!(lift_cells(xml).as_deref(), Some(lifted), "{xml}");
        }
    }

    /// The cell may come after text that was not next to the content's
    /// start tag as written: what went from between them is not read.
    #[test]
    fn a_cell_is_looked_for_in_the_text_that_is_left() {
        let xml = "<w:sdt><w:sdtContent><w:tc>a<w:sdt><w:sdtContent></w:sdtContent></w:sdt></w:sdt> <w:tc>c</w:sdtContent></w:sdt>";
        assert_eq!(lift_cells(xml).as_deref(), Some("<w:tc>a <w:tc>c"));
    }
}
