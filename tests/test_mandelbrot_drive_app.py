"""Mandelbrot's UI driver calls AT-SPI the way PyGObject exposes it (#3291).

`get_action_iface()` returns the same `Accessible` object, so a method that
both interfaces have resolves to the Accessible's: `get_name()` is the name of
the widget and takes no index. The driver used it for action names, and the
first run against a real accessibility tree ended in a TypeError.

`gi` is stubbed, so this needs neither PyGObject nor a display.
"""

import importlib.util
import pathlib
import sys
import tempfile
import types
import unittest
from unittest import mock

DRIVER = pathlib.Path(__file__).resolve().parents[1] / "mandelbrot" / "tests" / "gui" / "drive_app.py"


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
        for child in self.nodes:
            child.parent = self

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


if __name__ == "__main__":
    unittest.main()
