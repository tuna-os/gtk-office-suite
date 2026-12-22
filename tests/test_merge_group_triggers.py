"""The workflows behind the merge queue declare a merge_group trigger (#2931).

docs/adr/0019-merge-queue.md: the required workflows must start on the
queue's temporary branch, or a queued pull request would wait forever for
checks that never report. merge_group does not support `paths`.
"""
from pathlib import Path

import yaml

WORKFLOWS = Path(__file__).resolve().parent.parent / ".github" / "workflows"
# mandelbrot.yml joins this list when it gets its merge_group trigger (ADR 0019).
NAMES = ["ci.yml", "render-parity.yml", "render-real.yml"]


def _on(name):
    doc = yaml.safe_load((WORKFLOWS / name).read_text())
    return doc.get("on", doc.get(True))


def test_workflows_declare_merge_group():
    for name in NAMES:
        config = _on(name)["merge_group"]
        assert config["types"] == ["checks_requested"], name
        assert "paths" not in config, name


def _cancel_ok(cancel):
    """cancel-in-progress is false, or an expression naming pull_request/push
    and not merge_group."""
    if cancel is False:
        return True
    if not isinstance(cancel, str) or "${{" not in cancel:
        return False
    return ("pull_request" in cancel or "push" in cancel) and "merge_group" not in cancel


def test_merge_group_runs_are_never_cancelled():
    for name in NAMES:
        doc = yaml.safe_load((WORKFLOWS / name).read_text())
        assert _cancel_ok(doc["concurrency"]["cancel-in-progress"]), name


def test_cancel_check_can_fail():
    assert not _cancel_ok(True)
    assert not _cancel_ok("${{ github.event_name == 'merge_group' }}")
    assert _cancel_ok(False)


def test_ci_scope_step_diffs_merge_group_base():
    doc = yaml.safe_load((WORKFLOWS / "ci.yml").read_text())
    step = next(s for s in doc["jobs"]["test"]["steps"] if s.get("id") == "scope")
    assert step["env"]["MERGE_BASE_SHA"] == "${{ github.event.merge_group.base_sha }}"
    merge = step["run"].split('"$GITHUB_EVENT_NAME" = merge_group', 1)[1].split("elif", 1)[0]
    assert '"$MERGE_BASE_SHA" HEAD' in merge
    assert "--changed" in merge and "--all" not in merge


def _scope_step(name, job):
    doc = yaml.safe_load((WORKFLOWS / name).read_text())
    return next(s for s in doc["jobs"][job]["steps"] if s.get("id") == "scope")


def _gated_block(run, marker):
    """The `if` block (gate line through its closing `fi`) containing `marker`."""
    lines = run.splitlines()
    start = next(i for i, line in enumerate(lines) if marker in line)
    end = next(i for i, line in enumerate(lines) if i > start and line.strip() == "fi")
    return "\n".join(lines[start : end + 1])


def test_render_parity_scope_skips_pr_when_merge_group_only():
    step = _scope_step("render-parity.yml", "scope")
    assert step["env"]["MERGE_GROUP_ONLY"] == "${{ vars.RENDER_MERGE_GROUP_ONLY }}"
    gated = _gated_block(step["run"], '"$MERGE_GROUP_ONLY" = true')
    assert '"$GITHUB_EVENT_NAME" = pull_request' in gated.splitlines()[0]
    assert "apps=[]" in gated


def test_render_real_scope_skips_pr_when_merge_group_only():
    step = _scope_step("render-real.yml", "lab")
    assert step["env"]["MERGE_GROUP_ONLY"] == "${{ vars.RENDER_MERGE_GROUP_ONLY }}"
    gated = _gated_block(step["run"], '"$MERGE_GROUP_ONLY" = true')
    assert '"$GITHUB_EVENT_NAME" = pull_request' in gated.splitlines()[0]
    assert "run=false" in gated


def test_render_parity_scope_diffs_merge_group_base():
    step = _scope_step("render-parity.yml", "scope")
    assert step["env"]["MERGE_BASE_SHA"] == "${{ github.event.merge_group.base_sha }}"
    merge = step["run"].split('"$GITHUB_EVENT_NAME" = merge_group', 1)[1].split("elif", 1)[0]
    assert '"$MERGE_BASE_SHA" HEAD' in merge
    assert "--changed" in merge and "--all" not in merge


def test_render_real_scope_diffs_merge_group_base():
    step = _scope_step("render-real.yml", "lab")
    assert step["env"]["MERGE_BASE_SHA"] == "${{ github.event.merge_group.base_sha }}"
    lines = step["run"].splitlines()
    merge_start = next(i for i, line in enumerate(lines) if '"$GITHUB_EVENT_NAME" = merge_group' in line)
    merge_end = next(i for i in range(merge_start + 1, len(lines)) if lines[i].strip() == "fi")
    merge = "\n".join(lines[merge_start : merge_end + 1])
    assert '"$MERGE_BASE_SHA" HEAD' in merge
    assert '"$RUNNER_TEMP/changed.txt"' in merge
    shared_scope = "\n".join(lines[merge_end + 1 :])
    assert "real_scope.py" in shared_scope
    assert '--changed "$RUNNER_TEMP/changed.txt"' in shared_scope


def test_scope_steps_fail_closed():
    """A failed fetch/diff/scope must fail the step, never yield empty scope.

    Without `set -euo pipefail` (and pipefail on the `| tee` lines) a failure
    leaves the scope empty and the required check reports green having
    rendered nothing (#2931 review)."""
    steps = [
        ("ci.yml", _scope_step("ci.yml", "test")["run"]),
        ("render-parity.yml", _scope_step("render-parity.yml", "scope")["run"]),
        ("render-real.yml", _scope_step("render-real.yml", "lab")["run"]),
    ]
    for name, run in steps:
        assert "set -euo pipefail" in run, name
    doc = yaml.safe_load((WORKFLOWS / "ci-queue-metrics.yml").read_text())
    measure = next(s for s in doc["jobs"]["metrics"]["steps"] if s.get("name") == "Measure")
    assert "pipefail" in measure["run"], "ci-queue-metrics.yml"
