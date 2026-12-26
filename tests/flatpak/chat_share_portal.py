#!/usr/bin/env python3
"""Share to Chat's hand-over between real Flatpak sandboxes (#3279).

Stand-ins for Letters, Tables, Decks, Lifafa and Mandelbrot are installed
under the real app ids, with the runtime and permissions of the real manifests.
The senders make the calls of suite-common/src/chat_share.rs; the receiver takes
Mandelbrot's `share-file` action. None of the real apps' code runs here.

Run it under `dbus-run-session`, with flatpak, xdg-document-portal (FUSE) and
XDG_RUNTIME_DIR=/run/user/$UID. It fails, never skips, when one is missing.
This one file is the host's driver and, inside a sandbox, each stand-in.
"""

import base64
import json
import os
import queue
import shutil
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]

LETTERS = "org.tunaos.letters"
TABLES = "org.tunaos.tables"
DECKS = "org.tunaos.decks"
LIFAFA = "org.tunaos.lifafa"
MANDELBROT = "org.tunaos.mandelbrot"
MANIFESTS = {
    LETTERS: "flatpak/org.tunaos.letters.json",
    TABLES: "flatpak/org.tunaos.tables.json",
    DECKS: "flatpak/org.tunaos.decks.json",
    LIFAFA: "lifafa/co.hyprlab.Hylki.yml",
    MANDELBROT: "mandelbrot/org.tunaos.mandelbrot.json",
}
SENDERS = (LETTERS, TABLES, DECKS, LIFAFA)
COMMAND = "chat-share-stand-in"
TIMEOUT = 60


def manifest(app):
    """The runtime version and finish-args of `app`'s real manifest."""
    path = REPO_ROOT / MANIFESTS[app]
    text = path.read_text()
    if path.suffix == ".json":
        data = json.loads(text)
        return data["runtime-version"], data["finish-args"]
    # Lifafa's is YAML. Read its two plain keys without PyYAML.
    version, args, listing = None, [], False
    for line in text.splitlines():
        words = line.split()
        if not words or words[0].startswith("#"):
            continue
        if not line.startswith(" "):
            listing = words[0] == "finish-args:"
            if words[0] == "runtime-version:":
                version = words[1].strip("'\"")
        elif listing and words[0] == "-":
            args.append(words[1])
    if not version or not args:
        raise ValueError(f"{path}: no runtime-version or finish-args")
    return version, args


# --- Inside a sandbox ---------------------------------------------------------

def say(**message):
    print(json.dumps(message), flush=True)


def send(content):
    """Write a copy where the real app does, grant it, call `share-file`."""
    from gi.repository import Gio, GLib

    app = os.environ["FLATPAK_ID"]
    if app == LIFAFA:  # lifafa/src/desktop/chat_share.rs, session_base
        base = Path(os.environ["XDG_RUNTIME_DIR"], "app", app, "hylki-chat-share")
    else:  # suite_common::chat_share::staging_dir
        base = Path(GLib.get_user_cache_dir())
    base.mkdir(parents=True, exist_ok=True)
    name = "Q3 plan.odt"
    original = Path(tempfile.mkdtemp(prefix="office-chat-", dir=base), name)
    original.write_text(content)

    # grant_args and granted_path
    fds = Gio.UnixFDList()
    fd = os.open(original, os.O_PATH)
    index = fds.append(fd)
    os.close(fd)
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    reply, _ = bus.call_with_unix_fd_list_sync(
        "org.freedesktop.portal.Documents", "/org/freedesktop/portal/documents",
        "org.freedesktop.portal.Documents", "AddFull",
        GLib.Variant("(ahusas)", ([index], 0, MANDELBROT, ["read"])),
        None, Gio.DBusCallFlags.NONE, 30000, fds, None)
    ids, extra = reply.unpack()
    mountpoint = bytes(extra["mountpoint"]).rstrip(b"\0").decode()
    granted = str(Path(mountpoint, ids[0], name))

    # activate_args
    parameter = GLib.Variant("(ss)", (granted, ""))
    bus.call_sync(
        MANDELBROT, "/org/tunaos/mandelbrot", "org.freedesktop.Application", "ActivateAction",
        GLib.Variant("(sava{sv})", ("share-file", [parameter], {})),
        None, Gio.DBusCallFlags.NONE, 5000, None)
    say(original=str(original), granted=granted)


def watch():
    """Report Mandelbrot coming and going, as enable_while_running sees it."""
    from gi.repository import Gio, GLib

    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    Gio.bus_watch_name_on_connection(
        bus, MANDELBROT, Gio.BusNameWatcherFlags.NONE,
        lambda *_: say(running=True), lambda *_: say(running=False))
    GLib.MainLoop().run()


