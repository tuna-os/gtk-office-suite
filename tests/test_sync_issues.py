"""sync_issues.py turns render-lab verdicts into GitHub issues (#1200).

The real-document corpus files one issue per document that is not green,
under its own label and marker, so it never touches the fixtures' issues.
"""

import json
import os
import sys
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "tools", "render-lab"))

import sync_issues as si  # noqa: E402


def a_real_document():
    entry = json.load(open(si.REAL_CORPUS))[0]
    return entry, {
        "fixture": f"{entry['app']}/{entry['feature']}",
        "app": entry["app"],
        "feature": entry["feature"],
        "file": entry["file"],
        "expect": entry["expect"],
        "verdicts": {"A": "amber", "B": "red"},
        "metrics": {"A": {"verdict": "amber", "ink": 0.9}, "B": {"verdict": "red", "ink": 0.4}},
    }


class RealDocumentIssues(unittest.TestCase):
    def test_the_issue_names_the_document_its_licence_and_how_to_reproduce(self):
        entry, fx = a_real_document()
        text = si.body(fx, "https://example.invalid/run", "real")
        self.assertTrue(text.startswith(si.MARK_REAL.format(fx["fixture"])), "the marker that dedups it")
        self.assertIn(entry["page"], text)
        self.assertIn(entry["license"], text)
        self.assertIn("RENDER_LAB_CORPUS=real", text)
        self.assertIn("baseline-real.json", text)

    def test_its_marker_and_label_are_not_the_fixtures(self):
        _, fx = a_real_document()
        self.assertNotEqual(si.LABEL_REAL, si.LABEL)
        self.assertNotIn(si.MARK.format(fx["fixture"]), si.body(fx, None, "real"))

    def test_the_worst_tier_names_the_issue(self):
        _, fx = a_real_document()
        self.assertEqual(si.worst(fx["verdicts"]), "red")

    def test_lost_lines_and_page_columns(self):
        _, fx = a_real_document()
        fx["metrics"]["A"].update(lost_lines=3, page_count_match=False, pages_ours=5, pages_lo=6)
        for mode in ("real", "render", "export"):
            text = si.body(fx, None, mode)
            self.assertIn("| lost lines | pages |", text)
            rows = [l for l in text.splitlines() if l.startswith("| A |") or l.startswith("| B |")]
            self.assertEqual(len(rows), 2)
            self.assertTrue(rows[0].endswith("| 3 | 5/6 |"), rows[0])
            # B lacks the new keys: no lost-line count, pages assumed ok
            self.assertTrue(rows[1].endswith("| – | ok |"), rows[1])

    def test_mismatch_without_counts(self):
        self.assertEqual(si.pages_cell({"page_count_match": False}), "mismatch")

    def test_what_was_lost_names_text_and_missed_words(self):
        _, fx = a_real_document()
        fx["metrics"]["A"].update(
            lost_lines=1,
            lost_line_words=[[{"text": "Hello", "found": True}, {"text": "a|b`c", "found": False}]],
            missed_words=["a|b`c"],
        )
        for mode in ("real", "render", "export"):
            text = si.body(fx, None, mode)
            self.assertIn("### What was lost", text)
            self.assertIn("[Hello ~~a bc~~]", text)
            self.assertIn("Missed words: a bc", text)

    def test_what_was_lost_page_mismatch(self):
        sec = si.lost_section({"A": {"page_count_match": False, "pages_ours": 5, "pages_lo": 6}})
        self.assertIn("ours 5 slides/pages vs LibreOffice 6", sec)

    def test_what_was_lost_absent_without_keys(self):
        _, fx = a_real_document()
        self.assertEqual(si.lost_section(fx["metrics"]), "")
        self.assertEqual(si.lost_section({"A": {"lost_lines": 0, "page_count_match": True}}), "")
        self.assertNotIn("What was lost", si.body(fx, None, "real"))

    def test_what_was_lost_truncates(self):
        line = [{"text": "w", "found": False}]
        m = {"lost_lines": 25, "lost_line_words": [line] * 25, "missed_words": [f"x{i}" for i in range(40)]}
        sec = si.lost_section({"A": m})
        self.assertEqual(sec.count("[~~w~~]"), si.MAX_LOST_LINES)
        self.assertIn("x29", sec)
        self.assertNotIn("x30", sec)
        self.assertEqual(sec.count("…"), 2)

    def test_amber_on_words_lists_missed_words(self):
        sec = si.lost_section({"A": {"words": 0.82, "lost_lines": 0, "missed_words": ["a|b", "c"]}})
        self.assertIn("Tier A: found 82% of LibreOffice's words. Missed words: a b, c", sec)

    def test_words_at_threshold_list_nothing(self):
        self.assertEqual(si.lost_section({"A": {"words": 0.95, "missed_words": ["a"]}}), "")
        self.assertEqual(si.lost_section({"A": {"words": 0.90, "missed_words": ["a"]}}), "")
        self.assertEqual(si.lost_section({"A": {"words": 0.5}}), "")

    def test_amber_on_words_truncates(self):
        sec = si.lost_section({"A": {"words": 0.5, "missed_words": [f"x{i}" for i in range(40)]}})
        self.assertIn("x29", sec)
        self.assertNotIn("x30", sec)
        self.assertEqual(sec.count("…"), 1)

    def test_lost_lines_do_not_repeat_missed_words(self):
        m = {"words": 0.5, "lost_lines": 1, "lost_line_words": [[{"text": "w", "found": False}]], "missed_words": ["zz"]}
        self.assertEqual(si.lost_section({"A": m}).count("zz"), 1)

    def test_empty_row_matches_header_width(self):
        fx = {**a_real_document()[1], "metrics": {}}
        text = si.body(fx, None, "real")
        row = next(l for l in text.splitlines() if "missing" in l and l.startswith("| –"))
        self.assertEqual(row.count("|"), 11)


