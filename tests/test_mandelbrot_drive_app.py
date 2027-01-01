"""Mandelbrot's UI driver calls AT-SPI the way PyGObject exposes it (#3291).

`get_action_iface()` returns the same `Accessible` object, so a method that
both interfaces have resolves to the Accessible's: `get_name()` is the name of
the widget and takes no index. The driver used it for action names, and the
first run against a real accessibility tree ended in a TypeError.

`gi` is stubbed, so this needs neither PyGObject nor a display.
"""

import configparser
import importlib.util
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import types
import unittest
from unittest import mock

TESTS = pathlib.Path(__file__).resolve().parents[1] / "mandelbrot" / "tests"
DRIVER = TESTS / "gui" / "drive_app.py"
HARNESS_LIB = TESTS / "e2e" / "harness-lib.sh"
HEADLESS_SESSION = TESTS / "gui" / "headless-session.sh"
LAUNCHER_E2E = TESTS / "e2e" / "run-gui-launcher-entry.sh"
OPEN_FILE_E2E = TESTS / "e2e" / "run-gui-open-file.sh"
UNIFIEDPUSH_E2E = TESTS / "e2e" / "run-gui-unifiedpush.sh"
SHOWING = ("showing", "visible")


def load_driver():
    repository = types.ModuleType("gi.repository")
    repository.Atspi = types.SimpleNamespace(
        StateType=types.SimpleNamespace(
            SHOWING="showing", VISIBLE="visible", CHECKED="checked", SENSITIVE="sensitive"
        )
    )
    repository.GLib = types.SimpleNamespace(Error=type("Error", (Exception,), {}))
    gi = types.ModuleType("gi")
    gi.require_version = lambda *_: None
    gi.repository = repository
    spec = importlib.util.spec_from_file_location("mandelbrot_drive_app", DRIVER)
    module = importlib.util.module_from_spec(spec)
    with mock.patch.dict(sys.modules, {"gi": gi, "gi.repository": repository}):
        spec.loader.exec_module(module)
    return module


drive_app = load_driver()


class FakeNode:
    """An accessible with the signatures of `Atspi.Accessible`."""

    def __init__(self, name="", role="panel", actions=(), children=(), states=("showing", "visible"), on_action=None):
        self.name, self.role, self.actions = name, role, actions
        self.nodes, self.states = list(children), set(states)
        self.on_action = on_action
        self.done = []
        self.parent = None
        self.text = None
        for child in self.nodes:
            child.parent = self

    def get_editable_text_iface(self):
        return self if self.role == "text" else None

    def set_text_contents(self, text):
        self.text = text

    def get_name(self):
        return self.name

    def get_description(self):
        return ""

    def get_role_name(self):
        return self.role

    def get_state_set(self):
        return types.SimpleNamespace(contains=self.states.__contains__)

    def get_parent(self):
        return self.parent

    def get_child_count(self):
        return len(self.nodes)

    def get_child_at_index(self, index):
        return self.nodes[index]

    def get_action_iface(self):
        return self if self.actions else None

    def get_n_actions(self):
        return len(self.actions)

    def get_selection_iface(self):
        return self if self.role == "list" else None

    def select_child(self, index):
        self.selected = self.nodes[index]
        return True

    def get_index_in_parent(self):
        return self.parent.nodes.index(self)

    def get_action_name(self, index):
        return self.actions[index]

    def do_action(self, index):
        self.done.append(self.actions[index])
        if self.on_action:
            self.on_action()


class DriverTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.dump_dir = pathlib.Path(directory.name)
        for patch in (mock.patch.object(drive_app, "log"), mock.patch.object(drive_app.time, "sleep")):
            patch.start()
            self.addCleanup(patch.stop)

    def driver(self, app):
        return drive_app.Driver(app, self.dump_dir)


class Actions(DriverTest):
    def test_action_names_are_read_by_index(self):
        node = FakeNode("Auto-Discovery", actions=("first", "toggle"))
        self.assertEqual(drive_app.action_names(node), ["first", "toggle"])

    def test_a_node_without_actions_has_no_names(self):
        self.assertEqual(drive_app.action_names(FakeNode("label")), [])

    def test_press_picks_the_known_action(self):
        for name in ("click", "toggle"):
            node = FakeNode("widget", actions=("window.close", name))
            self.driver(node).press(node, "widget")
            self.assertEqual(node.done, [name])


