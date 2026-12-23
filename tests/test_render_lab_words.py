"""The render lab's word score measures our rendering, not tesseract: same-
text words pair nearest first over the page, and a word OCR reads off the
reference that LibreOffice never printed is set aside
(tools/render-lab/compare.py)."""

import os
import sys
import tempfile
import unittest

try:
    import numpy as np
    from PIL import Image  # noqa: F401  (compare.py imports it)
except ImportError:  # pragma: no cover - the render lab's own image has them
    np = None

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "tools", "render-lab"))


def word(text, x, y, line=0):
    return (text, x, y, ("1", "1", str(line)), (x - 5, y - 5, 10, 10))


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class MatchWordsTest(unittest.TestCase):
    def setUp(self):
        import compare

        self.compare = compare

    def test_detail_names_the_lost_line_and_its_missed_words(self):
        ref = [word(t, 20 + 40 * i, 100, 0) for i, t in enumerate(("alpha", "bravo", "charlie"))]
        ref += [word(t, 20 + 40 * i, 200, 1) for i, t in enumerate(("delta", "echo", "foxtrot"))]
        ours = ref[3:]
        detail = {}
        found, _, lost = self.compare.match_words(ref, ours, detail=detail)
        self.assertEqual((found, lost), (0.5, 1))
        self.assertEqual(detail["missed_words"], ["alpha", "bravo", "charlie"])
        self.assertEqual(
            detail["lost_line_words"],
            [[{"text": t, "found": False} for t in ("alpha", "bravo", "charlie")]],
        )

    def test_format_lost_lines_names_lost_and_missed_words(self):
        m = {
            "lost_lines": 1,
            "missed_words": ["R7C3"],
            "lost_line_words": [[{"text": "R7C2", "found": True}, {"text": "R7C3", "found": False}]],
        }
        out = self.compare.format_lost_lines(m)
        self.assertIn("[R7C2 ~~R7C3~~]", out)
        self.assertIn("missed: R7C3", out)
        self.assertEqual(self.compare.format_lost_lines({"lost_lines": 0}), "")

    def test_one_missed_word_does_not_shift_every_later_repeat(self):
        # letters/font-sizes: "<n>pt text" on five lines, and OCR ran our
        # first line into one word. Its reference "text" must stay unpaired
        # rather than take line two's, which would push each later "text"
        # a line down.
        ys = (100, 130, 170, 225, 300)
        ref = [word("text", 150, y, i) for i, y in enumerate(ys)]
        ours = [word("8pttext", 135, 100, 0)] + [word("text", 150, y, i) for i, y in enumerate(ys[1:], 1)]
        found, disp, lost = self.compare.match_words(ref, ours)
        self.assertEqual(found, 0.8)
        self.assertEqual(disp, 0.0)
        self.assertEqual(lost, 0)

    def test_an_address_read_as_several_words_on_one_side_pairs_with_one(self):
        # The affordable-housing data dictionary's identical e-mail address:
        # tesseract split it at its punctuation on LibreOffice's page and not
        # on ours, and the line counted as lost.
        def at(text, left, line=0):
            return (text, left + 10, 100, ("1", "1", str(line)), (left, 95, 20, 10))

        ref = [at("contact", 10), at("h", 60), at("ousing", 70), at("statistics", 110), at("communitiesgovuk", 170)]
        ours = [at("contact", 10), at("housingstatisticscommunitiesgovuk", 61)]
        found, disp, lost = self.compare.match_words(ref, ours)
        self.assertEqual((found, lost), (1.0, 0))
        self.assertLess(disp, 1.0, "the run's corner is the token's, a pixel off")
        # The other way round: one reference word, several of ours.
        found, _, lost = self.compare.match_words(ours, ref)
        self.assertEqual((found, lost), (1.0, 0))

    def test_a_letter_ocr_dropped_at_the_edge_still_joins(self):
        # The same page read "ousing" for "housing" in the run.
        def at(text, left):
            return (text, left + 10, 100, ("1", "1", "0"), (left, 95, 20, 10))

        ref = [at("ousing", 68), at("statistics", 110), at("communitiesgovuk", 170)]
        ours = [at("housingstatisticscommunitiesgovuk", 61)]
        found, _, lost = self.compare.match_words(ref, ours)
        self.assertEqual((found, lost), (1.0, 0))
        # But a short word inside a longer one is not the same text.
        found, _, _ = self.compare.match_words([at("port", 61), at("al", 90)], [at("portaldata", 61)])
        self.assertEqual(found, 0.0)

    def test_a_joined_read_elsewhere_on_the_page_is_not_the_same_words(self):
        def at(text, left, top, line=0):
            return (text, left + 10, top + 5, ("1", "1", str(line)), (left, top, 20, 10))

        ref = [at("annual", 10, 100), at("report", 40, 100)]
        ours = [at("annualreport", 10, 400)]
        found, _, _ = self.compare.match_words(ref, ours)
        self.assertEqual(found, 0.0)

    def test_a_shifted_page_still_reports_its_shift(self):
        ref = [word("alpha", 100, 100), word("beta", 200, 100)]
        ours = [word("alpha", 100, 112), word("beta", 200, 112)]
        found, disp, _ = self.compare.match_words(ref, ours)
        self.assertEqual(found, 1.0)
        self.assertAlmostEqual(disp, 12 * self.compare.PX_TO_PT)


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class MarkPrintedTest(unittest.TestCase):
    def setUp(self):
        import compare

        self.compare = compare

    def printed(self, text):
        with tempfile.NamedTemporaryFile("w", suffix=".txt", delete=False) as f:
            f.write(text)
        self.addCleanup(os.remove, f.name)
        return self.compare.printed_words(f.name)

    def kept(self, reads, text):
        marked = self.compare.mark_printed([word(r, 0, 0) for r in reads], self.printed(text))
        return [w[0] for w in marked if w[5]]

    def test_misreads_of_the_reference_are_marked(self):
        self.assertEqual(
            self.kept(["spt", "text", "12pt", "aopt"], "8pt text\n\n12pt text\n\n40pt text\n"), ["text", "12pt"]
        )

    def test_a_bullet_read_as_a_letter_is_not_text(self):
        self.assertEqual(self.kept(["e", "level", "one"], "\u2022 Level one\n"), ["level", "one"])

    def test_a_raised_digit_does_not_hide_its_word(self):
        # The layer prints "mc2" and "H2O"; OCR reads the letters of mc
        # alone, and H2O without its lowered 2 is not a printed word.
        self.assertEqual(self.kept(["e", "mc", "and", "ho"], "E = mc2 and H2O\n"), ["e", "mc", "and"])

    def test_joined_and_cut_reads_of_printed_words_count(self):
        # A cut piece too short to tell from a misread ("co") is marked
        # unprinted: that only ever leaves it out when we miss it.
        self.assertEqual(self.kept(["8pttext", "co", "operate"], "8pt text co-operate\n"), ["8pttext", "operate"])

    def test_without_a_text_layer_every_read_is_printed(self):
        reads = [word("spt", 0, 0)]
        self.assertTrue(self.compare.mark_printed(reads, None)[0][5])
        self.assertTrue(self.compare.mark_printed(reads, self.printed(""))[0][5])

    def test_an_unprinted_read_counts_only_where_we_match_it(self):
        # A logo's "canada" is in no text layer but on both pages: it
        # counts. A misread "spt" we don't share is left out, not missed.
        ref = [(*word("canada", 100, 100), False), (*word("spt", 100, 200), False), (*word("text", 150, 200), True)]
        ours = [word("canada", 100, 100), word("text", 150, 200)]
        found, disp, _ = self.compare.match_words(ref, ours)
        self.assertEqual(found, 1.0)
        self.assertEqual(disp, 0.0)
        found, _, _ = self.compare.match_words(ref, [word("text", 150, 200)])
        self.assertEqual(found, 1.0, "an unmatched unprinted read is not a miss")


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class AlternateReadTest(unittest.TestCase):
    """The reference's 4x and 6x reads can give one cell two texts, the
    printed "r9c2" and the misread "ric2". Ours matching the misread at the
    same place finds the cell (tables/fit-to-width, #1937)."""

    def setUp(self):
        import compare

        self.compare = compare

    def row9(self, alternate_x=60, alternate_printed=False):
        ref = [(*word(f"r9c{c}", 20 + 40 * (c - 1), 100), True) for c in (1, 2, 4, 5, 6, 7)]
        ref.insert(2, (*word("ric3", 100, 100), False))
        ref.append((*word("ric2", alternate_x, 100), alternate_printed))
        return ref

    def score(self, ref, ours):
        detail = {}
        found, disp, lost = self.compare.match_words(ref, ours, detail=detail)
        return found, disp, lost, detail["missed_words"]

    def ours(self, *extra):
        return [word("r9c1", 20, 100), word("ric3", 100, 100), word("r9c6", 220, 100), *extra]

    def test_a_cell_matched_by_its_misread_is_found(self):
        found, disp, lost, missed = self.score(self.row9(), self.ours(word("ric2", 60, 100)))
        self.assertEqual((found, disp, lost), (5 / 8, 0.0, 0))
        self.assertEqual(missed, ["r9c4", "r9c5", "r9c7"])

    def test_the_found_word_takes_the_alternates_distance(self):
        ref = [(*word("r9c2", 60, 100), True), (*word("ric2", 60, 100), False)]
        found, disp, _, _ = self.score(ref, [word("ric2", 64, 100)])
        self.assertEqual(found, 1.0)
        self.assertEqual(disp, 4 * self.compare.PX_TO_PT)

    def test_a_misread_in_another_box_is_not_an_alternate(self):
        # 4px along a 10px box: an overlap of 6/14, under the limit.
        for x in (64, 300):
            _, _, lost, missed = self.score(self.row9(alternate_x=x), self.ours(word("ric2", x, 100)))
            self.assertEqual((lost, missed), (1, ["r9c2", "r9c4", "r9c5", "r9c7"]))

    def test_an_alternate_we_do_not_match_there_is_no_evidence(self):
        for extra in ((), (word("ric2", 67, 100),)):
            _, _, _, missed = self.score(self.row9(), self.ours(*extra))
            self.assertIn("r9c2", missed)

    def test_a_printed_word_is_not_an_alternate(self):
        _, _, _, missed = self.score(self.row9(alternate_printed=True), self.ours(word("ric2", 60, 100)))
        self.assertIn("r9c2", missed)

    def test_an_alternate_has_the_same_length(self):
        ref = [(*word("r9c2", 60, 100), True), (*word("rc2", 60, 100), False)]
        _, _, _, missed = self.score(ref, [word("rc2", 60, 100)])
        self.assertEqual(missed, ["r9c2"])

    def test_words_without_a_printed_mark_have_no_alternates(self):
        ref = [w[:5] for w in self.row9()]
        _, _, _, missed = self.score(ref, self.ours(word("ric2", 60, 100)))
        self.assertIn("r9c2", missed)


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class LettersTableOcrRegressionTest(unittest.TestCase):
    """letters/table is the tracked amber fixture
    (docs/RENDER-PARITY-ROADMAP.md, "Known metric artifacts"): its pixels and
    cell text sit within ~0.2pt of LibreOffice's, but tesseract misreads one
    cell label — "R1C1" as "rici", unhinted glyphs at 12px — so 8 of 9 cell
    words match and the fixture stays amber. That is a measurement gap, not a
    rendering gap, so this regression pins the misread and the unchanged
    budget. It is not to be "fixed" by redrawing the cell, loosening a
    threshold, or dropping the word metric: the fixture is amber on purpose
    until the metric can read the glyph.

    tools/render-lab/compare.py (match_words, verdict),
    tools/render-lab/fixtures.py (the 3x3 R1C1..R3C3 table)."""

    def setUp(self):
        import compare

        self.compare = compare

    def _grid(self):
        # Nine cell centres on a 3x3 grid, 30px apart (modelled for this
        # synthetic run — not LibreOffice's real table-layout pixel centres).
        words = []
        for r in range(3):
            for c in range(3):
                words.append(word(f"r{r + 1}c{c + 1}", 12 + 30 * c, 12 + 30 * r))
        return words

    def test_the_cell_label_misread_is_a_miss(self):
        # "R1C1" read as "rici" on our side: it shares no text with the
        # reference's "r1c1", so match_words finds 8 of 9 — the
        # roadmap's number — and the miss stands when nothing rescues it.
        ref = self._grid()
        ours = [word("rici", 12, 12)] + [
            word("r1c2", 42, 12), word("r1c3", 72, 12),
            word("r2c1", 12, 42), word("r2c2", 42, 42), word("r2c3", 72, 42),
            word("r3c1", 12, 72), word("r3c2", 42, 72), word("r3c3", 72, 72),
        ]
        found, disp, lost = self.compare.match_words(ref, ours)
        self.assertEqual(found, 8 / 9)
        self.assertEqual(lost, 0)
        self.assertLess(found, self.compare.GREEN_WORDS)

    def test_magnifier_rescues_two_but_not_r1c1(self):
        # Page-wide, R1C1 misreads and R1C2/R1C3 drop out of ours: 6 of 9.
        # The magnifier fallback reads the crops closely and rescues R1C2
        # and R1C3 (they read as themselves on both sides) but not R1C1,
        # which misreads even magnified: back to 8 of 9.
        ref = self._grid()
        ours = [word("rici", 12, 12)] + [
            word("r2c1", 12, 42), word("r2c2", 42, 42), word("r2c3", 72, 42),
            word("r3c1", 12, 72), word("r3c2", 42, 72), word("r3c3", 72, 72),
        ]
        found, _, lost = self.compare.match_words(ref, ours)
        self.assertEqual(found, 6 / 9)
        self.assertEqual(lost, 0)

        def reread(box):
            cx = box[0] + box[2] / 2  # the crop's centre-x
            if cx < 30:               # R1C1: misreads even under the magnifier
                return None
            return "r1c2" if cx < 55 else "r1c3"

        found, _, lost = self.compare.match_words(ref, ours, reread=reread)
        self.assertEqual(found, 8 / 9)
        self.assertEqual(lost, 0)

    def test_verdict_amber_only_for_the_word_recall(self):
        # Every metric the roadmap records for letters/table is green
        # except word recall (8/9 < 0.90); verdict() returns amber on that
        # one number — the pixels agree, the metric disagrees.
        m = {
            "ink": 1.02,
            "words": 8 / 9,
            "lost_lines": 0,
            "disp_pt": 0.3,
            "colors": 1.0,
            "ssim": 1.00,
            "ref_words": 9,
        }
        self.assertEqual(self.compare.verdict(m), "amber")
        # Amber only because words < GREEN_WORDS, and the budget is
        # unchanged: loosening it to 0.85 would let 8/9 go green, which
        # this pins. No rendering change moves it; only the metric can.
        self.assertEqual(self.compare.GREEN_WORDS, 0.90)
        self.assertLess(8 / 9, self.compare.GREEN_WORDS)


