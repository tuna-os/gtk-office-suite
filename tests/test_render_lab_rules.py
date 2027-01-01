"""The render lab's OCR sees text, not the lines around it: erase_rules
removes grid-, border- and axis lines and coloured legend keys, and keeps
filled areas and glyphs (tools/render-lab/compare.py)."""

import os
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch

try:
    import numpy as np
    from PIL import Image  # noqa: F401  (compare.py imports it)
except ImportError:  # pragma: no cover - the render lab's own image has them
    np = None

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "tools", "render-lab"))


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class SheetReferenceScorecardTest(unittest.TestCase):
    def test_selected_reference_is_exported(self):
        import compare

        ours = "A-1.png"
        with tempfile.TemporaryDirectory() as d:
            pages = [os.path.join(d, f"lo-{n}.png") for n in range(1, 3)]
            strips = os.path.join(d, "lo-strips.png")
            for selected, page_number in ((pages[1], 2), (strips, None)):
                with self.subTest(reference=os.path.basename(selected)):
                    with (
                        patch.object(compare.glob, "glob", side_effect=[pages, [ours]]),
                        patch.object(compare, "sheet_reference", return_value=(selected, page_number)),
                        patch.object(
                            compare,
                            "align",
                            return_value=(
                                compare.Image.new("RGB", (2, 2)),
                                compare.Image.new("RGB", (2, 2)),
                                1.0,
                            ),
                        ),
                        patch.object(compare, "reference_words", return_value=[]),
                        patch.object(compare, "compare_page", return_value={
                            "ink": 1.0,
                            "words": 1.0,
                            "disp_pt": 0.0,
                            "colors": 1.0,
                            "ssim": 1.0,
                            "scale": 1.0,
                            "ref_words": 0,
                            "lost_lines": 0,
                            "missed_words": [],
                            "lost_line_words": [],
                        }),
                    ):
                        metrics = compare.score_fixture(
                            "tables", d, "A", {}, "real-competition-in-uk-electricity-markets-2025-data"
                        )

                    exported = compare.scorecard_metrics(metrics)
                    self.assertEqual(exported["lo_reference"], os.path.basename(selected))
                    self.assertEqual(exported.get("lo_page"), page_number)


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class EraseRulesTest(unittest.TestCase):
    def setUp(self):
        import compare

        self.compare = compare
        self.g = np.full((80, 120), 255, dtype=np.uint8)
        self.rgb = np.full((80, 120, 3), 255, dtype=np.uint8)

    def erased(self):
        return self.compare.erase_rules(self.g, self.rgb)

    def test_gridlines_and_their_crossings_go(self):
        self.g[20, :] = 180
        self.g[40, :] = 180
        self.g[:, 30] = 180
        self.g[:, 60] = 180
        self.assertTrue((self.erased() == 255).all())

    def test_a_fill_and_the_text_on_it_stay(self):
        self.g[10:50, 10:90] = 120  # a dark fill
        self.g[25:35, 40:42] = 255  # a light stroke of text on it
        out = self.erased()
        self.assertTrue((out[10:50, 10:90] == self.g[10:50, 10:90]).all())

    def test_a_short_stroke_is_text(self):
        self.g[30:32, 20:40] = 0  # 20 px: a glyph's bar, not a rule
        self.assertTrue((self.erased() == self.g).all())

    def test_a_coloured_legend_key_goes_but_a_black_square_stays(self):
        self.g[10:18, 10:18] = 110
        self.rgb[10:18, 10:18] = (0x4F, 0x81, 0xBD)
        self.g[40:48, 10:18] = 0  # black: could be a glyph
        self.rgb[40:48, 10:18] = (0, 0, 0)
        out = self.erased()
        self.assertTrue((out[10:18, 10:18] == 255).all())
        self.assertTrue((out[40:48, 10:18] == 0).all())

    def test_a_dark_purple_legend_key_goes_but_grey_stays(self):
        self.g[10:18, 10:18] = 115
        self.rgb[10:18, 10:18] = (128, 100, 162)  # chart-pie Q4
        self.g[40:48, 10:18] = 100
        self.rgb[40:48, 10:18] = (100, 100, 100)
        out = self.erased()
        self.assertTrue((out[10:18, 10:18] == 255).all())
        self.assertTrue((out[40:48, 10:18] == 100).all())

    def test_a_dense_coloured_letter_stays(self):
        """A small "e" in hyperlink blue fills over 70% of its box at
        96 dpi, but it is all edge (#1874: "Hyperlink" read "hyp rlink")."""
        e = [".####.",
             "######",
             "##..##",
             "######",
             "##....",
             "######",
             ".####."]
        for y, row in enumerate(e):
            for x, c in enumerate(row):
                if c == "#":
                    self.g[10 + y, 10 + x] = 29
                    self.rgb[10 + y, 10 + x] = (0, 0, 255)
        self.assertTrue((self.erased() == self.g).all())

    def test_coloured_glyph_strokes_stay(self):
        self.g[10:18, 10:12] = 115
        self.g[16:18, 10:18] = 115
        self.rgb[10:18, 10:18] = (128, 100, 162)
        self.assertTrue((self.erased() == self.g).all())


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class BlankRulesTest(unittest.TestCase):
    """A rescue crop loses the rules that cross it and keeps its glyph
    (#1199: a light cell border beside a lone "3" left tesseract reading
    nothing at all)."""

    def setUp(self):
        import compare

        self.compare = compare
        self.g = np.full((18, 15), 255, dtype=np.uint8)
        self.g[6:14, 6:11] = 40  # a digit's strokes, 8 of 18 rows

    def blanked(self):
        return np.asarray(self.compare.blank_rules(Image.fromarray(self.g)))

    def test_a_light_full_height_border_goes(self):
        self.g[1:18, 13] = 217  # a grid line, 17 of 18 rows
        out = self.blanked()
        self.assertTrue((out[:, 13] == 255).all())
        self.assertTrue((out[6:14, 6:11] == 40).all(), "the glyph stays")

    def test_a_full_width_underline_goes(self):
        self.g[16, :] = 120
        self.assertTrue((self.blanked()[16] == 255).all())

    def test_a_glyph_stroke_is_not_a_rule(self):
        self.g[3:16, 8] = 0  # a tall stroke, 13 of 18 rows
        out = self.blanked()
        self.assertTrue((out[3:16, 8] == 0).all())

    def test_a_coloured_fill_is_not_a_rule(self):
        # Measured against white, every row and column of a fill was a rule
        # and the crop was painted out, its word with it (#2862, #3015).
        for fill in (241, 191, 60):
            with self.subTest(fill=fill):
                self.setUp()
                self.g[self.g == 255] = fill
                before = self.g.copy()
                np.testing.assert_array_equal(self.blanked(), before)

    def test_a_border_on_a_fill_goes_to_the_fill(self):
        self.g[self.g == 255] = 191
        self.g[1:18, 13] = 120
        out = self.blanked()
        self.assertTrue((out[:, 13] == 191).all())
        self.assertTrue((out[6:14, 6:11] == 40).all(), "the glyph stays")


