#!/usr/bin/env python3
"""Render the Office-format fixtures with the Craft engines, a second
reference beside LibreOffice's.

WordCraft, GridCraft and DeckCraft (github.com/storytold) are clean-room,
pure-Rust implementations of Word, Excel and PowerPoint layout, MIT/Apache
licensed, with headless converters:

    wordcraft-cli convert in.docx out.pdf
    gridcraft-cli convert in.xlsx out.pdf
    deckcraft-cli convert in.pptx out.pdf

They aim at what Office shows, where LibreOffice is a second implementation
with its own choices (font substitution most visibly: a Calibri deck set in
a wider face wraps every line differently). Neither is Office, so this is a
second opinion, not the gate: the ratchet still scores against LibreOffice.
Where the two references agree, a difference from both is ours; where they
disagree, the page is one to check before chasing either.

Each document goes to PDF and then, as lo_render.py does it, one PNG per
page at 96 DPI with the page's text beside it:
<out>/<app>/<feature>/craft-<page>.png (+ .txt). Score them with

    pixel_diff.py OUT --ref craft              # ours against Craft
    pixel_diff.py OUT --ref craft --tier lo    # LibreOffice against Craft

Only the Office Open XML formats are rendered. GridCraft imports an .ods
as data alone (no formatting, widths or number formats), and the others do
not open ODF at all, so an OpenDocument fixture has no Craft reference.

The engines are found on PATH, or in --craft-bin, or $CRAFT_BIN. A missing
engine skips its documents with a note instead of failing the run: the
LibreOffice reference does not depend on this one.

Usage: craft_render.py <fixtures-dir> <out-dir> [--app APP] [--craft-bin DIR]
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from lo_render import rasterize  # noqa: E402

# Extension -> the engine that renders it. Macro-enabled and template
# variants share their format's engine.
ENGINES = {
    ".docx": "wordcraft-cli",
    ".docm": "wordcraft-cli",
    ".dotx": "wordcraft-cli",
    ".xlsx": "gridcraft-cli",
    ".xlsm": "gridcraft-cli",
    ".xltx": "gridcraft-cli",
    ".pptx": "deckcraft-cli",
    ".pptm": "deckcraft-cli",
    ".potx": "deckcraft-cli",
}


def engine_for(path):
    """The Craft converter for `path`, by extension, or None for a format
    Craft does not render faithfully (ODF, CSV, legacy binary)."""
    return ENGINES.get(os.path.splitext(path)[1].lower())


def find_engine(name, bin_dir=None):
    for d in (bin_dir, os.environ.get("CRAFT_BIN")):
        if d:
            p = os.path.join(d, name)
            if os.access(p, os.X_OK):
                return p
    return shutil.which(name)


def to_pdf(engine, src, outdir):
    pdf = os.path.join(outdir, os.path.splitext(os.path.basename(src))[0] + ".pdf")
    subprocess.run([engine, "convert", src, pdf], check=True, capture_output=True, timeout=180)
    if not os.path.exists(pdf):
        raise RuntimeError(f"no PDF produced for {src}")
    return pdf


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("fixtures")
    ap.add_argument("out")
    ap.add_argument("--app")
    ap.add_argument("--craft-bin", help="directory holding wordcraft-cli, gridcraft-cli and deckcraft-cli")
    args = ap.parse_args(argv)

    manifest = json.load(open(os.path.join(args.fixtures, "manifest.json")))
    failures = 0
    missing = set()
    with tempfile.TemporaryDirectory() as tmp:
        for fx in manifest:
            if args.app and fx["app"] != args.app:
                continue
            name = engine_for(fx["file"])
            if name is None:
                continue
            engine = find_engine(name, args.craft_bin)
            if engine is None:
                missing.add(name)
                continue
            dest = os.path.join(args.out, fx["app"], fx["feature"])
            try:
                pdf = to_pdf(engine, os.path.join(args.fixtures, fx["file"]), tmp)
                n = rasterize(pdf, dest, prefix="craft")
                print(f"craft {fx['app']}/{fx['feature']}: {n} page(s)")
            except Exception as e:  # keep going; the report shows the gap
                failures += 1
                print(f"craft {fx['app']}/{fx['feature']}: FAILED {e}", file=sys.stderr)
    for name in sorted(missing):
        print(f"craft: {name} not found (PATH, --craft-bin or $CRAFT_BIN); its documents have no Craft reference", file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
