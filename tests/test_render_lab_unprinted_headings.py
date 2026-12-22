"""Published spreadsheets may omit printed headings (#1348)."""

import os
import sys
import tempfile
import unittest

try:
    import numpy as np
    from PIL import Image
except ImportError:
    np = None

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "tools", "render-lab"))


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class UnprintedHeadingsTest(unittest.TestCase):
    def aligned(self, factor=1, moved=False, ruled=False, clipped=False):
        import compare

        cells = np.full((80, 120, 3), 255, dtype=np.uint8)
        cells[10:18, 10:35] = 0
        cells[40:48, 10:25] = 0
        cells[40:48, 50:85] = 0
        if ruled:
            cells[20:70, 5] = 0
        if clipped:
            cells[79, 10:35] = 0
        ref = Image.new("RGB", (220, 180), "white")
        ref.paste(Image.fromarray(cells), (30, 40))
        if moved:
            cells[40:48, 50:85] = 255
            cells[55:63, 50:85] = 0
        cells = Image.fromarray(cells).resize((120 * factor, 80 * factor), Image.Resampling.NEAREST)
        ours = Image.new("RGB", (180 * factor + 40, 110 * factor + 20), "white")
        ours.paste((240, 240, 240), (0, 0, ours.width, 20))
        ours.paste((240, 240, 240), (0, 0, 40, ours.height))
        ours.paste(cells, (40, 20))
        if clipped:
            ours = ours.crop((0, 0, ours.width, 20 + cells.height))
        with tempfile.TemporaryDirectory() as directory:
            rp, op = os.path.join(directory, "ref.png"), os.path.join(directory, "ours.png")
            ref.save(rp)
            ours.save(op)
            return compare.align("tables", rp, op)

    def test_same_cells_ignore_screen_headers_and_unused_padding(self):
        ref, ours, scale = self.aligned()
        self.assertEqual(scale, 1)
        np.testing.assert_array_equal(np.asarray(ref), np.asarray(ours))

    def test_actual_scale_difference_is_still_measured(self):
        _, _, scale = self.aligned(factor=2)
        self.assertEqual(scale, 2)

    def test_internal_layout_difference_remains_visible(self):
        ref, ours, _ = self.aligned(moved=True)
        self.assertFalse(np.array_equal(np.asarray(ref), np.asarray(ours)))

    def test_partial_borders_keep_the_existing_alignment(self):
        # Two vertical rules cannot establish a printed heading frame.
        ref, ours, scale = self.aligned(ruled=True)
        self.assertGreater(scale, 1.1)

    def test_clipped_viewport_does_not_claim_corresponding_ink_boxes(self):
        ref, ours, scale = self.aligned(clipped=True)
        self.assertGreater(scale, 1.1)


# An unheaded sheet whose ink our viewport cuts at the right edge (#3232).
# A title wider than the window runs off our capture, while the printed
# page ends before it is cut. The rows are whole on both sides, so the
# comparison still leaves out our headings and the empty rows above the
# first ink, takes its scale from the rows' height, and cuts ours where the
# page ends.
@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class ViewportCutTitleTest(unittest.TestCase):
    def aligned(self, factor=1):
        import compare

        # The sheet: a title running past the window, then two rows of text.
        sheet = np.full((90, 260, 3), 255, dtype=np.uint8)
        # Glyph-sized blocks, not a solid bar, which would read as a rule.
        for x in range(10, 260, 12):
            sheet[30:40, x : x + 8] = 0
        sheet[30:40, 256:260] = 0  # cut by the window mid-glyph
        sheet[55:62, 10:40] = 0
        sheet[55:62, 120:170] = 0
        sheet[75:82, 10:60] = 0
        # The printed page holds the first 200 px of it, the title cut by
        # the page's edge and not reaching the paper's.
        page = Image.new("RGB", (300, 400), "white")
        page.paste(Image.fromarray(sheet[:, :200]), (30, 120))
        # Ours: headings, the same sheet with eight empty rows above it
        # (the 30 px of white above the title), cut at the window's edge.
        cells = Image.fromarray(sheet).resize((260 * factor, 90 * factor), Image.Resampling.NEAREST)
        ours = Image.new("RGB", (40 + 260 * factor, 20 + 90 * factor + 40), "white")
        ours.paste((240, 240, 240), (0, 0, ours.width, 20))
        ours.paste((240, 240, 240), (0, 0, 40, ours.height))
        ours.paste(cells, (40, 20))
        with tempfile.TemporaryDirectory() as directory:
            rp, op = os.path.join(directory, "ref.png"), os.path.join(directory, "ours.png")
            page.save(rp)
            ours.save(op)
            return compare.align("tables", rp, op)

    def test_same_sheet_compares_equal_without_headings_or_empty_rows(self):
        ref, ours, scale = self.aligned()
        self.assertEqual(scale, 1)
        np.testing.assert_array_equal(np.asarray(ref), np.asarray(ours))

    def test_a_real_scale_difference_is_still_measured(self):
        _, _, scale = self.aligned(factor=2)
        self.assertEqual(scale, 2)

