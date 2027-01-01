#!/usr/bin/env python3
"""pixel_diff.py — compare our pages with LibreOffice's pixel by pixel.

Usage: pixel_diff.py OUT_DIR [--app APP]... [--tier A] [--tol 64] [--overlay] [--reuse-scores]
                     [--scoreboard FILE [--title T] [--previous JSON] [--limit N]]

For every fixture under OUT_DIR/<app>/<name>/ with LibreOffice pages
(lo-N.png) and ours (<tier>-N.png), each page is compared at LibreOffice's
size: ours is resampled to it, both go to grey, and a pixel differs when
the two greys are more than --tol levels apart. Two numbers per page:

  ink_mismatch   differing pixels / pixels inked in either render — the
                 parity figure: 0.0 is pixel-identical text and rules,
                 1.0 is nothing in common. Blank paper cannot dilute it.
  page_mismatch  differing pixels / all pixels on the page.
  band_miss      ink_miss_1px with vertical drift forgiven: each band of
                 LibreOffice's page (its ink rows, split at blank gaps) is
                 matched against ours at the vertical shift within +-SHIFT
                 px that agrees best. What remains is what differs within
                 lines (indents, wrapping, glyphs, rules), however far an
                 earlier miss pushed them; the gap to ink_miss_1px is drift.
  ink_miss_1px   ink pixels with no ink within 1 px in the other render /
                 ink pixels in either — the same figure with anti-aliasing
                 and sub-pixel glyph placement forgiven. Strict ink_mismatch
                 sits near 0.2 on visually identical text; this one near 0.

Letters and Decks share a page box with LibreOffice's, so their pages are
compared whole, with no OCR and no alignment. A Tables capture is not a
page but the grid on screen, so against LibreOffice it is compared on
aligned cells, as the tier verdicts do it (compare.align): both sides are
cut to their cells, headings left out, and ours is resampled onto
LibreOffice's. An overall difference in size is therefore not in this
number; the tier verdict's `scale` metric holds it. Where LibreOffice
printed several pages and we captured one image, the page that shows our
sheet is scored (compare.sheet_reference, placed by OCR) and the rest are
not missing, except for the fixtures Tables writes page by page
(capture.PAGED_DUMP). A sheet that cannot be aligned is named on stderr and
scores 1.0.

No per-metric budgets: the number says how much of what either renderer
drew the other did not draw in the same place. With --overlay each page
gets pixel-N.png beside it: black where either has ink, red where only
LibreOffice has ink within 1 px, blue where only we do.

Prints one line per fixture (its worst page by ink_miss_1px) sorted worst first, and
writes OUT_DIR/pixel-<app>-<tier>.json.
"""

import argparse
import contextlib
import functools
import glob
import io
import json
import os
import re
import sys

import numpy as np
from PIL import Image

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import score_cache  # noqa: E402
from parallel import ordered_map  # noqa: E402
from scoreboard import scoreboard  # noqa: E402

INK = 200  # grey at or below this is ink, above it paper
APP_TIERS = ("A", "B", "C")  # captures of our app; --tier also takes a reference's pages


def page_no(path):
    return int(re.search(r"-(\d+)\.png$", path).group(1))


def grey(path, size=None):
    im = Image.open(path).convert("L")
    if size is not None and im.size != size:
        im = im.resize(size, Image.LANCZOS)
    return np.asarray(im, dtype=np.int16)


def near(mask, r=1):
    """mask grown by r pixels in every direction."""
    out = mask.copy()
    h, w = mask.shape
    for dy in range(-r, r + 1):
        for dx in range(-r, r + 1):
            out[max(dy, 0):h + min(dy, 0), max(dx, 0):w + min(dx, 0)] |= \
                mask[max(-dy, 0):h + min(-dy, 0), max(-dx, 0):w + min(-dx, 0)]
    return out


SHIFT = 40  # px a band may slide to meet its counterpart (band_miss)


def bands(ink):
    """Row ranges of `ink` holding ink, split at blank rows."""
    rows = np.where(ink.any(1))[0]
    if not len(rows):
        return []
    cuts = np.where(np.diff(rows) > 1)[0] + 1
    return [(int(g[0]), int(g[-1]) + 1) for g in np.split(rows, cuts)]


