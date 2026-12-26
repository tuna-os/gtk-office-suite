"""OCR passes and word matching for compare.py."""

import os
import re
import shutil
import subprocess

import numpy as np
from compare_pixels import erase_rules, longest_run
from PIL import Image

PX_TO_PT = 72.0 / 96.0
# A line of LibreOffice's text is lost when at least this many words long
# and half or more of them are missing from ours. `words` is a page-wide
# fraction, so a header reading "Page  of" instead of "Page 2 of 5" (two
# words out of ~500 on the page) scored 99% and was green; per line it is
# half of its words gone. Three words: a two-word line losing one word is
# too often an OCR split ("8pt text" read as one token) to judge.
LOST_LINE_MIN_WORDS = 3


OCR_TIMEOUT_S = float(os.environ.get("RENDER_LAB_OCR_TIMEOUT", "60"))


def ocr_pass(g, k, psm):
    """One tesseract TSV run over greyscale `g` upscaled by `k`. Coordinates
    come back in 1x pixels so passes at several scales union directly."""
    import tempfile

    import observation

    words = []
    with tempfile.NamedTemporaryFile(suffix=".png") as tmp:
        g.resize((g.width * k, g.height * k), Image.LANCZOS).save(tmp.name)
        # Bounded and checked: a hang, nonzero exit or malformed TSV raises
        # observation.ObservationError instead of reading as "no words".
        tsv, _attempt = observation.run_tesseract(tmp.name, psm=psm, timeout=OCR_TIMEOUT_S)
    for line in tsv.splitlines()[1:]:
        f = line.split("\t")
        if len(f) < 12 or not f[11].strip():
            continue
        try:
            conf = float(f[10])
        except ValueError:
            continue
        text = re.sub(r"[^0-9a-z]", "", f[11].lower())
        if conf < 30 or not text:
            continue
        left, top, w, h = (int(v) / k for v in f[6:10])
        # Tesseract's own line: (block, paragraph, line). The box (in the
        # input image's pixels) locates the word for the magnifier fallback
        # in match_words.
        words.append((text, left + w / 2, top + h / 2, tuple(f[2:5]), (left, top, w, h)))
    return words


def union_words(first, second, tol=6.0):
    """`first` plus the words of `second` with no same-text word within
    `tol` 1x px: a second OCR scale may only add reads, never take them.
    Words carry their box (in 1x px) for the magnifier fallback."""
    out = list(first)
    for text, x, y, line, box in second:
        if not any(t == text and abs(x - x2) <= tol and abs(y - y2) <= tol for t, x2, y2, _, _ in out):
            out.append((text, x, y, line, box))
    return out


def ocr_words(img, sparse=False):
    """OCR word boxes. `sparse` is for Tables' grids of short values, where
    page-layout analysis (psm 3) drops most of them. They are read as one
    uniform block of text (psm 6): sparse-text mode (psm 11) dropped whole
    cells of short numbers from LibreOffice's own reference (5 of the 10
    values in tables/conditional, 14 of 25 words in tables/chart) and, just
    as arbitrarily, different ones from ours, so it measured which blobs
    tesseract happened to find rather than what was drawn."""
    if not shutil.which("tesseract"):
        return None
    # Upscale: 96 DPI body text is below tesseract's comfortable size, and a
    # spreadsheet's 10-11 pt cell text more so; at 2x it dropped row numbers
    # and short values like "1/2" from both images, which is noise in a
    # fixture with only a handful of words.
    g = img.convert("L")
    if sparse:
        g = Image.fromarray(erase_rules(np.asarray(g), np.asarray(img.convert("RGB"))))
    if not sparse:
        return ocr_pass(g, 2, "3")
    # Sparse grids read at 4x and 6x unioned: a larger scale reads some
    # tiny tokens the base scale mis-segments (chart-scatter's "7"s), but
    # on its own it goes blind elsewhere (number-formats' "###" rows read
    # 3 of 3, a vacuous green), so neither scale may replace the other.
    # The union only adds reads, which is what the second scale is for.
    return union_words(ocr_pass(g, 4, "6"), ocr_pass(g, 6, "6"))


# A word the full-page read could not match gets one closer look: the word's
# own box plus this pad, magnified RESCUE_K times and read as a single word
# (psm 8). At 96 DPI a spreadsheet digit is ~7 px tall; the page-wide pass
# segments it by its neighbours (a "7" beside a gridline reads "ri"), while
# the crop reads the glyphs it actually holds.
RESCUE_PAD = 4

