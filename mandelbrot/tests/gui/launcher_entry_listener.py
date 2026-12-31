#!/usr/bin/env python3
"""Record what Mandelbrot tells docks, received the way a dock receives it.

Used by tests/e2e/run-gui-launcher-entry.sh. It subscribes on the session bus
to the `com.canonical.Unity.LauncherEntry` `Update` broadcast, and prints one
JSON object per signal that names the given application: its rank (`seq`), when
it came in (`time`, milliseconds since the epoch, to compare with other logs, and
`monotonic`, milliseconds on a clock that is never set, to measure durations)
and its properties. The first line, `seq` 0, is printed once the bus has
registered the subscription.

Usage: launcher_entry_listener.py <application ID>
"""

import json
import sys
import time

from gi.repository import Gio, GLib

INTERFACE = "com.canonical.Unity.LauncherEntry"


def main():
    app_uri = f"application://{sys.argv[1]}.desktop"
    seq = 0

    def record(properties):
        nonlocal seq
        clocks = {
            "time": time.time_ns() // 1_000_000,
            "monotonic": time.monotonic_ns() // 1_000_000,
        }
        print(json.dumps({"seq": seq, **clocks, **properties}), flush=True)
        seq += 1

    def on_update(_bus, _sender, _path, _interface, _signal, parameters):
        uri, properties = parameters.unpack()
        if uri == app_uri:
            record(properties)

    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    bus.signal_subscribe(None, INTERFACE, "Update", None, None, Gio.DBusSignalFlags.NONE, on_update)
    # The bus handles messages in order: once it answers this call, it has the
    # subscription too.
    bus.call_sync(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "GetId",
        None,
        None,
        Gio.DBusCallFlags.NONE,
        -1,
        None,
    )
    record({"listening": True})

    GLib.MainLoop().run()


if __name__ == "__main__":
    main()
