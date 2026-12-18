"""office_render.py renders cached publisher Office PDFs beside LibreOffice's
reference and reports where the two engines disagree (#1534)."""

import importlib.util
import json
import shutil
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]


def _load(name):
    spec = importlib.util.spec_from_file_location(name, ROOT / f"tools/render-lab/{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _pdf(path, text, pages=1):
    """A hand-written PDF with `pages` pages each showing `text` (poppler
    rebuilds the cross-reference table, so the offsets are not needed)."""
    objs = ["<</Type/Catalog/Pages 2 0 R>>"]
    kids = " ".join(f"{3 + 2 * i} 0 R" for i in range(pages))
    objs.append(f"<</Type/Pages/Kids[{kids}]/Count {pages}>>")
    for i in range(pages):
        body = f"BT /F1 24 Tf 20 100 Td ({text}) Tj ET"
        objs.append(
            f"<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 200]/Contents {4 + 2 * i} 0 R"
            f"/Resources<</Font<</F1 <</Type/Font/Subtype/Type1/BaseFont/Helvetica>>>>>>>>"
        )
        objs.append(f"<</Length {len(body)}>>stream\n{body}\nendstream")
    out = "%PDF-1.4\n"
    for n, o in enumerate(objs, 1):
        out += f"{n} 0 obj{o}endobj\n"
    out += "trailer<</Root 1 0 R>>\n%%EOF\n"
    Path(path).write_text(out)
    return str(path)


needs_poppler = pytest.mark.skipif(not shutil.which("pdftoppm"), reason="poppler not installed")


def test_rasterize_takes_a_prefix_and_leaves_the_lo_pages(tmp_path):
    lo = _load("lo_render")
    dest = tmp_path / "d"
    dest.mkdir()
    (dest / "lo-1.png").write_bytes(b"keep")
    if not shutil.which("pdftoppm"):
        pytest.skip("poppler not installed")
    n = lo.rasterize(_pdf(tmp_path / "a.pdf", "Hello", pages=2), str(dest), prefix="office")
    assert n == 2
    assert (dest / "office-1.png").exists() and (dest / "office-2.png").exists()
    assert (dest / "office-1.txt").read_text().split() == ["Hello"]
    assert (dest / "lo-1.png").read_bytes() == b"keep", "the LibreOffice reference is not touched"


@needs_poppler
def test_render_refs_writes_office_pages_for_cached_pdfs(tmp_path):
    orp = _load("office_render")
    pdf = _pdf(tmp_path / "cache.pdf", "Hello world")
    refs = [
        {"app": "letters", "feature": "real-x", "cached_pdf": pdf},
        {"app": "letters", "feature": "real-uncached"},
        {"app": "tables", "feature": "real-sheet", "cached_pdf": pdf},
    ]
    done = orp.render_refs(refs, str(tmp_path / "out"))
    assert done == ["letters/real-x"]
    assert (tmp_path / "out/letters/real-x/office-1.png").exists()
    assert not (tmp_path / "out/tables").exists(), "spreadsheets wait for print-area matching"


def test_agreement_compares_page_counts_and_words(tmp_path):
    orp = _load("office_render")
    d = tmp_path
    (d / "lo-1.png").write_bytes(b"")
    (d / "lo-2.png").write_bytes(b"")
    (d / "office-1.png").write_bytes(b"")
    (d / "lo-1.txt").write_text("Crime supervisor declaration form")
    (d / "lo-2.txt").write_text("Page two")
    (d / "office-1.txt").write_text("Crime supervisor declaration form\nFooter text box")
    got = orp.agreement(str(d))
    assert got["pages_lo"] == 2 and got["pages_office"] == 1
    assert got["pages_match"] is False
    assert 0 < got["word_overlap"] < 1
    assert got["disagrees"] is True


def test_agreement_is_clean_when_engines_print_the_same(tmp_path):
    orp = _load("office_render")
    for p in ("lo", "office"):
        (tmp_path / f"{p}-1.png").write_bytes(b"")
        (tmp_path / f"{p}-1.txt").write_text("Same words here")
    got = orp.agreement(str(tmp_path))
    assert got == {"pages_lo": 1, "pages_office": 1, "pages_match": True, "word_overlap": 1.0, "disagrees": False}


def test_agreement_without_either_engine_is_none(tmp_path):
    orp = _load("office_render")
    (tmp_path / "lo-1.png").write_bytes(b"")
    assert orp.agreement(str(tmp_path)) is None


@needs_poppler
def test_main_writes_the_disagreement_report(tmp_path, monkeypatch):
    orp = _load("office_render")
    pdf = _pdf(tmp_path / "cache.pdf", "Hello world")
    refs = tmp_path / "refs.json"
    refs.write_text(json.dumps([{"app": "decks", "feature": "real-d", "cached_pdf": pdf}]))
    out = tmp_path / "out"
    (out / "decks/real-d").mkdir(parents=True)
    (out / "decks/real-d/lo-1.png").write_bytes(b"")
    (out / "decks/real-d/lo-1.txt").write_text("Hello world")
    monkeypatch.setattr("sys.argv", ["office_render.py", str(refs), str(out)])
    orp.main()
    report = json.loads((out / "office-vs-lo.json").read_text())
    assert report["decks/real-d"]["word_overlap"] == 1.0
    assert report["decks/real-d"]["disagrees"] is False
