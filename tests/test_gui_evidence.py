#!/usr/bin/env python3
"""Tests for the GUI evidence pipeline's dependency-free parts.

collect_evidence.py and pr_comment.py decide what a reviewer sees about a
change. They run once per verification run, in CI, where a mistake shows
up as a wrong or empty comment long after the interesting run is gone —
so the report-building logic is tested here, in the fast PR lane, with no
display, no ffmpeg and no GUI dependencies.

The recorder's own ffmpeg handling is not tested here: it is exercised for
real by every recorded journey, and by the container image's build check.
"""

import json
import os
import sys
import tempfile
import unittest

GUI_DIR = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
                       "tests", "gui")
sys.path.insert(0, GUI_DIR)

import collect_evidence  # noqa: E402
import hashlib  # noqa: E402
import pr_comment  # noqa: E402


class HumanSizeTests(unittest.TestCase):
    def test_bytes_have_no_decimal_point(self):
        self.assertEqual(collect_evidence.human_size(512), "512 B")

    def test_scales_up(self):
        self.assertEqual(collect_evidence.human_size(1536), "1.5 KB")
        self.assertEqual(collect_evidence.human_size(5 * 1024 * 1024), "5.0 MB")


class MetadataTests(unittest.TestCase):
    def test_sidecar_is_used_when_present(self):
        with tempfile.TemporaryDirectory() as d:
            video = os.path.join(d, "LettersSmoke.test_launch.mp4")
            open(video, "wb").close()
            with open(os.path.join(d, "LettersSmoke.test_launch.json"), "w") as f:
                json.dump({"test": "LettersSmoke.test_launch", "app": "letters",
                           "outcome": "failed"}, f)
            meta = collect_evidence.load_metadata(video)
        self.assertEqual(meta["outcome"], "failed")
        self.assertEqual(meta["app"], "letters")

    def test_missing_sidecar_falls_back_to_the_filename(self):
        """A clip without metadata is still reported — as unknown, never as
        a pass. Reporting an unlabelled recording as green would be the
        one failure mode that matters here."""
        with tempfile.TemporaryDirectory() as d:
            video = os.path.join(d, "TablesSmoke.test_edit.mp4")
            open(video, "wb").close()
            meta = collect_evidence.load_metadata(video)
        self.assertEqual(meta["test"], "TablesSmoke.test_edit")
        self.assertEqual(meta["app"], "TablesSmoke")
        self.assertEqual(meta["outcome"], "unknown")

    def test_corrupt_sidecar_does_not_raise(self):
        with tempfile.TemporaryDirectory() as d:
            video = os.path.join(d, "DecksSmoke.test_slide.mp4")
            open(video, "wb").close()
            with open(os.path.join(d, "DecksSmoke.test_slide.json"), "w") as f:
                f.write("{not json")
            meta = collect_evidence.load_metadata(video)
        self.assertEqual(meta["outcome"], "unknown")


class SummaryMarkdownTests(unittest.TestCase):
    def bundle(self, entries, **kwargs):
        base = {"title": "Feature verification", "revision": "abcdef1234567890",
                "run_url": "https://example.test/run/1", "entries": entries,
                "recorded": len(entries),
                "failed": sum(1 for e in entries if e["outcome"] == "failed"),
                "ffmpeg": True}
        base.update(kwargs)
        return base

    def test_failure_is_visible_in_the_summary(self):
        md = collect_evidence.render_markdown(self.bundle([
            {"test": "A.test_one", "app": "letters", "outcome": "passed",
             "video": "a.mp4", "video_bytes": 1024, "duration_seconds": 3.2},
            {"test": "B.test_two", "app": "letters", "outcome": "failed",
             "video": "b.mp4", "video_bytes": 2048, "duration_seconds": 9.9},
        ]))
        self.assertIn("1 of 2 recorded journeys failed", md)
        self.assertIn("❌ failed", md)
        self.assertIn("`abcdef123456`", md)

    def test_empty_bundle_explains_a_missing_encoder(self):
        md = collect_evidence.render_markdown(self.bundle([], ffmpeg=False))
        self.assertIn("ffmpeg", md)
        self.assertNotIn("| Journey |", md)


