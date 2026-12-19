#!/usr/bin/env python3
"""Count real-corpus documents that have a publisher PDF made by Office (#1534).

The render lab scores against LibreOffice, a second implementation of the
Office formats. Where a publisher also posts a PDF exported by Microsoft
Office, that PDF is Office's own render of the document for free. This is
the first step of #1534: for each document in real_corpus/manifest.json,
read its publication page, find the PDF links, download each candidate and
read its Producer. A PDF counts as made by Office when the Producer names
Microsoft Office (Word, Excel, PowerPoint or "Microsoft 365").

It mostly counts. Revision matching has page count, and text overlap when
`--fixtures DIR` names the fetched corpus files. Each candidate records
`pages`/`pages_match`, and with fixtures `text_overlap`/`text_match` plus
`pdf_dates`/`document_dates`/`date_match` (from PDF info/XMP and the
document's OOXML `docProps/core.xml`). A row's `office_page_match`,
`office_text_match` and `office_date_match` say an Office PDF matched on
those checks. Date matching is a revision hint, not proof: a match means a
date is shared; `None` means no comparable date was found.

When a row has an Office candidate not ruled out by page count, the script
selects the best revision-matched candidate (`selected`). `--download-dir`
caches the selected PDF as `<doc-sha256>.pdf` (keyed by the source
document hash, so it regenerates only when the corpus changes) and
`--refs-out` writes a small manifest of those selected Office reference
PDFs. This is the publisher-PDF-only reference source (free, no
licence/runner decision); non-publisher sources (Graph/Wine/Windows) need
a maintainer choice. `office_render.py <refs.json> <out>` then renders those
PDFs as pages beside LibreOffice's and reports where the two disagree.

Standard library only. Producer is read from the Info dictionary and the XMP
packet, looking inside Flate-compressed streams too (object streams hold the
Info dictionary in many PDFs). A PDF where neither names a producer is
reported as `unknown`.

Usage: publisher_pdfs.py [--app APP] [--out FILE] [--max-pdf-mb N]
       [--fixtures DIR] [--download-dir DIR] [--refs-out FILE]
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
PDF_DATE = re.compile(rb"/(?:CreationDate|ModDate)\s*\((D:[^)]*)\)")
XMP_DATE = re.compile(rb"<(?:xmp:CreateDate|xmp:ModifyDate|xmp:MetadataDate|dc:date)>([^<]+)<")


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


def _ymd(value):
    """A YYYY-MM-DD date parsed from a PDF date (D:YYYYMMDD...), ISO string, or None."""
    if not value:
        return None
    s = value.decode("latin-1", "replace") if isinstance(value, bytes) else value
    m = re.search(r"D:?(\d{4})(\d{2})(\d{2})", s) or re.search(r"(\d{4})-(\d{2})-(\d{2})", s)
    if not m:
        return None
    y, mo, d = (int(m.group(1)), int(m.group(2)), int(m.group(3)))
    if not (1900 <= y <= 2100 and 1 <= mo <= 12 and 1 <= d <= 31):
        return None
    return f"{y:04d}-{mo:02d}-{d:02d}"


def pdf_dates(pdf):
    """Distinct YYYY-MM-DD dates found in the PDF's Info dictionary and XMP."""
    found = []
    for c in _chunks(pdf):
        found += [_ymd(m.group(1)) for m in PDF_DATE.finditer(c)]
        found += [_ymd(m.group(1)) for m in XMP_DATE.finditer(c)]
    out = []
    for d in found:
        if d and d not in out:
            out.append(d)
    return out


def document_dates(path):
    """Distinct YYYY-MM-DD dates from an OOXML document's docProps/core.xml."""
    try:
        with zipfile.ZipFile(path) as z:
            core = z.read("docProps/core.xml")
    except (OSError, KeyError, zipfile.BadZipFile):
        return []
    # Pull dcterms:created/modified values (W3CDTF). Keep it simple/stdlib.
    vals = []
    for tag in (b"dcterms:created", b"dcterms:modified"):
        m = re.search(rb"<" + tag + rb"\b[^>]*>([^<]+)<", core)
        if m:
            vals.append(m.group(1))
    out = []
    for v in vals:
        d = _ymd(v)
        if d and d not in out:
            out.append(d)
    return out


