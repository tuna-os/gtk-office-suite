"""A daily run is skipped only when the same schedule already passed (#3198).

The decision cases run the action's own script against a local stand-in for
the Actions API; the rest reads the workflows that use it.
"""

import json
import os
import subprocess
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import yaml

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ACTION = os.path.join(ROOT, ".github", "actions", "schedule-gate")
USES = "$/.github/actions/schedule-gate"
CONDITION = "steps.gate.outputs.skip != 'true'"
SHA = "a" * 40

# (workflow, job) for every job that runs the gate.
GATED = {
    ("appearance.yml", "appearance"),
    ("file-corpus.yml", "corpus"),
    ("gui-tests.yml", "smoke"),
    ("nightly.yml", "coverage"),
    ("nightly.yml", "oracle"),
    ("release-gate.yml", "contract"),
    ("visual-matrix.yml", "matrix"),
}
# The release contract is cheap and always runs: only its scope step reads the
# gate, and the release builds are skipped through that step's output.
SCOPED = ("release-gate.yml", "contract")


def run_record(run_id=1, **changes):
    return {"id": run_id, "event": "schedule", "conclusion": "success", "head_sha": SHA, **changes}


class Decision(unittest.TestCase):
    def gate(self, reply=None, status=200, **env):
        """(skip, stdout, step summary, requested paths) of one real run."""
        requests = []
        body = reply if isinstance(reply, str) else json.dumps(reply)

        class Api(BaseHTTPRequestHandler):
            def do_GET(self):
                requests.append(self.path)
                self.send_response(status)
                self.end_headers()
                self.wfile.write(body.encode())

            def log_message(self, *args):
                pass

        server = ThreadingHTTPServer(("127.0.0.1", 0), Api)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        with tempfile.TemporaryDirectory() as tmp:
            output, summary = os.path.join(tmp, "output"), os.path.join(tmp, "summary")
            done = subprocess.run(
                ["node", os.path.join(ACTION, "index.js")], capture_output=True, text=True, check=True,
                env={
                    "PATH": os.environ["PATH"],
                    "INPUT_WORKFLOW": "nightly.yml",
                    "INPUT_TOKEN": "t",
                    "GITHUB_API_URL": f"http://127.0.0.1:{server.server_port}",
                    "GITHUB_EVENT_NAME": "schedule",
                    "GITHUB_REPOSITORY": "o/r",
                    "GITHUB_RUN_ID": "9",
                    "GITHUB_SHA": SHA,
                    "GITHUB_WORKFLOW_REF": "o/r/.github/workflows/nightly.yml@refs/heads/main",
                    "GITHUB_OUTPUT": output,
                    "GITHUB_STEP_SUMMARY": summary,
                    **env,
                },
            )
            with open(output, encoding="utf-8") as handle:
                written = handle.read()
            self.assertIn(written, ("skip=true\n", "skip=false\n"))
            note = ""
            if os.path.exists(summary):
                with open(summary, encoding="utf-8") as handle:
                    note = handle.read()
        return written == "skip=true\n", done.stdout, note, requests

    def test_an_earlier_scheduled_success_skips_and_says_so(self):
        skip, _, note, requests = self.gate({"workflow_runs": [run_record()]})
        self.assertTrue(skip)
        self.assertEqual(len(note.splitlines()), 1)
        self.assertEqual(len(requests), 1)
        self.assertTrue(requests[0].startswith("/repos/o/r/actions/workflows/nightly.yml/runs?"))
        for part in (f"head_sha={SHA}", "event=schedule", "status=success"):
            self.assertIn(part, requests[0])

    def test_other_events_never_skip_or_ask(self):
        for event in ("push", "pull_request", "workflow_dispatch", "repository_dispatch"):
            with self.subTest(event):
                skip, _, note, requests = self.gate(
                    {"workflow_runs": [run_record()]}, GITHUB_EVENT_NAME=event)
                self.assertEqual((skip, note, requests), (False, "", []))

    def test_a_called_workflow_never_skips(self):
        skip, _, _, requests = self.gate(
            {"workflow_runs": [run_record()]},
            GITHUB_WORKFLOW_REF="o/r/.github/workflows/autorelease.yml@refs/heads/main")
        self.assertEqual((skip, requests), (False, []))

    def test_no_earlier_scheduled_success_runs(self):
        for name, runs in (
            ("none", []),
            ("only this run", [run_record(9)]),
            ("a push", [run_record(event="push")]),
            ("a dispatch", [run_record(event="workflow_dispatch")]),
            ("a failure", [run_record(conclusion="failure")]),
            ("another commit", [run_record(head_sha="b" * 40)]),
        ):
            with self.subTest(name):
                self.assertFalse(self.gate({"workflow_runs": runs})[0])

    def test_an_api_error_or_odd_reply_runs_with_a_warning(self):
        for name, reply, status in (
            ("forbidden", {"message": "no"}, 403),
            ("server error", {"workflow_runs": [run_record()]}, 500),
            ("not JSON", "<html>", 200),
            ("no list", {}, 200),
            ("null", None, 200),
            ("odd entry", {"workflow_runs": [None]}, 200),
        ):
            with self.subTest(name):
                skip, stdout, _, _ = self.gate(reply, status)
                self.assertFalse(skip)
                self.assertIn("::warning", stdout)

    def test_an_unreachable_api_runs_with_a_warning(self):
        skip, stdout, _, _ = self.gate({}, GITHUB_API_URL="http://127.0.0.1:1")
        self.assertFalse(skip)
        self.assertIn("::warning", stdout)


