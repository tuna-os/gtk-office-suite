# ADR 0019: Merge queue for the heavy render lanes

Status: accepted, partly implemented (#2931)

## Context

#2903 path-gated the render lanes per pull request. #2931 asked for a week of
measurement (2026-12-12 to 2026-12-19, `scripts/ci_queue_metrics.py`), then a
decision on a merge queue. [The measurement the decision was made on](https://github.com/tuna-os/gtk-office-suite/issues/2931#issuecomment-7875618373)
**covers about the last 26 hours of that week, not the week**: the script then
read only the newest 1,000 workflow runs, which is all GitHub returns for one
query. When it was posted (2026-12-19 22:11 UTC) the 1,000th run back was from
2026-12-18 20:19 UTC, and the week had about 6,000 runs. In that sample:

- `test` queue wait: median 24.9 min (p90 74.3, n=116).
- `Mandelbrot gate` queue wait: median 45.5 min (p90 74.1, n=43).
- Render runner-minutes: 4560.8 on `pull_request` (parity 1923.1, real 2637.7)
  against 461.6 on `merge_group`/`push`.
- Jobs queued from this repo: 4164 (skipped jobs included). The share of the
  org queue was not collected: the `--org` run hit HTTP 502 twice.

The adoption rule (median wait over ~10 min, or the render lanes a large
share of the org queue) is an OR, and the sample meets it on wait time: 24.9
and 45.5 min medians against a ~10 min threshold. Whether the whole week does
is not measured yet; step 1 below does that. The org-queue share is unknown;
the 4560.8-vs-461.6 figure is render runner-minutes concentrated on
`pull_request`, not org share.

## Decision

Adopt a merge queue. Heavy render lanes run on `merge_group` only; a pull
request runs the fast checks.

## What the change does

- Every workflow with a required check in `conformance/required-checks.json`
  triggers on `merge_group` (`checks_requested`): `ci.yml`, `gui-tests.yml`,
  `render-parity.yml` and `render-real.yml`.
  `tests/test_merge_group_triggers.py` derives that list, so a check that
  becomes required later cannot be forgotten. Their concurrency groups already
  key on the ref (the queue's own branch) and never cancel a `merge_group` run.
- On `merge_group`, the scope steps diff `merge_group.base_sha` against HEAD
  instead of running everything.
- A `merge_group` run restores caches but saves none, except the render-lab
  image layers its own report jobs read: no later run can restore a cache
  saved on the queue's temporary branch.
- When the repository variable `RENDER_MERGE_GROUP_ONLY` is `true`, a pull
  request takes the empty-scope path (as a draft does), so the required
  `scope`, `report`, `export-report` and `lab` checks still report, and say
  that the queue renders the change. The `render-ci` label still renders it on
  the pull request. A change that alters a rendering needs that: the ratchet
  fails in the queue unless the new baseline is committed. With the variable
  unset nothing changes. Unsetting it reverts.

## Steps still to do, in order

1. Dispatch `ci-queue-metrics.yml` on main, which measures the whole week, and
   replace the figures above. If the week does not meet the rule, take the
   decision back to the maintainer before going on.
2. Add the `merge_group` trigger and the `merge_group` base/head diff to
   `mandelbrot.yml` in its own pull request, once main's Mandelbrot build and
   Matrix SDK advisories are fixed (#3226).
3. Make the Pipelines-as-Code required checks (`.tekton/test.yaml`,
   `.tekton/mandelbrot.yaml`, which trigger on `pull_request` only) report
   on merge-queue refs.
4. Enable the merge queue in main's ruleset, with the required checks.
5. Only then set the repository variable `RENDER_MERGE_GROUP_ONLY=true`.

The queue must not be enabled before steps 2 and 3 are done. Without step 2
the queue would merge Mandelbrot changes without running `mandelbrot.yml`.
Without step 3 the required checks would never report, and every queued pull
request would wait forever.

Setting the variable first would leave PRs without any render run before the
queue exists to run it.
