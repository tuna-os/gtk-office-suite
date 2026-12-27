#!/usr/bin/env python3
"""Sharing from Files in Mandelbrot (#3289): the menu entry and the desktop file."""
import configparser
import os
import runpy
import sys
import unittest
from unittest import mock

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXTENSION = os.path.join(ROOT, "mandelbrot/data/nautilus/mandelbrot-nautilus.py")
DESKTOP = os.path.join(ROOT, "mandelbrot/data/org.tunaos.mandelbrot.desktop.in.in")


def file(path, directory=False):
    info = mock.Mock()
    info.is_directory.return_value = directory
    info.get_location.return_value.get_path.return_value = path
    return info


class FilesShare(unittest.TestCase):
    def setUp(self):
        self.gi = mock.MagicMock()
        self.gi.GObject.GObject = type("GObject", (), {})
        self.gi.Nautilus.MenuProvider = type("MenuProvider", (), {})
        self.gi.Gio.File.new_for_path.side_effect = lambda p: mock.Mock(get_uri=lambda: "file://" + p)
        with mock.patch.dict(sys.modules, {"gi": mock.Mock(), "gi.repository": self.gi}):
            self.provider = runpy.run_path(EXTENSION)["MandelbrotMenuProvider"]()

    def test_the_entry_launches_mandelbrot_with_all_the_files(self):
        [item] = self.provider.get_file_items([file("/a.pdf"), file("/b.png")])
        item.connect.call_args.args[1](item)
        self.gi.Gio.DesktopAppInfo.new.assert_called_once_with("org.tunaos.mandelbrot.desktop")
        launch = self.gi.Gio.DesktopAppInfo.new.return_value.launch_uris
        launch.assert_called_once_with(["file:///a.pdf", "file:///b.png"], None)

    def test_no_entry_unless_every_selected_item_is_a_local_file(self):
        for selection in ([], [file("/dir", directory=True)], [file("/a.pdf"), file(None)]):
            self.assertEqual(self.provider.get_file_items(selection), [])

    def test_mandelbrot_is_not_offered_for_documents_or_images(self):
        parser = configparser.ConfigParser(interpolation=None)
        parser.optionxform = str
        parser.read(DESKTOP, encoding="utf-8")
        self.assertEqual(parser["Desktop Entry"]["MimeType"], "x-scheme-handler/matrix;")


if __name__ == "__main__":
    unittest.main()
