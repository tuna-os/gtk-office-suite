# ADR 0019: Merge queue for the heavy render lanes

Status: accepted, partly implemented (#2931)

## Context

#2903 path-gated the render lanes per pull request. #2931 asked for a week of
measurement (2026-12-12 to 2026-12-19, `scripts/ci_queue_metrics.py`), then a
decision on a merge queue. [The maintainer's measurement](https://github.com/tuna-os/gtk-office-suite/issues/2931#issuecomment-7875618373):

- `test` queue wait: median 24.9 min (p90 74.3, n=116).
- `Mandelbrot gate` queue wait: median 45.5 min (p90 74.1, n=43).
- Render runner-minutes: 4560.8 on `pull_request` (parity 1923.1, real 2637.7)
  against 461.6 on `merge_group`/`push`.
- Jobs queued from this repo: 4164. The share of the org queue was not
  collected: the `--org` run hit HTTP 502 twice.

The adoption rule (median wait over ~10 min, or the render lanes a large
share of the org queue) is an OR, and is met on wait time: 24.9 and 45.5 min
medians against a ~10 min threshold. The org-queue share itself is unknown
(the `--org` run hit HTTP 502 twice); the 4560.8-vs-461.6 figure is render
runner-minutes concentrated on `pull_request`, not org share.

## Decision

Adopt a merge queue. Heavy render lanes run on `merge_group` only; a pull
request runs the fast checks.

## What the change does

- `ci.yml`, `mandelbrot.yml`, `render-parity.yml` and `render-real.yml`
  trigger on `merge_group` (`checks_requested`). Their concurrency groups
  already key on the ref (the queue's own branch) and never cancel a
  `merge_group` run.
- On `merge_group`, the render scope steps diff `merge_group.base_sha`
  against HEAD instead of rendering everything; Mandelbrot's change detector
  does the same.
- When the repository variable `RENDER_MERGE_GROUP_ONLY` is `true`, a pull
  request takes the empty-scope path (as a draft does), so the required
  `scope`, `report`, `export-report` and `lab` checks still report. With
  the variable unset nothing changes. Unsetting it reverts.

## Admin steps still to do, in order

1. Make the Pipelines-as-Code required checks (`.tekton/test.yaml`,
   `.tekton/mandelbrot.yaml`, which trigger on `pull_request` only) report
   on merge-queue refs.
2. Enable the merge queue in main's ruleset, with the required checks.
3. Only then set the repository variable `RENDER_MERGE_GROUP_ONLY=true`.

Setting the variable first would leave PRs without any render run before the
queue exists to run it.
