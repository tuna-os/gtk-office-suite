# ADR 0020: What the Flatpak lanes pay before they build

Date: 2026-12-25 · Status: **accepted: keep the matrix** (2026-12-25) · Relates to: [#3136](https://github.com/tuna-os/gtk-office-suite/issues/3136)

## Context

`ci.yml`'s `flatpak` job is a matrix of three lanes, `flatpak (letters)`,
`flatpak (tables)` and `flatpak (decks)`, all required checks. Each lane pulls
the same GNOME 50 image, copies its Flatpak installation into the container's
writable layer and installs the SDK before it builds. #3136 reports, per run:

| Setup | Cost per run |
|---|---|
| Initialize containers | 4.13 job-minutes |
| SDK install | 1.06 |
| `cp -a` of the Flatpak installation | 0.34 |

## Options

- **One job, three apps built in parallel.** Saves two image pulls and two
  job slots. The three builds compete for one runner, a failure no longer
  reports per app, and the required check names
  `flatpak (letters|tables|decks)` would change.
- **A self-hosted runner with the image pre-pulled.** Needs infrastructure,
  and runs privileged pull-request code on it.
- **A prebuilt image with the SDK baked in.** Files baked into image layers
  are still lower overlayfs layers, so by itself it does not remove the need
  for the writable copy that `ci.yml` describes. It may not shrink the pull
  either.

## Decision

Keep the three-lane `flatpak` matrix and do not adopt the combined job. No
lane, required check, gate or coverage changes, so there is no before/after
measurement to run.

The first option was measured before changing any lane. `flatpak-spike.yml`,
run by hand, installs the dependencies once, builds the three apps at once in
the same image, and reports the time of each phase. It gates and publishes
nothing, and stays so that the measurement can be repeated.

The combined job was to be adopted only if both held, against a `main` run of
a comparable revision:

1. the spike's wall time is no worse than the slowest of the three lanes, and
2. job-minutes drop.

## Result

Both runs are on commit `a8e936fb`.

| Spike run 51850569458 | Time |
|---|---|
| Initialize containers | 48 s |
| Writable copy | 13 s |
| Dependency install | 42 s |
| Building the three apps at once | 1168 s |
| **Whole job** | **1284 s (21.4 min)** |

| `main` CI run 51848221603 | Time |
|---|---|
| `flatpak (decks)` | 388 s |
| `flatpak (letters)` | 782 s |
| `flatpak (tables)` | 676 s |
| **Total** | **1846 s (30.8 job-minutes)** |

- Condition 2 holds: job-minutes would drop by about 9.4 per full run.
- Condition 1 fails: the combined job took about 8.4 minutes (64%) longer than
  the slowest lane (782 s), even without the lanes' Letters page check, which
  the spike leaves out.

The critical path gets worse, so the matrix stays. This is one spike run.
However, the slowest lane in three other recent `main` runs (51844438633,
51835673518, 51830439934) was 736 to 805 s, so the gap is well outside that
spread.

## Other options

Neither is pursued now. In run 51848221603, image pull, writable copy and
dependency install together took about 1.7 to 2.8 minutes per lane. A prebuilt
image does not by itself remove the pull or the copy, and a self-hosted runner
would run privileged pull-request code on new infrastructure.

## Measuring a later proposal

A later proposal should compare wall time and job-minutes as above, with
`flatpak-spike.yml` where it applies. The spike builds with the
`flatpak-builder` command line and without the Letters page check, so allow for
that check. Its wall time does not include the image pull: read that from the
run's "Initialize containers" step.

To measure an adopted change, run `ci-metrics.yml` over the 7 full days before
it and the 7 full days after it, as
[CI-QUALITY-GATES.md](../CI-QUALITY-GATES.md) describes. The saving on pull
requests is smaller than on `main`: `scripts/ci_scope.py` often builds only one
app for a pull request, and a lane that builds nothing skips its copy and SDK
install.
