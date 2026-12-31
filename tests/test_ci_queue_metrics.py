"""scripts/ci_queue_metrics.py: pure metric functions, no network."""

import http.client
import io
import json
import sys
import unittest
import urllib.error
from contextlib import redirect_stderr, redirect_stdout
from datetime import date, datetime, timedelta, timezone
from pathlib import Path
from unittest import mock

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
        out = m.render_report(JOBS, org_total=44, threshold_report=True)
        self.assertIn("25.0%", out)
        self.assertIn("not met", out)


T0 = datetime(2026, 12, 1, tzinfo=timezone.utc)


def at(minute):
    return (T0 + timedelta(minutes=minute)).isoformat().replace("+00:00", "Z")


def run(id, start, end, conclusion="success", workflow="gui-tests", event="push", sha="a"):
    """A workflow run; end=None is still running."""
    return {"id": id, "path": f".github/workflows/{workflow}.yml", "event": event, "head_sha": sha,
            "status": "completed" if end is not None else "in_progress",
            "conclusion": conclusion if end is not None else None,
            "created_at": at(start), "run_started_at": at(start),
            "updated_at": at(end if end is not None else start)}


def job(start, end, conclusion="success", runner_id=7):
    return {"started_at": at(start), "completed_at": at(end), "conclusion": conclusion, "runner_id": runner_id}


NOW = T0 + timedelta(minutes=1000)


class RunOutcomes(unittest.TestCase):
    def test_cancelled_and_skipped_runs_are_counted_apart_from_the_failure_rate(self):
        runs = [run(1, 0, 10), run(2, 0, 10, "failure"), run(3, 0, 10, "timed_out"), run(4, 0, 10),
                run(5, 0, 1, "cancelled"), run(6, 0, 1, "cancelled"), run(7, 0, 0, "skipped"), run(8, 0, None)]
        o = m.outcomes(runs)
        self.assertEqual((o["failed"], o["counted"], o["cancelled"], o["skipped"], o["unfinished"]),
                         (2, 4, 2, 1, 1))
        self.assertEqual(o["failure_rate"], 0.5)

    def test_no_verdict_is_no_rate(self):
        self.assertIsNone(m.outcomes([run(1, 0, 1, "cancelled")])["failure_rate"])

    def test_a_cancelled_run_does_not_shorten_the_wall_time(self):
        self.assertEqual(m.run_walls([run(1, 0, 10), run(2, 0, 1, "cancelled"), run(3, 0, None)]), [600])


class CriticalPath(unittest.TestCase):
    def test_first_created_to_last_completed_per_pull_request_sha(self):
        runs = [run(1, 0, 10, event="pull_request"), run(2, 5, 40, event="pull_request"),
                run(3, 0, 20, event="pull_request", sha="b"),
                run(4, 0, 500, event="push")]
        self.assertEqual(m.critical_paths(runs), {"a": 2400, "b": 1200})

    def test_a_sha_with_an_unfinished_run_has_no_path_yet(self):
        runs = [run(1, 0, 10, event="pull_request"), run(2, 0, None, event="pull_request")]
        self.assertEqual(m.critical_paths(runs), {})


class PeakOverlap(unittest.TestCase):
    def test_overlap(self):
        t = [T0 + timedelta(minutes=i) for i in range(5)]
        self.assertEqual(m.peak_overlap([]), 0)
        self.assertEqual(m.peak_overlap([(t[0], t[3]), (t[1], t[2]), (t[2], t[4])]), 2)
        self.assertEqual(m.peak_overlap([(t[0], t[1]), (t[1], t[2])]), 1, "back to back is not overlap")

    def test_an_unfinished_run_still_holds_its_slot(self):
        self.assertEqual(m.peak_overlap(m.run_intervals([run(1, 0, None), run(2, 30, 40)], NOW)), 2)


