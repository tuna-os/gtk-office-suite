"""The real-document lab runs for every change that reaches an app's rendering.

render-real.yml used to be path-filtered to the corpus and the lab, so
DCK-006 (#1574), which changed only decks-core, merged a deck that went from
amber to red without the lab running. It now starts on every pull request
and each app's job asks tools/render-lab/real_scope.py whether the change
reaches it. Getting that answer wrong is silent in the direction of running
too little — a green check that rendered nothing — so it is pinned here: the
scope comes from the Cargo manifests rather than a list, and the workflow
keeps every app's check reporting on every pull request. render-parity.yml
uses the same scope to start lab jobs only for the apps a change reaches.
"""

import contextlib
import hashlib
import importlib.util
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

import pytest
import yaml

REPO_ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = REPO_ROOT / ".github" / "workflows" / "render-real.yml"
PARITY_WORKFLOW = REPO_ROOT / ".github" / "workflows" / "render-parity.yml"
LAB = REPO_ROOT / "tools/render-lab"
REAL = ".github/workflows/render-real.yml"
PARITY = ".github/workflows/render-parity.yml"
sys.path.insert(0, str(REPO_ROOT / "tools" / "render-lab"))

import real_scope  # noqa: E402

# What DCK-006 (#1574) changed, abridged: decks-core and a roadmap row.
DCK_006 = ["ROADMAP.md", "decks-core/src/engine/shape.rs", "decks-core/src/odp.rs",
           "decks-core/tests/master_view.rs"]


def apps_reached(changed, workflow=REAL):
    return {app for app in real_scope.APPS if real_scope.reaching(app, changed, workflow=workflow)}


class WhatReachesEachApp(unittest.TestCase):
    def test_the_change_that_regressed_a_real_deck_runs_decks(self):
        self.assertEqual(apps_reached(DCK_006), {"decks"})

    def test_a_shared_core_crate_runs_every_app_that_links_it(self):
        # No other app's core links letters-core any more (ADR 0012, #1661
        # and #1662), so a Letters core change runs Letters alone.
        self.assertEqual(apps_reached(["letters-core/src/layout.rs"]), {"letters"})
        self.assertEqual(apps_reached(["suite-common-core/src/units.rs"]),
                         {"letters", "tables", "decks"})
        self.assertEqual(apps_reached(["suite-common/src/lib.rs"]),
                         {"letters", "tables", "decks"})

    def test_an_app_crate_runs_only_that_app(self):
        self.assertEqual(apps_reached(["letters/src/window.rs"]), {"letters"})
        self.assertEqual(apps_reached(["tables/Cargo.toml"]), {"tables"})
        self.assertEqual(apps_reached(["tables-core/src/model.rs"]), {"tables"})

    def test_suite_export_reaches_the_apps_that_link_it(self):
        self.assertEqual(apps_reached(["suite-export/src/lib.rs"]), {"letters", "tables"})

    def test_shared_inputs_run_every_app(self):
        for path in ("Cargo.lock", "Cargo.toml", "tools/render-lab/compare.py",
                     "tools/render-lab/baseline-real.json", ".github/workflows/render-real.yml"):
            with self.subTest(path=path):
                self.assertEqual(apps_reached([path]), set(real_scope.APPS))

    def test_changes_that_cannot_change_a_render_run_nothing(self):
        for path in ("docs/TESTING.md", "tests/gui/test_smoke.py", "fuzz/Cargo.toml",
                     "flatpak/org.tunaos.letters.json", ".github/workflows/ci.yml",
                     "conformance/required-checks.json"):
            with self.subTest(path=path):
                self.assertEqual(apps_reached([path]), set())

    def test_a_crates_tests_benches_and_examples_run_nothing(self):
        # Not linked into the app: #3251's decks-core/tests/soffice_oracle.rs
        # rendered every Decks document three ways (nextest still runs it).
        for path in ("decks-core/tests/soffice_oracle.rs", "tables-core/examples/dump.rs",
                     "letters-core/tests/corpus/README.md", "suite-common-core/benches/b.rs"):
            with self.subTest(path=path):
                self.assertEqual(apps_reached([path]), set())
        self.assertEqual(apps_reached(["decks-core/src/engine/shape.rs"]), {"decks"})

    def test_the_render_labs_own_tests_still_reach_every_app(self):
        # Only a crate's test directories are left out, not a shared input's.
        self.assertEqual(apps_reached(["tools/render-lab/tests/x.py"]), set(real_scope.APPS))

    def test_a_prefix_is_a_directory_not_a_name_prefix(self):
        self.assertEqual(apps_reached(["letters-core-extra/src/lib.rs", "decks.md",
                                       "Cargo.lock.orig"]), set())

    def test_every_app_crate_is_in_its_own_scope(self):
        for app in real_scope.APPS:
            with self.subTest(app=app):
                self.assertIn(f"{app}/", real_scope.scope(app))