@unittest.skipIf(np is None or not shutil.which("tesseract"), "needs the render lab's numpy, Pillow and tesseract")
class RescueOnFillTest(unittest.TestCase):
    """Reading words on a fill must not excuse text we did not draw."""

    BOX = (20, 12, 88, 18)

    def page(self, word, fill):
        from PIL import ImageDraw, ImageFont

        img = Image.new("L", (130, 44), fill)
        if word:
            ink = 255 if fill < 128 else 20
            ImageDraw.Draw(img).text((22, 10), word, fill=ink, font=ImageFont.load_default(18))
        return img

    def test_only_the_same_word_is_rescued(self):
        import compare

        for fill in (241, 191, 150, 60):
            ref = self.page("Release", fill)
            with self.subTest(fill=fill):
                self.assertEqual(compare.rescue_unread(ref, self.page("Release", fill), self.BOX), "release")
                self.assertIsNone(compare.rescue_unread(ref, self.page("", fill), self.BOX), "missing")
                self.assertIsNone(compare.rescue_unread(ref, self.page("Rebuild", fill), self.BOX), "another word")
                self.assertIsNone(compare.rescue_unread(ref, self.page("Rel", fill), self.BOX), "cut short")


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class InvertDarkFillTest(unittest.TestCase):
    """White/light text on a dark fill inverts to black-on-white before
    blank_rules runs so rescue_unread can read dark-banded headings (#1345)."""

    def setUp(self):
        import compare

        self.compare = compare

    def test_white_on_dark_teal_lifts_fill_to_white_and_text_to_black(self):
        # #074F69 luma is ~60; white text is 255; a 2pt black border is 0.
        g = np.full((24, 60), 60, dtype=np.uint8)
        g[0:2, :] = 0
        g[8:16, 15:45] = 255
        inv = self.compare.invert_dark_fill(Image.fromarray(g))
        self.assertIsNotNone(inv)
        arr = np.asarray(inv)
        self.assertEqual(int(arr[5, 5]), 255)
        self.assertEqual(int(arr[0, 5]), 255)
        self.assertEqual(int(arr[10, 20]), 0)
        # blank_rules must preserve the inverted glyph strokes.
        blanked = np.asarray(self.compare.blank_rules(inv))
        self.assertTrue((blanked[8:16, 15:45] == 0).all())

    def test_light_background_is_not_inverted(self):
        g = np.full((24, 60), 255, dtype=np.uint8)
        g[8:16, 15:45] = 0
        self.assertIsNone(self.compare.invert_dark_fill(Image.fromarray(g)))

    def test_solid_dark_crop_without_light_text_is_not_inverted(self):
        g = np.full((24, 60), 20, dtype=np.uint8)
        self.assertIsNone(self.compare.invert_dark_fill(Image.fromarray(g)))

    def test_rescue_unread_falls_back_to_inverted_dark_fill(self):
        from unittest import mock

        import compare_ocr

        ref = np.full((30, 80), 60, dtype=np.uint8)
        ref[8:18, 12:60] = 255
        ours = ref.copy()

        def fake_ocr(grey):
            arr = np.asarray(grey)
            # Only the inverted, normalized crop (white background, black text) reads cleanly.
            if arr[2, 2] >= 245 and arr[12, 30] <= 10:
                return "actions"
            return ""

        # The line reader runs between the two crop reads; unmocked, it needs tesseract.
        with mock.patch.object(compare_ocr, "ocr_crop_text", fake_ocr), \
                mock.patch.object(compare_ocr, "ocr_line_text", return_value=""):
            res = self.compare.rescue_unread(Image.fromarray(ref), Image.fromarray(ours), (12, 8, 48, 10))
        self.assertEqual(res, "actions")

    def test_rescue_unread_prefers_normal_crop_before_inverting(self):
        from unittest import mock

        import compare_ocr

        ref = np.full((30, 80), 60, dtype=np.uint8)
        ref[8:18, 12:60] = 255
        ours = ref.copy()
        calls = []

        def fake_ocr(grey):
            calls.append(int(np.asarray(grey)[2, 2]))
            return "actions"

        with mock.patch.object(compare_ocr, "ocr_crop_text", fake_ocr):
            res = self.compare.rescue_unread(Image.fromarray(ref), Image.fromarray(ours), (12, 8, 48, 10))
        self.assertEqual(res, "actions")
        self.assertEqual(len(calls), 2)

    def test_rescue_unread_requires_both_sides_dark_filled(self):
        from unittest import mock

        import compare_ocr

        ref = np.full((30, 80), 60, dtype=np.uint8)
        ref[8:18, 12:60] = 255
        ours = np.full((30, 80), 255, dtype=np.uint8)

        with mock.patch.object(compare_ocr, "ocr_crop_text", return_value=""), \
                mock.patch.object(compare_ocr, "ocr_line_text", return_value=""):
            res = self.compare.rescue_unread(Image.fromarray(ref), Image.fromarray(ours), (12, 8, 48, 10))
        self.assertIsNone(res)


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class UnionWordsTest(unittest.TestCase):
    """union_words (tools/render-lab/compare.py): a second OCR scale may
    only add reads, never take them."""

    def setUp(self):
        import compare

        self.union = compare.union_words

    def test_second_scale_adds_a_missed_token(self):
        base = [("25", 10.0, 10.0, (1, 1, 1), (8, 8, 5, 5))]
        extra = [("7", 20.0, 10.0, (1, 1, 2), (18, 8, 5, 5))]
        out = self.union(base, extra)
        self.assertEqual([t for t, _, _, _, _ in out], ["25", "7"])

    def test_same_text_nearby_is_one_read(self):
        first = [("7", 20.0, 10.0, (1, 1, 2), (18, 8, 5, 5))]
        second = [("7", 22.0, 11.0, (1, 1, 2), (20, 9, 5, 5))]  # same digit, other scale
        self.assertEqual(len(self.union(first, second)), 1)

    def test_same_text_far_apart_stays_two_reads(self):
        first = [("7", 20.0, 10.0, (1, 1, 2), (18, 8, 5, 5))]
        second = [("7", 200.0, 10.0, (1, 1, 3), (198, 8, 5, 5))]  # another "7" elsewhere
        self.assertEqual(len(self.union(first, second)), 2)

    def test_first_scale_loses_nothing(self):
        first = [("q2", 10.0, 10.0, (1, 1, 1), (8, 8, 5, 5)), ("qs", 30.0, 10.0, (1, 1, 1), (28, 8, 5, 5))]
        out = self.union(first, [])
        self.assertEqual(out, first)


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class MagnifierFallbackTest(unittest.TestCase):
    """A word the page-wide pass misses gets one closer look: match_words
    calls reread with the word's box, and a rescued word counts as found
    where it stands (tools/render-lab/compare.py)."""

    def setUp(self):
        import compare

        self.compare = compare

    def word(self, text, x=0.0, y=0.0, line=(1, 1, 1), box=(0, 0, 10, 10)):
        return (text, x, y, line, box)

    def test_no_reread_means_no_rescue(self):
        ref = [self.word("a"), self.word("b")]
        ours = [self.word("a")]
        self.assertEqual(self.compare.match_words(ref, ours), (0.5, 0.0, 0))

    def test_a_rescued_word_counts_where_it_stands(self):
        ref = [self.word("a"), self.word("b", box=(5, 5, 6, 8))]
        ours = [self.word("a")]
        seen = []
        words, disp, lost = self.compare.match_words(ref, ours, reread=lambda b: seen.append(b) or "b")
        self.assertEqual(seen, [(5, 5, 6, 8)])
        self.assertEqual(words, 1.0)
        self.assertEqual(disp, 0.0)
        self.assertEqual(lost, 0)

    def test_a_refused_word_stays_missed(self):
        ref = [self.word("a"), self.word("b")]
        ours = [self.word("a")]
        self.assertEqual(self.compare.match_words(ref, ours, reread=lambda b: None), (0.5, 0.0, 0))

    def test_a_rescue_updates_its_line(self):
        # Four words on one line, three missed: a lost line. Rescuing one
        # still leaves most missed (lost); rescuing all but one clears it.
        ref = [
            self.word("a"),
            self.word("b", box=(1, 0, 10, 10)),
            self.word("c", box=(2, 0, 10, 10)),
            self.word("d", box=(3, 0, 10, 10)),
        ]
        ours = [self.word("a")]
        _, _, lost = self.compare.match_words(ref, ours, reread=lambda b: None)
        self.assertEqual(lost, 1)
        _, _, lost = self.compare.match_words(ref, ours, reread=lambda b: "x" if b[0] == 1 else None)
        self.assertEqual(lost, 1)
        _, _, lost = self.compare.match_words(ref, ours, reread=lambda b: "x" if b[0] in (1, 2) else None)
        self.assertEqual(lost, 0)


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class UnprintedGlyphRescueTest(unittest.TestCase):
    """An OCR read LibreOffice did not print is left out when nothing on
    our side matches it. The pixel-only `same_glyphs` fallback must not
    rescue it: counting one more word can turn a two-word line into a lost
    line. A rescue by both-sides OCR agreement still counts as before
    (tools/render-lab/compare.py, #3402)."""

    def setUp(self):
        import compare

        self.compare = compare

    def word(self, text, left, printed=True):
        return (text, left + 5, 10, (1, 1, 1), (left, 5, 10, 10), printed)

    def score(self, reread):
        ref = [
            self.word("missingone", 0),
            self.word("missingtwo", 30),
            self.word("spurious", 60, printed=False),
        ]
        ours = [self.word("elsewhere", 200)]
        return self.compare.match_words(ref, ours, reread=reread)

    def test_glyph_only_fallback_does_not_rescue_an_unprinted_word(self):
        allowed = []

        def reread(box, glyph_fallback=True):
            if box[0] != 60:
                return None
            allowed.append(glyph_fallback)
            # What the same_glyphs fallback alone would return.
            return "spurious" if glyph_fallback else None

        found, _, lost = self.score(reread)
        self.assertEqual(allowed, [False], "the unprinted word must refuse the glyph-only fallback")
        self.assertEqual(found, 0.0)
        self.assertEqual(lost, 0, "two missed printed words are not a lost line")

    def test_agreement_still_rescues_an_unprinted_word(self):
        allowed = []

        def reread(box, glyph_fallback=True):
            if box[0] != 60:
                return None
            allowed.append(glyph_fallback)
            return "spurious"  # both sides' crop reads agree on it

        found, _, lost = self.score(reread)
        self.assertEqual(allowed, [False])
        self.assertEqual(found, 1 / 3)
        self.assertEqual(lost, 1, "the rescued unprinted word counts as before")


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class LineRescueTest(unittest.TestCase):
    """A word both the page-wide pass and the magnifier's single-word read
    miss gets one more read as a line at a larger scale (#2759:
    tables/paginated's light "5" read as "s"). It only adds a match when
    both renderings agree, so no budget moves."""

    def setUp(self):
        import compare
        import compare_ocr

        self.compare = compare
        self.ocr = compare_ocr

    def crops(self):
        # The same crop on both sides, distinguishable to the fake readers.
        ref = np.full((18, 45), 255, dtype=np.uint8)
        ours = np.full((18, 45), 250, dtype=np.uint8)
        return ref, ours

    @staticmethod
    def side(ref_text, ours_text):
        def read(grey):
            return ref_text if int(np.asarray(grey)[0, 0]) == 255 else ours_text

        return read

    def test_a_line_read_rescues_a_word_the_single_word_read_misreads(self):
        from unittest import mock

        ref, ours = self.crops()
        with mock.patch.object(self.ocr, "ocr_crop_text", side_effect=self.side("r57c2", "rs7c2")), mock.patch.object(
            self.ocr, "ocr_line_text", side_effect=self.side("r57c2", "r57c2")
        ):
            self.assertEqual(self.compare.rescue_unread(Image.fromarray(ref), Image.fromarray(ours), (0, 0, 10, 8)), "r57c2")

    def test_a_line_read_still_needs_both_sides_to_agree(self):
        from unittest import mock

        ref, ours = self.crops()
        with mock.patch.object(self.ocr, "ocr_crop_text", return_value=""), mock.patch.object(
            self.ocr, "ocr_line_text", side_effect=self.side("r57c2", "rs7c2")
        ):
            self.assertIsNone(self.compare.rescue_unread(Image.fromarray(ref), Image.fromarray(ours), (0, 0, 10, 8)))

    def test_a_single_word_agreement_skips_the_line_read(self):
        from unittest import mock

        ref, ours = self.crops()
        with mock.patch.object(self.ocr, "ocr_crop_text", return_value="r57c2"), mock.patch.object(
            self.ocr, "ocr_line_text"
        ) as line:
            self.assertEqual(self.compare.rescue_unread(Image.fromarray(ref), Image.fromarray(ours), (0, 0, 10, 8)), "r57c2")
        line.assert_not_called()

    def test_the_line_read_is_one_line_at_four_times(self):
        from unittest import mock

        img = Image.fromarray(np.full((4, 4), 255, dtype=np.uint8))
        with mock.patch.object(self.ocr, "_ocr_crop_text", return_value="r57c2") as read:
            self.assertEqual(self.ocr.ocr_line_text(img), "r57c2")
        self.assertEqual(read.call_args.args[1:], ("6", self.ocr.RESCUE_LINE_K))


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class OpeningSheetPageTest(unittest.TestCase):
    """Tables opens a workbook's active sheet; LibreOffice prints from the
    first. The opening sheet is scored against the printed page that shows
    it, not against page 1 (#1512)."""

    # Our opening sheet's words, and each printed page's.
    # Page 1 is guidance prose: it shares more words with the sheet than
    # page 3 does, but they are a small part of it.
    OURS = ["total", "2024", "2025", "north", "south", "the", "of", "and", "costs"]
    PAGES = {
        1: ["the", "of", "and", "costs", "total", "you", "must", "read", "these", "rules", "before", "claiming", "any", "support"],
        2: ["notes", "2024", "learner", "details"],
        3: ["total", "2024", "2025", "north", "east"],
    }

    def score(self, app, words_by_page, pages=None):
        import tempfile
        from collections import Counter
        from unittest import mock

        import compare

        pages = pages if pages is not None else self.PAGES
        d = tempfile.mkdtemp()
        for n in words_by_page:
            open(os.path.join(d, f"lo-{n}.png"), "w").close()
        open(os.path.join(d, "A-1.png"), "w").close()
        scored = []

        def page(app, lo, ours, ref_words):
            n = compare.page_no(lo)
            scored.append(n)
            return {"ink": 1.0, "words": words_by_page[n], "lost_lines": 0, "disp_pt": 0.0, "colors": 1.0, "ssim": 0.9, "ref_words": 10}

        def bag(path):
            name = os.path.basename(path)
            return Counter(self.OURS if name.startswith("A-") else pages[compare.page_no(path)])

        # `align` hands back the paths: `ref.size` is all score_fixture
        # asks of a picture.
        with mock.patch.object(compare, "align", lambda app, lo, ours, page_window=False: (_Sized(lo), ours, 1.0)), mock.patch.object(
            compare, "ocr_words", lambda ref, tables: []
        ), mock.patch.object(compare, "compare_page", page), mock.patch.object(compare, "page_bag", bag):
            m = compare.score_fixture(app, d, "A", {})
        m["scored"] = scored
        return m

    def test_the_sheet_is_scored_against_the_page_that_shows_it(self):
        m = self.score("tables", {1: 0.1, 2: 0.2, 3: 0.95})
        self.assertEqual(m["lo_page"], 3)
        self.assertAlmostEqual(m["words"], 0.95)
        self.assertEqual(m["verdict"], "green")

    def test_only_the_chosen_page_is_scored_in_full(self):
        # Scoring every candidate in full ran the Tables job past its
        # 90-minute timeout; the pick is a quick read per page.
        m = self.score("tables", {1: 0.1, 2: 0.2, 3: 0.95})
        self.assertEqual(m["scored"], [3])

    def test_a_sheet_printed_over_several_pages_starts_at_its_first(self):
        # A long sheet prints over pages 2 and 3, both held by our capture,
        # which starts at the sheet's top.
        pages = {1: ["cover", "contents"], 2: ["total", "2024"], 3: ["2025", "north"]}
        m = self.score("tables", {1: 0.1, 2: 0.6, 3: 0.3}, pages=pages)
        self.assertEqual(m["lo_page"], 2)

    def test_a_tie_or_no_shared_words_keeps_the_first_page(self):
        m = self.score("tables", {1: 0.1, 2: 0.2, 3: 0.95}, pages={1: ["a"], 2: ["b"], 3: ["c"]})
        self.assertEqual(m["lo_page"], 1)

    def test_a_document_is_still_scored_page_by_page(self):
        m = self.score("letters", {1: 0.1, 2: 0.2, 3: 0.95})
        self.assertNotIn("lo_page", m)
        self.assertFalse(m["page_count_match"])


