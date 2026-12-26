"""The render lab's word score measures our rendering, not tesseract: same-
text words pair nearest first over the page, and a word OCR reads off the
reference that LibreOffice never printed is set aside
(tools/render-lab/compare.py)."""

import base64
import functools
import io
import os
import sys
import tempfile
import unittest
from unittest import mock

try:
    import numpy as np
    from PIL import Image, ImageDraw, ImageFont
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

    # tables/hyperlink-overflow-unheaded: the page cuts the link after "-a"
    # (CI's build: "-ad"); our capture, cut to the same window, keeps a
    # sliver of the next letter, read as "c".
    LINK = "httpswwwgovukgovernmentpublicationsplanninginspectorateac"

    @staticmethod
    def span(text, left, width):
        return (text, left + width / 2, 200, ("1", "1", "0"), (left, 195, width, 10))

    def match_cut(self, ref, ours, edge=643):
        return self.compare.match_words(ref, ours, cut=lambda box: edge)

    def test_a_word_the_page_edge_cut_matches_our_sliver_past_it(self):
        at = self.span
        ours = [at(self.LINK, 188, 455)]
        for tail in ("planninginspectoratea", "planninginspectoratead"):
            ref = [
                at("https", 188, 35),
                at("wwwgovukgovernment", 230, 150),
                at("publications", 390, 80),
                at(tail, 478, 164),
            ]
            found, _, lost = self.match_cut(ref, ours)
            self.assertEqual((found, lost), (1.0, 0), tail)
        # The page's first words were not read at all.
        ref = [at("publications", 390, 80), at("planninginspectoratea", 478, 164)]
        self.assertEqual(self.match_cut(ref, ours)[0], 1.0)
        # Text that ends short of where ours does was not cut there, and a
        # different ending is different text.
        for short in (at("planninginspectoratea", 440, 164), at("planninginspectorxy", 478, 164)):
            found, _, _ = self.match_cut([short], ours)
            self.assertEqual(found, 0.0, short[0])

    def test_without_evidence_of_a_cut_the_last_word_must_be_the_same(self):
        at = self.span
        for printed, drawn in (
            ("202612345", "202612346"),
            ("123456789", "12345678"),
            ("12345678", "123456789"),
            ("12345678", "9912345678"),
        ):
            ref, ours = [at(printed, 500, 90)], [at(drawn, 500, 90)]
            for kwargs in ({}, {"cut": lambda box: None}):
                found, _, _ = self.compare.match_words(ref, ours, **kwargs)
                self.assertEqual(found, 0.0, (printed, drawn))
        # A cut elsewhere than where these words end is not evidence either.
        found, _, _ = self.match_cut([at("202612345", 500, 90)], [at("202612346", 500, 90)], edge=800)
        self.assertEqual(found, 0.0)

    def test_extra_leading_text_at_a_cut_is_not_the_same_text(self):
        # Our box starts where the reference's does but holds two more
        # digits.
        found, _, _ = self.match_cut([self.span("12345678", 500, 143)], [self.span("9912345678", 500, 143)])
        self.assertEqual(found, 0.0)

    def test_words_of_a_cut_line_each_take_their_own_part_in_order(self):
        at = self.span
        tail = at("planninginspectoratea", 478, 164)
        ours = [at("theaplanninginspectorateac", 442, 201)]
        for printed, missed in (
            # We drew "the" once, not twice.
            (("the", "the", "a"), ["the"]),
            # We drew "the a", not "a the".
            (("a", "the"), ["a"]),
        ):
            ref = [at(t, 442 + 13 * i, 10) for i, t in enumerate(printed)] + [tail]
            detail = {}
            self.compare.match_words(ref, ours, cut=lambda box: 643, detail=detail)
            self.assertEqual(detail["missed_words"], missed, printed)
        # A short word found only far from where it stands is not it.
        detail = {}
        ref = [at("a", 200, 10), tail]
        self.compare.match_words(ref, [at(self.LINK, 188, 455)], cut=lambda box: 643, detail=detail)
        self.assertEqual(detail["missed_words"], ["a"])

    def test_a_shifted_page_still_reports_its_shift(self):
        ref = [word("alpha", 100, 100), word("beta", 200, 100)]
        ours = [word("alpha", 100, 112), word("beta", 200, 112)]
        found, disp, _ = self.compare.match_words(ref, ours)
        self.assertEqual(found, 1.0)
        self.assertAlmostEqual(disp, 12 * self.compare.PX_TO_PT)


