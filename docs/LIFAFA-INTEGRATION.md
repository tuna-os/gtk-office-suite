# Lifafa integration

Lifafa is the suite's email client, a soft fork of Hylki. Its source lives
in this repository under `lifafa/` (imported in #1957), as its own Cargo
workspace beside the office apps'. Until the cutover, the app is still
published from [tuna-os/lifafa](https://github.com/tuna-os/lifafa); what is
left of that move is tracked in one place,
[CUTOVER-LIFAFA-MANDELBROT.md](CUTOVER-LIFAFA-MANDELBROT.md). This page records
how the suite and Lifafa meet.

## Send by Email (this repository)

Letters, Tables and Decks each have **Send by Email…** in the main menu
(`app.send-by-email`; Letters also lists it in the command palette). It
writes the document in the app's own format (`.docx`, `.xlsx`, `.pptx`) to a
temporary file and opens a new message with that file attached and the
document's name as the subject.

The apps never name Lifafa. They hand the draft to the desktop's default mail
client, so a person who chose another client gets that client:

1. **XDG Email portal** (`org.freedesktop.portal.Email.ComposeEmail`), which
   carries attachments as file descriptors. This is the path in Flatpak and
   needs no extra permission.
2. **`mailto:` URI**, where no portal answers. A `mailto:` URI cannot carry a
   file, so the body asks the sender to attach it.

The logic is in two places: `suite_common_core::mail` (the draft, its wording,
the RFC 6068 encoding; GTK-free and unit tested) and `suite_common::mail` (the
portal call and the fallback). Each app's `mail_ui.rs` only exports and calls
`compose`.

For a test, `SUITE_MAIL_SPOOL=<dir>` makes `compose` write `draft.txt` and
the attachment into `<dir>` instead of sending. The GUI journeys
(`LettersSendByEmailSmoke`, `TablesSendByEmailSmoke`, `DecksSendByEmailSmoke`)
use it.

The attachment is staged in a private directory: in `/tmp`, or inside Flatpak
in `$XDG_RUNTIME_DIR/app/<app id>`, because a portal cannot hand over a file
from the sandbox's own `/tmp`.

## Share to Chat and Matrix meetings

An attachment's menu has **Share to Chat…** when Mandelbrot is installed. It
uses the same `suite_common::chat` as Letters, Tables and Decks: the file goes
to Mandelbrot read-only through the Documents portal, and Mandelbrot asks for
the room and for a confirmation. For a test, `SUITE_CHAT_SPOOL=<dir>` copies
the file into `<dir>` instead.

An event whose URL, location or notes link to a Matrix room (`matrix:` or
matrix.to) has a **Join Meeting** button. It opens the room's call screen in
Mandelbrot (`start-call`), which joins nothing by itself. Without Mandelbrot
the link opens in the default application.

## What Lifafa already does, and what is left

Lifafa's desktop file already registers it for `x-scheme-handler/mailto`,
`mid:`, `.eml` and `.msg`, so on a suite install it is the default mail client
the Email portal reaches. What is still open is whether a compose request from
the portal carries its attachments through to the composer; that is checked in
the first GUI journey that drives a real Lifafa from an office app
(INTEGRATION-PLAN.md, A1 and A2).

## Source in this repository (`lifafa/`)

Lifafa's source was imported from `tuna-os/lifafa` at
`a7352f0c4e4fb7b90621c8459b78a4505884d2ee` (Hylki 1.47.1). It keeps its own
licence (AGPL-3.0-or-later, `lifafa/LICENSE`); the rest of the suite stays
GPL-3.0-or-later. The two native SDK submodules (`lifafa/native/*-unofficial-sdk`)
are declared in the root `.gitmodules` at the commits Lifafa pinned.

Where it stands:

- **Toolkit.** Lifafa is on the suite's toolkit versions: gtk4 0.11, libadwaita
  0.9, webkit6 0.6, poppler-rs 0.26 and cairo-rs 0.22. It no longer depends on
  the `relm4` crate: the component runtime it uses is vendored from relm4
  under `lifafa/src/relm`, with no macro views left (#2101-#2110). It stays its own Cargo workspace with its
  own lockfile: it needs libadwaita 1.7 or later and WebKitGTK 6, which the
  Ubuntu runner behind the root `test` job does not have, so joining the root
  workspace would break that job.
- **CI.** `.github/workflows/lifafa.yml` (added in #2062) builds it with
  `cargo check --all-targets --locked` and `cargo test --locked` in a Fedora 43
  container, and checks its lockfile against RustSec. It runs only for changes
  under `lifafa/`, so a Renovate bump of one of its dependencies is compiled and
  tested before it merges.
- **Upstream sync is weekly.** `.github/workflows/lifafa-upstream-sync.yml`
  runs `lifafa/fork/sync-upstream.sh` every Monday: it applies hyprlab/hylki's
  diff since `lifafa/fork/UPSTREAM_BASE` three-way and opens a pull request,
  which `lifafa.yml` builds and tests (the first one end to end was #2213).
  Changes to Lifafa are made here; sending one upstream is described in
  `lifafa/fork/MAINTAINING.md`.
- **Next:** move logic that needs no widget into a GTK-free `lifafa-core`
  crate (AGENTS.md's architecture rule) and adopt `suite-common`'s chrome
  (INTEGRATION-PLAN C1), both tracked in #2025.