class _Sized(str):
    """A page path standing in for its picture: score_fixture keys its OCR
    cache on the picture's size."""

    size = (1, 1)


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class VerdictWordsTest(unittest.TestCase):
    def setUp(self):
        import compare

        self.verdict = compare.verdict
        self.m = {"ink": 0.95, "ssim": 0.94, "words": 0.0, "lost_lines": 0, "disp_pt": None, "colors": 1.0}

    def test_a_slide_without_text_is_not_held_back_by_ocr_noise(self):
        self.assertEqual(self.verdict(dict(self.m, ref_words=1)), "green")

    def test_text_that_is_not_recalled_still_holds_a_page_back(self):
        self.assertEqual(self.verdict(dict(self.m, ref_words=3, words=0.6)), "amber")
        self.assertEqual(self.verdict(dict(self.m, ref_words=12, words=0.2)), "red")


try:
    import docx
except ImportError:
    docx = None


@unittest.skipIf(docx is None, "python-docx is needed to inspect generated docx fixtures")
class BulletSymbolFontLineHeightFixtureTest(unittest.TestCase):
    """The DCMS business appointment rules reduction isolates symbol font bullet
    marker line height expansion in Letters (#1364)."""

    def test_bullet_symbol_font_line_height_fixture_properties(self):
        import importlib.util
        import tempfile
        import xml.etree.ElementTree as ET
        import zipfile
        from pathlib import Path

        root = Path(__file__).resolve().parent.parent
        spec = importlib.util.spec_from_file_location("render_fixtures", root / "tools/render-lab/fixtures.py")
        fixtures = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixtures)
        with tempfile.TemporaryDirectory() as tmp_path:
            fixtures.OUT = str(tmp_path)
            img = fixtures.test_image(str(Path(tmp_path) / "test-image.png"))
            fixtures.letters(img)

            entry = next(e for e in fixtures.MANIFEST if e["feature"] == "bullet-symbol-font-line-height")
            self.assertEqual(entry["app"], "letters")
            self.assertEqual(entry["file"], "letters/bullet-symbol-font-line-height.docx")
            doc_path = Path(tmp_path) / entry["file"]
            doc = docx.Document(doc_path)
            self.assertEqual(len(doc.paragraphs), 4)
            self.assertEqual(doc.paragraphs[0].text, "Introductory paragraph before the bullet list.")
            self.assertEqual(doc.paragraphs[1].style.name, "List Bullet")
            self.assertTrue(len(doc.paragraphs[1].text) > 50)
            self.assertEqual(doc.paragraphs[2].style.name, "List Bullet")
            self.assertTrue(len(doc.paragraphs[2].text) > 50)
            self.assertEqual(doc.paragraphs[3].text, "Following paragraph after the bullet list verifying subsequent position.")

            with zipfile.ZipFile(doc_path) as z:
                num_xml = z.read("word/numbering.xml").decode("utf-8")
                root_el = ET.fromstring(num_xml)
                ns = {"w": "http://schemas.openxmlformats.org/wordprocessingml/2006/main"}
                w_ascii = "{" + ns["w"] + "}ascii"
                found_noto = any(
                    "Noto Sans Symbols" in lvl.find("w:rPr/w:rFonts", ns).attrib.get(w_ascii, "")
                    for lvl in root_el.findall(".//w:lvl", ns)
                    if lvl.find("w:rPr/w:rFonts", ns) is not None
                )
                self.assertTrue(found_noto, "numbering level 0 specifies Noto Sans Symbols")


