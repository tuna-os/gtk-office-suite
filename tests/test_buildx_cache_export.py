"""Buildx cache export failures must not fail the workflow build."""

import unittest
from pathlib import Path

import yaml

REPO_ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = {
    "gui-container.yml": 2,
    "render-parity.yml": 2,
}


def gha_cache_exports(workflow_name):
    with (REPO_ROOT / ".github" / "workflows" / workflow_name).open(encoding="utf-8") as handle:
        workflow = yaml.safe_load(handle)
    return [
        (job_name, step.get("name", "<unnamed>"), step["with"]["cache-to"])
        for job_name, job in workflow["jobs"].items()
        for step in job.get("steps", [])
        if str(step.get("uses", "")).startswith("docker/build-push-action@")
        and str((step.get("with") or {}).get("cache-to", "")).startswith("type=gha,")
    ]


class BuildxCacheExport(unittest.TestCase):
    def test_all_gha_cache_exports_ignore_cache_write_errors(self):
        for workflow_name, expected_count in WORKFLOWS.items():
            with self.subTest(workflow=workflow_name):
                exporters = gha_cache_exports(workflow_name)
                self.assertEqual(len(exporters), expected_count)
                for job_name, step_name, cache_to in exporters:
                    with self.subTest(job=job_name, step=step_name):
                        self.assertIn("ignore-error=true", cache_to.split(","))


if __name__ == "__main__":
    unittest.main()