class ScopeComesFromTheManifests(unittest.TestCase):
    """A new path dependency widens the scope without anyone editing a list."""

    def workspace(self, crates):
        root = Path(tempfile.mkdtemp())
        for crate, deps in crates.items():
            (root / crate).mkdir()
            lines = ["[package]", f'name = "{crate}"', "[dependencies]"]
            lines += [f'{dep} = {{ path = "../{dep}" }}' for dep in deps]
            (root / crate / "Cargo.toml").write_text("\n".join(lines) + "\n")
        return root

    def test_transitive_path_dependencies_are_followed(self):
        root = self.workspace({"letters": ["letters-core"], "letters-core": ["new-engine"],
                               "new-engine": []})
        self.assertEqual(real_scope.workspace_crates("letters", root),
                         {"letters", "letters-core", "new-engine"})
        self.assertTrue(real_scope.reaching("letters", ["new-engine/src/lib.rs"], root))

    def test_dev_dependencies_do_not_widen_the_scope(self):
        root = self.workspace({"decks": [], "test-helpers": []})
        with open(root / "decks" / "Cargo.toml", "a") as handle:
            handle.write('[dev-dependencies]\ntest-helpers = { path = "../test-helpers" }\n')
        self.assertEqual(real_scope.workspace_crates("decks", root), {"decks"})

    def test_target_specific_dependencies_are_followed(self):
        root = self.workspace({"tables": [], "platform": []})
        with open(root / "tables" / "Cargo.toml", "a") as handle:
            handle.write("[target.'cfg(unix)'.dependencies]\n"
                         'platform = { path = "../platform" }\n')
        self.assertEqual(real_scope.workspace_crates("tables", root), {"tables", "platform"})

    def test_an_unreadable_dependency_raises_rather_than_shrinking(self):
        root = self.workspace({"letters": ["gone"]})
        with self.assertRaises(FileNotFoundError):
            real_scope.workspace_crates("letters", root)

    def test_an_unknown_app_raises(self):
        with self.assertRaises(ValueError):
            real_scope.scope("drawings")


class TheWorkflowReportsEveryAppOnEveryPullRequest(unittest.TestCase):
    def setUp(self):
        with open(WORKFLOW, encoding="utf-8") as handle:
            self.wf = yaml.safe_load(handle)
        self.jobs = self.wf["jobs"]

    def test_every_pull_request_starts_it(self):
        on = self.wf.get("on", self.wf.get(True))
        self.assertIn("pull_request", on)
        trigger = on["pull_request"] or {}
        for key in ("paths", "paths-ignore", "branches-ignore"):
            self.assertNotIn(key, trigger,
                             "a paths: filter on render-real.yml stops its checks reporting "
                             "on pull requests outside it; decide per app in the scope step")
        # Extra activity types (ready_for_review, #2903) are fine; dropping
        # one of the defaults would leave a push that reports nothing.
        types = trigger.get("types")
        if types is not None:
            self.assertLessEqual({"opened", "synchronize", "reopened"}, set(types))

    def test_the_jobs_themselves_always_run(self):
        self.assertNotIn("if", self.jobs["shard"])
        self.assertEqual(self.jobs["lab"]["if"], "${{ !cancelled() }}",
                         "a skipped matrix job reports under its unexpanded name, so the "
                         "required Real documents (<app>) check would never arrive")

    def test_the_matrix_is_the_apps_the_scope_knows(self):
        for name in ("shard", "lab"):
            self.assertEqual(set(self.jobs[name]["strategy"]["matrix"]["app"]), set(real_scope.APPS))

    def test_every_step_after_the_scope_is_gated_by_it(self):
        for name in ("shard", "lab"):
            steps = self.jobs[name]["steps"]
            at = [step.get("id") for step in steps].index("scope")
            self.assertIn("real_scope.py", steps[at]["run"])
            self.assertIn("HEAD^1 HEAD", steps[at]["run"])
            for step in steps[at + 1:]:
                if step.get("name") == "The shards passed":
                    continue
                with self.subTest(job=name, step=step.get("name") or step.get("uses")):
                    self.assertIn("steps.scope.outputs.run == 'true'", str(step.get("if")))

    def test_both_jobs_scope_alike(self):
        scopes = [next(s for s in self.jobs[n]["steps"] if s.get("id") == "scope") for n in ("shard", "lab")]
        self.assertEqual(*scopes)

    def test_the_verdict_job_fails_with_any_shard(self):
        last = self.jobs["lab"]["steps"][-1]
        self.assertEqual(self.jobs["lab"]["needs"], "shard")
        self.assertEqual(last["if"], "always()")
        self.assertEqual(last["env"]["SHARDS"], "${{ needs.shard.result }}")

    def test_the_shards_and_the_merge_agree_on_their_number_and_names(self):
        count = len(self.jobs["shard"]["strategy"]["matrix"]["shard"])
        render = next(s for s in self.jobs["shard"]["steps"] if s.get("id") == "run")
        self.assertEqual(render["env"]["RENDER_LAB_SHARD"], f"${{{{ matrix.shard }}}}/{count}")
        steps = self.jobs["lab"]["steps"]
        names = [s["with"]["name"] for s in steps if "download-artifact" in str(s.get("uses"))]
        self.assertEqual(names, [f"render-real-shard-${{{{ matrix.app }}}}-{i}" for i in range(1, count + 1)])
        self.assertTrue(any(f"--shards {count} " in s.get("run", "") for s in steps))
        self.assertIn('-e RENDER_LAB_SHARD=', (REPO_ROOT / "tools/render-lab/run.sh").read_text())

    def test_the_scope_has_the_merge_commits_parents(self):
        for name in ("shard", "lab"):
            checkout = self.jobs[name]["steps"][0]
            self.assertTrue(checkout["uses"].startswith("actions/checkout@"))
            self.assertGreaterEqual(int(checkout.get("with", {}).get("fetch-depth", 1)), 2)


