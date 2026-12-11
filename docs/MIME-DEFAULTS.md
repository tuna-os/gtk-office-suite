# Making an app the default for its file types

Letters, Tables and Decks declare the file types they open (`MimeType=` in
`flatpak/org.tunaos.<app>.desktop`, `<provides>` in their metainfo), but none
is set as the default handler for any of them. They are pre-alpha, and
opening someone's only copy of a document in an app that can lose part of it
is the wrong first impression. Today they may still end up opening office
files by elimination, when nothing else on the system claims them. That is
an accident of what's installed, not a decision, and it changes as soon as
another handler is installed.

This page is the rule for when an app becomes the default (#2843). The
three apps reach it at different times, so each is judged on its own. Every
criterion is a test, a metric or a named gate that anyone can check.

## The checklist, per app

An app is flipped only when every line holds for it at the release the image
ships.

| # | Criterion | How to check it |
|---|---|---|
| 1 | **Usable for everyday documents.** Every single-feature fixture is green in Tiers A and B (apart from the accepted metric artifacts), every real document is green, and every fixture is green in Tier C on the installed Flatpak. | The app's row in the README's [Project status](../README.md#project-status) table reads **Usable for everyday documents**. `tools/render-lab/readme_status.py` generates it from the render-lab baselines, and CI fails when the README disagrees. |
| 2 | **Released through the release gate.** The revision the image ships passed the soak (20 consecutive runs of every journey), the upgrade, installed-Flatpak and reproducibility checks. | A published release whose `release-gate` and `release-soak` runs are green ([RELEASE.md](RELEASE.md), #1209). A hand-cut tag does not count (see `v3.0.0-rc1` in [RENDER-PARITY-ROADMAP.md](RENDER-PARITY-ROADMAP.md#phase-4-earn-usable)). |
| 3 | **Held for a release cycle.** The app stayed usable through the release after the one that first met 1 and 2: its README row did not drop back. | Both releases' README tables. One green release can be luck; two in a row is a trend. |
| 4 | **No open bugs against it.** Nothing filed against the app is still a bug. | Zero results for `is:issue is:open label:bug label:app:<app>` in this repository. |
| 5 | **Only the types it saves.** The default covers the formats the app opens *and* saves, and the formats in the table below marked "flip". | [FORMATS.md](FORMATS.md)'s **Saves** column, and the table below. `tests/test_desktop_files.py` fails when a type in the desktop entry has no row here. |

## Which types each app may become the default for

An app that opens a format but can't save it would hand the person's file to
an app that has to ask for a new name and format at the first Save. General
text formats belong to text editors and browsers, and an office app taking
them over would surprise people. Those types are never flipped, even once the
app is usable: the app stays in "Open With" for them.

<!-- mime-defaults:begin (checked by tests/test_desktop_files.py) -->
| App | MIME type | Decision |
|---|---|---|
| letters | `application/vnd.openxmlformats-officedocument.wordprocessingml.document` | flip |
| letters | `application/vnd.oasis.opendocument.text` | flip |
| letters | `text/markdown` | never: a text editor's type |
| letters | `text/plain` | never: a text editor's type |
| letters | `text/html` | never: the browser's type |
| tables | `application/vnd.openxmlformats-officedocument.spreadsheetml.sheet` | flip |
| tables | `application/vnd.ms-excel.sheet.macroEnabled.12` | never: saving would drop the macros |
| tables | `application/vnd.ms-excel` | not until Tables saves it |
| tables | `application/vnd.oasis.opendocument.spreadsheet` | not until Tables saves it |
| tables | `text/csv` | not until Tables saves it |
| tables | `text/tab-separated-values` | not until Tables saves it |
| decks | `application/vnd.openxmlformats-officedocument.presentationml.presentation` | flip |
| decks | `application/vnd.oasis.opendocument.presentation` | flip |
<!-- mime-defaults:end -->

## The flip

The defaults are set by the operating-system image, not by the apps. An app
never sets itself as the default, which INTEGRATION-PLAN B8 rules out ("no
silent overrides"). Flipping an app is one change on each side, made
together:

1. **Here:** record the flip in this page. Note the release that met the
   checklist under the app's name in the status line below, and turn the
   app's "flip" rows into "default since vX.Y".
2. **In the image (tuna-os/ohio):** add the app's "flip" types to the
   image's default-applications list, and update Ohio's
   `test_desktop_defaults.py`. That test pins the image's defaults, so a
   flip is the one change that should make it fail until it is updated.
   The Ohio PR links back to the release named in step 1.

Taking a default back is the same change in reverse, and is the right
response if an app's README row drops back below usable.

## Status

- **Letters:** not met. Criterion 1: its Tier C fixtures are not all green.
- **Tables:** not met. Criterion 1.
- **Decks:** not met. Criterion 1.