class CommentTests(unittest.TestCase):
    def bundle(self, entries):
        return {"revision": "0123456789ab", "run_url": "https://example.test/run/2",
                "entries": entries}

    def passing_entry(self):
        return {"test": "LettersSmoke.test_launch", "outcome": "passed",
                "video": "clip.mp4", "gif": "clip.gif", "duration_seconds": 4.0}

    def test_marker_is_first_so_the_comment_can_be_found_and_updated(self):
        body = pr_comment.build(self.bundle([self.passing_entry()]))
        self.assertTrue(body.startswith(pr_comment.MARKER))

    def test_media_base_produces_inline_images(self):
        body = pr_comment.build(self.bundle([self.passing_entry()]),
                                media_base="https://media.test/pr-1/9/")
        self.assertIn("![LettersSmoke.test_launch](https://media.test/pr-1/9/clip.gif)", body)
        self.assertIn("https://media.test/pr-1/9/clip.mp4", body)

    def test_without_media_base_it_points_at_the_artifacts(self):
        body = pr_comment.build(self.bundle([self.passing_entry()]))
        self.assertNotIn("![", body)
        self.assertIn("artifacts", body)

    def test_failure_headline_states_the_count(self):
        entries = [self.passing_entry(),
                   {"test": "X.test_y", "outcome": "failed", "video": "x.mp4",
                    "gif": "x.gif", "duration_seconds": 1.0}]
        body = pr_comment.build(self.bundle(entries))
        self.assertIn("❌ 1 of 2 recorded journeys failed", body)

    def test_no_recordings_is_not_reported_as_success(self):
        body = pr_comment.build(self.bundle([]))
        self.assertIn("⚠️", body)
        self.assertNotIn("✅", body)


class TheLeadClipPlaysWithoutAClick(unittest.TestCase):
    """A body where every clip is behind a <details> is a body where
    nobody watches any of them."""

    def bundle(self, entries):
        return {"entries": entries, "revision": "abc123def4567890",
                "run_url": "https://example/run/1"}

    def entry(self, name, outcome="passed"):
        return {"test": name, "outcome": outcome, "video": f"{name}.mp4",
                "gif": f"{name}.gif", "duration_seconds": 3.0}

    def test_the_first_clip_is_not_collapsed(self):
        body = pr_comment.build(
            self.bundle([self.entry("A"), self.entry("B")]),
            media_base="https://media.test/x")
        before_details = body.split("<details>")[0]
        self.assertIn("![A](https://media.test/x/A.gif)", before_details)

    def test_the_remaining_clips_are_collapsed(self):
        body = pr_comment.build(
            self.bundle([self.entry("A"), self.entry("B")]),
            media_base="https://media.test/x")
        self.assertIn("<details>", body)
        after_details = body.split("<details>")[1]
        self.assertIn("![B](https://media.test/x/B.gif)", after_details)

    def test_a_failure_is_the_clip_shown_first(self):
        body = pr_comment.build(
            self.bundle([self.entry("A"), self.entry("B", "failed")]),
            media_base="https://media.test/x")
        before_details = body.split("<details>")[0]
        self.assertIn("![B](https://media.test/x/B.gif)", before_details)
        self.assertNotIn("![A]", before_details)

    def test_a_single_journey_adds_no_details_block_at_all(self):
        body = pr_comment.build(self.bundle([self.entry("A")]),
                                media_base="https://media.test/x")
        self.assertNotIn("<details>", body)
        self.assertIn("![A](https://media.test/x/A.gif)", body)


class ABodyNobodyReadsIsNotEvidence(unittest.TestCase):
    """A full smoke run records ~48 journeys. Embedding every clip buries
    the description the clips are meant to support."""

    def bundle(self, entries):
        return {"entries": entries, "revision": "abc", "run_url": "https://e/1"}

    def entry(self, name, outcome="passed"):
        return {"test": name, "outcome": outcome, "video": f"{name}.mp4",
                "gif": f"{name}.gif", "duration_seconds": 1.0}

    def test_a_long_run_embeds_a_sample_and_says_so(self):
        entries = [self.entry(f"J{i:02d}") for i in range(48)]
        body = pr_comment.build(self.bundle(entries),
                                media_base="https://media.test/x")
        embedded = body.count("![")
        self.assertEqual(embedded, 1 + pr_comment.EMBED_LIMIT)
        self.assertIn("remaining", body)
        # Every journey is still accounted for in the table.
        for i in range(48):
            self.assertIn(f"`J{i:02d}`", body)

    def test_a_short_run_embeds_everything_and_claims_no_overflow(self):
        entries = [self.entry(f"J{i}") for i in range(3)]
        body = pr_comment.build(self.bundle(entries),
                                media_base="https://media.test/x")
        self.assertEqual(body.count("!["), 3)
        self.assertNotIn("remaining", body)

    def test_failures_are_never_the_clips_dropped_by_the_cap(self):
        entries = [self.entry(f"J{i:02d}") for i in range(48)]
        entries[40] = self.entry("J40", "failed")
        entries[41] = self.entry("J41", "failed")
        body = pr_comment.build(self.bundle(entries),
                                media_base="https://media.test/x")
        self.assertIn("![J40](", body)
        self.assertIn("![J41](", body)
        # And the failure leads, ahead of any passing journey.
        before_details = body.split("<details>")[0]
        self.assertIn("![J40](", before_details)