def button(name, sensitive=True):
    return FakeNode(name, "button", ("click",), states=SHOWING + ("sensitive",) * sensitive)


class SendAttachment(DriverTest):
    """The dialog that previews a file, next to the composer's own buttons."""

    def setUp(self):
        super().setUp()
        # Every look at the clock is a second later, so that waits end.
        self.clock = mock.Mock(monotonic=mock.Mock(side_effect=range(10000)))
        patch = mock.patch.object(drive_app, "time", self.clock)
        patch.start()
        self.addCleanup(patch.stop)
        self.args = types.SimpleNamespace(timeout=20)

    def test_send_is_pressed_once_it_is_ready_and_the_dialog_closes(self):
        composer, send = button("Send Message"), button("Send", sensitive=False)
        app = FakeNode("mandelbrot", "application", (), [composer, send])
        send.on_action = lambda: app.nodes.remove(send)
        # The preview is loaded while the driver waits.
        self.clock.sleep.side_effect = lambda _: send.states.add("sensitive")
        drive_app.step_send_attachment(self.driver(app), self.args)
        self.assertEqual((composer.done, send.done), ([], ["click"]))

    def test_a_dialog_that_stays_open_fails(self):
        send = button("Send")
        app = FakeNode("mandelbrot", "application", (), [send])
        with self.assertRaisesRegex(SystemExit, "still showing"):
            drive_app.step_send_attachment(self.driver(app), self.args)
        self.assertTrue(list(self.dump_dir.iterdir()), "the tree is dumped")


LABEL_ACTIONS = ("clipboard.copy", "menu.popup")


class AppChooser(DriverTest):
    """The portal's list of apps: list > list item > label."""

    def chooser(self, label_actions=(), row_actions=()):
        label = FakeNode("Open File Stub", "label", label_actions)
        row = FakeNode("", "list item", row_actions, [label])
        apps = FakeNode("", "list", (), [FakeNode("", "list item"), row])
        return FakeNode("portal", "application", (), [apps]), apps, row, label

    def test_the_row_of_a_label_is_selected(self):
        for actions in ((), LABEL_ACTIONS):
            with self.subTest(actions=actions):
                app, apps, row, label = self.chooser(label_actions=actions)
                self.assertTrue(drive_app.select_row(self.driver(app), label))
                self.assertEqual((apps.selected, label.done), (row, []))

    def test_a_row_that_can_be_activated_is(self):
        app, apps, row, label = self.chooser(LABEL_ACTIONS, row_actions=("activate",))
        self.assertTrue(drive_app.select_row(self.driver(app), label))
        self.assertEqual((apps.selected, row.done, label.done), (row, ["activate"], []))

    def test_a_label_outside_any_row_selects_nothing(self):
        label = FakeNode("Open File Stub", "label", LABEL_ACTIONS)
        app = FakeNode("portal", "application", (), [label])
        self.assertFalse(drive_app.select_row(self.driver(app), label))
        self.assertEqual(label.done, [])

    def choose(self, app):
        desktop = FakeNode("desktop", "desktop frame", (), [app])
        args = types.SimpleNamespace(name="Open File Stub", dump_dir=self.dump_dir, timeout=0.01)
        with mock.patch.object(drive_app.Atspi, "get_desktop", lambda _: desktop, create=True):
            return drive_app.step_choose_app(self.driver(app), args)

    def test_the_app_is_chosen_past_a_title_that_names_it(self):
        _, apps, row, _ = self.chooser(label_actions=LABEL_ACTIONS)
        title = FakeNode("Open File Stub", "label", LABEL_ACTIONS)
        confirm = button("Open")
        app = FakeNode("xdg-desktop-portal-gtk", "application", (), [title, apps, confirm])
        self.assertEqual(self.choose(app), 0)
        self.assertEqual((apps.selected, title.done, confirm.done), (row, [], ["click"]))

    def test_a_chooser_without_a_row_for_the_app_is_not_confirmed(self):
        title = FakeNode("Open File Stub", "label", LABEL_ACTIONS)
        confirm = button("Open")
        app = FakeNode("xdg-desktop-portal-gtk", "application", (), [title, confirm])
        with self.assertRaisesRegex(SystemExit, "no row"):
            self.choose(app)
        self.assertEqual(confirm.done, [])

    def test_no_chooser_is_told_apart(self):
        self.assertEqual(self.choose(FakeNode("xdg-desktop-portal-gtk", "application")), 3)


