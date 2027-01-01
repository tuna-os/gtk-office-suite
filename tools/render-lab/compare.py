#!/usr/bin/env python3
"""Compare our captures against LibreOffice's rendering of the same fixture
and write report.html + scorecard.json.

Layout expected under <out>/<app>/<feature>/:
    lo-<n>.png        LibreOffice reference, page/slide n (lo_render.py)
    A-<n>.png         Tier A: in-app offscreen render
    B-<n>.png         Tier B: Broadway, screenshotted by headless Chromium
    X-<n>.png         Tier X: Xvfb capture
    C-<n>.png         Tier C: VM capture

Metrics per page (see docs/RENDER-PARITY-ROADMAP.md, "Metrics"):
    ink        our non-background pixels / LibreOffice's (0 => not rendered)
    words      fraction of LibreOffice's OCR words found in ours
    lost_lines LibreOffice's text lines (3+ words) of which half or more
               are missing from ours
    scale      Tables only: our grid's size / LibreOffice's for the same cells
    disp_pt    median displacement of matched word centres, in points
    colors     fraction of LibreOffice's salient colours present in ours
    ssim       structural similarity, grayscale, 4x downsampled

Tier agreement (A vs B, not against LibreOffice): mean absolute grey-level
difference between what the app drew for itself (S-<n>.png where the app
writes an on-screen copy, else A-<n>.png) and what reached the browser
(B-<n>.png). Both come from the same app and the same window size, so they
should be near-identical; a disagreement means pixels were lost or moved
between GTK and a real client, which is its own bug class.

Print agreement (A vs PDF, Letters): the same measure between the on-screen
pages and the app's own PDF export of them, rasterised at 96 dpi (P-<n>.png,
made by capture.py from print.pdf), both box-averaged 4x so the two
rasterisers' antialiasing doesn't count. Paper and screen come from one layout,
so they should be near-identical; a different page count scores 255.
Reported in summary.json (`print_agreement`, `print_disagreements`); it
does not change verdicts.

Usage:
    compare.py <fixtures-dir> <out-dir> [--baseline scorecard.json] [--reuse-scores]

With --baseline, exits 1 if any fixture's verdict got worse (the ratchet).
"""

import argparse
import functools
import glob
import json
import os
import re
import shutil
import sys
from collections import Counter

import numpy as np
from PIL import Image, ImageOps

# Sibling modules: this file is also loaded by path (tests, export_compare).
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import score_cache
from capture import PAGED_DUMP
from compare_ocr import (  # noqa: F401  (re-exported: tests and export_compare use compare.<name>)
    LOST_LINE_MIN_WORDS,
    PX_TO_PT,
    blank_rules,
    invert_dark_fill,
    is_printed,
    join_matches,
    mark_printed,
    match_words,
    norm_word,
    ocr_crop_text,
    ocr_pass,
    ocr_words,
    printed_words,
    rescue_unread,
    same_glyphs,
    union_words,
)
from compare_pixels import (  # noqa: F401
    background,
    bridge,
    color_groups,
    color_presence,
    erase_keys,
    erase_rules,
    ink_mask,
    lo_cell_box,
    load,
    long_lines,
    longest_run,
    our_cell_origin,
    run_lengths,
    salient_colors,
    ssim,
)
from compare_report import TIER_AGREE, TIERS, VERDICT_RANK, annotation, fmt, ratchet, write_report  # noqa: F401
from edit_journeys import FEATURES  # noqa: E402
from parallel import ordered_map
from timing import timed

# Budgets. Deliberately explicit: moving one is a reviewed change.
RED_INK = 0.10  # we drew <10% of LibreOffice's ink: "not rendered"
RED_WORDS = 0.50
GREEN_WORDS = 0.90
GREEN_DISP_PT = 6.0
GREEN_COLORS = 0.90
GREEN_SSIM = 0.75
GREEN_SCALE = 0.10  # Tables: our grid within ±10% of LibreOffice's size
METRICS = ("ink", "words", "disp_pt", "colors", "ssim", "scale")
# How many of LibreOffice's printed pages a Tables sheet is matched against.
SHEET_CANDIDATES = 10
# The share of a printed page's words our opening sheet must hold for the
# page to be the sheet's own.
SHEET_CONTAINED = 0.5
# How many times the page's word overlap with our capture the stitched
# column strips must reach to stand in for it (compare.py, #1343).
STRIPS_WORD_GAIN = 2.0


def reference_words(lo_path, ref, app):
    """OCR reads of the reference page `ref` (rendered from `lo_path`),
    each marked with whether LibreOffice printed it (`mark_printed`)."""
    words = ocr_words(ref, app == "tables")
    return mark_printed(words, printed_words(os.path.splitext(lo_path)[0] + ".txt"))


# ── scoring ───────────────────────────────────────────────────────────────
# How much more of the sheet our capture must hold than LibreOffice's
# printed page shows before the page is cut out of it.
PAGE_WINDOW_OVERFLOW = 1.15
# A smaller overflow is cut too when the words place the page at our own
# size (within GREEN_SCALE): a capture holding 14% more columns than the
# page was scored whole, and its scale read the extra columns as a grid
# 11% too big (tables/wide-unheaded-deep-sea-stock, #2657). An unsure
# pairing (k far from 1) still needs the larger overflow.
PAGE_WINDOW_OVERFLOW_SAME_SIZE = 1.05
# Words both sides read once each, needed to place the page in ours.
PAGE_WINDOW_MIN_PAIRS = 4
PAGE_ROWS_SKEW = 1.15


def pair_words(ref_words, our_words):
    """Positions of words both sides read once: [((rx, ry), (ox, oy)), ...].

    A word counts when it is three letters or more and read exactly once on
    its side. On screen a right-aligned number can touch the next column's
    text, so OCR reads "4122026it" where LibreOffice's page has "4122026"
    (#1948). A reference word with no exact partner therefore pairs with the
    one token of ours that contains it once; its centre is estimated from
    the character offset inside that token's box."""

    def once(words):
        seen = Counter()
        found = {}
        for text, x, y, _line, box in words:
            if len(text) >= 3:
                seen[text] += 1
                found[text] = (x, y, box)
        return {t: v for t, v in found.items() if seen[t] == 1}

    r, o = once(ref_words), once(our_words)
    pairs = []
    for t, (rx, ry, _) in r.items():
        if t in o:
            pairs.append(((rx, ry), o[t][:2]))
            continue
        hits = [(s, v) for s, v in o.items() if t in s and s.count(t) == 1 and s not in r]
        if len(hits) == 1:
            s, (_, oy, (left, _top, w, _h)) = hits[0]
            mid = (s.index(t) + len(t) / 2) / len(s)
            pairs.append(((rx, ry), (left + w * mid, oy)))
    return pairs


def page_in_capture(ref, ours):
    """Where LibreOffice's printed page sits in our capture, from the words
    both read: (left, top, right, bottom, scale) in our pixels, or None.

    Each word read exactly once on each side (three letters or more) pairs
    the two. Their spread gives the scale between the renderings, the
    median offset then places the page's corners."""

    if not shutil.which("tesseract"):
        return None
    pairs = pair_words(
        ocr_pass(ref.convert("L"), 2, "11"), ocr_pass(ours.convert("L"), 2, "11")
    )
    if len(pairs) < PAGE_WINDOW_MIN_PAIRS:
        return None
    ratios = []
    for i, (ra, oa) in enumerate(pairs):
        for rb, ob in pairs[i + 1 :]:
            dr = np.hypot(rb[0] - ra[0], rb[1] - ra[1])
            if dr >= 20:
                ratios.append(np.hypot(ob[0] - oa[0], ob[1] - oa[1]) / dr)
    if not ratios:
        return None
    k = float(np.median(ratios))
    tx = float(np.median([oa[0] - k * ra[0] for ra, oa in pairs]))
    ty = float(np.median([oa[1] - k * ra[1] for ra, oa in pairs]))
    return tx, ty, tx + k * ref.width, ty + k * ref.height, k


