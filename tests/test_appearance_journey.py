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
- `.github/workflows/appearance.yml` runs the journey in CI.
"""

from __future__ import annotations

import os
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
        before, checkout, _ = wf.partition("uses: actions/checkout@")
        self.assertTrue(checkout)
        self.assertRegex(before, r"(?m)^ +run: dnf install -y .*\bgit$")

    def test_ci_workflow_installs_the_package_with_gstreamer_play(self):
        """Mandelbrot's meson.build needs gstreamer-play-1.0, which Fedora
        ships in plugins-bad-free-devel, not plugins-base-devel."""
        wf = (ROOT / ".github" / "workflows" / "appearance.yml").read_text(encoding="utf-8")
        self.assertIn("gstreamer1-plugins-bad-free-devel", wf)

    def test_ci_workflow_installs_desktop_file_utils(self):
        """Mandelbrot's meson.build sets update_desktop_database, so
        `meson install` fails without update-desktop-database."""
        wf = yaml.safe_load((ROOT / ".github" / "workflows" / "appearance.yml").read_text(encoding="utf-8"))
        run = next(s["run"] for s in wf["jobs"]["appearance"]["steps"]
                   if s.get("name", "").startswith("Install build, portal"))
        packages = run.partition("python3 -m pip")[0].split()
        self.assertIn("desktop-file-utils", packages)

    def test_pull_requests_start_the_journey_only_for_its_own_files(self):
        """Until the journey has passed once on main (#2931). The other
        triggers still run it in full."""
        wf = yaml.safe_load((ROOT / ".github" / "workflows" / "appearance.yml").read_text(encoding="utf-8"))
        triggers = wf[True]  # YAML 1.1 reads the key `on` as true
        self.assertEqual(triggers["pull_request"]["branches"], ["main"])
        paths = triggers["pull_request"].get("paths")
        self.assertEqual(paths, [
            "tests/gui/test_appearance.py",
            "tests/gui/appearance_compare.py",
            "tests/gui/run_appearance_tests.sh",
        ])
        for path in paths:
            self.assertTrue((ROOT / path).is_file(), path)
        self.assertEqual(triggers["push"], {"branches": ["main"]})
        self.assertTrue(triggers["schedule"])
        self.assertIn("workflow_dispatch", triggers)


if __name__ == "__main__":
    unittest.main()
