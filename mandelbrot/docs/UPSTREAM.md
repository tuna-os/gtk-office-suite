# Upstream Synchronization and Tracking

Mandelbrot is a downstream fork of [GNOME Fractal](https://gitlab.gnome.org/World/fractal).
This document tracks the upstream baseline, describes divergence boundaries, and outlines the
process for synchronizing upstream changes and security fixes.

## Baseline

* **Upstream Repository**: `https://gitlab.gnome.org/World/fractal.git`
* **Upstream License**: GPL-3.0-or-later
* **Initial Fork Baseline Commit**: `a262c7d656cc4c3a87656370e10cd279cf6e081a`
* **Initial Fork Baseline Tag**: Fractal 14.1 (released July 19, 2026)
* **First Mandelbrot Tag**: v14.1.1 (released July 24, 2026)
* **Current Sync Point**: upstream `fractal-14` @ `f7c10498` (Fractal 14.4), merged
  2026-12-23, plus the `main` cherry-picks listed in [Sync History](#sync-history). The
  commit is recorded in `build-aux/UPSTREAM_BASE`, which the sync script reads and moves.

## Divergence Boundaries

Mandelbrot maintains full feature parity with Fractal while developing downstream extensions:

1. **Native MatrixRTC Calling (`matrixrtc/` crate, `src/session/call/` & `src/session_view/call/`)**:
   * MatrixRTC session state machine and MSC4140 delayed event handling.
   * LiveKit Rust SDK media pipeline and GStreamer camera/microphone capture.
   * Native GTK4/Adwaita calling UI shell and freedesktop notification portal v2 integration.

2. **Simplified Sliding Sync (MSC4186)**:
   * Uses `matrix-sdk-ui` `SyncService` and `RoomListService` with fallback to classic sync.

3. **QR Code Login (MSC4108)**:
   * Bi-directional OAuth QR scanning and grantor device link flows.

4. **Timeline Enhancements**:
   * MSC3440 thread support with adaptive side pane.
   * MSC3381 poll creation and voting.
   * MSC3245 voice message recording.
   * Spaces hierarchy browsing and spaces navigation (space switcher rail, per-space room list).

5. **Bridges and Beeper** (`bridges/` crate, `src/session/bridges/`,
   `src/account_settings/bridges_page/`, `src/login/beeper_page.rs`):
   * Bridged-room awareness (`m.bridge`, `com.beeper.room_features`, delivery status).
   * Bridge management over the mautrix bridgev2 provisioning API, with native and WebKitGTK
     cookie logins.
   * Beeper account sign-in (unofficial email-code flow) and Beeper bridge discovery.
   * See `docs/design/bridges-and-beeper.md`.

6. **Packaging and Infrastructure**:
   * GHCR OCI Flatpak packaging (`org.tunaos.mandelbrot.json`).
   * Upstream sync automation script (`build-aux/sync-upstream.sh`).

## Suite Touchpoints

Mandelbrot links the suite's shared `suite-common` crate (`../suite-common`)
for a few pieces only, chosen for what users see against what they cost a
sync (#2848). Each is a deliberate edit to a file upstream also changes; when
a sync conflicts in one, keep the suite's call and take upstream's change
around it. The suite's first-run welcome and toasts are not used (see the decision
below the table).

| Touchpoint | Files | What it does |
| --- | --- | --- |
| Shared About | `src/application.rs` (`show_about_dialog`) | `suite_common::about::dialog`: name, summary, developer and version from our metainfo, and a filled-in problem report, as in Letters, Tables and Decks. Fractal's credits and our homepage are added on top. |
| Saved light/dark style | `src/application.rs` (`constructed`), `data/org.tunaos.mandelbrot.gschema.xml.in` (`style` key), `src/session_view/sidebar/mod.blp` (Toggle Dark Mode item) | `suite_common::install_style_action`: `app.toggle-dark-mode`, saved in `style` and restored at startup. |
| Suite settings schema | `data/org.tunaos.suite.gschema.xml`, `data/meson.build` | Installs `org.tunaos.suite`, a byte-for-byte copy of `flatpak/org.tunaos.suite.gschema.xml` (`tests/test_suite_schema.py`). |
| Shared notification policy | `src/session/notifications/mod.rs` (`is_allowed_by_policy` and its two callers), `src/session/notifications/notification_policy.rs`, `src/session/notifications/policy_tests.rs`, `src/account_settings/notifications_page.blp` and `notifications_page.rs` (the "Notify About" row), `src/components/avatar/data.rs` (`as_notification_icon`) | `notification-policy` of `org.tunaos.suite` can silence message notifications (#3290). Showing a notification and its icon no longer panics without a running `Application`, so that the tests can go through both callers. See `docs/BACKGROUND-NOTIFICATIONS.md`. |
| Reply from a notification | `src/session/notifications/mod.rs`, `src/session/notifications/reply.rs`, `src/session/notifications/unsent_replies.rs`, `src/session/notifications/reply_tests.rs`, `src/intent.rs`, `src/application.rs`, `src/session_view/` (`focus_composer`), `src/session_view/room_history/mod.blp` (`pin-sidebar`), `src/session_view/room_history/message_toolbar/composer_state.rs` | `suite_common::notification_portal` says whether the shell offers a reply field, as in Lifafa (#3264). See `docs/BACKGROUND-NOTIFICATIONS.md`. |
| Bounded ZIP reads | `src/utils/media/document.rs`, `Cargo.toml` (`zip`, `suite-common-core`) | `suite_common_core::zip_guard`: reads the thumbnail embedded in a document to send, within limits (#3288). See `docs/design/file-previews.md`. |
| Rendered document previews | `src/utils/media/document_render.rs` (ours), `src/session_view/room_history/message_toolbar/` (`attachment_info.rs`, `attachment_dialog.rs`, `attachment_dialog.blp`, `mod.rs`), `Cargo.toml` (tokio `process`), `po/POTFILES.in`, both Flatpak manifests (`suite-convert` module) | Renders the first page of a document to send that has no thumbnail, with `suite-convert` in a `flatpak-spawn` sandbox without network (#3288). Never for a received file. See `docs/design/file-previews.md`. |
| Contacts in New Direct Chat | `src/session_view/create_direct_chat_dialog/`: `search_results.rs` and `tests.rs` (ours), `user_list.rs`, `user.rs` (`DirectChatUser::new`), `mod.rs` (`ChatCreation`, `bind_user_list`) | `suite_common::contacts::read_matrix_contacts`: contacts with a Matrix ID are listed before the server's results (#3286). Never call `load_profile()` or request anything else for them before they are picked. `DirectChatUser::new` sets the display name after the user ID, which resets it. The manifests grant no access to the address book, see `PRIVACY.md`. |
| Send by Mail | `src/lifafa.rs` and `src/hand_off.rs` (`draft_from_message`, `lifafa_listed`) (ours), `src/session_view/room_history/event_actions/group.rs` (`event.send-by-mail`, `message_text`), `event_actions/context_menu.blp`, `src/application.rs` (`startup` starts the Lifafa lookup), both Flatpak manifests (`--talk-name=org.tunaos.lifafa`) | Opens a draft in the mail app with the message text through `suite_common::mail::compose`; nothing is sent (#3287). The item shows only while Lifafa is on the session bus (`hidden-when: "action-missing"`), which inside Flatpak needs the talk-name. |
| Schedule Meeting | `src/lifafa.rs` (`new_event`) and `src/hand_off.rs` (`new_event_uri`) (ours), `src/session_view/room_history/mod.rs` (`room-history.schedule-meeting`, `schedule_meeting`, `update_room_menu`) and `mod.blp` | Opens Lifafa's event editor with the room's name and matrix.to link through its `new-event` action over `org.freedesktop.Application.ActivateAction` (#3284). Member names go in only if the person asks. The item shows only in a joined room while Lifafa is on the session bus. |
| Direct chat on user URI | `src/session_view/mod.rs` (`process_intent`), `src/hand_off.rs` (`route_matrix_id`, `MatrixIdRoute`, ours) | For an external hand-off (`SessionIntent::ShowMatrixId` from `open-room`), selects an existing direct chat for `MatrixIdUri::User` before falling back to `UserProfileDialog`, so Lifafa's **Message** opens the chat or lets the person confirm creating one (#3287). In-app user links still show the profile through `show_matrix_uri`. |
| First-run welcome page | `src/window.rs` (`win.show-session` starts disabled) | Upstream disables the action only when the session list changes, so the first run offered a Back button that led nowhere. Worth sending upstream. |
| Media keys | `src/components/media/audio_player/mpris.rs`, `mod.rs` (`update_mpris`, `PublishedMedia`) | The loaded audio is offered over MPRIS until it ends or is cleared (#3269). The app ID's MPRIS name needs no Flatpak permission. |
| Calendar invitations | `src/utils/calendar_event.rs` (ours), `src/session_view/room_history/message_row/file.rs` and `file.blp`, `src/utils/matrix/media_message.rs` (`open_data_in_default_app`) | A `.ics` or `text/calendar` file message of at most 256 KiB shows its title, time in the local zone and place with "Add to Calendar" (#3285). Reads the same RFC 5545 subset as Lifafa (`lifafa/src/mail/invite`), with GLib time zones. The button opens a read-only copy through the OpenURI portal; nothing is imported or answered here. A file that is large, has no size in the message, is not UTF-8 or has no readable `VEVENT` stays a normal file row. |
| Link previews | `src/session/url_previews.rs`, `src/session_view/room_history/message_row/bridge_extras.rs`, `src/session_view/room_history/message_row/url_preview_tests.rs`, `src/session/room/mod.rs` (`is_unencrypted`), `src/session/session_settings.rs` and `src/account_settings/safety_page/` (`url_previews_enabled`) | Previews made by the homeserver, only in rooms known not to be encrypted (#3267). See `docs/PRIVACY.md`. |
| Spell checking | `src/utils/spell.rs` and `message_toolbar/spell_underline.rs` (ours), `message_toolbar/mod.rs` and `mod.blp`, `data/org.tunaos.mandelbrot.gschema.xml.in` (`spell-checking-enabled`, `spell-checking-language`), both Flatpak manifests (`hunspell-en-us`, `hunspell-en-gb`) | `suite_common_core::language::Checker` over zspell (#3268): misspelled words in the composer are underlined, with suggestions in the context menu and a choice of language; mentions, links and code are not checked. |
| Build | `Cargo.toml`, `Cargo.lock`, `deny.toml`, `org.tunaos.mandelbrot.json`, `build-aux/org.tunaos.mandelbrot.Devel.json`, `hooks/checks/src/main.rs` | The path dependencies; the Flatpak builds the whole repository from `subdir: mandelbrot` so `../suite-common` and `../suite-common-core` exist; `cargo fmt` checks only Mandelbrot's own packages. |

### Not adopted: the suite welcome and toasts (#3576)

* **First-run welcome** (`suite_common::welcome::install`): not adopted. The sync cost is
  small (one call in `src/application.rs` and a row above), but Fractal's login greeter
  already welcomes a new person ("Welcome to Mandelbrot"), and the suite's dialog would open
  over it with a second welcome about other apps and mail accounts, neither of which is needed
  to sign in. In the Flatpak it also cannot do its job well: the sandbox does not list the
  host's desktop files, so installed suite apps can be named as missing; online accounts
  cannot be read; and `welcome-shown` is private to each app, so it is not shown once for the
  whole suite.
* **Toasts** (`suite_common::toast_manager`): not adopted. Fractal's `toast!`
  (`src/utils/toast.rs`) already does more: it finds the dialog or window to show on, and
  puts named values and user or room pills into translated text. The suite's helpers take
  plain text only. Moving its few hundred calls, in dozens of files upstream also changes,
  would make syncs conflict for a change in little more than how long a toast stays.

## Synchronization Process

### Which upstream branch to take

Upstream has two kinds of branches:

* **Stable branches (`fractal-N`)** only carry Fractal releases (e.g. `fractal-14` → 14.1, 14.2,
  14.3, 14.4). They build against released `matrix-sdk`/`ruma` crates. These are **synced** whole:
  `build-aux/UPSTREAM_BASE` records the upstream commit `mandelbrot/` is on, and a sync applies
  upstream's diff from that commit, so later syncs only bring in what is new.
* **`main`** is Fractal's development branch. It regularly pins `matrix-sdk` and `ruma` to
  unreleased git revisions (as of November 2026 it does), and carries large refactors. Mandelbrot
  only uses released crates, so `main` is **not synced**: bug fixes and translations from it are
  taken one at a time, by applying the upstream commit's diff under `mandelbrot/`
  (`git -C <fractal clone> format-patch -1 <sha> --stdout | git am -3 --directory=mandelbrot`)
  and naming the upstream commit in the commit message, as `git cherry-pick -x` did. Skip
  dependency bumps (our own dependency updates supersede them) and anything that needs
  unreleased SDK APIs.

Since Mandelbrot moved into gtk-office-suite (as a squashed tree, #1961), upstream's history is
not this repository's, so a sync is not a `git merge`: it is upstream's own diff applied under
`mandelbrot/`, and `UPSTREAM_BASE` is what records how far it got. Sync PRs can be merged any way
the suite merges PRs.

### Synchronization Script

The sync script is located at `build-aux/sync-upstream.sh`.

To run upstream synchronization:

```sh
./build-aux/sync-upstream.sh [upstream_branch]
```

Run it from anywhere in the gtk-office-suite checkout (as
`mandelbrot/build-aux/sync-upstream.sh`), on a branch, with `mandelbrot/` committed. It:

1. Picks the upstream ref: the argument if given, otherwise the newest stable `fractal-N` branch.
   Passing `main` is possible but warns about the git dependencies it would bring in.
2. Fetches that ref and the commit in `build-aux/UPSTREAM_BASE` from
   `https://gitlab.gnome.org/World/fractal.git`, and lists the upstream commits in between.
3. Leaves out, and lists, upstream changes to files Mandelbrot deleted or renamed (the GitLab CI,
   the `org.gnome.Fractal*` manifests and metainfo); `git apply` is all or nothing, so one such
   file would otherwise stop the whole sync. Carry them over by hand where they still matter.
4. Applies the rest under `mandelbrot/` three-way, leaving conflict markers where Mandelbrot
   changed the same lines, and moves `UPSTREAM_BASE` to the new commit.

It exits 0 when the changes applied cleanly or there was nothing new, 1 when files were left with
conflicts (resolve them by the rules below), and 2 when nothing could be applied. It changes the
working tree only; commit the result as `chore(upstream): Fractal <version> (<branch>)`.

### Conflict Resolution Strategy

When resolving conflicts during an upstream sync:

* **Dependencies**: Keep ours for `Cargo.toml`, `Cargo.lock`, `deny.toml`,
  `hooks/checks/Cargo.toml` and the Flatpak manifests. This fork moves to the latest released
  crates on its own schedule, which supersedes upstream's version bumps.
* **Upstream-only infrastructure**: Files this fork deleted or renamed (`.gitlab-ci.yml`,
  `.gitlab-ci/`, `org.gnome.Fractal*` manifests) stay deleted; `.github/` is ours.
* **Branding and releases**: Keep ours for `README.md`, the Mandelbrot app ID, metainfo URLs and
  `<releases>`, and the `meson.build` version; Mandelbrot has its own release numbering. Take
  upstream's other metainfo changes (descriptions, screenshots, content rating).
* **Translations**: Take upstream's `po/*.po` and `po/LINGUAS` as-is.
* **Core Matrix Features**: Prefer upstream fixes for common matrix-sdk interactions and protocol
  parsers unless they conflict with Mandelbrot's sliding sync / MatrixRTC integrations.
* **MatrixRTC / Calls**: Mandelbrot's `matrixrtc/` crate and calling components are downstream
  additions; ensure changes to `src/session/` preserve call manager hooks.
* **Crate Naming**: Keep `Cargo.toml` and `meson.build` crate metadata aligned with upstream
  tracking until a scheduled tree-wide rename.
* **Repository Governance Files**: `AGENTS.md` states this fork's own contributor-automation
  contract and must not be replaced wholesale by an upstream merge. If a sync brings in an
  upstream change to that file (or to `CONTRIBUTING.md`'s policy sections), reconcile it —
  keep upstream's substantive policy changes, but do not let a merge silently reinstate
  content this fork has deliberately overridden. This is the gap that let
  upstream's "Instructions for LLM agents" file (a satirical policy-against-AI statement,
  see `CONTRIBUTING.md`'s "LLM Contributions" section for the real policy it stood in for)
  sit unreconciled in `AGENTS.md` for weeks after this fork started running the App-authored
  maintenance the old file's own text told every agent not to do.

## Sync History

### 2026-12-23

* **Merged** `upstream/fractal-14` @ `f7c10498` (Fractal 14.4), a dependency release "to get new
  security fixes". `Cargo.lock` was already on its matrix-sdk 0.20.1, ruma 0.18.0, vodozemac 0.11.2
  and libsqlite3-sys 0.39.1, and `cargo deny check` reports no advisory against it, so our
  dependencies were kept.
* **Source changes** are upstream's adaptation to matrix-sdk 0.20, which this fork had already
  made; the cross-signing reset and reaction list code now matches upstream's. The removed
  `EventCache::subscribe()` call was already gone here.
* **Not taken**: the tight list spacing rule in `.rumdl.toml` (this fork's docs use loose lists, and
  pass without it), the `CARGO_BUILD_RUSTFLAGS` rename in the Flatpak manifest (ours set
  `CARGO_ENCODED_RUSTFLAGS`), the GitLab CI changes, and Fractal's version and release notes.

### 2026-11-07

* **Merged** `upstream/fractal-14` @ `561b073e` (Fractal 14.3, including 14.2). Its source changes
  were already in the 14.1 baseline except a clippy allow in `src/secret/linux.rs` and the
  `Cow`-based fix hint in `hooks/checks`. Upstream's dependency/security bumps (rustls,
  rustls-webpki, h2, chacha20, ruma, matrix-sdk, gettext-rs) were not taken: the move to the
  latest released crates and the GNOME 51 runtime (#236) supersedes them.
* **Cherry-picked** from `upstream/main` (no git dependencies needed):
  * `7fe6ef26` explore: Use AdwStatusPage for empty search results
  * `b42c2043` Disable automatic text selection of room topic — plus a downstream fix: upstream
    calls `grab_focus()` inside `debug_assert!()`, which does not run in release builds
  * `83551215` Unify margins for room dialogs
  * `969b6cd7` calls: fix text wrapping
  * `1e5c1cab` call-row: fix text wrapping mode
  * `7971693c` map: shorten attribution string
  * `6da6b3e9` map: scale the width of the widget for small screens
  * `6b124990` pill: reduce maximum name length to 20 chars
  * Translations: `13fdf845` Kazakh, `da2bb6c2` Serbian, `5fe03f8b` + `e63ad3a5` Chinese (China),
    `c537082a` Turkish, `e210ba3b` Basque, `a628e368` Danish, `9fbc7283` Belarusian (new
    language)
* **Taken via #236** (dependency update): `e97ffc53` and `4f0545cf` (test assertions moved off
  `assert_matches!`), adapted to released crates.
* **Not taken** from `upstream/main`: `f6ff0e42` (fixes a typo in README text this fork no longer
  has), dependency bumps, the login and secret refactors, `cfg_if!` → `cfg_select!`, REUSE
  licensing, GitLab CI changes, and `840d7519`/`4087fc21` (Freedesktop 26.08 build docs: this
  fork's rewritten `CONTRIBUTING.md` already names the 26.08 SDK extensions since #236).