@unittest.skipIf(docx is None, "python-docx is needed to inspect generated docx fixtures")
class TableCellListIndentFixtureTest(unittest.TestCase):
    """The SMA positive result call checklist reduction isolates table cell
    list item indents and line wrapping in Letters (#1365)."""

    def test_table_cell_list_indent_fixture_properties(self):
        import importlib.util
        import tempfile
        from pathlib import Path

        root = Path(__file__).resolve().parent.parent
        spec = importlib.util.spec_from_file_location("render_fixtures", root / "tools/render-lab/fixtures.py")
        fixtures = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixtures)
        with tempfile.TemporaryDirectory() as tmp_path:
            fixtures.OUT = str(tmp_path)
            img = fixtures.test_image(str(Path(tmp_path) / "test-image.png"))
            fixtures.letters(img)

            entry = next(e for e in fixtures.MANIFEST if e["feature"] == "table-cell-list-indent")
            self.assertEqual(entry["app"], "letters")
            self.assertEqual(entry["file"], "letters/table-cell-list-indent.docx")
            doc = docx.Document(Path(tmp_path) / entry["file"])
            self.assertEqual(len(doc.tables), 1)
            table = doc.tables[0]
            self.assertEqual(len(table.rows), 2)
            c0 = table.cell(0, 0)
            self.assertEqual(len(c0.paragraphs), 3)
            self.assertEqual(c0.paragraphs[0].text, "Points to cover")
            self.assertEqual(c0.paragraphs[1].style.name, "List Bullet")
            self.assertTrue(len(c0.paragraphs[1].text) > 50)
            self.assertEqual(c0.paragraphs[2].style.name, "List Bullet")
            self.assertTrue(len(c0.paragraphs[2].text) > 50)
            self.assertEqual(table.cell(1, 0).paragraphs[0].text, "Signed: ___________________________")


try:
    import openpyxl
except ImportError:
    openpyxl = None


@unittest.skipIf(openpyxl is None, "openpyxl is needed to inspect generated workbooks")
class UnheadedBorderedMustsFixtureTest(unittest.TestCase):
    """The Schedule of musts 2026 reduction isolates the lo_cell_box line-detection
    false positive and vertical pagination mismatch on unheaded bordered tables (#1323)."""

    def test_unheaded_bordered_musts_fixture_properties(self):
        import importlib.util
        import tempfile
        from pathlib import Path

        root = Path(__file__).resolve().parent.parent
        spec = importlib.util.spec_from_file_location("render_fixtures", root / "tools/render-lab/fixtures.py")
        fixtures = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixtures)
        with tempfile.TemporaryDirectory() as tmp_path:
            fixtures.OUT = str(tmp_path)
            fixtures.tables()

            entry = next(e for e in fixtures.MANIFEST if e["feature"] == "unheaded-bordered-musts")
            self.assertEqual(entry["app"], "tables")
            self.assertEqual(entry["file"], "tables/unheaded-bordered-musts.xlsx")
            workbook = openpyxl.load_workbook(Path(tmp_path) / entry["file"])
            self.assertEqual(len(workbook.worksheets), 1)
            sheet = workbook.active
            self.assertFalse(sheet.print_options.headings)
            self.assertFalse(sheet.print_options.gridLines)
            self.assertEqual(sheet.page_setup.orientation, sheet.ORIENTATION_LANDSCAPE)
            self.assertEqual(sheet.cell(1, 1).value, "Schedule of Musts 2026")
            self.assertEqual(sheet.cell(1, 4).value, "Fully compliant")
            self.assertEqual(sheet.cell(4, 1).value, "Paragraph")
            self.assertEqual(sheet.cell(4, 2).value, "Requirement")
            self.assertEqual(sheet.cell(5, 1).value, "Top 10 ‘musts’ for chairs and other trustees")
            self.assertEqual(sheet.cell(6, 1).value, "1.11 and 1.12")
            self.assertEqual(sheet.cell(6, 3).value, "Fully compliant")
            self.assertEqual(sheet.column_dimensions["A"].width, 13)
            self.assertEqual(sheet.column_dimensions["B"].width, 115)
            self.assertEqual(sheet.column_dimensions["C"].width, 26)
            self.assertEqual(sheet.column_dimensions["D"].width, 49)
            for r in range(1, 17):
                for c in range(1, 5):
                    b = sheet.cell(r, c).border
                    self.assertIsNotNone(b.left.style)
                    self.assertIsNotNone(b.right.style)
                    self.assertIsNotNone(b.top.style)
                    self.assertIsNotNone(b.bottom.style)

@unittest.skipIf(docx is None, "python-docx is needed to inspect generated docx fixtures")
class TableCellNumberedListIndentFixtureTest(unittest.TestCase):
    """The transparency outside appointments reduction isolates table cell
    numbered list item indents and line wrapping in Letters (#1358)."""

    def test_table_cell_numbered_list_indent_fixture_properties(self):
        import importlib.util
        import tempfile
        from pathlib import Path

        root = Path(__file__).resolve().parent.parent
        spec = importlib.util.spec_from_file_location("render_fixtures", root / "tools/render-lab/fixtures.py")
        fixtures = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixtures)
        with tempfile.TemporaryDirectory() as tmp_path:
            fixtures.OUT = str(tmp_path)
            img = fixtures.test_image(str(Path(tmp_path) / "test-image.png"))
            fixtures.letters(img)

            entry = next(e for e in fixtures.MANIFEST if e["feature"] == "table-cell-numbered-list-indent")
            self.assertEqual(entry["app"], "letters")
            self.assertEqual(entry["file"], "letters/table-cell-numbered-list-indent.docx")
            doc = docx.Document(Path(tmp_path) / entry["file"])
            self.assertEqual(len(doc.tables), 1)
            table = doc.tables[0]
            self.assertEqual(len(table.rows), 2)
            c0 = table.cell(0, 0)
            self.assertEqual(len(c0.paragraphs), 3)
            self.assertEqual(c0.paragraphs[0].text, "Department’s Decision on Application")
            self.assertEqual(c0.paragraphs[1].style.name, "List Number")
            self.assertTrue(len(c0.paragraphs[1].text) > 50)
            self.assertEqual(c0.paragraphs[2].style.name, "List Number")
            self.assertTrue(len(c0.paragraphs[2].text) > 50)
            self.assertEqual(table.cell(1, 0).paragraphs[0].text, "Next row verification text")

@unittest.skipIf(docx is None, "python-docx is needed to inspect generated docx fixtures")
class TableCellContentControlFixtureTest(unittest.TestCase):
    """The Tier 2/3 notification reduction isolates cell-level structured
    document tags (w:sdt wrapping w:tc in w:tr) in Letters (#1359)."""

    def test_table_cell_content_control_fixture_properties(self):
        import importlib.util
        import tempfile
        import zipfile
        from pathlib import Path

        root = Path(__file__).resolve().parent.parent
        spec = importlib.util.spec_from_file_location("render_fixtures", root / "tools/render-lab/fixtures.py")
        fixtures = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixtures)
        with tempfile.TemporaryDirectory() as tmp_path:
            fixtures.OUT = str(tmp_path)
            img = fixtures.test_image(str(Path(tmp_path) / "test-image.png"))
            fixtures.letters(img)

            entry = next(e for e in fixtures.MANIFEST if e["feature"] == "table-cell-content-control")
            self.assertEqual(entry["app"], "letters")
            self.assertEqual(entry["file"], "letters/table-cell-content-control.docx")
            doc = docx.Document(Path(tmp_path) / entry["file"])
            self.assertEqual(len(doc.tables), 1)
            table = doc.tables[0]
            self.assertEqual(len(table.rows), 3)
            # python-docx's grid lookup skips sdt-wrapped cells, so read the
            # first direct cell of each row.
            firsts = [row._tr.tc_lst[0].xpath("string(.)") for row in table.rows]
            self.assertEqual(firsts, ["Date of activity", "General Licence", "Description of activity"])

            # Check raw XML in the file for w:sdt containing w:tc
            with zipfile.ZipFile(Path(tmp_path) / entry["file"]) as z:
                xml = z.read("word/document.xml").decode("utf-8")
                import re
                # A real two-column grid, as in the real document: with one
                # gridCol LibreOffice drops the sdt-wrapped cells' text.
                grid = re.findall(r'<w:gridCol w:w="(\d+)"', xml)
                self.assertEqual(grid, ["2990", "5885"])
                rows = re.findall(r"<w:tr[ >].*?</w:tr>", xml, re.S)
                self.assertEqual(len(rows), 3)
                for row in rows:
                    self.assertEqual(len(re.findall(r"<w:tc>", row)), 2, row)
                    self.assertEqual(re.findall(r'<w:tcW w:w="(\d+)"', row), ["2990", "5885"])
                self.assertIn("<w:sdt>", xml)
                self.assertIn("<w:sdtContent>", xml)
                self.assertIn("Click or tap to enter a date.", xml)
                self.assertIn("Choose an item.", xml)


