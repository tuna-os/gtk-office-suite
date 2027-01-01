#!/usr/bin/env python3
"""One desktop-file standard for the suite's five apps (#2837).

The desktop file is what the shell, the dock, the app grid and software
centres read, so an app that drops a key gets worse overview search
(GenericName, Keywords) or loses its right-click actions without any test
noticing. Every app must carry the keys below; where one cannot yet, the
exception is listed here with the issue that tracks it, so it is a recorded
decision rather than drift.
"""
import configparser
import os
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

APPS = {
    "letters": "flatpak/org.tunaos.letters.desktop",
    "tables": "flatpak/org.tunaos.tables.desktop",
    "decks": "flatpak/org.tunaos.decks.desktop",
    "lifafa": "lifafa/data/co.hyprlab.Hylki.desktop",
    "mandelbrot": "mandelbrot/data/org.tunaos.mandelbrot.desktop.in.in",
}
OFFICE = ("letters", "tables", "decks")
REQUIRED = ("Name", "GenericName", "Comment", "Exec", "Icon", "Categories", "Keywords", "StartupNotify")

# Apps that ship a D-Bus .service file but are not DBusActivatable yet.
DBUS_EXCEPTIONS = {
    # The Flatpak's file forwarding through the document portal is only
    # known to work through `Exec=... %U`; see #2872.
    "letters": 2872,
    "tables": 2872,
    "decks": 2872,
    # Rides with the D-Bus name migration.
    "lifafa": 2538,
}
# Apps with no desktop actions yet.
ACTION_EXCEPTIONS: dict[str, int] = {}
NEW_ACTION_NAMES = {"letters": "New Document", "tables": "New Spreadsheet", "decks": "New Presentation"}


def entry(app):
    parser = configparser.ConfigParser(interpolation=None, strict=False)
    parser.optionxform = str  # keys are case-sensitive
    with open(os.path.join(ROOT, APPS[app]), encoding="utf-8") as f:
        parser.read_string(f.read())
    return parser


