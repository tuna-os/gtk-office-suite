"""Automatic releases of Lifafa and Mandelbrot (app-autorelease.yml,
tools/release/app_release.py).

Each app is tagged when what it ships changed (Lifafa) or its version was
raised (Mandelbrot, its first version included; Lifafa never before its first
hand-made tag), and only once its own CI passed on what is tagged: Lifafa on
main's head, Mandelbrot on the newest commit of main that its CI passed, or a
later one with the same files where only that has main's workflow files.
"""

import os
import subprocess
import sys
import tempfile
import unittest

import yaml

REPO_ROOT = os.path.join(os.path.dirname(__file__), "..")
sys.path.insert(0, os.path.join(REPO_ROOT, "tools", "release"))

import app_release  # noqa: E402

WORKFLOWS = os.path.join(REPO_ROOT, ".github", "workflows")

METAINFO = "mandelbrot/data/org.tunaos.mandelbrot.metainfo.xml.in.in"


def workflow(name):
    with open(os.path.join(WORKFLOWS, name), encoding="utf-8") as handle:
        body = yaml.safe_load(handle)
    # PyYAML reads the bare key `on` as True.
    body["triggers"] = body.pop(True, body.pop("on", {}))
    return body


class Repo(unittest.TestCase):
    """A scratch repository holding both apps; the tests run inside it."""

    def setUp(self):
        self.old = os.getcwd()
        self.dir = tempfile.TemporaryDirectory()
        os.chdir(self.dir.name)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "t")
        self.git("config", "user.email", "t@example.invalid")
        self.git("config", "commit.gpgsign", "false")
        self.git("config", "tag.gpgsign", "false")
        self.write("lifafa/Cargo.toml", self.cargo("2.0.0"))
        self.write("mandelbrot/Cargo.toml", self.cargo("14.3.0"))
        self.write(METAINFO, '<release version="14.3.0" type="stable"/>\n')
        self.write("suite-common/lib.rs", "")
        self.write("letters/main.rs", "")
        self.commit("start")
        # The CI run each test sees, by commit.
        self.ci = {}
        self.asked = []

    def tearDown(self):
        os.chdir(self.old)
        self.dir.cleanup()

    def git(self, *args):
        return subprocess.run(["git", *args], check=True, capture_output=True,
                              text=True).stdout.strip()

    @staticmethod
    def cargo(version):
        return f'[package]\nname = "app"\nversion = "{version}"\n\n[dependencies.x]\nversion = "0.20"\n'

    def write(self, path, text):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as handle:
            handle.write(text)

    def commit(self, message, **files):
        for path, text in files.items():
            self.write(path, text)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)
        return self.git("rev-parse", "HEAD")

    def touch(self, path):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "a", encoding="utf-8") as handle:
            handle.write("x\n")
        return self.commit(f"change {path}")

    def conclusion(self, repo, workflow_file, sha):
        self.asked.append((workflow_file, sha))
        return self.ci.get(sha, "success")

    def plan(self, app):
        return app_release.plan(app, "HEAD", "o/r", conclusion=self.conclusion)

    def skip(self, app):
        with self.assertRaises(app_release.Skip) as caught:
            self.plan(app)
        return caught.exception


