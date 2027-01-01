# GNOME Files (Nautilus) extension that adds "Share in Mandelbrot" to the
# right-click menu. Mandelbrot asks which room before anything is sent.
#
# It needs the nautilus-python bindings. A native install puts it in place; for
# the Flatpak, copy it to ~/.local/share/nautilus-python/extensions/ and run
# `nautilus -q`.
#
# SPDX-License-Identifier: GPL-3.0-or-later

from gi.repository import Gio, GLib, GObject, Nautilus

APP_IDS = ("org.tunaos.mandelbrot", "org.tunaos.mandelbrot.Devel")


def _launch(uris):
    # Launching by desktop ID lets GLib give a Flatpak access to the files.
    for app_id in APP_IDS:
        try:
            info = Gio.DesktopAppInfo.new(app_id + ".desktop")
            if info is not None:
                info.launch_uris(uris, None)
                return
        except (TypeError, GLib.Error) as error:  # TypeError: not installed
            print("Mandelbrot: could not launch", app_id, error)


class MandelbrotMenuProvider(GObject.GObject, Nautilus.MenuProvider):
    def get_file_items(self, *args):
        files = args[-1]
        # Only regular files with a local path can be sent.
        paths = [None if f.is_directory() else f.get_location().get_path() for f in files]
        if not paths or not all(paths):
            return []
        uris = [Gio.File.new_for_path(path).get_uri() for path in paths]
        item = Nautilus.MenuItem(name="MandelbrotMenuProvider::share", label="Share in Mandelbrot")
        item.connect("activate", lambda _item: _launch(uris))
        return [item]
