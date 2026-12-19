"""Producer detection and link finding in tools/render-lab/publisher_pdfs.py (#1534)."""

import os
import sys
import unittest
import zlib

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "tools", "render-lab"))
import publisher_pdfs as pp  # noqa: E402


class PublisherPdfsTest(unittest.TestCase):
    def test_info_dictionary_producer(self):
        pdf = b"%PDF-1.7\n1 0 obj<</Producer(Microsoft\\256 Word for Microsoft 365)>>endobj"
        found = pp.producers(pdf)
        self.assertTrue(any(pp.OFFICE.search(f) for f in found), found)

    def test_producer_inside_compressed_stream(self):
        body = zlib.compress(b"<</Producer<FEFF004D006900630072006F0073006F00660074>>>")
        pdf = b"%PDF\nstream\n" + body + b"\nendstream"
        self.assertEqual(pp.producers(pdf), ["Microsoft"])

    def test_xmp_producer(self):
        pdf = b"<pdf:Producer>Microsoft: Print To PDF</pdf:Producer>"
        self.assertEqual(pp.producers(pdf), ["Microsoft: Print To PDF"])
        pdf = b"<xmp:CreatorTool>Microsoft Word 16</xmp:CreatorTool>"
        self.assertTrue(pp.OFFICE.search(pp.producers(pdf)[0]))

    def test_other_producers_do_not_count(self):
        for name in ("LibreOffice 7.6", "Adobe PDF Library 17", "Microsoft Print To PDF"):
            self.assertFalse(pp.OFFICE.search(name), name)

    def test_no_producer_is_empty(self):
        self.assertEqual(pp.producers(b"%PDF-1.4\n%%EOF"), [])

    def test_pdf_links_are_absolute_and_unique(self):
        html = '<a href="/a/b.PDF">x</a><a href="/a/b.PDF">y</a><a href="c.pdf?v=2">z</a><a href="d.docx">n</a>'
        self.assertEqual(
            pp.pdf_links("https://example.org/p/q", html),
            ["https://example.org/a/b.PDF", "https://example.org/p/c.pdf?v=2"],
        )

    def test_page_count_from_pages_node(self):
        pdf = b"<</Type/Pages/Kids[1 0 R]/Count 7>> <</Type/Page>> <</Type/Page>>"
        self.assertEqual(pp.page_count(pdf), 7)

    def test_page_count_falls_back_to_leaves_and_streams(self):
        pdf = b"<</Type /Page>> <</Type/Page/Parent 1 0 R>>"
        self.assertEqual(pp.page_count(pdf), 2)
        body = zlib.compress(b"<</Count 3/Type/Pages>>")
        self.assertEqual(pp.page_count(b"stream\n" + body + b"\nendstream"), 3)
        self.assertIsNone(pp.page_count(b"%PDF-1.4"))

    def test_revision_check(self):
        self.assertTrue(pp.revision_check({"lo_pages": 6}, 6))
        self.assertFalse(pp.revision_check({"lo_pages": 6}, 5))
        self.assertIsNone(pp.revision_check({}, 5))
        self.assertIsNone(pp.revision_check({"lo_pages": 6}, None))

    def test_document_text_and_overlap(self):
        import tempfile, zipfile
        with tempfile.TemporaryDirectory() as d:
            f = os.path.join(d, "a.docx")
            with zipfile.ZipFile(f, "w") as z:
                z.writestr("word/document.xml", "<w:p><w:r><w:t>Crime Supervisor Declaration</w:t></w:r></w:p>")
            text = pp.document_text(f)
            self.assertEqual(text, "Crime Supervisor Declaration")
            self.assertEqual(pp.text_overlap(text, "declaration of the crime supervisor"), 1.0)
            self.assertAlmostEqual(pp.text_overlap(text, "crime only"), 1 / 3)
            self.assertIsNone(pp.text_overlap("", "x yy"))
            self.assertEqual(pp.document_text(os.path.join(d, "missing.docx")), "")

    def test_pdf_dates_and_document_dates(self):
        import tempfile, zipfile
        pdf = b"%PDF-1.7\n1 0 obj<</CreationDate(D:20250124103000Z)/ModDate(D:20250125)>>endobj"
        self.assertEqual(pp.pdf_dates(pdf), ["2025-01-24", "2025-01-25"])
        xmp = b"<xmp:CreateDate>2025-01-24T10:30:00Z</xmp:CreateDate><xmp:ModifyDate>2025-01-26</xmp:ModifyDate>"
        self.assertEqual(pp.pdf_dates(xmp), ["2025-01-24", "2025-01-26"])
        self.assertEqual(pp.pdf_dates(b"%PDF-1.4"), [])
        with tempfile.TemporaryDirectory() as d:
            f = os.path.join(d, "a.docx")
            with zipfile.ZipFile(f, "w") as z:
                z.writestr("docProps/core.xml",
                    "<?xml version='1.0'?><cp:coreProperties "
                    "xmlns:cp='http://schemas.openxmlformats.org/package/2006/metadata/core-properties' "
                    "xmlns:dcterms='http://purl.org/dc/terms/' "
                    "xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance'>"
                    "<dcterms:created xsi:type='dcterms:W3CDTF'>2025-01-20T09:00:00Z</dcterms:created>"
                    "<dcterms:modified xsi:type='dcterms:W3CDTF'>2025-01-24T12:00:00Z</dcterms:modified>"
                    "</cp:coreProperties>")
            self.assertEqual(pp.document_dates(f), ["2025-01-20", "2025-01-24"])
            self.assertEqual(pp.document_dates(os.path.join(d, "missing.docx")), [])

    def test_date_match(self):
        self.assertTrue(pp.date_match(["2025-01-20", "2025-01-24"], ["2025-01-24", "2025-01-25"]))
        self.assertFalse(pp.date_match(["2025-01-20"], ["2025-01-24", "2025-01-25"]))
        self.assertIsNone(pp.date_match([], ["2025-01-24"]))
        self.assertIsNone(pp.date_match(["2025-01-20"], []))
        self.assertIsNone(pp.date_match([], []))

    def test_select_office_candidate(self):
        candidates = [
            {"url": "http://x/a.pdf", "office": True, "pages_match": True, "text_match": False, "date_match": None},
            {"url": "http://x/b.pdf", "office": True, "pages_match": True, "text_match": True, "date_match": True},
            {"url": "http://x/c.pdf", "office": False, "pages_match": True, "text_match": True, "date_match": True},
            {"url": "http://x/d.pdf", "office": True, "pages_match": False, "text_match": True, "date_match": True},
        ]
        best = pp.select_office_candidate(candidates)
        self.assertEqual(best["url"], "http://x/b.pdf")
        # no office
        self.assertIsNone(pp.select_office_candidate([{"office": False}]))
        # office but page mismatch ruled out
        self.assertIsNone(pp.select_office_candidate([{"office": True, "pages_match": False}]))
        # page unknown but no disproof - acceptable as weak match
        weak = {"url": "http://x/w.pdf", "office": True, "pages_match": None, "text_match": None, "date_match": None}
        self.assertEqual(pp.select_office_candidate([weak])["url"], "http://x/w.pdf")
        # text match beats page-only
        cands2 = [
            {"url": "http://x/p.pdf", "office": True, "pages_match": True, "text_match": None, "date_match": None},
            {"url": "http://x/t.pdf", "office": True, "pages_match": True, "text_match": True, "date_match": False},
        ]
        self.assertEqual(pp.select_office_candidate(cands2)["url"], "http://x/t.pdf")

    def test_cached_pdf_path(self):
        self.assertEqual(pp.cached_pdf_path("/cache", "abc123"), os.path.join("/cache", "abc123.pdf"))

    def test_download_selected_caches_by_doc_hash(self):
        import tempfile
        calls = []
        orig = pp.get
        try:
            pp.get = lambda url, limit=None, timeout=60: calls.append((url, limit)) or b"%PDF-1.4 fake"
            with tempfile.TemporaryDirectory() as d:
                row = {"sha256": "deadbeef", "selected": {"url": "https://example.org/a.pdf"}}
                p1 = pp.download_selected(row, d, 1024)
                self.assertEqual(p1, os.path.join(d, "deadbeef.pdf"))
                self.assertTrue(os.path.exists(p1))
                self.assertEqual(row["cached_pdf"], p1)
                # second call uses cache, no new download
                row2 = {"sha256": "deadbeef", "selected": {"url": "https://example.org/a.pdf"}}
                p2 = pp.download_selected(row2, d, 1024)
                self.assertEqual(p2, p1)
                self.assertEqual(len(calls), 1)
        finally:
            pp.get = orig

    def test_refs_manifest(self):
        results = [
            {"app": "letters", "feature": "real-x", "sha256": "aaa", "selected": {
                "url": "https://example.org/x.pdf", "pages": 2, "pages_match": True, "text_match": True, "date_match": None
            }, "cached_pdf": "/cache/aaa.pdf"},
            {"app": "letters", "feature": "real-y", "sha256": "bbb", "selected": None},
        ]
        refs = pp.refs_manifest(results)
        self.assertEqual(len(refs), 1)
        self.assertEqual(refs[0]["feature"], "real-x")
        self.assertEqual(refs[0]["cached_pdf"], "/cache/aaa.pdf")
        self.assertEqual(refs[0]["text_match"], True)


if __name__ == "__main__":
    unittest.main()
