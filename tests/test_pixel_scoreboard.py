"""The pixel scoreboard (tools/render-lab/pixel_diff.py, pixel_board.py).

The render lab ranks every document by how far our pixels are from
LibreOffice's, worst first, so work goes to the worst diff first. These
pin what the ranking means: identical pages score 0, a missing or extra
page counts as a full miss, a whole-page shift is drift (the page score
sees it, the within-lines score forgives it), the board lists the worst
document first, and the scores a board publishes read back for the next
run's change column. A Tables sheet is compared on its cells, not on the
printed page around them.
"""

import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
from unittest import mock

from PIL import Image, ImageDraw

LAB = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "tools", "render-lab")
sys.path.insert(0, LAB)

import compare  # noqa: E402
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


COLS, ROWS, CELL_W, CELL_H = 3, 6, 90, 24


def cells(draw, x0, y0, moved=0, missing=False):
    """The sheet's text, one bar per cell from (x0, y0). The middle cell of
    row 3 is `moved` px to the right, or `missing`."""
    for r in range(ROWS):
        for c in range(COLS):
            x, y = x0 + c * CELL_W + 8, y0 + r * CELL_H + 7
            if (r, c) == (2, 1):
                if missing:
                    continue
                x += moved
            draw.rectangle([x, y, x + 24 + 7 * ((r + c) % 3), y + 9], fill="black")


def printed_sheet(path):
    """A printed page as Calc draws it: the cells inside a black frame with
    boxed headings, in the middle of the paper's margins."""
    img = Image.new("RGB", (794, 1123), "white")
    d = ImageDraw.Draw(img)
    left, top, head_w, head_h = 75, 90, 30, 18
    right, bottom = left + head_w + COLS * CELL_W + 1, top + head_h + ROWS * CELL_H + 1
    for y in (top, top + head_h, bottom):
        d.line([left, y, right, y], fill="black")
    for x in (left, left + head_w, right):
        d.line([x, top, x, bottom], fill="black")
    cells(d, left + head_w + 1, top + head_h + 1)
    img.save(path)


def screen_sheet(path, **change):
    """Our capture of the same cells: shaded heading bands, no margins."""
    head_w, head_h = 44, 25
    img = Image.new("RGB", (head_w + COLS * CELL_W, head_h + ROWS * CELL_H), "white")
    d = ImageDraw.Draw(img)
    d.rectangle([0, 0, img.width, head_h - 1], fill=(240, 240, 240))
    d.rectangle([0, 0, head_w - 1, img.height], fill=(240, 240, 240))
    cells(d, head_w, head_h, **change)
    img.save(path)


