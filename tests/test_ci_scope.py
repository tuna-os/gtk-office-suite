"""The heavy lanes skip what a change cannot reach, and still report.

scripts/ci_scope.py decides, from a pull request's changed paths, whether the
workspace lanes (ci.yml `test`, gui-tests.yml `smoke`) have work and which
apps' Flatpaks can change. Getting it wrong is silent in one direction only:
a green check that built nothing. So the fallback is pinned here ("unsure"
runs everything), and so is the shape of the workflows: every heavy step is
gated per step, none by a job-level `if:` or a `paths:` filter, so the
required checks keep reporting (conformance/required_checks.py).
"""

import os
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

import yaml

REPO_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO_ROOT / "scripts"))

import ci_scope  # noqa: E402

ALL = list(ci_scope.APPS)


def repo_with(files):
    """A throwaway git repository holding `files` (path -> text)."""
    root = Path(tempfile.mkdtemp())
    for name, text in files.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    subprocess.run(["git", "add", "-A"], cwd=root, check=True)
    return root


class WhatIsInert(unittest.TestCase):
    def test_other_workspaces_and_unrelated_workflows_are_inert(self):
        for path in ("lifafa/src/lib.rs", "mandelbrot/Cargo.lock", "renovate.json",
                     "collab/headless/Cargo.lock", "collab/collabd/src/main.rs",
                     "tools/collab-spike/Cargo.lock", "tools/crdt-spike/Cargo.toml",
                     ".github/workflows/publish-flatpak.yml", ".github/workflows/actions.lock"):
            self.assertTrue(ci_scope.is_inert(path), path)

    def test_the_workflows_that_run_the_heavy_lanes_are_not_inert(self):
        for path in ci_scope.HEAVY_WORKFLOWS:
            self.assertFalse(ci_scope.is_inert(path), path)

    def test_code_and_the_things_it_is_built_from_are_not_inert(self):
        for path in ("letters/src/window.rs", "Cargo.lock", "Cargo.toml", "flatpak/org.tunaos.letters.json",
                     "scripts/ci_scope.py", "tests/gui/test_smoke.py", "conformance/capabilities.json",
                     "tools/flatpak-smoke/letters_page_ink.py", "docs/collab-spec/schemas/meta.schema.json"):
            self.assertFalse(ci_scope.is_inert(path), path)

    def test_the_render_lab_is_inert(self):
        # Judged by render-parity.yml and render-real.yml (their own scope)
        # and ci.yml's python lane, which always runs; no heavy lane loads it.
        for path in ("tools/render-lab/run.sh", "tools/render-lab/baseline.json",
                     "tools/render-lab/baseline-real.json", "tools/render-lab/compare.py"):
            self.assertTrue(ci_scope.is_inert(path), path)

    def test_a_prose_file_only_the_render_lab_quotes_is_inert(self):
        root = repo_with({
            "tools/render-lab/readme_status.py": "README = 'NOTES.md'\n",
            "tools/flatpak-smoke/check.py": "print('built')\n",
            "NOTES.md": "# notes\n",
        })
        self.assertTrue(ci_scope.is_inert("NOTES.md", root))
        (root / "tools/flatpak-smoke/check.py").write_text("open('NOTES.md')\n")
        subprocess.run(["git", "add", "-A"], cwd=root, check=True)
        self.assertFalse(ci_scope.is_inert("NOTES.md", root), "a heavy-lane source still counts")

    def test_a_changelog_fragment_is_prose(self):
        # Checked by the python lane, read at release time: no heavy lane
        # reads it, so it must not make a one-app change build every Flatpak.
        self.assertTrue(ci_scope.is_inert("changelog.d/fixed-decks-something.md"))
        self.assertEqual(ci_scope.apps_reached(["changelog.d/fixed-decks-something.md", "decks/src/canvas.rs"]), ["decks"])

    def test_unclassified_paths_are_not_inert(self):
        for path in ("brand-new-top-level-dir/file.bin", "Makefile", "justfile"):
            self.assertFalse(ci_scope.is_inert(path), path)

    def test_a_prose_file_a_source_quotes_is_not_inert(self):
        root = repo_with({
            "letters-core/src/lib.rs": 'include_str!("../../docs/FORMATS.md");\n',
            "tests/gui/tour.py": 'OUT = "docs/features/img"\n',
            "scripts/x.sh": "cat NOTES.md\n",
            "docs/FORMATS.md": "x", "docs/DESIGN.md": "x",
            "docs/features/img/a.png": "x", "NOTES.md": "x", "ROADMAP.md": "x",
        })
        self.assertFalse(ci_scope.is_inert("docs/FORMATS.md", root))
        self.assertFalse(ci_scope.is_inert("docs/features/img/a.png", root))
        self.assertFalse(ci_scope.is_inert("NOTES.md", root))
        self.assertTrue(ci_scope.is_inert("docs/DESIGN.md", root))
        self.assertTrue(ci_scope.is_inert("ROADMAP.md", root))

    def test_a_prose_file_a_directory_walk_reads_is_not_inert(self):
        root = repo_with({
            "decks-core/src/lib.rs": 'std::fs::read_dir("docs/examples")\n',
            "docs/examples/one.json": "{}",
        })
        self.assertFalse(ci_scope.is_inert("docs/examples/one.json", root))

    def test_a_mention_in_a_comment_does_not_count(self):
        root = repo_with({
            "decks-core/src/shape.rs": "// The Phase 1 model (docs/ROADMAP-X.md).\n/// see NOTES.md\n",
            "scripts/x.py": "# reads nothing from docs/ROADMAP-X.md\n",
            "docs/ROADMAP-X.md": "x", "NOTES.md": "x",
        })
        self.assertTrue(ci_scope.is_inert("docs/ROADMAP-X.md", root))
        self.assertTrue(ci_scope.is_inert("NOTES.md", root))
        (root / "scripts/x.py").write_text("open('docs/ROADMAP-X.md')  # read it\n")
        subprocess.run(["git", "add", "-A"], cwd=root, check=True)
        self.assertFalse(ci_scope.is_inert("docs/ROADMAP-X.md", root), "code after a comment marker counts")

    def test_a_bare_name_meaning_the_file_beside_it_does_not_count(self):
        root = repo_with({
            "third_party/dep/Cargo.toml": 'readme = "README.md"\n',
            "third_party/dep/README.md": "x",
            "scripts/run.sh": "cat README.md\n",
            "README.md": "x",
        })
        self.assertFalse(ci_scope.is_inert("README.md", root), "scripts/ has no README.md of its own")
        (root / "scripts/run.sh").write_text("echo hi\n")
        subprocess.run(["git", "add", "-A"], cwd=root, check=True)
        self.assertTrue(ci_scope.is_inert("README.md", root))
        self.assertFalse(ci_scope.is_inert("third_party/dep/README.md", root), "not prose: vendored code")

    def test_a_top_level_python_test_is_inert_unless_a_heavy_lane_imports_it(self):
        root = repo_with({
            "tests/test_scope.py": "x", "tests/test_shared.py": "x",
            "tests/gui/test_smoke.py": "from test_shared import helper\n",
        })
        self.assertTrue(ci_scope.is_inert("tests/test_scope.py", root))
        self.assertFalse(ci_scope.is_inert("tests/test_shared.py", root), "imported by its module name")
        for path in ("tests/gui/test_smoke.py", "tests/fixtures/example_letter.md",
                     "tests/adaptive_editor_contract.py", "tests/conftest.py"):
            self.assertFalse(ci_scope.is_inert(path, root), path)

    def test_the_release_scripts_are_inert(self):
        # Run by the release workflows; no heavy lane runs or reads them.
        self.assertTrue(ci_scope.is_inert("tools/release/cut_release.py"))

    def test_the_coding_agents_brain_is_inert(self):
        for path in ("brain/index.md", ".agents/skills/plan/SKILL.md", ".claude/settings.json"):
            with self.subTest(path=path):
                self.assertTrue(ci_scope.is_inert(path))

    def test_the_real_repository_readme_and_roadmap_are_inert(self):
        # Named only in comments and in vendored crates' own manifests; each
        # edit used to build clippy, nextest, three Flatpaks and the journeys.
        self.assertTrue(ci_scope.is_inert("README.md"))
        self.assertTrue(ci_scope.is_inert("docs/RENDER-PARITY-ROADMAP.md"))

    def test_the_real_repository_keeps_what_rust_includes(self):
        # include_str!("../../docs/FORMATS.md") is in the workspace today.
        self.assertFalse(ci_scope.is_inert("docs/FORMATS.md"))


    def test_every_workspace_crate_is_a_source_of_mentions(self):
        # A crate left out could include_str! a prose file that reads as inert.
        with open(REPO_ROOT / "Cargo.toml", "rb") as handle:
            members = tomllib.load(handle)["workspace"]["members"]
        self.assertEqual(sorted(set(members) - set(ci_scope.SOURCES)), [])


