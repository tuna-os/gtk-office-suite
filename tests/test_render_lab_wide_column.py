"""The SFI26 reduction keeps the oversized column and print settings."""

import importlib.util
from pathlib import Path

import pytest

pytest.importorskip("PIL")
openpyxl = pytest.importorskip("openpyxl")

ROOT = Path(__file__).resolve().parents[1]


def _load_module(name, rel_path):
    spec = importlib.util.spec_from_file_location(name, ROOT / rel_path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def test_wide_column_fixture_is_a_single_oversized_unheaded_sheet(tmp_path):
    fixtures = _load_module("render_fixtures", "tools/render-lab/fixtures.py")
    fixtures.OUT = str(tmp_path)
    fixtures.tables()

    entry = next(e for e in fixtures.MANIFEST if e["feature"] == "wide-column-no-headings")
    assert entry["app"] == "tables"
    assert entry["file"] == "tables/wide-column-no-headings.xlsx"
    workbook = openpyxl.load_workbook(tmp_path / entry["file"])
    assert len(workbook.worksheets) == 1
    sheet = workbook.active
    assert sheet.column_dimensions["A"].width == 200
    assert sheet.print_options.headings is False
    assert sheet.print_options.gridLines is False
    assert (sheet.max_row, sheet.max_column) == (20, 1)
    assert all(len(sheet.cell(row, 1).value) > 120 for row in range(1, 21))
    assert all(sheet.cell(row, 1).font.name == "Liberation Sans" for row in range(1, 21))


def test_align_clips_wide_unheaded_sheet_to_shared_width_and_vertical_scale(tmp_path):
    import numpy as np
    from PIL import Image

    compare = _load_module("render_compare", "tools/render-lab/compare.py")

    # Build a synthetic unheaded wide-column pair:
    # - LibreOffice reference (794x1123) has text lines starting at (68, 80)
    #   and running to the right edge of the page (x=793, width=726, height=400).
    # - Our capture (1100x430) has screen headers (40px wide, 20px tall) and
    #   the same text lines starting at (40, 26) and running to the right edge
    #   of the viewport (x=1099, width=1060, height=400).
    ref_img = np.full((1123, 794, 3), 255, dtype=np.uint8)
    ours_img = np.full((430, 1100, 3), 255, dtype=np.uint8)
    ours_img[:20, :] = 242
    ours_img[:, :40] = 242

    for row in range(10):
        y_ref = 80 + row * 40
        y_ours = 26 + row * 40
        for col_block in range(0, 1050, 25):
            x_end_ours = min(1100, 40 + col_block + 15)
            ours_img[y_ours : y_ours + 12, 40 + col_block : x_end_ours] = 20
            if 68 + col_block < 794:
                x_end_ref = min(794, 68 + col_block + 15)
                ref_img[y_ref : y_ref + 12, 68 + col_block : x_end_ref] = 20
        # Ensure ink reaches within 4px of the right edge on both sides.
        ref_img[y_ref : y_ref + 12, 791:794] = 20
        ours_img[y_ours : y_ours + 12, 1097:1100] = 20

    ref_path = tmp_path / "lo-1.png"
    ours_path = tmp_path / "A-1.png"
    Image.fromarray(ref_img).save(ref_path)
    Image.fromarray(ours_img).save(ours_path)

    ref_aligned, ours_aligned, scale = compare.align("tables", str(ref_path), str(ours_path))
    assert abs(scale - 1.0) <= 0.02
    assert ref_aligned.size == ours_aligned.size
    assert compare.ssim(ref_aligned, ours_aligned) >= 0.95


def test_align_preserves_unclipped_or_ruled_sheets(tmp_path):
    import numpy as np
    from PIL import Image

    compare = _load_module("render_compare", "tools/render-lab/compare.py")

    # When the capture is not horizontally clipped at the viewport edge,
    # align() preserves its full width ratio.
    ref_img = np.full((300, 794, 3), 255, dtype=np.uint8)
    ref_img[40:120, 68:368] = 20
    ours_img = np.full((140, 500, 3), 255, dtype=np.uint8)
    ours_img[:20, :] = 242
    ours_img[:, :40] = 242
    ours_img[25:105, 45:345] = 20

    ref_path = tmp_path / "lo-unclipped.png"
    ours_path = tmp_path / "A-unclipped.png"
    Image.fromarray(ref_img).save(ref_path)
    Image.fromarray(ours_img).save(ours_path)

    _, _, scale = compare.align("tables", str(ref_path), str(ours_path))
    expected_scale = (500 / 300 + 140 / 80) / 2
    assert abs(scale - expected_scale) < 1e-6


def test_align_cuts_our_whole_column_where_the_page_cut_it(tmp_path):
    """A column wider than the paper prints cut at the page's right edge;
    our capture holds all of it (#1949). Ours is cut where the rows' height
    puts that edge, not resampled whole onto the page."""
    import numpy as np
    from PIL import Image

    compare = _load_module("render_compare", "tools/render-lab/compare.py")

    # The page: a filled bar from the margin to the paper's edge, a word above
    # it at the right and one below at the left. Ours, at 0.9 of its
    # size: the same, the bar running on 300 px past where the page ends.
    ref_img = np.full((1123, 794, 3), 255, dtype=np.uint8)
    ref_img[100:120, 700:790] = 20
    ref_img[160:190, 72:794] = (245, 208, 169)
    ref_img[200:212, 90:200] = 20
    k = 0.9
    w = int(round((794 - 72) * k))
    ours_img = np.full((260, 40 + w + 300, 3), 255, dtype=np.uint8)
    ours_img[:20, :] = 242
    ours_img[:, :40] = 242
    x = lambda px: 40 + int(round((px - 72) * k))
    y = lambda py: 20 + 10 + int(round((py - 100) * k))
    ours_img[y(100) : y(120), x(700) : x(790)] = 20
    ours_img[y(160) : y(190), 40 : 40 + w + 300] = (245, 208, 169)
    ours_img[y(200) : y(212), x(90) : x(200)] = 20

    ref_path = tmp_path / "lo-cut.png"
    ours_path = tmp_path / "A-cut.png"
    Image.fromarray(ref_img).save(ref_path)
    Image.fromarray(ours_img).save(ours_path)

    ref_aligned, ours_aligned, scale = compare.align("tables", str(ref_path), str(ours_path))
    assert abs(scale - k) < 0.02, scale
    assert compare.ssim(ref_aligned, ours_aligned) >= 0.9


def test_align_starts_both_at_the_filled_cell_when_both_reach_the_edge(tmp_path):
    """#1949 again: our whole column is about as wide as a screen and its
    right-aligned heading touches our capture's right edge, so both sides
    look clipped. LibreOffice's box starts at the filled band's left edge;
    ours must too, not at the first dark text inside the band, or every
    word is off by the band's indent."""
    import numpy as np
    from PIL import Image

    compare = _load_module("render_compare", "tools/render-lab/compare.py")

    # The page: a heading at the paper's right edge, a filled band from the
    # margin to the edge, and an indented line below it.
    ref_img = np.full((1123, 794, 3), 255, dtype=np.uint8)
    ref_img[100:115, 720:794] = 20
    ref_img[160:190, 72:794] = (245, 208, 169)
    ref_img[170:180, 360:500] = 20
    ref_img[200:212, 93:220] = 20
    # Ours, same size: the band's column runs on past the page to 986 px,
    # with the heading right-aligned at its end and the lines as above.
    ours_img = np.full((156, 986, 3), 255, dtype=np.uint8)
    ours_img[:20, :] = 242
    ours_img[:, :40] = 242

    def y(py):
        return 20 + 10 + (py - 100)

    def x(px):
        return 40 + (px - 72)

    ours_img[y(100) : y(115), 900:986] = 20
    ours_img[y(160) : y(190), 40:986] = (245, 208, 169)
    ours_img[y(170) : y(180), x(360) : x(500)] = 20
    ours_img[y(200) : y(212), x(93) : x(220)] = 20

    ref_path = tmp_path / "lo-edge.png"
    ours_path = tmp_path / "A-edge.png"
    Image.fromarray(ref_img).save(ref_path)
    Image.fromarray(ours_img).save(ours_path)

    ref_aligned, ours_aligned, scale = compare.align("tables", str(ref_path), str(ours_path))
    assert abs(scale - 1.0) < 0.02, scale

    def dark(im):
        return np.nonzero((np.asarray(im.convert("L")) < 128).any(axis=0))[0]

    assert abs(int(dark(ref_aligned).min()) - int(dark(ours_aligned).min())) <= 2
    assert compare.ssim(ref_aligned, ours_aligned) >= 0.9


def test_align_ignores_ink_past_the_compared_width_for_the_height(tmp_path):
    """Both sides reach the edge, and our capture takes in the columns text
    overflows into (#1620), past where the page is cut. Ink there is never
    compared, so it must not set our height: a descender past the page's edge
    squeezed planning-inspectorate's whole page by 1% (SSIM 0.85 to 0.73)."""
    import numpy as np
    from PIL import Image

    compare = _load_module("render_compare", "tools/render-lab/compare.py")

    # The page: lines from the margin to the paper's edge. Ours, same size:
    # the same lines running on to 1100 px, and one mark past the page that
    # hangs 6 px below the last line.
    ref_img = np.full((1123, 794, 3), 255, dtype=np.uint8)
    ours_img = np.full((250, 1100, 3), 255, dtype=np.uint8)
    ours_img[:20, :] = 242
    ours_img[:, :40] = 242
    for row in range(5):
        for x in range(0, 1060, 25):
            ours_img[26 + row * 40 : 38 + row * 40, 40 + x : 55 + x] = 20
            if 68 + x < 794:
                ref_img[80 + row * 40 : 92 + row * 40, 68 + x : min(794, 83 + x)] = 20
        ref_img[80 + row * 40 : 92 + row * 40, 791:794] = 20
        ours_img[26 + row * 40 : 38 + row * 40, 1097:1100] = 20
    ours_img[198:204, 900:910] = 20

    ref_path = tmp_path / "lo-overflow.png"
    ours_path = tmp_path / "A-overflow.png"
    Image.fromarray(ref_img).save(ref_path)
    Image.fromarray(ours_img).save(ours_path)

    ref_aligned, ours_aligned, scale = compare.align("tables", str(ref_path), str(ours_path))
    assert scale == 1.0
    assert compare.ssim(ref_aligned, ours_aligned) >= 0.99
