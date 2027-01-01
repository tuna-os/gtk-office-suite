# Maintaining the Hylki soft fork

Lifafa is a soft fork of [hyprlab/hylki](https://github.com/hyprlab/hylki).
It ships as **Lifafa** (`org.tunaos.lifafa`), the email client of the TunaOS
office suite, and installs next to upstream Hylki. Its code lives in
`lifafa/` of [tuna-os/gtk-office-suite](https://github.com/tuna-os/gtk-office-suite)
and is maintained, released and followed there: issues go to the suite's
tracker, releases are `lifafa-v*` tags of the suite, and the upstream merge
is the suite's `lifafa-upstream-sync.yml`
(`docs/CUTOVER-LIFAFA-MANDELBROT.md`). [tuna-os/lifafa](https://github.com/tuna-os/lifafa),
where it used to live, keeps only the Pages Flatpak repository existing
installs follow. The fork exists for one
reason: upstream declined native Tuta
([#584](https://github.com/hyprlab/hylki/pull/584)) and native Proton
([#586](https://github.com/hyprlab/hylki/pull/586)) accounts, and we want
both. Everything else should be the same app as upstream, kept that way by
merging upstream continuously.

There are three rules:

1. **Upstream first.** Anything that is not Tuta, Proton or fork plumbing
   goes to hyprlab/hylki as a pull request, and reaches this fork through the
   upstream merge.
2. **Fork-only code stays in fork-only files.** Every line the fork changes in
   an upstream file is a future merge conflict.
3. **Never rewrite `main`.** Upstream's changes are applied on top as new
   commits, never by rewriting history, so anyone tracking the suite can
   always pull.

## What belongs where

| Kind of change | Where it goes | How |
|---|---|---|
| Bug fix, security fix, UI polish, docs, translations, anything provider-neutral | **Upstream** | A branch from `upstream/main` and a PR to hyprlab/hylki (see "Sending a change upstream") |
| Security hardening that is not Tuta or Proton specific (cache encryption at rest, OpenPGP, link-tracker stripping, ...) | **Upstream** | The same route |
| A seam the fork needs in shared code (a generic hook, an outbox state, a stable message key) that has a use beyond Tuta and Proton | **Upstream**, phrased provider-neutrally | Propose it without mentioning Tuta or Proton; if upstream declines, it stays in the fork as a touchpoint |
| Native Tuta accounts | **Fork only** | [tuta-unofficial-sdk](https://github.com/tuna-os/tuta-unofficial-sdk) (the `native/tuta-unofficial-sdk` submodule), `src/worker/tuta*` |
| Native Proton accounts | **Fork only** | [proton-unofficial-sdk](https://github.com/tuna-os/proton-unofficial-sdk) (the `native/proton-unofficial-sdk` submodule), `src/worker/proton*` |
| Shared helper plumbing for Tuta and Proton | **Fork only** | `src/worker/helper*` |
| Rebranding, fork CI, release and sync workflows | **Fork only** | `fork/`, and the suite's `.github/workflows/lifafa{,-flatpak,-upstream-sync}.yml` |

When in doubt, ask whether the change would make sense in upstream Hylki with
no Tuta or Proton account configured. If it would, it goes upstream.

## The boundary, concretely

- **Fork-only files** are files that do not exist upstream. Add as much code
  there as needed; merges never conflict on them.
- **Touchpoints** are upstream files the fork modifies (enum variants, match
  arms, provider rows, packaging steps). They are listed in
  [`touchpoints.txt`](touchpoints.txt). `fork/check-touchpoints.sh` fails when
  the fork modifies an upstream file that is not listed. It compares lifafa/
  with the upstream commit in `fork/UPSTREAM_BASE`, so run it from anywhere in
  the suite checkout, after a sync as well as before a pull request. `lifafa.yml`
  runs it on every pull request that touches lifafa/.
- **Rules for touchpoints:**
  - Keep each edit as small as the language allows: one match arm that calls
    into a fork-only module, not inline logic.
  - Put fork additions at the end of lists and enums where order allows, so
    they don't sit beside the lines upstream is editing.
  - Never reformat or reorder upstream code in a touchpoint file.
  - Adding a file to `touchpoints.txt` needs a reason in the commit message.
  - The list should only shrink over time. Each provider-neutral seam
    upstream accepts removes lines from it.
- **The app identity is not a touchpoint.** Source keeps upstream's
  `co.hyprlab.Hylki`. `fork/rebrand.sh` rewrites it at build time from one
  identity block at its top (today `org.tunaos.lifafa`, "Lifafa", `lifafa`
  data directories, the fork's keyring service and icon), so the rebrand
  never conflicts with upstream and a rename edits only that block.

## The updater offers Flatpak updates only

Upstream's updater (`src/desktop/updates*`, `src/app/updates*`) serves four
kinds of install. Lifafa ships as a Flatpak alone, and the AppImage, RPM and
DEB sources in it are Hylki's servers and repositories. Those files stay as
upstream has them, so that syncs stay small, but `Install::detect` passes its
answer through the fork-only `src/desktop/updates/lifafa.rs`, which keeps only
`Install::Flatpak`. For any other install the app never checks, and shows no
indicator, menu entry or setting. When a sync touches `detect`, keep that
call; a test in `lifafa.rs` fails without it. If upstream adds a kind of
install, it stays off until `with_channel` lets it through.

For a Flatpak, only what the portal's update monitor reports is offered: a
newer build on the remote this copy was installed from. Upstream's **Check for
Updates…** asks Hylki's repository, which has no Lifafa in it, so `can_check_now`
in `lifafa.rs` hides the entry while there is nothing to report and keeps
`check` from going there. When a sync touches `check` or the menu label, keep
those two calls; tests in `lifafa.rs` and `app/updates/lifafa_tests.rs` fail
without them.

The portal knows commits, not versions, and upstream looks the version up in
Hylki's apt repository (`newer_on_channel`). That number is Hylki's, not
Lifafa's, so `channel_is_ours` in `lifafa.rs` keeps the function from asking
and the dialog names no version. When a sync touches `newer_on_channel` or
`channel_version`, keep that call; a test in `lifafa.rs` fails without it.

## Keeping up with upstream

`lifafa/` was imported into the suite as a snapshot, so git has no shared
history with hyprlab/hylki to merge. Instead `fork/UPSTREAM_BASE` records the
upstream commit last applied, and `fork/sync-upstream.sh` applies upstream's
diff since then to `lifafa/`.

- **Automatic:** the suite's `.github/workflows/lifafa-upstream-sync.yml` runs
  every Monday, and on demand
  (`gh api repos/tuna-os/gtk-office-suite/dispatches -f event_type=sync-lifafa-upstream`). It:
  1. runs `fork/sync-upstream.sh` against hyprlab/hylki `main`, a three-way
     apply that records the new base;
  2. opens a pull request with the result, conflicts included;
  3. leaves the build, the tests and the licence and advisory checks to
     `lifafa.yml` on that pull request.
- **Upstream's `.github/workflows/` is never synced.** The script leaves
  those paths out and names them. This keeps every sync free of workflow
  edits, so the sync pull request does not need a token with the `workflow`
  scope; take a change to upstream's CI by hand if the fork wants it.
- **On a conflict** the files keep their conflict markers, and the pull
  request lists them and waits for a person. Files upstream changed that the
  fork has deleted are left out, and the script names them.
- **Resolving a sync by hand:**
  1. Check out the sync branch, or run `lifafa/fork/sync-upstream.sh` from a
     clean suite checkout.
  2. Resolve in favour of upstream's code, then re-apply the fork's small
     touchpoint edit on top. If the conflict is in a fork-only module's
     caller, change the fork module to fit upstream rather than the other
     way round.
  3. Run the build, the tests, `fork/check-touchpoints.sh` and the
     helpers' test suites.
  4. Commit, keeping the new `fork/UPSTREAM_BASE`, and merge the pull
     request once `lifafa.yml` passes.
- **When upstream merges one of our pull requests,** the next sync brings it
  in. If the fork carried an early copy, the sync conflicts on it or applies
  cleanly over it; resolve to upstream's version and delete any fork-side
  duplicate in the same commit.

## Sending a change upstream

1. Work in a clone of hyprlab/hylki (or its fork under tuna-os), on a branch
   from upstream's `main`: `git switch -c fix/<topic> upstream/main`. Never
   start from `lifafa/`: it contains Tuta and Proton. A change made first in
   `lifafa/` is carried across with `git diff --relative=lifafa` and
   `git apply`.
2. Follow upstream's `docs/CONTRIBUTING.md`:
   - Conventional Commits, with the subject at most 72 characters and no
     trailers;
   - comments that say why;
   - `i18n()` for user-facing strings;
   - no em dashes;
   - `tools/check-docs.py` passing.
3. Make sure the diff never mentions Tuta, Proton, the fork or
   the fork's app (`org.tunaos.lifafa`, Lifafa).
4. Open the PR from `tuna-os:<branch>` to `hyprlab:main`. Say what was
   verified and what was not (for example "not reproduced against a real
   account").
5. **Shipping it in the fork early (optional):** make the same change in
   `lifafa/` through a suite pull request, byte for byte as sent upstream.
   When upstream merges it, the sync applies upstream's version over the
   identical lines without a conflict.

## Dependencies the fork adds

- **Tuta:** [tuna-os/tuta-unofficial-sdk](https://github.com/tuna-os/tuta-unofficial-sdk),
  the `native/tuta-unofficial-sdk` submodule: a Rust library built on Tuta's
  SDK plus a small set of reviewed SDK patches, and the `tuta-helper` JSON
  front end Hylki talks to. Every package installs `tuta-helper` under the
  name `hylki-tuta`, which the app looks for and which gives the helper its
  Hylki identity (sessions named "Hylki", `HYLKI_TUTA_DEBUG`).
  - Tuta changes (protocol, SDK patches, tests) go to that repository, with
    its own CI and live tests. The fork only bumps the submodule to a
    release tag. The suite's `lifafa-flatpak.yml` builds the helper into
    the Flatpak; the standalone repository's check that the submodule sits
    on a tag has no counterpart here yet (the cutover's step 1).
  - Its README lists every SDK patch and why it exists, and documents the
    protocol `src/worker/tuta*` speaks.
- **Proton:** [tuna-os/proton-unofficial-sdk](https://github.com/tuna-os/proton-unofficial-sdk),
  the `native/proton-unofficial-sdk` submodule: a Go library over Proton's
  own go-proton-api and gopenpgp, with vendored modules, and the
  `proton-helper` JSON front end Hylki talks to. Every package installs
  `proton-helper` under the name `hylki-proton`, which the app looks for; it
  behaves the same under either name.
  - Proton changes (protocol, tests, dependency bumps) go to that
    repository, with its own CI. The fork only bumps the submodule to a
    release tag. The suite's `lifafa-flatpak.yml` builds the helper into
    the Flatpak; the standalone repository's check that the submodule sits
    on a tag has no counterpart here yet (the cutover's step 1).
  - A release whose `CHANGELOG.md` lists a protocol change needs the
    matching change in `src/worker/proton/wire.rs` in the same commit as the
    bump.
- **Moving a helper to a new SDK release:** Renovate proposes the move when
  an SDK tags a release (the `git-submodules` rule in the suite's
  `renovate.json`). It can do so because each submodule's `branch` in the
  root `.gitmodules` names the release tag the submodule is on. Renovate
  opens the pull request at once and never merges it: read the SDK's
  `CHANGELOG.md` for a protocol change first, and remember that no
  pull-request check builds the helpers. To move one by hand, keep the tag
  line and the commit together:

  ```sh
  git -C lifafa/native/proton-unofficial-sdk fetch --tags
  git -C lifafa/native/proton-unofficial-sdk checkout v0.1.4
  git submodule set-branch --branch v0.1.4 lifafa/native/proton-unofficial-sdk
  git add .gitmodules lifafa/native/proton-unofficial-sdk
  ```

  `git submodule update --remote` does not work here, because the `branch`
  is a tag. A submodule without a `branch` line makes Renovate propose the
  newest commit of the SDK's default branch, which nobody released
  (`tests/test_matrix_sdk_pin.py` fails first).
- **Licence:** both helpers are GPL-3.0-or-later, compatible with Hylki's
  AGPL-3.0-or-later (see [HELPERS.md](HELPERS.md#licences)).
- **Terms of service:** neither provider endorses third-party clients built
  this way. That is why upstream declined them, and users of this fork should
  know it. The fork's README says so.

## Testing and accounts

- **Unit and integration tests** run in CI with fakes. No real account is
  ever used in CI with personal credentials.
- **Live tests** are `#[ignore]` and gated on `TUTA_LIVE*` / `PROTON_LIVE*`
  environment variables:
  - run locally only, against dedicated test accounts;
  - every artifact they create is cleaned up;
  - secrets come from a password manager into the environment and are never
    printed.
- **Two-step sign-in against Tuta** (#2246), from the `lifafa` directory,
  with `hylki-tuta` on `PATH` (see [HELPERS.md](HELPERS.md#tuta-helper)):

  ```sh
  TUTA_LIVE=<address> TUTA_LIVE_PASSWORD="$PASSWORD" \
    cargo test --locked live_tuta_totp_sign_in -- --ignored --nocapture
  ```

  The account needs an authenticator app; type its current code when asked.
  A pass proves that the password, a wrong code and then the right one all
  go to one pending sign-in, which opens one session (ended afterwards). It
  runs the sign-in code under the account form, not the GTK widgets.
  Throttling is checked only when Tuta happens to throttle the run, which
  then fails and must be repeated later; do not provoke it. The fake-helper
  tests cover it otherwise.
- **Before a fork release:** run the full suite, both helpers' suites, the
  live Tuta test, and a Flatpak build of the rebranded tree.

## Releases

- **Tags** are `lifafa-v<upstream-version>-tuna<N>`, for example
  `lifafa-v1.48.0-tuna1`, so the upstream base is always visible and the
  suite's own `v*` tags stay the office apps'. Releases cut in tuna-os/lifafa
  were `v<upstream-version>-tuna<N>`.
- **Cutting one** is automatic: the suite's `.github/workflows/app-autorelease.yml`
  runs daily at 09:17 UTC and, when `lifafa/` changed since the last
  `lifafa-v*` tag and `lifafa.yml`'s push run passed at the newest commit that
  changed what it tests, tags `main`'s head with the next
  `lifafa-v<version>-tuna<N>` (`<version>` from `Cargo.toml`, `<N>` counting
  from 1 for each upstream version) and dispatches `lifafa-flatpak.yml` on it
  (`tools/release/app_release.py`). A change only in the shared crates, or only
  to Markdown, does not start one. To release sooner, push the tag by hand.
- **Building:** the suite's `.github/workflows/lifafa-flatpak.yml` builds the
  rebranded Flatpak (both helpers included) for x86_64 and aarch64. It
  publishes nothing itself. After a run on a tag,
  `.github/workflows/lifafa-release.yml` pushes that build's OCI images to
  `ghcr.io/tuna-os/lifafa` and attaches its bundles and the FlatPark tarballs
  to the tag's GitHub release, with no approval step. It refuses a tag whose
  commit is not on `main` (#1690). Before tagging, a manual run on the branch
  builds everything without publishing it.
- **No Pages repository:** since 2026-12-17 nothing signs or publishes the
  Pages Flatpak repository at tuna-os.github.io/lifafa, so no signing key is
  needed. Installs from there stay on the last release published there and
  move over by installing a release bundle or the GHCR image.
- **Release notes** list the upstream version merged, plus the fork-only
  changes since the last tag.
