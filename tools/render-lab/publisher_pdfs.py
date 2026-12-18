#!/usr/bin/env python3
"""Count real-corpus documents that have a publisher PDF made by Office (#1534).

The render lab scores against LibreOffice, a second implementation of the
Office formats. Where a publisher also posts a PDF exported by Microsoft
Office, that PDF is Office's own render of the document for free. This is
the first step of #1534: for each document in real_corpus/manifest.json,
read its publication page, find the PDF links, download each candidate and
read its Producer. A PDF counts as made by Office when the Producer names
Microsoft Office (Word, Excel, PowerPoint or "Microsoft 365").

It mostly counts. Revision matching has started with page count only: each
candidate records `pages` and `pages_match` (equal to the manifest's
`lo_pages`), and a row's `office_page_match` says an Office PDF has the right
page count. Text overlap (with --fixtures) is next; dates are still to do.

Standard library only. Producer is read from the Info dictionary and the XMP
packet, looking inside Flate-compressed streams too (object streams hold the
Info dictionary in many PDFs). A PDF where neither names a producer is
reported as `unknown`.

Usage: publisher_pdfs.py [--app APP] [--out FILE] [--max-pdf-mb N]
Writes JSON to --out (default: stdout) and a summary table to stderr.
"""

import argparse
import json
import os
import re
import sys
import urllib.parse
import subprocess
import urllib.request
import zipfile
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
CORPUS = os.path.join(HERE, "real_corpus", "manifest.json")
UA = {"User-Agent": "gtk-office-suite render lab"}

OFFICE = re.compile(r"microsoft\W*(?:\W*office|word|excel|power\s*point|365)", re.I)
HREF = re.compile(r"""href\s*=\s*["']([^"']+)["']""", re.I)
PDF_URL = re.compile(r"\.pdf(?:$|[?#])", re.I)
INFO_PRODUCER = re.compile(rb"/Producer\s*(\((?:\\.|[^\\)])*\)|<[0-9A-Fa-f\s]*>)")
INFO_CREATOR = re.compile(rb"/Creator\s*(\((?:\\.|[^\\)])*\)|<[0-9A-Fa-f\s]*>)")
XMP = re.compile(rb"<(pdf:Producer|xmp:CreatorTool)>([^<]*)<")
STREAM = re.compile(rb"stream\r?\n(.*?)endstream", re.S)


def get(url, limit=None, timeout=60):
    req = urllib.request.Request(url, headers=UA)
    with urllib.request.urlopen(req, timeout=timeout) as r:
        data = r.read(limit + 1) if limit else r.read()
    if limit and len(data) > limit:
        raise ValueError(f"over {limit} bytes")
    return data


def pdf_links(page_url, html):
    """PDF links on a publication page, absolute and de-duplicated."""
    seen = []
    for href in HREF.findall(html):
        url = urllib.parse.urljoin(page_url, href.replace("&amp;", "&"))
        if PDF_URL.search(url) and url not in seen:
            seen.append(url)
    return seen


def _text(raw):
    raw = raw.strip()
    if raw.startswith(b"<"):
        hexed = re.sub(rb"\s", b"", raw[1:-1])
        if len(hexed) % 2:
            hexed += b"0"
        b = bytes.fromhex(hexed.decode())
        return b[2:].decode("utf-16-be", "replace") if b[:2] == b"\xfe\xff" else b.decode("latin-1")
    return re.sub(rb"\\(.)", rb"\1", raw[1:-1]).decode("latin-1")


def producers(pdf):
    """Producer / Creator strings found in the PDF, including compressed streams."""
    chunks = [pdf]
    for m in STREAM.finditer(pdf):
        try:
            chunks.append(zlib.decompress(m.group(1)))
        except zlib.error:
            pass
    found = []
    for c in chunks:
        for rx in (INFO_PRODUCER, INFO_CREATOR):
            found += [_text(m) for m in rx.findall(c)]
        found += [m[1].decode("utf-8", "replace") for m in XMP.findall(c)]
    return list(dict.fromkeys(f for f in found if f.strip()))


PAGE_LEAF = re.compile(rb"/Type\s*/Page(?![A-Za-z])")
PAGES_COUNT = re.compile(rb"/Type\s*/Pages(?![A-Za-z])[^>]*?/Count\s+(\d+)|/Count\s+(\d+)[^>]*?/Type\s*/Pages(?![A-Za-z])", re.S)


def _chunks(pdf):
    yield pdf
    for m in STREAM.finditer(pdf):
        try:
            yield zlib.decompress(m.group(1))
        except zlib.error:
            pass


def page_count(pdf):
    """Page count: the largest /Count of a Pages node, else the number of Page leaves; None if unreadable."""
    counts, leaves = [], 0
    for c in _chunks(pdf):
        counts += [int(a or b) for a, b in PAGES_COUNT.findall(c)]
        leaves += len(PAGE_LEAF.findall(c))
    return max(counts) if counts else (leaves or None)


