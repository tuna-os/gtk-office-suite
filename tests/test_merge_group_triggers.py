"""The workflows behind the merge queue work on a merge_group run (#2931).

docs/adr/0019-merge-queue.md: every workflow with a required check must start
on the queue's temporary branch, or a queued pull request waits forever for a
check that never reports. The list comes from conformance/required-checks.json,
not from here, so a check that becomes required brings its workflow with it.

The scope steps are run, not read: each test runs the step's own script in a
small repository with the scope scripts stubbed.
"""
import json
import os
import subprocess
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"
POLICY = json.loads((ROOT / "conformance" / "required-checks.json").read_text())
# {workflow: why it may lack the trigger for now}. Empty: every workflow with a
# required check has it. mandelbrot.yml has no required check (its verdict is
# the Pipelines-as-Code one), so it is not derived below; ADR 0019 step 2 adds
# its trigger.
DEFERRED = {}
# `pending` too: those become required once the issue they name is fixed.
REQUIRED = sorted({Path(row["workflow"]).name for row in POLICY["jobs"]
                   if row["policy"] in ("required", "pending")} - set(DEFERRED))


def load(name):
    return yaml.safe_load((WORKFLOWS / name).read_text())


def triggers(workflow):
    return workflow.get("on", workflow.get(True)) or {}


ON_QUEUE = sorted(path.name for path in WORKFLOWS.glob("*.yml")
                  if "merge_group" in triggers(load(path.name)))


def test_the_required_workflows_are_derived():
    assert {"ci.yml", "gui-tests.yml", "render-parity.yml", "render-real.yml"} <= set(REQUIRED)


@pytest.mark.parametrize("name", REQUIRED)
def test_required_workflows_declare_merge_group(name):
    config = triggers(load(name)).get("merge_group")
    assert config, f"{name} has a required check, which would never report on the merge queue"
    assert config["types"] == ["checks_requested"]
    assert "paths" not in config


def test_deferred_workflows_give_a_reason_and_still_lack_the_trigger():
    for name, reason in DEFERRED.items():
        assert reason.strip(), name
        assert name not in ON_QUEUE, f"{name} has its trigger; drop it from DEFERRED"


def _cancel_ok(cancel):
    """cancel-in-progress is false, or an expression naming pull_request/push
    and not merge_group."""
    if cancel is False:
        return True
    if not isinstance(cancel, str) or "${{" not in cancel:
        return False
    return ("pull_request" in cancel or "push" in cancel) and "merge_group" not in cancel


@pytest.mark.parametrize("name", ON_QUEUE)
def test_merge_group_runs_are_never_cancelled(name):
    assert _cancel_ok(load(name)["concurrency"]["cancel-in-progress"])


def test_cancel_check_can_fail():
    assert not _cancel_ok(True)
    assert not _cancel_ok("${{ github.event_name == 'merge_group' }}")
    assert _cancel_ok(False)


# ---- the scope steps, run ---------------------------------------------------

SCOPES = {"ci.yml": "test", "gui-tests.yml": "smoke",
          "render-parity.yml": "scope", "render-real.yml": "lab"}
RENDER = {"render-parity.yml": "apps=[]", "render-real.yml": "run=false"}
# Stands in for ci_scope.py and real_scope.py: records its arguments and the
# changed paths it was given, and answers in both scripts' output formats.
STUB = """\
import json, sys
args = sys.argv[1:]
changed = open(args[args.index("--changed") + 1]).read().split() if "--changed" in args else None
json.dump({"args": args, "changed": changed}, open("asked.json", "w"))
if "real_scope" not in sys.argv[0]:
    print("heavy=true")
    print("flatpak=[]")
elif "--app" in args:
    print("true")
else:
    print(ANSWER)
"""


def step(name, job, step_id):
    return next(s for s in load(name)["jobs"][job]["steps"] if s.get("id") == step_id)


def git(cwd, *args):
    ident = ["-c", "user.name=t", "-c", "user.email=t@example.org", "-c", "commit.gpgsign=false"]
    return subprocess.run(["git", *ident, *args], cwd=cwd, check=True,
                          capture_output=True, text=True).stdout.strip()


