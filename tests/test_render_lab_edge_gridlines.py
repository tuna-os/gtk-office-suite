"""Which edges of a paged Tables capture are gridlines and which the viewport cut (#3208)."""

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

HEADER_W, HEADER_H = 40, 20
WIDTH, HEIGHT = 120, 80


@unittest.skipIf(np is None, "numpy and Pillow are the render lab's")
class EdgeGridlinesTest(unittest.TestCase):
    def aligned(self, lines=(), fills=()):
        """`align` on a page without printed headings, and our capture of it.

        On each edge in `lines` the capture ends at the gridline of its last
        column or row; on each in `fills`, 10 px inside a fill. Any other edge
        is where the cells end, so that a fill or line spans the whole edge."""
        import compare

        cells = np.full((HEIGHT, WIDTH, 3), 255, dtype=np.uint8)
        cells[10:18, 10:35] = 0
        cells[40:48, 10:25] = 0
        cells[40:48, 50:85] = 0
        # Two colours, so that white stays the commonest: the background.
        if "right" in fills:
            cells[:, 90:] = (255, 230, 120)
        if "bottom" in fills:
            cells[60:, :] = (150, 220, 150)
        # Clear of the 60 px bands where strip_page_furniture looks for a
        # printed header and footer.
        ref = Image.new("RGB", (220, 280), "white")
        ref.paste(Image.fromarray(cells), (30, 100))

        def extent(size, edge):
            return size + (1 if edge in lines else -10 if edge in fills else 0)

        ours = Image.new("RGB", (HEADER_W + extent(WIDTH, "right"), HEADER_H + extent(HEIGHT, "bottom")), "white")
        ours.paste((240, 240, 240), (0, 0, ours.width, HEADER_H))
        ours.paste((240, 240, 240), (0, 0, HEADER_W, ours.height))
        ours.paste(Image.fromarray(cells), (HEADER_W, HEADER_H))
        if "right" in lines:
            ours.paste((223, 223, 223), (ours.width - 1, HEADER_H, ours.width, ours.height))
        if "bottom" in lines:
            ours.paste((223, 223, 223), (HEADER_W, ours.height - 1, ours.width, ours.height))
        with tempfile.TemporaryDirectory() as directory:
            rp, op = os.path.join(directory, "ref.png"), os.path.join(directory, "ours.png")
            ref.save(rp)
            ours.save(op)
            return compare.align("tables", rp, op)

    def test_a_gridline_on_either_or_both_edges_is_not_a_cut(self):
        for lines in (("right",), ("bottom",), ("right", "bottom")):
            with self.subTest(lines=lines):
                ref, ours, scale = self.aligned(lines=lines)
                self.assertEqual(scale, 1)
                np.testing.assert_array_equal(np.asarray(ref), np.asarray(ours))

    def test_a_viewport_ending_inside_a_fill_is_a_cut(self):
        # Its last column or row is all ink too, but so is the one before it.
        for fills, lines in (
            (("right",), ()),
            (("bottom",), ()),
            (("right", "bottom"), ()),
            (("right",), ("bottom",)),
            (("bottom",), ("right",)),
        ):
            with self.subTest(fills=fills, lines=lines):
                _, _, scale = self.aligned(lines=lines, fills=fills)
                self.assertGreater(scale, 1.1)


if __name__ == "__main__":
    unittest.main()
