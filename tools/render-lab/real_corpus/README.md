# Real-document corpus (#1200)

The render lab's single-feature fixtures (`../fixtures.py`) are built to
find bugs one feature at a time. This corpus answers a different
question: would someone opening a real document notice? It holds about
30 published documents per app, rendered and scored exactly like the
fixtures against LibreOffice.

| app | formats | documents | source |
|---|---|---|---|
| Letters | docx, odt | 30 (≤ 8 pages) | GOV.UK publications |
| Tables | xlsx, ods | 30 (≤ 20 pages) | GOV.UK publications |
| Decks | pptx | 30 (≤ 20 slides) | 3 GOV.UK, 27 open.canada.ca (English) |

`manifest.json` lists each document with its download `url`, the
publication `page` it came from, `license`, `publisher` (where the
portal records one), `sha256`, size, the page count LibreOffice renders
(`lo_pages`) and the date it was retrieved. The documents themselves are
**not committed**: the decks alone are 26 MB of pictures.

## Running it

    RENDER_LAB_CORPUS=real tools/render-lab/run.sh --app letters

`fetch_real_corpus.py` downloads each document into the fixtures
directory, caching it by sha256 in `.cache/render-lab-corpus/` (CI caches
the same directory keyed on this manifest). A document whose sha256 no
longer matches was replaced by its publisher and is skipped, because its
verdict would no longer mean the same thing. A skipped or unreachable
document shows as `missing` against its verdict in
`../baseline-real.json`, so link rot is visible instead of silently
shrinking the corpus. To replace a document, pick another from the same
source and update its entry (url, page, sha256, bytes, lo_pages,
retrieved).

The verdicts ratchet against `../baseline-real.json`, separately from
the fixtures' `baseline.json`. `.github/workflows/render-real.yml` runs
the corpus nightly, on demand, and on every PR for each app the change
reaches (`real_scope.py`; a draft PR renders only with the `render-ci`
label). On main, each app has one `render-real` tracker issue
(`sync_issues.py --mode real`) that lists its documents that are not
green, what tier A lost in each and how to reproduce it, and closes
itself when they are all green. Real documents mix many features, so the way to
move one is to reduce its defect to a single-feature fixture, which gets
its own `render-parity` issue; a regression fails the ratchet instead.

Tables references can omit printed row and column headings. In that case
the scorer removes the editor's screen headings and compares the two ink
bounding boxes, including their relative scale. It cannot use the editor's
used-range rectangle against an ink-cropped PDF: trailing cell whitespace
would stretch the text. This fallback requires an unruled reference and
ink clear of the capture's bottom and right edges; partial borders or a
clipped viewport do not establish corresponding ink boxes.
`tables/unprinted-headings` is the reduced fixture
for this case (Mining Remediation Authority financial statements, #1348).

When a spreadsheet omits printed row and column headings and starts with a
column wider than both the printed page and the editor's viewport, each
side clips the column at its own right edge (`tables/wide-column-no-headings`,
#1339). The scorer removes the editor's screen headings, aligns the shared
horizontal width from the cell origin, and measures scale along the
unclipped vertical axis.

## Licences and attribution

Every document is published under an open government licence that
permits copying, redistribution and adaptation, provided the source is
acknowledged:

- **GOV.UK documents** (63; `"license": "OGL-UK-3.0"`): Contains public
  sector information licensed under the
  [Open Government Licence v3.0](https://www.nationalarchives.gov.uk/doc/open-government-licence/version/3/).
- **open.canada.ca documents** (27; `"license": "OGL-Canada-2.0"`):
  Contains information licensed under the
  [Open Government Licence – Canada](https://open.canada.ca/en/open-government-licence-canada).
  The publishing department is recorded in each entry's `publisher`.

Each entry's `page` is the publication it was taken from. Neither the
UK nor the Canadian Government endorses this project.
