#!/usr/bin/env python3
"""Render every fixture in a manifest with LibreOffice: document -> PDF ->
one PNG per page/slide at 96 DPI (the density our apps draw at 100% zoom).

Output: <out>/<app>/<feature>/lo-<page>.png, and lo-<page>.txt beside it:
the page's text layer, which tells the scorer what LibreOffice printed so it
can set aside what OCR misreads in the reference (compare.reference_words).

Usage: lo_render.py <fixtures-dir> <out-dir> [--app APP]
"""

import argparse
import glob
import json
import os
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from timing import timed  # noqa: E402

DPI = 96


def soffice():
    for name in ("soffice", "libreoffice"):
        path = shutil.which(name)
        if path:
            return path
    sys.exit("lo_render: LibreOffice (soffice) not found")


def csv_filter(src):
    """Calc's CSV import filter for `src` when it is delimited text whatever
    its name says (a GOV.UK statistics download served as .xlsx is a Latin-1
    CSV), else None. Without it LibreOffice's type detection opens such a
    file in Writer, and the Tables reference is a page of monospace text.
    The delimiter and character set are chosen as Tables' reader chooses
    them (tables-core io::load_delimited_into_engine)."""
    with open(src, "rb") as f:
        head = f.read(65536)
    if head[:4] == b"PK\x03\x04" or head[:8] == bytes.fromhex("D0CF11E0A1B11AE1"):
        return None
    if any(b == 0 or (b < 0x20 and b not in b"\t\n\r\x0c") for b in head[:512]):
        return None  # binary: not a table of text
    try:
        text = head.decode("utf-8")
        charset = 76  # UTF-8
    except UnicodeDecodeError as e:
        if e.start >= len(head) - 3 and len(head) == 65536:
            # A multi-byte character cut by the read, not Latin-1.
            text = head[: e.start].decode("utf-8")
            charset = 76
        else:
            text = head.decode("latin-1")
            charset = 12  # ISO-8859-1
    if not text.strip() or text.lstrip().startswith("<"):
        return None  # empty or markup: not a table of text
    if src.lower().endswith(".csv"):
        delim = ","
    else:
        # The first record's delimiters outside quoted fields.
        counts, quoted = {",": 0, "\t": 0, ";": 0}, False
        for ch in text:
            if ch == '"':
                quoted = not quoted
            elif ch in "\r\n" and not quoted:
                break
            elif ch in counts and not quoted:
                counts[ch] += 1
        delim = max(counts, key=lambda d: (counts[d], d == ","))
        if not counts[delim]:
            delim = ","
    return f"Text - txt - csv (StarCalc):{ord(delim)},34,{charset},1"


def unscaled_copy(src, tmpdir):
    """A copy of workbook `src` that prints at 100%, or `src` itself when it
    already does (or is not an xlsx or ods package).

    Tables draws a sheet's cells at their own size, as Excel and Calc show
    them, whatever the sheet's page setup says about printing: a print scale
    (`pageSetup scale`) or fit to page (`pageSetUpPr fitToPage`) shrinks the
    printout, not the grid. Printed so, LibreOffice's reference drew every
    cell at 46-67% of its size in the real workbooks that set one, and the
    scale metric read a correct grid as 1.5-2.2x too big. The screen tiers
    compare cells against cells, so the reference prints them at their own
    size; the export lab keeps the file's print settings."""
    import re
    import zipfile

    if not zipfile.is_zipfile(src):
        return src
    scaled = re.compile(r'(<(?:\w+:)?pageSetup\b[^>]*?)\s(?:scale|fitToWidth|fitToHeight)="[^"]*"')
    fit = re.compile(r'(<(?:\w+:)?pageSetUpPr\b[^>]*?)\sfitToPage="(?:1|true)"')
    # ods: a page layout's `style:scale-to="80%"`, or fit to pages
    # (`scale-to-pages`, `scale-to-X`/`-Y`), in styles.xml.
    ods_scaled = re.compile(r'(<style:page-layout-properties\b[^>]*?)\sstyle:scale-to(?:-pages|-X|-Y)?="[^"]*"')
    changed, parts = False, []
    with zipfile.ZipFile(src) as z:
        for info in z.infolist():
            data = z.read(info.filename)
            xlsx_sheet = info.filename.startswith("xl/worksheets/") and info.filename.endswith(".xml")
            if xlsx_sheet or info.filename == "styles.xml":
                text = data.decode("utf-8", "replace")
                new = text
                for pat in ((scaled, fit) if xlsx_sheet else (ods_scaled,)):
                    while True:
                        nxt = pat.sub(r"\1", new)
                        if nxt == new:
                            break
                        new = nxt
                if new != text:
                    changed = True
                    data = new.encode("utf-8")
            parts.append((info, data))
    if not changed:
        return src
    out = os.path.join(tmpdir, "unscaled", os.path.basename(src))
    os.makedirs(os.path.dirname(out), exist_ok=True)
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
        for info, data in parts:
            z.writestr(info, data)
    return out