@unittest.skipIf(docx is None, "python-docx is needed to inspect generated docx fixtures")
class TableRowMinHeightPageBreakFixtureTest(unittest.TestCase):
    """The Crime Supervisor Declaration Form reduction isolates table row
    minimum height (w:trHeight) pagination across page breaks (#1353)."""

    def test_table_row_min_height_page_break_fixture_properties(self):
        import importlib.util
        import tempfile
        import zipfile
        from pathlib import Path

        root = Path(__file__).resolve().parent.parent
        spec = importlib.util.spec_from_file_location("render_fixtures", root / "tools/render-lab/fixtures.py")
        fixtures = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixtures)
        with tempfile.TemporaryDirectory() as tmp_path:
            fixtures.OUT = str(tmp_path)
            img = fixtures.test_image(str(Path(tmp_path) / "test-image.png"))
            fixtures.letters(img)

            entry = next(e for e in fixtures.MANIFEST if e["feature"] == "table-row-min-height-page-break")
            self.assertEqual(entry["app"], "letters")
            self.assertEqual(entry["file"], "letters/table-row-min-height-page-break.docx")
            doc = docx.Document(Path(tmp_path) / entry["file"])
            self.assertEqual(len(doc.tables), 1)
            table = doc.tables[0]
            self.assertEqual(len(table.rows), 2)
            self.assertIn("Page 1 tall row", table.cell(0, 0).paragraphs[0].text)
            self.assertIn("Page 2 row with minimum height", table.cell(1, 0).paragraphs[0].text)

            # Check raw XML in the file for w:trHeight elements on both rows
            with zipfile.ZipFile(Path(tmp_path) / entry["file"]) as z:
                xml = z.read("word/document.xml").decode("utf-8")
                self.assertIn('<w:trHeight w:val="10800"/>', xml)
                self.assertIn('<w:trHeight w:val="3600"/>', xml)


try:
    import openpyxl
except ImportError:
    openpyxl = None


@unittest.skipIf(openpyxl is None, "openpyxl is needed to inspect generated workbooks")
class TallUnheadedPostcodesFixtureTest(unittest.TestCase):
    """The Hampshire postcodes reduction isolates vertical multipage split
    and unprinted headings (#1347)."""

    def test_tall_unheaded_postcodes_fixture_is_a_multipage_unheaded_sheet(self):
        import importlib.util
        import tempfile
        from pathlib import Path

        root = Path(__file__).resolve().parent.parent
        spec = importlib.util.spec_from_file_location("render_fixtures", root / "tools/render-lab/fixtures.py")
        fixtures = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixtures)
        with tempfile.TemporaryDirectory() as tmp_path:
            fixtures.OUT = str(tmp_path)
            fixtures.tables()

            entry = next(e for e in fixtures.MANIFEST if e["feature"] == "tall-unheaded-postcodes")
            self.assertEqual(entry["app"], "tables")
            self.assertEqual(entry["file"], "tables/tall-unheaded-postcodes.xlsx")
            workbook = openpyxl.load_workbook(Path(tmp_path) / entry["file"])
            self.assertEqual(len(workbook.worksheets), 1)
            sheet = workbook.active
            self.assertFalse(sheet.print_options.headings)
            self.assertFalse(sheet.print_options.gridLines)
            self.assertEqual(sheet.max_row, 75)
            self.assertEqual(sheet.max_column, 2)
            self.assertEqual(sheet.cell(1, 1).value, "Postcode")
            self.assertEqual(sheet.cell(1, 2).value, "No of Premises Impacted")
            self.assertIsInstance(sheet.cell(2, 1).value, str)
            self.assertIsInstance(sheet.cell(2, 2).value, int)
            self.assertIsInstance(sheet.cell(75, 1).value, str)
            self.assertIsInstance(sheet.cell(75, 2).value, int)

            # Standard fixtures must retain default headings=True
            values_entry = next(e for e in fixtures.MANIFEST if e["feature"] == "values")
            values_wb = openpyxl.load_workbook(Path(tmp_path) / values_entry["file"])
            self.assertTrue(values_wb.active.print_options.headings)


@unittest.skipIf(openpyxl is None, "openpyxl is needed to inspect generated workbooks")
class WideUnheadedContactListFixtureTest(unittest.TestCase):
    """The Service reservoir panel engineers reduction isolates horizontal multipage
    split and unprinted headings (#1346)."""

    def test_wide_unheaded_contact_list_fixture_is_a_multipage_unheaded_sheet(self):
        import importlib.util
        import tempfile
        from pathlib import Path

        root = Path(__file__).resolve().parent.parent
        spec = importlib.util.spec_from_file_location("render_fixtures", root / "tools/render-lab/fixtures.py")
        fixtures = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixtures)
        with tempfile.TemporaryDirectory() as tmp_path:
            fixtures.OUT = str(tmp_path)
            fixtures.tables()

            entry = next(e for e in fixtures.MANIFEST if e["feature"] == "wide-unheaded-contact-list")
            self.assertEqual(entry["app"], "tables")
            self.assertEqual(entry["file"], "tables/wide-unheaded-contact-list.xlsx")
            workbook = openpyxl.load_workbook(Path(tmp_path) / entry["file"])
            self.assertEqual(len(workbook.worksheets), 1)
            sheet = workbook.active
            self.assertFalse(sheet.print_options.headings)
            self.assertFalse(sheet.print_options.gridLines)
            self.assertEqual(sheet.max_row, 9)
            self.assertEqual(sheet.max_column, 15)
            self.assertEqual(sheet.cell(1, 1).value, "Service Reservoir Panel Engineers Contact Directory")
            self.assertEqual(sheet.cell(5, 1).value, "Surname")
            self.assertEqual(sheet.cell(5, 15).value, "Joint corresponding panel")
            self.assertEqual(sheet.cell(6, 1).value, "Cavanagh")
            self.assertIsInstance(sheet.cell(6, 13).value, str)

            # Standard fixtures must retain default headings=True
            values_entry = next(e for e in fixtures.MANIFEST if e["feature"] == "values")
            values_wb = openpyxl.load_workbook(Path(tmp_path) / values_entry["file"])
            self.assertTrue(values_wb.active.print_options.headings)


try:
    import openpyxl
except ImportError:
    openpyxl = None


@unittest.skipIf(openpyxl is None, "openpyxl is needed to inspect generated workbooks")
class OversizedUnheadedInstructionsFixtureTest(unittest.TestCase):
    """The Record of non-lethal actions reduction isolates oversized single-column
    instruction sheet with vertical multipage pagination and unprinted headings (#1345)."""

    def test_oversized_unheaded_instructions_fixture_is_a_multipage_unheaded_sheet(self):
        import importlib.util
        import tempfile
        from pathlib import Path

        root = Path(__file__).resolve().parent.parent
        spec = importlib.util.spec_from_file_location("render_fixtures", root / "tools/render-lab/fixtures.py")
        fixtures = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixtures)
        with tempfile.TemporaryDirectory() as tmp_path:
            fixtures.OUT = str(tmp_path)
            fixtures.tables()

            entry = next(e for e in fixtures.MANIFEST if e["feature"] == "oversized-unheaded-instructions")
            self.assertEqual(entry["app"], "tables")
            self.assertEqual(entry["file"], "tables/oversized-unheaded-instructions.xlsx")
            workbook = openpyxl.load_workbook(Path(tmp_path) / entry["file"])
            self.assertEqual(len(workbook.worksheets), 1)
            sheet = workbook.active
            self.assertFalse(sheet.print_options.headings)
            self.assertFalse(sheet.print_options.gridLines)
            self.assertEqual(sheet.max_row, 21)
            self.assertEqual(sheet.max_column, 1)
            self.assertEqual(sheet.cell(1, 1).value, "Record of Non-Lethal Actions Guidance and Instructions")
            self.assertEqual(sheet.cell(2, 1).value, "When to use this template")
            self.assertEqual(sheet.cell(6, 1).value, "New licence applications - daily record requirements")
            self.assertEqual(sheet.cell(12, 1).value, "Renewing your licence and reporting actions - monthly record")
            self.assertEqual(sheet.cell(18, 1).value, "Statutory guidance and references")
            self.assertGreater(sheet.column_dimensions["A"].width, 100)
            total_height = sum(
                sheet.row_dimensions[r].height for r in range(1, 22) if sheet.row_dimensions[r].height is not None
            )
            self.assertGreater(total_height, 750)

            # Standard fixtures must retain default headings=True
            values_entry = next(e for e in fixtures.MANIFEST if e["feature"] == "values")
            values_wb = openpyxl.load_workbook(Path(tmp_path) / values_entry["file"])
            self.assertTrue(values_wb.active.print_options.headings)


try:
    import openpyxl
except ImportError:
    openpyxl = None


