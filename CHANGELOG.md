# Changelog

## Unreleased

### Letters
- An .odt keeps text set to its lines' top: a list item whose taller label lays its extra height below the text, as Writer draws it, is written as `style:vertical-align="top"` and read back, so it no longer sits a few pixels low after a save as ODT (#2424).
- Spell check follows your language: it loads the hunspell dictionary for your locale (from LANGUAGE, LC_ALL, LC_MESSAGES or LANG) and falls back to US English only when none is installed. Words with accented or non-Latin letters, such as "café" and "naïve", are checked whole instead of being split at the accent, and a curly apostrophe counts as one.
- Live collaboration over Durable Streams, behind the off-by-default `collab` feature (RFC-0005 P5): Share This Document… and Join a Shared Document… in the main menu, a status button, and a banner with Keep Mine, Keep Theirs and Open Both when two versions exist. Tables, footnotes, headers and footers, sections and comments are refused with a message, not shared in part. A peer's edit moves your caret over it instead of to the end of the change, and Undo takes back only your own steps.
- Screen readers now get bold, italic, underline and strikethrough from the page view as text attributes.
- Export as PDF With Typst (Approximate) works in the Flatpak: it typesets in process instead of running a `typst` program the app never shipped, does it without freezing the window, leaves no `.typ` file beside the PDF, and typesets the document itself on its own page size rather than the screen's list markers and table pipes. Text holding `#`, `$` or `//` no longer fails the export (#1985).
- Save As Markdown now warns before it drops a document's tables and footnotes: Markdown here writes table cells as plain paragraphs and leaves footnote text out (#1981).
- Underlines (on underlined text, links and tracked insertions) are drawn where LibreOffice Writer draws them: lower and thicker than before, so a bold underline no longer runs into the letters.
- The Letters Flatpak no longer sees the whole session runtime directory (`/run/user/<uid>`, where the session's service sockets live); it sees only the GVfs mounts under it, which is what it needed it for (#1996).
- The status bar's zoom readout and slider start at the zoom the pages open at, and follow Ctrl+scroll zooming. They used to read 100% after a restart with any other stored zoom (#1895).
- Misspelled words get their red wavy underline in the page view again. The spell checker found them, but only the old editor drew the underline; it still leaves print and PDF alone (#1894).
- Typing quickly in a long document no longer queues a whole-document spell check and word count for every keystroke: each runs once when typing pauses (#1990).
- A picture that was missing when the page was first drawn, or is replaced at the same path, now shows without reopening the document, and pictures removed from a document no longer stay in memory until the tab closes (#1992).
- Footnotes are saved to DOCX the way Word writes them, with the note's number mark and a space before its text, and read back without that space. Opening an ODT whose footnote starts with a space, as LibreOffice writes one converted from Word, no longer moves the space into the paragraph that references the note (#1868).

### Tables
- A spreadsheet number style that shows positives and negatives its own way and has no rule for zero now leaves zero blank, as LibreOffice does, instead of showing the style's dash; text in such a cell shows as itself.
- Rows in an Excel sheet that sets its own default row height grow to show wrapped text on open, as in Excel and LibreOffice, instead of cutting a multi-line cell to one line.
- Insert Pivot Table… (cell menu and command palette) makes a pivot table from the selected table: rows by one field, optionally columns by another, and a value summarized by sum, count, average, min or max. It is written where Place At says, two columns to the right by default, as one undo step. Refresh Pivot Tables (cell menu and command palette) rewrites the sheet's pivot tables from their sources after the data changes, as one undo step. Results save as values; the pivot itself is not kept on save, and the save warning says so (#1657).
- A cell reference past the last column (XFD) or row, or long enough to overflow, is now rejected instead of crashing or wrapping to a wrong cell, whether typed in the name box or read from a chart or conditional-format range in a file (#1988).
- Print scale and fit-to-page are read from XLSX and kept on save. They used to be dropped, so a sheet set to print at 46% or one page wide saved back at 100%.
- Export to PDF prints at the sheet's print scale, or shrinks it to fit the pages its fit-to-page asks for, as Calc does. It also prints the used range or print area with each column at its own width, where it used to put every cell in one column, and leaves hidden rows and columns out.
- Opening an ODS reads each sheet's page setup from its page style: paper size, orientation, margins, print scale and fit to pages wide and tall.
- Opening, saving and editing a filtered sheet no longer stalls on a long column of different values: listing a 50 000-row column's values took seconds and now takes a fraction of one (#1994).
- A workbook whose content or styling reaches far past its data, such as a lone cell near XFD1048576, is refused with a message naming the sheet instead of hanging or running out of memory while it opens. A sheet opens at up to 10 million cells (rows × columns from A1), a workbook at up to 20 million together, and opening no longer visits the blank cells inside that range.
- Sorting moves each cell's lock and hidden-formula setting with its row, as it already moved formats, styles, borders, validation and notes. They used to stay put, so a sort on a sheet with unlocked cells locked the wrong ones.

### Decks
- A text box that opens on an empty line sized by its break (`a:br` with its own size) draws that line at the break's size, as Impress does. The cover title of the HR policies deck opens on a 40pt break over 54pt text and sat 15pt low.
- Charts read more of a file's layout: a line break in a chart's title starts a new line, a legend keeps its own text colour and its place below a pie (which then fills the width), and a data label drawn from a cell range shows that range's text instead of "[CELLRANGE]". Each is saved back.
- Text on a slide master or layout (a slide number, a footer label) is drawn at its own size on widescreen decks, instead of a third too large, and no longer grows each time such a deck is saved.
- PowerPoint groups that are rotated or flipped open where PowerPoint draws them, instead of upright and unflipped. Decks has no group object yet, so saving a deck that had groups now warns that its shapes will be saved ungrouped.
- Undo keeps the last 200 steps. A long editing session used to keep every step it ever made, whole slides included, so memory grew for as long as the window stayed open (#1993).
- Links on slide text to a web or mail address survive opening and saving, in PowerPoint and ODF files and in table cells. They used to be dropped on save, with a warning. Jumps to another slide, click actions and links on a whole shape still warn before a save drops them (#1998).
- Linked text on a slide is drawn underlined, and Ctrl+click on it opens the link (web and mail addresses only) (#1998).

### Infrastructure
- rdocx moves to 0.17, which takes pulldown-cmark 0.13.6, so the suite's and the fuzz targets' locks leave pulldown-cmark 0.13.4 and the RustSec waivers for RUSTSEC-2026-0433 and RUSTSEC-2026-0414 are gone (#1868, #1798).
- Lifafa, the email client, is now built and tested in CI (in a Fedora 43 container, since it needs libadwaita 1.7 and WebKitGTK 6.0), and its lockfile has its own RustSec gate, which also runs daily. Its lock moves to patched rustls-webpki, webpki-roots, event-listener and pulldown-cmark, and off two yanked crates (#1986).
- Lifafa's mail cache moves to rusqlite 0.41, whose bundled SQLite has the fix for RUSTSEC-2026-0459 (#1986).
- Every Rust lockfile in the repository (the suite's, collab's, collab/headless's and Lifafa's) now has its dependencies' licences checked against one list of GPL- and AGPL-compatible licences, alongside the advisory check; AGPL-3.0-or-later is allowed for Lifafa alone. Lifafa's About window links the suite's own copy of its source, names Hylki as the app it is based on, and states the licence as AGPL v3 or later (#1975).
- Lifafa builds again after three automerged dependency bumps broke it: html5ever and markup5ever_rcdom are both on 0.40 (two name comparisons made unambiguous for it), mail-parser goes back to 0.9 until its 0.11 port, and Renovate no longer automerges anything in lifafa/, groups html5ever with markup5ever_rcdom, and stops proposing lone bumps of Lifafa's toolkit (gtk4, libadwaita, relm4, webkit6, pangocairo, cairo-rs), async-imap or mail-parser (#2060, #2066, #2067).
- Lifafa's CI now checks that the passwords, sign-in tokens and Evolution sources it keeps in the system keyring are still found, and not saved twice, when stored the way earlier versions stored them, including under its predecessors' names, against a real gnome-keyring. This is the safety net for moving it to the keyring crate's next major version (#2024).
- Renovate proposes the six p2panda crates as one update and holds them below 0.8 until the peer-to-peer collaboration spike is ported to 0.8's APIs (#2084); one-crate bumps of them could never build.
- The peer-to-peer collaboration spike (`tools/collab-spike/dcp-p2p`) builds and passes on p2panda 0.8.2 and was measured again (#2499): role changes now work upstream, but a reader still needs about 100 s to catch up on 1,000 entries, so the RFC-0005 choice stands (`docs/rfc/0004-spike-c-p2panda-082-results.md`). The spike's build directory is no longer tracked.
- Lifafa keeps its secrets through keyring-core and its Secret Service store, the libraries behind the keyring crate's version 4, in place of keyring 3. Existing passwords and tokens are found where they are and replaced in place, and a keyring that is still starting or locked when Lifafa first asks is tried again on the next call instead of being taken as missing until a restart (#2024).
- Fuzzing now covers the collaboration byte paths as well as the document importers: the sidecar protocol codec, dcp-core's update ingest and its package check, each in the nightly smoke run.
### Decks
- A PowerPoint file saved by Decks stores each picture once, however many slides show it, and names it for what it is: a JPEG photo used to be saved as a `.png` part, and a logo on thirty slides was stored thirty times (#1984).

## v1.0 (post-release) — 2026-06-24

Features added after the v1.0 tag and GitHub release.

### Tables
- Column resize via drag on header divider with col-resize cursor
- Column auto-fit on double-click divider (PangoLayout text measurement)
- Sort on column headers (click to cycle Ascending → Descending → None)
- Number formatting: General, Number, Currency, Date, Percent, Scientific
- Cell borders: Solid, Dashed, Dotted, Double with Cairo rendering
- Freeze panes: 5-zone Cairo clip region rendering
- Merge cells: span rendering with centered text
- Data validation: List, WholeNumber, Decimal, TextLength, Regex rules
- Charts dialog: AdwDialog with Bar/Line/Pie type selector and live preview
- Undo/Redo: CellEdit, ColResize, Sort, Format, Border, Merge, Freeze commands
- Wrapped merged cells auto-fit row height to the merged column span.

### Decks
- Canvas undo/redo via Command pattern (Ctrl+Z / Ctrl+Shift+Z)
- Image loading and rendering (PNG/JPEG/WebP/GIF) on slide canvas
- Inline text editing on slides (double-click TextBox → GtkTextView overlay)
- Rich text in the in-place editor (DCK-007): bold, italic, underline, strikethrough, font, size and colour on the selected characters; alignment, lists, indent and spacing on the paragraphs it touches; its own undo, styled copy/paste, and one undo step on Apply — saved in PPTX and ODP
- Object drag with snap-to-grid (20px) via GestureDrag
- Slide transitions: Fade, PushLeft, WipeLeft, CoverLeft, SplitHorizontal
- Speaker notes pane (collapsible GtkExpander with auto-save)
- Module refactor: canvas.rs, toolbar.rs, sidebar.rs extracted from window.rs

### suite-common
- Generic Command<T> + UndoManager<T> shared undo infrastructure
- NumberFormat engine (General, Number, Currency, Date, Percent, Scientific)
  with Excel serial date conversion
- Event Broadcaster<H> + Listener<H> system
- Maps to LibreOffice svl/ patterns: SfxUndoAction, SvNumberFormatter, SfxBroadcaster

### Infrastructure
- 15+ Rust crates leveraged (ironcalc_base, calamine, rust_xlsxwriter, num-format,
  chrono, image, zip, quick-xml, pulldown-cmark, pangocairo, regex, cairo-rs, rdocx, zspell)
- LibreOffice source at ~/dev/libreoffice-core/ used as architecture reference
- 52 GitHub issues closed total
- 10 remaining issues are v2 enhancements

## v1.0.0 (2026-06-23)

First release of the Hanthor Rust Office Suite — a GNOME-native office suite
written in Rust with GTK4 and libadwaita.

### Letters — Word Processor
- Tabbed documents with drag-to-new-window support
- Rich text formatting: Bold, Italic, Underline, Strikethrough, Highlight
- Markdown macros: type `**bold**`, `*italic*`, `# heading` for auto-formatting
- Find & Replace overlay with case-sensitive toggle
- Paragraph styles: H1-H6, Code, Blockquote
- Text alignment: Left, Center, Right, Justify
- Font size increase/decrease
- Bullet and numbered lists with auto-continuation
- Insert image (file picker + drag-and-drop), link, Markdown table
- File I/O: Markdown, HTML, DOCX, PDF export via Typst
- Spell-check toggle
- Auto-save timer
- Undo/Redo (Ctrl+Z/Y)

### Tables — Spreadsheet
- Cairo-rendered grid with column headers and row numbers
- Cell editing via double-click overlay
- Formula evaluation via IronCalc engine (83 functions)
- Multi-sheet workbooks with tab switcher
- File I/O: XLSX, ODS, CSV import/export
- Copy/paste TSV clipboard (cross-app exchange)
- Column auto-width on double-click divider

### Decks — Presentations
- Slide sidebar with AdwOverlaySplitView
- Cairo slide canvas with Pango text rendering
- Shapes: rectangles, circles
- Image insertion via file picker
- Fullscreen present mode with keyboard navigation
- Slide management: add, delete, reorder
- File I/O: PPTX via zip + OpenXML

### Infrastructure
- All three apps build as Flatpaks
- GSettings for preferences persistence
- GNOME HIG-compliant UI (libadwaita, AdwTabView, AdwHeaderBar)
- Keyboard shortcuts with AdwShortcutsDialog
- Dark mode support (system + manual toggle)
- Responsive toolbar breakpoints
- CI: cargo check, clippy, test, Flatpak build
