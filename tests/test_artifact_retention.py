"""Every artifact upload says how long it is kept.

A step without `retention-days` takes the repository default of 90 days, and
per-run and per-cell uploads piled up into tens of thousands of artifacts
(#3116).
"""

import glob
import os
import unittest

import yaml

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WORKFLOWS = os.path.join(REPO_ROOT, ".github", "workflows")


def upload_steps():
    """(workflow, job, step) for every actions/upload-artifact step."""
    found = []
    for path in sorted(glob.glob(os.path.join(WORKFLOWS, "*.y*ml"))):
        with open(path, encoding="utf-8") as handle:
            workflow = yaml.safe_load(handle) or {}
        for name, job in (workflow.get("jobs") or {}).items():
            for step in job.get("steps", []) or []:
                if str(step.get("uses", "")).startswith("actions/upload-artifact@"):
                    found.append((os.path.basename(path), name, step))
    return found


class EveryUploadSetsRetention(unittest.TestCase):
    def test_every_upload_artifact_step_sets_retention_days(self):
        steps = upload_steps()
        self.assertTrue(steps, "no upload-artifact step found, so this check is vacuous")
        missing = [
            f"{workflow}: job {job}: {(step.get('with') or {}).get('name', '<unnamed>')}"
            for workflow, job, step in steps
            if "retention-days" not in (step.get("with") or {})
        ]
        self.assertEqual(missing, [], "uploads left on the 90-day default")


if __name__ == "__main__":
    unittest.main()
