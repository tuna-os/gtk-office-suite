#!/usr/bin/env python3
"""Drive the running Mandelbrot app through its accessibility tree (AT-SPI).

Used by tests/e2e/run-gui-call.sh. Wayland gives a client no way to inject
input into another, so everything goes through AT-SPI instead: entries are
filled with the EditableText interface and buttons are pressed with their
Action interface, the same calls a screen reader makes. That only works for
widgets that have an accessible name, which is also what this test checks.

Every step dumps the accessible tree to --dump-dir when it fails, so a red
run shows what the window actually contained.

Steps:
  login       homeserver page -> password login -> session setup
  join-call   press "Join Call" in the room header, then in the prescreen
  small-window  move the call to its small window and back, then close that
              window and return through the call bar
  leave-call  press "Leave Call"
  wait-name   wait until an accessible with the given name is showing
              (--contains: with the given text anywhere in its name)
  send-attachment  press "Send" in the dialog that previews a file
  press       press the button with the given name
  choose-room  search a room in the Share to Chat dialog and choose it
  close-window  press Close buttons until the main window is hidden
  open-file   press "Open File" in the message of the file with the given name
  answer-warning  press Cancel or "Open Anyway" in the warning before a file
              is opened
  absent      fail if something with the given name is showing
  open-notifications  open Account Settings on its Notifications page
  push        turn UnifiedPush on or off on that page
  choose-app  choose an app in the portal's app chooser, if it is showing
              (exit status 3 if it is not)
"""

import argparse
import sys
import time
from pathlib import Path

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib

APP_NAMES = ("mandelbrot", "fractal")


def log(message):
    print(f"[drive_app] {message}", flush=True)


def is_showing(node):
    try:
        states = node.get_state_set()
        return states.contains(Atspi.StateType.SHOWING) and states.contains(Atspi.StateType.VISIBLE)
    except GLib.Error:
        return False


def children(node):
    try:
        count = node.get_child_count()
    except GLib.Error:
        return []
    result = []
    for index in range(count):
        try:
            child = node.get_child_at_index(index)
        except GLib.Error:
            continue
        if child is not None:
            result.append(child)
    return result


def walk(node, depth=0):
    yield node, depth
    for child in children(node):
        yield from walk(child, depth + 1)


def describe(node):
    try:
        name = node.get_name() or ""
        role = node.get_role_name() or ""
        description = node.get_description() or ""
    except GLib.Error:
        return "<gone>"
    text = f"[{role}] {name!r}"
    if description:
        text += f" desc={description!r}"
    if is_showing(node):
        text += " (showing)"
    if is_checked(node):
        text += " (checked)"
    actions = action_names(node)
    if actions:
        text += f" actions={actions}"
    return text


def action_names(node):
    try:
        action = node.get_action_iface()
        if action is None:
            return []
        # Not get_name(): the binding returns the accessible itself here, whose
        # get_name() is the accessible's name and takes no index.
        return [action.get_action_name(i) for i in range(action.get_n_actions())]
    except GLib.Error:
        return []


def is_checked(node):
    try:
        return node.get_state_set().contains(Atspi.StateType.CHECKED)
    except GLib.Error:
        return False


def is_sensitive(node):
    try:
        return node.get_state_set().contains(Atspi.StateType.SENSITIVE)
    except GLib.Error:
        return False


