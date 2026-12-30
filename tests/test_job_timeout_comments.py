"""A job cap above 60 minutes says where its figure comes from (#3199).

The timeout policy (docs/timeout-policy.md in tuna-os/ci) asks for a comment
on the `timeout-minutes` line, or directly above it.
"""

import os
import re
import unittest

WORKFLOWS = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), ".github", "workflows")


class LongCapsNameTheirSource(unittest.TestCase):
    def test_every_job_cap_above_60_has_a_comment(self):
        bare = []
        for name in sorted(os.listdir(WORKFLOWS)):
            if not name.endswith((".yml", ".yaml")):
                continue
            with open(os.path.join(WORKFLOWS, name), encoding="utf-8") as handle:
                lines = handle.read().splitlines()
            for number, line in enumerate(lines):
                # Four spaces: a job's key, not a step's.
                cap = re.match(r" {4}timeout-minutes:\s*(\d+)\s*(#.*)?$", line)
                if cap and int(cap[1]) > 60 and not cap[2] and not lines[number - 1].strip().startswith("#"):
                    bare.append(f"{name}:{number + 1}")
        self.assertEqual(bare, [], "caps above 60 minutes with no comment")


if __name__ == "__main__":
    unittest.main()