class Sampling(unittest.TestCase):
    RUNS = [run(i, i, i + 1) for i in range(90)] + \
           [run(100 + i, i, i + 1, workflow="nightly", event="schedule") for i in range(10)]

    def test_everything_is_taken_when_it_fits(self):
        self.assertEqual(len(m.sample_runs(self.RUNS, 100)), 100)

    def test_the_budget_is_shared_and_every_group_is_seen(self):
        picked = m.sample_runs(self.RUNS, 20)
        self.assertEqual(len(picked), 20)
        by_event = [r["event"] for r in picked]
        self.assertEqual((by_event.count("push"), by_event.count("schedule")), (17, 3))

    def test_the_sample_is_even_and_does_not_depend_on_the_listing_order(self):
        picked = sorted(r["id"] for r in m.sample_runs(self.RUNS[:90], 3))
        self.assertEqual(picked, [15, 45, 75])
        self.assertEqual(sorted(r["id"] for r in m.sample_runs(self.RUNS[89::-1], 3)), picked)

    def test_never_over_budget(self):
        runs = [run(i, i, i + 1, workflow=f"w{i % 7}") for i in range(50)]
        for budget in range(0, 60):
            self.assertEqual(len(m.sample_runs(runs, budget)), min(budget, 50), budget)

    def test_job_requests_stay_within_the_budget(self):
        calls = []

        def get_page(run_id, page):
            calls.append((run_id, page))
            size = 100 if page == 1 else 50
            return {"total_count": 150, "jobs": [job(0, 1)] * size}

        fetched = m.fetch_sampled_jobs(self.RUNS[:3], get_page, 4)
        self.assertEqual(len(calls), 4)
        self.assertEqual([len(f["jobs"]) for f in fetched.values()], [150, 100, 100])
        self.assertEqual([f["total"] for f in fetched.values()], [150, 150, 150])


class CostSummary(unittest.TestCase):
    def test_sampled_minutes_are_scaled_per_group(self):
        runs = [run(i, i, i + 1) for i in range(4)] + [run(9, 0, 1, workflow="nightly", event="schedule")]
        jobs = {0: {"jobs": [job(0, 10), job(0, 20)], "total": 2},
                9: {"jobs": [job(0, 100)], "total": 1}}
        s = m.cost_summary(runs, jobs, days=2, now=NOW)
        self.assertEqual(s["minutes_per_day"], (30 * 4 + 100) / 2)
        self.assertEqual(s["jobs_per_run"], (2 * 4 + 1) / 5)
        self.assertEqual((s["sampled"], s["runs"]), (2, 5))
        self.assertIsNone(s["peak_jobs"])

    def test_peak_jobs_only_when_every_job_was_fetched(self):
        runs = [run(1, 0, 10)]
        whole = {1: {"jobs": [job(0, 5), job(2, 9), job(6, 9)], "total": 3}}
        self.assertEqual(m.cost_summary(runs, whole, 1, NOW)["peak_jobs"], 2)
        whole[1]["total"] = 6
        cut = m.cost_summary(runs, whole, 1, NOW)
        self.assertIsNone(cut["peak_jobs"])
        self.assertEqual(cut["jobs_per_run"], 6, "scaled to the run's own job count")

    def test_a_job_that_never_got_a_runner_costs_nothing(self):
        jobs = {1: {"jobs": [job(0, 10), job(0, 60, "skipped"), job(0, 60, "cancelled", None),
                             job(0, 5, "cancelled")], "total": 4}}
        s = m.cost_summary([run(1, 0, 10)], jobs, 1, NOW)
        self.assertEqual((s["minutes_per_day"], s["jobs_per_run"], s["peak_jobs"]), (15, 2, 2))

    def test_a_group_without_a_sample_makes_the_minutes_unknown(self):
        self.assertIsNone(m.cost_summary([run(1, 0, 10)], {}, 1, NOW)["minutes_per_day"])


class WindowSplit(unittest.TestCase):
    def test_one_slice_per_day_both_ends_included(self):
        slices = m.day_slices(date(2026, 12, 1), date(2026, 12, 3))
        self.assertEqual(len(slices), 3)
        self.assertEqual(slices[0], (T0, T0 + timedelta(hours=23, minutes=59, seconds=59)))

    def test_a_split_leaves_no_gap_and_no_overlap(self):
        (a, b), (c, d) = m.split_window(T0, T0 + timedelta(seconds=9))
        self.assertEqual((a, d, c - b), (T0, T0 + timedelta(seconds=9), timedelta(seconds=1)))
        with self.assertRaises(ValueError):
            m.split_window(T0, T0)

    def test_a_full_slice_is_split_until_it_is_below_the_search_limit(self):
        # One run a minute for a day: 1440, over the 1000 a query returns.
        everything = [run(i, i, i + 1) for i in range(1440)]

        def get_page(start, end, page):
            hits = [r for r in everything if start <= m.parse_ts(r["created_at"]) <= end]
            shown = hits[:1000][(page - 1) * 100:page * 100]
            # The same run on two pages, as when the list moves under us.
            return {"total_count": len(hits), "workflow_runs": shown + shown[:1]}

        runs = m.list_runs(m.day_slices(date(2026, 12, 1), date(2026, 12, 1)), get_page)
        self.assertEqual(sorted(r["id"] for r in runs), list(range(1440)))


