"""compare.window_to_page cuts a Tables capture to the printed page it is
scored against, placed by the words both sides read."""

import importlib.util
from pathlib import Path

import pytest

pytest.importorskip("numpy")
Image = pytest.importorskip("PIL.Image")

ROOT = Path(__file__).resolve().parents[1]


def _compare():
    spec = importlib.util.spec_from_file_location("render_compare", ROOT / "tools/render-lab/compare.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def test_capture_holding_more_than_the_page_is_cut_to_it(monkeypatch):
    compare = _compare()
    ref = Image.new("RGB", (100, 400), "white")
    ours = Image.new("RGB", (600, 900), "white")
    # The page sits at (10, 20) in ours, drawn 1.05x as large.
    monkeypatch.setattr(compare, "page_in_capture", lambda r, o: (10, 20, 115, 440, 1.05))
    _, cut, scale = compare.window_to_page(ref, ours, 4.2)
    assert cut.size == (105, 420)
    assert scale == pytest.approx(1.05)


def test_a_page_running_past_the_capture_is_not_stretched_onto_it(monkeypatch):
    """ewco-claim-form: our capture is wider than the page but stops at the
    screen's height, short of the page's last rows. The window keeps the
    page's size, the part our capture lacks blank, so our rows stay where
    they are instead of being stretched down the page."""
    compare = _compare()
    ref = Image.new("RGB", (745, 995), "white")
    ours = Image.new("RGB", (1060, 748), "white")
    ours.paste((0, 0, 0), (100, 700, 200, 710))
    monkeypatch.setattr(compare, "page_in_capture", lambda r, o: (1, 27, 746, 1022, 1.0))
    _, cut, scale = compare.window_to_page(ref, ours, 1.2)
    assert cut.size == (745, 995)
    assert scale == pytest.approx(1.0)
    assert cut.getpixel((150, 700 - 27 + 5)) == (0, 0, 0), "a row stays at its own height"
    assert cut.getpixel((150, 900)) == (255, 255, 255), "past our capture is blank"


def test_capture_no_larger_than_the_page_is_scored_whole(monkeypatch):
    compare = _compare()
    ref = Image.new("RGB", (500, 400), "white")
    ours = Image.new("RGB", (540, 420), "white")
    monkeypatch.setattr(compare, "page_in_capture", lambda r, o: (0, 0, 520, 410, 1.03))
    _, same, scale = compare.window_to_page(ref, ours, 1.04)
    assert same is ours and scale == 1.04


def test_a_slightly_larger_capture_is_cut_when_the_page_is_our_size(monkeypatch):
    """14% more columns than the page, the words placing it at our own
    size: the extra columns are cut, not read as a grid 11% too big
    (tables/wide-unheaded-deep-sea-stock)."""
    compare = _compare()
    ref = Image.new("RGB", (960, 374), "white")
    ours = Image.new("RGB", (1100, 401), "white")
    monkeypatch.setattr(compare, "page_in_capture", lambda r, o: (40, 25, 1001, 399, 1.0007))
    _, cut, scale = compare.window_to_page(ref, ours, 1.108)
    assert cut.size == (961, 374)
    assert scale == pytest.approx(1.0007)


def test_a_slightly_larger_capture_is_whole_when_the_pairing_disagrees(monkeypatch):
    """The same overflow, but the words put the page at half again our
    size: that pairing is not trusted with a small cut."""
    compare = _compare()
    ref = Image.new("RGB", (600, 260), "white")
    ours = Image.new("RGB", (1000, 430), "white")
    monkeypatch.setattr(compare, "page_in_capture", lambda r, o: (0, 0, 900, 390, 1.5))
    _, same, scale = compare.window_to_page(ref, ours, 1.1)
    assert same is ours and scale == 1.1


def test_without_paired_words_the_capture_is_scored_whole(monkeypatch):
    compare = _compare()
    ref = Image.new("RGB", (100, 100), "white")
    ours = Image.new("RGB", (900, 900), "white")
    monkeypatch.setattr(compare, "page_in_capture", lambda r, o: None)
    _, same, scale = compare.window_to_page(ref, ours, 9.0)
    assert same is ours and scale == 9.0


def test_unpaired_long_sheet_is_trimmed_to_the_first_page_rows():
    compare = _compare()
    ref = Image.new("RGB", (100, 500), "white")  # page 1: 50 rows
    ours = Image.new("RGB", (130, 950), "white")  # 73 rows, same pitch
    cut, scale = compare.trim_to_page_rows(ref, ours, 1.5)
    assert cut.size == (130, 650)
    assert scale == pytest.approx(1.3)


def test_matching_capture_is_not_trimmed():
    compare = _compare()
    ref = Image.new("RGB", (100, 500), "white")
    ours = Image.new("RGB", (100, 520), "white")
    cut, scale = compare.trim_to_page_rows(ref, ours, 1.0)
    assert cut is ours and scale == 1.0


def _w(text, x, y, box=None):
    return (text, x, y, ("1", "1", "1"), box or (x - 10, y - 5, 20, 10))


def test_word_touching_its_neighbour_still_pairs_with_the_page(monkeypatch):
    """A right-aligned date abutting the next column reads as one token on
    screen; its page word pairs with the part of that token (#1948)."""
    compare = _compare()
    ref = [_w("date", 50, 10), _w("4122026", 60, 40)]
    ours = [_w("date", 150, 12), _w("4122026it", 100, 44, (60, 39, 90, 10)), _w("insolvency", 30, 44)]
    pairs = compare.pair_words(ref, ours)
    assert ((50, 10), (150, 12)) in pairs
    (_, (ox, oy)) = [p for p in pairs if p[0] == (60, 40)][0]
    assert oy == 44
    assert 60 < ox < 60 + 90 * 7 / 9  # inside the part of the token holding the date


def test_ambiguous_partial_match_is_not_paired():
    compare = _compare()
    ref = [_w("4122026", 60, 40)]
    ours = [_w("4122026it", 100, 44), _w("4122026run", 100, 64)]
    assert compare.pair_words(ref, ours) == []


def _page_with_ink_edges(w, h):
    """A printed page cropped to its ink: ink touches all four edges."""
    ref = Image.new("RGB", (w, h), "white")
    ref.paste((0, 0, 0), (0, 0, 8, 6))
    ref.paste((0, 0, 0), (w - 8, h - 6, w, h))
    return ref


def _screen(size, text_box):
    """A screen capture with grey heading bands 40 px wide and 20 px tall,
    and `text_box` filled with letters: 4x2 px blocks 2 px apart in lines 6
    px apart, the last letter and line ending on the box's edges."""
    ours = Image.new("RGB", size, "white")
    ours.paste((243, 243, 243), (0, 0, size[0], 20))
    ours.paste((243, 243, 243), (0, 0, 40, size[1]))
    _letters(ours, text_box)
    return ours


def _letters(img, box):
    x0, y0, x1, y1 = box
    for y in [*range(y0, y1 - 2, 6), y1 - 2]:
        for x in [*range(x0, x1 - 4, 6), x1 - 4]:
            img.paste((0, 0, 0), (x, y, x + 4, y + 2))


def test_the_window_edges_meet_our_ink(monkeypatch):
    """ukhsa's browser capture: the words placed the window 5 px inside
    column A, cutting the first glyph off every word there, and its rows,
    3% shorter on screen than printed, ran past the bottom edge. Each edge
    moves to where our ink starts or ends, as the page's does."""
    compare = _compare()
    ref = _page_with_ink_edges(477, 508)
    ours = _screen((1100, 522), (41, 25, 518, 517))
    _letters(ours, (600, 25, 700, 517))  # the next column, past the page
    monkeypatch.setattr(compare, "page_in_capture", lambda r, o: (45.7, 22.6, 513.4, 520.7, 0.98))
    _, cut, scale = compare.window_to_page(ref, ours, 2.3)
    assert cut.size == (518 - 41, 517 - 25)
    assert scale == pytest.approx(0.98)
    assert cut.getpixel((0, 0)) == (0, 0, 0), "the window starts at our first text"


def test_a_gap_between_letters_is_not_an_edge(monkeypatch):
    """Near a column's end only its longest heading reaches; the 2 px between
    two of its letters is not where our ink ends."""
    compare = _compare()
    ref = _page_with_ink_edges(477, 508)
    ours = _screen((1100, 522), (41, 25, 509, 517))
    ours.paste((0, 0, 0), (511, 25, 518, 28))  # the heading's last letter
    monkeypatch.setattr(compare, "page_in_capture", lambda r, o: (45, 25, 513.4, 517, 1.0))
    _, cut, _ = compare.window_to_page(ref, ours, 2.3)
    assert cut.size[0] == 518 - 41


def test_a_rule_or_the_heading_band_is_not_an_edge(monkeypatch):
    """A gridline inked down the whole window is not text the page starts
    at, and the window never moves into our row headings."""
    compare = _compare()
    ref = _page_with_ink_edges(477, 508)
    ours = _screen((1100, 522), (46, 25, 518, 517))
    ours.paste((0, 0, 0), (42, 20, 43, 522))  # a rule down the window
    monkeypatch.setattr(compare, "page_in_capture", lambda r, o: (42.0, 25, 513.4, 517, 1.0))
    _, cut, _ = compare.window_to_page(ref, ours, 2.3)
    assert cut.size[0] == 518 - 46


def test_one_edge_off_alone_keeps_the_words_placement(monkeypatch):
    """Our first ink past one edge need not be what the page's first ink
    is, and moving that edge alone would stretch the whole window: only
    both edges of an axis off show a grid sized differently on it."""
    compare = _compare()
    ref = _page_with_ink_edges(477, 508)
    ours = _screen((1100, 522), (41, 25, 518, 517))
    monkeypatch.setattr(compare, "page_in_capture", lambda r, o: (45.7, 25, 518, 517, 1.0))
    _, cut, _ = compare.window_to_page(ref, ours, 2.3)
    assert cut.size == (518 - 46, 517 - 25)


def test_a_page_not_starting_at_ink_keeps_the_words_placement(monkeypatch):
    """A page cropped to a frame or a margin has no ink on its edge to meet."""
    compare = _compare()
    ref = Image.new("RGB", (477, 508), "white")
    ref.paste((0, 0, 0), (100, 100, 200, 200))
    ours = _screen((1100, 522), (41, 25, 518, 517))
    monkeypatch.setattr(compare, "page_in_capture", lambda r, o: (45.7, 22.6, 513.4, 520.7, 0.98))
    _, cut, _ = compare.window_to_page(ref, ours, 2.3)
    assert cut.size == (513 - 46, 521 - 23)


def test_a_page_edged_by_a_gridline_keeps_the_words_placement(monkeypatch):
    """A printed gridline on the page's edge is ink, but not text our
    window should start at."""
    compare = _compare()
    ref = Image.new("RGB", (477, 508), "white")
    ref.paste((0, 0, 0), (0, 0, 1, 508))
    _letters(ref, (10, 10, 400, 400))
    ours = _screen((1100, 522), (41, 25, 518, 517))
    monkeypatch.setattr(compare, "page_in_capture", lambda r, o: (45.7, 22.6, 513.4, 520.7, 0.98))
    _, cut, _ = compare.window_to_page(ref, ours, 2.3)
    assert cut.size == (513 - 46, 521 - 23)


def _rows(img, x0, x1, tops):
    """A line of letters (2 px tall) at each y in `tops`, from x0 to x1."""
    for y in tops:
        for x in range(x0, x1 - 4, 6):
            img.paste((0, 0, 0), (x, y, x + 4, y + 2))


def test_rows_past_the_page_are_cut_however_few(monkeypatch):
    """paginated-ods-header-margin: the page prints rows 1-48 and our grid
    shows 50, 4% more, under the same-size overflow. The two whole rows
    below the window are cells the page does not show, so they are cut
    rather than squeezed onto it (Tier B SSIM 0.47 -> 0.98)."""
    compare = _compare()
    ref = Image.new("RGB", (200, 480), "white")
    ours = Image.new("RGB", (200, 500), "white")
    _rows(ours, 0, 200, range(4, 500, 10))
    monkeypatch.setattr(compare, "page_in_capture", lambda r, o: (0, 0, 200, 480, 1.0))
    monkeypatch.setattr(compare, "snap_window_to_ink", lambda r, o, found: found)
    _, cut, scale = compare.window_to_page(ref, ours, 1.04)
    assert cut.size == (200, 480)
    assert scale == pytest.approx(1.0)


def test_a_last_row_the_window_cuts_through_is_not_past_it(monkeypatch):
    """otsi-annual-review: our rows are 2% taller, so the window, placed at
    our size, ends inside the last row. That row is the page's own, so the
    capture is scored whole as before."""
    compare = _compare()
    ref = Image.new("RGB", (200, 480), "white")
    ours = Image.new("RGB", (200, 492), "white")
    _rows(ours, 0, 200, range(4, 480, 10))
    ours.paste((0, 0, 0), (0, 476, 196, 486))
    monkeypatch.setattr(compare, "page_in_capture", lambda r, o: (0, 0, 200, 480, 1.0))
    monkeypatch.setattr(compare, "snap_window_to_ink", lambda r, o, found: found)
    _, same, scale = compare.window_to_page(ref, ours, 1.025)
    assert same is ours and scale == 1.025
