# SPDX-License-Identifier: GPL-3.0-or-later
"""Cross-suite appearance journey (#2840): toggle desktop dark mode, accent
colour, text scale, and high contrast, and screenshot all five apps in each
state.

Run inside a nested Wayland session with xdg-desktop-portal-gtk and compiled
schemas via `tests/gui/run_appearance_tests.sh`.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import tempfile
import time
import unittest
import zipfile

import appearance_compare

GUI_DIR = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.dirname(os.path.dirname(GUI_DIR))
FONTS_CONF = os.path.join(GUI_DIR, "visual", "fonts.conf")


def _out_root() -> str:
    return os.environ.get("GUI_APPEARANCE_OUT") or os.path.join(GUI_DIR, "appearance", "out")


def _gsettings_has_key(schema: str, key: str) -> bool:
    res = subprocess.run(["gsettings", "list-keys", schema], capture_output=True, text=True)
    if res.returncode != 0:
        return False
    return key in res.stdout.splitlines()


def _gsettings_set(schema: str, key: str, value: str) -> None:
    subprocess.run(["gsettings", "set", schema, key, value], check=True)


def _gsettings_get(schema: str, key: str) -> str:
    return subprocess.check_output(["gsettings", "get", schema, key], text=True).strip()


def _reset_desktop_settings() -> None:
    _gsettings_set("org.gnome.desktop.interface", "color-scheme", "default")
    if _gsettings_has_key("org.gnome.desktop.interface", "accent-color"):
        _gsettings_set("org.gnome.desktop.interface", "accent-color", "blue")
    _gsettings_set("org.gnome.desktop.interface", "text-scaling-factor", "1.0")
    if _gsettings_has_key("org.gnome.desktop.a11y.interface", "high-contrast"):
        _gsettings_set("org.gnome.desktop.a11y.interface", "high-contrast", "false")


def _grab_bytes() -> bytes:
    import mss

    with mss.mss() as sct:
        return bytes(sct.grab(sct.monitors[0]).rgb)


def _grab_png(path: str) -> None:
    import mss
    from PIL import Image

    os.makedirs(os.path.dirname(path), exist_ok=True)
    with mss.mss() as sct:
        shot = sct.grab(sct.monitors[0])
        Image.frombytes("RGB", shot.size, shot.rgb).save(path)


def _odp_bytes() -> list[tuple[str, str]]:
    return [
        ("mimetype", "application/vnd.oasis.opendocument.presentation"),
        (
            "content.xml",
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
            'xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" '
            'xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" '
            'xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" office:version="1.3">'
            '<office:body><office:presentation><draw:page draw:name="One">'
            '<draw:frame svg:x="2cm" svg:y="2cm" svg:width="20cm" svg:height="3cm"><draw:text-box>'
            "<text:p>Quarterly review</text:p></draw:text-box></draw:frame>"
            '<draw:frame svg:x="2cm" svg:y="6cm" svg:width="20cm" svg:height="6cm"><draw:text-box>'
            "<text:p>Revenue grew in every region.</text:p></draw:text-box></draw:frame>"
            "</draw:page></office:presentation></office:body>"
            "</office:document-content>",
        ),
        (
            "META-INF/manifest.xml",
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3">'
            '<manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.presentation"/>'
            '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>'
            "</manifest:manifest>",
        ),
    ]


def _write_odp(path: str) -> None:
    with zipfile.ZipFile(path, "w") as zf:
        for name, data in _odp_bytes():
            zf.writestr(
                name,
                data,
                compress_type=zipfile.ZIP_STORED if name == "mimetype" else zipfile.ZIP_DEFLATED,
            )


def _atspi_children(node) -> list:
    from gi.repository import GLib

    try:
        count = node.get_child_count()
    except GLib.Error:
        return []
    out = []
    for idx in range(count):
        try:
            child = node.get_child_at_index(idx)
        except GLib.Error:
            continue
        if child is not None:
            out.append(child)
    return out


def _atspi_walk(node):
    yield node
    for child in _atspi_children(node):
        yield from _atspi_walk(child)


def _atspi_showing(node) -> bool:
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, GLib

    try:
        states = node.get_state_set()
        return states.contains(Atspi.StateType.SHOWING) and states.contains(Atspi.StateType.VISIBLE)
    except GLib.Error:
        return False


class AppearanceJourneyBase(unittest.TestCase):
    """Launch one app in an isolated profile, cycle desktop appearance
    settings, capture screenshots, and assert each setting reaches the screen."""

    app_name: str = ""
    app_id: str = ""
    atspi_names: tuple[str, ...] = ()

    def setUp(self):
        self._tmp = tempfile.mkdtemp(prefix=f"appearance-{self.app_name}-")
        self.addCleanup(shutil.rmtree, self._tmp, True)
        self._app_out = os.path.join(_out_root(), self.app_name)
        os.makedirs(self._app_out, exist_ok=True)
        self._proc = None
        self.addCleanup(self._stop_app)
        self.addCleanup(_reset_desktop_settings)
        _reset_desktop_settings()

        # Isolate app state (XDG_DATA/CACHE/STATE) while sharing XDG_CONFIG_HOME
        # with the session's keyfile GSettings backend and xdg-desktop-portal-gtk
        # so `gsettings set` reaches both the portal and the running app live.
        self._data_home = os.path.join(self._tmp, "data")
        self._cache_home = os.path.join(self._tmp, "cache")
        self._state_home = os.path.join(self._tmp, "state")
        for d in (self._data_home, self._cache_home, self._state_home):
            os.makedirs(d, exist_ok=True)

    def _launch_env(self) -> dict[str, str]:
        env = dict(os.environ)
        env.pop("GTK_THEME", None)
        env.pop("ADW_DEBUG_COLOR_SCHEME", None)
        env.pop("ADW_DEBUG_HIGH_CONTRAST", None)
        env.update(
            {
                "XDG_DATA_HOME": self._data_home,
                "XDG_CACHE_HOME": self._cache_home,
                "XDG_STATE_HOME": self._state_home,
                "GTK_A11Y": "atspi",
                "GTK_ENABLE_ANIMATIONS": "0",
                "SUITE_NO_WELCOME": "1",
                "SUITE_NO_CONTACTS": "1",
                "GSK_RENDERER": "cairo",
                "SOURCE_DATE_EPOCH": "0",
                "LANG": "C.UTF-8",
                "LC_ALL": "C.UTF-8",
            }
        )
        if os.path.exists(FONTS_CONF):
            env["FONTCONFIG_FILE"] = FONTS_CONF
        return env

    def _wait_until(self, probe, predicate, timeout: float = 20.0, interval: float = 0.25, description: str = "condition"):
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            last = probe()
            if predicate(last):
                return last
            time.sleep(interval)  # pacing: bounded wait_until poll interval
        self.fail(f"Timed out after {timeout}s waiting for {description} (last={last!r})")

    def _settle(self, timeout: float = 15.0) -> None:
        last = [None]

        def steady(_):
            now = _grab_bytes()
            same = last[0] == now
            last[0] = now
            return same

        self._wait_until(lambda: None, steady, timeout=timeout, interval=0.3, description="screen to settle")

    def _wait_for_window(self) -> object:
        import gi

        gi.require_version("Atspi", "2.0")
        from gi.repository import Atspi, GLib

        wanted = tuple(n.lower() for n in self.atspi_names)

        def find_showing_app():
            desktop = Atspi.get_desktop(0)
            for app in _atspi_children(desktop):
                try:
                    name = (app.get_name() or "").lower()
                except GLib.Error:
                    continue
                if any(w in name for w in wanted):
                    if any(_atspi_showing(c) for c in _atspi_children(app)):
                        return app
            return None

        return self._wait_until(
            find_showing_app,
            lambda n: n is not None,
            timeout=30.0,
            interval=0.25,
            description=f"{self.app_name} window in AT-SPI",
        )

    def _start_app(self, cmd: list[str], extra_env: dict[str, str] | None = None) -> None:
        env = self._launch_env()
        if extra_env:
            env.update(extra_env)
        log_path = os.path.join(self._app_out, "app.log")
        self._log_file = open(log_path, "w", encoding="utf-8")
        self._proc = subprocess.Popen(cmd, env=env, stdout=self._log_file, stderr=subprocess.STDOUT)
        app_node = self._wait_for_window()
        self.prepare_window(app_node)
        self._settle()

    def prepare_window(self, app_node) -> None:
        """Hook for subclasses to place the app in a state showing accent & text."""

    def _stop_app(self) -> None:
        proc = getattr(self, "_proc", None)
        if proc is None:
            return
        if proc.poll() is None:
            if self.app_id:
                subprocess.run(["gapplication", "action", self.app_id, "quit"], capture_output=True)
            deadline = time.monotonic() + 5.0
            while proc.poll() is None and time.monotonic() < deadline:
                time.sleep(0.1)  # pacing: waiting for graceful app quit
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
        self._proc = None
        log_file = getattr(self, "_log_file", None)
        if log_file is not None:
            log_file.close()
            self._log_file = None

    def _capture_after_setting(self, baseline_path: str, filename: str, apply_fn, expect_change: bool = True) -> str:
        apply_fn()
        path = os.path.join(self._app_out, filename)
        if expect_change:
            def changed_and_settled():
                _grab_png(path)
                stats = appearance_compare.diff_stats(baseline_path, path)
                return stats["changed_pixels"] > 0

            self._wait_until(
                changed_and_settled,
                bool,
                timeout=15.0,
                interval=0.3,
                description=f"{self.app_name} to repaint for {filename}",
            )
        self._settle()
        _grab_png(path)
        return path

    def _record_results(self, results: dict) -> None:
        results_dir = os.path.join(_out_root(), "results")
        os.makedirs(results_dir, exist_ok=True)
        with open(os.path.join(results_dir, f"{self.app_name}.json"), "w", encoding="utf-8") as f:
            json.dump(results, f, indent=2, sort_keys=True)
        # Re-aggregate report.json / report.md incrementally so even partial runs write a report.
        all_results = {}
        for entry in sorted(os.listdir(results_dir)):
            if entry.endswith(".json"):
                app = entry.removesuffix(".json")
                with open(os.path.join(results_dir, entry), encoding="utf-8") as f:
                    all_results[app] = json.load(f)
        appearance_compare.write_report(_out_root(), all_results)

    def _run_appearance_cycle(self) -> None:
        results: dict[str, dict] = {}
        baseline = os.path.join(self._app_out, "baseline.png")
        _grab_png(baseline)
        results["baseline"] = {"ok": True, "message": "captured"}

        # 1. Dark mode
        dark = self._capture_after_setting(
            baseline,
            "dark.png",
            lambda: _gsettings_set("org.gnome.desktop.interface", "color-scheme", "prefer-dark"),
        )
        results["dark"] = appearance_compare.check_dark_mode(
            baseline, dark, diff_path=os.path.join(self._app_out, "dark-diff.png")
        )
        _gsettings_set("org.gnome.desktop.interface", "color-scheme", "default")
        self._settle()

        # 2. Accent colour (blue -> orange)
        if _gsettings_has_key("org.gnome.desktop.interface", "accent-color"):
            accent = self._capture_after_setting(
                baseline,
                "accent.png",
                lambda: _gsettings_set("org.gnome.desktop.interface", "accent-color", "orange"),
            )
            results["accent"] = appearance_compare.check_accent_change(
                baseline, accent, diff_path=os.path.join(self._app_out, "accent-diff.png")
            )
            _gsettings_set("org.gnome.desktop.interface", "accent-color", "blue")
            self._settle()
        else:
            results["accent"] = {"ok": False, "message": "org.gnome.desktop.interface accent-color schema key missing"}

        # 3. Text scale (1.0 -> 1.75)
        scaled = self._capture_after_setting(
            baseline,
            "text-scale.png",
            lambda: _gsettings_set("org.gnome.desktop.interface", "text-scaling-factor", "1.75"),
        )
        results["text-scale"] = appearance_compare.check_text_scale(
            baseline, scaled, diff_path=os.path.join(self._app_out, "text-scale-diff.png")
        )
        _gsettings_set("org.gnome.desktop.interface", "text-scaling-factor", "1.0")
        self._settle()

        # 4. High contrast (if supported by harness / portal)
        if _gsettings_has_key("org.gnome.desktop.a11y.interface", "high-contrast"):
            _gsettings_set("org.gnome.desktop.a11y.interface", "high-contrast", "true")
            self._settle()
            hc = os.path.join(self._app_out, "high-contrast.png")
            _grab_png(hc)
            hc_res = appearance_compare.check_high_contrast(
                baseline, hc, diff_path=os.path.join(self._app_out, "high-contrast-diff.png")
            )
            if not hc_res["supported"]:
                hc_res["gap_noted"] = True
                hc_res["message"] = (
                    "GAP: high-contrast setting toggled but produced no visible pixel delta "
                    f"({hc_res['message']})"
                )
            results["high-contrast"] = hc_res
            _gsettings_set("org.gnome.desktop.a11y.interface", "high-contrast", "false")
            self._settle()
        else:
            results["high-contrast"] = {
                "ok": False,
                "supported": False,
                "gap_noted": True,
                "message": "GAP: org.gnome.desktop.a11y.interface high-contrast schema key unavailable",
            }

        self._record_results(results)
        for state in ("dark", "accent", "text-scale"):
            self.assertTrue(results[state]["ok"], f"{self.app_name}/{state}: {results[state]['message']}")


def _press_atspi_node(app_node, *names: str) -> bool:
    from gi.repository import GLib

    wanted = {n.lower().replace("_", "") for n in names}
    for node in _atspi_walk(app_node):
        if not _atspi_showing(node):
            continue
        try:
            name = (node.get_name() or "").lower().replace("_", "")
        except GLib.Error:
            continue
        if name not in wanted:
            continue
        action = node.get_action_iface()
        if action is not None and action.get_n_actions() > 0:
            action.do_action(0)
            return True
    return False


class LettersAppearanceJourney(AppearanceJourneyBase):
    app_name = "letters"
    app_id = "org.tunaos.letters"
    atspi_names = ("letters",)

    def test_letters_appearance(self):
        doc = os.path.join(self._tmp, "notes.md")
        with open(doc, "w", encoding="utf-8") as f:
            f.write("# Appearance check\n\nLetters should follow dark mode, accent, and text scale.\n")
        bin_path = os.environ.get("LETTERS_BIN") or os.path.join(REPO_ROOT, "target", "debug", "letters")
        self._start_app([bin_path, doc])
        self._run_appearance_cycle()

    def prepare_window(self, app_node):
        # Open Preferences -> Appearance so active AdwSwitchRow ("Show toolbar")
        # and UI labels clearly display accent colour, text scale, and chrome.
        subprocess.run(["gapplication", "action", self.app_id, "preferences"], check=True)
        self._wait_until(
            lambda: _press_atspi_node(app_node, "Appearance"),
            bool,
            timeout=10.0,
            interval=0.25,
            description="Preferences Appearance page in Letters",
        )


class TablesAppearanceJourney(AppearanceJourneyBase):
    app_name = "tables"
    app_id = "org.tunaos.tables"
    atspi_names = ("tables",)

    def test_tables_appearance(self):
        csv_path = os.path.join(self._tmp, "budget.csv")
        with open(csv_path, "w", encoding="utf-8") as f:
            f.write("Item,Q1,Q2,Q3\nRent,1200,1200,1250\nPower,310,280,295\nTravel,90,450,120\n")
        bin_path = os.environ.get("TABLES_BIN") or os.path.join(REPO_ROOT, "target", "debug", "tables")
        self._start_app([bin_path, csv_path])
        self._run_appearance_cycle()


class DecksAppearanceJourney(AppearanceJourneyBase):
    app_name = "decks"
    app_id = "org.tunaos.decks"
    atspi_names = ("decks",)

    def test_decks_appearance(self):
        odp_path = os.path.join(self._tmp, "review.odp")
        _write_odp(odp_path)
        bin_path = os.environ.get("DECKS_BIN") or os.path.join(REPO_ROOT, "target", "debug", "decks")
        self._start_app([bin_path, odp_path])
        self._run_appearance_cycle()

    def prepare_window(self, app_node):
        # Add and select a shape so canvas accent handles are shown alongside
        # the suggested-action "Present" button.
        subprocess.run(["gapplication", "action", self.app_id, "add-shape"], check=True)


class LifafaAppearanceJourney(AppearanceJourneyBase):
    app_name = "lifafa"
    app_id = "co.hyprlab.Hylki"
    atspi_names = ("lifafa", "hylki")

    def test_lifafa_appearance(self):
        bin_path = os.environ.get("LIFAFA_BIN") or os.path.join(REPO_ROOT, "lifafa", "target", "debug", "hylki")
        # mailto: opens the composer over the main mail view with its Send
        # button (@accent_bg_color) and UI labels visible without needing input injection.
        self._start_app([bin_path, "mailto:demo@example.com"], extra_env={"HYLKI_DEMO": "1"})
        self._run_appearance_cycle()


class MandelbrotAppearanceJourney(AppearanceJourneyBase):
    app_name = "mandelbrot"
    app_id = "org.tunaos.mandelbrot"
    atspi_names = ("mandelbrot", "fractal")

    def test_mandelbrot_appearance(self):
        bin_path = os.environ.get("MANDELBROT_BIN") or shutil.which("fractal") or "fractal"
        self._start_app([bin_path])
        self._run_appearance_cycle()


class MandelbrotSchemePersistenceJourney(AppearanceJourneyBase):
    """Mandelbrot persists its toggled light/dark choice across restarts like
    suite-common (#2840)."""

    app_name = "mandelbrot-persistence"
    app_id = "org.tunaos.mandelbrot"
    atspi_names = ("mandelbrot", "fractal")

    def test_mandelbrot_scheme_persists_across_relaunch(self):
        bin_path = os.environ.get("MANDELBROT_BIN") or shutil.which("fractal") or "fractal"
        self._start_app([bin_path])

        def mean_luma() -> float:
            from PIL import Image
            import mss

            with mss.mss() as sct:
                shot = sct.grab(sct.monitors[0])
                img = Image.frombytes("RGB", shot.size, shot.rgb)
            return appearance_compare._mean_luma(img)

        self._wait_until(mean_luma, lambda l: l > 140.0, description="Mandelbrot to open light on default desktop")
        subprocess.run(["gapplication", "action", self.app_id, "toggle-dark-mode"], check=True)
        self._wait_until(mean_luma, lambda l: l < 100.0, description="toggle-dark-mode to darken Mandelbrot")
        self.assertEqual(_gsettings_get(self.app_id, "style"), "'dark'")
        self.assertEqual(_gsettings_get(self.app_id, "dark-mode"), "true")

        # Relaunch under default (light) desktop: ForceDark must survive.
        self._stop_app()
        self._start_app([bin_path])
        self._wait_until(mean_luma, lambda l: l < 100.0, description="relaunched Mandelbrot to stay dark")

        # Toggle back to light and verify ForceLight survives even on a dark desktop.
        subprocess.run(["gapplication", "action", self.app_id, "toggle-dark-mode"], check=True)
        self._wait_until(mean_luma, lambda l: l > 140.0, description="toggle-dark-mode to lighten Mandelbrot")
        self.assertEqual(_gsettings_get(self.app_id, "style"), "'light'")
        self.assertEqual(_gsettings_get(self.app_id, "dark-mode"), "false")

        self._stop_app()
        _gsettings_set("org.gnome.desktop.interface", "color-scheme", "prefer-dark")
        self._start_app([bin_path])
        self._wait_until(mean_luma, lambda l: l > 140.0, description="relaunched Mandelbrot to stay light on dark desktop")