class CostReport(unittest.TestCase):
    def test_report_names_what_it_leaves_out(self):
        runs = [run(1, 0, 10), run(2, 0, 5, "cancelled"), run(3, 0, 30, event="pull_request")]
        jobs = {1: {"jobs": [job(0, 10)], "total": 1}, 3: {"jobs": [job(0, 30)], "total": 1}}
        out = m.render_cost_report(runs, jobs, date(2026, 12, 1), date(2026, 12, 7), NOW)
        self.assertIn("Pipelines-as-Code", out)
        self.assertIn("n/a (sampled)", out)
        self.assertIn("2 of 3 runs", out)
        self.assertIn("| `gui-tests` | push | 2 |", out)
        self.assertIn("| **all** | pull_request | 1 |", out)
        self.assertIn("| **all** | **all** | 3 |", out)

    def main(self, *extra, get):
        out, err = io.StringIO(), io.StringIO()
        with mock.patch.dict("os.environ", {"GITHUB_TOKEN": "x"}), \
                mock.patch.object(m.urllib.request, "urlopen", get), \
                redirect_stdout(out), redirect_stderr(err):
            code = m.main(["--repo", "o/r", "--since", "2026-12-01", "--until", "2026-12-02",
                           "--cost-report", *extra])
        return code, out.getvalue(), err.getvalue()

    def test_a_rate_limit_prints_no_partial_report(self):
        def limited(req, timeout):
            raise urllib.error.HTTPError(req.full_url, 403, "Forbidden", {"x-ratelimit-remaining": "0"}, None)

        code, out, err = self.main(get=limited)
        self.assertNotEqual(code, 0)
        self.assertEqual(out, "")
        self.assertIn("rate limit", err)

    def test_another_refusal_is_not_called_a_rate_limit(self):
        def forbidden(req, timeout):
            raise urllib.error.HTTPError(req.full_url, 403, "Forbidden", {"x-ratelimit-remaining": "9"},
                                         io.BytesIO(b"Resource not accessible by integration"))

        with self.assertRaises(urllib.error.HTTPError):
            self.main(get=forbidden)

    def test_an_api_that_keeps_failing_prints_no_report_and_exits_5(self):
        def broken(req, timeout):
            raise urllib.error.HTTPError(req.full_url, 500, "Server Error", {}, io.BytesIO(b""))

        with mock.patch.object(m, "_sleep", lambda seconds: None):
            code, out, err = self.main(get=broken)
        self.assertEqual(code, 5)
        self.assertEqual(out, "")
        self.assertIn("the API kept failing", err)
        self.assertIn("https://api.github.com/repos/o/r/actions/runs", err)
        self.assertIn("HTTP 500", err)

    def test_an_empty_window_still_reports(self):
        code, out, _ = self.main(get=lambda req, timeout: io.BytesIO(b'{"total_count": 0, "workflow_runs": []}'))
        self.assertEqual(code, 0)
        self.assertIn("| **all** | **all** | 0 |", out)

    def test_bad_dates_are_refused(self):
        for extra in (("--since", "2026-13-01"), ("--since", "2026-12-03"), ("--max-job-requests", "-1")):
            with self.assertRaises(SystemExit):
                self.main(*extra, get=None)