def revision_check(entry, pages):
    """First revision test: does the PDF have as many pages as our reference render of the document?

    Page count alone cannot prove a match (text overlap and dates are still to
    do), but a different count rules the PDF out. Returns True, False, or None
    when either count is unknown.
    """
    want = entry.get("lo_pages")
    if not want or not pages:
        return None
    return pages == want


MIN_OVERLAP = 0.8
WORD = re.compile(r"[^\W_]{2,}", re.U)
OOXML_TEXT = re.compile(r"<(?:w|a|x):t(?:\s[^>]*)?>([^<]*)<|<t(?:\s[^>]*)?>([^<]*)<")


def words(text):
    return {w.lower() for w in WORD.findall(text)}


def document_text(path):
    """Text of a .docx/.xlsx/.pptx read straight from its XML parts ('' if unreadable)."""
    out = []
    try:
        with zipfile.ZipFile(path) as z:
            for n in z.namelist():
                if re.match(r"(word/document|xl/sharedStrings|ppt/slides/slide\d+)\.xml$", n):
                    xml = z.read(n).decode("utf-8", "replace")
                    out += [a or b for a, b in OOXML_TEXT.findall(xml)]
    except (OSError, zipfile.BadZipFile):
        return ""
    return " ".join(out)


def pdf_text(pdf):
    """Text of a PDF via pdftotext ('' if it is missing or fails)."""
    try:
        r = subprocess.run(["pdftotext", "-", "-"], input=pdf, capture_output=True, timeout=120)
    except (OSError, subprocess.SubprocessError):
        return ""
    return r.stdout.decode("utf-8", "replace") if r.returncode == 0 else ""


def text_overlap(doc_text, pdf_txt):
    """Share of the document's distinct words that also appear in the PDF; None when either has none."""
    a, b = words(doc_text), words(pdf_txt)
    if not a or not b:
        return None
    return len(a & b) / len(a)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app")
    ap.add_argument("--out")
    ap.add_argument("--fixtures", help="directory holding the fetched corpus files, for text-overlap matching")
    ap.add_argument("--max-pdf-mb", type=int, default=40)
    args = ap.parse_args()

    corpus = [e for e in json.load(open(CORPUS)) if not args.app or e["app"] == args.app]
    pages = {}
    results = []
    for e in corpus:
        row = {"app": e["app"], "feature": e["feature"], "page": e["page"], "candidates": [], "office": False, "office_page_match": False, "office_text_match": False}
        try:
            if e["page"] not in pages:
                pages[e["page"]] = get(e["page"]).decode("utf-8", "replace")
            links = pdf_links(e["page"], pages[e["page"]])
        except Exception as ex:
            row["error"] = f"page: {ex}"
            results.append(row)
            continue
        for url in links[:25]:
            cand = {"url": url}
            try:
                pdf = get(url, args.max_pdf_mb << 20)
                found = producers(pdf)
                cand["producer"] = found
                cand["office"] = any(OFFICE.search(f) for f in found)
                cand["pages"] = page_count(pdf)
                cand["pages_match"] = revision_check(e, cand["pages"])
                if args.fixtures and cand["office"] and cand["pages_match"] is not False:
                    ov = text_overlap(document_text(os.path.join(args.fixtures, e["file"])), pdf_text(pdf))
                    cand["text_overlap"] = None if ov is None else round(ov, 3)
                    cand["text_match"] = None if ov is None else ov >= MIN_OVERLAP
                if not found:
                    cand["note"] = "unknown"
            except Exception as ex:
                cand["error"] = str(ex)
            row["candidates"].append(cand)
            row["office"] = row["office"] or cand.get("office", False)
            row["office_page_match"] = row.get("office_page_match", False) or (
                cand.get("office", False) and cand.get("pages_match") is True)
            row["office_text_match"] = row.get("office_text_match", False) or (
                cand.get("office", False) and cand.get("pages_match") is True and cand.get("text_match") is True)
        results.append(row)

    out = json.dumps(results, indent=1)
    if args.out:
        open(args.out, "w").write(out + "\n")
    else:
        print(out)
    print(f"{'app':8} {'documents':>9} {'with PDF link':>13} {'Office PDF':>10} {'page match':>10} {'text match':>10}", file=sys.stderr)
    for app in sorted({r["app"] for r in results}):
        rs = [r for r in results if r["app"] == app]
        print(f"{app:8} {len(rs):9} {sum(bool(r['candidates']) for r in rs):13} "
              f"{sum(r['office'] for r in rs):10} "
              f"{sum(r['office_page_match'] for r in rs):10} "
              f"{sum(r['office_text_match'] for r in rs):10}", file=sys.stderr)


if __name__ == "__main__":
    main()
