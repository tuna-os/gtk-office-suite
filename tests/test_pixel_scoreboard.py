"""The pixel scoreboard (tools/render-lab/pixel_diff.py, pixel_board.py).

The render lab ranks every document by how far our pixels are from
LibreOffice's, worst first, so work goes to the worst diff first. These
pin what the ranking means: identical pages score 0, a missing or extra
page counts as a full miss, a whole-page shift is drift (the page score
sees it, the within-lines score forgives it), the board lists the worst
document first, and the scores a board publishes read back for the next
run's change column.
"""

import json
import os
import sys
import tempfile
import unittest

from PIL import Image, ImageDraw

LAB = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "tools", "render-lab")
sys.path.insert(0, LAB)

import craft_render  # noqa: E402
import pixel_board  # noqa: E402
import pixel_diff  # noqa: E402


def page(path, dy=0, text=True):
    """A white page with three black bars (stand-ins for lines), moved down
    by `dy` pixels."""
    img = Image.new("L", (200, 160), 255)
    d = ImageDraw.Draw(img)
    if text:
        for i in range(3):
            y = 20 + 30 * i + dy
            d.rectangle([20, y, 160, y + 8], fill=0)
    img.save(path)


class Scoring(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.out = self.tmp.name

    def tearDown(self):
        self.tmp.cleanup()

    def doc(self, name, lo, ours):
        """A document: LibreOffice's pages and ours, each a list of dy
        (None: a blank page)."""
        d = os.path.join(self.out, "letters", name)
        os.makedirs(d)
        for n, dy in enumerate(lo, 1):
            page(os.path.join(d, f"lo-{n}.png"), dy or 0, dy is not None)
        for n, dy in enumerate(ours, 1):
            page(os.path.join(d, f"A-{n}.png"), dy or 0, dy is not None)

    def test_scores_against_office_pages_when_asked(self):
        """The Office reference tier (#1534): with ref="office" a document is
        scored against office-N.png, and only documents that have them."""
        self.doc("both", [0], [0])
        self.doc("lo-only", [0], [0])
        d = os.path.join(self.out, "letters", "both")
        page(os.path.join(d, "office-1.png"), 12)
        got = pixel_diff.measure(self.out, "letters", "A", 64, False, ref="office")
        self.assertEqual(list(got), ["letters/both"])
        self.assertGreater(got["letters/both"]["score"], 0.0)
        lo = pixel_diff.measure(self.out, "letters", "A", 64, False)
        self.assertEqual(lo["letters/both"]["score"], 0.0)

    def test_identical_pages_score_zero(self):
        self.doc("same", [0, 0], [0, 0])
        r = pixel_diff.measure(self.out, "letters", "A", 64, False)["letters/same"]
        self.assertEqual(r["score"], 0.0)
        self.assertEqual(r["band"], 0.0)

    def test_a_shift_is_drift_the_page_sees_and_lines_forgive(self):
        self.doc("shifted", [0], [12])
        r = pixel_diff.measure(self.out, "letters", "A", 64, False)["letters/shifted"]
        self.assertGreater(r["score"], 0.5)
        self.assertLess(r["band"], 0.01)

    def test_a_missing_or_extra_page_is_a_full_miss(self):
        self.doc("short", [0, 0], [0])
        self.doc("long", [0], [0, 0])
        report = pixel_diff.measure(self.out, "letters", "A", 64, False)
        self.assertAlmostEqual(report["letters/short"]["score"], 0.5)
        self.assertAlmostEqual(report["letters/long"]["score"], 0.5)

    def test_the_board_lists_the_worst_first_with_its_change(self):
        self.doc("good", [0], [0])
        self.doc("bad", [0], [12])
        report = pixel_diff.measure(self.out, "letters", "A", 64, False)
        board = pixel_diff.scoreboard(report, "Board", previous={"letters/bad": 0.9})
        rows = [line for line in board.splitlines() if line.startswith("| 1 ") or line.startswith("| 2 ")]
        self.assertIn("letters/bad", rows[0])
        self.assertIn("letters/good", rows[1])
        self.assertIn(" new |", rows[1])
        self.assertIn(" +0.100 |", rows[0])

    def test_main_writes_the_scores_previous_reads(self):
        self.doc("good", [0], [0])
        board = os.path.join(self.out, "board.md")
        pixel_diff.main([self.out, "--scoreboard", board])
        with open(os.path.join(self.out, "pixel-scores.json")) as f:
            self.assertEqual(json.load(f), {"letters/good": 0.0})
        with open(board) as f:
            self.assertIn("`letters/good`", f.read())


class Board(unittest.TestCase):
    def test_a_published_body_carries_its_marker_and_scores(self):
        text = pixel_board.body("| table |", {"letters/x": 0.25}, "fixtures", "https://run")
        self.assertIn(pixel_board.MARK.format("fixtures"), text)
        self.assertEqual(json.loads(pixel_board.SCORES.search(text).group(1)), {"letters/x": 0.25})

    def publish(self, scores):
        import argparse
        from unittest import mock

        with tempfile.TemporaryDirectory() as d:
            b, s = os.path.join(d, "b.md"), os.path.join(d, "s.json")
            open(b, "w").write("| table |")
            open(s, "w").write(json.dumps(scores))
            a = argparse.Namespace(board=b, scores=s, key="fixtures", title="t", run_url=None)
            with mock.patch.object(pixel_board, "find", return_value=(7, "old")) as find, \
                    mock.patch.object(pixel_board, "gh", return_value="") as gh, \
                    mock.patch.object(pixel_board.subprocess, "run") as run:
                pixel_board.publish(a, [])
        return find, gh, run

    def test_an_empty_run_keeps_the_last_board(self):
        find, gh, run = self.publish({})
        find.assert_not_called()
        gh.assert_not_called()
        run.assert_not_called()

    def test_a_scored_run_still_edits_the_board(self):
        find, gh, run = self.publish({"letters/x": 0.25})
        find.assert_called_once()
        self.assertEqual(find.call_args[0][0], "fixtures")
        self.assertEqual(gh.call_args[0][:3], ("issue", "edit", "7"))


class CraftReference(unittest.TestCase):
    """The Craft engines as a second reference beside LibreOffice."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.out = self.tmp.name

    def tearDown(self):
        self.tmp.cleanup()

    def test_only_office_open_xml_has_a_craft_engine(self):
        self.assertEqual(craft_render.engine_for("a/report.DOCX"), "wordcraft-cli")
        self.assertEqual(craft_render.engine_for("budget.xlsm"), "gridcraft-cli")
        self.assertEqual(craft_render.engine_for("deck.pptx"), "deckcraft-cli")
        # GridCraft imports an .ods as data alone; the others do not open ODF.
        for name in ("sheet.ods", "letter.odt", "slides.odp", "data.csv", "old.doc"):
            self.assertIsNone(craft_render.engine_for(name))

    def test_a_missing_engine_skips_its_documents_without_failing(self):
        fixtures = os.path.join(self.out, "fixtures")
        os.makedirs(fixtures)
        with open(os.path.join(fixtures, "manifest.json"), "w") as f:
            json.dump([{"app": "letters", "feature": "memo", "file": "memo.docx"},
                       {"app": "tables", "feature": "plan", "file": "plan.ods"}], f)
        empty = os.path.join(self.out, "no-engines")
        os.makedirs(empty)
        old_path = os.environ.get("PATH", "")
        os.environ["PATH"] = empty
        try:
            rc = craft_render.main([fixtures, os.path.join(self.out, "out"), "--craft-bin", empty])
        finally:
            os.environ["PATH"] = old_path
        self.assertEqual(rc, 0)
        self.assertFalse(os.path.exists(os.path.join(self.out, "out", "letters", "memo")))

    def test_pixel_diff_scores_ours_and_libreoffice_against_craft(self):
        d = os.path.join(self.out, "decks", "talk")
        os.makedirs(d)
        page(os.path.join(d, "lo-1.png"), 12)
        page(os.path.join(d, "A-1.png"), 0)
        page(os.path.join(d, "craft-1.png"), 0)
        ours = pixel_diff.measure(self.out, "decks", "A", 64, False, ref="craft")
        self.assertEqual(ours["decks/talk"]["score"], 0.0)
        lo = pixel_diff.measure(self.out, "decks", "lo", 64, False, ref="craft")
        self.assertGreater(lo["decks/talk"]["score"], 0.0)
        pixel_diff.main([self.out, "--app", "decks", "--ref", "craft"])
        self.assertTrue(os.path.exists(os.path.join(self.out, "pixel-scores-craft.json")))


if __name__ == "__main__":
    unittest.main()
