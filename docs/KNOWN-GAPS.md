# Known gaps

Status: **draft for Phase 4** of [RENDER-PARITY-ROADMAP.md](RENDER-PARITY-ROADMAP.md).
Phase 4 moves an app to "usable for everyday documents" only with a
documented set of known gaps beside the scorecard and the Tier C run on the
release candidate. This is that set, kept current as gaps are found and
closed. It does not claim any app is usable yet: Phase 3 (Tier C green on
the real corpus) has not exited.

Each entry says what differs from LibreOffice (the render lab's reference),
how it shows, and where it is tracked. "Open PR" means a fix is written and
waiting to merge. "Fixed on main" means it has merged but no Tier C run on
a release has confirmed it yet; the row goes once one has.

## Letters

| Gap | How it shows | Tracked |
|---|---|---|
| Table cell lists ignore the indent the paragraph declares | Numbered/bulleted items in a table cell sit about 25 px right of Writer's (transparency-information, sma-positive-result) | Fixed on main (#2409: cell lists resolve their declared indent; #2410 keeps them on save). A review of #2410 reads the code as numbering items in different cells `1.` each, where Word counts on through the table; not yet confirmed by a test |
| Word bullet glyphs other than the default dot (`-`, `o`, Symbol/Wingdings) | Every bullet level draws `•` | Fixed on main (#2374) |
| Legacy Word form checkboxes (`FORMCHECKBOX`) | No box drawn | Fixed on main (#2372) |
| A ruled table's top rule takes no height | Text below ruled tables drifts up by the rule width; a full page can gain a line Writer pushes to the next page (annex-a page 5) | Fixed on main (#2382) |
| ODF links whose span names a character style | Drawn in the span style's colour (Word's Hyperlink blue) where Writer draws its link navy | Fixed on main (#2383) |
| Content controls (SDT) placeholders inside table cells | Placeholder text in cells not shown (tier-2-3 notification) | Fixed on main (#2394: a control around a cell or row keeps it) |
| EMF/WMF images | Not drawn | EMF: open PR (a GDI player in `suite_common::emf`, shared with Decks and Tables); WMF not started |
| ODT frames, page-break spacing and one-sided margins | A frame's line too short; space above lost after a page break; a style giving one margin loses the other | Fixed on main (#2371, #2375, #2377) |
| Numbered items from 10 on | A wider label ("10.") measured as "1.", so the text did not tab on past it | Fixed on main (#2412) |
| Small drift on long forms | Up to ~4 pt by mid-page on crime-supervisor-declaration-form, one paragraph wrapping a word differently; its tables have no heading rows, so repeated headers are not the cause | Not yet root-caused |
| Repeated table header rows (`w:tblHeader`, `table:table-header-rows`) | A table that runs onto another page did not repeat its heading row there, so the continued rows started a heading's height higher than Writer's and the page held more. No table in the real corpus with heading rows crosses a page (expression-of-interest-form, tier-2-3 notification), so the lab does not show it | Fixed on main (#2504: repeated at the top of each continued page; kept through a save) |
| List labels in their level's own face (`w:lvl/w:rPr/w:rFonts`) | A "●" in Noto Sans Symbols or an "o" in Courier New drawn in the item's face, and the line not as tall as the label's face makes it; a page of bullets runs about a pixel a line short of Writer's (dcms-business-appointment-rules) | Fixed on main (#2417: docx, and `w:textAlignment top`; #2425: an ODT level's face); ODT `style:vertical-align` is #2424 |
| Underlines on screen between pixel rows | A thin underline drawn as two pale rows instead of one in its colour; links read light blue (sma-positive-result-call-checklist) | Fixed on main (#2416) |
| ODT headers set as tables, and label frames narrower than their text | A header's right-aligned text ("FINANCE BILL" in a table's last column) ended at the margin, not at the column's edge, about 5pt right of Writer's, and 33pt left of it on a page with wider margins; a 0.49in "OFFICIAL" frame was drawn on one line where Writer keeps the frame's width and wraps it (explanatory-note-2 page 5). Writer breaks the label one letter later ("OFFICIA / L") because Pango measures "OFFICIA" 0.08pt wider than the box | Fixed on main (#2506) |
| Contour wrap (`style:wrap-contour`) | Text beside a picture kept clear of its whole box where Writer follows its drawn outline: a right-aligned title beside a logo wrapped a word earlier than Writer's (opt-out-form-accessible-version page 1: "UK / Armed Forces" for "UK Armed / Forces"). Word's tight-wrap polygons are still not read | Fixed on main (#2507); Word's tight wrap is #2513 |
| ODT automatic styles that state their own spacing under a contextual parent | Their space below dropped as if contextual spacing still applied; list items packed together where Writer leaves 8pt between them (notes-on-the-completion-of-form-w1) | Fixed on main (#2418) |
| A page's last line at more than single spacing | The line had to fit whole, where Writer only needs room for its text, so a page ended one line early and the next page started a line low (opt-out-form-accessible-version page 2, 13pt low) | Fixed on main (#2523) |
| Word text boxes aligned to the page's top or bottom | Their text stood 2mm nearer the edge than Writer draws it ("OFFICIAL" in crime-supervisor-declaration-form's header and footer) | Fixed on main (#2524) |
| White highlight (`w:highlight w:val="white"`) | Drawn yellow, where Word and Writer draw nothing (dcms-business-appointment-rules) | Fixed on main (#2525) |
| A line that only just fits its column | Pango's exact advances run a few hundredths of a point wider or narrower than Writer's, so a line at the edge breaks one word differently (dcms-business-appointment-rules' last cell, a line long). Rounding each glyph to a twip fixed that line and broke another (`letters/indents`), so Writer's rule is not yet known | #2526 |
| Horizontal text scale (`style:text-scale`, `w:w`) | Not read: text Writer stretches draws at its natural width, 5% narrower in declaration-of-vessel-operation's "Heading 3" (its Tier B is amber) | #2530 |

## Tables

| Gap | How it shows | Tracked |
|---|---|---|
| Sheet pictures (logos) | Not drawn; rows under a form's logo look empty | Fixed on main (#2380) |
| Sheet pictures on save | Pictures are dropped on save (the package scan warns) | Fixed on main (#2380: saved at their cell, offset and size; shapes still dropped) |
| Formulas referring to another workbook | Shown as `#REF!` instead of the cached value | Fixed on main (#2381: loads the cached value; the link itself is not kept, as the package scan warns) |
| Hidden rows/columns in ODS (`collapse`/`filter`) | Shown | Fixed on main (#2368) |
| Fonts the Flatpak doesn't have (Aptos, Tahoma, Verdana, Segoe UI, Palatino Linotype, ...) | Measured in the Tier C VM (render-parity run 44941036908, `vm-work/fonts-<app>.log`): the GNOME 50 runtime draws Verdana, Tahoma, Aptos, Humnst777 and Yu Gothic in DejaVu Sans, Segoe UI in Adwaita Sans and Palatino Linotype in TeX Gyre Pagella (a Palatino metric clone). The reference container differed for all of them: it drew the DejaVu ones in Noto Sans, about 8% narrower (statistical-release, set in Verdana, is Tier A green and Tier C amber at 55pt displacement; LibreOffice with DejaVu Sans lays it out within 1px of the Tier C capture), and lacked Pagella and Adwaita Sans. Documents set in those are Tier A green and Tier C amber because the reference falls back further than the app does | Palatino fixed on main (#2423: the reference container installs `fonts-texgyre`, so LibreOffice draws TeX Gyre Pagella as the Flatpak does; explanatory-note has been Tier C green on every nightly since). Fixed on main (#2500): the container prefers DejaVu Sans for the families the runtime draws in it, and installs GNOME's adwaita-fonts release for Segoe UI → Adwaita Sans |
| Sheet view zoom (`zoomScale`) | Opens at 100% where Excel opens at the file's zoom | Not started |
| ODS conditional number formats (`style:map` by sign) | Negatives as `-2` and zero as `0` where Calc shows `(2)` and `-` (hmt-annual-report core tables) | Fixed on main (#2390) |
| Merged blocks bordered cell by cell; fills on half pixels | Inner borders drawn through merged text; grey seams between filled rows after a fractional-height row (ewco-claim-form) | Fixed on main (#2391) |
| Rich text in a cell (xlsx runs) | Every run in the cell's one font: a bold title's small italic version line, bold labels in a notes box | Fixed on main for xlsx (#2392: read, drawn, saved); ODS `text:span` styles not read |
| Hyperlinked cells | Drawn in the cell style's blue where Calc draws a cell's link navy (otsi-annual-review, record-of-non-lethal-actions) | Fixed on main (#2415, the port of #2393, which had merged into its stacked base after that branch had merged); a cell typed over after load stays navy until the file is reopened |
| Wrapped Calibri text in the Flatpak | The GNOME runtime's Carlito keeps part of its line height in a line gap, which Pango leaves out: wrapped lines sat 1.0 em apart where Calc puts them 1.22 em apart (fiscal-risks, june-2026 forecast) | Fixed on main: a line gap over a tenth of the line is put back |
| Rows Calc sizes to wrapped text | A row without a set height was up to a line shorter or taller than Calc's (competition-in-uk-electricity-markets, supervising-panel) | Fixed on main: Calc's row height and line count, measured on LibreOffice 24.2.7. Still open: `wrap-wide-default-font`, and fruit-and-vegetable's text about 1px off in rows that now match |
| Bordered or filled cells with no text, past the data | Left out of the printout and the PDF export; Calc prints them | Fixed on main |

Render-lab note: the Tables `scale` metric compared our grid with a
printout shrunk by the file's print scale; open PR #2384 compares against
the cells at their own size.

## Decks

| Gap | How it shows | Tracked |
|---|---|---|
| Explicit table cell borders (`a:lnL`/`lnT`/`lnR`/`lnB`) | Not drawn; only the table style's rules show | Fixed on main (#2401: edges, no-fill and the cell's typeface); #2365 is superseded |
| Chart titles | Not drawn | Fixed on main (#2379; #2363 scales the title's and the chart's text size with a slide not 13.33 inches wide) |
| Theme-coloured, horizontal and percent-labelled charts | Bars in the accent colour, columns where the file has bars, labels without % | Fixed on main (#2363) |
| Paragraph line spacing (`a:lnSpc`, ODP `fo:line-height`) | Lines at default spacing | Fixed on main (#2353) |
| A deck opened with no session bus | Decks aborts (Mandelbrot watch) | Fixed on main (#2373) |
| Text columns (`numCol`) | One column | Fixed on main (#2366) |
| Mirrored pictures lose the mirror when cropped, and in export | Picture unmirrored | Fixed on main (#2367) |
| All caps / small caps (`cap`) | Text drawn as typed | Fixed on main (#2378) |
| Shrink-to-fit (`normAutofit`) and trailing line breaks | A break that ends a paragraph took no line, so centred titles ending in `<a:br/>` sat half a line low; the fit scaled the font alone where Impress closes the line spacing to 90%/80% first | Fixed on main (#2388: Impress's own search; whole-point rounding of shrunk sizes not repeated) |
| Table style headers and first columns | Header rows drawn bold in every style, and a marked first column painted as the header, where Impress bolds only Light Style 1's and paints the first column as the header only in the medium styles | Fixed on main (#2387) |
| Bold from the deck's own table styles (`ppt/tableStyles.xml`) | A custom style's header and first-column weight ignored | Fixed on main (#2405) |
| Run sizes on a deck not 10 inches wide | Rounded to half points after scaling: a 19 pt run on a 13.33-inch deck drew at 14.5 pt, not 14.25, and saved back as 19.33 pt | Fixed on main (#2407) |
| Superscript and subscript (`a:rPr baseline`) | Drawn full size on the line: a PDF-converted dashboard's superscript data-table labels ("CIRNAC", "NRCan" at `baseline="33333"`) were too big for their boxes and wrapped (dashboard-overpayment-project-2019) | Fixed on main (#2508: drawn at 58% of the size, raised a third or lowered a quarter; kept on save; the file's exact shift is not kept) |
| A master's or layout's text box look, and its hidden shapes | A master or layout text box kept only its runs: a right-aligned classification label ("PROTECTED B") was drawn from its box's left edge, clear of the white patch each slide puts over it, and think-cell's hidden data shape drew as a broken picture in the corner (future-delivery-structure, every slide) | Fixed on main (#2509) |
| A chart's own labels (`c:userShapes`) | Text the chart's author laid over it not drawn: a doughnut's "5.25%" in its hole and its "Complete / Forecast" key (aiva-progress-dashboard slide 2) | Fixed on main (#2510: read as text boxes over the chart; saved as slide text boxes) |
| A paragraph that opens on a line break | The break was sized at the default 18pt, not as the text it breaks, and a title with an exact line pitch was measured against that small first line: its lines spaced far too wide, so shrink-to-fit took it to 75% where Impress draws 90% (ccrm-dgpod's cover) | Fixed on main (#2511) |
| Large text in a variable font with an optical-size axis | Pango set Adwaita Sans's `opsz` (14 to 32) to the size drawn, so a 48pt Segoe UI title took the display cut, about 6% narrower than Impress's text cut, and kept on one line a title Impress wraps (cnsc-collaborative-roundtable, every title) | Fixed on main (#2521) |
| ODP text looks, shapes and backgrounds from Impress | Fonts, sizes, bullets and alignment set on master or frame styles were ignored, so a deck made in Impress opened with tiny titles; text in shapes, lines, connectors, freeforms, picture crops, highlight, caps, and gradient or picture backgrounds were not drawn; slides that hide the master's objects drew them | Fixed on main |
| ODP flips and arrowheads | Not read from ODP: a flipped shape is drawn unflipped, a connector without its arrows | Not started |
| ODP shapes filled with a picture or a see-through gradient, radial gradients | Drawn with one flat colour; a radial gradient is drawn as a straight one | Not started |
| ODP custom shapes with no preset name | Impress's own shape drawn as its box | Not started |
| Impress's line height (as high as the font), saved to pptx | A pptx can't say it: the lines come back at PowerPoint's height, up to a few points different | Not started |
| A master's gradient or picture background, saved to pptx | Only its colour is saved; a tiled picture on a slide is stretched | Not started |

## Not gaps

Differences the render lab reports that are not rendering bugs, so they are
not listed above:

- Fonts that differ between the Flatpak runtime and the reference container
  shift OCR word positions by a point or two.
- xlsx column widths follow Excel, not Calc. Tables draws `<col width="w">`
  at Excel's 7 px per character (Calibri 11 or Arial 10): widths 10, 20 and
  40 are 70, 140 and 280 px. LibreOffice 24.2 draws them at the default
  font's unrounded digit width, about 7.4 px: 74, 148 and 296 px (measured
  on a ruled test workbook). A wide column can therefore wrap a line Calc
  keeps whole (competition-in-uk-electricity's 159-character column A wraps
  "markets." onto a third line). Matching Calc would put every xlsx column
  about 6% off Excel, so this is kept as a deliberate difference.
- LibreOffice lays text out with hinted glyph advances at its render size,
  so Liberation Sans (Arial) runs about 3% off ours at small sizes. A line
  near its box's width can wrap one word differently (pcm-draft-hcm-data
  slide 3: "AI | Steering" where LibreOffice keeps "AI Steering"), which the
  lab counts as a lost line. The sizes and box widths match; only the
  advances differ. Letters' opt-out-form-accessible-version title wrap
  ("Armed" on its second line where Writer keeps it on the first, its amber
  in every tier) looked like the same kind but is not: the title runs beside
  a logo that Word wraps tightly to its outline (#2507 reads ODF contour
  wrap; Word's tight-wrap polygons are #2513).
- Decks draws a doughnut's hole at the file's `c:holeSize`, while LibreOffice
  26.2 draws a 50% hole. The `decks/chart-doughnut-thin-theme-colours` fixture
  uses a 50% hole to compare ring size, arc and colours; the real deck uses 87%.
- A Tier C capture is a window, not a page: Tables shows the grid on screen
  where LibreOffice prints a page (`compare.py` `window_to_page`).