class EachWorkflowIsInItsOwnScope(unittest.TestCase):
    """render-parity.yml shares the scope; each workflow reruns every app only
    when it itself changes, not when the other one does."""

    def test_a_workflow_change_reaches_every_app_it_renders(self):
        self.assertEqual(apps_reached([REAL], REAL), set(real_scope.APPS))
        self.assertEqual(apps_reached([PARITY], PARITY), set(real_scope.APPS))

    def test_the_other_workflow_does_not(self):
        self.assertEqual(apps_reached([PARITY], REAL), set())
        self.assertEqual(apps_reached([REAL], PARITY), set())


class TheCommandLine(unittest.TestCase):
    def run_main(self, *argv):
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(real_scope.main(list(argv)), 0)
        return out.getvalue().strip()

    def changed(self, paths):
        handle = tempfile.NamedTemporaryFile("w", suffix=".txt", delete=False)
        handle.write("\n".join(paths) + "\n")
        handle.close()
        return handle.name

    def test_one_app_prints_true_or_false(self):
        path = self.changed(DCK_006)
        self.assertEqual(self.run_main("--workflow", REAL, "--app", "decks", "--changed", path), "true")
        self.assertEqual(self.run_main("--workflow", REAL, "--app", "letters", "--changed", path), "false")

    def test_without_an_app_it_prints_the_apps_reached_as_json(self):
        self.assertEqual(json.loads(self.run_main("--workflow", PARITY, "--changed", self.changed(DCK_006))),
                         ["decks"])
        self.assertEqual(json.loads(self.run_main("--workflow", PARITY, "--changed",
                                                  self.changed(["docs/TESTING.md"]))), [])

    def test_all_is_every_app(self):
        self.assertEqual(json.loads(self.run_main("--workflow", PARITY, "--all")), list(real_scope.APPS))
        self.assertEqual(self.run_main("--workflow", PARITY, "--app", "tables", "--all"), "true")