def date_match(doc_dates, pdf_dts):
    """Revision hint: does any document date appear in the PDF's dates?

    True when a date is shared, False when both sides have dates but none
    match, None when either side has no comparable date. A shared date is
    evidence, not proof (a PDF can be regenerated later).
    """
    if not doc_dates or not pdf_dts:
        return None
    doc = set(doc_dates)
    return any(d in doc for d in pdf_dts)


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


def _match_score(cand):
    """Rank an Office candidate: higher is a better revision match.

    Page-count mismatch is a hard rejection (handled by caller). Among
    candidates not ruled out, prefer stronger evidence: page match, then
    text match, then a date hint. Unknown checks score 0 so they never
    outrank a positive match.
    """
    return (
        1 if cand.get("pages_match") is True else 0,
        1 if cand.get("text_match") is True else 0,
        1 if cand.get("date_match") is True else 0,
    )


def select_office_candidate(candidates):
    """Best Office-made candidate not ruled out by revision checks, or None.

    A candidate is ruled out only by an explicit page-count mismatch
    (pages_match is False). Text/date mismatches lower confidence but do
    not rule a candidate out on their own, because extraction can be
    incomplete. When several survive, the one with the strongest match
    evidence wins; ties keep the first (page order).
    """
    best = None
    best_score = None
    for cand in candidates:
        if not cand.get("office"):
            continue
        if cand.get("pages_match") is False:
            continue
        score = _match_score(cand)
        if best is None or score > best_score:
            best, best_score = cand, score
    return best


def cached_pdf_path(cache_dir, doc_sha256):
    """Where a publisher Office PDF is cached for a corpus document hash."""
    return os.path.join(cache_dir, doc_sha256 + ".pdf")


def download_selected(row, cache_dir, max_pdf_bytes, timeout=60):
    """Download the selected Office PDF into cache_dir/<doc-sha256>.pdf.

    Returns the cache path when a selected PDF is available (already
    cached or freshly downloaded), else None. The cache key is the source
    document sha256, so a changed corpus document gets a new key and the
    stale PDF is never reused (satisfies #1534 regenerate only when the
    corpus changes).
    """
    sel = row.get("selected")
    sha = row.get("sha256")
    if not sel or not sha or not cache_dir:
        return None
    dest = cached_pdf_path(cache_dir, sha)
    if os.path.exists(dest) and os.path.getsize(dest) > 0:
        row["cached_pdf"] = dest
        return dest
    os.makedirs(cache_dir, exist_ok=True)
    tmp = dest + ".part"
    pdf = get(sel["url"], max_pdf_bytes, timeout=timeout)
    with open(tmp, "wb") as f:
        f.write(pdf)
    os.replace(tmp, dest)
    row["cached_pdf"] = dest
    return dest