class NoEvidenceBlockIsStillAReplaceableBlock(unittest.TestCase):
    """The no-evidence fallback used to be built by echo lines inside the
    workflow, which emitted the start marker and not the end one. A block
    the next run cannot replace cleanly is worse than no block."""

    REASON = "The recording job finished as `cancelled` without a bundle."

    def test_it_carries_both_markers(self):
        body = pr_comment.build({"entries": []}, no_evidence_reason=self.REASON)
        self.assertIn(pr_comment.MARKER, body)
        self.assertIn(pr_comment.END_MARKER, body)

    def test_it_states_the_reason_rather_than_a_generic_line(self):
        body = pr_comment.build({"entries": []}, no_evidence_reason=self.REASON)
        self.assertIn("cancelled", body)
        self.assertIn("⚠️", body)
        self.assertNotIn("✅", body)

    def test_a_real_run_replaces_it_completely(self):
        no_evidence = pr_comment.build({"entries": []}, no_evidence_reason=self.REASON)
        body = pr_comment.splice("My description.", no_evidence)
        real = pr_comment.build(
            {"entries": [{"test": "A.test_b", "outcome": "passed",
                          "video": "a.mp4", "gif": "a.gif",
                          "duration_seconds": 2.0}], "all_passed": True},
            media_base="https://media.test/x")
        updated = pr_comment.splice(body, real)
        self.assertNotIn("cancelled", updated)
        self.assertNotIn("⚠️", updated)
        self.assertIn("![A.test_b]", updated)
        self.assertTrue(updated.startswith("My description."))

    def test_without_a_reason_the_wording_is_unchanged(self):
        # The pre-existing "ran but recorded nothing" case, which is a
        # different thing from "the job did not produce a bundle".
        body = pr_comment.build({"entries": []})
        self.assertIn("No journey was recorded", body)


class SpliceIntoPullRequestBody(unittest.TestCase):
    """The evidence goes into the pull-request description, and the
    description is something a person also writes in. Only the marked
    region may ever be rewritten."""

    BLOCK = f"{pr_comment.MARKER}\nEVIDENCE v1\n{pr_comment.END_MARKER}"
    NEWER = f"{pr_comment.MARKER}\nEVIDENCE v2\n{pr_comment.END_MARKER}"

    def test_a_body_with_no_block_gets_one_appended(self):
        out = pr_comment.splice("My description.", self.BLOCK)
        self.assertTrue(out.startswith("My description."))
        self.assertIn("EVIDENCE v1", out)

    def test_a_second_run_replaces_rather_than_duplicates(self):
        once = pr_comment.splice("My description.", self.BLOCK)
        twice = pr_comment.splice(once, self.NEWER)
        self.assertEqual(twice.count(pr_comment.MARKER), 1)
        self.assertNotIn("EVIDENCE v1", twice)
        self.assertIn("EVIDENCE v2", twice)

    def test_prose_on_both_sides_of_the_block_survives(self):
        body = f"Intro.\n\n{self.BLOCK}\n\nTrailing note."
        out = pr_comment.splice(body, self.NEWER)
        self.assertIn("Intro.", out)
        self.assertIn("Trailing note.", out)
        self.assertNotIn("EVIDENCE v1", out)

    def test_a_start_marker_with_no_end_is_replaced_to_the_end(self):
        # What an older run's output looks like. Left alone it would grow a
        # second copy of the evidence on every push.
        body = f"Intro.\n\n{pr_comment.MARKER}\nsprawl\nmore sprawl\n"
        out = pr_comment.splice(body, self.NEWER)
        self.assertEqual(out.count(pr_comment.MARKER), 1)
        self.assertNotIn("sprawl", out)
        self.assertTrue(out.startswith("Intro."))

    def test_an_empty_body_does_not_get_a_leading_rule(self):
        out = pr_comment.splice("", self.BLOCK)
        self.assertTrue(out.startswith(pr_comment.MARKER), out)

    def test_build_emits_both_markers_so_splice_can_find_them(self):
        body = pr_comment.build({"entries": []})
        self.assertIn(pr_comment.MARKER, body)
        self.assertIn(pr_comment.END_MARKER, body)


