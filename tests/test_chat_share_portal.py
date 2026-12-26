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


if __name__ == "__main__":
    unittest.main()