@pytest.fixture
def queue(tmp_path):
    """A merge-queue checkout: main, then an entry ahead in the queue, then
    this group's two commits (a rebase merge, so no merge commit)."""
    repo = tmp_path / "repo"
    for script in ("scripts/ci_scope.py", "tools/render-lab/real_scope.py"):
        (repo / script).parent.mkdir(parents=True, exist_ok=True)
        (repo / script).write_text(STUB.replace("ANSWER", repr('["decks"]')))
    selector = repo / "tests/gui/select_journeys.sh"
    selector.parent.mkdir(parents=True)
    selector.write_text("#!/bin/sh\npaste -sd, -\n")
    selector.chmod(0o755)
    git(tmp_path, "init", "-q", str(repo))
    git(repo, "config", "uploadpack.allowAnySHA1InWant", "true")
    git(repo, "remote", "add", "origin", str(repo))
    for path in ("main.txt", "ahead.txt", "one.txt", "two.txt"):
        (repo / path).write_text(path)
        git(repo, "add", "-A")
        git(repo, "commit", "-qm", path)
    return repo


def run_step(repo, spec, event, **env):
    """(exit code, {output: value}, step summary) of a step's own script."""
    out, summary = repo.parent / "out", repo.parent / "summary"
    out.write_text("")
    summary.write_text("")
    # Every variable the step declares, empty unless given: what an event
    # without that field gives it.
    full = {**os.environ, **{key: "" for key in spec.get("env", {})},
            "GITHUB_EVENT_NAME": event, "GITHUB_OUTPUT": str(out),
            "GITHUB_STEP_SUMMARY": str(summary), "RUNNER_TEMP": str(repo.parent), **env}
    done = subprocess.run(["bash", "-e", "-c", spec["run"]], cwd=repo, env=full,
                          capture_output=True, text=True)
    outputs = dict(line.split("=", 1) for line in out.read_text().splitlines())
    return done.returncode, outputs, summary.read_text()


@pytest.mark.parametrize("name", REQUIRED)
def test_the_scope_diffs_the_queue_base(name, queue):
    spec = step(name, SCOPES[name], "scope")
    assert spec["env"]["MERGE_BASE_SHA"] == "${{ github.event.merge_group.base_sha }}"
    code, outputs, _ = run_step(queue, spec, "merge_group", APP="decks",
                                MERGE_BASE_SHA=git(queue, "rev-parse", "HEAD~2"))
    assert code == 0
    asked = json.loads((queue / "asked.json").read_text())
    assert asked["changed"] == ["one.txt", "two.txt"], "this group's changes and no other entry's"
    assert "--all" not in asked["args"]
    assert outputs.get("heavy", outputs.get("run", outputs.get("apps"))) in ("true", '["decks"]')


@pytest.mark.parametrize("name", REQUIRED)
def test_the_scope_fails_closed(name, queue):
    """A base it cannot diff fails the step: an empty scope would report the
    required check green with nothing run."""
    code, outputs, _ = run_step(queue, step(name, SCOPES[name], "scope"), "merge_group",
                                APP="decks", MERGE_BASE_SHA="0" * 40)
    assert code != 0
    assert outputs == {}


def test_the_journeys_are_selected_from_the_queue_base(queue):
    spec = step("gui-tests.yml", "smoke", "affected")
    assert spec["env"]["MERGE_BASE_SHA"] == "${{ github.event.merge_group.base_sha }}"
    code, outputs, _ = run_step(queue, spec, "merge_group", EVENT_NAME="merge_group",
                                MERGE_BASE_SHA=git(queue, "rev-parse", "HEAD~2"),
                                HEAD_SHA=git(queue, "rev-parse", "HEAD"))
    assert code == 0
    assert outputs["filter"] == "one.txt,two.txt"


# ---- RENDER_MERGE_GROUP_ONLY ------------------------------------------------

@pytest.mark.parametrize("name", RENDER)
@pytest.mark.parametrize("draft", ["true", "false"])
def test_the_variable_moves_the_render_to_the_queue(name, draft, queue):
    spec = step(name, SCOPES[name], "scope")
    assert spec["env"]["MERGE_GROUP_ONLY"] == "${{ vars.RENDER_MERGE_GROUP_ONLY }}"
    code, outputs, summary = run_step(queue, spec, "pull_request", APP="decks", DRAFT=draft,
                                      RENDER_CI="false", MERGE_GROUP_ONLY="true")
    assert code == 0
    key, value = RENDER[name].split("=")
    assert outputs[key] == value
    assert not (queue / "asked.json").exists()
    # Marking a draft ready would not render it either, so nobody is told to.
    assert "merge queue" in summary and "render-ci" in summary
    assert "ready for review" not in summary


@pytest.mark.parametrize("name", RENDER)
def test_the_render_ci_label_still_renders_on_the_pull_request(name, queue):
    git(queue, "checkout", "-qb", "topic", "HEAD~1")
    (queue / "topic.txt").write_text("x")
    git(queue, "add", "topic.txt")
    git(queue, "commit", "-qm", "topic")
    git(queue, "checkout", "-q", "-")
    git(queue, "merge", "-q", "--no-ff", "-m", "merge", "topic")
    code, _, _ = run_step(queue, step(name, SCOPES[name], "scope"), "pull_request", APP="decks",
                          DRAFT="false", RENDER_CI="true", MERGE_GROUP_ONLY="true")
    assert code == 0
    assert json.loads((queue / "asked.json").read_text())["changed"] == ["topic.txt"]