def draw_text(*texts, size=(420, 60)):
    """A white page with each (x, y, text) drawn on it in Pillow's own font,
    at a spreadsheet's 11 pt."""
    img = Image.new("RGB", size, "white")
    pen = ImageDraw.Draw(img)
    for x, y, text in texts:
        pen.text((x, y), text, font=ImageFont.load_default(15), fill="black")
    return img


def ink_box(img):
    """(left, top, right, bottom) of `img`'s dark pixels."""
    ys, xs = np.nonzero(np.asarray(img.convert("L")) < 160)
    return int(xs.min()), int(ys.min()), int(xs.max()) + 1, int(ys.max()) + 1


def text_box(x, y, text):
    """(left, top, width, height) of `text` as draw_text draws it."""
    left, top, right, bottom = ImageFont.load_default(15).getbbox(text)
    return (x + left, y + top, right - left, bottom - top)


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class PageCutTest(unittest.TestCase):
    """What counts as evidence that the page's edge cut our text."""

    LONG = "planninginspectorate"
    NUMBER = "1,204,317.28"

    def setUp(self):
        import compare

        self.compare = compare

    def rows(self, img, edge):
        return self.compare.sliced_rows(img, edge).tolist()

    def a_sliced_column(self, img, after):
        """A column at or past `after` with a glyph dark on both sides."""
        dark = np.asarray(img.convert("L")) < 160
        return next(c for c in range(after, img.width) if (dark[:, c - 1] & dark[:, c]).any())

    def window(self, ref, ours, found):
        """window_to_page, with the words placing the page at `found`."""
        with mock.patch.object(self.compare, "page_in_capture", return_value=(*found, 1.0)):
            with mock.patch.object(self.compare, "snap_window_to_ink", side_effect=lambda r, o, f: f):
                return self.compare.window_to_page(ref, ours, 4.0)[1]

    def test_text_running_on_past_the_edge_is_cut(self):
        ours = draw_text((20, 10, self.LONG))
        self.assertTrue(self.rows(ours, self.a_sliced_column(ours, 60)))

    def test_the_last_glyph_overhanging_the_edge_is_not_a_cut(self):
        ours = draw_text((20, 10, self.NUMBER))
        end = ink_box(ours)[2]
        for edge in range(end - 6, end):
            self.assertEqual(self.rows(ours, edge), [], end - edge)

    def test_the_next_columns_text_is_not_more_of_this_line(self):
        end = ink_box(draw_text((20, 10, self.NUMBER)))[2]
        for gap in (4, 8):
            ours = draw_text((20, 10, self.NUMBER), (end + gap, 10, "Total"))
            for edge in range(end - 3, end):
                self.assertEqual(self.rows(ours, edge), [], (gap, end - edge))
        # Nor past a border, however close its text comes.
        ours = draw_text((20, 10, self.NUMBER), (end + 2, 10, "Total"))
        ImageDraw.Draw(ours).line((end, 0, end, 59), fill="black")
        self.assertEqual(self.rows(ours, end - 2), [])

    def test_a_longer_line_elsewhere_does_not_vouch_for_this_one(self):
        ours = draw_text((20, 5, self.NUMBER))
        edge = ink_box(ours)[2] - 2
        ImageDraw.Draw(ours).text((20, 35), self.LONG * 2, font=ImageFont.load_default(15), fill="black")
        self.assertEqual([r for r in self.rows(ours, edge) if r < 30], [])

    def test_underlines_and_borders_are_not_text(self):
        ours = draw_text((20, 10, self.NUMBER))
        edge = ink_box(ours)[2] - 2
        ImageDraw.Draw(ours).line((0, 28, 419, 28), fill="black")
        self.assertEqual(self.rows(ours, edge), [])
        ours = draw_text()
        ImageDraw.Draw(ours).line((99, 0, 99, 59), fill="black", width=3)
        self.assertEqual(self.rows(ours, 99), [])

    def test_text_we_start_before_the_reference_does_is_not_evidence(self):
        ours = draw_text((20, 10, self.LONG)).convert("L")
        edge = self.a_sliced_column(ours, 60)
        rows = self.compare.sliced_rows(ours, edge)
        box = text_box(20, 10, self.LONG)
        self.assertEqual(self.compare.page_cut(ours, ours, edge, rows, box), edge)
        ref = draw_text((34, 10, self.LONG)).convert("L")
        self.assertIsNone(self.compare.page_cut(ref, ours, edge, rows, box))

    def test_a_wrong_last_digit_on_an_uncut_page_stays_reported(self):
        ref_text = "1,204,317.25"
        ours = draw_text((20, 10, self.NUMBER))
        box = text_box(20, 10, self.NUMBER)

        def read(text):
            return [(text, box[0] + box[2] / 2, 18, ("1", "1", "0"), box)]

        for overhang in (1, 2, 3):
            right = ink_box(ours)[2] - overhang
            ref = draw_text((20, 10, ref_text), size=(right, 60))
            window = self.window(ref, ours, (0, 0, right, 60))
            cut = functools.partial(
                self.compare.page_cut, ref.convert("L"), window.convert("L"), *window.info["page_cut"]
            )
            found, _, _ = self.compare.match_words(read(ref_text), read(self.NUMBER), cut=cut)
            self.assertEqual(found, 0.0, overhang)

    def test_a_cut_word_is_found_through_align_and_compare_page(self):
        # Our capture is 1.25 times the reference's size, and the cut line is
        # not the first: the edge and rows must be scaled with the window.
        ours = draw_text((20, 10, "Sources"), (20, 60, self.LONG), size=(420, 100))
        edge = self.a_sliced_column(ours, 110)
        x0, y0, _, y1 = ink_box(ours)
        found = (x0, y0, edge, y1, 1.25)
        ref = ours.crop(found[:4])
        ref = ref.resize((round(ref.width / 1.25), round(ref.height / 1.25)), Image.LANCZOS)
        ref = ref.crop(ink_box(ref))
        fx, fy = ref.width / (edge - x0), ref.height / (y1 - y0)
        # The cut line's box where align puts it, past its 8 px margin.
        left, top, _, height = text_box(20, 60, self.LONG)
        box = (8 + (left - x0) * fx, 8 + (top - y0) * fy, (edge - left) * fx, height * fy)

        def read(text):
            return [(text, box[0] + box[2] / 2, box[1] + box[3] / 2, ("1", "1", "1"), box)]

        with tempfile.TemporaryDirectory() as tmp:
            lo_path, ours_path = os.path.join(tmp, "lo.png"), os.path.join(tmp, "ours.png")
            ref.save(lo_path)
            ours.save(ours_path)
            with mock.patch.object(self.compare, "page_in_capture", return_value=found):
                with mock.patch.object(self.compare, "snap_window_to_ink", side_effect=lambda r, o, f: f):
                    a_ref, a_ours, _ = self.compare.align("tables", lo_path, ours_path, page_window=True)
        column, rows = a_ours.info["page_cut"]
        self.assertAlmostEqual(column, 8 + (edge - x0) * fx)
        self.assertTrue(rows.size)
        self.assertTrue(((rows >= box[1] - 1) & (rows <= box[1] + box[3])).all(), rows)
        ref_words = read("planninginspectora")
        with mock.patch.object(self.compare, "ocr_words", return_value=read("planninginspectorat")):
            with mock.patch.object(self.compare, "rescue_unread", return_value=None):
                with mock.patch.object(self.compare, "same_glyphs", return_value=False):
                    result = self.compare.compare_page("tables", a_ref, a_ours, ref_words)
                    self.assertEqual(result["missed_words"], [])
                    # The same reads with no cut are different words.
                    del a_ours.info["page_cut"]
                    result = self.compare.compare_page("tables", a_ref, a_ours, ref_words)
                    self.assertEqual(result["missed_words"], ["planninginspectora"])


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
    same place finds the cell (tables/fit-to-width, #1937), but only when
    the pixels show the same glyphs: a page really showing "ric2" reads so."""

    def setUp(self):
        import compare

        self.compare = compare

    def row9(self, alternate_x=60, alternate_printed=False):
        ref = [(*word(f"r9c{c}", 20 + 40 * (c - 1), 100), True) for c in (1, 2, 4, 5, 6, 7)]
        ref.insert(2, (*word("ric3", 100, 100), False))
        ref.append((*word("ric2", alternate_x, 100), alternate_printed))
        return ref

    def score(self, ref, ours, glyphs_agree=lambda box: True):
        detail = {}
        found, disp, lost = self.compare.match_words(ref, ours, detail=detail, glyphs_agree=glyphs_agree)
        return found, disp, lost, detail["missed_words"]

    def ours(self, *extra):
        return [word("r9c1", 20, 100), word("ric3", 100, 100), word("r9c6", 220, 100), *extra]

    def test_a_cell_matched_by_its_misread_is_found(self):
        found, disp, lost, missed = self.score(self.row9(), self.ours(word("ric2", 60, 100)))
        self.assertEqual((found, disp, lost), (5 / 8, 0.0, 0))
        self.assertEqual(missed, ["r9c4", "r9c5", "r9c7"])

    def test_a_page_that_draws_the_misread_is_still_a_miss(self):
        asked = []
        ours = self.ours(word("ric2", 60, 100))
        _, _, lost, missed = self.score(self.row9(), ours, lambda box: asked.append(box) or False)
        self.assertEqual((lost, missed), (1, ["r9c2", "r9c4", "r9c5", "r9c7"]))
        self.assertEqual(asked, [word("r9c2", 60, 100)[4]], "only the word with an alternate is looked at")

    def test_without_the_pixels_there_is_no_evidence(self):
        _, _, _, missed = self.score(self.row9(), self.ours(word("ric2", 60, 100)), None)
        self.assertIn("r9c2", missed)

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
class SameGlyphsTest(unittest.TestCase):
    """The pixel evidence behind an alternate read, on real renderings of
    tables/fit-to-width's cell B9: LibreOffice's "R9C2", ours, and ours of
    a copy of the workbook whose cell holds "RIC2"."""

    BOX = (8.0, 8.2, 29.2, 10.0)
    LIBREOFFICE = (
        "iVBORw0KGgoAAAANSUhEUgAAADAAAAAcCAAAAAACB2MWAAABSklEQVR42u2TP0tCARTFz1MReoQGZhoVSEER1hNpKMiClhJChwqh"
        "oKUHfoBorMBoaNI+QEENQTQo2JDR1BTRnzHIIbMHDo8cXgUlWafBTAff0NAQeKbLufy49wxHIH4nA+rAHwCm8nCUFZq9nQCeEuro"
        "IICbVGHEB+QSbxN91QS/NdkjB8U1UmmfXnJukivmsRnrIq+a5sNinBVVAJlMGjSGZfJSLMSNx6R6Tn+EXB2uAkzV19yfecvtFCC9"
        "3sdC44Ddjo1uoFXTCV2MSi5Ih+/YMTovfCXP0wAcBGpmsHQ1BhVSHXJ4bLNF7P08EXO/1MwwdyctkCTVE5vClvXyYtf1QJ3Q16Yk"
        "SeY7tki596Pk77elqQdw2flIMuAnmRVDaW3bz7g9lcnk9IDCQIiMOhSSPPMC/aeaGQCE5wog6DdOg7WGK9Qr+j+BL6jkIyo3JGvC"
        "AAAAAElFTkSuQmCC"
    )
    OURS = (
        "iVBORw0KGgoAAAANSUhEUgAAADAAAAAcCAAAAAACB2MWAAACFElEQVR42u2TTUiUURSG3/vz2TjYEEwpKsMUbcpqFg0GKm4KMgJB"
        "aCOBrUKUrKiwRRRKBbYJJuiPKFxE4CqoSDCKyaAiWrSpjZtEsEwjTZlxnPnufVt83/zQTIuWQWdx7zkX3ns597yPILygAEAIfykW"
        "APwDLyX+LiT+fYHOJzkAUgGwxtuNhVAC1lIq/OmXjBRGATAKOQeAlVZ65e8CK8dmTGhPM6ycebbS0QRXTycXd+4Hlp/MtbaU3KmG"
        "AQCuOjpflx5d3eG8HrZV98JRZ+zcfHbiQ9vP/oV1o2qbKu8h1dnn1tw8GLkY79tQcyu+dP7IofDUrE5UDUTVnX31LAybJMksY3fJ"
        "h7um2fiU/LTlx2BHhiT5ao72TfNnWvpReMF59F0kz9Th1NDzTW9DoZddwoJCtiMdvLa3tuimggDMXB3qkThW+1VPXFGr0krQSJMN"
        "JlK9wUpzaDs++zFTLQI9OHGgG5EpnbOOhls9MnkpyhK75nuIJ+yX6HUyx/uRd+R4w2OS44u80b/A0igIIpfTfLDxhTXJ8G3S2LNN"
        "h093DqRGAl0XBk9+Kwr8OUCutWxlzIQ36/exXg2I1volvb27cXJ3w4pYa19fbo2cVABSAbUcygNoJehaSmEdWdlLfm8erUbDiHIz"
        "FwQFnPNI/2e6gpdcQggFANZoAdB4LFtLoQRgrFCinGmVB5iiBHFQuNo//AWPFRaQxRmtcgAAAABJRU5ErkJggg=="
    )
    OURS_RIC2 = (
        "iVBORw0KGgoAAAANSUhEUgAAADAAAAAcCAAAAAACB2MWAAAB2ElEQVR42u1TTUhUURT+zrnz3sw8f0AEczQrmlwIhoRYitCmFhFE"
        "q6yMiZZSWYS7hKAfAletDFxE6KY2WkGGFTSLWhREi2jRNmEgwiIznWnevfe0ePMU6b5Fy6CzuPecAx+Hc77vI0EUQgAEVHs2CgC1"
        "RpQK/i4Y/z4gFSchAFaAJgVYK6QIYoQUbQZsvpJRG5+ALAOWyAWwfH/RNO7tA+brBxWtLCzmhiH0+GPnUTgnhF5/cx9eHSsEp9qu"
        "NLy7nN76/cdU2/mVnW93j9cJuXZYPTKi628fDqqh6EvbRzuWXgZP31/vfVM43kPOpbm1GXmxUAjmS9M70NqNbVNdOGCrcE/wHi1R"
        "cawFYlPFPU2GINyFSmaypwPk5kEqNw4W0gCg/ZCZBVLOLNwbb0niYXC09KGSAWDzM5418FHNPrx1biCJaS8bXC3eZSh/bejrpPL9"
        "5yX/2dzESY8TJnz5WcndvJg/tNxg2q9NvO78vHxn9kLuyYPy6V7XlRhn96Xt8Kcqhhqz9kz7i3DX/i3lE03fyOgEaYSsAKzWaVKx"
        "On6xViRKJWspPrhYJrHKqdZ1QGznyNFuP//3tBZQRIE1KQLECCus2xvGRvb+09ORr4UAGKa40qla8zedNbKzjTZ9DgAAAABJRU5E"
        "rkJggg=="
    )

    def setUp(self):
        import compare

        self.compare = compare
        self.lo, self.ours, self.ric2 = (
            Image.open(io.BytesIO(base64.b64decode(png))) for png in (self.LIBREOFFICE, self.OURS, self.OURS_RIC2)
        )

    def test_the_same_cell_in_both_renderers_agrees(self):
        self.assertTrue(self.compare.same_glyphs(self.lo, self.ours, self.BOX))

    def test_one_other_letter_does_not_agree(self):
        self.assertFalse(self.compare.same_glyphs(self.lo, self.ric2, self.BOX))

    def test_nothing_to_look_at_does_not_agree(self):
        blank = Image.new("L", self.lo.size, 255)
        self.assertFalse(self.compare.same_glyphs(self.lo, blank, self.BOX))
        self.assertFalse(self.compare.same_glyphs(blank, blank, self.BOX))
        self.assertFalse(self.compare.same_glyphs(self.lo, self.ours, (0.0, 8.2, 29.2, 10.0)), "at the edge")

    def test_a_page_is_scored_on_what_it_draws(self):
        # OCR reads the misread "ric2" off both pages; only one draws it.
        x, y = 22.6, 13.2
        ref = [("r9c2", x, y, (1, 1, 1), self.BOX, True), ("ric2", x, y, (1, 1, 1), self.BOX, False)]
        read = [("ric2", x, y, (1, 1, 1), self.BOX)]
        for page, missed in ((self.ours, []), (self.ric2, ["r9c2"])):
            with (
                mock.patch.object(self.compare, "ocr_words", return_value=read),
                mock.patch.object(self.compare, "rescue_unread", return_value=None),
            ):
                scored = self.compare.compare_page("tables", self.lo.convert("RGB"), page.convert("RGB"), ref)
            self.assertEqual(scored["missed_words"], missed)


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
