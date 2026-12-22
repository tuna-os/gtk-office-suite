"""scripts/ci_queue_metrics.py and the workflow that runs it, without network."""

import contextlib
import email.message
import io
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
import urllib.error
import urllib.parse
from pathlib import Path
from unittest import mock

import yaml

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
import ci_queue_metrics as m  # noqa: E402

JOBS = json.loads((ROOT / "tests/fixtures/ci_queue_jobs.json").read_text())


class QueueMetrics(unittest.TestCase):
    def test_median_and_p90_skip_unstarted_jobs(self):
        s = m.wait_stats(JOBS)["test"]
        self.assertEqual(s["n"], 3)  # the still-queued job is excluded
        self.assertEqual(s["median"], 600)  # waits 120, 600, 1800
        self.assertEqual(s["p90"], 1800)

    def test_job_name_filter(self):
        stats = m.wait_stats(JOBS)
        self.assertEqual(stats["Mandelbrot gate"]["median"], 240)
        self.assertEqual(set(stats), {"test", "Mandelbrot gate"})

    def test_unstarted_job_has_no_wait(self):
        self.assertIsNone(m.queue_wait_seconds(JOBS[3]))
        self.assertIsNone(m.wait_stats([JOBS[3]])["test"]["median"])

    def test_runner_minutes_pull_request_only(self):
        pr = m.runner_minutes(JOBS, "pull_request")
        # unfinished render-real job is not counted
        self.assertEqual(pr, {"render-parity": 10.0, "render-real": 20.0})

    def test_runner_minutes_merge_group_push(self):
        other = m.runner_minutes(JOBS, ("merge_group", "push"))
        self.assertEqual(other, {"render-parity": 5.0, "render-real": 3.0})

    def test_threshold(self):
        self.assertFalse(m.threshold_met(m.wait_stats(JOBS)))  # median 10 min, not over
        slow = [dict(j) for j in JOBS]
        slow[1]["started_at"] = "2026-12-13T11:11:00Z"
        self.assertTrue(m.threshold_met(m.wait_stats(slow)))

    def test_report(self):
        out = m.render_report(JOBS, "2026-12-12", "2026-12-19", threshold_report=True)
        self.assertIn(f"| Jobs queued in window (this repo) | {len(JOBS)} |", out)
        self.assertIn("**not met**", out)
        self.assertNotIn("Incomplete", out)

    def test_a_report_without_data_does_not_say_the_rule_is_not_met(self):
        out = m.render_report([], "2026-12-12", "2026-12-13", ["2026-12-13"], True)
        self.assertIn("Incomplete: no data for 2026-12-13", out)
        self.assertIn("**no data**", out)

    def test_org_share_says_what_it_could_not_read(self):
        self.assertIn("| Repo share of org | 25.0% |", m.render_org(11, 44, 0))
        partial = m.render_org(11, 44, 3)
        self.assertIn("(org, 3 repos unreadable) | 44 |", partial)
        self.assertIn("at most 25.0%", partial)

    def test_days_include_both_ends(self):
        self.assertEqual(m.days("2026-12-30", "2027-01-01"),
                         ["2026-12-30", "2026-12-31", "2027-01-01"])
        with self.assertRaises(ValueError):
            m.days("2026-12-19", "2026-12-12")


def headers(**values):
    message = email.message.Message()
    for key, value in values.items():
        message[key.replace("_", "-")] = str(value)
    return message


def http_error(code, body=b"", **values):
    return urllib.error.HTTPError("u", code, "x", headers(**values), io.BytesIO(body))


class FakeGitHub:
    """Answers the three endpoints the script reads. Like GitHub, it returns
    at most 1,000 runs per query and says nothing about the others."""

    def __init__(self, runs, org=()):
        self.runs = {repo: sorted(created, reverse=True) for repo, created in runs.items()}
        self.org = org
        self.asked = []

    def get(self, url, _token):
        self.asked.append(url)
        parts = urllib.parse.urlsplit(url)
        query = dict(urllib.parse.parse_qsl(parts.query))
        at = (int(query["page"]) - 1) * int(query["per_page"])
        page = slice(at, at + int(query["per_page"]))
        if parts.path.startswith("/orgs/"):
            return [{"full_name": name} for name in self.org][page]
        repo = "/".join(parts.path.split("/")[2:4])
        if isinstance(self.runs.get(repo), Exception):
            raise self.runs[repo]
        if parts.path.endswith("/jobs"):
            return {"total_count": 1, "jobs": [{"name": "test", "created_at": self.runs[repo][0]}][page]}
        first, last = query["created"].split("..")
        found = [(n, t) for n, t in enumerate(self.runs[repo]) if first <= t <= last]
        return {"total_count": len(found), "workflow_runs": [
            {"id": n, "created_at": t, "event": "push", "path": ".github/workflows/ci.yml"}
            for n, t in found[:1000][page]]}


