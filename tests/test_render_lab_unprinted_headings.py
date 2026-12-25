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
    def aligned(self, factor=1, moved=False, ruled=False, clipped=False, edged=False):
        import compare

        cells = np.full((80, 120, 3), 255, dtype=np.uint8)
        cells[10:18, 10:35] = 0
        cells[40:48, 10:25] = 0
        cells[40:48, 50:85] = 0
        if ruled:
            cells[20:70, 5] = 0
        if clipped:
            cells[79, 10:35] = 0
        # Clear of the 60 px bands where strip_page_furniture looks for a
        # printed header and footer: a row of cells there reads as one.
        ref = Image.new("RGB", (220, 280), "white")
        ref.paste(Image.fromarray(cells), (30, 100))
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
        if edged:
            # A paged capture ending at its last column's gridline.
            ours = ours.crop((0, 0, 40 + cells.width + 1, ours.height))
            ours.paste((223, 223, 223), (ours.width - 1, 20, ours.width, ours.height))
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

    def test_headed_sheet_returns_cell_box(self):
        import compare

        ref = np.full((120, 220, 3), 255, dtype=np.uint8)
        for y in (10, 27, 110):
            ref[y, 10:211] = 0
        for x in (10, 48, 130, 210):
            ref[10:111, x] = 0
        self.assertEqual(compare.lo_cell_box(Image.fromarray(ref)), (49, 28, 210, 110))

    def test_unheaded_bordered_table_is_not_treated_as_heading_box(self):
        import compare

        ref = np.full((180, 260, 3), 255, dtype=np.uint8)
        for y in (10, 48, 80, 140):
            ref[y, 10:251] = 0
        for x in (10, 100, 180, 250):
            ref[10:141, x] = 0
        # Row 1 Col A also holds title ink, unlike Calc's blank corner box.
        ref[18:36, 20:80] = 0
        self.assertIsNone(compare.lo_cell_box(Image.fromarray(ref)))

    def test_a_gridline_at_our_edge_is_not_a_clipped_viewport(self):
        # paginated-ods-header-margin: the capture ends at column B's
        # gridline, which had made the page look cut and squeezed our
        # headings into it (scale 1.30).
        ref, ours, scale = self.aligned(edged=True)
        self.assertEqual(scale, 1)
        np.testing.assert_array_equal(np.asarray(ref), np.asarray(ours))
