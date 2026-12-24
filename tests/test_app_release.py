"""Automatic releases of Lifafa and Mandelbrot (app-autorelease.yml,
tools/release/app_release.py).

Each app is tagged when what it ships changed (Lifafa) or its version was
raised (Mandelbrot, its first version included; Lifafa never before its first
hand-made tag), and only once its own CI passed on everything the tagged head ships.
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

    def test_the_first_version_is_tagged_on_the_head_once_ci_passed(self):
        tested = self.touch("mandelbrot/main.rs")
        head = self.touch("letters/main.rs")
        self.assertEqual(self.plan("mandelbrot"), ("mandelbrot-v14.3.0", head))
        self.assertEqual(self.asked, [("mandelbrot.yml", tested)])

    def test_the_first_version_waits_for_ci(self):
        head = self.touch("mandelbrot/main.rs")
        for state in ("failure", "in_progress", None):
            self.ci[head] = state
            reason = self.skip("mandelbrot")
            self.assertFalse(reason.error)
            self.assertIn("waits for it to pass", str(reason))

    def test_a_first_version_without_release_notes_is_an_error(self):
        self.commit("drop the notes", **{METAINFO: "<releases/>\n"})
        reason = self.skip("mandelbrot")
        self.assertTrue(reason.error)
        self.assertIn("<release> entry", str(reason))

    def test_changes_without_a_version_bump_are_not_released(self):
        self.git("tag", "mandelbrot-v14.3.0")
        self.touch("mandelbrot/main.rs")
        self.assertIn("exists", str(self.skip("mandelbrot")))

    def test_a_raised_version_is_tagged_on_the_head(self):
        self.git("tag", "mandelbrot-v14.3.0")
        tested = self.bump("14.4.0")
        head = self.touch("letters/main.rs")
        self.assertEqual(self.plan("mandelbrot"), ("mandelbrot-v14.4.0", head))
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

    def test_digests_are_listed_when_given(self):
        notes = self.notes("x86_64=sha256:0", "aarch64=sha256:1")
        self.assertIn("## OCI images", notes)
        self.assertIn("`ghcr.io/tuna-os/mandelbrot:mandelbrot-v14.3.0-aarch64`", notes)
        self.assertIn("`ghcr.io/tuna-os/mandelbrot@sha256:0`", notes)

    def test_name_the_bundle_the_publish_workflow_attaches(self):
        # The reusable workflow names each bundle <app-id>-<arch>.flatpak.
        inputs = workflow("publish-mandelbrot.yml")["jobs"]["publish"]["with"]
        self.assertIs(inputs["attach-bundles"], True)
        self.assertIn(f"./{inputs['app-id']}-$(uname -m).flatpak", self.notes())

    def test_say_how_to_leave_the_retired_remote(self):
        self.assertIn("flatpak uninstall org.tunaos.mandelbrot", self.notes())


class MandelbrotPublishWorkflow(unittest.TestCase):
    def test_ships_downloads_without_the_registry_push(self):
        job = workflow("publish-mandelbrot.yml")["jobs"]["publish"]
        self.assertIs(job["with"]["publish"], False)
        self.assertIs(job["with"]["attach-bundles"], True)
        # The called workflow's skipped publish job still declares it, and
        # GitHub refuses to start a run whose caller grants less.
        self.assertEqual(job["permissions"]["packages"], "write")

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
    """The documents describe a release of downloads: no registry, no remote."""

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

    def test_publish_workflows_start_on_the_tags_it_pushes(self):
        include = {e["app"]: e["publish"] for e in self.job["strategy"]["matrix"]["include"]}
        self.assertEqual(set(include), set(app_release.APPS))
        for name, publish in include.items():
            self.assertEqual(publish, app_release.APPS[name]["publish"])
            triggers = workflow(publish)["triggers"]
            self.assertEqual(triggers["push"]["tags"], [app_release.APPS[name]["prefix"] + "*"])

    def test_publish_workflows_take_the_dispatch_it_sends(self):
        # A tag pushed with GITHUB_TOKEN starts no workflow, so without this
        # trigger the tag is created and nothing is published (#1690).
        step = next(s for s in self.job["steps"] if "gh workflow run" in s.get("run", ""))
        self.assertIn('gh workflow run "$PUBLISH" --ref "$TAG" -f publish=true', step["run"])
        for name, app in app_release.APPS.items():
            with self.subTest(app=name):
                flow = workflow(app["publish"])
                self.assertIn("workflow_dispatch", flow["triggers"])
                choice = flow["triggers"]["workflow_dispatch"]["inputs"]["publish"]
                self.assertEqual(choice["type"], "boolean")
                self.assertIs(choice["default"], False)
                self.assertIn(app["prefix"] + "* tag", choice["description"])
                # `publish` decides every job that can write: a dispatch
                # without it changes neither the images nor the release.
                writers = [
                    job for job in flow["jobs"].values()
                    if "write" in (job.get("permissions") or {}).values()
                ]
                self.assertTrue(writers)
                for job in writers:
                    self.assertIn("inputs.publish", job["if"])
                    self.assertIn(f"startsWith(github.ref, 'refs/tags/{app['prefix']}')", job["if"])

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
