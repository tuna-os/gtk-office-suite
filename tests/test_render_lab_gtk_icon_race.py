"""A capture that produced nothing (GTK's icon cache race, #1648, or a loss
with no signature, #1673) is run again, twice at most; one that stays empty
still counts (tools/render-lab/capture.py, retry_gtk_icon_race)."""

import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "tools", "render-lab"))

try:
    import capture
except ImportError:  # pragma: no cover - the render lab's own image has its imports
    capture = None

RACE = "(decks:6600): GLib-GObject-CRITICAL **: 06:15:04.701: object_ref: assertion '!object_already_finalized' failed\n"


@unittest.skipIf(capture is None, "the render lab's imports")
class GtkIconRaceTest(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp()
        self.log = os.path.join(self.dir, "A.log")

    def runs(self, logs, pages):
        """A fake capture that writes each run's log and returns its pages."""
        calls = []

        def run():
            with open(self.log, "w") as f:
                f.write(logs[len(calls)])
            calls.append(1)
            return pages[len(calls) - 1]

        return run, calls

    def test_a_raced_capture_runs_once_more(self):
        run, calls = self.runs([RACE, ""], [0, 2])
        self.assertEqual(capture.retry_gtk_icon_race(run, self.log), 2)
        self.assertEqual(len(calls), 2)
        with open(self.log + ".race") as f:
            self.assertIn("object_already_finalized", f.read(), "the raced run's log is kept")

    def test_racing_twice_still_fails(self):
        run, calls = self.runs([RACE] * 3, [0, 0, 0])
        self.assertEqual(capture.retry_gtk_icon_race(run, self.log), 0)
        self.assertEqual(len(calls), 3)

    def test_an_empty_capture_without_the_race_signature_is_run_again(self):
        run, calls = self.runs(["SIGSEGV\n", ""], [0, 1])
        self.assertEqual(capture.retry_gtk_icon_race(run, self.log), 1)
        self.assertEqual(len(calls), 2)
        self.assertTrue(os.path.exists(self.log + ".attempt1"), "the empty run's log is kept")

    def test_an_always_empty_capture_stops_after_the_retries(self):
        run, calls = self.runs(["panicked\n"] * 3, [0, 0, 0])
        self.assertEqual(capture.retry_gtk_icon_race(run, self.log), 0)
        self.assertEqual(len(calls), 1 + capture.EMPTY_CAPTURE_RETRIES)

    def test_a_capture_that_drew_is_not_run_again(self):
        run, calls = self.runs([RACE], [1])
        self.assertEqual(capture.retry_gtk_icon_race(run, self.log), 1, "a critical with pages drawn is not a lost capture")
        self.assertEqual(len(calls), 1)

    def test_an_export_with_no_pdf_counts_like_no_pages(self):
        run, calls = self.runs([RACE, ""], [None, 1])
        self.assertEqual(capture.retry_gtk_icon_race(run, self.log), 1)

    def test_every_empty_attempt_is_announced_with_its_log(self):
        """A capture the retry catches is a GitHub warning in the run, and
        the end of its log is in the job log (#1673: the artifacts that held
        the only evidence expired)."""
        import contextlib
        import io

        out, err = io.StringIO(), io.StringIO()
        run, calls = self.runs(["render-lab: no A-*.png; the app was killed by SIGSEGV\n", ""], [0, 1])
        before = list(capture.EMPTY_CAPTURES)
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            capture.retry_gtk_icon_race(run, self.log)
        self.assertIn("::warning::render-lab:", out.getvalue())
        self.assertIn("killed by SIGSEGV", err.getvalue())
        self.assertEqual(capture.EMPTY_CAPTURES, [before[0] + 1, before[1]])

    def test_a_capture_that_stays_empty_shows_its_last_log(self):
        import contextlib
        import io

        err = io.StringIO()
        run, calls = self.runs(["first\n", "second\n", "last attempt\n"], [0, 0, 0])
        before = list(capture.EMPTY_CAPTURES)
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(err):
            capture.retry_gtk_icon_race(run, self.log)
        self.assertIn("still empty", err.getvalue())
        self.assertIn("last attempt", err.getvalue())
        self.assertEqual(capture.EMPTY_CAPTURES, [before[0] + 2, before[1] + 1])


@unittest.skipIf(capture is None, "the render lab's imports")
class GtkPatchedTest(unittest.TestCase):
    """The render lab's GTK must carry the icon cache race fix (#2226): a
    CI image without it is an error, not a flake to retry (#1673)."""

    def setUp(self):
        self.path = os.path.join(tempfile.mkdtemp(), "gtk-patches")

    def test_a_patched_gtk_passes(self):
        with open(self.path, "w") as f:
            f.write("gtk-icon-cache-race.patch (#2226)\n")
        self.assertTrue(capture.check_gtk_patched(self.path, required=True))

    def test_an_unpatched_gtk_fails_under_ci(self):
        import contextlib
        import io

        with contextlib.redirect_stdout(io.StringIO()), self.assertRaises(SystemExit):
            capture.check_gtk_patched(self.path, required=True)

    def test_an_unpatched_gtk_only_warns_locally(self):
        import contextlib
        import io

        with contextlib.redirect_stderr(io.StringIO()):
            self.assertFalse(capture.check_gtk_patched(self.path, required=False))


class DescribeExitTest(unittest.TestCase):
    @unittest.skipIf(capture is None, "the render lab's imports")
    def test_how_the_app_ended(self):
        self.assertEqual(capture.describe_exit(-11), "was killed by SIGSEGV")
        self.assertEqual(capture.describe_exit(0), "exited with status 0")
        self.assertIn("did not quit", capture.describe_exit(None, timed_out=True))


if __name__ == "__main__":
    unittest.main()
