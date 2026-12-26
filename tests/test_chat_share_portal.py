"""The host side of the Share to Chat sandbox check (#3279).

tests/flatpak/chat_share_portal.py needs Flatpak and a Documents portal, so
chat-share-flatpak.yml runs it. What it builds the stand-ins from is checked
here: a stand-in with the wrong id or permissions would prove nothing.
"""

import json
import sys
import unittest
from pathlib import Path

import yaml

REPO_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO_ROOT / "tests" / "flatpak"))

import chat_share_portal as check  # noqa: E402


class TheStandInsFollowTheManifests(unittest.TestCase):
    def test_each_takes_the_runtime_and_permissions_of_its_manifest(self):
        for app, path in check.MANIFESTS.items():
            with self.subTest(app=app):
                text = (REPO_ROOT / path).read_text()
                want = json.loads(text) if path.endswith(".json") else yaml.safe_load(text)
                self.assertEqual(check.manifest(app), (want["runtime-version"], want["finish-args"]))

    def test_every_app_that_may_talk_to_mandelbrot_has_a_sender(self):
        may_talk = f"--talk-name={check.MANDELBROT}"
        apps = {data["app-id"] for data in (json.loads(path.read_text())
                                            for path in (REPO_ROOT / "flatpak").glob("*.json"))
                if may_talk in data.get("finish-args", [])}
        # Lifafa's manifest is not there, and has upstream's id until the rebrand.
        self.assertIn(may_talk, check.manifest(check.LIFAFA)[1])
        self.assertEqual(set(check.SENDERS), apps | {check.LIFAFA})
        self.assertEqual(set(check.MANIFESTS), {*check.SENDERS, check.MANDELBROT})

    def test_lifafa_has_the_id_the_rebrand_gives_it(self):
        rebrand = (REPO_ROOT / "lifafa/fork/rebrand.sh").read_text()
        self.assertIn(f"\nAPP_ID={check.LIFAFA}\n", rebrand)

    def test_a_change_to_what_is_checked_starts_the_workflow(self):
        workflow = yaml.safe_load((REPO_ROOT / ".github/workflows/chat-share-flatpak.yml").read_text())
        # PyYAML reads the key `on` as True.
        for event in ("pull_request", "push"):
            paths = workflow[True][event]["paths"]
            # The rebrand keeps Lifafa's manifest under upstream's name.
            for path in [*check.MANIFESTS.values(), "tests/flatpak/chat_share_portal.py",
                         ".github/workflows/chat-share-flatpak.yml",
                         "lifafa/src/desktop/chat_share.rs", "suite-common*/**/chat_share.rs"]:
                self.assertIn(path, paths, event)

    def test_the_job_can_install_what_the_check_needs(self):
        workflow = yaml.safe_load((REPO_ROOT / ".github/workflows/chat-share-flatpak.yml").read_text())
        job = workflow["jobs"]["hand-over"]
        # The flatpak-github-actions images have no package manager and no
        # portal: the first run ended there with exit code 127.
        self.assertRegex(job["container"]["image"], r"^docker\.io/library/fedora:\d+@sha256:")
        install = next(step["run"] for step in job["steps"] if "dnf install" in step.get("run", ""))
        # Fedora's packages of flatpak, xdg-document-portal, dbus-run-session,
        # fusermount3, gdbus and python3.
        for package in ("flatpak", "xdg-desktop-portal", "dbus-daemon", "fuse3", "glib2", "python3"):
            self.assertIn(package, install.split())


if __name__ == "__main__":
    unittest.main()