class JobDurationsReport(unittest.TestCase):
    def rows(self, jobs):
        """The report's table rows for one run that had these (name, job) pairs."""
        jobs = [{**item, "name": name, "status": "completed"} for name, item in jobs]
        out = m.render_job_durations_report(
            [run(1, 0, 10)], {1: {"jobs": jobs, "total": len(jobs)}}, date(2026, 12, 1), date(2026, 12, 7), NOW)
        return [line for line in out.splitlines() if line.startswith("| `")]

    def test_percentiles_and_the_cap_rounded_up_to_five_minutes(self):
        # 1..20 min: p95 is the 19th value; 1.5 x 19 = 28.5, so 30.
        jobs = [("test (a)", job(0, n)) for n in range(1, 21)] + [("test (b)", job(0, 1))] * 10
        self.assertEqual(self.rows(jobs), [
            "| `gui-tests` | test (a) | 20 | 10.5 | 19.0 | 20.0 | 30 | 0 |  |",
            "| `gui-tests` | test (b) | 10 | 1.0 | 1.0 | 1.0 | 10 | 0 |  |"])

    def test_only_verdicts_are_measured_and_cut_off_jobs_are_counted_apart(self):
        jobs = [("e2e", job(0, 10)), ("e2e", job(0, 20, "failure")),
                ("e2e", job(0, 300, "cancelled")), ("e2e", job(0, 360, "timed_out")),
                ("e2e", job(0, 90, "cancelled", None)), ("e2e", job(0, 90, "skipped")),
                ("never ran", job(0, 90, "skipped")), ("cut | off", job(0, 30, "cancelled"))]
        self.assertEqual(self.rows(jobs), [
            "| `gui-tests` | cut \\| off | 0 | n/a | n/a | n/a | n/a | 1 | provisional |",
            "| `gui-tests` | e2e | 2 | 15.0 | 20.0 | 20.0 | 30 | 2 | provisional |"])

    def test_nine_jobs_are_provisional_and_an_unfinished_one_is_not_measured(self):
        jobs = [{**job(0, 5), "name": "a", "status": "completed"}] * 9
        jobs.append({"name": "a", "status": "in_progress", "conclusion": None, "runner_id": 7})
        out = m.render_job_durations_report(
            [run(1, 0, 10)], {1: {"jobs": jobs, "total": 10}}, date(2026, 12, 1), date(2026, 12, 7), NOW)
        self.assertIn("| `gui-tests` | a | 9 | 5.0 | 5.0 | 5.0 | 10 | 0 | provisional |", out)

    def test_dispatch_fetches_within_the_budget_and_states_the_sample(self):
        calls = []

        def urlopen(req, timeout):
            calls.append(req.full_url)
            if "/jobs?" in req.full_url:
                data = {"total_count": 1, "jobs": [{**job(0, 12), "name": "test", "status": "completed"}]}
            elif "2026-12-01T00" in req.full_url:
                data = {"total_count": 3, "workflow_runs": [run(i, i, i + 1) for i in range(3)]}
            else:
                data = {"total_count": 0, "workflow_runs": []}
            return io.BytesIO(json.dumps(data).encode())

        out = io.StringIO()
        with mock.patch.dict("os.environ", {"GITHUB_TOKEN": "x"}), \
                mock.patch.object(m.urllib.request, "urlopen", urlopen), redirect_stdout(out):
            code = m.main(["--repo", "o/r", "--since", "2026-12-01", "--until", "2026-12-02",
                           "--job-durations-report", "--max-job-requests", "2"])
        self.assertEqual(code, 0)
        self.assertEqual(sum("/jobs?" in url for url in calls), 2)
        self.assertIn("2026-12-01 to 2026-12-02", out.getvalue())
        self.assertIn("2 of 3 runs", out.getvalue())
        self.assertIn("sample", out.getvalue())
        self.assertIn("| `gui-tests` | test | 2 | 12.0 | 12.0 | 12.0 | 20 | 0 | provisional |", out.getvalue())