if __name__ == "__main__":
    unittest.main()


def a_summary(*docs):
    """A real-corpus summary: (app, feature, verdicts) per document."""
    return {"fixtures": [
        {"fixture": f"{app}/{feature}", "app": app, "feature": feature, "file": f"{feature}.x",
         "expect": feature, "verdicts": verdicts,
         "metrics": {t: {"verdict": v, "words": 0.8, "ssim": 0.6} for t, v in verdicts.items()}}
        for app, feature, verdicts in docs
    ]}


class RealDocumentTrackers(unittest.TestCase):
    """One tracker issue per app for the real documents (#3099)."""

    def run_sync(self, summary, existing):
        calls = []

        def gh(*args, input=None):
            calls.append((args, input))
            return "https://github.com/o/r/issues/900\n" if args[:2] == ("issue", "create") else ""

        original = si.gh
        si.gh = gh
        try:
            si.sync_real(summary, existing, [], "https://example.invalid/run", False)
        finally:
            si.gh = original
        return calls

    def test_one_tracker_per_app_lists_its_documents_worst_first(self):
        summary = a_summary(("tables", "b-sheet", {"A": "amber", "B": "amber"}),
                            ("tables", "a-sheet", {"A": "red", "B": "amber"}),
                            ("tables", "c-sheet", {"A": "green", "B": "green"}),
                            ("decks", "deck", {"A": "amber"}))
        calls = self.run_sync(summary, [])
        created = [(a, body) for a, body in calls if a[:2] == ("issue", "create")]
        self.assertEqual(len(created), 2)
        tables = next(body for a, body in created if "tables: 2 real documents" in " ".join(a))
        self.assertIn(si.MARK_REAL_TRACKER.format("tables"), tables)
        self.assertLess(tables.index("`a-sheet`"), tables.index("`b-sheet`"))
        self.assertNotIn("`c-sheet`", tables)

    def test_per_document_issues_close_into_the_trackers(self):
        summary = a_summary(("tables", "sheet", {"A": "amber"}))
        existing = [{"number": 7, "body": si.MARK_REAL_TRACKER.format("tables")},
                    {"number": 12, "body": si.MARK_REAL.format("tables/sheet")}]
        calls = self.run_sync(summary, existing)
        self.assertEqual(calls[0][0][:3], ("issue", "edit", "7"))
        close = [a for a, _ in calls if a[:3] == ("issue", "close", "12")]
        self.assertEqual(len(close), 1)
        self.assertIn("#7", close[0][-1])

    def test_a_tracker_closes_when_its_app_is_all_green(self):
        summary = a_summary(("decks", "deck", {"A": "green", "B": "green"}))
        calls = self.run_sync(summary, [{"number": 5, "body": si.MARK_REAL_TRACKER.format("decks")}])
        self.assertEqual([a[:3] for a, _ in calls], [("issue", "close", "5")])

    def test_a_fixture_issue_is_neither_tracker_nor_per_document(self):
        summary = a_summary(("tables", "sheet", {"A": "green"}))
        calls = self.run_sync(summary, [{"number": 3, "body": si.MARK.format("tables/sheet")}])
        self.assertEqual(calls, [])

    def test_a_tier_a_loss_names_the_document_the_line_and_the_missed_words(self):
        summary = a_summary(("decks", "b-deck", {"A": "amber"}), ("decks", "a-deck", {"A": "amber"}),
                            ("decks", "no-loss", {"A": "amber"}))
        for fx in summary["fixtures"][:2]:
            fx["metrics"]["A"].update(
                lost_lines=1, missed_words=["a|b`c"],
                lost_line_words=[[{"text": fx["feature"], "found": True}, {"text": "a|b`c", "found": False}]])
        text = si.tracker_body("decks", summary["fixtures"], "https://example.invalid/run")
        table, lost = text.split("### What tier A lost\n")
        self.assertIn("| `a-deck` |", table)
        lost = lost.split("###")[0]
        self.assertIn("`a-deck`\n\n- Tier A: lost 1 line(s): [a-deck ~~a bc~~]. Missed words: a bc", lost)
        self.assertLess(lost.index("`a-deck`"), lost.index("`b-deck`"), "the table's order")
        self.assertNotIn("`no-loss`", lost)
        self.assertNotIn("What was lost", text)

    def test_a_tier_b_loss_is_not_listed(self):
        summary = a_summary(("decks", "a-deck", {"A": "amber", "B": "amber"}),
                            ("decks", "b-deck", {"A": "amber", "B": "amber"}))
        a, b = summary["fixtures"]
        a["metrics"]["A"].update(page_count_match=False, pages_ours=5, pages_lo=6)
        for fx in (a, b):
            fx["metrics"]["B"].update(lost_lines=1, missed_words=["onlyinb"])
        lost = si.tracker_body("decks", [a, b], None).split("### What tier A lost\n")[1].split("###")[0]
        self.assertIn("`a-deck`", lost)
        self.assertNotIn("`b-deck`", lost)
        self.assertNotIn("Tier B", lost)
        self.assertNotIn("onlyinb", lost)

    def test_no_section_without_a_tier_a_loss(self):
        summary = a_summary(("decks", "a-deck", {"A": "amber", "B": "amber"}), ("decks", "b-deck", {"B": "red"}))
        summary["fixtures"][0]["metrics"]["B"].update(lost_lines=1, missed_words=["w"])
        self.assertNotIn("What tier A lost", si.tracker_body("decks", summary["fixtures"], None))

    def test_an_oversized_tracker_drops_whole_entries_and_says_how_many(self):
        n = 100
        summary = a_summary(*[("decks", f"deck-{i:03}", {"A": "amber"}) for i in range(n)])
        for fx in summary["fixtures"]:
            fx["metrics"]["A"].update(lost_lines=1, missed_words=["w" * 1000, "end"])
        text = si.tracker_body("decks", summary["fixtures"], "https://example.invalid/run")
        self.assertLessEqual(len(text), si.MAX_TRACKER_CHARS)
        self.assertLess(si.MAX_TRACKER_CHARS, 65536)
        self.assertEqual(text.count("| `deck-"), n)
        self.assertIn("https://example.invalid/run", text)
        self.assertIn("### How to move a document", text)
        self.assertIn("### Reproduce", text)
        kept = text.count("- Tier A: lost")
        self.assertGreater(kept, 0)
        self.assertEqual(text.count("w, end\n"), kept, "entries are kept whole")
        self.assertIn(f"`deck-{kept - 1:03}`\n\n- Tier A", text)
        self.assertIn(f"{n - kept} more document(s) left out", text)
