"""Export parity's separate ratchet (tools/render-lab/export_compare.py).

Our-PDF-vs-LibreOffice-PDF verdicts move independently of screenshot
parity: they ratchet against baseline-export.json, never baseline.json.
These tests drive the ratchet directly with synthetic verdict cards, so
they run anywhere (no images, no OCR, no LibreOffice).
"""

import ast
import contextlib
import io
import json
import os
import subprocess
import sys
import tempfile
import types
import unittest
from unittest import mock

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "tools", "render-lab"))

try:
    import numpy  # noqa: F401 (export_compare imports compare, which needs it)
    import export_compare
    HAVE_EXPORT = True
except ImportError:  # pragma: no cover - the render lab's own image has them
    HAVE_EXPORT = False


def fx(app, feature):
    return {
        "app": app,
        "feature": feature,
        "file": f"{feature}.docx",
        "expect": f"{feature} renders",
    }


MANIFEST = [fx("letters", "toc"), fx("letters", "plain-paragraph")]


def card(verdicts):
    # Same shape as export_compare.main()'s scorecard: {key: {tier: metrics}}.
    return {k: {"export": {"verdict": v}} for k, v in verdicts.items()}


def base(verdicts):
    # Same shape as baseline-export.json: verdicts only, never metrics.
    return {k: {"export": v} for k, v in verdicts.items()}


def write_json(path, obj):
    with open(path, "w") as f:
        json.dump(obj, f)