def find_app(timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        desktop = Atspi.get_desktop(0)
        for app in children(desktop):
            name = (app.get_name() or "").lower()
            if any(candidate in name for candidate in APP_NAMES):
                return app
        time.sleep(0.5)
    desktop = Atspi.get_desktop(0)
    names = [app.get_name() for app in children(desktop)]
    raise SystemExit(f"app not on the accessibility bus after {timeout}s; apps: {names}")


class Driver:
    def __init__(self, app, dump_dir):
        self.app = app
        self.dump_dir = Path(dump_dir)
        self.dump_dir.mkdir(parents=True, exist_ok=True)
        self.dumps = 0

    def dump(self, label):
        self.dumps += 1
        path = self.dump_dir / f"{self.dumps:02d}-{label}.txt"
        with path.open("w") as file:
            for node, depth in walk(self.app):
                file.write("  " * depth + describe(node) + "\n")
        log(f"accessible tree dumped to {path}")
        return path

    def find_all(self, predicate):
        return [node for node, _ in walk(self.app) if is_showing(node) and predicate(node)]

    def wait_for(self, label, predicate, timeout):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            found = self.find_all(predicate)
            if found:
                return found[0]
            time.sleep(0.5)
        self.dump(f"missing-{label}")
        raise SystemExit(f"timed out after {timeout}s waiting for {label}")

    def wait_for_any(self, labelled_predicates, timeout):
        """Wait for the first of several (label, predicate); return (label, node)."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            for label, predicate in labelled_predicates:
                found = self.find_all(predicate)
                if found:
                    return label, found[0]
            time.sleep(0.5)
        self.dump("missing-" + "-or-".join(label for label, _ in labelled_predicates))
        raise SystemExit(
            f"timed out after {timeout}s waiting for any of "
            f"{[label for label, _ in labelled_predicates]}"
        )

    def wait_gone(self, label, predicate, timeout):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if not self.find_all(predicate):
                return
            time.sleep(0.2)  # pacing: poll interval
        self.dump(f"still-showing-{label}")
        raise SystemExit(f"{label} is still showing after {timeout}s")

    def press(self, node, label):
        names = action_names(node)
        if not names:
            self.dump(f"no-action-{label}")
            raise SystemExit(f"{label}: {describe(node)} has no action")
        index = next(
            (i for i, name in enumerate(names) if name in ("click", "activate", "press", "toggle")),
            0,
        )
        log(f"pressing {label}: {describe(node)} via {names[index] if names else index!r}")
        node.get_action_iface().do_action(index)

    def fill(self, node, text, label, secret=False):
        editable = node.get_editable_text_iface()
        if editable is None:
            self.dump(f"not-editable-{label}")
            raise SystemExit(f"{label}: {describe(node)} is not editable")
        log(f"filling {label}: {describe(node)} with {'***' if secret else text!r}")
        editable.set_text_contents(text)


def named(*names, roles=None):
    wanted = {name.lower() for name in names}

    def predicate(node):
        try:
            name = (node.get_name() or "").lower().replace("_", "")
            description = (node.get_description() or "").lower()
            role = node.get_role_name()
        except GLib.Error:
            return False
        if roles and role not in roles:
            return False
        return name in wanted or description in wanted

    return predicate


def name_contains(text):
    wanted = text.lower()

    def predicate(node):
        try:
            return wanted in (node.get_name() or "").lower()
        except GLib.Error:
            return False

    return predicate


BUTTON = ("push button", "toggle button", "button")
CHECKABLE = ("switch", "toggle button", "check box")
TOP_LEVEL = ("frame", "window", "application")


def editable_in(driver, label_names):
    """The editable text widget of an entry row titled one of label_names.

    GTK names an EntryRow's inner text widget after the row title; fall back
    to the first editable inside a node with that name.
    """

    def predicate(node):
        return node.get_editable_text_iface() is not None and named(*label_names)(node)

    found = driver.find_all(predicate)
    if found:
        return found[0]
    for container in driver.find_all(named(*label_names)):
        for node, _ in walk(container):
            if node.get_editable_text_iface() is not None:
                return node
    return None


def wait_editable(driver, label_names, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        node = editable_in(driver, label_names)
        if node is not None:
            return node
        time.sleep(0.5)
    driver.dump("missing-entry-" + label_names[0].replace(" ", "-"))
    raise SystemExit(f"timed out waiting for the {label_names[0]!r} entry")


def becomes(condition, timeout=5):
    """Whether `condition()` comes true within `timeout` seconds."""
    deadline = time.monotonic() + timeout
    while not condition():
        if time.monotonic() >= deadline:
            return False
        time.sleep(0.2)  # pacing: poll interval
    return True


def nearest_button(node, name):
    """The showing button called `name` of the dialog or page that holds `node`.

    Other parts of the window can have a button of that name too, so look in
    the nearest ancestor of `node` that contains one, and stop before the
    top-level window.
    """
    is_wanted = named(name, roles=BUTTON)
    try:
        ancestor = node.get_parent()
        while ancestor is not None and ancestor.get_role_name() not in TOP_LEVEL:
            for candidate, _ in walk(ancestor):
                if is_wanted(candidate) and is_showing(candidate) and action_names(candidate):
                    return candidate
            ancestor = ancestor.get_parent()
    except GLib.Error:
        pass
    return None


def turn_auto_discovery_off(driver):
    """Turn Auto-Discovery off in the open Advanced dialog, and close it."""
    # The row's label carries the same name, comes first in the tree and has
    # actions of its own (clipboard.copy and so on), so go by the role too.
    is_switch = named("Auto-Discovery", roles=CHECKABLE)
    switch = driver.wait_for(
        "auto-discovery", lambda node: is_switch(node) and bool(action_names(node)), 10
    )
    if is_checked(switch):
        driver.press(switch, "Auto-Discovery")
        if not becomes(lambda: not is_checked(switch)):
            driver.dump("auto-discovery-still-on")
            raise SystemExit("could not turn auto-discovery off")

    # Not the main window's Close button: that one quits the app.
    close = nearest_button(switch, "Close")
    if close is None:
        driver.dump("missing-dialog-close")
        raise SystemExit("the Advanced dialog has no Close button")
    driver.press(close, "Close (Advanced dialog)")
    if not becomes(lambda: not is_showing(switch)):
        driver.dump("dialog-still-open")
        raise SystemExit("the Advanced dialog did not close")


def step_login(driver, args):
    driver.press(driver.wait_for("log-in", named("Log In", roles=BUTTON), 60), "Log In")

    # A homeserver URL (rather than a server name) is only accepted with
    # auto-discovery off: Advanced… -> Auto-Discovery.
    driver.press(driver.wait_for("advanced", named("Advanced…", roles=BUTTON), 30), "Advanced…")
    turn_auto_discovery_off(driver)

    entry = wait_editable(driver, ("Homeserver", "Homeserver URL"), 30)
    driver.fill(entry, args.homeserver, "homeserver")
    driver.press(driver.wait_for("next", named("Next", roles=BUTTON), 10), "Next")

    user_entry = wait_editable(driver, ("Matrix Username",), 60)
    driver.fill(user_entry, args.username, "username")
    password_entry = wait_editable(driver, ("Password",), 10)
    driver.fill(password_entry, args.password, "password", secret=True)
    # While the page transition runs, the homeserver page's Next is showing too
    # and comes first in the tree.
    submit = nearest_button(password_entry, "Next")
    if submit is None:
        driver.dump("missing-password-next")
        raise SystemExit("the password page has no Next button")
    driver.press(submit, "Next (password page)")
    finish_session_setup(driver, args)


def finish_session_setup(driver, args):
    """Go through the pages between the password and the main view.

    For a brand-new account: create the crypto identity, then account recovery,
    then acknowledge the recovery key, then the "Login Complete" page, whose
    "Start Chatting" button opens the main view. The app skips what is already
    done, so loop until the main view shows up.
    """
    last_pressed = "next"
    deadline = time.monotonic() + args.timeout
    while time.monotonic() < deadline:
        try:
            label, node = driver.wait_for_any(
                [
                    ("main-view", named(*args.done_names)),
                    ("set-up", named("Set Up", roles=BUTTON)),
                    ("done", named("Done", roles=BUTTON)),
                    ("start-chatting", named("Start Chatting", roles=BUTTON)),
                ],
                max(1, deadline - time.monotonic()),
            )
        except SystemExit as err:  # it has dumped the tree
            raise SystemExit(
                f"login did not reach the main view (last pressed: {last_pressed}): {err}"
            ) from None
        if label == "main-view":
            log(f"logged in: found {describe(node)}")
            return
        driver.press(node, label)
        last_pressed = label
        time.sleep(2)
    driver.dump("login-timeout")
    raise SystemExit(f"login did not reach the main view (last pressed: {last_pressed})")


def step_join_call(driver, args):
    driver.press(
        driver.wait_for("join-call-header", named("Join Call", roles=BUTTON), args.timeout),
        "Join Call (header)",
    )

    # The header button opens the prescreen, a box labelled "Join Call" that
    # holds its own "Join Call" button. Press that one, not the header's again.
    def prescreen_button(node):
        if not named("Join Call", roles=BUTTON)(node):
            return False
        parent = node.get_parent()
        while parent is not None:
            if parent.get_role_name() not in BUTTON and named("Join Call")(parent):
                return True
            parent = parent.get_parent()
        return False

    driver.press(
        driver.wait_for("join-call-prescreen", prescreen_button, args.timeout),
        "Join Call (prescreen)",
    )
    driver.wait_for("leave-call", named("Leave Call", roles=BUTTON), args.timeout)
    log("in the call: 'Leave Call' is showing")


def step_small_window(driver, args):
    to_small = named("Move to Small Window", roles=BUTTON)
    to_main = named("Back to Main Window", roles=BUTTON)

    def wait_gone(label, predicate):
        deadline = time.monotonic() + args.timeout
        while driver.find_all(predicate):
            if time.monotonic() > deadline:
                driver.dump(f"still-{label}")
                raise SystemExit(f"{label} is still showing after {args.timeout}s")
            time.sleep(0.5)

    def open_small_window():
        driver.press(driver.wait_for("to-small", to_small, args.timeout), "Move to Small Window")
        driver.wait_for("small-window", to_main, args.timeout)
        wait_gone("call-dialog", to_small)

    open_small_window()
    log("the call is in the small window")
    driver.press(driver.wait_for("to-main", to_main, args.timeout), "Back to Main Window")
    driver.wait_for("call-dialog", to_small, args.timeout)
    wait_gone("small-window", to_main)
    log("the call is back in the main window")

    open_small_window()
    # The main window has a Close button too: press the one of the window that
    # holds the way back.
    close = None
    for window in children(driver.app):
        nodes = [node for node, _ in walk(window) if is_showing(node)]
        if any(to_main(node) for node in nodes):
            close = next((n for n in nodes if named("Close", roles=BUTTON)(n)), None)
    if close is None:
        driver.dump("missing-small-window-close")
        raise SystemExit("the small window has no Close button")
    driver.press(close, "Close (small window)")
    wait_gone("small-window", to_main)
    # The call goes on, and the call bar offers both ways out.
    driver.wait_for("call-bar-leave", named("Leave Call", roles=BUTTON), args.timeout)
    driver.press(
        driver.wait_for("call-bar-return", named("Return to Call", roles=BUTTON), args.timeout),
        "Return to Call",
    )
    driver.wait_for("call-dialog", to_small, args.timeout)
    log("the call went on after closing the small window")


def step_leave_call(driver, args):
    driver.press(
        driver.wait_for("leave-call", named("Leave Call", roles=BUTTON), args.timeout), "Leave Call"
    )


def step_wait_name(driver, args):
    predicate = name_contains(args.name) if args.contains else named(args.name)
    node = driver.wait_for(args.name, predicate, args.timeout)
    log(f"found {describe(node)}")


def step_send_attachment(driver, args):
    """Confirm sending the file that the attachment dialog previews.

    The composer's own buttons are "Send Message" and "Send a File", so only
    the dialog has a "Send". It is insensitive until the preview is loaded.
    """
    send = named("Send", roles=BUTTON)
    driver.press(
        driver.wait_for("send", lambda node: send(node) and is_sensitive(node), args.timeout),
        "Send",
    )
    # The action returns before the click: wait for the dialog to close.
    driver.wait_gone("send", send, args.timeout)
    log("the attachment dialog is closed")


def window_hidden(driver, timeout=3):
    """Whether no top-level window is showing, giving it `timeout` to react."""
    deadline = time.monotonic() + timeout
    while any(is_showing(frame) for frame in children(driver.app)):
        if time.monotonic() >= deadline:
            return False
        time.sleep(0.2)  # pacing: poll interval
    return True


def step_press(driver, args):
    button = driver.wait_for(args.name, named(args.name, roles=BUTTON), args.timeout)
    driver.press(button, args.name)


def step_choose_room(driver, args):
    """Choose a room in the Share to Chat dialog, as Enter in its search does."""
    entry = wait_editable(driver, ("Search rooms",), args.timeout)
    driver.fill(entry, args.name, "room search")
    driver.press(entry, "room search")


def step_close_window(driver, args):
    """Close the main window; with run-in-background on it only hides.

    The window's own Close button sits more than 20 levels deep, in the header
    bar of the content pane, and a banner or a dialog can have one too. So each
    showing Close button is pressed in turn until the window is gone.

    GTK 4 names the window control `Close` on a real accessibility tree.
    Ctrl+W (bound to window.close in application.rs) is only the last resort:
    AT-SPI synthesizes keys through X11, so a compositor without X11 may
    ignore it.
    """
    is_close = named("Close", roles=BUTTON)
    for node in driver.find_all(lambda node: is_close(node) and bool(action_names(node))):
        if not is_showing(node):
            continue  # it went away with whatever the previous one closed
        driver.press(node, "Close")
        if window_hidden(driver):
            log("close-window: window hidden via the Close button")
            return
        log("close-window: that Close button did not hide the window")

    frame = next((frame for frame in children(driver.app) if is_showing(frame)), None)
    if frame is not None:
        try:
            frame.get_component_iface().grab_focus()
        except Exception as err:  # focus is best effort; the key may still land
            log(f"close-window: grab_focus failed: {err}")
        log("close-window: no Close button worked, sending Ctrl+W")
        # Keycodes: 37 = Control_L, 25 = w (X11 layout).
        for code, pressed in ((37, True), (25, True), (25, False), (37, False)):
            kind = Atspi.KeySynthType.PRESS if pressed else Atspi.KeySynthType.RELEASE
            Atspi.generate_keyboard_event(code, None, kind)
        if window_hidden(driver):
            log("close-window: window hidden via Ctrl+W")
            return
    driver.dump("missing-window-close")
    raise SystemExit("could not close the main window (no Close button or Ctrl+W hid it)")


def step_open_file(driver, args):
    """Press "Open File" of one file: every file message has such a button."""
    row = driver.wait_for(args.name, named(f"File: {args.name}"), args.timeout)
    is_open = named("Open File", roles=BUTTON)
    button = next(
        (
            node
            for node, _ in walk(row)
            if is_open(node) and is_showing(node) and action_names(node)
        ),
        None,
    )
    if button is None:
        driver.dump("missing-open-file-button")
        raise SystemExit(f"the message of {args.name} has no Open File button")
    driver.press(button, f"Open File ({args.name})")


def step_answer_warning(driver, args):
    open_anyway = named("Open Anyway", roles=BUTTON)
    button = driver.wait_for("open-anyway", open_anyway, args.timeout)
    if args.answer == "cancel":
        button = nearest_button(button, "Cancel")
        if button is None:
            driver.dump("missing-warning-cancel")
            raise SystemExit("the warning has no Cancel button")
    driver.press(button, args.answer)
    driver.wait_gone("warning", open_anyway, args.timeout)


def step_absent(driver, args):
    if driver.find_all(named(args.name)):
        driver.dump("unexpected")
        raise SystemExit(f"{args.name!r} is showing")


def step_choose_app(driver, args):
    """Choose the app called `name` in the chooser of the desktop portal.

    The chooser is a window of the portal's backend, not of Mandelbrot. Looks
    once, as the portal may as well open the default app without asking.
    """
    wanted = name_contains(args.name)
    for app in children(Atspi.get_desktop(0)):
        if "portal" not in (app.get_name() or "").lower():
            continue
        chooser = Driver(app, args.dump_dir)
        found = chooser.find_all(wanted)
        if not found:
            continue
        log(f"the portal shows an app chooser: {app.get_name()}")
        chooser.dump("app-chooser")
        # The app's name may also show outside the list, in a title for example.
        if not any(select_row(chooser, node) for node in found):
            chooser.dump("missing-app-row")
            raise SystemExit(f"the chooser has no row for {args.name!r}")
        confirm = chooser.wait_for(
            "chooser-confirm",
            lambda node: (
                named("Open", "Select", "Choose", roles=BUTTON)(node) and is_sensitive(node)
            ),
            args.timeout,
        )
        chooser.press(confirm, "confirm the app")
        return 0
    return 3


def step_open_notifications(driver, args):
    for name, roles in (
        ("Switch Accounts", BUTTON),
        ("Account Settings", BUTTON),
        ("Notifications", (*BUTTON, "page tab", "radio button")),
    ):
        is_wanted = named(name, roles=roles)
        node = driver.wait_for(
            name,
            lambda node: is_wanted(node) and bool(action_names(node)),
            args.timeout,
        )
        driver.press(node, name)


def choose_distributor(driver, name, timeout):
    """Choose `name` in the Distributor row; the only one is chosen already."""
    shows = name_contains(name)
    if becomes(lambda: bool(driver.find_all(shows))):
        return
    row = driver.wait_for("distributor-row", named("Distributor"), timeout)
    opener = next((node for node, _ in walk(row) if action_names(node)), row)
    driver.press(opener, "Distributor")
    if not select_row(driver, driver.wait_for("distributor", shows, timeout)):
        driver.dump("missing-distributor-row")
        raise SystemExit(f"the Distributor row has no {name!r}")


def step_push(driver, args):
    on = args.state == "on"
    # Off: the distributor and the gateway are locked while push is on.
    if on:
        choose_distributor(driver, args.distributor, args.timeout)
        entry = wait_editable(driver, ("Push Gateway URL",), args.timeout)
        driver.fill(entry, args.gateway, "push gateway")

    title = "Enable Push Notifications"
    row = driver.wait_for("push-row", named(title), args.timeout)

    # The row has no action of its own: the switch in it does.
    def switch():
        return next(
            (
                node
                for node, _ in walk(row)
                if "toggle" in action_names(node) and is_sensitive(node)
            ),
            None,
        )

    if not becomes(lambda: switch() is not None, args.timeout):
        driver.dump("push-switch-insensitive")
        raise SystemExit(f"the {title!r} switch stays insensitive")
    node = switch()
    if is_checked(node) == on:
        driver.dump("push-switch-state")
        raise SystemExit(f"push is already {args.state}")
    driver.press(node, title)
    if not becomes(lambda: is_checked(node) == on, args.timeout):
        driver.dump("push-switch-unchanged")
        raise SystemExit(f"push did not turn {args.state}")


def select_row(driver, node):
    """Select the list row that holds `node`; False if no row does.

    Only an action that activates is pressed: a label has actions of its own
    (clipboard.copy and so on), and pressing one selects nothing.
    """
    while node is not None and node.get_role_name() not in TOP_LEVEL:
        parent = node.get_parent()
        selection = parent.get_selection_iface() if parent is not None else None
        selected = selection is not None and selection.select_child(node.get_index_in_parent())
        if any(name in ("click", "activate", "press") for name in action_names(node)):
            driver.press(node, "app row")
            return True
        if selected:
            return True
        node = parent
    return False


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--dump-dir", required=True)
    parser.add_argument("--timeout", type=float, default=120)
    sub = parser.add_subparsers(dest="step", required=True)
    login = sub.add_parser("login")
    login.add_argument("--homeserver", required=True)
    login.add_argument("--username", required=True)
    login.add_argument("--password", required=True)
    login.add_argument(
        "--done-names",
        nargs="+",
        default=["Main Menu"],
        help="accessible names that mean the main view is up",
    )
    sub.add_parser("join-call")
    sub.add_parser("small-window")
    sub.add_parser("leave-call")
    wait_name = sub.add_parser("wait-name")
    wait_name.add_argument("name")
    wait_name.add_argument(
        "--contains",
        action="store_true",
        help="match the text anywhere in the accessible name, not the whole name",
    )
    sub.add_parser("send-attachment")
    press = sub.add_parser("press")
    press.add_argument("name")
    choose_room = sub.add_parser("choose-room")
    choose_room.add_argument("name")
    sub.add_parser("close-window")
    open_file = sub.add_parser("open-file")
    open_file.add_argument("name")
    answer_warning = sub.add_parser("answer-warning")
    answer_warning.add_argument("answer", choices=("cancel", "open"))
    absent = sub.add_parser("absent")
    absent.add_argument("name")
    sub.add_parser("open-notifications")
    push = sub.add_parser("push")
    push.add_argument("state", choices=("on", "off"))
    push.add_argument("--distributor", default="")
    push.add_argument("--gateway", default="")
    choose_app = sub.add_parser("choose-app")
    choose_app.add_argument("name")
    sub.add_parser("dump")
    args = parser.parse_args()

    Atspi.init()
    driver = Driver(find_app(60), args.dump_dir)
    log(f"attached to {describe(driver.app)}")
    if args.step == "login":
        step_login(driver, args)
    elif args.step == "join-call":
        step_join_call(driver, args)
    elif args.step == "small-window":
        step_small_window(driver, args)
    elif args.step == "leave-call":
        step_leave_call(driver, args)
    elif args.step == "wait-name":
        step_wait_name(driver, args)
    elif args.step == "send-attachment":
        step_send_attachment(driver, args)
    elif args.step == "press":
        step_press(driver, args)
    elif args.step == "choose-room":
        step_choose_room(driver, args)
    elif args.step == "close-window":
        step_close_window(driver, args)
    elif args.step == "open-file":
        step_open_file(driver, args)
    elif args.step == "answer-warning":
        step_answer_warning(driver, args)
    elif args.step == "absent":
        step_absent(driver, args)
    elif args.step == "open-notifications":
        step_open_notifications(driver, args)
    elif args.step == "push":
        step_push(driver, args)
    elif args.step == "choose-app":
        return step_choose_app(driver, args)
    elif args.step == "dump":
        driver.dump("requested")
    return 0


if __name__ == "__main__":
    sys.exit(main())