def band_miss(lo_ink, our_ink):
    """(missed, inked) over LibreOffice's bands, each at its best shift."""
    h = lo_ink.shape[0]
    near_ours = near(our_ink)
    near_lo = near(lo_ink)
    missed = inked = 0
    for top, bottom in bands(lo_ink):
        best = None
        for dy in range(-SHIFT, SHIFT + 1):
            t, b = top + dy, bottom + dy
            if t < 0 or b > h:
                continue
            lo_b = lo_ink[top:bottom]
            ours_b = our_ink[t:b]
            miss = int((lo_b & ~near_ours[t:b]).sum() + (ours_b & ~near_lo[top:bottom]).sum())
            ink = int((lo_b | ours_b).sum())
            if best is None or miss < best[0]:
                best = (miss, ink)
        if best:
            missed += best[0]
            inked += best[1]
    return missed, inked


def compare(lo_path, ours_path, tol, overlay_path=None):
    lo = grey(lo_path)
    return compare_grey(lo, grey(ours_path, (lo.shape[1], lo.shape[0])), tol, overlay_path)


def compare_grey(lo, ours, tol, overlay_path=None):
    """The metrics of two grey arrays of one size."""
    differs = np.abs(lo - ours) > tol
    inked = (lo <= INK) | (ours <= INK)
    n_ink = int(inked.sum())
    lo_ink, our_ink = lo <= INK, ours <= INK
    lo_only = lo_ink & ~near(our_ink)
    our_only = our_ink & ~near(lo_ink)
    bm, bi = band_miss(lo_ink, our_ink)
    result = {
        "band_miss": bm / bi if bi else 0.0,
        "ink_miss_1px": float((lo_only | our_only).sum() / n_ink) if n_ink else 0.0,
        "ink_mismatch": float((differs & inked).sum() / n_ink) if n_ink else 0.0,
        "page_mismatch": float(differs.mean()),
        "ink_pixels": n_ink,
    }
    if overlay_path:
        rgb = np.full(lo.shape + (3,), 255, dtype=np.uint8)
        rgb[lo_ink | our_ink] = (0, 0, 0)
        rgb[lo_only] = (220, 30, 30)
        rgb[our_only] = (30, 80, 220)
        Image.fromarray(rgb).save(overlay_path)
    return result


def score(pages, pages_ours):
    """A document's pixel miss: ink_miss_1px averaged over its pages, a
    page either side has and the other lacks counting as a full miss. 0.0
    is LibreOffice's pages to the pixel, 1.0 nothing in common."""
    total = sum(p["ink_miss_1px"] for p in pages.values())
    extra = max(0, pages_ours - len(pages))
    n = len(pages) + extra
    return (total + extra) / n if n else 1.0


def _pick_sheet_page(candidates, ours_path):
    # compare.py reads pages with OCR; load it only when a sheet needs it.
    import compare

    return compare.pick_sheet_page(candidates, ours_path)


def sheet_reference(pages, ours_path):
    """{1: path}: the printed page, among the first SHEET_CANDIDATES of
    `pages` ({n: path}), that starts our opening sheet. Excel's PDF follows
    each sheet's print area and prints every sheet, while Tables captures
    one sheet's grid, so scoring it against page 1 scored a workbook that
    opens on its third sheet against its cover (#1512 does this for
    LibreOffice, #1534 for Office)."""
    import compare

    first = [pages[n] for n in sorted(pages)[: compare.SHEET_CANDIDATES]]
    return {1: _pick_sheet_page(first, ours_path)}


def missed_page():
    return {"ink_mismatch": 1.0, "ink_miss_1px": 1.0, "band_miss": 1.0, "page_mismatch": None, "missing": True}