RESCUE_K = 3

# A glyph can still defeat the single-word read (tables/paginated's light
# "5" read as "s"). The same crop read as one line at a larger scale gets it
# right on both renderings; agreement is still required, so it only adds a
# match and never changes a budget.
RESCUE_LINE_K = 4


def _ocr_crop_text(grey, psm, scale):
    """One tesseract TSV read of `grey` magnified `scale` times in page
    segmentation mode `psm`, normalized as ocr_words, or ""."""
    import tempfile

    with tempfile.NamedTemporaryFile(suffix=".png") as tmp:
        grey.resize((grey.width * scale, grey.height * scale), Image.LANCZOS).save(tmp.name)
        r = subprocess.run(["tesseract", tmp.name, "-", "--psm", str(psm), "tsv"], capture_output=True, text=True)
    for line in r.stdout.splitlines()[1:]:
        f = line.split("\t")
        if len(f) < 12 or not f[11].strip():
            continue
        try:
            conf = float(f[10])
        except ValueError:
            continue
        text = re.sub(r"[^0-9a-z]", "", f[11].lower())
        if conf < 30 or not text:
            continue
        return text
    return ""


def ocr_crop_text(grey):
    """Normalized text of one word-sized greyscale crop, or "": the same
    confidence floor and normalization as ocr_words."""
    return _ocr_crop_text(grey, "8", RESCUE_K)


def ocr_line_text(grey):
    """The crop read as one line of text at RESCUE_LINE_K, for a glyph the
    single-word read misses or misreads."""
    return _ocr_crop_text(grey, "6", RESCUE_LINE_K)


# A row or column of a rescue crop inked along this much of its length is a
# rule (a cell border, a frame), not part of a glyph: a word's strokes span
# its x-height or cap height, which the crop's padding keeps well under it.
# Ink is anything off-white: grid lines are drawn light (217 on 255).
RESCUE_RULE_SPAN = 0.9

RESCUE_RULE_INK = 245


def blank_rules(grey):
    """`grey`, a rescue crop, with its rules (rows and columns inked along
    RESCUE_RULE_SPAN of the crop) painted white. A grid line beside a lone
    digit stops tesseract's single-word mode reading the digit at all
    (tables/chart-pie in Tier C, #1199), and a rule is never the text being
    rescued. erase_rules can't do this: a crop is shorter than RULE_MIN, and
    a light grid line is not ink by its measure."""
    arr = np.asarray(grey).copy()
    ink = arr < RESCUE_RULE_INK
    rows, cols = ink.mean(axis=1) >= RESCUE_RULE_SPAN, ink.mean(axis=0) >= RESCUE_RULE_SPAN
    arr[rows, :] = 255
    arr[:, cols] = 255
    return Image.fromarray(arr)


# A dark-filled rescue crop has a dark background (median luma below
# DARK_FILL_MAX) and light text at least DARK_TEXT_CONTRAST brighter than it.
DARK_FILL_MAX = 128

DARK_TEXT_CONTRAST = 40

DARK_FILL_NOISE = 4.0


def invert_dark_fill(grey):
    """Invert a light-on-dark-fill crop so its dark background maps to white
    (255) and its light text maps toward black (0), or return None if the crop
    is not dark-filled. Lifting the background to 255 also stops blank_rules
    from treating the dark fill itself as full-span ink."""
    arr = np.asarray(grey, dtype=np.float32)
    if not arr.size:
        return None
    bg = float(np.median(arr))
    fg = float(arr.max())
    if bg >= DARK_FILL_MAX or fg - bg < DARK_TEXT_CONTRAST:
        return None
    ceil_bg = min(fg - 1.0, bg + DARK_FILL_NOISE)
    norm = np.clip((fg - arr) / (fg - ceil_bg) * 255.0, 0.0, 255.0)
    return Image.fromarray(norm.astype(np.uint8))