@unittest.skipIf(not HAVE_EXPORT, "numpy and Pillow are the render lab's")
class ExportRatchetTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.base = os.path.join(self.tmp.name, "baseline-export.json")

    def args(self, update=False):
        return types.SimpleNamespace(baseline=self.base, update_baseline=update, out=self.tmp.name)

    def read_base(self):
        with open(self.base) as f:
            return json.load(f)

    def test_matching_verdicts_pass_clean(self):
        json.dump(base({"letters/toc": "green", "letters/plain-paragraph": "amber"}), open(self.base, "w"))
        export_compare.ratchet(
            self.args(), MANIFEST, card({"letters/toc": "green", "letters/plain-paragraph": "amber"})
        )
        summary = json.load(open(os.path.join(self.tmp.name, "summary-export.json")))
        self.assertEqual(summary["regressed"], [])
        self.assertEqual(summary["improved"], [])

    def test_regression_fails(self):
        json.dump(base({"letters/toc": "green"}), open(self.base, "w"))
        with self.assertRaises(SystemExit) as cm:
            export_compare.ratchet(self.args(), MANIFEST[:1], card({"letters/toc": "amber"}))
        self.assertEqual(cm.exception.code, 1)

    def test_improvement_without_update_fails_stale(self):
        json.dump(base({"letters/toc": "amber"}), open(self.base, "w"))
        with self.assertRaises(SystemExit) as cm:
            export_compare.ratchet(self.args(), MANIFEST[:1], card({"letters/toc": "green"}))
        self.assertEqual(cm.exception.code, 1)

    def test_propose_writes_the_merged_baseline_and_still_judges(self):
        json.dump(base({"letters/toc": "amber", "decks/autofit": "green"}), open(self.base, "w"))
        proposed = os.path.join(self.tmp.name, "proposed.json")
        args = types.SimpleNamespace(baseline=self.base, update_baseline=False, out=self.tmp.name, propose=proposed)
        with self.assertRaises(SystemExit) as cm:
            export_compare.ratchet(args, MANIFEST[:1], card({"letters/toc": "green"}))
        self.assertEqual(cm.exception.code, 1)
        self.assertEqual(json.load(open(proposed)), base({"letters/toc": "green", "decks/autofit": "green"}))
        self.assertEqual(self.read_base(), base({"letters/toc": "amber", "decks/autofit": "green"}))

    def test_update_baseline_locks_in_and_merges(self):
        json.dump(
            base({"letters/toc": "amber", "letters/plain-paragraph": "amber", "decks/autofit": "green"}),
            open(self.base, "w"),
        )
        export_compare.ratchet(
            self.args(update=True), MANIFEST, card({"letters/toc": "green", "letters/plain-paragraph": "amber"})
        )
        # The gain is locked in; the other app's entry survives the merge,
        # so a single-app run (--app) never drops the other app.
        self.assertEqual(
            self.read_base(),
            base({"letters/toc": "green", "letters/plain-paragraph": "amber", "decks/autofit": "green"}),
        )

    def test_new_fixture_against_an_existing_baseline_is_stale(self):
        json.dump(base({"letters/toc": "green"}), open(self.base, "w"))
        with self.assertRaises(SystemExit):
            export_compare.ratchet(
                self.args(), MANIFEST, card({"letters/toc": "green", "letters/plain-paragraph": "amber"})
            )

    def test_a_baselined_fixture_with_no_capture_is_a_regression(self):
        # The ratchet used to `continue` past a fixture with no measurement,
        # so a verdict could be locked in and then never checked again. That
        # is how every Tables export fixture sat "green" in the baseline
        # while CI never exported a single Tables PDF (#1194): an app missing
        # from the lab is evidence lost, not a clean run.
        json.dump(base({"letters/toc": "green", "letters/plain-paragraph": "green"}), open(self.base, "w"))
        with self.assertRaises(SystemExit) as cm:
            export_compare.ratchet(self.args(), MANIFEST, card({"letters/toc": "green"}))
        self.assertEqual(cm.exception.code, 1)
        summary = json.load(open(os.path.join(self.tmp.name, "summary-export.json")))
        self.assertEqual(
            summary["regressed"],
            [{"fixture": "letters/plain-paragraph", "tier": "export", "from": "green", "to": "missing"}],
        )

    def test_a_fixture_baselined_as_missing_with_no_capture_still_passes(self):
        # Nothing was ever measured, so nothing was lost: no regression.
        json.dump(base({"letters/toc": "green", "letters/plain-paragraph": "missing"}), open(self.base, "w"))
        export_compare.ratchet(self.args(), MANIFEST, card({"letters/toc": "green"}))
        summary = json.load(open(os.path.join(self.tmp.name, "summary-export.json")))
        self.assertEqual(summary["regressed"], [])

    def test_missing_baseline_means_not_yet_measured(self):
        # The seeded baseline-export.json records every opt-in fixture as
        # missing until real export captures exist; the first measured run
        # must fail stale so the verdicts get locked in honestly.
        json.dump(base({"letters/toc": "missing"}), open(self.base, "w"))
        with self.assertRaises(SystemExit):
            export_compare.ratchet(self.args(), MANIFEST[:1], card({"letters/toc": "amber"}))


