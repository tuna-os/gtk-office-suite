"""A fresh checkout keeps the times of files the target directory was built from.

scripts/restore_checkout_mtimes.py decides which workspace crates the cluster's
`test` run rebuilds (#3295). A time kept wrongly would test stale code, so the
cases here are mostly about the times it must not keep.
"""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import yaml

REPO_ROOT = Path(__file__).resolve().parent.parent
SCRIPT = REPO_ROOT / "scripts" / "restore_checkout_mtimes.py"
PIPELINE = REPO_ROOT / ".tekton" / "test.yaml"


class RestoreCheckoutMtimes(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.record = self.tmp / "record.json"
        self.runs = 0

    def run_on(self, files, previous=None):
        """Check `files` out afresh, run the script, return each path's time."""
        self.runs += 1
        root = self.tmp / f"checkout-{self.runs}"
        for name, text in files.items():
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        subprocess.run(
            [sys.executable, SCRIPT, "--root", root, "--previous", previous or self.record, "--record", self.record],
            check=True,
            capture_output=True,
        )
        return {str(p.relative_to(root)): p.lstat().st_mtime_ns for p in [root, *root.rglob("*")]}

    def test_unchanged_paths_keep_their_time_and_a_changed_file_does_not(self):
        first = self.run_on({"a/lib.rs": "a", "b/lib.rs": "b"})
        second = self.run_on({"a/lib.rs": "a", "b/lib.rs": "changed"})
        for name in (".", "a", "a/lib.rs", "b"):
            self.assertEqual(second[name], first[name], name)
        self.assertGreater(second["b/lib.rs"], first["b/lib.rs"])

    def test_a_file_back_at_older_content_is_new_again(self):
        # Another pull request built the slot in between, from other content.
        first = self.run_on({"lib.rs": "main"})
        other = self.run_on({"lib.rs": "another pull request"})
        third = self.run_on({"lib.rs": "main"})
        self.assertGreater(other["lib.rs"], first["lib.rs"])
        self.assertGreater(third["lib.rs"], other["lib.rs"])

    def test_a_file_that_was_absent_in_between_is_new_again(self):
        self.run_on({"lib.rs": "x", "gone.rs": "g"})
        between = self.run_on({"lib.rs": "x"})
        third = self.run_on({"lib.rs": "x", "gone.rs": "g"})
        self.assertGreater(third["gone.rs"], between["lib.rs"])

    def test_a_directory_is_new_when_a_name_in_it_comes_or_goes(self):
        first = self.run_on({"icons/a.svg": "a", "src/lib.rs": "x"})
        second = self.run_on({"icons/a.svg": "a", "icons/b.svg": "b", "src/lib.rs": "x"})
        third = self.run_on({"icons/a.svg": "a", "src/lib.rs": "x"})
        self.assertGreater(second["icons"], first["icons"])
        self.assertGreater(third["icons"], second["icons"])
        self.assertEqual(third["src"], first["src"])

    def test_without_a_usable_record_every_path_is_new(self):
        first = self.run_on({"lib.rs": "x"})
        broken = self.tmp / "broken.json"
        broken.write_text(self.record.read_text()[:20])
        for previous in (self.tmp / "missing.json", broken):
            again = self.run_on({"lib.rs": "x"}, previous=previous)
            self.assertGreater(again["lib.rs"], first["lib.rs"], previous.name)

    def test_the_target_directory_is_neither_recorded_nor_touched(self):
        root = self.tmp / "tree"
        (root / "slot").mkdir(parents=True)
        os.symlink("slot", root / "target")
        os.utime(root / "target", ns=(1, 1), follow_symlinks=False)
        subprocess.run(
            [sys.executable, SCRIPT, "--root", root, "--previous", self.record, "--record", self.record],
            check=True,
            capture_output=True,
        )
        self.assertNotIn("target", json.loads(self.record.read_text()))
        self.assertEqual((root / "target").lstat().st_mtime_ns, 1)


class PipelineUse(unittest.TestCase):
    def test_the_old_record_is_gone_before_anything_builds(self):
        # A run of an older branch has no script: it must leave no record, or
        # the next run would take that run's artifacts for its own.
        tasks = yaml.safe_load(PIPELINE.read_text())["spec"]["pipelineSpec"]["tasks"]
        steps = next(t for t in tasks if t["name"] == "test")["taskSpec"]["steps"]
        script = next(s for s in steps if s["name"] == "test")["script"]
        order = [
            "mv target/nextest/ci/checkout-mtimes.json",
            "rm -rf target/nextest/ci target/nextest/collab",
            "if [ -f scripts/restore_checkout_mtimes.py ]",
            "--record target/nextest/ci/checkout-mtimes.json",
            "cargo clippy --workspace",
        ]
        at = [script.find(line) for line in order]
        self.assertNotIn(-1, at)
        self.assertEqual(at, sorted(at))


if __name__ == "__main__":
    unittest.main()
