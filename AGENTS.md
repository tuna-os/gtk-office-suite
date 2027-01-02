# AGENTS.md — agent guide for gtk-office-suite

Three GTK4/libadwaita apps in Rust: **Letters** (word processor), **Tables**
(spreadsheet), **Decks** (presentations), plus shared crates. Flatpak is the
ship vehicle. Human-oriented docs: `docs/DEVELOPMENT.md`, `docs/TESTING.md`.

## Commands

```bash
cargo build --bin letters --bin tables --bin decks   # build apps
xvfb-run -a cargo test --workspace                   # unit tests
tests/gui/run_gui_tests.sh test_smoke.py             # GUI smoke tests (~10s, needs Xvfb deps)
cargo clippy --workspace --all-targets -- -D warnings # lint, as CI runs it
just verify 'test_smoke.py -k Letters'               # journeys + recorded video evidence
```

The `just` recipes act on the checkout named by `GTK_BUILD_WORKSPACE`, and
its default is a maintainer's path: set `GTK_BUILD_WORKSPACE="$PWD"` first.

`xvfb-run` on the unit tests because the workspace contains GTK widget
tests, and GTK cannot initialise without a display. With no display they
fail rather than skip: a skip that counts as a pass is how 36 of them
stopped running in CI unnoticed (#241). On a machine where you genuinely
cannot give them one, say so explicitly and they are skipped:

```bash
SUITE_GTK_TESTS=skip cargo test --workspace
```

Running an app outside Flatpak needs compiled GSettings schemas or it aborts:

```bash
mkdir -p /tmp/gtk-office-schemas
cp flatpak/*.gschema.xml /tmp/gtk-office-schemas/
glib-compile-schemas /tmp/gtk-office-schemas
GSETTINGS_SCHEMA_DIR=/tmp/gtk-office-schemas cargo run -p letters
```

## Architecture rule (the one that matters)

**No business logic in widget code.** If a function does not need a GTK type
to do its job, it belongs in the app's GTK-free core crate (`letters-core`,
`tables-core`, `decks-core`), or in `suite-common-core` when more than one
app needs it. Core crates are unit-testable without GTK (ADR 0001). `window.rs`
files wire signals and render; they must not own document models, parsing,
or algorithms. When you touch logic currently trapped in a `window.rs`,
prefer extracting it over growing it.

Crate map (arrows point at what a crate depends on):

- `suite-common-core`: pure Rust shared by every app (undo, formats, events,
  search, units).
- `suite-export` (PDF export), `suite-collab` (collaboration protocol) and
  `suite-context-mcp` (read-only MCP context adapter, RFC-0006): GTK-free.
- `letters-core`, `tables-core`, `decks-core` → `suite-common-core`: each
  app's model, logic and file I/O. Letters and Tables use `suite-export`;
  Letters, Tables and Decks use `suite-context-mcp`; Letters uses
  `suite-collab`. Sibling core crates never depend on one another (ADR 0012).
- `suite-common` → `suite-common-core`: GTK helpers (dialogs, toasts,
  SuiteApp/SuiteWindow).
- App binaries `letters`, `tables`, `decks` → their core crate and
  `suite-common`.
- `suite-convert` → the three core crates: headless conversion (ADR 0015).

What each crate holds: `docs/ARCHITECTURE.md` (Workspace Structure).

## Testing expectations

- New logic ⇒ unit test in the same (GTK-free) crate. TDD preferred.
- **Anything that changes what a document looks like ⇒ a render-lab fixture**
  (Letters in `tools/render-lab/fixtures_letters.py`, Tables in
  `tools/render-lab/fixtures.py`, Decks in
  `tools/render-lab/fixtures_decks.py`) whose screenshot is compared against
  LibreOffice's rendering of the same file. Passing round-trip tests
  do not prove a feature is drawn; several ✅ PARITY rows were invisible on
  screen. Run `tools/render-lab/run.sh --app <app>` and look at
  `render-lab-out/report.html` before claiming a visual feature works. See
  `docs/RENDER-PARITY-ROADMAP.md`.