def message(name):
    open_button = button("Open File")
    return FakeNode(f"File: {name}", "panel", (), [open_button]), open_button


class OpenFile(DriverTest):
    def test_the_button_of_the_named_file_is_pressed(self):
        (first, other), (second, wanted) = message("plain-report.docx"), message("plain-report.xlsx")
        app = FakeNode("mandelbrot", "application", (), [first, second])
        args = types.SimpleNamespace(name="plain-report.xlsx", timeout=1)
        drive_app.step_open_file(self.driver(app), args)
        self.assertEqual((other.done, wanted.done), ([], ["click"]))

    def test_a_message_without_the_button_fails(self):
        other, _ = message("other.docx")
        app = FakeNode("mandelbrot", "application", (), [FakeNode("File: a.docx"), other])
        args = types.SimpleNamespace(name="a.docx", timeout=1)
        with self.assertRaisesRegex(SystemExit, "no Open File button"):
            drive_app.step_open_file(self.driver(app), args)


class OpenWarning(DriverTest):
    def warning(self):
        # Another part of the window has a Cancel too, earlier in the tree.
        elsewhere, cancel, open_anyway = button("Cancel"), button("Cancel"), button("Open Anyway")
        dialog = FakeNode("", "dialog", (), [cancel, open_anyway])
        app = FakeNode("mandelbrot", "application", (), [elsewhere, dialog])
        for answer in (cancel, open_anyway):
            answer.on_action = lambda: app.nodes.remove(dialog)
        return app, elsewhere, cancel, open_anyway

    def test_each_answer_presses_the_button_of_the_warning(self):
        for answer, expected in (("cancel", (["click"], [])), ("open", ([], ["click"]))):
            with self.subTest(answer=answer):
                app, elsewhere, cancel, open_anyway = self.warning()
                args = types.SimpleNamespace(answer=answer, timeout=1)
                drive_app.step_answer_warning(self.driver(app), args)
                self.assertEqual((cancel.done, open_anyway.done), expected)
                self.assertEqual(elsewhere.done, [])

    def test_absent_fails_only_while_it_shows(self):
        app, *_ = self.warning()
        args = types.SimpleNamespace(name="Open Anyway")
        with self.assertRaisesRegex(SystemExit, "is showing"):
            drive_app.step_absent(self.driver(app), args)
        drive_app.step_absent(self.driver(FakeNode("mandelbrot", "application")), args)


