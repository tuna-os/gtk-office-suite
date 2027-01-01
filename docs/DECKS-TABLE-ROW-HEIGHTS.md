# Decks: what sets an imported table's row heights in Impress (#3085, #3404)

Some imported tables fill their `graphicFrame` in Impress and others stop
short of it. This records what the render lab's reference images show, which
rules were tried, and why Decks' layout remains a heuristic.

**Result (update).** Every table measured is explained by one rule: in
LibreOffice 24.2.7.2 an imported table fills its frame exactly when a text
box that grows to hold its text (`a:spAutoFit`) comes before it in the
slide's shape tree. See The rule below. Decks lays tables out by it
(`TableData::fills_frame`). The account that follows is how it was found.

**Result (as first written).** No single rule tried fits every table. The tables that fill
their frame are not scaled to it: their rows are as tall as their text at
1.2 × the type size (C below). The tables that stop short have rows as tall
as their text at the font's own pitch (A). What makes Impress use one or
the other is not known. In a sweep of 17 synthetic one-column tables, all
stop short, so neither the table's height nor its row count explains the
split (see The sweep's results). A copy of one filled table fills with its
slide's title and two text boxes, and stops short without them. One of them is
enough by itself: the "Risk Severity Matrix" text box above the table. The title
alone and the footer alone are not. Moving or retexting that box does not stop
the fill, but moving it after the table in the shape tree does, and the
"Risk Severity Matrix" box with the footer's width or height still fills. So
that box's place, text, width and height are ruled out. In slides 7 to 16 every
text box that fills comes before the table in the shape tree and every one that
stops short comes after it, so the order alone explains them. The footer was
never measured before the table, so whether the order or the shape (its id or
name) matters is not separated yet (see Next step). Both findings hold for CI's
images only: a local LibreOffice 26.2.7.3 fills all 17 sweep tables, and the copy without its other
shapes (see A second LibreOffice).

## Method

- Reference: the `lo-<page>.png` images (96 DPI, so 0.75 pt a pixel) in the
  `render-real-decks` artifact of CI run 51511871601. The artifact does not
  say which LibreOffice drew them. The issue says 24.2; that is unconfirmed
  here. It holds no `lo-<page>.txt`, so line counts were read off the images.
- Stated rows, frames, type sizes, margins and spacing: the source files,
  from `tools/render-lab/real_corpus/manifest.json`.
- Row boundaries: the centre of each rule, or of the gap between two fills.
  Expect about 0.5 pt of error on a row.
- Every number is from CI's images, except under A second LibreOffice.

The candidates, for a row whose tallest cell has `lines` lines:

- **A**: max(stated, lines × the font's own pitch + spacing + margins). The
  pitch for Liberation Sans is 11.17, 12.29, 13.40, 15.64, 17.79 and 20.1 pt
  at 10, 11, 12, 14, 16 and 18 pt. The 16 pt figure is from the images.
- **B**: A, with every row scaled by one factor so the sum is the frame.
- **C**: max(stated, lines × 1.2 × size + spacing + margins).

## Measured

All in points. The error is the candidate minus the measurement, for the row
where it is worst.

| Table | Frame | Drawn rows | Drawn sum | A sum | C sum | A error | B error | C error |
|---|---|---|---|---|---|---|---|---|
| Vanguard 4 | 331.2 | 41.2 / 90.8 / 108.4 / 91.1 | 331.5 | 310.3 | 331.2 | -7.3 | -0.5 | +0.5 |
| Vanguard 5 | 372.0 | 40.9 / 74.2 / 74.6 / 74.6 / 108.0 | 372.4 | 348.8 | 372.0 | -7.0 | -0.2 | -0.2 |
| Vanguard 7 | 240.0 | 57.8 / 108.0 / 74.2 | 240.0 | 224.9 | 240.0 | -7.0 | +0.2 | -0.2 |
| Vanguard 8, upper | 153.6 | 57.8 / 24.0 × 4 | 153.8 | 145.5 | 153.6 | -3.6 | -0.6 | -0.2 |
| Vanguard 8, lower | 144.0 | 24.0 × 6 (mean) | 143.9 | 137.0 | 144.0 | -1.5 | -0.4 | -0.4 |
| Reporting 9 | 322.8 | 33.8 / 43.5 / 21.4 / 20.4 × 11 (mean) | 323.2 | 316.8 | 322.8 | -1.1 | -0.3 | -0.3 |
| Monthly 15, left | 177.6 | 46.0 / 26.3 × 5 (mean) | 177.6 | 171.4 | 177.6 | -3.2 | -1.6 | -0.4 |
| Monthly 16 | 232.3 | 64.6 / 33.5 × 5 (mean) | 232.2 | 228.1 | 232.3 | -4.0 | -2.9 | +0.5 |
| HRC 4 | 416.0 | 148.7 / 258.8 | 407.5 | 406.1 | 432.8 | -0.8 | +5.7 | +15.7 |
| HRC 6 | 440.0 | 167.2 / 243.4 | 410.6 | 411.1 | 440.0 | +0.4 | +17.6 | +16.6 |
| HRC 13 | 456.0 | 38.2 / 102.0 / 101.2 / 117.8 / 69.8 | 429.0 | 427.0 | 456.0 | -1.1 | +6.9 | +7.1 |
| Monthly 11 | 438.5 | 105.1 / 312.8 | 417.9 | 418.1 | 438.5 | +0.5 | +15.8 | +20.8 |
| Monthly 12 | 476.9 | 105.0 / 345.0 | 450.0 | 450.1 | 476.9 | +0.2 | +20.8 | +27.0 |
| Reporting 2 | 447.6 | 48.2 / 97.1 / 97.1 / 100.5 / 100.5 | 443.5 | 443.6 | 447.6 | +0.3 | +1.2 | +3.9 |

The first eight tables fill their frame and the last six do not. Vanguard is
the 2026-01-15 PMC deck, HRC the 2025-11-13 Dayforce deck, Monthly the
2025-07-02 status report and Reporting the 2024-06-12 deck; the number is the
slide. Monthly 15 and 16 are not in the issue. They were added because they
can tell B from C.

What the numbers show:

- **A** fits the six tables that stop short to about 1 pt a row, and fails
  all eight that fill.
- **B and C** both fit the six filled tables the issue and its ruling name,
  which cannot tell them apart.
- **C beats B** on Monthly 15 and 16. On slide 16 a three-line header grew
  and the other rows did not. Scaling would draw 61.7 pt and 34.1 pt; C gives
  64.8 pt and the stated 33.5 pt; the image has 64.6 pt and 33.5 pt.
- **C** fails all six tables that stop short.
- C's sum equals the frame's height in 13 of the 14 tables (not HRC 4). So
  the frame is where a table laid out at 1.2 × size ends.
- In both groups the lines of 14 pt text are drawn 21 px (15.75 pt) apart.
  Only the height of the row differs, not the pitch of the text in it.

## A lead that the sweep does not support: the height of the table

Every filled table measured has a frame of at most 372.0 pt, and every one
that stops short has a frame of at least 379.2 pt. Tables that played no part
in finding this split agree with it:

| Table | Frame | Drawn sum |
|---|---|---|
| Backlog 2024-09-05, slide 5 | 191.6 | 191.4 |
| Reporting 5 | 350.4 | 350.4 |
| Backlog 2024-09-05, slide 3 | 379.2 | 356.9 |
| HRC 16 | 420.2 | 414.8 |
| HRC 17 | 422.4 | 413.8 |
| HRC 14 | 439.3 | 435.6 |
| HRC 15 | 446.5 | 438.9 |
| HRC 10 | 449.6 | 444.0 |
| HRC 11 | 453.7 | 451.6 |

"C up to a cut-off near 375 pt, else A" would match the real tables above
to about 1 pt a row. It is **not** implemented, and the sweep below speaks
against it: synthetic tables with frames from 285.6 pt, under the supposed
cut-off, stop short. The pattern in the real decks remains, but height alone
does not cause it. Tables that outgrow their frame, and those whose edges
could not be read reliably, are left out of this list.

## What the LibreOffice source says

Read from the `libreoffice-24-2` branch; which path runs is an inference:

- `oox/source/drawingml/shape.cxx` replaces the frame's size with the sums of
  the stated columns and rows (tdf#90403), so the frame's height is not read.
- It then calls `LayoutTableHeight`, with `bFit` false, and if the result is
  taller than the shape passes it to `setSize`.
- It then ends `SetSkipChangeLayout`. From there `SdrTableObj::NbcSetLogicRect`
  with a changed height lays the table out with `bFit` true, which scales the
  rows to the shape.

None of this contains 1.2 or a cut-off.

## Rejected: scale when a text shape follows the table

This scored +72 positions over #3084 but is wrong on HRC 4, HRC 6 and
Reporting 2. In each a slide-number shape follows the table, and the table
is not filled.

## What Decks does

`TableData::laid_out_rows` (`decks-core/src/engine/table.rs`) grows each row
to its text (A), and then:

- if the table `fills_frame` (the slide reader sets it when a text box with
  `a:spAutoFit` comes before the table), and the frame is up to 1.2 times
  (`FRAME_OVERSHOOT`) the rows' sum, it scales the rows alike to the frame,
  as B;
- if rows that grew by noticeably different amounts overshoot a frame
  taller than the stated rows by up to the same factor, it scales them down
  to it (our text measuring a little taller than PowerPoint's);
- otherwise it leaves the rows at their own heights.

Before `fills_frame`, Decks scaled rows to the frame whenever they grew by
different amounts, which made HRC 4, 6 and 13 and Monthly 11 and 12 too
tall: Monthly 12's table ran 36 px past LibreOffice's, to its frame.

## The sweep

Three render-lab fixtures (`tools/render-lab/fixtures_decks.py`)
separate the possible causes. Each is one slide of one-column tables of
Arial 14 pt text, whose stated rows are too short for their text and whose
frame is the table's height at 1.2 × size (C). A table that fills its frame
follows C; one that stops short follows A.

| Fixture | Slide height | Rows per table | Lines a row | Heights at C | What it separates |
|---|---|---|---|---|---|
| `table-height-sweep` | 540 pt | 13 to 18 | 1 | 312 to 432 pt | Whether the cut-off is real, and between which heights |
| `table-height-sweep-tall-slide` | 720 pt | 15, 16, 18, 20, 22, 24 | 1 | 360 to 576 pt | An absolute height from a share of the slide |
| `table-height-sweep-two-line` | 540 pt | 7 to 11 | 2 | 285.6 to 448.8 pt | A cut-off in height from one in row count |

How to read the result. A sweep only places a cut-off between two
neighbouring heights: its tallest table that fills and its shortest that
stops short. The rows of the two one-line sweeps are equally tall, and they
share 15, 16 and 18 rows. The two-line sweep has fewer rows than any one-line
table, so it cannot repeat a one-line row count. It tests whether height
alone stops a table that has few rows.

- An absolute height: both one-line sweeps stop filling between the same
  heights, and the two-line tables above that height stop short too.
- A share of the slide height: the tall slide's cut-off is higher than the
  540 pt slide's, by about 720/540, and the two-line sweep agrees with the
  540 pt one.
- A row count: both one-line sweeps stop filling after the same number of
  rows, but every two-line table fills, including 10 and 11 rows (408.0 and
  448.8 pt).
- No cut-off: if every table fills, or every one stops short, the split comes
  from something else in the real decks.

Any other pattern supports none of these causes on its own.

Where the 1.2 comes from is also still unknown.

## The sweep's results

Measured in the `lo-1.png` of each fixture, from the `render-lab-decks`
artifact of CI run 51682297520. No file in the artifact names the
LibreOffice version; it is printed in that run's job log, which was not read
here. The images are 1281 × 720 px for the 960 × 540 pt slides and
1281 × 960 px for the 960 × 720 pt one, so both are 0.75 pt a pixel. Each
boundary is the darkness-weighted centre of a rule. The frame's height is
C's sum.

| Slide height | Rows | Lines a row | A sum | C sum | Drawn sum | Frame |
|---|---|---|---|---|---|---|
| 540 pt | 13 | 1 | 296.9 | 312.0 | 298.5 | stops short |
| 540 pt | 14 | 1 | 319.8 | 336.0 | 321.4 | stops short |
| 540 pt | 15 | 1 | 342.6 | 360.0 | 344.6 | stops short |
| 540 pt | 16 | 1 | 365.4 | 384.0 | 367.1 | stops short |
| 540 pt | 17 | 1 | 388.3 | 408.0 | 390.4 | stops short |
| 540 pt | 18 | 1 | 411.1 | 432.0 | 413.3 | stops short |
| 720 pt | 15 | 1 | 342.6 | 360.0 | 344.6 | stops short |
| 720 pt | 16 | 1 | 365.4 | 384.0 | 367.1 | stops short |
| 720 pt | 18 | 1 | 411.1 | 432.0 | 413.3 | stops short |
| 720 pt | 20 | 1 | 456.8 | 480.0 | 459.4 | stops short |
| 720 pt | 22 | 1 | 502.5 | 528.0 | 505.1 | stops short |
| 720 pt | 24 | 1 | 548.2 | 576.0 | 550.9 | stops short |
| 540 pt | 7 | 2 | 269.4 | 285.6 | 271.1 | stops short |
| 540 pt | 8 | 2 | 307.8 | 326.4 | 309.4 | stops short |
| 540 pt | 9 | 2 | 346.3 | 367.2 | 348.4 | stops short |
| 540 pt | 10 | 2 | 384.8 | 408.0 | 386.6 | stops short |
| 540 pt | 11 | 2 | 423.3 | 448.8 | 425.6 | stops short |

In this run all 17 tables stop short, by 13.5 to 25.1 pt. None fills its frame.
The drawn sums are 1.5 to 2.7 pt over A, about 0.1 pt a row, within the
method's error.

By the rules above this is **no cut-off**: in these synthetic one-column
tables, from 285.6 to 576 pt at C, on both slide heights, with 7 to 24 rows
of one or two lines, nothing fills. So what makes the real tables fill is
something else in those decks. The sweep does not say what. It also cannot
rule out that the real decks were drawn by a different LibreOffice from this
run, since neither artifact names a version (CI run 51888116771 below used
LibreOffice 24.2.7.2, and local LibreOffice 26.2.7.3 fills all 17 tables).

Decks' own Tier A captures (`render_slide_png` at 96 DPI, `0.75 pt` a pixel)
on `table-height-sweep` (1280 × 720 px) measure `296.25`, `319.50`,
`342.00`, `365.25`, `387.75` and `411.00 pt` (`22.82 pt` a row on average,
matching A). On `table-height-sweep-tall-slide` (1280 × 960 px), Decks
previously drew `315.00`, `336.00`, `378.00`, `420.75`, `462.75` and
`504.75 pt` (`21.03 pt` a row, `1.80 pt` a row shorter) because
`SlideScale::table` stores top and bottom cell margins in Y model units
(`45720 × scale.y`) while `text_render::insets` multiplied them by the
horizontal scale (`slide_w / 960.0` = `4/3`) rather than the vertical one
(`slide_h / 540.0` = `16/9`). Scaling vertical insets by `slide_h / 540.0`
brings Decks' `table-height-sweep-tall-slide` heights to `342.00`, `365.25`,
`411.00`, `456.75`, `501.75` and `547.50 pt` (`22.82 pt` a row), within
`3.4 pt` of CI's LibreOffice `lo-1.png` sums across 24 rows.

The fixture stayed amber on Tier A after that (#3403, SSIM `0.748`). Measured
in the `render-lab-decks-2` artifact of CI run 52048798982, LibreOffice
24.2.7.2, `1281 × 960 px` (0.75 pt a pixel); "after" is a local Tier A
capture compared with the same `lo-1.png` (SSIM `0.920`):

| | LibreOffice | Decks before | Decks after |
|---|---|---|---|
| T24 top and bottom rules (px) | 48 and 782.5 | 48.5 and 778.5 | 48.5 and 782.5 |
| Row pitch | 30.60 px (22.96 pt) | 30.42 px (22.81 pt) | 30.58 px (22.94 pt) |
| T15 r1 and r15 baselines (px) | 69 and 498 | 70 and 496 | 70 and 498 |
| T24 r24 baseline (px) | 773 | 770 | 773 |
| Table left and right rules, T15 (px) | 46.5 and 233.5 | the same | the same |

The cause was the line: Impress sets 14 pt Arial `21 px` (15.75 pt) apart at
96 DPI where the font's own line is `20.86 px`. `table-cell-line-pitch-arial`
shows the same 21 px between wrapped lines, and 28 pt Carlito in
`table-text-panel` stands 46 px apart (font: 45.6). When Decks works out how
tall a row grows, it now rounds a cell's line up to the next 96 DPI pixel
if that adds at most half a pixel (`cell_line` in
`decks/src/text_render.rs`). It does not round down: 18 pt Carlito (29.3 px)
in `table-numeric-cells` is at least as tall in Impress. This is a fit to
these measurements, not a rule read from LibreOffice.

Lines are still drawn at the font's own pitch. Drawing them at the rounded
pitch too moved text about 1 px inside rows that the file already makes tall
enough, and the render-real verdict for the HR-to-Pay module deck fell from
green to amber on one line.

One difference remains. Rules between rows are 1 px black in both, but
LibreOffice draws each table's outer edges light grey (grey level 188) where
Decks draws them black, as the style states. LibreOffice also draws the 14th
and 19th rules 2 px thick on the tall slide. Neither is changed.

Tier B is still not captured for the tall slide, for two reasons (#3403).
The on-screen template is clipped at a fractional canvas origin, so its 1 px
rules come out two grey rows and the page is not found (mean diff 7.32, limit
6.0). Starting the clip on a whole pixel finds it, but Tier B is then red:
the editor canvas always draws a 16:9 frame, which distorts this 960×720 pt
(4:3) page. The editor's slide frame has to follow the page's aspect first.

After `#3473` kept uniformly grown rows at their natural heights, Decks' own
Tier A render (`1280 × 720`, 0.75 pt a pixel) of `table-height-sweep` draws
T13 to T18 at `296.25`, `319.50`, `342.00`, `365.25`, `387.75` and `411.00` pt
(`22.79` to `22.83` pt a row). These are measured on a locally generated
`table-height-sweep.pptx` rendered by Decks here, not taken from a CI
artifact, so the repo alone does not reproduce them. Each table stops short
of its 1.2× frame and sits `0.12` to `0.17` pt a row under CI's LibreOffice
24.2.7.2 reference (`298.5`, `321.4`, `344.6`, `367.1`, `390.4` and `413.3`
pt).

## The real copy

The `table-height-real-copy` fixture is a deck that copies Monthly slide 16,
which **fills** its frame and also tells B from C. Slide 1 is the copy; each
later slide changes one thing from slide 1:

| Slide | Change | What it tests |
|---|---|---|
| 1 | None | Whether the copy fills |
| 2 | The table alone, no other shapes | The title and text boxes |
| 3 | Only the first column, the frame as wide | Several columns |
| 4 | The "No Style, Table Grid" style, `firstRow` and `bandRow` off, no cell borders or fills | The table style and cell properties |
| 5 | All six rows stated at 20 pt, the frame at their grown height | Rows that must all grow |
| 6 | The table and the title only | The title alone |
| 7 | The table and the "Risk Severity Matrix" text box only | That text box alone |
| 8 | The table and the footer text box only | The footer alone |
| 9 | As 7, the text box at the footer's place | The text box's place |
| 10 | As 8, the footer at the "Risk Severity Matrix" box's place | That place |
| 11 | As 7, the text box after the table in the shape tree | The text box's order |
| 12 | As 7, the text box with the footer's text and run properties | The text box's text |
| 13 | As 8, the footer at the "Risk Severity Matrix" box's place and width | The footer's width |
| 14 | As 8, the footer at that place and height | The footer's height |
| 15 | As 12, the box with the footer's width | That box's width |
| 16 | As 12, the box with the footer's height | That box's height |

Each frame states the table's height at C, and a table that stops short is
expected at A:

| Slides | Frame (C) | A sum |
|---|---|---|
| 1 to 4 and 6 to 16 | 232.4 pt | 228.1 pt |
| 5 | 208.8 pt | 197.1 pt |

Only the three-line header differs on slides 1 to 4 and 6 to 16, by 4.2 pt
(under 6 px at 96 DPI).

The copy sets the theme fonts literally and leaves out ids, language tags and
the title's unused list levels. On slide 4 the white header and label text
does not show, since its fills are gone.

## The real copy's results

Measured in `lo-1.png` to `lo-5.png` of the fixture, from the
`render-lab-decks` artifact of CI run 51793412417. The images are 1281 × 720 px
for 960 × 540 pt slides, so 0.75 pt a pixel (1281 px is the PDF page's 960.009
pt, rounded up). Each boundary is the centre of a rule. On slide 3 the bottom
rule is white on white, so it was taken as the pixel below the last fill, where
slide 1 has it. Slide 4 does draw rules: black between rows and light grey at
the top and bottom. All edges could be read.

| Slide | Change | Boundaries (px from the top) | Header | Drawn sum | A sum | Frame (C) | Frame |
|---|---|---|---|---|---|---|---|
| 1 | None | 144, 230, 275, 320, 364, 409, 454 | 64.5 | 232.5 | 228.1 | 232.4 | fills |
| 2 | Table alone | 144, 225, 269, 314, 359, 403, 448 | 60.75 | 228.0 | 228.1 | 232.4 | stops short |
| 3 | One column | 144, 230, 275, 320, 364, 409, 454 | 64.5 | 232.5 | 228.1 | 232.4 | fills |
| 4 | Plain style | 144, 230, 275, 320, 364, 409, 454 | 64.5 | 232.5 | 228.1 | 232.4 | fills |
| 5 | Rows grow | 144, 230, 269, 307, 346, 384, 422.5 | 64.5 | 208.9 | 197.1 | 208.8 | fills |

Slides 6 to 8 were measured the same way in `lo-6.png` to `lo-8.png` from the
`render-lab-decks` artifact of CI run 51888116771, whose images are also 1281 ×
720 px. Its `lo-version.log` reads LibreOffice 24.2.7.2. Slides 1 and 2 were
measured again in that run as controls, and their boundaries are the same as
above: slide 1 fills and slide 2 stops short.

| Slide | Change | Boundaries (px from the top) | Header | Drawn sum | A sum | Frame (C) | Frame |
|---|---|---|---|---|---|---|---|
| 6 | Title alone | 144, 225, 269, 314, 359, 403, 448 | 60.75 | 228.0 | 228.1 | 232.4 | stops short |
| 7 | "Risk Severity Matrix" box alone | 144, 230, 275, 320, 364, 409, 454 | 64.5 | 232.5 | 228.1 | 232.4 | fills |
| 8 | Footer alone | 144, 225, 269, 314, 359, 403, 448 | 60.75 | 228.0 | 228.1 | 232.4 | stops short |

Slides 9 to 12 were measured in `lo-9.png` to `lo-12.png` from the
`render-lab-decks` artifact of CI run 51944516655. Its `lo-version.log` reads
`LibreOffice 24.2.7.2 420(Build:2)`, and all twelve `lo-*.png` are 1281 × 720
px (0.75 pt a pixel). The controls match the earlier runs: slides 1 and 7 fill
at 232.5 pt (boundaries 144, 230, 275, 320, 364, 409, 454) and slides 2 and 8
stop short at 228.0 pt (144, 225, 269, 314, 359, 403, 448). So the run is
comparable and slides 9 to 12 say something about the text box.

| Slide | Change | Boundaries (px from the top) | Header | Drawn sum | A sum | Frame (C) | Frame |
|---|---|---|---|---|---|---|---|
| 9 | "Risk Severity Matrix" at the footer's place | 144, 230, 275, 320, 364, 409, 454 | 64.5 | 232.5 | 228.1 | 232.4 | fills |
| 10 | Footer at the "Risk Severity Matrix" box's place | 144, 225, 269, 314, 359, 403, 448 | 60.75 | 228.0 | 228.1 | 232.4 | stops short |
| 11 | "Risk Severity Matrix" after the table in the shape tree | 144, 225, 269, 314, 359, 403, 448 | 60.75 | 228.0 | 228.1 | 232.4 | stops short |
| 12 | "Risk Severity Matrix" with the footer's text and run properties | 144, 230, 275, 320, 364, 409, 454 | 64.5 | 232.5 | 228.1 | 232.4 | fills |

In every slide from 6 to 16 the shape tree holds the table and one other shape,
in the order `real_copy()` returns them (title, "Risk Severity Matrix" box,
table, footer), with the unused shapes dropped. So the footer slides
(8, 10, 13, 14) are `[table, footer]`, with the footer after the table. The
"Risk Severity Matrix" slides (7, 9, 12, 15, 16) are `[box, table]`, with the
box before it. Only slide 11 reverses that, `[table, box]`. Slide 6 is
`[title, table]`.

Slides 13 to 16 were measured in `lo-13.png` to `lo-16.png` from the
`render-lab-decks-2` artifact of CI run 52323325559 (`render-lab-decks-1` holds
no `table-height-real-copy` directory). Its `lo-version.log` reads
`LibreOffice 24.2.7.2 420(Build:2)`, and the images are 1281 × 720 px (0.75 pt
a pixel). The controls match the earlier runs: slide 7 fills at 232.5 pt
(boundaries 144, 230, 275, 320, 364, 409, 454) and slide 8 stops short at
228.0 pt (144, 225, 269, 314, 359, 403, 448). Boundaries are the first row of
each rule in the column at x = 100 px, where a black rule over the navy fill
and a white gap are easy to tell apart. So the run is comparable.

| Slide | Change | Boundaries (px from the top) | Header | Drawn sum | A sum | Frame (C) | Frame |
|---|---|---|---|---|---|---|---|
| 13 | Footer at the "Risk Severity Matrix" box's place, width 587.9 pt | 144, 225, 269, 314, 359, 403, 448 | 60.75 | 228.0 | 228.1 | 232.4 | stops short |
| 14 | Footer at the "Risk Severity Matrix" box's place, height 29.1 pt | 144, 225, 269, 314, 359, 403, 448 | 60.75 | 228.0 | 228.1 | 232.4 | stops short |
| 15 | "Risk Severity Matrix" with the footer's text, width 342.5 pt | 144, 230, 275, 320, 364, 409, 454 | 64.5 | 232.5 | 228.1 | 232.4 | fills |
| 16 | "Risk Severity Matrix" with the footer's text, height 26.7 pt | 144, 230, 275, 320, 364, 409, 454 | 64.5 | 232.5 | 228.1 | 232.4 | fills |

What follows:

- The copy reproduces the source table: its header and drawn sum are within
  0.3 pt of Monthly 16 above.
- **Of slides 2 to 5, only removing the other shapes stops the fill.**
- **The "Risk Severity Matrix" text box is enough by itself** (slide 7). The
  title is not (slide 6), nor is the footer (slide 8). So title placeholder
  handling does not explain this fill.
- **Neither the place nor the text of that box is needed:** it still fills at
  the footer's place (slide 9) and with the footer's text and run properties
  (slide 12).
- **Coming before the table in the shape tree is needed for that box.** The
  "Risk Severity Matrix" box after the table stops short (slide 11), and it
  fills in the same text, run properties and place before it (slides 7, 9 and
  12). The footer comes after the table in slide 10, as in every footer slide,
  so slide 10 is explained by the order and does not show that the order is not
  enough. The footer has not been measured before the table. Slide 6's title
  comes before the table and stops short, so a title does not count.
- **Neither the width nor the height of the box decides it.** Giving the
  footer the other box's width (slide 13) or height (slide 14) leaves the table
  short, and giving the "Risk Severity Matrix" box the footer's width (slide
  15) or height (slide 16) leaves it filling. Slides 13 to 16 are consistent
  with the order alone: the footer is after the table in both slides that stop
  short, and the other box is before it in both that fill. The footer (shape
  id 7, "TextBox 6") is always after the table and the other box (id 5,
  "TextBox 4") is before it in every slide but 11, so the data cannot tell the
  order from the shape.
- The column count, the table style with its cell borders and fills, and
  whether every row has to grow do not stop the fill here.
- The sweep's slides hold tables and no other shapes, so none has such a text
  box. That may be why none of its tables fills.
- Another shape is not enough for every real table: HRC 4 and 6 and Reporting 2
  have a slide-number shape and stop short.

No file in the artifact of run 51793412417 was found to name the LibreOffice
version; run 51944516655 above does.

## A second LibreOffice

The sweep's three fixtures and the real copy were also rendered with a local
LibreOffice 26.2.7.3, at 96 DPI:

| Fixture | CI's images | 26.2.7.3 |
|---|---|---|
| The three sweeps, 17 tables | all stop short | all fill, within 1.5 pt of C |
| Real copy, slides 1, 3, 4 and 5 | fill | fill |
| Real copy, slide 2 (table alone) | stops short, bottom edge at 448 px | fills, bottom edge at 454 px |

So the two set-ups lay these tables out differently, and on 26.2.7.3 the other
shapes are not needed for a fill. CI run 51888116771, which gave slides 6 to 8,
used LibreOffice 24.2.7.2, and its slides 1 and 2 match the CI column above. A
difference in version is the likely cause, but that is not confirmed: the two
also differ in set-up, and the versions of the earlier CI runs have not been
read.

## Next step

Slides 7 to 16 of `table-height-real-copy` were measured in CI runs 51888116771,
51944516655 and 52323325559 (LibreOffice 24.2.7.2). Each holds the table and one
text box. In all of them the controls (7 fills at 232.5 pt, 8 stops short at
228.0 pt) matched.

| Slide | Text box | Measured | What it shows |
|---|---|---|---|
| 9 | "Risk Severity Matrix" at the footer's place | fills | Its place is not needed |
| 10 | Footer at the "Risk Severity Matrix" box's place | stops short | Consistent with order: the footer is after the table |
| 11 | "Risk Severity Matrix" after the table in the shape tree | stops short | That box needs to come first |
| 12 | "Risk Severity Matrix" with the footer's text and run properties | fills | Its text is not needed |
| 13 | Footer at that place, width 587.9 pt | stops short | Width does not make it fill |
| 14 | Footer at that place, height 29.1 pt | stops short | Height does not make it fill |
| 15 | "Risk Severity Matrix" with the footer's text, width 342.5 pt | fills | Width does not stop the fill |
| 16 | "Risk Severity Matrix" with the footer's text, height 26.7 pt | fills | Height does not stop the fill |

The places in slides 9 and 10 are not exact swaps, since the two boxes differ
in height. Slide 9's box has the footer's x, and sits on the bottom edge of the
slide, 2.4 pt above the footer's y. Slide 10's box has the other box's x and
y, so it ends 6.4 pt above the table, not 4 pt. Slide 12's box keeps its
stated height, though `spAutoFit` may resize it to its 16 pt text.

Neither pattern the fixture was built to tell apart held. If width decided the
fill, slides 13 and 16 would fill and 14 and 15 stop short; if height decided
it, 14 and 15 would fill and 13 and 16 stop short. Instead 13 and 14 stop short
and 15 and 16 fill. Place, text, width and height are ruled out for the
"Risk Severity Matrix" box, and for the footer's width and height.

The pairs do not differ in id and name alone. In each pair the footer is after
the table and the other box is before it. Slide 11 shows that a "Risk Severity
Matrix" box after the table stops short, and every box that fills is before the
table, so the order of the shape tree explains slides 7 to 16 without any
effect of the shape's id or name. The footer's id (7) and the other box's (5)
are both below the table's (`id="10"`), so id order against the table does not
separate them either.

The fixture's code comment and `save(...)` description now say that the
footer box is after the table on slides 13 and 14 and the "Risk Severity
Matrix" box is before it on slides 15 and 16.

Slides 17 and 18 of `table-height-real-copy` now put the footer before the
table: 17 keeps the footer (id 7, "TextBox 6") unchanged in its own place and
size, and 18 moves it to the "Risk Severity Matrix" box's x and y, which is
slide 10 with the shape tree reversed. They have not been measured yet. If
both fill, the order of the shape tree decides the fill; if they stop short,
the footer's id (7) or name is what is left to test.

This is a measurement in LibreOffice 24.2.7.2 only. Decks' layout is unchanged
and no rule is implemented.

## The rule

Slides 17 and 18 of `table-height-real-copy` were measured in the render
lab's LibreOffice 24.2.7.2 references (`lo-version.log`: `LibreOffice
24.2.7.2 420(Build:2)`, 1281 × 720 px), down the column at x = 100 px. The
header row's bottom rule is at 230 px where the table fills and 225 px where
it stops short; the controls match the runs above (1 and 7 at 230, 2, 8 and
11 at 225).

| Slide | Change | Header's bottom rule (px) | Frame |
|---|---|---|---|
| 17 | The footer unchanged, before the table | 230 | fills |
| 18 | The footer at the other box's place, before the table | 230 | fills |

So the footer fills too when it comes first: the order of the shape tree
decides, not the shape.

What the boxes before a table have in common is their fit. Both text boxes
of the copy state `a:spAutoFit`; its title states `a:noAutofit`. Across the
real decks, listing each shape before each measured table with the fit it
states:

| Table | Shapes before the table | Frame |
|---|---|---|
| Vanguard 4, 5 | title (spAutoFit) | fills |
| Vanguard 7 | connector, title (spAutoFit) | fills |
| Vanguard 8, upper | text box (spAutoFit), title (none stated), two text boxes (spAutoFit) | fills |
| Reporting 9 | title (spAutoFit), text box (spAutoFit) | fills |
| Reporting 5 | title (spAutoFit), connector | fills |
| Monthly 15, 16 | title (noAutofit), text box (spAutoFit) | fills |
| Backlog 2024-09-05, slide 5 | title (noAutofit), picture, three text boxes (spAutoFit) | fills |
| Reporting 2 | title (normAutofit) | stops short |
| Monthly 11, 12 | title (noAutofit) | stops short |
| HRC 4, 6, 10, 11, 13, 14, 15, 16 | title (none stated; its layout's noAutofit) | stops short |
| HRC 17 | title (none stated), text placeholder (normAutofit) | stops short |
| Backlog 2024-09-05, slide 3 | title (noAutofit) | stops short |

All 22 tables, and the 17 sweep tables (no other shapes), follow the rule.
A title counts when it grows (Vanguard, Reporting 9 and 5), so the earlier
"a title does not count" was its `noAutofit`. That a growing shape makes the
difference fits the source reading above: a shape that resizes itself to
its text during import is a plausible trigger for the later
`NbcSetLogicRect` that lays the table out with `bFit` true. That path was
not traced, and whether a growing shape inside a group counts was not
measured.

