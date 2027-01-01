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

The verdict changed only because SSIM crossed its existing `0.75` green
threshold. The values below are identical for tiers A and B in each run:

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
| `lo_page` in scorecard/summary | not recorded | not recorded | not recorded |

The A-1 and B-1 captures are byte-identical between the first two runs, as
are their A/B logs. The reference-side files are not: `lo-1.png` and
`lo-strips.png` differ between the green and amber runs; the amber run's
`lo-1.png` is byte-identical to the current run's. All three artifacts report
LibreOffice 24.2.7.2. The report previews `lo-1.png`, but neither exported
JSON records `lo_page`, so the artifacts do not establish whether the scorer
selected the same reference page. The manifest contains the workbook path but
not its content hash, and the original workbook is not in the artifacts.

The artifacts therefore identify the changed scoring input as the
LibreOffice reference image, but do not establish why it changed (workbook
input state versus LibreOffice rendering/output variation). The reported
version is the same, which rules out a version change; the identical
green/amber A/B captures rule out a Tables capture change. The #3553 paging
change is gated by `GTK_OFFICE_RENDER_PAGES`, and this workbook is not in
`PAGED_DUMP`, so it does not explain the difference. No cause that can be
reproduced from these artifacts was established.

On the current run, SSIM is 0.200157 above the 0.75 threshold; words are
0.100000 above the 0.90 green threshold; displacement is 5.317490 pt below
the 6 pt limit; scale differs from 1 by 0.000521, within the 0.10 limit;
and ink is 1.037684, well above the 0.10 red floor. Colors were unavailable
(`null`); lost lines are zero and the page count matches. The unresolved
reference-side variation cannot be shown to be impossible, but the current
render clears every measured budget and no scoring or baseline change is
warranted. Keep the existing green baseline.