class Push(DriverTest):
    """Account Settings > Notifications > Push Notifications (#3175)."""

    DISTRIBUTOR = "org.unifiedpush.Distributor.kde"
    GATEWAY = "https://push.m.localhost/_matrix/push/v1/notify"

    def setUp(self):
        super().setUp()
        # Every look at the clock is a second later, so that waits end.
        clock = mock.Mock(monotonic=mock.Mock(side_effect=range(10000)))
        patch = mock.patch.object(drive_app, "time", clock)
        patch.start()
        self.addCleanup(patch.stop)

    def page(self, checked=False, distributor=None):
        states = SHOWING + ("sensitive",) + ("checked",) * checked
        switch = FakeNode("", "switch", ("toggle",), states=states)
        switch.on_action = lambda: switch.states.symmetric_difference_update({"checked"})
        row = FakeNode("Enable Push Notifications", "switch", (), [switch])
        entry = FakeNode("Push Gateway URL", "text")
        distributor = distributor or FakeNode(self.DISTRIBUTOR, "label", LABEL_ACTIONS)
        app = FakeNode("mandelbrot", "application", (), [distributor, entry, row])
        return app, entry, switch

    def args(self, state):
        return types.SimpleNamespace(
            state=state, distributor=self.DISTRIBUTOR, gateway=self.GATEWAY, timeout=20
        )

    def test_a_distributor_that_is_not_shown_fails_without_pressing_anything(self):
        label = FakeNode("Distributor", "label", LABEL_ACTIONS)
        row = FakeNode("Distributor", "list item", (), [label])
        app, entry, switch = self.page(distributor=row)
        with self.assertRaisesRegex(SystemExit, "Distributor row does not show"):
            drive_app.step_push(self.driver(app), self.args("on"))
        self.assertEqual((label.done, entry.text, switch.done), ([], None, []))

    def test_turning_push_on_enters_the_gateway_then_flips_the_switch(self):
        app, entry, switch = self.page()
        drive_app.step_push(self.driver(app), self.args("on"))
        self.assertEqual((entry.text, switch.done), (self.GATEWAY, ["toggle"]))

    def test_turning_push_off_leaves_the_locked_gateway_alone(self):
        app, entry, switch = self.page(checked=True)
        drive_app.step_push(self.driver(app), self.args("off"))
        self.assertEqual((entry.text, switch.done), (None, ["toggle"]))

    def test_a_switch_that_is_already_there_fails(self):
        app, _, switch = self.page(checked=True)
        with self.assertRaisesRegex(SystemExit, "already on"):
            drive_app.step_push(self.driver(app), self.args("on"))
        self.assertEqual(switch.done, [])

    def test_the_settings_are_opened_through_the_account_switcher(self):
        switcher = button("Switch Accounts")
        settings, tab = button("Account Settings"), FakeNode("Notifications", "page tab", ("click",))
        app = FakeNode("mandelbrot", "application", (), [switcher, settings, tab])
        drive_app.step_open_notifications(self.driver(app), types.SimpleNamespace(timeout=20))
        self.assertEqual((switcher.done, settings.done, tab.done), (["click"], ["click"], ["click"]))


class OpenFileStub(unittest.TestCase):
    """The open-file e2e's default app, and its check of the setup."""

    TYPES = 5
    # `gio mime`, which writes in several flushed pieces.
    GIO = r"""gio() {
        printf 'Default application for "%s": %s\n' "$2" "$DEFAULT"
        sleep 0.2
        printf 'Registered applications:\n\t%s\n' "$RECOMMENDED"
        printf 'Recommended applications:\n\t%s\n' "$RECOMMENDED"
    }"""

    def register(self, default="open-file-stub.desktop", recommended="open-file-stub.desktop"):
        with tempfile.TemporaryDirectory() as directory:
            script = rf"""set -o pipefail; {self.GIO}
                die() {{ echo "$*"; exit 2; }}
                eval "$(sed -n '/^register_stub()/,/^}}/p' "$1")"
                WORK=$2 XDG_DATA_HOME=$2/data XDG_CONFIG_HOME=$2/config
                RECORDS=$2/opened.jsonl STUB_NAME=Stub
                register_stub"""
            run = subprocess.run(
                ["bash", "-uc", script, "test", OPEN_FILE_E2E, directory],
                env={**os.environ, "DEFAULT": default, "RECOMMENDED": recommended},
                capture_output=True,
                text=True,
            )
            apps = pathlib.Path(directory, "config", "mimeapps.list").read_text()
            return run, apps

    def test_the_setup_check_reads_all_of_gio(self):
        run, _ = self.register()
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)

    def test_the_stub_is_the_default_and_an_added_app_of_every_type(self):
        # Without an association the portal's chooser does not offer the stub.
        _, apps = self.register()
        groups = configparser.ConfigParser(delimiters="=", interpolation=None)
        groups.read_string(apps)
        default, added = groups["Default Applications"], groups["Added Associations"]
        self.assertEqual(len(default), self.TYPES)
        self.assertEqual(dict(added), {kind: f"{app};" for kind, app in default.items()})

    def test_a_stub_that_is_not_the_default_or_not_recommended_fails(self):
        for wrong in ({"default": "other.desktop"}, {"recommended": "other.desktop"}):
            with self.subTest(**wrong):
                run, _ = self.register(**wrong)
                self.assertEqual(run.returncode, 2, run.stderr)


