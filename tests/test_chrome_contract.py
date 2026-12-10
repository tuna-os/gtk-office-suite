"""C1 (one chrome): every suite app answers the same standard keys and has
the same standard items in its main menu (docs/INTEGRATION-PLAN.md).

Lifafa and Mandelbrot are separate workspaces that do not link
`suite-common`, so the chrome cannot be one code path yet; this checks the
sources instead, and fails when an app drops one of the standard pieces:

- Ctrl+Q quits,
- Ctrl+, opens Preferences (Mandelbrot: Account Settings),
- a Keyboard Shortcuts item, and
- an About item.

Letters, Tables and Decks also show their toasts through suite-common's
`toast_manager`, never with an `adw::Toast` of their own.
"""

import os
import re
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def read(*parts):
    with open(os.path.join(ROOT, *parts), encoding="utf-8") as f:
        return f.read()


def accel_for(source, action):
    """The accelerators bound to `action` by set_accels_for_action."""
    found = []
    for m in re.finditer(r'set_accels_for_action\(\s*(?:&app,\s*)?"%s",\s*&\[([^\]]*)\]' % re.escape(action), source):
        found += re.findall(r'"([^"]+)"', m.group(1))
    return [a.lower().replace("<ctrl>", "<control>") for a in found]


class SuiteApps(unittest.TestCase):
    """Letters, Tables and Decks share suite-common's chrome."""

    def setUp(self):
        self.src = read("suite-common", "src", "lib.rs")

    def test_quit_is_ctrl_q(self):
        self.assertIn("<control>q", accel_for(self.src, "app.quit"))

    def test_preferences_is_ctrl_comma(self):
        self.assertIn("<control>comma", accel_for(self.src, "app.preferences"))

    def test_the_main_menu_has_shortcuts_and_about(self):
        self.assertIn('Some("app.shortcuts")', self.src)
        self.assertIn('Some("app.about")', self.src)

    def test_toasts_go_through_suite_common(self):
        """Toasts are shown by suite_common::toast_manager, so they stay as
        long in every app (its `timeout_for`) instead of each call site
        picking a number."""
        import glob
        own = []
        for app in ("letters", "tables", "decks"):
            for path in sorted(glob.glob(os.path.join(ROOT, app, "src", "**", "*.rs"), recursive=True)):
                with open(path, encoding="utf-8") as f:
                    for n, line in enumerate(f, 1):
                        if re.search(r"\bToast::(new|builder)\b", line):
                            own.append("%s:%d" % (os.path.relpath(path, ROOT), n))
        self.assertEqual([], own)


    def test_a_toast_shows_its_text_as_it_is(self):
        """A toast's text often holds a file name or an error from outside.
        Read as Pango markup, a `&` in it empties the toast and a tag puts a
        link in it, so each place in suite-common that builds a toast turns
        markup off, and clippy keeps `Toast::new`, which cannot, out of the
        workspace (clippy.toml)."""
        import glob
        built = 0
        for path in sorted(glob.glob(os.path.join(ROOT, "suite-common", "src", "**", "*.rs"), recursive=True)):
            source = read(path)
            for m in re.finditer(r"\bToast::(new|builder)\b", source):
                built += 1
                # The statement that builds the toast, and the one after it.
                after = source[m.start():]
                after = after[:after.index(";", after.index(";") + 1)]
                self.assertRegex(after, r"use_markup\(false\)", os.path.relpath(path, ROOT))
        self.assertGreater(built, 0)
        self.assertIn('path = "libadwaita::Toast::new"', read("clippy.toml"))

    def test_every_main_window_is_a_suite_window(self):
        """The header bar, primary menu and narrow breakpoint come from
        suite_common::SuiteWindow: no app builds an application window of
        its own. Secondary windows (a dialog, the presenter view, the
        outline) are plain gtk::Window or adw::Window and are not checked."""
        import glob
        own = []
        for app in ("letters", "tables", "decks"):
            for path in sorted(glob.glob(os.path.join(ROOT, app, "src", "**", "*.rs"), recursive=True)):
                with open(path, encoding="utf-8") as f:
                    text = f.read()
                for m in re.finditer(r"ApplicationWindow::(?:new|builder)\b", text):
                    line = text.count("\n", 0, m.start()) + 1
                    own.append(f"{os.path.relpath(path, ROOT)}:{line}")
            # The window may be split into src/window/*.rs submodules, so
            # the SuiteWindow::new call can live in any of them.
            window = "".join(
                open(path, encoding="utf-8").read()
                for path in sorted(
                    [os.path.join(ROOT, app, "src", "window.rs")]
                    + glob.glob(os.path.join(ROOT, app, "src", "window", "**", "*.rs"), recursive=True)
                )
            )
            self.assertRegex(window, r"SuiteWindow::new\(", f"{app}/src/window.rs builds no SuiteWindow")
        self.assertEqual(own, [], "application windows built outside suite-common: " + ", ".join(own))

    def test_a_plain_message_goes_through_suite_common(self):
        """A dialog with nothing but an OK button is
        suite_common::dialogs::show_message (or show_error_dialog), so it
        answers Enter and Escape the same in every app. One that does
        something when it closes, or offers a choice, is built by hand."""
        import glob
        own = []
        for app in ("letters", "tables", "decks"):
            for path in sorted(glob.glob(os.path.join(ROOT, app, "src", "**", "*.rs"), recursive=True)):
                with open(path, encoding="utf-8") as f:
                    src = f.read()
                for m in re.finditer(r"AlertDialog::(?:new|builder)\(", src):
                    window = src[m.end():m.end() + 700]
                    end = window.find(".present(")
                    if end < 0:
                        continue
                    body = window[:end]
                    responses = re.findall(r'add_response\("(\w+)"', body)
                    if responses == ["ok"] and "connect_" not in body:
                        own.append("%s:%d" % (os.path.relpath(path, ROOT), src.count("\n", 0, m.start()) + 1))
        self.assertEqual([], own)