# How far (our pixels) an edge of a page window placed from word offsets may
# move to meet the edge of our ink, as the page's own edges meet its ink.
WINDOW_SNAP_PX = 6
# Words place the window to within a pixel, more closely than an edge of
# antialiased ink does: a nearer edge is left where they put it.
WINDOW_SNAP_MIN_PX = 2
# Blank pixels beside an edge of ink: fewer is a gap between two letters,
# which near a column's end only one long heading may reach.
WINDOW_EDGE_GAP = 3


def snap_window_to_ink(ref, ours, found):
    """`found` (page_in_capture) with both edges of an axis moved to where
    our ink starts and ends, where the page's own edges are text.

    The words both read place the window with one scale for both axes, but
    a screen grid need not match the page in both: ukhsa's rows are 3%
    shorter on screen than printed while its columns match. The window cut
    5 px into column A, so every word there lost its first glyph ("JKHSA",
    ")5-08-2026"), and its rows drifted against the page's (words 0.89,
    SSIM 0.71, where the same render scored whole gets 1.00 and 0.96).

    A page cropped to its ink starts and ends with it. So when both edges
    of an axis are WINDOW_SNAP_MIN_PX to WINDOW_SNAP_PX off our nearest ink
    edges, both move there: the start of a run of inked columns (rows) for
    the left (top), its end for the right (bottom). Ink is counted over the
    whole window, with WINDOW_EDGE_GAP blank pixels beside an edge, so a
    gap between letters is not one; a line unbroken along half the window
    is a rule, not text; and no edge moves into our heading bands
    (our_cell_origin). One edge off alone is left as the words put it."""
    left, top, right, bottom, k = found
    ref_ink = ink_mask(np.asarray(ref))
    ink = ink_mask(np.asarray(ours))
    ox, oy = our_cell_origin(ours)

    def edges(band, axis):
        # Columns (axis=0) or rows (axis=1) holding ink that is not a rule,
        # with rules across the other way cleared first.
        band = band & ~(longest_run(band, 1 - axis) >= 0.5 * band.shape[1 - axis])[
            (slice(None), None) if axis == 0 else (None, slice(None))
        ]
        rule = longest_run(band, axis) >= 0.5 * band.shape[axis]
        text = band.any(axis=axis) & ~rule
        n = len(text)

        def clear(i, j):
            return not text[max(0, i) : max(0, min(n, j))].any()

        starts = [i for i in range(n) if text[i] and clear(i - WINDOW_EDGE_GAP, i)]
        ends = [i + 1 for i in range(n) if text[i] and clear(i + 1, i + 1 + WINDOW_EDGE_GAP)]
        return starts, ends

    def nearest(edge, candidates, floor):
        near = [c for c in candidates if c >= floor and abs(c - edge) <= WINDOW_SNAP_PX]
        best = min(near, key=lambda c: abs(c - edge)) if near else edge
        return float(best) if abs(best - edge) >= WINDOW_SNAP_MIN_PX else edge

    rows = slice(max(0, int(round(top))), max(0, int(round(bottom))))
    cols = slice(max(0, int(round(left))), max(0, int(round(right))))
    x_starts, x_ends = edges(ink[rows], 0)
    y_starts, y_ends = edges(ink[:, cols], 1)

    def axis(lo, hi, starts, ends, floor, page_starts, page_ends, size):
        # The page's own edges: text there, not a printed gridline or frame.
        new_lo = nearest(lo, starts, floor) if 0 in page_starts else lo
        new_hi = nearest(hi, ends, floor) if size in page_ends else hi
        # One edge off alone is no evidence the words misplaced the window:
        # our first ink there need not be what the page's first ink is, and
        # moving it stretches everything inside (supervising-panel-engineers
        # lost 0.05 SSIM). Both off, our grid is sized differently on this
        # axis than the words' scale says.
        return (new_lo, new_hi) if new_lo != lo and new_hi != hi else (lo, hi)

    left, right = axis(left, right, x_starts, x_ends, ox, *edges(ref_ink, 0), ref_ink.shape[1])
    top, bottom = axis(top, bottom, y_starts, y_ends, oy, *edges(ref_ink, 1), ref_ink.shape[0])
    return left, top, right, bottom, k


# Word boxes place a page window to within a pixel or two: tesseract's
# boxes follow each side's own glyph hinting (fruit-and-vegetable's page 1
# came out 1.8 px left and 1.4 px down of where its rules meet ours, the
# grid and text otherwise the same pixel for pixel: SSIM 0.90 registered,
# 0.73 as placed). So a windowed capture the words found the same size as the
# page (WINDOW_REFINE_MAX_SCALE) moves at most WINDOW_REFINE_PX whole
# pixels on each axis to where it is most like the page (ssim, on the
# padded images it scores, whose 4x binning moves with them):
# registration, which removes the words' placement error and no
# difference in what either side drew. Matching rules or dark pixels
# instead moved some windows off the words (unheaded-bordered-musts 0.98
# to 0.93): our rules need not sit where Calc's do against text.
WINDOW_REFINE_PX = 3
WINDOW_REFINE_MAX_SCALE = 0.01


def register(ref, ours):
    """`ours` (the size of `ref`) shifted by whole pixels, at most
    WINDOW_REFINE_PX on each axis, to where it is most like `ref` by
    `ssim`; unmoved unless a shift gains."""
    r = WINDOW_REFINE_PX

    def shifted(dx, dy):
        out = Image.new(ours.mode, ours.size, "white")
        out.paste(ours, (dx, dy))
        return out

    best = (ssim(ref, ours), 0, 0, 0)
    for dx in range(-r, r + 1):
        for dy in range(-r, r + 1):
            if dx or dy:
                best = max(best, (ssim(ref, shifted(dx, dy)), -abs(dx) - abs(dy), dx, dy))
    return shifted(best[2], best[3]) if best[2] or best[3] else ours


def text_past_window(ours, right, bottom):
    """Whether our capture shows a whole line (column) of cell text right
    of or below a page window: cells the printed page does not show.

    A ratio of sizes misses a page a row or two short of our capture:
    paginated-ods-header-margin prints rows 1-48 on page 1 and our grid
    shows all 50, 4% more, under PAGE_WINDOW_OVERFLOW_SAME_SIZE, so the
    50 rows were squeezed onto the page's 48 (Tier B SSIM 0.47). Text the
    window's edge cuts through is the page's own last line, drawn a little
    lower in ours (otsi-annual-review's rows are 2% taller), so a run of
    text starting at the edge does not count. Gridlines run on past the
    last cell, so lines unbroken along half the band are rules, not text."""
    ink = ink_mask(np.asarray(ours))

    def whole_line(band, axis):
        # Rows (axis=1) or columns (axis=0) of the band holding text.
        if not band.size:
            return False
        rules = (longest_run(band, 1) >= 0.5 * band.shape[1])[:, None] | (
            longest_run(band, 0) >= 0.5 * band.shape[0]
        )[None, :]
        text = (band & ~rules).any(axis=axis)
        # Skip the run the edge cuts through, and the blank after it.
        i = 0
        while i < len(text) and text[i]:
            i += 1
        return bool(text[i:].any())

    bottom, right = int(round(bottom)), int(round(right))
    return whole_line(ink[bottom:, :right], 1) or whole_line(ink[:bottom, right:], 0)