@unittest.skipIf(openpyxl is None, "openpyxl is needed to inspect generated workbooks")
class WideBorderlessHyperlinksFixtureTest(unittest.TestCase):
    """The OTSI Annual Review reduction isolates wide borderless column extent,
    hyperlinked contents, and unprinted headings (#1344)."""

    def test_wide_borderless_hyperlinks_fixture_is_a_wide_unheaded_sheet(self):
        import importlib.util
        import tempfile
        from pathlib import Path

        root = Path(__file__).resolve().parent.parent
        spec = importlib.util.spec_from_file_location("render_fixtures", root / "tools/render-lab/fixtures.py")
        fixtures = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixtures)
        with tempfile.TemporaryDirectory() as tmp_path:
            fixtures.OUT = str(tmp_path)
            fixtures.tables()

            entry = next(e for e in fixtures.MANIFEST if e["feature"] == "wide-borderless-hyperlinks")
            self.assertEqual(entry["app"], "tables")
            self.assertEqual(entry["file"], "tables/wide-borderless-hyperlinks.xlsx")
            workbook = openpyxl.load_workbook(Path(tmp_path) / entry["file"])
            self.assertEqual(len(workbook.worksheets), 1)
            sheet = workbook.active
            self.assertFalse(sheet.print_options.headings)
            self.assertFalse(sheet.print_options.gridLines)
            self.assertEqual(sheet.max_row, 15)
            self.assertEqual(sheet.max_column, 1)
            self.assertEqual(sheet.cell(1, 1).value, "OTSI Annual Review 2025/26 Tables")
            self.assertTrue(sheet.cell(1, 1).font.bold)
            self.assertEqual(sheet.cell(1, 1).font.size, 16)
            self.assertEqual(sheet.cell(2, 1).value, "This dataset contains nine tables for OTSI's annual review")
            self.assertEqual(sheet.cell(3, 1).value, "Contents")
            self.assertTrue(sheet.cell(3, 1).font.bold)
            self.assertGreaterEqual(sheet.column_dimensions["A"].width, 100)

            # Hyperlinks and styling in rows 4..15
            expected_links = [
                ("Cover sheet", "#'Cover sheet'!A1"),
                ("Notes", "#Notes!A1"),
                ("Table A1", "#'Table A1'!A1"),
                ("Table A2", "#'Table A2'!A1"),
                ("Table A3", "#'Table A3'!A1"),
                ("Table A4", "#'Table A4'!A1"),
                ("Table B1", "#'Table B1'!A1"),
                ("Table B2", "#'Table B2'!A1"),
                ("Table B3", "#'Table B3'!A1"),
                ("Table B4", "#'Table B4'!A1"),
                ("Table C1", "#'Table C1'!A1"),
                ("Contact Sheet", "#'Contact Sheet'!A1"),
            ]
            for row_idx, (expected_label, expected_target) in enumerate(expected_links, start=4):
                cell = sheet.cell(row_idx, 1)
                self.assertEqual(cell.value, expected_label)
                self.assertIsNotNone(cell.hyperlink)
                self.assertEqual(cell.hyperlink.target, expected_target)
                self.assertTrue(str(cell.font.color.rgb).endswith("0563C1"))
                self.assertEqual(cell.font.underline, "single")

            # Standard fixtures must retain default headings=True
            values_entry = next(e for e in fixtures.MANIFEST if e["feature"] == "values")
            values_wb = openpyxl.load_workbook(Path(tmp_path) / values_entry["file"])
            self.assertTrue(values_wb.active.print_options.headings)


try:
    import openpyxl
except ImportError:
    openpyxl = None


@unittest.skipIf(openpyxl is None, "openpyxl is needed to inspect generated workbooks")
class WideUnheadedConsumptionEstimatesFixtureTest(unittest.TestCase):
    """The BICS sectoral consumption estimates reduction isolates horizontal multipage
    split, 2-tier merged headers, and unprinted headings (#1343)."""

    def test_wide_unheaded_consumption_estimates_fixture_is_a_multipage_unheaded_sheet(self):
        import importlib.util
        import tempfile
        from pathlib import Path

        root = Path(__file__).resolve().parent.parent
        spec = importlib.util.spec_from_file_location("render_fixtures", root / "tools/render-lab/fixtures.py")
        fixtures = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixtures)
        with tempfile.TemporaryDirectory() as tmp_path:
            fixtures.OUT = str(tmp_path)
            fixtures.tables()

            entry = next(e for e in fixtures.MANIFEST if e["feature"] == "wide-unheaded-consumption-estimates")
            self.assertEqual(entry["app"], "tables")
            self.assertEqual(entry["file"], "tables/wide-unheaded-consumption-estimates.xlsx")
            workbook = openpyxl.load_workbook(Path(tmp_path) / entry["file"])
            self.assertEqual(len(workbook.worksheets), 1)
            sheet = workbook.active
            self.assertFalse(sheet.print_options.headings)
            self.assertFalse(sheet.print_options.gridLines)
            self.assertEqual(sheet.max_row, 14)
            self.assertEqual(sheet.max_column, 6)

            # 2-tier merged headers
            self.assertEqual(sheet.cell(1, 1).value, "SIC07 4-digit")
            self.assertTrue(sheet.cell(1, 1).font.bold)
            self.assertEqual(sheet.cell(1, 2).value, "Sector Description")
            self.assertTrue(sheet.cell(1, 2).font.bold)
            self.assertEqual(sheet.cell(1, 3).value, "Consumption Range (GWh)")
            self.assertTrue(sheet.cell(1, 3).font.bold)
            self.assertEqual(sheet.cell(2, 3).value, "2027-2028")
            self.assertEqual(sheet.cell(2, 4).value, "2028-2029")
            self.assertEqual(sheet.cell(2, 5).value, "2029-2030")
            self.assertEqual(sheet.cell(2, 6).value, "2030-2031")

            # Data rows
            self.assertEqual(sheet.cell(3, 1).value, "1041")
            self.assertEqual(sheet.cell(3, 2).value, "Manufacture of oils and fats")
            self.assertEqual(sheet.cell(3, 3).value, "2.9 - 4.2")

            # Column dimensions
            self.assertEqual(sheet.column_dimensions["A"].width, 14)
            self.assertEqual(sheet.column_dimensions["B"].width, 70)
            self.assertEqual(sheet.column_dimensions["C"].width, 12)

            # Standard fixtures must retain default headings=True
            values_entry = next(e for e in fixtures.MANIFEST if e["feature"] == "values")
            values_wb = openpyxl.load_workbook(Path(tmp_path) / values_entry["file"])
            self.assertTrue(values_wb.active.print_options.headings)


try:
    import openpyxl
except ImportError:
    openpyxl = None


@unittest.skipIf(openpyxl is None, "openpyxl is needed to inspect generated workbooks")
class WideUnheadedComplaintLogFixtureTest(unittest.TestCase):
    """The Draft schedule 4 - complaint log reduction isolates horizontal multipage split
    and unprinted headings (#1327)."""

    def test_wide_unheaded_complaint_log_fixture_properties(self):
        import importlib.util
        import tempfile
        from pathlib import Path

        root = Path(__file__).resolve().parent.parent
        spec = importlib.util.spec_from_file_location("render_fixtures", root / "tools/render-lab/fixtures.py")
        fixtures = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixtures)
        with tempfile.TemporaryDirectory() as tmp_path:
            fixtures.OUT = str(tmp_path)
            fixtures.tables()

            entry = next(e for e in fixtures.MANIFEST if e["feature"] == "wide-unheaded-complaint-log")
            self.assertEqual(entry["app"], "tables")
            self.assertEqual(entry["file"], "tables/wide-unheaded-complaint-log.xlsx")
            workbook = openpyxl.load_workbook(Path(tmp_path) / entry["file"])
            self.assertEqual(len(workbook.worksheets), 1)
            sheet = workbook.active
            self.assertFalse(sheet.print_options.headings)
            self.assertFalse(sheet.print_options.gridLines)
            self.assertEqual(sheet.max_row, 20)
            self.assertEqual(sheet.max_column, 3)

            # Titles and Headers
            self.assertEqual(sheet.cell(1, 1).value, "Log of Actionable Complaints")
            self.assertTrue(sheet.cell(1, 1).font.bold)
            self.assertEqual(sheet.cell(1, 1).font.size, 14)

            self.assertEqual(sheet.cell(3, 1).value, "Field")
            self.assertEqual(sheet.cell(3, 2).value, "Options")
            self.assertEqual(sheet.cell(3, 3).value, "Notes")
            self.assertTrue(sheet.cell(3, 1).font.bold)
            self.assertIsNotNone(sheet.cell(3, 1).fill.fill_type)

            # Column dimensions (totaling 341 units)
            self.assertEqual(sheet.column_dimensions["A"].width, 60)
            self.assertEqual(sheet.column_dimensions["B"].width, 101)
            self.assertEqual(sheet.column_dimensions["C"].width, 180)

            # Sample specification rows
            self.assertEqual(sheet.cell(4, 1).value, "Reference")
            self.assertTrue(sheet.cell(4, 1).font.bold)
            self.assertEqual(sheet.cell(4, 2).value, "Text and/or numerical field")
            self.assertFalse(sheet.cell(4, 2).font.bold)
            self.assertTrue(sheet.cell(4, 3).value.startswith("For Veterinary Business"))

            self.assertEqual(sheet.cell(20, 1).value, "Actions taken by the practice/Veterinary Business")
            self.assertEqual(sheet.cell(20, 2).value, "Select one or more from a pre-defined list (see Lookups tab)")

            # Standard fixtures must retain default headings=True
            values_entry = next(e for e in fixtures.MANIFEST if e["feature"] == "values")
            values_wb = openpyxl.load_workbook(Path(tmp_path) / values_entry["file"])
            self.assertTrue(values_wb.active.print_options.headings)