@unittest.skipIf(not HAVE_EXPORT, "numpy and Pillow are the render lab's")
class ScreenRatchetTest(unittest.TestCase):
    """The screenshot ratchet (compare.py) had the same hole as the export
    one. Each app runs in its own CI job, so an app whose job never uploaded
    simply had no measurements, and its fixtures dropped out of the ratchet
    without a word. A tier is counted as run when any fixture was measured
    in it; within a run tier, a baselined fixture with no measurement is a
    regression. A tier nobody ran (a local `--tier A`) stays out of it."""

    def setUp(self):
        import compare
        self.compare = compare
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.base = os.path.join(self.tmp.name, "baseline.json")

    def run_ratchet(self, baseline, measured):
        write_json(self.base, baseline)
        manifest = [fx("letters", "toc"), fx("decks", "autofit")]
        card = {k: {t: {"verdict": v} for t, v in tiers.items()} for k, tiers in measured.items()}
        args = types.SimpleNamespace(baseline=self.base, update_baseline=False, out=self.tmp.name)
        self.compare.ratchet(args, manifest, card, {})
        return json.load(open(os.path.join(self.tmp.name, "summary.json")))

    def test_an_app_missing_from_a_tier_that_ran_is_a_regression(self):
        with self.assertRaises(SystemExit) as cm:
            self.run_ratchet(
                {"letters/toc": {"A": "green"}, "decks/autofit": {"A": "green"}},
                {"letters/toc": {"A": "green"}},
            )
        self.assertEqual(cm.exception.code, 1)

    def test_a_tier_nobody_ran_is_not_a_regression(self):
        # Baselined in A and B; this run measured A only, for every fixture.
        summary = self.run_ratchet(
            {"letters/toc": {"A": "green", "B": "green"}, "decks/autofit": {"A": "green", "B": "green"}},
            {"letters/toc": {"A": "green"}, "decks/autofit": {"A": "green"}},
        )
        self.assertEqual(summary["regressed"], [])

    def test_propose_writes_the_merged_baseline_and_still_judges(self):
        # One scoring pass gives CI both the verdict against the committed
        # baseline and the baseline to lock in (render-parity.yml used to
        # score every fixture twice for that).
        write_json(self.base, {"letters/toc": {"A": "amber", "B": "green"}, "decks/autofit": {"A": "green"}})
        proposed = os.path.join(self.tmp.name, "proposed.json")
        card = {"letters/toc": {"A": {"verdict": "green"}}}
        args = types.SimpleNamespace(baseline=self.base, update_baseline=False, out=self.tmp.name, propose=proposed)
        with self.assertRaises(SystemExit) as cm:
            self.compare.ratchet(args, [fx("letters", "toc")], card, {})
        self.assertEqual(cm.exception.code, 1, "an improvement not locked in is still stale")
        self.assertEqual(json.load(open(proposed)),
                         {"letters/toc": {"A": "green", "B": "green"}, "decks/autofit": {"A": "green"}})
        self.assertEqual(json.load(open(self.base))["letters/toc"]["A"], "amber", "the committed baseline is untouched")

    def verdict_output(self, baseline, measured, actions):
        """(ratchet.txt, annotation lines, stderr) of one ratchet run."""
        out, err = io.StringIO(), io.StringIO()
        with mock.patch.dict(os.environ, {"GITHUB_ACTIONS": actions}), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(err), \
                contextlib.suppress(SystemExit):
            self.run_ratchet(baseline, measured)
        with open(os.path.join(self.tmp.name, "ratchet.txt")) as f:
            text = f.read()
        return text, [ln for ln in out.getvalue().splitlines() if ln.startswith("::")], err.getvalue()

    # One regression per tier and one fixture the baseline does not know.
    CHANGED = (
        {"letters/toc": {"A": "green", "B": "green"}},
        {"letters/toc": {"A": "amber", "B": "red"}, "decks/autofit": {"A": "amber", "B": "green"}},
    )

    def test_regressed_and_stale_verdicts_both_land_in_ratchet_txt(self):
        text, _, err = self.verdict_output(*self.CHANGED, actions="")
        self.assertIn("RATCHET FAILED", text)
        self.assertIn("RATCHET STALE", text)
        for delta in ("letters/toc A: green -> amber", "letters/toc B: green -> red",
                      "decks/autofit A: missing -> amber", "decks/autofit B: missing -> green"):
            self.assertIn(delta, text)
        self.assertEqual(text, err, "the file and stderr say the same thing")

    def test_no_verdict_change_is_one_line_in_ratchet_txt(self):
        same = {"letters/toc": {"A": "green"}, "decks/autofit": {"A": "amber"}}
        text, notes, err = self.verdict_output(same, same, actions="true")
        self.assertEqual(text.count("\n"), 1)
        self.assertIn("no verdict changes", text.lower())
        self.assertEqual((notes, err), ([], ""))

    def test_github_actions_gets_one_escaped_annotation_per_kind(self):
        # GitHub caps annotations per step, so every delta shares its kind's.
        with mock.patch(f"{__name__}.fx", lambda app, feature: {
            "app": app, "feature": feature + "-50%", "file": "f", "expect": "e",
        }):
            changed = [{f"{k}-50%": v for k, v in side.items()} for side in self.CHANGED]
            _, notes, _ = self.verdict_output(*changed, actions="true")
        self.assertEqual(len(notes), 2, notes)
        failed, stale = notes
        self.assertRegex(failed, r"^::error title=[^:,]+::RATCHET FAILED")
        self.assertIn("%0A  letters/toc-50%25 A: green -> amber%0A  letters/toc-50%25 B: green -> red", failed)
        self.assertRegex(stale, r"^::error title=[^:,]+::RATCHET STALE")
        self.assertIn("%0A  decks/autofit-50%25 A: missing -> amber%0A  decks/autofit-50%25 B: missing -> green", stale)

    def test_no_annotations_outside_github_actions(self):
        _, notes, _ = self.verdict_output(*self.CHANGED, actions="")
        self.assertEqual(notes, [])

    LOST = {"verdict": "amber", "lost_lines": 1, "missed_words": ["pulse"],
            "lost_line_words": [[{"text": "Opinion", "found": True}, {"text": "pulse", "found": False}]]}

    def test_tier_a_losses_name_every_non_green_document(self):
        lost = self.LOST
        text = self.compare.tier_a_losses({
            "decks/real-survey": {"A": lost, "B": lost},
            "decks/real-moved": {"A": {"verdict": "amber", "lost_lines": 0}},
            "decks/real-fine": {"A": {"verdict": "green"}, "B": lost},
            "decks/real-unmeasured": {},
        })
        self.assertEqual(text.splitlines(), [
            "decks/real-moved A:amber no lost lines",
            f"decks/real-survey A:amber {self.compare.format_lost_lines(lost)}",
        ])

    def test_compare_writes_the_lost_lines_run_sh_prints(self):
        # Through main(): run.sh only ever sees the file, and prints nothing
        # at all when it is absent.
        write_json(os.path.join(self.tmp.name, "manifest.json"), [fx("decks", "real-survey"), fx("decks", "real-fine")])
        write_json(self.base, {"decks/real-survey": {"A": "amber"}, "decks/real-fine": {"A": "green"}})

        def score(_app, _dir, tier, _cache, feature):
            if tier != "A":
                return None
            unscored = dict.fromkeys((*self.compare.METRICS, "pages_ours", "pages_lo"))
            return {**unscored, **(self.LOST if feature == "real-survey" else {"verdict": "green"})}

        argv = ["compare.py", self.tmp.name, self.tmp.name, "--baseline", self.base]
        with mock.patch.object(sys, "argv", argv), mock.patch.object(self.compare, "score_fixture", score), \
                contextlib.redirect_stdout(io.StringIO()):
            self.compare.main()
        with open(os.path.join(self.tmp.name, "lost-lines.txt")) as f:
            self.assertEqual(f.read(), f"decks/real-survey A:amber {self.compare.format_lost_lines(self.LOST)}\n")