def window_to_page(ref, ours, scale, found=None):
    """Cut our capture to the part of the sheet one printed page shows.

    LibreOffice prints a sheet wider or longer than the paper over several
    pages, and the lab scores Tables against one of them (pick_sheet_page).
    Our capture is the grid on screen, so it holds more of the sheet than
    that page: bics-sectoral-consumption-estimates prints column A alone on
    page 1, column B being too wide to share it, while our screen shows
    columns A-F. Resampling the whole grid onto the page compared different
    cells (scale 6.7, no words found) and turned such sheets red in every
    tier. A fixed crop at the page's size does not work: sheets print scaled
    (fit to page, a print scale) and need not start at A1. So the page is
    found in our capture from the words both read (page_in_capture), and
    `scale` becomes the size ratio those words give. Only when our capture
    holds clearly more than that region (PAGE_WINDOW_OVERFLOW), or a whole
    line or column of text past it (text_past_window); otherwise,
    or when too few words pair, the capture is scored whole, as before.
    `found` is page_in_capture's answer for these two images, when the
    caller has it already."""
    found = found or page_in_capture(ref, ours)
    if not found:
        return ref, ours, scale
    found = snap_window_to_ink(ref, ours, found)
    left, top, right, bottom, k = found
    left, top = max(0, int(round(left))), max(0, int(round(top)))
    right, bottom = min(ours.width, int(round(right))), min(ours.height, int(round(bottom)))
    if right - left < 16 or bottom - top < 16:
        return ref, ours, scale
    same_size = abs(k - 1.0) <= GREEN_SCALE
    overflow = PAGE_WINDOW_OVERFLOW_SAME_SIZE if same_size else PAGE_WINDOW_OVERFLOW
    holds_more = ours.width > (right - left) * overflow or ours.height > (bottom - top) * overflow
    if not holds_more and not (same_size and text_past_window(ours, right, bottom)):
        return ref, ours, scale
    # Where the page runs past our capture (a capture cut at the screen's
    # height, a page holding more rows), the window keeps the page's size
    # and that part stays blank: what our capture doesn't show counts as
    # missing. Cut to the capture instead, the window came out shorter than
    # the page and was stretched onto it (ewco-claim-form: 1.38 times as
    # tall, every line below the first off by up to 75 pt).
    x0, y0 = int(round(found[0])), int(round(found[1]))
    x1, y1 = int(round(found[2])), int(round(found[3]))
    if (x0, y0, x1, y1) == (left, top, right, bottom):
        return ref, ours.crop((left, top, right, bottom)), k
    window = Image.new(ours.mode, (x1 - x0, y1 - y0), "white")
    window.paste(ours.crop((left, top, right, bottom)), (left - x0, top - y0))
    return ref, window, k


# A printed page's header and footer sit in its top and bottom margins, and
# the editor's grid never shows them (#1335: "Page 1 of 87" and the date).
# Ink in the outer FURNITURE_BAND px (96 dpi) that a clear gap of
# FURNITURE_GAP px separates from the rest of the page's ink is whitened.
FURNITURE_BAND = 60
FURNITURE_GAP = 12
# Only a whole printed page has margins to hold furniture. The smallest
# paper Calc prints, A5 landscape, is 559 px tall at 96 dpi; anything
# shorter is a crop or a synthetic image whose first row of cells would
# otherwise be taken for a header.
FURNITURE_MIN_PAGE_HEIGHT = 500


def strip_page_furniture(img):
    """`img` (a printed Tables page) with its header and footer ink erased."""
    mask = ink_mask(np.asarray(img))
    rows = np.flatnonzero(mask.any(axis=1))
    if len(rows) < 2 or mask.shape[0] < FURNITURE_MIN_PAGE_HEIGHT:
        return img
    h = mask.shape[0]
    lo, hi = 0, h
    body = rows[rows < h - FURNITURE_BAND]
    foot = rows[rows >= h - FURNITURE_BAND]
    if len(body) and len(foot) and foot[0] - body[-1] > FURNITURE_GAP:
        hi = h - FURNITURE_BAND
    body = rows[rows >= FURNITURE_BAND]
    head = rows[rows < FURNITURE_BAND]
    if len(body) and len(head) and body[0] - head[-1] > FURNITURE_GAP:
        lo = FURNITURE_BAND
    if (lo, hi) == (0, h):
        return img
    out = img.copy()
    if hi < h:
        out.paste((255, 255, 255), (0, hi, img.width, h))
    if lo:
        out.paste((255, 255, 255), (0, 0, img.width, lo))
    return out


def clear_bottom_gridline(ours, ox, oy):
    """Blank the bottom gridline of a capture whose cells, from (ox, oy), end
    at a gridline on both their right and bottom edges; else change nothing.

    The two share the corner pixel, which stays with the right one, so each
    can be told from the other. A gridline is one pixel wide: when the column
    (row) before the edge is all ink too, the viewport cut a fill short."""
    cells = np.asarray(ours.crop((ox, oy, ours.width, ours.height)))
    ink = ink_mask(cells)
    if min(ink.shape) < 2 or not (ink[:, -1].all() and ink[-1, :].all()):
        return
    if ink[:, -2].all() or ink[-2, :].all():
        return
    blank = tuple(int(v) for v in background(cells))
    ours.paste(blank, (ox, ours.height - 1, ours.width - 1, ours.height))


# Calc prints its row and column heading boxes at a fixed size, about 38 x
# 17 px at 100%. A first band wider or taller than this is a column or row.
HEADING_BOX_MAX = (60, 30)
# How far a capture of one printed page may differ in size from its cells.
SAME_PAGE = 0.05


def unheaded_grid(ref):
    """Whether lo_cell_box(ref) would take a sheet's own borders for a
    heading frame: three long rules each way, as a heading frame has, but a
    first column or row too large to be one (#2922: Schedule of musts)."""
    dark = np.asarray(ref.convert("L")) < 128
    rows, cols = long_lines(dark, axis=1), long_lines(dark, axis=0)
    if len(rows) < 3 or len(cols) < 3:
        return False
    return cols[1][1] - cols[0][0] > HEADING_BOX_MAX[0] or rows[1][1] - rows[0][0] > HEADING_BOX_MAX[1]


def page_cells(ref, cells):
    """`cells` (our capture less its headings) cut to its ink, when that is
    the size of the printed page `ref`; else None."""
    ys, xs = np.nonzero(ink_mask(np.asarray(cells)))
    if not len(xs):
        return None
    cut = cells.crop((xs.min(), ys.min(), xs.max() + 1, ys.max() + 1))
    if abs(cut.width / ref.width - 1) > SAME_PAGE or abs(cut.height / ref.height - 1) > SAME_PAGE:
        return None
    return cut