try:
    import openpyxl
except ImportError:
    openpyxl = None


@unittest.skipIf(openpyxl is None, "openpyxl is needed to inspect generated workbooks")
class WideUnheadedDeepSeaStockFixtureTest(unittest.TestCase):
    """The 2020 - Deep sea stock reduction isolates horizontal multipage split,
    repeated empty cell borders, and unprinted headings (#1340)."""

    def test_wide_unheaded_deep_sea_stock_fixture_properties(self):
        import importlib.util
        import tempfile
        from pathlib import Path

        root = Path(__file__).resolve().parent.parent
        spec = importlib.util.spec_from_file_location("render_fixtures", root / "tools/render-lab/fixtures.py")
        fixtures = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixtures)
        with tempfile.TemporaryDirectory() as tmp_path:
            fixtures.OUT = str(tmp_path)
            fixtures.tables()

            entry = next(e for e in fixtures.MANIFEST if e["feature"] == "wide-unheaded-deep-sea-stock")
            self.assertEqual(entry["app"], "tables")
            self.assertEqual(entry["file"], "tables/wide-unheaded-deep-sea-stock.xlsx")
            workbook = openpyxl.load_workbook(Path(tmp_path) / entry["file"])
            self.assertEqual(len(workbook.worksheets), 1)
            sheet = workbook.active
            self.assertFalse(sheet.print_options.headings)
            self.assertFalse(sheet.print_options.gridLines)
            self.assertEqual(sheet.page_setup.orientation, sheet.ORIENTATION_LANDSCAPE)
            self.assertEqual(sheet.max_row, 19)
            self.assertEqual(sheet.max_column, 24)

            # Titles
            self.assertEqual(
                sheet.cell(1, 1).value,
                "Deep Sea Species Statistics: total landings (tonnes live weight) in 2020",
            )
            self.assertTrue(sheet.cell(1, 1).font.bold)
            self.assertEqual(sheet.cell(2, 1).value, "27-Jan-21")
            self.assertEqual(sheet.cell(2, 2).value, "This weeks report includes swap numbers 1448-1502")

            # Headers and borders
            self.assertEqual(sheet.cell(4, 3).value, "Landings into")
            self.assertEqual(sheet.cell(5, 2).value, "Stock")
            self.assertIsNotNone(sheet.cell(4, 6).border.top.style)  # empty cell F4 has top border
            self.assertIsNotNone(sheet.cell(4, 7).border.top.style)  # empty cell G4 has top border

            # Data rows
            self.assertEqual(sheet.cell(9, 1).value, "Deep Sea")
            self.assertEqual(sheet.cell(10, 2).value, "Tusk IV")
            self.assertEqual(sheet.cell(10, 3).value, 41.2)
            self.assertEqual(sheet.cell(10, 24).value, 107)

            # Standard fixtures must retain default headings=True
            values_entry = next(e for e in fixtures.MANIFEST if e["feature"] == "values")
            values_wb = openpyxl.load_workbook(Path(tmp_path) / values_entry["file"])
            self.assertTrue(values_wb.active.print_options.headings)


@unittest.skipIf(openpyxl is None, "openpyxl is needed to inspect generated workbooks")
class WideUnheadedTransactionsFixtureTest(unittest.TestCase):
    """The Insolvency Service Transactions April 2026 reduction isolates horizontal multipage
    split and unprinted headings (#1331)."""

    def test_wide_unheaded_transactions_fixture_properties(self):
        import importlib.util
        import tempfile
        from pathlib import Path

        root = Path(__file__).resolve().parent.parent
        spec = importlib.util.spec_from_file_location("render_fixtures", root / "tools/render-lab/fixtures.py")
        fixtures = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixtures)
        with tempfile.TemporaryDirectory() as tmp_path:
            fixtures.OUT = str(tmp_path)
            fixtures.tables()

            entry = next(e for e in fixtures.MANIFEST if e["feature"] == "wide-unheaded-transactions")
            self.assertEqual(entry["app"], "tables")
            self.assertEqual(entry["file"], "tables/wide-unheaded-transactions.xlsx")
            workbook = openpyxl.load_workbook(Path(tmp_path) / entry["file"])
            self.assertEqual(len(workbook.worksheets), 1)
            sheet = workbook.active
            self.assertFalse(sheet.print_options.headings)
            self.assertFalse(sheet.print_options.gridLines)
            self.assertEqual(sheet.max_row, 21)
            self.assertEqual(sheet.max_column, 11)

            # Headers
            self.assertEqual(sheet.cell(1, 1).value, "Department Family")
            self.assertEqual(sheet.cell(1, 2).value, "Entity")
            self.assertEqual(sheet.cell(1, 3).value, "Date")
            self.assertEqual(sheet.cell(1, 4).value, "Expense Type")
            self.assertEqual(sheet.cell(1, 5).value, "Expense Area")
            self.assertEqual(sheet.cell(1, 6).value, "Supplier")
            self.assertEqual(sheet.cell(1, 7).value, "Transaction Number")
            self.assertEqual(sheet.cell(1, 8).value, "Amount")
            self.assertEqual(sheet.cell(1, 9).value, "Description")
            self.assertEqual(sheet.cell(1, 10).value, "Supplier Type")
            self.assertEqual(sheet.cell(1, 11).value, "VAT RegNo")

            # Column dimensions
            self.assertEqual(sheet.column_dimensions["A"].width, 13)
            self.assertEqual(sheet.column_dimensions["B"].width, 21)
            self.assertEqual(sheet.column_dimensions["D"].width, 43)
            self.assertEqual(sheet.column_dimensions["E"].width, 56)
            self.assertEqual(sheet.column_dimensions["F"].width, 55)
            self.assertEqual(sheet.column_dimensions["I"].width, 45)

            # Sample row
            self.assertEqual(sheet.cell(2, 1).value, "AGY")
            self.assertEqual(sheet.cell(2, 2).value, "The Insolvency Service")
            self.assertEqual(sheet.cell(2, 6).value, "Alexander Mann Solutions")
            self.assertEqual(sheet.cell(2, 7).value, 300074809)
            self.assertEqual(sheet.cell(2, 8).value, 115658.80)

            # Standard fixtures must retain default headings=True
            values_entry = next(e for e in fixtures.MANIFEST if e["feature"] == "values")
            values_wb = openpyxl.load_workbook(Path(tmp_path) / values_entry["file"])
            self.assertTrue(values_wb.active.print_options.headings)

@unittest.skipIf(openpyxl is None, "openpyxl is needed to inspect generated xlsx fixtures")
class WideColumnRightAlignFixtureTest(unittest.TestCase):
    """The June 2026 forecast evaluation report reduction isolates wide-column
    right-aligned multiline text and cell indentation in unprinted sheets (#1333)."""

    def test_wide_column_right_align_fixture_properties(self):
        import importlib.util
        import tempfile
        from pathlib import Path

        root = Path(__file__).resolve().parent.parent
        spec = importlib.util.spec_from_file_location("render_fixtures", root / "tools/render-lab/fixtures.py")
        fixtures = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixtures)
        with tempfile.TemporaryDirectory() as tmp_path:
            fixtures.OUT = str(tmp_path)
            fixtures.tables()

            entry = next(e for e in fixtures.MANIFEST if e["feature"] == "wide-column-right-align")
            self.assertEqual(entry["app"], "tables")
            self.assertEqual(entry["file"], "tables/wide-column-right-align.xlsx")
            wb = openpyxl.load_workbook(Path(tmp_path) / entry["file"])
            self.assertEqual(len(wb.worksheets), 1)
            ws = wb.active
            self.assertFalse(ws.print_options.headings)
            self.assertEqual(ws.column_dimensions["A"].width, 8.78)
            self.assertEqual(ws.column_dimensions["B"].width, 119)
            self.assertEqual(ws["B2"].alignment.horizontal, "right")
            self.assertEqual(ws["B2"].alignment.vertical, "top")
            self.assertTrue(ws["B2"].alignment.wrap_text)
            self.assertEqual(ws["B3"].alignment.horizontal, "center")
            self.assertEqual(ws["B4"].alignment.indent, 2)


