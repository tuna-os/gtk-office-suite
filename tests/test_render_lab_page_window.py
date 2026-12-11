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