class OpenFileInnerHalf(unittest.TestCase):
    """The open-file e2e runs itself again in a new bash, for a private D-Bus."""

    # The script's outer half, with the homeserver and Flatpak stubbed, then
    # the variables that it set and those that the second bash starts with.
    SCRIPT = r"""set -u
        preamble=$(sed -n '/^HARNESS_NAME=/,/^STUB_NAME=/p' "$1")
        cd "$(dirname "$1")"; eval "$preamble"
        stack_up() { COMPOSE=docker; }; stack_down() { :; }
        register() { echo '{"access_token": "token"}'; }
        create_room() { echo '!room'; }
        install_bundle() { :; }
        cd "$2"; BUNDLE=bundle
        compgen -v >before
        eval "$(sed -n '/^    LOG_DIR=/,/^    trap - EXIT$/p' "$1")"
        compgen -v >after
        preamble=$preamble bash -uc 'cd "$(dirname "$1")"; eval "$preamble"; compgen -v' \
            inner "$1" >inner"""

    def test_what_the_inner_half_reads_survives_into_it(self):
        with tempfile.TemporaryDirectory() as directory:
            run = subprocess.run(
                ["bash", "-c", self.SCRIPT, "test", OPEN_FILE_E2E, directory],
                env={**os.environ, "TMPDIR": directory},
                capture_output=True,
                text=True,
            )
            self.assertEqual(run.returncode, 0, run.stderr)
            before, after, inner = (
                set(pathlib.Path(directory, name).read_text().split())
                for name in ("before", "after", "inner")
            )
        _, marker, body = OPEN_FILE_E2E.read_text().partition('\nin_dbus_session "$SCRIPT"')
        self.assertTrue(marker)
        code = body + HARNESS_LIB.read_text() + HEADLESS_SESSION.read_text()
        read = set(re.findall(r"\$\{?[#!]?([A-Za-z_]\w*)", code))
        handed_over = (after - before) & read
        self.assertIn("LOG_DIR", handed_over)
        self.assertEqual(handed_over - inner, set())


class UnifiedPushInnerHalf(unittest.TestCase):
    """The UnifiedPush e2e runs itself again in a new bash too (#3175)."""

    # The outer half's setup, with the homeserver and Flatpak stubbed, then what
    # it set and exported.
    SCRIPT = r"""set -u
        cd "$(dirname "$1")"; . ./harness-lib.sh; . ../gui/headless-session.sh
        register() { echo '{"access_token": "token", "user_id": "@u:hs"}'; }
        curl() { echo '{"room_id": "!room"}'; }
        join_room() { :; }; install_bundle() { :; }
        cd "$2"; BUNDLE=bundle HS=hs COMPOSE=true DISTRIBUTOR_BIN=true
        compgen -v >before
        eval "$(sed -n '/^    SUFFIX=/,/^    trap - EXIT$/p' "$1")"
        compgen -v >after
        compgen -e >exported"""

    def test_what_the_inner_half_reads_is_exported(self):
        with tempfile.TemporaryDirectory() as directory:
            log_dir = {"LOG_DIR": directory, "TMPDIR": directory}
            run = subprocess.run(
                ["bash", "-c", self.SCRIPT, "test", UNIFIEDPUSH_E2E, directory],
                env={**os.environ, **log_dir},
                capture_output=True,
                text=True,
            )
            self.assertEqual(run.returncode, 0, run.stderr)
            before, after, exported = (
                set(pathlib.Path(directory, name).read_text().split())
                for name in ("before", "after", "exported")
            )
        _, marker, body = UNIFIEDPUSH_E2E.read_text().partition('\nin_dbus_session "$SELF"')
        self.assertTrue(marker)
        read = set(re.findall(r"\$\{?[#!]?([A-Za-z_]\w*)", body))
        handed_over = (after - before) & read
        self.assertIn("GUI_TOKEN", handed_over)
        self.assertEqual(handed_over - exported, set())


