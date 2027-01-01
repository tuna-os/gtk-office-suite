"""The scheduled stack is spread out, and nothing cancels a daily run (#3198)."""

import glob
import os
import unittest

import yaml

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# There are more daily workflows than hours in 02-12 UTC. These run one short
# advisory or release-age check on a schedule, so they may share an hour.
SHORT = {
    "lifafa.yml",
    "lifafa-release.yml",
    "mandelbrot.yml",
    "unreleased-security-fixes.yml",
}


def scheduled():
    """(file, workflow, minute, hours, weekday) for every cron."""
    for path in sorted(glob.glob(os.path.join(ROOT, ".github", "workflows", "*.yml"))):
        with open(path, encoding="utf-8") as handle:
            wf = yaml.safe_load(handle)
        # PyYAML reads the bare key `on` as True.
        triggers = wf.get("on", wf.get(True))
        if not isinstance(triggers, dict):
            continue
        for entry in triggers.get("schedule", []):
            minute, hours, _, _, weekday = entry["cron"].split()
            yield os.path.basename(path), wf, minute, hours.split(","), weekday


def daily():
    return [c for c in scheduled() if c[4] == "*"]


class ScheduleStagger(unittest.TestCase):
    def test_no_two_workflows_start_in_the_same_minute(self):
        crons = list(scheduled())
        for i, (a, _, minute, hours, day) in enumerate(crons):
            for b, _, other_minute, other_hours, other_day in crons[i + 1:]:
                same_day = "*" in (day, other_day) or day == other_day
                if a != b and same_day and minute == other_minute:
                    self.assertFalse(set(hours) & set(other_hours), f"{a} and {b}")

    def test_daily_workflows_have_an_hour_each(self):
        taken = {}
        for name, _, _, hours, _ in daily():
            if name not in SHORT:
                for hour in hours:
                    self.assertNotIn(hour, taken, f"{name} and {taken.get(hour)}")
                    taken[hour] = name

    def test_documented_ordering(self):
        at = {name: (int(h[0]), int(m)) for name, _, m, h, _ in daily()}
        for first, then in (
            ("nightly.yml", "gui-tests.yml"),
            ("nightly.yml", "autorelease.yml"),
            ("lifafa.yml", "app-autorelease.yml"),
            ("mandelbrot.yml", "app-autorelease.yml"),
        ):
            self.assertLess(at[first], at[then], f"{first} before {then}")

    def test_a_daily_run_is_never_cancelled(self):
        for name, wf, _, _, _ in daily():
            group = wf.get("concurrency")
            if group is None:
                continue
            self.assertNotIn("github.run_id", group["group"], name)
            cancel = str(group.get("cancel-in-progress", False))
            # Either off, or an expression naming only the events it cancels.
            self.assertNotEqual(cancel, "True", name)
            self.assertNotIn("'schedule'", cancel, name)
            self.assertNotIn("!", cancel, name)


if __name__ == "__main__":
    unittest.main()
