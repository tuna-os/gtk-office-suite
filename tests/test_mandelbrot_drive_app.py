"""Mandelbrot's UI driver calls AT-SPI the way PyGObject exposes it (#3291).

`get_action_iface()` returns the same `Accessible` object, so a method that
both interfaces have resolves to the Accessible's: `get_name()` is the name of
the widget and takes no index. The driver used it for action names, and the
first run against a real accessibility tree ended in a TypeError.

`gi` is stubbed, so this needs neither PyGObject nor a display.
"""

import importlib.util
import json
import os
import pathlib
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

    def test_press_does_not_run_an_unrelated_action(self):
        node = FakeNode("widget", actions=("window.close",))
        with self.assertRaisesRegex(SystemExit, "window.close"):
            self.driver(node).press(node, "widget")
        self.assertEqual(node.done, [])
        self.assertTrue(list(self.dump_dir.iterdir()), "the tree is dumped")


class AutoDiscovery(DriverTest):
    """The Advanced dialog, in a window that has a Close button of its own."""

    def tree(self, dialog_close=True):
        self.switch = FakeNode("Auto-Discovery", "switch", ("toggle",), states=("showing", "visible", "checked"))
        self.switch.on_action = lambda: self.switch.states.discard("checked")
        row = FakeNode("Auto-Discovery", "switch", ("window.close",), [self.switch], self.switch.states)
        self.window_close = FakeNode("Close", "button", ("click",))
        self.dialog_close = FakeNode("Close", "button", ("click",))
        dialog = FakeNode("Homeserver Discovery", "dialog", (), [row] + [self.dialog_close] * dialog_close)
        self.dialog_close.on_action = dialog.states.clear
        return FakeNode("mandelbrot", "application", (), [FakeNode("", "frame", (), [self.window_close, dialog])])

    def test_turns_the_switch_off_and_closes_only_the_dialog(self):
        drive_app.turn_off_auto_discovery(self.driver(self.tree()))
        self.assertEqual(self.switch.done, ["toggle"])
        self.assertEqual(self.dialog_close.done, ["click"])
        self.assertEqual(self.window_close.done, [])

    def test_a_dialog_without_a_close_button_fails(self):
        app = self.tree(dialog_close=False)
        # Every look at the clock is a second later, so that waits end.
        clock = mock.Mock(monotonic=mock.Mock(side_effect=range(10000)))
        with mock.patch.object(drive_app, "time", clock), self.assertRaisesRegex(SystemExit, "Close-in-Homeserver"):
            driver = self.driver(app)
            self.switch.states.discard("checked")
            drive_app.turn_off_auto_discovery(driver)
        self.assertEqual(self.window_close.done, [])
        self.assertTrue(list(self.dump_dir.iterdir()), "the tree is dumped")


def button(name, sensitive=True):
    return FakeNode(name, "button", ("click",), states=SHOWING + ("sensitive",) * sensitive)


class Login(DriverTest):
    def setUp(self):
        super().setUp()
        # Every look at the clock is a second later, so that waits end.
        self.clock = mock.Mock(monotonic=mock.Mock(side_effect=range(10000)))
        patch = mock.patch.object(drive_app, "time", self.clock)
        patch.start()
        self.addCleanup(patch.stop)
        self.args = types.SimpleNamespace(
            timeout=100, done_names=["ringing room"], username="user", password="secret"
        )

    def test_session_setup_presses_every_page_once(self):
        names = ("Set Up", "Set Up", "Done", "Start Chatting")
        pages = [button(name) for name in names] + [FakeNode("ringing room", "label")]
        app = FakeNode("mandelbrot", "application", (), pages[:1])

        def reveal(page):
            app.nodes = [page]

        for page, following in zip(pages, pages[1:]):
            page.on_action = lambda following=following: reveal(following)
        drive_app.finish_session_setup(self.driver(app), self.args)
        self.assertEqual([page.done for page in pages], [["click"]] * 4 + [[]])

    def test_start_chatting_alone_is_not_success(self):
        chat = button("Start Chatting")
        app = FakeNode("mandelbrot", "application", (), [chat])
        chat.on_action = app.nodes.clear
        with self.assertRaisesRegex(SystemExit, "main-view"):
            drive_app.finish_session_setup(self.driver(app), self.args)
        self.assertEqual(chat.done, ["click"])

    def test_a_button_that_is_still_working_is_not_pressed(self):
        set_up = button("Set Up", sensitive=False)
        app = FakeNode("mandelbrot", "application", (), [set_up])
        with self.assertRaisesRegex(SystemExit, "timed out"):
            drive_app.finish_session_setup(self.driver(app), self.args)
        self.assertEqual(set_up.done, [])

    def test_next_is_not_pressed_on_the_page_that_slides_out(self):
        old_next, new_next = button("Next"), button("Next")
        old_page = FakeNode("Homeserver", children=[old_next, button("Advanced…")])
        username, password = FakeNode("Matrix Username", "text"), FakeNode("Password", "text")
        new_page = FakeNode("Log In", children=[username, password, new_next])
        app = FakeNode("mandelbrot", "application", (), [old_page, new_page])
        # The transition ends while the driver waits.
        self.clock.sleep.side_effect = lambda _: app.nodes.__setitem__(slice(None), [new_page])
        drive_app.submit_password(self.driver(app), self.args)
        self.assertEqual((username.text, password.text), ("user", "secret"))
        self.assertEqual((old_next.done, new_next.done), ([], ["click"]))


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

    def test_failures_and_the_end_of_the_driver_log(self):
        script = r"""result PASS fine; result FAIL gui-login $'50%\r\nsyt_dXNlcg_abc_1 testpassword'"""
        self.assertEqual(
            self.annotations(script),
            [
                "::error title=Dock icon e2e::gui-login 50%25%0D%0A*** ***",
                "::error title=Dock icon e2e::drive.log: timed out after 180s",
            ],
        )

    def test_at_most_eight_results(self):
        lines = self.annotations("for i in {1..12}; do result FAIL case$i; done")
        self.assertEqual(len(lines), 8 + 1)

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

    def test_the_upload_room_has_an_id_that_share_file_accepts(self):
        # `share-file` wants `!local:server`; the IDs of room version 12, the
        # default of Synapse, name no server.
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


if __name__ == "__main__":
    unittest.main()