class WhichFlatpaksCanChange(unittest.TestCase):
    def test_an_app_crate_reaches_that_app_only(self):
        self.assertEqual(ci_scope.apps_reached(["decks/src/window.rs"]), ["decks"])
        self.assertEqual(ci_scope.apps_reached(["tables-core/src/model.rs"]), ["tables"])

    def test_a_shared_crate_reaches_the_apps_that_link_it(self):
        self.assertEqual(ci_scope.apps_reached(["suite-common-core/src/units.rs"]), ALL)

    def test_shared_files_and_unknown_paths_reach_every_app(self):
        for path in ("Cargo.lock", "flatpak/org.tunaos.letters.json", "third_party/README.md",
                     "tools/flatpak-smoke/letters_page_ink.py", "no-such-dir/file"):
            self.assertEqual(ci_scope.apps_reached([path]), ALL, path)

    def test_a_crates_tests_benches_and_examples_reach_no_flatpak(self):
        # Not linked into an app; nextest still runs them (heavy stays true).
        for path in ("decks-core/tests/soffice_oracle.rs", "tables-core/examples/dump.rs",
                     "letters-core/tests/corpus/README.md"):
            self.assertEqual(ci_scope.apps_reached([path]), [], path)
            self.assertFalse(ci_scope.is_inert(path), path)
        self.assertEqual(ci_scope.apps_reached(["decks-core/tests/a.rs", "tables/src/b.rs"]), ["tables"])

    def test_inert_paths_add_nothing(self):
        self.assertEqual(ci_scope.apps_reached(["lifafa/src/x.rs", "decks/src/a.rs"]), ["decks"])
        self.assertEqual(ci_scope.apps_reached(["lifafa/src/x.rs"]), [])
        self.assertEqual(ci_scope.apps_reached(["collab/headless/Cargo.lock"]), [])


