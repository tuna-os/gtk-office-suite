"""Every Rust cache has a shared key and is saved from main only (#3197).

Per-job keys multiply against the repository's 10 GB cache budget, and a
pull request that saves its own entry evicts main's.
"""

import glob
import os
import unittest

import yaml

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MAIN_ONLY = "${{ github.ref == 'refs/heads/main' }}"
# The collab/** journeys also save from their own integration branches.
EXCEPTIONS = {
    "collab-letters-gui.yml": "${{ github.ref == 'refs/heads/main' || "
    "startsWith(github.ref, 'refs/heads/collab/') }}",
}


def rust_cache_steps():
    for path in sorted(glob.glob(os.path.join(ROOT, ".github", "workflows", "*.yml"))):
        with open(path, encoding="utf-8") as f:
            workflow = yaml.safe_load(f)
        for job_id, job in workflow["jobs"].items():
            for step in job.get("steps", []):
                if step.get("uses", "").startswith("Swatinem/rust-cache@"):
                    yield os.path.basename(path), job_id, step.get("with") or {}


class RustCacheKeys(unittest.TestCase):
    def test_every_cache_has_a_shared_key(self):
        bad = [f"{name}: {job}" for name, job, args in rust_cache_steps()
               if not args.get("shared-key")]
        self.assertEqual(bad, [], "rust-cache without shared-key")

    def test_every_cache_is_saved_from_main_only(self):
        bad = [f"{name}: {job}" for name, job, args in rust_cache_steps()
               if args.get("save-if") != EXCEPTIONS.get(name, MAIN_ONLY)]
        self.assertEqual(bad, [], "rust-cache that does not restrict saving to main")


if __name__ == "__main__":
    unittest.main()