def _write_clip(directory, name, outcome="passed", **over):
    """A clip plus the sidecar the producer writes, at schema v2."""
    video = os.path.join(directory, name + ".mp4")
    with open(video, "wb") as f:
        f.write(name.encode())
    meta = {"schema_version": collect_evidence.EVIDENCE_SCHEMA_VERSION,
            "test": name, "app": "letters", "outcome": outcome,
            "video": name + ".mp4",
            "video_sha256": hashlib.sha256(name.encode()).hexdigest(),
            "revision": "r1", "run_id": "9", "attempt": "1"}
    meta.update(over)
    meta = {k: v for k, v in meta.items() if v is not None}
    with open(os.path.join(directory, name + ".json"), "w") as f:
        json.dump(meta, f)
    return video


class FinalOutcomeTests(unittest.TestCase):
    """#1809: a recording never manufactures an "all passed" claim."""

    def collect(self, setup):
        with tempfile.TemporaryDirectory() as d, tempfile.TemporaryDirectory() as out:
            setup(d)
            return collect_evidence.collect(d, out, "t", gif=False)

    def test_normal_pass_is_all_passed_with_clip_revision(self):
        b = self.collect(lambda d: _write_clip(d, "A.t1"))
        self.assertTrue(b["all_passed"])
        self.assertEqual(b["revision"], "r1")
        self.assertIn("all recorded journeys passed", collect_evidence.render_markdown(b))

    #: Everything a published entry may carry. The collector builds each
    #: entry from these keys and never copies a sidecar through, so a field
    #: a future producer adds (a path, an environment variable) is not
    #: published until it is added here on purpose (#1809).
    PUBLISHED_ENTRY_KEYS = {
        "test", "app", "outcome", "declared_outcome", "ledger_result", "problems",
        "revision", "run_id", "attempt", "video_sha256", "trust", "video",
        "video_bytes", "duration_seconds", "poster", "gif", "gif_bytes",
        "attempts", "junit_outcome",
    }

    def test_published_entries_are_allowlisted(self):
        def setup(d):
            _write_clip(d, "A.t1", home="/home/someone/private",
                        env={"GITHUB_TOKEN": "ghs_not_for_publishing"})
        with tempfile.TemporaryDirectory() as d, tempfile.TemporaryDirectory() as out:
            setup(d)
            b = collect_evidence.collect(d, out, "t", gif=False)
            with open(os.path.join(out, "evidence.json")) as f:
                written = f.read()
            with open(os.path.join(out, "summary.md")) as f:
                written += f.read()
        for entry in b["entries"]:
            self.assertLessEqual(set(entry), self.PUBLISHED_ENTRY_KEYS)
        self.assertNotIn("ghs_not_for_publishing", written)
        self.assertNotIn("/home/someone", written)

    def test_collector_environment_sha_is_not_the_revision(self):
        os.environ["GITHUB_SHA"] = "collector-sha"
        try:
            b = self.collect(lambda d: _write_clip(d, "A.t1"))
        finally:
            del os.environ["GITHUB_SHA"]
        self.assertEqual(b["revision"], "r1")
        self.assertEqual(b["entries"][0]["revision"], "r1")

    def test_skipped_is_not_a_pass(self):
        b = self.collect(lambda d: _write_clip(d, "A.t1", "skipped"))
        self.assertFalse(b["all_passed"])
        self.assertEqual(b["entries"][0]["ledger_result"], "not-run")
        self.assertNotIn("all recorded journeys passed", collect_evidence.render_markdown(b))

    def test_unknown_outcome_is_not_a_pass(self):
        b = self.collect(lambda d: _write_clip(d, "A.t1", "weird"))
        self.assertFalse(b["all_passed"])
        self.assertEqual(b["unverified"], 1)

    def test_missing_sidecar_is_not_a_pass(self):
        def setup(d):
            open(os.path.join(d, "A.t1.mp4"), "wb").close()
        b = self.collect(setup)
        self.assertFalse(b["all_passed"])

    def test_schema_mismatch_downgrades_a_pass(self):
        b = self.collect(lambda d: _write_clip(d, "A.t1", schema_version=1))
        self.assertFalse(b["all_passed"])
        self.assertEqual(b["entries"][0]["outcome"], "invalid")
        self.assertIn("schema_version", b["entries"][0]["problems"][0])

    def test_stale_clip_with_wrong_hash_is_not_a_pass(self):
        b = self.collect(lambda d: _write_clip(d, "A.t1", video_sha256="0" * 64))
        self.assertFalse(b["all_passed"])

    def test_mixed_revisions_are_not_a_pass(self):
        def setup(d):
            _write_clip(d, "A.t1")
            _write_clip(d, "A.t2", revision="r2")
        b = self.collect(setup)
        self.assertFalse(b["all_passed"])
        self.assertEqual(b["revision"], "")
        self.assertTrue(any("mixed revision" in p for p in b["bundle_problems"]))

    def test_duplicate_ids_are_not_a_pass(self):
        def setup(d):
            _write_clip(d, "A.t1")
            _write_clip(d, "B.t1", test="A.t1")
        b = self.collect(setup)
        self.assertFalse(b["all_passed"])
        self.assertTrue(any("duplicate" in p for p in b["bundle_problems"]))

    def test_a_pass_after_a_failed_attempt_is_flaky_and_keeps_both(self):
        """A diagnostic rerun keeps the first failure: the journey is
        flaky, never passed, and both attempts stay in the bundle."""
        def setup(d):
            _write_clip(d, "A.t1.1", "failed", test="A.t1", attempt="1")
            _write_clip(d, "A.t1.2", "passed", test="A.t1", attempt="2")
            _write_clip(d, "B.t1")
        b = self.collect(setup)
        self.assertFalse(b["all_passed"])
        self.assertEqual(b["recorded"], 3)
        self.assertEqual((b["failed"], b["flaky"], b["passed"]), (1, 1, 1))
        self.assertEqual(b["bundle_problems"], [], "a retry is a history, not a duplicate")
        flaky = next(e for e in b["entries"] if e["outcome"] == "flaky")
        self.assertEqual(flaky["ledger_result"], "unknown")
        self.assertEqual([a["outcome"] for a in flaky["attempts"]], ["failed", "passed"])
        self.assertIn("flaky", collect_evidence.render_markdown(b))

    def test_a_flaky_journey_stays_flaky_beside_its_final_junit_pass(self):
        def setup(d):
            _write_clip(d, "A.t1.1", "failed", test="A.t1", attempt="1")
            _write_clip(d, "A.t1.2", "passed", test="A.t1", attempt="2")
        with tempfile.TemporaryDirectory() as d, tempfile.TemporaryDirectory() as out:
            setup(d)
            junit = os.path.join(d, "j.xml")
            with open(junit, "w") as f:
                f.write('<testsuite><testcase classname="m.A" name="t1"/></testsuite>')
            b = collect_evidence.collect(d, out, "t", gif=False, junit=junit)
        outcomes = sorted(e["outcome"] for e in b["entries"])
        self.assertEqual(outcomes, ["failed", "flaky"])
        self.assertFalse(b["all_passed"])

    def test_a_repeated_attempt_number_is_still_a_duplicate(self):
        def setup(d):
            _write_clip(d, "A.t1.1", test="A.t1", attempt="1")
            _write_clip(d, "A.t1.b", test="A.t1", attempt="1")
        b = self.collect(setup)
        self.assertFalse(b["all_passed"])
        self.assertTrue(any("duplicate" in p for p in b["bundle_problems"]))

    def test_retries_from_another_run_are_not_a_history(self):
        def setup(d):
            _write_clip(d, "A.t1.1", "failed", test="A.t1", attempt="1", run_id="9")
            _write_clip(d, "A.t1.2", test="A.t1", attempt="2", run_id="10")
        b = self.collect(setup)
        self.assertFalse(b["all_passed"])
        self.assertTrue(any("duplicate" in p for p in b["bundle_problems"]))

    def test_only_allowlisted_sidecar_fields_are_published(self):
        """#1809: the bundle is built from a fixed set of keys. A sidecar
        field the collector doesn't know (an environment dump, a token) is
        never copied into evidence.json or the summary."""
        def setup(d):
            _write_clip(d, "A.t1", env={"GITHUB_TOKEN": "ghs_not_a_real_token"},
                        home="/home/runner/secret-path")
        with tempfile.TemporaryDirectory() as d, tempfile.TemporaryDirectory() as out:
            setup(d)
            b = collect_evidence.collect(d, out, "t", gif=False)
            with open(os.path.join(out, "evidence.json")) as f:
                published = f.read()
            with open(os.path.join(out, "summary.md")) as f:
                published += f.read()
        self.assertTrue(b["all_passed"])
        for leaked in ("ghs_not_a_real_token", "GITHUB_TOKEN", "secret-path"):
            self.assertNotIn(leaked, published)

    def test_failed_beside_passed_is_reported_failed(self):
        def setup(d):
            _write_clip(d, "A.t1")
            _write_clip(d, "A.t2", "failed")
        b = self.collect(setup)
        self.assertFalse(b["all_passed"])
        self.assertEqual(b["failed"], 1)

    def test_comment_headline_needs_all_passed(self):
        b = self.collect(lambda d: _write_clip(d, "A.t1", "skipped"))
        self.assertNotIn("✅", pr_comment.build(b).split("\n")[1])


