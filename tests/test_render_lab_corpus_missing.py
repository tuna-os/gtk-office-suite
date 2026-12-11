"""A real-corpus document that can't be fetched is walked by the ratchet
and reported as missing, not dropped from the run (#2900)."""

import hashlib
import importlib.util
import json
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

ROOT = Path(__file__).resolve().parents[1]
LAB = ROOT / "tools/render-lab"


def _load(name, file):
    sys.path.insert(0, str(LAB))
    try:
        spec = importlib.util.spec_from_file_location(name, LAB / file)
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        return mod
    finally:
        sys.path.remove(str(LAB))


def _entry(feature, url, sha):
    return {
        "app": "tables",
        "feature": feature,
        "file": f"real/tables/{feature}.ods",
        "expect": feature,
        "url": url,
        "sha256": sha,
        "needs": None,
    }


def test_the_fetch_lists_what_it_could_not_fetch(tmp_path, monkeypatch):
    fetch = _load("fetch_real_corpus", "fetch_real_corpus.py")
    doc = tmp_path / "here.ods"
    doc.write_bytes(b"a spreadsheet")
    sha = hashlib.sha256(doc.read_bytes()).hexdigest()
    corpus = tmp_path / "corpus.json"
    corpus.write_text(
        json.dumps(
            [
                _entry("here", doc.as_uri(), sha),
                _entry("gone", (tmp_path / "withdrawn.ods").as_uri(), sha),
                _entry("replaced", doc.as_uri(), "0" * 64),
            ]
        )
    )
    monkeypatch.setattr(fetch, "CORPUS", str(corpus))
    out = tmp_path / "fixtures"
    monkeypatch.setattr(sys, "argv", ["fetch_real_corpus.py", str(out)])
    fetch.main()
    assert [fx["feature"] for fx in json.loads((out / "manifest.json").read_text())] == ["here"]
    skipped = json.loads((out / fetch.SKIPPED).read_text())
    assert [fx["feature"] for fx in skipped] == ["gone", "replaced"]
    assert set(skipped[0]) == {"app", "feature", "file", "expect", "needs"}


def test_a_baselined_document_that_was_not_fetched_fails_the_ratchet(tmp_path):
    pytest.importorskip("numpy")
    pytest.importorskip("PIL.Image")
    compare = _load("render_compare_missing", "compare.py")
    fixtures = tmp_path / "fixtures"
    fixtures.mkdir()
    here = {"app": "tables", "feature": "here", "file": "here.ods", "expect": "here", "needs": None}
    gone = {**here, "feature": "gone", "file": "gone.ods", "expect": "gone"}
    (fixtures / "skipped.json").write_text(json.dumps([gone, {**gone, "app": "decks"}]))
    walked = compare.ratchet_fixtures(str(fixtures), [here], ["tables"])
    assert walked == [here, gone], "the other app's skipped document stays out"
    assert compare.ratchet_fixtures(str(tmp_path), [here]) == [here], "no skipped.json: just the scored ones"

    baseline = tmp_path / "baseline.json"
    baseline.write_text(json.dumps({"tables/here": {"A": "green"}, "tables/gone": {"A": "red"}}))
    out = tmp_path / "out"
    out.mkdir()
    args = SimpleNamespace(baseline=str(baseline), update_baseline=False, out=str(out))
    card = {"tables/here": {"A": {"verdict": "green"}}}
    with pytest.raises(SystemExit) as failed:
        compare.ratchet(args, walked, card, {})
    assert failed.value.code == 1
    summary = json.loads((out / "summary.json").read_text())
    assert summary["regressed"] == [{"fixture": "tables/gone", "tier": "A", "from": "red", "to": "missing"}]
