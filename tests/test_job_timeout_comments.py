"""Job caps: a source for those above 60 minutes, and floors under low ones (#3199).

The timeout policy (docs/timeout-policy.md in tuna-os/ci) asks for a comment
on the `timeout-minutes` line, or directly above it. A job that builds a
container image gets at least 30 minutes (#3324): a measured duration that
hit the layer cache says nothing about the rebuild a miss costs. A small
sample can also miss slow runs, as it did for `letters-core`.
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

    def test_a_job_that_builds_an_image_gets_at_least_30(self):
        builds = re.compile(r"docker/build-push-action@|\b(docker|podman|buildah) (buildx )?(build|bud)\b")
        short = []
        for name in sorted(os.listdir(WORKFLOWS)):
            if not name.endswith((".yml", ".yaml")):
                continue
            with open(os.path.join(WORKFLOWS, name), encoding="utf-8") as handle:
                jobs = handle.read().partition("\njobs:\n")[2]
            # Two spaces and a key: the start of the next job.
            for job in re.split(r"(?m)^(?=  [\w-]+:\s*(?:#.*)?$)", jobs):
                cap = re.search(r"(?m)^ {4}timeout-minutes:\s*(\d+)", job)
                code = "\n".join(line for line in job.splitlines() if not line.lstrip().startswith("#"))
                if cap and int(cap[1]) < 30 and builds.search(code):
                    short.append(f"{name}:{job.split(':')[0].strip()} ({cap[1]})")
        self.assertEqual(short, [], "image-building jobs capped below 30 minutes")

    def test_letters_core_keeps_headroom_over_its_longest_run(self):
        with open(os.path.join(WORKFLOWS, "collab-apps.yml"), encoding="utf-8") as handle:
            job = handle.read().partition("\n  letters-core:\n")[2]
        cap = re.search(r"(?m)^ {4}timeout-minutes:\s*(\d+)", job)
        # 1.5x the longest of 35 runs, 8.1 min (2026-12-26..30), rounded up to 5.
        self.assertGreaterEqual(int(cap[1]), 15)


if __name__ == "__main__":
    unittest.main()
