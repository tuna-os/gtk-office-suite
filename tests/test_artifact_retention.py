"""Every artifact upload says how long it is kept.

That includes the uploads other actions make on their own: the Flatpak bundle
from flatpak-builder and the build record from docker/build-push-action.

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


def steps_using(action):
    """(workflow file, job name, step, env) for every step that uses `action`.

    `env` is what the step sees: workflow, then job, then step.
    """
    found = []
    for path in sorted(glob.glob(os.path.join(WORKFLOWS, "*.y*ml"))):
        with open(path, encoding="utf-8") as handle:
            workflow = yaml.safe_load(handle) or {}
        for name, job in (workflow.get("jobs") or {}).items():
            for step in job.get("steps", []) or []:
                if str(step.get("uses", "")).startswith(f"{action}@"):
                    env = {
                        **(workflow.get("env") or {}),
                        **(job.get("env") or {}),
                        **(step.get("env") or {}),
                    }
                    found.append((os.path.basename(path), name, step, env))
    return found


class EveryUploadSetsRetention(unittest.TestCase):
    def test_every_upload_artifact_step_sets_retention_days(self):
        steps = steps_using("actions/upload-artifact")
        self.assertTrue(steps, "no upload-artifact step found, so this check is vacuous")
        missing = [
            f"{workflow}: job {job}: {(step.get('with') or {}).get('name', '<unnamed>')}"
            for workflow, job, step, _ in steps
            if "retention-days" not in (step.get("with") or {})
        ]
        self.assertEqual(missing, [], "uploads left on the 90-day default")

    def test_flatpak_builder_leaves_the_upload_to_upload_artifact(self):
        # The action has no retention input, so its own upload keeps 90 days.
        steps = steps_using("flatpak/flatpak-github-actions/flatpak-builder")
        self.assertTrue(steps, "no flatpak-builder step found, so this check is vacuous")
        uploading = [
            f"{workflow}: job {job}: {step.get('name', '<unnamed>')}"
            for workflow, job, step, _ in steps
            if str((step.get("with") or {}).get("upload-artifact", True)).lower() != "false"
        ]
        self.assertEqual(uploading, [], "bundles uploaded on the 90-day default")

    def test_every_docker_build_record_sets_retention_days(self):
        steps = steps_using("docker/build-push-action")
        self.assertTrue(steps, "no build-push-action step found, so this check is vacuous")
        missing = [
            f"{workflow}: job {job}: {step.get('name', '<unnamed>')}"
            for workflow, job, step, env in steps
            if str(env.get("DOCKER_BUILD_RECORD_UPLOAD", True)).lower() != "false"
            # Unset and 0 both mean the repository default.
            and str(env.get("DOCKER_BUILD_RECORD_RETENTION_DAYS", 0)) == "0"
        ]
        self.assertEqual(missing, [], "build records left on the 90-day default")


if __name__ == "__main__":
    unittest.main()
