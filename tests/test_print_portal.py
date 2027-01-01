"""The host side of the installed-Flatpak print check (#2839).

tests/flatpak/print_portal.py needs Flatpak and a print portal, so
print-flatpak.yml runs it. What it prints and what it accepts as a good PDF
are checked here.
"""

import contextlib
import io
import os
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock
from xml.dom import minidom

import yaml

REPO_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO_ROOT / "tests" / "flatpak"))

import print_portal as check  # noqa: E402

WORKFLOW = REPO_ROOT / ".github/workflows/print-flatpak.yml"


def pages(app, texts):
    return [(check.PAGE_SIZE[app], text) for text in texts]


class TheDocumentsAreBigEnough(unittest.TestCase):
    def test_the_sheet_has_every_label(self):
        with tempfile.TemporaryDirectory() as work:
            with zipfile.ZipFile(check.write_sheet(Path(work))) as ods:
                content = minidom.parseString(ods.read("content.xml"))
        rows = content.getElementsByTagName("table:table-row")
        self.assertEqual(len(rows), check.ROWS)
        self.assertEqual({len(row.getElementsByTagName("table:table-cell")) for row in rows}, {check.COLUMNS})
        cells = {p.firstChild.data for p in content.getElementsByTagName("text:p")}
        self.assertLessEqual(set(check.sheet_labels()), cells)

    def test_the_sheet_is_not_one_whose_columns_are_fitted_on_open(self):
        # Tables fits a CSV's columns to their text, so its page count would
        # follow the runtime's fonts.
        with tempfile.TemporaryDirectory() as work:
            self.assertEqual(check.write_sheet(Path(work)).suffix, ".ods")

    def test_the_deck_is_well_formed_with_one_text_per_slide(self):
        with tempfile.TemporaryDirectory() as work:
            with zipfile.ZipFile(check.write_deck(Path(work))) as odp:
                content = minidom.parseString(odp.read("content.xml"))
                minidom.parseString(odp.read("styles.xml"))
        self.assertEqual(len(content.getElementsByTagName("draw:page")), len(check.SLIDES))


class Node:
    def __init__(self, role, name):
        self.role, self.name = role, name

    def getRoleName(self):
        return self.role


class TheDialogIsFound(unittest.TestCase):
    def test_the_row_and_the_button_under_either_name_of_its_role(self):
        # at-spi2-core 2.54 renamed the role "push button" to "button".
        for role in ("button", "push button"):
            with self.subTest(role=role):
                cell = Node("table cell", "Print to File")
                button = Node(role, "Print")
                others = [Node("label", "Print"), Node(role, "Preview"), Node("table cell", "Printer")]
                self.assertEqual(check.print_controls(others + [cell, button]), (cell, button))

    def test_a_dialog_that_is_not_up_yet(self):
        self.assertEqual(check.print_controls([Node("frame", "Print")]), (None, None))


class ABadPdfFails(unittest.TestCase):
    def good(self):
        sheet = [" ".join(check.sheet_labels())] + [""] * (check.SHEET_PAGES - 1)
        return {check.TABLES: pages(check.TABLES, sheet), check.DECKS: pages(check.DECKS, check.SLIDES)}

    def test_the_expected_pages_pass(self):
        for app, got in self.good().items():
            check.verify(app, got)

    def test_a_lost_page_fails(self):
        for app, got in self.good().items():
            with self.subTest(app=app), self.assertRaises(AssertionError):
                check.verify(app, got[:-1])

    def test_a_scaled_page_fails(self):
        for app, got in self.good().items():
            with self.subTest(app=app), self.assertRaises(AssertionError):
                check.verify(app, [((612.0, 792.0), text) for _, text in got])

    def test_a_lost_column_fails(self):
        got = [(size, text.replace(f" c{check.COLUMNS} ", " ")) for size, text in self.good()[check.TABLES]]
        with self.assertRaises(AssertionError):
            check.verify(check.TABLES, got)

    def test_slides_out_of_order_fail(self):
        with self.assertRaises(AssertionError):
            check.verify(check.DECKS, self.good()[check.DECKS][::-1])


