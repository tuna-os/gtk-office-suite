# CI Quality Gates, Test Lanes & Capability Matrix Specification

This document details the CI testing strategy, pipeline tiering, quality gate release blockers, and published capability matrix for the GTK Office Suite (**Letters**, **Tables**, **Decks**).

---

## 1. Test Lanes & Pipeline Tiering

To maintain rapid developer feedback without compromising test coverage or data safety, CI is partitioned into three distinct execution lanes:

| Lane | Trigger | Scope & Targets | Target Budget | Release Blocking? |
|---|---|---|---|---|
| **Fast Lane** (`ci.yml`) | Every `push` & `pull_request` | `cargo check`, `cargo clippy`, `cargo nextest` (unit/property/headless controller tests), `interop/validate_corpus.py`, doc tests, Flatpak container build | **< 3 minutes** (warm cache) | **Yes** |
| **GUI Lane** (`gui-tests.yml`) | PRs to `main`, `push` to `main`, scheduled daily | AT-SPI smoke tests (a pull request runs those of the apps its paths can affect; a push to `main` and the schedule run `letters`, `tables` and `decks`), buffer-bridge roundtrip tests under `Xvfb`, visual golden matrix comparisons | **< 8 minutes** | **Yes** |
| **Nightly / Release Lane** (`nightly.yml`) | Scheduled daily, `workflow_dispatch` | Full LibreOffice interop oracle & parity corpus, bounded importer fuzzing (`cargo fuzz`), `cargo llvm-cov` code coverage, Flatpak installation and launch verification | **< 25 minutes** | **Yes** (conformance/loss-budget regressions) |

### What runs when

