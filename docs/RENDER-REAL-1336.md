# Electricity markets workbook reduction (#1336)

The `render-real-tables` artifact from run `40077970330` shows two distinct
differences on the cover sheet of
`real-competition-in-uk-electricity-markets-2025-data`:

- LibreOffice prints the cover at a reduced size. The source's
  `xl/worksheets/sheet1.xml` has `<pageSetup paperSize="9" scale="46" …>`.
  Tables captures the editing grid at screen size. The reported 2.33× scale
  is consistent with this reduction (100/46 is approximately 2.17, with
  headings and ink cropping also contributing to the measured ratio).
- Column A has width `158.7109375`. The Tables capture cuts off the long
  description in row 2 at its right edge; LibreOffice's printed cover shows
  the complete description. This is a separate viewport/capture limitation.

`tables/print-scale` in `tools/render-lab/fixtures.py` isolates the first
difference. It repeats the existing `tables/values` grid, changing only
`page_setup.scale` to 46. It fits in the capture, avoiding the cover sheet's
wide column, long text, font changes, hyperlinks and multiple worksheets.
Both fixtures use the same print-heading and gridline settings.

Generate the corpus and compare the two fixtures with:

```sh
python3 tools/render-lab/fixtures.py /tmp/render-fixtures
tools/render-lab/run.sh --app tables
```

This reduction does not resolve #1336. The screen-versus-print scale
comparison and the clipped wide-column capture still need fixing and
measurement. In particular, reducing the editor's zoom to a document's
print percentage would change normal editing behavior merely to match the
PDF oracle. No comparison thresholds or real-document baselines are changed
by this reduction; update `baseline-real.json` only after measuring both
tiers and checking the real-document ratchet.

## Run variance follow-up (#3570)

The green-to-amber change was SSIM crossing its existing `0.75` green
threshold; the other measured green conditions stayed within budget. The
values below are identical for tiers A and B in each run:

| Metric | Run 52793671438 (green) | Run 52854753590 (amber) | Run 53169463808 (current) |
| --- | ---: | ---: | ---: |
| Verdict | green | amber | green |
| Ink | 1.185942 | 1.163393 | 1.037684 |
| Words | 0.976744 | 0.992063 | 1.000000 |
| Displacement (pt) | 0.596610 | 1.464422 | 0.682510 |
| Colors | null | null | null |
| SSIM | 0.916823 | 0.696690 | 0.950157 |
| Scale | 0.995459 | 0.990516 | 0.999479 |
| Lost lines | 0 | 0 | 0 |
| Pages (LO / ours) | 1 / 1 | 1 / 1 | 1 / 1 |
| Page-count match | true | true | true |
| Reference choice in archived scorecard | not recorded | not recorded | not recorded |

The A-1 and B-1 captures are byte-identical between the first two runs, as
are their A/B logs. Their reference images differ: `lo-1.png` and
`lo-strips.png` have different hashes. The amber run's `lo-1.png` is
byte-identical to the current run's, while the strips differ in all three
runs. A.log is empty in all three; B.log reports the same page origin in each
run (0, 142), with a rounded mean absolute difference of 0.12 in the first
two and 0.11 in the current run. All three `lo-version.log` files report
LibreOffice 24.2.7.2.

The source workbook is pinned to SHA-256
`c8400984b9e936edd166fd31f36aa8446d7c736ac42e814d2b32bc7fbbb15467` in
`real_corpus/manifest.json`; that hash is unchanged at commits `da86caaa0`,
`4b7d309c6` and `6d2dd7494`. The artifact captures rule out a Tables capture
change between the first two runs, and the source hash rules out a changed
workbook. The changed direct scoring input is therefore LibreOffice's
reference raster. Its exact cause is not established: the artifacts give the
same LibreOffice version but not the renderer image, fonts or other rendering
environment details. The `#3553` paging change is gated by
`GTK_OFFICE_RENDER_PAGES`, and this workbook is not in `PAGED_DUMP`, so it is
not the cause.

The archived scorecards do not say whether the chosen reference was a page
or `lo-strips.png`. Although `score_fixture` kept `lo_page` when a page won,
the scorecard serializer dropped it; absence from those JSON files is not
evidence that strips won. The report's `lo-1.png` preview is likewise not a
record of the actual scored reference. To make this candidate checkable on
the next run, the scorecard now exports both `lo_reference` (the selected
filename, including `lo-strips.png`) and `lo_page` when a numbered page was
chosen; summary metrics inherit those fields. `SheetReferenceScorecardTest`
checks both the page and strips cases. The artifacts do not establish whether
the selection flipped, so that part of the cause remains unproven.

On the current run, SSIM is 0.200157 above the 0.75 threshold; words are
0.100000 above the 0.90 green threshold; displacement is 5.317490 pt below
the 6 pt limit; scale differs from 1 by 0.000521, leaving 0.099479 within the
0.10 limit; and ink is 1.037684, 0.937684 above the 0.10 red floor. Words
are also 0.500000 above the 0.50 red floor. Colors were unavailable (`null`);
lost lines are zero and page count matches. The current result clears every
measured budget, so the existing green baseline remains correct. One current
run does not prove a repeated full render of the same commit is stable; CI
must confirm that with the new reference metadata available.