class UnifiedPushAppLogs(unittest.TestCase):
    """The log check covers the app that the distributor starts (#3175).

    The bus starts that one, so its output is not in app*.log: it is in the
    bus's own output, session.log, or in the journal under the app's name.
    """

    SCRIPT = r"""
        cd "$(dirname "$1")"; . ./harness-lib.sh; . ../gui/headless-session.sh
        eval "$(sed -n '/^redact() {/,/^}/p; /^check_app_logs() {/,/^}/p' "$1")"
        journalctl() { cat "$LOG_DIR/journal"; }
        LOG_DIR=$2 WORK=$2 START=0
        check_app_logs"""
    STARTED = "DEBUG \x1b[2mfractal::application\x1b[0m: started\n"

    def check(self, session=STARTED, journal="", app=""):
        with tempfile.TemporaryDirectory() as directory:
            for name, text in (("session.log", session), ("journal", journal), ("app.log", app)):
                pathlib.Path(directory, name).write_text(text)
            run = subprocess.run(
                ["bash", "-c", self.SCRIPT, "test", UNIFIEDPUSH_E2E, directory],
                capture_output=True,
                text=True,
            )
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn("app-log-clean", run.stdout)
        return "PASS" if "PASS" in run.stdout else "FAIL"

    def test_clean_logs_pass(self):
        self.assertEqual(self.check(), "PASS")
        self.assertEqual(self.check(session="", journal=self.STARTED), "PASS")

    def test_what_is_fatal_from_the_started_app_fails(self):
        for line in (
            "thread 'main' panicked at src/main.rs:1:1:\n",
            "ERROR \x1b[2mfractal::session\x1b[0m: broken\n",
            "(fractal:12): Gtk-CRITICAL **: broken\n",
        ):
            with self.subTest(line=line):
                self.assertEqual(self.check(session=self.STARTED + line), "FAIL")
                self.assertEqual(self.check(journal=line), "FAIL")

    def test_other_services_on_the_bus_do_not_fail_it(self):
        line = "(xdg-desktop-portal-gtk:7): GLib-CRITICAL **: not the app\n"
        self.assertEqual(self.check(session=self.STARTED + line), "PASS")

    def test_the_apps_started_by_the_script_are_still_checked(self):
        self.assertEqual(self.check(app="(fractal:2): Gtk-CRITICAL **: broken\n"), "FAIL")

    def test_no_output_from_the_started_app_fails(self):
        self.assertEqual(self.check(session="only the script's own lines\n"), "FAIL")


class OpenFileCleanup(unittest.TestCase):
    """The driver waits 60 s for an app: only look for one that runs."""

    def cleanup(self, app_pid):
        script = r"""eval "$(sed -n '/^cleanup()/,/^}/p' "$1")"
            python3() { echo dumped >&3; }
            stop_app() { :; }; stop_compositor() { :; }; stack_down() { :; }
            DRIVE=drive LOG_DIR=logs"""
        return subprocess.run(
            ["bash", "-uc", f"exec 3>&1; {script}; {app_pid}; cleanup", "test", OPEN_FILE_E2E],
            capture_output=True,
            text=True,
            check=True,
        ).stdout

    def test_the_tree_of_a_running_app_is_dumped(self):
        self.assertEqual(self.cleanup("APP_PID=$$"), "dumped\n")

    def test_an_app_that_quit_is_not_looked_for(self):
        self.assertEqual(self.cleanup("true & APP_PID=$!; wait"), "")
        self.assertEqual(self.cleanup("APP_PID="), "")