| Event | What runs | A newer one cancels it? |
|---|---|---|
| Pull request | The subset the change can reach: `scripts/ci_scope.py` (workspace tests, journeys, Flatpaks), `tests/gui/select_journeys.sh` (which apps' journeys) and `tools/render-lab/real_scope.py` (which apps render). The appearance journey runs only for `suite-common*` or the journey itself, and Mandelbrot's end-to-end jobs outside `Mandelbrot gate` only for their tests, the bridges crate or the workflow; `full-ci` runs both. A draft skips the Flatpak builds and journeys without the `full-ci` label, and the render labs without `render-ci`. | Yes |
| Push to `main` | `ci.yml`, `gui-tests.yml`, `appearance.yml` and `render-parity.yml`, for every app, and the path-filtered lanes (`mandelbrot.yml`, `lifafa.yml`, `collab-*.yml`) when their paths change. | Yes for the first four; the path-filtered lanes finish |
| Nightly schedule | The same journeys, appearance and render-parity lanes for every app, plus lanes a push to `main` does not start: `render-real.yml`, `nightly.yml` (LibreOffice oracle, fuzzing, coverage), `visual-matrix.yml` and `release-gate.yml`. | Not by a push |

The appearance journey and those Mandelbrot jobs are not required checks.
Skipping them on a pull request means a break they would have caught shows on
the push to `main` instead. A push files no issue, so check `main` after a
merge that changes app UI.

Cancelling a superseded push to `main` loses no coverage. A push runs every
app rather than only the apps in its own diff, so the newest push covers what
the cancelled one would have. The event name is part of the concurrency group,
so a push cannot cancel the nightly, which finishes even on a day when every
push is superseded. The cost is precision: when the newest run is red, the
cause can be in any push since the last completed run.

No gate was dropped or quarantined for this (#3135).
`conformance/required-checks.json` lists the required checks. Quarantining a
lane, or taking coverage out of one, needs an explicit decision recorded there
with its reason.

### Measuring a change to CI

`ci-metrics.yml` (manual, read-only) reports either job cost or artifact
creation and retention; select one report per run so they do not share the
hourly API request budget. Run it before and after a CI change over equal,
complete UTC windows, leaving out the day of the merge. For issue #3116, each
window is 14 days.

```bash
gh workflow run ci-metrics.yml -f report=cost -f since=YYYY-MM-DD -f until=YYYY-MM-DD
gh workflow run ci-metrics.yml -f report=artifacts -f since=YYYY-MM-DD -f until=YYYY-MM-DD
```

Both dates are included and are UTC. The report is in the run's summary and
the `ci-metrics-report` artifact. The issue cited a repository-wide snapshot
of 71,991 artifacts (1.3 GB) from the Actions API on 2026-12-18; this is not
the 14-day before-window total. Measure the before window, 2026-12-12 through
2026-12-25, and compare it with the after window, 2026-12-27 through
2027-01-09. Older artifacts still using 90-day retention remain until they
expire, so compare artifacts created per day and their retention, not only the
repository-wide total.

The script retries transient API errors (HTTP 500, 502, 503 and 504, timeouts,
and connection errors) up to four attempts in total, with backoff. It never
retries a 4xx or a rate limit. When the retries run out it exits with code 5
and names the URL, page number and final status; code 3 is a rate limit and
code 4 the artifact request cap.

Artifact uploads keep `if: always()`: a timed-out or cancelled job can be the
one whose diagnostics are needed, and retention is now short. Per-cell
artifacts are not consolidated unless the measurement shows they matter;
later jobs download them by name.

For the cost report, job numbers are scaled from a sample, and the report
prints its size. Pipelines-as-Code checks are not Actions runs and are not in
it. Issue #3116 stays open until the two-week after measurement is recorded.

`-f report=job-durations` prints one row per workflow job (matrix legs apart):
median, p95 and max run minutes of the jobs that succeeded or failed, 1.5x p95
rounded up to 5 minutes (at least 10), and how many were cancelled or timed
out. Use it to set `timeout-minutes` (#3199). It reads a sample of runs, and a
row with fewer than 10 measured jobs is provisional.

The next candidate is skipping a scheduled run whose commit already has a full
green run. It is not built; decide it on those numbers.

### Actions cache policy (#3117)

The repository stays within the free 10 GB Actions cache; a paid increase is
not planned. A job should save only what a later run can restore:

- No cache keyed by commit SHA. The Flatpak builds keyed that way run with
  `cache: false`; `tests/test_workflow_gha_cache.py` rejects a new one.
- Save from `main` only (`save-if` for `Swatinem/rust-cache`, a conditional
  `cache-to` for buildx). A pull request still restores main's caches.
- Exception: `collab-letters-gui.yml` also saves from `collab/**`, on purpose.
  `feature-verification.yml` runs only on pull requests, so it never saves; it
  restores the `shared-key` that other GUI container jobs save on `main`. Its
  effect is still to be measured.

Baseline, from the issue: **9.8 GB in 296 caches** (Actions API, 2026-12-18).
For the after measurement, wait until the change has been on `main` for at
least a week, so that older entries have been evicted (GitHub drops an entry
not accessed for seven days), then run:

```bash
gh workflow run ci-metrics.yml -f report=cache -f since=YYYY-MM-DD -f until=YYYY-MM-DD
```

The report is a snapshot: the two dates are required by the workflow form but
ignored. It gives total size and count, both by ref kind and by key family, and
the entries not accessed since they were created. That last number is not a hit
rate.

`-f report=cache-hits` gives the hit rate: exact hits, restore-key hits and
misses per workflow and cache action, read from the logs of the jobs that ran
in a sample of runs (at most `--max-log-requests`, 300 by default; the report
states the sample). It covers `Swatinem/rust-cache`, `actions/cache` and
`actions/cache/restore`. **Buildx `type=gha` is not measured.** A sample with
no restore lines reports no data, not 0%.

To compare across the change (merged 2026-12-30), no earlier than 2027-01-08:

```bash
# Before: hit rate and wall time.
gh workflow run ci-metrics.yml -f report=cache-hits -f since=2026-12-19 -f until=2026-12-29
gh workflow run ci-metrics.yml -f report=job-durations -f since=2026-12-19 -f until=2026-12-29
# After.
gh workflow run ci-metrics.yml -f report=cache-hits -f since=2026-12-31 -f until=2027-01-07
gh workflow run ci-metrics.yml -f report=job-durations -f since=2026-12-31 -f until=2027-01-07
# GB and count after (a snapshot; the dates are ignored).
gh workflow run ci-metrics.yml -f report=cache -f since=2026-12-31 -f until=2027-01-07
```

Run one at a time: they share the hourly API request budget. **Hit rate and
wall time are still to be measured**, and #3117 stays open for them.

---

## 2. Published Artifacts & Capability Matrix

1. **JUnit Test Results (`junit-results`)**:
   - Published as an artifact by `ci.yml` via `cargo nextest` (profile `ci`).
   - Retained for **14 days** so test-level failure details survive job log retention.
2. **Capability Matrix / Conformance Scorecard (`conformance-scorecard`)**:
   - Generated by `conformance/scorecard.py` during nightly runs.
   - Retained for **30 days** as a published artifact tracking feature capability and format interop status across releases.
3. **Visual Golden Artifacts (`visual-artifacts`)**:
   - Retained on GUI visual regression failures containing baseline PNG, actual rendered PNG, and red-highlight pixel diff heatmap.

---

## 3. Release Blocking Criteria

The following regressions constitute hard release blockers:
- **Data Safety Violations**: Any loss of uninterpreted OOXML/ODF ZIP package parts promised as pass-through.
- **Tier 1 Journey Failures**: Any regression in fundamental create, edit, open, or save workflows across Letters, Tables, or Decks.
- **Loss Budget Exceedance**: Any unexpected loss-budget warning or format mismatch during interop validation.