def align(app, lo_path, ours_path, page_window=False):
    """Put both renderings in one coordinate space; returns (ref, ours,
    scale) where scale is our size / LibreOffice's for the same content
    (None where the page box fixes it).

    Letters pages and Decks slides share a page box with LibreOffice's PDF,
    so ours is resampled onto the reference. A Tables capture is the header
    band plus the printed range (the app crops to it); LibreOffice's printed
    page is cropped to its ink, which is the same headings and cells.
    How much bigger or smaller our grid is overall is reported as `scale`.
    Then both are cut to their cells (headings are drawn differently on
    paper and on screen, see below) and ours is resampled onto
    LibreOffice's, so cells line up and every metric compares layout within
    the grid. For an unruled reference and an unclipped capture, compare
    ink bounding boxes after removing the screen's header bands; neither
    side then has a frame defining the used range's whitespace. A ruled,
    unheaded reference cut at the paper's edge (fewer than two long
    verticals) is compared unresampled, unless it is one page of several
    (`page_window`) and the words both read place it in our capture.
    """
    ref_raw = load(lo_path)
    if app != "tables":
        return ref_raw, load(ours_path, ref_raw.size), None
    ref_raw = strip_page_furniture(ref_raw)
    ys_r, xs_r = np.nonzero(ink_mask(np.asarray(ref_raw)))
    ref = ref_raw.crop((xs_r.min(), ys_r.min(), xs_r.max() + 1, ys_r.max() + 1)) if len(xs_r) else ref_raw
    ours = load(ours_path)
    scale = (ours.width / ref.width + ours.height / ref.height) / 2
    # Headings are furniture and each side draws its own: Calc prints them
    # boxed in black, we shade them as a screen does. So only the cells are
    # compared: LibreOffice's inside its frame and heading boxes, ours from
    # the end of our header bands, resampled onto LibreOffice's.
    box = lo_cell_box(ref)
    ox, oy = our_cell_origin(ours)
    found = page = None
    # Set where ours is cut at the paper's edge by the rows' scale, which,
    # as a page window's words do, can leave it a pixel or two off the page.
    paper_cut = False
    if box and unheaded_grid(ref) and 0 < ox < ours.width and 0 < oy < ours.height:
        # Neither side has headings to cut but ours. Only for a capture of
        # the one page; a longer capture keeps the path below.
        page = page_cells(ref, ours.crop((ox, oy, ours.width, ours.height)))
    if page:
        ours, page_window = page, False
        scale = (ours.width / ref.width + ours.height / ref.height) / 2
    elif box and 0 < ox < ours.width and 0 < oy < ours.height:
        ref = ref.crop(box)
        ours = ours.crop((ox, oy, ours.width, ours.height))
    elif box is None and 0 < ox < ours.width and 0 < oy < ours.height:
        # Published sheets need not print headings. The reference above is
        # then an ink bounding box, not a framed used range. Remove our
        # screen headings and crop to ink too, or their labels and the
        # unused cell padding get stretched into the document (#1348).
        # With a gridline on both edges, clearing the right one below would
        # take the corner from the bottom one, which would then read as cut ink.
        clear_bottom_gridline(ours, ox, oy)
        cells = ours.crop((ox, oy, ours.width, ours.height))
        ink = ink_mask(np.asarray(cells))
        # A paged capture ends at its used range's last gridline: a line the
        # whole height of our right edge (or width of our bottom edge) is
        # that edge, not ink cut by the viewport. Counted, it made a whole
        # page incomplete, and its headings were squeezed into the page
        # (paginated-ods-header-margin, scale 1.30).
        if ink.size and ink[:, -1].all():
            ink[:, -1] = False
        if ink.size and ink[-1, :].all():
            ink[-1, :] = False
        ys, xs = np.nonzero(ink)
        dark = np.asarray(ref.convert("L")) < 128
        ruled = long_lines(dark, axis=1) or long_lines(dark, axis=0)
        # A headed page the paper cuts has no box either, but keeps two
        # long verticals: the frame and the row headings' edge.
        headed = len(long_lines(dark, axis=0)) >= 2
        # Partial borders are not a heading frame, and a viewport cut
        # through text need not contain the printed page's whole range.
        # Neither gives us corresponding ink boxes to align.
        complete = len(xs) and xs.max() < cells.width - 1 and ys.max() < cells.height - 1
        # When an unruled, unheaded sheet's column is wider than both the
        # printed page and the screen viewport, each render clips the column
        # at its own right edge (#1339). Strip our screen headings, compare
        # the shared width from the cell origin, and measure scale along the
        # unclipped vertical axis.
        ys_c, xs_c = np.nonzero(np.asarray(cells.convert("L")) < 200)
        v_complete = len(ys_c) and ys_c.max() < cells.height - 1
        ref_h_clipped = len(xs_r) and xs_r.max() >= ref_raw.width - 4
        ours_h_clipped = len(xs_c) and xs_c.max() >= cells.width - 4 and ours.width >= 960
        if ruled and not headed and ref_h_clipped and not ours_h_clipped and len(xs):
            # A ruled sheet whose column runs off the paper (#3120). One
            # page of several is placed by its words where they can (below):
            # they follow rows whose heights differ a little down the page,
            # which anchoring at the first ink does not
            # (safeguarding-children, 0.018 turned 0.156).
            found = page_in_capture(ref, ours) if page_window else None
            if not found:
                # Else compare cells with cells, from the first ink on each
                # side (our empty column A goes with the headings). Nothing
                # is resampled: the reference prints at 100%
                # (lo_render.unscaled_copy), and our capture need not end at
                # the printed page's last row. So the size of our grid is
                # not measured. Rows only one side draws stay, against blank
                # paper; of several pages, ours end where this one does, the
                # rest being on later pages.
                right = min(cells.width, xs.min() + ref.width)
                bottom = ys.max() + 1
                if page_window:
                    bottom = min(bottom, ys.min() + ref.height)
                shown = cells.crop((xs.min(), ys.min(), right, bottom))
                size = (ref.width, max(ref.height, shown.height))
                ours = Image.new("RGB", size, "white")
                ours.paste(shown, (0, 0))
                page = Image.new("RGB", size, "white")
                page.paste(ref, (0, 0))
                ref, scale = page, None
                page_window = False  # already cut to the page
        elif headed and ref_h_clipped and not ours_h_clipped and len(long_lines(dark, axis=1)) >= 3:
            # A headed page the paper cuts shows only the left part of a
            # column wider than the page, and has no right frame for
            # lo_cell_box; our screen shows the column whole
            # (wrap-wide-default-font: an Arial 12 column 892.5 px wide in
            # Calc and in ours, printed cut 683 px in). Resampled whole onto
            # the page, headings and all, ours read as 1.16 times Calc's
            # size. So cells are compared with cells, as under a box: the
            # page's inside its heading frame, to the paper's edge, ours
            # from our header bands; the rows give the scale, and ours is
            # cut where that scale puts the paper's edge.
            rows, cols = long_lines(dark, axis=1), long_lines(dark, axis=0)
            page = ref.crop((cols[1][1] + 1, rows[1][1] + 1, ref.width, rows[-1][0]))
            if page.width > 0 and page.height > 0:
                k = cells.height / page.height
                cut = int(round(page.width * k))
                if cut < cells.width:
                    ref, ours, scale = page, cells.crop((0, 0, cut, cells.height)), k
                    paper_cut = True
        elif complete and not ruled:
            ours = cells.crop((xs.min(), ys.min(), xs.max() + 1, ys.max() + 1))
            scale = (ours.width / ref.width + ours.height / ref.height) / 2
        elif v_complete and not ruled and ref_h_clipped and ours_h_clipped:
            # Start at the same cell as the reference's box, whose left edge
            # is ink with fills included: dark ink alone starts ours at the
            # first text, inside a filled band LibreOffice's box starts at
            # (#1949: every word 42 px off). Only the left edge: on screen,
            # the top row can hold light chrome that is not the sheet's.
            left = min(xs.min(), xs_c.min())
            shared_w = min(ref.width, xs_c.max() + 1 - left)
            # A line with ink in that width is as tall as that ink: past
            # it, text overflowing our columns is never compared, and a
            # descender there squeezed the whole page (planning-inspectorate,
            # #1620). A line wholly past it still counts: the page shows a
            # right-aligned heading that ends further right on screen.
            rows = np.unique(ys_c)
            shown = ys_c[(xs_c >= left) & (xs_c < left + shared_w)]
            lines = np.split(rows, np.flatnonzero(np.diff(rows) > 1) + 1)
            top, bottom = (np.intersect1d(line, shown) for line in (lines[0], lines[-1]))
            top = top.min() if top.size else lines[0].min()
            bottom = bottom.max() if bottom.size else lines[-1].max()
            ref = ref.crop((0, 0, shared_w, ref.height))
            ours = cells.crop((left, top, left + shared_w, bottom + 1))
            scale = ours.height / ref.height
        elif v_complete and not ruled and ref_h_clipped and not ours_h_clipped:
            # A column wider than the paper is printed cut at the page's
            # right edge, the rest of it not printed at all; our capture
            # holds the whole column (#1949: a right-aligned heading in a
            # 119-character column printed as "Forecast" alone). The rows
            # are whole on both sides, so their height gives the scale, and
            # ours is cut where that scale puts the page's edge.
            # The same ink as the reference's box (fills included), so
            # both start at the same cell.
            ours_ink = cells.crop((xs.min(), ys.min(), xs.max() + 1, ys.max() + 1))
            k = ours_ink.height / ref.height
            cut = int(round(ref.width * k))
            if cut < ours_ink.width:
                ours = ours_ink.crop((0, 0, cut, ours_ink.height))
                scale = k
    windowed = False
    if page_window:
        before = ours.size
        ref, ours, scale = window_to_page(ref, ours, scale, found)
        windowed = ours.size != before
        if not windowed:
            ours, scale = trim_to_page_rows(ref, ours, scale)
    ours = ours.resize(ref.size, Image.LANCZOS)
    # A white margin, wider than background()'s 4 px inset, so the
    # background is read from the page and not from a cell's fill or
    # border at the crop's edge.
    ref, ours = (ImageOps.expand(im, border=8, fill=(255, 255, 255)) for im in (ref, ours))
    # A cut's scale comes from a few rows' whole pixels (68 against Calc's
    # 67 in wrap-wide-default-font), so it is held only to GREEN_SCALE.
    bound = GREEN_SCALE if paper_cut else WINDOW_REFINE_MAX_SCALE
    if (windowed or paper_cut) and scale is not None and abs(scale - 1.0) <= bound:
        ours = register(ref, ours)
    return ref, ours, scale