class Annotations(unittest.TestCase):
    """What a red e2e run says about itself on GitHub."""

    def annotations(self, script, github="true"):
        with tempfile.TemporaryDirectory() as directory:
            log = pathlib.Path(directory, "drive.log")
            log.write_text("pressing\ntimed out after 180s\n\n")
            output = subprocess.run(
                ["bash", "-uc", f'. "$1"; {script}; annotate_failures "Dock icon e2e" "$2"', "test", HARNESS_LIB, log],
                env={**os.environ, "GITHUB_ACTIONS": github},
                capture_output=True,
                text=True,
                check=True,
            ).stdout
        return [line for line in output.splitlines() if "::error" in line]

    def test_the_end_of_the_driver_log_is_masked(self):
        with_token = r"""printf 'syt_dXNlcg_abc_1 testpassword at 50%%\r\n' >>"$2" """
        self.assertEqual(
            self.annotations(with_token),
            ["::error title=Dock icon e2e::drive.log: *** *** at 50%25%0D"],
        )

    def test_a_failure_is_annotated_once(self):
        self.assertEqual(
            self.annotations("result FAIL gui-login why"),
            [
                "::error::gui-login why",
                "::error title=Dock icon e2e::drive.log: timed out after 180s",
            ],
        )

    def test_nothing_outside_github(self):
        self.assertEqual(self.annotations("result FAIL gui-login", github=""), [])


class LauncherEntryRequests(unittest.TestCase):
    """What the dock icon e2e asks of the homeserver."""

    # `curl` for a homeserver that answers every request with $STATUS and
    # $BODY. It writes the request's `-d` to the file $1.
    CURL = r"""curl() {
        local fail="" write=""
        while [ $# -gt 0 ]; do
            case $1 in
            -d) printf '%s' "$2" >"$SENT"; shift ;;
            -w) write=1; shift ;;
            -*f*) fail=1 ;;
            esac
            shift
        done
        if [ -n "$fail" ] && [ "$STATUS" -ge 400 ]; then return 22; fi
        printf '%s' "$BODY"
        if [ -n "$write" ]; then printf '\n%s' "$STATUS"; fi
    }"""

    def bash(self, script, status=200, body='{"event_id": "$sent"}'):
        with tempfile.TemporaryDirectory() as directory:
            sent = pathlib.Path(directory, "sent.json")
            load = r'''eval "$(sed -n '/^send_event()/,/^}/p; /^send_ring()/,/^}/p' "$1")"'''
            run = subprocess.run(
                ["bash", "-uc", f"set -o pipefail; {self.CURL}; {load}; {script}", "test", LAUNCHER_E2E],
                env={**os.environ, "SENT": str(sent), "STATUS": str(status), "BODY": body},
                capture_output=True,
                text=True,
            )
            return run, json.loads(sent.read_text()) if sent.exists() else None

    def test_a_ring_relates_to_an_event_of_the_room(self):
        # Synapse rejects a relation to an event that it does not know.
        run, sent = self.bash(
            "HS=hs BOT_TOKEN=token RING_ROOM=room GUI_MXID=@gui:hs; send_ring '$mention' 1000 5000"
        )
        self.assertEqual((run.returncode, run.stdout), (0, "$sent\n"), run.stderr)
        self.assertEqual(sent["m.relates_to"], {"rel_type": "m.reference", "event_id": "$mention"})
        self.assertEqual((sent["sender_ts"], sent["lifetime"]), (1000, 5000))

    def test_a_rejected_event_says_why(self):
        body = '{"errcode": "M_UNKNOWN", "error": "Can\'t send relation to unknown event"}'
        run, _ = self.bash("HS=hs; send_event syt_secret room m.room.message '{}'", status=400, body=body)
        self.assertNotEqual(run.returncode, 0)
        self.assertEqual(run.stdout, "")
        self.assertIn("m.room.message: HTTP 400: " + body, run.stderr)
        self.assertNotIn("syt_secret", run.stderr)

    def test_the_upload_room_is_of_version_11(self):
        # Pinned, so the room does not depend on the homeserver's default.
        script = r'''create_room() { printf '%s' "$2"; }; UPLOAD_ROOM_NAME=uploads GUI_TOKEN=token
            eval "$(grep '^ *UPLOAD_ROOM=' "$1")"; printf '%s' "$UPLOAD_ROOM"'''
        run, _ = self.bash(script)
        self.assertEqual(json.loads(run.stdout), {"name": "uploads", "room_version": "11"}, run.stderr)