class GetRetries(unittest.TestCase):
    URL = "https://api.github.com/repos/o/r/actions/artifacts?per_page=100&page=7"

    def get(self, *outcomes):
        """Call _get with urlopen answering each outcome in turn; return (result, calls, sleeps)."""
        calls, sleeps = [], []

        def urlopen(req, timeout):
            calls.append(req.full_url)
            outcome = outcomes[min(len(calls), len(outcomes)) - 1]
            if isinstance(outcome, BaseException):
                raise outcome
            return io.BytesIO(outcome)

        with mock.patch.object(m.urllib.request, "urlopen", urlopen), \
                mock.patch.object(m, "_sleep", sleeps.append):
            try:
                result = m._get(self.URL, "x")
            except Exception as error:  # the caller asserts on it
                result = error
        return result, calls, sleeps

    def http(self, code, headers=None, body=b""):
        return urllib.error.HTTPError(self.URL, code, "err", headers or {}, io.BytesIO(body))

    def test_a_500_then_success_returns_the_data(self):
        result, calls, sleeps = self.get(self.http(500), b'{"ok": 1}')
        self.assertEqual(result, {"ok": 1})
        self.assertEqual(len(calls), 2)
        self.assertEqual(sleeps, [2])

    def test_every_transient_status_is_retried(self):
        for code in (500, 502, 503, 504):
            result, calls, _ = self.get(self.http(code), b"[]")
            self.assertEqual(result, [], code)
            self.assertEqual(len(calls), 2, code)

    def test_a_timeout_or_connection_error_is_retried(self):
        errors = (
            urllib.error.URLError("reset"),
            TimeoutError("timed out"),
            ConnectionResetError("reset by peer"),
            http.client.RemoteDisconnected("Remote end closed connection without response"),
            http.client.IncompleteRead(b"[", 10),
        )
        for error in errors:
            result, calls, _ = self.get(error, b"[]")
            self.assertEqual(result, [], error)
            self.assertEqual(len(calls), 2, error)

    def test_repeated_500s_stop_after_four_attempts_and_name_the_page(self):
        result, calls, sleeps = self.get(self.http(500))
        self.assertIsInstance(result, m.ApiUnavailable)
        self.assertEqual(len(calls), 4)
        self.assertEqual(sleeps, [2, 4, 8])
        self.assertIn(self.URL, str(result))
        self.assertIn("page=7", str(result))
        self.assertIn("HTTP 500", str(result))

    def test_a_404_is_not_retried(self):
        result, calls, sleeps = self.get(self.http(404))
        self.assertIsInstance(result, urllib.error.HTTPError)
        self.assertEqual(result.code, 404)
        self.assertEqual(len(calls), 1)
        self.assertEqual(sleeps, [])

    def test_a_rate_limit_still_raises_without_retry(self):
        result, calls, sleeps = self.get(self.http(403, {"x-ratelimit-remaining": "0"}))
        self.assertIsInstance(result, m.RateLimited)
        self.assertEqual(len(calls), 1)
        self.assertEqual(sleeps, [])


def artifact(name, created, size=1, expired=False, expires=None):
    return {"name": name, "created_at": created, "expires_at": expires or
            (datetime.fromisoformat(created.replace("Z", "+00:00")) + timedelta(days=7)).isoformat(),
            "size_in_bytes": size, "expired": expired}