def steps(workflow, job):
    with open(REPO_ROOT / ".github" / "workflows" / workflow, encoding="utf-8") as handle:
        return yaml.safe_load(handle)["jobs"][job]["steps"]


class TheHeavyStepsAreGated(unittest.TestCase):
    """Each step after the scope step is decided by it; none is left running."""

    def check(self, workflow, job, expression, ungated=()):
        body = steps(workflow, job)
        scope = next(i for i, step in enumerate(body) if step.get("id") == "scope")
        gated = [step for step in body[scope + 1:] if step.get("name") not in ungated]
        self.assertTrue(gated, f"{workflow} {job}: nothing follows the scope step")
        for step in gated:
            self.assertIn(expression, str(step.get("if", "")),
                          f"{workflow} {job}: step {step.get('name', step)} runs whatever the scope says")

    def test_ci_test_job(self):
        self.check("ci.yml", "test", "steps.scope.outputs.heavy == 'true'")

    def test_gui_smoke_job(self):
        self.check("gui-tests.yml", "smoke", "steps.scope.outputs.heavy == 'true'")

    def test_ci_flatpak_job(self):
        body = steps("ci.yml", "flatpak")
        for step in body:
            self.assertIn("needs.test.outputs.flatpak", str(step.get("if", "")), step.get("name", step))

    def test_a_draft_runs_no_heavy_lane_unless_labelled(self):
        # As the render labs skip drafts without `render-ci` (#2903).
        for workflow, job in (("ci.yml", "test"), ("gui-tests.yml", "smoke")):
            scope = next(step for step in steps(workflow, job) if step.get("id") == "scope")
            self.assertEqual(scope["env"]["DRAFT"], "${{ github.event.pull_request.draft }}", workflow)
            self.assertIn("'full-ci'", scope["env"]["FULL_CI"], workflow)
            self.assertIn("ci_scope.py --draft", scope["run"], workflow)

    def test_marking_a_draft_ready_starts_the_run(self):
        for workflow in ("ci.yml", "gui-tests.yml", "mandelbrot.yml"):
            with open(REPO_ROOT / ".github" / "workflows" / workflow, encoding="utf-8") as handle:
                on = yaml.safe_load(handle)[True]  # PyYAML reads `on:` as True
            self.assertIn("ready_for_review", on["pull_request"].get("types", []), workflow)
            self.assertIn("synchronize", on["pull_request"]["types"], workflow)

    def test_the_draft_scope_runs_nothing(self):
        out = subprocess.run([sys.executable, str(REPO_ROOT / "scripts" / "ci_scope.py"), "--draft"],
                             capture_output=True, text=True, check=True).stdout
        self.assertEqual(out.split(), ["heavy=false", "flatpak=[]"])

    def test_no_heavy_job_is_skipped_as_a_whole(self):
        for workflow, job in (("ci.yml", "test"), ("ci.yml", "flatpak"), ("gui-tests.yml", "smoke")):
            with open(REPO_ROOT / ".github" / "workflows" / workflow, encoding="utf-8") as handle:
                self.assertNotIn("if", yaml.safe_load(handle)["jobs"][job], f"{workflow} {job}")


