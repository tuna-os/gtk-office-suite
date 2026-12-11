# ADR 0018: Which GNOME runtime each app builds on

Date: 2026-12-11 · Status: **accepted** (decided on the owner's standing instruction to decide open questions; the trigger in decision 2 is the part to review) · Relates to: [#2850](https://github.com/tuna-os/gtk-office-suite/issues/2850), [#2841](https://github.com/tuna-os/gtk-office-suite/issues/2841), [#1209](https://github.com/tuna-os/gtk-office-suite/issues/1209)

## Context

The suite's five Flatpaks do not share a runtime:

| App | Runtime | Where it is set |
|---|---|---|
| Letters, Tables, Decks | `org.gnome.Platform` 50 | `flatpak/org.tunaos.<app>.json`, and the Flathub inputs in `flathub/` |
| Lifafa | `org.gnome.Platform` 50 | `lifafa/co.hyprlab.Hylki.yml`, upstream Hylki's manifest |
| Mandelbrot | `org.gnome.Platform` 51 (releases and CI); `master` for the Devel profile | `mandelbrot.yml`'s GNOME 51 build image, `mandelbrot/build-aux/` |

tuna-desktop targets GNOME 51. Nothing recorded whether the split was
chosen, and it decides which libadwaita and GTK the qualification journeys
actually run. Portals and the compositor come from the host, so they are
GNOME 51 for every app on tuna-desktop either way.

Why each side is where it is:

- **Mandelbrot needs 51.** It is built with libadwaita's `v1_8` and GTK's
  `gtk_v4_20` features (`mandelbrot/Cargo.toml`), APIs the 50 runtime does
  not have. Its Fractal base moved to them, and `mandelbrot/docs/UPSTREAM.md`
  records the move to the GNOME 51 runtime (#236) as what superseded
  upstream's own dependency bumps. Going back to 50 would mean carrying
  patches against Fractal.
- **Lifafa follows upstream.** Its manifest is Hylki's, rewritten by
  `fork/rebrand.sh` and kept in step by the weekly upstream sync. Hylki
  uses 50, and libadwaita 1.7's features (`lifafa/Cargo.toml`). Changing
  the runtime in the fork would be a touchpoint in an upstream file.
- **The office apps need nothing from 51.** They are built against
  libadwaita 1.5 and GTK 4.14. What the runtime does change for them is
  rendering. Tier C of the render lab renders the installed Flatpak with
  **the runtime's own fonts** (RENDER-PARITY-ROADMAP.md), so a new runtime
  can move every Tier C verdict. That is the scorecard the README's
  "usable" status and the defaults checklist (MIME-DEFAULTS.md) are judged
  on, and the evidence for the v3.0 candidate.

## Decision

1. **The split is deliberate, not drift.** Mandelbrot stays on 51, and
   Lifafa stays on whatever upstream Hylki uses. Neither is held back to
   match the others.
2. **The office apps stay on 50 until one move covers them all.** That move
   is one PR that changes all three manifests together, regenerates the
   `flathub/` inputs, and re-runs Tier C with the results reviewed as a new
   baseline, not mixed into an unrelated change. It happens at the first of:
   - the v3.0 release candidate's Flathub regeneration (#2841), if 51 is
     then Flathub's current runtime;
   - GNOME 50 approaching end of life on Flathub;
   - an office app needing an API only 51 has.
3. **The three office apps always share one runtime.** They share
   `suite-common`, the render lab and one release gate, so a split among them
   would double what has to be measured.

## Consequences

- On tuna-desktop, Mandelbrot runs on the libadwaita that matches the host's
  GNOME 51; the other four run on 50's. Styling differences between them
  that come from the two runtimes' libadwaita versions are expected until decision 2's
  move. They are not bugs in either app.
- Qualification journeys on tuna-desktop exercise the host's GNOME 51
  portals for all five apps, whichever runtime the app is on.
- The runtime move for the office apps is a planned piece of work with a
  baseline review, so it cannot slip in as a one-line manifest change.