def trim_to_page_rows(ref, ours, scale):
    """Fallback for window_to_page when too few words pair (#1347).

    A long sheet prints over several pages; the page scored is the first,
    which starts at the sheet's top, while our capture is continuous and
    holds more rows. Grids scale uniformly, so the rows the page shows are
    the first ref.height * (ours.width / ref.width) pixels of ours. Applied
    only when the vertical ratio exceeds the horizontal by PAGE_ROWS_SKEW,
    so a capture that already matches is left whole."""
    if not ref.width or not ref.height:
        return ours, scale
    k = ours.width / ref.width
    rows = int(round(ref.height * k))
    if rows < 16 or ours.height <= rows * PAGE_ROWS_SKEW:
        return ours, scale
    return ours.crop((0, 0, ours.width, rows)), k


MISSED_WORDS_CAP = 40


def compare_page(app, ref, ours, ref_words):
    """`ref_words` is reference_words(...) of `ref`, cached by the caller."""
    ref_ink = ink_mask(np.asarray(ref)).sum()
    ink = float(ink_mask(np.asarray(ours)).sum() / ref_ink) if ref_ink else None
    ours_words = ocr_words(ours, app == "tables") if ref_words is not None else None
    reread = glyphs_agree = None
    if ref_words is not None and ours_words is not None:
        greys = ref.convert("L"), ours.convert("L")
        reread = functools.partial(rescue_unread, *greys)
        glyphs_agree = functools.partial(same_glyphs, *greys)
    detail = {}
    words, disp, lost = match_words(ref_words, ours_words, reread=reread, detail=detail, glyphs_agree=glyphs_agree)
    return {
        "missed_words": detail.get("missed_words", [])[:MISSED_WORDS_CAP],
        "lost_line_words": detail.get("lost_line_words", []),
        "ink": ink,
        "words": words,
        "lost_lines": lost,
        "disp_pt": disp,
        "colors": color_presence(ref, ours),
        "ssim": ssim(ref, ours),
        # What LibreOffice printed: misreads of its page don't make it a
        # page with text to recall.
        "ref_words": sum(1 for w in ref_words if len(w) < 6 or w[5]) if ref_words is not None else None,
    }


def wrap_structure(lo_path, ours_path):
    """Measure the single-cell wrap fixture before alignment resizes rows.

    Count separated bands of text pixels, independent of OCR and of where
    Excel/Calc break words. The column heading provides a single-line height
    control: row 1 must grow to at least 2.5 heading heights for three lines.
    Unknown framing or clipped text fails closed.
    """
    measurements = {}
    for name, path in (("reference", lo_path), ("ours", ours_path)):
        img = load(path)
        if name == "reference":
            ys, xs = np.nonzero(ink_mask(np.asarray(img)))
            if not len(xs):
                return {"passed": False, **measurements}
            img = img.crop((xs.min(), ys.min(), xs.max() + 1, ys.max() + 1))
            box = lo_cell_box(img)
        else:
            ox, oy = our_cell_origin(img)
            box = (ox, oy, img.width, img.height) if ox and oy else None
        if box is None:
            return {"passed": False, **measurements}
        cell = img.crop(box)
        ink = erase_rules(np.asarray(cell.convert("L"))) < 128
        rows = np.flatnonzero(ink.sum(axis=1) >= 2)
        # Tiny internal gaps in glyphs (e.g. dots) are part of one line.
        bands = []
        for y in rows:
            if bands and y - bands[-1][1] <= 3:
                bands[-1][1] = int(y)
            else:
                bands.append([int(y), int(y)])
        measurements[name] = {
            "lines": len(bands),
            "row_height": cell.height,
            "heading_height": int(box[1]),
            "unclipped": bool(len(rows) and rows[0] > 0 and rows[-1] < cell.height - 1),
        }
    passed = all(
        m["lines"] == 3 and m["row_height"] >= 2.5 * m["heading_height"] and m["unclipped"]
        for m in measurements.values()
    )
    return {"passed": passed, **measurements}


def verdict(m):
    if m is None:
        return "missing"
    if m["ink"] is not None and m["ink"] < RED_INK:
        return "red"
    if m["words"] is not None and (m["ref_words"] or 0) >= 3 and m["words"] < RED_WORDS:
        return "red"
    # Only the isolated wrap fixture supplies this evidence. Its accepted
    # Excel/Calc word-break difference makes SSIM unsuitable; keep SSIM in
    # the report and require the independent check even if SSIM is high.
    structure = m.get("wrap_structure")
    ok = [structure["passed"] if structure is not None else m["ssim"] >= GREEN_SSIM]
    # As for red: a reference with under three words has no text to recall,
    # only what OCR makes of shapes (a star read as "006"), so it does not
    # decide green either.
    if m["words"] is not None and (m.get("ref_words") or 0) >= 3:
        ok.append(m["words"] >= GREEN_WORDS)
    if m.get("lost_lines") is not None:
        ok.append(m["lost_lines"] == 0)
    if m["disp_pt"] is not None:
        ok.append(m["disp_pt"] <= GREEN_DISP_PT)
    if m["colors"] is not None:
        ok.append(m["colors"] >= GREEN_COLORS)
    if m.get("scale") is not None:
        ok.append(abs(m["scale"] - 1.0) <= GREEN_SCALE)
    if not m.get("page_count_match", True):
        ok.append(False)
    return "green" if all(ok) else "amber"


def mean(vals):
    vals = [v for v in vals if v is not None]
    return float(np.mean(vals)) if vals else None


def page_bag(path):
    """A page's words as a multiset, from one quick OCR pass: enough to tell
    which page shows a sheet, not to score it (None without tesseract).

    Our capture is read with its rules erased, as ocr_words reads a grid. The
    header band and cell borders run through all of it, and on a sheet of six
    lines (fiscal-risks) they left no word readable: the page it was scored
    against then hung on stray letters, and Tier C took the wrong one."""
    if not shutil.which("tesseract"):
        return None
    img = load(path)
    g = img.convert("L")
    if not os.path.basename(path).startswith("lo-"):
        g = Image.fromarray(erase_rules(np.asarray(g), np.asarray(img.convert("RGB"))))
    return Counter(text for text, *_ in ocr_pass(g, 2, "6"))


def ink_box(img):
    """The bounding box of a page's ink, or None for a blank page."""
    ys, xs = np.nonzero(ink_mask(np.asarray(img)))
    return (int(xs.min()), int(ys.min()), int(xs.max()) + 1, int(ys.max()) + 1) if len(xs) else None


def our_column_edges(ours):
    """Where each of our columns ends, in px from the first cell's left edge.

    The column-header band is one flat shade with a separator line (a few
    px wide, a slightly different shade) at each column's right edge. Read
    from a row inside the band; [] when the capture shows no band."""
    ox, oy = our_cell_origin(ours)
    if not (0 < ox < ours.width and oy > 2):
        return []
    row = np.asarray(ours.convert("L")).astype(int)[min(2, oy - 1)]
    shade = row[2]
    edges, run = [], []
    for x in range(ox, len(row)):
        if abs(row[x] - shade) > 4:
            run.append(x)
            continue
        if run:
            edges.append(int(round(sum(run) / len(run))) - ox)
            run = []
    if run:
        edges.append(int(round(sum(run) / len(run))) - ox)
    return edges