def rescue_unread(ref_grey, ours_grey, box):
    """The magnified crop of `box` (in either image's pixels) reads as the
    same non-empty word on both sides, or None. The box comes from the
    reference's own word, so both crops show the same location: agreement
    means both renderings draw the same text there, read closely. It only
    ever adds a match the page-wide pass missed; no budget changes.

    When both crops are dark-filled (light text on a dark band) and the
    uninverted read does not agree, invert both so the background lifts to
    white and retry."""
    l, t, w, h = box
    area = (
        max(0, int(l - RESCUE_PAD)),
        max(0, int(t - RESCUE_PAD)),
        min(ref_grey.width, int(l + w + RESCUE_PAD)),
        min(ref_grey.height, int(t + h + RESCUE_PAD)),
    )
    def agree(r, o):
        r, o = blank_rules(r), blank_rules(o)
        for read in (ocr_crop_text, ocr_line_text):
            text = read(r)
            if text and read(o) == text:
                return text
        return None

    ref_crop = ref_grey.crop(area)
    ours_crop = ours_grey.crop(area)
    matched = agree(ref_crop, ours_crop)
    if matched:
        return matched
    ref_inv = invert_dark_fill(ref_crop)
    ours_inv = invert_dark_fill(ours_crop)
    if ref_inv is None or ours_inv is None:
        return None
    return agree(ref_inv, ours_inv)


# How many neighbouring reads may join to one read on the other side, how
# long their joined text must be, and how far apart (1x px, the corners of
# the run and the token) they may stand.
JOIN_MAX = 6

JOIN_MIN_CHARS = 6

JOIN_TOL = 40.0

# The share of the longer text the shorter must cover when they differ by
# a letter or two OCR lost at an edge ("ousing" for "housing").
JOIN_COVER = 0.85


def join_matches(ref, ours, dist, taken):
    """Pair the same text read as one word on one side and several on the
    other, which `match_words`' same-text pairing cannot: tesseract splits
    an e-mail address at its punctuation on one rendering and not on the
    other, so the affordable-housing data dictionary's identical
    `housing.statistics@communities.gov.uk` read as four words on
    LibreOffice's page ("h ousing statistics communitiesgovuk") and one on
    ours, and the line was counted lost.

    A run of up to JOIN_MAX unpaired, adjacent words of one line on one side
    whose texts join to an unpaired word of the other, starting within
    JOIN_TOL of it, is paired with it: each reference word of the run, or
    the one reference word, takes the distance between the run's and the
    word's top-left corners. Updates `dist` (ref index -> distance) and
    `taken` (ours indices) in place. The texts may differ by what OCR
    dropped at an edge (the same page read "ousing" there): the shorter
    inside the longer, covering JOIN_COVER of it."""

    def same(a, b):
        if a == b:
            return True
        short, long_ = (a, b) if len(a) <= len(b) else (b, a)
        return len(short) >= 8 and short in long_ and len(short) >= JOIN_COVER * len(long_)

    def lines(words, free):
        by_line = {}
        for k in free:
            by_line.setdefault(words[k][3], []).append(k)
        return [sorted(ks, key=lambda k: words[k][4][0]) for ks in by_line.values()]

    def corner(w):
        return w[4][0], w[4][1]

    def near(a, b):
        return ((a[0] - b[0]) ** 2 + (a[1] - b[1]) ** 2) ** 0.5

    def runs(words, free):
        for ks in lines(words, free):
            for n in range(2, JOIN_MAX + 1):
                for start in range(len(ks) - n + 1):
                    run = ks[start : start + n]
                    text = "".join(words[k][0] for k in run)
                    if len(text) >= JOIN_MIN_CHARS:
                        yield run, text

    # Several reference words, one of ours.
    free_ref = [i for i in range(len(ref)) if i not in dist]
    free_ours = [j for j in range(len(ours)) if j not in taken]
    for run, text in sorted(runs(ref, free_ref), key=lambda r: -len(r[0])):
        if any(i in dist for i in run):
            continue
        at = corner(ref[run[0]])
        best = min(
            ((near(at, corner(ours[j])), j) for j in free_ours if j not in taken and same(ours[j][0], text)),
            default=None,
        )
        if best and best[0] <= JOIN_TOL:
            for i in run:
                dist[i] = best[0]
            taken.add(best[1])
    # One reference word, several of ours.
    free_ref = [i for i in range(len(ref)) if i not in dist]
    free_ours = [j for j in range(len(ours)) if j not in taken]
    for run, text in sorted(runs(ours, free_ours), key=lambda r: -len(r[0])):
        if any(j in taken for j in run):
            continue
        at = corner(ours[run[0]])
        best = min(
            ((near(at, corner(ref[i])), i) for i in free_ref if i not in dist and same(ref[i][0], text)), default=None
        )
        if best and best[0] <= JOIN_TOL:
            dist[best[1]] = best[0]
            taken.update(run)