class Lifafa(unittest.TestCase):
    def test_quit_is_ctrl_q(self):
        self.assertIn("<control>q", accel_for(read("lifafa", "src", "app", "window.rs"), "app.quit"))

    def test_preferences_is_ctrl_comma(self):
        self.assertRegex(read("lifafa", "src", "app", "keymap.rs"), r"Key::comma[^\n]*\n?[^\n]*OpenPreferences")

    def test_it_has_shortcuts_and_about(self):
        app = read("lifafa", "src", "app.rs")
        self.assertIn('"shortcuts"', app)
        self.assertIn('"about"', app)


class Mandelbrot(unittest.TestCase):
    def test_a_toast_shows_its_text_as_it_is(self):
        """Mandelbrot's toasts carry error text from servers and bridges.
        One function builds a toast from text and turns markup off; the
        `toast!` macro and the rest of the app go through it."""
        import glob
        built = set()
        for path in sorted(glob.glob(os.path.join(ROOT, "mandelbrot", "src", "**", "*.rs"), recursive=True)):
            source = read(path)
            # The constructor cannot turn markup off before the text is set.
            self.assertNotRegex(source, r"\bToast::new\b", os.path.relpath(path, ROOT))
            if re.search(r"\bToast::builder\b", source):
                built.add(os.path.relpath(path, ROOT))
        self.assertEqual({os.path.join("mandelbrot", "src", "utils", "toast.rs")}, built)
        source = read("mandelbrot", "src", "utils", "toast.rs")
        helper = source[source.index("fn plain_toast("):]
        helper = helper[:helper.index("\n}\n")]
        self.assertRegex(helper, r"Toast::builder\(\)\s*\.title\(message\)\s*\.use_markup\(false\)\s*\.build\(\)")
        # The file's other toast is built from a widget, not from text.
        rest = source.replace(helper, "")
        self.assertEqual(["custom_title"], re.findall(r"Toast::builder\(\)\s*\.(\w+)", rest))

    def test_quit_is_ctrl_q(self):
        self.assertIn("<control>q", accel_for(read("mandelbrot", "src", "application.rs"), "app.quit"))

    def test_account_settings_is_ctrl_comma(self):
        self.assertIn("<ctrl>comma", read("mandelbrot", "src", "shortcuts-dialog.blp"))

    def test_the_main_menu_has_shortcuts_and_about(self):
        menu = read("mandelbrot", "src", "session_view", "sidebar", "mod.blp")
        self.assertIn('action: "app.shortcuts"', menu)
        self.assertIn('action: "app.about"', menu)


if __name__ == "__main__":
    unittest.main()
