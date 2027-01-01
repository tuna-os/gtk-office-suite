"""A fully ruled page printed without headings, captured page for page (#2922)."""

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


def grid():
    """Two columns and two rows, every cell ruled, as Schedule of musts
    prints them: both first bands far larger than a heading box."""
    a = np.full((200, 400, 3), 255, dtype=np.uint8)
    for y in (0, 100, 199):
        a[y] = 0
    for x in (0, 90, 399):
        a[:, x] = 0
    a[40:48, 10:70] = 0
    a[40:48, 100:300] = 0
    a[140:148, 100:250] = 0
    return a


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class UnheadedGridTest(unittest.TestCase):
    def test_a_page_of_the_grid_keeps_its_first_row_and_column(self):
        import compare

        ref = Image.new("RGB", (600, 400), "white")
        ref.paste(Image.fromarray(grid()), (60, 70))
        # Our page: the screen's headings, then the same cells.
        ours = Image.new("RGB", (440, 220), (240, 240, 240))
        ours.paste(Image.fromarray(grid()), (40, 20))
        with tempfile.TemporaryDirectory() as directory:
            rp, op = os.path.join(directory, "ref.png"), os.path.join(directory, "ours.png")
            ref.save(rp)
            ours.save(op)
            r, o, scale = compare.align("tables", rp, op, page_window=True)
        np.testing.assert_array_equal(np.asarray(r), np.asarray(o))
        np.testing.assert_array_equal(np.asarray(r)[8:-8, 8:-8], grid())
        self.assertEqual(scale, 1.0)

    def test_calcs_heading_boxes_are_still_headings(self):
        import compare

        page = np.full((100, 200, 3), 255, dtype=np.uint8)
        for y in (0, 17, 99):
            page[y] = 0
        for x in (0, 38, 199):
            page[:, x] = 0
        self.assertFalse(compare.unheaded_grid(Image.fromarray(page)))
        self.assertTrue(compare.unheaded_grid(Image.fromarray(grid())))


if __name__ == "__main__":
    unittest.main()
