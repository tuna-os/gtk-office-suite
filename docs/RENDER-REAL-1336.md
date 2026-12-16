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

The screen oracle now compares at 100% zoom rather than at the print
percentage. In run `49825798137` the measured scale is 1.01×; the cover is
still amber in both tiers. Its rows also differ: the workbook stores heights
without `customHeight` on rows 2, 4, 9, 13, 14 and 16. The
`tables/xlsx-optimal-row-height` fixture isolates that distinction from the
overwide column and print scale. Tables refits these rows on open, while
keeping the stored height for an empty row and preserving fixed heights.

The cover still needs an A/B render and a real-document ratchet check before
its `baseline-real.json` verdict can be raised.
