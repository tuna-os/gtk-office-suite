# ADR 0017: Recent documents and the desktop's recent list

Date: 2026-12-11 · Status: **accepted** (decided on the owner's standing instruction to decide open questions; decision 3, no access to the host's recent list from the Flatpak, is the part to review) · Relates to: [#2838](https://github.com/tuna-os/gtk-office-suite/issues/2838), [ADR 0014](0014-suite-shared-services-and-search.md)

## Context

Each app keeps its own list of recent documents in GSettings: the
`recent-files` key, at most 10 paths, written by
`suite_common::push_recent_file` whenever a document is opened or saved. That
list feeds the app's own recent menu and its GNOME Shell search provider
(`suite-common/src/shell_search.rs`). "Clear Recent Files" empties it.

The desktop keeps another list, `recently-used.xbel` under
`$XDG_DATA_HOME`, managed through `GtkRecentManager`. Files' Recent view, the
shell and every GTK file chooser read it. The suite never called
`GtkRecentManager` itself. A GTK file chooser does record what it opens or
saves: a GUI journey's isolated data directory already held a
`recently-used.xbel` entry for a document saved through Decks' Save As.
So the gap is narrower than "the suite is invisible to Files". Before this
ADR, these were missing from the desktop's list:

- a document opened from the command line, from Files' "Open With", from a
  drag and drop, or from the app's own recent list, because none of these
  goes through a chooser;
- the privacy switch. GNOME Settings → Privacy → File History
  (`org.gnome.desktop.privacy remember-recent-files`, which GTK reads as
  `gtk-recent-files-enabled`) stops GTK from recording. The suite's own list
  ignored the switch and kept recording, so a person who turned history off
  still had it in Letters' recent menu and in shell search.

The second item is the more serious one. A person who turned history off
asked for exactly one thing, and the suite did not do it.

## Options

1. **App list only (no change to the model).** No document leaks into
   other apps' view of history beyond what the chooser already records. The
   split stays: a letter opened from Files and never saved through a
   dialog is not in Files' Recent.
2. **Also write to `GtkRecentManager`.** Files' Recent shows every
   document the suite opened or saved, however it was opened. The privacy
   cost is none beyond what the chooser already does. `recently-used.xbel` is
   the store the person's File History setting governs, and GTK itself skips
   the write when that setting is off.
3. **Also read `GtkRecentManager` into the app's recent menu.** The menu
   would show documents other apps opened. Natively, that hands the app
   the whole desktop's history. Inside Flatpak it would need
   `--filesystem=xdg-data/recently-used.xbel`, which grants read access to
   every app's history.

## Decisions

1. **Write to the desktop's recent list, as well as the app's own.**
   `push_recent_file` now also calls `GtkRecentManager::add_item` for the
   document's URI (option 2). Recording the same document twice, once by the
   chooser and once by the app, only updates its time and count.
2. **The desktop's File History switch governs both lists.** When
   `gtk-recent-files-enabled` is false, `push_recent_file` records nothing:
   not in `recently-used.xbel`, and not in the app's `recent-files`. With no
   display, as in unit tests or headless conversion, it counts as on, which
   is GTK's own default.
3. **The app does not read the desktop's list** (option 3 is rejected), and
   the Flatpak manifests get no `recently-used.xbel` grant. Inside Flatpak,
   `add_item` writes the sandbox's own copy. The host's Files then sees
   documents recorded by the file chooser portal, which runs on the host,
   but not those opened from the command line inside the sandbox. Closing that
   last gap would mean granting the whole host history to the app. That is a
   larger privacy cost than the gap.
4. **"Clear Recent Files" clears what the app recorded from both lists.**
   It removes the app's own entries from `recently-used.xbel` before
   emptying `recent-files`, because a clear that left them in Files' Recent
   would not have cleared them. Entries other apps recorded are not touched.

## What would change this

- A portal for recent files (one exists as a proposal upstream, not as an
  interface) would let the Flatpak record to the host's list without the
  read grant. Decision 3 would then become a write through the portal.
- A request to show other apps' documents in the welcome screen would
  reopen option 3. It should be answered with a portal or an explicit
  opt-in, not a filesystem grant.

## Verification

- `tests/gui/test_smoke.py::LettersRecentDocumentsSmoke`: a document
  opened from the command line appears in the journey's
  `recently-used.xbel` and in the app's `recent-files`.
- `tests/gui/test_smoke.py::LettersRecentDocumentsHistoryOffSmoke`: with
  `gtk-recent-files-enabled=false`, neither list records it.