# ---- why nothing was rendered -----------------------------------------------

def test_render_parity_says_why_the_scope_is_empty(queue):
    spec = step("render-parity.yml", "scope", "scope")
    assert load("render-parity.yml")["jobs"]["scope"]["outputs"]["reason"] == \
        "${{ steps.scope.outputs.reason }}"
    pr = dict(RENDER_CI="false", MERGE_GROUP_ONLY="", DRAFT="false")
    assert run_step(queue, spec, "pull_request", **{**pr, "DRAFT": "true"})[1]["reason"] == "draft"
    assert run_step(queue, spec, "pull_request",
                    **{**pr, "MERGE_GROUP_ONLY": "true"})[1]["reason"] == "merge-queue"
    base = git(queue, "rev-parse", "HEAD~2")
    assert run_step(queue, spec, "merge_group", MERGE_BASE_SHA=base)[1]["reason"] == ""
    (queue / "tools/render-lab/real_scope.py").write_text(STUB.replace("ANSWER", repr("[]")))
    assert run_step(queue, spec, "merge_group", MERGE_BASE_SHA=base)[1]["reason"] == "unreached"


@pytest.mark.parametrize("job,report", [("report", "summary.md"),
                                        ("export-report", "summary-export.md")])
def test_the_reports_do_not_claim_an_unrendered_change_is_unreached(job, report, queue):
    spec = step("render-parity.yml", job, "inscope")
    assert spec["env"]["REASON"] == "${{ needs.scope.outputs.reason }}"
    texts = {}
    for reason in ("draft", "merge-queue", "unreached"):
        code, outputs, _ = run_step(queue, spec, "pull_request", SCOPE="success", APPS="[]",
                                    REASON=reason)
        assert code == 0 and outputs["any"] == "false"
        texts[reason] = (queue / "render-lab-out" / report).read_text()
    assert "as on main" in texts["unreached"]
    assert "draft" in texts["draft"] and "merge queue" in texts["merge-queue"]
    for reason in ("draft", "merge-queue"):
        assert "reaches" not in texts[reason] and "as on main" not in texts[reason]
        assert "render-ci" in texts[reason]
    # An empty scope nobody explained is a bug, not a pass.
    assert run_step(queue, spec, "pull_request", SCOPE="success", APPS="[]", REASON="")[0] != 0


# ---- caches -----------------------------------------------------------------

# Jobs whose `if:` keeps them off the queue (schedule and dispatch only).
OFF_QUEUE = {("gui-tests.yml", "vlm-audit"), ("render-parity.yml", "flatpak"),
             ("render-parity.yml", "flatpak-prior"), ("render-parity.yml", "vm"),
             ("render-parity.yml", "vm-real")}


def queue_steps(action):
    for name in ON_QUEUE:
        for job, spec in load(name)["jobs"].items():
            if (name, job) in OFF_QUEUE:
                continue
            for s in spec.get("steps", []):
                if s.get("uses", "").startswith(action + "@"):
                    yield name, job, s


def test_queue_runs_save_no_cache():
    """A cache saved on the queue's temporary branch can be restored by no
    later run; it only evicts main's from the repository's budget. (The
    render-lab image layers are the exception: the same run's report jobs
    read what its lab jobs export.)"""
    flatpaks = list(queue_steps("flatpak/flatpak-github-actions/flatpak-builder"))
    rust = list(queue_steps("Swatinem/rust-cache"))
    saving = list(queue_steps("actions/cache"))
    assert flatpaks and rust and saving
    for name, job, s in flatpaks:
        assert s["with"]["cache"] == ("${{ github.event_name != 'pull_request' && "
                                      "github.event_name != 'merge_group' }}"), (name, job)
    for name, job, s in rust:
        assert s["with"]["save-if"] == "${{ github.ref == 'refs/heads/main' }}", (name, job)
    for name, job, s in saving:
        assert "github.event_name != 'merge_group'" in str(s.get("if")), (name, job, s["name"])


def test_queue_runs_still_restore_what_other_runs_saved():
    def keyed(action):
        return {(name, job, json.dumps(s["with"], sort_keys=True))
                for name, job, s in queue_steps(action)}
    assert keyed("actions/cache/restore") == keyed("actions/cache")
    for name, job, s in queue_steps("actions/cache/restore"):
        assert "github.event_name == 'merge_group'" in s["if"], (name, job)
