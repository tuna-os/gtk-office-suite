# ADR 0020: What the Flatpak lanes pay before they build

Date: 2026-12-25 · Status: **proposed** · Relates to: [#3136](https://github.com/tuna-os/gtk-office-suite/issues/3136)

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

## Proposed decision

Measure the first option before changing any lane. `flatpak-spike.yml`, run by
hand, installs the dependencies once, builds the three apps at once in the
same image, and reports the time of each phase. It gates and publishes
nothing. Its wall time does not include the image pull: read that from the
run's "Initialize containers" step.

Adopt the combined job only if both hold, against a `main` run of a comparable
revision:

1. the spike's wall time is no worse than the slowest of the three current
   lanes, and
2. job-minutes drop.

Otherwise keep the matrix. The spike builds with the `flatpak-builder` command
line and without the lanes' Letters page check, so allow for that check when
comparing.

## Measuring an adoption

Run `ci-metrics.yml` over the 7 full days before the change and the 7 full days
after it, as [CI-QUALITY-GATES.md](../CI-QUALITY-GATES.md) describes.

The saving on pull requests is smaller than on `main`: `scripts/ci_scope.py`
often builds only one app for a pull request, and a lane that builds nothing
skips its copy and SDK install.
