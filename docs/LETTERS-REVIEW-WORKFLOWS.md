# Letters review workflow and interoperability budget

This document defines the admitted review scope for issue #111. It is a
contract for the editor, import/export adapters, and LibreOffice-authored
fixtures—not a claim that every office annotation is editable. It supersedes
only the original comments and tracked-changes exclusions in
[ADR 0003 §2](adr/0003-later-tier-scope.md); that ADR remains the historical
record of the earlier decision. Other later-tier exclusions are unaffected.

## Which statement governs

For the workflows below this document and the capability ledger
(`conformance/capabilities.json`) are the current scope. [ADR 0003 §2](adr/0003-later-tier-scope.md)
is the historical record of the earlier decision: its comments and tracked-
changes exclusions no longer apply. Its other decisions (CommonMark ceiling,
chart kinds, conditional formatting, master slides, i18n) are untouched.
[ADR 0008](adr/0008-letters-structured-editing.md) governs how structured
editing is owned (model first, buffer as projection). Support a document
advertises is the ledger's `verified` claims; what is `deferred` has a dated
waiver there, and nothing is inferred from a model test alone.

| Workflow | Boundary | Ledger entry |
| --- | --- | --- |
| Comments | admitted: anchored threads, reply, resolve, delete | `letters.review.comments` |
| Tracked changes | admitted: insertions and deletions; paragraph breaks and formatting changes are not tracked | `letters.review.tracked-changes` |
| Table of contents | admitted: levels 1-3, regenerated whole | `letters.toc` |
| Smart chips | admitted: date, person and link | `letters.smart-chips` |
| Footnotes | admitted: plain-text notes; no endnotes, no rich note body | `letters.footnotes` |
| Columns and sections | admitted: next-page sections with their own page and equal columns; unequal columns, continuous, odd and even breaks are loss-reported | `letters.sections.page-setup` |
| Styles | admitted: a named-style reference and heading looks, picked from the style picker; not a style editor and not the file's style-definition graph | `letters.styles.named-paragraph-styles` |
| Bidi paragraph direction | deferred (RTL text itself is kept) | `letters.bidi.paragraph-direction` |
| Encryption | deferred: password-protected files are refused by naming the password; no prompt, no encrypted save | `letters.encryption.password-protected-files` |

## Canonical semantics

### Tracked changes are marks on the text (changed 2026-09-25)

A tracked change is a mark on the text it covers: `RunStyle::revision`
(`letters_core::track`, set and cleared with `MarkKey::Revision`), holding
the kind (insertion or deletion), the author and the date (UTC to the
second, as Word and ODF store it). Deleted text stays in the document,
marked, until the deletion is accepted: a pending deletion is visible
(struck through), not hidden. A deletion of someone else's pending
insertion keeps that insertion (`Revision::under`); rejecting the deletion
brings it back.

This replaces the first design, a sidecar list (`ReviewState::changes`) of
changes addressed by global offsets, with a deletion as a zero-width entry
holding its removed text. The marks design won because:

- **It survives editing without repair.** A change moves with its text
  through any edit, like bold does. The offset list had to be rebased after
  every edit (`rebase_after_edit`), and an edit inside or across a change
  had no correct rebase at all.
- **Every step is an ordinary op with an exact inverse (ADR 0011).**
  Recording a tracked edit, accepting and rejecting are `Insert`, `Delete`
  and `Mark` ops, so they undo like any edit and replicate like any edit
  (the Peritext-style marks RFC-0001 needs). The sidecar was state beside
  the op history, invisible to undo.
- **It is what the file formats say.** Word wraps the runs in `w:ins` and
  `w:del` (deleted text as `w:delText`, kept in place); a mark per run maps
  onto that directly. ODF keeps deleted text in a change region instead,
  which the reader and writer move in and out.

While tracking (`app.track-changes`), typing inserts text marked as the
author's insertion (continuing their own pending insertion as one change),
and deleting marks text deleted (continuing their own pending deletion
as one change, forwards with Delete and backwards with Backspace, dated
when it began); deleting one's own pending insertion removes it, as Word
does. Without the deletion half, each keystroke took the current second
and two deletions a clock tick apart read as two changes (#1193). Limits: paragraph breaks and formatting changes
are not tracked (a tracked deletion across a break keeps the break). The
Draft editor was read-only while tracking, because its edits went into the
buffer rather than through the model's tracked ops; it was retired in #1228,
and Print Layout, which edits through the model, is the one surface.

### Comments are marks on the text too (changed 2026-09-26)

A comment thread is anchored to its text by a mark: `RunStyle::comments`
holds the ids of the threads on a run, and each thread is a mark key of its
own (`MarkKey::Comment(id)`), so comments overlap without touching each
other, as Peritext's do. The comments themselves (author, date, text,
resolved, and the comment a reply answers) are `Document::comments`,
changed by `Op::SetComment`, whose inverse is the comment as it was
(`letters_core::comments`). Adding, replying, resolving and deleting are
each one undo step. This replaces `ReviewState::comments` (a sidecar list of
global offsets rebased after every edit), for the reasons tracked changes
moved: an anchor moves with its text through any edit, and every change is
an op with an exact inverse.

Text typed strictly inside a commented stretch is in the comment; text typed
at either edge is not. A thread whose text is all deleted keeps its comments
(an orphan, listed as "The text was deleted") until it is deleted; it saves
as a comment with an empty range at the start of the document, which reopens
as the same orphan. Replies share their thread's anchor and are not marked.

