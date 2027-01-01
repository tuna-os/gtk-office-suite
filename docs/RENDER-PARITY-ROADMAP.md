# Render Parity Roadmap

Date: 2026-09-24 · Status: **active. Phase 2 exited 2026-10-01 (#1198); Phase 3 is next**

## Why this exists

The apps do not work as WYSIWYG editors. Most of what the document models
hold is never drawn, and nothing in CI would notice. Every existing
compatibility number (CommonMark 652/652, LibreOffice ↔ Letters 109/109, …)
measures **file content**. None of them measures **what the user sees**.
A feature could be marked ✅ in PARITY.md while being invisible on screen,
and many are.

This roadmap sets one rule and builds the tooling to enforce it:

> **A visual feature is not done until a screenshot of the running app,
> taken on the same document, matches LibreOffice's rendering of that
> document within a recorded budget.**

That is a comparison against LibreOffice on screen, not only on the saved
file.

## Where we actually are (audit 2026-09-24)

Taken from the code, not from PARITY.md. File:line references are on the
audit branch.

### Letters: the editing surface is not a page layout

- `PageContainer` (`letters/src/page_container.rs`) draws grey page
  rectangles, then places **one `GtkTextView` spanning every page and
  every gap**. Text does not reflow per page. It runs over page gaps and
  top/bottom margins.
- Pagination (`letters/src/layout.rs`) lays out *unstyled* text in the
  default font. Headings, spacing, images and page breaks don't affect
  where pages break. The result only decides how many grey rectangles to
  draw.
- PDF export goes through **Typst** (`suite-export`), a second,
  independent layout engine. Print preview is a third one (plain unstyled
  Pango). Screen, print and PDF therefore can never agree.
- These exist in the model but are **not drawn**: font family, font size,
  text colour, super/subscript, space before/after, left/right/first-line
  indents, tab stops, block quotes, named styles, footnote bodies, real
  columns, rich headers and footers, and `{total}` in page numbers.
- Lists are literal `- ` / `1. ` text, not list layout. Tables are
  **pipe-separated text** (`| a | b |`), not a table.
- "100%" zoom is not a physical size. `PageContainer` scales the page to
  the window width, `((width − 48) / page_width_pt).min(1.5)`, which treats
  points as pixels and caps at 1.5 px/pt. A Letter page is 918 px wide in
  a 1100 px window, while 100% at 96 DPI would be 816 px, and it shrinks
  with the window. The zoom slider multiplies that. WYSIWYG needs 100% to
  mean 96/72 px per point, with fit-to-width as a separate zoom mode.

### Tables: the model drops most cell formatting on import

- `grid_render.rs::draw_grid` draws values, number formats, borders (always
  black; `CellBorder.color` ignored), numeric conditional fills, sizes and
  selection.
- These exist in the model but are **not drawn**: merged cells, frozen
  panes, charts on the grid (they only appear in the chart dialog preview),
  and border colour.
- These are **not in the model at all**: per-cell font, bold/italic, size,
  text colour, fill, horizontal/vertical alignment and wrap. Every cell is
  left-aligned, one line, in the default font.

### Decks: shape styling is hardcoded

- `canvas.rs::draw_slide_multi` draws every rectangle **hardcoded blue** and
  every ellipse **hardcoded red**. Text colour is guessed from background
  brightness.
- Run colour, font family, highlight, links and super/subscript are not
  drawn. Master ellipses and images are skipped.
- These are **not in the model at all**: fill, stroke, opacity, gradients,
  shadows, placeholders with inherited layout styles, tables, charts and
  groups.

### Tooling: nothing looks at pixels

- `tests/gui/visual_golden.py` is a stub. It compares images if you hand it
  two, but nothing captures them and `tests/gui/goldens/` does not exist.
- The LibreOffice oracle tests compare text and structure only.
- The README screenshots come from demo documents written to avoid the gaps
  above.

## The instrument: the render lab

`tools/render-lab/` answers one question per feature: *did it render, and
how close is it to LibreOffice?*

```
 fixtures.py ──► one tiny .docx/.xlsx/.pptx per feature  (+ manifest.json)
      │
      ├──► LibreOffice headless ──► PDF ──► pdftoppm @96dpi ──► reference PNG
      │
      ├──► Tier A: in-app offscreen render of the document surface ──► PNG
      ├──► Tier B: app under gtk4-broadwayd, screenshot by headless Chromium
      ├──► Tier X: app under Xvfb + WM, screenshot of the X root (existing)
      └──► Tier C: shipped Flatpak in a GNOME VM (QEMU), screendump
                         │
                 compare.py ──► per-fixture metrics ──► report.html + summary.json
```

### Fixtures: one feature per file

`fixtures.py` generates the documents with python-docx, openpyxl and
python-pptx (the Letters and Decks ones are written in
`fixtures_letters.py` and `fixtures_decks.py`). These are foreign writers,
so our readers see input we didn't produce. Each file isolates one feature
(`letters/bullet-list`, `tables/merged`, `decks/shapes` …). Its manifest
entry states in one line what must be visible. When something regresses,
the red row names the feature.

A second corpus of *real* documents (government forms, open-data
spreadsheets, published decks) is in `tools/render-lab/real_corpus/`
(Phase 3, #1200). The single-feature corpus finds bugs; the real corpus
shows whether users would notice.

### Reference: LibreOffice

`soffice --headless --convert-to pdf`, then `pdftoppm -r 96`, gives one
PNG per page or slide at the same 96 DPI our apps draw at 100% zoom. The
fonts are pinned in the container so both renderers see the same faces:
Liberation, Carlito, Caladea, DejaVu, Noto. Otherwise we would be
measuring font substitution, not layout.

How the reference lines up with each app:

| App | Our surface | LibreOffice surface | Alignment |
|---|---|---|---|
| Letters | page N of the page view at 100% | PDF page N | Exact: same page box, same DPI |
| Decks | slide canvas scaled to the slide size | PDF page = slide | Exact: same aspect, resampled |
| Tables | column/row headers plus the used range and the empty columns its text overflows into, as drawn at 100% zoom with "Show gridlines" off | PDF of the sheet with headings on and gridlines off, cropped to its ink (the same headers and cells) | The size ratio of the two is reported as `scale`. Then both are cut to their cells: Calc prints headings boxed in black and we shade them, so headings are left out. Ours is resampled onto LibreOffice's cells. Gridlines are off on both sides because they are view furniture (Calc prints them black, screens draw them faint) and a printed gridline hides a thin cell border. |

### Second reference: the Craft engines

LibreOffice is a second implementation of the Office formats, with its own
choices; most visibly it substitutes fonts, so a Calibri deck set in a
wider face wraps every line differently from PowerPoint. WordCraft,
GridCraft and DeckCraft ([storytold](https://github.com/storytold);
MIT/Apache, pure Rust) aim at what Office shows and convert headlessly.
`tools/render-lab/craft_render.py FIXTURES OUT [--craft-bin DIR]` renders
the Office Open XML fixtures with them as `craft-N.png` beside `lo-N.png`;
`pixel_diff.py OUT --ref craft` scores ours against them and
`--ref craft --tier lo` scores LibreOffice against them. Where both
references agree, a difference from both is ours; where they disagree,
check the page before chasing either.

It is a second opinion, not the gate: the ratchet still scores against
LibreOffice. OpenDocument files have no Craft reference (GridCraft imports
an .ods as data alone). For spreadsheets, Craft prints like Excel: each
sheet's own page setup and only the active sheet. So it is comparable with
the export lab's printouts (`lo_render.py --keep-print-scale`), not with
the screen tiers' unscaled whole-workbook reference.

### Capture tiers: what each one proves

| Tier | How | Proves | Cost | Runs |
|---|---|---|---|---|
| **A: offscreen** | Test-only `render-dump` action. It renders the document widget through the **same** snapshot path GTK uses on screen (`gtk::WidgetPaintable` → `gsk::Renderer::render_texture`) and saves a PNG per page/slide. Decks and Tables can reuse their Cairo `draw_*` functions directly. | Our drawing code draws the feature. No window manager, so no flake. | ~1 s/fixture | every PR |
| **B: Broadway + browser** | App runs with `GDK_BACKEND=broadway` against `gtk4-broadwayd`. Playwright Chromium connects first, then the app starts **maximized** in a 1100×1700 viewport, the same size Tier A uses (see the Broadway notes below). The page is found in the screenshot by template matching against the app's own on-screen render from the same process (`A-1.png`, or `S-1.png` for Decks), and rejected if the best match is off by more than 4 grey levels. | The pixels reached a **real display client** through a real GDK backend. The widget mapped, allocated and painted inside a real window. This catches the class of bug where `snapshot()` works offscreen but the widget is never mapped (see PR #86). Anyone can open the live session in a browser. | ~5 s/fixture | every PR |
| **X: Xvfb** | Existing harness (`tests/gui/`), X11 backend, matchbox WM, mss capture. | The same as B on the X11 backend, and it keeps AT-SPI journeys and synthetic input working. | ~5 s | every PR (journeys) |
| **C: VM** | QEMU/KVM boots a GNOME image, installs the **built Flatpak bundle**, launches it with the fixture on Wayland/Mutter with the GL renderer, and captures with a QMP `screendump`. | The **shipped artifact** renders on a real desktop: the Flatpak runtime's own fonts, GL/Vulkan GSK renderer, portals, fractional scaling. Tiers A/B/X run the debug binary on the software renderer and cannot see these. | ~3 min/run | nightly + release gate (needs `/dev/kvm`: GitHub-hosted runners have it) |

A/B/X should agree with each other almost pixel for pixel. **A
disagreement between tiers is a bug in its own right**, usually "drawn
offscreen but not on screen". LibreOffice is compared against Tier A, and
Tier B is compared against Tier A: `compare.py` reports the mean grey-level
difference between them per fixture ("Tier A↔B"). Above 3 grey levels it is
listed as a disagreement in the report and in `summary.json`
(`tier_disagreements`). Agreeing tiers measure 0.0–1.7.

Broadway notes, learned the hard way (GTK 4.14):

- GDK's Broadway backend starts with a hard-coded 1024×768 monitor. The
  app presents its window before broadwayd's real screen size arrives, so
  a default-sized window is clamped to 1024×768 and never grows. The only
  toplevels GDK resizes when the screen size arrives are maximized ones
  (`_gdk_broadway_display_size_changed`). So Tier B seeds
  `window-maximized=true`, and the browser viewport is exactly the window
  size Tier A uses.
- The Broadway renderer rasterizes a cairo node's recording surface from
  (0, 0) without subtracting the node's origin. A cairo node whose bounds
  don't start at (0, 0) shows its content shifted by that origin and
  clipped. This is still the case on GTK `main`. `snapshot.append_cairo`
  always folds the current offset into the bounds, so custom widgets must
  build a `gsk::CairoNode` at (0, 0) and wrap it in a `gsk::TransformNode`
  (see `PageContainer::snapshot`). Other renderers draw both forms
  identically. We confirmed this on X11 with the cairo and GL renderers.

### Metrics

Pixel-exact equality with LibreOffice is neither possible nor the goal: the
two apps use different line-breakers, hinting and spacing heuristics. Each
fixture reports four numbers instead, and the budget is set per fixture:

1. **Ink**: does the region LibreOffice drew anything in contain
   non-background pixels in ours? 0 means *not rendered*. This is the
   binary check the product is failing today, and it gates first.
2. **Text geometry**: Tesseract word boxes on both images. We record the
   fraction of LibreOffice's words found in ours, the median word-centre
   displacement in points, and the line count delta. This catches wrong
   fonts, sizes, spacing, indents, margins and alignment without caring
   about anti-aliasing. Also **lost lines**: LibreOffice's text lines (as
   Tesseract groups them) of three or more words with half or more of
   their words missing from ours. Any lost line keeps a fixture from
   green: the word fraction is page-wide, so a page's one broken line
   (a header, a caption) could not move it (see below).
3. **Colour**: whether each salient colour cluster in the reference (a
   fill, a text colour) is present in ours within ΔE 10, and roughly where.
4. **SSIM**: structural similarity on grayscale images downsampled 4×. A
   single overall "looks like it" number, used for trend lines and not
   gated alone.
5. **Scale** (Tables only): the size of our headers and captured cells relative
   to LibreOffice's for the same cells. More than ±10% off is not green.

Every fixture gets a verdict: **red** (ink = 0, or words found < 50%),
**amber** (rendered but outside budget) or **green**. The verdicts are
committed as `tools/render-lab/baseline.json` and **ratcheted**: a fixture
may move toward green, never away.
The same rule applies to the existing oracle corpora.

#### Known metric artifacts (left amber on purpose)

Three scoring rules keep tesseract's misreads out of the word score without
loosening any budget (`compare.match_words`, `compare.reference_words`):

- Same-text words pair nearest first over the whole page. Pairing in
  reading order let one word missed on our side shift every later repeat
  of it a line down: `letters/font-sizes` read 14pt of displacement on a
  page that matches LibreOffice's to within 2px.
- A word OCR reads off LibreOffice's picture that LibreOffice did not print
  (its PDF text layer, `lo-<n>.txt`) is left out where nothing on our side
  matches it: "8pt" read as "spt", a bullet read as "e", H2O read as "ho".
  No rendering can match a misread of the reference. Matched, it counts:
  text inside a picture (a deck's "Government of Canada" logo) is in no
  text layer but is on both pages. A misread of ours still counts against
  us.
- A printed word also counts as found when ours matched an *alternate read*
  of it: an unprinted reference read of the same length over the same box
  (the 4x and 6x passes can read one cell as both "r9c2" and "ric2"), paired
  within 6 px, where the pixels of both pages show the same glyphs
  (`same_glyphs`). Text alone cannot tell a shared misread from a page of
  ours that really shows "ric2" (`tables/fit-to-width`, #1937).
- When `rescue_unread` reads a word on the reference crop but OCR still
  disagrees on our light-background crop (for example `r11` on sharp 1×
  table cells in `decks/table-height-sweep`, #3402), `same_glyphs` confirms
  whether both pages draw the same glyphs there.

That turned `letters/font-sizes` and `tables/number-formats` (render), and
`letters/nested-list`, `letters/super-subscript` and `tables/chart-pie`
(export) green; their pixels already agreed. Pairing nearest first also
showed a real gap the old order hid: the pay-centre impact deck's page 5
loses its "Since May 2024" callout, so its Tier A is amber.

A fixture stays amber, rather than having a threshold tuned, when its
images show our rendering matches LibreOffice's and the metric is what
disagrees. Recorded here with the measurement, so nobody "fixes" them by
loosening a budget:

- **`letters/table`** (2026-09-25, re-measured 2026-09-26). Cell text sits
  within 0.2 pt of LibreOffice's; Tesseract misreads one cell label in ours
  ("R1C1" as "rici", unhinted glyphs at 12 px) and so 8 of 9 cell words
  match (up from 6 of 9 with the magnifier fallback below, which rescues
  "r1c2" and "r1c3" but not the "r1c1" cell).
- **`tables/wrap-text`** (2026-09-26, #920). The fixture expectation holds
  on both sides: A1 wraps onto three lines and row 1 grows. Every metric
  but one is inside budget (words 1.0, lost lines 0, scale 1.03x against
  a ±10% bar, displacement 3.75 pt against a 6.0 bar, identical in both
  tiers); SSIM alone is 0.43 against a 0.75 bar, so the fixture is amber.
  The SSIM gap is a one-word line-break difference: we break "This long
  text | wraps inside | a narrow cell", the LibreOffice print-PDF oracle
  breaks "This long text | wraps inside a | narrow cell", and the
  reflowed lines plus the resulting row-height shift dominate the
  structural score on this tiny crop. Our side is Excel-faithful: the
  column reads width 12 as 84 px at Calibri 11's 7 px digit width
  (`width_chars_to_pixels`, pinned by unit test), the wrap flag round-trips
  through xlsx, and the row auto-fits on open. Excel's own breaking
  depends on printer metrics, so the headless-PDF oracle is not Excel
  here; re-breaking our text to match LibreOffice's pixels would tune the
  product to the oracle against the owner's Excel-faithful call.
  The independent wrap check (#1110) now counts three text bands in each
  raw capture and requires row 1 to be at least 2.5 column-heading heights,
  with no text touching the top or bottom edge. It measures both the
  reference and our capture before alignment can resize away a row-height
  regression. For this single-cell fixture only, that check replaces the
  SSIM gate; SSIM remains reported and every other budget still applies.
  Missing framing or a failed check keeps the fixture non-green, even with
  high SSIM. The measurements appear in report.html and summary.json.
  Replaying the CI captures makes tiers A and B green; Tier C remains
  amber until measured.
- **`tables/paginated-columns`** (2026-12-09, #1935). A screen-versus-print
  difference, not a drawing defect. The fixture's columns (45, 42 and 60
  wide) exceed the A4 portrait printable width. LibreOffice prints them
  down-then-across, so its page 1 holds column A only (pages 3 to 6 hold B
  and C). Tables shows A, B and C side by side in one continuous grid, and
  that grid is drawn correctly. `align()` squeezes our three columns into
  the reference's one-column box, which is where the scale (1.94x), words
  (6%) and displacement (155.8 pt) misses come from. The print-scale half
  of this class is tracked in #2384. Left amber rather than loosening a
  budget; going green needs a reference that does not paginate
  (fit-to-width, or a page-window match across the pages), which has to be
  confirmed against a real CI render-lab run. A page-break view in Tables
  would be a feature, not a parity fix. See `docs/RENDER-REAL-1334.md`.

The two remaining are OCR of very small or non-word glyphs, not
rendering. They go green when the metric can read them. The named next candidate, a larger
OCR scale for small text, was tried on 2026-09-26 (Tables 4x to 6x,
re-scored over all 16 Tables fixtures with no other code changed):
chart-scatter reads 27 of 29 (the two "7"s come right, a "5" drops
elsewhere), but chart-pie drops to 6 of 11 and number-formats goes blind
on both sides (3 of 3, a vacuous green that no longer tests the "###"
display). A shared scale change trades one fixture's noise for another's,
so the scale stays and these fixtures stay amber. Any future attempt has
to be checked against every app's verdicts first, since `compare.py` is
shared.

The vindicated variant landed the same day (OCR-metric stream): sparse
grids read at 4x *and* 6x, unioned, the union only adding reads — so the
6x pass can never take what 4x found, which rules out both the blindness
and the trade. Re-scored over every fixture in all three apps against CI
run 36249199562's images: `tables/chart-scatter` goes 26/29 to 28/29
green in A and B with the reference at its full 29 words (not blind;
the "7"s come right at 6x, "2.5" still reads "22" at both scales);
`tables/chart-pie` (8/12) and `tables/number-formats` (3/5) are
byte-identical; all 27 Letters and 9 Decks fixtures score identically;
the only other movements are `tables/chart-line`/`chart-area` 23/24 to
24/26 (the 6x pass adds two reference reads, one matched) and
`tables/frozen` 0.976 to 0.992, all still green. `tables/chart-scatter`
is green, not an artifact, from here on.

The magnifier fallback landed the same day (OCR-metric stream, rebased onto
the union above): a word the page-wide pass cannot match gets one closer
look — its own box plus a 4 px pad, magnified 3x and read as a single word.
A rescue counts only when both sides read the same non-empty word at the
same location, so it measures cross-image agreement, never lowers a budget
(all green thresholds untouched), and can only move words toward found.
Re-scored over all 52 fixtures in all three apps against main's images,
with and without the fallback on the identical PNGs:
`letters/font-sizes` amber to green in A and B (8/10 to 9/10 words,
displacement 14.8 to 2.2 pt; the rescued "text" reads as itself on both
sides, the 8 pt line's split read still misses);
`tables/chart-pie` amber to green in A and B (8/12 to 11/12, displacement
1.8 to 1.3 pt; the rescued "3", "7" and "5" read as themselves on both
sides, the Q4 legend label still misses);
`letters/table` improved but stays amber (6/9 to 8/9 words, lost lines 1
to 0; the rescued "r1c2" and "r1c3" read as themselves on both sides);
`tables/chart-scatter` green at 29/29 (up from 28/29, no verdict change —
the union had already greened it);
`letters/footnotes` green at 50/50 (up from 48/50) and
`tables/chart-line`/`chart-area` green at 25/26 (up from 24/26). No other
fixture in any app moved, including `tables/number-formats` ("###"
hallucinates too chaotically per rendering for any two reads to agree) and
`tables/wrap-text` (no unmatched words; amber on SSIM, out of scope).
`letters/font-sizes` and `tables/chart-pie` are green, not artifacts, from
here on.

The magnifier's single-word read was later joined by a line read
(2026-12-12, #2759): when the 3x psm-8 crop still reads differently on the
two renderings, the same crop is read as one line (psm 6) at 4x, with the
same agreement rule. `tables/paginated` was amber on three lost lines,
all on page 2: tesseract read its lighter "5" as "s" in `R50C3`, `R57C1`,
`R57C2`, `R59C2` and `R59C3`, while the pixels matched. The line read
recovers all three lines in Tier A (words 0.970 to 1.000, lost lines 3 to
0); Tier B stays green. Re-scored over every fixture in the CI run's
Tables artifact, only `tables/paginated` changes verdict; `tables/chart`,
`tables/chart-line` and `tables/chart-area` go to 25/25 words and
`wide-unheaded-deep-sea-stock` improves 0.0001, all already green. A
single-word agreement skips the line read, so the extra pass costs only
words that are still unmatched.

The magnifier was blind on coloured fills until 2026-12-31 (#2862, #3015).
Before it reads a crop it paints out the rules crossing it, and it
measured a rule against white paper: on a fill every row and column was
"ink", so the crop was painted white on both renderings and no word there
was ever rescued. Rules are now measured against the crop's commonest
grey. To check that this excuses nothing, words in our captures of the
Decks fixtures were erased whole: of 93 on a fill and 286 on white, none
was rescued. Left in place, 92 of the 93 on a fill are now confirmed, up
from 51.

A known difference in behaviour, not in the metric, and why it has no
fixture: **keep with next** (2026-09-25). In LibreOffice's rendering of a
Word document, a paragraph with a direct `<w:keepNext/>` that falls as
the last line of a page is *not* moved to keep it with the next
paragraph: probed with a one-line follower, a three-line follower, and
keepNext with keepLines, all rendered to PDF by soffice, it stays at the
foot every time. Word, and the OOXML spec, keep it. Letters follows the
spec (and Word): a keep-with-next paragraph, a Letters Title or
Subtitle, or a heading moves with the first lines of what follows it. A
fixture against LibreOffice would measure LibreOffice's behaviour, not
ours, so this is covered by the engine's unit tests and the format round
trips instead.

The opposite blind spot existed too, so look at the images of a green
fixture as well: **`letters/page-numbers`** (2026-09-25) was green on
first run while every page's header read "Page  of" with no numbers (the
PAGE/NUMPAGES fields were read as empty). Two missing words out of about
500 on a page moved the word fraction by less than a percent. The lost
lines check closes it: that header is half its words gone. Diffed on two
CI datasets, all 46 fixtures of all three apps: on the one with the empty
header, the only verdicts to change were `letters/page-numbers` A and B
(green to amber); on the current one, none changed (`letters/table` has a
lost line, one OCR-misread cell label row, and was amber already).

### Report

`report.html` lays each fixture out as LibreOffice | ours (Tier A) | ours
(Tier B) | diff overlay, with metrics, verdict and the manifest's "expect"
line. CI uploads it as an artifact and links it from the PR comment
(`tests/gui/pr_comment.py`). A reviewer can see in ten seconds whether a
PR made rendering better or worse.

### Pixel scoreboard: fix from the worst

The verdicts above lean on OCR, which misreads small or unhinted text on
either side (see "Known metric artifacts"). The pixel scoreboard
(`tools/render-lab/pixel_diff.py`) scores no words: it compares each
page with LibreOffice's pixel by pixel and ranks every document, worst
first.

- **Pixel miss**: ink in one render with no ink within 1 px in the other,
  over all ink, per page, averaged over the document's pages. A page
  either side has and the other lacks counts 1.0. 0.000 is LibreOffice's
  pages to the pixel.
- **Within lines**: the same with each line band free to slide 40 px, so
  one early vertical miss does not hide everything after it. A document
  high on pixel miss but low here is drifting (spacing, line heights,
  borders); one high on both differs inside its lines (fonts, wrapping,
  indents, tables).
- **Tables is compared on aligned cells.** Its capture is the grid on
  screen, not a printed page, so both sides are first cut to their cells
  and ours is resampled onto LibreOffice's, by the same code as the tier
  verdicts (`compare.align`). Headings are left out. An overall size
  difference is not in this number but in the tier verdict's `scale`
  metric. When LibreOffice printed several pages and we captured one
  image, only the page that shows our sheet is scored (found with OCR, as
  for the verdicts); the fixtures Tables writes page by page (`PAGED_DUMP`
  in `capture.py`) still count each missing or extra page 1.0. A sheet
  that cannot be aligned scores 1.0 and is named in the log.
- Each page gets `pixel-N.png` beside its captures: red where only
  LibreOffice has ink, blue where only we do.

Every render run computes it from the captures it already has (`run.sh`
and the fixture compare step; no extra jobs). On main, `pixel_board.py`
keeps one pinned `pixel-scoreboard` issue per board (fixtures, and each
app's real documents) with the full ranking (a push that renders only
some apps merges their scores into the fixtures board); a pull request's render
comment and job summary show the same table with each score's change
against main. The loop: take the top row, open its overlays, find the
cause, fix it with a reduced fixture and a test, watch it drop.

## The gate: everything is verified in CI

The render lab is built so that agents (the hive) and humans can drive
development from CI output alone, without anyone looking at screenshots.
`.github/workflows/render-parity.yml` is the single source of truth.

| Signal | Where | Who uses it |
|---|---|---|
| `summary.json` | report artifact | machine-readable verdicts, metrics and deltas for every fixture |
| Job summary + sticky PR comment | every PR | what this PR made better or worse, with a link to the side-by-side report |
| **Ratchet** (`compare.py --baseline tools/render-lab/baseline.json`) | every PR, gating | fails if any fixture's verdict gets worse (**regressed**), or gets better or is new without the baseline being updated in the same PR (**stale**). Every gain is locked in by the PR that made it. |
| **One issue per non-green fixture** (`sync_issues.py`) | nightly (every app); every push to main, for the apps it renders only (none: nothing is synced) | labels `render-parity`, `app:<app>`, and `blocked` when the fixture needs a Phase 1 architecture item. The acceptance criterion is "CI reports this fixture green". Deduplicated by a hidden marker; closes itself when the fixture turns green on main. |
| Real-document ratchet (`render-real.yml`, `baseline-real.json`) | nightly, by request on main (`gh api repos/tuna-os/gtk-office-suite/dispatches -f event_type=render-real`), every PR (an app the change cannot reach passes without rendering, and so does every app on a draft PR without the `render-ci` label) | the same verdicts over about 30 published documents per app; on main one `render-real` issue per document that is not green, closing when it turns green. Each cause is reduced to a single-feature fixture to fix it. |
| Tier C VM report | nightly, or by request on main (`gh api repos/tuna-os/gtk-office-suite/dispatches -f event_type=render-parity -F "client_payload[vm]=true"`) | shipped Flatpak on a real GNOME Wayland session. Non-gating until it has run green for a week. |

The baseline stores verdicts only (green/amber/red/missing), not raw
metrics, so it is stable across runs and diffs cleanly in review.

### The loop an agent follows

1. Pick an open `render-parity` issue without the `blocked` label.
2. Reproduce with `tools/render-lab/run.sh --app <app>`, or read the
   report artifact from the linked run.
3. Fix the drawing code, the model, or the reader.
4. Run `tools/render-lab/run.sh --app <app> --update-baseline` and commit
   `tools/render-lab/baseline.json` with the fix.
5. CI proves it: the ratchet passes, the PR comment shows the fixture
   moving to green, and nothing else regressed. After merge, the issue
   closes itself.

Blocked issues wait for their Phase 1 item. Each of those gets its own
tracking issue, and its exit criterion is again a set of fixtures CI
reports as at least amber.

### Rules the humans enforce in review

1. **PARITY.md gets a `Render` column.** A row may show ✅ only if it
   names a render-lab fixture that is green. Existing ✅ rows without one
   become 🟡 "file-only". `conformance/validate_parity.py` enforces this
   as rule E5 (done 2026-10-01, #1198): a ✅ Render cell whose fixtures are
   not all green in both tiers fails CI, and so does a fixture name the
   baseline does not have.
2. **A PR that adds or changes a visual feature must add or update a
   fixture.** The fixture's "expect" line is the spec.
3. **README status is generated from `summary.json`** (done 2026-10-01,
   #1211). The "usable for" table cannot claim more than the green
   fixtures support. `tools/render-lab/readme_status.py` writes it from the
   ratcheted scorecard (`baseline.json`, or a run's `summary.json`), and
   `tests/test_readme_status.py` fails CI when README disagrees. An app is
   called usable only when its single-feature fixtures, its Phase 3 real
   documents and Tier C are all green.

## Phases

### Phase 0: See the truth (done 2026-09-24)

Exit: the lab runs in the container and produces a baseline report for all
three apps. We expect it to be mostly red.

The first baseline was Tier A 1 green / 31 amber / 10 red.

- [x] Honest README banner and status table.
- [x] This roadmap.
- [x] `tools/render-lab/`: Containerfile, fixture generator, LibreOffice
      reference renderer, comparison metrics, HTML report, driver script.
- [x] Tier A `render-dump` test action in Decks, Tables and Letters
      (`GTK_OFFICE_TEST_MODE` only) (#888).
- [x] Tier B Broadway capture (`capture.py --tier B`): headless Chromium
      screenshots the Broadway page, located by geom.json and verified
      against the app's own render. Tiers A and B agree to within about
      1 grey level; see "Broadway notes" (#888).
- [x] Tier C VM harness (`tools/render-lab/vm/`). Boots a GNOME image
      under QEMU/KVM, installs the CI Flatpak bundle, opens each fixture
      and takes a `screendump` over QMP. It needs `/dev/kvm`, which the
      2026-09-24 dev box lacks, so it is built and validated on a GitHub
      runner. It runs nightly in `render-parity.yml`: every fixture captured
      (105, none missing) and the installed and upgrade checks passing. Its
      Compare step failed from 2026-11-12 only because improved and new
      fixtures were never locked into `baseline.json`; they were on
      2026-11-20, from three nights of identical verdicts.
- [x] `render-parity.yml`: Tier A+B on every PR, ratchet, sticky PR
      comment, report artifact, issue sync on main, nightly Tier C (#888).
      Each app runs as its own parallel job, and every run that renders publishes
      `baseline.proposed.json` (#946, #955). Tier C has not had a green run.
- [x] Commit the first `baseline.json`, and let the issue sync open the
      first backlog: 41 `render-parity` issues (#888).
- [x] Close or consolidate the 60+ duplicate strategist issues so the
      `render-parity` backlog is what agents find. (No strategist issue is
      open as of 2026-11-20.)
- [x] `visual_golden.py`: delete it, or make it the Tier A vs Tier B
      comparator. Stop advertising a harness that doesn't run. (Deleted;
      nothing refers to it.)

### Phase 1: One renderer per app (architecture; ADR 0009 accepted)

**Status (2026-09-24): exit criterion met.** No fixture is red in any app,
in either tier. On main, Tier A was 21 green / 21 amber / 0 red that day; it
began the day at 1 / 31 / 10. The counts have moved since, so read them from
`tools/render-lab/baseline.json`, the live source of truth, not from this
page. The items below record what landed and what's left.


WYSIWYG is only true when the screen, print and PDF come from **one**
layout and one draw routine. ADR 0009 is proposed; this phase accepts it
and does the part that matters.

- **Letters page layout engine** (`letters-core::layout`, GTK-free).
  *Landed (#960, ADR 0010): the render tree, a pluggable measurer, and a
  shared page-drawing routine behind `render`. `letters/pagination` is
  green. Print, Print Preview and Export as PDF draw from the same laid-out
  pages (#973, ADR 0010 stage 2).*
  - It takes the document model and produces a serializable render tree:
    pages → blocks → lines → glyph runs, plus boxes for list markers,
    table cells, images, headers/footers and footnotes. It uses Pango
    without a widget context.
  - One `draw(tree, cairo)` routine drives the screen, print, PDF (Cairo
    `PdfSurface`) and thumbnails.
  - Typst export stays for now as an alternative "typeset" export, not as
    the definition of what the page looks like.
- **Letters editing surface on that tree.** Replace the single
  `GtkTextView` with a custom `PageView` widget: the caret, selection and
  hit-testing map through the render tree, text input goes through
  `GtkIMContext`, and accessibility through `GtkAccessibleText` (GTK ≥ 4.14).
  - Staged: first a **read-only page view** (a toggle, like "Print Layout"
    vs "Draft"). It is immediately useful and lab-testable. *(Done in
    #960: `PageView`, real size at 100%.)*
  - Then editing on it. Then remove the TextView path. *(Editing landed:
    #974 caret and input, #976 screen readers and lists, #986/#987/#1015 a
    live model with incremental relayout, and #1022 made Print Layout the
    default view. #1202 stage 1 (2026-10-01) retired the Draft view: Print
    Layout is the only editing surface, the toggle and its setting are gone,
    and the `GtkTextView` was kept only as the buffer's host, never shown.
    Stage 2 (2026-10-02) removed it: the tab's `PageContainer` holds the
    buffer, and the Draft drawing and allocation code is deleted. Stage 3
    (2026-10-03) made every content edit an op on the live model. Stage 4
    so far: the header, footer, footnotes and page setup are model state,
    and the model never reads the buffer back. An opened document goes
    into the model as it is; reading it back out of the buffer had changed
    21 of 61 corpus documents on open. What is left is the buffer itself,
    which still holds the caret and selection and which find and spelling
    read.)*
  - This is the largest single item on the roadmap and it is unavoidable.
    There is no configuration of one `GtkTextView` that produces per-page
    layout.
- **Tables cell-style model** *(landed: #940 xlsx read, write and draw;
  #941 spreadsheet metrics; #937 merges; #938 charts; #954 and #961 in
  review for borders and ODS; #962 the Format inspector)*: font (family,
  size, bold, italic,
  underline, colour), fill, horizontal/vertical alignment, wrap, indent,
  border colour and rotation. Add them to `tables-core::sheet` with xlsx
  and ods read/write, then draw them. Merges, frozen panes and chart
  overlays go into `draw_grid`.
- **Decks shape-style model** *(landed: #948 presets, fills, gradients
  from the theme's format scheme, and outlines; #956 tables; #932
  inherited placeholder geometry; #963 text sizes; #964 run colours.
  Inherited text styles, paragraphs and bullets are in progress in #966)*:
  fill (solid/gradient/none), stroke (colour,
  width, dash), placeholders with inherited layout and master text styles,
  run colour and font family, vertical anchor and autofit. Delete the
  hardcoded blue and red.

Exit: every feature fixture is at least **amber** (rendered, even if not
yet close). Zero reds.

The design layer that sits on these models is iWork-inspired, Rust-fast
and HIG-native: format inspector, insert bar, previewed styles, smart
guides, Magic Move and more. It is specified in
[DESIGN-UI.md, "Ideas taken from iWork"](DESIGN-UI.md#ideas-taken-from-iwork-direction-set-2026-09-24).
Each of those items lands with its render-lab fixture, never ahead of
what the canvas draws.

### Collaboration track (RFC-0001)

The project owner wants CRDT collaboration (2026-09-24).
[RFC-0001](rfc/0001-crdt-collaboration.md) is the design: offline-first,
the file stays the document of record, per-user undo, the library chosen
by measurement. It runs alongside Phase 1 and is gated by it, because a
CRDT replicates a *model*. It can't replicate state that only lives in
widgets.

- **Tables** has a GTK-free model, and with the cell-style model it holds
  everything a sheet shows. That unblocks RFC Phase 1, the library
  measurement spike (Automerge vs Loro vs yrs on a recorded Tables
  session), and then RFC Phase 2: Tables, session-scoped, LAN or relay,
  off by default.
- **Decks** needs the shape-style model first: objects must carry their
  own style before two people can edit it.
- **Letters** needs the page-layout engine's GTK-free document model
  (RFC Phase 0). The single `GtkTextView` is the blocker the RFC names.

Status (2026-09-25): the spike (RFC Phase 1) is done, and the library is
**Loro**, behind a `collab` feature that is off by default. A delete beats a
concurrent move, and only inputs are replicated. The decisions are recorded
in [RFC-0001](rfc/0001-crdt-collaboration.md). Letters' Phase 0 model has
shipped. Tables' edit ops, which are the Phase 2 prerequisite, are in progress.

### Phase 2: Close the gap to LibreOffice, feature by feature

Work in order of the most-used feature among red and amber fixtures. Each
PR moves named fixtures to green with a before/after report. Rough order:

1. Letters: fonts and sizes → paragraph spacing and indents → lists →
   headings → tables → images → headers/footers → pagination and page
   breaks → footnotes → columns.
2. Decks: title and body placeholders → shape fills and strokes → text
   colours and fonts → images → backgrounds and themes → tables.
3. Tables: alignment and fonts → fills → number formats (already partly
   done) → merges → borders → wrap → frozen panes → charts → conditional
   formatting.

Exit: every single-feature fixture is green at Tier A and B, and the tiers
agree.

**Status (2026-10-01): exited (#1198).** 49 of 52 fixtures are green at
Tier A and B, and the tiers agree on every fixture. The other three are
amber in both tiers and accepted as metric artifacts, each recorded under
"Known metric artifacts" with its measurement:

- `letters/font-sizes`: OCR misreads the 8pt and 40pt labels differently on each side; the pixels match within 1px (green since the reference text-layer rule above).
- `letters/table`: OCR misreads one 12 px cell label.
- `tables/number-formats`: "###" is a non-word to OCR (green since the reference text-layer rule above).
- `tables/wrap-text`: SSIM on a one-word line-break difference against the
  print-PDF oracle. Our break is the Excel-faithful one, so the fixture is
  accepted as amber rather than retuned to LibreOffice. The independent
  line-count/row-growth check added for #1110 now makes tiers A and B green
  without changing the product or the shared metric budgets; see above.

The remaining artifacts stay amber rather than having budgets loosened,
so a real regression on those fixtures still shows.

#### Decks autofit: known differences not being fixed (#3010)

Shrink-to-fit still differs from LibreOffice 24.2 in these ways. They are
recorded here and are not being fixed under #3010:

- **Per-line height parity.** LibreOffice rounds each line's height to
  1/100 mm, so a box on the boundary can settle a point apart (pulse-check
  slide 2, ccrm slide 13).
- **Line positions around wrapped lines** on inclusion slide 4.
- **Layout-inherited autofit** shrinks a box that has no `normAutofit` of
  its own, where LibreOffice draws it at full size.

Grow-to-fit (`a:spAutoFit`) has one too, where Decks follows PowerPoint
rather than LibreOffice (#3647):

- **Multi-column boxes grown by their insets.** LibreOffice 24.2 draws such a
  box taller than its text needs, by about 2 × the top inset plus 4 × the
  bottom one, so each column holds more lines. PowerPoint saves the box at its
  text's height, and Decks draws it that way. In
  `decks/real-2025-02-03-dashboard-overpayment-project-2018`, slide 2, this
  affects the "Top right" box (3 columns: 67.86 px in the file, about 95 px in
  LibreOffice) and the bullet columns of the "Middle" box. The fixture's pixel
  difference there is expected: it is not a Decks bug, and its budget and
  baseline stay as they are.

#### Decks wrapped hyperlinks: known difference (#3667)

In LibreOffice 24.2.7.2, a wrapped hyperlink in a slide paragraph places its
second line 21 px below the first instead of Decks' 24–25 px, then starts the
next paragraph 66 px below that line instead of 42 px. This appears on slide
18 of `decks/real-supporting-every-young-person-to-achieve-and-thr`; three
wrapped references push the text down about 60 px, and the final reference
falls off LibreOffice's render. Slide 18's Tier A page metrics are MAD 22.4 /
SSIM 0.58; these are not the document's baseline verdict. Decks follows
PowerPoint, where a wrapped hyperlink lays out like other text, so this is not
a Decks bug. The document baseline remains A green, B green, C amber, with its
verdicts and budgets unchanged; this slide-18 difference is expected.

### Phase 3: Real documents

- Build a real-world corpus: about 30 per app, with licences recorded, from
  the LibreOffice template gallery, public-sector forms, open-data
  spreadsheets and conference decks. *(Done, #1200: 90 GOV.UK and
  open.canada.ca documents under the UK and Canadian open government
  licences, fetched and sha256-checked by `fetch_real_corpus.py`,
  ratcheted nightly by `render-real.yml`. See
  `tools/render-lab/real_corpus/README.md`.)*
- Score each whole document by average SSIM, word-found rate and word
  displacement. Set budgets and ratchet them.
- Add **editing journeys with a render check**: type a paragraph, apply
  bold, add a bullet, save, reopen, then compare the screen to LibreOffice
  opening the saved file. This closes the loop between the editor and the
  file.

Exit: Tier C nightly is green on the real corpus with budgets met.

*Status (2026-11-20): whole-document scores and budgets ratchet nightly in
`baseline-real.json` (Tiers A and B, `render-real.yml`), and the editing
journeys run in `edit_journeys.py`. Tier C now runs over the real corpus
too: `render-parity.yml`'s nightly `vm-real` job opens every real document
in the shipped Flatpak in the GNOME VM, in the window Tiers A and B use
(1100x1700; it had been GNOME's default 960x680, which turned 12 real
workbooks red in Tier C alone, #2319). Its first verdicts had 19 of the 85
documents that can still be fetched green, 62 amber and 4 red.

The runs of 2026-11-21 on main have none red. The first (render-parity run
44892542989) had 22 green and 63 amber: the four red workbooks moved off red
to amber once hidden rows and columns, merged-cell borders and the
wide-sheet window were drawn. One Letters form (opt-out-form) moved from
green to amber on two lost lines: its bold title wraps "Armed" to the
second line where Writer keeps it on the first. The later run (44919831054), which the baseline follows,
has 25 green and 60 amber: three Letters documents turned green, and the
ukhsa transactions workbook, green in the first, is amber at ssim 0.73, just
under the line. deep-sea-stock read green there and amber in the next run
(44941036908, 27 green and 58 amber), so it is held at amber. Five Tables documents still have no
Tier C verdict: three sources answer HTTP 410, and two were not captured.
The nightlies of 2026-11-23, -24 and -25 (latest: 45621842241) agree:
30 green, 55 amber, 0 red. Seven more documents turned green (cnsc,
explanatory-note, sma, transparency-information, available-data,
otsi-annual-review, safeguarding-children), and pay-centre-innovation, green
on 2026-11-21, reads amber on one lost line in all three. The baseline
follows them, so the nightly's ratchet passes. The exit still waits on the
ambers: Tier C on the real corpus is ratcheted, not yet green.*

### Phase 4: Earn "usable"

Only after Phase 3 does the README table move an app to "usable for
everyday documents". The claim is backed by the scorecard, the Tier C VM
run on the release candidate, and a documented set of known gaps.

Status (2026-11-29): Phase 3 is met (render-parity run 46185079177 on
`main`: Tier C real documents 0 red, 49 amber, 35 green). The release
candidate `v3.0.0-rc1` (c68802fa1) has its Tier C run (46223241834): real
documents 0 red, 47 amber, 37 green, with no regressions; fixtures 3 red
(the baselined Tables reds), 16 amber, 96 green; Tiers A and B 101 and 102
green of 119. The known gaps are [KNOWN-GAPS.md](KNOWN-GAPS.md). With all
three in place, the README still says "Not yet usable" for every app,
because its rule is that an app's real documents and Tier C are green, and
none is: Letters is closest (27 of 30 real documents, 71 of 79 Tier C).
The tag itself was cut by hand, without the release steps in
[RELEASE.md](RELEASE.md), so its Release revision check refuses it
(the oracle and journeys lanes ran at older commits); it is evidence for
this phase, not a publishable release.

## What stops until Phase 1 exits

The open "strategist" issues (WASM plugins, CRDT sync, extension
marketplaces, enterprise dconf, suite-convert variants): #764 through #869,
more than 60 near-duplicates. They are out of scope until the editors
render documents correctly. They should be closed or consolidated into one
tracking issue labelled `later`. New feature work that isn't in Phase 1–2
waits too. The exceptions are security fixes and data-loss bugs.

## Running it

```bash
podman build -t gui-test   tests/gui/container
podman build -t render-lab tools/render-lab
tools/render-lab/run.sh                      # all apps, all available tiers
tools/render-lab/run.sh --app decks --tier A # one app, one tier
xdg-open render-lab-out/report.html
```

Outside the container you need LibreOffice, poppler-utils, tesseract, the
fonts listed in the Containerfile, and Python with Pillow, numpy,
python-docx, openpyxl and python-pptx.
