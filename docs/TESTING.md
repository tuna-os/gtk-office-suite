# Testing & Automation

Three tiers, cheapest first. A change should be caught by the cheapest tier
capable of catching it.

## Tier 1 — unit tests (gate, milliseconds)

Plain `cargo test` in GTK-free code (`suite-common-core`, and the logic
modules of each app). This is where TDD happens: new parsing, formatting,
undo, layout, or model logic starts as a failing test here.

```bash
xvfb-run -a cargo test --workspace  # everything
cargo test -p suite-common-core     # core only — no GTK headers, no display
```

Tier 1 is not entirely GTK-free: the workspace also holds widget tests that
go through `suite_common::gtk_test::run`, which needs a display to
initialise GTK — hence `xvfb-run` on the whole-workspace form. Those tests
**fail** without one rather than skipping. That is deliberate: they used to
skip and pass, so the PR job ran them with no display and 36 of them
stopped running while the harness still reported `0 ignored` (#241). If you
genuinely cannot give the run a display, opt out explicitly and they are
skipped:

```bash
SUITE_GTK_TESTS=skip cargo test --workspace
```

If you can't unit-test a behavior because it's welded to a widget, that's
an extraction signal, not an excuse — see the layering rule in
[DEVELOPMENT.md](DEVELOPMENT.md).

## Tier 2 — GUI smoke tests (gate, ~10 seconds)

`tests/gui/test_smoke.py`, run by `tests/gui/run_gui_tests.sh`. Deterministic
AT-SPI assertions through dogtail: app launches, window appears, typing
reaches the editor, the word count updates. No API keys, no screenshot
judging — these must never flake.

```bash
# one-time deps (Ubuntu)
sudo apt-get install xvfb dbus at-spi2-core matchbox-window-manager python3-dogtail \
  python3-pytest python3-pil python3-requests
python3 -m pip install --break-system-packages -r tests/gui/requirements-capture.txt

# run (always starts its own private Xvfb on a display it allocates;
# GUI_TEST_REUSE_DISPLAY=1 to watch it on yours instead)
tests/gui/run_gui_tests.sh test_smoke.py
```

The runner compiles GSettings schemas, starts a private D-Bus session, and
enables accessibility — the three things GTK apps need that a bare CI runner
lacks. Add a smoke test when you add user-visible behavior that AT-SPI can
assert deterministically (a label's text, a node's existence, focus). Keep
them shallow; depth belongs in tier 1.

Known limitation: use system `/usr/bin/python3` (the runner does this) —
apt's dogtail 0.9.11 lives in dist-packages and differs from pip dogtail 2.x.
If the interpreter those packages were built for is not `/usr/bin/python3`
on your machine, point `GUI_TEST_PYTHON` at the one that is. The symptom is
`ImportError: cannot import name '_gi'` at collection, and the extension
module's filename names the version it wants:

```bash
ls /usr/lib/python3/dist-packages/gi/_gi.cpython-*.so   # e.g. ...-312-...
GUI_TEST_PYTHON=/usr/bin/python3.12 tests/gui/run_gui_tests.sh test_smoke.py
```

Setup fails loudly rather than handing the journeys a display that is not
there: it waits for Xvfb to report its number, for the display to answer,
and for the window manager to claim it, and exits naming whichever step
failed. `GUI_TEST_READY_SECONDS` (default 60) budgets the probes and
`GUI_TEST_XVFB_SECONDS` (default 60) the server start — two knobs because
starting a server and probing one that already started are different costs,
and a test that shortens one must not starve the other. Each wait breaks
the moment its condition holds, so raising either costs a fast machine
nothing and a slow one gets the room it needs.

Journeys can record themselves. `GUI_TEST_VIDEO=all` keeps a clip of every
journey, `failures` keeps only the ones that failed, and
`tests/gui/collect_evidence.py` turns a directory of clips into GIFs and a
summary. `just verify 'test_smoke.py -k Letters'` does both. The recording
never influences a verdict — see
[CI-VIDEO-EVIDENCE.md](CI-VIDEO-EVIDENCE.md).

## Tier 3 — VLM visual audit (non-gating, scheduled)

`tests/gui/test_letters.py`, `test_tables.py`, `test_decks.py` assert
screenshots via Gemini (`framework/base.py: assertVision`). They run in the
scheduled `vlm-audit` CI job with `continue-on-error` — informative for
visual/HIG regressions, never a merge blocker, because model judgments flake
and need `GEMINI_API_KEY`. Locally they skip without a key.

## The capability ledger (what is actually proven)

`conformance/capabilities.json` records, per capability, which tests prove
it at which layer and the revision that was observed at.
`conformance/validate_capabilities.py` checks those claims against the
tests CI actually collected and their recorded outcomes, so evidence
cannot quietly stop meaning anything:

```bash
python3 conformance/validate_capabilities.py          # structure, waivers, duplicates
python3 conformance/validate_capabilities.py --lanes conformance/lanes.json  # + lane, layer, candidate maps
python3 conformance/collect_test_inventory.py --junit "=target/nextest/ci/junit.xml" \
    --revision "$(git rev-parse HEAD)" --out inv.json --results-out res.json
python3 conformance/validate_capabilities.py --lanes conformance/lanes.json --lane test \
    --collected inv.json --results res.json --candidate "$(git rev-parse HEAD)"
```

The `test` job feeds the collector a second report: the `collab` feature is
off in every shipped build, so the workspace run never compiles it, and its
tests (`tables-core` and `decks-core`) run as a second nextest run with
`--profile collab`, which writes `target/nextest/collab/junit.xml`. Pass it
as another `--junit "=target/nextest/collab/junit.xml"`; a ledger entry may
cite those tests like any other.

A renamed or deleted test, a layer with no test, a skipped or failing test
behind a `verified` claim, an expired waiver, or two test classes sharing a
name all fail the build. So does evidence filed under the wrong layer (a
core unit test cited as `gui`), a release-critical test in a lane the release
job does not re-run, and a lane report that is empty, incomplete or recorded
at another revision (SH-001). Add an entry when you can name the tests that
prove a capability *and* the revision you watched them pass on; leave the
status at `implemented-unverified` until then. `docs/PARITY.md` remains the
human-facing scorecard — the ledger is what a reviewer can check.

## What a warm cluster `test` run writes (#3295)

Measured on 2026-12-26 after a one-line change, in one warm target directory,
with the profile settings of `.tekton/test.yaml` (no debug info, stripped, not
incremental), on 2 CPUs and without sccache. Figures are the growth of
`write_bytes` in `/proc/<pid>/io`, 1 MB = 10^6 bytes, phase by phase in the
script's order. "Before" linked the examples; "after" selects `--tests`.

| phase | `letters-core/src/model.rs` before | after | `suite-common/src/charts.rs` before | after |
|---|---|---|---|---|
| clippy, workspace | 4 MB | 4 MB | 1 MB | 1 MB |
| nextest build, workspace | 1015 MB | 906 MB | 204 MB | 204 MB |
| doctests (the whole `cargo test --doc`) | 0 MB | 0 MB | 0 MB | 0 MB |
| clippy, `tables-core` collab | 0 MB | 0 MB | 0 MB | 0 MB |
| clippy, `decks-core` collab | 0 MB | 0 MB | 0 MB | 0 MB |
| nextest build, collab | 0 MB | 0 MB | 0 MB | 0 MB |

What it shows:

- The workspace test build does almost all the writing, in linked executables.
  After the `model.rs` change the largest are the `suite-convert` binary
  (168 MB), the test binaries of `letters-core` (138 MB), `letters` (115 MB)
  and the `suite-convert` library (109 MB). After the `charts.rs` change they
  are the `letters`, `decks` and `tables` test binaries (115, 24 and 17 MB).
- Cargo also linked every example, although the run executes none. After the
  `model.rs` change that was `letters-core`'s `rtprobe`, `rtprobe2`,
  `fnprobe`, `cm_probe` and `fuzz_seed_corpus`, about 107 MB. The nextest
  commands now pass `--tests`, which lists the same 2925 tests. Clippy still
  compiles the examples; a failure only at link time would now show in
  `ci.yml` on `main`, not on the pull request.
- This does **not** explain a warm run that writes 6.6 GB. A run's target slot
  may have been built from a tree that differs by much more than one line, and
  sccache's own writes are not in these figures.

## CI map

"Fails the run" is not "blocks the merge": branch protection on `main`
requires only `test` (observed 2026-10-15). The generated proposal for the
required contexts, and why each other job is optional, is in
[ci-gates.md](readiness-2026-09/ci-gates.md#the-required-check-boundary-sh-001).

| Workflow | Trigger | Fails the run? | Contents |
|---|---|---|---|
| `ci.yml` | push, PR | yes | cargo check, clippy, unit tests; coverage on main; Flatpak builds |
| `gui-tests.yml` → `smoke` | push/PR to main, daily 06:00 UTC, manual | yes | tier 2 under Xvfb: the affected apps on a PR, every app otherwise; a newer push to main cancels an older one |
| `gui-tests.yml` → `vlm-audit` | Mondays 06:00 UTC, manual | no | tier 3 + screenshot artifacts |
| `gui-container.yml` | container file changes, weekly, `gh api repos/tuna-os/gtk-office-suite/dispatches -f event_type=build-gui-test-image` | yes (for itself) | builds/verifies/publishes the GUI test image |
| `feature-verification.yml` | `verify-video` label | yes | records journeys in the container, posts the clips on the PR; without the label no job starts |
| `print-flatpak.yml` | print or PDF export changes (push/PR), manual | yes | installs the Tables and Decks Flatpaks and prints to PDF through the portal's print dialog (`tests/flatpak/print_portal.py`): page count, page size and text, for a sheet wider and longer than a page and a four-slide deck. No physical printer: that is the end-to-end journey, tuna-os/tuna-desktop#1757 |

On a pull request, `ci.yml` (check, clippy, the Rust and Python tests, the
interop corpus, the Flatpak builds) and `gui-tests.yml`'s `smoke` journeys run
unconditionally, and so does everything that compares what a document looks
like against LibreOffice, for the apps the change can reach:
`render-parity.yml` renders the single-feature fixtures per app
(`Render lab (<app>)`, combined by `Tiers A+B vs LibreOffice`) and exports
them to PDF (`Export lab (<app>)`, `Export PDF vs LibreOffice PDF`), and
`render-real.yml` renders about 30 published real documents per app
(`Real documents (<app>)`). Each ratchets against its committed baseline
(`baseline.json`, `baseline-export.json`, `baseline-real.json`): a document
whose verdict gets worse fails the job, and so does one that gets better
without the PR committing the new baseline. Which apps a change reaches comes
from `tools/render-lab/real_scope.py` — the app's crate and every workspace
crate it links, read from the Cargo manifests, plus `Cargo.lock`,
`Cargo.toml`, `tools/render-lab/` and the workflow itself. The real-document
job asks it per app and passes in seconds when the app is out of reach, so all
three checks report on every PR and can be required. Each app's documents
render in two parallel `Real documents shard` jobs;
`Real documents (<app>)` checks with `check_shards.py` that they covered the
corpus, joins their results and fails if any shard failed. `render-parity.yml`
asks once (`Render scope`) and starts lab jobs only for the apps reached. Each
app's fixtures render in two parallel `Render lab` shards
(`tools/render-lab/shards.py`), each ratcheting its own half;
`Tiers A+B vs LibreOffice` judges the whole manifest again and fails on a
fixture no shard captured. `compare.py` and `pixel_diff.py` score fixtures in
one process per CPU (`RENDER_LAB_JOBS=1` for a serial run). Its
two report jobs run on every PR and fail when the scope or a lab in scope did
not succeed, so they are its verdict. A docs-only PR starts no lab. A push to
`main` renders the apps changed since the last successful push run (every app
if there is none to diff against); the nightly schedule and a requested run
render every app. A draft PR
renders nothing in either workflow unless it carries the `render-ci` label
(#2921): the scope comes out empty, as for a docs-only PR, so the checks
still report. The label takes effect on the next push, and marking the
draft ready for review starts the full run.
Path-filtered workflows (`file-corpus.yml`, `gui-container.yml`,
`release-gate.yml`, `nightly.yml`'s oracle) run only when their inputs
change. `release-gate.yml` triggers on the module-ceiling files as well, but
runs its release builds (two reproducible builds, the source archive, the
offline Flatpaks, the aarch64 tests) only when a release input changed; it
runs everything nightly on `main`, except on a commit whose scheduled run
already passed, where only the release contract runs.

The capability ledger is checked in each lane against that lane's own
collected tests and recorded outcomes, at the lane's revision: structure and
the lane/layer maps in the fast PR lane, the Rust tests in `ci.yml`'s `test`
job, the validator tests in `python-checks`, the journeys in `gui-tests.yml`'s
`smoke` job, and the LibreOffice oracle in `nightly.yml`'s `oracle` job.

The versioned office interoperability contract lives in
[`interop/corpus.json`](../interop/corpus.json). Its cheap structural check
runs on every PR and can be run locally with `python3
interop/validate_corpus.py`. It validates metadata, both directions for DOCX/
ODT, XLSX/ODS, and PPTX/ODP, and package relationships/content types without
comparing ZIP bytes. The OnlyOffice conversion lane is opt-in via
`ONLYOFFICE_BIN`; LibreOffice remains the required behavioral oracle in the
nightly workflow.

Format importers also expose a GTK-free structured compatibility report. It
classifies detected content as must-preserve, opaque pass-through, warn-on-loss,
or hard-error. `OpaquePackage` carries uninterpreted ZIP members across an
unrelated edit, while `CompatibilityReport::validate_save` blocks hard errors
and requires explicit confirmation for destructive loss. The report and
pass-through behavior are unit-tested in `suite-common-core/src/interop.rs`.

House rule: **never `|| true` a test step.** The GUI workflow ran that way
for weeks while pytest wasn't even installed, and three launch-blocking bugs
(apps exiting at startup, the Letters editor orphaned from its window)
shipped behind a green badge. Honest red is the product; see PR #86.

## Automation notes for agents

- Iterate locally under Xvfb before spending CI rounds; the runner script
  gives CI-equivalent conditions.
- When driving CI on a branch: `gh workflow run "GUI Tests" --ref <branch>`,
  then check conclusions before pulling logs.
- Debug AT-SPI by dumping the tree (`dogtail.tree`) rather than guessing
  role names; GTK4 role mappings are surprising, and a widget missing from
  the tree usually means a real allocation/mapping bug in the app.

## Oracle coverage target (adopted 2026-07-18)

The bar for through-LibreOffice coverage (I4): **every green Tier-1/2
PARITY row that persists data has at least one oracle assertion per
format direction it claims** — numerically at least 25 Letters, 20 Tables
and 20 Decks tests in each crate's `tests/soffice_oracle.rs`, floors
`tests/test_roadmap_figures.py` holds the files to. Each test writes our
file, has LibreOffice read/rewrite it, and re-reads the result through our
own readers, asserting the *attribute*, not just the text.

Rules of engagement:
- New oracle tests are written red-first; a wave that comes back all
  green earns another probe into an uncovered row.
- Past those floors, breadth comes from the LO-authored
  corpora (`lo_parity.rs`), which are ratcheted and cover many features
  per file at lower CI cost.

- Display-precision differences (Calc CSV rounding, Impress soft line
  breaks) are normalized in the test, not in the engines.

The formula oracle compares supported formula results after LibreOffice
recalculation. Exact comparisons are used for text, integers, and booleans;
floating-point results use an absolute tolerance of `0.01` to avoid treating
formatting or implementation rounding as a functional mismatch. Importer
fuzzing separately exercises malformed ZIP/XML inputs; see [`fuzz/README.md`](../fuzz/README.md).