In the window: `app.add-comment` (Ctrl+Alt+M) comments on the selection or
the word at the caret; the sidebar's Comments view (Ctrl+Shift+Alt+A) lists
the threads in document order with a reply field, Resolve (or Reopen) and
Delete; the page tints an open thread's text in its author's colour, with a
mark in the right margin that opens the thread. Print and PDF show neither,
as LibreOffice's do not.

### Table of contents (added 2026-09-26)

A table of contents is a run of paragraphs marked as its entries
(`ParaStyle::toc`, the heading level), each the heading's title, a tab and the
page the heading starts on (`letters_core::toc`). The layout puts the page
number at the right margin behind a dot leader, as Word and LibreOffice do.
It is regenerated, never patched entry by entry: explicit heading levels win
over named styles, named `Title`/`Subtitle` map to levels 1/2, and named
`Heading 1`…`Heading 6` are accepted; levels 1-3 are listed (Word's default)
and empty headings are omitted. Inserting one (`app.insert-toc`) and updating
it (`app.update-toc`) replace its paragraphs whole with `Op::SetParagraphs`,
one undo step each. Page numbers come from laying the document out as Print
Layout does, again after the entries themselves have moved headings on
(`toc::settle`), so the numbers printed are the pages the headings are on.

In .docx it is Word's `TOC \o "1-3" \h \z \u` field around the entries (in
`TOC1`…`TOC9` styles with a dotted right tab); in .odt a
`text:table-of-content` index whose source says how to regenerate it, the
entries in `Contents N` styles. Either way Word or LibreOffice can update it,
and a table of contents either of them wrote (Word's inside its content
control) opens as entries.

### Paragraph direction (bidi): not available yet

Right-to-left text is kept: Hebrew, Arabic and mixed lines save and reopen
exactly, in logical order, and cross LibreOffice in both formats
(`right_to_left_text_survives_a_conversion_between_the_two_formats`). On
screen, Pango and GTK pick each paragraph's direction from its first strong
character.

A paragraph's direction is not a Letters feature yet, so it is listed as
unavailable rather than half-wired (#1281):
- no control sets a paragraph's direction;
- no writer stores one (DOCX `w:bidi`, ODT `style:writing-mode`), so a
  file's own direction is not kept;
- caret movement, selection and alignment follow GTK's per-paragraph
  detection, not a model value.

`letters_core::base_direction` (the first strong character, with a fallback
for neutral text) is the helper the feature will use. Promoting it needs a
model field, both writers and readers, a control, a GUI journey, and an
oracle test in each direction.

## DOCX/ODT loss budget

| Feature | Native model | DOCX/ODT status | Required behavior |
| --- | --- | --- | --- |
| Comments | `RunStyle::comments` marks and `Document::comments` (`letters_core::comments`) | mapped: DOCX comments part with `w:commentRangeStart`/`End` and references, replies and resolved in `commentsExtended`; ODT `office:annotation` ranges with `loext:parent-name` and `loext:resolved`; LibreOffice oracle in both directions. LibreOffice 24.2 writes no reply parent to .docx for a document it read from .odt, so there a reply opens as a comment of its own on the same text | Kept through save and reopen; Markdown, HTML and text warn and save the text |
| Tracked insert/delete | `RunStyle::revision` marks (`letters_core::track`) | mapped: DOCX `w:ins`/`w:del` (nested for a deleted insertion), ODT change regions; LibreOffice oracle in both directions | Kept through save and reopen; Markdown, HTML and text warn and save the text |
| TOC | `ParaStyle::toc` entries (`letters_core::toc`) | mapped: DOCX TOC field, ODT `text:table-of-content`; LibreOffice oracle in both directions | Kept through save and reopen, updatable by Word and LibreOffice; Markdown, HTML and text warn and save the text |
| Styles | `ParaStyle::named_style` and heading looks (`Document::heading_styles`) | mapped: DOCX style ids and ODT style names for Title, Subtitle, Quote and Heading 1-6, with heading looks; LibreOffice oracle in both directions. The file's style-definition graph is not kept and no style editor exists | A paragraph keeps its named style and look through save and reopen; a style's definition is not written back as one |
| Encryption | none | unavailable: a password-protected .docx (an OLE compound file) or an ODT with encrypted parts is refused, naming the password (`letters-core/tests/it/hostile_packages.rs`) | Never opened as garbage or with a ZIP or UTF-8 error; no password prompt and no encrypted save |
| Bidi paragraph direction | none yet (`letters_core::base_direction` is the helper it will use) | unavailable: no direction is written or read; the text crosses LibreOffice both ways (`right_to_left_text_survives_a_conversion_between_the_two_formats`) | Keep the text exactly; listed as unavailable until it has a model field, writers, a control and tests (#1281) |

Each mapped row is proved by a GUI journey and by LibreOffice oracle tests in
both formats (`letters-core/tests/soffice_oracle.rs`). Those tests assert
semantic outcomes, not ZIP-byte equality. The inventory, workflow by workflow,
is the review/TOC/bidi row of `docs/readiness-2026-09/letters-fidelity.md`.
A save to Markdown, HTML or plain text, which can't carry review state, asks
first (the compatibility report and its save question, #1206).