class Lifafa(Repo):
    def test_nothing_before_the_first_hand_made_tag(self):
        self.touch("lifafa/main.rs")
        self.assertIn("first release is tagged by hand", str(self.skip("lifafa")))

    def test_a_change_to_lifafa_is_the_next_fork_release_of_its_version(self):
        self.git("tag", "lifafa-v2.0.0-tuna1")
        self.assertIn("has not changed", str(self.skip("lifafa")))
        head = self.touch("lifafa/main.rs")
        self.assertEqual(self.plan("lifafa"), ("lifafa-v2.0.0-tuna2", head))

    def test_the_count_goes_past_nine(self):
        self.git("tag", "lifafa-v2.0.0-tuna9")
        self.git("tag", "lifafa-v2.0.0-tuna10")
        self.touch("lifafa/main.rs")
        self.assertEqual(self.plan("lifafa")[0], "lifafa-v2.0.0-tuna11")

    def test_a_new_upstream_version_starts_the_count_again(self):
        self.git("tag", "lifafa-v2.0.0-tuna3")
        self.commit("rebase", **{"lifafa/Cargo.toml": self.cargo("2.1.0")})
        self.assertEqual(self.plan("lifafa")[0], "lifafa-v2.1.0-tuna1")

    def test_shared_crates_alone_do_not_make_a_release(self):
        self.git("tag", "lifafa-v2.0.0-tuna1")
        self.touch("suite-common/lib.rs")
        self.assertIn("has not changed", str(self.skip("lifafa")))

    def test_its_prose_alone_does_not_make_a_release(self):
        self.git("tag", "lifafa-v2.0.0-tuna1")
        self.touch("lifafa/fork/MAINTAINING.md")
        self.assertIn("has not changed", str(self.skip("lifafa")))

    def test_ci_is_read_where_the_head_last_changed_what_it_tests(self):
        self.git("tag", "lifafa-v2.0.0-tuna1")
        self.touch("lifafa/main.rs")
        tested = self.touch("suite-common/lib.rs")
        head = self.touch("letters/main.rs")
        self.assertEqual(self.plan("lifafa"), ("lifafa-v2.0.0-tuna2", head))
        self.assertEqual(self.asked, [("lifafa.yml", tested)])

    def test_waits_for_ci_that_failed_or_has_not_finished(self):
        self.git("tag", "lifafa-v2.0.0-tuna1")
        head = self.touch("lifafa/main.rs")
        for state in ("failure", "in_progress", None):
            self.ci[head] = state
            reason = self.skip("lifafa")
            self.assertFalse(reason.error)
            self.assertIn("waits for it to pass", str(reason))