def receive():
    """Own Mandelbrot's name and read what `share-file` is handed."""
    from gi.repository import Gio, GLib

    interface = Gio.DBusNodeInfo.new_for_xml(
        '<node><interface name="org.freedesktop.Application">'
        '<method name="ActivateAction"><arg type="s" direction="in"/>'
        '<arg type="av" direction="in"/><arg type="a{sv}" direction="in"/>'
        "</method></interface></node>").interfaces[0]
    loop = GLib.MainLoop()

    def called(_bus, _sender, _path, _interface, _method, parameters, invocation):
        action, values, _data = parameters.unpack()
        path, room = values[0]
        try:
            say(action=action, path=path, room=room,
                content=base64.b64encode(Path(path).read_bytes()).decode())
        except OSError as e:
            say(action=action, path=path, error=str(e))
        invocation.return_value(None)

    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    bus.register_object("/org/tunaos/mandelbrot", interface, called, None, None)
    Gio.bus_own_name_on_connection(
        bus, MANDELBROT, Gio.BusNameOwnerFlags.NONE,
        lambda *_: say(ready=True), lambda *_: loop.quit())
    # The driver stops the receiver by closing its input.
    GLib.io_add_watch(0, GLib.PRIORITY_DEFAULT, GLib.IOCondition.HUP | GLib.IOCondition.IN,
                      lambda *_: loop.quit() if not os.read(0, 1024) else True)
    loop.run()


def probe(path):
    """Can this sandbox read `path`?"""
    try:
        Path(path).read_bytes()
        say(readable=True)
    except OSError as e:
        say(readable=False, error=str(e))


# --- On the host --------------------------------------------------------------

def flatpak(*args):
    subprocess.run(["flatpak", *args], check=True, timeout=600)


def install(work):
    repo = work / "repo"
    for app in MANIFESTS:
        version, finish_args = manifest(app)
        build = work / app
        # The Platform is also the "SDK": nothing is compiled.
        flatpak("build-init", str(build), app, "org.gnome.Platform", "org.gnome.Platform", version)
        binary = build / "files" / "bin" / COMMAND
        binary.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(__file__, binary)
        binary.chmod(0o755)
        flatpak("build-finish", str(build), f"--command={COMMAND}", *finish_args)
        flatpak("build-export", str(repo), str(build))
    flatpak("remote-add", "--user", "--no-gpg-verify", "--if-not-exists", "chat-share", str(repo))
    for app in MANIFESTS:
        flatpak("install", "--user", "--noninteractive", "--reinstall", "chat-share", app)


class StandIn:
    """A running stand-in, and the lines of JSON it says."""

    def __init__(self, app, *args):
        self.name = " ".join([app, *args[:1]])
        self.process = subprocess.Popen(["flatpak", "run", app, *args], text=True,
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.lines = queue.Queue()
        threading.Thread(target=lambda: [self.lines.put(line) for line in self.process.stdout],
                         daemon=True).start()

    def hear(self):
        try:
            return json.loads(self.lines.get(timeout=TIMEOUT))
        except queue.Empty:
            raise AssertionError(f"{self.name}: nothing said (exit {self.process.poll()})")

    def stop(self):
        self.process.stdin.close()
        self.process.wait(timeout=TIMEOUT)


def run(app, *args):
    """A stand-in that says one thing and ends."""
    done = subprocess.run(["flatpak", "run", app, *args], text=True, timeout=TIMEOUT,
                          stdout=subprocess.PIPE, check=True)
    return json.loads(done.stdout.splitlines()[-1])


def expect(what, ok, detail=""):
    if not ok:
        raise AssertionError(f"FAILED: {what} {detail}")
    print(f"ok: {what}", flush=True)


def drive():
    want = f"/run/user/{os.getuid()}"
    # A sandbox always sees its runtime directory there, so a path from a
    # portal mounted anywhere else would not exist inside it.
    expect(f"XDG_RUNTIME_DIR is {want}", os.environ.get("XDG_RUNTIME_DIR") == want)
    # Starts the portal, or fails here.
    subprocess.run(["gdbus", "call", "--session", "--timeout", "30",
                    "--dest", "org.freedesktop.portal.Documents",
                    "--object-path", "/org/freedesktop/portal/documents",
                    "--method", "org.freedesktop.portal.Documents.GetMountPoint"], check=True)
    with tempfile.TemporaryDirectory() as work:
        install(Path(work))

    receiver = StandIn(MANDELBROT, "receive")
    expect("the receiver owns its name", receiver.hear() == {"ready": True})
    watchers = {app: StandIn(app, "watch") for app in SENDERS}
    for app, watcher in watchers.items():
        expect(f"{app} sees Mandelbrot running", watcher.hear() == {"running": True})

    for app in SENDERS:
        content = f"sent by {app}\n"
        sent = run(app, "send", content)
        got = receiver.hear()
        expect(f"{app}: share-file arrives with the portal path",
               (got["action"], got["path"], got.get("room")) == ("share-file", sent["granted"], ""),
               got)
        expect(f"{app}: the receiver reads the sent bytes",
               base64.b64decode(got.get("content", "")) == content.encode(), got)
        # The negative control means nothing unless the file is still there.
        expect(f"{app}: the staged copy exists", Path(sent["original"]).is_file(), sent)
        seen = run(MANDELBROT, "probe", sent["original"])
        expect(f"{app}: the receiver cannot read the staged copy", seen["readable"] is False, seen)

    receiver.stop()
    for app, watcher in watchers.items():
        expect(f"{app} sees Mandelbrot gone", watcher.hear() == {"running": False})
        # `watch` never ends by itself.
        subprocess.run(["flatpak", "kill", app], check=False, timeout=TIMEOUT)


if __name__ == "__main__":
    role, args = (sys.argv[1], sys.argv[2:]) if sys.argv[1:] else (None, [])
    if role == "--runtimes":
        print("\n".join(sorted({f"org.gnome.Platform//{manifest(app)[0]}" for app in MANIFESTS})))
    else:
        {None: drive, "send": send, "watch": watch, "receive": receive, "probe": probe}[role](*args)