def to_pdf(src, outdir, profile, app=None, unscale=True):
    # A private profile per run: a shared one serializes conversions and
    # carries state (recent files, first-start dialogs) between runs.
    infilter = csv_filter(src) if app == "tables" else None
    # The screen tiers compare a sheet's cells at their own size, so their
    # reference is printed unscaled (unscaled_copy). The export lab compares
    # printouts, which keep the file's print settings (`--keep-print-scale`).
    if app == "tables" and not infilter and unscale:
        src = unscaled_copy(src, outdir)
    subprocess.run(
        [
            soffice(),
            f"-env:UserInstallation=file://{profile}",
            "--headless",
            "--norestore",
            *([f"--infilter={infilter}"] if infilter else []),
            "--convert-to",
            "pdf",
            "--outdir",
            outdir,
            src,
        ],
        check=True,
        capture_output=True,
        timeout=180,
    )
    pdf = os.path.join(outdir, os.path.splitext(os.path.basename(src))[0] + ".pdf")
    if not os.path.exists(pdf):
        raise RuntimeError(f"no PDF produced for {src}")
    return pdf


def print_version():
    """Say in the job log which LibreOffice draws the references, and return
    that line for each fixture's lo-version.log, which the render artifact
    keeps. Not a lo-*.txt: those are page text layers."""
    try:
        run = subprocess.run([soffice(), "--version"], check=True, capture_output=True, text=True, timeout=60)
        line = run.stdout.strip()
    except (OSError, subprocess.SubprocessError) as e:
        line = f"LibreOffice version unknown: {e}"
    print(f"lo  {line}", flush=True)
    return line


def rasterize(pdf, dest_dir, prefix="lo"):
    """PDF -> <prefix>-<n>.png (+ .txt) in dest_dir. `prefix` is "lo" for
    LibreOffice's reference; office_render.py uses "office" for a publisher's
    Office PDF, so the two sit side by side and neither overwrites the other."""
    os.makedirs(dest_dir, exist_ok=True)
    for old in glob.glob(os.path.join(dest_dir, f"{prefix}-*.png")) + glob.glob(os.path.join(dest_dir, f"{prefix}-*.txt")):
        os.remove(old)
    subprocess.run(
        ["pdftoppm", "-r", str(DPI), "-png", pdf, os.path.join(dest_dir, prefix)],
        check=True,
        capture_output=True,
    )
    # pdftoppm zero-pads by page count (lo-1 / lo-01); normalize to lo-<n>.
    pages = sorted(glob.glob(os.path.join(dest_dir, f"{prefix}-*.png")))
    for i, p in enumerate(pages, start=1):
        os.rename(p, os.path.join(dest_dir, f"{prefix}-{i}.tmp"))
    for i in range(1, len(pages) + 1):
        os.rename(os.path.join(dest_dir, f"{prefix}-{i}.tmp"), os.path.join(dest_dir, f"{prefix}-{i}.png"))
        # Best effort: without it the scorer keeps every OCR read.
        subprocess.run(
            ["pdftotext", "-f", str(i), "-l", str(i), "-enc", "UTF-8", pdf, os.path.join(dest_dir, f"{prefix}-{i}.txt")],
            capture_output=True,
        )
    return len(pages)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("fixtures")
    ap.add_argument("out")
    ap.add_argument("--app")
    ap.add_argument(
        "--keep-print-scale",
        action="store_true",
        help="print Tables files at their own print scale and fit (the export lab's printouts), not unscaled",
    )
    args = ap.parse_args()
    version = print_version()

    manifest = json.load(open(os.path.join(args.fixtures, "manifest.json")))
    profile = tempfile.mkdtemp(prefix="render-lab-lo-")
    failures = 0
    with tempfile.TemporaryDirectory() as tmp:
        for fx in manifest:
            if args.app and fx["app"] != args.app:
                continue
            dest = os.path.join(args.out, fx["app"], fx["feature"])
            os.makedirs(dest, exist_ok=True)
            with open(os.path.join(dest, "lo-version.log"), "w") as log:
                log.write(version + "\n")
            try:
                with timed(args.out, f"{fx['app']}/{fx['feature']}", "reference"):
                    pdf = to_pdf(os.path.join(args.fixtures, fx["file"]), tmp, profile, fx["app"], unscale=not args.keep_print_scale)
                    n = rasterize(pdf, dest)
                print(f"lo  {fx['app']}/{fx['feature']}: {n} page(s)")
            except Exception as e:  # keep going; the report shows the gap
                failures += 1
                print(f"lo  {fx['app']}/{fx['feature']}: FAILED {e}", file=sys.stderr)
    shutil.rmtree(profile, ignore_errors=True)
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