def spread(day, count):
    """`count` creation times spread over a day."""
    return [f"{day}T{s // 3600:02}:{s // 60 % 60:02}:{s % 60:02}Z"
            for s in (n * 86400 // count for n in range(count))]


@contextlib.contextmanager
def quiet():
    err = io.StringIO()
    with contextlib.redirect_stderr(err):
        yield err


class RunCap(unittest.TestCase):
    """GitHub lists at most 1,000 runs per query; the first measurement was
    the newest 1,000 runs of a week that had about 6,000 (#3190)."""

    def fetch(self, times, since="2026-12-17", until="2026-12-18"):
        api = FakeGitHub({"o/r": times})
        with mock.patch.object(m, "_get", api.get), quiet():
            return m.fetch_jobs("o/r", since, until, "t")

    def test_every_run_of_a_window_over_the_cap_is_fetched(self):
        times = spread("2026-12-17", 1087) + spread("2026-12-18", 1759)
        self.assertEqual(len(self.fetch(times)), 2846)

    def test_exactly_at_the_cap_is_not_trusted(self):
        """1,000 listed may be all of them or the newest of more."""
        api = FakeGitHub({"o/r": spread("2026-12-17", 1000)})
        with mock.patch.object(m, "_get", api.get), quiet():
            self.assertEqual(len(m.fetch_jobs("o/r", "2026-12-17", "2026-12-17", "t")), 1000)
        self.assertGreater(len({u for u in api.asked if "page=1&" in u + "&" and "created" in u}), 1)

    def test_a_total_count_that_stops_short_does_not_hide_the_cap(self):
        api = FakeGitHub({"o/r": spread("2026-12-17", 1500)})

        def get(url, token):
            data = api.get(url, token)
            if "workflow_runs" in data:
                data["total_count"] = min(data["total_count"], 999)
            return data
        with mock.patch.object(m, "_get", get), quiet():
            self.assertEqual(len(m.fetch_jobs("o/r", "2026-12-17", "2026-12-17", "t")), 1500)

    def test_a_slice_that_cannot_be_split_fails(self):
        with self.assertRaisesRegex(RuntimeError, "1000 or more runs created at 2026-12-17T10:00:00Z"):
            self.fetch(["2026-12-17T10:00:00Z"] * 1000)

    def test_both_days_are_whole_and_no_other(self):
        times = ["2026-12-16T23:59:59Z", "2026-12-17T00:00:00Z",
                 "2026-12-18T23:59:59Z", "2026-12-19T00:00:00Z"]
        self.assertEqual(len(self.fetch(times)), 2)

    def test_a_run_listed_twice_counts_once_and_a_skipped_job_not_at_all(self):
        run = {"id": 7, "event": "push", "path": ".github/workflows/ci.yml"}
        with mock.patch.object(m, "_runs_between", return_value=[run, dict(run)]), \
                mock.patch.object(m, "_get", return_value={"jobs": [
                    {"name": "test"}, {"name": "publish", "conclusion": "skipped"}]}), quiet():
            jobs = m.fetch_jobs("o/r", "2026-12-17", "2026-12-17", "t")
        self.assertEqual(jobs, [{"name": "test", "event": "push", "workflow_name": "ci"}])


class Requests(unittest.TestCase):
    """_get against scripted answers: (body, headers) or an exception."""

    NOW = 1_000_000

    def get(self, *answers):
        def urlopen(_request, timeout):
            answer = answers.pop(0)
            if isinstance(answer, Exception):
                raise answer
            body, sent = answer
            response = mock.MagicMock()
            response.__enter__.return_value = response
            response.__exit__.return_value = False
            response.read.return_value = body
            response.headers = sent
            return response
        answers = list(answers)
        self.slept = []
        with mock.patch.object(m.urllib.request, "urlopen", urlopen), \
                mock.patch.object(m.time, "sleep", self.slept.append), \
                mock.patch.object(m.time, "time", lambda: self.NOW), quiet():
            return m._get("https://api.example/", "t")

    OK = (b'{"ok": 1}', headers(X_RateLimit_Limit=1000, X_RateLimit_Remaining=900,
                                X_RateLimit_Reset=NOW + 3000))

    def test_a_primary_limit_is_waited_out_until_its_reset(self):
        limited = http_error(403, X_RateLimit_Remaining=0, X_RateLimit_Reset=self.NOW + 1200)
        self.assertEqual(self.get(limited, self.OK), {"ok": 1})
        self.assertEqual(self.slept, [1205])

    def test_a_secondary_limit_is_waited_out(self):
        self.assertEqual(self.get(http_error(429, Retry_After=30), self.OK), {"ok": 1})
        self.assertEqual(self.slept, [30])
        body = json.dumps({"message": "You have exceeded a secondary rate limit."}).encode()
        self.assertEqual(self.get(http_error(403, body), self.OK), {"ok": 1})
        self.assertEqual(self.slept, [60])

    def test_a_server_or_network_error_is_retried(self):
        self.assertEqual(self.get(http_error(502), urllib.error.URLError("reset"),
                                  (b'{"cut', headers()), self.OK), {"ok": 1})
        self.assertEqual(self.slept, [5, 10, 20])

    def test_it_gives_up_in_the_end(self):
        """And not as an HTTPError 403, which would read as "no permission"."""
        for error in (lambda: http_error(502), lambda: http_error(403, X_RateLimit_Remaining=0)):
            with self.assertRaisesRegex(RuntimeError, "gave up"):
                self.get(*[error() for _ in range(m.TRIES)])

    def test_no_permission_is_raised_at_once(self):
        for code in (403, 404):
            with self.assertRaises(urllib.error.HTTPError):
                self.get(http_error(code, b'{"message": "Resource not accessible"}',
                                    X_RateLimit_Remaining=500))
            self.assertEqual(self.slept, [])

    def test_the_last_fifth_is_left_to_the_other_workflows(self):
        low = (b"{}", headers(X_RateLimit_Limit=1000, X_RateLimit_Remaining=200,
                              X_RateLimit_Reset=self.NOW + 600))
        self.get(low)
        self.assertEqual(self.slept, [605])
        self.get(self.OK)
        self.assertEqual(self.slept, [])


class OrgCount(unittest.TestCase):
    DAY = "2026-12-17"

    def count(self, **runs):
        runs = {f"o/{name}": value for name, value in runs.items()}
        api = FakeGitHub({k: v for k, v in runs.items() if not isinstance(v, Exception)},
                         org=["o/Mine", *runs])
        api.runs.update({k: v for k, v in runs.items() if isinstance(v, Exception)})
        with mock.patch.object(m, "_get", api.get), quiet():
            result = m.count_org_jobs("o", self.DAY, self.DAY, "t", {"o/mine": 5})
        self.assertFalse([url for url in api.asked if "/repos/o/Mine" in url], "already counted")
        return result

    def test_unreadable_repos_are_skipped_and_counted(self):
        self.assertEqual(self.count(a=spread(self.DAY, 3), private=http_error(403),
                                    gone=http_error(404), b=spread(self.DAY, 2)), (10, 2))

    def test_any_other_failure_aborts_the_count(self):
        for error in (http_error(500), RuntimeError("gave up: rate limited")):
            with self.assertRaises(type(error)):
                self.count(a=error)


class Main(unittest.TestCase):
    WEEK = ["--repo", "o/r", "--since", "2026-12-17", "--until", "2026-12-18"]

    def run_main(self, *argv, api=None):
        out = io.StringIO()
        with mock.patch.object(m, "_get", api.get if api else mock.Mock(side_effect=AssertionError)), \
                mock.patch.dict(os.environ, {"GITHUB_TOKEN": "t"}), \
                contextlib.redirect_stdout(out), quiet():
            code = m.main([*self.WEEK, *argv])
        return code, out.getvalue()

    def test_the_repo_report_is_out_before_the_org_count_starts(self):
        printed = []

        def count(*_args):
            printed.append(sys.stdout.getvalue())
            raise RuntimeError("gave up on u after 6 tries: HTTP 502")
        with mock.patch.object(m, "count_org_jobs", count):
            code, out = self.run_main("--org", "o", api=FakeGitHub({"o/r": spread("2026-12-17", 3)}))
        self.assertIn("| Jobs queued in window (this repo) | 3 |", printed[0])
        self.assertEqual(code, 0)
        self.assertIn("Org share: not collected (gave up on u after 6 tries: HTTP 502)", out)

    def test_days_fetched_apart_report_as_one_window(self):
        api = FakeGitHub({"o/r": spread("2026-12-17", 3) + spread("2026-12-18", 4)})
        with tempfile.TemporaryDirectory() as tmp:
            for day in ("2026-12-17", "2026-12-18"):
                code, out = self.run_main("--since", day, "--until", day,
                                          "--jobs-out", f"{tmp}/{day}.json", api=api)
                self.assertEqual((code, out), (0, ""))
            code, out = self.run_main("--jobs-in", tmp)
            self.assertEqual(code, 0)
            self.assertIn("(this repo) | 7 |", out)
            Path(tmp, "2026-12-17.json").unlink()
            code, out = self.run_main("--jobs-in", tmp)
            self.assertEqual(code, 1, "a window with a day missing is not a measurement")
            self.assertIn("no data for 2026-12-17", out)
            self.assertIn("(this repo) | 4 |", out)

    def test_saved_files_that_do_not_fit_the_window_are_refused(self):
        def saved(**changed):
            return {"repo": "o/r", "since": "2026-12-17", "until": "2026-12-17", "jobs": [], **changed}
        for files in ([saved(), saved()], [saved(repo="o/other")],
                      [saved(since="2026-12-16")]):
            with tempfile.TemporaryDirectory() as tmp:
                for n, content in enumerate(files):
                    Path(tmp, f"{n}.json").write_text(json.dumps(content))
                with self.assertRaises(ValueError):
                    m.load_jobs(tmp, "o/r", "2026-12-17", "2026-12-18")


class Workflow(unittest.TestCase):
    def setUp(self):
        path = ROOT / ".github/workflows/ci-queue-metrics.yml"
        self.wf = yaml.safe_load(path.read_text())
        self.jobs = self.wf["jobs"]

    def runs(self):
        return [(name, step) for name, job in self.jobs.items()
                for step in job["steps"] if "run" in step]

    def test_it_only_reads_and_only_starts_by_hand(self):
        self.assertEqual(list(self.wf[True]), ["workflow_dispatch"])
        self.assertEqual(self.wf["permissions"], {"actions": "read", "contents": "read"})
        self.assertFalse([name for name, job in self.jobs.items() if "permissions" in job])

    def test_a_failure_in_a_pipe_fails_the_step(self):
        for name, step in self.runs():
            self.assertIn("set -euo pipefail", step["run"], (name, step["name"]))
            self.assertNotIn("${{", step["run"], (name, step["name"]))

    def test_each_day_is_its_own_job_one_at_a_time(self):
        fetch = self.jobs["fetch"]
        self.assertEqual(fetch["strategy"]["max-parallel"], 1, "they share one rate limit")
        self.assertIs(fetch["strategy"]["fail-fast"], False, "the other days are still worth having")
        self.assertEqual(fetch["strategy"]["matrix"]["day"], "${{ fromJSON(needs.plan.outputs.days) }}")
        for name, job in self.jobs.items():
            self.assertLess(job["timeout-minutes"], 360, f"{name}: a hosted job ends at six hours")

    def test_the_repo_report_is_uploaded_before_the_org_count(self):
        steps = self.jobs["metrics"]["steps"]
        org = next(i for i, s in enumerate(steps) if "--org" in s.get("run", ""))
        uploads = [i for i, s in enumerate(steps)
                   if s.get("with", {}).get("name") == "ci-queue-metrics"]
        self.assertEqual(len(uploads), 1)
        self.assertLess(uploads[0], org)
        self.assertEqual(steps[uploads[0]]["if"], "always()", "an incomplete report is still uploaded")

    def test_the_steps_run(self):
        """The steps' own scripts in order, over a stand-in for the script
        that checks its arguments parse and are the ones it documents."""
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "scripts").mkdir()
            Path(tmp, "scripts/ci_queue_metrics.py").write_text(
                "import sys\n"
                f"sys.path.insert(0, {str(ROOT / 'scripts')!r})\n"
                f"sys.path.remove({str(tmp)!r} + '/scripts')\n"
                "import ci_queue_metrics as m\n"
                "m.fetch_jobs = lambda *a: [{'name': 'test'}]\n"
                "m.count_org_jobs = lambda *a: (4, 0)\n"
                "sys.exit(m.main())\n")
            env = {**os.environ, "REPO": "o/r", "SINCE": "2026-12-17", "UNTIL": "2026-12-18",
                   "ORG": "o", "GITHUB_TOKEN": "t", "GITHUB_OUTPUT": f"{tmp}/output",
                   "GITHUB_STEP_SUMMARY": f"{tmp}/summary"}

            def run(name):
                for step in (s for job, s in self.runs() if job == name):
                    subprocess.run(["bash", "-c", step["run"]], cwd=tmp, env=env, check=True)
            run("plan")
            found = json.loads(re.search("^days=(.*)$", Path(tmp, "output").read_text(), re.M)[1])
            self.assertEqual(found, ["2026-12-17", "2026-12-18"])
            for env["DAY"] in found:
                run("fetch")
            run("metrics")
            summary = Path(tmp, "summary").read_text()
            self.assertIn("(this repo) | 2 |", summary)
            self.assertIn("| Repo share of org | 50.0% |", summary)


if __name__ == "__main__":
    unittest.main()