# How far (1x px) a read may end from the page's edge, or sit from its row,
# and still be the text cut there; and how much of the cut word the two sides
# must share.
CUT_TOL = 8.0

CUT_MIN_CHARS = 8

# How far apart (1x px) the two sides' text may start: less than a glyph.
CUT_LEFT_TOL = 4

# Anything darker than this is text where the edge cuts it: not the screen's
# light gridlines.
CUT_INK = 160

# How far from its place a word may be found inside a longer read, as a
# share of that read's length (proportional fonts).
CUT_PLACE_TOL = 0.1

# How far (capture px) our text must run on past the window's edge to count as
# cut there. The window may be off by compare.WINDOW_SNAP_PX, and our text a
# little wider than LibreOffice's, so an uncut last word overhangs it too:
# twice that.
CUT_PAST = 12

# The widest blank (capture px) inside a run of text. A wider one ends it, so
# that the next column's text is not taken for more of this one.
CUT_GAP = 3

# An unbroken run of ink this long (capture px), across or down, is a border
# or an underline, not part of a glyph.
CUT_RULE_PX = 18


def sliced_rows(img, right):
    """The rows of `img` on which cropping it at column `right` cuts a line of
    text: a glyph is dark on both sides of the edge, and its line runs on for
    CUT_PAST or more past it. Ink on both sides alone proves nothing: an edge
    a pixel or two inside the last glyph of an uncut line has that too. Each
    line is judged by its own ink, up to the first blank wider than CUT_GAP
    or vertical border."""
    none = np.array([], dtype=int)
    if right < CUT_RULE_PX or right + CUT_PAST >= img.width:
        return none
    area = (right - CUT_RULE_PX, 0, min(img.width, right + CUT_RULE_PX), img.height)
    ink = np.asarray(img.crop(area).convert("L")) < CUT_INK
    border = longest_run(ink, 0) >= CUT_RULE_PX
    text = ink & ~border & (longest_run(ink, 1) < CUT_RULE_PX)[:, None]
    edge = CUT_RULE_PX
    sliced = np.flatnonzero(text[:, edge - 1] & text[:, edge])
    # The lines of text at the edge: runs of adjacent rows with ink near it.
    rows = np.flatnonzero(text[:, edge - CUT_GAP : edge + CUT_PAST].any(axis=1))
    runs_on = [none]
    for line in np.split(rows, np.flatnonzero(np.diff(rows) > 1) + 1):
        cut = np.intersect1d(line, sliced)
        if not cut.size:
            continue
        cols = text[line].any(axis=0)
        last = edge
        for c in range(edge + 1, text.shape[1]):
            if border[c] or c - last > CUT_GAP + 1:
                break
            if cols[c]:
                last = c
        if last - edge >= CUT_PAST:
            runs_on.append(cut)
    return np.concatenate(runs_on)


def page_cut(ref_grey, ours_grey, edge, rows, box):
    """`edge` when the evidence says the page cut the text of our read `box`
    there, else None: our capture's text ran on past that column on this
    row (`rows`, from sliced_rows), and the reference's ink starts where ours
    does, so neither side drew more text in front."""
    left, top, _, height = (int(round(v)) for v in box)
    if not np.any((rows >= top) & (rows < top + height)):
        return None
    area = (max(0, left - CUT_LEFT_TOL), top, int(edge), top + height)
    starts = []
    for img in (ref_grey, ours_grey):
        cols = np.flatnonzero((np.asarray(img.crop(area)) < CUT_INK).any(axis=0))
        if not cols.size:
            return None
        starts.append(cols[0])
    return edge if abs(int(starts[0]) - int(starts[1])) <= CUT_LEFT_TOL else None


