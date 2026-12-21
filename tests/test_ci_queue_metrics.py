"""scripts/ci_queue_metrics.py: pure metric functions, no network."""

import json
import sys
import unittest
from pathlib import Path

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


class OrgCountTest(unittest.TestCase):
    def test_skips_forbidden_and_missing_repos(self):
        import io
        import urllib.error
        from contextlib import redirect_stderr
        from unittest import mock

        def http(code):
            return urllib.error.HTTPError("u", code, "x", {}, None)

        def fake_fetch(repo, since, until, token):
            if repo == "o/private":
                raise http(403)
            if repo == "o/gone":
                raise http(404)
            if repo == "o/boom":
                raise http(500)
            return [{}, {}, {}]

        repos = [{"full_name": n} for n in ("o/a", "o/private", "o/gone", "o/b")]
        with mock.patch.object(m, "_paginate", lambda *a, **k: iter(repos)), \
                mock.patch.object(m, "fetch_jobs", fake_fetch):
            err = io.StringIO()
            with redirect_stderr(err):
                self.assertEqual(m.count_org_jobs("o", "d1", "d2", "t"), 6)
            self.assertIn("skipped 2", err.getvalue())
            repos.append({"full_name": "o/boom"})
            with self.assertRaises(urllib.error.HTTPError):
                m.count_org_jobs("o", "d1", "d2", "t")

    def test_rate_limited_repo_is_not_skipped(self):
        import io
        import json
        import urllib.error
        from unittest import mock

        repos = [{"full_name": "o/a"}]
        errors = [
            urllib.error.HTTPError(
                "u", 403, "rate limit", {"X-RateLimit-Remaining": "0"}, None
            ),
            urllib.error.HTTPError(
                "u",
                403,
                "Forbidden",
                {},
                io.BytesIO(json.dumps({
                    "message": "You have exceeded a secondary rate limit."
                }).encode()),
            ),
        ]
        with mock.patch.object(m, "_paginate", lambda *a, **k: iter(repos)):
            for error in errors:
                with self.subTest(error=str(error)), \
                        mock.patch.object(m, "fetch_jobs", side_effect=error):
                    with self.assertRaises(urllib.error.HTTPError):
                        m.count_org_jobs("o", "d1", "d2", "t")


if __name__ == "__main__":
    unittest.main()