if __name__ == "__main__":
    unittest.main()


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class PageFurnitureTest(unittest.TestCase):
    """A printed Tables page carries a header and footer ("Page 1 of 87",
    the date) that the editor's grid never shows (#1335)."""

    def setUp(self):
        import compare

        self.compare = compare

    def page(self, body=(100, 300), furniture=(), h=1056):
        im = Image.new("RGB", (816, h), "white")
        for y0, y1 in (body, *furniture):
            im.paste((0, 0, 0), (100, y0, 600, y1))
        return im

    def ink_rows(self, im):
        ys, _ = np.nonzero(self.compare.ink_mask(np.asarray(im)))
        return ys.min(), ys.max()

    def test_footer_in_the_bottom_margin_is_whitened(self):
        im = self.compare.strip_page_furniture(self.page(furniture=[(1000, 1010)]))
        self.assertEqual(self.ink_rows(im), (100, 299))

    def test_header_in_the_top_margin_is_whitened(self):
        im = self.compare.strip_page_furniture(self.page(body=(200, 400), furniture=[(30, 40)]))
        self.assertEqual(self.ink_rows(im), (200, 399))

    def test_content_running_into_the_margin_is_kept(self):
        page = self.page(body=(100, 1040))
        im = self.compare.strip_page_furniture(page)
        self.assertEqual(self.ink_rows(im), (100, 1039))

    def test_page_without_furniture_is_unchanged(self):
        page = self.page()
        self.assertEqual(list(self.compare.strip_page_furniture(page).getdata()), list(page.getdata()))