class RunShPrintsTheVerdictLast(unittest.TestCase):
    """CI log excerpts keep the end of a failed step, and the pixel scoring
    ran after the ratchet, so its verdicts were cut off (#3235). run.sh is
    driven with a stub `python3`: only its own control flow is under test."""

    RUN_SH = os.path.join(os.path.dirname(__file__), "..", "tools", "render-lab", "run.sh")

    def run_lab(self, compare, corpus="", args=()):
        with tempfile.TemporaryDirectory() as tmp:
            out = os.path.join(tmp, "out")
            os.mkdir(out)
            for stale in ("ratchet.txt", "lost-lines.txt"):
                with open(os.path.join(out, stale), "w") as f:
                    f.write("left over from an earlier run\n")
            stub = os.path.join(tmp, "python3")
            with open(stub, "w") as f:
                f.write(f'#!/bin/bash\ncase "$1" in */compare.py) OUT="$3"; {compare};; esac\n')
            os.chmod(stub, 0o755)
            env = {**os.environ, "PATH": f"{tmp}:{os.environ['PATH']}", "RENDER_LAB": "1",
                   "RENDER_LAB_SKIP_BUILD": "1", "RENDER_LAB_OUT": out, "RENDER_LAB_CORPUS": corpus,
                   "RENDER_LAB_OFFICE_REFS": ""}
            run = subprocess.run(["bash", self.RUN_SH, "--app", "decks", *args], env=env,
                                 capture_output=True, text=True, timeout=60)
        self.assertIn("\nreport: ", run.stdout, run.stderr)
        after_report = run.stdout.split("\nreport: ", 1)[1].splitlines()[1:]
        return run.returncode, after_report

    WRITES = 'echo DELTAS > "$OUT/ratchet.txt"; echo LOST > "$OUT/lost-lines.txt"; exit 1'

    def test_the_ratchet_text_is_the_last_output(self):
        self.assertEqual(self.run_lab(self.WRITES), (1, ["== verdict", "DELTAS"]))

    def test_real_documents_print_their_lost_lines_before_it(self):
        self.assertEqual(self.run_lab(self.WRITES, corpus="real"), (1, ["== verdict", "LOST", "DELTAS"]))

    def test_a_crashed_compare_is_named_with_its_status(self):
        code, block = self.run_lab("exit 3", corpus="real")
        self.assertEqual((code, block[0], len(block)), (3, "== verdict", 2))
        self.assertIn("exit status 3", block[1])

    def test_updating_the_baseline_has_no_verdict_to_print(self):
        code, block = self.run_lab("exit 0", args=("--update-baseline",))
        self.assertEqual((code, block[0], len(block)), (0, "== verdict", 2))
        self.assertIn("baseline", block[1])