def headed_strip_row_header_widths(crops):
    """Row-header width (px) to crop off each strip when Calc printed headings,
    or None when the strips are unheaded.

    With `print_options.headings = True`, Calc prints the column-letter band
    across the top and the row-number band (`1..N`) down the left of every
    column strip, with a blank top-left corner cell above the row numbers.
    Stitching those strips verbatim leaves extra `1..N` columns inside the
    sheet and pushes every later strip right. Identifying the shared corner
    geometry (same header size across strips and an empty corner cell) lets
    the stitch keep only the first strip's row-header band while leaving
    unheaded bordered tables alone."""
    widths, heights = [], []
    for crop in crops:
        dark = np.asarray(crop.convert("L")) < 128
        rows, cols = long_lines(dark, axis=1), long_lines(dark, axis=0)
        if len(rows) < 2 or len(cols) < 2 or rows[0][0] > 2 or cols[0][0] > 2:
            return None
        r0, r1 = rows[0][1] + 1, rows[1][0]
        c0, c1 = cols[0][1] + 1, cols[1][0]
        if not (8 <= r1 - r0 <= 32 and 12 <= c1 - c0 <= 90):
            return None
        if dark[r0 + 1 : r1 - 1, c0 + 1 : c1 - 1].any():
            return None
        widths.append(cols[1][1] + 1)
        heights.append(rows[1][1] + 1)
    if max(widths) - min(widths) > 2 or max(heights) - min(heights) > 2:
        return None
    return widths


def stitch_sheet_strips(lo_pages, dest_png, edges=None):
    """One reference for a sheet LibreOffice split across the page width.

    Calc prints a sheet wider than the paper in column strips, each strip
    down the sheet before the next one starts (pages 1-2 column A, 3-4
    column B, ...), while Tables draws one continuous grid (#1343). The
    strip height is read from the pages: a strip's last page is the only one
    shorter than the first. Each strip's first page is cropped from the margins
    the strips share to its last ink and set beside the others, top-aligned,
    in `dest_png` (its text layer goes beside it). When Calc printed row and
    column headings (`headings=True`), the repeated row-header band is trimmed
    from strips after the first so `1..N` is not duplicated across the sheet.
    None when the pages do not fall into two or more equal strips, so a sheet
    that is one strip, or an odd print, is scored as before.

    `edges` (our_column_edges) are where our columns end. A strip's page is
    cut at its ink, short of its column's right edge (BICS column B: 616 px
    of ink in a 639 px column), so strips set 8 px apart put columns C-F
    10 px left of ours and every word there read as displaced (#2724).
    Given the edges, each strip is instead as wide as the columns it holds:
    the first edge past its ink, when that is within 15% of the ink's width
    (a sheet printed scaled has none), and the strips sit edge to edge."""
    n = len(lo_pages)
    if n < 2:
        return None
    boxes = []
    for lo in lo_pages:
        try:
            box = ink_box(load(lo))
        except OSError:  # an unreadable page: score the sheet as before
            return None
        if box is None:
            return None
        boxes.append(box)
    first_h = boxes[0][3] - boxes[0][1]
    per = next((i for i, b in enumerate(boxes[1:], 2) if b[3] - b[1] < 0.9 * first_h), None)
    if per is None or per == n or n % per:
        return None
    tops = list(range(0, n, per))
    # Every page has the same margins, so the whitespace between the page's
    # edge and a strip's ink is part of the sheet and is kept: each strip is
    # cropped from the margin the strips share, not from its own ink. Two
    # BICS strips (#2724) showed it. "SIC07 4-digit" is merged over rows 1-2
    # and Calc draws it on row 2, so column A's ink starts a row lower than
    # C-F's; cropped to its own ink it sat a row too high (1041 beside
    # "2.9 - 4.2", whose row is 1062's). And the right-aligned columns C-F
    # begin 7 px inside their cell, which a crop at the ink drops. What lies
    # past a strip's last ink cannot be told from the page, so the bottom
    # edge stays at the ink. The right edge is the widest ink on any page of
    # the strip, not the first page's: column B is 639 px wide and its first
    # page's longest text ends at 517, so the strip came out 122 px short and
    # we were scored against a sheet whose columns C-F sat that much closer.
    # That widest ink is the sheet's own: LibreOffice's PDF holds no viewer
    # chrome, and a header or footer the document defines prints on every
    # page alike, so it cannot make one page of a strip wider than the
    # strip's first. A footer below the sheet would run every page's ink
    # down to the footer, leaving no page shorter than the first, so the
    # strips would not be recognised at all (StitchSheetStripsTest pins it).
    left = min(boxes[i][0] for i in tops)
    top = min(boxes[i][1] for i in tops)
    rights = [max(b[2] for b in boxes[i : i + per]) for i in tops]
    crops = [load(lo_pages[i]).crop((left, top, r, boxes[i][3])) for i, r in zip(tops, rights)]
    hdr_widths = headed_strip_row_header_widths(crops)
    hdr_w = hdr_widths[0] if hdr_widths else 0
    if hdr_widths:
        crops = [crops[0]] + [c.crop((w, 0, c.width, c.height)) for c, w in zip(crops[1:], hdr_widths[1:])]
    widths = [c.width for c in crops]
    gap = 0 if hdr_w else 8
    if edges:
        gap, cursor = 0, -hdr_w
        for i, w in enumerate(widths[:-1]):
            end = next((e for e in sorted(edges) if e >= cursor + w - 2), None)
            if end is not None and end - cursor <= w * 1.15 + 8:
                widths[i] = max(w, end - cursor)
            cursor += widths[i]
    canvas = Image.new(
        "RGB",
        (sum(widths) + gap * (len(crops) - 1), max(c.height for c in crops)),
        (255, 255, 255),
    )
    x = 0
    for c, w in zip(crops, widths):
        canvas.paste(c, (x, 0))
        x += w + gap
    canvas.save(dest_png)
    text = ""
    for i in tops:
        txt = os.path.splitext(lo_pages[i])[0] + ".txt"
        if os.path.exists(txt):
            text += open(txt, encoding="utf-8", errors="replace").read()
    with open(os.path.splitext(dest_png)[0] + ".txt", "w", encoding="utf-8") as f:
        f.write(text)
    return dest_png


def word_overlap(lo_path, ours_path):
    """2 * shared / (ours + page) over the quick OCR bags, as
    pick_sheet_page measures it; 0 when either side reads no words."""
    ours, bag = page_bag(ours_path), page_bag(lo_path) or Counter()
    total = sum(ours.values()) + sum(bag.values())
    return 2 * sum((ours & bag).values()) / total if total else 0.0


def pick_sheet_page(lo_pages, ours_path):
    """The printed page, among `lo_pages`, that starts our opening sheet:
    the first whose words are mostly (SHEET_CONTAINED) ours. A sheet too
    long for one page prints over several, each held by our capture, and
    the capture starts at the sheet's top. Failing that, the page with the
    best overlap for both sizes (2 * shared / (ours + page)): a raw count
    of shared words picks a page of guidance prose, which shares common
    words with any sheet. The first page without OCR. Picking costs one
    quick read per page: scoring every candidate in full (two OCR scales and
    a closer look at each unmatched word) ran the Tables job past its
    timeout."""
    ours = page_bag(ours_path)
    if not ours:
        return lo_pages[0]
    n_ours = sum(ours.values())
    best, best_f1 = lo_pages[0], -1.0
    for lo in lo_pages:
        bag = page_bag(lo) or Counter()
        n_lo = sum(bag.values())
        shared = sum((ours & bag).values())
        if n_lo and shared / n_lo >= SHEET_CONTAINED:
            return lo
        f1 = 2 * shared / (n_ours + n_lo)
        if f1 > best_f1:
            best, best_f1 = lo, f1
    return best