class MandelbrotSkipsADraft(unittest.TestCase):
    """mandelbrot.yml scopes with its own `changes` job, not ci_scope.py, and
    follows the same draft rule (#3521). The step's script is run as is."""

    def scope(self, event="pull_request", draft="false", full_ci="false",
              changed="session/call/mod.rs"):
        root = repo_with({"README.md": "base\n"})
        git = ["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]
        subprocess.run([*git, "commit", "-qm", "base"], cwd=root, check=True)
        path = root / "mandelbrot" / "src" / changed
        path.parent.mkdir(parents=True)
        path.write_text("//\n")
        subprocess.run([*git, "add", "-A"], cwd=root, check=True)
        subprocess.run([*git, "commit", "-qm", "head"], cwd=root, check=True)
        step = next(step for step in steps("mandelbrot.yml", "changes") if step.get("id") == "diff")
        env = {**os.environ, "EVENT": event, "BASE": "HEAD~1", "HEAD": "HEAD",
               "DRAFT": draft, "FULL_CI": full_ci,
               "GITHUB_OUTPUT": str(root / "output"), "GITHUB_STEP_SUMMARY": str(root / "summary")}
        subprocess.run(["bash", "-c", step["run"]], cwd=root, env=env, check=True, capture_output=True)
        summary = root / "summary"
        return (root / "output").read_text().split(), summary.read_text() if summary.exists() else ""

    def test_a_draft_runs_nothing_and_says_how_to_opt_in(self):
        output, summary = self.scope(draft="true")
        self.assertEqual(output, ["mandelbrot=false", "calls=false", "requests=false"])
        self.assertIn("full-ci", summary)

    def test_a_labelled_draft_a_ready_pull_request_and_other_events_run(self):
        for case in ({"draft": "true", "full_ci": "true"}, {}, {"event": "push", "draft": ""},
                     {"event": "schedule", "draft": ""}, {"event": "workflow_dispatch", "draft": ""}):
            with self.subTest(**case):
                self.assertEqual(self.scope(**case)[0], ["mandelbrot=true", "calls=true", "requests=true"])

    def test_a_change_to_a_request_switch_runs_its_smoke_job_only(self):
        for changed, requests in (("utils/matrix/measure.rs", "true"),
                                  ("session/room/mod.rs", "true"),
                                  ("session/room/timeline/mod.rs", "true"),
                                  ("session/room/member.rs", "false")):
            with self.subTest(changed=changed):
                self.assertEqual(self.scope(changed=changed)[0],
                                 ["mandelbrot=true", "calls=false", f"requests={requests}"])

    def test_the_step_reads_the_draft_state_and_the_label(self):
        step = next(step for step in steps("mandelbrot.yml", "changes") if step.get("id") == "diff")
        self.assertEqual(step["env"]["DRAFT"], "${{ github.event.pull_request.draft }}")
        self.assertIn("'full-ci'", step["env"]["FULL_CI"])


class MandelbrotRequestCountWatch(unittest.TestCase):
    """The dispatch's watch has to outlast the preloads of the 2400-room
    account it is for, or a leg is cut off and its counts are wrong (#3505)."""

    def test_every_leg_can_preload_every_room_within_its_watch(self):
        with open(REPO_ROOT / ".github" / "workflows" / "mandelbrot.yml", encoding="utf-8") as handle:
            job = yaml.safe_load(handle)["jobs"]["request-count"]
        step = next(step for step in job["steps"] if step.get("name") == "Count requests")
        watch = int(step["env"]["WATCH_SECONDS"])
        delay = max(int(leg["delay"]) for leg in job["strategy"]["matrix"]["include"]) / 1000
        # One at a time: the app's 400 ms gap, the added latency and an
        # allowance for the request itself; then the login.
        self.assertGreater(watch, 2400 * (0.4 + delay + 0.1) + 120)
        # Both watches leave the setup and seeding their 30 minutes.
        self.assertLessEqual(2 * watch / 60 + 30, job["timeout-minutes"])


class ANewerPushToMainSupersedesTheOlderOne(unittest.TestCase):
    """A superseded main push is cancelled (#3135). That loses no coverage
    only while the newer push runs everything the cancelled one would have,
    and while a push can cancel neither the nightly nor a dispatch."""

    def test_only_a_pull_request_or_a_push_is_cancelled_by_its_own_kind(self):
        for workflow in ("gui-tests.yml", "appearance.yml"):
            with open(REPO_ROOT / ".github" / "workflows" / workflow, encoding="utf-8") as handle:
                concurrency = yaml.safe_load(handle)["concurrency"]
            self.assertTrue(concurrency["group"].endswith("-${{ github.event_name }}"), workflow)
            self.assertEqual(
                concurrency["cancel-in-progress"],
                "${{ github.event_name == 'pull_request' || github.event_name == 'push' }}", workflow)

    def selected(self, event):
        """The journey filter the real step writes for `event`, for a change
        to Letters alone."""
        step = next(step for step in steps("gui-tests.yml", "smoke") if step.get("id") == "affected")
        root = repo_with({"letters/a.rs": "1\n", "tests/gui/select_journeys.sh":
                          (REPO_ROOT / "tests/gui/select_journeys.sh").read_text()})
        (root / "tests/gui/select_journeys.sh").chmod(0o755)

        def git(*args):
            return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args],
                                  cwd=root, check=True, capture_output=True, text=True).stdout.strip()

        git("commit", "-qm", "base")
        base = git("rev-parse", "HEAD")
        (root / "letters/a.rs").write_text("2\n")
        git("commit", "-qm", "change", "letters/a.rs")
        values = {"github.event_name": event, "github.sha": git("rev-parse", "HEAD"),
                  "github.event.pull_request.base.sha": base if event == "pull_request" else "",
                  "github.event.before": base if event == "push" else ""}
        env = {name: values[value.strip("${} ")] for name, value in step["env"].items()}
        output = root / "output"
        subprocess.run(["bash", "-e", "-c", step["run"]], cwd=root, check=True, capture_output=True,
                       env={"PATH": os.environ["PATH"], "GITHUB_OUTPUT": str(output), **env})
        return output.read_text().strip()

    def test_only_a_pull_request_filters_the_journeys(self):
        self.assertEqual(self.selected("pull_request"), "filter=Letters")
        for event in ("push", "schedule", "workflow_dispatch"):
            self.assertEqual(self.selected(event), "filter=", event)


if __name__ == "__main__":
    unittest.main()