def cut_matches(ref, ours, dist, taken, cut):
    """Pair the text LibreOffice's page edge cut through with our read of
    it. Our capture is cut to the same window, within a pixel or so, so each
    side may keep a different sliver of the next letter: the page's
    "planninginspectorate-a" (or "-ad") against our "-ac"
    (tables/hyperlink-overflow-unheaded).

    `cut`, called with our read's box, returns where the edge cut that row,
    or None (`page_cut`, which asks for our text running on past the edge):
    without it nothing is paired here. A reference word
    and one of ours must both end at that edge, in the same text once at most
    the last letter of each is dropped. The row's other unpaired reference
    words then pair with it too, left to right, each taking its own part of
    our text at its own place. Updates `dist` and `taken` as join_matches
    does."""

    def end(w):
        return w[4][0] + w[4][2]

    def placed(word, o, at):
        return abs((word[4][0] - o[4][0]) / o[4][2] - at / len(o[0])) <= CUT_PLACE_TOL

    for i, last in enumerate(ref):
        if i in dist:
            continue
        tails = [t for t in (last[0], last[0][:-1]) if len(t) >= CUT_MIN_CHARS]
        for j, o in enumerate(ours):
            if j in taken or abs(o[2] - last[2]) > CUT_TOL or abs(end(o) - end(last)) > CUT_TOL:
                continue
            # Where the cut word starts in our text.
            starts = [
                len(stem) - len(t)
                for stem in (o[0], o[0][:-1])
                for t in tails
                if stem.endswith(t) and placed(last, o, len(stem) - len(t))
            ]
            if not starts:
                continue
            edge = cut(o[4])
            if edge is None or max(abs(end(o) - edge), abs(end(last) - edge)) > CUT_TOL:
                continue
            gap = abs(end(o) - end(last))
            dist[i] = gap
            taken.add(j)
            head, pos = o[0][: starts[0]], 0
            for k, w in sorted(enumerate(ref), key=lambda kw: kw[1][4][0]):
                if k in dist or abs(o[2] - w[2]) > CUT_TOL or w[4][0] < o[4][0] - CUT_TOL:
                    continue
                at = head.find(w[0], pos)
                while at >= 0 and not placed(w, o, at):
                    at = head.find(w[0], at + 1)
                if at >= 0:
                    dist[k] = gap
                    pos = at + len(w[0])
            break


# Two reads of the reference are of the same glyphs when their boxes overlap
# this much (intersection over union), and ours is at the same place within
# the distance union_words calls the same word (1x px).
ALTERNATE_MIN_IOU = 0.7

ALTERNATE_TOL = 6.0


def box_iou(a, b):
    """Intersection over union of two (left, top, width, height) boxes."""
    w = min(a[0] + a[2], b[0] + b[2]) - max(a[0], b[0])
    h = min(a[1] + a[3], b[1] + b[3]) - max(a[1], b[1])
    if w <= 0 or h <= 0:
        return 0.0
    return w * h / (a[2] * a[3] + b[2] * b[3] - w * h)


# The reference's crop of a word and ours show the same glyphs when no stretch
# of it differs by more than GLYPH_MAX_DIFF of the ink a stretch that long
# holds on average. Judged per stretch, about one glyph (GLYPH_SPAN of the
# box's height) long: over a whole word, one wrong letter in four is diluted
# by three right ones. The two renderers place glyphs on different fractions
# of a pixel, so crops are compared at GLYPH_K times their size, ours slid by
# up to GLYPH_SLIDE 1x px, and each stretch by GLYPH_WIGGLE magnified px more.
#
# Measured on the Tables fixtures (2026-12): the cells of tables/fit-to-width
# differ by at most 0.19 from ours; pairs of words that do differ in one
# character ("q2"/"q3", "038"/"036") by at least 0.26; and that fixture's row
# 9 redrawn by Tables as "RIC2", "ric2", "R1C2" or "R0C2" by at least 0.37.
GLYPH_MAX_DIFF = 0.22

GLYPH_SPAN = 0.7

GLYPH_K = 4

GLYPH_PAD = 2

GLYPH_SLIDE = 3

GLYPH_WIGGLE = 2