if __name__ == "__main__":
    unittest.main()


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class StitchSheetStripsTest(unittest.TestCase):
    """A sheet wider than the paper prints in column strips (#1343)."""

    def pages(self, tmp, heights, widths, tops=None, lefts=None, footer=None):
        import compare

        paths = []
        for i, (h, w) in enumerate(zip(heights, widths), 1):
            top = tops[i - 1] if tops else 20
            left = lefts[i - 1] if lefts else 20
            img = Image.new("RGB", (400, 500), (255, 255, 255))
            img.paste((0, 0, 0), (left, top, left + w, top + h))
            if footer:
                img.paste((0, 0, 0), footer)
            path = os.path.join(tmp, f"lo-{i}.png")
            img.save(path)
            paths.append(path)
        return compare, paths

    def test_strips_are_set_side_by_side(self):
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            # Three strips of two pages: the second page of each is short.
            compare, paths = self.pages(tmp, [300, 100] * 3, [50, 50, 80, 80, 60, 60])
            out = compare.stitch_sheet_strips(paths, os.path.join(tmp, "lo-strips.png"))
            self.assertIsNotNone(out)
            self.assertEqual(Image.open(out).size, (50 + 80 + 60 + 16, 300))

    def test_a_narrow_first_strip_sets_the_canvas_size(self):
        """The #2724 geometry: column A alone is far narrower than the strips after it."""
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            compare, paths = self.pages(tmp, [350, 120, 300, 100, 330, 110], [30, 30, 300, 300, 120, 120])
            out = compare.stitch_sheet_strips(paths, os.path.join(tmp, "lo-strips.png"))
            self.assertIsNotNone(out)
            self.assertEqual(Image.open(out).size, (30 + 300 + 120 + 16, 350))

    def test_strips_keep_their_place_down_the_page(self):
        """The #2724 header: column A's merged "SIC07 4-digit" is drawn on the
        sheet's second row, so its first page's ink starts one row lower than
        the strips whose first row has text. Cropping each strip to its own
        ink pulled A up a row against C-F (2.9 - 4.2 beside 1062, not 1041).
        Every page has the same margins, so rows must stay level."""
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            compare, paths = self.pages(tmp, [300, 100, 300, 100], [30, 30, 100, 100], tops=[40, 40, 20, 20])
            out = compare.stitch_sheet_strips(paths, os.path.join(tmp, "lo-strips.png"))
            self.assertIsNotNone(out)
            img = Image.open(out).convert("L")
            self.assertEqual(img.size, (30 + 100 + 8, 320))
            # Strip A starts 20 px down, strip B at the top.
            self.assertEqual(img.getpixel((10, 5)), 255)
            self.assertEqual(img.getpixel((10, 25)), 0)
            self.assertEqual(img.getpixel((30 + 8 + 10, 5)), 0)

    def test_strips_keep_their_place_across_the_page(self):
        """The #2724 right-aligned columns: C-F begin 7 px inside their cell,
        so their first page's ink starts further right than column A's.
        Cropping each strip to its own ink dropped that margin and pulled
        the columns left against A. Every page has the same margins, so
        columns must stay level, mirroring the row test above."""
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            compare, paths = self.pages(
                tmp, [300, 100, 300, 100], [30, 30, 100, 100], lefts=[20, 20, 27, 27]
            )
            out = compare.stitch_sheet_strips(paths, os.path.join(tmp, "lo-strips.png"))
            self.assertIsNotNone(out)
            img = Image.open(out).convert("L")
            # Strip B keeps its 7 px left margin: 100 px of ink plus 7 of sheet.
            self.assertEqual(img.size, (30 + 107 + 8, 300))
            # Strip A starts at the left edge; strip B starts after the gap
            # with 7 px of white before its ink.
            second = 30 + 8
            self.assertEqual(img.getpixel((10, 10)), 0)
            self.assertEqual(img.getpixel((second + 2, 10)), 255)
            self.assertEqual(img.getpixel((second + 10, 10)), 0)

    def test_a_strip_is_as_wide_as_its_widest_page(self):
        """Column B's first page ends at its longest text; a later page of the
        strip holds longer text, and the column is as wide as that (#2724)."""
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            compare, paths = self.pages(tmp, [300, 100, 300, 100], [30, 30, 200, 260])
            out = compare.stitch_sheet_strips(paths, os.path.join(tmp, "lo-strips.png"))
            self.assertIsNotNone(out)
            self.assertEqual(Image.open(out).size, (30 + 260 + 8, 300))

    def test_strips_are_as_wide_as_our_columns(self):
        """The #2724 shift: column B's page is cut at its ink (616 px of a
        639 px column), so strips set 8 px apart put C-F 10 px left of ours.
        Given our column edges each strip is as wide as its columns, edge to
        edge."""
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            compare, paths = self.pages(tmp, [300, 100, 300, 100, 300, 100], [93, 93, 160, 160, 120, 120])
            out = compare.stitch_sheet_strips(paths, os.path.join(tmp, "lo-strips.png"), [96, 260, 400])
            self.assertIsNotNone(out)
            img = Image.open(out).convert("L")
            self.assertEqual(img.size, (260 + 120, 300))
            # The third strip starts where our column C does.
            self.assertEqual(img.getpixel((260 + 5, 10)), 0)
            self.assertEqual(img.getpixel((260 - 2, 10)), 255)

    def test_our_column_edges_come_from_the_header_band(self):
        import compare

        img = Image.new("RGB", (200, 60), (243, 243, 243))
        img.paste((255, 255, 255), (40, 20, 200, 60))
        for x in (90, 150):
            img.paste((236, 236, 236), (x - 1, 0, x + 1, 20))
        self.assertEqual(compare.our_column_edges(img), [50, 110])

    def test_shared_footer_ink_leaves_the_sheet_alone(self):
        """A footer the document defines prints on every page alike (#2724).
        It runs every page's ink down to the footer, so no page is shorter
        than the first and the strips are not recognised. The widest-ink
        lookup above therefore only runs on footerless sheets, where the
        widest ink on any page of a strip is the sheet's own."""
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            compare, paths = self.pages(
                tmp, [300, 100, 300, 100], [30, 30, 100, 100], footer=(150, 450, 250, 460)
            )
            self.assertIsNone(compare.stitch_sheet_strips(paths, os.path.join(tmp, "lo-strips.png")))

    def test_a_single_strip_is_left_alone(self):
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            compare, paths = self.pages(tmp, [300, 100], [50, 50])
            self.assertIsNone(compare.stitch_sheet_strips(paths, os.path.join(tmp, "lo-strips.png")))

    def test_uneven_page_counts_are_left_alone(self):
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            compare, paths = self.pages(tmp, [300, 100, 300], [50, 50, 80])
            self.assertIsNone(compare.stitch_sheet_strips(paths, os.path.join(tmp, "lo-strips.png")))

    def headed_pages(self, tmp, heights, widths, hdr_w=39, hdr_h=18, corner_ink=False):
        import compare

        paths = []
        for i, (h, w) in enumerate(zip(heights, widths), 1):
            img = Image.new("RGB", (w + 60, h + 60), (255, 255, 255))
            x0, y0 = 20, 20
            img.paste((0, 0, 0), (x0, y0, x0 + w, y0 + 1))
            img.paste((0, 0, 0), (x0, y0 + hdr_h - 1, x0 + w, y0 + hdr_h))
            img.paste((0, 0, 0), (x0, y0 + h - 1, x0 + w, y0 + h))
            img.paste((0, 0, 0), (x0, y0, x0 + 1, y0 + h))
            img.paste((0, 0, 0), (x0 + hdr_w - 1, y0, x0 + hdr_w, y0 + h))
            img.paste((0, 0, 0), (x0 + w - 1, y0, x0 + w, y0 + h))
            if corner_ink:
                img.paste((0, 0, 0), (x0 + 10, y0 + 6, x0 + 16, y0 + 12))
            img.paste((0, 0, 0), (x0 + 15, y0 + hdr_h + 10, x0 + 25, y0 + hdr_h + 20))
            img.paste((0, 0, 0), (x0 + hdr_w + 5, y0 + hdr_h + 10, x0 + hdr_w + 15, y0 + hdr_h + 20))
            path = os.path.join(tmp, f"lo-{i}.png")
            img.save(path)
            paths.append(path)
        return compare, paths

    def test_headed_strips_drop_repeated_row_headers_and_align_to_cell_edges(self):
        """With headings=True (tables/column-strips), Calc prints row numbers on
        every strip. Stitching must drop them from strips after the first and
        still align column widths to our_column_edges."""
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            compare, paths = self.headed_pages(tmp, [260, 120] * 3, [128, 128, 300, 300, 220, 220])
            out = compare.stitch_sheet_strips(paths, os.path.join(tmp, "lo-strips.png"), [89, 350, 531])
            self.assertIsNotNone(out)
            img = Image.open(out).convert("L")
            self.assertEqual(img.size, (128 + (300 - 39) + (220 - 39), 260))
            self.assertEqual(compare.lo_cell_box(img), (39, 18, 128 + 261 + 181 - 1, 259))
            # Strip 0 keeps its row-header mark; Strip 1 starts directly at its cell content.
            self.assertEqual(img.getpixel((20, 32)), 0)
            self.assertEqual(img.getpixel((128 + 10, 32)), 0)
            self.assertEqual(img.getpixel((128 + 20, 32)), 255)

    def test_unheaded_bordered_strips_keep_first_column(self):
        """A bordered table with ink in the top-left cell is not a Calc heading
        band, so stitch_sheet_strips leaves its first column intact."""
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            compare, paths = self.headed_pages(tmp, [260, 120] * 3, [128, 128, 300, 300, 220, 220], corner_ink=True)
            out = compare.stitch_sheet_strips(paths, os.path.join(tmp, "lo-strips.png"))
            self.assertIsNotNone(out)
            self.assertEqual(Image.open(out).size, (128 + 300 + 220 + 16, 260))