class ArtifactReport(unittest.TestCase):
    def test_artifact_day_boundaries_and_retention(self):
        artifacts = [
            artifact("before", "2026-12-11T23:59:59Z"),
            artifact("first", "2026-12-12T00:00:00Z", 20, True),
            artifact("last", "2026-12-25T23:59:59Z", 30),
            artifact("after", "2026-12-26T00:00:00Z"),
        ]
        report = m.render_artifact_report(artifacts, 999, date(2026, 12, 12), date(2026, 12, 25), NOW)
        self.assertIn("Repository-wide artifacts: **999**", report)
        self.assertIn("| 2026-12-12 | 1 | 20 | 1 |", report)
        self.assertIn("| 2026-12-25 | 1 | 30 | 0 |", report)
        self.assertIn("| 7 | 2 | 50 |", report)
        self.assertNotIn("| 2026-12-11 |", report)
        self.assertNotIn("| 2026-12-26 |", report)

    def test_fetch_includes_both_days_and_stops_after_an_old_page(self):
        calls = []
        pages = {
            1: {"total_count": 250, "artifacts": [
                artifact("until", "2026-12-13T23:59:59Z"),
                artifact("since", "2026-12-12T00:00:00Z"),
            ] + [artifact(f"in-range-{i}", "2026-12-13T12:00:00Z") for i in range(98)]},
            2: {"total_count": 250, "artifacts": [
                artifact(f"old-{i}", "2026-12-11T23:59:59Z") for i in range(100)
            ]},
        }

        def get_page(page):
            calls.append(page)
            return pages[page]

        found, total = m.fetch_artifacts(date(2026, 12, 12), date(2026, 12, 13), get_page, 600)
        self.assertEqual(calls, [1, 2])
        self.assertEqual(total, 250)
        self.assertEqual([item["name"] for item in found[:2]], ["until", "since"])
        self.assertEqual(len(found), 100)

    def test_fetch_deduplicates_artifacts_that_shift_between_pages(self):
        first_page = [dict(artifact("shared", "2026-12-12T00:00:00Z"), id=1)]
        first_page.extend(dict(artifact(f"first-{i}", "2026-12-12T00:00:00Z"), id=i + 2)
                          for i in range(99))
        second_page = [first_page[0]]
        second_page.extend(dict(artifact(f"second-{i}", "2026-12-12T00:00:00Z"), id=i + 101)
                           for i in range(99))
        pages = {
            1: {"total_count": 200, "artifacts": first_page},
            2: {"total_count": 200, "artifacts": second_page},
        }

        found, total = m.fetch_artifacts(
            date(2026, 12, 12), date(2026, 12, 12), lambda page: pages[page], 2)
        self.assertEqual(total, 200)
        self.assertEqual(len(found), 199)
        self.assertEqual(sum(item["name"] == "shared" for item in found), 1)

    def test_fetch_fails_instead_of_returning_partial_data_at_cap(self):
        calls = []

        def get_page(page):
            calls.append(page)
            return {"total_count": 300, "artifacts": [
                artifact(f"page-{page}-{i}", "2026-12-12T00:00:00Z") for i in range(100)
            ]}

        with self.assertRaises(m.ArtifactRequestLimit):
            m.fetch_artifacts(date(2026, 12, 12), date(2026, 12, 13), get_page, 2)
        self.assertEqual(calls, [1, 2])

    def test_request_cap_exits_without_printing_partial_report(self):
        page = {"total_count": 200, "artifacts": [
            artifact(f"item-{i}", "2026-12-12T00:00:00Z") for i in range(100)
        ]}
        out, err = io.StringIO(), io.StringIO()
        with mock.patch.dict("os.environ", {"GITHUB_TOKEN": "x"}), \
                mock.patch.object(m.urllib.request, "urlopen", lambda req, timeout: io.BytesIO(
                    json.dumps(page).encode())), redirect_stdout(out), redirect_stderr(err):
            code = m.main(["--repo", "o/r", "--since", "2026-12-12", "--until", "2026-12-13",
                           "--artifact-report", "--max-artifact-requests", "1"])
        self.assertNotEqual(code, 0)
        self.assertEqual(out.getvalue(), "")
        self.assertIn("request cap", err.getvalue())


def cache_entry(key, ref, size, accessed="2026-12-18T10:00:00Z", entry_id=None):
    return {"id": entry_id or f"{ref} {key}", "key": key, "ref": ref, "size_in_bytes": size,
            "created_at": "2026-12-18T10:00:00.123456Z", "last_accessed_at": accessed}


GIB = 1024 ** 3