def aligned_sheet(d, name, tier, lo_pages, ours, tol, overlay):
    """(pages, reference pages) for one Tables capture against LibreOffice's
    print, compared on aligned cells. Reference pages we do not capture by
    design are left out of both; a PAGED_DUMP fixture's Tier A dump is one
    image per printed page, so there they are misses."""
    import compare as lab  # `compare` is this module's page comparison

    paged = tier == "A" and name in lab.PAGED_DUMP
    page_window = len(ours) == 1 and len(lo_pages) > 1
    expected = lo_pages if paged or not page_window else {1: lo_pages[min(lo_pages)]}
    try:
        if page_window:
            best, n = lab.sheet_reference(d, [lo_pages[n] for n in sorted(lo_pages)], ours[min(ours)])
            n = (n or 1) if paged else 1
            pairs = {n: (best, ours[min(ours)])}
            if not paged:
                expected = {n: best}
        else:
            pairs = {n: (lo_pages[n], ours[n]) for n in sorted(lo_pages) if n in ours}
            if pairs and not paged:
                expected = {n: lo_pages[n] for n in pairs}
        pages = {n: missed_page() for n in sorted(expected)}
        for n, (lo_path, ours_path) in pairs.items():
            ref, our, _scale = lab.align("tables", lo_path, ours_path, page_window)
            lo_grey, our_grey = (np.asarray(im.convert("L"), dtype=np.int16) for im in (ref, our))
            path = os.path.join(d, f"pixel-{n}.png") if overlay else None
            pages[n] = dict(compare_grey(lo_grey, our_grey, tol, path), reference=os.path.basename(lo_path))
    except Exception as e:  # one bad capture must not lose the board, nor pass
        print(f"pixel_diff: {name}: cannot align, scored 1.0: {type(e).__name__}: {e}", file=sys.stderr)
        pages = {n: missed_page() for n in sorted(expected)}
    return pages, expected


def saved_measure(d, filename, tol, overlay):
    """(entry, stderr) as an earlier run with these settings saved them, or
    None; also None when an overlay it drew is not there."""
    record = score_cache.load(d, filename, ("tol", "overlays", "entry", "log"))
    if record is None or record["tol"] != tol:
        return None
    if overlay and (record["overlays"] is None
                    or not all(os.path.exists(os.path.join(d, n)) for n in record["overlays"])):
        return None
    try:
        entry = record["entry"]
        # JSON keys are strings; page 10 must still sort after page 2.
        entry["pages"] = {int(n): page for n, page in entry["pages"].items()}
    except (AttributeError, KeyError, TypeError, ValueError):
        return None
    return entry, record["log"]


def measure_fixture(app, tier, tol, overlay, ref, d, reuse=False):
    """(name, entry) for one fixture directory, or None without reference
    pages; runs in a pool worker. With `reuse`, the entry a lab shard saved
    in `d` stands in for measuring it."""
    name = f"{app}/{os.path.basename(d)}"
    filename = f"score-pixel-{tier}-{ref}.json"
    saved = saved_measure(d, filename, tol, overlay) if reuse else None
    if saved:
        entry, log = saved
        sys.stderr.write(log)
        return name, entry
    score_cache.drop(d, filename)
    log = io.StringIO()
    with contextlib.redirect_stderr(log):
        entry = _measure(app, tier, tol, overlay, ref, d, name)
    sys.stderr.write(log.getvalue())
    if entry is None:
        return None
    stem = "pixel" if ref == "lo" else f"pixel-{ref}"
    overlays = None
    if overlay:
        overlays = [f for f in (f"{stem}-{n}.png" for n in entry["pages"]) if os.path.exists(os.path.join(d, f))]
    score_cache.save(d, filename, {"tol": tol, "overlays": overlays, "entry": entry, "log": log.getvalue()})
    return name, entry