class Mandelbrot(Repo):
    def bump(self, version, entry=True):
        files = {"mandelbrot/Cargo.toml": self.cargo(version)}
        if entry:
            files[METAINFO] = (f'<release version="{version}" type="stable"/>\n'
                               '<release version="14.3.0" type="stable"/>\n')
        return self.commit(f"release(mandelbrot): {version}", **files)

    def test_the_first_version_is_tagged_on_the_commit_ci_passed(self):
        tested = self.touch("mandelbrot/main.rs")
        self.touch("letters/main.rs")
        self.assertEqual(self.plan("mandelbrot"), ("mandelbrot-v14.3.0", tested))
        self.assertEqual(self.asked, [("mandelbrot.yml", tested)])

    def test_an_unfinished_newest_run_releases_the_older_green_commit(self):
        green = self.touch("mandelbrot/main.rs")
        newest = self.touch("mandelbrot/main.rs")
        for state in (None, "queued", "pending", "waiting", "requested", "in_progress",
                      "cancelled"):
            with self.subTest(state=state):
                self.ci[newest] = state
                self.assertEqual(self.plan("mandelbrot"), ("mandelbrot-v14.3.0", green))

    def test_a_failure_newer_than_a_green_run_releases_nothing(self):
        self.touch("mandelbrot/main.rs")
        failed = self.touch("mandelbrot/main.rs")
        newest = self.touch("mandelbrot/main.rs")
        self.ci[newest] = "in_progress"
        for state in ("failure", "timed_out", "startup_failure", "action_required"):
            with self.subTest(state=state):
                self.ci[failed] = state
                self.asked = []
                reason = self.skip("mandelbrot")
                self.assertFalse(reason.error)
                self.assertIn(f"{failed[:12]} is {state}", str(reason))
                self.assertEqual([sha for _, sha in self.asked], [newest, failed])

    def test_it_does_not_walk_back_to_the_older_version(self):
        self.git("tag", "mandelbrot-v14.3.0")
        older = self.touch("mandelbrot/main.rs")
        bumped = self.bump("14.4.0")
        self.ci[bumped] = "in_progress"
        reason = self.skip("mandelbrot")
        self.assertFalse(reason.error)
        self.assertIn("mandelbrot-v14.4.0 waits", str(reason))
        self.assertNotIn(older, [sha for _, sha in self.asked])

    def test_nothing_green_releases_nothing(self):
        for sha in (self.git("rev-parse", "HEAD"), self.touch("mandelbrot/main.rs")):
            self.ci[sha] = "cancelled"
        reason = self.skip("mandelbrot")
        self.assertFalse(reason.error)
        self.assertIn("waits for it to pass", str(reason))

    # GITHUB_TOKEN may not tag a commit whose workflow files differ from main's.
    OTHER = ".github/workflows/ci.yml"

    def test_a_workflow_change_after_the_green_commit_moves_the_tag_to_head(self):
        tested = self.touch("mandelbrot/main.rs")
        self.touch(self.OTHER)
        head = self.touch("letters/main.rs")
        self.assertEqual(self.plan("mandelbrot"), ("mandelbrot-v14.3.0", head))
        self.assertEqual(self.asked, [("mandelbrot.yml", tested)])

    def test_a_removed_workflow_counts_as_a_difference(self):
        self.touch(self.OTHER)
        self.touch("mandelbrot/main.rs")
        os.remove(self.OTHER)
        head = self.commit("drop a workflow")
        self.assertEqual(self.plan("mandelbrot"), ("mandelbrot-v14.3.0", head))

    def test_an_older_green_commit_gets_the_tag_on_a_taggable_successor(self):
        self.touch("mandelbrot/main.rs")
        self.touch(self.OTHER)
        same_app = self.touch("letters/main.rs")
        newest = self.touch("mandelbrot/main.rs")
        self.touch("letters/main.rs")
        self.ci[newest] = "in_progress"
        self.assertEqual(self.plan("mandelbrot"), ("mandelbrot-v14.3.0", same_app))

    def test_no_taggable_commit_with_the_tested_files_is_a_clear_skip(self):
        for changed in (self.OTHER, ".github/workflows/mandelbrot.yml"):
            with self.subTest(changed=changed):
                green = self.touch("mandelbrot/main.rs")
                newest = self.touch("mandelbrot/main.rs")
                self.ci[newest] = "in_progress"
                if changed == self.OTHER:
                    self.touch(changed)
                else:
                    # Part of what the run tests, so a commit of its own to try.
                    self.ci[self.touch(changed)] = "queued"
                reason = self.skip("mandelbrot")
                self.assertFalse(reason.error)
                self.assertIn(green[:12], str(reason))
                self.assertIn("workflow files differ from main's", str(reason))

    def test_it_looks_no_further_than_thirty_commits(self):
        for _ in range(30):
            self.ci[self.touch("mandelbrot/main.rs")] = None
        self.assertIn("waits for it to pass", str(self.skip("mandelbrot")))
        self.assertEqual(len(self.asked), 30)

    def test_a_first_version_without_release_notes_is_an_error(self):
        self.commit("drop the notes", **{METAINFO: "<releases/>\n"})
        reason = self.skip("mandelbrot")
        self.assertTrue(reason.error)
        self.assertIn("<release> entry", str(reason))

    def test_changes_without_a_version_bump_are_not_released(self):
        self.git("tag", "mandelbrot-v14.3.0")
        self.touch("mandelbrot/main.rs")
        self.assertIn("exists", str(self.skip("mandelbrot")))

    def test_a_raised_version_is_tagged_where_ci_passed(self):
        self.git("tag", "mandelbrot-v14.3.0")
        tested = self.bump("14.4.0")
        self.touch("letters/main.rs")
        self.assertEqual(self.plan("mandelbrot"), ("mandelbrot-v14.4.0", tested))
        self.assertEqual(self.asked, [("mandelbrot.yml", tested)])

    def test_a_version_without_release_notes_is_an_error(self):
        self.git("tag", "mandelbrot-v14.3.0")
        self.bump("14.4.0", entry=False)
        reason = self.skip("mandelbrot")
        self.assertTrue(reason.error)
        self.assertIn("<release> entry", str(reason))

    def test_an_older_version_is_not_released(self):
        self.git("tag", "mandelbrot-v14.10.0")
        self.bump("14.9.0")
        self.assertIn("not newer", str(self.skip("mandelbrot")))