def workflow(name):
    with open(os.path.join(ROOT, ".github", "workflows", name), encoding="utf-8") as handle:
        return yaml.safe_load(handle)


def gate_index(job):
    return next(i for i, step in enumerate(job["steps"]) if step.get("uses") == USES)


class Wiring(unittest.TestCase):
    def test_exactly_these_jobs_run_the_gate(self):
        found = set()
        for name in os.listdir(os.path.join(ROOT, ".github", "workflows")):
            if name.endswith(".yml"):
                for job_name, job in workflow(name)["jobs"].items():
                    if any(s.get("uses") == USES for s in job.get("steps", [])):
                        found.add((name, job_name))
        self.assertEqual(found, GATED)

    def test_the_action_is_javascript_with_no_dependencies(self):
        with open(os.path.join(ACTION, "action.yml"), encoding="utf-8") as handle:
            action = yaml.safe_load(handle)
        self.assertEqual(action["runs"], {"using": "node24", "main": "index.js"})
        self.assertIn("skip", action["outputs"])

    def test_the_gate_comes_right_after_the_checkout(self):
        for name, job_name in GATED:
            with self.subTest(f"{name} {job_name}"):
                job = workflow(name)["jobs"][job_name]
                at = gate_index(job)
                self.assertTrue(job["steps"][at - 1]["uses"].startswith("actions/checkout@"))
                gate = job["steps"][at]
                self.assertEqual(gate["id"], "gate")
                self.assertEqual(gate["with"], {"workflow": name})

    def test_every_later_step_carries_the_condition(self):
        for name, job_name in GATED - {SCOPED}:
            job = workflow(name)["jobs"][job_name]
            for step in job["steps"][gate_index(job) + 1:]:
                with self.subTest(f"{name} {job_name}: {step.get('name', step)}"):
                    condition = str(step.get("if", ""))
                    self.assertIn(CONDITION, condition)
                    self.assertNotIn("||", condition, "`||` would get past the gate")
                    if "${{" in condition:
                        # Text outside the braces makes the whole value a
                        # non-empty string, which is always true.
                        self.assertTrue(condition.startswith("${{") and condition.endswith("}}"))

    def test_the_gated_jobs_and_their_callers_may_read_runs(self):
        for name, job_name in GATED:
            with self.subTest(f"{name} {job_name}"):
                permissions = workflow(name)["jobs"][job_name]["permissions"]
                self.assertEqual(permissions, {"contents": "read", "actions": "read"})
        # A called workflow cannot ask for more than its caller grants.
        for name, job_name in (("autorelease.yml", "oracle"), ("release-evidence.yml", "visual")):
            with self.subTest(f"{name} {job_name}"):
                permissions = workflow(name)["jobs"][job_name]["permissions"]
                self.assertEqual(permissions["actions"], "read")
                self.assertNotIn("write", permissions.values())

    def test_the_weekly_run_is_never_skipped(self):
        job = workflow("gui-tests.yml")["jobs"]["smoke"]
        self.assertEqual(job["steps"][gate_index(job)]["if"], "github.event.schedule != '0 6 * * 1'")

    def test_the_verdict_passes_a_skipped_matrix_and_only_that(self):
        jobs = workflow("visual-matrix.yml")["jobs"]
        self.assertEqual(jobs["matrix"]["outputs"]["skip"], "${{ steps.gate.outputs.skip }}")
        step = jobs["verdict"]["steps"][0]
        self.assertEqual(step["env"]["SKIP"], "${{ needs.matrix.outputs.skip }}")
        for outcome, skip, code in (
            ("skipped", "true", 0),
            ("success", "false", 0),
            ("failure", "false", 1),
            ("skipped", "false", 1),
            ("", "", 1),
        ):
            with self.subTest(outcome=outcome, skip=skip):
                done = subprocess.run(
                    ["bash", "-e", "-c", step["run"]], capture_output=True,
                    env={"PATH": os.environ["PATH"], "OUTCOME": outcome, "SKIP": skip})
                self.assertEqual(done.returncode, code)