class DesktopFileStandard(unittest.TestCase):
    def test_every_app_has_the_required_keys(self):
        for app in APPS:
            with self.subTest(app=app):
                e = entry(app)["Desktop Entry"]
                missing = [k for k in REQUIRED if not e.get(k, "").strip()]
                self.assertEqual(missing, [], f"{APPS[app]} lacks {missing}")
                self.assertEqual(e["StartupNotify"], "true")
                self.assertTrue(e["Keywords"].endswith(";"), "Keywords must end with ';'")
                self.assertNotIn("fractal", e["Comment"].lower(), "Comment still describes Fractal")
                self.assertNotEqual(e["GenericName"], e["Name"], "GenericName says what the app is, not its name")

    def test_an_app_with_a_service_file_is_dbus_activatable_or_a_listed_exception(self):
        for app in APPS:
            with self.subTest(app=app):
                e = entry(app)["Desktop Entry"]
                activatable = e.get("DBusActivatable") == "true"
                if app in DBUS_EXCEPTIONS:
                    self.assertFalse(activatable, f"{app} is DBusActivatable now: drop its exception "
                                     f"(#{DBUS_EXCEPTIONS[app]})")
                else:
                    self.assertTrue(activatable, f"{APPS[app]} must set DBusActivatable=true")

    def test_every_app_has_actions_or_is_a_listed_exception(self):
        for app in APPS:
            with self.subTest(app=app):
                parser = entry(app)
                actions = [a for a in parser["Desktop Entry"].get("Actions", "").split(";") if a]
                if app in ACTION_EXCEPTIONS:
                    self.assertEqual(actions, [], f"{app} has actions now: drop its exception")
                    continue
                self.assertTrue(actions, f"{APPS[app]} has no Actions=")
                for action in actions:
                    section = f"Desktop Action {action}"
                    self.assertIn(section, parser, f"{APPS[app]} lists {action} with no [{section}]")
                    self.assertTrue(parser[section].get("Name"), f"[{section}] has no Name")
                    self.assertTrue(parser[section].get("Exec"), f"[{section}] has no Exec")

    def test_the_office_apps_offer_a_new_document_action_that_exists(self):
        # The action is `new` so a DBusActivatable desktop calls the app's
        # `app.new` action; its Exec runs `--new-document` for the others.
        with open(os.path.join(ROOT, "suite-common/src/lib.rs"), encoding="utf-8") as f:
            lib = f.read()
        with open(os.path.join(ROOT, "suite-common/src/new_document.rs"), encoding="utf-8") as f:
            option = f.read()
        self.assertRegex(lib, r'add_app_action\(app, "new",')
        self.assertIn('"new-document",', option)
        for app in OFFICE:
            with self.subTest(app=app):
                parser = entry(app)
                self.assertEqual(parser["Desktop Entry"]["Actions"], "new;")
                section = parser["Desktop Action new"]
                self.assertEqual(section["Name"], NEW_ACTION_NAMES[app])
                self.assertEqual(section["Exec"], f"{app} --new-document")
                main_exec = parser["Desktop Entry"]["Exec"]
                self.assertEqual(section["Exec"].split()[0], main_exec.split()[0],
                                 "the action runs a different binary from the app")

    def test_mandelbrots_new_room_action_exists(self):
        # Mandelbrot is DBusActivatable, so the launcher calls `app.new-room`
        # over ActivateAction rather than running the Exec line.
        parser = entry("mandelbrot")
        self.assertEqual(parser["Desktop Entry"]["Actions"], "new-room;")
        self.assertEqual(parser["Desktop Action new-room"]["Name"], "New Room")
        with open(os.path.join(ROOT, "mandelbrot/src/intent.rs"), encoding="utf-8") as f:
            self.assertIn('CREATE_ROOM_APP_ACTION_NAME: &str = "app.new-room"', f.read())
        with open(os.path.join(ROOT, "mandelbrot/src/application.rs"), encoding="utf-8") as f:
            self.assertIn("gio::ActionEntry::builder(SessionIntent::CREATE_ROOM_ACTION_NAME)", f.read())

    def test_the_office_apps_name_a_specific_category(self):
        expected = {"letters": "WordProcessor", "tables": "Spreadsheet", "decks": "Presentation"}
        for app, category in expected.items():
            with self.subTest(app=app):
                categories = entry(app)["Desktop Entry"]["Categories"].split(";")
                self.assertIn("Office", categories)
                self.assertIn(category, categories)

    def test_lifafa_opens_calendar_files(self):
        # An .ics saved from a chat or a browser must offer Hylki (#3285);
        # the open handler then asks before importing anything.
        types = {m for m in entry("lifafa")["Desktop Entry"]["MimeType"].split(";") if m}
        self.assertIn("text/calendar", types)

    def test_every_office_type_has_a_default_decision(self):
        # docs/MIME-DEFAULTS.md decides, per type, whether an app may become
        # its default handler (#2843). A type added to a desktop entry
        # without a decision there would be flipped, or not, by accident.
        with open(os.path.join(ROOT, "docs/MIME-DEFAULTS.md"), encoding="utf-8") as f:
            doc = f.read()
        block = doc.split("<!-- mime-defaults:begin", 1)[1].split("<!-- mime-defaults:end -->", 1)[0]
        decided = {}
        for line in block.splitlines():
            cells = [c.strip() for c in line.strip().strip("|").split("|")]
            if len(cells) == 3 and cells[1].startswith("`"):
                decided[(cells[0], cells[1].strip("`"))] = cells[2]
        for app in OFFICE:
            with self.subTest(app=app):
                claimed = {m for m in entry(app)["Desktop Entry"]["MimeType"].split(";") if m}
                listed = {mime for (a, mime) in decided if a == app}
                self.assertEqual(listed, claimed, f"docs/MIME-DEFAULTS.md and {APPS[app]} list different types")
                for mime in claimed:
                    decision = decided[(app, mime)]
                    self.assertTrue(decision == "flip" or decision.startswith(("never:", "not until", "default since")),
                                    f"{app} {mime}: unknown decision {decision!r}")


if __name__ == "__main__":
    unittest.main()