class MandelbrotReleaseNotes(unittest.TestCase):
    """What mandelbrot/build-aux/release-notes.py tells people to install."""

    def notes(self, *digests):
        return subprocess.run(
            [sys.executable, os.path.join(REPO_ROOT, "mandelbrot/build-aux/release-notes.py"),
             "notes", "14.3.0", "mandelbrot-v14.3.0", *digests],
            check=True, capture_output=True, text=True).stdout

    def test_without_digests_there_is_no_oci_section(self):
        notes = self.notes()
        self.assertNotIn("OCI images", notes)
        self.assertNotIn("ghcr.io", notes)
        self.assertIn("## Install", notes)
        self.assertIn("flatpak install --user", notes)

    def test_installs_from_flatpark(self):
        notes = self.notes()
        self.assertIn("flatpak install flatpark org.tunaos.mandelbrot", notes)
        self.assertNotIn("not on FlatPark", notes)

    def test_digests_are_listed_when_given(self):
        notes = self.notes("x86_64=sha256:0", "aarch64=sha256:1")
        self.assertIn("## OCI images", notes)
        self.assertIn("`ghcr.io/tuna-os/mandelbrot:mandelbrot-v14.3.0-aarch64`", notes)
        self.assertIn("`ghcr.io/tuna-os/mandelbrot@sha256:0`", notes)

    def test_name_the_bundle_the_publish_workflow_attaches(self):
        build = workflow("publish-mandelbrot.yml")["jobs"]["build"]
        bundle = next(s["with"]["bundle"] for s in build["steps"] if "bundle" in s.get("with", {}))
        self.assertEqual(bundle, "org.tunaos.mandelbrot-${{ matrix.arch }}.flatpak")
        self.assertIn("./org.tunaos.mandelbrot-$(uname -m).flatpak", self.notes())

    def test_say_how_to_leave_the_retired_remote(self):
        self.assertIn("flatpak uninstall org.tunaos.mandelbrot", self.notes())


class MandelbrotPublishWorkflow(unittest.TestCase):
    def test_ships_downloads_without_the_registry_push(self):
        flow = workflow("publish-mandelbrot.yml")
        for name, job in flow["jobs"].items():
            with self.subTest(job=name):
                permissions = job.get("permissions", flow["permissions"])
                self.assertNotEqual(permissions.get("packages"), "write")
                self.assertNotIn("uses", job)
                self.assertNotIn("skopeo", yaml.safe_dump(job))

    def test_the_downloads_are_checked_before_the_release_leaves_draft(self):
        steps = workflow("publish-mandelbrot.yml")["jobs"]["github-release"]["steps"]
        script = "\n".join(s.get("run", "") for s in steps)
        check = script.index("--json assets")
        self.assertLess(script.index("gh release upload"), check)
        self.assertLess(check, script.index("--draft=false"))

    def release_assets_check(self, assets):
        """Run the release job's asset check against a fake `gh`."""
        steps = workflow("publish-mandelbrot.yml")["jobs"]["github-release"]["steps"]
        script = next(s["run"] for s in steps if "--json assets" in s.get("run", ""))
        with tempfile.TemporaryDirectory() as tmp:
            gh = os.path.join(tmp, "gh")
            with open(gh, "w", encoding="utf-8") as handle:
                handle.write('#!/bin/sh\nprintf "%s\\n" $ASSETS\n')
            os.chmod(gh, 0o755)
            env = dict(os.environ, PATH=tmp + os.pathsep + os.environ["PATH"],
                       TAG="mandelbrot-v14.3.0", ASSETS=" ".join(assets))
            return subprocess.run(["bash", "-c", script], env=env,
                                  capture_output=True, text=True)

    def test_a_release_needs_every_download_of_both_architectures(self):
        assets = [name for arch in ("x86_64", "aarch64")
                  for name in (f"org.tunaos.mandelbrot-{arch}.flatpak",
                               f"mandelbrot-{arch}.tar.gz")]
        self.assertEqual(self.release_assets_check(assets).returncode, 0)
        for missing in assets:
            with self.subTest(missing=missing):
                # The checksum file must not stand in for the tarball.
                others = [a for a in assets if a != missing] + [missing + ".sha256"]
                result = self.release_assets_check(others)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(f"::error::mandelbrot-v14.3.0 has no {missing}",
                              result.stdout)