def glyph_difference(ref_grey, ours_grey, box):
    """How far apart the glyphs both renderings draw in `box` (in either
    image's pixels) are: the difference in their worst stretch, as a share of
    a stretch's ink. None when it cannot be told (nothing drawn, or `box` at
    the image's edge)."""

    def signal(img, pad):
        area = (left - pad, top - pad, left + width + pad, top + height + pad)
        if area[0] < 0 or area[1] < 0 or area[2] > img.width or area[3] > img.height:
            return None
        crop = blank_rules(img.crop(area))
        crop = crop.resize((crop.width * GLYPH_K, crop.height * GLYPH_K), Image.BICUBIC)
        grey = np.asarray(crop, dtype=np.float64)
        return np.median(grey) - grey

    left, top = int(box[0]), int(box[1])
    width, height = int(np.ceil(box[2])) + 1, int(np.ceil(box[3])) + 1
    ref, ours = signal(ref_grey, GLYPH_PAD), signal(ours_grey, GLYPH_PAD + GLYPH_SLIDE)
    if ref is None or ours is None or not np.abs(ref).sum():
        return None
    rows, cols = ref.shape
    span = min(cols, max(3 * GLYPH_K, round(GLYPH_SPAN * box[3] * GLYPH_K)))
    # Twice the ink: the difference of two disjoint glyphs is both their inks.
    ink = 2 * np.abs(ref).sum() * span / (width * GLYPH_K)
    steps = 2 * GLYPH_SLIDE * GLYPH_K + 1
    diff = np.empty((steps, steps, cols - span + 1))
    for dy in range(steps):
        for dx in range(steps):
            by_col = np.abs(ref - ours[dy : dy + rows, dx : dx + cols]).sum(axis=0)
            total = np.concatenate([[0.0], np.cumsum(by_col)])
            diff[dy, dx] = (total[span:] - total[:-span]) / ink
    y, x = np.unravel_index(diff.mean(axis=2).argmin(), (steps, steps))
    near = diff[
        max(0, y - GLYPH_WIGGLE) : y + GLYPH_WIGGLE + 1,
        max(0, x - GLYPH_WIGGLE) : x + GLYPH_WIGGLE + 1,
    ]
    return float(near.min(axis=(0, 1)).max())


def same_glyphs(ref_grey, ours_grey, box):
    """Whether both renderings draw the same glyphs in `box`, judged on the
    pixels alone: OCR reading the same text on both sides is no evidence when
    that text is a misread of one of them. False when it cannot be told."""
    diff = glyph_difference(ref_grey, ours_grey, box)
    return diff is not None and diff <= GLYPH_MAX_DIFF


def alternate_read(i, ref, dist, glyphs_agree):
    """The distance at which ours matched a misread of the printed reference
    word `ref[i]`, or None. The union of two OCR scales can hold one cell
    twice, as the printed "r9c2" and the misread "ric2" (tables/fit-to-width,
    #1937), and ours can match the misread alone.

    The misread must be marked unprinted (`mark_printed`), as long as the
    word, over the same box, and paired (`dist`) within ALTERNATE_TOL. That
    alone is also what a page of ours really showing "ric2" looks like, so
    `glyphs_agree`, called with the word's box, must find the same glyphs
    drawn there on both sides (`same_glyphs`)."""
    word = ref[i]
    if len(word) <= 5 or not word[5]:
        return None
    at = min(
        (
            dist[j]
            for j, other in enumerate(ref)
            if j in dist
            and dist[j] <= ALTERNATE_TOL
            and len(other) > 5
            and not other[5]
            and other[0] != word[0]
            and len(other[0]) == len(word[0])
            and box_iou(word[4], other[4]) >= ALTERNATE_MIN_IOU
        ),
        default=None,
    )
    return at if at is not None and glyphs_agree(word[4]) else None


