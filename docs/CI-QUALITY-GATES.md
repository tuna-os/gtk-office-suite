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
| Pull request | The subset the change can reach: `scripts/ci_scope.py` (workspace tests, journeys, Flatpaks), `tests/gui/select_journeys.sh` (which apps' journeys) and `tools/render-lab/real_scope.py` (which apps render). A draft skips the Flatpak builds and journeys (and `mandelbrot.yml`'s jobs, its Flatpak lane among them) without the `full-ci` label, and the render labs without `render-ci`. | Yes |
| Push to `main` | `ci.yml`, `gui-tests.yml` and `appearance.yml`, for every app; `render-parity.yml`, for the apps changed since its last successful push run; and the path-filtered lanes (`mandelbrot.yml`, `lifafa.yml`, `collab-*.yml`) when their paths change. | Yes for the first four; the path-filtered lanes finish |
| Nightly schedule | The same journeys, appearance and render-parity lanes for every app, plus lanes a push to `main` does not start: `render-real.yml`, `nightly.yml` (LibreOffice oracle, fuzzing, coverage), `visual-matrix.yml` and `release-gate.yml`. Some of them skip a commit they already passed on a schedule (see below). | Not by a push |

Cancelling a superseded push to `main` loses no coverage. A `gui-tests.yml`
push runs every app rather than only the apps in its own diff, so the newest
push covers what the cancelled one would have. A `render-parity.yml` push
renders only some apps, but diffs against the head of the last *successful*
push run, so what a cancelled or failed run changed is still in scope. Diffing
against the previous push (`github.event.before`) would lose that. The event name is part of the concurrency group,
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

