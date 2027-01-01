# SPDX-License-Identifier: GPL-3.0-or-later
"""Contract and regression-detection checks for the five-app appearance journey (#2840).

Verifies that:
- `appearance_compare.py` passes when dark mode, accent colour, and text scale
  change as expected, and fails when any of them is deliberately ignored;
- `test_appearance.py` covers all five apps (letters, tables, decks, lifafa,
  mandelbrot) and Mandelbrot's scheme persistence;
- Mandelbrot takes its scheme persistence from `suite-common` (#2972);
- Letters' page selection reads `suite_common::accent_rgb` instead of a
  hardcoded blue;
- `.github/workflows/appearance.yml` runs the journey on every push to main, and
  on a pull request only for shared app code, the journey itself or `full-ci`.
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import yaml
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
GUI = ROOT / "tests" / "gui"
sys.path.insert(0, str(GUI))

import appearance_compare as ac  # noqa: E402


def _mock_window(bg=(245, 245, 245), accent=(53, 132, 228), text_blocks=1):
    img = Image.new("RGB", (640, 400), bg)
    draw = ImageDraw.Draw(img)
    # Header bar
    hdr = tuple(max(0, c - 15) for c in bg)
    draw.rectangle((0, 0, 640, 40), fill=hdr)
    # Accent pill button
    draw.rectangle((40, 80, 180, 120), fill=accent)
    # Text-like blocks that grow when scaled
    fg = (30, 30, 30) if sum(bg) / 3 > 128 else (235, 235, 235)
    for idx in range(text_blocks):
        y = 160 + idx * 14
        draw.rectangle((40, y, 240, y + 8), fill=fg)
    return img


class AppearanceComparisonDetection(unittest.TestCase):
    def test_dark_mode_passes_when_darkened_and_catches_break(self):
        light = _mock_window(bg=(245, 245, 245))
        dark = _mock_window(bg=(36, 36, 40))
        self.assertTrue(ac.check_dark_mode(light, dark)["ok"])
        # Deliberate break: app ignores color-scheme=prefer-dark.
        self.assertFalse(ac.check_dark_mode(light, light)["ok"])

    def test_accent_passes_blue_to_orange_and_catches_ignored_accent(self):
        blue = _mock_window(accent=(53, 132, 228))
        orange = _mock_window(accent=(237, 91, 0))
        self.assertTrue(ac.check_accent_change(blue, orange)["ok"])
        # Deliberate break: app ignores accent-color and stays blue.
        self.assertFalse(ac.check_accent_change(blue, blue)["ok"])
        # Deliberate break: app switches to neutral grey instead of orange.
        grey = _mock_window(accent=(140, 140, 140))
        self.assertFalse(ac.check_accent_change(blue, grey)["ok"])

    def test_text_scale_passes_on_larger_text_and_catches_break(self):
        normal = _mock_window(text_blocks=2)
        scaled = _mock_window(text_blocks=6)
        self.assertTrue(ac.check_text_scale(normal, scaled)["ok"])
        # Deliberate break: app ignores text-scaling-factor.
        self.assertFalse(ac.check_text_scale(normal, normal)["ok"])

    def test_report_records_failures_and_noted_gaps(self):
        with tempfile.TemporaryDirectory() as tmp:
            results = {
                "letters": {
                    "baseline": {"ok": True, "message": "captured"},
                    "dark": {"ok": True, "message": "ok"},
                    "accent": {"ok": False, "message": "0 blue->orange accent pixels"},
                    "high-contrast": {"ok": False, "gap_noted": True, "message": "GAP: unsupported"},
                }
            }
            failed = ac.write_report(tmp, results)
            self.assertEqual(len(failed), 1)
            self.assertEqual(failed[0][1], "accent")
            md = Path(tmp, "report.md").read_text(encoding="utf-8")
            self.assertIn("| letters | accent | FAIL |", md)
            self.assertIn("| letters | high-contrast | GAP |", md)


class AppearanceJourneyWiring(unittest.TestCase):
    def test_journey_covers_all_five_apps(self):
        src = (GUI / "test_appearance.py").read_text(encoding="utf-8")
        for app in ac.APPS:
            self.assertIn(f'app_name = "{app}"', src)
        self.assertIn("MandelbrotSchemePersistenceJourney", src)

    def test_mandelbrot_persists_scheme_like_suite_common(self):
        gschema = (ROOT / "mandelbrot" / "data" / "org.tunaos.mandelbrot.gschema.xml.in").read_text(encoding="utf-8")
        self.assertNotIn('name="dark-mode"', gschema)
        self.assertIn('name="style"', gschema)
        app_rs = (ROOT / "mandelbrot" / "src" / "application.rs").read_text(encoding="utf-8")
        self.assertIn("suite_common::install_style_action", app_rs)
        self.assertNotIn("apply_saved_color_scheme", app_rs)

    def test_letters_selection_uses_suite_common_accent(self):
        page_view = (ROOT / "letters" / "src" / "page_view.rs").read_text(encoding="utf-8")
        self.assertIn("suite_common::accent_rgb", page_view)

    def test_ci_workflow_runs_appearance_journey(self):
        wf = (ROOT / ".github" / "workflows" / "appearance.yml").read_text(encoding="utf-8")
        self.assertIn("tests/gui/run_appearance_tests.sh", wf)
        self.assertIn("upload-artifact", wf)

    def test_ci_workflow_installs_git_before_the_checkout(self):
        """The bare Fedora image has no git (#3237): without it, checkout
        downloads an archive with no .git and the scope step cannot diff."""
        wf = (ROOT / ".github" / "workflows" / "appearance.yml").read_text(encoding="utf-8")
        _, _, steps = wf.partition("\n    steps:\n")
        before, checkout, _ = steps.partition("uses: actions/checkout@")
        self.assertTrue(checkout, "appearance.yml no longer uses actions/checkout")
        self.assertRegex(
            before,
            r"(?m)^ +run: dnf install -y --setopt=install_weak_deps=False git$",
            "appearance.yml must install git, with this exact command, before actions/checkout",
        )

    def test_ci_workflow_installs_the_package_with_gstreamer_play(self):
        """Mandelbrot's meson.build needs gstreamer-play-1.0, which Fedora
        ships in plugins-bad-free-devel, not plugins-base-devel."""
        workflow = yaml.safe_load((ROOT / ".github" / "workflows" / "appearance.yml").read_text(encoding="utf-8"))
        steps = workflow["jobs"]["appearance"]["steps"]
        install = next(
            s for s in steps if s.get("name") == "Install build, portal, and nested Wayland dependencies"
        )
        self.assertIn("gstreamer1-plugins-bad-free-devel", install["run"].split())

    def test_ci_workflow_runs_the_journey_without_capabilities(self):
        """As root in the container gnome-keyring-daemon holds some capabilities
        but not ipc_lock, and Fedora 45's aborts when it cannot keep that one.
        With an empty bounding set it holds none and only warns."""
        workflow = yaml.safe_load((ROOT / ".github" / "workflows" / "appearance.yml").read_text(encoding="utf-8"))
        steps = workflow["jobs"]["appearance"]["steps"]
        journey = next(s for s in steps if s.get("name") == "Run five-app appearance journey")
        self.assertRegex(
            journey["run"].replace("\\\n", " "),
            r"(?m)^setpriv --bounding-set=-all --inh-caps=-all --\s+tests/gui/run_appearance_tests\.sh$",
        )
        install = next(
            s for s in steps if s.get("name") == "Install build, portal, and nested Wayland dependencies"
        )
        self.assertIn("util-linux-core", install["run"].split(), "util-linux-core ships setpriv")

    def test_ci_workflow_installs_the_dogtail_that_conftest_imports(self):
        """pytest loads tests/gui/conftest.py for the journey, and that imports
        dogtail: without it no journey is collected."""
        self.assertIn("from dogtail import", (GUI / "conftest.py").read_text(encoding="utf-8"))
        workflow = yaml.safe_load((ROOT / ".github" / "workflows" / "appearance.yml").read_text(encoding="utf-8"))
        steps = workflow["jobs"]["appearance"]["steps"]
        install = next(
            s for s in steps if s.get("name") == "Install build, portal, and nested Wayland dependencies"
        )
        self.assertIn("python3-dogtail", install["run"].split())

    def test_ci_workflow_gives_the_journey_paths_inside_the_container(self):
        """In a container job `github.workspace` is the host's path, which does
        not exist in the container: Mandelbrot would not be found there, and
        the report would land outside the directory that is uploaded."""
        workflow = yaml.safe_load((ROOT / ".github" / "workflows" / "appearance.yml").read_text(encoding="utf-8"))
        steps = workflow["jobs"]["appearance"]["steps"]
        journey = next(s for s in steps if s.get("name") == "Run five-app appearance journey")
        self.assertNotIn("github.workspace", str(journey))
        for line in (
            'export MANDELBROT_BIN="$PWD/_mandelbrot-install/bin/fractal"',
            'export MANDELBROT_SCHEMA_DIR="$PWD/_mandelbrot-install/share/glib-2.0/schemas"',
            'export GUI_APPEARANCE_OUT="$PWD/tests/gui/appearance/out"',
        ):
            self.assertIn(line, journey["run"].splitlines())

    def _journey_env(self) -> dict:
        workflow = yaml.safe_load((ROOT / ".github" / "workflows" / "appearance.yml").read_text(encoding="utf-8"))
        steps = workflow["jobs"]["appearance"]["steps"]
        journey = next(s for s in steps if s.get("name") == "Run five-app appearance journey")
        return journey.get("env", {})

    def test_ci_workflow_lets_apps_read_the_accent_colour_from_gsettings(self):
        """xdg-desktop-portal-gtk offers no accent-color, and libadwaita reads
        it from GSettings only with the portal disabled: without this every app
        stays blue and the accent check times out."""
        self.assertEqual(self._journey_env().get("ADW_DISABLE_PORTAL"), "1")

    def test_ci_workflow_starts_webkit_without_its_sandbox(self):
        """The job's container allows no user namespaces, so WebKitGTK cannot
        start its bubblewrap sandbox and aborts Lifafa before its window shows."""
        self.assertEqual(self._journey_env().get("WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS"), "1")

    def test_ci_workflow_builds_mandelbrot_within_the_runners_memory(self):
        """Mandelbrot's release profile asks for full debug info and a single
        codegen unit. The runner killed rustc on the fractal crate with those,
        and the journey needs neither."""
        workflow = yaml.safe_load((ROOT / ".github" / "workflows" / "appearance.yml").read_text(encoding="utf-8"))
        steps = workflow["jobs"]["appearance"]["steps"]
        env = next(s for s in steps if s.get("name") == "Build Mandelbrot").get("env", {})
        self.assertEqual(env.get("CARGO_PROFILE_RELEASE_LTO"), "off")
        self.assertEqual(env.get("CARGO_PROFILE_RELEASE_DEBUG"), "false")
        self.assertEqual(env.get("CARGO_PROFILE_RELEASE_CODEGEN_UNITS"), "16")

    def _scope_of_pull_request(self, changed: str, full_ci: str = "false") -> str:
        """What the workflow's own 'Trust the checkout' and scope scripts write
        to GITHUB_OUTPUT on the merge commit of a pull request changing `changed`."""
        workflow = yaml.safe_load((ROOT / ".github" / "workflows" / "appearance.yml").read_text(encoding="utf-8"))
        steps = workflow["jobs"]["appearance"]["steps"]
        trust = next(s for s in steps if s.get("name") == "Trust the checkout")
        scope = next(s for s in steps if s.get("id") == "scope")
        with tempfile.TemporaryDirectory() as tmp:
            repo, home, output = Path(tmp, "repo"), Path(tmp, "home"), Path(tmp, "output")
            repo.mkdir()
            home.mkdir()
            env = {
                "PATH": os.environ["PATH"],
                "HOME": str(home),
                "GIT_CONFIG_NOSYSTEM": "1",
                "GITHUB_WORKSPACE": str(repo),
                "GITHUB_OUTPUT": str(output),
                "GITHUB_STEP_SUMMARY": str(Path(tmp, "summary")),
                "EVENT_NAME": "pull_request",
                "FULL_CI": full_ci,
            }

            def run(*cmd):
                subprocess.run(cmd, cwd=repo, env=env, check=True, capture_output=True)

            def git(*args):
                run("git", "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", *args)

            git("init", "-q", "-b", "main")
            git("commit", "-q", "--allow-empty", "-m", "base")
            git("checkout", "-q", "-b", "pr")
            path = repo / changed
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("changed\n", encoding="utf-8")
            git("add", "-A")
            git("commit", "-q", "-m", "change")
            git("checkout", "-q", "main")
            git("merge", "-q", "--no-ff", "-m", "merge", "pr")
            for step in (trust, scope):
                run("bash", "-e", "-c", step["run"])
            return output.read_text(encoding="utf-8").strip()

    def test_ci_scope_leaves_other_pull_requests_to_the_push_to_main(self):
        for changed in ("docs/TESTING.md", ".github/workflows/ci.yml", "tests/test_ci_scope.py",
                        "letters/src/main.rs", "mandelbrot/src/main.rs", "Cargo.lock"):
            with self.subTest(changed=changed):
                self.assertEqual(self._scope_of_pull_request(changed), "run=false")

    def test_ci_scope_runs_for_a_pull_request_that_touches_shared_code_or_the_journey(self):
        for changed in ("suite-common/src/lib.rs", "suite-common-core/src/ops.rs",
                        "tests/gui/test_appearance.py", ".github/workflows/appearance.yml"):
            with self.subTest(changed=changed):
                self.assertEqual(self._scope_of_pull_request(changed), "run=true")

    def test_full_ci_label_runs_the_journey(self):
        self.assertEqual(self._scope_of_pull_request("letters/src/main.rs", full_ci="true"), "run=true")

    def test_ci_scope_runs_every_push_to_main(self):
        workflow = yaml.safe_load((ROOT / ".github" / "workflows" / "appearance.yml").read_text(encoding="utf-8"))
        self.assertEqual(workflow[True]["push"]["branches"], ["main"])


if __name__ == "__main__":
    unittest.main()