class MandelbrotReleaseDocs(unittest.TestCase):
    """The documents describe a release of downloads, which FlatPark repackages; no registry."""

    def read(self, path):
        with open(os.path.join(REPO_ROOT, path)) as f:
            return " ".join(f.read().split())

    def test_rollback_installs_an_older_release_instead_of_republishing(self):
        runbook = self.read("mandelbrot/runbooks/matrixrtc-operations.md")
        rollback = runbook.split("### Release Rollback Procedure")[1].split(" ## ")[0]
        self.assertNotIn("re-publish", rollback)
        self.assertIn("pre-release", rollback)
        self.assertIn("last good", rollback)

    def test_users_are_pointed_past_a_pre_release(self):
        for path in ("README.md", "mandelbrot/README.md", "mandelbrot/SECURITY.md"):
            with self.subTest(path=path):
                text = self.read(path)
                self.assertIn("`mandelbrot-v*`", text)
                self.assertIn("not marked **Pre-release**", text)

    def test_the_suite_readme_installs_from_the_release(self):
        text = self.read("README.md")
        self.assertNotIn("Mandelbrot has no remote to install from yet. Build", text)
        self.assertIn("./org.tunaos.mandelbrot-$(uname -m).flatpak", text)
        self.assertIn("lack security fixes", text)

    def test_users_are_pointed_to_flatpark(self):
        for path in ("README.md", "mandelbrot/README.md"):
            with self.subTest(path=path):
                self.assertIn("org.tunaos.mandelbrot", self.read(path))
                self.assertRegex(self.read(path),
                                 r"flatpak install (--user )?flatpark [^`]*org\.tunaos\.mandelbrot")
        stale = (r"Mandelbrot (is|are) not on [^.]{0,40}FlatPark",
                 r"`flatpak update` does not deliver",
                 r"no remote delivers it",
                 r"`org\.tunaos\.mandelbrot` as GitHub Release downloads",
                 r"Mandelbrot \| `\.flatpak` downloads")
        for path in ("README.md", "mandelbrot/README.md", "mandelbrot/RELEASING.md",
                     "mandelbrot/SECURITY.md", "mandelbrot/docs/PRIVACY.md",
                     "mandelbrot/MANDELBROT.md", "mandelbrot/ROADMAP.md",
                     "mandelbrot/runbooks/matrixrtc-operations.md",
                     "docs/CUTOVER-LIFAFA-MANDELBROT.md"):
            for phrase in stale:
                with self.subTest(path=path, phrase=phrase):
                    self.assertNotRegex(self.read(path), phrase)
        for path in ("mandelbrot/SECURITY.md", "mandelbrot/docs/PRIVACY.md",
                     "mandelbrot/MANDELBROT.md", "mandelbrot/ROADMAP.md"):
            with self.subTest(path=path):
                self.assertIn("FlatPark", self.read(path))

    def test_rollback_covers_installs_from_flatpark(self):
        runbook = self.read("mandelbrot/runbooks/matrixrtc-operations.md")
        releasing = self.read("mandelbrot/RELEASING.md")
        for name, text in (
                ("runbook", runbook.split("### Release Rollback Procedure")[1]),
                ("releasing", releasing.split("## Recovery")[1].split(" ## ")[0])):
            with self.subTest(name):
                self.assertIn("Installed from FlatPark", text)
                self.assertIn("Do not delete", text)
                self.assertNotIn("(or delete it)", text)
                self.assertNotIn("no publish moves users back", text)

    def test_the_roadmap_knows_about_the_releases_from_here(self):
        text = self.read("mandelbrot/ROADMAP.md")
        self.assertNotIn("No tag since", text)
        self.assertNotRegex(text, r"First (GitHub Release|Releases-page artifact)[^⬜✅]*⬜")