class JunitJoinTests(unittest.TestCase):
    def run_with(self, cases, clips):
        with tempfile.TemporaryDirectory() as d, tempfile.TemporaryDirectory() as out:
            for name, outcome in clips:
                _write_clip(d, name, outcome)
            xml = "".join(
                f'<testcase classname="tests.gui.t.{c}" name="{n}">{body}</testcase>'
                for c, n, body in cases)
            path = os.path.join(d, "j.xml")
            open(path, "w").write(f"<testsuites><testsuite>{xml}</testsuite></testsuites>")
            return collect_evidence.collect(d, out, "t", gif=False, junit=path)

    def test_agreeing_pass(self):
        b = self.run_with([("A", "t1", "")], [("A.t1", "passed")])
        self.assertTrue(b["all_passed"])

    def test_junit_failure_overrides_clip_pass(self):
        b = self.run_with([("A", "t1", "<failure/>")], [("A.t1", "passed")])
        self.assertFalse(b["all_passed"])
        self.assertEqual(b["entries"][0]["outcome"], "failed")

    def test_junit_skip_vs_clip_pass_is_unverified(self):
        b = self.run_with([("A", "t1", "<skipped/>")], [("A.t1", "passed")])
        self.assertEqual(b["entries"][0]["outcome"], "invalid")
        self.assertFalse(b["all_passed"])

    def test_missing_junit_result_is_not_a_pass(self):
        b = self.run_with([], [("A.t1", "passed")])
        self.assertFalse(b["all_passed"])

    def test_duplicate_junit_results_conflict(self):
        b = self.run_with([("A", "t1", ""), ("A", "t1", "<failure/>")], [("A.t1", "passed")])
        self.assertFalse(b["all_passed"])
        self.assertTrue(any("conflicting" in p for p in b["bundle_problems"]))

    def test_unreadable_junit_is_not_a_pass(self):
        with tempfile.TemporaryDirectory() as d, tempfile.TemporaryDirectory() as out:
            _write_clip(d, "A.t1")
            b = collect_evidence.collect(d, out, "t", gif=False, junit=os.path.join(d, "no.xml"))
        self.assertFalse(b["all_passed"])


class ProducerCollectorAgreementTests(unittest.TestCase):
    def test_schema_versions_match(self):
        src = open(os.path.join(GUI_DIR, "framework", "base.py")).read()
        self.assertIn(
            f"EVIDENCE_SCHEMA_VERSION = {collect_evidence.EVIDENCE_SCHEMA_VERSION}\n", src)

    def test_producer_writes_final_outcome_after_teardown(self):
        src = open(os.path.join(GUI_DIR, "framework", "base.py")).read()
        tear = src[src.index("    def tearDown(self):"):src.index("tolerated_gtk_criticals: tuple")]
        self.assertLess(tear.index("_check_gtk_diagnostics()"),
                        tear.index("self._finish_recording(outcome)"))
        self.assertIn("finally:", tear)


if __name__ == "__main__":
    unittest.main()