def sheet_reference(d, lo_pages, ours_path):
    """What a sheet we captured in one image, and LibreOffice printed on
    several pages (`lo_pages`, in order), is scored against: (path, page
    number), the number None for the column strips stitched into
    `d`/lo-strips.png. score_fixture and pixel_diff.py both choose here.

    Tables opens the workbook's active sheet (as Excel and Calc do), but
    LibreOffice prints every sheet from the first: a workbook that opens on
    its third sheet was scored against its cover page (#1512). Score the
    opening sheet against the printed page that shows it: the one, among
    the first pages, that shares the most words with it (then the most
    structure)."""
    candidates = lo_pages[:SHEET_CANDIDATES]
    best = pick_sheet_page(candidates, ours_path)
    # The stitched strips stand in only when they share at least
    # STRIPS_WORD_GAIN times the words the page picked alone does: a
    # sheet's first strip of one column holds a sliver of what we draw
    # (BICS: 0.11 against 0.73 joined), while a form printed over many
    # pages also stitches into strips that share a little more (0.33
    # against 0.49) and picture nothing we draw (#1343).
    try:
        edges = our_column_edges(load(ours_path))
    except OSError:  # an unreadable capture: strips are set apart as before
        edges = []
    stitched = stitch_sheet_strips(candidates, os.path.join(d, "lo-strips.png"), edges)
    if stitched and word_overlap(stitched, ours_path) >= STRIPS_WORD_GAIN * word_overlap(best, ours_path):
        return stitched, None
    return best, page_no(best)


def score_fixture(app, d, tier, ref_words_cache, feature=None):
    lo_pages = sorted(glob.glob(os.path.join(d, "lo-[0-9]*.png")), key=page_no)
    ours_pages = sorted(glob.glob(os.path.join(d, f"{tier}-[0-9]*.png")), key=page_no)
    if not lo_pages or not ours_pages:
        return None
    n_printed = len(lo_pages)
    # Tier B can only see the pages on screen (capture.py stops at the
    # viewport), so it is scored on those; Tier A judges the rest. Tables
    # has no pages on screen: its Tier A dump is the grid's viewport too
    # (tables/src/window.rs writes A-1 only, except for PAGED_DUMP
    # fixtures, whose page count is checked below), so a sheet LibreOffice
    # prints on nine pages scored eight of them as missing. The real corpus showed
    # it (#1200): every Tables document red in A, amber in B, from the same
    # picture.
    partial = tier == "B" or app == "tables"
    lo_page = None
    lo_reference = None
    page_window = False
    if app == "tables" and len(ours_pages) == 1 and len(lo_pages) > 1:
        page_window = True
        best, lo_page = sheet_reference(d, lo_pages, ours_pages[0])
        lo_reference = os.path.basename(best)
        lo_pages = [best]
    if partial:
        lo_pages = lo_pages[: len(ours_pages)]
    per_page = []
    for i, lo in enumerate(lo_pages):
        if i >= len(ours_pages):
            per_page.append(
                {
                    "ink": 0.0,
                    "words": 0.0,
                    "lost_lines": None,
                    "disp_pt": None,
                    "colors": 0.0,
                    "ssim": 0.0,
                    "ref_words": None,
                }
            )
            continue
        ref, ours, scale = align(app, lo, ours_pages[i], page_window)
        key = (lo, ref.size)
        if key not in ref_words_cache:
            ref_words_cache[key] = reference_words(lo, ref, app)
        per_page.append(dict(compare_page(app, ref, ours, ref_words_cache[key]), scale=scale))
    m = {k: mean([p.get(k) for p in per_page]) for k in METRICS}
    m["ref_words"] = sum(p["ref_words"] or 0 for p in per_page)
    lost = [p["lost_lines"] for p in per_page if p.get("lost_lines") is not None]
    m["lost_lines"] = sum(lost) if lost else None
    m["missed_words"] = [w for p in per_page for w in p.get("missed_words", [])][:MISSED_WORDS_CAP]
    m["lost_line_words"] = [ln for p in per_page for ln in p.get("lost_line_words", [])]
    m["pages_lo"], m["pages_ours"] = len(lo_pages), len(ours_pages)
    m["page_count_match"] = partial or len(lo_pages) == len(ours_pages)
    if tier == "A" and f"{app}/{feature}" in PAGED_DUMP:
        # Here Tier A does write one image per printed page, so another
        # number of images is our pagination differing from LibreOffice's.
        # One image alone is a lost page break: Tables then writes the whole
        # sheet, and window_to_page cuts a page 1 out of it that scores
        # green (#3244).
        m["pages_lo"] = n_printed
        m["page_count_match"] = n_printed == len(ours_pages)
    if lo_page is not None:
        m["lo_page"] = lo_page
    if lo_reference is not None:
        m["lo_reference"] = lo_reference
    if app == "tables" and feature == "wrap-text":
        m["wrap_structure"] = (
            wrap_structure(lo_pages[0], ours_pages[0]) if len(lo_pages) == len(ours_pages) == 1 else {"passed": False}
        )
    m["verdict"] = verdict(m)
    return m


def tier_agreement(d):
    """Worst per-page A-vs-B difference in grey levels, or None."""
    worst = None
    for b in glob.glob(os.path.join(d, "B-[0-9]*.png")):
        n = page_no(b)
        a = next((p for p in (os.path.join(d, f"S-{n}.png"), os.path.join(d, f"A-{n}.png")) if os.path.exists(p)), None)
        if a is None:
            continue
        bi = Image.open(b).convert("L")
        ai = Image.open(a).convert("L")
        if ai.size != bi.size:
            ai = ai.resize(bi.size, Image.LANCZOS)
        mad = float(np.abs(np.asarray(ai, dtype=float) - np.asarray(bi, dtype=float)).mean())
        worst = mad if worst is None else max(worst, mad)
    return worst


