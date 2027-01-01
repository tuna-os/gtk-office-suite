# Releasing Mandelbrot

Mandelbrot is released from the suite's repository,
[tuna-os/gtk-office-suite](https://github.com/tuna-os/gtk-office-suite), where
its code lives in `mandelbrot/`. This differs from upstream Fractal: there is
no GitLab remote, and publishing does not go through a Flathub pull request.
A release is a GitHub Release for a `mandelbrot-v*` tag, carrying its downloads:
a `.flatpak` bundle and a `/app` tarball (for FlatPark) per architecture. The push of OCI images to
GHCR is off for now.
Mandelbrot keeps its own version; the suite's plain `v*` tags release Letters,
Tables and Decks and do not start this. Releases up to v14.x were cut in
tuna-os/mandelbrot with plain `v*` tags, and their GitHub Releases stay there.

## How a build reaches users

The suite's `.github/workflows/publish-mandelbrot.yml` runs when it is
asked to, with a `repository_dispatch` that names a `mandelbrot-v*` tag. That event always runs
`main`'s copy of the workflow; a tag push or a manual run would use the selected ref's copy, with
write credentials (#1690), so neither starts it. It refuses a tag whose commit is not on `main`
(`tools/release/release_ref.py`), and then:

1. builds `mandelbrot/org.tunaos.mandelbrot.json` with `flatpak-builder` once per architecture
   (`x86_64` and `aarch64`);
2. attaches a `.flatpak` bundle per architecture to the GitHub Release;
3. attaches the built `/app` tree per architecture, `mandelbrot-<arch>.tar.gz`, to the GitHub
   Release. FlatPark packages Mandelbrot from this file.

It pushes nothing to GHCR, because `ghcr.io/tuna-os/mandelbrot` does not yet grant this repository
write access (`docs/CUTOVER-LIFAFA-MANDELBROT.md`, step 3). The images' only consumer was the
`tuna-os` remote (`oci+https://tunaos.org/flatpak`), which is retired (#2819).

FlatPark's `org.tunaos.mandelbrot` entry delivers a release through `flatpak update`, once a
FlatPark tester has passed the pull request that moves its pin; users can
also install the `.flatpak` file from the release, as `README.md` says.

The `github-release` job writes the GitHub Release for the tag:

* the title is `Mandelbrot <version>`;
* the notes are the matching `<release>` entry of
  `mandelbrot/data/org.tunaos.mandelbrot.metainfo.xml.in.in`, converted to Markdown by
  `mandelbrot/build-aux/release-notes.py`, followed by install instructions;
* before the release leaves draft, the job fails unless it carries
  `org.tunaos.mandelbrot-<arch>.flatpak` and `mandelbrot-<arch>.tar.gz` for both `x86_64` and
  `aarch64`;
* releases whose metainfo `type` is not `stable` are marked as pre-releases;
* it is never this repository's `releases/latest`, which FlatPark's resolvers for Letters, Tables
  and Decks read: it is a draft until its downloads are attached, is then published with
  `--latest=false`, and the job's last step, `tools/release/keep_suite_latest.sh`, checks that
  `latest` is still a `v*` release. Mandelbrot's FlatPark resolver picks the newest
  `mandelbrot-v*` release instead.

`app-autorelease.yml` sends the request for the tags it makes. For any other tag, send it by hand:

```sh
gh api repos/tuna-os/gtk-office-suite/dispatches \
  -f event_type=publish-mandelbrot -f 'client_payload[tag]=mandelbrot-vMAJOR.MINOR.PATCH'
```

It never creates a tag.

Mandelbrot's release waits on its own CI (`mandelbrot.yml`), not on the suite's soak, which has no
Mandelbrot journeys yet.

## Before making a new release

* Update dependencies (crates or system libraries) and migrate from deprecated APIs.
* Make sure `mandelbrot/org.tunaos.mandelbrot.json` targets the runtime version this release
  should ship against (see `runtime-version` in that file; `publish-mandelbrot.yml` builds it in
  the matching `flatpak-github-actions` image).
* Check that `main` is green in the suite's
  [Mandelbrot workflow](https://github.com/tuna-os/gtk-office-suite/actions/workflows/mandelbrot.yml):
  the MatrixRTC engine's Clippy and tests (the `matrixrtc/` suite ported from matrix-js-sdk,
  including the Element Call scenarios) and the Flatpak build. A read-only manual run of
  `mandelbrot.yml` checks the Flatpak build of both architectures;
  `publish-mandelbrot.yml` always publishes, and only a `mandelbrot-v*` tag.
* For releases that change calling, also run the live-stack MatrixRTC harness locally as
  described in `tests/e2e/README.md`. Its workflow was not imported into the suite; its state was
  tracked in [tuna-os/mandelbrot#66](https://github.com/tuna-os/mandelbrot/issues/66). Record in
  the release pull request whether it ran.
* Build and install the release commit's Flatpak (`docs/DEVELOPMENT.md`) and smoke-test login,
  a room, and (if calling changed) a call.

## Making a release

1. Bump the version:
   * `mandelbrot/meson.build`: update `version` in `project()` and `major_version` (and
     `pre_release_version` for a beta/pre-release; leave it empty for stable).
   * `mandelbrot/Cargo.toml`: update `version` to match, using semver.

2. Update `mandelbrot/data/org.tunaos.mandelbrot.metainfo.xml.in.in`: add a new `release` entry
   at the top of `releases`, with `version` equal to the tag without its `mandelbrot-v` (tag
   `mandelbrot-v14.3.0` → `14.3.0`),
   today's `date`, `type="stable"` (or `development` for a pre-release), and a user-facing
   `description`. This text becomes both the app's release notes and the GitHub Release notes;
   the `github-release` job fails if the entry is missing. Preview the notes with:

   ```sh
   python3 mandelbrot/build-aux/release-notes.py notes 14.3.0 mandelbrot-v14.3.0
   ```

3. Commit these version-bump changes and get them merged to the suite's `main` through a pull
   request.

4. Nothing to tag: the suite's `.github/workflows/app-autorelease.yml` does it. Every day at
   09:17 UTC it checks whether `mandelbrot/Cargo.toml` on `main` names a version newer than the
   last `mandelbrot-v*` tag, or there is no such tag yet (the first release is automatic too).
   If so, it takes the newest commit of that version whose Mandelbrot workflow push run passed,
   tags it `mandelbrot-vMAJOR.MINOR.PATCH` and asks `publish-mandelbrot.yml` to publish it
   (`tools/release/app_release.py`). It looks back over at most 30 commits that changed what the
   workflow tests, passes over runs that are missing, unfinished or cancelled, and releases
   nothing if it meets a failed one first. A version with no metainfo `<release>` entry at the
   commit that passed fails that run and is not tagged.

   The workflow's token may not tag a commit whose `.github/workflows/` differs from `main`'s. If
   the commit that passed does, the tag goes on a later commit where they match and the files the
   workflow tests are unchanged; when the newest Mandelbrot commit passed, that is `main`'s head.
   If there is no such commit, nothing is tagged and the run's log names the commit that passed.
   A later run can release a newer commit, or you can tag that one by hand, as below.

   To release by hand, tag a commit on `main` whose Mandelbrot workflow run passed, push the
   tag, and send the request above. Pushing the tag alone publishes nothing:

   ```sh
   git tag mandelbrot-vMAJOR.MINOR.PATCH <commit>
   git push origin mandelbrot-vMAJOR.MINOR.PATCH
   ```

   The tag must start with `mandelbrot-v`: `publish-mandelbrot.yml` refuses any other name.

5. Watch the **Publish Mandelbrot** run for the tag. When it finishes, the suite's
   [Releases page](https://github.com/tuna-os/gtk-office-suite/releases) shows the new release
   with the `.flatpak` bundles and the `/app` tarballs for both architectures.

## Recovery

* **A build or publish job failed** (for example a transient CI failure): re-run the failed jobs
  of the tag's run from the Actions page. Re-running publishes the same tag again and the
  `github-release` job updates the existing release instead of failing.

* **Only the `github-release` job failed**: re-run just that job. It takes the downloads from the
  run's build artifacts, which are kept for 7 days, so nothing is rebuilt.

* **The release notes are wrong**: fix the metainfo entry on `main` for future builds, and edit
  the text of the existing GitHub Release by hand (the tag cannot change). A later re-run of the
  job for that tag would overwrite manual edits with the metainfo text of the `main` commit it ran on.

* **A tag was published without a GitHub Release** (such as tags from before the
  `github-release` job existed): create it by hand from an up-to-date `main` checkout — the
  metainfo keeps the entries of past releases. Write the notes and create the release:

  ```sh
  python3 mandelbrot/build-aux/release-notes.py notes X.Y.Z mandelbrot-vX.Y.Z > notes.md
  gh release create mandelbrot-vX.Y.Z --verify-tag --title "Mandelbrot X.Y.Z" \
    --notes-file notes.md --latest=false
  ```

  The notes send users to FlatPark, which packages only a release carrying both
  `mandelbrot-<arch>.tar.gz` files, and offer the `.flatpak` files, so attach all four.
  FlatPark takes the most recently published release, not the highest version: when a newer
  release exists, add `--prerelease` to the command above, or FlatPark goes back to this one.

* **A release is broken and users must go back**: mark the broken GitHub Release as a pre-release,
  so the newest `mandelbrot-v*` release that is not one is the last good version, and fix forward
  with a new tag. Do not delete the broken release or re-run the publish workflow on its tag or an
  older one: FlatPark downloads its pinned release's tarball at install time and checks its
  sha256, and a re-run moves no installed copy.
  * **Installed from FlatPark**: FlatPark's resolver skips pre-releases, so its next update run
    (twice daily) proposes the last good release, in a pull request that waits for a tester.
    Ask on [flatpark/flatpark](https://github.com/flatpark/flatpark) for it to be tested and
    merged; after that `flatpak update` moves users back. If the broken release's own pin update
    is still unmerged, ask for that pull request to be closed instead. Users who cannot wait run
    `flatpak uninstall org.tunaos.mandelbrot` (their data stays) and install the good release's
    `.flatpak`, which does not update itself: once the fix is on FlatPark, they uninstall it and
    install from FlatPark again.
  * **Installed from the `.flatpak` file**: run `flatpak uninstall org.tunaos.mandelbrot` (their
    data stays) and install the good release's `.flatpak`.

## Translations

Mandelbrot inherits Fractal's translations from the GNOME translation team on
[Damned Lies](https://l10n.gnome.org/module/fractal/) — see `po/*.po`. This fork does not run its
own translation-branch sync; `README.md`'s Contributing → Translations section has the current
pointer to where translators should work.
