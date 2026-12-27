#!/usr/bin/env python3
"""Add each app's edited-and-saved document to the fixture manifest (#1201).

A fixture proves we draw what we read. This proves we write what we draw:
tests/gui/test_edit_render.py edits a new document through the real GUI
(type, bold, a bullet / a cell format / a shape), saves it with Save As
and reopens it. Run here with EDIT_RENDER_OUT pointing into the fixtures
directory, each saved file joins manifest.json as `<app>/<feature>`
(`edited-journey`, and Decks' range-formatted `rich-text-edited`, DCK-007),
so the rest of the lab treats it like any fixture: LibreOffice renders the
saved file (lo_render.py), our app opens it (capture.py), and compare.py
scores and ratchets the pair.

A journey that fails leaves its fixture out of the manifest; the ratchet
then reports the baselined verdicts as gone to `missing`, which fails the
lab, so a broken save path cannot pass by producing no file.

The report job, which compares every app's captures without re-running
the labs, uses --manifest-only: the entries alone, for compare.py to look
up the captures each lab uploaded.

Usage: edit_journeys.py <fixtures-dir> [--app APP] [--shard I/N] [--manifest-only]
"""

import argparse
import json
import os
import subprocess
import sys

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from fetch_real_corpus import parse_shard  # noqa: E402
from shards import journey_shard  # noqa: E402

# (app, feature, journey, extension, what the fixture shows)
JOURNEYS = [
    ("letters", "edited-journey", "LettersEditRenderJourney", "docx",
     "A paragraph ending in two bold words, then a bulleted item, then a table cell entry, as typed and saved by Letters"),
    ("tables", "edited-journey", "TablesEditRenderJourney", "xlsx",
     "Item/Amount header in bold over two rows (Paper 12, Ink 30), as entered and saved by Tables"),
    ("decks", "edited-journey", "DecksEditRenderJourney", "pptx",
     "One slide with a double-click-edited title and an added shape, as saved and reopened by Decks"),
    ("decks", "rich-text-edited", "DecksRichTextEditRenderJourney", "pptx",
     "A text box typed in place: 'Alpha Beta Gamma' with only Beta, selected by keys, bold, underlined "
     "and red, then a second, centred italic paragraph, as saved by Decks"),
]
FEATURES = {feature for _, feature, _, _, _ in JOURNEYS}


def print_like_the_fixtures(xlsx):
    """Give a saved workbook's sheets the print options every Tables
    fixture gets in fixtures.py: row and column headings on, gridlines
    off. Tables draws headings on screen and has no print-headings
    setting of its own, so without them LibreOffice's PDF lacks the
    headings our capture shows, and the comparison measures that (and the
    shift it causes) instead of the cells. Only the print options change;
    the parts the app wrote are otherwise left byte for byte, and an
    existing <printOptions> is replaced."""
    import re
    import shutil
    import zipfile
    tmp = xlsx + ".tmp"
    with zipfile.ZipFile(xlsx) as src, zipfile.ZipFile(tmp, "w", zipfile.ZIP_DEFLATED) as dst:
        for item in src.infolist():
            data = src.read(item.filename)
            if re.fullmatch(r"xl/worksheets/sheet\d+\.xml", item.filename):
                xml = re.sub(r"<printOptions[^>]*/>", "", data.decode("utf-8"))
                opts = '<printOptions headings="1" gridLines="0"/>'
                # CT_Worksheet order: printOptions comes just before pageMargins.
                if "<pageMargins" in xml:
                    xml = xml.replace("<pageMargins", opts + "<pageMargins", 1)
                else:
                    xml = xml.replace("</worksheet>", opts + "</worksheet>", 1)
                data = xml.encode("utf-8")
            dst.writestr(item, data)
    shutil.move(tmp, xlsx)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("fixtures")
    ap.add_argument("--app")
    ap.add_argument("--shard", type=parse_shard, help="I/N: run only this shard of the journeys")
    ap.add_argument("--manifest-only", action="store_true")
    args = ap.parse_args()

    fixtures = os.path.abspath(args.fixtures)
    manifest_path = os.path.join(fixtures, "manifest.json")
    manifest = json.load(open(manifest_path))
    manifest = [fx for fx in manifest if fx["feature"] not in FEATURES]
    out = os.path.join(fixtures, "edited")
    failures = 0
    journeys = journey_shard(JOURNEYS, *args.shard) if args.shard else JOURNEYS
    if args.app:
        journeys = [j for j in journeys if j[0] == args.app]
    if not args.manifest_only:
        # Written first, so a journey that fails (or takes this script down)
        # still has its baselined verdicts reported as missing.
        with open(os.path.join(fixtures, "journeys.json"), "w") as f:
            json.dump([f"{app}/{feature}" for app, feature, *_ in journeys], f)
    for app, feature, journey, ext, expect in journeys:
        saved = os.path.join(out, app, f"{feature}.{ext}")
        if not args.manifest_only:
            if os.path.exists(saved):
                os.remove(saved)
            env = dict(os.environ, EDIT_RENDER_OUT=out)
            run = subprocess.run(
                [os.path.join(REPO, "tests/gui/run_gui_tests.sh"), "test_edit_render.py", "-k", journey],
                env=env, cwd=REPO,
            )
            if run.returncode != 0 or not os.path.exists(saved):
                failures += 1
                print(f"edit {app}: journey failed; no {feature} fixture", file=sys.stderr)
                continue
            if app == "tables":
                print_like_the_fixtures(saved)
        manifest.append({
            "app": app,
            "feature": feature,
            "file": os.path.relpath(saved, fixtures),
            "expect": expect,
            "needs": None,
        })
        print(f"edit {app}: {os.path.relpath(saved, fixtures)}")
    with open(manifest_path, "w") as f:
        json.dump(manifest, f, indent=2)
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