- **Let CI do the heavy runs.** A local machine is often slower than CI. Push
  a draft PR early: `.tekton/test.yaml` (Pipelines-as-Code on the tuna-os
  cluster, check `gtk-office-suite-test`) runs clippy (`-D warnings`) and
  the tests on it. A draft renders nothing unless it carries the `render-ci` label
  (#2921; the label takes effect on the next push), so add the label, or
  mark the PR ready for review, and `render-parity.yml` renders each app
  your change can reach in its own parallel job. Then
  `gh run download <run> -n render-parity-report` gives you every image,
  `report.html` and `baseline.proposed.json` (the baseline that run would
  lock in). Look at the images, then commit that baseline. Locally, run
  only what you're iterating on.
- New user-visible behavior ⇒ extend `tests/gui/test_smoke.py` only if it can
  be asserted deterministically via AT-SPI (no VLM assertions in gating tests).
- CI: `ci.yml` (check/clippy/test/flatpak) and `gui-tests.yml` (smoke job
  gates; VLM audit is scheduled + non-gating). On pull requests the `test`
  lane and Mandelbrot's unprivileged jobs run on Pipelines-as-Code
  (`.tekton/`, checks `gtk-office-suite-test` and
  `gtk-office-suite-mandelbrot`); the Flatpak jobs stay on GitHub. Never add `|| true` to a test
  step — that is how three launch-blocking bugs shipped undetected in June
  2026 (see PR #86).
- Claiming a capability works means adding it to `conformance/capabilities.json`
  with the tests that prove it and the revision you watched them pass on;
  `conformance/validate_capabilities.py` checks those ids against the tests CI
  collected, so a renamed test breaks the build instead of silently proving
  nothing (#441). It also rejects two test classes sharing a name — that is how
  a crash reproduction went missing for months (#507).
- Journeys can record themselves (`GUI_TEST_VIDEO=all|failures`). The smoke
  gate keeps a video of every failure; labelling a PR `verify-video` runs the
  journeys in the test container and posts the clips on the PR. See
  `docs/CI-VIDEO-EVIDENCE.md`. Recording never decides a verdict: a clip is
  evidence about a result, an assertion is the result.
- **A green PR check does not mean ODF interop passed.** `ci.yml` does not set
  `REQUIRE_SOFFICE`, and the `ubuntu-24.04` runner has no LibreOffice, so both
  `lo_parity` suites *skip* rather than pass. Only `nightly.yml` sets
  `REQUIRE_SOFFICE=1` and runs them for real. When touching ODT/ODP read or
  write paths, run them yourself with LibreOffice Writer and Impress
  installed:

  ```bash
  REQUIRE_SOFFICE=1 cargo test -p decks-core -p letters-core
  # decks lo_parity 9/9 (ratchet baseline 9), soffice_oracle 28,
  # letters lo_parity 109/109
  ```

  Two traps if your LibreOffice is the Flathub one:

  - Its sandbox may not honour `--filesystem=host`, so it cannot read the
    temp files these tests write and every conversion fails with "source file
    could not be loaded". Point `TMPDIR` somewhere it can see:
    `TMPDIR=~/.var/app/org.libreoffice.LibreOffice/data/tmp REQUIRE_SOFFICE=1 cargo test ...`
  - Run these suites with `--test-threads=1`. Concurrent `soffice` instances
    contend over the shared user profile and silently produce no output, so a
    parallel run fails a scattering of tests with "No such file or directory"
    that all pass serially. That is the harness, not your change.

  Note the skip-guard checks `soffice --version`, which succeeds even when
  conversion cannot work — so a misconfigured LibreOffice makes these suites
  *hang and fail* rather than skip.

## Gotchas that have bitten before

- GTK4 custom widgets: allocate children in `size_allocate`, never in
  `snapshot()` — snapshot-time allocation breaks mapping, focus, and AT-SPI
  (PageContainer bug, PR #86).
- Don't `set_content`/parent a widget twice; `gtk_overlay_set_child` fails
  silently as a GTK-CRITICAL and orphans the subtree.
- `main()` must end in `suite.run()`; a stray early `return` compiles fine
  (clippy warns unreachable) and ships a binary that exits with code 0.
- The find `GtkSearchBar` captures window-level keystrokes; editors must
  `grab_focus` when mapped or typing goes to the search entry.
- AT-SPI test framework is dogtail 0.9.11 (apt), not pip dogtail 2.x — no
  `tree.Accessible`, no `retry=` kwarg on `findChildren`.
- dogtail's `do_action(0)` on a GTK 4 button returns before `clicked` runs:
  it is GTK's keyboard activation, which clicks 250 ms later, so keys a
  journey sends meanwhile reach the app first. Wait on the click's effect.
  And `Entry::set_text` replaces the buffer even when the text is unchanged
  (caret to 0, selection gone), so never refresh an entry the user is typing
  in (`tables/src/name_box.rs`, TBL-006).

## Working alongside Hive

This repository is worked by Hive, an automated agent fleet that claims
issues labelled `stage/010-actionable` + `approved-direction`. If you are
an agent that is not Hive, feed and unblock that pipeline rather than
running a parallel one. Canonical guidance:
<https://github.com/tuna-os/.github/blob/main/AGENTS.md#working-alongside-hive>

- Don't implement or open a PR covering a `stage/010-actionable` +
  `approved-direction` issue unless James explicitly directs you to;
  skip anything with a live `hive:claim`, `stage/020-claimed`, or
  `stage/030-pr-in-progress`.
- Shape Hive-ready issues (problem, evidence, scope, acceptance
  checklist) instead of writing parallel PRs, and never add
  `approved-direction` to your own filings — that is a human signal.
- An open PR covering an issue locks Hive out of it
  (`stage/040-covered-by-pr`), even if red or abandoned: land promptly
  or close it and release the issue. Resolve review threads promptly.
- Be CI-light: never re-run a full suite to check greenness (cancelled
  ≠ failed), don't push no-op branch updates, batch related changes.
- Label honestly (`epic` is never-claim; `stage/045-needs-decision`
  parks for a maintainer ruling) and don't strip Hive's `stage/*`,
  `agent/*`, or `hive/*` labels.
- Security-sensitive work (auth, crypto, canonicalisation,
  account-recovery, sec-check findings) stays human-gated: shape the
  issue, flag the risk, and stop.

## Brain

The `brain/` directory is an Obsidian vault: persistent memory across
sessions, from [brainmaxxing](https://github.com/poteto/brainmaxxing).

- **Read first.** Read brain files relevant to your task before acting
  (`brain/index.md` lists them).
- **Write** after mistakes, corrections, or notable codebase learnings.
- **Structure:** One topic per file. Directories with `[[wikilink]]`
  indexes, no inlined content.
- **Maintain:** Delete outdated notes and stale artifacts.

The rest of this file wins where a brain note or principle disagrees with
it, including what stays human-gated. `brain/` is public, like everything
here: no credentials or private details.

The skills (`brain`, `reflect`, `ruminate`, `meditate`, `plan`, `review`)
live in `.agents/skills/`. Claude Code only loads `.claude/skills/`, so each
has a symlink there; add one for any new skill.