class RenderParityLabsFollowTheScope(unittest.TestCase):
    """render-parity.yml starts lab jobs only for the apps in scope; its two
    report jobs report on every pull request and are the verdict."""

    def setUp(self):
        with open(PARITY_WORKFLOW, encoding="utf-8") as handle:
            self.jobs = yaml.safe_load(handle)["jobs"]

    def test_the_scope_job_asks_real_scope_for_this_workflow(self):
        job = self.jobs["scope"]
        self.assertNotIn("if", job)
        run = next(step["run"] for step in job["steps"] if step.get("id") == "scope")
        self.assertIn(f"real_scope.py --workflow {PARITY}", run)
        self.assertIn("HEAD^1 HEAD", run)
        self.assertIn("--all", run)
        self.assertEqual(job["steps"][0]["with"]["fetch-depth"], 0, "0 is the whole history")

    def test_every_lab_is_a_cell_per_app_in_scope(self):
        for name in ("lab", "export-lab"):
            with self.subTest(job=name):
                job = self.jobs[name]
                self.assertEqual(job["needs"], "scope")
                self.assertEqual(job["if"], "needs.scope.outputs.apps != '[]'",
                                 "an empty matrix is an error, not a skip")
                self.assertEqual(job["strategy"]["matrix"]["app"], "${{ fromJSON(needs.scope.outputs.apps) }}")

    def test_the_reports_judge_the_scope_and_the_labs(self):
        for name, lab in (("report", "lab"), ("export-report", "export-lab")):
            with self.subTest(job=name):
                job = self.jobs[name]
                self.assertEqual(job["needs"], ["scope", lab])
                self.assertEqual(job["if"], "${{ !cancelled() }}")
                first = job["steps"][0]
                self.assertEqual(first.get("id"), "inscope")
                self.assertEqual(first["env"]["SCOPE"], "${{ needs.scope.result }}")
                self.assertIn('[ "$SCOPE" != success ]', first["run"])
                last = job["steps"][-1]
                self.assertEqual(last["env"]["LAB"], f"${{{{ needs.{lab}.result }}}}")
                self.assertIn('[ "$LAB" != success ]', last["run"])
                self.assertIn("always()", last["if"])


class PushRendersWhatChangedSinceTheLastSuccessfulRun(unittest.TestCase):
    """The scope step's own script, run in a small repository with a fake `gh`:
    a push to main renders the apps changed since the last successful push run
    (#3521), and every app when that base cannot be established."""

    def setUp(self):
        with open(PARITY_WORKFLOW, encoding="utf-8") as handle:
            self.job = yaml.safe_load(handle)["jobs"]["scope"]
        self.script = next(s["run"] for s in self.job["steps"] if s.get("id") == "scope")
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.repo = self.tmp / "repo"
        self.write("tools/render-lab/real_scope.py", (LAB / "real_scope.py").read_text())
        for app in real_scope.APPS:
            self.write(f"{app}/Cargo.toml", f'[package]\nname = "{app}"\n')
        self.git("init", "-q", "-b", "main")
        self.base = self.commit("docs/a.md")

    def write(self, path, text):
        (self.repo / path).parent.mkdir(parents=True, exist_ok=True)
        (self.repo / path).write_text(text)

    def git(self, *argv):
        return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                               "-c", "commit.gpgsign=false", *argv], cwd=self.repo, check=True,
                              capture_output=True, text=True).stdout.strip()

    def commit(self, path):
        self.write(path, path)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", path)
        return self.git("rev-parse", "HEAD")

    def apps(self, answer, event="push", status=0):
        """The apps the step puts in scope when the API answers `answer`."""
        gh = self.tmp / "bin" / "gh"
        gh.parent.mkdir(exist_ok=True)
        gh.write_text(f'#!/bin/sh\necho "$@" >> "{self.tmp}/gh.args"\necho "{answer}"\nexit {status}\n')
        gh.chmod(0o755)
        output = self.tmp / "output"
        output.write_text("")
        env = dict(os.environ, PATH=f"{gh.parent}{os.pathsep}{os.environ['PATH']}",
                   GITHUB_EVENT_NAME=event, GITHUB_OUTPUT=str(output), RUNNER_TEMP=str(self.tmp),
                   GITHUB_STEP_SUMMARY=str(self.tmp / "summary"), GITHUB_REPOSITORY="o/r",
                   DRAFT="", RENDER_CI="false")
        subprocess.run(["bash", "-e", "-c", self.script], cwd=self.repo, env=env, check=True,
                       capture_output=True)
        return json.loads(output.read_text().strip().removeprefix("apps="))

    def test_a_push_that_reaches_no_app_renders_nothing(self):
        self.commit("docs/b.md")
        self.assertEqual(self.apps(self.base), [])
        query = (self.tmp / "gh.args").read_text()
        for part in ("render-parity.yml/runs", "branch=main", "event=push", "status=success"):
            self.assertIn(part, query)

    def test_every_commit_since_that_run_is_in_the_diff(self):
        # A cancelled run's changes: not in the last commit, never rendered.
        self.commit("decks/src/a.rs")
        self.commit("docs/b.md")
        self.assertEqual(self.apps(self.base), ["decks"])

    def test_every_app_when_the_base_cannot_be_established(self):
        self.git("checkout", "-q", "-b", "side")
        side = self.commit("docs/side.md")
        self.git("checkout", "-q", "main")
        self.commit("docs/b.md")
        for name, answer, status in (("no successful run", "", 0), ("API failure", self.base, 1),
                                     ("not an ancestor", side, 0), ("unknown commit", "0" * 40, 0)):
            with self.subTest(name):
                self.assertEqual(self.apps(answer, status=status), list(real_scope.APPS))

    def test_the_nightly_and_a_request_render_every_app(self):
        for event in ("schedule", "repository_dispatch"):
            with self.subTest(event):
                self.assertEqual(self.apps(self.base, event=event), list(real_scope.APPS))

    def test_the_job_can_read_runs_and_history_and_nothing_more(self):
        self.assertEqual(self.job["permissions"], {"contents": "read", "actions": "read"})
        step = next(s for s in self.job["steps"] if s.get("id") == "scope")
        self.assertEqual(step["env"]["GH_TOKEN"], "${{ github.token }}")