class CacheReport(unittest.TestCase):
    def test_ref_kinds(self):
        for ref, kind in (("refs/heads/main", "main"), ("refs/pull/7/merge", "pull request"),
                          ("refs/tags/v1.0", "tag"), ("refs/heads/collab/x", "other"),
                          ("refs/heads/gh-readonly-queue/main/pr-1", "other")):
            with self.subTest(ref=ref):
                self.assertEqual(m.ref_kind(ref), kind)

    def test_key_family_strips_hashes_and_shas(self):
        sha = "0123456789abcdef0123456789abcdef01234567"
        for key, family in (
            (f"flatpak-letters-{sha}", "flatpak-letters-*"),
            ("v0-rust-lifafa-Linux-x64-1a2b3c4d-9e8f7a6b", "v0-rust-lifafa-Linux-x64-*-*"),
            (f"buildkit-blob-1-sha256:{sha}{sha[:24]}", "buildkit-blob-1-*"),
            (f"flatpak-builder-{sha}-x86_64", "flatpak-builder-*-x86_64"),
            ("iroh-relay-0.35.0-server-Linux", "iroh-relay-0.35.0-server-Linux"),
        ):
            with self.subTest(key=key):
                self.assertEqual(m.key_family(key), family)

    def test_report_totals_groups_and_unused_entries(self):
        caches = [
            cache_entry("rust-aaaaaaa1", "refs/heads/main", 2 * GIB, accessed="2026-12-19T10:00:00Z"),
            cache_entry("rust-bbbbbbb2", "refs/pull/7/merge", GIB),
            cache_entry("flatpak-x", "refs/tags/v1", GIB // 2),
        ]
        usage = {"active_caches_size_in_bytes": 7 * GIB // 2, "active_caches_count": 3}
        out = m.render_cache_report(usage, caches, datetime(2026, 12, 30, tzinfo=timezone.utc))
        self.assertIn("Total: **3.50 GB** in **3** caches", out)
        self.assertIn("| main | 2.00 | 1 |", out)
        self.assertIn("| pull request | 1.00 | 1 |", out)
        self.assertIn("| tag | 0.50 | 1 |", out)
        self.assertIn("| other | 0.00 | 0 |", out)
        self.assertIn("| `rust-*` | 3.00 | 2 |", out)
        self.assertIn("Not accessed since created: **2** of 3 listed", out)
        self.assertIn("`since` and `until` are ignored", out)

    def test_cli_pages_through_the_list_with_two_endpoints(self):
        first = [cache_entry(f"k{i}", "refs/heads/main", 1, entry_id=i) for i in range(100)]
        # An entry that moved between pages is listed twice and counted once.
        second = [first[0], cache_entry("last", "refs/heads/main", 1, entry_id=100)]
        urls = []

        def urlopen(req, timeout):
            urls.append(req.full_url)
            self.assertEqual(req.get_method(), "GET")
            if "/cache/usage" in req.full_url:
                body = {"active_caches_size_in_bytes": 101, "active_caches_count": 101}
            else:
                page = first if req.full_url.endswith("&page=1") else second
                body = {"total_count": 101, "actions_caches": page}
            return io.BytesIO(json.dumps(body).encode())

        out = io.StringIO()
        with mock.patch.dict("os.environ", {"GITHUB_TOKEN": "x"}), \
                mock.patch.object(m.urllib.request, "urlopen", urlopen), redirect_stdout(out):
            code = m.main(["--repo", "o/r", "--since", "2026-12-18", "--until", "2026-12-18",
                           "--cache-report"])
        self.assertEqual(code, 0)
        self.assertIn("of 101 listed", out.getvalue())
        self.assertEqual([u.split("?")[0].removeprefix(m.API) for u in urls],
                         ["/repos/o/r/actions/cache/usage"] + ["/repos/o/r/actions/caches"] * 2)


def log(*lines):
    """A job log as the API serves it: a BOM, then a timestamp before every line."""
    return "\ufeff" + "".join(f"2026-12-20T10:00:00.1234567Z {line}\r\n" for line in lines)


def step(action, *inputs):
    return [f"##[group]Run {action}", "with:", *(f"  {i}" for i in inputs), "env:", "  key: from-env", "##[endgroup]"]


RUST = step("Swatinem/rust-cache@v2.9.3", "shared-key: gui")
CACHE = step("actions/cache@v6.1.0", "path: /tmp/x", "key: lab-abc", "restore-keys: lab-")
RESTORE = step("actions/cache/restore@v6.1.0", "path: /tmp/x", "key: lab-abc")


class CacheHitReport(unittest.TestCase):
    def test_parses_both_actions(self):
        text = log(*RUST, 'Restored from cache key "v0-rust-a" full match: true.',
                   *RUST, 'Restored from cache key "v0-rust-b" full match: false.',
                   *RUST, "No cache found.",
                   *CACHE, "Cache restored from key: lab-abc",
                   *CACHE, "Cache hit for restore-key: lab-old", "Cache restored from key: lab-old",
                   *RESTORE, "Cache not found for input keys: lab-abc, lab-")
        self.assertEqual(m.restore_outcomes(text), [
            ("Swatinem/rust-cache", "exact"), ("Swatinem/rust-cache", "partial"), ("Swatinem/rust-cache", "miss"),
            ("actions/cache", "exact"), ("actions/cache", "partial"), ("actions/cache/restore", "miss")])

    def test_echoed_script_and_run_step_output_are_not_counted(self):
        text = log("##[group]Run echo 'No cache found.'",
                   "\x1b[36;1mecho 'No cache found.'\x1b[0m",
                   "No cache found.",  # inside the echo group
                   "##[endgroup]",
                   "Cache restored from key: printed-by-a-script",
                   *RUST, "  No cache found.", 'echo "No cache found."')
        self.assertEqual(m.restore_outcomes(text), [])

    def report(self, logs, *extra, jobs=None):
        """Run the CLI over one run whose jobs have these logs (bytes, str or an HTTP status)."""
        jobs = jobs or [{**job(0, 5), "id": i, "name": f"j{i}", "status": "completed",
                         "created_at": "2026-12-01T00:00:00Z"} for i in logs]
        requests = []

        def urlopen(req, timeout):
            requests.append(req)
            if req.full_url.endswith("/logs"):
                body = logs[int(req.full_url.split("/")[-2])]
                if isinstance(body, int):
                    raise urllib.error.HTTPError(req.full_url, body, "gone", {}, io.BytesIO(b""))
                return io.BytesIO(body.encode())
            if "/jobs?" in req.full_url:
                data = {"total_count": len(jobs), "jobs": jobs}
            elif "2026-12-01T00" in req.full_url:
                data = {"total_count": 1, "workflow_runs": [run(1, 0, 10)]}
            else:
                data = {"total_count": 0, "workflow_runs": []}
            return io.BytesIO(json.dumps(data).encode())

        out = io.StringIO()
        with mock.patch.dict("os.environ", {"GITHUB_TOKEN": "x"}), \
                mock.patch.object(m.urllib.request, "urlopen", urlopen), redirect_stdout(out):
            code = m.main(["--repo", "o/r", "--since", "2026-12-01", "--until", "2026-12-01",
                           "--cache-hit-report", *extra])
        self.assertEqual(code, 0)
        return out.getvalue(), [r for r in requests if r.full_url.endswith("/logs")]

    def test_counts_per_workflow_and_action_and_skips_expired_logs(self):
        out, requests = self.report({
            1: log(*RUST, 'Restored from cache key "a" full match: true.'),
            2: log(*RUST, "No cache found."),
            3: 404, 4: 410})
        self.assertIn("| `gui-tests` | Swatinem/rust-cache | 1 | 0 | 1 | 50.0% | 50.0% |", out)
        self.assertIn("1 of 1 runs", out)
        self.assertIn("2 of 4 jobs", out)
        self.assertIn("2 missing or expired", out)
        self.assertIn("type=gha` is not measured", out)
        self.assertEqual(len(requests), 4)

    def test_the_token_is_not_forwarded_to_the_redirect_target(self):
        _, (req,) = self.report({1: log("hello")})
        self.assertEqual(req.get_header("Authorization"), "Bearer x")
        redirected = m.urllib.request.HTTPRedirectHandler().redirect_request(
            req, None, 302, "Found", {}, "https://blob.example/log")
        self.assertIsNone(redirected.get_header("Authorization"))

    def test_log_downloads_stop_at_their_cap(self):
        out, requests = self.report({i: log(*RUST, "No cache found.") for i in range(1, 6)},
                                    "--max-log-requests", "2")
        self.assertEqual(len(requests), 2)
        self.assertIn("2 of 5 jobs", out)

    def test_jobs_that_never_ran_are_not_read(self):
        jobs = [{**job(0, 5, "skipped"), "id": 1, "name": "a", "status": "completed"},
                {**job(0, 5, "cancelled", None), "id": 2, "name": "b", "status": "completed"},
                {"id": 3, "name": "c", "status": "in_progress", "conclusion": None, "runner_id": 7,
                 "created_at": "2026-12-01T00:00:00Z"}]
        _, requests = self.report({}, jobs=jobs)
        self.assertEqual(requests, [])

    def test_no_restore_lines_is_no_data_and_not_zero_percent(self):
        out, _ = self.report({1: log("hello")})
        self.assertIn("No data", out)
        self.assertNotIn("%", out.split("No data")[1])
        self.assertNotIn("0.0%", out)


if __name__ == "__main__":
    unittest.main()