class ReleaseGate(unittest.TestCase):
    def setUp(self):
        self.jobs = workflow(SCOPED[0])["jobs"]
        steps = self.jobs[SCOPED[1]]["steps"]
        self.later = steps[gate_index(self.jobs[SCOPED[1]]) + 1:]
        self.scope = next(step for step in steps if step.get("id") == "scope")

    def release(self, **env):
        """(GITHUB_OUTPUT, step summary) of the scope script on a schedule."""
        with tempfile.TemporaryDirectory() as tmp:
            output, summary = os.path.join(tmp, "output"), os.path.join(tmp, "summary")
            subprocess.run(
                ["bash", "-euo", "pipefail", "-c", self.scope["run"]], check=True, cwd=tmp,
                env={
                    "PATH": os.environ["PATH"],
                    "GITHUB_EVENT_NAME": "schedule",
                    "GITHUB_OUTPUT": output,
                    "GITHUB_STEP_SUMMARY": summary,
                    **env,
                },
            )
            with open(output, encoding="utf-8") as handle:
                written = handle.read()
            note = ""
            if os.path.exists(summary):
                with open(summary, encoding="utf-8") as handle:
                    note = handle.read()
        return written, note

    def test_a_skipped_night_builds_no_release(self):
        written, note = self.release(SKIP="true")
        self.assertEqual(written, "release=false\n")
        self.assertEqual(len(note.splitlines()), 1)

    def test_any_other_night_builds_the_release(self):
        for env in ({"SKIP": "false"}, {"SKIP": ""}, {}):
            with self.subTest(env=env):
                self.assertEqual(self.release(**env), ("release=true\n", ""))

    def test_only_the_scope_step_reads_the_gate(self):
        self.assertEqual(self.scope["env"]["SKIP"], "${{ steps.gate.outputs.skip }}")
        for step in self.later:
            with self.subTest(step.get("name", step)):
                self.assertNotIn("steps.gate", str(step.get("if", "")))
                if step is not self.scope:
                    self.assertNotIn("steps.gate", str(step))

    def test_every_other_job_is_skipped_with_the_release(self):
        scoped = "needs.contract.outputs.release == 'true'"
        for name in ("reproducible-build", "source-archive", "aarch64-tests"):
            with self.subTest(name):
                self.assertIn(scoped, self.jobs[name]["if"])
        # No `if` of their own, so a skipped dependency skips them.
        for name, needed in (("reproducible-compare", "reproducible-build"),
                             ("offline-flatpak", "source-archive")):
            with self.subTest(name):
                self.assertEqual(self.jobs[name]["needs"], needed)
                self.assertNotIn("if", self.jobs[name])


if __name__ == "__main__":
    unittest.main()
