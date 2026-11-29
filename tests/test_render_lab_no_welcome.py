"""Captures launch the apps without the suite's first-run welcome
(suite-common/src/welcome.rs). Each capture starts from a fresh home, so
the welcome was due on every launch and its dialog covered the page in the
Broadway screenshot: Tier B found no page under it and scored nothing, for
every fixture and real document, from #2161 (12 November) on."""

import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "tools", "render-lab"))

try:
    import capture
except ImportError:  # pragma: no cover - the render lab's own image has its imports
    capture = None


@unittest.skipIf(capture is None, "the render lab's imports")
class NoWelcomeTest(unittest.TestCase):
    def test_the_capture_environment_turns_the_welcome_off(self):
        env = capture.base_env(tempfile.mkdtemp())
        self.assertEqual(env.get("SUITE_NO_WELCOME"), "1")

    def test_the_welcome_reads_the_variable_the_lab_sets(self):
        welcome = os.path.join(os.path.dirname(__file__), "..", "suite-common", "src", "welcome.rs")
        with open(welcome, encoding="utf-8") as f:
            self.assertIn('pub const OPT_OUT_ENV: &str = "SUITE_NO_WELCOME";', f.read())


if __name__ == "__main__":
    unittest.main()