# A real-corpus document that can't be fetched is walked by the ratchet
# and reported as missing, not dropped from the run (#2900).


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


if __name__ == "__main__":
    unittest.main()


class ADraftRendersNothingUnlessAskedTo(unittest.TestCase):
    """#2903: a draft pull request takes no render out of the runner queue,
    unless it carries the `render-ci` label. The scope steps decide it, so
    the required checks still report. Each case runs the step's own script
    in an empty directory: a draft stops before it touches git, and any
    other pull request goes on to the diff, which fails here for want of a
    merge commit."""

    def scope_step(self, workflow, job, name_start):
        with open(workflow, encoding="utf-8") as handle:
            wf = yaml.safe_load(handle)
        for step in wf["jobs"][job]["steps"]:
            if step.get("name", "").startswith(name_start):
                return step
        self.fail(f"no {name_start!r} step in {workflow.name}")

    def run_step(self, step, draft, render_ci):
        import os
        import subprocess
        with tempfile.TemporaryDirectory() as tmp:
            out, summary = Path(tmp, "out"), Path(tmp, "summary")
            out.touch()
            summary.touch()
            env = dict(os.environ, GITHUB_EVENT_NAME="pull_request", GITHUB_OUTPUT=str(out),
                       GITHUB_STEP_SUMMARY=str(summary), RUNNER_TEMP=tmp, APP="decks",
                       DRAFT=draft, RENDER_CI=render_ci, GIT_CEILING_DIRECTORIES=tmp)
            done = subprocess.run(["bash", "-e", "-c", step["run"]], cwd=tmp, env=env,
                                  capture_output=True, text=True)
            return done.returncode, out.read_text(), summary.read_text()

    def cases(self):
        return [
            (self.scope_step(WORKFLOW, "lab", "Does the change reach"), "run=false"),
            (self.scope_step(PARITY_WORKFLOW, "scope", "Which apps"), "apps=[]"),
        ]

    def test_the_steps_read_draft_and_label_from_the_event(self):
        for step, _ in self.cases():
            env = step.get("env", {})
            self.assertEqual(env.get("DRAFT"), "${{ github.event.pull_request.draft }}")
            self.assertIn("'render-ci'", env.get("RENDER_CI", ""))

    def test_a_draft_renders_nothing(self):
        for step, empty in self.cases():
            code, out, summary = self.run_step(step, "true", "false")
            self.assertEqual(code, 0, step["name"])
            self.assertEqual(out.strip(), empty)
            self.assertIn("render-ci", summary)

    def test_a_labelled_draft_or_a_ready_pull_request_goes_on_to_the_diff(self):
        for step, empty in self.cases():
            for draft, label in (("true", "true"), ("false", "false")):
                code, out, _ = self.run_step(step, draft, label)
                self.assertNotEqual(code, 0, (step["name"], draft, label))
                self.assertNotIn(empty, out)

    def test_marking_a_draft_ready_starts_a_run(self):
        for workflow in (WORKFLOW, PARITY_WORKFLOW):
            with open(workflow, encoding="utf-8") as handle:
                wf = yaml.safe_load(handle)
            on = wf.get("on", wf.get(True))
            self.assertIn("ready_for_review", on["pull_request"]["types"], workflow.name)
            self.assertNotIn("labeled", on["pull_request"]["types"], workflow.name)