class LifafaRepositoryDocs(unittest.TestCase):
    """tuna-os/lifafa is archived: nothing publishes to its Pages repository."""

    read = MandelbrotReleaseDocs.read

    def test_nothing_says_the_pages_repository_still_updates(self):
        for path, phrase in (
                ("README.md", "which `flatpak update` follows: ```bash flatpak install --user "
                              "https://tuna-os.github.io/lifafa/"),
                ("README.md", "tuna-os/lifafa/releases/latest"),
                ("lifafa/fork/README.md", "`flatpak update` follows every release"),
                ("lifafa/fork/README.md", "name the Pages repository"),
                ("lifafa/fork/MAINTAINING.md", "keeps only the Pages Flatpak repository"),
                ("docs/CUTOVER-LIFAFA-MANDELBROT.md", "still publishes its signed"),
                ("docs/CUTOVER-LIFAFA-MANDELBROT.md", "keep the repository unarchived"),
                ("docs/CUTOVER-LIFAFA-MANDELBROT.md", "or keep publishing the Pages"),
                ("docs/CUTOVER-LIFAFA-MANDELBROT.md", "call to archive the standalone repositories"),
                ("docs/SUITE-INTEGRATION.md", "is still published from its standalone repository"),
                ("docs/LIFAFA-INTEGRATION.md", "the app is still published from")):
            with self.subTest(path=path, phrase=phrase):
                self.assertNotIn(phrase, self.read(path))

    def test_nothing_says_a_release_still_reaches_the_old_remote(self):
        stale = {
            "docs/CUTOVER-LIFAFA-MANDELBROT.md": "publish the way Mandelbrot does",
            "docs/SUITE-INTEGRATION.md": "Both are still published from their standalone",
            "mandelbrot/docs/PRIVACY.md": "new build to the TunaOS Flatpak remote",
            "mandelbrot/ROADMAP.md": "on the tuna-os remote",
            "mandelbrot/MANDELBROT.md": "on the tuna-os remote",
        }
        for path, phrase in stale.items():
            with self.subTest(path=path):
                self.assertNotIn(phrase, self.read(path))


class Workflow(unittest.TestCase):
    def setUp(self):
        self.flow = workflow("app-autorelease.yml")
        self.job = self.flow["jobs"]["release"]

    def test_ci_paths_are_the_ci_workflows_push_paths(self):
        for name, app in app_release.APPS.items():
            paths = workflow(app["ci"])["triggers"]["push"]["paths"]
            specs = [p[:-2] if p.endswith("/**") else p for p in paths]
            self.assertEqual(sorted(specs), sorted(app["ci_paths"]), name)

    def test_it_releases_every_app(self):
        self.assertEqual(set(self.job["strategy"]["matrix"]["app"]), set(app_release.APPS))

    def test_it_starts_each_app_s_publish(self):
        # A tag pushed with GITHUB_TOKEN starts no workflow, so without this
        # the tag is created and nothing is published (#1690).
        script = next(s["run"] for s in self.job["steps"] if "git/refs" in s.get("run", ""))
        # Lifafa's build runs on the tag, and holds no writes.
        self.assertIn('gh workflow run lifafa-flatpak.yml --ref "$TAG"', script)
        self.assertNotIn("publish=true", script)
        lifafa = workflow("lifafa-flatpak.yml")["triggers"]
        self.assertIn("workflow_dispatch", lifafa)
        self.assertEqual(lifafa["push"]["tags"], ["lifafa-v*"])
        # Mandelbrot's publish runs main's copy, with the tag as data.
        types = workflow("publish-mandelbrot.yml")["triggers"]["repository_dispatch"]["types"]
        self.assertEqual(len(types), 1)
        self.assertIn(
            f'-f event_type={types[0]} -f "client_payload[tag]=$TAG" '
            '-f "client_payload[sha]=$COMMIT"', script)

    def test_scheduled_only(self):
        # A dispatch could run this job's tag push from any branch.
        self.assertEqual(set(self.flow["triggers"]), {"schedule"})
        self.assertEqual(self.flow["permissions"], {"contents": "read"})
        self.assertEqual(self.job["permissions"], {"contents": "write", "actions": "write"})

    def test_checkout_keeps_no_credentials(self):
        checkout = self.job["steps"][0]
        self.assertTrue(checkout["uses"].startswith("actions/checkout@"))
        self.assertIs(checkout["with"]["persist-credentials"], False)

    def test_lifafa_tags_have_the_shape_its_publish_accepts(self):
        self.assertRegex("lifafa-v2.0.0-tuna12", app_release.LIFAFA_TAG)
        self.assertNotRegex("lifafa-v2.0.0", app_release.LIFAFA_TAG)


if __name__ == "__main__":
    unittest.main()
