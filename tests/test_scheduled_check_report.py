"""The scheduled-check reporter stays narrow (#2632).

It holds `issues: write`, so it must not be dispatchable, must not check out
code, and must accept only a scheduled run of this repository. Every
scheduled security workflow must be named in its `workflows:` list.
"""

import os
import unittest

import yaml

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WORKFLOWS = os.path.join(ROOT, ".github", "workflows")
WATCHED = ["lifafa.yml", "mandelbrot.yml", "collab-apps.yml", "unreleased-security-fixes.yml"]


def load(name):
    with open(os.path.join(WORKFLOWS, name), encoding="utf-8") as handle:
        return yaml.safe_load(handle)


class ScheduledCheckReport(unittest.TestCase):
    def setUp(self):
        self.wf = load("scheduled-check-report.yml")
        # PyYAML reads the bare key `on` as True.
        self.on = self.wf.get("on", self.wf.get(True))

    def test_triggers_only_on_workflow_run(self):
        self.assertEqual(set(self.on), {"workflow_run"})

    def test_watches_every_scheduled_security_workflow(self):
        names = {load(f)["name"] for f in WATCHED}
        self.assertEqual(set(self.on["workflow_run"]["workflows"]), names)
        for f in WATCHED:
            self.assertIn("schedule", load(f).get("on", load(f).get(True)), f)

    def test_default_permissions_empty_and_only_issues_write(self):
        self.assertEqual(self.wf["permissions"], {})
        job = self.wf["jobs"]["report"]
        self.assertEqual(job["permissions"], {"issues": "write"})

    def test_accepts_only_scheduled_runs_of_this_repository(self):
        cond = self.wf["jobs"]["report"]["if"]
        self.assertIn("workflow_run.event == 'schedule'", cond)
        self.assertIn("head_repository.full_name == github.repository", cond)

    def test_checks_out_nothing_and_uses_no_actions(self):
        for step in self.wf["jobs"]["report"]["steps"]:
            self.assertNotIn("uses", step)

    def test_workflow_name_never_reaches_script_text(self):
        for step in self.wf["jobs"]["report"]["steps"]:
            self.assertNotIn("${{", step.get("run", ""))


if __name__ == "__main__":
    unittest.main()