def print_agreement(d):
    """Worst per-page difference in grey levels between the app's on-screen
    pages (A-<n>) and its own PDF export of them rasterised at the same
    96 dpi (P-<n>), or None when the app wrote no PDF. A page-count mismatch
    counts as total disagreement (255): paper and screen must be one layout.
    Informational; it does not change any verdict."""
    prints = glob.glob(os.path.join(d, "P-[0-9]*.png"))
    if not prints:
        return None
    screens = glob.glob(os.path.join(d, "A-[0-9]*.png"))
    if len(prints) != len(screens):
        return 255.0
    worst = 0.0
    for p in prints:
        a = os.path.join(d, f"A-{page_no(p)}.png")
        pi, ai = Image.open(p).convert("L"), Image.open(a).convert("L")
        # Two rasterisers (GTK's cairo, poppler) antialias glyph edges
        # differently; a moved line or word survives a 4x box average, edge
        # shading does not (the same 4x the SSIM metric uses).
        size = (pi.size[0] // 4, pi.size[1] // 4)
        pi, ai = pi.resize(size, Image.BOX), ai.resize(size, Image.BOX)
        worst = max(worst, float(np.abs(np.asarray(ai, dtype=float) - np.asarray(pi, dtype=float)).mean()))
    return worst


def page_no(path):
    return int(re.search(r"-(\d+)\.png$", path).group(1))


def diff_overlay(app, lo_path, ours_path, dest):
    ref, ours, _ = align(app, lo_path, ours_path)
    a, b = np.asarray(ref, dtype=int), np.asarray(ours, dtype=int)
    gray = np.asarray(ref.convert("L"), dtype=np.uint8)
    out = np.stack([gray // 3 + 170] * 3, axis=2).astype(np.uint8)
    only_ref = ink_mask(a) & ~ink_mask(b)
    only_ours = ink_mask(b) & ~ink_mask(a)
    out[only_ref] = (220, 30, 30)  # LibreOffice drew it, we didn't
    out[only_ours] = (30, 90, 230)  # we drew it, LibreOffice didn't
    Image.fromarray(out).save(dest)


def format_lost_lines(m):
    """One line naming a tier's lost OCR lines (missed words in ~~..~~) and
    its missed words; "" when nothing was lost."""
    if not m or not m.get("lost_lines"):
        return ""
    lines = [
        "[" + " ".join(f"~~{w['text']}~~" if not w.get("found") else w["text"] for w in ln) + "]"
        for ln in m.get("lost_line_words") or []
    ]
    return f"lost: {' '.join(lines)} missed: {', '.join(m.get('missed_words') or [])}"


def scorecard_metrics(m):
    """Fields exported for one tier, including the selected sheet reference."""
    metrics = {
        "verdict": m["verdict"],
        "lost_lines": m.get("lost_lines"),
        "missed_words": m.get("missed_words"),
        "lost_line_words": m.get("lost_line_words"),
        "page_count_match": m.get("page_count_match", True),
        "pages_lo": m.get("pages_lo"),
        "pages_ours": m.get("pages_ours"),
        **{key: m.get(key) for key in METRICS},
    }
    for key in ("lo_page", "lo_reference"):
        if key in m:
            metrics[key] = m[key]
    if "wrap_structure" in m:
        metrics["wrap_structure"] = m["wrap_structure"]
    return metrics


def tier_a_losses(card):
    """Tier A's lost lines, one line per document that is not green there."""
    return "".join(
        f"{key} A:{tiers['A']['verdict']} {format_lost_lines(tiers['A']) or 'no lost lines'}\n"
        for key, tiers in sorted(card.items())
        if tiers.get("A") and tiers["A"]["verdict"] != "green"
    )


def compare_fixture(out, fx):
    """(scores by tier, A~B, A~PDF) of one fixture; runs in a pool worker."""
    key = f"{fx['app']}/{fx['feature']}"
    d = os.path.join(out, fx["app"], fx["feature"])
    cache = {}  # keyed by reference page, all of them under `d`
    score_cache.drop(d, SCORE_FILE)
    with timed(out, key, "compare"):
        scores = {t: score_fixture(fx["app"], d, t, cache, fx["feature"]) for t in TIERS}
        agree, pdf = tier_agreement(d), print_agreement(d)
    score_cache.save(d, SCORE_FILE, {"scores": scores, "agreement": agree, "print": pdf})
    return scores, agree, pdf


SCORE_FILE = "score-compare.json"


def saved_comparison(out, fx):
    """compare_fixture's result as an earlier run saved it, or None."""
    d = os.path.join(out, fx["app"], fx["feature"])
    record = score_cache.load(d, SCORE_FILE, ("scores", "agreement", "print"))
    if record is None or not isinstance(record["scores"], dict) or set(record["scores"]) != set(TIERS):
        return None
    return record["scores"], record["agreement"], record["print"]


def uncaptured(out, manifest):
    """The fixtures with no capture of ours in any tier."""
    return [
        f"{fx['app']}/{fx['feature']}"
        for fx in manifest
        if not any(glob.glob(os.path.join(out, fx["app"], fx["feature"], f"{t}-[0-9]*.png")) for t in TIERS)
    ]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("fixtures")
    ap.add_argument("out")
    ap.add_argument("--baseline")
    ap.add_argument("--update-baseline", action="store_true")
    ap.add_argument("--propose", metavar="PATH",
                    help="also write the baseline this run would lock in (the committed "
                         "one with this run's verdicts merged in) to PATH")
    # Repeatable: the combine job in render-parity.yml compares only the apps
    # a pull request reaches (`--app letters --app decks`).
    ap.add_argument("--app", action="append")
    # The report job: the lab shards each saw only part of this manifest, and
    # the ratchet passes over an unbaselined fixture none of them captured.
    ap.add_argument("--require-captures", action="store_true",
                    help="fail on a listed fixture that has no capture")
    ap.add_argument("--reuse-scores", action="store_true",
                    help="take a fixture's scores and diff images as a lab shard saved them")
    args = ap.parse_args()

    manifest = json.load(open(os.path.join(args.fixtures, "manifest.json")))
    if args.app:
        manifest = [fx for fx in manifest if fx["app"] in args.app]
    results, agreement, printed = {}, {}, {}
    saved = [saved_comparison(args.out, fx) if args.reuse_scores else None for fx in manifest]
    fresh = ordered_map(functools.partial(compare_fixture, args.out),
                        [fx for fx, s in zip(manifest, saved) if s is None])
    scored = (next(fresh) if s is None else s for s in saved)
    reused = {os.path.join(args.out, fx["app"], fx["feature"]) for fx, s in zip(manifest, saved) if s is not None}

    def overlay(app, lo_path, ours_path, dest):
        if os.path.dirname(dest) not in reused or not os.path.exists(dest):
            diff_overlay(app, lo_path, ours_path, dest)

    for fx, (scores, agree, pdf) in zip(manifest, scored):
        key = f"{fx['app']}/{fx['feature']}"
        results[key], agreement[key], printed[key] = scores, agree, pdf
        line = "  ".join(f"{t}:{(results[key][t] or {'verdict': '-'})['verdict']}" for t in TIERS)
        if agreement[key] is not None:
            line += f"  A~B:{agreement[key]:.2f}"
        if printed[key] is not None:
            line += f"  A~PDF:{printed[key]:.2f}"
        print(f"{key:32} {line}")
        for t in TIERS:
            detail = format_lost_lines(results[key][t])
            if detail:
                print(f"    {t} {detail}")

    totals = write_report(args.out, manifest, results, agreement, overlay)
    # Nothing captured at all is a broken pipeline, not a clean result: the
    # ratchet skips fixtures with no verdict, so an empty run would pass.
    if manifest and not any(results[k].get(t) for k in results for t in TIERS):
        print("compare: no captures found for any fixture; the lab produced nothing to judge", file=sys.stderr)
        sys.exit(2)
    card = {
        k: {t: scorecard_metrics(m) for t, m in v.items() if m}
        for k, v in results.items()
    }
    with open(os.path.join(args.out, "scorecard.json"), "w") as f:
        json.dump(card, f, indent=2, sort_keys=True)
    # run.sh prints it beside the ratchet's verdict for the real documents.
    with open(os.path.join(args.out, "lost-lines.txt"), "w") as f:
        f.write(tier_a_losses(card))
    for t in TIERS:
        if any(totals[t][k] for k in ("green", "amber", "red")):
            print(f"Tier {t}: " + ", ".join(f"{totals[t][k]} {k}" for k in VERDICT_RANK))

    missed = uncaptured(args.out, manifest) if args.require_captures else []
    if missed:
        text = f"no shard captured: {', '.join(missed)}"
        print(f"compare: {text}", file=sys.stderr)
        if os.environ.get("GITHUB_ACTIONS") == "true":
            print(annotation("Render shard coverage", text))
    base = {}
    if args.baseline and os.path.exists(args.baseline):
        base = json.load(open(args.baseline))
    ratchet(args, ratchet_fixtures(args.fixtures, manifest, args.app, base), card, agreement, printed)
    if missed:
        sys.exit(1)


def ratchet_fixtures(fixtures_dir, manifest, apps=None, base=()):
    """The fixtures the ratchet walks: the ones scored, plus the real-corpus
    documents fetch_real_corpus.py could not fetch (its `skipped.json`). A
    withdrawn document used to drop out of the run without a word, so its
    baseline verdict was never checked and its issue never moved (#2900);
    walked with no measurement, it reports `missing` against that verdict.
    The same goes for an id in the baseline `base` that fixtures.py no longer
    generates (#3022)."""
    path = os.path.join(fixtures_dir, "skipped.json")
    if os.path.exists(path):
        skipped = [fx for fx in json.load(open(path)) if not apps or fx["app"] in apps]
        scored = {(fx["app"], fx["feature"]) for fx in manifest}
        manifest = manifest + [fx for fx in skipped if (fx["app"], fx["feature"]) not in scored]
    return manifest + unproduced(fixtures_dir, manifest, apps, base)


def unproduced(fixtures_dir, manifest, apps, base):
    """Entries for the baselined ids of a rendered app that have no fixture.
    fixtures.py lists all it generates in `generated.json`, across shards (the
    real corpus writes none). An edit journey counts only if `journeys.json`
    says this run ran it."""
    path = os.path.join(fixtures_dir, "generated.json")
    if not os.path.exists(path):
        return []
    generated = set(json.load(open(path)))
    path = os.path.join(fixtures_dir, "journeys.json")
    ran = set(json.load(open(path))) if os.path.exists(path) else set()
    rendered = set(apps or (key.split("/")[0] for key in generated))
    listed = {f"{fx['app']}/{fx['feature']}" for fx in manifest}
    entries = []
    for key in sorted(set(base) - listed):
        app, feature = key.split("/", 1)
        gone = key in ran if feature in FEATURES else key not in generated
        if app in rendered and gone:
            entries.append({"app": app, "feature": feature, "file": "",
                            "expect": "in the baseline, but the run produced no fixture"})
    return entries


if __name__ == "__main__":
    main()
