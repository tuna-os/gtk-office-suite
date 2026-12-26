#!/usr/bin/env python3
"""Selection rules for the Lifafa release catch-up publisher."""

import sys
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO_ROOT / "tools" / "release"))

import lifafa_release  # noqa: E402


REPOSITORY = "tuna-os/gtk-office-suite"


def tag(name):
    return {"ref": f"refs/tags/{name}"}


def release(name, draft=False):
    return {"tag_name": name, "draft": draft}


def run(name, *, run_id, run_number, event="workflow_dispatch", status="completed",
        conclusion="success", repository=REPOSITORY, sha="a" * 40):
    return {
        "id": run_id,
        "run_number": run_number,
        "event": event,
        "status": status,
        "conclusion": conclusion,
        "head_branch": name,
        "head_sha": sha,
        "head_repository": {"full_name": repository},
    }


class LifafaTagOrdering(unittest.TestCase):
    def test_selects_highest_version_then_tuna_suffix_numerically(self):
        names = [
            "lifafa-v2.0.9-tuna20",
            "lifafa-v2.0.10-tuna2",
            "lifafa-v2.0.10-tuna11",
            "lifafa-v2.0.10-tuna3",
        ]
        self.assertEqual(lifafa_release.newest_tag([tag(name) for name in names]),
                         "lifafa-v2.0.10-tuna11")

    def test_equivalent_trailing_zero_versions_compare_as_equal(self):
        self.assertEqual(
            lifafa_release.tag_key("lifafa-v2.0-tuna3"),
            lifafa_release.tag_key("lifafa-v2.0.0-tuna3"),
        )

    def test_ignores_nonrelease_tags(self):
        self.assertEqual(
            lifafa_release.newest_tag([tag("lifafa-v2.0.0"), tag("lifafa-v2.0.0-tuna4")]),
            "lifafa-v2.0.0-tuna4",
        )


class LifafaRunSelection(unittest.TestCase):
    def select(self, runs):
        return lifafa_release.newest_build_run(runs, "lifafa-v2.0.0-tuna3", REPOSITORY)

    def test_only_uses_the_newest_run_for_this_tag_and_repository(self):
        expected = run("lifafa-v2.0.0-tuna3", run_id=12, run_number=12)
        runs = [
            run("lifafa-v2.0.0-tuna2", run_id=99, run_number=99),
            run("lifafa-v2.0.0-tuna3", run_id=10, run_number=10, event="push"),
            run("lifafa-v2.0.0-tuna3", run_id=11, run_number=11, event="schedule"),
            run("lifafa-v2.0.0-tuna3", run_id=13, run_number=13,
                repository="fork/gtk-office-suite"),
            expected,
        ]
        self.assertEqual(self.select(runs), expected)

    def test_an_in_progress_newest_run_skips_without_falling_back(self):
        older = run("lifafa-v2.0.0-tuna3", run_id=10, run_number=10, event="push")
        newer = run("lifafa-v2.0.0-tuna3", run_id=11, run_number=11, status="in_progress")
        with self.assertRaises(lifafa_release.SkipRelease):
            self.select([older, newer])

    def test_a_failed_newest_run_is_an_error_not_an_older_fallback(self):
        older = run("lifafa-v2.0.0-tuna3", run_id=10, run_number=10)
        newer = run("lifafa-v2.0.0-tuna3", run_id=11, run_number=11,
                    conclusion="failure")
        with self.assertRaisesRegex(lifafa_release.ReleaseError, "11.*failure"):
            self.select([older, newer])

    def test_a_missing_run_is_an_error(self):
        with self.assertRaisesRegex(lifafa_release.ReleaseError, "no Lifafa Flatpak run"):
            self.select([])

    def test_both_architecture_builds_must_succeed_exactly_once(self):
        jobs = [
            {"name": "Lifafa Flatpak (x86_64)", "conclusion": "success"},
            {"name": "Lifafa Flatpak (aarch64)", "conclusion": "success"},
        ]
        lifafa_release.require_both_builds(jobs, 19)
        for bad in (
            jobs[:1],
            [jobs[0], {**jobs[1], "conclusion": "failure"}],
            [*jobs, jobs[0]],
        ):
            with self.subTest(jobs=bad), self.assertRaisesRegex(
                lifafa_release.ReleaseError, "both architecture builds"
            ):
                lifafa_release.require_both_builds(bad, 19)


class LifafaReleaseOrdering(unittest.TestCase):
    def plan(self, tag_name, releases, tags=None, event=None):
        selected_run = event or run(
            tag_name, run_id=21, run_number=21, event="workflow_dispatch"
        )
        return lifafa_release.release_plan(
            mode="workflow_run" if event else "schedule",
            repository=REPOSITORY,
            tags=[tag(name) for name in (tags or [tag_name])],
            releases=releases,
            runs=[selected_run],
            event=selected_run,
        )

    def test_published_latest_tag_is_a_noop(self):
        with self.assertRaises(lifafa_release.SkipRelease):
            self.plan("lifafa-v2.0.0-tuna3", [release("lifafa-v2.0.0-tuna3")])

    def test_a_draft_release_is_completed_instead_of_skipped(self):
        result = self.plan("lifafa-v2.0.0-tuna3", [release("lifafa-v2.0.0-tuna3", draft=True)])
        self.assertEqual(result["tag"], "lifafa-v2.0.0-tuna3")

    def test_an_older_tag_never_overwrites_a_newer_published_release(self):
        newer = "lifafa-v2.0.0-tuna4"
        event = run("lifafa-v2.0.0-tuna3", run_id=22, run_number=22, event="push")
        with self.assertRaises(lifafa_release.SkipRelease):
            self.plan("lifafa-v2.0.0-tuna3", [release(newer)], event=event)

    def test_workflow_run_for_an_older_tag_skips_when_a_newer_tag_exists(self):
        event = run("lifafa-v2.0.0-tuna3", run_id=22, run_number=22, event="push")
        with self.assertRaises(lifafa_release.SkipRelease):
            self.plan("lifafa-v2.0.0-tuna3", [], tags=[
                "lifafa-v2.0.0-tuna3", "lifafa-v2.0.0-tuna4"
            ], event=event)


if __name__ == "__main__":
    unittest.main()
