"""A ruled sheet printed without headings, cut at the paper's edge (#3120)."""

import os
import sys
import tempfile
import unittest
from unittest import mock

try:
    import numpy as np
    from PIL import Image
except ImportError:
    np = None

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "tools", "render-lab"))


def cells(height):
    """Column B, 300 px wide, in a frame, with two lines of text."""
    a = np.full((height, 300, 3), 255, dtype=np.uint8)
    a[:, :2] = a[:, -2:] = 0
    a[:2] = a[30:32] = 0
    a[10:18, 20:120] = 0
    a[45:53, 20:90] = 0
    return a


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class RuledUnheadedTest(unittest.TestCase):
    def aligned(self, extra=False):
        import compare

        # The page ends inside column B, and prints an empty bordered row
        # which our capture stops short of.
        printed = cells(100)
        printed[-2:] = 0
        ref = Image.new("RGB", (220, 280), "white")
        ref.paste(Image.fromarray(printed).crop((0, 0, 190, 100)), (30, 40))
        # Headings, an empty column A and an empty row 1, then all of B.
        screen = cells(80)
        if extra:
            screen[70:78, 20:90] = 0
        ours = Image.new("RGB", (40 + 60 + 300, 20 + 20 + 80), "white")
        ours.paste((240, 240, 240), (0, 0, ours.width, 20))
        ours.paste((240, 240, 240), (0, 0, 40, ours.height))
        ours.paste(Image.fromarray(screen), (100, 40))
        with tempfile.TemporaryDirectory() as directory:
            rp, op = os.path.join(directory, "ref.png"), os.path.join(directory, "ours.png")
            ref.save(rp)
            ours.save(op)
            r, o, scale = compare.align("tables", rp, op)
        return np.asarray(r), np.asarray(o), scale

    def test_cells_are_compared_with_cells_at_their_own_size(self):
        ref, ours, scale = self.aligned()
        # 8 px of padding, then the 80 rows our capture shows.
        np.testing.assert_array_equal(ref[:88], ours[:88])
        # The row we do not draw stays missing, not filled by stretching.
        self.assertTrue((ref[106:108, 9:190] == 0).all())
        self.assertTrue((ours[106:108, 12:190] == 255).all())
        self.assertIsNone(scale)

    def test_text_only_we_draw_still_counts(self):
        ref, ours, _ = self.aligned(extra=True)
        self.assertTrue((ours[78:86, 28:98] == 0).all())
        self.assertTrue((ref[78:86, 28:98] == 255).all())

    def paged(self, found, page_window=True):
        """A 100 px page of a sheet whose column goes on for 400 px."""
        import compare

        sheet = cells(400)
        sheet[250:258, 20:90] = 0  # a later page's text
        ref = Image.new("RGB", (220, 280), "white")
        ref.paste(Image.fromarray(sheet).crop((0, 0, 190, 100)), (30, 40))
        ours = Image.new("RGB", (400, 440), "white")
        ours.paste((240, 240, 240), (0, 0, 400, 20))
        ours.paste((240, 240, 240), (0, 0, 40, 440))
        ours.paste(Image.fromarray(sheet), (100, 40))
        with tempfile.TemporaryDirectory() as directory:
            rp, op = os.path.join(directory, "ref.png"), os.path.join(directory, "ours.png")
            ref.save(rp)
            ours.save(op)
            with mock.patch.object(compare, "page_in_capture", return_value=found) as words:
                r, o, scale = compare.align("tables", rp, op, page_window)
        return np.asarray(r), np.asarray(o), scale, words.call_count

    def test_words_place_the_page_when_they_can(self):
        # A window a little off our first ink, as row heights that differ
        # leave it, or tesseract's boxes: it is cut where the words put it,
        # at their scale, then registered onto the page by whole pixels.
        # Its first two rows were above the window, so they stay white.
        ref, ours, scale, calls = self.paged((100.0, 42.0, 290.0, 142.0, 1.0))
        np.testing.assert_array_equal(ours[10:-8, 8:-8], ref[10:-8, 8:-8])
        self.assertTrue((ours[8:10, 8:-8] == 255).all())
        self.assertEqual(ref.shape, ours.shape)
        self.assertEqual(scale, 1.0)
        self.assertEqual(calls, 1)

    def test_a_window_the_words_place_far_off_is_not_moved_far(self):
        import compare

        # Registration moves a window at most WINDOW_REFINE_PX: further off
        # than that, it goes that far and no further.
        most = compare.WINDOW_REFINE_PX
        off = most + 3
        _, ours, _, _ = self.paged((100.0, 40.0 + off, 290.0, 140.0 + off, 1.0))
        np.testing.assert_array_equal(ours[8 + most : 50, 8:-8], cells(400)[off : off + 42 - most, :190])

    def test_later_pages_rows_do_not_count_against_this_page(self):
        ref, ours, scale, calls = self.paged(None)
        self.assertEqual(ref.shape[:2], (116, 206))
        np.testing.assert_array_equal(ref, ours)
        self.assertIsNone(scale)
        self.assertEqual(calls, 1)

    def test_single_page_print_keeps_the_rows_only_we_draw(self):
        ref, ours, _, calls = self.paged(None, page_window=False)
        self.assertEqual(ours.shape[0], 416)
        self.assertTrue((ours[258:266, 28:98] == 0).all())
        self.assertTrue((ref[258:266, 28:98] == 255).all())
        self.assertEqual(calls, 0)

    @staticmethod
    def headed_page(bottom_frame):
        """Calc boxes the headings; the paper ends inside column A, so there
        is no right frame and lo_cell_box finds no box
        (wrap-wide-default-font)."""
        printed = np.full((100, 190, 3), 255, dtype=np.uint8)
        printed[0] = printed[17] = 0
        printed[:, 0] = printed[:, 38] = 0
        printed[58, :39] = 0  # between row numbers 1 and 2
        printed[30:38, 45:145] = 0
        if bottom_frame:
            printed[-1] = 0
        else:
            printed[80:, 185:] = 0  # text to the page's last row
        return printed

    def align_headed(self, printed, ours):
        import compare

        ref = Image.new("RGB", (220, 280), "white")
        ref.paste(Image.fromarray(printed), (30, 40))
        with tempfile.TemporaryDirectory() as directory:
            rp, op = os.path.join(directory, "ref.png"), os.path.join(directory, "ours.png")
            ref.save(rp)
            ours.save(op)
            r, o, scale = compare.align("tables", rp, op)
        return np.asarray(r), np.asarray(o), scale

    def test_headed_reference_cut_by_the_paper_compares_cells_to_its_edge(self):
        # The page's cells run from inside its heading frame to the paper's
        # edge; ours, from our header bands, are cut where the rows' scale
        # puts that edge: not the whole wide column squeezed onto the page.
        printed = self.headed_page(bottom_frame=True)
        ours = Image.new("RGB", (40 + 300, 20 + 81), "white")
        ours.paste((240, 240, 240), (0, 0, ours.width, 20))
        ours.paste((240, 240, 240), (0, 0, 40, ours.height))
        ours.paste((0, 0, 0), (46, 32, 146, 40))
        r, o, scale = self.align_headed(printed, ours)
        np.testing.assert_array_equal(r[8:-8, 8:-8], printed[18:99, 39:190])
        np.testing.assert_array_equal(o[8:-8, 8:-8], np.asarray(ours)[20:101, 40:191])
        self.assertEqual(scale, 1.0)

    def test_headed_reference_cut_above_its_frame_keeps_its_old_path(self):
        # The page also ends above the frame's bottom: no third rule across
        # to close its cells, so both keep their headings, the whole
        # capture on the page.
        printed = self.headed_page(bottom_frame=False)
        ours = Image.new("RGB", (340, 117), "white")
        ours.paste((240, 240, 240), (0, 0, 340, 20))
        ours.paste((240, 240, 240), (0, 0, 40, 117))
        ours.paste((0, 0, 0), (45, 33, 145, 41))
        r, o, scale = self.align_headed(printed, ours)
        whole = np.asarray(ours.resize((190, 100), Image.LANCZOS))
        np.testing.assert_array_equal(o[8:-8, 8:-8], whole)
        np.testing.assert_array_equal(r[8:-8, 8:-8], printed)
        self.assertAlmostEqual(scale, (340 / 190 + 117 / 100) / 2)

if __name__ == "__main__":
    unittest.main()