class AFailureIsReadableOutsideTheJobLog(unittest.TestCase):
    """Only annotations and artifacts are readable without admin rights."""

    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.addCleanup(os.chdir, os.getcwd())
        os.chdir(work.name)
        patcher = mock.patch.dict(os.environ, {"HOME": work.name})
        patcher.start()
        self.addCleanup(patcher.stop)
        os.environ.pop("SUITE_PRINT_SPOOL", None)

    def drive(self, error, portal=0, nodes=()):
        """Run drive() to its failure; what it printed on stdout."""
        answer = subprocess.CompletedProcess([], portal, "", "no portal: 100% gone")
        out = io.StringIO()
        with mock.patch.object(check, "gdbus", return_value=answer), \
                mock.patch.object(check, "portal_nodes", side_effect=lambda: iter(nodes)), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()), \
                self.assertRaises(error):
            check.drive()
        return out.getvalue()

    def annotation(self, out):
        lines = [line for line in out.splitlines() if line.startswith("::error ")]
        self.assertEqual(len(lines), 1, out)
        return lines[0]

    def test_a_missing_portal(self):
        line = self.annotation(self.drive(AssertionError, portal=1))
        self.assertIn("AssertionError: FAILED: the print portal is there no portal: 100%25 gone", line)
        self.assertIn("print portal is there", Path(check.ERROR_LOG).read_text())

    def test_any_exception_of_an_app_with_the_end_of_its_log(self):
        def popen(command, stdout, stderr):
            stdout.write("".join(f"line {n}\n" for n in range(100)) + "bwrap: no\n")
            return mock.Mock(**{"poll.return_value": None})

        with mock.patch.object(check.subprocess, "Popen", popen), \
                mock.patch.object(check.subprocess, "run"), \
                mock.patch.object(check, "wait_for", side_effect=ImportError("no pyatspi")):
            line = self.annotation(self.drive(ImportError, nodes=[Node("dialog", "Print")]))
        self.assertIn("ImportError: no pyatspi", line)
        self.assertIn("line 99%0Abwrap: no", line)
        self.assertNotIn("line 1%0A", line)
        written = Path(check.ERROR_LOG).read_text()
        self.assertIn("Traceback", written)
        self.assertIn("('dialog', 'Print')", written)

    def test_neither_the_cleanup_nor_the_tree_dump_replaces_the_error(self):
        process = mock.Mock(**{"poll.return_value": None})
        process.wait.side_effect = [subprocess.TimeoutExpired("flatpak", 1), 0]
        broken = mock.Mock(side_effect=RuntimeError("no accessibility bus"))
        with mock.patch.object(check.subprocess, "Popen", return_value=process), \
                mock.patch.object(check.subprocess, "run"), \
                mock.patch.object(check, "wait_for", side_effect=LookupError("the cause")), \
                mock.patch.object(check, "portal_nodes", broken), \
                contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()), \
                self.assertRaisesRegex(LookupError, "the cause"):
            check.print_from(check.TABLES, Path.cwd())
        process.kill.assert_called_once()


class TheWorkflowRunsIt(unittest.TestCase):
    def setUp(self):
        self.workflow = yaml.safe_load(WORKFLOW.read_text())

    def test_a_change_to_what_is_checked_starts_it(self):
        # PyYAML reads the key `on` as True.
        for event in ("pull_request", "push"):
            paths = self.workflow[True][event]["paths"]
            for path in [".github/workflows/print-flatpak.yml", "tests/flatpak/print_portal.py",
                         "suite-common/src/print_file.rs", "tables/src/print_ui.rs",
                         "tables-core/src/export.rs", "tables-core/src/paginate.rs",
                         "tables-core/src/header_footer.rs", "suite-common-core/src/print.rs",
                         "suite-common/src/charts.rs", "decks/src/export_ui.rs", "decks/src/export.rs",
                         "decks/src/canvas.rs", "decks/src/text_render.rs",
                         "flatpak/org.tunaos.tables.json", "flatpak/org.tunaos.decks.json"]:
                self.assertIn(path, paths, event)
            for path in paths:
                self.assertTrue(any(REPO_ROOT.glob(path)), f"{path} matches nothing")

    def test_pyatspi_loads_before_anything_is_installed_or_started(self):
        # Atspi's typelib needs DBus-1.0.typelib, which on Fedora only
        # gobject-introspection has, and nothing here depends on it.
        steps = self.workflow["jobs"]["print"]["steps"]
        script = next(s["run"] for s in steps if s.get("name", "").startswith("Install Flatpak"))
        lines = script.replace("\\\n", " ").splitlines()
        install = next(line for line in lines if line.startswith("dnf install"))
        self.assertIn("gobject-introspection", install.split())
        self.assertEqual(lines[-1], "python3 -c 'import pyatspi'")

    def test_a_driver_that_dies_without_an_exception_is_annotated(self):
        # A segfault, or xvfb-run or dbus-run-session failing, raises nothing.
        steps = self.workflow["jobs"]["print"]["steps"]
        script = next(s["run"] for s in steps if s.get("name") == "Print from Tables and Decks")
        with tempfile.TemporaryDirectory() as work:
            stubs = {"timeout": "echo '::error title=x::inner'; echo '50% done'; echo 'Segmentation fault' >&2; exit 139",
                     "mkdir": "exit 0", "chmod": "exit 0", "dbus-uuidgen": "exit 0"}
            for name, body in stubs.items():
                Path(work, name).write_text(f"#!/bin/sh\n{body}\n")
                Path(work, name).chmod(0o755)
            os.makedirs(Path(work, ".config/xdg-desktop-portal"))
            done = subprocess.run(["bash", "-e", "-c", script], cwd=work, capture_output=True, text=True, timeout=60,
                                  env={"HOME": work, "PATH": f"{work}:{os.environ['PATH']}"})
        self.assertEqual(done.returncode, 1, done.stderr)
        self.assertIn("::error title=Print check output::50%25 done%0ASegmentation fault\n", done.stdout)

    def test_the_errors_are_kept(self):
        steps = self.workflow["jobs"]["print"]["steps"]
        kept = next(s["with"]["path"] for s in steps if s.get("name", "").startswith("Keep"))
        for name in (check.ERROR_LOG, "print-run.log"):
            self.assertIn(name, kept.split())

    def test_it_publishes_nothing_and_goes_through_the_dialog(self):
        self.assertEqual(self.workflow["permissions"], {"contents": "read"})
        text = WORKFLOW.read_text()
        self.assertNotIn("secrets.", text)
        self.assertNotIn("SUITE_PRINT_SPOOL", text)
        jobs = self.workflow["jobs"]
        self.assertEqual(jobs["print"]["needs"], "build")
        for job in jobs.values():
            self.assertIn("timeout-minutes", job)
            self.assertNotIn("continue-on-error", job)


if __name__ == "__main__":
    unittest.main()