def match_words(ref, ours, reread=None, detail=None, glyphs_agree=None, cut=None):
    """(fraction of `ref`'s words found in `ours`, median displacement in
    points, lost lines: `ref` lines of LOST_LINE_MIN_WORDS or more words
    with half or more of them not found).

    Same-text pairs are taken nearest first over the whole page, not in
    reading order: in reading order one word OCR missed on our side let
    its line's twin take the next line's copy, and every later repeat of
    that word ("text" on each line of letters/font-sizes) then took the
    line below its own, a cascade that read as 14pt of displacement on a
    page that agrees to a pixel.

    A reference word marked unprinted (`mark_printed`) that nothing on our
    side matches is left out altogether: a misread of the reference is
    never held against us. Matched, it counts like any other.

    `glyphs_agree`, when given, is called with a reference word's box and
    says whether both sides draw the same glyphs there. A printed reference
    word nothing matches is then still found when ours matched a misread of
    it (`alternate_read`) and the glyphs agree, at that read's distance.

    `cut`, when given, is called with one of our words' boxes and says where
    the page's edge cut that row (`page_cut`), for `cut_matches`.

    `reread`, when given, is called with a still unmatched reference word's box
    and returns the word both sides read there on a closer look, or None;
    a rescued word counts as found where it stands (displacement 0).

    `detail`, when a dict, is filled with `missed_words` (the text of each
    counted reference word not found, in reading order) and
    `lost_line_words` (for each lost line, its words with the missed ones
    marked), so a report can name what the lost-line count is made of."""
    if ref is None or ours is None or not ref:
        return None, None, None
    pairs = sorted(
        (((w[1] - o[1]) ** 2 + (w[2] - o[2]) ** 2) ** 0.5, i, j)
        for i, w in enumerate(ref)
        for j, o in enumerate(ours)
        if o[0] == w[0]
    )
    dist, taken = {}, set()
    for d, i, j in pairs:
        if i not in dist and j not in taken:
            dist[i] = d
            taken.add(j)
    join_matches(ref, ours, dist, taken)
    if cut is not None:
        cut_matches(ref, ours, dist, taken, cut)
    found, counted, disp = 0, 0, []
    per_line = {}
    line_words = {}
    missed = []
    for i, w in enumerate(ref):
        line, box = w[3], w[4]
        at = dist.get(i)
        if at is None and glyphs_agree is not None:
            at = alternate_read(i, ref, dist, glyphs_agree)
        hit = at is not None
        rescued = not hit and reread is not None and reread(box) is not None
        if not (hit or rescued) and len(w) > 5 and not w[5]:
            continue
        counted += 1
        total, hits = per_line.get(line, (0, 0))
        per_line[line] = (total + 1, hits + (hit or rescued))
        line_words.setdefault(line, []).append((w[0], bool(hit or rescued)))
        if not (hit or rescued):
            missed.append(w[0])
        if hit:
            found += 1
            disp.append(at)
        elif rescued:
            found += 1
            disp.append(0.0)
    median = float(np.median(disp)) * PX_TO_PT if disp else None
    lost = sum(1 for total, hits in per_line.values() if total >= LOST_LINE_MIN_WORDS and 2 * hits <= total)
    if detail is not None:
        detail["missed_words"] = missed
        detail["lost_line_words"] = [
            [{"text": t, "found": f} for t, f in line_words[line]]
            for line, (total, hits) in per_line.items()
            if total >= LOST_LINE_MIN_WORDS and 2 * hits <= total
        ]
    return (found / counted if counted else None), median, lost


# A word tesseract reads off LibreOffice's own picture that LibreOffice did
# not print may be a misread of the reference ("8pt" as "spt", a bullet as
# "e"), which no rendering of ours can match. It may also be text inside a
# picture (a logo's "Government of Canada"), which ours draws too. So an
# unprinted read is marked, not dropped: match_words leaves it out only
# where nothing on our side matches it. The reference's text layer
# (lo-<n>.txt, lo_render.py) says what was printed.
# The layer runs a raised or lowered digit into its word ("mc2", "h2o")
# where OCR reads the letters alone, so printed words are also cut where
# letters meet digits. A read may join neighbours ("8pttext") or, across a
# hyphen or a tight kern, cut a word: up to TRUTH_JOIN printed pieces
# joined, or TRUTH_PIECE_MIN or more characters of one word, still count.
TRUTH_JOIN = 4

TRUTH_PIECE_MIN = 4


def norm_word(w):
    return re.sub(r"[^0-9a-z]", "", w.lower())


def printed_words(txt_path):
    """The words of a reference page's text layer, normalized as OCR reads
    are, in order; None when the layer is missing (an older reference)."""
    try:
        with open(txt_path, encoding="utf-8", errors="replace") as f:
            raw = f.read()
    except OSError:
        return None
    return [w for w in (norm_word(t) for t in raw.split()) if w]


def is_printed(text, printed, joined):
    if text in joined:
        return True
    return len(text) >= TRUTH_PIECE_MIN and any(text in w for w in printed)


def mark_printed(words, printed):
    """`words` (OCR reads of the reference), each with a sixth field: did
    LibreOffice print it. A page whose text layer is empty (a scan, text
    drawn as curves) or missing marks every read printed: there is nothing
    to check them against."""
    if words is None:
        return None
    if not printed:
        return [(*w[:5], True) for w in words]
    pieces = [p for w in printed for p in re.findall(r"[0-9]+|[a-z]+", w)]
    joined = {"".join(pieces[i : i + n]) for n in range(1, TRUTH_JOIN + 1) for i in range(len(pieces) - n + 1)}
    return [(*w[:5], is_printed(w[0], printed, joined)) for w in words]
