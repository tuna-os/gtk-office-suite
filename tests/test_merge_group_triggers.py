"""The workflows behind the merge queue declare a merge_group trigger (#2931).

docs/adr/0019-merge-queue.md: the required workflows must start on the
queue's temporary branch, or a queued pull request would wait forever for
checks that never report. merge_group does not support `paths`.
"""
from pathlib import Path

import yaml

WORKFLOWS = Path(__file__).resolve().parent.parent / ".github" / "workflows"
NAMES = ["ci.yml", "mandelbrot.yml", "render-parity.yml", "render-real.yml"]


def _on(name):
    doc = yaml.safe_load((WORKFLOWS / name).read_text())
    return doc.get("on", doc.get(True))


def test_workflows_declare_merge_group():
    for name in NAMES:
        config = _on(name)["merge_group"]
        assert config["types"] == ["checks_requested"], name
        assert "paths" not in config, name


def test_merge_group_runs_are_never_cancelled():
    for name in NAMES:
        doc = yaml.safe_load((WORKFLOWS / name).read_text())
        cancel = str(doc["concurrency"]["cancel-in-progress"])
        assert "merge_group" not in cancel, name


def test_ci_scope_step_diffs_merge_group_base():
    doc = yaml.safe_load((WORKFLOWS / "ci.yml").read_text())
    step = next(s for s in doc["jobs"]["test"]["steps"] if s.get("id") == "scope")
    assert step["env"]["MERGE_BASE_SHA"] == "${{ github.event.merge_group.base_sha }}"
    merge = step["run"].split('"$GITHUB_EVENT_NAME" = merge_group', 1)[1].split("elif", 1)[0]
    assert '"$MERGE_BASE_SHA" HEAD' in merge
    assert "--changed" in merge and "--all" not in merge
