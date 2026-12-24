# Cutover: Lifafa and Mandelbrot into the suite repository

Lifafa (`lifafa/`, imported in #1957) and Mandelbrot (`mandelbrot/`, #1961)
now live in this repository, but their standalone repositories,
[tuna-os/lifafa](https://github.com/tuna-os/lifafa) and
[tuna-os/mandelbrot](https://github.com/tuna-os/mandelbrot), still exist:
they hold the earlier releases and issue trackers, and Lifafa's still publishes
its signed Flatpak repository. This is the list of
what has to move before either repository can be archived, in the order it
has to happen. Archive a repository only when every box above its own
"Archive" step is ticked.

What the two apps do today, for reference:

| | Lifafa | Mandelbrot |
|---|---|---|
| Upstream | [hyprlab/hylki](https://github.com/hyprlab/hylki), merged continuously (`lifafa/fork/MAINTAINING.md`) | Fractal (GNOME), no remote (`mandelbrot/RELEASING.md`) |
| App ID shipped | `org.tunaos.lifafa`, rewritten from `co.hyprlab.Hylki` at build time by `lifafa/fork/rebrand.sh` | `org.tunaos.mandelbrot` |
| How users get updates | A signed OSTree repository on GitHub Pages: `https://tuna-os.github.io/lifafa/org.tunaos.lifafa.flatpakref` (`lifafa/fork/flatpak-repo.sh`, key `lifafa/fork/flatpak-repo.asc`) | `.flatpak` downloads on `mandelbrot-v*` GitHub Releases of this repository (#2294); the TunaOS remote that served the older builds is retired |
| Versions | Upstream's plus a suffix, e.g. `1.47.1-tuna6` | Its own, e.g. `v14.1.1` |
| Licence | AGPL-3.0-or-later | GPL-3.0-or-later |
| Workflows in its own repo, not imported | `upstream-sync`, `fork-release`, `tuta-helper`, `proton-helper` | `publish-flatpak` (the org's reusable workflow), CI |
| What this repository runs | `.github/workflows/lifafa.yml`: build, tests, RustSec and licences | `.github/workflows/mandelbrot.yml`: `matrixrtc` tests and the Flatpak build |
| Separate repositories it needs that stay | [tuta-unofficial-sdk](https://github.com/tuna-os/tuta-unofficial-sdk), [proton-unofficial-sdk](https://github.com/tuna-os/proton-unofficial-sdk) (submodules) | none |

The suite's own apps use the same reusable workflow of `tuna-os/.github` as
Mandelbrot: `publish-flatpak.yml` calls it per app, behind the evidence and soak
gates. Mandelbrot currently skips its registry push (#2294), and the TunaOS
remote is retired.

## 0. Decisions

Taken on 2026-11-13; change them here if they turn out wrong.

- **Code:** this repository is where both apps are maintained from now on.
  The standalone repositories take no new work; anything merged there before
  they are frozen is carried here.
- **Lifafa's channel:** FlatPark, with the Pages OSTree repository still
  published for existing installs. Changed 2026-12-09: the TunaOS Flatpak remote
  (`tunaos.org/flatpak`) is retired (#2819, #2820), so the OCI remote this entry
  named is no longer a channel. `lifafa-flatpak.yml` attaches `lifafa-<arch>.tar.gz`
  to each `lifafa-v*` release; the registry entry in flatpark/flatpark follows
  the first release.
- **Tags:** `lifafa-v<version>` and `mandelbrot-v<version>`, each app keeping its
  own version (Lifafa's follows upstream Hylki's).
- **Upstream:** Lifafa keeps tracking hyprlab/hylki; Mandelbrot records its
  Fractal base and pulls in Fractal changes by hand.
- **Gates:** their releases wait on their CI (`lifafa.yml`, `mandelbrot.yml`)
  until they have journeys of their own (INTEGRATION-PLAN B12), then on those.

The questions those answer:


- [ ] **Where the code is maintained.** This repository, from a named date.
  Until then the standalone repository stays authoritative and changes made
  here are carried back to it, or the two copies drift.
  Both apps' maintainer documents now name this repository (step 4), so
  what is left is the owner's call to archive the standalone repositories.
- [ ] **Lifafa's update channel.** Either move it to the TunaOS OCI remote with
  the other four apps (one remote for the whole suite), or keep publishing the
  Pages OSTree repository. Every existing Lifafa install follows the Pages
  repository, so moving means publishing to both for a transition and telling
  users to switch (the way `lifafa/fork/CHANGELOG.md` handled the move off
  bundles). Recommended: move, with both published until two releases have
  gone out on each.
- [ ] **Versions and tags.** The suite tags `vX.Y.Z` for Letters, Tables and
  Decks. Either the two apps keep their own versions under prefixed tags
  (`lifafa-v1.48.0-tuna1`, `mandelbrot-v14.2.0`), or they take the suite's.
  Recommended: their own versions under prefixed tags, because Lifafa's
  follows upstream Hylki's.
- [ ] **Whether Lifafa keeps tracking upstream Hylki.** If it does, the
  upstream merge needs a home here (step 5); if not, say so in its README
  and stop.
- [ ] **What gates their releases.** The suite's soak runs only Letters,
  Tables and Decks journeys. Decide whether Lifafa and Mandelbrot releases
  wait on journeys of their own (none exist yet: INTEGRATION-PLAN B12) or
  on their CI alone for now.

## 1. CI parity: everything the standalone repositories check, checked here

- [ ] List each standalone repository's workflows and required checks, and
  map each to a job here or to "dropped, because …".
- [ ] Lifafa: `lifafa.yml` builds and tests it; add whatever `fork-release`
  checks before a release that `lifafa.yml` does not (the Flatpak build of the
  rebranded manifest, `fork/check-touchpoints.sh`).
- [ ] Lifafa: decide where `tuta-helper` and `proton-helper` (the helpers built
  from the two SDK submodules) are built, and add them.
- [ ] Mandelbrot: `mandelbrot.yml` builds the Flatpak; compare with its own CI
  (tests, `cargo deny`, lint) and add what is missing.
- [ ] Every new job classified in the required-checks table
  (`tests/test_required_checks.py`) and its actions locked
  (`.github/workflows/actions.lock`).
- [x] Renovate: `mandelbrot/renovate.json` is not read in a subdirectory, so
  its rules are folded into the root `renovate.json`, scoped to
  `mandelbrot/**`, and the file is removed.

## 2. Publishing from this repository

- [x] Mandelbrot: published from here by its own workflow,
  `.github/workflows/publish-mandelbrot.yml`, through the same reusable
  workflow as `publish-flatpak.yml` (manifest
  `mandelbrot/org.tunaos.mandelbrot.json`, image path
  `ghcr.io/tuna-os/mandelbrot`), on its own `mandelbrot-v*` tags, with the
  GitHub Release notes it made in tuna-os/mandelbrot
  (`build-aux/release-notes.py`, image digests). Since #2294 the GHCR push is
  off (`publish: false`) and a release is its GitHub Release downloads, without
  image digests, so it no longer waits on step 3's GHCR grant.
- [ ] Lifafa: a publish job that runs `fork/rebrand.sh`, builds the manifest,
  and publishes to the channel decided in step 0 (both, during the
  transition). `.github/workflows/lifafa-flatpak.yml` builds both
  architectures (`lifafa/fork/with-suite-common.py` brings `../suite-common`
  and `../suite-common-core` into the tree first, since flatpak-builder
  copies only `lifafa/` into the sandbox). Only a `lifafa-v*` tag can publish
  OCI images; a manual dispatch must target that tag prefix and have
  `publish` on. Images go to `ghcr.io/tuna-os/lifafa` (no index: the TunaOS remote is retired), and
  `lifafa-release.yml` then attaches the bundles and `lifafa-<arch>.tar.gz`
  for FlatPark to the tag's release. None of it needs a signing key, only the
  GHCR grant in step 3. Decided 2026-12-17: there is no Pages OSTree
  repository any more, so nothing waits on the `lifafa-release` environment's
  approval.
- [x] Neither app's release becomes this repository's `releases/latest`,
  which FlatPark's Letters, Tables and Decks resolvers read their tarballs
  from (#2836). Lifafa's release is a draft until its downloads are on it and
  is then published with `--latest=false`; the reusable workflow creates
  Mandelbrot's as latest, so `publish-mandelbrot.yml` moves `latest` back.
  Both run `tools/release/keep_suite_latest.sh`. Between the reusable
  workflow attaching Mandelbrot's downloads and that step (a few minutes),
  `latest` is Mandelbrot's release. It follows that neither FlatPark entry
  can resolve updates from `releases/latest` as Letters' `resolve-update.sh`
  does: each lists `/releases` and takes the newest published release that
  is not a pre-release, whose tag starts with `lifafa-v` (or
  `mandelbrot-v`) and that carries `lifafa-x86_64.tar.gz` (or
  `mandelbrot-x86_64.tar.gz`).
- [ ] One dry run of each from a branch, publishing nothing, then one real
  release of each from here, installed and updated on a clean machine with
  `flatpak update` (Mandelbrot: from the release's `.flatpak`, as no remote
  delivers it yet).
- [ ] The standalone repositories' publish workflows disabled after that
  release, so nothing publishes from two places.

## 3. Secrets and access

- [ ] Inventory the secrets each standalone repository's workflows use (at
  least Lifafa's Flatpak signing key, `GPG_HOMEDIR` in `flatpak-repo.sh`) and
  add them here, with the narrowest scope that works. Inventory (2026-11-14):
  tuna-os/lifafa's workflows use `LIFAFA_GPG_PRIVATE_KEY` (`fork-release`
  signing) and `UPSTREAM_SYNC_TOKEN` (`upstream-sync`; the repository holds
  `UPSTREAM_SYNC_SSH_KEY` instead, for lifafa #11); tuna-os/mandelbrot's use
  `FLATPAK_INDEX_DEPLOY_KEY` and `FLATPAK_INDEX_TOKEN`, organisation secrets
  this repository already sees. Here, `lifafa-upstream-sync.yml` falls back
  to `github.token` without `UPSTREAM_SYNC_TOKEN`, and the Pages job needs
  `LIFAFA_GPG_PRIVATE_KEY` and `LIFAFA_PAGES_DEPLOY_KEY` (a write deploy key
  on tuna-os/lifafa), neither set yet. Decided 2026-12-17: Lifafa releases
  go out without them, and the Pages job is gone. A `lifafa-v*` tag ships the
  release bundles and the GHCR image only; installs from
  tuna-os.github.io/lifafa stay on the last release published there. The
  `lifafa-release` and `lifafa-dry-run` environments are no longer used.
- [ ] GHCR package permissions: this repository's workflows can push to
  `ghcr.io/tuna-os/mandelbrot` (and to Lifafa's package if it moves to OCI).
  Each existing package's settings, "Manage Actions access", must list
  tuna-os/gtk-office-suite with Write; GitHub has no API for it. The suite's
  own packages need it too: v2.1.38 passed the soak and the display matrix
  and then failed to publish with `denied: permission_denied: write_package`
  on `ghcr.io/tuna-os/decks` and `ghcr.io/tuna-os/tables` (run 43613993772,
  attempt 2), so grant `letters`, `tables`, `decks` and `mandelbrot`.
  `ghcr.io/tuna-os/lifafa` does not exist yet; the first push from here
  creates it with this repository's access.
  Mandelbrot's release no longer waits on this grant (#2294): it ships as
  GitHub Release downloads, and the grant is only needed to push its images
  again.
- [x] The two SDK submodules stay where they are; check that this
  repository's checkouts can fetch them (they are public today). The import
  had left out their gitlinks, so no checkout had them; #2254 pins them at
  the commits tuna-os/lifafa releases from, and `lifafa-flatpak.yml` now
  builds both architectures (run 43637144330).

## 4. Identity, links and documents

- [x] Lifafa's links. The source keeps Hylki's homepage, bug tracker and
  source, and `fork/rebrand.sh` rewrites them at build time, in the
  metainfo, About and the welcome page. They now point at this repository:
  its issues as the bug tracker, `lifafa/` as the source, and the metainfo
  screenshots at `lifafa/data/repo/`. Before this they named tuna-os/lifafa.
- [x] Mandelbrot's metainfo, About and `SECURITY.md` (advisories at
  tuna-os/mandelbrot) pointed at this repository. Before this they named
  upstream Fractal's homepage and tracker, so About's "Report an Issue" sent
  Mandelbrot's bugs to Fractal. The homepage is also the OAuth client URI
  homeservers show at sign-in.
- [x] `lifafa/fork/MAINTAINING.md`, `lifafa/fork/README.md`,
  `lifafa/fork/HELPERS.md`, `mandelbrot/README.md`, `mandelbrot/RELEASING.md`,
  `mandelbrot/AGENTS.md`, `mandelbrot/CONTRIBUTING.md` and
  `mandelbrot/docs/DEVELOPMENT.md` rewritten for this repository (where the
  code lives, how a release is cut, where to report). `lifafa/README.md` is
  upstream Hylki's README and stays as upstream wrote it, so the upstream
  sync never conflicts on it; Lifafa's own front page is `lifafa/fork/README.md`.
- [x] The stale note at the top of `.github/workflows/lifafa.yml` and the root
  `Cargo.toml` (Lifafa "gtk4 0.9") corrected: Lifafa is on gtk4 0.11 now, and
  `renovate.json`'s Lifafa toolkit rule says why it still moves only by hand.
  Whether it can then join the root workspace is a separate question.
- [x] The suite README says where each app is released from ("Where each app
  is released from": workflow, tag pattern and channel per app, and that
  Mandelbrot and Lifafa ship from here from their first tag here);
  `docs/INTEGRATION-PLAN.md`'s C3 row covers the office apps' releases.

## 5. Upstream tracking

- [x] Lifafa: a workflow here that brings upstream into `lifafa/` and opens a
  pull request, replacing `upstream-sync`: `.github/workflows/lifafa-upstream-sync.yml`
  runs `lifafa/fork/sync-upstream.sh`. Lifafa was imported squashed, so
  `git subtree` has no common history to merge from; the script applies
  upstream's own diff since `lifafa/fork/UPSTREAM_BASE` (hyprlab/hylki
  `b5650f58`, the upstream commit the import was built on) three-way, and
  leaves conflict markers where the fork changed the same lines.
- [x] One upstream merge done this way end to end before the switch. A dry
  run on 2026-11-13 (98 upstream commits, to `a86e1282`) changed 296 files
  and left 36 conflicting hunks in 23, most where this repository reworked
  Lifafa (the in-tree relm, gtk4 0.11, A2); resolving them and the build is
  its own pull request. tuna-os/lifafa also has three fork fixes since the
  import to carry (`66f86c48`, `dd0ddadd`, `76d5bc62`).
  Done in #2213: hyprlab/hylki to `1c86b250`, 307 files, the conflicts
  resolved there and built and tested by `lifafa.yml`, with the three fork
  fixes carried.
- [x] Lifafa: sending fixes upstream (MAINTAINING.md's first rule) still
  works from a monorepo: a branch of hyprlab/hylki with the change applied,
  not a branch of this repository. Write the steps down. (`lifafa/fork/MAINTAINING.md`,
  "Sending a change upstream": work in a hyprlab/hylki clone, carry a change
  made in `lifafa/` across with `git diff --relative=lifafa` and `git apply`,
  and ship it early as the identical change through a suite pull request.)
- [x] Mandelbrot: based on Fractal 14.3 (`fractal-14` @ `561b073e`), recorded in
  `mandelbrot/build-aux/UPSTREAM_BASE` with the history in
  `mandelbrot/docs/UPSTREAM.md`. Stable `fractal-N` releases are pulled in
  whole and `main` fixes one at a time. `mandelbrot/build-aux/sync-upstream.sh`
  used to `git merge` Fractal into the whole checkout, which in this
  repository would have put Fractal at the root; it now applies upstream's
  diff under `mandelbrot/` the way Lifafa's does. Both scripts leave out, and
  list, upstream edits to files the fork deleted or renamed, since one such
  file made `git apply` drop the whole sync (found running Mandelbrot's from
  14.2 to 14.3).

## 6. Issues, pull requests and security reports

- [x] Labels here for `lifafa` and `mandelbrot`.
- [ ] Open issues transferred here (GitHub's issue transfer keeps comments
  and links), or closed with a pointer. Open pull requests landed, closed,
  or re-opened here. Done for issues on 2026-11-14: tuna-os/lifafa #3, #4,
  #5, #8, #15, #16 and #17 are #2241-#2247 here, labelled `lifafa`, and
  tuna-os/mandelbrot #146, #162, #166, #171 and #253 are #2248-#2252,
  labelled `mandelbrot`. Left there on purpose: lifafa's own upstream-sync
  alerts (#20, closed 2026-11-19, and #26 since) and mandelbrot #14 (its
  Renovate dashboard), which close with their repositories. Still open: the
  pull requests lifafa #27 (a draft, opened 2026-11-20) and mandelbrot #238
  (ported here in #1976). Closed there since: lifafa #11 (merged 2026-11-18,
  see step 7) and mandelbrot #246 (closed without merging on 2026-11-20).
- [x] Private vulnerability reporting turned on here, and open advisories in
  either repository dealt with or moved: reporting is on here, and neither
  repository has an advisory in any state (checked 2026-11-14). The report
  that mandelbrot #253 (#2248 here) says is pending was never filed there;
  file it here.
- [x] Issue templates for the two apps added to `.github/ISSUE_TEMPLATE`: the
  bug report and feature request forms list Lifafa and Mandelbrot.

## 7. The switch

- [ ] Announce the date in both repositories' READMEs and pinned issues.
  Pinned: tuna-os/lifafa #21 and tuna-os/mandelbrot #254 (2026-11-13). README
  notices: tuna-os/lifafa #22 and tuna-os/mandelbrot #255.
- [ ] Last release from each standalone repository, its notes saying where
  the next one comes from.
- [ ] Lifafa: every security fix merged under `lifafa/` here is also on
  tuna-os/lifafa `main` before that last release is tagged there. Until
  step 2 is done that repository is the only place Lifafa is published
  from, so a fix made only here does not reach anyone who installed Lifafa.
  The list below of merges there covers changes moving to this repository.
  This one covers the other direction. Carried: #2341 (tuna-os/lifafa
  `7b120dc1`). Not carried, checked on 2026-12-02 against tuna-os/lifafa
  `7b120dc1`: #2288 (lettre 0.11.24; it has 0.11.22), #2298 (end-to-end
  encrypted Tuta and Proton mail kept from AI agents; it has no
  `src/cache/sealed.rs`) and #2433 (url 2.5.9 for RUSTSEC-2026-0592; it
  has 2.5.8). Add any security fix merged here later. Strike this box if
  Lifafa's next release comes from this repository instead.
- [ ] A notice at the top of each standalone README: "Development moved to
  tuna-os/gtk-office-suite (`lifafa/`, `mandelbrot/`)", with the issue and
  release links.
- [ ] The standalone repositories frozen, so nothing lands there that has to
  be made again here. A README notice does not stop Renovate: it kept
  opening and merging routine bumps in tuna-os/mandelbrot after the switch,
  each one a second copy of a change made here. tuna-os/mandelbrot's
  `renovate.json` extends `security:only-security-updates`, so it still gets
  vulnerability fixes for the releases it publishes until step 2 is done,
  and nothing else. What merged there after 2026-11-13, and where it is
  here: mandelbrot #257 (`matrixrtc/tests/call_membership.rs` tests,
  carried), #258 (replaced by #2259), #260 (#2292), #264 (#2290), #266
  (that repository's own `renovate.json` and `docs/DEVELOPMENT.md`, nothing
  to carry), #267 (#2293); lifafa #11 and #25 (its upstream sync pushes with
  a deploy key, nothing to carry: `lifafa-upstream-sync.yml` here opens a
  pull request instead), #19 (`fork-release.yml` fetches the cargo source
  generator from a pinned commit and checks its sha256; `lifafa-flatpak.yml`
  here pins a commit but has no sha256 check), #22 and #24 (that
  repository's notice from the step above), #28 (#2341). Anything merged
  there later is added to this list.

## 8. Archive

- [ ] tuna-os/mandelbrot archived, once its next release has gone out from
  here and installs update from it.
- [ ] tuna-os/lifafa archived, once its next release has gone out from here
  and existing installs update. If its GitHub Pages site still serves the
  update repository, archiving keeps the site up but nothing can publish to
  it: move the channel (step 0) first, or keep the repository unarchived
  and read-only by branch protection until the transition ends.
- [ ] Not archived: tuna-os/tuta-unofficial-sdk and
  tuna-os/proton-unofficial-sdk, which Lifafa still builds from.

## Afterwards

- [ ] Remove the fork-only notes that only made sense in a separate
  repository, and fold `lifafa/fork/` into the suite's own release
  documentation where it overlaps (`docs/RELEASE.md`).
- [ ] Revisit whether Lifafa and Mandelbrot can share the root workspace and
  `suite-common` (INTEGRATION-PLAN C1), now that they are maintained here.
