#!/usr/bin/env python3
"""Render cached publisher Office PDFs and report where Office and
LibreOffice disagree (#1534).

publisher_pdfs.py --refs-out lists the corpus documents whose publisher
posted a PDF exported by Microsoft Office, with the PDF cached by document
hash. This rasterizes each cached PDF beside LibreOffice's reference as
<out>/<app>/<feature>/office-<n>.png (+ .txt), at the same 96 DPI as
lo_render.py, then writes <out>/office-vs-lo.json: for each document, the
page counts and the share of words the two engines both print. A document
where they differ is one where chasing LibreOffice's rendering may not match
what Office users see (the crime-supervisor footer text box, hidden slides).

Scoring our renders against these pages is pixel_diff.py's job. Spreadsheets
are rasterized too, but left out of the disagreement report: Excel's PDF
follows each sheet's print area and page setup, so its page count and words
are not comparable with Calc's whole-workbook print. pixel_diff.py matches
our opening sheet to the printed page that starts it.

Usage: office_render.py <refs.json> <out-dir>
Run after lo_render.py so the lo-* pages exist.
"""

import json
import os
import re
import sys
from collections import Counter

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import lo_render  # noqa: E402

# Below this share of shared words, or with unequal page counts, the two
# engines are reported as disagreeing.
MIN_AGREEMENT = 0.9
# Apps whose Office PDF is rasterized.
APPS = ("letters", "tables", "decks")
# Apps whose Office PDF is a print layout of the same pages we draw, so its
# pages can be compared one for one with LibreOffice's.
PAGED_APPS = ("letters", "decks")


def render_refs(refs, out):
    """Rasterize each ref's cached PDF into <out>/<app>/<feature>/office-<n>.png.
    Returns the "app/feature" names rendered."""
    done = []
    for ref in refs:
        pdf = ref.get("cached_pdf")
        if ref["app"] not in APPS or not pdf or not os.path.exists(pdf):
            continue
        name = f"{ref['app']}/{ref['feature']}"
        try:
            n = lo_render.rasterize(pdf, os.path.join(out, name), prefix="office")
        except Exception as e:  # keep going; the report shows the gap
            print(f"office {name}: FAILED {e}", file=sys.stderr)
            continue
        print(f"office {name}: {n} page(s)")
        done.append(name)
    return done


def _words(d, prefix):
    bag = Counter()
    pages = [f for f in os.listdir(d) if re.fullmatch(rf"{prefix}-\d+\.png", f)]
    for f in pages:
        try:
            with open(os.path.join(d, f[:-4] + ".txt"), encoding="utf-8") as t:
                bag.update(re.findall(r"\w+", t.read().lower()))
        except OSError:
            pass
    return len(pages), bag


def agreement(d, app="letters"):
    """How far Office's and LibreOffice's pages for one document agree, or
    None when either engine has no pages in `d` or `app` prints sheets."""
    if app not in PAGED_APPS:
        return None
    pages_lo, lo = _words(d, "lo")
    pages_office, office = _words(d, "office")
    if not pages_lo or not pages_office:
        return None
    total = max(sum(lo.values()), sum(office.values()))
    overlap = sum((lo & office).values()) / total if total else 1.0
    match = pages_lo == pages_office
    return {
        "pages_lo": pages_lo,
        "pages_office": pages_office,
        "pages_match": match,
        "word_overlap": round(overlap, 3),
        "disagrees": not match or overlap < MIN_AGREEMENT,
    }


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    refs_path, out = sys.argv[1:]
    with open(refs_path) as f:
        refs = json.load(f)
    report = {}
    for name in render_refs(refs, out):
        got = agreement(os.path.join(out, name), name.split("/")[0])
        if got:
            report[name] = got
    with open(os.path.join(out, "office-vs-lo.json"), "w") as f:
        json.dump(report, f, indent=1, sort_keys=True)
        f.write("\n")
    bad = [n for n, r in report.items() if r["disagrees"]]
    print(f"office vs LibreOffice: {len(report)} compared, {len(bad)} disagree")
    for n in bad:
        r = report[n]
        print(f"  {n}: pages {r['pages_office']} vs {r['pages_lo']}, words shared {r['word_overlap']}")


if __name__ == "__main__":
    main()