def _measure(app, tier, tol, overlay, ref, d, name):
    on_cells = app == "tables" and ref == "lo" and tier in APP_TIERS
    lo_pages = {page_no(p): p for p in glob.glob(os.path.join(d, f"{ref}-[0-9]*.png"))}
    ours = {page_no(p): p for p in glob.glob(os.path.join(d, f"{tier}-[0-9]*.png"))}
    if not lo_pages:
        return None
    if ref == "office" and app == "tables" and 1 in ours and len(lo_pages) > 1:
        lo_pages = sheet_reference(lo_pages, ours[1])
    pages = {}
    if on_cells and ours:
        pages, lo_pages = aligned_sheet(d, name, tier, lo_pages, ours, tol, overlay)
    for n in sorted(set(lo_pages) - set(pages)):
        if n not in ours:
            pages[n] = missed_page()
            continue
        stem = "pixel" if ref == "lo" else f"pixel-{ref}"
        path = os.path.join(d, f"{stem}-{n}.png") if overlay else None
        pages[n] = compare(lo_pages[n], ours[n], tol, path)
    return {
        "score": score(pages, len(ours)),
        "band": float(np.mean([p["band_miss"] for p in pages.values()])),
        "worst": max(p["ink_miss_1px"] for p in pages.values()),
        "worst_strict": max(p["ink_mismatch"] for p in pages.values()),
        "worst_band": max(p["band_miss"] for p in pages.values()),
        "first_page": pages[min(pages)]["ink_miss_1px"],
        "pages_lo": len(lo_pages),
        "pages_ours": len(ours),
        "extra_pages": sorted(set(ours) - set(lo_pages)),
        "pages": pages,
    }


def measure(out, app, tier, tol, overlay, ref="lo", reuse=False):
    """{"<app>/<fixture>": entry} for every fixture of `app` LibreOffice
    rendered (or, with ref="office", of every one with a publisher Office
    PDF's pages, office-N.png: the Office reference tier, #1534). A fixture
    we failed to capture scores 1.0."""
    fixture = functools.partial(measure_fixture, app, tier, tol, overlay, ref, reuse=reuse)
    return dict(filter(None, ordered_map(fixture, sorted(glob.glob(os.path.join(out, app, "*"))))))


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("out")
    ap.add_argument("--app", action="append", help="app to measure (repeatable); default: every app in OUT")
    ap.add_argument("--tier", default="A")
    ap.add_argument("--tol", type=int, default=64)
    ap.add_argument("--ref", default="lo", choices=("lo", "office", "craft"),
                    help="reference pages to score against: LibreOffice's (lo-N.png), a publisher "
                         "Office PDF's (office-N.png, from office_render.py) or the Craft engines' "
                         "(craft-N.png, from craft_render.py)")
    ap.add_argument("--overlay", action="store_true")
    ap.add_argument("--reuse-scores", action="store_true", help="take a fixture's entry as a lab shard saved it")
    ap.add_argument("--scoreboard", metavar="FILE", help="write the ranked Markdown scoreboard here")
    ap.add_argument("--title", default="Pixel scoreboard")
    ap.add_argument("--previous", metavar="JSON", help="an earlier pixel-scores.json: adds a change column")
    ap.add_argument("--limit", type=int, help="scoreboard rows (default: all)")
    a = ap.parse_args(argv)

    apps = a.app or sorted(d for d in os.listdir(a.out) if os.path.isdir(os.path.join(a.out, d)) and d in ("letters", "tables", "decks"))
    report = {}
    suffix = "" if a.ref == "lo" else f"-{a.ref}"
    for app in apps:
        part = measure(a.out, app, a.tier, a.tol, a.overlay, a.ref, a.reuse_scores)
        report.update(part)
        with open(os.path.join(a.out, f"pixel-{app}-{a.tier}{suffix}.json"), "w") as f:
            json.dump(part, f, indent=1, sort_keys=True)
    # The scores alone, the shape --previous reads back.
    with open(os.path.join(a.out, f"pixel-scores{suffix}.json"), "w") as f:
        json.dump({k: round(v["score"], 4) for k, v in report.items()}, f, indent=1, sort_keys=True)
    if a.scoreboard:
        previous = None
        if a.previous and os.path.exists(a.previous):
            with open(a.previous) as f:
                previous = json.load(f)
        with open(a.scoreboard, "w") as f:
            f.write(scoreboard(report, a.title, previous, a.limit))
    for name, r in sorted(report.items(), key=lambda kv: -kv[1]["score"]):
        pc = "" if r["pages_lo"] == r["pages_ours"] else f"  pages {r['pages_ours']}/{r['pages_lo']}"
        print(f"{name:52} miss {r['score']:.3f}  band {r['band']:.3f}  p1 {r['first_page']:.3f}{pc}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
