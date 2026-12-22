# One GNOME office suite

The goal is a fully featured, fully integrated GNOME office suite: documents,
spreadsheets and presentations (Letters, Tables, Decks), mail (Lifafa) and
chat and calls (Mandelbrot), that look, behave and talk to one another as one
product. This page is the map; [LIFAFA-INTEGRATION.md](LIFAFA-INTEGRATION.md)
has the mail details.

The feature list and the order to build it in is
[INTEGRATION-PLAN.md](INTEGRATION-PLAN.md).

## What each part is

| Part | Source | Licence | Toolkit | State |
|---|---|---|---|---|
| Letters, Tables, Decks | this workspace | GPL-3.0-or-later | gtk4 0.11, libadwaita 0.9 | shipped |
| Lifafa (mail) | `lifafa/`, imported from tuna-os/lifafa | AGPL-3.0-or-later | gtk4 0.11 and libadwaita 0.9; a component runtime vendored from relm4 under `lifafa/src/relm`, no `relm4` crate (#2101-#2110) | built and tested in CI (`lifafa.yml`); upstream Hylki synced weekly |
| Mandelbrot (chat, calls) | `mandelbrot/`, imported from tuna-os/mandelbrot | GPL-3.0-or-later | gtk4 0.11, libadwaita 0.9 | built in CI (`mandelbrot.yml`); Fractal releases pulled in by `sync-upstream.sh` |

Both are still published from their standalone repositories until the cutover.
[CUTOVER-LIFAFA-MANDELBROT.md](CUTOVER-LIFAFA-MANDELBROT.md) is the one place
that tracks the move (publishing, issues, upstream tracking, archiving); this
page and the others point there rather than restating it.

Lifafa and Mandelbrot are each their own Cargo workspace with their own
lockfile (`exclude` in the root `Cargo.toml`): their dependency trees
(matrix-sdk, LiveKit, tokio, WebKitGTK) stay out of the office apps' lockfile
and out of the Ubuntu-based `test` job. Each has a path-filtered CI workflow
that builds it in the Flatpak SDK it needs.

## The integration, in layers

1. **One look.** Header bars, primary menus, About, preferences, toasts and
   dialogs come from `suite-common` in the office apps. Mandelbrot is already
   on the same libadwaita, and so is Lifafa on its vendored runtime. Adopting
   `suite-common`'s chrome in both is the next step (C1, #2025).
2. **One identity.** Matrix is the common thread. `suite-collab` and the
   `collab/` sidecar are designed around Matrix for live collaboration
   (RFC-0005; the Matrix binding itself is wired in a later step);
   Mandelbrot is a Matrix client, so one account can serve both. A person signs in
   once and the apps share it (secret storage via the Secret portal), instead
   of each asking for credentials.
3. **Hand-offs between apps.** Send by Email (shipped: Letters, Tables and
   Decks open a Lifafa compose with the document attached), Share to Chat
   (Letters, Tables, Decks and Lifafa hand a document to Mandelbrot, which
   asks for the room), opening a received file from Mandelbrot in the app for
   it, and joining a Matrix meeting from Lifafa's calendar. Next: start a
   call from a document's collaborator list, attach from the file chooser's
   recent documents in Lifafa's composer.
4. **One release.** One Flatpak remote, one release cadence, one set of
   evidence (the capability ledger and the GUI journeys) covering all five
   apps.

## What it takes, honestly

- Lifafa's UI (about 96,000 lines) runs on a component runtime vendored from
  relm4 rather than plain gtk4/libadwaita. Moving the logic that needs no
  widget into a GTK-free `lifafa-core`, and its chrome onto `suite-common`, is
  the largest piece of work left (#2025).
- Both imported apps are large. They keep their own tests; they join the
  suite's evidence only as their journeys are written.
- Lifafa is AGPL (from Hylki, whose authors hold the copyright, so it is not
  ours to relicense) and the office apps are GPL. The two licences may be
  combined (AGPLv3 section 13), so nothing here depends on a relicence.
  Integration is nonetheless by process boundary (portals, D-Bus,
  `GApplication` actions), for independent updates and a smaller attack
  surface. The notices are tracked in #1975.
- "Fully featured" is measured the way the office apps are: against a
  reference (LibreOffice for documents, Thunderbird and Evolution for mail,
  Element and Fractal for chat) and tracked in the capability ledger.
