"""A baselined fixture the run no longer produces fails the ratchet (#3022).

`decks/text-columns` and `tables/unprinted-headings` stayed in baseline.json
after their fixtures were dropped, and the ratchet, which walked only the
manifest, never compared them.
"""

import json
import subprocess
import sys
from pathlib import Path

import pytest

LAB = Path(__file__).resolve().parents[1] / "tools" / "render-lab"
sys.path.insert(0, str(LAB))


def walked(tmp_path, baseline, manifest, apps=None, generated=None, journeys=None):
    """The ids ratchet_fixtures() walks for a run with these files."""
    pytest.importorskip("numpy")
    pytest.importorskip("PIL")
    import compare

    for name, value in (("generated.json", generated), ("journeys.json", journeys)):
        if value is not None:
            (tmp_path / name).write_text(json.dumps(value))
    listed = [dict(zip(("app", "feature"), key.split("/"))) for key in manifest]
    base = {key: {"A": "green"} for key in baseline}
    return [f"{fx['app']}/{fx['feature']}"
            for fx in compare.ratchet_fixtures(str(tmp_path), listed, apps, base)]


def test_a_baselined_id_with_no_fixture_is_walked(tmp_path):
    ids = walked(tmp_path, ["tables/values", "tables/gone"], ["tables/values"],
                 generated=["tables/values"])
    assert ids == ["tables/values", "tables/gone"]


def test_an_app_that_was_not_rendered_is_left_alone(tmp_path):
    ids = walked(tmp_path, ["tables/gone", "decks/gone"], [], apps=["tables"],
                 generated=["tables/values", "decks/bullets"])
    assert ids == ["tables/gone"]


def test_another_shards_fixture_is_not_missing(tmp_path):
    ids = walked(tmp_path, ["tables/values", "tables/merged"], ["tables/values"],
                 generated=["tables/values", "tables/merged"])
    assert ids == ["tables/values"]


def test_edit_journeys_count_only_when_they_ran(tmp_path):
    baseline = ["tables/edited-journey", "decks/edited-journey"]
    generated = ["tables/values", "decks/bullets"]
    assert walked(tmp_path, baseline, [], generated=generated) == []
    assert walked(tmp_path, baseline, [], generated=generated,
                  journeys=["tables/edited-journey"]) == ["tables/edited-journey"]


def test_without_a_generated_list_nothing_is_added(tmp_path):
    """The real corpus has its own list of what it left out (skipped.json)."""
    assert walked(tmp_path, ["tables/gone"], []) == []


def test_every_baselined_id_has_a_fixture(tmp_path):
    for module in ("PIL", "openpyxl", "pptx", "docx"):
        pytest.importorskip(module)
    import edit_journeys

    out = tmp_path / "fixtures"
    subprocess.run([sys.executable, str(LAB / "fixtures.py"), str(out), "--shard", "1/2"],
                   check=True, capture_output=True)
    listed = out / "generated.json"
    if listed.exists():
        produced = set(json.loads(listed.read_text()))
    else:
        subprocess.run([sys.executable, str(LAB / "fixtures.py"), str(out)],
                       check=True, capture_output=True)
        produced = {f"{fx['app']}/{fx['feature']}"
                    for fx in json.loads((out / "manifest.json").read_text())}
    baseline = json.loads((LAB / "baseline.json").read_text())
    absent = [key for key in baseline
              if key not in produced and key.split("/")[1] not in edit_journeys.FEATURES]
    assert absent == []