def refs_manifest(results):
    """A small manifest of selected publisher Office PDFs, keyed by document.

    Only rows with a selected Office candidate are included. This is the
    publisher-PDF-only reference source recommended in #1534: free, no
    licence/runner decision needed. Downstream tooling can render these
    PDFs to images and compare them as an Office reference tier.
    """
    refs = []
    for r in results:
        sel = r.get("selected")
        if not sel:
            continue
        ref = {
            "app": r["app"],
            "feature": r["feature"],
            "sha256": r.get("sha256"),
            "url": sel["url"],
            "pages": sel.get("pages"),
            "pages_match": sel.get("pages_match"),
            "text_match": sel.get("text_match"),
            "date_match": sel.get("date_match"),
        }
        if r.get("cached_pdf"):
            ref["cached_pdf"] = r["cached_pdf"]
        refs.append(ref)
    return refs


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app")
    ap.add_argument("--out")
    ap.add_argument("--fixtures", help="directory holding the fetched corpus files, for text-overlap matching")
    ap.add_argument("--max-pdf-mb", type=int, default=40)
    ap.add_argument("--download-dir", help="cache selected Office PDFs here as <doc-sha256>.pdf")
    ap.add_argument("--refs-out", help="write a JSON manifest of selected Office reference PDFs")
    args = ap.parse_args()

    corpus = [e for e in json.load(open(CORPUS)) if not args.app or e["app"] == args.app]
    pages = {}
    results = []
    for e in corpus:
        row = {"app": e["app"], "feature": e["feature"], "sha256": e.get("sha256"), "page": e["page"], "candidates": [],
               "office": False, "office_page_match": False, "office_text_match": False, "office_date_match": False,
               "selected": None}
        try:
            if e["page"] not in pages:
                pages[e["page"]] = get(e["page"]).decode("utf-8", "replace")
            links = pdf_links(e["page"], pages[e["page"]])
        except Exception as ex:
            row["error"] = f"page: {ex}"
            results.append(row)
            continue
        doc_text = doc_dates = None
        for url in links[:25]:
            cand = {"url": url}
            try:
                pdf = get(url, args.max_pdf_mb << 20)
                found = producers(pdf)
                cand["producer"] = found
                cand["office"] = any(OFFICE.search(f) for f in found)
                cand["pages"] = page_count(pdf)
                cand["pages_match"] = revision_check(e, cand["pages"])
                cand["pdf_dates"] = pdf_dates(pdf)
                if args.fixtures and cand["office"] and cand["pages_match"] is not False:
                    src = os.path.join(args.fixtures, e["file"])
                    if doc_text is None:
                        doc_text = document_text(src)
                        doc_dates = document_dates(src)
                    ov = text_overlap(doc_text, pdf_text(pdf))
                    cand["text_overlap"] = None if ov is None else round(ov, 3)
                    cand["text_match"] = None if ov is None else ov >= MIN_OVERLAP
                    cand["document_dates"] = doc_dates
                    cand["date_match"] = date_match(doc_dates, cand["pdf_dates"])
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
            row["office_date_match"] = row.get("office_date_match", False) or (
                cand.get("office", False) and cand.get("date_match") is True)
        sel = select_office_candidate(row["candidates"])
        if sel:
            row["selected"] = {"url": sel["url"], "pages_match": sel.get("pages_match"),
                               "text_match": sel.get("text_match"), "date_match": sel.get("date_match"),
                               "pages": sel.get("pages")}
            if args.download_dir:
                try:
                    download_selected(row, args.download_dir, args.max_pdf_mb << 20)
                except Exception as ex:
                    row["download_error"] = str(ex)
        results.append(row)

    out = json.dumps(results, indent=1)
    if args.out:
        open(args.out, "w").write(out + "\n")
    else:
        print(out)
    if args.refs_out:
        refs = refs_manifest(results)
        open(args.refs_out, "w").write(json.dumps(refs, indent=1) + "\n")
        print(f"refs: {len(refs)} selected Office PDFs -> {args.refs_out}", file=sys.stderr)
    print(f"{'app':8} {'documents':>9} {'with PDF link':>13} {'Office PDF':>10} {'page match':>10} {'text match':>10} {'date match':>10} {'selected':>9}", file=sys.stderr)
    for app in sorted({r["app"] for r in results}):
        rs = [r for r in results if r["app"] == app]
        print(f"{app:8} {len(rs):9} {sum(bool(r['candidates']) for r in rs):13} "
              f"{sum(r['office'] for r in rs):10} "
              f"{sum(r['office_page_match'] for r in rs):10} "
              f"{sum(r['office_text_match'] for r in rs):10} "
              f"{sum(r['office_date_match'] for r in rs):10} "
              f"{sum(bool(r.get('selected')) for r in rs):9}", file=sys.stderr)


if __name__ == "__main__":
    main()