A scheduled run skips its work when an earlier scheduled run of the same
workflow already passed on the same commit (#3546; #3558 for `release-gate`).
This covers `file-corpus`, `appearance`, `visual-matrix`, `release-gate`, the
`smoke` job of `gui-tests` (never on the Monday run) and the `oracle` and
`coverage` jobs of `nightly`. `render-parity.yml` and `render-real.yml` are
deliberately left ungated (#3198). Both changes merged on 2026-12-30, and
their saving has not been measured on its own.

#### Cancelling superseded runs on `main` (#3196 / #3135)

#3380 (merged 2026-12-24) made a newer push to `main` cancel the running
`gui-tests` and `appearance` runs. `render-parity` already did (#2818,
2026-12-09), so neither window is a "without" measurement for it.

Both windows are 7 complete UTC days, both ends included: before is
2026-12-17 to 2026-12-23 (`ci-metrics.yml` run 53066120075), after is
2026-12-25 to 2026-12-31 (run 53069037831). Each value is before → after.
Job-min/day and jobs/run are scaled from the sampled runs shown, so the small
samples make them rough. Peak jobs is n/a in every row below, in both windows,
because jobs were sampled; peak runs is the concurrency figure. "All" rows
include the schedule and manual events.

**† The `appearance` before figures are not a baseline, so do not read its
before → after values as changes, the failure rate included.** The workflow was
only added on 2026-12-19 at 14:42 UTC (#3172), so it is missing from more than
two of the seven before days, although job-min/day still divides by seven. It
then failed to start, and its job had no git, until #3242 on 2026-12-22 at
15:18 UTC. The report counts only `failure` and `timed_out` as failures, so a
run that failed at startup counts as completed and not failed. The low before
jobs/run, median wall time and push failure rate fit that.

| Workflow, event | Runs | Runs sampled for jobs | Job-min/day | Jobs/run | Peak runs |
| --- | --- | --- | --- | --- | --- |
| `gui-tests`, push | 197 → 154 | 12/197 → 12/154 | 593.9 → 484.3 | 0.7 → 1.0 | 3 → 2 |
| `gui-tests`, pull_request | 657 → 438 | 38/657 → 32/438 | 1326.0 → 409.7 | 0.9 → 0.9 | 31 → 6 |
| `gui-tests`, all | 862 → 600 | 52/862 → 46/600 | 1953.7 → 935.2 | 0.9 → 1.0 | 33 → 6 |
| `render-parity`, push | 197 → 154 | 12/197 → 12/154 | 874.0 → 1392.5 | 5.9 → 10.3 | 3 → 2 |
| `render-parity`, pull_request | 658 → 442 | 38/658 → 32/442 | 2454.3 → 2229.7 | 6.1 → 8.0 | 39 → 8 |
| `render-parity`, all | 881 → 605 | 53/881 → 46/605 | 3650.2 → 3864.0 | 6.3 → 8.8 | 40 → 8 |
| `appearance`†, push | 93 → 154 | 6/93 → 12/154 | 197.3 → 423.6 | 0.3 → 1.0 | 3 → 2 |
| `appearance`†, pull_request | 398 → 438 | 23/398 → 32/438 | 445.1 → 983.5 | 0.5 → 0.9 | 24 → 7 |
| `appearance`†, all | 495 → 599 | 30/495 → 46/599 | 642.4 → 1431.4 | 0.5 → 1.0 | 26 → 8 |
| all workflows, push | 1242 → 1123 | 85/1242 → 94/1123 | 2715.8 → 3918.4 | 2.7 → 3.9 | 22 → 19 |
| all workflows, pull_request | 5791 → 4250 | 340/5791 → 322/4250 | 10337.7 → 9224.8 | 2.4 → 3.3 | 208 → 46 |
| all workflows, all | 7840 → 6059 | 500/7840 → 500/6059 | 15234.3 → 15345.7 | 2.4 → 3.2 | 219 → 57 |

| Workflow, event | Failure rate | Cancelled | Wall median / p90 (min) |
| --- | --- | --- | --- |
| `gui-tests`, push | 0.0% (0/113) → 0.0% (0/83) | 84 → 71 | 33.9 / 67.2 → 31.6 / 36.8 |
| `gui-tests`, pull_request | 0.6% (3/541) → 2.7% (11/401) | 116 → 37 | 21.4 / 56.6 → 4.5 / 32.4 |
| `gui-tests`, all | 0.5% (3/661) → 2.2% (11/492) | 201 → 108 | 27.2 / 59.4 → 12.8 / 34.2 |
| `render-parity`, push | 66.7% (24/36) → 1.2% (1/81) | 161 → 73 | 35.3 / 52.9 → 21.2 / 38.9 |
| `render-parity`, pull_request | 34.7% (170/490) → 7.4% (29/390) | 168 → 52 | 28.8 / 131.2 → 3.6 / 36.6 |
| `render-parity`, all | 38.7% (212/548) → 6.5% (31/480) | 333 → 125 | 33.4 / 136.3 → 14.6 / 38.7 |
| `appearance`†, push | 0.0% (0/61) → 0.0% (0/87) | 32 → 67 | 0.0 / 61.7 → 26.0 / 31.4 |
| `appearance`†, pull_request | 14.1% (51/362) → 2.7% (10/365) | 36 → 73 | 0.6 / 48.9 → 23.1 / 31.7 |
| `appearance`†, all | 11.9% (51/427) → 2.2% (10/459) | 68 → 140 | 0.3 / 49.8 → 23.8 / 31.7 |
| all workflows, push | 16.4% (123/751) → 1.4% (12/834) | 491 → 289 | 10.3 / 50.4 → 12.8 / 35.3 |
| all workflows, pull_request | 22.7% (911/4007) → 5.7% (177/3129) | 729 → 335 | 14.2 / 61.9 → 4.7 / 31.0 |
| all workflows, all | 21.8% (1081/4963) → 4.9% (206/4181) | 1227 → 625 | 14.1 / 62.3 → 7.7 / 33.0 |

The wall critical path per pull-request head SHA covers all workflows together
(the reports have none for `push`), as median / p90 minutes:

| SHAs | Before | After |
| --- | --- | --- |
| every run completed | 36.2 / 136.3 (659 SHAs) | 30.3 / 55.3 (442 SHAs) |
| of these, no run cancelled | 40.6 / 144.1 (435 SHAs) | 35.2 / 58.8 (326 SHAs) |

**These differences are not all due to cancellation.** The number of runs
differs between the windows, and other CI changes landed in or between them,
among them:

- `appearance`: added (#3172) and made to start (#3242), both inside the before
  window.
- `render-parity`: report scoring (#3301) and lab cache saving (#3314) changed
  inside the before window; the labs were split into two shards per app
  (#3448) and the combine job began reusing their scores (#3547) inside the
  after window.
- Drafts began skipping journeys (#3302, inside the before window).
- #3380 itself made a push run every app's journeys.
- Cache keys and saving (#3538, #3539), and skipping scheduled runs of an
  already-passed commit (#3546, #3558), all inside the after window.

The before window also had high failure rates, for example 24 of 36 counted
`render-parity` pushes, so its run lengths are not a steady baseline. The "all
workflows" rows and the critical path include `appearance`. Its pushes alone
are about 226 of the 1203 extra push job-min/day (by subtraction), and its
near-zero before runs pull down the 10.3 min median of all pushes.

What got worse, leaving `appearance` out except where it is part of a total:

- Job-min/day: all pushes 2715.8 → 3918.4, although push runs fell
  1242 → 1123. `render-parity` pushes 874.0 → 1392.5, and `render-parity` on
  all events 3650.2 → 3864.0. The all-workflow total was about level,
  15234.3 → 15345.7.
- Jobs/run: `gui-tests` pushes 0.7 → 1.0 and all events 0.9 → 1.0.
  `render-parity` pushes 5.9 → 10.3, pull requests 6.1 → 8.0 and all events
  6.3 → 8.8. All workflows: pushes 2.7 → 3.9, pull requests 2.4 → 3.3 and all
  events 2.4 → 3.2.
- `gui-tests` failure rate: pull requests 0.6% → 2.7%, all events
  0.5% → 2.2%.
- Median wall time of all pushes: 10.3 → 12.8 min (p90 fell).

The `appearance` figures also rose in job-min/day, jobs/run, cancelled runs and
median wall time (pull requests 0.6 → 23.1 min). For the reason above, these do
not show a regression.

The reports do not say why, and they cannot isolate the effect of cancellation.
The repository history explains part of it: `appearance` was absent or not
starting for much of the before window (#3172, #3242), and two shards per app
raise `render-parity` jobs/run (#3448). The reports also count no job that never
held a runner. How much of any difference each of these accounts for was not
measured. `gui-tests` pushes did use less, 593.9 → 484.3 job-min/day, but all
pushes together used more.

The change removed no job from either event. It left the selection for pull
requests as it was, and made a push to `main` run every app's journeys, so the
newest `main` run covers what a cancelled one would have. Neither
`gui-tests.yml` nor `render-parity.yml` publishes packages, releases,
deployments or container images (the render-lab image is only loaded into the
runner's Docker). On `main`, the `report-post` and `export-report-post` jobs of
`render-parity` do update GitHub issues; the newer push that cancels a run runs
them again.

#3196 proposed dropping the event name from the `render-parity` concurrency
group. That was not applied. A pull request and `main` have different refs, so
the event name does not keep those apart; it keeps a push from cancelling the
nightly schedule or a manual run on `main`, including jobs that a push does not
run. `gui-tests` keeps it for the same reason.

#### CI tiering measurement (#3135, recorded 2027-01-01)

**Decision:** no lane is quarantined, and no coverage or required gate is
dropped under #3135.

Before is 2026-12-17 to 2026-12-23
([run 53101127820](https://github.com/tuna-os/gtk-office-suite/actions/runs/53101127820)), after is 2026-12-25 to 2026-12-31
([run 53097814570](https://github.com/tuna-os/gtk-office-suite/actions/runs/53097814570)); the artifacts expire after 30 days.
These are the windows of the section above, which has the per-event rows for
`gui-tests`, `render-parity` and `appearance`. Each value is before → after.
Peak jobs is n/a (sampled) everywhere, so peak runs is only a proxy for job
slots. † The `appearance` before figures are not a baseline (see above).

| Workflow, event | Runs | Job-min/day | Jobs/run | Failure rate | Cancelled | Wall median / p90 (min) | Peak runs |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `ci`, all | 866 → 616 | 2631.2 → 1827.1 | 6.0 → 6.3 | 46.6% (276/592) → 4.8% (25/521) | 274 → 95 | 24.3 / 81.1 → 13.1 / 27.4 | 35 → 7 |
| `gui-tests`, all | 862 → 600 | 1953.7 → 935.2 | 0.9 → 1.0 | 0.5% (3/661) → 2.2% (11/492) | 201 → 108 | 27.2 / 59.4 → 12.8 / 34.2 | 33 → 6 |
| `appearance`†, all | 495 → 599 | 642.4 → 1431.4 | 0.5 → 1.0 | 11.9% (51/427) → 2.2% (10/459) | 68 → 140 | 0.3 / 49.8 → 23.8 / 31.7 | 26 → 8 |
| `render-parity`, all | 881 → 605 | 3650.2 → 3864.0 | 6.3 → 8.8 | 38.7% (212/548) → 6.5% (31/480) | 333 → 125 | 33.4 / 136.3 → 14.6 / 38.7 | 40 → 8 |
| `render-real`, all | 677 → 449 | 2571.1 → 1534.4 | 2.7 → 6.9 | 37.8% (208/550) → 9.9% (41/414) | 127 → 35 | 27.0 / 60.9 → 6.9 / 26.7 | 31 → 7 |
| all workflows, pull_request | 5791 → 4250 | 10337.7 → 9224.8 | 2.4 → 3.3 | 22.7% (911/4007) → 5.7% (177/3129) | 729 → 335 | 14.2 / 61.9 → 4.7 / 31.0 | 208 → 46 |
| all workflows, push | 1242 → 1123 | 2715.8 → 3918.4 | 2.7 → 3.9 | 16.4% (123/751) → 1.4% (12/834) | 491 → 289 | 10.3 / 50.4 → 12.8 / 35.3 | 22 → 19 |
| all workflows, all | 7840 → 6059 | 15234.3 → 15345.7 | 2.4 → 3.2 | 21.8% (1081/4963) → 4.9% (206/4181) | 1227 → 625 | 14.1 / 62.3 → 7.7 / 33.0 | 219 → 57 |

| Pull-request critical path, median / p90 (min) | Before | After |
| --- | --- | --- |
| every run completed | 36.2 / 136.3 (659 SHAs) | 30.3 / 55.3 (442 SHAs) |
| of these, no run cancelled | 40.6 / 144.1 (435 SHAs) | 35.2 / 58.8 (326 SHAs) |

Job-min/day and jobs/run are scaled from samples of 500 of 7840 and 500 of
6059 runs, and the weeks differ in run volume. The after window also has other
CI changes, among them the shared cache (#3538), the schedule gate (#3546,
#3558) and lower job timeouts (#3552), so no change here can be attributed to
#3380 alone.

- **Improved:** the failure rate of all workflows (21.8% → 4.9%), and of `ci`,
  `render-parity` and `render-real`; cancelled runs and peak runs of all
  workflows; the pull-request critical path; `ci`, `gui-tests` and
  `render-real` job-min/day.
- **Not improved:** total job-min/day (15234.3 → 15345.7), and that of
  scheduled runs (632.3 → 642.3).
- **Worse:** job-min/day of all pushes and of `render-parity`; jobs/run overall
  and for each workflow in the table but `appearance`†; the `gui-tests` failure rate
  (0.5% → 2.2%); the median wall time of all pushes. Outside the table,
  `mandelbrot` job-min/day rose 882.7 → 2410.1, and scheduled `nightly` runs
  went from 0 of 7 failed to 5 of 7.

The lower failure rates count completed runs only. They do not show that each
lane is green: scheduled `nightly` above is not.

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
