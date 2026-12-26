"""A ruled sheet printed without headings, cut at the paper's edge (#3120)."""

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


if __name__ == "__main__":
    unittest.main()