class TablesScoring(unittest.TestCase):
    """Tables captures the grid on screen, LibreOffice prints a page: the two
    are compared on their cells, the way the tier verdicts align them."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.out = self.tmp.name
        # Pixels alone: no page is placed or picked by what tesseract reads.
        for name, value in (("page_bag", None), ("page_in_capture", None), ("word_overlap", 0.0)):
            patch = mock.patch.object(compare, name, return_value=value)
            patch.start()
            self.addCleanup(patch.stop)

    def sheet(self, name, lo=1, ours=1, **change):
        d = os.path.join(self.out, "tables", name)
        os.makedirs(d)
        for n in range(1, lo + 1):
            printed_sheet(os.path.join(d, f"lo-{n}.png"))
        for n in range(1, ours + 1):
            screen_sheet(os.path.join(d, f"A-{n}.png"), **change)
        return d

    def measure(self, name, overlay=False, tier="A"):
        return pixel_diff.measure(self.out, "tables", tier, 64, overlay)[f"tables/{name}"]

    def test_the_same_cells_on_paper_and_on_screen_score_near_zero(self):
        d = self.sheet("same")
        r = self.measure("same", overlay=True)
        self.assertLess(r["score"], 0.02)
        # The overlay is of the cells compared, not of the whole paper.
        with Image.open(os.path.join(d, "pixel-1.png")) as overlay:
            self.assertLess(overlay.height, 200)

    def test_a_moved_or_missing_cell_still_shows(self):
        self.sheet("moved", moved=20)
        self.sheet("missing", missing=True)
        self.assertGreater(self.measure("moved")["score"], 0.03)
        self.assertGreater(self.measure("missing")["score"], 0.03)

    def test_one_capture_is_scored_on_the_printed_page_that_shows_it(self):
        d = self.sheet("long", lo=3)
        for n in (1, 3):
            page(os.path.join(d, f"lo-{n}.png"))
        with mock.patch.object(compare, "pick_sheet_page", side_effect=lambda pages, ours: pages[1]):
            r = self.measure("long")
        self.assertLess(r["score"], 0.02)
        self.assertEqual((r["pages_ours"], r["pages_lo"], r["extra_pages"]), (1, 1, []))
        self.assertEqual(r["pages"][1]["reference"], "lo-2.png")

    def test_a_lost_or_extra_page_of_a_paged_capture_is_a_miss(self):
        self.assertIn("tables/paginated", compare.PAGED_DUMP)
        # One capture left: the whole sheet, its page breaks lost.
        self.sheet("paginated", lo=2, ours=1)
        self.sheet("paginated-letter", lo=3, ours=2)
        self.sheet("paginated-columns", lo=1, ours=2)
        lost = self.measure("paginated")
        self.assertAlmostEqual(lost["score"], 1 / 2, delta=0.02)
        self.assertEqual((lost["pages_ours"], lost["pages_lo"]), (1, 2))
        self.assertAlmostEqual(self.measure("paginated-letter")["score"], 1 / 3, delta=0.02)
        self.assertAlmostEqual(self.measure("paginated-columns")["score"], 1 / 2, delta=0.02)

    def test_a_sheet_that_cannot_be_aligned_is_named_and_scores_a_full_miss(self):
        self.sheet("fine")
        d = self.sheet("broken")
        with open(os.path.join(d, "A-1.png"), "w") as f:
            f.write("not a picture")
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            report = pixel_diff.measure(self.out, "tables", "A", 64, False)
        self.assertEqual(report["tables/broken"]["score"], 1.0)
        self.assertLess(report["tables/fine"]["score"], 0.02)
        self.assertIn("tables/broken", err.getvalue())
        self.assertNotIn("tables/fine", err.getvalue())

    def test_a_sheet_we_failed_to_capture_scores_a_full_miss(self):
        self.sheet("lost", ours=0)
        self.assertEqual(self.measure("lost")["score"], 1.0)

    def test_other_references_are_compared_page_on_page(self):
        d = self.sheet("same")
        printed_sheet(os.path.join(d, "craft-1.png"))
        with mock.patch.object(compare, "align", side_effect=AssertionError("aligned")):
            craft = pixel_diff.measure(self.out, "tables", "lo", 64, False, ref="craft")
            lo = self.measure("same", tier="lo")
        self.assertEqual(craft["tables/same"]["score"], 0.0)
        self.assertEqual(lo["score"], 0.0)


class Board(unittest.TestCase):
    def test_a_published_body_carries_its_marker_and_scores(self):
        text = pixel_board.body("| table |", {"letters/x": 0.25}, "fixtures", "https://run")
        self.assertIn(pixel_board.MARK.format("fixtures"), text)
        self.assertEqual(json.loads(pixel_board.SCORES.search(text).group(1)), {"letters/x": 0.25})

    def publish(self, scores):
        import argparse

        with tempfile.TemporaryDirectory() as d:
            b, s = os.path.join(d, "b.md"), os.path.join(d, "s.json")
            open(b, "w").write("| table |")
            open(s, "w").write(json.dumps(scores))
            a = argparse.Namespace(board=b, scores=s, key="fixtures", title="t", run_url=None, merge=False)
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


def entry(score, ours=1, lo=1):
    return {"score": score, "band": score / 2, "first_page": score, "pages_ours": ours, "pages_lo": lo}


class PartialPublish(unittest.TestCase):
    """A push to main renders only the apps it changed (#3521): its scores are
    merged into the published board, which keeps the other apps'."""

    def board_body(self, report, previous=None):
        scores = {k: v["score"] for k, v in report.items()}
        return pixel_board.body(pixel_diff.scoreboard(report, "Pixels", previous), scores, "fixtures", None)

    def publish(self, report, published):
        """`publish --merge` of `report` over the `published` body; the new body, or None."""
        with tempfile.TemporaryDirectory() as d:
            board, scores = os.path.join(d, "b.md"), os.path.join(d, "s.json")
            with open(board, "w") as f:
                f.write(pixel_diff.scoreboard(report, "Pixels"))
            with open(scores, "w") as f:
                json.dump({k: v["score"] for k, v in report.items()}, f)
            found = None if published is None else (7, published)
            with mock.patch.object(pixel_board, "find", return_value=found), \
                    mock.patch.object(pixel_board, "gh", return_value="") as gh, \
                    mock.patch.object(pixel_board.subprocess, "run"), \
                    contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                pixel_board.main(["publish", board, scores, "--key", "fixtures", "--title", "Pixels", "--merge"])
        return gh.call_args.kwargs["input"] if gh.called else None

    def test_the_other_apps_keep_their_rows_and_the_ranking_is_rebuilt(self):
        # The published board has a Change column of its own, as a second run's does.
        published = self.board_body({"letters/a": entry(0.5, 2, 3), "decks/a": entry(0.4),
                                     "decks/b": entry(0.1)}, previous={"decks/a": 0.2})
        text = self.publish({"decks/a": entry(0.9), "decks/b": entry(0.1), "decks/c": entry(0.2)}, published)
        self.assertEqual(json.loads(pixel_board.SCORES.search(text).group(1)),
                         {"letters/a": 0.5, "decks/a": 0.9, "decks/b": 0.1, "decks/c": 0.2})
        rows = [line for line in text.splitlines() if line.startswith("| ") and "`" in line]
        self.assertEqual(rows, [
            "| 1 | `decks/a` | 0.900 | +0.500 | 0.450 | 0.900 | 1/1 |",
            "| 2 | `letters/a` | 0.500 | = | 0.250 | 0.500 | 2/3 ⚠ |",
            "| 3 | `decks/c` | 0.200 | new | 0.100 | 0.200 | 1/1 |",
            "| 4 | `decks/b` | 0.100 | = | 0.050 | 0.100 | 1/1 |",
        ])
        self.assertIn("### Pixels", text)
        self.assertIn("4 documents; mean pixel miss **0.425**", text)

    def test_a_merged_board_can_be_merged_into_again(self):
        first = self.publish({"decks/a": entry(0.9)},
                             self.board_body({"letters/a": entry(0.5, 2, 3), "decks/a": entry(0.4)}))
        text = self.publish({"letters/a": entry(0.3)}, first)
        self.assertEqual(json.loads(pixel_board.SCORES.search(text).group(1)),
                         {"letters/a": 0.3, "decks/a": 0.9})

    def test_with_no_board_to_merge_into_nothing_partial_is_published(self):
        self.assertIsNone(self.publish({"decks/a": entry(0.9)}, None))

    def test_a_board_whose_rows_cannot_be_read_is_left_alone(self):
        published = self.board_body({"letters/a": entry(0.5)}).replace("| 1 | `letters/a`", "| gone")
        self.assertIsNone(self.publish({"decks/a": entry(0.9)}, published))
        self.assertIsNone(self.publish({"decks/a": entry(0.9)}, "edited by hand"))

    def test_the_workflow_merges_when_a_run_skipped_an_app(self):
        import yaml

        root = os.path.dirname(os.path.dirname(LAB))
        with open(os.path.join(root, ".github", "workflows", "render-parity.yml")) as f:
            steps = yaml.safe_load(f)["jobs"]["report-post"]["steps"]
        step = next(s for s in steps if s.get("name") == "Publish the pixel scoreboard")
        self.assertNotIn("skipped", step["if"])
        self.assertEqual(step["env"]["MERGE"], "${{ needs.report.outputs.skipped != '' && '--merge' || '' }}")
        self.assertIn("$MERGE", step["run"])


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
