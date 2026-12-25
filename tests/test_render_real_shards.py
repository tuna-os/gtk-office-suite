"""render-real.yml renders each app's real documents in two shards (#3121).

fetch_real_corpus.py picks a shard's documents and check_shards.py proves the
shards together covered the app's corpus exactly once, then joins their
outputs into the render-real-<app> artifact `publish` reads.
"""

import json
import sys
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO_ROOT / "tools" / "render-lab"))

import check_shards  # noqa: E402
import fetch_real_corpus  # noqa: E402

CORPUS = json.loads((REPO_ROOT / "tools/render-lab/real_corpus/manifest.json").read_text())
APPS = ("letters", "tables", "decks")


def docs(app):
    return [e for e in CORPUS if e["app"] == app]


@pytest.mark.parametrize("app", APPS)
def test_the_split_is_complete_disjoint_deterministic_and_balanced(app):
    parts = [fetch_real_corpus.shard_of(docs(app), i, 2) for i in (1, 2)]
    names = [e["feature"] for part in parts for e in part]
    assert sorted(names) == sorted(e["feature"] for e in docs(app))
    assert len(names) == len(set(names))
    assert parts == [fetch_real_corpus.shard_of(docs(app), i, 2) for i in (1, 2)]
    pages = [sum(e["lo_pages"] for e in part) for part in parts]
    assert abs(pages[0] - pages[1]) <= max(e["lo_pages"] for e in docs(app))


@pytest.mark.parametrize("bad", ["0/2", "3/2", "1", "a/b", "1/0"])
def test_a_bad_shard_is_refused(bad):
    with pytest.raises(ValueError):
        fetch_real_corpus.parse_shard(bad)


def test_fetch_lists_only_its_shard_but_fetches_every_document(tmp_path, monkeypatch):
    fetched = []
    monkeypatch.setattr(fetch_real_corpus, "fetch", lambda e, dest, cache: fetched.append(e["feature"]) or True)
    listed = []
    for i in (1, 2):
        monkeypatch.setattr(sys, "argv", ["x", str(tmp_path / str(i)), "--app", "tables", "--shard", f"{i}/2"])
        fetch_real_corpus.main()
        listed += [e["feature"] for e in json.loads((tmp_path / str(i) / "manifest.json").read_text())]
    assert sorted(listed) == sorted(e["feature"] for e in docs("tables"))
    assert len(fetched) == 2 * len(docs("tables")), "the corpus cache either shard saves must be whole"


def make_shard(root, index, entries, *, passed=True, skipped=()):
    """What one shard job uploads."""
    d = root / str(index)
    (d / "fixtures").mkdir(parents=True)
    scored = [e for e in entries if e["feature"] not in skipped]
    left = [e for e in entries if e["feature"] in skipped]
    (d / "fixtures" / "manifest.json").write_text(json.dumps(scored))
    (d / "fixtures" / "skipped.json").write_text(json.dumps(left))
    card, pixels, fixtures = {}, {}, []
    for e in scored + left:
        key = f"tables/{e['feature']}"
        fixtures.append({"fixture": key, "tier_agreement": None})
        if e in scored:
            card[key] = {"A": {"verdict": "green"}}
            pixels[key] = {"score": 0.1 * index, "band": 0.0, "first_page": 0.0, "pages_ours": 1, "pages_lo": 1}
            (d / "tables" / e["feature"]).mkdir(parents=True)
            (d / "tables" / e["feature"] / "A-1.png").write_bytes(b"png")
    summary = {
        "counts": {"A": {"missing": 0, "red": 0, "amber": 0, "green": len(scored)}},
        "regressed": [] if passed else [{"fixture": fixtures[0]["fixture"], "tier": "A", "from": "green", "to": "red"}],
        "improved": [], "tier_disagreements": [], "print_disagreements": [], "fixtures": fixtures,
    }
    for name, value in (("summary.json", summary), ("scorecard.json", card), ("pixel-tables-A.json", pixels),
                        ("pixel-scores.json", {k: v["score"] for k, v in pixels.items()}),
                        ("seconds.json", {k: {"capture": 1.0} for k in card})):
        (d / name).write_text(json.dumps(value))
    (d / "report.html").write_text("<html></html>")
    if passed:
        (d / "run-ok").touch()
    return d


def halves():
    return [fetch_real_corpus.shard_of(docs("tables"), i, 2) for i in (1, 2)]


def run(tmp_path):
    return check_shards.main(["--app", "tables", "--shards", "2", str(tmp_path / "in"), str(tmp_path / "out")])


def read(tmp_path, name):
    return json.loads((tmp_path / "out" / name).read_text())


def test_passing_shards_merge_into_the_artifact_publish_reads(tmp_path):
    a, b = halves()
    make_shard(tmp_path / "in", 1, a, skipped=(a[0]["feature"],))
    make_shard(tmp_path / "in", 2, b)
    assert run(tmp_path) == 0
    out = tmp_path / "out"
    total = len(docs("tables"))
    assert len(read(tmp_path, "summary.json")["fixtures"]) == total
    assert read(tmp_path, "summary.json")["counts"]["A"]["green"] == total - 1
    assert len(read(tmp_path, "scorecard.json")) == total - 1
    assert len(read(tmp_path, "pixel-scores.json")) == total - 1
    assert len(read(tmp_path, "pixel-tables-A.json")) == total - 1
    assert len(read(tmp_path, "seconds.json")) == total - 1
    assert len(read(tmp_path, "fixtures/manifest.json")) == total - 1
    assert f"{total - 1} documents" in (out / "pixel-scoreboard.md").read_text()
    assert "No verdict changes" in (out / "summary.md").read_text()
    assert len(list(out.glob("tables/*/A-1.png"))) == total - 1
    assert "report-2.html" in (out / "report.html").read_text()
    assert (out / "report-1.html").exists()
    assert (out / "run-ok").exists()


def test_a_failed_shard_merges_without_run_ok(tmp_path):
    a, b = halves()
    make_shard(tmp_path / "in", 1, a)
    make_shard(tmp_path / "in", 2, b, passed=False)
    assert run(tmp_path) == 0
    assert not (tmp_path / "out" / "run-ok").exists()
    assert len(read(tmp_path, "summary.json")["regressed"]) == 1
    assert "Regressed" in (tmp_path / "out" / "summary.md").read_text()


@pytest.mark.parametrize("case, message", [
    ("missing shard", "shard 2"),
    ("dropped document", "not in any shard"),
    ("twice", "more than once"),
    ("unknown", "not in the corpus"),
    ("unjudged", "summary.json"),
    ("tier lost", "tier"),
])
def test_incomplete_coverage_fails_and_publishes_nothing(tmp_path, capsys, case, message):
    a, b = halves()
    if case == "dropped document":
        b = b[1:]
    if case == "twice":
        b = b + a[:1]
    if case == "unknown":
        b = b + [{**b[0], "feature": "not-a-document"}]
    make_shard(tmp_path / "in", 1, a)
    if case != "missing shard":
        d = make_shard(tmp_path / "in", 2, b)
        summary = json.loads((d / "summary.json").read_text())
        if case == "unjudged":
            summary["fixtures"] = summary["fixtures"][1:]
        if case == "tier lost":
            summary["counts"]["B"] = summary["counts"]["A"]
        (d / "summary.json").write_text(json.dumps(summary))
    assert run(tmp_path) == 1
    assert message in capsys.readouterr().out
    for name in ("run-ok", "summary.json", "pixel-scores.json"):
        assert not (tmp_path / "out" / name).exists()
