"""CI runs tuna-os/ci's job-timeout audit on this repository (#3199)."""

import pathlib
import re
import unittest

CI = pathlib.Path(__file__).resolve().parents[1] / ".github/workflows/ci.yml"


class TimeoutAuditRuns(unittest.TestCase):
    def test_python_checks_runs_the_pinned_audit(self):
        job = CI.read_text().split("\n  python-checks:\n")[1].split("\n  advisories:\n")[0]
        self.assertRegex(job, r"repository: tuna-os/ci\n\s+ref: [0-9a-f]{40}\n")
        self.assertRegex(job, re.compile(r"scripts/timeout-audit\.py\S* --dir \.", re.M))


if __name__ == "__main__":
    unittest.main()
