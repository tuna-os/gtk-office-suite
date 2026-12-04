"""`TablesWindow::new` only orchestrates (#1660).

The constructor used to be a ~2,000-line function mixing widget assembly,
action wiring, accessibility, autosave and test-only instrumentation. It now
calls one named phase per concern from `tables/src/window/`. These checks keep
it that way without needing GTK: the constructor stays short, the phases the
issue names exist, and test-only wiring lives in one file.
"""

import re
import unittest
from pathlib import Path

SRC = Path(__file__).resolve().parent.parent / "tables" / "src"
WINDOW = SRC / "window.rs"
PHASES = SRC / "window"

# `clippy.toml` too-many-lines-threshold; the constructor must not need the
# baseline `#[expect]` it used to carry.
CLIPPY_FUNCTION_LINES = 150


def constructor_body() -> str:
    text = WINDOW.read_text(encoding="utf-8")
    start = text.index("pub fn new(app: &adw::Application) -> Self {")
    depth = 0
    for i in range(text.index("{", start), len(text)):
        if text[i] == "{":
            depth += 1
        elif text[i] == "}":
            depth -= 1
            if depth == 0:
                return text[start : i + 1]
    raise AssertionError("unterminated constructor")


class TablesWindowConstruction(unittest.TestCase):
    def test_constructor_stays_under_the_function_length_lint(self):
        body = constructor_body()
        self.assertLess(len(body.splitlines()), CLIPPY_FUNCTION_LINES)
        self.assertNotIn("too_many_lines", WINDOW.read_text(encoding="utf-8"))

    def test_constructor_holds_no_widget_wiring(self):
        body = constructor_body()
        for needle in ("connect_", "SimpleAction", "add_controller", "set_accels_for_action"):
            self.assertNotIn(needle, body, f"{needle} belongs in a window/ phase")

    def test_the_named_concerns_have_a_home(self):
        for name in (
            "grid",  # widget assembly and the draw func
            "fx_bar",
            "sheets",
            "pointer",
            "keyboard",
            "toolbar_actions",  # action wiring
            "file_actions",
            "history",
            "chrome",
            "close_guard",
            "autosave",  # autosave / recovery snapshots
            "test_mode",  # GTK_OFFICE_TEST_MODE instrumentation
        ):
            self.assertTrue((PHASES / f"{name}.rs").is_file(), name)
            self.assertRegex(WINDOW.read_text(encoding="utf-8"), rf"(?m)^mod {name};")

    def test_test_only_wiring_is_isolated(self):
        """Only `test_mode` may reach the test instrumentation."""
        for path in [WINDOW, *sorted(PHASES.glob("*.rs"))]:
            text = path.read_text(encoding="utf-8")
            reaches = "test_instrumentation::" in text
            self.assertEqual(reaches, path.name == "test_mode.rs", path.name)
            if path.name != "test_mode.rs":
                self.assertNotIn("GTK_OFFICE_TEST_MODE", text, path.name)

    def test_each_phase_is_short_enough_for_the_lint(self):
        for path in sorted(PHASES.glob("*.rs")):
            text = path.read_text(encoding="utf-8")
            for match in re.finditer(r"(?m)^(?:pub\(super\) )?fn (\w+)", text):
                end = text.find("\n}\n", match.start())
                lines = [
                    line
                    for line in text[match.start() : end].splitlines()
                    if line.strip() and not line.strip().startswith("//")
                ]
                self.assertLess(
                    len(lines), CLIPPY_FUNCTION_LINES, f"{path.name}::{match.group(1)}"
                )


if __name__ == "__main__":
    unittest.main()
