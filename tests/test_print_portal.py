"""The host side of the installed-Flatpak print check (#2839).

tests/flatpak/print_portal.py needs Flatpak and a print portal, so
print-flatpak.yml runs it. What it prints and what it accepts as a good PDF
are checked here.
"""

import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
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


class TheWorkflowRunsIt(unittest.TestCase):
    def setUp(self):
        self.workflow = yaml.safe_load(WORKFLOW.read_text())

    def test_a_change_to_what_is_checked_starts_it(self):
        # PyYAML reads the key `on` as True.
        for event in ("pull_request", "push"):
            paths = self.workflow[True][event]["paths"]
            for path in [".github/workflows/print-flatpak.yml", "tests/flatpak/print_portal.py",
                         "suite-common/src/print_file.rs", "tables/src/print_ui.rs",
                         "tables-core/src/export.rs", "decks/src/export_ui.rs", "decks/src/export.rs",
                         "flatpak/org.tunaos.tables.json", "flatpak/org.tunaos.decks.json"]:
                self.assertIn(path, paths, event)
            for path in paths:
                self.assertTrue(any(REPO_ROOT.glob(path)), f"{path} matches nothing")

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