try:
    import fixtures  # noqa: F401 (needs python-docx; the lab image has it)
    HAVE_FIXTURES = True
except ImportError:
    HAVE_FIXTURES = False


@unittest.skipIf(not HAVE_FIXTURES, "python-docx and Pillow live in the render-lab image")
class ExportOptInTest(unittest.TestCase):
    def test_opt_in_is_docx_pptx_only_and_small(self):
        # Only the fourteen both-green tables fixtures may opt in
        # (docs/TABLES-EXPORT-PARITY.md carve-out); the rest of xlsx stays
        # out of scope. tables/chart-pie is both-green on screenshots and
        # opted-in-as-amber: its export amber is Tesseract noise, not an
        # exporter gap (the Q4 legend glyph OCRs as "ma" in LibreOffice's
        # PDF and "mq4" in ours, so exact-match word recall is 0.833 < 0.90
        # while the pixels are equivalent) — same class as the
        # letters/nested-list amber, so it stays inside the ratchet.
        for key in fixtures.EXPORT:
            app, _ = key.split("/", 1)
            self.assertIn(app, ("letters", "decks", "tables"), f"{key}: xlsx is out of scope")
            if app == "tables":
                self.assertIn(key, ("tables/values", "tables/merged", "tables/frozen", "tables/alignment", "tables/borders", "tables/cell-fonts", "tables/fills", "tables/col-row-size", "tables/chart", "tables/chart-area", "tables/chart-line", "tables/chart-pie", "tables/chart-scatter", "tables/conditional"), f"{key}: not an opted-in tables fixture")
        self.assertLessEqual(len(fixtures.EXPORT), 49, "batch 11: 43 + 6 tables/* carve-out incl. chart-pie as documented amber")

    def test_every_opt_in_fixture_is_defined(self):
        # An EXPORT key with no save() site would score missing forever.
        # The fixtures are split across fixtures.py and its fixtures_*.py siblings.
        here = os.path.dirname(fixtures.__file__)
        src = "".join(
            open(os.path.join(here, n)).read() for n in sorted(os.listdir(here)) if n.startswith("fixtures") and n.endswith(".py")
        )
        for key in fixtures.EXPORT:
            _, feature = key.split("/", 1)
            self.assertIn(f'"{feature}"', src, f"{key} has no fixture")


if __name__ == "__main__":
    unittest.main()