class LauncherEntryAppLog(unittest.TestCase):
    """Which errors in the app log fail the dock icon e2e."""

    INDUCED = "http://127.0.0.1:8018/_matrix/media/v3/upload"

    def app_log_clean(self, *lines):
        with tempfile.TemporaryDirectory() as directory:
            log = pathlib.Path(directory, "app.log")
            log.write_text("".join(f"{line}\n" for line in lines))
            script = r'''. "$1"; . "$2"; APP_LOG=$3 PROXY_ADDRESS=127.0.0.1:8018
                eval "$(sed -n '/^KNOWN=/,/^summary$/{/^summary$/!p}' "$4")"
                printf '%s\n' "${RESULTS[@]}"'''
            return subprocess.run(
                ["bash", "-uc", script, "test", HARNESS_LIB, HEADLESS_SESSION, log, LAUNCHER_E2E],
                capture_output=True,
                text=True,
                check=True,
            ).stdout

    def send_error(self, url):
        # The level and the target are coloured in the app log.
        return (
            "\x1b[31mERROR\x1b[0m \x1b[2mfractal::session::room::timeline::event::imp\x1b[0m: "
            f"Could not send message: error sending request for url ({url})"
        )

    def test_the_upload_that_case_d_cuts_is_ignored(self):
        output = self.app_log_clean(self.send_error(self.INDUCED))
        self.assertIn("PASS app-log-clean", output)
        self.assertIn("INFO cut-upload-error", output)

    def test_any_other_error_still_fails(self):
        for line in (
            self.send_error("http://127.0.0.1:8018/_matrix/client/v3/rooms/r/send/t/1"),
            self.send_error(self.INDUCED + "/other"),
            "ERROR fractal::session: Could not send message: M_FORBIDDEN",
            "thread 'main' panicked at src/main.rs",
        ):
            with self.subTest(line=line):
                output = self.app_log_clean(self.send_error(self.INDUCED), line)
                self.assertIn("FAIL app-log-clean", output)


class RingLifetimeTest(unittest.TestCase):
    """Case b of the dock icon e2e: a ring that nobody reacts to.

    Two CI runs failed because the runner's wall clock was set back during the
    ring, although the app rang for the whole 10 s.
    """

    def ring(self, on, off):
        """The results for signals at (wall clock, monotonic) ms after the ring."""
        signals = "".join(
            json.dumps(
                {
                    "seq": seq,
                    "time": 1_798_700_000_000 + wall,
                    "monotonic": 50_000 + mono,
                    "urgent": urgent,
                }
            )
            + "\n"
            for seq, (wall, mono), urgent in ((6, on, True), (7, off, False))
        )
        with tempfile.TemporaryDirectory() as directory:
            path = pathlib.Path(directory, "launcher-entry.jsonl")
            path.write_text(signals)
            script = r'''result() { echo "$1 $2"; }; SIGNALS=$1 MENTION=mention
                eval "$(sed -n '/^wait_signal() {/,/^# --- what other/p' "$2")"
                last_signal() { echo 5; }
                monotonic_ms() { echo 50000; }
                date() { echo 1798700000000; }
                send_ring() { :; }
                eval "$(sed -n '/^# --- b\. /,/^# --- c, d\. /p' "$2")"'''
            return subprocess.run(
                ["bash", "-uc", script, "test", path, LAUNCHER_E2E],
                capture_output=True,
                text=True,
                check=True,
            ).stdout.splitlines()

    def test_a_clock_that_is_set_during_the_ring_does_not_matter(self):
        for name, on, off in (
            ("steady", (42, 42), (10_001, 10_001)),
            ("set back 554 ms", (-511, 43), (9_488, 10_042)),
            ("set forward 500 ms", (540, 40), (10_001, 9_501)),
        ):
            with self.subTest(name):
                self.assertEqual(
                    self.ring(on, off), ["PASS short-ring-urgent", "PASS timeout-clears-urgent"]
                )

    def test_a_ring_that_ends_early_still_fails(self):
        for elapsed in (300, 5_000, 8_900):
            with self.subTest(elapsed=elapsed):
                self.assertEqual(
                    self.ring((42, 42), (elapsed, elapsed)),
                    ["PASS short-ring-urgent", "FAIL timeout-clears-urgent"],
                )


if __name__ == "__main__":
    unittest.main()