class ExportBaselineHoldsOnlyOptIns(unittest.TestCase):
    """The export lab scores only `fixtures.EXPORT`, so any other entry in
    its baseline is a verdict nothing measured and no run can contradict.
    Read from the source: importing fixtures.py needs python-docx, which
    the CI lane running this file does not have."""

    def test_every_entry_is_an_opted_in_fixture(self):
        lab = os.path.join(os.path.dirname(__file__), "..", "tools", "render-lab")
        with open(os.path.join(lab, "fixtures.py")) as f:
            opted_in = next(
                ast.literal_eval(node.value)
                for node in ast.parse(f.read()).body
                if isinstance(node, ast.Assign) and node.targets[0].id == "EXPORT"
            )
        with open(os.path.join(lab, "baseline-export.json")) as f:
            self.assertEqual(sorted(set(json.load(f)) - opted_in), [])


class EveryExportAppRunsInCI(unittest.TestCase):
    """The apps with an --export-pdf hook are the apps CI must export.

    `export_render.EXPORT_APPS` names the apps that can export; the export
    lab's matrix, its download steps and its arrival check each restated the
    list by hand. Tables gained a hook and opted fixtures in, but was added
    to none of the three, so its export verdicts were never measured in CI
    and its baseline entries were never enforced (#1194). Derived here so a
    fourth app cannot repeat it. The matrix is now the apps a change reaches
    (tools/render-lab/real_scope.py), every one of them outside a pull
    request, so the scope's apps are what must equal the exporting apps.
    """

    WORKFLOW = os.path.join(
        os.path.dirname(__file__), "..", ".github", "workflows", "render-parity.yml"
    )

    def setUp(self):
        import yaml
        sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "tools", "render-lab"))
        import export_render
        import real_scope
        self.apps = set(export_render.EXPORT_APPS)
        self.scope_apps = set(real_scope.APPS)
        with open(self.WORKFLOW, encoding="utf-8") as handle:
            self.jobs = yaml.safe_load(handle)["jobs"]
        self.assertTrue(self.apps, "export_render.EXPORT_APPS is empty; this check is vacuous")

    def test_the_export_lab_matrix_runs_every_export_app(self):
        self.assertEqual(self.jobs["export-lab"]["strategy"]["matrix"]["app"],
                         "${{ fromJSON(needs.scope.outputs.apps) }}")
        self.assertEqual(self.scope_apps, self.apps)

    def test_the_report_downloads_and_checks_every_export_app(self):
        steps = self.jobs["export-report"]["steps"]
        downloads = {
            step["with"]["name"].removeprefix("export-lab-"): step
            for step in steps
            if "download-artifact" in str(step.get("uses", ""))
        }
        self.assertEqual(set(downloads), self.apps)
        inscope = next(s["run"] for s in steps if s.get("id") == "inscope")
        for app in sorted(self.apps):
            with self.subTest(app=app):
                self.assertRegex(inscope, rf"for app in [^;]*\b{app}\b")
                self.assertEqual(downloads[app].get("if"), f"steps.inscope.outputs.{app} == 'true'")
        check = next(s for s in steps if s.get("name", "").startswith("Check every app"))
        self.assertEqual(check["env"]["APPS"], "${{ needs.scope.outputs.apps }}")
        self.assertIn('for app in $(jq -r \'.[]\' <<<"$APPS")', check["run"])


class ReportsSkipCancelledRuns(unittest.TestCase):
    """The jobs that compare the labs' captures and post the verdict run on
    a failed lab (its missing fixtures are the finding) but not on a
    cancelled run, whose partial captures read as regressions."""

    def test_report_jobs_do_not_run_on_a_cancelled_run(self):
        import yaml
        wf = yaml.safe_load(open(os.path.join(os.path.dirname(__file__), "..", ".github", "workflows", "render-parity.yml")))
        jobs = wf["jobs"]
        reports = {name: job for name, job in jobs.items()
                   if any(n in ("lab", "export-lab") for n in ([job.get("needs")] if isinstance(job.get("needs"), str) else job.get("needs") or []))}
        self.assertEqual(sorted(reports), ["export-report", "export-report-post", "report", "report-post"])
        for name, job in reports.items():
            with self.subTest(job=name):
                self.assertIn("!cancelled()", str(job.get("if", "")), f"{name} would compare a cancelled run's partial captures")
