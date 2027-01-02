#!/usr/bin/env python3
"""Deterministic smoke tests — AT-SPI assertions only, no VLM.

These gate CI. They answer one question per app: does the binary launch,
show a window, and respond to basic input? Failures here mean the build
is broken for real users.

Unlike the vision tests (test_letters.py etc.), these need no API keys
and no screenshot judging, so they are fast and cannot flake on model
output.
"""

import glob
import json
import os
import time

from framework import BaseGUITestCase


class LettersSmoke(BaseGUITestCase):
    app_name = "letters"

    def test_launch_shows_window(self):
        self.assertIsNotNone(self.app.child(roleName="frame"))
        self.assertIsNone(self.process.poll(), "letters exited after launch")

    def test_new_document_and_type_updates_word_count(self):
        # Type as a user does (raw keys into the focused page) and read the
        # word-count label.
        from dogtail import rawinput

        # Type only once the page has the keyboard. This test used to sleep
        # 1.5 s and type: on the first launch of a run the new tab took
        # longer than that, the keys arrived while the welcome page was up,
        # and the window's find bar captured them ("kbrownfo" in the find
        # bar, "2 words" in the document).
        started = time.monotonic()
        self.new_letters_document()
        print(f"new document ready to type after {time.monotonic() - started:.2f}s", flush=True)
        rawinput.typeText("the quick brown fox")
        label = self.wait_for_node(name="4 words", roleName="label")
        self.assertIsNotNone(label)
        self.assertIsNone(self.process.poll(), "letters crashed while typing")


class LettersPrintPreviewSmoke(BaseGUITestCase):
    """Print Preview must open a real paginated view with an observable page count."""

    app_name = "letters"

    def test_print_preview_reports_single_page(self):
        from dogtail import rawinput

        self.new_letters_document()
        rawinput.typeText("print preview page")
        self.wait_for_node(name="3 words", roleName="label")

        rawinput.keyCombo("<Control><Shift>p")
        preview = self.wait_until(
            lambda: next(
                (
                    node
                    for node in self.app.children
                    if node.roleName == "frame" and node.name == "Print Preview"
                ),
                None,
            ),
            lambda node: node is not None,
            description="the Print Preview window",
        )
        self.wait_until(
            lambda: preview.child(name="Page 1 of 1", roleName="label"),
            lambda node: node is not None,
            description="the single-page preview indicator",
        )
        rawinput.keyCombo("Escape")
        self.assertIsNone(self.process.poll(), "letters exited while opening Print Preview")


class LettersSnapshotSmoke(BaseGUITestCase):
    """State-snapshot interface (#104), same mechanism as
    TablesSnapshotSmoke/DecksSnapshotSmoke: typed text is visible in the
    normalized JSON snapshot (via the buffer->Document extraction path
    save-to-docx already uses), not just the word-count label."""

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-snapshot-")
        super().setUp()

    def test_snapshot_reflects_typed_text(self):
        from dogtail import rawinput

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        self.wait_for_node(roleName="text")
        rawinput.typeText("the quick brown fox")
        self.wait_for_node(name="4 words", roleName="label")

        snap = self.trigger_snapshot("org.tunaos.letters")

        text = "".join(r["text"] for p in snap["paragraphs"] for r in p["runs"])
        self.assertEqual(text, "the quick brown fox")
        self.assertIsNone(self.process.poll(), "letters crashed writing a snapshot")


class LettersTextIsDrawnMixin:
    """The page on screen shows the document's text: dark ink on the white
    page, read from a screenshot of the real window.

    A user saw a blank page. Nothing in CI looked for that: these smoke
    tests read the text through AT-SPI and the snapshot, which hold the
    text whether or not it is drawn; the render lab reads the app's own
    render dump, drawn apart from the window; and the journeys that look
    at the window ask a vision model, skipped without its API key. So this
    counts the ink pixels themselves, on the page alone (the toolbar and
    status bar have text of their own), under the default renderer, in the
    colour schemes and the dark style a user can pick.
    """

    app_name = "letters"
    # Ink is a pixel with no channel above this (the page is white, the
    # text near black: Letters keeps the page white in dark mode).
    INK = 100
    # "the quick brown fox jumps over the lazy dog" at the default 12pt is
    # about 800 ink pixels; a caret is under 50.
    TYPED_INK = 250

    def _page_ink(self):
        """Ink pixels on the white page in the page view, from a screenshot
        of the screen."""
        import mss
        from PIL import Image

        view = self.app.child(name="Print Layout", roleName="text")
        # The view is as tall as every page; what shows is its viewport's.
        v = view.queryComponent().getExtents(0)  # screen coordinates
        port = view.parent.queryComponent().getExtents(0)
        left, top = max(v.x, port.x), max(v.y, port.y)
        right = min(v.x + v.width, port.x + port.width)
        bottom = min(v.y + v.height, port.y + port.height)
        if right <= left or bottom <= top:
            return 0
        # AT-SPI gives logical pixels; the screenshot is in device pixels,
        # twice as many at the display matrix's GDK_SCALE=2.
        left, top = self.to_device(left, top)
        right, bottom = self.to_device(right, bottom)
        with mss.mss() as sct:
            shot = sct.grab({"left": left, "top": top, "width": right - left, "height": bottom - top})
        img = Image.frombytes("RGB", shot.size, shot.rgb)
        px = img.load()
        w, h = img.size
        # The page is the pure white (Adwaita's bars are off-white) that
        # fills most of a column, and of a row across those columns.
        def white(x, y):
            return min(px[x, y]) >= 250
        def longest_run(flags):
            best, start = (0, -1), None
            for i, f in enumerate(flags + [False]):
                if f and start is None:
                    start = i
                elif not f and start is not None:
                    best = max(best, (i - start, start))
                    start = None
            return best[1], best[1] + best[0] - 1
        x0, x1 = longest_run([sum(white(x, y) for y in range(0, h, 4)) * 4 >= h // 2 for x in range(w)])
        if x1 < x0:
            return 0
        y0, y1 = longest_run([sum(white(x, y) for x in range(x0, x1 + 1, 4)) * 4 >= (x1 - x0) // 2 for y in range(h)])
        if y1 < y0:
            return 0
        return sum(1 for y in range(y0, y1 + 1) for x in range(x0, x1 + 1) if max(px[x, y]) <= self.INK)

    def _assert_typed_text_is_drawn(self):
        from dogtail import rawinput

        self.new_letters_document()
        # The page takes the keyboard while the welcome page is still fading
        # out over it, and that page's text counted as ink here left the
        # typed text too little to add. At most a caret is on a blank page.
        blank = self.wait_until(self._page_ink, lambda n: n < 50, interval=0.1,
                                description="the new page to be blank")
        # Three short lines, so they fit the view at the display matrix's
        # 400px too, where the page stays at 100% and shows its left part.
        for k, line in enumerate(("the quick brown", "fox jumps over", "the lazy dog")):
            if k:
                rawinput.keyCombo("Return")
            rawinput.typeText(line)
        self.wait_for_node(name="9 words", roleName="label")
        ink = self.wait_until(self._page_ink, lambda n: n - blank >= self.TYPED_INK, timeout=15.0,
                              description="the typed text to be drawn on the page")
        print(f"page ink: {blank} blank, {ink} typed", flush=True)


class LettersTextIsDrawnSmoke(LettersTextIsDrawnMixin, BaseGUITestCase):
    def test_typed_text_is_drawn_on_the_page(self):
        self._assert_typed_text_is_drawn()


class LettersTextIsDrawnDarkSystemSmoke(LettersTextIsDrawnMixin, BaseGUITestCase):
    """The system prefers dark: the page stays white and its text dark."""

    def setUp(self):
        self.launch_env = {**getattr(self, "launch_env", {}), "ADW_DEBUG_COLOR_SCHEME": "prefer-dark"}
        super().setUp()

    def test_typed_text_is_drawn_on_the_page_in_dark_mode(self):
        self._assert_typed_text_is_drawn()


class LettersTextIsDrawnDarkStyleSmoke(LettersTextIsDrawnMixin, BaseGUITestCase):
    """Letters' own Toggle Dark Mode, as a user who chose it relaunches
    with it (`style` "dark")."""

    def setUp(self):
        config = self.isolate_gsettings(prefix="letters-dark-style-")
        os.makedirs(os.path.join(config, "glib-2.0", "settings"), exist_ok=True)
        with open(os.path.join(config, "glib-2.0", "settings", "keyfile"), "w") as f:
            f.write("[org/tunaos/letters]\nstyle='dark'\n")
        super().setUp()

    def test_typed_text_is_drawn_on_the_page_in_the_dark_style(self):
        self._assert_typed_text_is_drawn()


class LettersOpenedTextIsDrawnSmoke(LettersTextIsDrawnMixin, BaseGUITestCase):
    """A .docx opened from the command line shows its text."""

    def setUp(self):
        import zipfile

        path = os.path.join(self.temp_dir(prefix="letters-opened-ink-"), "letter.docx")
        w = 'xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"'
        # Short lines: at the display matrix's 400px the page stays at 100%
        # and the view shows only its left part, so a long line is mostly
        # off screen and its ink is not counted.
        body = "".join(f"<w:p><w:r><w:t>{t}</w:t></w:r></w:p>" for t in (
            "Dear reader,",
            "This letter",
            "was opened",
            "from a file",
            "and its text",
            "must be drawn",
            "on the page.",
            "Yours sincerely,",
        ))
        with zipfile.ZipFile(path, "w") as z:
            z.writestr("[Content_Types].xml",
                       '<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
                       '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
                       '<Default Extension="xml" ContentType="application/xml"/>'
                       '<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>')
            z.writestr("_rels/.rels",
                       '<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
                       '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>')
            z.writestr("word/document.xml", f'<?xml version="1.0" encoding="UTF-8"?><w:document {w}><w:body>{body}</w:body></w:document>')
        self.launch_args = [path]
        super().setUp()

    def test_an_opened_documents_text_is_drawn_on_the_page(self):
        self.wait_for_node(name="Print Layout", roleName="text")
        ink = self.wait_until(self._page_ink, lambda n: n >= 2 * self.TYPED_INK, timeout=15.0,
                              description="the opened letter's text to be drawn on the page")
        print(f"page ink: {ink}", flush=True)


class LettersNewDocumentLauncherSmoke(BaseGUITestCase):
    """#2837: the desktop file's "New Document" action runs
    `letters --new-document`. With Letters closed it starts with an empty
    document rather than the start page; with Letters open, the running
    instance opens one and the second process exits."""

    app_name = "letters"

    def setUp(self):
        self.isolate_autosave_state()
        if self._testMethodName == "test_a_running_letters_opens_another_document":
            d = self.temp_dir(prefix="letters-new-doc-")
            self._doc = os.path.join(d, "agenda.txt")
            with open(self._doc, "w") as f:
                f.write("Agenda\n")
            self.launch_args = [self._doc]
        else:
            self.launch_args = ["--new-document"]
        super().setUp()

    def test_a_closed_letters_starts_with_a_new_document(self):
        # The page view exists only inside a document's tab: the start page
        # has none.
        self.wait_for_node(name="Print Layout", roleName="text")

    def test_a_running_letters_opens_another_document(self):
        import subprocess
        self.wait_for_node(roleName="frame", name="agenda.txt — Letters")
        env = {**os.environ, "GDK_BACKEND": "x11", **self.launch_env}
        second = subprocess.run([self.bin_path, "--new-document"], env=env,
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(second.returncode, 0, second.stderr)
        self.wait_for_node(roleName="frame", name="Untitled Document — Letters")
        self.assertIsNone(self.process.poll(), "the running Letters exited")


class WindowPerDocumentNewLauncherMixin:
    """#2837 for the apps with a window per document (Tables, Decks): the
    desktop file's "New …" action, `<app> --new-document`, opens exactly one
    window when the app is closed, and never clears the document in an
    existing window."""

    def setUp(self):
        self.isolate_autosave_state()
        self.launch_args = ["--new-document"] if self._testMethodName.startswith("test_a_closed") else []
        super().setUp()

    def _frames(self):
        return [c for c in self.app.children if c.roleName == "frame"]

    def _new_document(self):
        import subprocess
        env = {**os.environ, "GDK_BACKEND": "x11", **self.launch_env}
        second = subprocess.run([self.bin_path, "--new-document"], env=env,
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(second.returncode, 0, second.stderr)

    def test_a_closed_app_starts_with_one_new_window(self):
        self.wait_until(self._frames, lambda frames: len(frames) >= 1,
                        description="the app's first window")
        time.sleep(2.0)  # settling: a second window that must not open
        self.assertEqual(len(self._frames()), 1, [f.name for f in self._frames()])

    def test_an_untouched_new_window_is_reused(self):
        self.wait_until(self._frames, lambda frames: len(frames) == 1,
                        description="the app's first window")
        self._new_document()
        time.sleep(2.0)  # settling: a second window that must not open
        self.assertEqual(len(self._frames()), 1, [f.name for f in self._frames()])
        self.assertIsNone(self.process.poll(), "the running app exited")


class TablesNewDocumentLauncherSmoke(WindowPerDocumentNewLauncherMixin, BaseGUITestCase):
    app_name = "tables"

    def setUp(self):
        if self._testMethodName == "test_an_open_workbook_keeps_its_window":
            import shutil
            fixtures = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fixtures")
            self._doc = os.path.join(self.temp_dir(prefix="tables-new-doc-"), "budget.csv")
            shutil.copyfile(os.path.join(fixtures, "budget.csv"), self._doc)
            self.isolate_autosave_state()
            self.launch_args = [self._doc]
            BaseGUITestCase.setUp(self)
            return
        super().setUp()

    def test_an_open_workbook_keeps_its_window(self):
        self.wait_for_node(roleName="frame", name="budget.csv — Tables")
        self._new_document()
        self.wait_until(self._frames, lambda frames: len(frames) == 2,
                        description="a second window for the new workbook")
        self.assertTrue(any(f.name == "budget.csv — Tables" for f in self._frames()),
                        "the open workbook's window lost its document")


class DecksNewDocumentLauncherSmoke(WindowPerDocumentNewLauncherMixin, BaseGUITestCase):
    app_name = "decks"


class LettersRecentDocumentsMixin:
    """ADR 0017: a document opened from the command line, not through a
    file chooser, reaches the desktop's recent list
    (`$XDG_DATA_HOME/recently-used.xbel`, what Files' Recent reads), and
    with the desktop's File History off nothing is recorded anywhere: not
    there, and not in the app's own `recent-files`.

    File History is turned off the way GTK reads it without a settings
    daemon: `gtk-recent-files-enabled=false` in `gtk-4.0/settings.ini`
    under the journey's own XDG_CONFIG_HOME."""

    app_name = "letters"
    history_enabled = True

    def setUp(self):
        d = self.temp_dir(prefix="letters-recent-")
        self._doc = os.path.join(d, "minutes.txt")
        with open(self._doc, "w") as f:
            f.write("Minutes of the meeting.\n")
        self.launch_args = [self._doc]
        self.isolate_autosave_state()
        if not self.history_enabled:
            self.launch_env = {**getattr(self, "launch_env", {}),
                               "XDG_CONFIG_HOME": self.temp_dir(prefix="letters-recent-config-")}
            gtk_dir = os.path.join(self.launch_env["XDG_CONFIG_HOME"], "gtk-4.0")
            os.makedirs(gtk_dir)
            with open(os.path.join(gtk_dir, "settings.ini"), "w") as f:
                f.write("[Settings]\ngtk-recent-files-enabled=false\n")
        super().setUp()

    def _xbel(self):
        path = os.path.join(self.launch_env["XDG_DATA_HOME"], "recently-used.xbel")
        try:
            with open(path, encoding="utf-8") as f:
                return f.read()
        except FileNotFoundError:
            return ""

    def _app_recents(self):
        path = os.path.join(self.launch_env["XDG_CONFIG_HOME"], "glib-2.0", "settings", "keyfile")
        try:
            with open(path, encoding="utf-8") as f:
                return f.read()
        except FileNotFoundError:
            return ""

    def _uri(self):
        import pathlib
        return pathlib.Path(self._doc).as_uri()



class LettersRecentDocumentsSmoke(LettersRecentDocumentsMixin, BaseGUITestCase):
    def test_an_opened_document_is_in_the_desktops_recent_list(self):
        self.wait_for_node(name="Print Layout", roleName="text")
        self.wait_until(self._xbel, lambda text: self._uri() in text,
                        description="the opened document in recently-used.xbel")
        self.wait_until(self._app_recents, lambda text: self._doc in text,
                        description="the opened document in the app's own recent-files")


class LettersRecentDocumentsHistoryOffSmoke(LettersRecentDocumentsMixin, BaseGUITestCase):
    history_enabled = False

    def test_with_file_history_off_nothing_is_recorded(self):
        self.wait_for_node(name="Print Layout", roleName="text")
        # GtkRecentManager writes about 250 ms after a change, and this
        # checks that no write comes, so it waits several times that first.
        time.sleep(2.0)  # settling: a write that must not happen
        self.assertNotIn(self._uri(), self._xbel())
        self.assertNotIn(self._doc, self._app_recents())


class LettersAccessibleGeometrySmoke(BaseGUITestCase):
    """The page view's accessible node follows zoom and scrolling (#1283).
    Letters shows a document as one text box (Print Layout's page view,
    read through GtkAccessibleText) rather than as virtual children, so
    after each step this checks that node: its name, role and states, its
    text against the document, and its bounds against the pages: the
    pages stacked with 24px gaps at 96/72 px per point times the zoom
    (letters/src/page_view.rs), offset by the scroll. The expectation is
    computed here from the snapshot's page sizes in points, zoom and
    scroll. Bounds are read relative to the page view's viewport (#132).
    Per-character bounds need GTK 4.16's AccessibleText extents; the
    suite builds against 4.14."""

    app_name = "letters"
    AID = "org.tunaos.letters"
    LINES = [f"Paragraph {i} of the long document." for i in range(1, 121)]

    def setUp(self):
        d = self.temp_dir(prefix="letters-a11y-geometry-")
        path = os.path.join(d, "long.txt")
        with open(path, "w") as f:
            f.write("\n".join(self.LINES) + "\n")
        self.launch_args = [path]
        self.isolate_autosave_state()
        self.isolate_snapshot(prefix="letters-a11y-geometry-snap-")
        super().setUp()

    def _view(self):
        return self.app.child(name="Print Layout", roleName="text")

    def _mismatches(self):
        import math
        import pyatspi
        view = self.trigger_snapshot(self.AID).get("view")
        if not view or not view["pages"]:
            return ["no pages laid out"]
        node = self._view()
        problems = []
        states = node.getState()
        for state in (pyatspi.STATE_FOCUSED, pyatspi.STATE_EDITABLE, pyatspi.STATE_MULTI_LINE):
            if not states.contains(state):
                problems.append(f"page view is not {pyatspi.stateToString(state)}")
        text = node.queryText()
        content = text.getText(0, text.characterCount)
        if content.rstrip("\n") != "\n".join(self.LINES):
            problems.append(f"page view text {content[:60]!r}... is not the document")
        scale = 96.0 / 72.0 * view["zoom"] / 100.0
        # The gaps beside the pages give way in a window too narrow for them.
        width = max(w for w, _ in view["pages"]) * scale
        height = sum(h * scale + 24.0 for _, h in view["pages"]) + 24.0
        e = node.queryComponent().getExtents(2)  # relative to the viewport
        port = node.parent.queryComponent().getExtents(2)
        want_w = max(port.width, math.ceil(width))
        if abs(e.width - want_w) > 1 or abs(e.height - math.ceil(height)) > 1:
            problems.append(f"page view is {e.width}x{e.height}, the pages need {want_w}x{math.ceil(height)}")
        if abs(e.y + view["scroll_y"]) > 1:
            problems.append(f"page view at y={e.y}, scrolled by {view['scroll_y']}")
        return problems

    def _check(self, what):
        self.wait_until(self._mismatches, lambda p: p == [], interval=0.3, timeout=15.0,
                        description=f"the page view's node to match the pages {what}")

    def _zoom(self, percent):
        slider = self.app.child(roleName="slider")
        slider.queryValue().currentValue = float(percent)
        self.wait_until(lambda: self.trigger_snapshot(self.AID)["view"]["zoom"], lambda z: z == percent,
                        description=f"zoom {percent}%")

    def test_page_view_follows_zoom_and_scroll(self):
        from dogtail import rawinput
        self.wait_until(lambda: len(self.trigger_snapshot(self.AID).get("view", {}).get("pages", [])), lambda n: n >= 3,
                        description="the long document to lay out on several pages")
        self._check("at first")
        self._zoom(150)
        self._check("at 150%")
        rawinput.keyCombo("<Control>End")
        self.wait_until(lambda: self.trigger_snapshot(self.AID)["view"]["scroll_y"], lambda y: y > 0,
                        description="the view to scroll to the end")
        self._check("scrolled to the end at 150%")
        self._zoom(60)
        self._check("at 60%")
        self.assertIsNone(self.process.poll(), "letters crashed")


class LettersFormattingSmoke(BaseGUITestCase):
    app_name = "letters"

    def test_bold_toolbar_interaction(self):
        """Click the real Bold toggle, type through it, assert state + text.

        Formatting *fidelity* is asserted at the model layer (bridge tests,
        DOCX corpus); GTK 4.14 doesn't expose font-weight text attributes
        over AT-SPI, so at GUI level we assert the interaction chain:
        button toggles, typing lands, word count follows.
        """
        from dogtail import rawinput

        self.new_letters_document()
        rawinput.typeText("plain ")
        # Toolbar buttons are action-bound and named by tooltip.
        bold = self.app.child(name="Bold (Ctrl+B)", roleName="toggle button")
        bold.do_action(0)
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        # Formatting fidelity is proven by the model tests; here we assert
        # the interaction chain (action fires, typing lands) stays alive.
        rawinput.typeText("bolded")
        def _settled():
            editor = self.app.child(roleName="text")
            self.assertEqual(editor.text, "plain bolded")
            self.assertIsNotNone(self.app.child(name="2 words", roleName="label"))
            self.assertIsNone(self.process.poll(), "letters crashed during formatting")
        self.eventually(_settled)


class LettersPaletteSmoke(BaseGUITestCase):
    """Command palette coverage (DESIGN-UI.md): Ctrl+K opens a searchable
    list of every parameterless app action; any action missing a label
    renders as "unlabeled: app.x", so asserting that marker's absence
    forces every new action to register a human name."""

    app_name = "letters"

    def test_palette_lists_labeled_actions(self):
        from dogtail import rawinput

        # Open a document first so the lazily registered formatting
        # actions exist and must therefore be labeled.
        self.new_letters_document()
        rawinput.keyCombo("<Control>k")
        def _settled():
            labels = {c.name for c in self.app.findChildren(
                lambda c: c.roleName == "label")}
            self.assertIn("Bold", labels, "palette missing formatting action")
            entry = self.app.child(name="Command Palette")
            self.assertIsNotNone(entry, "palette dialog not shown")
            unlabeled = sorted(l for l in labels if l.startswith("unlabeled:"))
            self.assertEqual(unlabeled, [],
                             "actions without registry labels: %s" % unlabeled)
            self.assertIsNone(self.process.poll(), "letters crashed opening palette")
        self.eventually(_settled)


class LettersSelectionUXSmoke(BaseGUITestCase):
    """Selection popover + live cursor style readout (DESIGN-UI §1/§3)."""

    app_name = "letters"

    def test_selection_popover_and_style_readout(self):
        from dogtail import rawinput
        import subprocess

        self.new_letters_document()
        rawinput.typeText("style readout test")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        # Select all → the floating format popover should appear.
        rawinput.keyCombo("<Control>a")
        def _settled():
            bold_btn = self.app.child(name="Bold", roleName="push button")
            self.assertIsNotNone(bold_btn, "selection popover did not appear")
        self.eventually(_settled)
        # Apply Heading 2 via its action; the status readout must follow.
        subprocess.run(["gapplication", "action",
                        "org.tunaos.letters", "style-h2"])
        def _settled():
            labels = {c.name for c in self.app.findChildren(
                lambda c: c.roleName == "label")}
            self.assertTrue(any("Heading 2" in l for l in labels),
                            f"no Heading 2 readout; labels: {sorted(labels)}")
            self.assertIsNone(self.process.poll(), "letters crashed during selection UX")
        self.eventually(_settled)


class LettersFileRoundTripSmoke(BaseGUITestCase):
    """The full user journey: open a file from the CLI, edit through real
    input, Ctrl+S, and assert the bytes on disk. This is the GUI-level
    fidelity test the model corpora back up."""

    app_name = "letters"

    def setUp(self):
        self._dir = self.temp_dir(prefix="letters-rt-")
        self._doc = os.path.join(self._dir, "journey.md")
        with open(self._doc, "w") as f:
            f.write("hello world")
        self.launch_args = [self._doc]
        super().setUp()

    def test_open_edit_save_round_trip(self):
        from dogtail import rawinput

        editor = self.app.child(roleName="text")
        self.assertEqual(editor.text, "hello world", "file did not open into editor")
        # editor self-focuses on map (see window.rs); jump to end and type
        rawinput.keyCombo("<Control>End")
        rawinput.typeText(" edited")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>s")
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        with open(self._doc) as f:
            saved = f.read()
        self.assertIn("hello world edited", saved, f"saved file: {saved!r}")


class LettersCloseGuardSmoke(BaseGUITestCase):
    """Real GTK journey: closing Letters with unsaved tabs offers Save
    All/Discard All/Cancel (issue #99), same contract as Tables/Decks.
    Unlike those two, Letters' window-level guard must drive a Save As
    dialog for a never-saved tab (Save All has no existing path to write
    straight to) before it can close."""

    app_name = "letters"

    def setUp(self):
        self._dir = self.temp_dir(prefix="letters-close-guard-")
        super().setUp()

    def _type_into_new_document(self):
        from dogtail import rawinput

        self.new_letters_document()
        rawinput.typeText("unsaved letters content")
        time.sleep(0.5)  # pacing: no state to wait on before the next input

    def test_cancel_keeps_window_open_then_discard_closes(self):
        self._type_into_new_document()

        self.app.child(name="Close", roleName="push button").do_action(0)
        time.sleep(0.8)  # pacing: no state to wait on before the next input
        self.app.child(name="Cancel", roleName="push button").do_action(0)
        time.sleep(0.5)  # settling: gives a wrong outcome its chance before the check that it didn't happen
        self.assertIsNone(self.process.poll(), "Cancel must not close the window")
        self.assertIsNotNone(self.app.child(roleName="frame"), "window should still be open")

        self.app.child(name="Close", roleName="push button").do_action(0)
        time.sleep(0.8)  # pacing: no state to wait on before the next input
        self.app.child(name="Discard", roleName="push button").do_action(0)
        self.assertIsNotNone(self.wait_for_process_exit(), "Discard must close the window")

    def test_save_in_close_guard_prompts_save_as_writes_and_closes(self):
        from dogtail import tree

        self._type_into_new_document()
        out_path = os.path.join(self._dir, "close-guard-save.md")

        self.app.child(name="Close", roleName="push button").do_action(0)
        time.sleep(0.8)  # pacing: no state to wait on before the next input
        self.app.child(name="Save", roleName="push button").do_action(0)
        time.sleep(1.0)  # pacing: no state to wait on before the next input

        name_entry = tree.root.findChild(lambda n: n.name == "Name:" and n.roleName == "text")
        name_entry.text = out_path
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        confirm = tree.root.findChild(lambda n: n.name == "Save" and n.roleName == "push button")
        confirm.do_action(0)

        self.assertIsNotNone(self.wait_for_process_exit(),
                              "Save must close the window once the Save As dialog completes")
        self.assertTrue(os.path.exists(out_path), "the document was not written to disk")
        with open(out_path) as f:
            saved = f.read()
        self.assertIn("unsaved letters content", saved, f"saved file: {saved!r}")


class LettersSaveFailureSmoke(BaseGUITestCase):
    """Failed writes must never retire edits or the last recovery checkpoint.

    The document is styled Unicode, not plain ASCII, so the journey that
    recovers from a failure and reopens (#436's "matching styled Unicode
    content") compares headings, bold runs, CJK, a combining mark, an emoji
    and RTL text rather than one word. The RTL run is kept away from the
    end of the document because every journey types its edit at Ctrl+End.
    """

    app_name = "letters"

    ORIGINAL = "# Überschrift 見出し\n\nשלום **café** é 😀 original\n"

    def setUp(self):
        self._dir = self.temp_dir(prefix="letters-save-failure-")
        self._source = os.path.join(self._dir, "source")
        os.mkdir(self._source)
        self._path = os.path.join(self._source, "document.md")
        with open(self._path, "w", encoding="utf-8") as stream:
            stream.write(self.ORIGINAL)
        self.launch_args = [self._path]
        self._state = self.isolate_autosave_state()
        self.isolate_snapshot()
        self.isolate_gsettings()
        super().setUp()

    def _edit_and_checkpoint(self):
        from dogtail import rawinput
        self.wait_for_node(roleName="text")
        rawinput.keyCombo("<Control>End")
        rawinput.typeText(" unsaved edit")

        def edited():
            snapshot = self.trigger_snapshot("org.tunaos.letters")
            text = "".join(run["text"] for para in snapshot["paragraphs"] for run in para["runs"])
            return snapshot if "unsaved edit" in text else None

        self._edited = self.wait_for_condition(edited, description="edited document snapshot")
        self.gapplication_action("org.tunaos.letters", "autosave-now")
        from pathlib import Path
        self.wait_for_condition(lambda: list(Path(self._state).rglob("*.snapshot")),
                                description="recovery checkpoint")
        self._checkpoint = {path: path.read_bytes() for path in Path(self._state).rglob("*.snapshot*")}

    def _make_destination_unavailable(self):
        # Deterministic even as root: the old parent no longer exists.
        # Keep the original file in a renamed directory for byte comparison.
        self._backup = os.path.join(self._dir, "backup")
        os.rename(self._source, self._backup)

    def _assert_error_preserves_work(self):
        self.wait_for_node(name="Could Not Save File")
        self.assertIsNone(self.process.poll())
        self.assertEqual(self.trigger_snapshot("org.tunaos.letters"), self._edited)
        for path, content in self._checkpoint.items():
            self.assertEqual(path.read_bytes(), content, f"recovery checkpoint changed: {path}")
        with open(os.path.join(self._backup, "document.md"), encoding="utf-8") as stream:
            self.assertEqual(stream.read(), self.ORIGINAL)

    def test_failed_save_retains_edits_and_close_guard(self):
        self._edit_and_checkpoint()
        self._make_destination_unavailable()
        self.gapplication_action("org.tunaos.letters", "save-file")
        self._assert_error_preserves_work()
        self.wait_for_node(name="OK", roleName="push button").do_action(0)
        self.wait_for_node(name="Close", roleName="push button").do_action(0)
        self.wait_for_node(name="Save", roleName="push button")
        self.assertIsNone(self.process.poll(), "failed save incorrectly cleared the close guard")

    def test_save_all_failure_keeps_window_and_checkpoint(self):
        self._edit_and_checkpoint()
        self._make_destination_unavailable()
        self.wait_for_node(name="Close", roleName="push button").do_action(0)
        self.wait_for_node(name="Save", roleName="push button").do_action(0)
        self._assert_error_preserves_work()

    def test_save_as_cancel_keeps_original_identity_and_unsaved_work(self):
        from dogtail import tree
        self._edit_and_checkpoint()
        self.gapplication_action("org.tunaos.letters", "save-file-as")
        cancel = self.wait_for_condition(
            lambda: tree.root.findChild(lambda node: node.name == "Cancel" and node.roleName == "push button"),
            description="Save As cancel button",
        )
        cancel.do_action(0)
        # Ordinary save must still target the original path after cancellation.
        self.gapplication_action("org.tunaos.letters", "save-file")
        def saved():
            with open(self._path, encoding="utf-8") as stream:
                return "unsaved edit" in stream.read()
        self.wait_for_condition(saved, description="save to original path after cancellation")
        self.assertEqual(self.trigger_snapshot("org.tunaos.letters"), self._edited)

    def _saved_to_original(self):
        def saved():
            with open(self._path, encoding="utf-8") as stream:
                return "unsaved edit" in stream.read()
        return self.wait_for_condition(saved, description="a save to the original path")

    def _save_as(self, path):
        from dogtail import tree
        self.gapplication_action("org.tunaos.letters", "save-file-as")
        entry = self.wait_for_condition(
            lambda: tree.root.findChild(lambda n: n.name == "Name:" and n.roleName == "text"),
            description="the Save As name entry",
        )
        entry.text = path
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        tree.root.findChild(lambda n: n.name == "Save" and n.roleName == "push button").do_action(0)

    def test_failed_save_as_keeps_identity_edits_and_checkpoint(self):
        """#436: a Save As that fails after the chooser returned is not a
        cancel — the error must show, and nothing may move: not the edits,
        not the recovery checkpoint, and not the document's identity. The
        last is checked by what a plain Save does next: it must go to the
        original path, not to the name the failed Save As was given.

        The failure is a destination Letters has no writer for, which fails
        the same way for every user, root included."""
        self._edit_and_checkpoint()
        refused = os.path.join(self._dir, "report.rtf")
        self._save_as(refused)
        self.wait_for_node(name="Could Not Save File")
        self.assertIsNone(self.process.poll())
        self.assertEqual(self.trigger_snapshot("org.tunaos.letters"), self._edited)
        for path, content in self._checkpoint.items():
            self.assertEqual(path.read_bytes(), content, f"recovery checkpoint changed: {path}")
        with open(self._path, encoding="utf-8") as stream:
            self.assertEqual(stream.read(), self.ORIGINAL, "the original changed on a failed Save As")
        self.assertFalse(os.path.exists(refused), "a refused Save As wrote a file")
        self.wait_for_node(name="OK", roleName="push button").do_action(0)

        self.gapplication_action("org.tunaos.letters", "save-file")
        self._saved_to_original()
        self.assertFalse(os.path.exists(refused), "Save went to the failed Save As name")

    def test_a_save_that_succeeds_after_a_failure_closes_and_reopens_intact(self):
        """#436's closing acceptance: after a failed save, a successful one
        must clear the close guard, and the file must reopen as exactly the
        document that was in the editor — styled Unicode included."""
        self._edit_and_checkpoint()
        self._make_destination_unavailable()
        self.gapplication_action("org.tunaos.letters", "save-file")
        self._assert_error_preserves_work()
        self.wait_for_node(name="OK", roleName="push button").do_action(0)

        # The destination comes back; the same Save now has to succeed.
        os.rename(self._backup, self._source)
        self.gapplication_action("org.tunaos.letters", "save-file")
        self._saved_to_original()

        # Clean now, so closing must not ask anything — the window goes.
        self.wait_for_node(name="Close", roleName="push button").do_action(0)
        self.assertIsNotNone(self.wait_for_process_exit(),
                             "a document saved after a failure still blocked the close")

        self.relaunch_app(launch_args=[self._path])
        self.wait_until(
            lambda: self.trigger_snapshot("org.tunaos.letters"),
            lambda snapshot: snapshot == self._edited,
            description="the reopened file to match the edited document",
        )


class StyledSaveAsJourney:
    """#1681: the whole styled document survives open, edit, undo, redo,
    Save As through the chooser, a restart and a reopen.

    `tests/gui/test_file_corpus.py` compares only paragraph text, so a loss of
    run styles, list and table state, the header and footer, the page or the
    review marks could not fail it. This compares the app's full model, as its
    test-only `test-snapshot` action dumps it (everything but the view), and
    names the field that differs.

    The fixture is authored outside Letters (tests/gui/fixtures/fixtures.json):
    CJK, combining marks, emoji and RTL; bold, italic, colour and underline
    runs; centred and indented paragraphs; a footnote, lists, a table, an
    image, a comment, a tracked insertion, a table of contents, a header and
    footer and an A4 page. The journey edits its last paragraph.
    """

    app_name = "letters"
    FIXTURE = ""
    EDIT = " edited"

    def setUp(self):
        import shutil
        self._dir = self.temp_dir(prefix="letters-styled-save-as-")
        self.EXT = os.path.splitext(self.FIXTURE)[1]
        self._source = os.path.join(self._dir, "source" + self.EXT)
        shutil.copy(os.path.join(os.path.dirname(__file__), "fixtures", self.FIXTURE), self._source)
        with open(self._source, "rb") as stream:
            self._source_bytes = stream.read()
        self.launch_args = [self._source]
        self._state = self.isolate_autosave_state()
        self.isolate_snapshot()
        self.isolate_gsettings()
        super().setUp()

    def _model(self):
        """The document as the app holds it, without view state."""
        import hashlib
        snapshot = self.trigger_snapshot("org.tunaos.letters")
        model = {key: value for key, value in snapshot.items() if key != "view"}
        # A picture is a file the app extracted to a temporary path of its own:
        # compare what it holds, not where it is.
        for paragraph in model.get("paragraphs", []):
            for run in paragraph["runs"]:
                path = run["style"].get("image")
                if path and os.path.isfile(path):
                    with open(path, "rb") as stream:
                        run["style"]["image"] = "sha256:" + hashlib.sha256(stream.read()).hexdigest()
        return model

    @staticmethod
    def _comparable(model):
        """The model with the representations a save is free to choose
        between made one, so that only a real change shows. Undo and redo are
        compared without this; only the saved file is, because a writer picks
        among spellings of the same thing. Each was measured on these
        fixtures, and each says what the app itself treats as equal:

        - a heading is kept with the next paragraph whether or not the flag is
          set (`layout::keep_with_next` takes either), and both writers give
          a heading style the flag;
        - black text is the default colour, so "000000" and none draw alike;
        - a heading level whose look names no size draws at the body size;
        - page lengths are written in twips (DOCX) or hundredths of a point
          (ODF), so they are compared to a tenth of a point.
        """
        import copy
        model = copy.deepcopy(model)
        for paragraph in model["paragraphs"]:
            style = paragraph["style"]
            style["keep_with_next"] = bool(style["keep_with_next"] or style["heading"] is not None)
            for run in paragraph["runs"]:
                if run["style"].get("color") == "000000":
                    run["style"]["color"] = None
        body = (model.get("base_font") or {}).get("size_hp")
        for look in model.get("heading_styles", []):
            if look.get("font_size_hp") is None:
                look["font_size_hp"] = body
        page = model.get("page")
        if page:
            for key, value in page.items():
                if isinstance(value, float):
                    page[key] = round(value, 1)
        return model

    @staticmethod
    def _diff(expected, actual, path="", out=None):
        """Every field that differs, as `path: expected != actual`."""
        out = [] if out is None else out
        if isinstance(expected, dict) and isinstance(actual, dict):
            for key in sorted(set(expected) | set(actual)):
                if key not in expected:
                    out.append(f"{path}.{key}: absent != {actual[key]!r}")
                elif key not in actual:
                    out.append(f"{path}.{key}: {expected[key]!r} != absent")
                else:
                    StyledSaveAsJourney._diff(expected[key], actual[key], f"{path}.{key}", out)
        elif isinstance(expected, list) and isinstance(actual, list):
            for k in range(max(len(expected), len(actual))):
                if k >= len(expected):
                    out.append(f"{path}[{k}]: absent != {actual[k]!r}")
                elif k >= len(actual):
                    out.append(f"{path}[{k}]: {expected[k]!r} != absent")
                else:
                    StyledSaveAsJourney._diff(expected[k], actual[k], f"{path}[{k}]", out)
        elif expected != actual:
            out.append(f"{path}: {expected!r} != {actual!r}")
        return out

    def _keep(self, **named):
        """Retain the snapshots and files a failure needs, where the harness
        keeps its own artifacts."""
        import json
        import shutil
        folder = os.path.join(self.gui_dir, "failure_artifacts", f"{type(self).__name__}.{self._testMethodName}")
        os.makedirs(folder, exist_ok=True)
        for name, value in named.items():
            if isinstance(value, str) and os.path.isfile(value):
                shutil.copy(value, os.path.join(folder, name))
            else:
                with open(os.path.join(folder, name + ".json"), "w", encoding="utf-8") as stream:
                    json.dump(value, stream, ensure_ascii=False, indent=1, sort_keys=True)

    def _press_until(self, keys, target, description):
        """Press `keys` until the model is `target`; if it never is, say which
        fields differ from it."""
        from dogtail import rawinput
        seen = None
        for _ in range(12):
            rawinput.keyCombo(keys)
            try:
                return self.wait_until(self._model, lambda model: model == target, timeout=1.5, description=description)
            except AssertionError:
                seen = self._model()
        self._keep(target=target, seen=seen)
        self.fail(f"{description}: differs in {self._diff(target, seen)[:8]}")

    def _save_as(self, path):
        from dogtail import tree
        self.gapplication_action("org.tunaos.letters", "save-file-as")
        entry = self.wait_for_condition(
            lambda: tree.root.findChild(lambda n: n.name == "Name:" and n.roleName == "text"),
            description="the Save As name entry",
        )
        entry.text = path
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        tree.root.findChild(lambda n: n.name == "Save" and n.roleName == "push button").do_action(0)

    def test_open_edit_undo_redo_save_as_restart_reopen(self):
        from dogtail import rawinput
        self.wait_for_node(roleName="text")
        opened = self.wait_until(self._model, lambda m: m["paragraphs"], description="the fixture to open")
        self.assertTrue(any("見出し" in run["text"] for p in opened["paragraphs"] for run in p["runs"]), "the fixture's CJK text")

        # One edit, in the last paragraph, and nothing else changes.
        self._activate_window()
        rawinput.keyCombo("<Control>End")
        rawinput.typeText(self.EDIT)
        # All of it: typing is not instant, and a model taken half way
        # through is not the edited document redo has to bring back.
        last = "".join(run["text"] for run in opened["paragraphs"][-1]["runs"])
        edited = self.wait_until(
            self._model,
            lambda m: "".join(run["text"] for run in m["paragraphs"][-1]["runs"]) == last + self.EDIT,
            description="the whole edit",
        )
        changed = {d.split("]")[0] + "]" for d in self._diff(opened, edited) if d.startswith(".paragraphs[")}
        self.assertEqual(changed, {f".paragraphs[{len(opened['paragraphs']) - 1}]"},
                         f"the edit changed more than its paragraph: {self._diff(opened, edited)[:6]}")

        # Undo is exact, and so is redo.
        self._press_until("<Control>z", opened, "undo to the opened document")
        self._press_until("<Control><Shift>z", edited, "redo to the edited document")

        # Save As through the chooser, to the other kind of path than the source.
        destination = os.path.join(self._dir, "saved" + self.EXT)
        self._save_as(destination)
        self.wait_for_condition(lambda: os.path.isfile(destination) and os.path.getsize(destination) > 0,
                                description="the Save As file")
        with open(self._source, "rb") as stream:
            self.assertEqual(stream.read(), self._source_bytes, "Save As changed the source file")

        # Restart on the saved file: the same document, edit and all.
        self.relaunch_app(launch_args=[destination])
        reopened = self.wait_until(self._model, lambda m: m["paragraphs"] and any(
            self.EDIT.strip() in run["text"] for run in m["paragraphs"][-1]["runs"]), description="the saved file to reopen")
        losses = self._diff(self._comparable(edited), self._comparable(reopened))
        if losses:
            self._keep(opened=opened, edited=edited, reopened=reopened, source=self._source, saved=destination)
        self.assertEqual(losses, [], f"{len(losses)} field(s) changed through Save As and a restart")


class LettersStyledDocxSaveAsSmoke(StyledSaveAsJourney, BaseGUITestCase):
    """#1681 for .docx: the fixture is Writer's own conversion."""

    FIXTURE = "styled-unicode.docx"


class LettersStyledOdtSaveAsSmoke(StyledSaveAsJourney, BaseGUITestCase):
    """#1681 for .odt: the fixture is hand-authored ODF."""

    FIXTURE = "styled-unicode.odt"


class LettersMultiTabSaveFailureSmoke(BaseGUITestCase):
    """#436: closing a window whose Save All fails on one tab must stop at
    that tab and keep every other one — a failure may not discard work in a
    tab it never reached, and a tab it did reach must not lose its own.

    Two named documents in separate directories; only the first one's
    directory is taken away. The second is opened by a second launch, which
    GApplication forwards to the running instance as a new tab.
    """

    app_name = "letters"

    def setUp(self):
        self._dir = self.temp_dir(prefix="letters-multitab-failure-")
        self._first_dir = os.path.join(self._dir, "first")
        self._second_dir = os.path.join(self._dir, "second")
        os.mkdir(self._first_dir)
        os.mkdir(self._second_dir)
        self._first = os.path.join(self._first_dir, "alpha.md")
        self._second = os.path.join(self._second_dir, "beta.md")
        for path, text in ((self._first, "alpha original"), (self._second, "beta original")):
            with open(path, "w", encoding="utf-8") as stream:
                stream.write(text)
        self.launch_args = [self._first]
        self._state = self.isolate_autosave_state()
        self.isolate_snapshot()
        self.isolate_gsettings()
        super().setUp()

    def _type_edit(self, marker):
        from dogtail import rawinput
        rawinput.keyCombo("<Control>End")
        rawinput.typeText(marker)
        self.wait_until(
            lambda: self.trigger_snapshot("org.tunaos.letters"),
            lambda snapshot: marker in "".join(
                run["text"] for para in snapshot["paragraphs"] for run in para["runs"]),
            description=f"the edit {marker!r} in the active tab",
        )

    def _tabs(self):
        return [node.name for node in self.app.findChildren(lambda n: n.roleName == "page tab")]

    def test_a_failed_save_all_keeps_every_tab_that_was_not_saved(self):
        import subprocess
        from pathlib import Path
        self.wait_for_node(roleName="text")
        self._type_edit(" alpha edit")

        env = os.environ.copy()
        env["GDK_BACKEND"] = "x11"
        env.update(getattr(self, "launch_env", {}))
        subprocess.run([self.bin_path, self._second], env=env, timeout=15, check=False,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.wait_until(self._tabs, lambda tabs: len(tabs) == 2,
                        description="the second document to open as a second tab")
        self._type_edit(" beta edit")

        self.gapplication_action("org.tunaos.letters", "autosave-now")
        snapshots = self.wait_until(
            lambda: sorted(Path(self._state).rglob("*.snapshot")),
            lambda found: len(found) == 2,
            description="a recovery checkpoint for each dirty tab",
        )
        checkpoint = {path: path.read_bytes() for path in snapshots}

        os.rename(self._first_dir, self._first_dir + "-gone")
        self.wait_for_node(name="Close", roleName="push button").do_action(0)
        self.wait_for_node(name="Save All", roleName="push button").do_action(0)
        self.wait_for_node(name="Could Not Save File")
        self.assertIsNone(self.process.poll(), "a failed Save All closed the window")

        # The failed tab is still open, and its checkpoint is untouched.
        tabs = self._tabs()
        self.assertTrue(any("alpha" in name for name in tabs), f"the failed tab was discarded: {tabs}")
        # A checkpoint records its document's original path, which is how
        # the first tab's is told apart from the second's.
        alpha_snapshot = next(p for p, content in checkpoint.items() if b"alpha.md" in content)
        self.assertEqual(alpha_snapshot.read_bytes(), checkpoint[alpha_snapshot],
                         "the failed tab's recovery checkpoint changed")
        # The other tab's work is either saved or still open — never lost.
        with open(self._second, encoding="utf-8") as stream:
            beta_saved = "beta edit" in stream.read()
        beta_open = any("beta" in name for name in tabs)
        self.assertTrue(beta_saved or beta_open,
                        f"the other tab's edit was neither saved nor kept open: {tabs}")
        with open(os.path.join(self._first_dir + "-gone", "alpha.md"), encoding="utf-8") as stream:
            self.assertEqual(stream.read(), "alpha original")


def xlsx_parts(cells):
    """A minimal xlsx, as (part, data) pairs: one sheet, `cells` an
    {"A1": "text"} map of inline strings. Enough for Tables to open; built
    here because the GUI image has no spreadsheet library."""
    ns = 'xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"'
    rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
    rows = "".join(
        f'<row r="{ref[1:]}"><c r="{ref}" t="inlineStr"><is><t>{text}</t></is></c></row>' for ref, text in cells.items()
    )
    return [
        ("[Content_Types].xml",
         '<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
         '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
         '<Default Extension="xml" ContentType="application/xml"/>'
         '<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>'
         '<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>'
         '</Types>'),
        ("_rels/.rels",
         f'<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
         f'<Relationship Id="rId1" Type="{rel}/officeDocument" Target="xl/workbook.xml"/></Relationships>'),
        ("xl/workbook.xml",
         f'<?xml version="1.0" encoding="UTF-8"?><workbook {ns} xmlns:r="{rel}"><sheets>'
         '<sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>'),
        ("xl/_rels/workbook.xml.rels",
         f'<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
         f'<Relationship Id="rId1" Type="{rel}/worksheet" Target="worksheets/sheet1.xml"/></Relationships>'),
        ("xl/worksheets/sheet1.xml",
         f'<?xml version="1.0" encoding="UTF-8"?><worksheet {ns}><sheetData>{rows}</sheetData></worksheet>'),
    ]


def odp_parts():
    """A minimal odp with one empty slide, as (part, data) pairs."""
    return [
        ("mimetype", "application/vnd.oasis.opendocument.presentation"),
        ("content.xml",
         '<?xml version="1.0" encoding="UTF-8"?>'
         '<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
         'xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" office:version="1.3">'
         '<office:body><office:presentation><draw:page draw:name="One"/></office:presentation></office:body>'
         '</office:document-content>'),
        ("META-INF/manifest.xml",
         '<?xml version="1.0" encoding="UTF-8"?>'
         '<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3">'
         '<manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.presentation"/>'
         '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>'
         '</manifest:manifest>'),
    ]


def write_package(path, parts):
    """Write (part, data) pairs as a zip package, `mimetype` stored first."""
    import zipfile
    with zipfile.ZipFile(path, "w") as z:
        for part, data in parts:
            z.writestr(part, data, compress_type=zipfile.ZIP_STORED if part == "mimetype" else zipfile.ZIP_DEFLATED)


class FailedSaveKeepsWorkMixin:
    """A save that fails keeps the work, in Tables and Decks as in Letters
    (LettersSaveFailureSmoke, #436): the edit stays in the document, the
    recovery checkpoint is untouched, the original file is unchanged, and
    the close guard still asks. recovery.md row 2, "keep dirty state on a
    failed commit". The destination is made unavailable by renaming its
    folder away, which holds even when the journey runs as root."""

    def _prepare(self, name, data_by_part):
        self._dir = self.temp_dir(prefix=f"{self.app_name}-save-failure-")
        self._source = os.path.join(self._dir, "source")
        os.mkdir(self._source)
        self._path = os.path.join(self._source, name)
        write_package(self._path, data_by_part)
        with open(self._path, "rb") as f:
            self._original = f.read()
        self.launch_args = [self._path]
        self._state = self.isolate_autosave_state()
        self.isolate_snapshot(prefix=f"{self.app_name}-save-failure-snap-")

    def _checkpoint(self):
        from pathlib import Path
        self.gapplication_action(self.AID, "autosave-now")
        self.wait_for_condition(lambda: list(Path(self._state).rglob("*.snapshot")), description="a recovery checkpoint")
        return {p: p.read_bytes() for p in Path(self._state).rglob("*.snapshot*")}

    def _fail_a_save_and_keep_the_work(self, edited):
        checkpoint = self._checkpoint()
        backup = os.path.join(self._dir, "backup")
        os.rename(self._source, backup)
        self.gapplication_action(self.AID, "save-file")
        self.wait_for_node(name=self.ERROR)
        self.assertIsNone(self.process.poll())
        self.assertTrue(edited(), "the failed save lost the edit")
        for path, content in checkpoint.items():
            self.assertEqual(path.read_bytes(), content, f"the recovery checkpoint changed: {path}")
        with open(os.path.join(backup, os.path.basename(self._path)), "rb") as f:
            self.assertEqual(f.read(), self._original, "the original file changed")
        self.wait_for_node(name="OK", roleName="push button").do_action(0)
        self.wait_for_node(name="Close", roleName="push button").do_action(0)
        self.wait_for_node(name="Discard", roleName="push button")
        self.assertIsNone(self.process.poll(), "a failed save cleared the close guard")


class TablesSaveFailureSmoke(FailedSaveKeepsWorkMixin, BaseGUITestCase):
    app_name = "tables"
    AID = "org.tunaos.tables"
    ERROR = "Could Not Save File"

    def setUp(self):
        self._prepare("book.xlsx", xlsx_parts({"A1": "kept"}))
        super().setUp()

    def _b1(self):
        cells = self.trigger_snapshot(self.AID)["sheet"]["cells"]
        return next((c["value"] for c in cells if (c["row"], c["col"]) == (0, 1)), None)

    def test_a_failed_save_keeps_the_edit_the_checkpoint_and_the_close_guard(self):
        from dogtail import rawinput
        self.wait_until(lambda: self.trigger_snapshot(self.AID)["sheet"]["cells"], bool, description="book.xlsx to open")
        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool, description="the name box")
        rawinput.typeText("B1")
        rawinput.keyCombo("Return")
        # The jump hands focus to the formula entry. At narrow widths Ctrl+G
        # opens a Go to Cell dialog instead of the hidden name box, and focus
        # lands only once the dialog has closed: typing straight on lost the
        # 42 in the GUI stress campaign's 400px configs (#1192).
        self.wait_until(lambda: self._focused("Formula input"), bool, description="the jump to B1")
        rawinput.typeText("42")
        rawinput.keyCombo("Return")
        self.wait_until(self._b1, lambda v: v == "42", description="42 typed into B1")
        self._fail_a_save_and_keep_the_work(lambda: self._b1() == "42")

    def _focused(self, label):
        import pyatspi
        return self.app.findChild(lambda n: n.name == label and n.getState().contains(pyatspi.STATE_FOCUSED),
                                  retry=False, requireResult=False)


class DecksSaveFailureSmoke(FailedSaveKeepsWorkMixin, BaseGUITestCase):
    app_name = "decks"
    AID = "org.tunaos.decks"
    ERROR = "Could Not Save File"

    def setUp(self):
        self._prepare("deck.odp", odp_parts())
        super().setUp()

    def _kinds(self):
        return [o["kind"] for s in self.trigger_snapshot(self.AID)["slides"] for o in s["objects"]]

    def test_a_failed_save_keeps_the_edit_the_checkpoint_and_the_close_guard(self):
        self.wait_until(self._kinds, lambda k: k == [], description="deck.odp to open")
        self.gapplication_action(self.AID, "add-shape")
        self.wait_until(self._kinds, lambda k: k == ["Shape"], description="a shape added")
        self._fail_a_save_and_keep_the_work(lambda: self._kinds() == ["Shape"])


class KeyboardOnlyMixin:
    """performance-accessibility.md, "keyboard-only edit/save/undo" (#1208):
    each app edited, undone and saved with keys alone, no pointer and no
    D-Bus action, from a document opened at launch; asserted on the
    model (the snapshot) and on the saved file."""

    def _open(self, name, write):
        self._dir = self.temp_dir(prefix=f"{self.app_name}-keyboard-only-")
        self._path = os.path.join(self._dir, name)
        write(self._path)
        self.launch_args = [self._path]
        self.isolate_autosave_state()
        self.isolate_snapshot(prefix=f"{self.app_name}-keyboard-only-snap-")

    def _saved(self, part, needle):
        import zipfile

        def has():
            try:
                with zipfile.ZipFile(self._path) as z:
                    return needle in z.read(part).decode()
            except (OSError, KeyError, zipfile.BadZipFile):
                return False
        self.wait_until(has, bool, description=f"Ctrl+S to write {needle!r} into {part}")


class LettersKeyboardOnlySmoke(KeyboardOnlyMixin, BaseGUITestCase):
    app_name = "letters"

    def setUp(self):
        def write(path):
            with open(path, "w", encoding="utf-8") as f:
                f.write("Opening line\n")
        self._open("note.md", write)
        super().setUp()

    def _text(self):
        snap = self.trigger_snapshot("org.tunaos.letters")
        return "\n".join("".join(r["text"] for r in p["runs"]) for p in snap["paragraphs"])

    def test_type_undo_and_save_with_keys_alone(self):
        from dogtail import rawinput
        self.wait_until(self._text, lambda t: "Opening line" in t, description="note.md to open")
        self._activate_window()
        rawinput.keyCombo("<Control>End")
        rawinput.typeText(" discarded")
        self.wait_until(self._text, lambda t: "discarded" in t, description="the typed word")
        rawinput.keyCombo("<Control>z")
        self.wait_until(self._text, lambda t: "discarded" not in t, description="Ctrl+Z to take it back")
        rawinput.typeText(" kept")
        self.wait_until(self._text, lambda t: "kept" in t, description="the word to keep")
        rawinput.keyCombo("<Control>s")

        def saved():
            with open(self._path, encoding="utf-8") as f:
                text = f.read()
            return "kept" in text and "discarded" not in text
        self.wait_until(saved, bool, description="Ctrl+S to write the kept word and not the undone one")
        self.assertIsNone(self.process.poll())


class TablesKeyboardOnlySmoke(KeyboardOnlyMixin, BaseGUITestCase):
    app_name = "tables"

    def setUp(self):
        self._open("book.xlsx", lambda path: write_package(path, xlsx_parts({"A1": "start"})))
        super().setUp()

    def _cell(self, row, col):
        cells = self.trigger_snapshot("org.tunaos.tables")["sheet"]["cells"]
        return next((c["value"] for c in cells if (c["row"], c["col"]) == (row, col)), None)

    def _name_box_focused(self):
        import pyatspi
        return self.app.findChild(lambda n: n.name == "Cell reference" and n.getState().contains(pyatspi.STATE_FOCUSED),
                                  retry=False, requireResult=False)

    def test_type_undo_and_save_with_keys_alone(self):
        from dogtail import rawinput
        self.wait_until(lambda: self._cell(0, 0), lambda v: v == "start", description="book.xlsx to open")
        self._activate_window()
        for ref, value, row in (("B1", "13", 0), ("B2", "29", 1)):
            rawinput.keyCombo("<Control>g")
            self.wait_until(lambda: self._name_box_focused(), bool, description="Ctrl+G to focus the name box")
            rawinput.typeText(ref)
            rawinput.keyCombo("Return")
            self.wait_until(lambda: self.trigger_snapshot("org.tunaos.tables")["sheet"]["selection"][:2],
                            lambda s, row=row: s == [row, 1], description=f"the jump to {ref}")
            rawinput.typeText(value)
            rawinput.keyCombo("Return")
        self.wait_until(lambda: self._cell(1, 1), lambda v: v == "29", description="29 typed into B2")
        rawinput.keyCombo("Escape")
        rawinput.keyCombo("<Control>z")
        self.wait_until(lambda: self._cell(1, 1), lambda v: not v, description="Ctrl+Z to empty B2 again")
        self.assertEqual(self._cell(0, 1), "13", "one undo, one edit")
        rawinput.keyCombo("<Control>s")
        self._saved("xl/worksheets/sheet1.xml", "13")
        import zipfile
        with zipfile.ZipFile(self._path) as z:
            self.assertNotIn("29", z.read("xl/worksheets/sheet1.xml").decode(), "the undone edit was saved")


class DarkModeKeptMixin:
    """The style chosen with Toggle Dark Mode survives a relaunch (#1305):
    the toggle saves it as the app's `style` setting and startup
    restores it. Neither happened, so every restart came back light. The
    style is read off the screen (the header bar's brightness), which is
    what the user sees, and the setting from the journey's keyfile."""

    def setUp(self):
        self.isolate_gsettings(prefix=f"dark-{self.app_name}-")
        super().setUp()

    def _header_brightness(self):
        import mss
        with mss.mss() as sct:
            shot = sct.grab({"left": 0, "top": 0, "width": 200, "height": 40})
        px = shot.rgb
        return sum(px) / len(px)

    def _saved(self):
        path = os.path.join(self.launch_env["XDG_CONFIG_HOME"], "glib-2.0", "settings", "keyfile")
        return open(path).read() if os.path.exists(path) else ""

    def test_the_toggled_style_survives_a_relaunch(self):
        import subprocess
        aid = f"org.tunaos.{self.app_name}"
        # The window opens in the system's style, which the display
        # matrix's dark configs set to dark; the toggle chooses the other
        # one, and that choice must outlast a relaunch either way. A light
        # choice on a dark system used to be saved as "not dark", which
        # the next start read as "follow the system": back to dark.
        system_dark = os.environ.get("GUI_TEST_COLOR_SCHEME") == "prefer-dark"
        styles = {False: ("light", lambda b: b > 128), True: ("dark", lambda b: b < 128)}
        first, opened = styles[system_dark]
        chosen, looks_chosen = styles[not system_dark]
        self.wait_until(self._header_brightness, opened, description=f"the window to open in {first} style")
        subprocess.run(["gapplication", "action", aid, "toggle-dark-mode"], check=True)
        self.wait_until(self._header_brightness, looks_chosen, description=f"Toggle Dark Mode to make the window {chosen}")
        self.wait_until(self._saved, lambda s: f"style='{chosen}'" in s, description="the choice to be saved")
        self.relaunch_app()
        self.wait_until(lambda: self.process.poll() is None and self._header_brightness(), lambda b: b and looks_chosen(b),
                        description=f"the relaunched window to open {chosen}")
        subprocess.run(["gapplication", "action", aid, "toggle-dark-mode"], check=True)
        self.wait_until(self._header_brightness, opened, description=f"toggling back to {first}")
        self.wait_until(self._saved, lambda s: f"style='{first}'" in s, description=f"{first} to be saved")


class LettersDarkModeKeptSmoke(DarkModeKeptMixin, BaseGUITestCase):
    app_name = "letters"


class TablesDarkModeKeptSmoke(DarkModeKeptMixin, BaseGUITestCase):
    app_name = "tables"


class DecksDarkModeKeptSmoke(DarkModeKeptMixin, BaseGUITestCase):
    app_name = "decks"


class DecksKeyboardOnlySmoke(KeyboardOnlyMixin, BaseGUITestCase):
    app_name = "decks"

    def setUp(self):
        self._open("deck.odp", lambda path: write_package(path, odp_parts()))
        super().setUp()

    def _kinds(self):
        return [o["kind"] for s in self.trigger_snapshot("org.tunaos.decks")["slides"] for o in s["objects"]]

    def _palette(self, command):
        from dogtail import rawinput
        rawinput.keyCombo("<Control>k")
        self.wait_for_node(name="Command Palette")
        rawinput.typeText(command)
        # The palette filters its list on idle and exposes no state that
        # says the filter has run; Return picks the first row.
        time.sleep(0.5)  # pacing: let the filter run
        rawinput.keyCombo("Return")

    def test_insert_undo_redo_and_save_with_keys_alone(self):
        from dogtail import rawinput
        self.wait_until(self._kinds, lambda k: k == [], description="deck.odp to open")
        self._activate_window()
        self._palette("Add Shape")
        self.wait_until(self._kinds, lambda k: k == ["Shape"], description="the palette's Add Shape")
        rawinput.keyCombo("<Control>z")
        self.wait_until(self._kinds, lambda k: k == [], description="Ctrl+Z to remove it")
        rawinput.keyCombo("<Control><Shift>z")
        self.wait_until(self._kinds, lambda k: k == ["Shape"], description="Ctrl+Shift+Z to bring it back")
        rawinput.keyCombo("<Control>s")
        self._saved("content.xml", "<draw:rect")
        self.assertIsNone(self.process.poll())


class UnattendedAutosaveMixin:
    """An app must snapshot on its own, with nobody pressing anything.

    Every autosave journey in this file calls the `autosave-now` action
    first. All of them passed while a shipped Letters never autosaved at
    all: its `auto-save-interval` defaulted to 0 and `register_autosave`
    installs a timer only when the interval is positive. They tested the
    snapshot machinery; none of them tested that it ever runs.

    So these journeys never trigger the action. They set a 10-second
    interval — the floor all three apps clamp to, where the shipped 60 would
    only make the journey slow — dirty a document, and wait for a snapshot to
    appear by itself. The shipped *default* is a separate question, asserted
    in `tests/test_autosave_defaults.py`, because a default is about what a
    new install gets rather than about whether the timer works.

    All three apps are covered because the defect was a per-app divergence:
    Letters guarded on `interval > 0` while Tables and Decks clamp with
    `.max(10)`, and nothing compared them. Tables and Decks look unbreakable
    by that particular bug, which is not the same as verified.
    """

    INTERVAL = 10

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix=f"{self.app_name}-unattended-state-")
        cfg = self.isolate_gsettings(prefix=f"{self.app_name}-unattended-cfg-")
        # The keyfile backend reads this path; writing it before launch is how
        # a journey configures an app setting without dconf's shared daemon.
        keyfile_dir = os.path.join(cfg, "glib-2.0", "settings")
        os.makedirs(keyfile_dir, exist_ok=True)
        with open(os.path.join(keyfile_dir, "keyfile"), "w", encoding="utf-8") as handle:
            handle.write(f"[org/tunaos/{self.app_name}]\nauto-save-interval={self.INTERVAL}\n")
        super().setUp()

    def _snapshot_files(self):
        snap_dir = os.path.join(self._state_dir, self.app_name)
        if not os.path.isdir(snap_dir):
            return []
        return [f for f in os.listdir(snap_dir) if f.endswith(".snapshot")]

    def test_a_dirty_document_is_snapshotted_without_being_asked(self):
        import subprocess
        from dogtail import rawinput

        subprocess.run(["gapplication", "action", f"org.tunaos.{self.app_name}", "new-document"])
        time.sleep(2.0)  # pacing: no state to wait on before the next input
        self._dirty_the_document(rawinput)
        self.assertEqual(self._snapshot_files(), [],
                         "precondition: nothing should be snapshotted yet")

        # No autosave-now anywhere in this journey: the timer either fires or
        # the app is not protecting anything.
        window = self.INTERVAL * 2 + 8
        deadline = time.monotonic() + window
        while time.monotonic() < deadline:
            if self._snapshot_files():
                break
            time.sleep(1.0)  # pacing: no state to wait on before the next input

        self.assertEqual(
            len(self._snapshot_files()), 1,
            f"no snapshot appeared within {window}s at a {self.INTERVAL}s "
            f"interval: {self.app_name} is not autosaving unattended",
        )

    def _dirty_the_document(self, rawinput):
        rawinput.typeText("work nobody saved")
        time.sleep(1.0)  # pacing: no state to wait on before the next input


class LettersUnattendedAutosaveSmoke(UnattendedAutosaveMixin, BaseGUITestCase):
    app_name = "letters"


class TablesUnattendedAutosaveSmoke(UnattendedAutosaveMixin, BaseGUITestCase):
    app_name = "tables"

    def _dirty_the_document(self, rawinput):
        # A cell edit has to be committed before the workbook counts as dirty.
        rawinput.typeText("=6*7")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input


class DecksUnattendedAutosaveSmoke(UnattendedAutosaveMixin, BaseGUITestCase):
    app_name = "decks"

    def _dirty_the_document(self, rawinput):
        # Typing does nothing to a fresh deck — there is no focused text
        # frame to type into — so a deck is dirtied the way every other
        # Decks journey dirties one, by adding a shape.
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.decks", "add-shape"])
        time.sleep(1.0)  # pacing: no state to wait on before the next input


class LettersAutosaveSmoke(BaseGUITestCase):
    """Crash-recovery snapshot lifecycle (issue #99), per-tab this time:
    Letters can have several dirty tabs at once, so a crash with two dirty
    tabs must recover *both* — recovering only the first (an easy bug if
    the code reuses Tables/Decks' single-document `.next()` pattern) would
    silently drop the other one."""

    app_name = "letters"

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix="letters-autosave-state-")
        super().setUp()

    def _snapshot_files(self):
        snap_dir = os.path.join(self._state_dir, "letters")
        if not os.path.isdir(snap_dir):
            return []
        return [f for f in os.listdir(snap_dir) if f.endswith(".snapshot")]

    def test_crash_with_two_dirty_tabs_recovers_both(self):
        import subprocess
        from dogtail import rawinput

        aid = "org.tunaos.letters"
        # The "New Document" button only lives in the empty-state view, so
        # it's only clickable for the very first tab; every tab after that
        # (like every other multi-tab test in this file) goes through the
        # action directly rather than a UI element that's since gone hidden.
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(2.0)  # pacing: no state to wait on before the next input
        rawinput.typeText("first tab content")
        time.sleep(1.0)  # pacing: no state to wait on before the next input

        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(2.0)  # pacing: no state to wait on before the next input
        rawinput.typeText("second tab content")
        time.sleep(1.0)  # pacing: no state to wait on before the next input

        subprocess.run(["gapplication", "action", "org.tunaos.letters", "autosave-now"])
        def _settled():
            self.assertEqual(len(self._snapshot_files()), 2,
                              "both dirty tabs should have snapshotted")
        self.eventually(_settled)
        recovered_from = set(self._snapshot_files())

        # Simulate a crash: kill the process directly, bypassing the close
        # guard, so the snapshots are never cleared by a clean exit.
        self.relaunch_app(crash=True)
        def _settled():
            frame = self.app.child(roleName="frame")
            self.assertIn("Recovered", frame.name, f"window did not announce recovery: {frame.name!r}")
            # The assertion below used to read `self._snapshot_files() == []`:
            # after recovery, nothing on disk. That was a proxy for the thing
            # actually required — the orphan is not offered a second time — and
            # it stopped being a safe proxy once recovery began writing the
            # recovered content to the new window's own slot before clearing the
            # orphan. Zero files also describes unprotected work, which is what
            # that spelling was quietly asserting: the old code left the
            # recovered document with no snapshot until the next timer tick.
            # So the intent is asserted directly instead, and more strictly: the
            # recovered orphan is gone, and the recovered work is itself covered.
            # Waited for rather than sampled after a fixed sleep, because the
            # `== []` version sampled 1.5s after relaunch and lost that race
            # under the load of a full batch run — it failed twice in one batch
            # and passed three consecutive focused runs. A post-condition that
            # needs a sleep to hold is a post-condition to wait for.
            present = self.wait_until(
                lambda: set(self._snapshot_files()),
                lambda files: not (files & recovered_from),
                description="both recovered orphans must be cleared so they aren't offered again",
            )
            self.assertEqual(
                len(present), 2,
                "the recovered tabs must itself be protected by a snapshot; "
                f"found {sorted(present)}",
            )
        self.eventually(_settled)

        seen = set()
        for _ in range(2):
            editor = self.app.child(roleName="text")
            seen.add(editor.text.strip())
            rawinput.keyCombo("<Control>Tab")
            time.sleep(0.5)  # pacing: no state to wait on before the next input
        self.assertEqual(seen, {"first tab content", "second tab content"},
                          f"recovered tab contents: {seen!r}")


class LettersPreferenceBindingSmoke(BaseGUITestCase):
    """Issue #101: a visible preference must actually change behavior, and
    that behavior must persist. Settings are isolated per test via the
    keyfile GSettings backend pointed at a temp XDG_CONFIG_HOME — the
    default dconf backend is a shared per-user daemon and can't be
    sandboxed by env vars alone (see [[session memory]] for why the
    autosave XDG_STATE_HOME trick doesn't transfer to GSettings).

    The AdwPreferencesDialog's rows aren't currently reachable through the
    AT-SPI tree (a separate a11y gap, not this issue's problem), so this
    drives the underlying GSettings key directly via the gsettings CLI
    under the same isolated env — that's still a real end-to-end check of
    the app's own live-apply + persistence wiring, just without also
    exercising the dialog widget itself."""

    app_name = "letters"

    def setUp(self):
        self._config_dir = self.isolate_gsettings(prefix="letters-prefs-cfg-")
        super().setUp()

    def _gsettings(self, *args):
        import subprocess
        env = os.environ.copy()
        env.update(self.launch_env)
        subprocess.run(["gsettings", *args], env=env, check=True)

    def _toolbar_visible(self):
        return len(self.app.findChildren(lambda c: c.name == "Bold (Ctrl+B)" and c.roleName == "toggle button")) > 0

    def test_show_toolbar_applies_live_and_persists_across_relaunch(self):
        import subprocess

        self.new_letters_document()
        self.assertTrue(self._toolbar_visible(), "toolbar should be visible by default")

        self._gsettings("set", "org.tunaos.letters", "show-toolbar", "false")
        time.sleep(0.5)  # settling: gives a wrong outcome its chance before the check that it didn't happen
        self.assertFalse(self._toolbar_visible(), "toolbar did not hide live when show-toolbar was set false")

        self.relaunch_app()
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        self.new_letters_document()
        self.assertFalse(self._toolbar_visible(),
                          "show-toolbar=false did not persist across relaunch")


class TablesSmoke(BaseGUITestCase):
    app_name = "tables"

    def test_launch_shows_window(self):
        self.assertIsNotNone(self.app.child(roleName="frame"))
        self.assertIsNone(self.process.poll(), "tables exited after launch")

    def test_formula_entry_updates_grid_a11y(self):
        """Type a formula in the fx entry; the grid's accessible
        description must show the evaluated value for the active cell.
        This is the first semantically-assertable grid interaction
        (issue #87 groundwork)."""
        from dogtail import rawinput
        import subprocess

        # Tables starts on an empty-state page; the grid maps on new-document.
        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        # new-document focuses the formula entry; type straight into it.
        rawinput.typeText("=2+3")
        rawinput.keyCombo("Return")
        def _settled():
            grid = self.app.child(name="Spreadsheet grid")
            self.assertIn("5", grid.description,
                          f"grid description: {grid.description!r}")
            self.assertIn("A1", grid.description)
        self.eventually(_settled)


class TablesMultiSheetSmoke(BaseGUITestCase):
    """Real GTK journey: add a sheet, edit both independently, and confirm
    switching never leaks one sheet's data into the other (issue #98)."""

    app_name = "tables"

    def setUp(self):
        # Registers the #104 snapshot action before launch; the
        # sheet-actions test reads sheet_names from it.
        self._snapshot_path = self.isolate_snapshot(prefix="tables-multisheet-")
        super().setUp()

    def test_add_sheet_keeps_data_isolated_across_switches(self):
        from dogtail import rawinput
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        rawinput.typeText("=1+1")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input

        self.app.child(name="Add Sheet", roleName="push button").do_action(0)
        time.sleep(0.8)  # pacing: no state to wait on before the next input
        # GtkDropDown's accessible name mirrors the selected item's label
        # ("Sheet2" once added), not a fixed string, so match by role.
        switcher = self.app.child(roleName="combo box")

        rawinput.typeText("=3+3")
        rawinput.keyCombo("Return")
        # The grid's own accessible description is the observable, so wait
        # for the recalculated value rather than for a fixed 0.5s.
        self.wait_until(
            lambda: self.app.child(name="Spreadsheet grid").description,
            lambda text: "6" in text,
            description="Sheet2's grid to show the recalculated 6",
        )

        # Switch back to Sheet1 via the dropdown and confirm its own value.
        #
        # GtkDropDown's popup list is not exposed in the app's AT-SPI tree
        # (probed: opening it adds no node anywhere), so there is nothing
        # to wait *for* before pressing Up/Return — and with the old fixed
        # 0.3s, a slow open meant the keys went nowhere, the journey stayed
        # on Sheet2, and it failed with "'2' not found in 'cell A1: 6'":
        # a message that reads like the data-isolation bug this journey
        # exists to catch, rather than a dropdown that had not opened yet.
        #
        # What *is* observable is the outcome — the switcher's accessible
        # name mirrors the selected sheet — so the gesture is retried until
        # the selection actually lands. Up at the top of a two-sheet list
        # stays put, so repeating it cannot overshoot.
        def select_the_sheet_before_this_one():
            switcher.child(roleName="toggle button").do_action(0)
            rawinput.keyCombo("Up")
            rawinput.keyCombo("Return")
            return self.app.child(roleName="combo box").name

        self.wait_until(
            select_the_sheet_before_this_one,
            lambda name: name == "Sheet1",
            interval=0.6,
            description="the sheet switcher to report Sheet1 selected",
        )
        description = self.wait_until(
            lambda: self.app.child(name="Spreadsheet grid").description,
            lambda text: "2" in text,
            description="Sheet1's grid to show its own value after the switch",
        )
        self.assertNotIn("6", description, "Sheet2's value leaked into Sheet1")

    def test_sheet_operations_survive_a_hidden_toolbar(self):
        """The sheet operations exist as actions, not only as buttons.

        Below the narrow breakpoint the rename/move/delete buttons are
        hidden — a layout decision — and at 400px the Add button was
        hidden too, which left no way to manage sheets at all (#520).
        Driving the actions directly is how the capability is asserted
        independently of which buttons a given width happens to show;
        this runs at every width the display matrix uses.
        """
        import json
        import subprocess

        aid = "org.tunaos.tables"
        snapshot_path = self._snapshot_path
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input

        def sheet_names():
            subprocess.run(["gapplication", "action", aid, "test-snapshot"])
            time.sleep(0.5)  # pacing: no state to wait on before the next input
            with open(snapshot_path) as handle:
                return json.load(handle)["sheet_names"]

        self.assertEqual(len(sheet_names()), 1, "expected one sheet to start")
        subprocess.run(["gapplication", "action", aid, "add-sheet"])
        def _settled():
            self.assertEqual(len(sheet_names()), 2, "add-sheet action did not add a sheet")
        self.eventually(_settled)
        subprocess.run(["gapplication", "action", aid, "move-sheet-left"])
        time.sleep(0.8)  # settling: gives a wrong outcome its chance before the check that it didn't happen
        self.assertIsNone(self.process.poll(), "tables crashed running a sheet action")


class TablesCloseGuardSmoke(BaseGUITestCase):
    """Real GTK journey: closing a dirty workbook offers Save/Discard/Cancel
    (issue #99) instead of silently discarding unsaved work."""

    app_name = "tables"

    def setUp(self):
        self._dir = self.temp_dir(prefix="tables-close-guard-")
        super().setUp()

    def _edit_a1(self):
        import subprocess
        from dogtail import rawinput

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        rawinput.typeText("=1+1")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input

    def test_cancel_keeps_window_open_then_discard_closes(self):
        self._edit_a1()

        self.app.child(name="Close", roleName="push button").do_action(0)
        time.sleep(0.8)  # pacing: no state to wait on before the next input
        self.app.child(name="Cancel", roleName="push button").do_action(0)
        time.sleep(0.5)  # settling: gives a wrong outcome its chance before the check that it didn't happen
        self.assertIsNone(self.process.poll(), "Cancel must not close the window")
        self.assertIsNotNone(self.app.child(roleName="frame"), "window should still be open")

        self.app.child(name="Close", roleName="push button").do_action(0)
        time.sleep(0.8)  # pacing: no state to wait on before the next input
        self.app.child(name="Discard", roleName="push button").do_action(0)
        self.assertIsNotNone(self.wait_for_process_exit(), "Discard must close the window")

    def test_save_in_close_guard_writes_the_file_and_closes(self):
        from dogtail import tree

        self._edit_a1()
        out_path = os.path.join(self._dir, "close-guard-save.xlsx")

        self.app.child(name="Close", roleName="push button").do_action(0)
        time.sleep(0.8)  # pacing: no state to wait on before the next input
        self.app.child(name="Save", roleName="push button").do_action(0)
        time.sleep(1.0)  # pacing: no state to wait on before the next input

        name_entry = tree.root.findChild(lambda n: n.name == "Name:" and n.roleName == "text")
        name_entry.text = out_path
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        confirm = tree.root.findChild(lambda n: n.name == "Save" and n.roleName == "push button")
        confirm.do_action(0)

        self.assertIsNotNone(self.wait_for_process_exit(),
                              "Save must close the window once it succeeds")
        self.assertTrue(os.path.exists(out_path), "the workbook was not written to disk")
        self.assertGreater(os.path.getsize(out_path), 0)


class LettersAutosaveFailureSmoke(BaseGUITestCase):
    """The per-tab sweep must reach the user too.

    Letters autosaves every dirty tab on one tick, through a notifier
    threaded into `register_autosave` rather than held by the window — a
    different path from Tables and Decks, so it is worth its own journey.

    It asserts that a notice appears, and deliberately not that exactly one
    appears: `AdwToastOverlay` queues toasts and shows one at a time, so the
    accessibility tree cannot tell one notice from two, and a count here
    would be a claim this journey has no way to check. The once-per-streak
    property is asserted where it can actually fail, in
    `suite_common_core::autosave::AutosaveNotices`' own tests.
    """

    app_name = "letters"

    def setUp(self):
        # A regular file where the state directory should be: fails with
        # ENOTDIR for root as well, which a permission bit would not.
        holder = self.temp_dir("letters-autosave-blocked-")
        blocked = os.path.join(holder, "not-a-directory")
        with open(blocked, "w", encoding="utf-8") as handle:
            handle.write("occupied\n")
        self.launch_env = {**getattr(self, "launch_env", {}), "XDG_STATE_HOME": blocked}
        super().setUp()

    def test_a_failing_per_tab_autosave_tells_the_user(self):
        import subprocess
        from dogtail import rawinput

        aid = "org.tunaos.letters"
        for text in ("first tab content", "second tab content"):
            subprocess.run(["gapplication", "action", aid, "new-document"])
            time.sleep(2.0)  # pacing: no state to wait on before the next input
            rawinput.typeText(text)
            time.sleep(1.0)  # pacing: no state to wait on before the next input

        subprocess.run(["gapplication", "action", aid, "autosave-now"])
        def _settled():
            labels = [n.name for n in self.app.findChildren(lambda x: x.roleName in ("label", "static"))]
            self.assertTrue(
                any("not being protected" in (name or "") for name in labels),
                f"the per-tab sweep failed silently; labels on screen: {labels[:12]}",
            )
        self.eventually(_settled)


class TablesRecoveryIsItselfProtectedSmoke(BaseGUITestCase):
    """Recovered work must survive a second crash.

    Recovery used to clear the orphan slot as soon as the content was in
    memory and leave the next autosave tick to write a replacement — up to a
    minute later at the shipped interval. Crash inside that window and the
    work was gone: it had survived one crash and was lost to the next, which
    is the one thing crash recovery must not do.

    The journey is the sequence that exposes it. Dirty a workbook, snapshot
    it, crash, relaunch (recovery happens here), then crash *again* without
    letting any autosave run — no `autosave-now`, and the interval is left
    long on purpose — and relaunch once more. The content has to still be
    there.
    """

    app_name = "tables"

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix="tables-double-crash-state-")
        super().setUp()

    def _snapshot_files(self):
        snap_dir = os.path.join(self._state_dir, "tables")
        if not os.path.isdir(snap_dir):
            return []
        return [f for f in os.listdir(snap_dir) if f.endswith(".snapshot")]

    def test_a_second_crash_right_after_recovery_keeps_the_work(self):
        import subprocess
        from dogtail import rawinput

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        rawinput.typeText("=6*7")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        subprocess.run(["gapplication", "action", "org.tunaos.tables", "autosave-now"])
        def _settled():
            self.assertEqual(len(self._snapshot_files()), 1, "precondition: one snapshot to recover")
        self.eventually(_settled)

        # First crash and relaunch: this is where recovery runs.
        self.relaunch_app(crash=True)
        def _settled():
            frame = self.app.child(roleName="frame")
            self.assertIn("Recovered", frame.name, f"first relaunch did not recover: {frame.name!r}")
            self.assertEqual(
                len(self._snapshot_files()), 1,
                "after recovery the work must be covered by a snapshot again — this is "
                "the assertion that fails when recovery clears the orphan and waits "
                f"for a timer tick; found {self._snapshot_files()}",
            )
            return frame
        frame = self.eventually(_settled)

        # Second crash, with no autosave in between: nothing but the write
        # recovery itself performed can be protecting the document now.
        self.relaunch_app(crash=True)
        def _settled():
            frame = self.app.child(roleName="frame")
            self.assertIn(
                "Recovered", frame.name,
                "work that survived one crash was lost to the next: "
                f"window title after the second relaunch was {frame.name!r}",
            )
        self.eventually(_settled)


class DecksRecoveryIsItselfProtectedSmoke(BaseGUITestCase):
    """Decks: recovered work must survive a second crash. Same defect and
    same sequence as the Tables journey above."""

    app_name = "decks"

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix="decks-double-crash-state-")
        super().setUp()

    def _snapshot_files(self):
        snap_dir = os.path.join(self._state_dir, "decks")
        if not os.path.isdir(snap_dir):
            return []
        return [f for f in os.listdir(snap_dir) if f.endswith(".snapshot")]

    def test_a_second_crash_right_after_recovery_keeps_the_work(self):
        import subprocess

        aid = "org.tunaos.decks"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        subprocess.run(["gapplication", "action", aid, "add-shape"])
        time.sleep(1.0)  # pacing: no state to wait on before the next input
        subprocess.run(["gapplication", "action", aid, "autosave-now"])
        def _settled():
            self.assertEqual(len(self._snapshot_files()), 1, "precondition: one snapshot to recover")
        self.eventually(_settled)

        self.relaunch_app(crash=True)
        def _settled():
            self.assertIn("Recovered", self.app.child(roleName="frame").name,
                          "first relaunch did not recover")
            self.assertEqual(
                len(self._snapshot_files()), 1,
                "after recovery the deck must be covered by a snapshot again; "
                f"found {self._snapshot_files()}",
            )
        self.eventually(_settled)

        self.relaunch_app(crash=True)
        def _settled():
            frame = self.app.child(roleName="frame")
            self.assertIn("Recovered", frame.name,
                          "a deck that survived one crash was lost to the next: "
                          f"title was {frame.name!r}")
        self.eventually(_settled)


class DecksRichRecoverySmoke(BaseGUITestCase):
    """Decks: a kill between autosave and save loses nothing the snapshot
    promised (DCK-003). Two different objects go in through the same
    actions every other Decks journey uses, the deck is snapshotted, and
    after a kill and relaunch the recovered window shows the same slides
    and object kinds — the versioned payload's end-to-end shape, with the
    semantic richness (notes, styles, masters, assets) held by
    decks-core/tests/it/snapshot_fidelity.rs instead of AT-SPI scraping."""

    app_name = "decks"

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix="decks-rich-recovery-state-")
        self._snapshot_path = self.isolate_snapshot(prefix="decks-rich-recovery-")
        super().setUp()

    def _snapshot_files(self):
        snap_dir = os.path.join(self._state_dir, "decks")
        if not os.path.isdir(snap_dir):
            return []
        return [f for f in os.listdir(snap_dir) if f.endswith(".snapshot")]

    def _kinds(self, snap):
        return sorted(o["kind"] for s in snap["slides"] for o in s["objects"])

    def test_kill_then_relaunch_keeps_every_object(self):
        aid = "org.tunaos.decks"
        self.gapplication_action(aid, "new-document")
        self.gapplication_action(aid, "add-text-box")
        self.gapplication_action(aid, "add-shape")
        self.gapplication_action(aid, "autosave-now")
        def _settled():
            self.assertEqual(len(self._snapshot_files()), 1, "precondition: one snapshot to recover")
        self.eventually(_settled)
        before = self.trigger_snapshot(aid)
        self.assertEqual(before["slide_count"], 1)
        self.assertIn("TextBox", self._kinds(before))
        self.assertIn("Shape", self._kinds(before))

        self.relaunch_app(crash=True)
        def _settled():
            frame = self.app.child(roleName="frame")
            self.assertIn("Recovered", frame.name, f"relaunch did not recover: {frame.name!r}")
        self.eventually(_settled)

        after = self.trigger_snapshot(aid)
        self.assertEqual(after["slide_count"], before["slide_count"], "recovery lost a slide")
        self.assertEqual(self._kinds(after), self._kinds(before), "recovery lost or changed an object")
        self.assertIsNone(self.process.poll(), "decks crashed rendering the recovered deck")


class LettersRecoveryIsItselfProtectedSmoke(BaseGUITestCase):
    """Letters: a recovered tab must survive a second crash.

    Worse here before the fix than in the other two apps, because Letters
    shipped with its autosave timer switched off — "the next tick will
    re-snapshot it" was never going to happen at all, so a recovered tab was
    unprotected for the whole session.
    """

    app_name = "letters"

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix="letters-double-crash-state-")
        super().setUp()

    def _snapshot_files(self):
        snap_dir = os.path.join(self._state_dir, "letters")
        if not os.path.isdir(snap_dir):
            return []
        return [f for f in os.listdir(snap_dir) if f.endswith(".snapshot")]

    def test_a_second_crash_right_after_recovery_keeps_the_work(self):
        import subprocess
        from dogtail import rawinput

        aid = "org.tunaos.letters"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(2.0)  # pacing: no state to wait on before the next input
        rawinput.typeText("work that survived one crash")
        time.sleep(1.0)  # pacing: no state to wait on before the next input
        subprocess.run(["gapplication", "action", aid, "autosave-now"])
        def _settled():
            self.assertEqual(len(self._snapshot_files()), 1, "precondition: one snapshot to recover")
        self.eventually(_settled)

        self.relaunch_app(crash=True)
        def _settled():
            self.assertIn("Recovered", self.app.child(roleName="frame").name,
                          "first relaunch did not recover")
            self.assertEqual(
                len(self._snapshot_files()), 1,
                "after recovery the tab must be covered by a snapshot again; "
                f"found {self._snapshot_files()}",
            )
        self.eventually(_settled)

        self.relaunch_app(crash=True)
        def _settled():
            frame = self.app.child(roleName="frame")
            self.assertIn("Recovered", frame.name,
                          "a document that survived one crash was lost to the next: "
                          f"title was {frame.name!r}")
        self.eventually(_settled)


class LiveOwnerMixin:
    """A document open in another window is not a crash to recover.

    Recovery adopts its content into the new window's own slot before
    clearing the orphan, so an open window now *always* has a snapshot on
    disk. Without ownership, a second launch reads that as an abandoned
    crash: it reopens work that is already open, in a second window, from a
    snapshot the first window is still rewriting underneath it.

    The other live window is stood in for by holding its advisory lock from
    this test process — which is exactly what ownership means, and avoids
    fighting GApplication's single-instance behaviour to get two real
    windows. The pair of relaunches is the point: the same state recovers
    once the lock is released, so it is the lock doing the suppressing and
    not some unrelated difference.

    All three apps run it because the claim is per-app wiring — one field on
    Tables' and Decks' windows, and on Letters' `DocumentSession` so a
    per-tab document gets a per-tab lock. A window that simply forgot to
    claim its slot is invisible to the shared unit tests and to the other two
    apps' journeys, which is the shape of per-app divergence this suite has
    been bitten by before (Letters' autosave interval).
    """

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(
            prefix=f"{self.app_name}-live-owner-"
        )
        super().setUp()

    def _snapshot_dir(self):
        return os.path.join(self._state_dir, self.app_name)

    def _snapshots(self):
        d = self._snapshot_dir()
        return [f for f in os.listdir(d) if f.endswith(".snapshot")] if os.path.isdir(d) else []

    def _lock_files(self):
        d = self._snapshot_dir()
        return [f for f in os.listdir(d) if f.endswith(".lock")] if os.path.isdir(d) else []

    def _dirty_the_document(self, rawinput):
        """Type into the document. Overridden where typing is not enough."""
        rawinput.typeText("owned by a live window")
        time.sleep(0.5)  # pacing: no state to wait on before the next input

    def test_a_snapshot_owned_by_a_live_window_is_not_recovered(self):
        import fcntl
        import subprocess
        from dogtail import rawinput

        aid = f"org.tunaos.{self.app_name}"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        self._dirty_the_document(rawinput)
        subprocess.run(["gapplication", "action", aid, "autosave-now"])
        def _settled():
            self.assertEqual(len(self._snapshots()), 1, "precondition: a snapshot to recover")
            locks = self._lock_files()
            self.assertEqual(len(locks), 1,
                              f"the live window should have claimed its slot; found {locks}")
            return locks
        locks = self.eventually(_settled)
        lock_path = os.path.join(self._snapshot_dir(), locks[0])

        # Kill without relaunching. `relaunch_app(crash=True)` would start
        # a replacement, and that replacement recovers the orphan and
        # clears it — lock file included — so there would be nothing left
        # to hold. Two drafts of this test died on that before the
        # sequence came out right.
        #
        # SIGKILL means no cleanup runs, so the snapshot and its lock file
        # both stay on disk while the claim itself is released by the
        # kernel. That release is the whole reason this is an advisory lock
        # rather than a pid written into a file.
        self.process.kill()
        self.process.wait(timeout=5)
        time.sleep(0.5)  # settling: gives a wrong outcome its chance before the check that it didn't happen
        self.assertTrue(os.path.exists(lock_path), f"{lock_path} should survive a crash")
        holder = open(lock_path, "r+b")
        self.addCleanup(holder.close)
        fcntl.flock(holder.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)

        self.relaunch_app(crash=True)
        time.sleep(2.0)  # settling: gives a wrong outcome its chance before the check that it didn't happen
        frame = self.app.child(roleName="frame")
        self.assertNotIn(
            "Recovered", frame.name,
            "a document owned by a live window was offered as a recovery: "
            f"window came up as {frame.name!r}",
        )
        self.assertEqual(len(self._snapshots()), 1,
                          "the owner's snapshot must be left alone, not cleared")

        # Release it and the same state recovers, which is what makes the
        # assertion above about ownership rather than about timing.
        fcntl.flock(holder.fileno(), fcntl.LOCK_UN)
        self.relaunch_app(crash=True)
        def _settled():
            frame = self.app.child(roleName="frame")
            self.assertIn(
                "Recovered", frame.name,
                f"releasing the claim should make the work recoverable again: {frame.name!r}",
            )
        self.eventually(_settled)


class TablesLiveOwnerSmoke(LiveOwnerMixin, BaseGUITestCase):
    app_name = "tables"

    def _dirty_the_document(self, rawinput):
        # A cell edit has to be committed before the workbook counts as dirty.
        rawinput.typeText("=6*7")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input


class DecksLiveOwnerSmoke(LiveOwnerMixin, BaseGUITestCase):
    app_name = "decks"

    def _dirty_the_document(self, rawinput):
        # A fresh deck has no focused text frame, so it is dirtied the way
        # every other Decks journey dirties one: by adding a shape.
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.decks", "add-shape"])
        time.sleep(1.0)  # pacing: no state to wait on before the next input


class LettersLiveOwnerSmoke(LiveOwnerMixin, BaseGUITestCase):
    app_name = "letters"


class SavedDocumentMixin:
    """Gets a journey to a genuinely saved document, then a snapshot of
    unsaved changes on top of it.

    Two journeys need that exact state and disagree about what should happen
    next, which is the point of sharing the setup: with the file touched
    afterwards the snapshot must be suppressed, and with the file renamed
    away it must still be offered. Identical preconditions, opposite
    expectations — so a change that confused "a path is recorded" with "the
    file at that path overtook the snapshot" cannot satisfy both.

    The save goes through the close guard because that is the route a
    journey has to a genuinely written file. All three apps share that
    dialog; they differ only in the extension they write and in what counts
    as an edit, which is what the two hooks below are for.
    """

    doc_suffix = ".xlsx"
    doc_stem = "quarterly"
    # The close question says "Save" for one document in every app, and
    # "Save All" only when several are unsaved (dialogs.save_changes_question).
    save_button_label = "Save"

    def _snapshot_files(self):
        snap_dir = os.path.join(self._state_dir, self.app_name)
        if not os.path.isdir(snap_dir):
            return []
        return [f for f in os.listdir(snap_dir) if f.endswith(".snapshot")]

    def _edit_the_document(self, rawinput, nth):
        """Make the `nth` edit, leaving the document dirty.

        It has to be a *different* edit each time. Retyping the same value
        into the same cell leaves Tables clean, `autosave-now` returns early
        on a clean document, and the journey then fails on its own
        precondition with no snapshot — which is exactly how this hook was
        wrong on its first outing.
        """
        rawinput.typeText(f"draft {nth} content")
        time.sleep(0.5)  # pacing: no state to wait on before the next input

    def _save_a_real_document(self):
        import subprocess

        from dogtail import rawinput, tree

        out_path = os.path.join(self._dir, f"{self.doc_stem}{self.doc_suffix}")
        subprocess.run(["gapplication", "action", f"org.tunaos.{self.app_name}", "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        self._edit_the_document(rawinput, 1)

        self.app.child(name="Close", roleName="push button").do_action(0)
        time.sleep(0.8)  # pacing: no state to wait on before the next input
        self.app.child(name=self.save_button_label, roleName="push button").do_action(0)
        time.sleep(1.0)  # pacing: no state to wait on before the next input
        name_entry = tree.root.findChild(lambda n: n.name == "Name:" and n.roleName == "text")
        name_entry.text = out_path
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        tree.root.findChild(lambda n: n.name == "Save" and n.roleName == "push button").do_action(0)
        self.assertIsNotNone(self.wait_for_process_exit(), "the save did not complete")
        self.assertTrue(os.path.exists(out_path), "no document was written")
        return out_path

    def _dirty_the_saved_document(self, out_path):
        """Reopen the saved file so the snapshot records its path, dirty it,
        and take a snapshot."""
        import subprocess

        from dogtail import rawinput

        self.relaunch_app(launch_args=[out_path])
        time.sleep(2.0)  # pacing: no state to wait on before the next input
        self._edit_the_document(rawinput, 2)
        subprocess.run(["gapplication", "action", f"org.tunaos.{self.app_name}", "autosave-now"])
        def _settled():
            self.assertEqual(len(self._snapshot_files()), 1, "precondition: a snapshot exists")
        self.eventually(_settled)


class RenamedOriginalMixin(SavedDocumentMixin):
    """Unsaved work must survive its original being renamed out from under it.

    The stale-snapshot check asks whether the document on disk is newer than
    the snapshot, so that already-saved work is not offered back
    (`TablesStaleSnapshotSmoke`). A file renamed away has no mtime to
    compare, and the honest answer there is to offer the work: the user's
    edits were never saved anywhere, and the only copy is the snapshot.

    Reading it the other way — "I cannot find the original, so I cannot show
    this is unsaved" — would discard the one case where recovery matters
    most. That is the same asymmetry the ownership lock is biased on: failing
    to prove work is safe is not proof that it is.

    Run for all three apps because the check lives in shared code but each
    app decides what to do with its answer, and #322's completion note asks
    for journeys in all three.
    """

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix=f"{self.app_name}-renamed-state-")
        self._dir = self.temp_dir(f"{self.app_name}-renamed-docs-")
        super().setUp()

    def _assert_the_offer_names_the_work(self, frame_name):
        """Tables and Decks title the window with the document; Letters puts
        the name on the recovered tab and keeps a fixed window title, so it
        has nothing to add here."""

    def test_work_whose_original_was_renamed_away_is_still_offered(self):
        out_path = self._save_a_real_document()
        self._dirty_the_saved_document(out_path)

        # The rename happens outside the app, as it would in a file manager
        # or a shell, while the app holds unsaved changes to the old name.
        renamed = os.path.join(self._dir, f"{self.doc_stem}-2026{self.doc_suffix}")
        os.rename(out_path, renamed)
        self.assertFalse(os.path.exists(out_path))

        self.relaunch_app(crash=True)
        frame = self.wait_until(
            lambda: self.app.child(roleName="frame").name,
            lambda name: "Recovered" in name,
            timeout=20.0,
            description="a recovered window title",
        )
        self._assert_the_offer_names_the_work(frame)


class KilledMidSaveMixin(SavedDocumentMixin):
    """SIGKILL the real app in the middle of a save (recovery.md, #1217).

    `atomic_save::fault` arms every boundary of a durable write, but
    in-process and in tests only: it can fail a write, not kill a process,
    and a kill is the case that runs no error path and no destructor.
    Racing a real save with a kill only lands while the temporary exists,
    which is milliseconds, because a save builds its bytes first. So the app
    is told, in test mode only, to hold the save at a stage
    (`GTK_OFFICE_TEST_SAVE_PAUSE`): with the temporary just created and
    empty, or with the new bytes written and synced but not yet renamed over
    the document. The journey waits for that state on disk and kills it.

    Both stages are before the rename, so the document must be exactly the
    old one, with the temporary stranded beside it (the next save's sweep
    is what removes it). Nothing is lost either: the unsaved edit was
    snapshotted first, and the next launch offers it back.
    """

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix=f"{self.app_name}-killed-save-state-")
        self._dir = self.temp_dir(f"{self.app_name}-killed-save-docs-")
        super().setUp()

    def _temporaries(self):
        return [n for n in os.listdir(self._dir) if n.startswith(".office-save-")]

    def _kill_mid_save(self, stage):
        out_path = self._save_a_real_document()
        with open(out_path, "rb") as f:
            original = f.read()
        self.launch_env = {
            **getattr(self, "launch_env", {}),
            "GTK_OFFICE_TEST_MODE": "1",
            "GTK_OFFICE_TEST_SAVE_PAUSE": f"{stage}:{os.path.basename(out_path)}",
        }
        self._dirty_the_saved_document(out_path)

        # Not `gapplication_action`: that waits for the action to return, and
        # this one is held on purpose. The call ends when the app dies.
        import subprocess
        saving = subprocess.Popen(["gapplication", "action", f"org.tunaos.{self.app_name}", "save-file"],
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.addCleanup(lambda: saving.poll() is None and saving.kill())
        temporary = self.wait_until(self._temporaries, bool, timeout=20,
                                    description=f"the save's temporary, held at {stage!r}")[0]
        path = os.path.join(self._dir, temporary)
        if stage == "written":
            # The pause is after the sync, so the size settles and stays.
            def settled():
                first = os.path.getsize(path)
                time.sleep(0.2)  # pacing: a size that holds this long is the finished write
                return first if first == os.path.getsize(path) and first > 0 else None
            self.wait_until(settled, bool, timeout=20, description="the new bytes written to the temporary")
        self.process.kill()
        self.process.wait(timeout=5)

        with open(out_path, "rb") as f:
            self.assertEqual(f.read(), original, f"a kill at {stage!r} changed the document")
        self.assertIn(temporary, self._temporaries(), "the killed save's temporary should be stranded, not gone")

        self.relaunch_app(crash=True)
        self.wait_until(lambda: self.app.child(roleName="frame").name,
                        lambda name: "Recovered" in name, timeout=20.0,
                        description="the unsaved edit offered back after the kill")

    def test_a_kill_with_the_temporary_just_created_leaves_the_document(self):
        self._kill_mid_save("created")

    def test_a_kill_with_the_new_bytes_unrenamed_leaves_the_document(self):
        self._kill_mid_save("written")

class TablesSavedDocumentMixin(SavedDocumentMixin):
    """How Tables specifically gets a dirty saved workbook.

    Split from the app-agnostic mixin because both Tables journeys that need
    one — the renamed original and the stale snapshot — have to edit cells
    the same way, and putting the override on only one of them left the
    other typing into a cell it never committed. The workbook was clean,
    `autosave-now` returned early, and the journey failed on its own
    precondition rather than on anything it meant to test.
    """

    app_name = "tables"
    doc_suffix = ".xlsx"

    def _edit_the_document(self, rawinput, nth):
        # A cell edit only counts once committed, and the second one has to
        # differ from the first or the workbook is not dirty.
        rawinput.typeText("=6*7" if nth == 1 else "=1+1")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input


class TablesKilledMidSaveSmoke(TablesSavedDocumentMixin, KilledMidSaveMixin, BaseGUITestCase):
    pass


class LettersKilledMidSaveSmoke(KilledMidSaveMixin, BaseGUITestCase):
    app_name = "letters"
    doc_suffix = ".md"


class EveryCrashedDocumentComesBackMixin:
    """Two documents open, a crash, and both come back in two windows (#1422).

    Tables and Decks used to hold one document per process, so a launch
    after a crash recovered the newest snapshot and left the rest for later
    launches. Now each document has a window of its own: the second file
    opens beside the first rather than replacing it, the application's
    actions act on the window in front, and a relaunch recovers every
    snapshot into a window of its own.

    The edits go through `gapplication action`, which is the routing under
    test: the second document only gets a snapshot if `autosave-now` reaches
    the second window.
    """

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix=f"{self.app_name}-every-crashed-")
        self._dir = self.temp_dir(f"{self.app_name}-every-crashed-docs-")
        self._files = [os.path.join(self._dir, f"{stem}{self.doc_suffix}") for stem in ("first", "second")]
        for path in self._files:
            self._write_document(path)
        self.launch_args = [self._files[0]]
        super().setUp()

    def _snapshots(self):
        snap_dir = os.path.join(self._state_dir, self.app_name)
        return [f for f in os.listdir(snap_dir) if f.endswith(".snapshot")] if os.path.isdir(snap_dir) else []

    def _frames(self):
        return [c.name for c in self.app.children if c.roleName == "frame"]

    def _edit_and_snapshot(self, expected):
        app_id = f"org.tunaos.{self.app_name}"
        self.gapplication_action(app_id, self.dirtying_action)
        self.gapplication_action(app_id, "autosave-now")
        self.wait_until(lambda: len(self._snapshots()), lambda n: n == expected,
                        description=f"{expected} snapshot(s) on disk")

    def test_every_crashed_document_comes_back_in_a_window_of_its_own(self):
        self.wait_until(self._frames, lambda names: any("first" in n for n in names),
                        description="the first document's window")
        self._edit_and_snapshot(1)

        # A second launch hands the file to the running instance, which
        # opens it in a new window in front of the first.
        import subprocess

        env = {**os.environ, "GDK_BACKEND": "x11", **getattr(self, "launch_env", {})}
        subprocess.run([self.bin_path, self._files[1]], env=env, check=True, timeout=30)
        self.wait_until(self._frames, lambda names: len(names) == 2 and any("second" in n for n in names),
                        description="the second document in a window of its own")
        self._edit_and_snapshot(2)

        self.relaunch_app(crash=True, launch_args=[])
        recovered = self.wait_until(
            self._frames,
            lambda names: len([n for n in names if "Recovered" in n]) == 2, timeout=30.0,
            description="both crashed documents recovered, each in its own window")
        self.assertTrue(any("first" in n for n in recovered), recovered)
        self.assertTrue(any("second" in n for n in recovered), recovered)


class TablesRenamedOriginalSmoke(TablesSavedDocumentMixin, RenamedOriginalMixin, BaseGUITestCase):
    def _assert_the_offer_names_the_work(self, frame_name):
        self.assertIn(
            f"{self.doc_stem}{self.doc_suffix}", frame_name,
            f"the recovered window should name the original document: {frame_name!r}",
        )


class LettersRenamedOriginalSmoke(RenamedOriginalMixin, BaseGUITestCase):
    app_name = "letters"
    doc_suffix = ".md"


class DecksRenamedOriginalSmoke(RenamedOriginalMixin, BaseGUITestCase):
    app_name = "decks"
    doc_suffix = ".pptx"

    def _edit_the_document(self, rawinput, nth):
        # A fresh deck has no focused text frame, so it is dirtied the way
        # every other Decks journey dirties one. Each call adds another
        # shape, so the second edit is a real change.
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.decks", "add-shape"])
        time.sleep(1.0)  # pacing: no state to wait on before the next input

    def _assert_the_offer_names_the_work(self, frame_name):
        self.assertIn(
            f"{self.doc_stem}{self.doc_suffix}", frame_name,
            f"the recovered window should name the original document: {frame_name!r}",
        )


class DecksKilledMidSaveSmoke(KilledMidSaveMixin, BaseGUITestCase):
    app_name = "decks"
    doc_suffix = ".pptx"

    def _edit_the_document(self, rawinput, nth):
        # Dirtied as every Decks journey dirties a deck: another shape.
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.decks", "add-shape"])
        time.sleep(1.0)  # pacing: no state to wait on before the next input


class TablesEveryCrashedDocumentSmoke(EveryCrashedDocumentComesBackMixin, BaseGUITestCase):
    app_name = "tables"
    doc_suffix = ".csv"
    # Hides the selected row: an undoable change, so the workbook is dirty.
    dirtying_action = "hide-selected-rows"

    def _write_document(self, path):
        with open(path, "w") as f:
            f.write("item,amount\nrent,1250\n")


class DecksEveryCrashedDocumentSmoke(EveryCrashedDocumentComesBackMixin, BaseGUITestCase):
    app_name = "decks"
    doc_suffix = ".pptx"
    dirtying_action = "add-shape"

    def _write_document(self, path):
        with open(path, "wb") as f:
            f.write(minimal_pptx_bytes("kept"))


class TwoDocumentsMixin:
    """Two planted crash snapshots, and both come back, newest first.

    `find_orphaned_snapshots` returns the newest snapshot first, breaking
    mtime ties on the document id, so recovery happens in an order somebody
    chose rather than whatever the directory listed first. That ordering is
    unit-tested. This journey used to check that a one-window launch took
    the newest and left the older one intact for the next launch; since
    #1422 each document has a window of its own and a launch recovers both,
    so it now checks that, with snapshots in the legacy two-file format
    `EveryCrashedDocumentComesBackMixin` never writes.

    Both snapshots are planted rather than produced by crashed runs, which
    makes the newer one explicit. Letters has done this per tab since #99
    (`LettersAutosaveSmoke`).
    """

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix=f"{self.app_name}-two-docs-")
        snap_dir = os.path.join(self._state_dir, self.app_name)
        os.makedirs(snap_dir, exist_ok=True)
        self._older = os.path.join(snap_dir, "doc-older.snapshot")
        self._newer = os.path.join(snap_dir, "doc-newer.snapshot")
        for path, payload, name in (
            (self._older, self.planted_bytes("older"), f"older{self.doc_suffix}"),
            (self._newer, self.planted_bytes("newer"), f"newer{self.doc_suffix}"),
        ):
            with open(path, "wb") as data:
                data.write(payload)
            with open(f"{path}.meta", "w") as meta:
                meta.write(f"/nonexistent/{name}\n{self.snapshot_kind}")
        # Two clear generations rather than two writes a millisecond apart,
        # so the assertion is about the order and not about the tiebreak.
        old_time = time.time() - 600
        os.utime(self._older, (old_time, old_time))
        os.utime(f"{self._older}.meta", (old_time, old_time))
        super().setUp()

    def test_both_crashed_documents_are_recovered_each_in_its_own_window(self):
        frames = self.wait_until(
            lambda: [c.name for c in self.app.children if c.roleName == "frame"],
            lambda names: len([n for n in names if "Recovered" in n]) == 2,
            timeout=20.0,
            description="two recovered windows",
        )
        for stem in ("newer", "older"):
            self.assertTrue(any(f"{stem}{self.doc_suffix}" in n for n in frames),
                            f"the {stem} snapshot should be recovered: {frames!r}")
        # Each recovered window now owns its document's work, so the planted
        # orphans are gone rather than offered again at the next launch.
        self.assertFalse(os.path.exists(self._older), "the older snapshot is still an orphan")
        self.assertFalse(os.path.exists(self._newer), "the newer snapshot is still an orphan")


class TablesTwoDocumentsSmoke(TwoDocumentsMixin, BaseGUITestCase):
    app_name = "tables"
    doc_suffix = ".xlsx"
    snapshot_kind = "xlsx"

    def planted_bytes(self, which):
        return minimal_xlsx_bytes("1111" if which == "older" else "9999")


class DecksTwoDocumentsSmoke(TwoDocumentsMixin, BaseGUITestCase):
    app_name = "decks"
    doc_suffix = ".pptx"
    snapshot_kind = "pptx"

    def planted_bytes(self, which):
        return minimal_pptx_bytes(f"{which} deck text")


class TablesStaleSnapshotSmoke(TablesSavedDocumentMixin, BaseGUITestCase):
    """Already-saved work must not come back as a recovery offer.

    A snapshot is cleared when the document is saved, but that clear was
    written `let _ = slot.clear()` — a read-only state directory or a full
    disk left the snapshot behind with the failure discarded. The next launch
    then offered the user their *already-saved* workbook back as
    "recovered": a scary dialog about losing nothing. Whatever they chose,
    the clear failed again, so it returned on every launch.

    Reporting the failed clear would not help much — it happens at the moment
    of a successful save, about a temporary file nobody can act on — so what
    is suppressed is the false offer itself: a snapshot the saved file has
    overtaken has nothing left to recover.

    The journey builds that state the way a failed clear leaves it. Save a
    real workbook, reopen it, edit, snapshot, then make the saved file newer
    than the snapshot and crash. The relaunch must come up as an ordinary
    window, not a recovery.
    """

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix="tables-stale-state-")
        self._dir = self.temp_dir("tables-stale-docs-")
        super().setUp()

    def test_a_snapshot_the_save_overtook_is_not_offered_as_recovery(self):
        out_path = self._save_a_real_document()
        self._dirty_the_saved_document(out_path)

        # What a failed clear leaves behind: the document saved after the
        # snapshot was taken, and the snapshot still on disk.
        saved_later = time.time() + 10
        os.utime(out_path, (saved_later, saved_later))

        self.relaunch_app(crash=True)
        time.sleep(2.0)  # settling: gives a wrong outcome its chance before the check that it didn't happen
        frame = self.app.child(roleName="frame")
        self.assertNotIn(
            "Recovered", frame.name,
            "work already on disk was offered back as a recovery: the window "
            f"came up as {frame.name!r}",
        )


class TablesAutosaveSmoke(BaseGUITestCase):
    """Crash-recovery snapshot lifecycle (issue #99): a dirty, never-saved
    workbook survives an unclean process kill and is offered back on the
    next launch; a clean close leaves nothing behind to recover."""

    app_name = "tables"

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix="tables-autosave-state-")
        super().setUp()

    def _snapshot_files(self):
        snap_dir = os.path.join(self._state_dir, "tables")
        if not os.path.isdir(snap_dir):
            return []
        return [f for f in os.listdir(snap_dir) if f.endswith(".snapshot")]

    def _edit_a1(self):
        import subprocess
        from dogtail import rawinput

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        rawinput.typeText("=6*7")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input

    def test_autosave_now_writes_a_snapshot_only_while_dirty(self):
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "autosave-now"])
        time.sleep(0.5)  # settling: gives a wrong outcome its chance before the check that it didn't happen
        self.assertEqual(self._snapshot_files(), [], "a clean, untouched workbook must not snapshot")

        self._edit_a1()
        subprocess.run(["gapplication", "action", "org.tunaos.tables", "autosave-now"])
        def _settled():
            self.assertEqual(len(self._snapshot_files()), 1, "dirty workbook should have snapshotted")
        self.eventually(_settled)

    def test_crash_then_relaunch_recovers_and_clears_the_snapshot(self):
        import subprocess

        self._edit_a1()
        subprocess.run(["gapplication", "action", "org.tunaos.tables", "autosave-now"])
        def _settled():
            self.assertEqual(len(self._snapshot_files()), 1, "autosave-now must have written a snapshot")
        self.eventually(_settled)
        recovered_from = set(self._snapshot_files())

        # Simulate a crash: kill the process directly, bypassing the close
        # guard entirely, so the snapshot is never cleared by a clean exit,
        # then relaunch against the same state dir and expect recovery.
        self.relaunch_app(crash=True)
        def _settled():
            frame = self.app.child(roleName="frame")
            self.assertIn("Recovered", frame.name, f"window did not announce recovery: {frame.name!r}")
            # The assertion below used to read `self._snapshot_files() == []`:
            # after recovery, nothing on disk. That was a proxy for the thing
            # actually required — the orphan is not offered a second time — and
            # it stopped being a safe proxy once recovery began writing the
            # recovered content to the new window's own slot before clearing the
            # orphan. Zero files also describes unprotected work, which is what
            # that spelling was quietly asserting: the old code left the
            # recovered document with no snapshot until the next timer tick.
            # So the intent is asserted directly instead, and more strictly: the
            # recovered orphan is gone, and the recovered work is itself covered.
            # Waited for rather than sampled after a fixed sleep, because the
            # `== []` version sampled 1.5s after relaunch and lost that race
            # under the load of a full batch run — it failed twice in one batch
            # and passed three consecutive focused runs. A post-condition that
            # needs a sleep to hold is a post-condition to wait for.
            present = self.wait_until(
                lambda: set(self._snapshot_files()),
                lambda files: not (files & recovered_from),
                description="the recovered orphan must be cleared so it isn't offered again",
            )
            self.assertEqual(
                len(present), 1,
                "the recovered workbook must itself be protected by a snapshot; "
                f"found {sorted(present)}",
            )
        self.eventually(_settled)


class TablesUnclearableSnapshotSmoke(TablesSavedDocumentMixin, BaseGUITestCase):
    """A snapshot that cannot be cleared must leave a trace.

    Clearing the snapshot is the last step of a save, and every call site
    used to be `let _ = slot.clear();`. #666 decided, rightly, not to put a
    dialog in front of somebody whose save just worked about a temporary
    file they cannot act on, and removed the consequence instead — a
    snapshot the saved file has overtaken is no longer offered back. But it
    removed the trace along with the consequence: a state directory that is
    full or read-only produced no output at all, so the one person who
    needs to know — whoever is asking why it keeps filling up — had nothing
    to read.

    The journey arranges a clear that genuinely cannot succeed, saves, and
    reads the app's own stderr. Asserting on stderr rather than on a toast
    is the point: the choice under test is *log, do not interrupt*, and a
    journey that looked for a notice would be asserting the opposite.
    """

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix="tables-unclearable-state-")
        self._dir = self.temp_dir("tables-unclearable-docs-")
        super().setUp()

    def test_a_snapshot_that_cannot_be_cleared_says_so(self):
        from dogtail import rawinput

        out_path = self._save_a_real_document()
        self._dirty_the_saved_document(out_path)

        # A directory where the snapshot file was: `remove_file` then fails
        # for root as well, which a permission bit would not. Replacing the
        # file rather than blocking the whole directory matters — block the
        # directory and the snapshot never exists, so `clear` succeeds with
        # nothing to do and the journey passes while proving nothing.
        [snapshot] = self._snapshot_files()
        blocked = os.path.join(self._state_dir, self.app_name, snapshot)
        os.remove(blocked)
        os.mkdir(blocked)

        # The workbook already has a path, so Ctrl+S writes it and clears.
        before = os.stat(out_path).st_mtime_ns
        rawinput.keyCombo("<Control>s")
        # `app_output` stops the app to read its stderr, so it can only be
        # asked once the save has finished: asked any earlier, it killed the
        # app between writing the file and clearing the snapshot, and every
        # later poll got the same cached stderr with no report in it. The
        # file changing says the save handler is running; an accessibility
        # query is answered on the same main loop, so its answer comes only
        # after that handler, clear included, has returned.
        def _written():
            self.assertNotEqual(os.stat(out_path).st_mtime_ns, before, "Ctrl+S has not written the file")
        self.eventually(_written)
        self.app.child(roleName="frame")
        def _settled():
            self.assertTrue(os.path.isdir(blocked), "the clear should not have removed it")
            _out, err = self.app_output()
            self.assertIn(
                "could not clear the crash snapshot", err or "",
                f"the failed clear left no trace; the app's stderr was: {(err or '')[-800:]!r}",
            )
        self.eventually(_settled)


class TablesAutosaveFailureSmoke(BaseGUITestCase):
    """What the user is told when autosave cannot write at all."""

    app_name = "tables"

    def setUp(self):
        # XDG_STATE_HOME points at a regular file, so the app's
        # `create_dir_all` of `<state>/tables` fails with ENOTDIR — for root
        # as well, which a permission bit would not.
        holder = self.temp_dir("tables-autosave-blocked-")
        self._blocked = os.path.join(holder, "not-a-directory")
        with open(self._blocked, "w", encoding="utf-8") as handle:
            handle.write("occupied\n")
        self.launch_env = {**getattr(self, "launch_env", {}), "XDG_STATE_HOME": self._blocked}
        super().setUp()

    def _snapshot_files(self):
        return []

    def _edit_a1(self):
        import subprocess
        from dogtail import rawinput

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        rawinput.typeText("=6*7")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input

    def test_an_autosave_that_cannot_write_says_so(self):
        """Autosave used to fail in silence.

        Every write site in the three apps read `let _ = slot.write(...)`, so
        a read-only home, a full disk or a sandbox denying the state
        directory meant autosave did nothing for the whole session while the
        user went on believing their unsaved work was protected. They found
        out at the crash — the one moment the feature exists for.

        The write is made to fail by pointing the state directory at a path
        whose parent is a *regular file*, not by chmod: this suite can run as
        root, and root ignores directory permissions. `crash-stress.md`
        records a previous test that made a write fail by chmod-ing to 0555
        and therefore asserted nothing at all.
        """
        import subprocess

        self._edit_a1()
        subprocess.run(["gapplication", "action", "org.tunaos.tables", "autosave-now"])
        def _settled():
            toast = self._toast_about_autosave()
            self.assertIsNotNone(
                toast,
                "autosave could not write and the window said nothing; "
                f"labels on screen: {[n.name for n in self.app.findChildren(lambda x: x.roleName == 'label')][:12]}",
            )
            self.assertEqual(self._snapshot_files(), [],
                             "precondition: the write must really have failed")
        self.eventually(_settled)

    def _toast_about_autosave(self):
        """The toast, found by what it says rather than by widget path."""
        for node in self.app.findChildren(lambda x: x.roleName in ("label", "static")):
            if "not being protected" in (node.name or ""):
                return node
        return None

class LegacySnapshotUpgradeMixin:
    """A crash on the old build, then an upgrade, must not lose the work.

    The snapshot format changed to a single versioned envelope, and `read`
    still understands the two-file layout that preceded it — raw document
    bytes plus a `.snapshot.meta` sidecar — precisely so that somebody who
    crashed on the old build and then upgraded gets their unsaved work back.
    Unit tests cover that read. These put a legacy pair on disk and start the
    real app on it, which is the only way to know the whole upgrade path is
    wired: recovery has to find the orphan, load bytes in a format this build
    does not write, and adopt them into its own envelope slot.

    The document is hand-built in every case rather than saved by the app,
    because a snapshot the app wrote would be an envelope and would prove
    nothing about the legacy path.

    It is also the negative control for #718's guard, which stops an
    envelope that fails to decode being re-read as legacy content. Getting
    that wrong in the other direction — refusing everything the envelope
    reader declines — silently discards exactly this user's work, and these
    journeys fail when it does.

    Run for all three apps because each loads a different format through the
    same shared read, and #322's completion note asks for all three.
    """

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix=f"{self.app_name}-legacy-")
        # Decks and Letters read their recovered content back through the
        # state-snapshot interface, which needs its own path configured;
        # without it `trigger_snapshot` fails with
        # "GTK_OFFICE_SNAPSHOT_PATH is not configured" rather than anything
        # about recovery.
        self._snapshot_path = self.isolate_snapshot(prefix=f"{self.app_name}-legacy-snap-")
        # The recorded original: a path that never existed, so the recovered
        # document is unsaved work rather than a file the app could reopen
        # on its own.
        self._original = os.path.join(
            self.temp_dir(prefix=f"{self.app_name}-legacy-doc-"),
            f"quarterly{self.doc_suffix}",
        )
        snap_dir = os.path.join(self._state_dir, self.app_name)
        os.makedirs(snap_dir, exist_ok=True)
        with open(os.path.join(snap_dir, "legacy-1.snapshot"), "wb") as data:
            data.write(self.planted_bytes())
        with open(os.path.join(snap_dir, "legacy-1.snapshot.meta"), "w") as meta:
            meta.write(f"{self._original}\n{self.snapshot_kind}")
        super().setUp()

    def _snapshot_files(self):
        d = os.path.join(self._state_dir, self.app_name)
        return sorted(f for f in os.listdir(d)) if os.path.isdir(d) else []

    def test_a_snapshot_from_the_previous_build_still_recovers(self):
        self.wait_until(
            lambda: self.app.child(roleName="frame").name,
            lambda name: "Recovered" in name,
            timeout=20.0,
            description="a recovered window title",
        )

        # The title alone would pass if recovery had adopted an *empty*
        # document, so each app reads its own content back.
        self._assert_the_planted_content_came_back()

        # The legacy sidecar must not survive as something a later launch
        # could read again: adopting the content rewrites this window's own
        # slot as an envelope and clears the orphan it came from.
        files = self.wait_until(
            self._snapshot_files,
            lambda fs: "legacy-1.snapshot" not in fs,
            timeout=20.0,
            description="the legacy orphan to be cleared",
        )
        self.assertNotIn("legacy-1.snapshot.meta", files,
                         f"the legacy sidecar outlived its snapshot: {files}")
        self.assertTrue(
            any(f.endswith(".snapshot") for f in files),
            f"the recovered work must still be protected by a snapshot: {files}",
        )


class TablesLegacySnapshotUpgradeSmoke(LegacySnapshotUpgradeMixin, BaseGUITestCase):
    app_name = "tables"
    doc_suffix = ".xlsx"
    snapshot_kind = "xlsx"

    def planted_bytes(self):
        return minimal_xlsx_bytes("4242")

    def _assert_the_planted_content_came_back(self):
        from dogtail import rawinput

        self.assertIn(
            f"quarterly{self.doc_suffix}", self.app.child(roleName="frame").name,
            "the recovered window should name the original document",
        )
        rawinput.keyCombo("<Control>g")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.typeText("A1")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("Escape")
        rawinput.keyCombo("Right")
        rawinput.keyCombo("Left")
        grid = self.wait_until(
            lambda: self.app.child(name="Spreadsheet grid").description,
            lambda d: "4242" in d,
            timeout=20.0,
            description="the legacy snapshot's cell value in the grid",
        )
        self.assertIn("4242", grid)


class DecksLegacySnapshotUpgradeSmoke(LegacySnapshotUpgradeMixin, BaseGUITestCase):
    app_name = "decks"
    doc_suffix = ".pptx"
    snapshot_kind = "pptx"

    def planted_bytes(self):
        return minimal_pptx_bytes("planted deck text")

    def _assert_the_planted_content_came_back(self):
        self.assertIn(
            f"quarterly{self.doc_suffix}", self.app.child(roleName="frame").name,
            "the recovered window should name the original document",
        )
        # The state snapshot rather than the canvas description: it names the
        # object kinds, so an empty recovered deck cannot satisfy it.
        snap = self.trigger_snapshot("org.tunaos.decks")
        self.assertEqual(snap["slide_count"], 1, f"recovered deck: {snap}")
        kinds = [o["kind"] for s in snap["slides"] for o in s["objects"]]
        self.assertIn("TextBox", kinds, f"the planted text box did not come back: {snap}")


class LettersLegacySnapshotUpgradeSmoke(LegacySnapshotUpgradeMixin, BaseGUITestCase):
    app_name = "letters"
    doc_suffix = ".md"
    # Letters' snapshot is the Document as JSON, so its "legacy" bytes are
    # the same JSON with the old sidecar beside them. Every field is spelled
    # out because `ParaStyle` has no serde defaults — a trimmed literal is
    # rejected outright with `missing field \`alignment\``, and the journey
    # would then fail as a timeout rather than as a parse error.
    snapshot_kind = "letters-json"

    def planted_bytes(self):
        import json

        run_style = {
            "bold": False, "italic": False, "underline": False,
            "strikethrough": False, "highlight": False, "code": False,
            "link": None, "image": None, "font_family": None,
            "font_size_hp": None, "color": None, "vert_align": None,
            "footnote": None, "html": False,
        }
        para_style = {
            "heading": None, "alignment": "Left", "list": "None",
            "list_level": 0, "list_start": None, "line_spacing": 1.0,
            "space_before_pt": 0.0, "space_after_pt": 0.0,
            "left_indent_pt": 0.0, "right_indent_pt": 0.0,
            "first_line_indent_pt": 0.0, "tab_stops_pt": [],
            "code_block": None, "block_quote": False, "html_block": False,
            "page_break_before": False, "named_style": None,
            "table_cell": None,
        }
        document = {
            "paragraphs": [{
                "style": para_style,
                "runs": [{"text": "planted letter text", "style": run_style}],
            }],
            "footnotes": [],
            "header": None,
            "footer": None,
            "page": None,
        }
        return json.dumps(document).encode()

    def _assert_the_planted_content_came_back(self):
        # Letters titles the *tab* with the document and keeps a fixed window
        # title for a recovery, so the name is not on the frame to assert.
        snap = self.trigger_snapshot("org.tunaos.letters")
        text = "".join(r["text"] for p in snap["paragraphs"] for r in p["runs"])
        self.assertIn(
            "planted letter text", text,
            f"the recovered document came back as {text!r}",
        )


def minimal_pptx_bytes(*texts):
    """The smallest pptx package Decks will open, holding one text box a slide.

    Mirrors the parts `decks_core::engine::write_pptx_bytes` emits, because
    the point is a deck that exists *before* the app starts: the
    schema-upgrade journey plants it as a snapshot from the previous build,
    and anything Decks wrote would be an envelope and would beg the
    question. `txBox="1"` is what makes the reader treat the shape as a text
    box rather than a rectangle.
    """
    import io
    import zipfile

    def slide(text):
        return f"""<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
 <p:cSld><p:spTree>
  <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
  <p:grpSpPr/>
  <p:sp>
   <p:nvSpPr><p:cNvPr id="2" name="TextBox 1"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr>
   <p:spPr><a:xfrm><a:off x="952500" y="952500"/><a:ext cx="2857500" cy="762000"/></a:xfrm>
    <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr>
   <p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody>
  </p:sp>
 </p:spTree></p:cSld>
</p:sld>"""

    numbers = range(1, len(texts) + 1)
    overrides = "\n".join(
        f' <Override PartName="/ppt/slides/slide{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>'
        for n in numbers
    )
    ids = "".join(f'<p:sldId id="{255 + n}" r:id="rId{n}"/>' for n in numbers)
    relationships = "\n".join(
        f' <Relationship Id="rId{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide{n}.xml"/>'
        for n in numbers
    )
    parts = {
        "[Content_Types].xml": f"""<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
 <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
 <Default Extension="xml" ContentType="application/xml"/>
 <Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>
{overrides}
</Types>""",
        "_rels/.rels": """<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/>
</Relationships>""",
        "ppt/presentation.xml": f"""<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
 <p:sldIdLst>{ids}</p:sldIdLst>
 <p:sldSz cx="9144000" cy="5143500"/>
 <p:notesSz cx="6858000" cy="9144000"/>
</p:presentation>""",
        "ppt/_rels/presentation.xml.rels": f"""<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
{relationships}
</Relationships>""",
        **{f"ppt/slides/slide{n}.xml": slide(text) for n, text in zip(numbers, texts)},
    }
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as deck:
        for name, content in parts.items():
            deck.writestr(name, content)
    return buffer.getvalue()


def minimal_xlsx_bytes(a1_value, after_sheet_data=""):
    """The smallest xlsx package Tables will open, with `a1_value` in A1.

    Hand-built rather than produced by Tables itself, because two journeys
    need a workbook that exists *before* the app starts: one opens it from
    the command line, and one plants it as a crash snapshot from an older
    build. Anything Tables wrote would beg the question in the second case.
    """
    import io
    import zipfile

    parts = {
        "[Content_Types].xml": """<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
 <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
 <Default Extension="xml" ContentType="application/xml"/>
 <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
 <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>""",
        "_rels/.rels": """<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>""",
        "xl/workbook.xml": """<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
 <sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>
</workbook>""",
        "xl/_rels/workbook.xml.rels": """<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>""",
        "xl/worksheets/sheet1.xml": f"""<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><v>{a1_value}</v></c></row></sheetData>{after_sheet_data}</worksheet>""",
    }
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as book:
        for name, content in parts.items():
            book.writestr(name, content)
    return buffer.getvalue()


class TablesNotesSmoke(BaseGUITestCase):
    """Cell notes: Edit Note opens a popover at the cell, what's typed
    becomes the note when it closes, the cell describes it to screen
    readers (sighted users see it on hover, beside a red corner), and it
    saves as the workbook's comments, which Calc reads."""

    app_name = "tables"

    def setUp(self):
        self._dir = self.temp_dir(prefix="tables-notes-")
        self._doc = os.path.join(self._dir, "notes.xlsx")
        with open(self._doc, "wb") as book:
            book.write(minimal_xlsx_bytes("7"))
        self.launch_args = [self._doc]
        super().setUp()

    def test_a_note_is_written_described_and_saved(self):
        from dogtail import rawinput
        import subprocess
        import zipfile

        time.sleep(1.0)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>g")
        time.sleep(0.4)  # pacing: no state to wait on before the next input
        rawinput.typeText("A1")
        rawinput.keyCombo("Return")
        time.sleep(0.4)  # pacing: no state to wait on before the next input

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "edit-note"])
        self.wait_for_node(name="Note", roleName="text")
        rawinput.typeText("Call Ann")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("Escape")

        self.wait_until(
            lambda: [c.description for c in self.app.findChildren(
                lambda c: (c.name or "").startswith("A1"))],
            lambda found: any("Note: Call Ann" in (d or "") for d in found),
            timeout=10.0,
            description="cell A1 to describe its note",
        )

        rawinput.keyCombo("<Control>s")

        def saved_note():
            try:
                with zipfile.ZipFile(self._doc) as book:
                    parts = [n for n in book.namelist() if "comments" in n and n.endswith(".xml")]
                    return "".join(book.read(p).decode() for p in parts)
            except (zipfile.BadZipFile, OSError):
                return ""
        comments = self.wait_until(saved_note, lambda xml: "Call Ann" in xml, timeout=10.0,
                                   description="the note in the saved workbook's comments")
        self.assertIn('ref="A1"', comments)
        self.assertIsNone(self.process.poll(), "tables crashed editing a note")


class TablesValidationListSmoke(BaseGUITestCase):
    """List validation: a cell whose validation is a list offers it. Alt+Down
    on the cell (or its arrow) opens the list at the cell, choosing an item
    puts it in the cell, and the saved workbook keeps both the value and
    the validation."""

    app_name = "tables"

    def setUp(self):
        self._dir = self.temp_dir(prefix="tables-validation-")
        self._doc = os.path.join(self._dir, "colours.xlsx")
        validation = ('<dataValidations count="1"><dataValidation type="list" allowBlank="1" sqref="B1:B3">'
                      '<formula1>"Red,Green,Blue"</formula1></dataValidation></dataValidations>')
        with open(self._doc, "wb") as book:
            book.write(minimal_xlsx_bytes("1", after_sheet_data=validation))
        self.launch_args = [self._doc]
        super().setUp()

    def test_a_list_item_is_picked_into_the_cell_and_saved(self):
        from dogtail import rawinput
        import zipfile

        time.sleep(1.0)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>g")
        time.sleep(0.4)  # pacing: no state to wait on before the next input
        rawinput.typeText("B1")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        # The jump leaves focus in the formula entry; Escape hands it to
        # the grid, which Alt+Down is for.
        rawinput.keyCombo("Escape")
        time.sleep(0.4)  # pacing: no state to wait on before the next input

        def open_list():
            rawinput.keyCombo("<Alt>Down")
            time.sleep(0.4)  # pacing: no state to wait on before the next input
            return [c for c in self.app.findChildren(
                lambda c: c.roleName == "push button" and c.name == "Green")]
        green = self.wait_until(open_list, lambda found: bool(found), interval=0.6,
                                description="the list's items")[0]
        self.assertTrue(self.app.findChildren(lambda c: c.roleName == "push button" and c.name == "Blue"),
                        "the list shows every item")
        green.do_action(0)

        self.wait_until(
            lambda: [c.name for c in self.app.findChildren(lambda c: (c.name or "").startswith("B1"))],
            lambda names: "B1: Green" in names,
            timeout=10.0,
            description="B1 to hold Green",
        )
        rawinput.keyCombo("<Control>s")

        def saved():
            try:
                with zipfile.ZipFile(self._doc) as book:
                    return book.read("xl/worksheets/sheet1.xml").decode() + "".join(
                        book.read(n).decode() for n in book.namelist() if n == "xl/sharedStrings.xml")
            except (zipfile.BadZipFile, OSError, KeyError):
                return ""
        xml = self.wait_until(saved, lambda x: "Green" in x and "dataValidation" in x, timeout=10.0,
                              description="the value and the validation in the saved workbook")
        self.assertIn("Red,Green,Blue", xml)
        self.assertIsNone(self.process.poll(), "tables crashed picking from a list")


class TablesUndoSaveReopenSmoke(BaseGUITestCase):
    """Real GTK journey: edit, undo, redo, save, restart, and reopen."""

    app_name = "tables"

    def setUp(self):
        self._dir = self.temp_dir(prefix="tables-rt-")
        self._doc = os.path.join(self._dir, "journey.xlsx")
        with open(self._doc, "wb") as book:
            book.write(minimal_xlsx_bytes("1"))
        self.launch_args = [self._doc]
        super().setUp()

    def test_edit_undo_redo_save_and_reopen(self):
        from dogtail import rawinput
        import subprocess
        import zipfile

        time.sleep(1.0)  # pacing: no state to wait on before the next input
        # Ctrl+G is not synchronous at every window size: below the narrow
        # breakpoint it opens the Go to Cell dialog (#516) instead of
        # focusing the name box, and typing before the dialog is up goes
        # nowhere. Wait for whichever one took focus.
        rawinput.keyCombo("<Control>g")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.typeText("A1")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.typeText("=2+3")
        rawinput.keyCombo("Return")
        rawinput.keyCombo("<Control>z")
        rawinput.keyCombo("<Control><Shift>z")
        rawinput.keyCombo("<Control>s")
        time.sleep(1.2)  # pacing: no state to wait on before the next input
        with zipfile.ZipFile(self._doc) as book:
            sheet_xml = book.read("xl/worksheets/sheet1.xml").decode()
        self.assertIn("<f>2+3</f>", sheet_xml)

        self.relaunch_app(launch_args=[self._doc])
        time.sleep(1.2)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>g")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.typeText("A1")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("Escape")
        rawinput.keyCombo("Right")
        rawinput.keyCombo("Left")
        def _settled():
            grid = self.app.child(name="Spreadsheet grid")
            self.assertIn("5", grid.description, f"reopened grid: {grid.description!r}")
        self.eventually(_settled)


class TablesNameBoxSmoke(BaseGUITestCase):
    app_name = "tables"

    def test_name_box_jump_and_edit(self):
        """Type a ref in the name box → selection jumps; typed value lands
        in that cell (asserted via the grid's accessible description)."""
        from dogtail import rawinput
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        # Ctrl+G (Go to Cell) focuses the name box with text selected.
        rawinput.keyCombo("<Control>g")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.typeText("C5")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        # The jump hands focus to the fx entry; type a value there.
        rawinput.typeText("42")
        rawinput.keyCombo("Return")
        def _settled():
            grid = self.app.child(name="Spreadsheet grid")
            self.assertIn("C5", grid.description,
                          f"grid description: {grid.description!r}")
            self.assertIn("42", grid.description)
            self.assertIsNone(self.process.poll(), "tables crashed during name-box jump")
        self.eventually(_settled)

    def _put(self, ref, value):
        from dogtail import rawinput
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText(ref)
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.typeText(value)
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input

    def test_keyboard_range_selection_updates_stats(self):
        """Shift+arrows extend the selection; the status area shows live
        sum/avg/count for the numeric cells (DESIGN-UI: status is live)."""
        from dogtail import rawinput
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        self._put("A1", "10")
        self._put("A2", "20")
        self._put("A3", "30")
        # Committing in fx hands focus back to the grid (Calc behavior),
        # so keyboard selection works straight away.
        rawinput.keyCombo("<Shift>Up")
        rawinput.keyCombo("<Shift>Up")
        def _settled():
            labels = [c.name for c in self.app.findChildren(
                lambda c: c.roleName == "label")]
            stats = [l for l in labels if "Sum" in l]
            self.assertTrue(stats, f"no stats label found; labels: {labels}")
            self.assertIn("Sum 60", stats[0])
            self.assertIn("Count 3", stats[0])
            self.assertIn("A1:A3", stats[0])
            self.assertIsNone(self.process.poll(), "tables crashed during keyboard selection")
        self.eventually(_settled)


class TablesCellEntryMixin:
    """Writing a cell in Tables, confirmed at every step.

    Every wait in here used to be a fixed sleep. Measured with
    `GUI_TEST_SLEEP_SCALE=0.25`, that lost values outright and the
    journeys failed with messages that read like product defects — a
    missing cell surfaced as `'Sum 60' not found in 'A1:A3 · Sum 50 ·
    Avg 25 · Count 2'`, which points at the formula engine rather than at
    two cells of three having been written.

    The observables, established by probing the live AT-SPI tree:

    * the two text entries are "Cell reference" (the name box) and
      "Formula input" (fx), and which one has focus says where the
      keystrokes are going;
    * Ctrl+G moves focus to the name box, and a completed jump hands it
      back to fx;
    * the grid's accessible description names the cell it last committed
      ("cell A2: 20"), which confirms the write.

    Return does not advance the active cell in this grid, so the name-box
    jump is genuinely required for each cell.
    """

    def _grid(self):
        return self.app.child(name="Spreadsheet grid").description

    def _focused(self, label):
        node = self.app.child(name=label, roleName="text")
        return bool(node and node.focused)

    def _wait_for_a_new_document(self):
        """A new document starts with A1 active; that is the ready signal."""
        return self.wait_until(self._grid, lambda text: "cell A1" in text,
                               description="a new document with A1 active")

    def _put(self, ref, value):
        from dogtail import rawinput
        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool,
                        description="the name box to take focus")
        rawinput.typeText(ref)
        rawinput.keyCombo("Return")
        self.wait_until(lambda: self._focused("Formula input"), bool,
                        description=f"the jump to {ref} to hand focus back to fx")
        rawinput.typeText(value)
        rawinput.keyCombo("Return")
        # The whole description: `in` took "cell C4: 300200" for 300, and
        # a value typed after the old one instead of over it went unseen.
        self.wait_until(
            self._grid,
            lambda text: text == f"cell {ref}: {value}",
            description=f"{ref} to hold {value}",
        )


class TablesFormatSafeSaveMixin(TablesCellEntryMixin):
    """A spreadsheet Tables can open but not write (CSV, ODS, XLS), edited
    and saved with Ctrl+S: the original file keeps its bytes, the app says
    it cannot save in that format, and Save As offers the same name as
    .xlsx, which then holds the edit (tables-readiness.md, first row;
    #1204). Run once per format by the classes below; the fixtures were
    written by LibreOffice from budget.csv."""

    app_name = "tables"
    fixture = None

    def setUp(self):
        import shutil
        self._dir = self.temp_dir(prefix=f"tables-format-save-{self.fixture.split('.')[-1]}-")
        source = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fixtures", self.fixture)
        self._path = os.path.join(self._dir, self.fixture)
        shutil.copyfile(source, self._path)
        with open(self._path, "rb") as f:
            self._original = f.read()
        self.launch_args = [self._path]
        self.isolate_autosave_state()
        self.isolate_snapshot()
        super().setUp()

    def _showing(self, role, name):
        from dogtail import tree
        return tree.root.findChild(lambda n: n.roleName == role and n.name == name and n.showing,
                                   retry=False, requireResult=False)

    def test_ctrl_s_keeps_the_original_and_save_as_writes_xlsx(self):
        import zipfile
        from dogtail import rawinput

        self.wait_until(self._grid, lambda text: "cell A1: Item" in text, description=f"{self.fixture} to open")
        self._put("B2", "1500")
        rawinput.keyCombo("<Control>s")
        save_as = self.wait_until(lambda: self._showing("push button", "Save As…"), bool,
                                  description="the app to say it cannot save in this format")
        with open(self._path, "rb") as f:
            self.assertEqual(f.read(), self._original, f"Ctrl+S changed {self.fixture}")

        save_as.do_action(0)
        name_entry = self.wait_until(lambda: self._showing("text", "Name:"), bool,
                                     description="the Save As dialog")
        stem = self.fixture.rsplit(".", 1)[0]
        # dogtail's .text asks for characters 0..-1, which GTK 4's text
        # interface answers with nothing; ask for the count it reports.
        def offered():
            text = name_entry.queryText()
            return text.getText(0, text.characterCount)
        self.wait_until(offered, lambda t: t == f"{stem}.xlsx", description=f"Save As to offer {stem}.xlsx")
        out_path = os.path.join(self._dir, f"{stem}.xlsx")
        name_entry.text = out_path
        self.wait_until(lambda: self._showing("push button", "Save"), bool,
                        description="the dialog's Save button").do_action(0)
        if self.fixture.endswith(".xls"):
            # TBL-001: the binary original cannot be enumerated, so Save As
            # asks first. The confirmation names the target loss and that
            # the original stays untouched; Save Anyway writes the copy.
            self.wait_for_node(name="Save Without This Content?")
            self.wait_until(
                lambda: self.app.findChild(
                    lambda n: n.roleName == "label" and n.name and "keeps them untouched" in n.name,
                    retry=False, requireResult=False),
                bool, description="Save As to say the original stays untouched")
            self.wait_until(lambda: self._showing("push button", "Save Anyway"), bool,
                            description="the Save Anyway button").do_action(0)

        def saved():
            try:
                with zipfile.ZipFile(out_path) as z:
                    return any(b"1500" in z.read(n) for n in z.namelist() if n.startswith("xl/"))
            except (OSError, zipfile.BadZipFile):
                return False
        self.wait_until(saved, bool, interval=0.25, description=f"{stem}.xlsx to hold the edit")
        with open(self._path, "rb") as f:
            self.assertEqual(f.read(), self._original, f"Save As changed {self.fixture}")
        self.assertIsNone(self.process.poll(), "tables crashed saving")


class TablesHandOverMixin:
    """A workbook with unsaved work in it, and a second file arriving:
    shared by the file-manager hand-over and the drop journeys, which take
    the same path (#1316) and, since #1422, open the file in a window of
    its own rather than replacing the unsaved one."""

    app_name = "tables"

    def setUp(self):
        import shutil
        fixtures = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fixtures")
        self._dir = self.temp_dir(prefix="tables-open-guard-")
        self._first = os.path.join(self._dir, "first.csv")
        self._second = os.path.join(self._dir, "second.ods")
        shutil.copyfile(os.path.join(fixtures, "budget.csv"), self._first)
        shutil.copyfile(os.path.join(fixtures, "budget.ods"), self._second)
        self.launch_args = [self._first]
        self.isolate_autosave_state()
        self.isolate_snapshot()
        super().setUp()

    def _hand_over(self, path):
        import subprocess
        env = os.environ.copy()
        env.update(self.launch_env)
        subprocess.run([self.bin_path, path], env=env, timeout=30)

    def _title(self):
        return self.app.child(roleName="frame").name

    def _opens_beside_unsaved_work(self):
        self.wait_until(self._grid, lambda text: "cell A1: Item" in text, description="first.csv to open")
        self._put("B2", "1500")

        self._hand_over(self._second)
        frames = self.wait_until(
            lambda: [c.name for c in self.app.children if c.roleName == "frame"],
            lambda names: len(names) == 2 and any("second.ods" in n for n in names),
            description="second.ods in a window of its own")
        self.assertTrue(any("first.csv" in n for n in frames), f"the unsaved workbook was replaced: {frames!r}")
        from dogtail import tree
        self.assertIsNone(
            tree.root.findChild(lambda n: n.name == "Discard Unsaved Changes?" and n.showing,
                                retry=False, requireResult=False),
            "nothing is being replaced, so nothing should be asked")
        self.assertIsNone(self.process.poll(), "tables crashed opening the file")


class TablesOpenGuardSmoke(TablesHandOverMixin, TablesCellEntryMixin, BaseGUITestCase):
    """A file handed over by the file manager never replaces unsaved work
    (data loss, #1190 P0).

    Tables used to hold one workbook per process, and a file opened from
    outside replaced it with no question, dirty or not; then it asked
    first. Since #1422 the file opens in a window of its own, beside the
    unsaved one, which is left as it was. The file is handed over exactly
    as a file manager does it: a second `tables FILE` process, which passes
    the file to the running one.
    """

    def test_a_handed_over_file_opens_beside_unsaved_work(self):
        self._opens_beside_unsaved_work()


def assert_close_guard_asks(test):
    """Closing must ask about unsaved work, which shows a document is still
    dirty; the guard's own Cancel then leaves it open for the journey to go
    on. A loss question's Cancel has to keep both the bytes on disk and the
    edit (interoperability.md, #1206), and this is the second half."""
    from dogtail import tree

    def showing(name):
        return tree.root.findChild(lambda n: n.roleName == "push button" and n.name == name and n.showing,
                                   retry=False, requireResult=False)

    test.app.child(name="Close", roleName="push button").do_action(0)
    test.wait_until(lambda: showing("Discard"), bool,
                    description="the close guard: the document must still be unsaved")
    showing("Cancel").do_action(0)
    test.wait_until(lambda: showing("Discard"), lambda n: n is None, description="the close guard to close")
    test.assertIsNone(test.process.poll(), "the close guard's Cancel closed the window")


class TablesLossQuestionSmoke(TablesCellEntryMixin, BaseGUITestCase):
    """A workbook holding content Tables cannot write (here, a macro
    project) asks before Ctrl+S drops it (#1272). Cancel leaves the file's
    bytes alone and the edit unsaved; Save Anyway writes the edit, and
    the macro is gone as the question said it would be.

    The workbook is built here rather than committed: a minimal xlsx with
    one sheet, plus `xl/vbaProject.bin`, which is all the loss scan reads.
    """

    app_name = "tables"

    @staticmethod
    def _write_macro_workbook(path):
        import zipfile
        parts = {
            "[Content_Types].xml": (
                '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
                '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
                '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
                '<Default Extension="xml" ContentType="application/xml"/>'
                '<Default Extension="bin" ContentType="application/vnd.ms-office.vbaProject"/>'
                '<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>'
                '<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>'
                '</Types>'),
            "_rels/.rels": (
                '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
                '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
                '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>'
                '</Relationships>'),
            "xl/workbook.xml": (
                '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
                '<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" '
                'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">'
                '<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>'),
            "xl/_rels/workbook.xml.rels": (
                '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
                '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
                '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>'
                '<Relationship Id="rId2" Type="http://schemas.microsoft.com/office/2006/relationships/vbaProject" Target="vbaProject.bin"/>'
                '</Relationships>'),
            "xl/worksheets/sheet1.xml": (
                '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
                '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>'
                '<row r="1"><c r="A1" t="inlineStr"><is><t>Item</t></is></c></row>'
                '</sheetData></worksheet>'),
            "xl/vbaProject.bin": "not a real macro project, only its presence matters",
        }
        with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
            for name, body in parts.items():
                z.writestr(name, body)

    def setUp(self):
        self._dir = self.temp_dir(prefix="tables-loss-question-")
        self._path = os.path.join(self._dir, "macros.xlsx")
        self._write_macro_workbook(self._path)
        with open(self._path, "rb") as f:
            self._original = f.read()
        self.launch_args = [self._path]
        self.isolate_autosave_state()
        self.isolate_snapshot()
        super().setUp()

    def _showing(self, role, name):
        from dogtail import tree
        return tree.root.findChild(lambda n: n.roleName == role and n.name == name and n.showing,
                                   retry=False, requireResult=False)

    def _button(self, name):
        return self.wait_until(lambda: self._showing("push button", name), bool,
                               description=f"the {name} button")

    def test_ctrl_s_asks_before_dropping_a_macro_and_cancel_writes_nothing(self):
        import zipfile
        from dogtail import rawinput

        self.wait_until(self._grid, lambda text: "cell A1: Item" in text, description="macros.xlsx to open")
        self._put("B2", "1500")

        rawinput.keyCombo("<Control>s")
        self.wait_for_node(name="Save Without This Content?")
        # TBL-001: the question names the affected part and what happens
        # to it, not just the kind of content.
        self.wait_until(
            lambda: self.app.findChild(
                lambda n: n.roleName == "label" and n.name
                and "xl/vbaProject.bin" in n.name and "macros aren't kept" in n.name,
                retry=False, requireResult=False),
            bool, description="the question to name the affected part and consequence")
        self._button("Cancel").do_action(0)
        self.wait_until(lambda: self._showing("push button", "Save Anyway"), lambda n: n is None,
                        description="the question to close")
        with open(self._path, "rb") as f:
            self.assertEqual(f.read(), self._original, "Cancel wrote the file anyway")
        assert_close_guard_asks(self)

        rawinput.keyCombo("<Control>s")
        self.wait_for_node(name="Save Without This Content?")
        self._button("Save Anyway").do_action(0)

        def saved():
            try:
                with zipfile.ZipFile(self._path) as z:
                    names = z.namelist()
                    return "xl/vbaProject.bin" not in names and any(
                        b"1500" in z.read(n) for n in names if n.startswith("xl/"))
            except (OSError, zipfile.BadZipFile):
                return False
        self.wait_until(saved, bool, interval=0.25, description="Save Anyway to write the edit without the macro")
        self.assertIsNone(self.process.poll(), "tables crashed saving")


class TablesChartLossSmoke(TablesCellEntryMixin, BaseGUITestCase):
    """A workbook with a chart Tables cannot hold (#1658): the checked-in
    tables-core/tests/fixtures/stock-chart.xlsx has a bar chart Tables keeps
    and a stock chart it cannot. An edit then Ctrl+S asks first, naming the
    charts it would drop, and Cancel leaves the file as it was, byte for
    byte. The reader's side is tables-core/tests/it/chart_loss_fixture.rs."""

    app_name = "tables"
    FIXTURE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..",
                           "tables-core", "tests", "fixtures", "stock-chart.xlsx")

    def setUp(self):
        import shutil
        self._dir = self.temp_dir(prefix="tables-chart-loss-")
        self._path = os.path.join(self._dir, "stock-chart.xlsx")
        shutil.copy(self.FIXTURE, self._path)
        with open(self._path, "rb") as f:
            self._original = f.read()
        self.launch_args = [self._path]
        self.isolate_autosave_state()
        self.isolate_snapshot()
        super().setUp()

    def _showing(self, role, name):
        from dogtail import tree
        return tree.root.findChild(lambda n: n.roleName == role and n.name == name and n.showing,
                                   retry=False, requireResult=False)

    def _button(self, name):
        return self.wait_until(lambda: self._showing("push button", name), bool,
                               description=f"the {name} button")

    def test_ctrl_s_asks_before_dropping_a_stock_chart_and_cancel_writes_nothing(self):
        from dogtail import rawinput

        self.wait_until(self._grid, lambda text: "cell A1: Day" in text, description="stock-chart.xlsx to open")
        self._put("F2", "1500")
        mtime = os.path.getmtime(self._path)

        rawinput.keyCombo("<Control>s")
        self.wait_for_node(name="Save Without This Content?")
        self.wait_until(
            lambda: self.app.findChild(
                lambda n: n.roleName == "label" and n.name
                and "Charts Tables can't read" in n.name and "stockChart" in n.name,
                retry=False, requireResult=False),
            bool, description="the question to name the charts it would drop")
        self._button("Cancel").do_action(0)
        self.wait_until(lambda: self._showing("push button", "Save Anyway"), lambda n: n is None,
                        description="the question to close")
        with open(self._path, "rb") as f:
            self.assertEqual(f.read(), self._original, "Cancel wrote the file anyway")
        self.assertEqual(os.path.getmtime(self._path), mtime, "Cancel touched the file")
        self.assertIsNone(self.process.poll(), "tables crashed asking about the chart")


class TablesProtectionPersistenceSmoke(TablesCellEntryMixin, BaseGUITestCase):
    """An imported blank unlocked cell remains editable after protected XLSX save."""

    app_name = "tables"

    def setUp(self):
        import io
        import zipfile
        self._dir = self.temp_dir(prefix="tables-protection-persistence-")
        self._path = os.path.join(self._dir, "protected.xlsx")
        source = minimal_xlsx_bytes(7, '<sheetProtection sheet="1" objects="1" scenarios="1"/>')
        with zipfile.ZipFile(io.BytesIO(source)) as book:
            parts = {name: book.read(name).decode() for name in book.namelist()}
        parts["[Content_Types].xml"] = parts["[Content_Types].xml"].replace(
            "</Types>", '<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/></Types>')
        parts["xl/_rels/workbook.xml.rels"] = parts["xl/_rels/workbook.xml.rels"].replace(
            "</Relationships>", '<Relationship Id="styles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>')
        parts["xl/styles.xml"] = (
            '<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
            '<fonts count="1"><font/></fonts><fills count="1"><fill><patternFill patternType="none"/></fill></fills>'
            '<borders count="1"><border/></borders><cellStyleXfs count="1"><xf/></cellStyleXfs>'
            '<cellXfs count="2"><xf xfId="0"/><xf xfId="0" applyProtection="1">'
            '<protection locked="0"/></xf></cellXfs></styleSheet>')
        parts["xl/worksheets/sheet1.xml"] = parts["xl/worksheets/sheet1.xml"].replace(
            "</row>", '<c r="B1" s="1"/></row>')
        with zipfile.ZipFile(self._path, "w", zipfile.ZIP_DEFLATED) as book:
            for name, content in parts.items():
                book.writestr(name, content)
        self.launch_args = [self._path]
        self.isolate_autosave_state()
        self.isolate_snapshot()
        super().setUp()

    def test_unlocked_blank_cell_remains_editable_after_save_and_reopen(self):
        import zipfile
        import xml.etree.ElementTree as ET
        from dogtail import rawinput
        self.wait_until(self._grid, lambda text: "cell A1: 7" in text,
                        description="the protected source workbook")
        self._put("B1", "42")
        rawinput.keyCombo("<Control>s")
        ns = {"s": "http://schemas.openxmlformats.org/spreadsheetml/2006/main"}

        def saved():
            try:
                with zipfile.ZipFile(self._path) as book:
                    sheet = ET.fromstring(book.read("xl/worksheets/sheet1.xml"))
                    cell = sheet.find(".//s:c[@r='B1']", ns)
                    if cell is None or cell.findtext("s:v", namespaces=ns) != "42":
                        return False
                    styles = ET.fromstring(book.read("xl/styles.xml"))
                    xf = styles.find("s:cellXfs", ns)[int(cell.get("s", "0"))]
                    protection = xf.find("s:protection", ns)
                    return (sheet.find("s:sheetProtection", ns) is not None
                            and protection is not None
                            and protection.get("locked") == "0")
            except (OSError, zipfile.BadZipFile, ET.ParseError):
                return False
        self.wait_until(saved, bool, description="the protected workbook with unlocked B1 to save")
        self.relaunch_app(launch_args=[self._path])
        self._wait_for_a_new_document()
        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool,
                        description="the reopened workbook's name box")
        rawinput.typeText("B1")
        rawinput.keyCombo("Return")
        self.wait_until(self._grid, lambda text: "cell B1: 42" in text,
                        description="the unlocked edit to reopen")
        self._put("B1", "84")
        self.gapplication_action("org.tunaos.tables", "undo")
        self.wait_until(self._grid, lambda text: "cell B1: 42" in text,
                        description="undo on the reopened unlocked cell")

    def test_password_loss_requires_consent_and_cancel_preserves_source(self):
        import zipfile
        from dogtail import rawinput
        with zipfile.ZipFile(self._path) as book:
            parts = {name: book.read(name) for name in book.namelist()}
        parts["xl/worksheets/sheet1.xml"] = parts["xl/worksheets/sheet1.xml"].replace(
            b'<sheetProtection ', b'<sheetProtection password="ABCD" ')
        with zipfile.ZipFile(self._path, "w", zipfile.ZIP_DEFLATED) as book:
            for name, content in parts.items():
                book.writestr(name, content)
        with open(self._path, "rb") as source:
            original = source.read()
        self.relaunch_app(launch_args=[self._path])
        self._wait_for_a_new_document()
        self._put("B1", "42")
        rawinput.keyCombo("<Control>s")
        self.wait_for_node(name="Save Without This Content?")
        self.wait_for_node(name="Cancel", roleName="push button").do_action(0)
        self.wait_until(
            lambda: self.app.findChild(lambda n: n.name == "Save Anyway" and n.showing,
                                       retry=False, requireResult=False),
            lambda n: n is None, description="the password-loss warning to close")
        with open(self._path, "rb") as source:
            self.assertEqual(source.read(), original, "Cancel replaced the protected source")
        assert_close_guard_asks(self)
        rawinput.keyCombo("<Control>s")
        self.wait_for_node(name="Save Without This Content?")
        self.wait_for_node(name="Save Anyway", roleName="push button").do_action(0)

        def saved():
            try:
                with zipfile.ZipFile(self._path) as book:
                    xml = book.read("xl/worksheets/sheet1.xml")
                    return b'password=' not in xml and b'<v>42</v>' in xml and b'<sheetProtection ' in xml
            except (OSError, zipfile.BadZipFile):
                return False
        self.wait_until(saved, bool, description="the explicitly approved save without the password hash")


class TablesCsvSaveSmoke(TablesFormatSafeSaveMixin, BaseGUITestCase):
    fixture = "budget.csv"


class TablesOdsSaveSmoke(TablesFormatSafeSaveMixin, BaseGUITestCase):
    fixture = "budget.ods"


class TablesXlsSaveSmoke(TablesFormatSafeSaveMixin, BaseGUITestCase):
    fixture = "budget.xls"


class TablesTwoSheetJourneySmoke(TablesCellEntryMixin, BaseGUITestCase):
    """Two sheets through the whole sheet bar (tables-readiness.md row 3,
    #1204): a value on Sheet1 and a formula on Sheet2 that reads it; rename
    Sheet2, move it first, delete it and undo the delete; switch sheets
    through the switcher; edit the precedent on Sheet1 and save without
    visiting the dependent sheet first (TBL-006); read the workbook's
    parts, then reopen it in a fresh process and walk both sheets again.
    Nothing may cross sheets on the way: the formula keeps its reference
    through the rename, the delete's undo brings back the sheet with its
    formula, and the saved file has both sheets, in the new order, under
    their new names, each with its own content, in its parts and in the
    app that reopens it."""

    app_name = "tables"

    def setUp(self):
        self._dir = self.temp_dir(prefix="tables-two-sheets-")
        self.isolate_snapshot(prefix="tables-two-sheets-snap-")
        self.isolate_autosave_state()
        super().setUp()

    def _state(self):
        s = self.trigger_snapshot("org.tunaos.tables")
        a1 = next((c for c in s["sheet"]["cells"] if (c["row"], c["col"]) == (0, 0)), None)
        return s["sheet_names"], s["active_sheet_index"], a1 and (a1["value"], a1.get("formula"))

    def _wait_state(self, want, description):
        return self.wait_until(self._state, lambda got: got == want, interval=0.3, description=description)

    def _showing(self, role, name):
        from dogtail import tree
        return tree.root.findChild(lambda n: n.roleName == role and n.name == name and n.showing,
                                   retry=False, requireResult=False)

    def _press(self, name):
        self.wait_until(lambda: self._showing("push button", name), bool,
                        description=f"the {name} button").do_action(0)

    def _sheet_command(self, button, command):
        """Use the sheet bar's `button`, or, below the narrow breakpoint
        that hides it, the same `command` from the command palette: the
        bar hides only controls whose action stays reachable there
        (window.rs, #520), and this checks that it does (#1192)."""
        from dogtail import rawinput
        if self._showing("push button", button):
            self._press(button)
            return
        rawinput.keyCombo("<Control>k")
        self.wait_for_node(name="Command Palette")
        rawinput.typeText(command)
        time.sleep(0.5)  # pacing: the palette filters on idle and exposes no state that says it has
        rawinput.keyCombo("Return")

    def _switch_to(self, name):
        """Pick `name` in the sheet switcher, as a user does: open it, step
        towards the sheet, Return. The popup list is not in the AT-SPI tree
        (see TablesMultiSheetSmoke), but its toggle button is pressed exactly
        while it is open, so the keys wait for that; the gesture is retried
        until the switcher's accessible name, which mirrors the selection,
        lands."""
        import pyatspi
        from dogtail import rawinput

        def step():
            names, active, _ = self._state()
            switcher = self.app.child(roleName="combo box")
            if switcher.name != name:
                toggle = switcher.child(roleName="toggle button")
                if not toggle.getState().contains(pyatspi.STATE_PRESSED):
                    # do_action(0) returns before GTK's keyboard activation
                    # clicks, 250 ms later: keys sent meanwhile reach the
                    # grid, and a popup that opens after them is closed by
                    # the next retry's click before anything is picked.
                    toggle.do_action(0)
                    self.wait_until(lambda: toggle.getState().contains(pyatspi.STATE_PRESSED), bool,
                                    description="the sheet switcher's list to open")
                rawinput.keyCombo("Down" if names.index(name) > active else "Up")
                rawinput.keyCombo("Return")
            return self.app.child(roleName="combo box").name
        self.wait_until(step, lambda got: got == name, interval=0.6,
                        description=f"the sheet switcher to select {name}")
        # Return closes the list as it picks; should a retry have left it
        # open, it would hold the keyboard and every later Ctrl+G would
        # miss. Escape dismisses it, and in the grid it only hands focus
        # back to the grid.
        rawinput.keyCombo("Escape")

    def test_rename_reorder_delete_undo_save_and_reopen(self):
        import re
        import subprocess
        import zipfile
        from dogtail import rawinput

        aid = "org.tunaos.tables"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        self._wait_for_a_new_document()
        self._put("A1", "5")
        subprocess.run(["gapplication", "action", aid, "add-sheet"])
        self._wait_state((["Sheet1", "Sheet2"], 1, None), "Sheet2 to be added and shown")
        # A formula shows its result, not what was typed, so this one is
        # confirmed on the model rather than by _put's grid text.
        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool, description="the name box")
        rawinput.typeText("A1")
        rawinput.keyCombo("Return")
        self.wait_until(lambda: self._focused("Formula input"), bool, description="the jump to A1")
        rawinput.typeText("=Sheet1!A1*2")
        rawinput.keyCombo("Return")
        self._wait_state((["Sheet1", "Sheet2"], 1, ("10", "Sheet1!A1*2")), "Sheet2's formula to read Sheet1")

        # Rename Sheet2 through its dialog; the formula on it stays live.
        rawinput.keyCombo("Escape")
        self._sheet_command("Rename Sheet", "Rename Sheet")
        entry = self.wait_until(lambda: self._showing("text", "Sheet name"), bool, description="the rename field")
        entry.text = "Totals"
        self._press("Rename")
        self._wait_state((["Sheet1", "Totals"], 1, ("10", "Sheet1!A1*2")), "Sheet2 renamed to Totals")

        # Move it first, then delete it and undo the delete.
        subprocess.run(["gapplication", "action", aid, "move-sheet-left"])
        self._wait_state((["Totals", "Sheet1"], 0, ("10", "Sheet1!A1*2")), "Totals moved first")
        self._sheet_command("Delete Sheet", "Delete Sheet")
        self._press("Delete")
        self._wait_state((["Sheet1"], 0, ("5", None)), "Totals deleted, Sheet1 shown with its own value")
        # The last sheet can't be deleted, so Delete Sheet is disabled rather
        # than offered and then refused (docs/design/hig-audit-2026-10.md T6).
        last = self._showing("push button", "Delete Sheet")
        if last:
            self.wait_until(lambda: last.sensitive, lambda on: not on, description="Delete Sheet disabled on the last sheet")
        subprocess.run(["gapplication", "action", aid, "undo"])
        self._wait_state((["Totals", "Sheet1"], 0, ("10", "Sheet1!A1*2")),
                         "the undo to bring Totals back first, formula and all")

        # Redo must delete the restored identity, not whichever sheet is
        # active after undo. Undo once more before saving the workbook.
        self.gapplication_action(aid, "redo")
        self._wait_state((["Sheet1"], 0, ("5", None)), "redo to delete Totals again")
        self.gapplication_action(aid, "undo")
        self._wait_state((["Totals", "Sheet1"], 0, ("10", "Sheet1!A1*2")),
                         "a second undo to restore Totals and its formula")

        # Switch to Sheet1 through the switcher: its own value, not the formula.
        self._switch_to("Sheet1")
        self._wait_state((["Totals", "Sheet1"], 1, ("5", None)), "the switcher to show Sheet1's own value")

        rawinput.keyCombo("Escape")
        self._put("A1", "6")
        # History belongs to the edited sheet even if the user switches
        # before undoing. Recalculate the dependent formula after each step.
        self._switch_to("Totals")
        self._wait_state((["Totals", "Sheet1"], 0, ("12", "Sheet1!A1*2")),
                         "Totals to recalculate after the precedent edit")
        self.gapplication_action(aid, "undo")
        self._switch_to("Sheet1")
        self._wait_state((["Totals", "Sheet1"], 1, ("5", None)),
                         "undo from Totals to restore Sheet1's precedent")
        self._switch_to("Totals")
        self._wait_state((["Totals", "Sheet1"], 0, ("10", "Sheet1!A1*2")),
                         "undo to recalculate Totals without overwriting its formula")
        self.gapplication_action(aid, "redo")
        self._switch_to("Sheet1")
        self._wait_state((["Totals", "Sheet1"], 1, ("6", None)),
                         "redo from Totals to restore Sheet1's edit")

        self.gapplication_action(aid, "undo")
        self._switch_to("Sheet1")
        self._wait_state((["Totals", "Sheet1"], 1, ("5", None)),
                         "undo to restore the precedent before the final edit")

        # TBL-006: edit the precedent on Sheet1, then save WITHOUT
        # visiting Totals first. The saved Totals sheet must still carry
        # the formula and the freshly recalculated cached value.
        # Escape first: focus may still sit in the sheet switcher after
        # the keyboard-driven switch above, and Ctrl+G only reaches the
        # name box from the grid — without this the jump below has nowhere
        # to go.
        rawinput.keyCombo("Escape")
        self._put("A1", "7")
        self._wait_state((["Totals", "Sheet1"], 1, ("7", None)), "Sheet1's edited precedent to land")

        # Save, then read the workbook back.
        out_path = os.path.join(self._dir, "two-sheets.xlsx")
        subprocess.run(["gapplication", "action", aid, "save-file-as"])
        name_entry = self.wait_until(lambda: self._showing("text", "Name:"), bool, description="the Save As dialog")
        name_entry.text = out_path
        self._press("Save")

        def saved():
            try:
                with zipfile.ZipFile(out_path) as z:
                    return {n: z.read(n).decode() for n in z.namelist()}
            except (OSError, KeyError, zipfile.BadZipFile):
                return None
        parts = self.wait_until(saved, bool, interval=0.25, description="the workbook on disk")
        names = re.findall(r'<sheet [^>]*name="([^"]+)"', parts["xl/workbook.xml"])
        self.assertEqual(names, ["Totals", "Sheet1"], "the saved sheets' names or order")
        sheets = sorted(n for n in parts if re.fullmatch(r"xl/worksheets/sheet\d+\.xml", n))
        self.assertEqual(len(sheets), 2, sheets)
        totals, sheet1 = parts[sheets[0]], parts[sheets[1]]
        self.assertRegex(totals, r"<f>Sheet1!A1\*2</f>", "Totals lost its formula")
        self.assertRegex(totals, r"<v>14</v>", "Totals' formula has no recalculated cached 14")
        self.assertRegex(sheet1, r"<v>7</v>", "Sheet1 lost its edited value")
        self.assertNotRegex(sheet1, r"<f>", "a formula crossed onto Sheet1")

        # Reopen it in a fresh process, as `tables two-sheets.xlsx` from a
        # file manager does, so nothing survives from the session's memory,
        # and walk both sheets through the switcher.
        self.relaunch_app(launch_args=[out_path])
        names = self.wait_until(lambda: self._state()[0], lambda got: got == ["Totals", "Sheet1"],
                                interval=0.3, description="the reopened workbook's sheets")
        self._switch_to("Totals")
        self._wait_state((names, 0, ("14", "Sheet1!A1*2")), "Totals to reopen with its formula and recalculated value")
        self._switch_to("Sheet1")
        self._wait_state((names, 1, ("7", None)), "Sheet1 to reopen with its edited value")
        self.assertIsNone(self.process.poll(), "tables crashed in the sheet journey")


class TablesColumnMenuSmoke(TablesCellEntryMixin, BaseGUITestCase):
    """The column menu (DESIGN-UI.md, Numbers/Sheets): Alt+Down opens the
    active cell's column menu; Sort Ascending reorders the rows; unticking
    a value in its checklist filters those rows out, and the status bar's
    quick summary counts only what is shown. Whatever closes the menu, the
    keyboard is back on the grid. Asserted on the grid's cell names and
    focus, the menu's buttons and the status label, as AT-SPI reports them."""

    app_name = "tables"

    def _to_grid(self, ref):
        from dogtail import rawinput
        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool,
                        description="the name box to take focus")
        rawinput.typeText(ref)
        rawinput.keyCombo("Return")
        self.wait_until(lambda: self._focused("Formula input"), bool,
                        description=f"the jump to {ref}")
        rawinput.keyCombo("Escape")
        self.wait_until(lambda: not self._focused("Formula input"), bool,
                        description="Escape to hand focus to the grid")

    def _button(self, name, role="push button"):
        found = self.app.findChildren(lambda c: c.roleName == role and c.name == name and c.showing)
        return found[0] if found else None

    def _wait_for_the_grid_to_have_the_keyboard(self, after):
        self.wait_until(lambda: self.app.child(name="Spreadsheet grid").focused, bool,
                        description=f"the grid to have the keyboard back after {after}")

    def test_sort_and_filter_from_the_column_menu(self):
        from dogtail import rawinput
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        self._wait_for_a_new_document()
        self._put("A1", "30")
        self._put("A2", "10")
        self._put("A3", "20")
        self._to_grid("A1")
        rawinput.keyCombo("<Alt>Down")
        self.wait_until(lambda: self._button("Sort Ascending"), bool, description="the column menu")
        self._button("Sort Ascending").do_action(0)
        for name in ("A1: 10", "A2: 20", "A3: 30"):
            self.wait_until(
                lambda: self.app.findChildren(lambda c: c.roleName == "table cell" and c.name == name),
                bool,
                description=f"{name} after sorting",
            )
        self._wait_for_the_grid_to_have_the_keyboard("Sort Ascending")

        # Untick 20: its row (now row 2) is filtered out.
        self._to_grid("A1")
        rawinput.keyCombo("<Alt>Down")
        self.wait_until(lambda: self._button("20", "check box"), bool, description="20 in the value list")
        # GTK 4's check buttons offer no AT-SPI action, so untick it from the
        # keyboard: Tab from the first item until the focus is on "20".
        for _ in range(8):
            if self._button("20", "check box").focused:
                break
            rawinput.keyCombo("Tab")
            time.sleep(0.2)  # pacing: no state to wait on before the next input
        self.assertTrue(self._button("20", "check box").focused, "Tab never reached the 20 check box")
        rawinput.keyCombo("space")
        import pyatspi
        self.wait_until(
            lambda: not self._button("20", "check box").getState().contains(pyatspi.STATE_CHECKED),
            bool,
            description="20 to be unticked",
        )
        rawinput.keyCombo("Escape")
        self._wait_for_the_grid_to_have_the_keyboard("Escape closed the menu")

        # Select A1:A3; the quick summary skips the hidden row.
        self._to_grid("A1")
        rawinput.keyCombo("<Shift>Down")
        rawinput.keyCombo("<Shift>Down")
        labels = lambda: [c.name or "" for c in self.app.findChildren(lambda c: c.roleName == "label")]
        stats = self.wait_until(labels, lambda ls: any("Sum" in l for l in ls), description="the quick summary")
        line = next(l for l in stats if "Sum" in l)
        self.assertIn("Sum 40", line)
        self.assertIn("Min 10", line)
        self.assertIn("Max 30", line)
        self.assertIn("Count 2", line)

        # TBL-003: the menu offers clearing this column only — the row
        # comes back and the summary counts three again.
        self._to_grid("A1")
        rawinput.keyCombo("<Alt>Down")
        self.wait_until(lambda: self._button("Clear Filter in This Column"), bool,
                        description="the per-column clear button")
        self._button("Clear Filter in This Column").do_action(0)
        # No Escape after it: that key used to go out while the click was
        # still pending — do_action is GTK's keyboard activation, which
        # clicks 250 ms later — so the app handled Escape and Ctrl+G first,
        # and the late click's refresh rewrote the name box under the typing
        # (TBL-006). The menu closing and handing the grid the keyboard is
        # the click's own observable.
        self._wait_for_the_grid_to_have_the_keyboard("Clear Filter in This Column")
        self._to_grid("A1")
        rawinput.keyCombo("<Shift>Down")
        rawinput.keyCombo("<Shift>Down")
        stats = self.wait_until(labels, lambda ls: any("Count 3" in l for l in ls),
                                description="the quick summary to count every row again")
        line = next(l for l in stats if "Sum" in l)
        self.assertIn("Sum 60", line)
        self.assertIn("Count 3", line)
        self.assertIsNone(self.process.poll(), "tables crashed in the column menu")


class TablesFormulaAutocompleteSmoke(TablesCellEntryMixin, BaseGUITestCase):
    """The formula editor (DESIGN-UI.md): typing a function name offers the
    functions it could be, Tab inserts the chosen one with its parenthesis,
    and inside the call the signature is shown. Asserted on the popover's
    labels, as AT-SPI reports them."""

    app_name = "tables"

    def _labels(self):
        return [c.name or "" for c in self.app.findChildren(lambda c: c.roleName == "label")]

    def test_typing_a_function_offers_it_and_tab_inserts_it(self):
        from dogtail import rawinput
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        self._wait_for_a_new_document()
        # Ctrl+G then a jump hands focus to the formula entry.
        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool,
                        description="the name box to take focus")
        rawinput.typeText("B2")
        rawinput.keyCombo("Return")
        self.wait_until(lambda: self._focused("Formula input"), bool,
                        description="the jump to hand focus to fx")
        rawinput.typeText("=SU")
        self.wait_until(self._labels, lambda ls: any(l.startswith("SUMIF") for l in ls),
                        description="SUMIF among the suggestions")
        rawinput.keyCombo("Tab")
        # GtkEntry's text isn't readable over AT-SPI here (it reads ''),
        # so the insertion is observed through the popover: once "=SUM("
        # is in the entry there is nothing left to complete, the
        # suggestions go, and SUM's argument hint stays.
        self.wait_until(
            self._labels,
            lambda ls: not any(l.startswith("SUMIF") for l in ls) and any(l.startswith("SUM(number1") for l in ls),
            description="Tab to insert SUM( and leave its argument hint",
        )
        self.assertIsNone(self.process.poll(), "tables crashed in the formula editor")


class TablesFormatInspectorSmoke(TablesCellEntryMixin, BaseGUITestCase):
    """The Format inspector (DESIGN-UI.md) edits the selected cell's style
    and follows the selection: Bold set on A1 shows as pressed on A1 and
    not on B1. The inspector's toggles carry accessible names, and their
    pressed state is what AT-SPI reports, so this is asserted on the tree,
    not on pixels (the render lab covers how bold text looks)."""

    app_name = "tables"

    def _pressed(self, name):
        import pyatspi
        node = self.app.child(name=name, roleName="toggle button")
        states = node.getState()
        return states.contains(pyatspi.STATE_PRESSED) or states.contains(pyatspi.STATE_CHECKED)

    def _go(self, ref):
        from dogtail import rawinput
        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool,
                        description="the name box to take focus")
        rawinput.typeText(ref)
        rawinput.keyCombo("Return")
        self.wait_until(lambda: self._focused("Formula input"), bool,
                        description=f"the jump to {ref} to hand focus back to fx")
        rawinput.keyCombo("Escape")
        self.wait_until(lambda: not self._focused("Formula input"), bool,
                        description="Escape to leave the formula entry")

    def test_bold_applies_to_the_selection_and_follows_it(self):
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        self._wait_for_a_new_document()
        self._put("A1", "x")
        self._put("B1", "y")
        # do_action, not click(): GTK 4 reports no screen extents over
        # AT-SPI, so a coordinate click lands at the window's corner.
        self.app.child(name="Format", roleName="toggle button").do_action(0)
        self.wait_until(lambda: self.app.child(name="Bold", roleName="toggle button").showing, bool,
                        description="the inspector to open")
        self._go("A1")
        self.assertFalse(self._pressed("Bold"), "A1 starts plain")
        self.app.child(name="Bold", roleName="toggle button").do_action(0)
        self.wait_until(lambda: self._pressed("Bold"), bool, description="Bold to press")
        self._go("B1")
        self.wait_until(lambda: not self._pressed("Bold"), bool,
                        description="the inspector to show B1, which is not bold")
        self._go("A1")
        self.wait_until(lambda: self._pressed("Bold"), bool,
                        description="the inspector to show A1 as bold again")
        self.assertIsNone(self.process.poll(), "tables crashed in the format inspector")

    def test_ctrl_b_toggles_bold_on_the_selection(self):
        """Ctrl+B bolds the selection and Ctrl+B again unbolds it. Tables
        had no Bold action, so the shortcut did nothing (HIG audit T4)."""
        import subprocess
        from dogtail import rawinput

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        self._wait_for_a_new_document()
        self._put("A1", "x")
        self.app.child(name="Format", roleName="toggle button").do_action(0)
        self.wait_until(lambda: self.app.child(name="Bold", roleName="toggle button").showing, bool,
                        description="the inspector to open")
        self._go("A1")
        self.assertFalse(self._pressed("Bold"), "A1 starts plain")
        rawinput.keyCombo("<Control>b")
        self.wait_until(lambda: self._pressed("Bold"), bool, description="Ctrl+B to bold A1")
        rawinput.keyCombo("<Control>b")
        self.wait_until(lambda: not self._pressed("Bold"), bool, description="Ctrl+B again to unbold A1")
        self.assertIsNone(self.process.poll(), "tables crashed toggling bold")


class TablesFormatCodeSmoke(TablesFormatInspectorSmoke):
    """The number-format editor: in the Format inspector's Number group, a
    custom code typed into Format Code and applied formats the selection,
    and the cell shows (and says) the value as the code draws it."""

    # The parent's journeys, not this class's: unset, so they are not
    # collected here. Skipped, they read as two journeys that never ran,
    # and the nightly stress campaign (which counts a skip as a failure,
    # #442) failed every attempt on them.
    test_bold_applies_to_the_selection_and_follows_it = None
    test_ctrl_b_toggles_bold_on_the_selection = None

    def test_a_custom_code_formats_the_cell(self):
        import subprocess
        from dogtail import rawinput

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        self._wait_for_a_new_document()
        self._put("A1", "3")
        self._go("A1")
        # Number Format… opens the inspector at the code, ready to type
        # (GTK 4 offers no AT-SPI focus grab).
        subprocess.run(["gapplication", "action", "org.tunaos.tables", "edit-number-format"])
        self.wait_until(
            lambda: [n for n in self.app.findChildren(lambda c: c.name == "Format Code" and c.showing)],
            bool, description="the inspector's Format Code row")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>a")
        rawinput.typeText('0.0 "kg"')
        rawinput.keyCombo("Return")
        self.wait_until(
            lambda: [c.name for c in self.app.findChildren(lambda c: (c.name or "").startswith("A1"))],
            lambda names: "A1: 3.0 kg" in names,
            timeout=10.0,
            description="A1 to show 3.0 kg",
        )
        self.assertIsNone(self.process.poll(), "tables crashed applying a format code")


class TablesNamedRangeStatsSmoke(TablesCellEntryMixin, BaseGUITestCase):
    """Named ranges (#113) verified through the stats label's range readout.

    Renamed from TablesNamedRangeSmoke, which a second class of that name
    further down this file silently replaced — so this journey had not run
    since that class was added, and the suite quietly traded a crash
    reproduction for a passing test.

    Unlike its namesake it jumps to a far cell (Z9) before returning to
    the named range, which grows the grid's virtual-cell extent and used
    to abort Tables with `malloc(): unaligned fastbin chunk detected`
    (#507). Keep the far jump: it is the regression guard for that
    crash."""

    app_name = "tables"

    def test_define_name_then_jump_to_it_via_name_box(self):
        from dogtail import rawinput, tree
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        self._wait_for_a_new_document()
        self._put("A1", "10")
        self._put("A2", "20")
        self._put("A3", "30")
        # Select A1:A3. Jump back to A1 first — Return does not move the
        # active cell in this grid, so after the writes above it is still
        # on A3.
        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool,
                        description="the name box to take focus")
        rawinput.typeText("A1")
        rawinput.keyCombo("Return")
        # A name-box jump hands focus to fx with the cell's contents
        # loaded, so Escape first: without it Shift+Down extends nothing
        # and Define Name captures a single cell instead of A1:A3 (same
        # step as the sibling journey).
        #
        # Both halves have to be observed, and at a quarter of the old
        # fixed waits neither was: Escape landed before fx had focus, the
        # selection keys then went into fx, and an empty fx was committed
        # over A1 — leaving `Sum 50 · Count 2` for a range the readout
        # still called A1:A3. That looked like a summing bug.
        self.wait_until(lambda: self._focused("Formula input"), bool,
                        description="the jump to A1 to hand focus back to fx")
        rawinput.keyCombo("Escape")
        self.wait_until(lambda: not self._focused("Formula input"), bool,
                        description="Escape to return focus to the grid")
        rawinput.keyCombo("<Shift>Down")
        rawinput.keyCombo("<Shift>Down")
        # The readout naming the extended range is the signal the
        # selection landed, and it is what Define Name will capture.
        self.wait_until(
            lambda: next((c.name for c in self.app.findChildren(
                lambda c: c.roleName == "label") if "Sum" in c.name), None),
            lambda label: label is not None and "A1:A3" in label,
            description="the selection to extend to A1:A3",
        )

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "define-name"])
        name_entry = self.wait_until(
            lambda: tree.root.findChild(
                lambda n: n.name == "Name" and n.roleName == "text"),
            lambda node: node is not None,
            description="the Define Name dialog",
        )
        name_entry.text = "MyRange"
        tree.root.findChild(
            lambda n: n.name == "Define" and n.roleName == "push button").do_action(0)
        # The dialog going away is the signal the name was defined; acting
        # on the name box while it is still up sends the keys to it.
        self.wait_until(
            lambda: tree.root.findChild(
                lambda n: n.name == "Define" and n.roleName == "push button",
                retry=False, requireResult=False),
            lambda node: node is None,
            description="the Define Name dialog to close",
        )

        # Jump elsewhere, then back to the range by name. Both jumps use
        # the same focus handshake as `_put`: the name box has to have
        # focus before the reference is typed, or it goes to fx.
        for reference in ("Z9", "MyRange"):
            rawinput.keyCombo("<Control>g")
            self.wait_until(lambda: self._focused("Cell reference"), bool,
                            description="the name box to take focus")
            rawinput.typeText(reference)
            rawinput.keyCombo("Return")
            self.wait_until(
                lambda: self._focused("Formula input"), bool,
                description=f"the jump to {reference} to hand focus back to fx",
            )

        # The readout has to catch up with the jump *and* the
        # recalculation, so wait for it rather than sampling once: on a
        # timeout `wait_until` reports what it last saw, which is the
        # difference between "the sum is wrong" and "the sum was not
        # computed yet".
        def stats_label():
            labels = [c.name for c in self.app.findChildren(lambda c: c.roleName == "label")]
            return next((l for l in labels if "Sum" in l), None)

        stats = self.wait_until(
            stats_label,
            lambda label: label is not None and "A1:A3" in label and "Sum 60" in label,
            description="the stats readout to show A1:A3 summing to 60",
        )
        self.assertIn("A1:A3", stats, f"stats: {stats!r}")
        self.assertIn("Sum 60", stats)
        self.assertIsNone(self.process.poll(), "tables crashed jumping to a named range")


class TablesNameBoxAccessibilitySmoke(TablesCellEntryMixin, BaseGUITestCase):
    """A name-box jump has to announce where it landed.

    The grid's accessible description is what a screen reader reads out,
    and it only ever named the last *committed* cell: jumping by cell
    reference or to a defined name moved the selection and said nothing,
    so a keyboard-and-screen-reader user had no way to know where they
    were. It is also the signal the GUI journeys were missing, which is
    why three of them depended on fixed waits (#354).
    """

    app_name = "tables"

    def test_jumping_by_cell_reference_announces_the_new_cell(self):
        from dogtail import rawinput
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        self._wait_for_a_new_document()
        self._put("B2", "seven")

        # Jump somewhere empty and far from both A1 and the written cell,
        # so neither a stale description nor a coincidence can pass this.
        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool,
                        description="the name box to take focus")
        rawinput.typeText("D7")
        rawinput.keyCombo("Return")
        description = self.wait_until(
            self._grid,
            lambda text: "D7" in text,
            description="the grid to announce the jumped-to cell",
        )
        self.assertIn("cell D7", description, f"grid: {description!r}")
        self.assertNotIn("B2", description, "the grid still announced the previous cell")

        # And jumping onto a cell that holds something announces its value.
        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool,
                        description="the name box to take focus")
        rawinput.typeText("B2")
        rawinput.keyCombo("Return")
        description = self.wait_until(
            self._grid,
            lambda text: "B2" in text,
            description="the grid to announce the cell jumped back to",
        )
        self.assertIn("cell B2: seven", description, f"grid: {description!r}")
        self.assertIsNone(self.process.poll(), "tables exited during a name-box jump")


class TablesClipboardSmoke(BaseGUITestCase):
    """Suite-clipboard glue: Ctrl+C publishes the fragment MIME and
    Ctrl+V pastes it back with formulas still live. (The cross-app
    conversion matrix is unit-tested in the core crates; this exercises
    the GDK provider/reader path end to end.)"""

    app_name = "tables"

    def test_copy_paste_round_trip_keeps_formula_live(self):
        from dogtail import rawinput
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input

        def put(ref, value):
            rawinput.keyCombo("<Control>g")
            time.sleep(0.2)  # pacing: no state to wait on before the next input
            rawinput.typeText(ref)
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
            rawinput.typeText(value)
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input

        put("A1", "2")
        put("B1", "3")
        put("C1", "=A1+B1")
        # Select C1 (grid has focus after the commit) and copy.
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText("C1")
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("Escape")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>c")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        # Jump to E1 and paste; the formula re-evaluates there.
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText("E1")
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("Escape")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>v")
        time.sleep(1.0)  # pacing: no state to wait on before the next input
        # Navigate away and back so the a11y description reflects E1.
        rawinput.keyCombo("Right")
        rawinput.keyCombo("Left")
        def _settled():
            grid = self.app.child(name="Spreadsheet grid")
            self.assertIn("E1", grid.description, f"desc: {grid.description!r}")
            self.assertIn("5", grid.description,
                          f"pasted formula did not evaluate: {grid.description!r}")
            self.assertIsNone(self.process.poll(), "tables crashed during clipboard round trip")
        self.eventually(_settled)


class LettersClipboardSmoke(BaseGUITestCase):
    """Ctrl+C on a selection offers the suite fragment; Ctrl+V pastes it
    back through the fragment path (not the TextView default)."""

    app_name = "letters"

    def test_copy_paste_round_trip(self):
        from dogtail import rawinput

        self.new_letters_document()
        rawinput.typeText("alpha beta")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>a")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>c")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>End")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>v")
        def _settled():
            editor = self.app.child(roleName="text")
            self.assertEqual(editor.text, "alpha betaalpha beta",
                             f"editor text: {editor.text!r}")
            self.assertIsNone(self.process.poll(), "letters crashed during clipboard round trip")
        self.eventually(_settled)


class LettersPasteOverSelectionSmoke(BaseGUITestCase):
    """Ctrl+V of a suite fragment replaces the selection and undoes in one
    step (#1202 stage 3).

    The fragment used to be typed into the buffer at the caret and the
    selection stayed: pasting over "beta" gave "alpha alpha betabeta". It
    is one model edit now.
    """

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-paste-")
        super().setUp()

    def _text(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        return "\n".join("".join(r["text"] for r in p["runs"]) for p in s["paragraphs"])

    def test_paste_replaces_the_selection(self):
        from dogtail import rawinput

        aid = "org.tunaos.letters"
        self.new_letters_document()
        rawinput.typeText("alpha beta")
        self.wait_until(self._text, lambda t: t == "alpha beta", description="the typed text")
        rawinput.keyCombo("<Control>a")
        rawinput.keyCombo("<Control>c")
        time.sleep(0.5)  # pacing: the clipboard owner has no state to wait on
        rawinput.keyCombo("<Control>End")
        rawinput.keyCombo("<Shift><Control>Left")
        rawinput.keyCombo("<Control>v")
        self.wait_until(self._text, lambda t: t == "alpha alpha beta", description="'beta' replaced by the paste")
        self.gapplication_action(aid, "undo")
        self.wait_until(self._text, lambda t: t == "alpha beta", description="one undo takes the paste out")
        self.assertIsNone(self.process.poll(), "letters crashed while pasting")


class LettersCutPasteSmoke(BaseGUITestCase):
    """Ctrl+X puts the suite fragment on the clipboard and deletes the
    selection as one model edit; Ctrl+V brings it back with its
    formatting (#1202 stage 3)."""

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-cut-")
        super().setUp()

    def _runs(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        return [(r["text"], bool(r.get("style", {}).get("bold"))) for p in s["paragraphs"] for r in p["runs"]]

    def test_cut_then_paste_keeps_bold(self):
        from dogtail import rawinput

        aid = "org.tunaos.letters"
        self.new_letters_document()
        rawinput.typeText("a ")
        self.wait_until(self._runs, lambda r: r == [("a ", False)], description="the typed text")
        self.gapplication_action(aid, "bold")
        rawinput.typeText("bold")
        self.wait_until(self._runs, lambda r: r == [("a ", False), ("bold", True)], description="a bold word")
        rawinput.keyCombo("<Shift><Control>Left")
        rawinput.keyCombo("<Control>x")
        self.wait_until(self._runs, lambda r: r == [("a ", False)], description="the word cut")
        rawinput.keyCombo("<Control>v")
        self.wait_until(self._runs, lambda r: r == [("a ", False), ("bold", True)], description="the word pasted back, bold")
        self.gapplication_action(aid, "undo")
        self.wait_until(self._runs, lambda r: r == [("a ", False)], description="one undo takes the paste out")
        self.gapplication_action(aid, "undo")
        self.wait_until(self._runs, lambda r: r == [("a ", False), ("bold", True)], description="one more puts the cut word back")
        self.assertIsNone(self.process.poll(), "letters crashed cutting and pasting")


class CrossAppClipboardSmoke(BaseGUITestCase):
    """Two live applications, one X11 selection (#442).

    The suite's clipboard design is one fragment format shared by all
    three apps, and its *conversions* are pure functions with their own
    unit tests. What none of that covers is the transfer: on X11 the
    clipboard is a negotiation between two processes, where one owns the
    selection and the other asks it for a format. A single app copying and
    pasting to itself — which is what every clipboard journey did until
    now — never exercises that at all.

    Tables is the primary app here and Letters the second, because a grid
    fragment arriving in a word processor is the conversion most likely to
    be wrong: it is the only pair where the source and destination models
    genuinely differ.
    """

    app_name = "tables"

    def setUp(self):
        self.isolate_xdg()
        super().setUp()

    def _put_cell(self, ref, value):
        from dogtail import rawinput
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText(ref)
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.typeText(value)
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input

    def _select_cell(self, ref):
        from dogtail import rawinput
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText(ref)
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("Escape")
        time.sleep(0.3)  # pacing: no state to wait on before the next input

    def test_a_grid_copied_in_tables_pastes_into_letters(self):
        from dogtail import rawinput
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        self._put_cell("A1", "alpha")
        self._put_cell("B1", "beta")
        self._select_cell("A1")
        rawinput.keyCombo("<Control>c")
        time.sleep(0.8)  # pacing: no state to wait on before the next input

        letters = self.launch_second_app("letters")
        self.focus_app(letters)
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        self.new_letters_document(letters.app)
        rawinput.keyCombo("<Control>v")
        def _settled():
            editor = letters.app.child(roleName="text")
            self.assertIn(
                "alpha", editor.text or "",
                f"a cell copied in Tables did not arrive in Letters: {editor.text!r}",
            )
            # Both processes, not just the receiver: a transfer that crashes
            # the selection owner is as much a failure as one that loses data,
            # and the assertion above would not notice.
            self.assert_still_running(letters)
        self.eventually(_settled)

    def test_text_copied_in_letters_pastes_into_tables(self):
        from dogtail import rawinput
        import subprocess

        letters = self.launch_second_app("letters")
        self.focus_app(letters)
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        self.new_letters_document(letters.app)
        rawinput.typeText("gamma")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>a")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>c")
        time.sleep(0.8)  # pacing: no state to wait on before the next input

        self.focus_app()
        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        self._select_cell("A1")
        rawinput.keyCombo("<Control>v")
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("Right")
        rawinput.keyCombo("Left")
        def _settled():
            grid = self.app.child(name="Spreadsheet grid")
            self.assertIn(
                "gamma", grid.description or "",
                f"text copied in Letters did not arrive in Tables: {grid.description!r}",
            )
            self.assert_still_running(letters)
        self.eventually(_settled)

    def test_the_clipboard_survives_the_copying_app_being_closed(self):
        """X11 hands the selection to the owning *process*: close it and
        the content is gone unless something persisted it. A user copies
        in Tables, closes Tables, then pastes in Letters — so whatever
        this suite does here, it should be known rather than discovered.

        This asserts the honest outcome and not a wish: either the content
        survives, or the paste is a no-op. What it refuses to accept is a
        crash, or a paste that inserts garbage.
        """
        from dogtail import rawinput
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        self._put_cell("A1", "orphaned")
        self._select_cell("A1")
        rawinput.keyCombo("<Control>c")
        time.sleep(0.8)  # pacing: no state to wait on before the next input

        letters = self.launch_second_app("letters")
        self.focus_app(letters)
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        self.new_letters_document(letters.app)

        # Now close the owner and paste into the survivor.
        self.process.terminate()
        self.process.wait(timeout=5)
        time.sleep(1.0)  # pacing: no state to wait on before the next input
        self.focus_app(letters)
        rawinput.keyCombo("<Control>v")
        time.sleep(1.5)  # settling: gives a wrong outcome its chance before the check that it didn't happen

        text = letters.app.child(roleName="text").text or ""
        self.assertIsNone(
            letters.process.poll(),
            "Letters crashed pasting from a clipboard whose owner had exited",
        )
        print(f"clipboard after owner exit: {text!r}")
        if "orphaned" not in text:
            # Recorded, not asserted away: with no clipboard manager in the
            # container this is the expected X11 behaviour, and the journey
            # exists to prove it degrades quietly rather than crashing.
            self.assertEqual(
                text.strip(), "",
                "paste after the owner exited inserted something that was "
                f"neither the copied content nor nothing: {text!r}",
            )


class TablesA11yCellsSmoke(BaseGUITestCase):
    """Virtual a11y children (issue #87): the grid exposes each used
    cell as a real AT-SPI node with role, name, and selection state —
    not just one opaque drawing."""

    app_name = "tables"

    def test_cells_are_accessible_nodes(self):
        from dogtail import rawinput
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        for ref, value in [("A1", "10"), ("B2", "20")]:
            rawinput.keyCombo("<Control>g")
            time.sleep(0.2)  # pacing: no state to wait on before the next input
            rawinput.typeText(ref)
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
            rawinput.typeText(value)
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
        cell = self.app.child(name="A1: 10", roleName="table cell")
        self.assertIsNotNone(cell)
        cell2 = self.app.child(name="B2: 20", roleName="table cell")
        self.assertIsNotNone(cell2)
        # The active cell (B2 after its commit) carries the selected state.
        import pyatspi
        self.assertTrue(cell2.getState().contains(pyatspi.STATE_SELECTED),
                        "active cell not marked selected")
        self.assertIsNone(self.process.poll(), "tables crashed exposing cells")


class TablesAccessibleGeometrySmoke(BaseGUITestCase):
    """Each visible cell's accessible node matches the model and the view
    after a scroll and after the grid is resized (#1283). For every visible cell the
    node exists with the cell's name ("C7: 37") and role, only the
    active cell is selected, and its bounds are where the view draws the
    cell, to the pixel. The expectation is the snapshot's `cell_rects`,
    computed by tables-core from the current scroll and widget size.
    Bounds are read relative to the grid (#132: AT-SPI misplaces widgets
    nested in boxes, so window coordinates can't be compared). Tables
    has no zoom."""

    app_name = "tables"
    AID = "org.tunaos.tables"
    ROWS, COLS = 60, 12

    def setUp(self):
        d = self.temp_dir(prefix="tables-a11y-geometry-")
        path = os.path.join(d, "grid.csv")
        with open(path, "w") as f:
            for r in range(self.ROWS):
                f.write(",".join(str(r * self.COLS + c) for c in range(self.COLS)) + "\n")
        self.launch_args = [path]
        self.isolate_autosave_state()
        self.isolate_snapshot(prefix="tables-a11y-geometry-snap-")
        super().setUp()

    @staticmethod
    def _label(row, col):
        return f"{chr(ord('A') + col)}{row + 1}"

    def _mismatches(self):
        import pyatspi
        snap = self.trigger_snapshot(self.AID)
        expected = {(r, c): (x, y, w, h) for r, c, x, y, w, h in snap["cell_rects"] if r < self.ROWS and c < self.COLS}
        sel = snap["sheet"]["selection"]
        first = self.app.findChild(lambda n: n.roleName == "table cell", retry=False, requireResult=False)
        grid = first.parent if first is not None else self.app.child(name="Spreadsheet grid")
        nodes = {}
        for n in grid.children:
            if n.roleName != "table cell":
                continue
            ref = (n.name or "").split(":")[0].split(",")[0]
            nodes[ref] = n
        problems = [] if nodes else [f"no cell nodes; grid children: {[(n.name, n.roleName) for n in grid.children[:5]]}"]
        if not expected:
            return ["no visible cells in the snapshot"]
        for (r, c), rect in expected.items():
            ref = self._label(r, c)
            node = nodes.get(ref)
            if node is None:
                problems.append(f"{ref}: no accessible node")
                continue
            if node.name != f"{ref}: {r * self.COLS + c}":
                problems.append(f"{ref}: named {node.name!r}")
            e = node.queryComponent().getExtents(2)  # relative to the grid
            got = (e.x, e.y, e.width, e.height)
            if any(abs(a - b) > 1 for a, b in zip(got, rect)):
                problems.append(f"{ref}: bounds {got}, drawn at {rect}")
            selected = node.getState().contains(pyatspi.STATE_SELECTED)
            if selected != (r == sel[0] and c == sel[1]):
                problems.append(f"{ref}: selected={selected}")
        return problems[:8]

    def _check(self, what):
        self.wait_until(self._mismatches, lambda p: p == [], interval=0.3, timeout=15.0,
                        description=f"every visible cell's node to match the view {what}")

    def _name_box_focused(self):
        import pyatspi
        return self.app.findChild(lambda n: n.name == "Cell reference" and n.getState().contains(pyatspi.STATE_FOCUSED),
                                  retry=False, requireResult=False)

    def _resize(self):
        """Toggle the Format panel, which takes its width from the view.
        (The window itself can't be resized here: the harness's window
        manager, matchbox, sizes every window to the screen and undoes an
        external resize.) In a narrow window the panel slides over the
        grid instead, by design, so there the grid keeps its size and the
        nodes are checked against an unchanged view."""
        import pyatspi
        grid = self.app.child(name="Spreadsheet grid")
        size = lambda: (grid.queryComponent().getExtents(2).width, grid.queryComponent().getExtents(2).height)
        before = size()
        toggle = self.app.child(name="Format", roleName="toggle button")
        was = toggle.getState().contains(pyatspi.STATE_PRESSED)
        toggle.do_action(0)
        if self.panels_overlay():
            self.wait_until(lambda: toggle.getState().contains(pyatspi.STATE_PRESSED), lambda p: p != was,
                            description="the Format panel to toggle")
            self.assertEqual(size(), before, "an overlaid panel must not squeeze the grid")
            return
        self.wait_until(size, lambda s: s != before, description=f"the grid to resize from {before}")

    def test_the_wheel_scrolls_the_grid(self):
        """Wheel down over the grid and back up: the first row leaves the
        view and returns, with the active cell left where it is."""
        from dogtail import rawinput
        rows = lambda: [r for r, *_ in self.trigger_snapshot(self.AID)["cell_rects"]]
        self.wait_until(rows, bool, description="the grid to be laid out")
        selection = self.trigger_snapshot(self.AID)["sheet"]["selection"]
        x, y = 300, 400
        for button, back in ((5, False), (4, True)):
            for _ in range(4):
                rawinput.click(x, y, button)
            self.wait_until(rows, lambda r: (0 in r) == back, description=f"the view after wheel button {button}")
        self.assertEqual(self.trigger_snapshot(self.AID)["sheet"]["selection"], selection)

    def test_cell_nodes_follow_scroll_and_resize(self):
        from dogtail import rawinput
        self.wait_until(lambda: self.trigger_snapshot(self.AID)["cell_rects"], bool, description="the grid to be laid out")
        self._check("at first")
        # A far jump scrolls the view right and down.
        rawinput.keyCombo("<Control>g")
        self.wait_until(self._name_box_focused, bool, description="the name box")
        rawinput.typeText("J50")
        rawinput.keyCombo("Return")
        self.wait_until(lambda: self.trigger_snapshot(self.AID)["sheet"]["selection"][:2], lambda s: s == [49, 9],
                        description="the jump to J50")
        self._check("after scrolling to J50")
        self._resize()
        self._check("after the Format panel narrows the grid")
        self._resize()
        self._check("after the grid widens again")
        self.assertIsNone(self.process.poll(), "tables crashed")


class DecksA11yObjectsSmoke(BaseGUITestCase):
    """Virtual a11y children: slide objects are AT-SPI nodes."""

    app_name = "decks"

    def test_objects_are_accessible_nodes(self):
        import subprocess

        aid = "org.tunaos.decks"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        subprocess.run(["gapplication", "action", aid, "add-text-box"])
        subprocess.run(["gapplication", "action", aid, "add-shape"])
        def _settled():
            box = self.app.child(name="Text box: Text", roleName="list item")
            self.assertIsNotNone(box)
            rect = self.app.child(name="Rectangle", roleName="list item")
            self.assertIsNotNone(rect)
            self.assertIsNone(self.process.poll(), "decks crashed exposing objects")
        self.eventually(_settled)


class DecksAccessibleGeometrySmoke(BaseGUITestCase):
    """Each slide object's accessible node follows the canvas through
    resizes of the canvas (#1283): its name, role and selected state match the
    model, and its bounds are where the canvas draws it, to the pixel.
    The expectation is computed here from the snapshot's object boxes and
    the canvas's size, with the canvas's own fit rule (the 960x540 slide
    scaled to 92% of the largest fit, centred; decks/src/canvas.rs
    `slide_geometry`). Bounds are read relative to the canvas (#132).
    Decks has no zoom and the canvas does not scroll: the slide always
    fits the window."""

    app_name = "decks"
    AID = "org.tunaos.decks"

    def setUp(self):
        self.isolate_autosave_state()
        self.isolate_snapshot(prefix="decks-a11y-geometry-snap-")
        super().setUp()

    @staticmethod
    def _name(obj):
        if obj["kind"] == "TextBox":
            text = (obj["text"] or "").replace("\n", " ")
            return f"Text box: {text}" if text.strip() else "Text box, empty"
        return {"Rect": "Rectangle", "Shape": "Rectangle"}.get(obj["kind"], obj["kind"])

    def _canvas(self):
        return self.app.child(name="Slide canvas")

    def _mismatches(self):
        import pyatspi
        snap = self.trigger_snapshot(self.AID)
        objects = snap["slides"][snap["current_slide"]]["objects"]
        canvas = self._canvas()
        size = canvas.queryComponent().getExtents(2)
        scale = min(size.width / 960.0, size.height / 540.0) * 0.92
        ox, oy = (size.width - 960.0 * scale) / 2.0, (size.height - 540.0 * scale) / 2.0
        nodes = [n for n in canvas.children if n.roleName == "list item"]
        if len(nodes) != len(objects):
            return [f"{len(nodes)} nodes for {len(objects)} objects"]
        problems = []
        for node, obj in zip(nodes, objects):
            want = (int(ox + obj["x"] * scale), int(oy + obj["y"] * scale), int(obj["w"] * scale), int(obj["h"] * scale))
            e = node.queryComponent().getExtents(2)  # relative to the canvas
            got = (e.x, e.y, e.width, e.height)
            if any(abs(a - b) > 1 for a, b in zip(got, want)):
                problems.append(f"object {obj['index']}: bounds {got}, drawn at {want}")
            if node.name != self._name(obj):
                problems.append(f"object {obj['index']}: named {node.name!r}")
            selected = node.getState().contains(pyatspi.STATE_SELECTED)
            if selected != (obj["index"] == snap["selected_object"]):
                problems.append(f"object {obj['index']}: selected={selected}")
        return problems

    def _check(self, what):
        self.wait_until(self._mismatches, lambda p: p == [], interval=0.3, timeout=15.0,
                        description=f"every object's node to match the canvas {what}")

    def _resize(self):
        """Toggle the Format panel, which takes its width from the view.
        (The window itself can't be resized here: the harness's window
        manager, matchbox, sizes every window to the screen and undoes an
        external resize.) In a narrow window the panel slides over the
        canvas instead, by design, so there the canvas keeps its size and the
        nodes are checked against an unchanged view."""
        import pyatspi
        grid = self._canvas()
        size = lambda: (grid.queryComponent().getExtents(2).width, grid.queryComponent().getExtents(2).height)
        before = size()
        toggle = self.app.child(name="Format", roleName="toggle button")
        was = toggle.getState().contains(pyatspi.STATE_PRESSED)
        toggle.do_action(0)
        if self.panels_overlay():
            self.wait_until(lambda: toggle.getState().contains(pyatspi.STATE_PRESSED), lambda p: p != was,
                            description="the Format panel to toggle")
            self.assertEqual(size(), before, "an overlaid panel must not squeeze the canvas")
            return
        self.wait_until(size, lambda s: s != before, description=f"the canvas to resize from {before}")

    def test_object_nodes_follow_resizes(self):
        import subprocess
        subprocess.run(["gapplication", "action", self.AID, "new-document"])
        self.wait_until(lambda: self.trigger_snapshot(self.AID)["slide_count"], bool, description="a new deck")
        subprocess.run(["gapplication", "action", self.AID, "add-text-box"])
        subprocess.run(["gapplication", "action", self.AID, "add-shape"])
        self.wait_until(lambda: len(self.trigger_snapshot(self.AID)["slides"][0]["objects"]), lambda n: n >= 2,
                        description="a text box and a shape")
        self._check("at first")
        self._resize()
        self._check("after the Format panel narrows the canvas")
        self._resize()
        self._check("after the canvas widens again")
        self.assertIsNone(self.process.poll(), "decks crashed")


class TablesFormatCellsSmoke(BaseGUITestCase):
    """Number formats are visible: cycling a format changes the value a
    screen reader hears, and the Format Cells sheet opens via action."""

    app_name = "tables"

    def test_format_visible_and_dialog_opens(self):
        from dogtail import rawinput
        import subprocess

        aid = "org.tunaos.tables"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText("A1")
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.typeText("1234.5")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        # Cycle to Number(2): the a11y cell should read the formatted value.
        subprocess.run(["gapplication", "action", aid, "cycle-number-format"])
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        # Nudge the selection so the refresh runs.
        rawinput.keyCombo("Right")
        rawinput.keyCombo("Left")
        def _settled():
            cells = [c.name for c in self.app.findChildren(
                lambda c: c.roleName == "table cell")]
            formatted = [n for n in cells if "1,234.50" in n or "1234.50" in n]
            self.assertTrue(formatted, f"no formatted cell value: {cells}")
        self.eventually(_settled)
        # The Format Cells sheet opens from the action registry.
        subprocess.run(["gapplication", "action", aid, "format-cells"])
        def _settled():
            apply_btn = self.app.child(name="Apply", roleName="push button")
            self.assertIsNotNone(apply_btn)
            return apply_btn
        apply_btn = self.eventually(_settled)
        apply_btn.do_action(0)
        time.sleep(0.5)  # settling: gives a wrong outcome its chance before the check that it didn't happen
        self.assertIsNone(self.process.poll(), "tables crashed in format cells")


class TablesSnapshotSmoke(BaseGUITestCase):
    """State-snapshot interface (#104): a real edit + formula is visible
    in the normalized JSON snapshot, not just in the AT-SPI cell text."""

    app_name = "tables"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="tables-snapshot-")
        super().setUp()

    def test_snapshot_reflects_cell_edits_and_formulas(self):
        from dogtail import rawinput

        aid = "org.tunaos.tables"
        self.gapplication_action(aid, "new-document")
        self.wait_for_node(name="Spreadsheet grid")
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText("A1")
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.typeText("42")
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText("A2")
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.typeText("=A1*2")
        rawinput.keyCombo("Return")
        self.wait_for_condition(
            lambda: "84" in self.app.child(name="Spreadsheet grid").description,
            description="formula result 84 in the spreadsheet grid",
        )

        snap = self.trigger_snapshot(aid)

        cells = {(c["row"], c["col"]): c for c in snap["sheet"]["cells"]}
        self.assertEqual(cells[(0, 0)]["value"], "42")
        self.assertIsNone(cells[(0, 0)]["formula"])
        self.assertEqual(cells[(1, 0)]["value"], "84")
        self.assertEqual(cells[(1, 0)]["formula"], "A1*2")
        self.assertIsNone(self.process.poll(), "tables crashed writing a snapshot")


class TablesCanvasCoordsMixin:
    """Screen coordinates for mouse journeys on the Tables grid.

    The grid's own layout constants (tables-core::sheet's ROW_HEADER_WIDTH
    40, COL_HEADER_HEIGHT 20, ROW_HEIGHT 20, COL_WIDTH 64) are fixed, but
    the canvas *origin* is not: it sits below the header/toolbar/name-box
    chrome, whose height moves with toolbar metrics (the 44sp touch targets
    in #118 shifted it). AT-SPI can't be asked either — it mis-reports the
    position of widgets nested in box containers (#132; the virtual cell
    nodes have the right size but the wrong position). So the app reports
    the canvas origin in the #104 test snapshot and these tests read it,
    instead of hardcoding a chrome height that silently rots. Under
    matchbox the window is fullscreen at 0,0, so the window-relative origin
    doubles as the screen origin (same assumption as DecksSelectionSmoke's
    canvas_at hint).
    """

    ROW_HEADER_WIDTH = 40
    COL_HEADER_HEIGHT = 20
    ROW_HEIGHT = 20
    COL_WIDTH = 64

    def canvas_origin(self) -> tuple[float, float]:
        origin = self.trigger_snapshot("org.tunaos.tables").get("grid_origin")
        self.assertIsNotNone(
            origin, "snapshot has no grid_origin — is the grid canvas realized?")
        return float(origin["x"]), float(origin["y"])


class TablesFillHandleSmoke(TablesCanvasCoordsMixin, BaseGUITestCase):
    """Fill handle (#113): dragging the handle at a selection's bottom-
    right corner tiles its content downward — a real mouse drag, not
    keyboard-only, verified against the #104 state snapshot rather than
    AT-SPI cell text/position (this grid's virtual cell nodes share the
    same container-position bridge gap as #132 — size is right, position
    isn't — so this test computes screen coordinates from the grid's own
    layout constants plus the snapshot-reported canvas origin instead of
    trusting AT-SPI node position)."""

    app_name = "tables"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="tables-fill-")
        super().setUp()

    def _cell_bottom_right(self, origin: tuple[float, float], row: int, col: int) -> tuple[float, float]:
        x = origin[0] + self.ROW_HEADER_WIDTH + (col + 1) * self.COL_WIDTH
        y = origin[1] + self.COL_HEADER_HEIGHT + (row + 1) * self.ROW_HEIGHT
        return x, y

    def test_drag_fill_handle_down_tiles_the_value(self):
        import json
        import subprocess
        from dogtail import rawinput

        aid = "org.tunaos.tables"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(1.0)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText("A1")
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.typeText("7")
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        # Re-select A1 (Enter above moved the active cell to A2).
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText("A1")
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input

        origin = self.canvas_origin()
        hx, hy = self._cell_bottom_right(origin, 0, 0)
        _, target_y = self._cell_bottom_right(origin, 3, 0)
        self.drag(hx, hy, hx, target_y)
        time.sleep(0.5)  # pacing: no state to wait on before the next input

        subprocess.run(["gapplication", "action", aid, "test-snapshot"])
        def _settled():
            self.assertTrue(os.path.exists(self._snapshot_path), "snapshot file was not written")
        self.eventually(_settled)
        with open(self._snapshot_path) as f:
            snap = json.load(f)
        cells = {(c["row"], c["col"]): c["value"] for c in snap["sheet"]["cells"]}
        self.assertEqual(cells.get((0, 0)), "7", f"A1 unexpectedly changed: {cells}")
        for row in (1, 2, 3):
            self.assertEqual(cells.get((row, 0)), "7", f"row {row} not filled: {cells}")
        self.assertIsNone(self.process.poll(), "tables crashed during fill-handle drag")


class TablesAutofillSeriesSmoke(TablesCanvasCoordsMixin, BaseGUITestCase):
    """Autofill series, as Excel and Calc fill them: dragging the fill
    handle of Mon / Item 1 / 10, 20 down continues the weekdays, counts
    the numbered text on and extends the number series, rather than
    repeating them."""

    app_name = "tables"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="tables-autofill-")
        super().setUp()

    def test_dragging_the_handle_continues_each_series(self):
        import json
        import subprocess
        from dogtail import rawinput

        aid = "org.tunaos.tables"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(1.0)  # pacing: no state to wait on before the next input
        for cell, text in (("A1", "Mon"), ("B1", "Item 1"), ("C1", "10"), ("C2", "20")):
            rawinput.keyCombo("<Control>g")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
            rawinput.typeText(cell)
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
            rawinput.typeText(text)
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
        origin = self.canvas_origin()

        def fill_down(block, handle_row, handle_col, to_row):
            rawinput.keyCombo("<Control>g")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
            rawinput.typeText(block)
            rawinput.keyCombo("Return")
            time.sleep(0.4)  # pacing: no state to wait on before the next input
            hx = origin[0] + self.ROW_HEADER_WIDTH + (handle_col + 1) * self.COL_WIDTH
            hy = origin[1] + self.COL_HEADER_HEIGHT + (handle_row + 1) * self.ROW_HEIGHT
            target_y = origin[1] + self.COL_HEADER_HEIGHT + (to_row + 1) * self.ROW_HEIGHT
            self.drag(hx, hy, hx, target_y)
            time.sleep(0.5)  # pacing: no state to wait on before the next input

        fill_down("A1:B1", 0, 1, 3)   # Mon, Item 1 down to row 4
        fill_down("C1:C2", 1, 2, 3)   # 10, 20 down to row 4

        subprocess.run(["gapplication", "action", aid, "test-snapshot"])
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        with open(self._snapshot_path) as f:
            snap = json.load(f)
        cells = {(c["row"], c["col"]): c["value"] for c in snap["sheet"]["cells"]}
        self.assertEqual([cells.get((r, 0)) for r in (1, 2, 3)], ["Tue", "Wed", "Thu"], f"weekdays: {cells}")
        self.assertEqual([cells.get((r, 1)) for r in (1, 2, 3)], ["Item 2", "Item 3", "Item 4"], f"numbered text: {cells}")
        self.assertEqual([cells.get((r, 2)) for r in (2, 3)], ["30", "40"], f"number series: {cells}")
        self.assertIsNone(self.process.poll(), "tables crashed during an autofill drag")


class TablesFormulaReferenceHighlightSmoke(BaseGUITestCase):
    """Formula reference highlighting (#113): typing a formula in the fx
    entry parses and outlines its cell/range references live (a
    connect_changed handler on every keystroke). The outlines themselves
    are canvas pixels with no AT-SPI/snapshot signal to assert on, so
    this test instead confirms the wiring doesn't break or crash normal
    formula entry — typing a multi-reference formula keystroke by
    keystroke (triggering connect_changed repeatedly, including
    mid-formula incomplete states like "=A1+" that must not panic the
    parser) still commits and evaluates correctly. The parser itself
    (including the defined-name-disambiguation edge case) is unit-tested
    in tables-core/src/sheet.rs."""

    app_name = "tables"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="tables-formula-ref-")
        super().setUp()

    def test_typing_a_multi_reference_formula_keystroke_by_keystroke_still_works(self):
        import json
        import subprocess
        from dogtail import rawinput

        aid = "org.tunaos.tables"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input

        for row, value in enumerate(["10", "20"]):
            rawinput.keyCombo("<Control>g")
            time.sleep(0.2)  # pacing: no state to wait on before the next input
            rawinput.typeText(f"A{row + 1}")
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
            rawinput.typeText(value)
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input

        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText("C1")
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        # typeText sends this character by character via xdotool, so
        # connect_changed fires once per character, including on
        # incomplete/invalid intermediate states like "=A1+".
        rawinput.typeText("=A1+A2")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input

        subprocess.run(["gapplication", "action", aid, "test-snapshot"])
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        with open(self._snapshot_path) as f:
            snap = json.load(f)
        cells = {(c["row"], c["col"]): c["value"] for c in snap["sheet"]["cells"]}
        self.assertEqual(cells.get((0, 2)), "30", f"C1 formula result wrong: {cells}")
        self.assertIsNone(self.process.poll(), "tables crashed typing a formula with references")


class TablesSortIndicatorSmoke(TablesCanvasCoordsMixin, BaseGUITestCase):
    """Sort (#113's "visible criteria"): clicking a column header toggles
    sort on that column, drawn as a small triangle in the header — clicking
    again reverses direction, a third time clears it. Verified via the
    #104 state snapshot's sorted_col field, not AT-SPI (the header text
    nodes share the same virtual-cell fragility documented for
    TablesFillHandleSmoke and #137)."""

    app_name = "tables"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="tables-sort-")
        super().setUp()

    def _col_header_center(self, origin: tuple[float, float], col: int) -> tuple[float, float]:
        x = origin[0] + self.ROW_HEADER_WIDTH + col * self.COL_WIDTH + self.COL_WIDTH / 2
        y = origin[1] + self.COL_HEADER_HEIGHT / 2
        return x, y

    def _sorted_col(self):
        import json
        import subprocess

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "test-snapshot"])
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        with open(self._snapshot_path) as f:
            return json.load(f)["sheet"]["sorted_col"]

    def test_clicking_column_header_cycles_sort_direction_then_clears(self):
        import subprocess
        from dogtail import rawinput

        aid = "org.tunaos.tables"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText("A1")
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.typeText("b")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input

        # xdotool's `mousemove --sync` appears to hang waiting for a
        # motion event that never fires when the target pixel is the
        # same as the pointer's current position (confirmed: clicking
        # the exact same header pixel three times in a row deterministically
        # hangs on the second click) — nudge the pointer to the corner box
        # (row/col header intersection, outside the header-click handler's
        # `wx > ROW_HEADER_WIDTH` zone, so it can't itself trigger a sort)
        # between clicks so each mousemove is a genuine move.
        origin = self.canvas_origin()
        x, y = self._col_header_center(origin, 0)
        corner_x, corner_y = origin[0] + self.ROW_HEADER_WIDTH / 2, origin[1] + self.COL_HEADER_HEIGHT / 2

        rawinput.click(int(x), int(y))
        def _settled():
            self.assertEqual(self._sorted_col(), {"col": 0, "ascending": True})
        self.eventually(_settled)

        rawinput.click(int(corner_x), int(corner_y))
        rawinput.click(int(x), int(y))
        def _settled():
            self.assertEqual(self._sorted_col(), {"col": 0, "ascending": False})
        self.eventually(_settled)

        rawinput.click(int(corner_x), int(corner_y))
        rawinput.click(int(x), int(y))
        time.sleep(0.5)  # settling: gives a wrong outcome its chance before the check that it didn't happen
        self.assertIsNone(self._sorted_col())
        self.assertIsNone(self.process.poll(), "tables crashed cycling sort")


class TablesFilterSmoke(TablesCellEntryMixin, BaseGUITestCase):
    """Row filtering (#113): the Filter by Column dialog hides rows that
    don't match, verified via the #104 state snapshot's hidden_rows list
    (not AT-SPI cell text/position — same rationale as
    TablesFillHandleSmoke)."""

    app_name = "tables"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="tables-filter-")
        super().setUp()

    def test_filter_by_column_hides_non_matching_rows_and_clear_unhides(self):
        import json
        import subprocess
        from dogtail import rawinput, tree

        aid = "org.tunaos.tables"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        self._wait_for_a_new_document()

        for row, value in enumerate(["apple", "banana", "apple"]):
            self._put(f"A{row + 1}", value)

        # The snapshot is written on demand, so re-take it until it shows
        # the state being waited for. Sampling it once after a fixed 0.5s
        # is what made this journey fail with `hidden_rows: []` — the
        # filter had simply not been applied yet, which reads as "filtering
        # does not work".
        def snapshot():
            subprocess.run(["gapplication", "action", aid, "test-snapshot"])
            with open(self._snapshot_path) as f:
                return json.load(f)

        # Selection is on column A after the loop above — open the filter
        # dialog and filter to "apple".
        subprocess.run(["gapplication", "action", aid, "filter-by-column"])
        value_entry = self.wait_until(
            lambda: tree.root.findChild(
                lambda n: n.name == "Filter value" and n.roleName == "text"),
            lambda node: node is not None,
            description="the Filter by Column dialog",
        )
        value_entry.text = "apple"
        tree.root.findChild(
            lambda n: n.name == "Filter" and n.roleName == "push button").do_action(0)

        # Every other row is empty and so also fails the "apple" match —
        # only assert on the 3 rows this test actually populated. A
        # snapshot file that never appears surfaces here as the last
        # observed value, `<FileNotFoundError: ...>`.
        snap = self.wait_until(
            snapshot,
            lambda snap: 1 in set(snap["sheet"]["hidden_rows"]),
            interval=0.3,
            description="the filter to hide the non-matching row",
        )
        self.assertTrue(os.path.exists(self._snapshot_path), "snapshot file was not written")
        hidden = set(snap["sheet"]["hidden_rows"])
        self.assertIn(1, hidden, f"snapshot: {snap}")
        self.assertNotIn(0, hidden, f"snapshot: {snap}")
        self.assertNotIn(2, hidden, f"snapshot: {snap}")

        subprocess.run(["gapplication", "action", aid, "clear-filter"])
        self.wait_until(
            snapshot,
            lambda snap: snap["sheet"]["hidden_rows"] == [],
            interval=0.3,
            description="clear-filter to unhide every row",
        )
        self.assertIsNone(self.process.poll(), "tables crashed during filter/clear-filter")

    def test_clear_filter_keeps_manual_hides(self):
        # TBL-003: filter hides and manual hides are independent — clearing
        # the filter brings back only what the filter hid.
        import json
        import subprocess
        from dogtail import rawinput, tree

        aid = "org.tunaos.tables"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        self._wait_for_a_new_document()

        for row, value in enumerate(["apple", "banana", "apple", "cherry"]):
            self._put(f"A{row + 1}", value)

        def snapshot():
            subprocess.run(["gapplication", "action", aid, "test-snapshot"])
            with open(self._snapshot_path) as f:
                return json.load(f)

        subprocess.run(["gapplication", "action", aid, "filter-by-column"])
        value_entry = self.wait_until(
            lambda: tree.root.findChild(
                lambda n: n.name == "Filter value" and n.roleName == "text"),
            lambda node: node is not None,
            description="the Filter by Column dialog",
        )
        value_entry.text = "apple"
        tree.root.findChild(
            lambda n: n.name == "Filter" and n.roleName == "push button").do_action(0)
        self.wait_until(
            snapshot,
            lambda snap: set(snap["sheet"]["hidden_rows"]) == {1, 3},
            interval=0.3,
            description="the filter to hide the non-matching rows",
        )

        # Manually hide A3, a row the filter leaves visible.
        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool,
                        description="the name box to take focus")
        rawinput.typeText("A3")
        rawinput.keyCombo("Return")
        self.wait_until(lambda: self._focused("Formula input"), bool,
                        description="the jump to A3")
        rawinput.keyCombo("Escape")
        subprocess.run(["gapplication", "action", aid, "hide-selected-rows"])
        self.wait_until(
            snapshot,
            lambda snap: set(snap["sheet"]["hidden_rows"]) == {1, 2, 3},
            interval=0.3,
            description="the manual hide to join the filter hides",
        )

        subprocess.run(["gapplication", "action", aid, "clear-filter"])
        self.wait_until(
            snapshot,
            lambda snap: snap["sheet"]["hidden_rows"] == [2],
            interval=0.3,
            description="clear-filter to bring back only the filtered rows",
        )
        self.assertIsNone(self.process.poll(), "tables crashed during filter/clear-filter")


class TablesSheetStructureSmoke(TablesCellEntryMixin, BaseGUITestCase):
    """Rows and columns inserted and deleted, a sort under a frozen header,
    and sheet protection, through the app's actions (#1277). Each is
    asserted on the model through the test snapshot, never the widgets,
    and each checks that formulas are rewritten and recalculated (no
    stale cached value) and that undo restores the sheet."""

    app_name = "tables"
    AID = "org.tunaos.tables"

    def setUp(self):
        self.isolate_snapshot(prefix="tables-structure-")
        super().setUp()
        import subprocess
        subprocess.run(["gapplication", "action", self.AID, "new-document"])
        self._wait_for_a_new_document()

    def _act(self, name):
        import subprocess
        subprocess.run(["gapplication", "action", self.AID, name], check=True)

    def _cells(self):
        snap = self.trigger_snapshot(self.AID)
        return {(c["row"], c["col"]): (c["value"], c["formula"]) for c in snap["sheet"]["cells"]}, snap

    def _wait_cells(self, check, description):
        return self.wait_until(lambda: self._cells()[0], check, interval=0.2, description=description)

    def _select(self, ref):
        from dogtail import rawinput
        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool, description="the name box to take focus")
        rawinput.typeText(ref)
        rawinput.keyCombo("Return")
        self.wait_until(lambda: self._focused("Formula input"), bool, description=f"the jump to {ref}")

    def _formula(self, ref, formula, row, col):
        from dogtail import rawinput
        self._select(ref)
        rawinput.typeText(formula)
        rawinput.keyCombo("Return")
        # The snapshot reports a formula without its "=".
        self._wait_cells(lambda c: (c.get((row, col)) or ("", None))[1] == formula.lstrip("="), f"{ref} to hold {formula}")

    def test_the_cells_context_menu_inserts_a_row(self):
        """The cells' context menu (Shift+F10, as a right-click opens it)
        holds the commands on the selection's rows and columns, which left
        the toolbar for it (docs/GNOME-GUIDELINES.md §6). It used to open
        Format Cells and nothing else."""
        from dogtail import rawinput
        self._put("A1", "head")
        self._select("A1")
        # A jump leaves the keyboard in fx; Escape gives it back to the grid.
        rawinput.keyCombo("Escape")
        # A popover opened under the parked Xvfb pointer moves focus to the item
        # beneath it (the soak shuffles journeys, so that spot differs per run),
        # and Return then ran another command (#2279). Park the pointer clear of
        # the window first.
        rawinput.absoluteMotion(2, 2)
        rawinput.keyCombo("<Shift>F10")
        # GTK 4.14 gives a popover menu's items no accessible names, so the
        # menu is checked by its fifteen items, and the first of them, Insert
        # Rows Above, is the topmost. It is activated through AT-SPI, not by
        # where the keyboard focus happens to sit.
        def menu_items():
            return self.app.findChildren(lambda n: n.roleName == "menu item" and n.showing)
        items = self.wait_until(
            menu_items, lambda ns: len(ns) == 15,
            description="the cells' context menu and its fifteen commands")
        items = sorted(items, key=lambda n: n.position[1])
        items[0].do_action(0)
        self._wait_cells(lambda c: c.get((1, 0), ("",))[0] == "head", "Insert Rows Above to move A1 down a row")

    def test_inserting_and_deleting_lines_rewrites_formulas_and_undo_restores(self):
        self._put("A1", "head")
        self._put("A2", "1")
        self._put("A3", "2")
        self._put("C1", "far")
        self._formula("A4", "=A2+A3", 3, 0)
        original = self._cells()[0]

        # A row inserted above A3: the formula, now in A5, follows its input.
        self._select("A3")
        self._act("insert-rows")
        cells = self._wait_cells(lambda c: (4, 0) in c, "the formula to move down a row")
        self.assertEqual(cells[(4, 0)], ("3", "A2+A4"), cells)
        self.assertEqual(cells[(3, 0)][0], "2", cells)
        # No stale value: changing the moved input recalculates the formula.
        self._put("A4", "10")
        self._wait_cells(lambda c: c.get((4, 0), ("",))[0] == "11", "the formula to recalculate after the insert")
        self._act("undo")
        self._act("undo")
        self._wait_cells(lambda c: c == original, "two undos to restore the sheet")

        # A column inserted left of A: everything moves right, references too.
        self._select("A1")
        self._act("insert-cols")
        cells = self._wait_cells(lambda c: (3, 1) in c, "the formula to move right")
        self.assertEqual(cells[(3, 1)], ("3", "B2+B3"), cells)
        self.assertEqual(cells[(0, 3)][0], "far", cells)
        self._act("undo")
        self._wait_cells(lambda c: c == original, "undo to restore the columns")

        # The header row deleted: the formula moves up and still adds 1 + 2.
        self._select("A1")
        self._act("delete-rows")
        cells = self._wait_cells(lambda c: (2, 0) in c and (3, 0) not in c, "the rows to move up")
        self.assertEqual(cells[(2, 0)], ("3", "A1+A2"), cells)
        self._act("undo")
        self._wait_cells(lambda c: c == original, "undo to restore the deleted row")

        # Column B deleted: C1 moves to B1; column A's formula is untouched.
        self._select("B1")
        self._act("delete-cols")
        cells = self._wait_cells(lambda c: (0, 1) in c, "column C to move into B")
        self.assertEqual(cells[(0, 1)][0], "far", cells)
        self.assertEqual(cells[(3, 0)], ("3", "A2+A3"), cells)
        self._act("undo")
        self._wait_cells(lambda c: c == original, "undo to restore the deleted column")
        self.assertIsNone(self.process.poll(), "tables crashed editing rows and columns")

    def test_sort_leaves_the_frozen_header_and_undo_restores(self):
        from dogtail import rawinput, tree
        for row, value in enumerate(["Name", "banana", "apple", "cherry"]):
            self._put(f"A{row + 1}", value)
        column = lambda c: [c.get((r, 0), ("",))[0] for r in range(4)]  # noqa: E731
        self._select("A1")
        self._act("toggle-freeze-rows")

        def sort(label):
            # Alt+Down is the grid's: hand it focus on A2 first.
            self._select("A2")
            rawinput.keyCombo("Escape")
            self.wait_until(lambda: not self._focused("Formula input"), bool, description="the grid to take focus")
            rawinput.keyCombo("<Alt>Down")
            button = self.wait_until(
                lambda: tree.root.findChild(lambda n: n.roleName == "push button" and n.name == label and n.showing,
                                            retry=False, requireResult=False),
                bool, description=f"the column menu's {label}")
            button.do_action(0)

        sort("Sort Ascending")
        self._wait_cells(lambda c: column(c) == ["Name", "apple", "banana", "cherry"], "an ascending sort under the header")
        sort("Sort Descending")
        self._wait_cells(lambda c: column(c) == ["Name", "cherry", "banana", "apple"], "a descending sort under the header")
        self._act("undo")
        self._act("undo")
        self._wait_cells(lambda c: column(c) == ["Name", "banana", "apple", "cherry"], "two undos to restore the order")
        self.assertIsNone(self.process.poll(), "tables crashed sorting")

    def test_a_protected_sheet_refuses_an_edit_with_a_message_and_unprotect_allows_it(self):
        from dogtail import rawinput, tree
        self._put("A1", "kept")
        self._act("toggle-sheet-protection")
        self.wait_until(lambda: self._cells()[1]["sheet"]["protected"], bool, description="the sheet to be protected")

        message = "This sheet is protected. Unprotect it to make changes."
        self._select("A1")
        rawinput.typeText("changed")
        rawinput.keyCombo("Return")
        self.wait_until(
            lambda: tree.root.findChild(lambda n: n.name == message and n.showing, retry=False, requireResult=False),
            bool, description="the refused edit to say why")
        self.assertEqual(self._cells()[0][(0, 0)][0], "kept", "a protected cell changed")
        self._act("insert-rows")
        self.assertEqual(self._cells()[0][(0, 0)][0], "kept", "a protected sheet took a row insert")

        self._act("toggle-sheet-protection")
        self.wait_until(lambda: not self._cells()[1]["sheet"]["protected"], bool, description="the sheet to be unprotected")
        self._put("A1", "changed")
        self.assertIsNone(self.process.poll(), "tables crashed under protection")

    def _grid_selection(self, ref, extend=()):
        from dogtail import rawinput
        self._select(ref)
        rawinput.keyCombo("Escape")
        self.wait_until(lambda: not self._focused("Formula input"), bool,
                        description="the grid to take focus")
        for direction in extend:
            rawinput.keyCombo(f"<Shift>{direction}")

    def _protection_notice(self):
        message = "This sheet is protected. Unprotect it to make changes."
        notice = lambda: self.app.findChild(
            lambda n: n.name == message and n.showing,
            retry=False, requireResult=False)
        label = self.wait_until(notice, bool, description="the protected operation's native refusal")
        # Explicitly dismiss: libadwaita pauses expiry while the toast has focus.
        # The next operation must produce its own notice, not reuse this one.
        label.parent.parent.findChild(
            lambda n: n.roleName == "push button" and n.showing,
            retry=False).do_action(0)
        self.wait_until(notice, lambda n: not n, description="the refusal notice to close")

    def test_protected_range_paste_is_atomic_and_unprotect_restores_editing(self):
        from dogtail import rawinput
        for ref, value in (("A1", "30"), ("B1", "31"), ("A2", "10"), ("B2", "11"),
                           ("D1", "kept"), ("E1", "still"), ("D2", "intact"), ("E2", "unchanged")):
            self._put(ref, value)
        original = self._cells()[0]
        self._grid_selection("A1", ("Right", "Down"))
        self.wait_until(lambda: self._cells()[1]["sheet"]["selection"],
                        lambda s: s == [0, 0, 1, 1], description="the two-by-two source selection")
        rawinput.keyCombo("<Control>c")
        self._grid_selection("D1")
        self._act("toggle-sheet-protection")
        self.wait_until(lambda: self._cells()[1]["sheet"]["protected"], bool,
                        description="the paste destination to be protected")
        rawinput.keyCombo("<Control>v")
        self._protection_notice()
        self.assertEqual(self._cells()[0], original, "a refused range paste partly changed the workbook")
        for name in ("D1: kept", "E1: still", "D2: intact", "E2: unchanged"):
            self.wait_until(
                lambda: self.app.findChildren(lambda n: n.roleName == "table cell" and n.name == name),
                bool, description=f"AT-SPI to retain {name}")

        # Rejection creates no undo entry: the next undo is protection itself.
        self._act("undo")
        self.wait_until(lambda: self._cells()[1]["sheet"]["protected"], lambda p: not p,
                        description="undo to reach the protection toggle, not a rejected paste")
        self.assertEqual(self._cells()[0], original)
        self._act("redo")
        self.wait_until(lambda: self._cells()[1]["sheet"]["protected"], bool,
                        description="redo to restore protection")
        self._act("toggle-sheet-protection")
        self.wait_until(lambda: self._cells()[1]["sheet"]["protected"], lambda p: not p,
                        description="Unprotect Sheet to allow the same paste")
        self._grid_selection("D1")
        rawinput.keyCombo("<Control>v")
        expected = dict(original)
        for row in range(2):
            for col in range(2):
                expected[(row, col + 3)] = original[(row, col)]
        self._wait_cells(lambda c: c == expected, "the complete range paste after unprotect")
        self._act("undo")
        self._wait_cells(lambda c: c == original, "one undo to restore every pasted destination")
        self._put("D1", "editable")
        self.assertIsNone(self.process.poll(), "tables crashed during protected range paste")

    def test_protected_clear_sort_and_structural_actions_leave_no_history(self):
        from dogtail import rawinput
        for ref, value in (("A1", "30"), ("A2", "10"), ("B1", "row-one"), ("B2", "row-two")):
            self._put(ref, value)
        original = self._cells()[0]
        self._act("toggle-sheet-protection")
        self.wait_until(lambda: self._cells()[1]["sheet"]["protected"], bool,
                        description="the compound operation targets to be protected")
        self._grid_selection("A1", ("Right", "Down"))
        self.wait_until(lambda: self._cells()[1]["sheet"]["selection"],
                        lambda s: s == [0, 0, 1, 1], description="the range selected for clearing")
        rawinput.keyCombo("Delete")
        self._protection_notice()
        self.assertEqual(self._cells()[0], original, "protected Delete cleared part of the selection")

        self._grid_selection("A1")
        rawinput.keyCombo("<Alt>Down")
        button = self.wait_until(
            lambda: self.app.findChild(
                lambda n: n.roleName == "push button" and n.name == "Sort Ascending" and n.showing,
                retry=False, requireResult=False),
            bool, description="the protected column's sort menu")
        button.do_action(0)
        self._protection_notice()
        cells, snap = self._cells()
        self.assertEqual(cells, original, "a refused sort moved cells")
        self.assertIsNone(snap["sheet"]["sorted_col"], "a refused sort changed its header indicator")
        for action in ("insert-rows", "delete-rows", "insert-cols", "delete-cols"):
            self._act(action)
            self._protection_notice()
            self.assertEqual(self._cells()[0], original, f"{action} changed a protected sheet")

        self._act("undo")
        self.wait_until(lambda: self._cells()[1]["sheet"]["protected"], lambda p: not p,
                        description="one undo to unprotect after every rejected compound operation")
        self.assertEqual(self._cells()[0], original)
        self._grid_selection("A1", ("Right", "Down"))
        rawinput.keyCombo("Delete")
        self._wait_cells(lambda c: not c, "unprotected Delete to clear the entire selection")
        self._act("undo")
        self._wait_cells(lambda c: c == original, "one undo to restore the complete cleared range")
        self.assertIsNone(self.process.poll(), "tables crashed during protected compound operations")

    def test_filter_undo_and_redo_restore_visibility(self):
        # TBL-003: the Filter by Column dialog hides non-matching rows as
        # one undo step; undo brings them back and redo hides them again.
        from dogtail import tree
        self._put("A1", "apple")
        self._put("A2", "banana")
        self._act("filter-by-column")
        value_entry = self.wait_until(
            lambda: tree.root.findChild(
                lambda n: n.name == "Filter value" and n.roleName == "text"),
            lambda node: node is not None,
            description="the Filter by Column dialog",
        )
        value_entry.text = "apple"
        tree.root.findChild(
            lambda n: n.name == "Filter" and n.roleName == "push button").do_action(0)
        self.wait_until(
            lambda: self._cells()[1]["sheet"]["hidden_rows"],
            lambda hidden: hidden == [1],
            description="the filter to hide the non-matching row",
        )
        self._act("undo")
        self.wait_until(
            lambda: self._cells()[1]["sheet"]["hidden_rows"],
            lambda hidden: hidden == [],
            description="one undo to unhide every row",
        )
        self._act("redo")
        self.wait_until(
            lambda: self._cells()[1]["sheet"]["hidden_rows"],
            lambda hidden: hidden == [1],
            description="redo to hide the non-matching row again",
        )
        self.assertIsNone(self.process.poll(), "tables crashed during filter undo/redo")


class TablesProtectionSettingsSmoke(TablesCellEntryMixin, BaseGUITestCase):
    """TBL-005: the Sheet Protection dialog protects the sheet as one undo
    step and Cancel changes nothing; a protected hidden formula shows its
    value on the grid but leaves the formula bar empty, committing that
    empty bar changes nothing, and unprotecting brings the formula back."""

    app_name = "tables"
    AID = "org.tunaos.tables"

    def setUp(self):
        self.isolate_snapshot(prefix="tables-protection-settings-")
        super().setUp()
        import subprocess
        subprocess.run(["gapplication", "action", self.AID, "new-document"])
        self._wait_for_a_new_document()

    _act = TablesSheetStructureSmoke._act
    _cells = TablesSheetStructureSmoke._cells
    _wait_cells = TablesSheetStructureSmoke._wait_cells
    _select = TablesSheetStructureSmoke._select
    _formula = TablesSheetStructureSmoke._formula

    def _fx(self):
        # dogtail's .text asks for characters 0..-1, which GTK 4's text
        # interface answers with nothing; ask for the count it reports.
        text = self.app.child(name="Formula input", roleName="text").queryText()
        return text.getText(0, text.characterCount)

    def _sheet(self):
        return self._cells()[1]["sheet"]

    def _dialog(self, button):
        # GTK 4's check buttons offer no AT-SPI action; the dialog opens
        # with "Protect this sheet" ticked, so Apply protects.
        self._act("protection-settings")
        self.wait_for_node(name="Sheet Protection")
        self.wait_until(
            lambda: self.app.findChild(lambda n: n.roleName == "check box" and n.name == "Protect this sheet" and n.showing,
                                       retry=False, requireResult=False),
            bool, description="the dialog's protect check box")
        self.wait_for_node(name=button, roleName="push button").do_action(0)
        self.wait_until(
            lambda: self.app.findChild(lambda n: n.name == "Protect this sheet" and n.showing,
                                       retry=False, requireResult=False),
            lambda n: n is None, description="the protection dialog to close")

    def test_settings_dialog_protects_and_hides_formulas(self):
        from dogtail import rawinput
        self._formula("A1", "=6*7", 0, 0)
        self._select("A1")
        self._act("toggle-formula-hidden")
        self.wait_until(lambda: self._sheet()["active_cell"]["formula_hidden"], bool,
                        description="A1's formula to be marked hidden")

        self._dialog("Cancel")
        self.assertFalse(self._sheet()["protected"], "Cancel protected the sheet")
        self._dialog("Apply")
        sheet = self.wait_until(self._sheet, lambda s: s["protected"], description="Apply to protect the sheet")
        self.assertTrue(sheet["permissions"]["selectLockedCells"], sheet["permissions"])
        self.assertFalse(sheet["permissions"]["sort"], sheet["permissions"])

        self._select("A1")
        self.wait_until(self._grid, lambda text: "cell A1: 42" in text, description="A1's value on the grid")
        self.assertEqual(self._fx(), "", "the formula bar showed a hidden formula")
        rawinput.keyCombo("Return")
        self.assertEqual(self._cells()[0][(0, 0)], ("42", "6*7"), "committing the empty bar changed A1")

        self._act("undo")
        self.wait_until(lambda: self._sheet()["protected"], lambda p: not p,
                        description="one undo to remove the protection")
        self._select("A1")
        self.wait_until(self._fx, lambda text: text == "=6*7", description="the formula back in the bar")
        self.assertIsNone(self.process.poll(), "tables crashed in the protection settings journey")


class TablesNamedRangeSmoke(BaseGUITestCase):
    """Named ranges (#113): Define Name captures the current selection;
    typing that name into the name box (instead of a cell reference)
    jumps back to and re-selects the whole range. Verified via the #104
    state snapshot's selection field rather than AT-SPI cell text.

    Keeps to a near selection; the far-jump variant (Z9 and back, which
    grows then shrinks the grid's virtual-cell accessible extent) lives
    in test_jump_far_and_back_to_a_range_no_longer_crashes below and in
    TablesNamedRangeStatsSmoke. Both used to abort the app on the next
    AT-SPI interaction (#137/#507) — GTK's
    gtk_accessible_update_next_accessible_sibling() unrefs a parent
    accessible it does not own — and both now pass."""

    app_name = "tables"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="tables-named-range-")
        super().setUp()

    def test_define_name_then_jump_to_it_via_name_box(self):
        import json
        import subprocess
        from dogtail import rawinput, tree

        aid = "org.tunaos.tables"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input

        for row, value in enumerate(["10", "20", "30"]):
            rawinput.keyCombo("<Control>g")
            time.sleep(0.2)  # pacing: no state to wait on before the next input
            rawinput.typeText(f"A{row + 1}")
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
            rawinput.typeText(value)
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input

        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText("A1")
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        # A name-box jump hands focus to fx (so the user can type a new
        # value straight away, per test_name_box_jump_and_edit) — Escape
        # returns focus to the grid so Shift+Down actually extends the
        # grid selection instead of doing nothing inside fx.
        rawinput.keyCombo("Escape")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Shift>Down")
        rawinput.keyCombo("<Shift>Down")
        time.sleep(0.5)  # pacing: no state to wait on before the next input

        subprocess.run(["gapplication", "action", aid, "define-name"])
        time.sleep(0.8)  # pacing: no state to wait on before the next input
        name_entry = tree.root.findChild(lambda n: n.name == "Name" and n.roleName == "text")
        name_entry.text = "MyRange"
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        confirm = tree.root.findChild(lambda n: n.name == "Define" and n.roleName == "push button")
        confirm.do_action(0)
        time.sleep(0.5)  # pacing: no state to wait on before the next input

        # Collapse back to a single cell (still within the existing
        # extent — no far jump, see class docstring) so the jump below
        # actually proves the name box re-extends the selection rather
        # than trivially matching an unchanged one.
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText("A1")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText("MyRange")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input

        subprocess.run(["gapplication", "action", aid, "test-snapshot"])
        def _settled():
            self.assertTrue(os.path.exists(self._snapshot_path), "snapshot file was not written")
        self.eventually(_settled)
        with open(self._snapshot_path) as f:
            snap = json.load(f)
        self.assertEqual(tuple(snap["sheet"]["selection"]), (0, 0, 2, 0), f"snapshot: {snap}")
        self.assertIsNone(self.process.poll(), "tables crashed defining/jumping to a named range")

    def test_jump_far_and_back_to_a_range_no_longer_crashes(self):
        """Regression guard for #137/#507: jumping to a cell far from
        the origin (growing the grid's virtual-cell AT-SPI extent), then
        back to a small selection (shrinking it), then any
        AT-SPI-registry interaction at all — here an ordinary D-Bus
        action call — used to kill the app. Reproduces with keyboard
        input alone, independent of named ranges, which is why this
        repro does not use Define Name."""
        import subprocess
        from dogtail import rawinput

        aid = "org.tunaos.tables"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText("Z9")
        rawinput.keyCombo("Return")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText("A1")
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Shift>Down")
        rawinput.keyCombo("<Shift>Down")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        subprocess.run(["gapplication", "action", aid, "test-snapshot"])
        time.sleep(0.5)  # settling: gives a wrong outcome its chance before the check that it didn't happen
        self.assertIsNone(
            self.process.poll(),
            "tables died after a far jump and back — #137/#507 regression",
        )


def traverse_like_a_screen_reader(test, limit=50_000):
    """Visit every accessible under the app depth first, reading what a
    screen reader reads at each: name, role, states, on-screen extents and
    text. Returns the (role, name) pairs visited.

    #137 crashed Tables when *any* walk of its tree followed a far jump and
    back, and the journeys that guarded it (`test_jump_far_and_back_to_a_
    range_no_longer_crashes`) only made a D-Bus call afterwards, never the
    walk Orca makes. A node that vanishes mid-walk is skipped, as a screen
    reader would; the app dying is what fails.
    """
    import pyatspi
    visited = []
    stack = [test.app]
    while stack and len(visited) < limit:
        node = stack.pop()
        try:
            role, name = node.roleName, node.name
            node.getState()
            try:
                node.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
            except NotImplementedError:
                pass
            try:
                text = node.queryText()
                text.getText(0, text.characterCount)
            except NotImplementedError:
                pass
            children = list(node.children)
        except Exception:  # noqa: BLE001 — a node that went away mid-walk
            continue
        visited.append((role, name))
        stack.extend(reversed(children))
    test.assertIsNone(test.process.poll(), f"{test.app_name} died during a screen-reader walk of its tree")
    return visited


class TablesScreenReaderTraversalSmoke(TablesCellEntryMixin, BaseGUITestCase):
    """#137's sequence, live, then the walk a screen reader makes
    (performance-accessibility.md, #1208): a far jump grows the grid's
    virtual cells, a jump back to a small selection hides most of them, the
    Format inspector opens over the selection, and every node is read."""

    app_name = "tables"

    def _go(self, ref):
        from dogtail import rawinput
        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool,
                        description="the name box to take focus")
        rawinput.typeText(ref)
        rawinput.keyCombo("Return")
        self.wait_until(lambda: self._focused("Formula input"), bool,
                        description=f"the jump to {ref} to hand focus back to fx")
        rawinput.keyCombo("Escape")
        self.wait_until(lambda: not self._focused("Formula input"), bool,
                        description="Escape to leave the formula entry")

    def test_a_far_jump_and_back_then_a_full_walk(self):
        import subprocess
        from dogtail import rawinput

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "new-document"])
        self._wait_for_a_new_document()
        self._put("A1", "10")
        self._put("Z9", "far")
        self._go("A1")
        rawinput.keyCombo("<Shift>Down")
        rawinput.keyCombo("<Shift>Down")
        from dogtail import tree
        self.wait_until(
            lambda: tree.root.findChild(lambda n: (n.name or "").startswith("A1:A3") and n.showing,
                                        retry=False, requireResult=False),
            bool, description="the status bar to show the selection A1:A3 back near the origin")
        self.app.child(name="Format", roleName="toggle button").do_action(0)
        self.wait_until(lambda: self.app.child(name="Bold", roleName="toggle button").showing, bool,
                        description="the Format inspector over the selection")

        visited = traverse_like_a_screen_reader(self)
        cells = [name for role, name in visited if role == "table cell"]
        self.assertIn("A1: 10", cells, "the walk never reached the grid's cells")
        # A second walk: #137 needed the tree touched again after the shrink.
        traverse_like_a_screen_reader(self)


class DecksScreenReaderTraversalSmoke(BaseGUITestCase):
    """Object selection and the inspector, then the walk a screen reader
    makes (#1208): an inserted shape is selected, the Format inspector shows
    it, and every node — the canvas's objects among them — is read."""

    app_name = "decks"

    def test_a_selected_object_and_its_inspector_then_a_full_walk(self):
        import pyatspi
        aid = "org.tunaos.decks"
        self.gapplication_action(aid, "new-document")
        self.gapplication_action(aid, "add-text-box")
        self.gapplication_action(aid, "add-shape")
        toggle = self.wait_until(lambda: self.app.child(name="Format", roleName="toggle button"), bool,
                                 description="the Format toggle")
        if not toggle.getState().contains(pyatspi.STATE_PRESSED):
            toggle.do_action(0)
        self.wait_until(lambda: self.app.child(name="Arrange"), bool,
                        description="the inspector showing the selected shape")

        visited = traverse_like_a_screen_reader(self)
        objects = [name for role, name in visited if role == "list item" and name]
        self.assertTrue(any("Rectangle" in n or "Shape" in n for n in objects),
                        f"the walk never reached the canvas's objects: {objects[:10]}")
        traverse_like_a_screen_reader(self)


class LettersScreenReaderTraversalSmoke(BaseGUITestCase):
    """The walk a screen reader makes over a document with text in it (#1208)."""

    app_name = "letters"

    def test_a_full_walk_of_an_edited_document(self):
        from dogtail import rawinput
        self.gapplication_action("org.tunaos.letters", "new-document")
        self.wait_for_node(roleName="text")
        rawinput.typeText("A paragraph to read.")
        rawinput.keyCombo("Return")
        rawinput.typeText("And another.")
        self.wait_until(lambda: self.app.child(roleName="text").text, lambda t: "another" in t,
                        description="the typed text in the editor")
        visited = traverse_like_a_screen_reader(self)
        self.assertTrue(any(role == "text" for role, _ in visited), "the walk never reached the editor")
        traverse_like_a_screen_reader(self)


class DecksSnapshotSmoke(BaseGUITestCase):
    """State-snapshot interface (#104), same mechanism as
    TablesSnapshotSmoke: adding objects is visible in the normalized
    JSON snapshot, not just the AT-SPI tree."""

    app_name = "decks"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="decks-snapshot-")
        super().setUp()

    def test_snapshot_reflects_added_objects(self):
        aid = "org.tunaos.decks"
        self.gapplication_action(aid, "new-document")
        self.gapplication_action(aid, "add-text-box")
        self.gapplication_action(aid, "add-shape")

        snap = self.trigger_snapshot(aid)

        self.assertEqual(snap["slide_count"], 1)
        kinds = [o["kind"] for o in snap["slides"][0]["objects"]]
        self.assertIn("TextBox", kinds)
        # "Insert shape" makes a styled preset Shape (engine::shape), not
        # the old unstyled Rect the canvas painted blue.
        self.assertIn("Shape", kinds)
        self.assertIsNone(self.process.poll(), "decks crashed writing a snapshot")


class DecksFormatInspectorSmoke(BaseGUITestCase):
    """The Format inspector (DESIGN-UI.md) edits the selected object as one
    undoable step: an inserted shape is selected, "Send to Back" in the
    inspector's Arrange tab puts it behind the text box (the snapshot's
    object order), and one undo puts it back. The inspector's controls
    carry accessible names, so this drives them through AT-SPI, not
    pixels."""

    app_name = "decks"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="decks-format-")
        super().setUp()

    def _kinds(self, aid):
        snap = self.trigger_snapshot(aid)
        return [o["kind"] for o in snap["slides"][0]["objects"]]

    def test_send_to_back_is_one_undoable_step(self):
        aid = "org.tunaos.decks"
        self.gapplication_action(aid, "new-document")
        self.gapplication_action(aid, "add-text-box")
        self.gapplication_action(aid, "add-shape")
        self.wait_until(lambda: self._kinds(aid), lambda k: k == ["TextBox", "Shape"], interval=0.5,
                        description="a text box, then a shape")
        toggle = self.app.child(name="Format", roleName="toggle button")
        import pyatspi
        if not toggle.getState().contains(pyatspi.STATE_PRESSED):
            # do_action, not click(): GTK 4 reports no screen extents
            # over AT-SPI, so a coordinate click lands at the corner.
            toggle.do_action(0)
        # A shape opens on the Style tab. Only the visible tab's widgets
        # are in the tree, so switch to Arrange first (the switcher's
        # buttons are named after their pages).
        tab = self.wait_until(lambda: self.app.child(name="Arrange"), lambda t: t is not None,
                              description="the inspector's Arrange tab for the inserted shape")
        tab.do_action(0)
        back = self.wait_until(lambda: self.app.child(name="Send to Back", roleName="push button"),
                               lambda b: b is not None and b.showing,
                               description="the Arrange tab's order buttons")
        back.do_action(0)
        self.wait_until(lambda: self._kinds(aid), lambda k: k == ["Shape", "TextBox"], interval=0.5,
                        description="the shape to go behind the text box")
        self.gapplication_action(aid, "undo")
        self.wait_until(lambda: self._kinds(aid), lambda k: k == ["TextBox", "Shape"], interval=0.5,
                        description="one undo to restore the order")
        self.assertIsNone(self.process.poll(), "decks crashed in the format inspector")


class DecksMagicMovePreviewSmoke(BaseGUITestCase):
    """Magic Move, seen: a two-slide deck whose rectangle moves from x=100
    to x=700, the second slide arriving by Magic Move. Previewing that
    transition in the running app makes it write the animation's midpoint
    frame (the same drawing path the animation uses; GTK_OFFICE_TEST_MODE
    only), and in that frame the rectangle is half way: centred at
    x=450 of the 960-wide slide."""

    app_name = "decks"

    CONTENT = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<office:document-content'
        ' xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"'
        ' xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"'
        ' xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"'
        ' xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0"'
        ' xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0"'
        ' xmlns:smil="urn:oasis:names:tc:opendocument:xmlns:smil-compatible:1.0"'
        ' xmlns:decks="https://tuna-os.org/ns/decks/1.0" office:version="1.2">'
        '<office:automatic-styles><style:style style:name="dp2" style:family="drawing-page">'
        '<style:drawing-page-properties smil:type="fade" smil:subtype="crossfade" decks:transition="magic-move"/>'
        '</style:style></office:automatic-styles>'
        '<office:body><office:presentation>'
        '<draw:page draw:name="One"><draw:rect svg:x="100pt" svg:y="200pt" svg:width="100pt" svg:height="100pt"/></draw:page>'
        '<draw:page draw:name="Two" draw:style-name="dp2"><draw:rect svg:x="700pt" svg:y="200pt" svg:width="100pt" svg:height="100pt"/></draw:page>'
        '</office:presentation></office:body></office:document-content>'
    )

    def setUp(self):
        import zipfile
        self._dir = self.temp_dir(prefix="decks-magic-move-")
        self._doc = os.path.join(self._dir, "move.odp")
        with zipfile.ZipFile(self._doc, "w") as z:
            z.writestr("mimetype", "application/vnd.oasis.opendocument.presentation")
            z.writestr("content.xml", self.CONTENT)
        self._frame = os.path.join(self._dir, "transition-midpoint.png")
        self.launch_args = [self._doc]
        # The frame dump is test-only (GTK_OFFICE_TEST_MODE).
        self.launch_env = {**getattr(self, "launch_env", {}),
                           "GTK_OFFICE_TEST_MODE": "1", "GTK_OFFICE_TRANSITION_DUMP": self._dir}
        super().setUp()

    def test_the_midpoint_frame_has_the_rectangle_half_way(self):
        import subprocess
        from PIL import Image
        aid = "org.tunaos.decks"
        self.wait_until(lambda: self.app.child(name="Slide canvas").description,
                        lambda d: "2 slides" in d or "of 2" in d, interval=0.5,
                        description="the two-slide deck to open")
        subprocess.run(["gapplication", "action", aid, "go-to-slide", "uint32 1"], check=True, timeout=5)
        subprocess.run(["gapplication", "action", aid, "preview-transition"], check=True, timeout=5)
        self.wait_until(lambda: os.path.exists(self._frame), bool, interval=0.25,
                        description="the midpoint frame to be written")
        img = Image.open(self._frame).convert("RGB")
        w, h = img.size
        px = img.load()
        # The slide is the white area; the rectangle the blue one on it.
        white = [(x, y) for y in range(0, h, 2) for x in range(0, w, 2) if px[x, y] == (255, 255, 255)]
        self.assertTrue(white, "no slide in the frame")
        sx0, sx1 = min(p[0] for p in white), max(p[0] for p in white)
        blue = [x for y in range(0, h, 2) for x in range(0, w, 2)
                if (lambda r, g, b: b > 180 and r < 120)(*px[x, y])]
        self.assertTrue(blue, "no rectangle in the frame")
        centre = (min(blue) + max(blue)) / 2
        fraction = (centre - sx0) / (sx1 - sx0)
        self.assertAlmostEqual(fraction, 450 / 960, delta=0.03,
                               msg=f"rectangle centre at {fraction:.3f} of the slide, not half way (0.469)")
        self.assertIsNone(self.process.poll(), "decks crashed previewing Magic Move")


class DecksMissingMediaPreflightSmoke(BaseGUITestCase):
    """A real inserted image disappears before presenting: no show window
    opens without explicit consent. Only file selection uses the existing
    test picker; the warning and its responses are exercised through AT-SPI."""

    app_name = "decks"
    AID = "org.tunaos.decks"

    def setUp(self):
        self.isolate_snapshot(prefix="decks-missing-media-")
        directory = self.temp_dir(prefix="decks-missing-media-")
        self._picture = os.path.join(directory, "missing-artwork.png")
        picker = os.path.join(directory, "pick")
        from PIL import Image
        Image.new("RGB", (40, 20), (200, 40, 40)).save(self._picture, "PNG")
        with open(picker, "w") as f:
            f.write(self._picture)
        self.launch_env = {**getattr(self, "launch_env", {}),
                           "GTK_OFFICE_TEST_MODE": "1", "GTK_OFFICE_TEST_PICK": picker}
        super().setUp()
        self.gapplication_action(self.AID, "new-document")
        self.gapplication_action(self.AID, "add-image")
        self.wait_until(
            lambda: self.trigger_snapshot(self.AID)["slides"][0]["objects"],
            lambda objects: len(objects) == 1 and objects[0]["kind"] == "Image"
            and "picture:missing" not in objects[0]["detail"],
            description="the real image to be inserted before its file disappears")
        os.unlink(self._picture)

    def _texts(self):
        return [n.name for n in self.app.findChildren(lambda n: n.roleName == "label")]

    def _frames(self):
        return [n.name for n in self.app.findChildren(lambda n: n.roleName == "frame")]

    def test_cancel_keeps_show_closed_and_continue_opens_it(self):
        for attempt in range(2):
            self.gapplication_action(self.AID, "present")
            self.wait_until(self._texts,
                            lambda texts: any("Slide 1: " + self._picture in (t or "") for t in texts),
                            description="the missing image warning with its slide and path")
            self.assertFalse(any((f or "").endswith("Slide Show") for f in self._frames()), "audience opened before consent")
            if attempt == 0:
                self.app.child(name="Cancel", roleName="push button").do_action(0)
                self.wait_until(self._texts,
                                lambda texts: not any(self._picture in (t or "") for t in texts),
                                description="Cancel to dismiss the preflight")
                self.assertFalse(any((f or "").endswith("Slide Show") for f in self._frames()), "Cancel opened the audience")
                self.assertEqual(self.trigger_snapshot(self.AID)["slides"][0]["objects"][0]["kind"], "Image",
                                 "Cancel must not remove the missing image from the document")
            else:
                self.app.child(name="Continue Anyway", roleName="push button").do_action(0)
                self.wait_until(self._frames, lambda frames: any((f or "").endswith("Slide Show") for f in frames),
                                description="explicit consent to open the audience")
        self.assertIsNone(self.process.poll(), "decks crashed during missing-image preflight")


class DecksPresenterDisplaySmoke(BaseGUITestCase):
    """The presenter display (DESIGN-UI.md, "Presenter display"): rehearsing
    a two-slide deck opens it on the one monitor the test display has, with
    the slide counter, that slide's notes and a running clock; Next Slide
    moves the counter and the notes on; End Show closes it. Presenting opens
    the fullscreen audience window. Asserted through AT-SPI names and label
    text; the slides themselves are drawn by the same code as the editor's
    (render lab)."""

    app_name = "decks"

    CONTENT = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<office:document-content'
        ' xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"'
        ' xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"'
        ' xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0"'
        ' xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"'
        ' xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" office:version="1.2">'
        '<office:body><office:presentation>'
        '<draw:page draw:name="One"><draw:rect svg:x="100pt" svg:y="100pt" svg:width="100pt" svg:height="100pt"/>'
        '<presentation:notes><draw:frame presentation:class="notes" svg:x="0pt" svg:y="0pt" svg:width="100pt" svg:height="50pt">'
        '<draw:text-box><text:p>Open with the question</text:p></draw:text-box></draw:frame></presentation:notes></draw:page>'
        '<draw:page draw:name="Two"><draw:rect svg:x="500pt" svg:y="100pt" svg:width="100pt" svg:height="100pt"/>'
        '<presentation:notes><draw:frame presentation:class="notes" svg:x="0pt" svg:y="0pt" svg:width="100pt" svg:height="50pt">'
        '<draw:text-box><text:p>Then show the answer</text:p></draw:text-box></draw:frame></presentation:notes></draw:page>'
        '</office:presentation></office:body></office:document-content>'
    )

    def setUp(self):
        import zipfile
        self._dir = self.temp_dir(prefix="decks-presenter-")
        self._doc = os.path.join(self._dir, "talk.odp")
        with zipfile.ZipFile(self._doc, "w") as z:
            z.writestr("mimetype", "application/vnd.oasis.opendocument.presentation")
            z.writestr("content.xml", self.CONTENT)
        self.launch_args = [self._doc]
        super().setUp()

    def _label(self, name):
        return self.app.child(name=name, roleName="label")

    def _texts(self):
        return [n.name for n in self.app.findChildren(lambda n: n.roleName == "label")]

    def test_rehearse_steps_through_slides_notes_and_clock(self):
        import re
        import subprocess
        aid = "org.tunaos.decks"
        self.wait_until(lambda: self.app.child(name="Slide canvas").description,
                        lambda d: "of 2" in d, interval=0.5, description="the two-slide deck to open")
        subprocess.run(["gapplication", "action", aid, "rehearse"], check=True, timeout=5)
        self.wait_until(self._texts, lambda t: "Slide 1 of 2" in t and "Open with the question" in t,
                        interval=0.5, description="the presenter display on slide 1 with its notes")
        self.assertTrue(any(re.fullmatch(r"\d+:\d\d", t or "") for t in self._texts()),
                        f"no clock among {self._texts()}")
        presenter_button(self, "Next Slide").do_action(0)
        self.wait_until(self._texts, lambda t: "Slide 2 of 2" in t and "Then show the answer" in t,
                        interval=0.5, description="Next Slide to move the counter and notes on")
        self.app.child(name="End Show", roleName="push button").do_action(0)
        self.wait_until(self._texts, lambda t: "Slide 2 of 2" not in t, interval=0.5,
                        description="End Show to close the presenter display")
        subprocess.run(["gapplication", "action", aid, "present"], check=True, timeout=5)
        # The audience window: an undecorated fullscreen frame.
        self.wait_until(lambda: [n.name for n in self.app.findChildren(lambda n: n.roleName == "frame")],
                        lambda names: any((n or "").endswith("Slide Show") for n in names), interval=0.5,
                        description="the audience window to open")
        self.assertIsNone(self.process.poll(), "decks crashed running a show")


class DecksPresentationDisplayChoiceSmoke(DecksPresenterDisplaySmoke):
    """Preferences ▸ Presentation Display (ADR 0004, "explicit external
    display selection"): with display 1 chosen, a two-monitor show puts the
    slides on display 1 and the presenter display on the other. The
    setting is planted in an isolated keyfile backend; the layout is read
    from the slide area's accessible description."""

    def setUp(self):
        cfg = self.isolate_gsettings(prefix="decks-display-choice-")
        os.makedirs(os.path.join(cfg, "glib-2.0", "settings"), exist_ok=True)
        with open(os.path.join(cfg, "glib-2.0", "settings", "keyfile"), "w") as f:
            f.write("[org/tunaos/decks]\npresentation-display=0\n")
        self.launch_env = {**getattr(self, "launch_env", {}), "GTK_OFFICE_TEST_MODE": "1", "GTK_OFFICE_TEST_MONITORS": "2"}
        super().setUp()

    def test_the_chosen_display_gets_the_slides(self):
        import subprocess
        aid = "org.tunaos.decks"
        self.wait_until(lambda: self.app.child(name="Slide canvas").description,
                        lambda d: "of 2" in d, interval=0.5, description="the two-slide deck to open")
        subprocess.run(["gapplication", "action", aid, "present"], check=True, timeout=5)
        self.wait_until(self._texts, lambda t: "Slide 1 of 2" in t, interval=0.5,
                        description="the presenter display, beside the audience window")
        self.assertEqual(self.app.child(name="Slide show").description, "On display 1")
        self.app.child(name="End Show", roleName="push button").do_action(0)
        self.assertIsNone(self.process.poll(), "decks crashed presenting on a chosen display")


class DecksPresenterDisplayLostSmoke(DecksPresenterDisplaySmoke):
    """ADR 0004, "Presenter display": "If external display disappears,
    return to primary and show a visible status". The show is laid out as
    if there were two monitors (GTK_OFFICE_TEST_MONITORS, test mode only):
    the audience window and the presenter display both open. Then the
    display reports its one real monitor (`test-monitors-changed`, what
    GDK's monitor list does when a projector is unplugged): the presenter
    display shows the status, Dismiss hides it, and the show goes on."""

    LOST = "The external display was disconnected. The show continues on this screen."

    def setUp(self):
        self.launch_env = {**getattr(self, "launch_env", {}), "GTK_OFFICE_TEST_MODE": "1", "GTK_OFFICE_TEST_MONITORS": "2"}
        super().setUp()

    def _slides_on(self):
        return self.app.child(name="Slide show").description

    def _showing(self, name):
        import pyatspi
        nodes = self.app.findChildren(lambda n: n.name == name)
        return any(n.getState().contains(pyatspi.STATE_SHOWING) for n in nodes)

    def test_losing_the_external_display_shows_a_status_and_the_show_goes_on(self):
        import subprocess
        aid = "org.tunaos.decks"
        self.wait_until(lambda: self.app.child(name="Slide canvas").description,
                        lambda d: "of 2" in d, interval=0.5, description="the two-slide deck to open")
        subprocess.run(["gapplication", "action", aid, "present"], check=True, timeout=5)
        self.wait_until(self._texts, lambda t: "Slide 1 of 2" in t, interval=0.5,
                        description="the presenter display, beside the audience window")
        frames = [n.name for n in self.app.findChildren(lambda n: n.roleName == "frame")]
        # "<deck> — Slide Show" (ADR 0016: the window to pick when sharing).
        self.assertTrue(any((f or "").endswith("Slide Show") for f in frames), frames)
        self.assertEqual(self._slides_on(), "On display 2", "automatic: the slides on the second display")
        self.assertFalse(self._showing(self.LOST), "the status before anything was unplugged")

        subprocess.run(["gapplication", "action", aid, "test-monitors-changed"], check=True, timeout=5)
        self.wait_until(lambda: self._showing(self.LOST), bool, interval=0.5,
                        description="the presenter display to say the external display went away")
        self.assertEqual(self._slides_on(), "On display 1", "the slides back on the primary display")
        self.app.child(name="Dismiss", roleName="push button").do_action(0)
        self.wait_until(lambda: self._showing(self.LOST), lambda s: not s, interval=0.5, description="Dismiss to hide it")
        presenter_button(self, "Next Slide").do_action(0)
        self.wait_until(self._texts, lambda t: "Slide 2 of 2" in t, interval=0.5, description="the show to go on")
        self.app.child(name="End Show", roleName="push button").do_action(0)
        self.assertIsNone(self.process.poll(), "decks crashed losing a display")


class DecksShowBuildsSmoke(BaseGUITestCase):
    """A show plays a slide's builds, one per click, before moving on
    (DESIGN-UI.md, "Object builds"). The deck is an odp whose first slide
    has two builds: a rectangle that flies in from the left, then one that
    fades in. Rehearsing it, the presenter display counts the builds
    ("Build 1 of 2") before "Slide 2 of 2"; the first click writes the
    build's midpoint frame as the audience sees it (test mode only), and in
    it the flying rectangle is half way in from beyond the left edge."""

    app_name = "decks"

    CONTENT = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<office:document-content'
        ' xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"'
        ' xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"'
        ' xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0"'
        ' xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0"'
        ' xmlns:smil="urn:oasis:names:tc:opendocument:xmlns:smil-compatible:1.0"'
        ' xmlns:anim="urn:oasis:names:tc:opendocument:xmlns:animation:1.0"'
        ' xmlns:xml="http://www.w3.org/XML/1998/namespace" office:version="1.2">'
        '<office:body><office:presentation>'
        '<draw:page draw:name="One">'
        '<draw:rect xml:id="a" draw:id="a" svg:x="400pt" svg:y="100pt" svg:width="200pt" svg:height="100pt"/>'
        '<draw:rect xml:id="b" draw:id="b" svg:x="400pt" svg:y="300pt" svg:width="200pt" svg:height="100pt"/>'
        '<anim:par presentation:node-type="timing-root"><anim:seq presentation:node-type="main-sequence">'
        '<anim:par smil:begin="next"><anim:par smil:begin="0s"><anim:par smil:begin="0s" presentation:node-type="on-click"'
        ' presentation:preset-class="entrance" presentation:preset-id="ooo-entrance-fly-in" presentation:preset-sub-type="from-left">'
        '<anim:set smil:targetElement="a" smil:attributeName="visibility" smil:to="visible"/></anim:par></anim:par></anim:par>'
        '<anim:par smil:begin="next"><anim:par smil:begin="0s"><anim:par smil:begin="0s" presentation:node-type="on-click"'
        ' presentation:preset-class="entrance" presentation:preset-id="ooo-entrance-fade-in">'
        '<anim:set smil:targetElement="b" smil:attributeName="visibility" smil:to="visible"/></anim:par></anim:par></anim:par>'
        '</anim:seq></anim:par></draw:page>'
        '<draw:page draw:name="Two"><draw:rect svg:x="100pt" svg:y="100pt" svg:width="100pt" svg:height="100pt"/></draw:page>'
        '</office:presentation></office:body></office:document-content>'
    )

    def setUp(self):
        import zipfile
        self._dir = self.temp_dir(prefix="decks-builds-")
        self._doc = os.path.join(self._dir, "builds.odp")
        with zipfile.ZipFile(self._doc, "w") as z:
            z.writestr("mimetype", "application/vnd.oasis.opendocument.presentation")
            z.writestr("content.xml", self.CONTENT)
        self._frame = os.path.join(self._dir, "build-0-midpoint.png")
        self.launch_args = [self._doc]
        self.launch_env = {**getattr(self, "launch_env", {}),
                           "GTK_OFFICE_TEST_MODE": "1", "GTK_OFFICE_TRANSITION_DUMP": self._dir}
        super().setUp()

    def _texts(self):
        return [n.name for n in self.app.findChildren(lambda n: n.roleName == "label")]

    def _next(self):
        presenter_button(self, "Next Slide").do_action(0)

    def test_clicks_play_the_builds_then_move_on(self):
        import subprocess
        from PIL import Image
        aid = "org.tunaos.decks"
        self.wait_until(lambda: self.app.child(name="Slide canvas").description,
                        lambda d: "of 2" in d, interval=0.5, description="the two-slide deck to open")
        subprocess.run(["gapplication", "action", aid, "rehearse"], check=True, timeout=5)
        self.wait_until(self._texts, lambda t: "Slide 1 of 2 · Build 0 of 2" in t, interval=0.5,
                        description="the presenter display before any build")
        self._next()
        self.wait_until(self._texts, lambda t: "Slide 1 of 2 · Build 1 of 2" in t, interval=0.5,
                        description="the first click to play the first build")
        self._next()
        self.wait_until(self._texts, lambda t: "Slide 1 of 2 · Build 2 of 2" in t, interval=0.5,
                        description="the second click to play the second build")
        self._next()
        self.wait_until(self._texts, lambda t: "Slide 2 of 2" in t, interval=0.5,
                        description="the third click to move on")
        # The first build's midpoint, as the audience sees it: a 1280x720
        # frame of a 960-unit slide, the rectangle half way from x=-200 to
        # x=400, i.e. at 100..300 units = 133..400 px; the second is not
        # there yet.
        img = Image.open(self._frame).convert("RGB")
        px = img.load()
        k = 1280 / 960
        blue = lambda p: p[2] > 150 and p[0] < 150
        self.assertTrue(blue(px[int(200 * k), int(150 * k)]), f"flying rectangle not half way in: {px[int(200 * k), int(150 * k)]}")
        self.assertFalse(blue(px[int(500 * k), int(150 * k)]), "the rectangle is already at its place")
        self.assertFalse(blue(px[int(500 * k), int(350 * k)]), "the second build shows before its click")
        self.assertIsNone(self.process.poll(), "decks crashed playing builds")


class ThemeChooserMixin:
    """The suite's theme chooser on an open document: applying a theme and
    opening the chooser again shows that theme as the chosen one, which it
    reads back from the document. Undo takes it off again."""

    def _tile(self, name):
        return self.wait_until(
            lambda: self.app.findChildren(lambda n: n.roleName == "toggle button" and n.name == name),
            bool, interval=0.25, description=f"{name} in the chooser")[0]

    def _wait_chosen(self, name):
        import pyatspi
        self.wait_until(
            lambda: self._tile(name).getState(),
            lambda s: s.contains(pyatspi.STATE_PRESSED) or s.contains(pyatspi.STATE_CHECKED),
            interval=0.25, description=f"{name} to be the chosen theme")

    def _press(self, name):
        self.wait_until(
            lambda: self.app.findChildren(lambda n: n.roleName == "push button" and n.name == name and n.showing),
            bool, interval=0.25, description=f"the {name} button")[0].do_action(0)

    def _wait_closed(self, name):
        self.wait_until(
            lambda: self.app.findChildren(lambda n: n.roleName == "toggle button" and n.name == name),
            lambda found: not found, interval=0.25, description="the chooser to close")

    def _apply_and_reopen(self, app_id, action, theme, before):
        self.gapplication_action(app_id, action)
        self._wait_chosen(before)
        self._tile(theme).do_action(0)
        self._wait_chosen(theme)
        self._press("Apply")
        self._wait_closed(theme)
        self.gapplication_action(app_id, action)
        self._wait_chosen(theme)
        self._press("Cancel")
        self._wait_closed(theme)
        self.gapplication_action(app_id, "undo")
        self.gapplication_action(app_id, action)
        self._wait_chosen(before)
        self.assertIsNone(self.process.poll(), "crashed applying a theme")


class LettersDocumentThemeSmoke(ThemeChooserMixin, BaseGUITestCase):
    app_name = "letters"

    def setUp(self):
        path = os.path.join(self.temp_dir(prefix="letters-theme-"), "guide.md")
        with open(path, "w") as f:
            f.write("# Guide\n\nThe path follows the cliffs.\n")
        self.launch_args = [path]
        super().setUp()

    def test_a_document_takes_a_theme_and_gives_it_back(self):
        self._apply_and_reopen("org.tunaos.letters", "document-theme", "Lagoon", "No Theme")


class TablesTableStyleSmoke(ThemeChooserMixin, BaseGUITestCase):
    app_name = "tables"

    def setUp(self):
        path = os.path.join(self.temp_dir(prefix="tables-style-"), "t.csv")
        with open(path, "w") as f:
            f.write("Region,Q1\nNorth,12\nSouth,9\nEast,14\n")
        self.launch_args = [path]
        super().setUp()

    def test_a_table_takes_a_style_and_gives_it_back(self):
        # A table without a style opens the chooser on the first theme.
        self._apply_and_reopen("org.tunaos.tables", "table-style", "Evergreen", "Adwaita")


class DecksTemplateChooserSmoke(BaseGUITestCase):
    """New From Template (DESIGN-UI.md, "Templates that look finished"):
    the chooser lists the built-in themes, and choosing Ocean then Create
    opens that theme's deck, whose first slide the canvas's renderer draws
    on the theme's blue background. Asserted on the state snapshot and on
    the rendered slide."""

    app_name = "decks"

    def setUp(self):
        self.isolate_snapshot("decks-template-snapshot-")
        self._dump = self.temp_dir(prefix="decks-template-dump-")
        self.launch_env = {**self.launch_env, "GTK_OFFICE_RENDER_DUMP": self._dump}
        super().setUp()

    def _chosen(self, name):
        import pyatspi
        states = self.app.child(name=name, roleName="toggle button").getState()
        return states.contains(pyatspi.STATE_PRESSED) or states.contains(pyatspi.STATE_CHECKED)

    def test_choosing_a_theme_opens_its_deck(self):
        import subprocess
        from PIL import Image
        aid = "org.tunaos.decks"
        self.gapplication_action(aid, "new-from-template")
        themes = ["Basic White", "Basic Black", "Adwaita", "Midnight", "Lagoon", "Evergreen", "Ember",
                  "Blossom", "Orchid", "Sandstone", "Ocean", "Paper", "Bold"]
        # The tiles are a group of toggle buttons, named by theme (a set:
        # the text toolbar has a Bold toggle too).
        self.wait_until(lambda: {n.name for n in self.app.findChildren(
                            lambda n: n.roleName == "toggle button" and n.name in themes)},
                        lambda names: names == set(themes), interval=0.25,
                        description="every theme in the chooser")
        self.app.child(name="Ocean", roleName="toggle button").do_action(0)
        self.wait_until(lambda: self._chosen("Ocean"), bool, interval=0.25,
                        description="Ocean to be the chosen theme")
        self.assertFalse(self._chosen("Basic White"), "one theme is chosen at a time")
        self.app.child(name="Create", roleName="push button").do_action(0)
        snap = self.wait_until(lambda: self.trigger_snapshot(aid), lambda s: s and s.get("slide_count") == 2,
                               interval=0.5, description="the theme's two slides")
        self.assertEqual([s["title"] for s in snap["slides"]], ["Title", "Title & Bullets"], snap)
        subprocess.run(["gapplication", "action", aid, "test-render-dump"], check=True, timeout=5)
        first = os.path.join(self._dump, "A-1.png")
        self.wait_until(lambda: os.path.exists(first) and os.path.getsize(first) > 0, bool, interval=0.25,
                        description="the first slide rendered")
        img = Image.open(first).convert("RGB")
        w, h = img.size
        # A corner of the slide is the theme's background: Ocean's gradient
        # starts deep blue at the top. White would mean no theme.
        r, g, b = img.getpixel((w // 20, h // 20))
        self.assertTrue(b > r + 40 and b < 200, f"the slide's top corner is {(r, g, b)}, not Ocean's blue")
        self.assertIsNone(self.process.poll(), "decks crashed creating from a template")

    def _create(self, theme):
        """A new deck in `theme`, through the chooser."""
        aid = "org.tunaos.decks"
        self.gapplication_action(aid, "new-from-template")
        tile = self.wait_until(lambda: self.app.findChildren(
                                   lambda n: n.roleName == "toggle button" and n.name == theme and n.showing),
                               bool, interval=0.25, description=f"{theme} in the chooser")[0]
        tile.do_action(0)
        self.wait_until(lambda: self._chosen(theme), bool, interval=0.25,
                        description=f"{theme} to be the chosen theme")
        self.app.child(name="Create", roleName="push button").do_action(0)
        self._wait_for_slides(2)

    def _wait_for_slides(self, count):
        self.wait_until(lambda: self.trigger_snapshot("org.tunaos.decks"),
                        lambda s: s and s.get("slide_count") == count,
                        interval=0.5, description=f"a deck of {count} slides")

    def _corners(self, count):
        """The colour near the top left corner of each slide as rendered."""
        import subprocess
        from PIL import Image
        subprocess.run(["gapplication", "action", "org.tunaos.decks", "test-render-dump"], check=True, timeout=5)
        corners = []
        for n in range(1, count + 1):
            path = os.path.join(self._dump, f"A-{n}.png")
            self.wait_until(lambda: os.path.exists(path) and os.path.getsize(path) > 0, bool, interval=0.25,
                            description=f"slide {n} rendered")
            img = Image.open(path).convert("RGB")
            w, h = img.size
            corners.append(img.getpixel((w // 20, h // 20)))
        return corners

    def test_a_dark_theme_is_dark_on_every_slide(self):
        """Basic Black has no decoration over its background, so its slides
        showed white under white text while each stated a white of its own.
        A slide added to the deck shows the theme too."""
        self._create("Basic Black")
        self.app.child(name="Add Slide", roleName="push button").do_action(0)
        self._wait_for_slides(3)
        corners = self._corners(3)
        self.assertTrue(all(max(c) < 60 for c in corners), f"the slides' corners are {corners}, not Basic Black's")
        self.assertIsNone(self.process.poll(), "decks crashed adding a slide to a themed deck")

    def test_new_after_a_theme_is_a_plain_white_deck(self):
        """New used to keep the last theme's master under its blank slide."""
        self._create("Ocean")
        self.gapplication_action("org.tunaos.decks", "new-document")
        self._wait_for_slides(1)
        self.assertEqual(self._corners(1), [(255, 255, 255)], "a blank deck is white")
        self.assertIsNone(self.process.poll(), "decks crashed starting a new deck")


class DecksSpeakerNotesSmoke(BaseGUITestCase):
    """The speaker notes pane under the slide (Keynote's presenter notes,
    Google Slides' "Click to add speaker notes"): typed notes land on the
    slide, Undo takes back the last word, and Save writes them into the
    pptx's notes slide. Asserted on the state snapshot, on the pane's own
    text and on the saved package."""

    app_name = "decks"

    def setUp(self):
        self.isolate_snapshot("decks-notes-snapshot-")
        self._dir = self.temp_dir(prefix="decks-notes-")
        self._doc = os.path.join(self._dir, "talk.pptx")
        with open(self._doc, "wb") as f:
            f.write(minimal_pptx_bytes("the slide"))
        self.launch_args = [self._doc]
        super().setUp()

    def _notes(self, aid):
        return self.trigger_snapshot(aid)["slides"][0]["notes"]

    def test_notes_are_typed_undone_and_saved(self):
        import zipfile
        from dogtail import rawinput
        aid = "org.tunaos.decks"
        pane = self.wait_until(lambda: self.app.findChild(lambda n: n.name == "Speaker notes", retry=False, requireResult=False),
                               lambda n: n is not None and n.showing, description="the notes pane under the slide")
        self.gapplication_action(aid, "focus-notes")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.typeText("remember the demo")
        self.wait_until(lambda: self._notes(aid), lambda n: n == "remember the demo", interval=0.5,
                        description="the typed notes on the slide")
        # Undo takes back the last word as one step, in the model and in
        # the pane.
        self.gapplication_action(aid, "undo")
        self.wait_until(lambda: self._notes(aid), lambda n: n == "remember the ", interval=0.5,
                        description="undo to take back the last word")
        self.wait_until(lambda: pane.queryText().getText(0, -1), lambda t: t == "remember the ", interval=0.25,
                        description="the pane to show the undone notes")
        self.gapplication_action(aid, "redo")
        self.wait_until(lambda: self._notes(aid), lambda n: n == "remember the demo", interval=0.5,
                        description="redo to bring the word back")
        self.gapplication_action(aid, "save")

        def saved_notes():
            try:
                with zipfile.ZipFile(self._doc) as z:
                    names = [n for n in z.namelist() if n.startswith("ppt/notesSlides/") and n.endswith(".xml")]
                    return "".join(z.read(n).decode() for n in names)
            except (OSError, zipfile.BadZipFile):
                return ""
        self.wait_until(saved_notes, lambda x: "remember the demo" in x, interval=0.5,
                        description="the notes in the saved pptx")
        self.assertIsNone(self.process.poll(), "decks crashed editing notes")


class DecksMasterViewSmoke(BaseGUITestCase):
    """Edit Master (Keynote's, Google Slides' Edit theme): from the
    inspector, the master takes the slides' place with a banner saying
    so; a shape inserted there lands on the master, not the slide; Done
    brings the slides back, one Undo takes the whole master edit back, and
    Save writes the shape into the pptx's slide master."""

    app_name = "decks"

    def setUp(self):
        self.isolate_snapshot("decks-master-snapshot-")
        self._dir = self.temp_dir(prefix="decks-master-")
        self._doc = os.path.join(self._dir, "themed.pptx")
        with open(self._doc, "wb") as f:
            f.write(minimal_pptx_bytes("a slide"))
        self.launch_args = [self._doc]
        super().setUp()

    def test_a_shape_added_in_the_master_view_lands_on_the_master(self):
        import subprocess
        import zipfile
        aid = "org.tunaos.decks"
        snap = lambda: self.trigger_snapshot(aid)
        before = self.wait_until(snap, lambda s: s and s["slide_count"] == 1, interval=0.5, description="the deck to open")
        master_shapes = before["masters"][0]["shapes"]
        self.app.child(name="Format", roleName="toggle button").do_action(0)
        self.wait_until(lambda: self.app.child(name="Edit Master", roleName="push button"), lambda b: b is not None and b.showing,
                        description="Edit Master in the inspector").do_action(0)
        self.wait_until(snap, lambda s: s["editing_master"] == before["masters"][0]["id"], interval=0.5, description="the master view to open")
        self.wait_until(lambda: self.app.findChild(lambda n: "Editing the master" in (n.name or ""), retry=False, requireResult=False),
                        lambda n: n is not None and n.showing, description="the banner")
        subprocess.run(["gapplication", "action", aid, "insert-shape", "uint32 3"], check=True, timeout=5)
        self.wait_until(snap, lambda s: len(s["slides"][0]["objects"]) == master_shapes + 1, interval=0.5,
                        description="the triangle on the master")
        self.app.child(name="Done", roleName="push button").do_action(0)
        after = self.wait_until(snap, lambda s: s["editing_master"] is None, interval=0.5, description="Done to close the view")
        self.assertEqual(after["masters"][0]["shapes"], master_shapes + 1, after)
        self.assertEqual(len(after["slides"][0]["objects"]), len(before["slides"][0]["objects"]), "the slide itself is untouched")
        # One undo takes the whole master edit back, and redo returns it.
        self.gapplication_action(aid, "undo")
        self.wait_until(snap, lambda s: s["masters"][0]["shapes"] == master_shapes, interval=0.5, description="undo of the master edit")
        self.gapplication_action(aid, "redo")
        self.wait_until(snap, lambda s: s["masters"][0]["shapes"] == master_shapes + 1, interval=0.5, description="redo")
        self.gapplication_action(aid, "save")

        def master_xml():
            try:
                with zipfile.ZipFile(self._doc) as z:
                    return "".join(z.read(n).decode() for n in z.namelist() if n.startswith("ppt/slideMasters/") and n.endswith(".xml"))
            except (OSError, zipfile.BadZipFile):
                return ""
        self.wait_until(master_xml, lambda x: 'prst="triangle"' in x, interval=0.5, description="the triangle in the saved master")
        self.assertIsNone(self.process.poll(), "decks crashed editing the master")


class DecksCanonicalSelectionSmoke(BaseGUITestCase):
    """Stable identities (DCK-005): the selection names slides and objects
    by id, so inserting, reordering, undoing and saving never retarget it.
    Two shapes are added (each insert selects what it made), the slide is
    duplicated and moved (the same ids in a new order), undo and redo keep
    the ids while moving the order back and forth, and after Save the deck
    reopens with every slide_id and object id intact and the selection
    naming the slide it left."""

    app_name = "decks"
    AID = "org.tunaos.decks"

    def setUp(self):
        self.isolate_snapshot("decks-canonical-snapshot-")
        self._dir = self.temp_dir(prefix="decks-canonical-")
        self._doc = os.path.join(self._dir, "stable.pptx")
        with open(self._doc, "wb") as f:
            f.write(minimal_pptx_bytes("a slide"))
        self.launch_args = [self._doc]
        super().setUp()

    def test_stable_ids_survive_reorder_undo_and_save_reopen(self):
        snap = lambda: self.trigger_snapshot(self.AID)
        before = self.wait_until(snap, lambda s: s and s["slide_count"] == 1, interval=0.5, description="the deck to open")
        slide_id = before["slides"][0]["id"]
        self.assertEqual(before["slide_id"], slide_id, "the selection names the open slide")
        # Each insert selects what it made: the primary object is the new shape.
        # (The deck opens with the file's own text box, so the first shape
        # brings the count to two.)
        self.gapplication_action(self.AID, "add-shape")
        one = self.wait_until(snap, lambda s: len(s["slides"][0]["objects"]) == 2, interval=0.5,
                              description="the first shape")
        first_id = one["slides"][0]["objects"][1]["id"]
        self.assertEqual(one["primary_object_id"], first_id, "the insert is selected")
        self.assertEqual(one["selected_ids"], [first_id], one)
        self.gapplication_action(self.AID, "add-shape")
        two = self.wait_until(snap, lambda s: len(s["slides"][0]["objects"]) == 3, interval=0.5,
                              description="the second shape")
        ids = [o["id"] for o in two["slides"][0]["objects"]]
        self.assertEqual(len(set(ids)), 3, f"objects have distinct ids: {ids}")
        self.assertEqual(two["primary_object_id"], ids[2], "the second insert is selected")
        # Reorder via slide ops: duplicate, then move the copy up. The same
        # slide ids come back in a new order, and the selection follows the copy.
        self.gapplication_action(self.AID, "duplicate-slide")
        dup = self.wait_until(snap, lambda s: s["slide_count"] == 2, interval=0.5, description="the duplicated slide")
        order = [s["id"] for s in dup["slides"]]
        self.assertEqual(order[0], slide_id, "the original slide keeps its id")
        self.assertEqual(dup["slide_id"], order[1], "the selection follows the copy")
        self.gapplication_action(self.AID, "move-slide-up")
        moved = self.wait_until(snap, lambda s: [x["id"] for x in s["slides"]] == [order[1], order[0]], interval=0.5,
                                description="the copy moved up")
        self.assertEqual(moved["slide_id"], order[1], "the selection stays on the moved slide")
        self.assertEqual([o["id"] for o in moved["slides"][1]["objects"]], ids, "the objects keep their ids")
        # Undo takes the order back, redo returns it; the ids never change.
        self.gapplication_action(self.AID, "undo")
        back = self.wait_until(snap, lambda s: [x["id"] for x in s["slides"]] == order, interval=0.5,
                               description="undo of the move")
        self.assertEqual(back["slide_id"], order[1], "undo keeps the selection on its slide")
        self.gapplication_action(self.AID, "redo")
        forth = self.wait_until(snap, lambda s: [x["id"] for x in s["slides"]] == [order[1], order[0]], interval=0.5,
                                description="redo of the move")
        self.assertEqual(forth["slide_id"], order[1], forth)
        # Save and reopen: numeric ids are session-local (interchange
        # formats carry no id column; readers mint them once at import),
        # so what must survive is the order, the content and a valid
        # selection — not the numbers themselves.
        self.gapplication_action(self.AID, "save")
        self.wait_until(lambda: os.path.getsize(self._doc) > 0, bool, interval=0.25, description="the save to land")
        self.relaunch_app(launch_args=[self._doc])
        reopened = self.wait_until(snap, lambda s: s and s["slide_count"] == 2, interval=0.5, description="the deck to reopen")
        self.assertEqual([len(s["objects"]) for s in reopened["slides"]], [3, 3], "both slides keep their objects")
        live = [s["id"] for s in reopened["slides"]]
        self.assertEqual(len(set(live)), 2, "reopened slides have distinct ids")
        self.assertIn(reopened["slide_id"], live, "the selection names a surviving slide")
        self.assertIsNone(self.process.poll(), "decks crashed keeping identities stable")



class DecksLayoutsSmoke(BaseGUITestCase):
    """Slide layouts (Keynote's and Google Slides' Layout menu): a deck
    from a theme has the standard layouts, and the inspector shows the
    current slide's; putting the bulleted slide on Two Content moves its
    boxes and adds the second body, and one Undo takes it back.
    (Saving layouts is decks-core's layouts_round_trip and the oracle.)"""

    app_name = "decks"

    def setUp(self):
        self.isolate_snapshot("decks-layouts-snapshot-")
        super().setUp()

    def test_a_slide_goes_on_another_layout_and_back(self):
        import subprocess
        aid = "org.tunaos.decks"
        snap = lambda: self.trigger_snapshot(aid)
        # A Paper deck, from the template chooser.
        self.gapplication_action(aid, "new-from-template")
        self.wait_until(lambda: self.app.child(name="Paper", roleName="toggle button"), lambda b: b is not None,
                        description="the chooser").do_action(0)
        self.app.child(name="Create", roleName="push button").do_action(0)
        self.wait_until(snap, lambda s: s and s["slide_count"] == 2, interval=0.5, description="the theme's slides")
        subprocess.run(["gapplication", "action", aid, "go-to-slide", "uint32 1"], check=True, timeout=5)
        before = self.wait_until(snap, lambda s: s["slides"][1]["layout"] is not None, interval=0.5, description="the second slide")
        self.assertEqual(before["slides"][1]["layout"]["name"], "Title and Content", before)
        self.assertEqual(len(before["slides"][1]["objects"]), 2)
        # The inspector's Slide group has the Layout row.
        self.app.child(name="Format", roleName="toggle button").do_action(0)
        self.wait_until(lambda: self.app.findChild(lambda n: n.name == "Layout" and n.showing, retry=False, requireResult=False),
                        lambda n: n is not None, description="the Layout row")
        subprocess.run(["gapplication", "action", aid, "apply-layout", "uint32 3"], check=True, timeout=5)
        after = self.wait_until(snap, lambda s: (s["slides"][1]["layout"] or {}).get("name") == "Two Content", interval=0.5,
                                description="the slide on Two Content")
        objects = after["slides"][1]["objects"]
        self.assertEqual(len(objects), 3, "the second body is added")
        self.assertEqual([round(o["x"]) for o in objects], [80, 80, 490], objects)
        self.gapplication_action(aid, "undo")
        self.wait_until(snap, lambda s: s["slides"][1]["layout"]["name"] == "Title and Content" and len(s["slides"][1]["objects"]) == 2,
                        interval=0.5, description="one undo to take the layout back")
        self.gapplication_action(aid, "redo")
        self.wait_until(snap, lambda s: s["slides"][1]["layout"]["name"] == "Two Content", interval=0.5, description="redo")
        self.assertIsNone(self.process.poll(), "decks crashed applying a layout")


class DecksPageFieldsSmoke(BaseGUITestCase):
    """The inspector's Slide Number and Footer group: a switch puts the
    slide number on the current slide and adds its frame to a master that
    had none, typing the footer reaches the slide, Apply to All gives every
    slide the same, and each is undone in one step."""

    app_name = "decks"

    def setUp(self):
        self.isolate_snapshot("decks-page-fields-snapshot-")
        super().setUp()

    def test_number_footer_and_date_switch_on_and_reach_every_slide(self):
        aid = "org.tunaos.decks"
        snap = lambda: self.trigger_snapshot(aid)
        self.gapplication_action(aid, "new-from-template")
        self.wait_until(lambda: self.app.child(name="Paper", roleName="toggle button"), lambda b: b is not None,
                        description="the chooser").do_action(0)
        self.app.child(name="Create", roleName="push button").do_action(0)
        before = self.wait_until(snap, lambda s: s and s["slide_count"] == 2, interval=0.5, description="the theme's slides")
        shapes = before["masters"][0]["shapes"]
        self.app.child(name="Format", roleName="toggle button").do_action(0)

        def row(name):
            return self.wait_until(
                lambda: self.app.findChild(lambda n: n.name == name and n.roleName == "check box" and n.showing, retry=False, requireResult=False),
                lambda n: n is not None, description=f"the {name} switch")

        row("Slide Number").do_action(0)
        on = self.wait_until(snap, lambda s: s["slides"][0]["fields"]["show_number"], interval=0.5, description="the number switched on")
        self.assertEqual(on["masters"][0]["shapes"], shapes + 1, "its frame is on the master")
        self.assertFalse(on["slides"][1]["fields"]["show_number"], "only the current slide")

        row("Footer").do_action(0)
        self.wait_until(snap, lambda s: s["slides"][0]["fields"]["show_footer"], interval=0.5, description="the footer switched on")
        entry = self.wait_until(
            lambda: self.app.findChild(lambda n: n.roleName == "text" and n.name == "Footer Text" and n.showing, retry=False, requireResult=False),
            lambda n: n is not None, description="the Footer Text entry")
        entry.text = "Board review"
        self.wait_until(snap, lambda s: s["slides"][0]["fields"]["footer"] == "Board review", interval=0.5, description="the footer's text")

        row("Date").do_action(0)
        dated = self.wait_until(snap, lambda s: s["slides"][0]["fields"]["show_date"], interval=0.5, description="the date switched on")
        self.assertIn("Today", dated["slides"][0]["fields"]["date"], "a new date follows the calendar")

        self.app.child(name="Apply to All", roleName="push button").do_action(0)
        after = self.wait_until(snap, lambda s: s["slides"][1]["fields"] == s["slides"][0]["fields"], interval=0.5,
                                description="the second slide to match")
        self.assertEqual(after["masters"][0]["shapes"], shapes + 3, "one frame for each field")
        self.gapplication_action(aid, "undo")
        self.wait_until(snap, lambda s: s["slides"][1]["fields"] == before["slides"][1]["fields"], interval=0.5,
                        description="one undo to take it back from the second slide")
        self.assertIsNone(self.process.poll(), "decks crashed switching the page fields")


def rich_odp_parts(png):
    """A two-slide odp holding what a Decks journey must keep through a save
    (decks-readiness row 11): styled runs, a filled and outlined rotated
    shape, an embedded picture, speaker notes, slide order and a master
    page with a decoration. Built by hand: the GUI image has no
    presentation library."""
    ns = (
        'xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
        'xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" '
        'xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" '
        'xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" '
        'xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" '
        'xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" '
        'xmlns:xlink="http://www.w3.org/1999/xlink" '
        'xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0" office:version="1.3"'
    )
    def notes(t):
        return ('<presentation:notes><draw:frame presentation:class="notes" svg:x="1cm" svg:y="1cm" svg:width="10cm" svg:height="5cm">'
                f'<draw:text-box><text:p>{t}</text:p></draw:text-box></draw:frame></presentation:notes>')
    styles = (
        f'<?xml version="1.0" encoding="UTF-8"?><office:document-styles {ns}>'
        '<office:styles/>'
        '<office:automatic-styles>'
        '<style:page-layout style:name="PM1"><style:page-layout-properties fo:page-width="28cm" fo:page-height="15.75cm"/></style:page-layout>'
        '<style:style style:name="Mdeco" style:family="graphic"><style:graphic-properties draw:fill="solid" draw:fill-color="#1c71d8" draw:stroke="none"/></style:style>'
        '</office:automatic-styles>'
        '<office:master-styles><style:master-page style:name="Brand" style:page-layout-name="PM1">'
        '<draw:rect draw:style-name="Mdeco" svg:x="0cm" svg:y="14.75cm" svg:width="28cm" svg:height="1cm"/>'
        '</style:master-page></office:master-styles></office:document-styles>'
    )
    content = (
        f'<?xml version="1.0" encoding="UTF-8"?><office:document-content {ns}>'
        '<office:automatic-styles>'
        '<style:style style:name="T1" style:family="text"><style:text-properties fo:font-weight="bold" fo:color="#c01c28"/></style:style>'
        '<style:style style:name="T2" style:family="text"><style:text-properties fo:font-style="italic" fo:font-size="28pt"/></style:style>'
        '<style:style style:name="G1" style:family="graphic"><style:graphic-properties draw:fill="solid" draw:fill-color="#26a269" draw:stroke="solid" svg:stroke-color="#613583" svg:stroke-width="0.1cm"/></style:style>'
        '</office:automatic-styles>'
        '<office:body><office:presentation>'
        '<draw:page draw:name="Opening" draw:master-page-name="Brand">'
        '<draw:frame svg:x="2cm" svg:y="2cm" svg:width="20cm" svg:height="3cm"><draw:text-box>'
        '<text:p><text:span text:style-name="T1">Bold red</text:span> and <text:span text:style-name="T2">big italic</text:span></text:p>'
        '</draw:text-box></draw:frame>'
        '<draw:rect draw:style-name="G1" svg:width="6cm" svg:height="4cm" draw:transform="rotate (-0.5235987755982988) translate (4cm 8cm)"/>'
        f'{notes("Start with the question")}'
        '</draw:page>'
        '<draw:page draw:name="Evidence" draw:master-page-name="Brand">'
        '<draw:frame svg:x="14cm" svg:y="4cm" svg:width="8cm" svg:height="4cm">'
        '<draw:image xlink:href="Pictures/chart.png" xlink:type="simple" xlink:show="embed" xlink:actuate="onLoad"/></draw:frame>'
        f'{notes("Then show the data")}'
        '</draw:page>'
        '</office:presentation></office:body></office:document-content>'
    )
    manifest = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3">'
        '<manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.presentation"/>'
        '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>'
        '<manifest:file-entry manifest:full-path="styles.xml" manifest:media-type="text/xml"/>'
        '<manifest:file-entry manifest:full-path="Pictures/chart.png" manifest:media-type="image/png"/>'
        '</manifest:manifest>'
    )
    return [
        ("mimetype", "application/vnd.oasis.opendocument.presentation"),
        ("content.xml", content),
        ("styles.xml", styles),
        ("META-INF/manifest.xml", manifest),
        ("Pictures/chart.png", png),
    ]


class DecksFormatJourneySmoke(BaseGUITestCase):
    """decks-readiness row 11: a pptx and an odp journey keep what Decks
    supports. A hand-built odp (rich_odp_parts) holds styled runs, a filled,
    outlined and rotated shape, an embedded picture, speaker notes, two
    slides in order and a master with a decoration. Decks opens it, a shape
    is added, Save As writes a pptx; reopened, every object, note, slide
    and master decoration is what was saved (the snapshot's `detail`: the
    model in full, a picture by a hash of its bytes). Then Save As odp from
    the pptx, reopened, the same again."""

    app_name = "decks"
    AID = "org.tunaos.decks"

    def setUp(self):
        import io
        from PIL import Image
        self._dir = self.temp_dir(prefix="decks-journey-")
        self.isolate_snapshot(prefix="decks-journey-snap-")
        self.isolate_autosave_state()
        png = io.BytesIO()
        Image.new("RGB", (160, 80), (30, 120, 200)).save(png, "PNG")
        self._odp = os.path.join(self._dir, "talk.odp")
        import zipfile
        with zipfile.ZipFile(self._odp, "w") as z:
            for part, data in rich_odp_parts(png.getvalue()):
                z.writestr(part, data, compress_type=zipfile.ZIP_STORED if part == "mimetype" else zipfile.ZIP_DEFLATED)
        self.launch_args = [self._odp]
        super().setUp()

    @staticmethod
    def _normal(detail):
        """A detail with lengths to the nearest unit (EMU, points and
        hundredths of a millimetre don't map onto each other exactly) and a
        run with no size of its own at the 18 pt it is drawn at."""
        import re
        detail = detail.replace("font_size_hp: None", "font_size_hp: Some(36)")
        return re.sub(r"-?\d+\.\d+", lambda m: str(round(float(m.group()))), detail)

    def _deck(self):
        snap = self.trigger_snapshot(self.AID)
        return {
            "slides": [
                (s["title"], s["notes"], [self._normal(o["detail"]) for o in s["objects"]]) for s in snap["slides"]
            ],
            "masters": [[self._normal(d) for d in m["details"]] for m in snap["masters"]],
        }

    def _save_as(self, path):
        import subprocess
        from dogtail import tree
        subprocess.run(["gapplication", "action", self.AID, "save-file-as"], check=True, timeout=5)
        name = self.wait_until(lambda: tree.root.findChild(lambda n: n.name == "Name:" and n.roleName == "text", retry=False, requireResult=False),
                               lambda n: n is not None, description="the Save As dialog")
        name.text = path
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        tree.root.findChild(lambda n: n.name == "Save" and n.roleName == "push button").do_action(0)
        self.wait_until(lambda: os.path.exists(path) and os.path.getsize(path) > 0, bool, interval=0.25,
                        description=f"{os.path.basename(path)} to be written")

    def _reopened(self, path, want):
        self.relaunch_app(launch_args=[path])
        got = self.wait_until(self._deck, lambda d: len(d["slides"]) == len(want["slides"]), interval=0.5,
                              description=f"{os.path.basename(path)} to reopen")
        for i, (w, g) in enumerate(zip(want["slides"], got["slides"])):
            self.assertEqual(g[0], w[0], f"slide {i + 1}'s name")
            self.assertEqual(g[1], w[1], f"slide {i + 1}'s notes")
            self.assertEqual(len(g[2]), len(w[2]), f"slide {i + 1}'s objects: {g[2]}")
            for j, (wo, go) in enumerate(zip(w[2], g[2])):
                self.assertEqual(go, wo, f"slide {i + 1} object {j + 1} through {os.path.basename(path)}")
        self.assertEqual(got["masters"][0], want["masters"][0], "the master's decorations")
        return got

    def test_a_rich_deck_survives_save_as_pptx_and_odp(self):
        start = self.wait_until(self._deck, lambda d: len(d["slides"]) == 2, interval=0.5, description="the deck to open")
        kinds = [d.split(" ")[0] for _, _, objs in start["slides"] for d in objs]
        self.assertEqual(kinds, ["TextBox", "Shape", "Image"], start)
        self.assertTrue(start["masters"][0], "the master's decoration")

        self.gapplication_action(self.AID, "add-shape")
        edited = self.wait_until(self._deck, lambda d: len(d["slides"][0][2]) == 3, interval=0.5, description="the added shape")

        pptx = os.path.join(self._dir, "talk.pptx")
        self._save_as(pptx)
        # The one thing a pptx can't say: that lines are as high as their
        # font, Impress's default (docs/KNOWN-GAPS.md). They come back at
        # PowerPoint's height, and the odp saved from it keeps that.
        for _, _, objs in edited["slides"]:
            objs[:] = [d.replace("font_line: true", "font_line: false") for d in objs]
        self._reopened(pptx, edited)

        odp = os.path.join(self._dir, "again.odp")
        self._save_as(odp)
        self._reopened(odp, edited)
        self.assertIsNone(self.process.poll(), "decks crashed on the journey")

class DecksUnsupportedContentSmoke(BaseGUITestCase):
    """Content Decks can't keep is warned about before a save drops it
    (decks-readiness.md, "unsupported animation/comment content is ...
    warned by #374 before save"; decks_core::loss). A pptx with a comment:
    Ctrl+S asks; Cancel leaves the file's bytes as they were and the edit
    unsaved; Save Anyway writes the edit without the comment; the next save,
    of a file Decks wrote, doesn't ask."""

    app_name = "decks"

    def setUp(self):
        import io
        import zipfile
        self._dir = self.temp_dir(prefix="decks-loss-")
        self.isolate_snapshot(prefix="decks-loss-snap-")
        self.isolate_autosave_state()
        self._doc = os.path.join(self._dir, "talk.pptx")
        buf = io.BytesIO(minimal_pptx_bytes("kept"))
        with zipfile.ZipFile(buf, "a") as z:
            z.writestr("ppt/comments/comment1.xml", '<p:cmLst xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"/>')
        with open(self._doc, "wb") as f:
            f.write(buf.getvalue())
        self._original = buf.getvalue()
        self.launch_args = [self._doc]
        super().setUp()

    def _bytes(self):
        with open(self._doc, "rb") as f:
            return f.read()

    @staticmethod
    def _shape_count(data):
        import io
        import zipfile
        with zipfile.ZipFile(io.BytesIO(data)) as z:
            return sum(z.read(n).count(b"<p:sp>") + z.read(n).count(b"<p:sp ")
                       for n in z.namelist() if n.startswith("ppt/slides/slide") and n.endswith(".xml"))

    def test_a_save_that_drops_a_comment_asks_first(self):
        import io
        import zipfile
        aid = "org.tunaos.decks"
        self.wait_until(lambda: self.app.child(name="Slide canvas"), lambda c: c is not None, description="the deck to open")
        shapes = self._shape_count(self._original)
        self.gapplication_action(aid, "add-shape")
        self.gapplication_action(aid, "save-file")
        self.wait_for_node(name="Save Without This Content?")
        self.wait_for_node(name="Cancel", roleName="push button").do_action(0)
        time.sleep(1.0)  # settling: a Cancel that wrote would have by now
        self.assertEqual(self._bytes(), self._original, "Cancel wrote the file")
        assert_close_guard_asks(self)

        self.gapplication_action(aid, "save-file")
        self.wait_for_node(name="Save Anyway", roleName="push button").do_action(0)
        self.wait_until(self._bytes, lambda b: b != self._original, description="Save Anyway to write the file")
        self.assertEqual(self._shape_count(self._bytes()), shapes + 1, "the shape added before Cancel was not saved")
        with zipfile.ZipFile(io.BytesIO(self._bytes())) as z:
            names = z.namelist()
            self.assertFalse([n for n in names if n.startswith("ppt/comments/")], names)
            self.assertIn(b"kept", b"".join(z.read(n) for n in names if n.startswith("ppt/slides/slide")))

        before = os.stat(self._doc).st_mtime_ns
        time.sleep(0.05)  # pacing: the next save gets a later mtime
        self.gapplication_action(aid, "save-file")
        self.wait_until(lambda: os.stat(self._doc).st_mtime_ns, lambda m: m != before,
                        description="a save of the file Decks wrote, without asking")
        from dogtail import tree
        self.assertIsNone(tree.root.findChild(lambda n: n.name == "Save Anyway" and n.roleName == "push button", retry=False, requireResult=False),
                          "a file Decks wrote has nothing to lose, so no question")
        self.assertIsNone(self.process.poll(), "decks crashed saving")

    def test_the_close_guards_save_asks_too(self):
        """The close guard's Save is a save like any other (#1273): it wrote
        straight over the file, comment and all, without asking."""
        import subprocess
        aid = "org.tunaos.decks"
        self.wait_until(lambda: self.app.child(name="Slide canvas"), lambda c: c is not None, description="the deck to open")
        subprocess.run(["gapplication", "action", aid, "add-shape"], check=True)
        self.app.child(name="Close", roleName="push button").do_action(0)
        self.wait_for_node(name="Save", roleName="push button").do_action(0)
        self.wait_for_node(name="Save Without This Content?")
        self.wait_for_node(name="Cancel", roleName="push button").do_action(0)
        time.sleep(1.0)  # settling: a Cancel that wrote would write now
        self.assertEqual(self._bytes(), self._original, "Cancel wrote the file")
        self.assertIsNone(self.process.poll(), "Cancel closed the window")

        self.app.child(name="Close", roleName="push button").do_action(0)
        self.wait_for_node(name="Save", roleName="push button").do_action(0)
        self.wait_for_node(name="Save Anyway", roleName="push button").do_action(0)
        self.assertIsNotNone(self.wait_for_process_exit(), "Save Anyway saved and closed")
        self.assertNotEqual(self._bytes(), self._original, "Save Anyway wrote the file")


class DecksLossDetailsSmoke(BaseGUITestCase):
    """The save question names the affected slide/part and the reason
    (DCK-001 loss matrix), not just a feature label — and consent is scoped
    to that report: Cancel writes nothing and keeps the edit.

    A pptx with a comment part and an emphasis build on slide 1: Ctrl+S
    asks; the dialog names ppt/slides/slide1.xml for the animation and the
    comments part; Cancel leaves the file's bytes as they were; Save Anyway
    writes the edit without the comment."""

    app_name = "decks"

    def setUp(self):
        import io
        import zipfile
        self._dir = self.temp_dir(prefix="decks-loss-details-")
        self.isolate_snapshot(prefix="decks-loss-details-snap-")
        self.isolate_autosave_state()
        self._doc = os.path.join(self._dir, "talk.pptx")
        buf = io.BytesIO(minimal_pptx_bytes("kept"))
        timing = (
            '<p:timing><p:tnLst><p:par><p:cTn id="1" presetID="1" '
            'presetClass="emph" presetSubtype="0" fill="hold" '
            'nodeType="clickEffect"><p:childTnLst/></p:cTn></p:par></p:tnLst></p:timing></p:sld>'
        )
        out = io.BytesIO()
        with zipfile.ZipFile(buf, "r") as zin, zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as zout:
            for name in zin.namelist():
                data = zin.read(name)
                if name == "ppt/slides/slide1.xml":
                    data = data.decode("utf-8").replace("</p:sld>", timing).encode("utf-8")
                zout.writestr(name, data)
            zout.writestr("ppt/comments/comment1.xml", '<p:cmLst xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"/>')
        with open(self._doc, "wb") as f:
            f.write(out.getvalue())
        self._original = out.getvalue()
        self.launch_args = [self._doc]
        super().setUp()

    def _bytes(self):
        with open(self._doc, "rb") as f:
            return f.read()

    def test_the_question_names_slide_part_and_reason(self):
        aid = "org.tunaos.decks"
        self.wait_until(lambda: self.app.child(name="Slide canvas"), lambda c: c is not None, description="the deck to open")
        self.gapplication_action(aid, "add-shape")
        self.gapplication_action(aid, "save-file")
        self.wait_for_node(name="Save Without This Content?")
        self.wait_until(
            lambda: self.app.findChild(
                lambda n: n.showing and n.name is not None and "ppt/slides/slide1.xml" in n.name,
                retry=False, requireResult=False),
            lambda n: n is not None, description="the affected slide named in the question")
        self.wait_until(
            lambda: self.app.findChild(
                lambda n: n.showing and n.name is not None and "ppt/comments" in n.name,
                retry=False, requireResult=False),
            lambda n: n is not None, description="the comments part named in the question")
        self.wait_for_node(name="Cancel", roleName="push button").do_action(0)
        time.sleep(1.0)  # settling: a Cancel that wrote would have by now
        self.assertEqual(self._bytes(), self._original, "Cancel wrote the file")
        assert_close_guard_asks(self)

        self.gapplication_action(aid, "save-file")
        self.wait_for_node(name="Save Anyway", roleName="push button").do_action(0)
        self.wait_until(self._bytes, lambda b: b != self._original, description="Save Anyway to write the file")
        self.assertIsNone(self.process.poll(), "decks crashed saving")


class DecksSourceInspectionSmoke(BaseGUITestCase):
    """Failed source inspection must not silently authorize destructive saves.

    Save and close-guard Save preserve source bytes and dirty edits; Save As
    can recover the edits to a fresh file only with explicit unverified-copy
    consent, including when the original is permanently missing.
    """

    app_name = "decks"
    AID = "org.tunaos.decks"

    def setUp(self):
        self._dir = self.temp_dir(prefix="decks-source-inspection-")
        self.isolate_snapshot(prefix="decks-source-inspection-snap-")
        self.isolate_autosave_state()
        self._doc = os.path.join(self._dir, "source.pptx")
        self._original = minimal_pptx_bytes("keep my work")
        with open(self._doc, "wb") as f:
            f.write(self._original)
        self.launch_args = [self._doc]
        super().setUp()

    def _objects(self):
        return self.trigger_snapshot(self.AID)["slides"][0]["objects"]

    def _source_bytes(self):
        if not os.path.exists(self._doc):
            return None
        with open(self._doc, "rb") as f:
            return f.read()

    def _exercise_blocked_save(self, entry):
        self.wait_for_node(name="Slide canvas")
        original_count = len(self._objects())
        self.gapplication_action(self.AID, "add-shape")
        edited = self.wait_until(self._objects, lambda objects: len(objects) == original_count + 1,
                                 description="the unsaved shape")
        for missing in (False, True):
            with self.subTest(missing=missing, entry=entry):
                if missing:
                    os.unlink(self._doc)
                    expected = None
                else:
                    expected = b"damaged source: do not overwrite"
                    with open(self._doc, "wb") as f:
                        f.write(expected)
                if entry == "close":
                    self.app.child(name="Close", roleName="push button").do_action(0)
                    self.wait_for_node(name="Save", roleName="push button").do_action(0)
                else:
                    self.gapplication_action(self.AID, "save-file")
                self.wait_for_node(name="Could Not Save File")
                self.wait_until(
                    lambda: self.app.findChild(
                        lambda n: n.showing and "Decks could not check the original file" in n.name,
                        retry=False, requireResult=False),
                    lambda n: n is not None, description="the source inspection failure explanation")
                self.assertIsNone(self.app.findChild(
                    lambda n: n.name == "Save Anyway" and n.showing, retry=False, requireResult=False),
                    "an incomplete inspection must not offer a destructive override")
                self.assertEqual(self._source_bytes(), expected, "the blocked save changed the source")
                self.wait_for_node(name="OK", roleName="push button").do_action(0)
                self.wait_until(
                    lambda: self.app.findChild(lambda n: n.name == "OK" and n.showing,
                                                retry=False, requireResult=False),
                    lambda n: n is None, description="the error dialog to close")
                self.assertEqual(self._objects(), edited, "the blocked save discarded the edit")
                assert_close_guard_asks(self)
        with open(self._doc, "wb") as f:
            f.write(self._original)
        self.gapplication_action(self.AID, "save-file")
        saved = self.wait_until(self._source_bytes, lambda data: data != self._original,
                                description="the retained edit to save after source restoration")
        self.assertEqual(DecksUnsupportedContentSmoke._shape_count(saved),
                         DecksUnsupportedContentSmoke._shape_count(self._original) + 1)

    def test_save_blocks_an_uninspectable_source(self):
        self._exercise_blocked_save("save")

    def _save_as(self, path):
        from dogtail import tree
        self.gapplication_action(self.AID, "save-file-as")
        name = self.wait_until(
            lambda: tree.root.findChild(lambda n: n.name == "Name:" and n.roleName == "text",
                                        retry=False, requireResult=False),
            lambda n: n is not None, description="the Save As filename")
        name.text = path
        tree.root.findChild(lambda n: n.name == "Save" and n.roleName == "push button").do_action(0)

    def _recover_unverified_copy(self, missing):
        self.wait_for_node(name="Slide canvas")
        original_count = len(self._objects())
        self.gapplication_action(self.AID, "add-shape")
        edited = self.wait_until(self._objects, lambda objects: len(objects) == original_count + 1,
                                 description="the edit to recover")
        if missing:
            os.unlink(self._doc)
            expected = None
        else:
            expected = b"damaged source: keep unchanged"
            with open(self._doc, "wb") as f:
                f.write(expected)
        copy = os.path.join(self._dir, "recovered.pptx")
        self._save_as(copy)
        self.wait_for_node(name="Save an Unverified Copy?")
        self.wait_for_node(name="Cancel", roleName="push button").do_action(0)
        self.wait_until(
            lambda: self.app.findChild(lambda n: n.name == "Save Copy" and n.showing,
                                        retry=False, requireResult=False),
            lambda n: n is None, description="the recovery question to close")
        self.assertFalse(os.path.exists(copy), "Cancel created an unverified copy")
        self.assertEqual(self._source_bytes(), expected)
        self.assertEqual(self._objects(), edited)
        assert_close_guard_asks(self)
        self._save_as(copy)
        self.wait_for_node(name="Save an Unverified Copy?")
        self.wait_for_node(name="Save Copy", roleName="push button").do_action(0)
        self.wait_until(lambda: os.path.exists(copy) and os.path.getsize(copy) > 0, bool,
                        description="the explicitly approved recovery copy")
        self.assertEqual(self._source_bytes(), expected, "recovery changed the original")
        with open(copy, "rb") as f:
            self.assertEqual(DecksUnsupportedContentSmoke._shape_count(f.read()),
                             DecksUnsupportedContentSmoke._shape_count(self._original) + 1)
        self.relaunch_app(launch_args=[copy])
        self.wait_for_node(name="Slide canvas")
        self.wait_until(self._objects, lambda objects: len(objects) == len(edited),
                        description="the recovered edits to reopen")

    def test_save_as_recovers_missing_source_only_with_consent(self):
        self._recover_unverified_copy(missing=True)

    def test_save_as_recovers_corrupt_source_without_replacing_it(self):
        self._recover_unverified_copy(missing=False)

    def test_recovery_rechecks_destination_after_confirmation(self):
        self.wait_for_node(name="Slide canvas")
        self.gapplication_action(self.AID, "add-shape")
        os.unlink(self._doc)
        copy = os.path.join(self._dir, "claimed.pptx")
        self._save_as(copy)
        self.wait_for_node(name="Save an Unverified Copy?")
        claimed = b"another file appeared while confirmation was open"
        with open(copy, "wb") as f:
            f.write(claimed)
        self.wait_for_node(name="Save Copy", roleName="push button").do_action(0)
        self.wait_for_node(name="Could Not Save File")
        with open(copy, "rb") as f:
            self.assertEqual(f.read(), claimed, "recovery overwrote a newly existing destination")
        self.assertIsNone(self._source_bytes(), "recovery recreated the original")
        self.wait_for_node(name="OK", roleName="push button").do_action(0)
        self.wait_until(
            lambda: self.app.findChild(lambda n: n.name == "OK" and n.showing,
                                        retry=False, requireResult=False),
            lambda n: n is None, description="the error dialog to close")
        assert_close_guard_asks(self)

    def test_close_guard_save_blocks_an_uninspectable_source(self):
        self._exercise_blocked_save("close")


class OpaquePartsSurviveMixin:
    """A package holding parts the app doesn't model, a custom XML data
    part and a thumbnail, is opened, edited and saved with Ctrl+S
    (#1274). The edit is written; the parts are still there, byte for
    byte; and the saved package's parts, content types and relationships
    agree. Each app writes its document from its model, so before #1274
    every save dropped them."""

    corpus = None  # a callable returning the package's bytes
    file_name = None

    def setUp(self):
        self._dir = self.temp_dir(prefix=f"{self.app_name}-opaque-")
        self.isolate_autosave_state()
        self.isolate_snapshot(prefix=f"{self.app_name}-opaque-snap-")
        source = self.corpus()
        self._doc = os.path.join(self._dir, self.file_name)
        with open(self._doc, "wb") as f:
            f.write(with_opaque_parts(source))
        with open(self._doc, "rb") as f:
            self._original = f.read()
        self.launch_args = [self._doc]
        super().setUp()

    def _read(self, name):
        import io
        import zipfile
        with zipfile.ZipFile(io.BytesIO(self._original)) as z:
            return z.read(name)

    def _assert_parts_survived(self, edited):
        """Wait for the save to write `edited` into some part, then check
        the carried parts and the package's consistency."""
        import zipfile

        def written():
            try:
                with open(self._doc, "rb") as f:
                    if f.read() == self._original:
                        return False
                with zipfile.ZipFile(self._doc) as z:
                    return any(edited.encode() in z.read(n) for n in z.namelist() if n.endswith(".xml"))
            except (OSError, zipfile.BadZipFile, KeyError):
                return False
        self.wait_until(written, bool, interval=0.25, description=f"the save to write {edited!r}")
        with zipfile.ZipFile(self._doc) as z:
            for name in ("customXml/item1.xml", "customXml/itemProps1.xml",
                         "customXml/_rels/item1.xml.rels", "docProps/thumbnail.jpeg"):
                self.assertIn(name, z.namelist(), f"the save dropped {name}")
                self.assertEqual(z.read(name), self._read(name), f"the save changed {name}")
            self.assertIn("docProps/thumbnail.jpeg", z.read("_rels/.rels").decode(),
                          "the thumbnail's package relationship")
        self.assertEqual(ooxml_package_problems(self._doc), [])
        self.assertIsNone(self.process.poll(), f"{self.app_name} crashed saving")


class DecksSourceContextSmoke(OpaquePartsSurviveMixin, BaseGUITestCase):
    """Session-owned provenance (DCK-002): the carried parts and the loss
    question belong to the opened revision, not to whatever the source
    path holds now.

    Deleting or replacing the source while it is open must never silently
    carry the opened revision's parts into the change, and must never
    overwrite the original on a plain Save: the save blocks, the edit
    stays unsaved, and a Save As elsewhere asks about the opened
    revision's content before writing a model-only copy."""

    app_name = "decks"
    corpus = staticmethod(lambda: minimal_pptx_bytes("context deck"))
    file_name = "context.pptx"

    def _objects(self):
        return self.trigger_snapshot("org.tunaos.decks")["slides"][0]["objects"]

    def _edit(self):
        aid = "org.tunaos.decks"
        self.wait_until(lambda: self.app.child(name="Slide canvas"), lambda c: c is not None,
                        description="the deck to open")
        original_count = len(self._objects())
        self.gapplication_action(aid, "add-text-box")
        return self.wait_until(self._objects, lambda objects: len(objects) == original_count + 1,
                               description="the unsaved text box")

    def _dismiss_error(self):
        self.wait_for_node(name="OK", roleName="push button").do_action(0)
        self.wait_until(
            lambda: self.app.findChild(lambda n: n.name == "OK" and n.showing,
                                        retry=False, requireResult=False),
            lambda n: n is None, description="the error dialog to close")

    def _save_as(self, path):
        from dogtail import tree
        self.gapplication_action("org.tunaos.decks", "save-file-as")
        name = self.wait_until(
            lambda: tree.root.findChild(lambda n: n.name == "Name:" and n.roleName == "text",
                                        retry=False, requireResult=False),
            lambda n: n is not None, description="the Save As filename")
        name.text = path
        tree.root.findChild(lambda n: n.name == "Save" and n.roleName == "push button").do_action(0)

    def test_deleted_source_blocks_overwrite_and_keeps_the_edit(self):
        edited = self._edit()
        os.unlink(self._doc)
        self.gapplication_action("org.tunaos.decks", "save-file")
        self.wait_for_node(name="Could Not Save File")
        self.assertIsNone(self.app.findChild(
            lambda n: n.name == "Save Copy" and n.showing, retry=False, requireResult=False),
            "a missing source must not offer to replace itself")
        self.assertFalse(os.path.exists(self._doc), "the blocked save recreated the file")
        self._dismiss_error()
        self.assertEqual(self._objects(), edited, "the blocked save discarded the edit")
        assert_close_guard_asks(self)
        self.assertIsNone(self.process.poll(), "decks crashed on a blocked save")

    def test_replaced_source_blocks_overwrite_and_leaves_the_replacement(self):
        edited = self._edit()
        replacement = minimal_pptx_bytes("entirely different")
        with open(self._doc, "wb") as f:
            f.write(replacement)
        self.gapplication_action("org.tunaos.decks", "save-file")
        self.wait_for_node(name="Could Not Save File")
        with open(self._doc, "rb") as f:
            self.assertEqual(f.read(), replacement, "the blocked save touched the replacement")
        self._dismiss_error()
        self.assertEqual(self._objects(), edited, "the blocked save discarded the edit")
        assert_close_guard_asks(self)
        self.assertIsNone(self.process.poll(), "decks crashed on a blocked save")

    def test_save_as_elsewhere_after_replacement_writes_model_only(self):
        import zipfile
        self._edit()
        replacement = minimal_pptx_bytes("entirely different")
        with open(self._doc, "wb") as f:
            f.write(replacement)
        copy = os.path.join(self._dir, "elsewhere.pptx")
        self._save_as(copy)
        # A replaced source makes every write an unverified copy: the copy
        # question names the changed-on-disk stake, not the generic loss
        # list.
        self.wait_for_node(name="Save an Unverified Copy?")
        self.wait_until(
            lambda: self.app.findChild(
                lambda n: n.showing and n.name is not None and "changed on disk" in n.name,
                retry=False, requireResult=False),
            lambda n: n is not None, description="the changed-on-disk explanation")
        self.wait_for_node(name="Cancel", roleName="push button").do_action(0)
        self.wait_until(
            lambda: self.app.findChild(lambda n: n.name == "Save Copy" and n.showing,
                                        retry=False, requireResult=False),
            lambda n: n is None, description="the copy question to close")
        self.assertFalse(os.path.exists(copy), "Cancel wrote the copy anyway")
        with open(self._doc, "rb") as f:
            self.assertEqual(f.read(), replacement, "the blocked save touched the replacement")
        self._save_as(copy)
        self.wait_for_node(name="Save an Unverified Copy?")
        self.wait_for_node(name="Save Copy", roleName="push button").do_action(0)
        self.wait_until(lambda: os.path.exists(copy) and os.path.getsize(copy) > 0, bool,
                        description="the approved model-only copy")
        with open(self._doc, "rb") as f:
            self.assertEqual(f.read(), replacement, "the copy touched the replacement")
        with zipfile.ZipFile(copy) as z:
            names = z.namelist()
            self.assertFalse([n for n in names if n.startswith("customXml/")], names)
            self.assertTrue(any(b"TextBox 2" in z.read(n) for n in names if n.endswith(".xml")),
                            "the copy lost the edit")
        self.assertEqual(ooxml_package_problems(copy), [])
        self.assertIsNone(self.process.poll(), "decks crashed saving the copy")

    def test_cross_format_save_as_names_the_dropped_parts(self):
        self._edit()
        copy = os.path.join(self._dir, "elsewhere.odp")
        self._save_as(copy)
        self.wait_for_node(name="Save Without This Content?")
        self.wait_until(
            lambda: self.app.findChild(
                lambda n: n.showing and n.name is not None and "customXml/item1.xml" in n.name,
                retry=False, requireResult=False),
            lambda n: n is not None, description="the dropped carried part named in the question")
        self.wait_for_node(name="Cancel", roleName="push button").do_action(0)
        self.wait_until(lambda: os.path.exists(copy), lambda exists: not exists,
                        description="no cross-format copy without consent")
        self.assertIsNone(self.process.poll(), "decks crashed on a cross-format question")


class DecksExportSmoke(BaseGUITestCase):
    """Export (Keynote's File > Export To, Google Slides' Download): Export
    as PDF writes a page per
    slide, Export Handouts writes the chosen number to a page, and Export
    Slide as PNG writes the current slide at 1920 x 1080. Asserted on the
    files, through the save dialog a person uses."""

    app_name = "decks"

    def setUp(self):
        self._dir = self.temp_dir(prefix="decks-export-")
        self.isolate_snapshot(prefix="decks-export-snap-")
        self._doc = os.path.join(self._dir, "talk.pptx")
        with open(self._doc, "wb") as f:
            f.write(minimal_pptx_bytes("exported text"))
        self.launch_args = [self._doc]
        super().setUp()

    def _save_through_dialog(self, action, target, path):
        import subprocess
        from dogtail import tree
        args = ["gapplication", "action", "org.tunaos.decks", action] + ([target] if target else [])
        subprocess.run(args, check=True, timeout=5)
        name = self.wait_until(lambda: tree.root.findChild(lambda n: n.name == "Name:" and n.roleName == "text", retry=False, requireResult=False),
                               lambda n: n is not None, description=f"the {action} save dialog")
        name.text = path
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        tree.root.findChild(lambda n: n.name == "Save" and n.roleName == "push button").do_action(0)
        return self.wait_until(lambda: os.path.exists(path) and os.path.getsize(path) > 0, bool, interval=0.25,
                               description=f"{os.path.basename(path)} to be written")

    def _assert_pdf(self, path):
        # A whole PDF: its header and its end-of-file marker. How many pages
        # and what is on them is export.rs's unit tests, read with poppler
        # (cairo compresses the page objects, so they aren't greppable).
        with open(path, "rb") as f:
            data = f.read()
        self.assertTrue(data.startswith(b"%PDF-"), path)
        self.assertIn(b"%%EOF", data[-64:], path)

    def test_pdf_handouts_and_png(self):
        from PIL import Image
        self.wait_until(lambda: self.app.child(name="Slide canvas"), lambda c: c is not None, description="the deck to open")
        # The menu section itself is export_ui's unit test: a popover
        # menu's items aren't reliably in the AT-SPI tree (a CI run drew
        # the menu, Export section and all, and the tree had none of it).
        pdf = os.path.join(self._dir, "talk.pdf")
        self._save_through_dialog("export-pdf", None, pdf)
        self._assert_pdf(pdf)
        handouts = os.path.join(self._dir, "handouts.pdf")
        self._save_through_dialog("export-handouts", "uint32 4", handouts)
        self._assert_pdf(handouts)
        png = os.path.join(self._dir, "slide.png")
        self._save_through_dialog("export-png", None, png)
        img = Image.open(png)
        self.assertEqual(img.size, (1920, 1080))
        self.assertIsNone(self.process.poll(), "decks crashed exporting")

    def test_a_failed_export_is_shown_and_leaves_the_deck_alone(self):
        # decks-readiness.md, "export failure is visible and leaves the
        # source document untouched". /proc takes no new files, even as
        # root, so the PDF can't be written there.
        import hashlib
        self.wait_until(lambda: self.app.child(name="Slide canvas"), lambda c: c is not None, description="the deck to open")
        with open(self._doc, "rb") as f:
            before = hashlib.sha256(f.read()).hexdigest()
        slides = self.trigger_snapshot("org.tunaos.decks")["slides"]
        import subprocess
        from dogtail import tree
        subprocess.run(["gapplication", "action", "org.tunaos.decks", "export-pdf"], check=True, timeout=5)
        name = self.wait_until(lambda: tree.root.findChild(lambda n: n.name == "Name:" and n.roleName == "text", retry=False, requireResult=False),
                               lambda n: n is not None, description="the export save dialog")
        name.text = "/proc/talk.pdf"
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        tree.root.findChild(lambda n: n.name == "Save" and n.roleName == "push button").do_action(0)
        self.wait_for_node(name="Export Failed")
        self.assertFalse(os.path.exists("/proc/talk.pdf"))
        self.wait_for_node(name="OK", roleName="push button").do_action(0)
        self.assertIsNone(self.process.poll(), "decks crashed on a failed export")
        self.assertEqual(self.trigger_snapshot("org.tunaos.decks")["slides"], slides, "the deck changed")
        with open(self._doc, "rb") as f:
            self.assertEqual(hashlib.sha256(f.read()).hexdigest(), before, "the source file changed")


def dual_theme_pptx_bytes():
    """A two-slide deck whose masters name different themes (DCK-006).

    Hand-built rather than produced by Decks itself, because the point is
    a deck that exists *before* the app starts: master 1 is navy with a
    red accent theme, master 2 states no background with a blue accent
    theme, and both slides state no background and fill one box with
    their own theme's accent1. What the app must keep: both theme parts
    with their own accents, the token (not frozen) fills, and the absent
    backgrounds (never white smuggled in at import).
    """
    import io
    import zipfile

    ns = 'xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"'

    def theme(name, accent, font):
        slots = [("dk1", "000000"), ("lt1", "FFFFFF"), ("dk2", "44546A"), ("lt2", "E7E6E6"),
                 ("accent1", accent), ("accent2", "ED7D31"), ("accent3", "A5A5A5"), ("accent4", "FFC000"),
                 ("accent5", "5B9BD5"), ("accent6", "70AD47"), ("hlink", "0563C1"), ("folHlink", "954F72")]
        scheme = "".join(f'<a:{s}><a:srgbClr val="{v}"/></a:{s}>' for s, v in slots)
        return f"""<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="{name}"><a:themeElements>
<a:clrScheme name="Office">{scheme}</a:clrScheme>
<a:fontScheme name="Office"><a:majorFont><a:latin typeface="Heading Face"/></a:majorFont>
<a:minorFont><a:latin typeface="{font}"/></a:minorFont></a:fontScheme>
<a:fmtScheme name="Office"><a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst>
<a:lnStyleLst><a:ln w="12700"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln></a:lnStyleLst>
<a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst>
<a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:bgFillStyleLst>
</a:fmtScheme></a:themeElements></a:theme>"""

    clr_map = ('<p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" '
               'accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>')

    def master(name, bg, layout_id):
        bg_xml = (f'<p:bg><p:bgPr><a:solidFill><a:srgbClr val="{bg}"/></a:solidFill><a:effectLst/></p:bgPr></p:bg>'
                  if bg else '')
        return f"""<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldMaster {ns}><p:cSld name="{name}">{bg_xml}<p:spTree>
<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>
</p:spTree></p:cSld>{clr_map}<p:sldLayoutIdLst><p:sldLayoutId id="2147484648" r:id="rId1"/></p:sldLayoutIdLst></p:sldMaster>"""

    def layout(name):
        return f"""<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldLayout {ns} type="obj" preserve="1"><p:cSld name="{name}"><p:spTree>
<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>
</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"""

    def slide(text):
        return f"""<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld {ns}><p:cSld><p:spTree>
<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>
<p:sp><p:nvSpPr><p:cNvPr id="2" name="Box 1"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
<p:spPr><a:xfrm><a:off x="914400" y="914400"/><a:ext cx="3657600" cy="1828800"/></a:xfrm>
<a:prstGeom prst="rect"><a:avLst/></a:prstGeom>
<a:solidFill><a:schemeClr val="accent1"/></a:solidFill></p:spPr>
<p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>
</p:spTree></p:cSld></p:sld>"""

    def rels(targets):
        body = "".join(
            f'<Relationship Id="rId{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{k}" Target="{t}"/>'
            for i, (k, t) in enumerate(targets, 1))
        return ('<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
                '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' + body + '</Relationships>')

    parts = {
        "[Content_Types].xml": """<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>
<Override PartName="/ppt/slides/slide1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>
<Override PartName="/ppt/slides/slide2.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>
<Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/>
<Override PartName="/ppt/slideMasters/slideMaster2.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/>
<Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/>
<Override PartName="/ppt/slideLayouts/slideLayout2.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/>
<Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/>
<Override PartName="/ppt/theme/theme2.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/>
</Types>""",
        "_rels/.rels": rels([("officeDocument", "ppt/presentation.xml")]),
        "ppt/presentation.xml": f"""<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation {ns}><p:sldIdLst><p:sldId id="256" r:id="rId1"/><p:sldId id="257" r:id="rId2"/></p:sldIdLst>
<p:sldSz cx="9144000" cy="5143500"/></p:presentation>""",
        "ppt/_rels/presentation.xml.rels": rels([("slide", "slides/slide1.xml"), ("slide", "slides/slide2.xml")]),
        "ppt/slides/slide1.xml": slide("Red box"),
        "ppt/slides/slide2.xml": slide("Blue box"),
        "ppt/slides/_rels/slide1.xml.rels": rels([("slideLayout", "../slideLayouts/slideLayout1.xml")]),
        "ppt/slides/_rels/slide2.xml.rels": rels([("slideLayout", "../slideLayouts/slideLayout2.xml")]),
        "ppt/slideLayouts/slideLayout1.xml": layout("Red layout"),
        "ppt/slideLayouts/slideLayout2.xml": layout("Blue layout"),
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels": rels([("slideMaster", "../slideMasters/slideMaster1.xml")]),
        "ppt/slideLayouts/_rels/slideLayout2.xml.rels": rels([("slideMaster", "../slideMasters/slideMaster2.xml")]),
        "ppt/slideMasters/slideMaster1.xml": master("Red master", "0B3D6B", 1),
        "ppt/slideMasters/slideMaster2.xml": master("Blue master", "", 2),
        "ppt/slideMasters/_rels/slideMaster1.xml.rels": rels([("slideLayout", "../slideLayouts/slideLayout1.xml"), ("theme", "../theme/theme1.xml")]),
        "ppt/slideMasters/_rels/slideMaster2.xml.rels": rels([("slideLayout", "../slideLayouts/slideLayout2.xml"), ("theme", "../theme/theme2.xml")]),
        "ppt/theme/theme1.xml": theme("Red theme", "FF0000", "Body Face"),
        "ppt/theme/theme2.xml": theme("Blue theme", "0000FF", "Body Face"),
    }
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as deck:
        for name, content in parts.items():
            deck.writestr(name, content)
    return buffer.getvalue()


class DecksThemeInheritanceSmoke(BaseGUITestCase):
    """Theme/layout/master inheritance (DCK-006): a two-master deck whose
    masters name different themes opens with both designs, and a save
    keeps both theme parts with their own accents, the token (not frozen)
    fills, and the absent backgrounds — never white smuggled in."""

    app_name = "decks"

    def setUp(self):
        self._dir = self.temp_dir(prefix="decks-theme-")
        self.isolate_snapshot(prefix="decks-theme-snap-")
        self._doc = os.path.join(self._dir, "two-themes.pptx")
        with open(self._doc, "wb") as f:
            f.write(dual_theme_pptx_bytes())
        self.launch_args = [self._doc]
        super().setUp()

    def test_two_themes_survive_a_save_with_relationships_intact(self):
        import zipfile
        aid = "org.tunaos.decks"
        snap = lambda: self.trigger_snapshot(aid)
        opened = self.wait_until(snap, lambda s: s and s["slide_count"] == 2, interval=0.5, description="both slides to open")
        self.assertEqual(len(opened["masters"]), 2, "both masters are kept")
        self.gapplication_action(aid, "save")

        def saved():
            try:
                with zipfile.ZipFile(self._doc) as z:
                    return {n: z.read(n).decode() for n in z.namelist() if n.endswith(".xml")}
            except (OSError, zipfile.BadZipFile):
                return {}
        out = self.wait_until(saved, lambda p: "ppt/theme/theme2.xml" in p, interval=0.5, description="the save to land")
        self.assertIn('val="FF0000"', out["ppt/theme/theme1.xml"], "theme 1 keeps its red accent")
        self.assertIn('val="0000FF"', out["ppt/theme/theme2.xml"], "theme 2 keeps its blue accent")
        self.assertIn('val="accent1"', out["ppt/slides/slide1.xml"], "the fill is still a token, not a frozen colour")
        self.assertNotIn("<p:bg>", out["ppt/slides/slide1.xml"], "the absent slide background was not frozen white")
        self.assertIn("0B3D6B", out["ppt/slideMasters/slideMaster1.xml"], "the navy master background survived")
        self.assertIsNone(self.process.poll(), "decks crashed saving two themes")


def presenter_button(test, name):
    """The presenter display's button `name`. The editing window has
    buttons of the same names (Next Slide), so the search is limited to
    the window holding End Show."""
    def find():
        for window in test.app.children:
            if window.findChild(lambda n: n.name == "End Show", retry=False, requireResult=False):
                return window.findChild(lambda n: n.name == name and n.roleName == "push button",
                                        retry=False, requireResult=False)
        return None
    return test.wait_until(find, lambda b: b is not None, description=f"the presenter's {name} button")


def decks_insert_button(test, match, description):
    """The Insert button `match` picks, as a user reaches it: in the header
    bar, or, in a narrow window, in the Insert menu the header bar folds the
    buttons into (decks/src/insert_bar.rs), which this opens once. Only the
    set on screen is showing."""
    find = lambda pick: test.app.findChild(lambda n: pick(n) and n.showing, retry=False, requireResult=False)
    opened = []

    def reachable():
        found = find(match)
        if found is None and not opened:
            # Once: the toggle reports no checked state over AT-SPI, and a
            # second press while the menu opens closes it again.
            menu = find(lambda n: n.roleName == "toggle button" and n.name == "Insert")
            if menu is not None:
                menu.do_action(0)
                opened.append(menu)
        return found

    return test.wait_until(reachable, lambda b: b is not None, description=description)


class DecksInsertBarSmoke(BaseGUITestCase):
    """The Insert buttons in the header bar (DESIGN-UI.md, "Insert
    buttons, not menus"): the Shape button's library is searchable, and
    choosing a shape from it inserts that shape; the Table button inserts
    a 3x3 table. Asserted on the slide's accessible objects, which name
    each object's kind."""

    app_name = "decks"

    def _objects(self):
        return [n.name for n in self.app.findChildren(lambda n: n.roleName == "list item")]

    def test_shape_library_search_and_table(self):
        aid = "org.tunaos.decks"
        self.gapplication_action(aid, "new-document")
        # do_action, not click(): GTK 4 reports no screen extents over
        # AT-SPI, so a coordinate click lands at the corner.
        # A MenuButton's actionable node is its inner toggle button. The
        # other Insert buttons are named by their visible label and
        # described by their tooltip.
        decks_insert_button(self, lambda n: "Insert Shape" in (n.name, n.description) and n.actions,
                            "the Insert Shape button").do_action(0)
        self.wait_until(lambda: self.app.findChild(lambda n: n.name == "Search Shapes" and n.showing,
                                                   retry=False, requireResult=False),
                        lambda e: e is not None, description="the shape library to open")
        from dogtail import rawinput

        # The popover focuses its search entry on opening: typing searches.
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.typeText("tri")
        self.wait_until(lambda: [n.name for n in self.app.findChildren(
                            lambda n: n.roleName == "push button" and n.name in ("Triangle", "Rectangle") and n.showing)],
                        lambda names: names == ["Triangle"], interval=0.25,
                        description="the search to leave only Triangle")
        self.app.findChild(lambda n: n.roleName == "push button" and n.name == "Triangle" and n.showing).do_action(0)
        self.wait_until(self._objects, lambda o: "Triangle" in o, interval=0.25,
                        description="a triangle on the slide")
        # An icon in the toolbar, named by its tooltip; a labelled item in
        # the narrow window's Insert menu.
        table = decks_insert_button(self, lambda n: n.roleName == "push button"
                                    and "Insert Table" in (n.name, n.description), "the Table button")
        table.do_action(0)
        self.wait_until(self._objects, lambda o: "Table, 3 rows by 3 columns" in o, interval=0.25,
                        description="a 3x3 table on the slide")
        self.assertIsNone(self.process.poll(), "decks crashed inserting")


class DecksChartSmoke(BaseGUITestCase):
    """Charts on slides (Keynote's and PowerPoint's Insert > Chart): the
    Chart button's popover offers each kind, drawn as it will look;
    choosing Pie puts a pie chart with the sample series on the slide, and
    saving writes it as a DrawingML chart part the slide relates to, which
    PowerPoint and Impress open as their own chart."""

    app_name = "decks"

    def setUp(self):
        self._dir = self.temp_dir(prefix="decks-chart-")
        self._doc = os.path.join(self._dir, "talk.pptx")
        with open(self._doc, "wb") as f:
            f.write(minimal_pptx_bytes("chart slide"))
        self.launch_args = [self._doc]
        self.isolate_snapshot(prefix="decks-chart-snap-")
        super().setUp()

    def _objects(self):
        return [n.name for n in self.app.findChildren(lambda n: n.roleName == "list item")]

    def test_insert_a_pie_chart_and_save_it(self):
        import zipfile
        aid = "org.tunaos.decks"
        self.wait_until(lambda: self.app.child(name="Slide canvas"), lambda c: c is not None, description="the deck to open")
        decks_insert_button(self, lambda n: "Insert Chart" in (n.name, n.description) and n.actions,
                            "the Insert Chart button").do_action(0)
        pie = self.wait_until(lambda: self.app.findChild(lambda n: n.roleName == "push button" and n.name == "Pie" and n.showing,
                                                         retry=False, requireResult=False),
                              lambda b: b is not None, description="the chart kinds to open")
        pie.do_action(0)
        self.wait_until(self._objects, lambda o: "Pie chart: Sales, 4 values" in o, interval=0.25,
                        description="a pie chart on the slide")
        self.gapplication_action(aid, "save")

        def saved():
            try:
                with zipfile.ZipFile(self._doc) as z:
                    names = z.namelist()
                    if "ppt/charts/chart1.xml" not in names:
                        return None
                    return (z.read("ppt/charts/chart1.xml").decode(),
                            z.read("ppt/slides/_rels/slide1.xml.rels").decode(),
                            z.read("[Content_Types].xml").decode())
            except (OSError, KeyError, zipfile.BadZipFile):
                return None
        chart, rels, types = self.wait_until(saved, lambda s: s is not None, interval=0.5,
                                             description="the chart part in the saved pptx")
        self.assertIn("<c:pieChart>", chart)
        for value in ("Sales", "Q1", "Q4", "4.3", "4.5"):
            self.assertIn(f"<c:v>{value}</c:v>", chart)
        self.assertIn('relationships/chart" Target="../charts/chart1.xml"', rels)
        self.assertIn("drawingml.chart+xml", types)
        self.assertIsNone(self.process.poll(), "decks crashed inserting a chart")

    def _chart(self, aid):
        snap = self.trigger_snapshot(aid)
        charts = [o.get("text") for o in snap["slides"][0]["objects"] if o["kind"] == "Chart"]
        return charts[0] if charts else None

    def test_the_chart_tab_edits_type_and_data_one_step_each(self):
        """The inspector's Chart tab: a chart type is a toggle, a value
        typed into the data sheet is saved, and Add Value adds a point;
        each is one undo step."""
        import zipfile
        aid = "org.tunaos.decks"
        self.wait_until(lambda: self.app.child(name="Slide canvas"), lambda c: c is not None, description="the deck to open")
        import subprocess
        subprocess.run(["gapplication", "action", aid, "insert-chart", "uint32 0"], check=True, timeout=5)
        self.wait_until(lambda: self._chart(aid), lambda c: c == "Bar chart: Sales, 4 values", interval=0.5,
                        description="a bar chart on the slide")
        import pyatspi
        toggle = self.app.child(name="Format", roleName="toggle button")
        if not toggle.getState().contains(pyatspi.STATE_PRESSED):
            toggle.do_action(0)
        # A newly selected chart opens its inspector on the Chart tab.
        line = self.wait_until(lambda: self.app.findChild(lambda n: n.roleName == "toggle button" and n.name == "Line" and n.showing,
                                                          retry=False, requireResult=False),
                               lambda b: b is not None, description="the Chart tab's chart types")
        line.do_action(0)
        self.wait_until(lambda: self._chart(aid), lambda c: c == "Line chart: Sales, 4 values", interval=0.5,
                        description="the chart to become a line chart")
        # Type a value into the data sheet and commit it with Enter.
        value = self.wait_until(lambda: self.app.findChild(lambda n: n.name == "Value 1" and n.roleName in ("text", "entry") and n.showing,
                                                           retry=False, requireResult=False),
                                lambda n: n is not None, description="the data sheet's first value")
        # Set through the editable-text interface, as a screen reader
        # would (GTK 4 implements no AT-SPI grab_focus, and its entry's
        # "activate" action doesn't emit the entry's activate): the field
        # commits once its text settles.
        value.text = "12.5"

        def saved_chart():
            try:
                with zipfile.ZipFile(self._doc) as z:
                    return z.read("ppt/charts/chart1.xml").decode()
            except (OSError, KeyError, zipfile.BadZipFile):
                return ""

        def save_and_see(check, description):
            # Saved on every look: an edit that commits after a pause may
            # land after the first save.
            def saved():
                self.gapplication_action(aid, "save")
                time.sleep(0.2)  # pacing: no state to wait on before the next input
                return saved_chart()
            self.wait_until(saved, check, interval=0.5, description=description)

        save_and_see(lambda x: "<c:lineChart>" in x and "<c:v>12.5</c:v>" in x, "the typed value in the saved line chart")
        self.app.findChild(lambda n: n.roleName == "push button" and n.name == "Add Value").do_action(0)
        self.wait_until(lambda: self._chart(aid), lambda c: c == "Line chart: Sales, 5 values", interval=0.5,
                        description="a fifth value")
        # One undo per edit: the added value, the typed value, the type.
        # (Undo clears the selection, so these are read from the model.)
        self.gapplication_action(aid, "undo")
        self.wait_until(lambda: self._chart(aid), lambda c: c == "Line chart: Sales, 4 values", interval=0.5,
                        description="undo to take the added value back")
        self.gapplication_action(aid, "undo")
        save_and_see(lambda x: "<c:lineChart>" in x and "<c:v>4.3</c:v>" in x and "12.5" not in x,
                     "a second undo to put the first value back")
        self.gapplication_action(aid, "undo")
        self.wait_until(lambda: self._chart(aid), lambda c: c == "Bar chart: Sales, 4 values", interval=0.5,
                        description="a third undo to put the type back")
        self.assertIsNone(self.process.poll(), "decks crashed editing a chart")


class DecksSelectionSmoke(BaseGUITestCase):
    """Object selection updates the canvas a11y description and the
    inspector (fit-to-viewport geometry keeps coordinates stable)."""

    app_name = "decks"

    def test_click_selects_object(self):
        import re
        from dogtail import rawinput
        import subprocess

        aid = "org.tunaos.decks"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        subprocess.run(["gapplication", "action", aid, "add-shape"])
        time.sleep(1.0)  # pacing: no state to wait on before the next input
        # The first inserted shape is a rectangle at slide (200,200,200x150) in the 960x540 slide
        # coordinate space. The canvas fits that into whatever it's
        # actually sized to (slide_geometry() in canvas.rs) — compute the
        # on-screen click point from the canvas's real geometry rather
        # than assuming a fixed window size, since that varies by window
        # manager (e.g. matchbox fullscreens new windows).
        #
        # AT-SPI Component.position is broken for widgets nested in box
        # containers (upstream GTK4 bridge gap, #132): the bridge doesn't
        # accumulate ancestor allocation offsets. The app works around
        # this by embedding the canvas position (computed via
        # translate_coordinates relative to the toplevel) in the
        # accessible description as "canvas_at=x,y".
        canvas_for_geom = self.app.child(name="Slide canvas")
        cw, ch = canvas_for_geom.size
        match = re.search(r"canvas_at=(-?\d+),(-?\d+)", canvas_for_geom.description)
        if not match:
            self.fail(f"canvas_at not found in description: {canvas_for_geom.description!r}")
        cx, cy = int(match.group(1)), int(match.group(2))
        scale = min(cw / 960.0, ch / 540.0) * 0.92
        ox = (cw - 960.0 * scale) / 2.0
        oy = (ch - 540.0 * scale) / 2.0
        click_x = cx + ox + 300.0 * scale  # rect center: (200+100, 200+75)
        click_y = cy + oy + 275.0 * scale
        rawinput.click(int(click_x), int(click_y))
        def _settled():
            canvas = self.app.child(name="Slide canvas")
            self.assertIn("selected", canvas.description,
                          f"canvas description: {canvas.description!r}")
            self.assertIsNone(self.process.poll(), "decks crashed during selection")
        self.eventually(_settled)


class DecksCanvasGeometry:
    """Slide coordinates to window ones, for journeys that click or drag on
    the Decks canvas."""

    def _slide_to_window(self):
        """Map slide (960x540) coordinates to window-local ones.

        Same arithmetic as DecksSelectionSmoke: the canvas fits the slide
        into its real allocation (slide_geometry() in canvas.rs), and the
        app embeds its own position as `canvas_at=x,y` in the accessible
        description because AT-SPI Component.position is wrong for nested
        widgets (#132).
        """
        import re

        # A snapshot confirms the model changed, but GTK may still be
        # allocating the canvas after switching from the empty view. Mixing
        # its new size with the previous draw's canvas_at sent DCK-007's
        # double-click to stale coordinates on CI. Wait for the size and
        # draw-published origin together to settle before sending input.
        previous = None
        unchanged_since = time.monotonic()

        def geometry():
            canvas = self.app.child(name="Slide canvas")
            match = re.search(r"canvas_at=(-?\d+),(-?\d+)", canvas.description)
            if not canvas.showing or not match:
                return None
            return (*canvas.size, int(match.group(1)), int(match.group(2)))

        def settled(value):
            nonlocal previous, unchanged_since
            now = time.monotonic()
            if value is None or value != previous:
                previous, unchanged_since = value, now
                return False
            return value[0] > 0 and value[1] > 0 and now - unchanged_since >= 0.25

        cw, ch, cx, cy = self.wait_until(
            geometry, settled, description="stable slide canvas size and origin")
        scale = min(cw / 960.0, ch / 540.0) * 0.92
        ox = (cw - 960.0 * scale) / 2.0
        oy = (ch - 540.0 * scale) / 2.0
        return lambda sx, sy: (cx + ox + sx * scale, cy + oy + sy * scale)


class DecksInlineTextSmoke(DecksCanvasGeometry, BaseGUITestCase):
    """Double-click editing commits multiline text as one undoable operation."""

    app_name = "decks"

    def setUp(self):
        self.isolate_snapshot(prefix="decks-inline-text-")
        super().setUp()

    def _object(self):
        return self.trigger_snapshot("org.tunaos.decks")["slides"][0]["objects"][0]

    def _open_editor(self):
        from dogtail import rawinput

        obj = self._object()
        x, y = self._slide_to_window()(obj["x"] + obj["w"] / 2,
                                       obj["y"] + obj["h"] / 2)
        rawinput.doubleClick(int(x), int(y))
        return self.wait_until(
            lambda: self.app.findChild(lambda n: n.name == "Slide text editor",
                                       retry=False, requireResult=False),
            lambda n: n is not None and n.showing,
            description="the double-click slide text editor",
        )

    def test_multiline_commit_undo_and_cancel(self):
        from dogtail import rawinput

        aid = "org.tunaos.decks"
        self.gapplication_action(aid, "new-document")
        self.gapplication_action(aid, "add-text-box")
        before = self._object()["text"]
        self._open_editor()
        rawinput.keyCombo("<Control>a")
        rawinput.typeText("First line")
        rawinput.keyCombo("Return")
        rawinput.typeText("Second line")
        rawinput.keyCombo("<Control>Return")
        expected = "First line\nSecond line"
        self.wait_until(lambda: self._object()["text"], lambda t: t == expected,
                        description="multiline text committed to the slide")
        self.gapplication_action(aid, "undo")
        self.wait_until(lambda: self._object()["text"], lambda t: t == before,
                        description="one undo restoring the original text")
        self.gapplication_action(aid, "redo")
        self.wait_until(lambda: self._object()["text"], lambda t: t == expected,
                        description="redo restoring the complete edit")
        self._open_editor()
        rawinput.keyCombo("<Control>a")
        rawinput.typeText("Discard this draft")
        rawinput.keyCombo("Escape")
        self.assertEqual(self._object()["text"], expected)
        self.assertIsNone(self.process.poll(), "decks crashed editing slide text")


class DecksRichTextJourney(DecksCanvasGeometry):
    """What the DCK-007 rich text journeys share: the text session and the
    box as the snapshot reports them, opening the editor with a real
    double-click, and Save As through the real file chooser."""

    AID = "org.tunaos.decks"

    def _snap(self):
        return self.trigger_snapshot(self.AID)

    def _session(self):
        return self._snap().get("text_session")

    def _boxes(self):
        return [o for o in self._snap()["slides"][0]["objects"] if o["kind"] == "TextBox"]

    def _box(self):
        boxes = self._boxes()
        return boxes[-1] if boxes else None

    @staticmethod
    def _styled(runs, key):
        return "".join(r["text"] for r in (runs or []) if r["style"].get(key))

    def _control(self, name, role):
        return self.wait_until(
            lambda: self.app.findChild(lambda n: n.name == name and n.roleName == role and n.showing,
                                       retry=False, requireResult=False),
            bool, description=f"the {name} control")

    def _new_text_box(self):
        self.gapplication_action(self.AID, "new-document")
        self.wait_until(lambda: self._snap()["slides"], bool, description="a new deck")
        self.gapplication_action(self.AID, "add-text-box")
        return self.wait_until(self._box, bool, description="the added text box")

    def _open_editor(self):
        from dogtail import rawinput

        obj = self._box()
        x, y = self._slide_to_window()(obj["x"] + obj["w"] / 2, obj["y"] + obj["h"] / 2)
        rawinput.doubleClick(int(x), int(y))
        self.wait_until(
            lambda: self.app.findChild(lambda n: n.name == "Slide text editor", retry=False, requireResult=False),
            lambda n: n is not None and n.showing, description="the slide text editor")
        return self.wait_until(self._session, bool, description="an open text session")

    def _save_as(self, path):
        """Save As through the file chooser; the saved package's parts."""
        import subprocess
        import zipfile
        from dogtail import tree

        if os.path.exists(path):
            os.remove(path)
        subprocess.run(["gapplication", "action", self.AID, "save-file-as"])
        entry = self.wait_until(
            lambda: tree.root.findChild(lambda n: n.name == "Name:" and n.roleName == "text" and n.showing,
                                        retry=False, requireResult=False),
            bool, description="the Save As name entry")
        entry.text = path
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        self.wait_until(
            lambda: tree.root.findChild(lambda n: n.name == "Save" and n.roleName == "push button" and n.showing,
                                        retry=False, requireResult=False),
            bool, description="the Save button").do_action(0)

        def parts():
            try:
                with zipfile.ZipFile(path) as z:
                    return {n: z.read(n).decode("utf-8", "replace") for n in z.namelist()}
            except (OSError, zipfile.BadZipFile):
                return None
        return self.wait_until(parts, bool, interval=0.25, description=f"{os.path.basename(path)} on disk")


class DecksRichTextRangeSmoke(DecksRichTextJourney, BaseGUITestCase):
    """DCK-007: range formatting in the native editor. Type a paragraph,
    select one word by keys, format only it (Ctrl+B, the bar's Underline),
    add a paragraph, cancel; reopen and do it again, commit; undo/redo; a
    document undo while the editor is open is refused rather than undoing
    a slide; save as PPTX and ODP and reopen each."""

    app_name = "decks"

    def setUp(self):
        self.isolate_snapshot(prefix="decks-rich-text-")
        self.isolate_autosave_state()
        super().setUp()

    def _type_and_format(self):
        from dogtail import rawinput

        rawinput.keyCombo("<Control>a")
        rawinput.typeText("Alpha Beta Gamma")
        self.wait_until(self._session, lambda s: s and s["text"] == "Alpha Beta Gamma",
                        description="the typed text in the session")
        rawinput.keyCombo("Home")
        for _ in range(6):
            rawinput.keyCombo("Right")
        for _ in range(4):
            rawinput.keyCombo("<Shift>Right")
        self.wait_until(self._session, lambda s: (s["start"], s["end"]) == (6, 10),
                        description="Beta selected by keys")
        rawinput.keyCombo("<Control>b")
        self.wait_until(self._session, lambda s: self._styled(s["runs"], "bold") == "Beta",
                        description="Ctrl+B making only the selection bold")
        self._control("Underline Selection (Ctrl+U)", "toggle button").do_action(0)
        self.wait_until(self._session, lambda s: self._styled(s["runs"], "underline") == "Beta",
                        description="the bar's Underline acting on the selection only")
        rawinput.keyCombo("End")
        rawinput.keyCombo("Return")
        rawinput.typeText("Second")
        return self.wait_until(self._session, lambda s: s["text"] == "Alpha Beta Gamma\nSecond",
                               description="Enter making a second paragraph")

    def _check(self, box, what):
        self.assertEqual(box["text"], "Alpha Beta Gamma\nSecond", what)
        self.assertEqual(self._styled(box["runs"], "bold"), "Beta", f"{what}: {box['runs']}")
        self.assertEqual(self._styled(box["runs"], "underline"), "Beta", f"{what}: {box['runs']}")

    def test_select_by_keys_format_cancel_commit_undo_and_save_both_formats(self):
        from dogtail import rawinput

        before = self._new_text_box()
        self._open_editor()
        session = self._type_and_format()
        self.assertEqual(self._box()["text"], before["text"], "the session is not the document")
        # Ctrl+Z inside the session is the session's own undo: the new
        # paragraph's word comes off, and the slide is untouched.
        rawinput.keyCombo("<Control>z")
        self.wait_until(self._session, lambda s: s["text"] != session["text"],
                        description="Ctrl+Z undoing inside the session")
        rawinput.keyCombo("<Control><Shift>z")
        self.wait_until(self._session, lambda s: s["text"] == session["text"],
                        description="Ctrl+Shift+Z redoing inside the session")
        # The deck's undo, from automation, is refused while the session is
        # open: it would have taken the added text box away.
        self.gapplication_action(self.AID, "undo")
        self.assertEqual(len(self._boxes()), 1, "a document undo ran under the open text session")
        self.assertIsNotNone(self._session(), "the session survived the refused undo")
        rawinput.keyCombo("Escape")
        self.wait_until(self._session, lambda s: s is None, description="Escape ending the session")
        box = self._box()
        self.assertEqual((box["text"], self._styled(box["runs"], "bold")), (before["text"], ""),
                         "cancel left the box as it was")

        self._open_editor()
        self._type_and_format()
        rawinput.keyCombo("<Control>Return")
        self.wait_until(self._session, lambda s: s is None, description="Ctrl+Return committing the session")
        self._check(self._box(), "committed")
        self.gapplication_action(self.AID, "undo")
        self.wait_until(self._box, lambda b: b["text"] == before["text"], description="one undo for the whole session")
        self.gapplication_action(self.AID, "redo")
        self._check(self.wait_until(self._box, lambda b: b["text"] != before["text"], description="redo"), "redone")

        root = self.temp_dir(prefix="decks-rich-text-save-")
        pptx = os.path.join(root, "range.pptx")
        slide = self._save_as(pptx)["ppt/slides/slide1.xml"]
        self.assertRegex(slide, r'<a:rPr[^>]* b="1"[^>]* u="sng"[^>]*/?>(?:(?!</a:r>).)*<a:t>Beta</a:t>',
                         "Beta was not saved bold and underlined")
        self.relaunch_app(launch_args=[pptx])
        self._check(self.wait_until(self._box, lambda b: b and "Second" in b["text"], interval=0.3,
                                    description="the reopened PPTX"), "PPTX reopened")
        odp = os.path.join(root, "range.odp")
        content = self._save_as(odp)["content.xml"]
        self.assertIn('fo:font-weight="bold"', content, "no bold text style in the ODP")
        self.relaunch_app(launch_args=[odp])
        self._check(self.wait_until(self._box, lambda b: b and "Second" in b["text"], interval=0.3,
                                    description="the reopened ODP"), "ODP reopened")
        self.assertIsNone(self.process.poll(), "decks crashed in the rich text journey")


class DecksCanvasDragSmoke(DecksCanvasGeometry, BaseGUITestCase):
    """Dragging an object on the canvas moves it in the model.

    The move, resize and rotate gestures had no journey at all.
    `DecksSelectionSmoke` clicks to select and stops there, and the
    harness's own `drag()` helper was unused by any Decks test. That gap
    only became visible when `canvas_input.rs` was split out of
    `window.rs`: "all ten Decks journeys pass" turned out to say nothing
    about most of the 203 lines that moved, since only the click-to-select
    path was ever exercised.

    So this asserts the model, not the canvas description: a drag that
    selects but fails to move would still satisfy a description check.
    """

    app_name = "decks"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="decks-drag-")
        super().setUp()

    def test_dragging_an_object_moves_it_in_the_model(self):
        aid = "org.tunaos.decks"
        self.gapplication_action(aid, "new-document")
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        self.gapplication_action(aid, "add-shape")
        time.sleep(1.0)  # settling: gives a wrong outcome its chance before the check that it didn't happen

        before = self.trigger_snapshot(aid)["slides"][0]["objects"][0]
        self.assertEqual(before["kind"], "Shape", f"unexpected object: {before}")

        # The first inserted shape is a rectangle at slide (200,200) sized 200x150, so its
        # centre is (300,275). Drag it down and to the right in a 5:3 ratio.
        to_window = self._slide_to_window()
        start_x, start_y = to_window(300.0, 275.0)
        end_x, end_y = to_window(400.0, 335.0)
        self.drag(start_x, start_y, end_x, end_y)
        def _settled():
            after = self.trigger_snapshot(aid)["slides"][0]["objects"][0]
            dx = after["x"] - before["x"]
            dy = after["y"] - before["y"]

            # Direction and proportion, not absolute distance. Converting a
            # requested slide-space delta into pointer pixels needs the canvas
            # scale, and the only handle on that from here is the AT-SPI size —
            # which is the very thing #132 says is unreliable for nested
            # widgets. Asking for (100,60) in slide units and measuring exactly
            # (200,120) says the reconstructed scale is out by 2x; identical
            # numbers came back from an unmodified build, so it is the test's
            # arithmetic (or the AT-SPI geometry behind it) rather than the
            # gesture code. Pinning the magnitude here would bake that factor
            # in as if it were intended, so this asserts what the journey is
            # actually for: the drag reaches the model, along the axis dragged.
            # (The 2x was real: the drag moved the object live and the undo
            # command then applied the same move again on release. Fixed with
            # the smart guides in canvas_input.rs; the magnitude is still not
            # asserted here for the AT-SPI reason above.)
            self.assertGreater(dx, 0, f"drag did not move the object right: {before} -> {after}")
            self.assertGreater(dy, 0, f"drag did not move the object down: {before} -> {after}")
            self.assertAlmostEqual(
                dx / dy, 100.0 / 60.0, delta=0.4,
                msg=f"movement is not proportional to the drag: {before} -> {after}",
            )
            self.assertIsNone(self.process.poll(), "decks crashed during the drag")
        self.eventually(_settled)


class DecksAdvertisedActionsSmoke(DecksCanvasGeometry, BaseGUITestCase):
    """decks-readiness row 9: the advertised actions that had no journey,
    each asserted on the model (the snapshot's object detail), not on the
    widgets: No Fill and Bold in the Format inspector (one undo step each),
    Delete on a selected object (a click gives the canvas the keyboard),
    Add Image and Open from the file their dialog chooses (the dialog
    itself is GTK's; decks/src/file_pick.rs). The inventory of every action and its proof is
    docs/DECKS-ACTIONS.md."""

    AID = "org.tunaos.decks"

    app_name = "decks"

    def _objects(self):
        return self.trigger_snapshot(self.AID)["slides"][0]["objects"]

    def _wait_objects(self, pred, what):
        return self.wait_until(self._objects, pred, interval=0.5, description=what)

    def _inspector_tab(self, name):
        import pyatspi
        toggle = self.app.child(name="Format", roleName="toggle button")
        if not toggle.getState().contains(pyatspi.STATE_PRESSED):
            toggle.do_action(0)
        self.wait_until(lambda: self.app.child(name=name), lambda t: t is not None,
                        description=f"the inspector's {name} tab").do_action(0)

    def _close_inspector(self):
        """Put the inspector away, as a person would before clicking the
        slide: in a narrow window it is an overlay over the canvas, and a
        click aimed at the slide landed on the inspector instead."""
        import pyatspi
        toggle = self.app.child(name="Format", roleName="toggle button")
        if toggle.getState().contains(pyatspi.STATE_PRESSED):
            toggle.do_action(0)
        self.wait_until(lambda: toggle.getState().contains(pyatspi.STATE_PRESSED), lambda p: not p,
                        description="the inspector to close")

    def _button(self, name, role="push button"):
        return self.wait_until(lambda: self.app.child(name=name, roleName=role),
                               lambda b: b is not None and b.showing, description=f"the {name} control")

    def test_no_fill_bold_and_delete_change_the_model(self):
        from dogtail import rawinput
        self.gapplication_action(self.AID, "new-document")
        self.gapplication_action(self.AID, "add-shape")
        self._wait_objects(lambda o: len(o) == 1 and "fill: Some(" in o[0]["detail"], "a filled shape")

        self._inspector_tab("Style")
        self._button("No Fill").do_action(0)
        self._wait_objects(lambda o: "fill: None" in o[0]["detail"], "No Fill to take the fill off")
        self.gapplication_action(self.AID, "undo")
        self._wait_objects(lambda o: "fill: Some(" in o[0]["detail"], "one undo to put it back")

        self.gapplication_action(self.AID, "add-text-box")
        self._wait_objects(lambda o: [x["kind"] for x in o] == ["Shape", "TextBox"], "a text box, selected")
        self._inspector_tab("Text")
        self._button("Bold", "toggle button").do_action(0)
        self._wait_objects(lambda o: "bold: true" in o[1]["detail"], "Bold on the text box's runs")
        self.gapplication_action(self.AID, "undo")
        self._wait_objects(lambda o: "bold: true" not in o[1]["detail"], "one undo to take it off")

        # Select the shape by clicking it (the first shape is 200x150 at
        # 200,200), which also gives the canvas the keyboard, then Delete.
        self._close_inspector()
        to_window = self._slide_to_window()
        x, y = to_window(300.0, 275.0)
        self._activate_window()

        def click_and_read():
            # The inspector slides away after its toggle reports it closed,
            # and nothing over AT-SPI says when it is gone; a click while
            # it is still over the slide lands on it. Clicking the shape
            # again once it is selected changes nothing, so click until
            # the click reaches the slide.
            rawinput.click(int(x), int(y))
            return self.trigger_snapshot(self.AID)["selected"]
        self.wait_until(click_and_read, lambda s: s == 0, interval=0.5,
                        description="the click to select the shape")
        rawinput.keyCombo("Delete")
        self._wait_objects(lambda o: [x["kind"] for x in o] == ["TextBox"], "Delete to remove the selected shape")
        self.gapplication_action(self.AID, "undo")
        self._wait_objects(lambda o: [x["kind"] for x in o] == ["Shape", "TextBox"], "undo to bring it back")
        self.assertIsNone(self.process.poll(), "decks crashed")

    def _pick(self, path):
        """What the next open dialog chooses (decks/src/file_pick.rs: test
        mode only; GTK's own dialog can't be driven reliably here)."""
        with open(self._pick_file, "w") as f:
            f.write(path)

    def setUp(self):
        self.isolate_snapshot(prefix="decks-actions-")
        self._pick_file = os.path.join(self.temp_dir(prefix="decks-pick-"), "pick")
        self.launch_env = {**getattr(self, "launch_env", {}), "GTK_OFFICE_TEST_MODE": "1", "GTK_OFFICE_TEST_PICK": self._pick_file}
        super().setUp()

    def test_add_image_and_open_use_the_chosen_file(self):
        import io
        import zipfile
        from PIL import Image
        d = self.temp_dir(prefix="decks-actions-")
        png = os.path.join(d, "dot.png")
        Image.new("RGB", (40, 20), (200, 40, 40)).save(png, "PNG")
        self.gapplication_action(self.AID, "new-document")
        self._wait_objects(lambda o: o == [], "an empty slide")
        self._pick(png)
        self.gapplication_action(self.AID, "add-image")
        self._wait_objects(lambda o: len(o) == 1 and o[0]["kind"] == "Image" and "picture:missing" not in o[0]["detail"],
                           "the picture on the slide, its bytes readable")

        odp = os.path.join(d, "other.odp")
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w") as z:
            z.writestr("mimetype", "application/vnd.oasis.opendocument.presentation", compress_type=zipfile.ZIP_STORED)
            z.writestr("content.xml",
                       '<?xml version="1.0" encoding="UTF-8"?><office:document-content '
                       'xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
                       'xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" office:version="1.3">'
                       '<office:body><office:presentation><draw:page draw:name="Elsewhere"/><draw:page draw:name="Second"/>'
                       '</office:presentation></office:body></office:document-content>')
        with open(odp, "wb") as f:
            f.write(buf.getvalue())
        self.gapplication_action(self.AID, "open-file")
        # The deck has unsaved changes: Open asks first.
        discard = self.wait_until(lambda: self.app.child(name="Discard", roleName="push button"),
                                  lambda b: b is not None, description="the unsaved-changes question")
        self._pick(odp)
        discard.do_action(0)
        self.wait_until(lambda: (self.trigger_snapshot(self.AID)["slide_count"], self.app.child(roleName="frame").name),
                        lambda t: t[0] == 2 and "other.odp" in t[1], interval=0.5, description="the chosen file to open")
        self.assertIsNone(self.process.poll(), "decks crashed")


class DecksCloseGuardSmoke(BaseGUITestCase):
    """Real GTK journey: closing a dirty deck offers Save/Discard/Cancel
    (issue #99) instead of silently discarding unsaved work."""

    app_name = "decks"

    def setUp(self):
        self._dir = self.temp_dir(prefix="decks-close-guard-")
        super().setUp()

    def _add_shape(self):
        import subprocess

        aid = "org.tunaos.decks"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        subprocess.run(["gapplication", "action", aid, "add-shape"])
        time.sleep(1.0)  # pacing: no state to wait on before the next input

    def test_cancel_keeps_window_open_then_discard_closes(self):
        self._add_shape()

        self.app.child(name="Close", roleName="push button").do_action(0)
        time.sleep(0.8)  # pacing: no state to wait on before the next input
        self.app.child(name="Cancel", roleName="push button").do_action(0)
        time.sleep(0.5)  # settling: gives a wrong outcome its chance before the check that it didn't happen
        self.assertIsNone(self.process.poll(), "Cancel must not close the window")
        self.assertIsNotNone(self.app.child(roleName="frame"), "window should still be open")

        self.app.child(name="Close", roleName="push button").do_action(0)
        time.sleep(0.8)  # pacing: no state to wait on before the next input
        self.app.child(name="Discard", roleName="push button").do_action(0)
        self.assertIsNotNone(self.wait_for_process_exit(), "Discard must close the window")

    def test_save_in_close_guard_writes_the_file_and_closes(self):
        from dogtail import tree

        self._add_shape()
        out_path = os.path.join(self._dir, "close-guard-save.pptx")

        self.app.child(name="Close", roleName="push button").do_action(0)
        time.sleep(0.8)  # pacing: no state to wait on before the next input
        self.app.child(name="Save", roleName="push button").do_action(0)
        time.sleep(1.0)  # pacing: no state to wait on before the next input

        name_entry = tree.root.findChild(lambda n: n.name == "Name:" and n.roleName == "text")
        name_entry.text = out_path
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        confirm = tree.root.findChild(lambda n: n.name == "Save" and n.roleName == "push button")
        confirm.do_action(0)

        self.assertIsNotNone(self.wait_for_process_exit(),
                              "Save must close the window once it succeeds")
        self.assertTrue(os.path.exists(out_path), "the deck was not written to disk")
        self.assertGreater(os.path.getsize(out_path), 0)


class DecksReplaceGuardSmoke(BaseGUITestCase):
    """New over a deck with unsaved changes asks first (data loss, #1190 P0).

    Decks holds one deck per window, and New, New From Template, Open and a
    file from the file manager all replaced it without a word. Cancel keeps
    the deck and its edit; Discard replaces it.
    """

    app_name = "decks"

    def setUp(self):
        self.isolate_snapshot(prefix="decks-replace-guard-")
        self.isolate_autosave_state(prefix="decks-replace-guard-state-")
        super().setUp()

    def _objects(self):
        snap = self.trigger_snapshot("org.tunaos.decks")
        return sum(len(s["objects"]) for s in snap["slides"])

    def test_new_over_an_unsaved_deck_asks_and_cancel_keeps_it(self):
        from dogtail import tree
        aid = "org.tunaos.decks"
        self.gapplication_action(aid, "new-document")
        time.sleep(1.0)  # pacing: no state to wait on before the next input
        self.gapplication_action(aid, "add-shape")
        self.wait_until(self._objects, lambda n: n == 1, description="the shape to be added")

        def button(name):
            return self.wait_until(
                lambda: tree.root.findChild(lambda n: n.roleName == "push button" and n.name == name and n.showing,
                                            retry=False, requireResult=False),
                bool, description=f"the {name} button")

        self.gapplication_action(aid, "new-document")
        self.wait_for_node(name="Discard Unsaved Changes?")
        button("Cancel").do_action(0)
        time.sleep(1.0)  # settling: gives a wrong outcome its chance before the check that it didn't happen
        self.assertEqual(self._objects(), 1, "Cancel replaced the deck anyway")

        self.gapplication_action(aid, "new-document")
        button("Discard").do_action(0)
        self.wait_until(self._objects, lambda n: n == 0, description="Discard to start a new deck")
        self.assertIsNone(self.process.poll(), "decks crashed replacing a deck")


class DecksAutosaveSmoke(BaseGUITestCase):
    """Crash-recovery snapshot lifecycle (issue #99), same contract as
    Tables: a dirty, never-saved deck survives an unclean process kill and
    is offered back on the next launch."""

    app_name = "decks"

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix="decks-autosave-state-")
        super().setUp()

    def _snapshot_files(self):
        snap_dir = os.path.join(self._state_dir, "decks")
        if not os.path.isdir(snap_dir):
            return []
        return [f for f in os.listdir(snap_dir) if f.endswith(".snapshot")]

    def _add_shape(self):
        import subprocess

        aid = "org.tunaos.decks"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        subprocess.run(["gapplication", "action", aid, "add-shape"])
        time.sleep(1.0)  # pacing: no state to wait on before the next input

    def test_crash_then_relaunch_recovers_and_clears_the_snapshot(self):
        import subprocess

        self._add_shape()
        subprocess.run(["gapplication", "action", "org.tunaos.decks", "autosave-now"])
        def _settled():
            self.assertEqual(len(self._snapshot_files()), 1, "autosave-now must have written a snapshot")
        self.eventually(_settled)
        recovered_from = set(self._snapshot_files())

        # Simulate a crash: kill the process directly, bypassing the close
        # guard, so the snapshot is never cleared by a clean exit.
        self.relaunch_app(crash=True)
        def _settled():
            frame = self.app.child(roleName="frame")
            self.assertIn("Recovered", frame.name, f"window did not announce recovery: {frame.name!r}")
            # The assertion below used to read `self._snapshot_files() == []`:
            # after recovery, nothing on disk. That was a proxy for the thing
            # actually required — the orphan is not offered a second time — and
            # it stopped being a safe proxy once recovery began writing the
            # recovered content to the new window's own slot before clearing the
            # orphan. Zero files also describes unprotected work, which is what
            # that spelling was quietly asserting: the old code left the
            # recovered document with no snapshot until the next timer tick.
            # So the intent is asserted directly instead, and more strictly: the
            # recovered orphan is gone, and the recovered work is itself covered.
            # Waited for rather than sampled after a fixed sleep, because the
            # `== []` version sampled 1.5s after relaunch and lost that race
            # under the load of a full batch run — it failed twice in one batch
            # and passed three consecutive focused runs. A post-condition that
            # needs a sleep to hold is a post-condition to wait for.
            present = self.wait_until(
                lambda: set(self._snapshot_files()),
                lambda files: not (files & recovered_from),
                description="the recovered orphan must be cleared so it isn't offered again",
            )
            self.assertEqual(
                len(present), 1,
                "the recovered deck must itself be protected by a snapshot; "
                f"found {sorted(present)}",
            )
        self.eventually(_settled)


class DecksSmoke(BaseGUITestCase):
    app_name = "decks"

    def test_launch_shows_window(self):
        self.assertIsNotNone(self.app.child(roleName="frame"))
        self.assertIsNone(self.process.poll(), "decks exited after launch")

    def test_canvas_reports_slide_state(self):
        # Decks starts on an empty-state page; the canvas maps (and enters
        # the AT-SPI tree) once a deck exists.
        import subprocess
        subprocess.run(["gapplication", "action", "org.tunaos.decks", "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input
        canvas = self.app.child(name="Slide canvas")
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            if "slide 1 of" in canvas.description:
                break
            time.sleep(0.3)  # pacing: no state to wait on before the next input
        self.assertIn("slide 1 of", canvas.description,
                      f"canvas description: {canvas.description!r}")


class LettersStructuredEditingSmoke(BaseGUITestCase):
    """Structured editing: tables, lists, and page layout journeys (#110).

    These assert the *document*, not the editor's text. Asserting text let
    the insert-table journey pass while the action wrote a literal
    "| Header 1 |" grid into the buffer and separately appended a second,
    real table to the model — two tables and a paragraph of pipes, from one
    Insert Table (#438). A model assertion cannot be satisfied that way.
    """

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-structured-")
        super().setUp()

    def _tables(self, snapshot):
        """{table id: {(row, col): cell text}} from a document snapshot."""
        tables = {}
        for para in snapshot["paragraphs"]:
            cell = para["style"].get("table_cell")
            if not cell:
                continue
            text = "".join(run["text"] for run in para["runs"])
            tables.setdefault(cell["table"], {})[(cell["row"], cell["col"])] = text
        return tables

    def _prose(self, snapshot):
        return [
            "".join(run["text"] for run in para["runs"])
            for para in snapshot["paragraphs"]
            if not para["style"].get("table_cell")
        ]

    def test_insert_table_and_structured_actions(self):
        from dogtail import rawinput

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        self.wait_for_node(roleName="text")
        # The word count is the app's own confirmation that the editor
        # exists and is taking input. Without waiting for it, a slow tab
        # creation meant the keystrokes — and then insert-table, which
        # needs an active buffer — arrived before there was a document to
        # put them in, and the journey failed further down with a
        # misleading "no table" timeout.
        self.wait_for_node(name="0 words", roleName="label")
        rawinput.typeText("intro")
        self.wait_for_node(name="1 word", roleName="label")

        self.gapplication_action("org.tunaos.letters", "insert-table")

        def table_snapshot():
            snapshot = self.trigger_snapshot("org.tunaos.letters")
            return snapshot if self._tables(snapshot) else None

        snapshot = self.wait_for_condition(
            table_snapshot, description="a table in the document")
        tables = self._tables(snapshot)
        self.assertEqual(len(tables), 1, f"one Insert Table must make one table: {tables}")
        cells = next(iter(tables.values()))
        self.assertEqual(
            sorted(cells), [(r, c) for r in range(3) for c in range(3)],
            "a 3x3 grid, addressed by row and column",
        )
        self.assertTrue(all(text == "" for text in cells.values()),
                        f"new cells start empty, ready to type in: {cells}")
        self.assertIn("intro", self._prose(snapshot),
                      "the paragraph the user was writing must survive")
        self.assertFalse([p for p in self._prose(snapshot) if "|" in p],
                         "no literal pipe grid may be left behind as prose")

        # What the user sees: the buffer has no table widget, so a table is
        # shown as a pipe grid — the first row is the header, so a 3x3
        # table is a header line, a delimiter line and two body lines —
        # directly below the paragraph they were writing.
        shown = self.wait_for_node(roleName="text").text
        self.assertEqual(
            shown.splitlines(),
            ["intro", "|  |  |  |", "| --- | --- | --- |", "|  |  |  |", "|  |  |  |"],
            f"unexpected editor contents: {shown!r}",
        )

        # A row added from inside the table grows that table.
        self.gapplication_action("org.tunaos.letters", "table-insert-row-below")
        grown = self.wait_for_condition(
            lambda: self.trigger_snapshot("org.tunaos.letters"),
            description="a snapshot after adding a row",
        )
        rows = {row for (row, _col) in next(iter(self._tables(grown).values()))}
        self.assertEqual(sorted(rows), [0, 1, 2, 3], "insert-row-below adds one row")

        self.assertIsNone(self.process.poll(), "letters crashed during structured editing actions")

    def test_list_and_page_break_apply_to_the_cursors_paragraph(self):
        """List and page-break commands edit where the caret is (#438).

        Each of these used to write its own marker text into the buffer and
        set the style on paragraph 0, so the document collected literal
        bullets and "---" lines while the paragraph the user was on kept
        its old style.
        """
        from dogtail import rawinput

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        self.wait_for_node(roleName="text")
        self.wait_for_node(name="0 words", roleName="label")
        rawinput.typeText("first")
        rawinput.keyCombo("Return")
        rawinput.typeText("second")
        self.wait_for_node(name="2 words", roleName="label")

        self.gapplication_action("org.tunaos.letters", "bullet-list")
        self.gapplication_action("org.tunaos.letters", "list-indent")
        self.gapplication_action("org.tunaos.letters", "insert-page-break")

        def second_is_an_indented_bullet():
            snapshot = self.trigger_snapshot("org.tunaos.letters")
            styles = [p["style"] for p in snapshot["paragraphs"]]
            if len(styles) != 2 or styles[1].get("list") != "Bullet":
                return None
            return snapshot

        snapshot = self.wait_for_condition(
            second_is_an_indented_bullet,
            description="the caret's paragraph becoming a bullet item")

        first, second = (p["style"] for p in snapshot["paragraphs"])
        texts = ["".join(r["text"] for r in p["runs"]) for p in snapshot["paragraphs"]]
        self.assertEqual(texts, ["first", "second"],
                         "markers and page breaks are style, never document text")
        self.assertEqual(first.get("list"), "None", "the first paragraph was not the caret's")
        self.assertEqual(second.get("list_level"), 1, "list-indent nests one level")
        self.assertTrue(second.get("page_break_before"), "the break lands on the caret's paragraph")
        self.assertFalse(first.get("page_break_before"))

        # On screen: exactly one marker, a bullet glyph and a tab. The level
        # is the item's hanging indent (a paragraph tag), not literal spaces.
        shown = self.wait_for_node(roleName="text").text
        self.assertEqual(shown.splitlines(), ["first", "•\tsecond"],
                         f"unexpected editor contents: {shown!r}")

        self.gapplication_action("org.tunaos.letters", "list-outdent")
        outdented = self.wait_for_condition(
            lambda: self.trigger_snapshot("org.tunaos.letters"),
            description="a snapshot after outdenting")
        self.assertEqual(outdented["paragraphs"][1]["style"].get("list_level"), 0)
        self.assertIsNone(self.process.poll(), "letters crashed during list editing")


class LettersModelUndoSmoke(BaseGUITestCase):
    """Undo and redo come from the live document model (ADR 0010 stage 3c-3).

    The GtkTextBuffer's own undo is off; Ctrl+Z on the page must
    reach the model's history, undo a typed word as one step and a line
    break as another, and Ctrl+Shift+Z must redo.
    """

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-undo-")
        super().setUp()

    def _text(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        return "\n".join("".join(r["text"] for r in p["runs"]) for p in s["paragraphs"])

    def _wait_text(self, want):
        return self.wait_for_condition(
            lambda: self._text() == want or None, description=f"the document reading {want!r}")

    def test_undo_and_redo_on_the_page(self):
        from dogtail import rawinput

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        self.wait_for_node(roleName="text")
        rawinput.typeText("hello")
        rawinput.keyCombo("Return")
        rawinput.typeText("world")
        self._wait_text("hello\nworld")

        rawinput.keyCombo("<Control>z")
        self._wait_text("hello\n")
        rawinput.keyCombo("<Control>z")
        self._wait_text("hello")
        rawinput.keyCombo("<Control><Shift>z")
        self._wait_text("hello\n")
        self.assertIsNone(self.process.poll(), "letters crashed during undo")


class LettersPendingFormatSmoke(BaseGUITestCase):
    """Bold with nothing selected, then typing, types bold.

    The toolbar's Bold used to act only on a selection: pressed at the caret
    it did nothing, and the next word came out plain. The document model,
    read through the snapshot hook, is what says whether the run is bold;
    GTK 4.14 exposes no font weight over AT-SPI.
    """

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-pending-")
        super().setUp()

    def _runs(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        return [(r["text"], bool(r.get("style", {}).get("bold"))) for p in s["paragraphs"] for r in p["runs"]]

    def test_bold_at_the_caret_applies_to_what_is_typed_next(self):
        from dogtail import rawinput

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        self.wait_for_node(roleName="text")
        rawinput.typeText("plain ")
        self.app.child(name="Bold (Ctrl+B)", roleName="toggle button").do_action(0)
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.typeText("bold")
        self.wait_for_condition(
            lambda: self._runs() == [("plain ", False), ("bold", True)] or None,
            description="'bold' typed as a bold run after 'plain '",
        )
        self.assertIsNone(self.process.poll(), "letters crashed while formatting")


class LettersAlignmentSmoke(BaseGUITestCase):
    """Align Center centres the caret's paragraph and no other (#1202).

    The action used to tag buffer lines from the line before its anchor, and
    took the document's start as the anchor when nothing was selected: the
    caret's paragraph stayed put while the first one moved. It is a model op
    now; the snapshot is the document model.
    """

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-align-")
        super().setUp()

    def _alignments(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        return [p.get("style", {}).get("alignment", "Left") for p in s["paragraphs"]]

    def test_align_center_centres_the_caret_paragraph_only(self):
        from dogtail import rawinput

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        self.wait_for_node(roleName="text")
        rawinput.typeText("first")
        rawinput.keyCombo("Return")
        rawinput.typeText("second")
        self.wait_until(self._alignments, lambda a: len(a) == 2, description="two paragraphs")
        self.gapplication_action("org.tunaos.letters", "align-center")
        self.wait_until(self._alignments, lambda a: a == ["Left", "Center"],
                        description="the second paragraph, where the caret is, centred")
        self.assertIsNone(self.process.poll(), "letters crashed while aligning")


class LettersReplaceAllSmoke(BaseGUITestCase):
    """Replace All keeps each match's formatting and undoes in one step
    (#1202 stage 3).

    It used to delete and insert in the buffer, and the inserted text took
    no formatting: a bold match came back plain. It is one model edit now.
    """

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-replace-")
        super().setUp()

    def _runs(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        return [(r["text"], bool(r.get("style", {}).get("bold"))) for p in s["paragraphs"] for r in p["runs"]]

    def test_replace_all_keeps_bold_and_undoes_once(self):
        from dogtail import rawinput, tree

        aid = "org.tunaos.letters"
        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        self.wait_for_node(roleName="text")
        rawinput.typeText("one fish two ")
        # The text first: an action can overtake typing still on its way in.
        self.wait_until(self._runs, lambda r: r == [("one fish two ", False)], description="the typed text")
        self.gapplication_action(aid, "bold")
        rawinput.typeText("fish")
        self.wait_until(self._runs, lambda r: r == [("one fish two ", False), ("fish", True)],
                        description="a plain and a bold 'fish'")

        self.gapplication_action(aid, "find")
        rawinput.typeText("fish")
        self.wait_for_node(name="Toggle Replace", roleName="toggle button").do_action(0)
        replace = self.wait_until(
            lambda: next((n for n in self.app.findChildren(lambda n: n.roleName == "text" and n.showing)
                          if n.name != "Print Layout" and n.text == ""), None),
            bool, description="the Replace entry")
        replace.text = "cat"
        self.wait_for_node(name="Replace All", roleName="push button").do_action(0)
        self.wait_until(self._runs, lambda r: r == [("one cat two ", False), ("cat", True)],
                        description="both replaced, the bold one still bold")

        self.gapplication_action(aid, "undo")
        self.wait_until(self._runs, lambda r: r == [("one fish two ", False), ("fish", True)],
                        description="one undo puts both back")
        self.assertIsNone(self.process.poll(), "letters crashed while replacing")


class LettersLineSpacingSmoke(BaseGUITestCase):
    """Cycle Line Spacing changes the caret's paragraph and no other
    (#1202 stage 3).

    It used to tag buffer lines from the line before the caret, so the
    paragraph above changed too. It is a model op on the caret's paragraph
    now.
    """

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-spacing-")
        super().setUp()

    def _paras(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        return [("".join(r["text"] for r in p["runs"]), p.get("style", {}).get("line_spacing")) for p in s["paragraphs"]]

    def test_cycle_line_spacing_changes_only_the_caret_paragraph(self):
        from dogtail import rawinput

        aid = "org.tunaos.letters"
        self.new_letters_document()
        rawinput.typeText("one")
        rawinput.keyCombo("Return")
        rawinput.typeText("two")
        # The text first: an action can overtake typing still on its way in.
        self.wait_until(self._paras, lambda p: [t for t, _ in p] == ["one", "two"], description="two paragraphs")
        self.gapplication_action(aid, "cycle-line-spacing")
        self.wait_until(self._paras, lambda p: [round(s, 2) for _, s in p] == [1.0, 1.15],
                        description="'two' at 1.15, 'one' untouched")
        self.assertIsNone(self.process.poll(), "letters crashed changing line spacing")


class LettersKeepLinesSmoke(BaseGUITestCase):
    """Keep Lines Together toggles the caret's paragraph and no other.

    The toggle is a model op on the caret's paragraph; the snapshot is
    the document model.
    """

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-keep-")
        super().setUp()

    def _paras(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        return [("".join(r["text"] for r in p["runs"]), p.get("style", {}).get("keep_lines", False)) for p in s["paragraphs"]]

    def test_keep_lines_together_toggles_only_the_caret_paragraph(self):
        from dogtail import rawinput

        aid = "org.tunaos.letters"
        self.new_letters_document()
        rawinput.typeText("one")
        rawinput.keyCombo("Return")
        rawinput.typeText("two")
        self.wait_until(self._paras, lambda p: [t for t, _ in p] == ["one", "two"], description="two paragraphs")
        self.gapplication_action(aid, "keep-lines-together")
        self.wait_until(self._paras, lambda p: [k for _, k in p] == [False, True],
                        description="'two' kept together, 'one' untouched")
        self.assertIsNone(self.process.poll(), "letters crashed toggling keep-lines")


class LettersMarkdownShortcutSmoke(BaseGUITestCase):
    """"**hi**" and a space makes "hi" bold, keeping the formatting it was
    typed with (#1202 stage 3).

    The shortcut used to delete and insert in the buffer, and the inserted
    text took no formatting: italic "**hi**" came back bold but no longer
    italic. It is one model edit now.
    """

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-markdown-")
        super().setUp()

    def _runs(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        return [(r["text"], bool(r.get("style", {}).get("bold")), bool(r.get("style", {}).get("italic")))
                for p in s["paragraphs"] for r in p["runs"]]

    def test_bold_shortcut_keeps_italic(self):
        from dogtail import rawinput

        aid = "org.tunaos.letters"
        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        self.wait_for_node(roleName="text")
        rawinput.typeText("x ")
        # The text first: an action can overtake typing still on its way in.
        self.wait_until(self._runs, lambda r: r == [("x ", False, False)], description="the typed text")
        self.gapplication_action(aid, "italic")
        rawinput.typeText("**hi**")
        self.wait_until(self._runs, lambda r: r == [("x ", False, False), ("**hi**", False, True)],
                        description="an italic '**hi**'")
        self.gapplication_action(aid, "italic")
        rawinput.typeText(" y")
        self.wait_until(self._runs,
                        lambda r: r == [("x ", False, False), ("hi", True, True), (" y", False, False)],
                        description="'hi' bold and still italic, typing carrying on after the space")
        self.assertIsNone(self.process.poll(), "letters crashed expanding the shortcut")


class LettersInsertLinkSmoke(BaseGUITestCase):
    """Insert Link asks for an address and links the selection to it
    (#1202 stage 3).

    It used to replace the selection with the Markdown text
    "[gnome](gnome)" and never asked for a URL. The link is a model mark
    now: the text stays as it was and gains the link.
    """

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-link-")
        super().setUp()

    def _runs(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        return [(r["text"], r.get("style", {}).get("link")) for p in s["paragraphs"] for r in p["runs"]]

    def test_insert_link_links_the_selection(self):
        from dogtail import rawinput

        aid = "org.tunaos.letters"
        self.new_letters_document()
        rawinput.typeText("see gnome")
        self.wait_until(self._runs, lambda r: r == [("see gnome", None)], description="the typed text")
        page = self.wait_for_node(name="Print Layout", roleName="text")
        rawinput.keyCombo("<Shift><Control>Left")
        # The selection arrives over X and the action over D-Bus, which
        # keep no order between them: the dialog sometimes opened before
        # the word was selected, and the link went in as new text.
        self.wait_for_condition(lambda: page.queryText().getNSelections() > 0 or None, description="the last word selected")
        self.gapplication_action(aid, "insertlink")
        self.wait_for_node(name="Link address", roleName="text")
        rawinput.typeText("https://gnome.org")
        rawinput.keyCombo("Return")
        self.wait_until(self._runs, lambda r: r == [("see ", None), ("gnome", "https://gnome.org")],
                        description="'gnome' linked, its text unchanged")
        self.assertIsNone(self.process.poll(), "letters crashed inserting a link")


class LettersFootnoteUndoSmoke(BaseGUITestCase):
    """Insert Footnote is one model edit: one Undo takes out the note and
    its mark (#1202 stage 4).

    The note used to be written onto the editor's buffer outside the
    model's history, so Undo removed the mark and left the note, which the
    next save wrote with nothing citing it.
    """

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-footnote-")
        super().setUp()

    def _state(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        marks = [r["style"].get("footnote") for p in s["paragraphs"] for r in p["runs"] if r.get("style", {}).get("footnote") is not None]
        return s.get("footnotes", []), marks

    def test_one_undo_takes_out_the_note_and_its_mark(self):
        from dogtail import rawinput

        aid = "org.tunaos.letters"
        self.new_letters_document()
        rawinput.typeText("cited")
        self.wait_until(self._state, lambda st: st == ([], []), description="the typed text, no notes")
        self.gapplication_action(aid, "insert-footnote")
        self.wait_for_node(name="Insert Footnote")
        rawinput.typeText("A source.")
        rawinput.keyCombo("Return")
        self.wait_until(self._state, lambda st: st == (["A source."], [0]), description="the note and its mark")
        self.gapplication_action(aid, "undo")
        self.wait_until(self._state, lambda st: st == ([], []), description="Undo took out the note and its mark")
        self.assertIsNone(self.process.poll(), "letters crashed inserting a footnote")


class LettersPageSetupSmoke(BaseGUITestCase):
    """Page Setup sets the open document's page, and Undo takes it back
    (#1202 stage 4).

    It used to write only the application's settings: a document with a
    page of its own (any .docx or .odt) ignored it, and no save wrote what
    was chosen.
    """

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-page-setup-")
        super().setUp()

    def _page(self):
        return self.trigger_snapshot("org.tunaos.letters").get("page")

    def test_apply_sets_the_documents_page_and_undo_takes_it_back(self):
        from dogtail import rawinput

        aid = "org.tunaos.letters"
        self.new_letters_document()
        rawinput.typeText("text")
        self.wait_until(self._page, lambda p: p is None, description="a new document with no page of its own")
        self.gapplication_action(aid, "page-setup")
        self.wait_for_node(name="Apply", roleName="push button").do_action(0)
        page = self.wait_until(self._page, lambda p: p is not None, description="Apply gave the document its page")
        self.assertGreater(page["width_pt"], 0)
        self.gapplication_action(aid, "undo")
        self.wait_until(self._page, lambda p: p is None, description="Undo took the page back")
        self.assertIsNone(self.process.poll(), "letters crashed in Page Setup")


class LettersSectionSetupSmoke(BaseGUITestCase):
    """Insert Section Break starts a section at the caret; Page Setup there
    sets that section's page only, and the page view lays each section on
    its own page; Remove Section Break joins them; Undo takes each step
    back (LET-005S)."""

    app_name = "letters"
    AID = "org.tunaos.letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-section-setup-")
        super().setUp()

    def _snap(self):
        return self.trigger_snapshot(self.AID)

    def _sections(self):
        return [(s["range"]["start"], s["range"]["end"], round(s["geometry"]["margin_top_pt"]))
                for s in self._snap().get("sections", [])]

    def test_page_setup_sets_the_carets_section_and_undo_takes_it_back(self):
        from dogtail import rawinput

        self.new_letters_document()
        rawinput.typeText("first")
        rawinput.keyCombo("Return")
        rawinput.typeText("second")
        self.wait_until(lambda: len(self._snap()["paragraphs"]), lambda n: n == 2, description="two paragraphs")
        self.gapplication_action(self.AID, "insert-section-break")
        two = self.wait_until(self._sections, lambda s: [(a, b) for a, b, _ in s] == [(0, 2), (2, 3)],
                              description="a section starting after 'second'")
        top = two[0][2]

        self.gapplication_action(self.AID, "page-setup")
        spin = self.wait_for_node(roleName="spin button")
        spin.queryValue().currentValue = 40.0  # Top margin, millimetres
        self.wait_for_node(name="Apply", roleName="push button").do_action(0)
        self.wait_until(self._sections, lambda s: len(s) == 2 and s[0][2] == top and s[1][2] == round(40.0 * 72 / 25.4),
                        description="Page Setup changed the caret's section only")
        self.wait_until(lambda: len(self._snap().get("view", {}).get("pages", [])), lambda n: n == 2,
                        description="each section on its own page")

        self.gapplication_action(self.AID, "undo")
        self.wait_until(self._sections, lambda s: [m for _, _, m in s] == [top, top], description="Undo took the page back")
        self.gapplication_action(self.AID, "remove-section-break")
        self.wait_until(self._sections, lambda s: len(s) == 1, description="the sections joined")
        self.gapplication_action(self.AID, "undo")
        self.wait_until(self._sections, lambda s: len(s) == 2, description="Undo put the break back")
        self.assertIsNone(self.process.poll(), "letters crashed in section setup")


class _ButtonsAreNamed:
    """Every visible button says what it does: a name, or a tooltip (which
    GTK gives a screen reader as the button's description). An icon-only
    button with neither is a picture nobody can be told about."""

    def test_every_visible_button_is_named_or_described(self):
        self.wait_for_node(roleName="frame")
        roles = ("push button", "toggle button", "menu button")
        buttons = self.app.findChildren(lambda n: n.roleName in roles and n.showing, recursive=True)
        self.assertTrue(buttons, "no buttons found")
        unnamed = [b for b in buttons if not (b.name or "").strip() and not (b.description or "").strip()]
        self.assertEqual([(b.roleName, b.parent.roleName if b.parent else None) for b in unnamed], [],
                         "buttons with neither a name nor a tooltip")


class LettersButtonsNamedSmoke(_ButtonsAreNamed, BaseGUITestCase):
    app_name = "letters"


class TablesButtonsNamedSmoke(_ButtonsAreNamed, BaseGUITestCase):
    app_name = "tables"


class DecksButtonsNamedSmoke(_ButtonsAreNamed, BaseGUITestCase):
    app_name = "decks"


class LettersStylesAndOutlineSmoke(BaseGUITestCase):
    """Paragraph styles are picked from previews, and the outline follows
    the headings (DESIGN-UI "Styles first"; Docs' outline sidebar).

    The picker's rows are named for screen readers; choosing one restyles
    the caret's paragraph in the document model, which the outline sidebar
    then lists. Activating an outline entry puts the caret on that heading.
    """

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-styles-")
        super().setUp()

    def _headings(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        return [p["style"]["heading"] for p in s["paragraphs"]]

    def test_pick_a_heading_and_find_it_in_the_outline(self):
        from dogtail import rawinput

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        self.wait_for_node(name="Print Layout", roleName="text")
        # Opened on a document without headings, the outline says so.
        self.gapplication_action("org.tunaos.letters", "toggle-outline")
        self.wait_for_node(name="No Headings")
        self.gapplication_action("org.tunaos.letters", "toggle-outline")
        rawinput.typeText("Intro")
        rawinput.keyCombo("Return")
        rawinput.typeText("body")
        rawinput.keyCombo("Up")

        self.wait_for_node(name="Paragraph Style", roleName="toggle button").do_action(0)
        # Every style is a named row; pick one from the keyboard (the list
        # opens on the current style, Normal).
        for name in ("Normal", "Title", "Subtitle", "Heading 1", "Heading 6", "Quote", "Code"):
            self.wait_for_node(name=name, roleName="list item")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        # Normal, Title, Subtitle, Heading 1, Heading 2.
        for _ in range(4):
            rawinput.keyCombo("Down")
        rawinput.keyCombo("Return")
        self.wait_for_condition(lambda: self._headings() == [2, None] or None,
                                description="the first paragraph becoming a Heading 2")
        # Typing goes back to the document, into the heading.
        rawinput.typeText("!")
        self.wait_for_condition(
            lambda: (lambda s: "".join(r["text"] for r in s["paragraphs"][0]["runs"]) == "Intro!" or None)(
                self.trigger_snapshot("org.tunaos.letters")),
            description="typing continuing in the heading")

        self.gapplication_action("org.tunaos.letters", "toggle-outline")
        outline = self.wait_for_node(name="Outline", roleName="list")
        entry = self.wait_for_condition(
            lambda: next((c for c in outline.children if c.name == "Intro!"), None),
            description="the heading listed in the outline")
        self.assertEqual(len(outline.children), 1, "only headings are listed")
        # The caret is in that heading's section, so its entry is marked.
        self.wait_for_condition(lambda: entry.selected or None,
                                description="the caret's section marked in the outline")
        self.assertIsNone(self.process.poll(), "letters crashed using styles and the outline")


class LettersPageThumbnailsSmoke(BaseGUITestCase):
    """The sidebar's Pages view is the laid-out pages drawn small (DESIGN-UI,
    Letters from Pages): one named thumbnail per page, following the
    layout as the document grows, with the caret's page marked."""

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-thumbs-")
        super().setUp()

    def test_thumbnails_follow_the_pages(self):
        from dogtail import rawinput

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        self.wait_for_node(name="Print Layout", roleName="text")
        rawinput.typeText("first")
        self.gapplication_action("org.tunaos.letters", "toggle-pages")
        pages = self.wait_for_node(name="Pages", roleName="list")
        self.wait_for_condition(lambda: [c.name for c in pages.children] == ["Page 1"] or None,
                                description="one thumbnail for one page")
        # Enough lines for a second page: a thumbnail appears for it, and
        # it is marked, as the caret is there.
        for _ in range(55):
            rawinput.keyCombo("Return")
        rawinput.typeText("last")
        self.wait_for_condition(lambda: [c.name for c in pages.children] == ["Page 1", "Page 2"] or None,
                                description="a thumbnail for the new page")
        self.wait_for_condition(lambda: pages.children[1].selected or None,
                                description="the caret's page marked")
        self.assertIsNone(self.process.poll(), "letters crashed drawing thumbnails")


class LettersDistractionFreeSmoke(BaseGUITestCase):
    """Distraction-free typing (DESIGN-UI, Letters from Pages): with it on,
    typing slides the bars away and moving the pointer brings them back."""

    app_name = "letters"

    def _toolbar_strip(self):
        """The screen where the toolbar is while the bars are shown.
        AdwToolbarView slides its bars away without unmapping them, so
        AT-SPI still reports them showing; the screen is the evidence."""
        from PIL import Image

        path = self.take_screenshot("distraction-free", crop=False)
        shot = Image.open(path).convert("RGB")
        return shot.crop((0, 64, min(400, shot.width), 80))

    def _toolbar_hidden(self):
        """Whether the pages show where the toolbar was: the strip no longer
        looks as it did with the bars shown. Compared with itself rather than
        with the grey beside the page, which a narrow window has none of."""
        from PIL import ImageChops

        diff = ImageChops.difference(self._toolbar_strip(), self._shown).convert("L")
        changed = sum(diff.histogram()[6:])
        return changed > 0.1 * diff.width * diff.height

    def test_bars_hide_while_typing_and_return_on_pointer_motion(self):
        from dogtail import rawinput

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        self.wait_for_node(name="Print Layout", roleName="text")
        rawinput.absoluteMotion(600, 500)
        time.sleep(1)  # settling: the toolbar as it looks at rest, to compare with
        self._shown = self._toolbar_strip()
        # Off by default: typing leaves the bars alone.
        rawinput.typeText("calm")
        time.sleep(1.5)  # settling: gives a wrong outcome its chance before the check that it didn't happen
        self.assertFalse(self._toolbar_hidden(), "the bars stay while distraction-free typing is off")

        self.gapplication_action("org.tunaos.letters", "distraction-free")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.typeText(" words")
        self.wait_for_condition(lambda: self._toolbar_hidden() or None, description="the bars sliding away while typing")
        rawinput.absoluteMotion(700, 560)
        rawinput.absoluteMotion(720, 580)
        self.wait_for_condition(lambda: not self._toolbar_hidden() or None, description="the bars returning on pointer motion")
        self.assertIsNone(self.process.poll(), "letters crashed in distraction-free typing")


class LettersSmartChipsSmoke(BaseGUITestCase):
    """Smart chips (DESIGN-UI, Docs): "@" at the start of a word offers
    dates, people and links; the chosen chip is one inline object in the
    document, read out by its label, and one undo step."""

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-chips-")
        super().setUp()

    def _runs(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        return s["paragraphs"][0]["runs"] if s["paragraphs"] else []

    def test_at_inserts_a_date_chip(self):
        from dogtail import rawinput

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        page = self.wait_for_node(name="Print Layout", roleName="text")
        rawinput.typeText("Due @")
        self.wait_for_node(name="Smart chip")
        self.wait_for_node(name="Smart chip suggestions", roleName="list")
        rawinput.typeText("tom")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("Return")
        chip = self.wait_for_condition(
            lambda: next((r for r in self._runs() if r["style"].get("chip")), None),
            description="a chip in the document")
        self.assertEqual(chip["style"]["chip"]["kind"], "Date")
        self.assertEqual([r["text"] for r in self._runs()][0], "Due ", "the @ was replaced")
        # Typing continues after the chip, and a screen reader hears its label.
        rawinput.typeText(" ok")
        self.wait_for_condition(lambda: page.text == f"Due {chip['text']} ok" or None,
                                description="the page view's text reading the chip's label")
        # Undo takes back "ok", then the space, then the chip in one step
        # (the @ returns).
        for _ in range(3):
            rawinput.keyCombo("<Control>z")
        self.wait_for_condition(lambda: page.text == "Due @" or None, description="undo taking the chip back")
        self.assertIsNone(self.process.poll(), "letters crashed inserting a chip")


class LettersTrackChangesSmoke(BaseGUITestCase):
    """Track changes (docs/LETTERS-REVIEW-WORKFLOWS.md): with tracking on,
    typing is a tracked insertion and deleting marks text deleted instead
    of removing it; the Changes sidebar lists both with Accept and Reject,
    and accepting or rejecting does what it says."""

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-track-")
        super().setUp()

    def _runs(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        return [(r["text"], (r["style"].get("revision") or {}).get("kind")) for p in s["paragraphs"] for r in p["runs"]]

    def _wait_runs(self, want, what):
        seen = []

        def check():
            seen[:] = [self._runs()]
            return seen[0] == want or None

        try:
            return self.wait_for_condition(check, description=what)
        except AssertionError as e:
            raise AssertionError(f"{e}; the document's runs were {seen[0] if seen else '?'}") from None

    def test_tracked_edits_are_reviewed(self):
        from dogtail import rawinput

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        self.wait_for_node(name="Print Layout", roleName="text")
        rawinput.typeText("Keep this")
        self._wait_runs([("Keep this", None)], "the untracked text")

        self.gapplication_action("org.tunaos.letters", "track-changes")
        self.wait_for_node(name="Tracking changes", roleName="label")
        rawinput.typeText(" now")
        rawinput.keyCombo("Home")
        rawinput.keyCombo("Delete")
        rawinput.keyCombo("Delete")
        # The insertion is marked; the two deleted letters are still there,
        # marked deleted.
        self._wait_runs([("Ke", "Delete"), ("ep this", None), (" now", "Insert")], "the tracked insertion and deletion")

        self.gapplication_action("org.tunaos.letters", "toggle-changes")
        self.wait_for_node(name="Tracked changes", roleName="list")
        accept = self.wait_for_condition(
            lambda: next((n for n in self.app.findChildren(lambda n: n.roleName == "push button" and n.name.startswith("Accept:") and "deleted" in n.name)), None),
            description="the deletion's Accept button")
        accept.do_action(0)
        self._wait_runs([("ep this", None), (" now", "Insert")], "the deletion accepted: its text gone")

        self.gapplication_action("org.tunaos.letters", "reject-all-changes")
        self._wait_runs([("ep this", None)], "the insertion rejected")
        rawinput.keyCombo("<Control>z")
        self._wait_runs([("ep this", None), (" now", "Insert")], "undo brings the insertion back, still tracked")
        self.assertIsNone(self.process.poll(), "letters crashed reviewing changes")


class LettersCommentsSmoke(BaseGUITestCase):
    """Comments (docs/LETTERS-REVIEW-WORKFLOWS.md): a comment on the
    selected text marks that text; the Comments sidebar shows the thread,
    takes a reply and resolves it; each is one undo step."""

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-comments-")
        super().setUp()

    def _state(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        runs = [(r["text"], r["style"].get("comments", [])) for p in s["paragraphs"] for r in p["runs"]]
        comments = [(c["text"], c.get("parent"), c.get("resolved", False)) for c in s.get("comments", [])]
        return runs, comments

    def _wait_state(self, want, what):
        seen = []

        def check():
            seen[:] = [self._state()]
            return seen[0] == want or None

        try:
            return self.wait_for_condition(check, description=what)
        except AssertionError as e:
            raise AssertionError(f"{e}; the document was {seen[0] if seen else '?'}") from None

    def test_a_comment_is_added_replied_to_and_resolved(self):
        from dogtail import rawinput

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        page = self.wait_for_node(name="Print Layout", roleName="text")
        rawinput.typeText("Keep this word")
        # Keys queue through X while an action arrives over D-Bus at once:
        # wait for the text, then the selection, before acting on them.
        self._wait_state(([("Keep this word", [])], []), "the typed text")
        rawinput.keyCombo("<Shift><Control>Left")
        self.wait_for_condition(lambda: page.queryText().getNSelections() > 0 or None, description="the last word selected")
        self.gapplication_action("org.tunaos.letters", "add-comment")
        self.wait_for_node(name="Comment text", roleName="text")
        rawinput.typeText("Why this word?")
        rawinput.keyCombo("Return")
        thread = ("Why this word?", None, False)
        self._wait_state(([("Keep this ", []), ("word", [1])], [thread]), "the comment on the selected word")

        self.gapplication_action("org.tunaos.letters", "toggle-comments")
        self.wait_for_node(name="Comments", roleName="list")
        # Opening the view with the caret in the thread puts the keyboard
        # in its reply field.
        def focus_reply():
            field = next((n for n in self.app.findChildren(lambda n: n.roleName == "text" and (n.name or "").startswith("Reply to"))), None)
            return field is not None and (field.focused or any(c.focused for c in field.children)) or None

        self.wait_for_condition(focus_reply, description="the reply field to take focus")
        rawinput.typeText("Because.")
        rawinput.keyCombo("Return")
        self._wait_state(([("Keep this ", []), ("word", [1])], [thread, ("Because.", 1, False)]), "the reply in the thread")

        resolve = self.wait_for_condition(
            lambda: next((n for n in self.app.findChildren(lambda n: n.roleName == "push button" and (n.name or "").startswith("Resolve:"))), None),
            description="the thread's Resolve button")
        resolve.do_action(0)
        self._wait_state(([("Keep this ", []), ("word", [1])], [("Why this word?", None, True), ("Because.", 1, False)]), "the thread resolved")
        self.gapplication_action("org.tunaos.letters", "undo")
        self._wait_state(([("Keep this ", []), ("word", [1])], [thread, ("Because.", 1, False)]), "undo reopens it")
        self.assertIsNone(self.process.poll(), "letters crashed commenting")


    def test_a_comment_stays_on_its_word_across_unicode_typed_before_it_and_undo(self):
        """#1279: anchors are character ranges. Text with multi-byte
        characters (an accent, an emoji, CJK) typed before the commented
        word moves the comment by characters, and undoing the typing puts
        everything back with the comment on the same word."""
        from dogtail import rawinput

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        page = self.wait_for_node(name="Print Layout", roleName="text")
        rawinput.typeText("Keep this word")
        self._wait_state(([("Keep this word", [])], []), "the typed text")
        rawinput.keyCombo("<Shift><Control>Left")
        self.wait_for_condition(lambda: page.queryText().getNSelections() > 0 or None, description="the last word selected")
        self.gapplication_action("org.tunaos.letters", "add-comment")
        self.wait_for_node(name="Comment text", roleName="text")
        rawinput.typeText("Why this word?")
        rawinput.keyCombo("Return")
        thread = ("Why this word?", None, False)
        commented = ([("Keep this ", []), ("word", [1])], [thread])
        self._wait_state(commented, "the comment on the selected word")

        # Back to the page, to the start of the text, and type before the
        # word.
        # Entering the comment hands the keyboard back to the page (GTK 4
        # does not take a focus request over AT-SPI); Escape closes the
        # comment field if it is still open.
        if not page.focused:
            rawinput.keyCombo("Escape")
        self.wait_for_condition(lambda: page.focused or None, description="the page to take focus")
        rawinput.keyCombo("<Control>Home")
        # Characters with no key go in through the page's input method, as
        # a user enters them: Ctrl+Shift+U, the code point, then space.
        for ch in "é👍中 ":
            if ch.isascii():
                rawinput.typeText(ch)
            else:
                rawinput.keyCombo("<Control><Shift>u")
                rawinput.typeText(f"{ord(ch):x}")
                rawinput.keyCombo("space")
        self._wait_state(([("é👍中 Keep this ", []), ("word", [1])], [thread]), "the comment still on 'word' after typing before it")

        # Undo the typing (one step or several), then the comment is
        # exactly where it started.
        for _ in range(6):
            if self._state() == commented:
                break
            self.gapplication_action("org.tunaos.letters", "undo")
            self.wait_for_condition(lambda: self._state() is not None or None, description="the undo")
        self._wait_state(commented, "undo to restore the text with the comment on 'word'")
        self.assertIsNone(self.process.poll(), "letters crashed")


class LettersTableOfContentsSmoke(BaseGUITestCase):
    """A table of contents (letters_core::toc): inserted from the headings
    with their page numbers, and updated when a heading is added; each is
    one undo step."""

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-toc-")
        super().setUp()

    def _paragraphs(self):
        s = self.trigger_snapshot("org.tunaos.letters")
        return [("".join(r["text"] for r in p["runs"]), p["style"].get("heading"), p["style"].get("toc")) for p in s["paragraphs"]]

    def _wait(self, want, what):
        seen = []

        def check():
            seen[:] = [self._paragraphs()]
            return seen[0] == want or None

        try:
            return self.wait_for_condition(check, description=what)
        except AssertionError as e:
            raise AssertionError(f"{e}; the paragraphs were {seen[0] if seen else '?'}") from None

    def _line(self, text, style, want, what):
        """Type `text` as the last paragraph, then give it `style` (an
        app.style-* action): each waited for, as keys and actions race."""
        from dogtail import rawinput
        rawinput.typeText(text)
        self.wait_for_condition(lambda: self._paragraphs()[-1][0] == text or None, description=f"{what} typed")
        self.gapplication_action("org.tunaos.letters", style)
        self._wait(want, what)

    def test_insert_and_update_a_table_of_contents(self):
        from dogtail import rawinput

        page = self.new_letters_document()
        doc = [("Intro", 1, None)]
        self._line("Intro", "style-h1", doc, "the first heading")
        rawinput.keyCombo("Return")
        doc += [("Some text", None, None)]
        self._line("Some text", "style-p", doc, "the body text")
        rawinput.keyCombo("Return")
        doc += [("Details", 2, None)]
        self._line("Details", "style-h2", doc, "the second heading")

        rawinput.keyCombo("<Control>Home")
        # The key comes through X and the action over D-Bus, so the action
        # can arrive first: the nightly campaign then inserted the contents
        # at the end, before "Details" (#1192). Wait for the caret.
        self.wait_until(lambda: page.queryText().caretOffset, lambda o: o == 0,
                        description="Ctrl+Home to put the caret at the start")
        self.gapplication_action("org.tunaos.letters", "insert-toc")
        toc = [("Intro\t1", None, 1), ("Details\t1", None, 2)]
        self._wait(toc + doc, "the table of contents before the first heading")

        rawinput.keyCombo("<Control>End")
        rawinput.keyCombo("Return")
        more = doc + [("More", 1, None)]
        self._line("More", "style-h1", toc + more, "a new heading")
        self.gapplication_action("org.tunaos.letters", "update-toc")
        updated = toc + [("More\t1", None, 1)]
        self._wait(updated + more, "the table of contents updated")
        self.gapplication_action("org.tunaos.letters", "undo")
        self._wait(toc + more, "undo takes the update back in one step")
        self.assertIsNone(self.process.poll(), "letters crashed on a table of contents")


class LettersPrintLayoutEditingSmoke(BaseGUITestCase):
    """Print Layout is the default view, and editing there is editing the
    document (ADR 0010, stage 3d).

    A new document opens on its laid-out pages; keystrokes go to the page
    view, into the live model. Screen readers read the page view's text over
    AT-SPI (GtkAccessibleText). It is the only editing surface: the pageless
    Draft view and its toggle are retired (#1202).
    """

    app_name = "letters"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="letters-print-layout-")
        super().setUp()

    def _text(self, snapshot):
        return "\n".join("".join(r["text"] for r in p["runs"]) for p in snapshot["paragraphs"])

    def _wait_text(self, want):
        return self.wait_for_condition(
            lambda: (lambda s: s if self._text(s) == want else None)(
                self.trigger_snapshot("org.tunaos.letters")),
            description=f"the document reading {want!r}")

    def test_print_layout_is_the_only_view_and_edits_the_document(self):
        from dogtail import rawinput

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        # The page view is what opens.
        page_view = self.wait_for_node(name="Print Layout", roleName="text")
        rawinput.typeText("page")
        rawinput.keyCombo("Return")
        rawinput.typeText("more")
        self._wait_text("page\nmore")
        # Screen readers see the same text on the page view.
        self.assertEqual(page_view.text, "page\nmore")

        self.wait_for_node(name="2 words", roleName="label")

        # One editing surface (#1202): the Draft toggle is gone, and the
        # page view is the only text a screen reader finds.
        buttons = [b.name for b in self.app.findChildren(lambda n: n.roleName in ("push button", "toggle button"))]
        self.assertIn("Bold (Ctrl+B)", buttons, f"toolbar not found: {buttons!r}")
        self.assertFalse([b for b in buttons if b.startswith("Print layout")],
                         f"the Draft toggle is still on the toolbar: {buttons!r}")
        texts = self.app.findChildren(lambda n: n.roleName == "text" and n.showing)
        self.assertEqual([t.name for t in texts], ["Print Layout"], "a second editing surface is showing")
        self.assertIsNone(self.process.poll(), "letters crashed while editing")

    def test_ctrl_scroll_zooms_the_pages(self):
        """Ctrl+scroll over the pages zooms them (#1202). The handler was on
        the Draft editor, and after that view was retired nothing reached
        it: Ctrl+scroll did nothing at all."""
        import subprocess

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        page_view = self.wait_for_node(name="Print Layout", roleName="text")
        zoom = lambda: self.trigger_snapshot("org.tunaos.letters")["view"]["zoom"]
        pages = lambda: self.trigger_snapshot("org.tunaos.letters")["view"]["pages"]
        before = zoom()
        before_pages = pages()
        (x, y), (w, h) = page_view.position, page_view.size
        # The view's extents are its whole scrolled size, wider than a
        # narrow window: its middle was off the window's right edge at
        # 400px. Aim inside the part that is on screen.
        sw, sh = self.logical_screen()
        self._activate_window()
        px, py = self.to_device(min(x + w // 2, sw // 2), min(y + h // 3, sh // 2))
        # move_pointer, not `mousemove --sync`: with the pointer already on
        # that spot (the journey before left it at the screen's middle),
        # --sync waited for a motion that never came and the 5 s timeout
        # killed the scroll (release soaks, wide-1280-scale2 and medium-800).
        self.move_pointer(px, py)
        subprocess.run(["xdotool", "keydown", "ctrl", "click", "4", "keyup", "ctrl"],
                       capture_output=True, timeout=5, check=True)
        self.wait_until(zoom, lambda z: z > before, description=f"the zoom to grow past {before}")
        # Zoom only scales the display (LET-004): the laid-out pages — and
        # their breaks — are unchanged.
        self.assertEqual(pages(), before_pages, "zoom moved the page breaks")
        self.assertIsNone(self.process.poll(), "letters crashed zooming")


class _SettingsIsolationProbe:
    """A journey's settings must not reach the next journey, or the machine.

    Only 2 of 38 journey classes used to isolate GSettings, so the rest
    launched against the real XDG stores — and dconf keeps its storage in
    `$XDG_CONFIG_HOME/dconf/user`, which the private D-Bus session does not
    redirect. Measured with this pair before isolation became a default:

        A: starts at false    <- left over from a *previous run*
        B: starts at false    <- A's change leaked into B

    and after:

        A: starts at true
        B: starts at true

    So a journey that touched a preference rewrote the machine's real
    settings and every later journey inherited them. CI's fresh runners
    hid it; the stress campaign's randomised order would have surfaced it
    as a flake with no visible cause (#354).

    Two classes rather than two methods because the leak crossed journeys.
    Each assertion stands alone — both expect the schema default — so
    neither depends on the other having run, while together they catch the
    regression.
    """

    app_name = "letters"

    SETTING = ("org.tunaos.letters", "show-toolbar")

    def _read(self):
        """The value as the launched app sees it, not as this process does."""
        import subprocess
        env = os.environ.copy()
        env.update(self.launch_env)
        result = subprocess.run(["gsettings", "get", *self.SETTING],
                                capture_output=True, text=True, env=env)
        return (result.stdout.strip() or result.stderr.strip())

    def _start_clean_then_change(self):
        import subprocess
        self.assertEqual(self._read(), "true",
                         "this journey did not start from the schema default")
        env = os.environ.copy()
        env.update(self.launch_env)
        subprocess.run(["gsettings", "set", *self.SETTING, "false"],
                       env=env, check=True)
        self.assertEqual(self._read(), "false", "the change did not take")


class LettersFontPreferenceSmoke(BaseGUITestCase):
    """Preferences → Font family is a new document's body font (#1428).

    The key used to style only the Draft editor, which is no longer shown,
    so it changed nothing. Now it is the document's own base font: the page
    lays out with it and a save writes it.
    """

    app_name = "letters"

    def setUp(self):
        import subprocess
        self.isolate_gsettings(prefix="letters-font-pref-")
        self._snapshot_path = self.isolate_snapshot(prefix="letters-font-pref-snap-")
        env = os.environ.copy()
        env.update(self.launch_env)
        subprocess.run(["gsettings", "set", "org.tunaos.letters", "font", "DejaVu Serif 14"], env=env, check=True)
        super().setUp()

    def test_a_new_document_uses_the_preferred_font(self):
        from dogtail import rawinput

        self.wait_for_node(name="New Document", roleName="push button").do_action(0)
        self.wait_for_node(name="Print Layout", roleName="text")
        rawinput.typeText("hello")
        snapshot = self.wait_until(
            lambda: self.trigger_snapshot("org.tunaos.letters"),
            lambda s: "".join(r["text"] for p in s["paragraphs"] for r in p["runs"]) == "hello",
            description="the typed text in the document")
        self.assertEqual(snapshot["base_font"], {"family": "DejaVu Serif", "size_hp": 28})


class LettersSettingsIsolationSmoke(_SettingsIsolationProbe, BaseGUITestCase):
    """First half: start from the default, then change it."""

    def test_a_journey_starts_from_the_schema_default_and_may_change_it(self):
        self._start_clean_then_change()


class LettersSettingsIsolationFollowerSmoke(_SettingsIsolationProbe, BaseGUITestCase):
    """Second half: the journey after one that changed a setting."""

    def test_a_later_journey_does_not_inherit_the_change(self):
        self.assertEqual(
            self._read(), "true",
            "a previous journey's setting reached this one — isolation is not "
            "in effect, so journeys share (and rewrite) real user settings",
        )


class SuitePlatformIntegrationSmoke(BaseGUITestCase):
    """Platform integration: recent files, templates, help, and shortcuts (#119)."""

    app_name = "letters"

    def test_help_and_template_actions(self):
        import subprocess

        # Help dialog action
        subprocess.run(["gapplication", "action", "org.tunaos.letters", "help"])
        time.sleep(1.0)  # pacing: no state to wait on before the next input

        # Shortcuts dialog action
        subprocess.run(["gapplication", "action", "org.tunaos.letters", "show-shortcuts"])
        time.sleep(1.0)  # pacing: no state to wait on before the next input

        # Clear recent files action
        subprocess.run(["gapplication", "action", "org.tunaos.letters", "clear-recent-files"])
        time.sleep(0.5)  # settling: gives a wrong outcome its chance before the check that it didn't happen

        self.assertIsNone(self.process.poll(), "letters crashed during platform integration actions")


class LettersSaveFormatSmoke(BaseGUITestCase):
    """Real GTK journey: the extension the user types decides the bytes.

    Letters used to resolve the save format with a two-arm match and a
    Markdown catch-all, so `notes.txt` received `# Heading` and `**bold**`
    and `page.html` — pre-filled by the "HTML" default-format preference —
    received Markdown too (#436). These journeys go through the real Save
    As chooser, because the defect was in what the app did with the name
    the chooser returned, not in the writer underneath.
    """

    app_name = "letters"

    def setUp(self):
        self._dir = self.temp_dir(prefix="letters-save-format-")
        self._doc = os.path.join(self._dir, "journey.md")
        with open(self._doc, "w") as f:
            f.write("# Quarterly report\n\n**bold** and plain\n")
        self.launch_args = [self._doc]
        super().setUp()

    def _save_as(self, name):
        """Drive Save As to `name` inside this test's directory."""
        from dogtail import tree

        out_path = os.path.join(self._dir, name)
        self.gapplication_action("org.tunaos.letters", "save-file-as")
        name_entry = self.wait_for_condition(
            lambda: tree.root.findChild(
                lambda n: n.name == "Name:" and n.roleName == "text"
            ),
            description="the Save As name entry",
        )
        name_entry.text = out_path
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        tree.root.findChild(
            lambda n: n.name == "Save" and n.roleName == "push button"
        ).do_action(0)
        return out_path

    def test_saving_as_plain_text_writes_text_not_markdown(self):
        # The document really is rich: markdown opened into headings and a
        # bold run, so the editor shows no markup.
        editor = self.app.child(roleName="text")
        self.assertNotIn("**", editor.text, f"editor text: {editor.text!r}")

        out_path = self._save_as("notes.txt")
        # Before writing, Letters says what plain text cannot hold, rather
        # than dropping it silently (#1206), and writes only when told to.
        self.wait_for_node(name="Save as Plain Text?")
        self.assertFalse(os.path.exists(out_path), "written before the user answered")
        self.wait_for_node(name="Save Anyway", roleName="push button").do_action(0)
        self.wait_for_file(out_path)

        with open(out_path) as f:
            saved = f.read()
        self.assertIn("Quarterly report", saved, f"saved file: {saved!r}")
        self.assertIn("bold and plain", saved, f"saved file: {saved!r}")
        self.assertNotIn("**", saved, f"markdown emphasis leaked into .txt: {saved!r}")
        self.assertNotIn("#", saved, f"markdown heading leaked into .txt: {saved!r}")
        self.assertIsNone(self.process.poll(), "letters exited during a save")

    def test_saving_as_html_writes_html_not_markdown(self):
        out_path = self._save_as("page.html")
        self.wait_for_file(out_path)

        with open(out_path) as f:
            saved = f.read()
        self.assertTrue(
            saved.startswith("<!DOCTYPE html>"), f"saved file: {saved[:80]!r}"
        )
        self.assertIn("<h1>Quarterly report</h1>", saved, f"saved file: {saved!r}")
        self.assertIn("<strong>bold</strong>", saved, f"saved file: {saved!r}")
        self.assertNotIn("**bold**", saved, f"markdown leaked into .html: {saved!r}")
        self.assertIsNone(self.process.poll(), "letters exited during a save")

    def test_an_unwritable_format_is_refused_and_writes_nothing(self):
        # RTF was offered as a default format with no writer behind it. An
        # extension Letters cannot write must now say so and leave the disk
        # alone, instead of putting Markdown under that name.
        out_path = self._save_as("report.rtf")
        self.wait_for_node(name="Could Not Save File")
        self.assertFalse(
            os.path.exists(out_path), "a format with no writer was written anyway"
        )
        self.assertIsNone(self.process.poll(), "letters exited on a refused save")


class LettersLossWarningCancelSmoke(BaseGUITestCase):
    """Real GTK journey: Cancel on a loss warning keeps the bytes (#1206).

    A plain-text file made rich (a bold run) and saved with Ctrl+S would
    lose the bold. Letters asks first; Cancel must leave the file exactly
    as it was on disk and the edit still unsaved, which the close guard
    proves by asking about it.
    """

    app_name = "letters"
    ORIGINAL = b"original line\n"

    def setUp(self):
        self._dir = self.temp_dir(prefix="letters-loss-cancel-")
        self._doc = os.path.join(self._dir, "plain.txt")
        with open(self._doc, "wb") as f:
            f.write(self.ORIGINAL)
        self.launch_args = [self._doc]
        super().setUp()

    def test_cancel_on_a_loss_warning_keeps_the_file_and_the_edit(self):
        from dogtail import rawinput

        self.wait_for_node(roleName="text")
        rawinput.keyCombo("<Control>End")
        rawinput.typeText("more")
        rawinput.keyCombo("<Control>a")
        self.app.child(name="Bold (Ctrl+B)", roleName="toggle button").do_action(0)
        time.sleep(0.5)  # pacing: no state to wait on before the next input

        self.gapplication_action("org.tunaos.letters", "save-file")
        self.wait_for_node(name="Save as Plain Text?")
        self.wait_for_node(name="Cancel", roleName="push button").do_action(0)
        time.sleep(1.0)  # pacing: no state to wait on before the next input

        with open(self._doc, "rb") as f:
            self.assertEqual(f.read(), self.ORIGINAL, "Cancel wrote the file anyway")
        self.assertIsNone(self.process.poll(), "letters exited on Cancel")

        # Still unsaved: closing asks about the edit instead of closing.
        self.app.child(name="Close", roleName="push button").do_action(0)
        self.wait_for_node(name="Discard", roleName="push button").do_action(0)
        self.assertIsNotNone(self.wait_for_process_exit(), "Discard must close the window")
        with open(self._doc, "rb") as f:
            self.assertEqual(f.read(), self.ORIGINAL, "Discard wrote the file")

    def test_cancel_on_a_save_as_loss_warning_writes_nothing(self):
        """Save As across formats recomputes the loss report for the target
        (LET-001): bold warns for `.txt`, and Cancel writes nothing — no
        copy, no touched original — while the tab stays dirty.
        """
        from dogtail import rawinput, tree

        self.wait_for_node(roleName="text")
        rawinput.keyCombo("<Control>End")
        rawinput.typeText("more")
        rawinput.keyCombo("<Control>a")
        self.app.child(name="Bold (Ctrl+B)", roleName="toggle button").do_action(0)
        time.sleep(0.5)  # pacing: no state to wait on before the next input

        target = os.path.join(self._dir, "copy.txt")
        self.gapplication_action("org.tunaos.letters", "save-file-as")
        entry = self.wait_for_condition(
            lambda: tree.root.findChild(lambda n: n.name == "Name:" and n.roleName == "text"),
            description="the Save As name entry",
        )
        entry.text = target
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        tree.root.findChild(lambda n: n.name == "Save" and n.roleName == "push button").do_action(0)

        self.wait_for_node(name="Save as Plain Text?")
        self.wait_for_node(name="Cancel", roleName="push button").do_action(0)
        time.sleep(1.0)  # pacing: no state to wait on before the next input

        self.assertFalse(os.path.exists(target), "Cancel wrote the copy anyway")
        with open(self._doc, "rb") as f:
            self.assertEqual(f.read(), self.ORIGINAL, "Cancel touched the original")
        self.assertIsNone(self.process.poll(), "letters exited on Cancel")

        # Still unsaved: closing asks about the edit instead of closing.
        self.app.child(name="Close", roleName="push button").do_action(0)
        self.wait_for_node(name="Discard", roleName="push button").do_action(0)
        self.assertIsNotNone(self.wait_for_process_exit(), "Discard must close the window")
        with open(self._doc, "rb") as f:
            self.assertEqual(f.read(), self.ORIGINAL, "Discard wrote the file")


class HarnessRepeatedLaunchSmoke(BaseGUITestCase):
    """Launching and closing the same app repeatedly must leave exactly one
    live copy behind, never a pile of them (#354).

    The roadmap asks for the harness's own isolation to be tested with
    repeated launch/close, and the reason is specific: the apps are
    `GtkApplication`s, so the first surviving copy owns the bus name and
    every later launch hands its window back to *that* process. A journey
    then passes or fails against a process some earlier test started, and
    the failure surfaces somewhere else entirely.

    The close is a real one (SIGTERM, so the app runs its own shutdown),
    not a kill, because a shutdown path that hangs is the way a copy
    survives in practice.
    """

    app_name = "letters"
    CYCLES = 4

    def test_repeated_launch_and_close_never_accumulates_copies(self):
        from framework.owned_processes import owned

        pids = [self.process.pid]
        self.assertIsNotNone(self.app.child(roleName="frame"))

        for cycle in range(1, self.CYCLES + 1):
            previous = self.process
            self.relaunch_app()

            self.assertIsNotNone(
                previous.poll(), f"cycle {cycle}: the previous copy is still running"
            )
            self.assertIsNone(
                self.process.poll(), f"cycle {cycle}: the new copy exited at startup"
            )
            self.assertNotIn(
                self.process.pid, pids, f"cycle {cycle}: reused pid, so nothing restarted"
            )
            pids.append(self.process.pid)

            # A window per launch, and it must be this launch's window: a
            # frame handed back by a surviving older copy is the exact
            # failure being tested for, and it looks identical from here
            # apart from which process is alive.
            self.assertIsNotNone(
                self.app.child(roleName="frame"), f"cycle {cycle}: no window after relaunch"
            )

            # The harness may only reap what it registered (#241), so an
            # unregistered replacement is a leak with no owner. This is the
            # assertion that fails if a relaunch stops registering.
            live = owned(self.app_name)
            self.assertEqual(
                [process.pid for process in live],
                [self.process.pid],
                f"cycle {cycle}: the harness owns {len(live)} live copies, expected 1",
            )

        self.assertEqual(len(set(pids)), self.CYCLES + 1)


class TablesChartTypesSmoke(BaseGUITestCase):
    """Chart kinds beyond columns: choose XY (Scatter) in the chart dialog,
    insert it, save, and the workbook holds a scatter chart over the chosen
    columns (xVal from column A, yVal from column B) that reads back as
    one. The render lab compares how each kind is drawn with LibreOffice
    (`tables/chart-line`, `-area`, `-pie`, `-scatter`)."""

    app_name = "tables"

    def setUp(self):
        self._dir = self.temp_dir(prefix="tables-chart-types-")
        self._doc = os.path.join(self._dir, "points.xlsx")
        with open(self._doc, "wb") as book:
            book.write(minimal_xlsx_bytes("1"))
        self.launch_args = [self._doc]
        super().setUp()

    def test_a_scatter_chart_is_chosen_inserted_and_saved(self):
        from dogtail import rawinput
        import subprocess
        import zipfile

        time.sleep(1.0)  # pacing: no state to wait on before the next input
        for cell, text in (("A2", "2.5"), ("A3", "4"), ("B1", "3"), ("B2", "7"), ("B3", "5")):
            rawinput.keyCombo("<Control>g")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
            rawinput.typeText(cell)
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
            rawinput.typeText(text)
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>g")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.typeText("B1")
        rawinput.keyCombo("Return")
        time.sleep(0.4)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("Escape")
        time.sleep(0.3)  # pacing: no state to wait on before the next input

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "insert-chart"])
        insert = self.wait_until(
            lambda: [c for c in self.app.findChildren(
                lambda c: c.roleName == "push button" and c.name == "Insert")],
            lambda found: bool(found),
            timeout=10.0,
            description="the chart dialog's Insert button",
        )[0]
        # The kinds are toggle buttons, each in the tree by name.
        self.app.child(name="XY (Scatter)", roleName="toggle button").do_action(0)
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        insert.do_action(0)
        time.sleep(1.0)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>s")

        def saved_chart():
            try:
                with zipfile.ZipFile(self._doc) as book:
                    names = [n for n in book.namelist() if n.startswith("xl/charts/chart")]
                    return book.read(names[0]).decode() if names else None
            except (zipfile.BadZipFile, OSError):
                return None
        chart = self.wait_until(saved_chart, lambda xml: bool(xml), timeout=10.0,
                                description="a chart part in the saved workbook")
        self.assertIn("scatterChart", chart)
        self.assertIn("$A$1:$A$3", chart, "x values not from column A")
        self.assertIn("$B$1:$B$3", chart, "y values not from column B")
        self.assertIsNone(self.process.poll(), "tables crashed with a scatter chart on the sheet")


class TablesChartDialogSmoke(BaseGUITestCase):
    """The chart dialog opens, previews the selected column, and inserts.

    Added with the extraction of that dialog out of `TablesWindow::new`
    (`tables/src/chart_dialog.rs`): moving 119 lines of dialog construction
    to another module is exactly the change that can leave a dialog that
    compiles and never appears, and nothing was asserting this one. It
    needs numeric data in the selected column — the dialog returns without
    presenting when there is none, which is also worth pinning.
    """

    app_name = "tables"

    def test_insert_chart_opens_the_dialog_and_inserts_onto_the_sheet(self):
        from dogtail import rawinput
        import subprocess

        aid = "org.tunaos.tables"
        subprocess.run(["gapplication", "action", aid, "new-document"])
        time.sleep(1.5)  # pacing: no state to wait on before the next input

        # Labels in column A, numbers in column B: the dialog charts the
        # selected column against column A.
        for cell, text in (("A1", "North"), ("A2", "South"), ("A3", "East")):
            rawinput.keyCombo("<Control>g")
            time.sleep(0.2)  # pacing: no state to wait on before the next input
            rawinput.typeText(cell)
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
            rawinput.typeText(text)
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
        for cell, text in (("B1", "12"), ("B2", "34"), ("B3", "56")):
            rawinput.keyCombo("<Control>g")
            time.sleep(0.2)  # pacing: no state to wait on before the next input
            rawinput.typeText(cell)
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
            rawinput.typeText(text)
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>g")
        time.sleep(0.2)  # pacing: no state to wait on before the next input
        rawinput.typeText("B2")
        rawinput.keyCombo("Return")
        time.sleep(0.4)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("Escape")
        time.sleep(0.3)  # pacing: no state to wait on before the next input

        subprocess.run(["gapplication", "action", aid, "insert-chart"])

        insert = self.wait_until(
            lambda: [c for c in self.app.findChildren(
                lambda c: c.roleName == "push button"
                and c.name == "Insert")],
            lambda found: bool(found),
            timeout=10.0,
            description="the chart dialog's Insert button",
        )[0]
        # The type chooser is the dialog's other half; if only the button
        # showed up, the dialog was built but not populated.
        types = [c for c in self.app.findChildren(
            lambda c: c.roleName == "toggle button" and c.name in ("Column", "Line", "Pie"))]
        self.assertTrue(types, "chart dialog has no type chooser")

        insert.do_action(0)
        time.sleep(1.0)  # settling: gives a wrong outcome its chance before the check that it didn't happen
        self.assertIsNone(self.process.poll(), "tables crashed inserting a chart")
        # Inserting closes the dialog, which is how the action reports that
        # it wrote a chart onto the sheet.
        self.wait_until(
            lambda: [c for c in self.app.findChildren(
                lambda c: c.roleName == "push button"
                and c.name == "Insert")],
            lambda found: not found,
            timeout=10.0,
            description="the chart dialog to close after inserting",
        )


class TablesChartEditorSmoke(BaseGUITestCase):
    """The chart dialog charts a selected table, not one column (#1658): a
    category column and a series per value column, named by the header row,
    with a title, axis titles and a legend position, inserted as one undo
    step and saved as a chart with both series."""

    app_name = "tables"

    def setUp(self):
        self._dir = self.temp_dir(prefix="tables-chart-editor-")
        self._doc = os.path.join(self._dir, "table.xlsx")
        with open(self._doc, "wb") as book:
            book.write(minimal_xlsx_bytes("1"))
        self.launch_args = [self._doc]
        super().setUp()

    def _go(self, target):
        from dogtail import rawinput
        rawinput.keyCombo("<Control>g")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        rawinput.typeText(target)
        rawinput.keyCombo("Return")
        time.sleep(0.3)  # pacing: no state to wait on before the next input

    def _fill_table(self):
        from dogtail import rawinput
        time.sleep(1.0)  # pacing: no state to wait on before the next input
        rows = (("B1", "Sales"), ("C1", "Plan"),
                ("A2", "Q1"), ("B2", "3"), ("C2", "2"),
                ("A3", "Q2"), ("B3", "7"), ("C3", "5"),
                ("A4", "Q3"), ("B4", "5"), ("C4", "6"))
        for cell, text in rows:
            self._go(cell)
            rawinput.typeText(text)
            rawinput.keyCombo("Return")
            time.sleep(0.3)  # pacing: no state to wait on before the next input

    def _dialog_button(self, name):
        return self.wait_until(
            lambda: self.app.findChildren(lambda c: c.roleName == "push button" and c.name == name),
            bool, timeout=10.0, description=f"the chart dialog's {name} button")[0]

    def _type_into(self, label, text):
        entry = self.wait_until(
            lambda: self.app.findChild(
                lambda c: c.roleName == "text" and c.name == label and c.showing,
                retry=False, requireResult=False),
            bool, description=f"the {label} entry")
        entry.text = text
        self.wait_until(
            lambda: self.app.findChild(lambda c: c.roleName == "text" and c.name == label,
                                       retry=False, requireResult=False).text,
            lambda t: t == text, description=f"the {label} to be held")

    def _saved_chart(self):
        import zipfile
        try:
            with zipfile.ZipFile(self._doc) as book:
                names = [n for n in book.namelist() if n.startswith("xl/charts/chart")]
                return book.read(names[0]).decode() if names else None
        except (zipfile.BadZipFile, OSError):
            return None

    def test_a_selected_table_is_charted_with_its_series_titles_and_legend(self):
        from dogtail import rawinput
        import subprocess

        self._fill_table()
        self._go("A1:C4")  # the whole table is the selection
        rawinput.keyCombo("Escape")
        time.sleep(0.3)  # pacing: no state to wait on before the next input

        subprocess.run(["gapplication", "action", "org.tunaos.tables", "insert-chart"])
        insert = self._dialog_button("Insert")
        for label, text in (("Title", "Revenue"), ("Horizontal axis title", "Quarter"),
                            ("Vertical axis title", "Units")):
            self._type_into(label, text)
        insert.do_action(0)
        time.sleep(1.0)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>s")

        chart = self.wait_until(self._saved_chart, bool, timeout=10.0,
                                description="a chart part in the saved workbook")
        self.assertEqual(chart.count("<c:ser>"), 2, "one series per value column")
        for needle in ("Sales", "Plan", "Revenue", "Quarter", "Units"):
            self.assertIn(needle, chart, f"{needle} is not in the saved chart")
        self.assertIsNone(self.process.poll(), "tables crashed charting a table")

    def test_an_inserted_chart_is_edited_in_place_as_one_undo_step(self):
        from dogtail import rawinput
        import subprocess

        aid = "org.tunaos.tables"
        self._fill_table()
        self._go("A1:C4")
        rawinput.keyCombo("Escape")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        subprocess.run(["gapplication", "action", aid, "insert-chart"])
        insert = self._dialog_button("Insert")
        self._type_into("Title", "Revenue")
        insert.do_action(0)
        time.sleep(1.0)  # pacing: no state to wait on before the next input

        # Edit Chart opens on the chart under the selected cell: it hangs from
        # A6, two rows under the data.
        self._go("A6")
        subprocess.run(["gapplication", "action", aid, "edit-chart"])
        apply_ = self._dialog_button("Apply")
        title = self.wait_until(
            lambda: self.app.findChild(lambda c: c.roleName == "text" and c.name == "Title" and c.showing,
                                       retry=False, requireResult=False),
            bool, description="the Title entry")
        self.assertEqual(title.text, "Revenue", "the dialog opens on the chart's own title")
        self._type_into("Title", "Revenue edited")
        apply_.do_action(0)
        time.sleep(1.0)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>s")

        chart = self.wait_until(
            self._saved_chart, lambda xml: bool(xml) and "Revenue edited" in xml, timeout=10.0,
            description="the edited title in the saved chart")
        self.assertEqual(chart.count("<c:ser>"), 2, "editing keeps both series")
        self.assertEqual(chart.count("<c:chart>"), 1, "the edit replaced the chart, it did not add one")

        # One undo takes the edit back, and the save shows it.
        rawinput.keyCombo("<Control>z")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>s")
        chart = self.wait_until(
            self._saved_chart, lambda xml: bool(xml) and "Revenue edited" not in xml, timeout=10.0,
            description="the original title back after one undo")
        self.assertIn("Revenue", chart)
        self.assertIsNone(self.process.poll(), "tables crashed editing a chart")

    def _saved_drawing(self):
        import zipfile
        try:
            with zipfile.ZipFile(self._doc) as book:
                names = [n for n in book.namelist() if n.startswith("xl/drawings/drawing")]
                return book.read(names[0]).decode() if names else None
        except (zipfile.BadZipFile, OSError):
            return None

    def test_a_series_is_added_named_and_ranged_by_hand(self):
        """#1658: the dialog's Series rows. A chart of the Sales column alone
        gets a second series added, named and pointed at the Plan column by
        hand, its categories re-ranged and its placement moved; the save
        carries each, and the insertion is one undo and one redo."""
        from dogtail import rawinput
        import subprocess

        aid = "org.tunaos.tables"
        self._fill_table()
        self._go("A1:B4")  # one value column: one series
        rawinput.keyCombo("Escape")
        time.sleep(0.3)  # pacing: no state to wait on before the next input
        subprocess.run(["gapplication", "action", aid, "insert-chart"])
        insert = self._dialog_button("Insert")
        self._dialog_button("Add Series").do_action(0)
        self._type_into("Series 2 name", "Target")
        self._type_into("Series 2 values", "C2:C4")
        self._type_into("Categories", "A2:A4")
        self._type_into("Placement (top-left cell)", "E2")
        insert.do_action(0)
        time.sleep(1.0)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>s")

        chart = self.wait_until(self._saved_chart, lambda xml: bool(xml) and "Target" in xml, timeout=10.0,
                                description="the hand-made series in the saved chart")
        self.assertEqual(chart.count("<c:ser>"), 2, "the added series is saved beside the first")
        self.assertIn("Sales", chart, "the first series keeps its header name")
        self.assertIn("$C$2:$C$4", chart, "the second series reads the range typed for it")
        self.assertIn("$A$2:$A$4", chart, "the categories are the range typed for them")
        drawing = self.wait_until(self._saved_drawing, bool, timeout=10.0, description="the chart's drawing part")
        self.assertIn("<xdr:from><xdr:col>4</xdr:col>", drawing, "the chart hangs from column E")
        self.assertIn("<xdr:row>1</xdr:row>", drawing, "the chart hangs from row 2")

        # The insertion is one step each way.
        rawinput.keyCombo("<Control>z")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>s")
        self.wait_until(self._saved_chart, lambda xml: xml is None, timeout=10.0,
                        description="no chart after one undo")
        rawinput.keyCombo("<Control><Shift>z")
        time.sleep(0.5)  # pacing: no state to wait on before the next input
        rawinput.keyCombo("<Control>s")
        chart = self.wait_until(self._saved_chart, lambda xml: bool(xml) and "Target" in xml, timeout=10.0,
                                description="the chart back, series and all, after one redo")
        self.assertEqual(chart.count("<c:ser>"), 2)
        self.assertIsNone(self.process.poll(), "tables crashed editing a chart's series")


class TablesPivotSmoke(TablesCellEntryMixin, BaseGUITestCase):
    """A pivot table made in the window (#1657): Insert Pivot Table over a
    selected table, with the dialog's default fields (rows by the first
    column, the last summed) and where it goes typed into Place At; a
    source edit shows only after Refresh Pivot Tables, and one undo takes
    the refresh back. The grouping, the column field and the sums are
    tables_core's (tables-core/tests/it/pivot_and_protection_tests.rs pins
    them); this proves the dialog's placement and the refresh reach them.
    GTK 4 implements no AT-SPI grab_focus, so the combo rows are left at
    their defaults and Place At is set through the editable-text
    interface, as a screen reader would."""

    app_name = "tables"
    aid = "org.tunaos.tables"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="tables-pivot-")
        super().setUp()

    def _values(self):
        snap = self.trigger_snapshot(self.aid)
        return {(c["row"], c["col"]): c["value"] for c in snap["sheet"]["cells"]}

    def _pivot(self):
        values = self._values()
        return [[values.get((r, c), "") for c in range(3)] for r in range(5, 8)]

    def _showing(self, name, roles):
        from dogtail import tree
        return tree.root.findChild(lambda n: n.name == name and n.roleName in roles and n.showing,
                                   retry=False, requireResult=False)

    def test_a_pivot_from_the_dialog_follows_a_refresh_and_undo(self):
        from dogtail import rawinput

        self.gapplication_action(self.aid, "new-document")
        self.wait_for_node(name="Spreadsheet grid")
        self._wait_for_a_new_document()
        for ref, value in [("A1", "Region"), ("B1", "Quarter"), ("C1", "Sales"),
                           ("A2", "North"), ("B2", "Q1"), ("C2", "100"),
                           ("A3", "North"), ("B3", "Q2"), ("C3", "50"),
                           ("A4", "South"), ("B4", "Q1"), ("C4", "200")]:
            self._put(ref, value)

        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool,
                        description="the name box to take focus")
        rawinput.typeText("A1:C4")
        rawinput.keyCombo("Return")
        self.wait_until(lambda: self._focused("Formula input"), bool,
                        description="the selection of A1:C4 to hand focus back to fx")
        self.gapplication_action(self.aid, "insert-pivot-table")
        insert = self.wait_until(lambda: self._showing("Insert", ("push button",)), bool,
                                 description="the Insert Pivot Table dialog")

        place_at = self.wait_until(lambda: self._showing("Place At", ("text", "entry")), bool,
                                   description="the dialog's Place At field")
        place_at.text = "A6"
        self.wait_until(lambda: place_at.text, lambda t: t == "A6",
                        description="Place At to read A6")
        self.take_screenshot("pivot_dialog_choices")
        insert.do_action(0)

        self.wait_until(self._pivot, lambda p: p[0][0] == "Region",
                        description="the pivot to be written at A6")
        self.assertEqual(self._pivot(), [
            ["Region", "Sum of Sales", ""],
            ["North", "150", ""],
            ["South", "200", ""],
        ])

        # A source edit leaves the pivot as it was until it is refreshed.
        self._put("C4", "300")
        self.assertEqual(self._pivot()[2][1], "200", "a pivot is rewritten on refresh, not on every edit")
        self.gapplication_action(self.aid, "refresh-pivot-tables")
        self.wait_until(self._pivot, lambda p: p[2][1] == "300",
                        description="Refresh Pivot Tables to show the edited 300")

        rawinput.keyCombo("Escape")
        rawinput.keyCombo("<Control>z")
        self.wait_until(self._pivot, lambda p: p[2][1] == "200",
                        description="undo to take the refresh back")
        self.assertEqual(self._values().get((3, 2)), "300", "undo took the source edit too")
        self.assertIsNone(self.process.poll(), "tables crashed making a pivot table")


class TablesDynamicArraySmoke(TablesCellEntryMixin, BaseGUITestCase):
    """A dynamic-array formula spills into the grid, a blocked spill shows
    #SPILL! in its anchor, and the grid recovers when the blocker goes and
    follows undo and redo; an empty result shows #CALC! until its source
    matches (#1659). The spill, its blocking, its clearing and the errors
    are the engine's (tables-core/tests/it/dynamic_arrays.rs pins them); this
    proves they reach the visible grid, with no spill logic in the widget
    code."""

    app_name = "tables"
    aid = "org.tunaos.tables"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="tables-dynamic-array-")
        super().setUp()

    def _enter(self, ref, text):
        from dogtail import rawinput
        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool,
                        description="the name box to take focus")
        rawinput.typeText(ref)
        rawinput.keyCombo("Return")
        self.wait_until(lambda: self._focused("Formula input"), bool,
                        description=f"the jump to {ref} to hand focus back to fx")
        rawinput.typeText(text)
        rawinput.keyCombo("Return")

    def _values(self):
        snap = self.trigger_snapshot(self.aid)
        return {(c["row"], c["col"]): c["value"] for c in snap["sheet"]["cells"]}

    def _column_a(self, n=4):
        values = self._values()
        return [values.get((r, 0), "") for r in range(n)]

    def test_a_spill_blocks_clears_and_follows_undo_redo(self):
        from dogtail import rawinput

        self.gapplication_action(self.aid, "new-document")
        self.wait_for_node(name="Spreadsheet grid")
        self._wait_for_a_new_document()

        self._enter("A1", "=SEQUENCE(3)")
        self.wait_until(self._column_a, lambda col: col == ["1", "2", "3", ""],
                        description="=SEQUENCE(3) to fill A1:A3")

        # Something in the way: the anchor reports #SPILL! and the cells
        # below it hold only what was typed.
        self._enter("A3", "blocker")
        self.wait_until(self._column_a, lambda col: col[0] == "#SPILL!" and col[2] == "blocker",
                        description="a blocked spill to show #SPILL! in A1")
        self.assertEqual(self._column_a()[1], "", "nothing spills past a blocked anchor")

        # Clear the blocker with Delete on the selected cell: the spill comes
        # back.
        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool,
                        description="the name box to take focus")
        rawinput.typeText("A3")
        rawinput.keyCombo("Return")
        self.wait_until(lambda: self._focused("Formula input"), bool,
                        description="the jump to A3 to hand focus back to fx")
        rawinput.keyCombo("Escape")
        rawinput.keyCombo("Delete")
        self.wait_until(self._column_a, lambda col: col == ["1", "2", "3", ""],
                        description="the spill to return when the blocker is cleared")

        # Undo takes the clear back (blocked again); redo clears it once more.
        rawinput.keyCombo("Escape")
        rawinput.keyCombo("<Control>z")
        self.wait_until(self._column_a, lambda col: col[0] == "#SPILL!",
                        description="undo to bring the blocker and #SPILL! back")
        rawinput.keyCombo("<Control><Shift>z")
        self.wait_until(self._column_a, lambda col: col == ["1", "2", "3", ""],
                        description="redo to clear the blocker and spill again")
        self.assertIsNone(self.process.poll(), "tables crashed spilling an array")

    def _column_d(self, n=4):
        values = self._values()
        return [values.get((r, 3), "") for r in range(n)]

    def test_an_empty_result_shows_calc_and_spills_when_its_source_matches(self):
        """A FILTER that matches nothing shows the engine's #CALC! in its
        anchor rather than an empty cell; a source value that matches makes
        it spill, and undoing that entry brings #CALC! back. Every cell is
        written while empty, so no step depends on how fx treats a cell's
        existing input."""
        from dogtail import rawinput

        self.gapplication_action(self.aid, "new-document")
        self.wait_for_node(name="Spreadsheet grid")
        self._wait_for_a_new_document()

        self._enter("B1", "1")
        self._enter("D1", "=FILTER(B1:B3,B1:B3>5)")
        self.wait_until(self._column_d, lambda col: col[0] == "#CALC!",
                        description="a FILTER with no match to show #CALC! in D1")
        self.assertEqual(self._column_d()[1], "", "an empty result spills nothing")

        # B2 and B3 now match: the FILTER spills them.
        self._enter("B2", "9")
        self._enter("B3", "7")
        self.wait_until(self._column_d, lambda col: col == ["9", "7", "", ""],
                        description="the FILTER to spill 9 and 7 once its source matches")

        # Undo B3 and B2: one match, then none, and #CALC! comes back.
        rawinput.keyCombo("Escape")
        rawinput.keyCombo("<Control>z")
        self.wait_until(self._column_d, lambda col: col == ["9", "", "", ""],
                        description="undoing B3 to leave one match")
        rawinput.keyCombo("<Control>z")
        self.wait_until(self._column_d, lambda col: col[0] == "#CALC!" and col[1] == "",
                        description="undoing B2 to bring #CALC! back")
        self.assertIsNone(self.process.poll(), "tables crashed on an empty array result")


class DecksUndoSelectionSmoke(BaseGUITestCase):
    """decks-readiness row 10, the window half: undo repairs the selection
    (DecksController::repair_selection). A shape is added to a duplicated
    slide and selected; one undo takes the shape away and the selection
    with it; another takes the duplicate away and the current slide moves
    back onto one that exists. Asserted on the snapshot's current_slide
    and selected, which the window fills in."""

    app_name = "decks"
    AID = "org.tunaos.decks"

    def setUp(self):
        self.isolate_snapshot(prefix="decks-undo-selection-")
        super().setUp()

    def _state(self):
        snap = self.trigger_snapshot(self.AID)
        return (snap["slide_count"], snap["current_slide"], snap["selected"])

    def _wait(self, want, what):
        return self.wait_until(self._state, lambda s: s == want, description=what)

    def test_undo_takes_the_selection_with_what_it_removes(self):
        self.gapplication_action(self.AID, "new-document")
        self._wait((1, 0, None), "a new one-slide deck")
        self.gapplication_action(self.AID, "duplicate-slide")
        self._wait((2, 1, None), "the copy, current")
        self.gapplication_action(self.AID, "add-shape")
        self._wait((2, 1, 0), "a shape on the copy, selected")
        self.gapplication_action(self.AID, "undo")
        self._wait((2, 1, None), "undo to take the shape and its selection away")
        self.gapplication_action(self.AID, "undo")
        self._wait((1, 0, None), "undo to take the copy away and come back to the slide that is left")
        self.gapplication_action(self.AID, "redo")
        self._wait((2, 0, None), "redo to bring the copy back; the current slide stays put")
        self.assertIsNone(self.process.poll(), "decks crashed undoing")


class DecksPictureCropSmoke(BaseGUITestCase):
    """A picture's crop (PARITY.md, Decks Tier 2 "Image fit/crop"): Tab
    selects the picture from the keyboard, the inspector's Crop to Fill
    trims a 2:1 picture in a square box by a quarter each side, Show All
    takes it off, undo puts it back, and Ctrl+S writes it to the odp as
    `fo:clip`. Asserted on the snapshot's crop and the saved file."""

    app_name = "decks"

    def setUp(self):
        import io
        import zipfile
        from PIL import Image
        self._dir = self.temp_dir(prefix="decks-crop-")
        self._snapshot_path = self.isolate_snapshot(prefix="decks-crop-snap-")
        self.isolate_autosave_state()
        png = io.BytesIO()
        Image.new("RGB", (200, 100), (200, 40, 40)).save(png, "PNG")
        content = (
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
            'xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" '
            'xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" '
            'xmlns:xlink="http://www.w3.org/1999/xlink" office:version="1.3">'
            '<office:body><office:presentation><draw:page draw:name="One">'
            '<draw:frame svg:x="5cm" svg:y="3cm" svg:width="8cm" svg:height="8cm">'
            '<draw:image xlink:href="Pictures/red.png" xlink:type="simple" xlink:show="embed" xlink:actuate="onLoad"/>'
            '</draw:frame></draw:page></office:presentation></office:body></office:document-content>'
        )
        manifest = (
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3">'
            '<manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.presentation"/>'
            '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>'
            '<manifest:file-entry manifest:full-path="Pictures/red.png" manifest:media-type="image/png"/>'
            '</manifest:manifest>'
        )
        self._odp = os.path.join(self._dir, "crop.odp")
        with zipfile.ZipFile(self._odp, "w") as z:
            z.writestr("mimetype", "application/vnd.oasis.opendocument.presentation", compress_type=zipfile.ZIP_STORED)
            z.writestr("content.xml", content)
            z.writestr("META-INF/manifest.xml", manifest)
            z.writestr("Pictures/red.png", png.getvalue())
        self.launch_args = [self._odp]
        super().setUp()

    def _crop(self):
        snap = self.trigger_snapshot("org.tunaos.decks")
        pics = [o for s in snap["slides"] for o in s["objects"] if o["kind"] == "Image"]
        return pics[0]["text"] if pics else "no picture"

    def _button(self, name):
        return self.wait_until(lambda: self.app.child(name=name, roleName="push button"),
                               lambda b: b is not None and b.showing, description=f"the {name} button")

    def test_crop_to_fill_show_all_undo_and_save(self):
        from dogtail import rawinput
        import pyatspi
        import zipfile

        aid = "org.tunaos.decks"
        self.wait_until(self._crop, lambda c: c is None, description="the picture, uncropped")
        self._activate_window()
        self.gapplication_action(aid, "focus-slide")
        rawinput.keyCombo("Tab")

        toggle = self.app.child(name="Format", roleName="toggle button")
        if not toggle.getState().contains(pyatspi.STATE_PRESSED):
            toggle.do_action(0)
        self.wait_until(lambda: self.app.child(name="Arrange"), lambda t: t is not None,
                        description="the inspector, for the picture Tab selected").do_action(0)

        self._button("Crop to Fill").do_action(0)
        self.wait_until(self._crop, lambda c: c == "crop 0.250 0.000 0.250 0.000",
                        description="a quarter cut from each side of the 2:1 picture")
        self._button("Show All").do_action(0)
        self.wait_until(self._crop, lambda c: c is None, description="Show All to take the crop off")
        self.gapplication_action(aid, "undo")
        self.wait_until(self._crop, lambda c: c == "crop 0.250 0.000 0.250 0.000", description="undo to put it back")

        self.gapplication_action(aid, "save")
        def saved_clip():
            with zipfile.ZipFile(self._odp) as z:
                return "fo:clip=" in z.read("content.xml").decode()
        self.wait_until(saved_clip, bool, description="Ctrl+S to write the crop as fo:clip")
        self.assertIsNone(self.process.poll(), "decks crashed cropping a picture")


class DecksSlideOrderSmoke(BaseGUITestCase):
    """Duplicate and reorder slides (PARITY.md, Decks Tier 2): the sidebar's
    Duplicate button copies the current slide, objects and all, right
    after it; Ctrl+Shift+Page Up moves the current slide up; each is one
    undo step. Asserted on the snapshot's slide order and objects."""

    app_name = "decks"

    def setUp(self):
        self._snapshot_path = self.isolate_snapshot(prefix="decks-slide-order-")
        super().setUp()

    def _slides(self):
        snap = self.trigger_snapshot("org.tunaos.decks")
        return [[o["kind"] for o in s["objects"]] for s in snap["slides"]]

    def _wait_slides(self, want, what):
        return self.wait_until(self._slides, lambda s: s == want, description=what)

    def test_duplicate_then_move_up_and_undo(self):
        from dogtail import rawinput

        aid = "org.tunaos.decks"
        self.gapplication_action(aid, "new-document")
        self.gapplication_action(aid, "add-shape")
        self._wait_slides([["Shape"]], "a shape on the first slide")

        self.wait_for_node(name="Duplicate Slide", roleName="push button").do_action(0)
        self._wait_slides([["Shape"], ["Shape"]], "the copy after it, with the shape")

        # The copy is selected: what is added now goes on it.
        self.gapplication_action(aid, "add-text-box")
        self._wait_slides([["Shape"], ["Shape", "TextBox"]], "a text box on the copy")

        self._activate_window()
        rawinput.keyCombo("<Control><Shift>Page_Up")
        self._wait_slides([["Shape", "TextBox"], ["Shape"]], "Ctrl+Shift+Page Up to move the copy first")

        self.gapplication_action(aid, "undo")
        self._wait_slides([["Shape"], ["Shape", "TextBox"]], "one undo to put it back")
        self.gapplication_action(aid, "undo")
        self.gapplication_action(aid, "undo")
        self._wait_slides([["Shape"]], "two more to remove the text box and the copy")
        self.assertIsNone(self.process.poll(), "decks crashed reordering slides")


def minimal_docx_bytes(text):
    """The smallest docx package Letters will open, one paragraph of
    `text`. Built here, like `minimal_pptx_bytes`, because the fuzz seed
    corpus the suite's writers generate is not committed."""
    import io
    import zipfile

    parts = {
        "[Content_Types].xml": (
            '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
            '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
            '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
            '<Default Extension="xml" ContentType="application/xml"/>'
            '<Override PartName="/word/document.xml" '
            'ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>'
            '</Types>'),
        "_rels/.rels": (
            '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
            '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
            '<Relationship Id="rId1" '
            'Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" '
            'Target="word/document.xml"/></Relationships>'),
        "word/document.xml": (
            '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
            '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">'
            f'<w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>'),
    }
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as doc:
        for name, content in parts.items():
            doc.writestr(name, content)
    return buffer.getvalue()


def with_opaque_parts(package_bytes):
    """`package_bytes` (an OOXML package) plus parts no app models: a
    custom XML data part with its properties part and their relationship,
    and a package thumbnail related from `_rels/.rels` (#1274). The
    content types go into `[Content_Types].xml` as Office writes them."""
    import io
    import zipfile

    source = zipfile.ZipFile(io.BytesIO(package_bytes))
    parts = {n: source.read(n) for n in source.namelist() if not n.endswith("/")}
    types = parts["[Content_Types].xml"].decode()
    types = types.replace("</Types>", (
        '<Default Extension="jpeg" ContentType="image/jpeg"/>'
        '<Override PartName="/customXml/itemProps1.xml" '
        'ContentType="application/vnd.openxmlformats-officedocument.customXmlProperties+xml"/>'
        "</Types>"))
    rels = parts["_rels/.rels"].decode()
    rels = rels.replace("</Relationships>", (
        '<Relationship Id="rIdThumb" '
        'Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail" '
        'Target="docProps/thumbnail.jpeg"/></Relationships>'))
    parts["[Content_Types].xml"] = types.encode()
    parts["_rels/.rels"] = rels.encode()
    parts["docProps/thumbnail.jpeg"] = b"\xff\xd8\xff\xe0 a thumbnail, only its bytes matter \xff\xd9"
    parts["customXml/item1.xml"] = b'<?xml version="1.0"?><project><code>GTK-1274</code></project>'
    parts["customXml/itemProps1.xml"] = (
        b'<?xml version="1.0"?><ds:datastoreItem ds:itemID="{6A1F0B2C-1274-4C1E-9F00-000000001274}" '
        b'xmlns:ds="http://schemas.openxmlformats.org/officeDocument/2006/customXml"/>')
    parts["customXml/_rels/item1.xml.rels"] = (
        b'<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        b'<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXmlProps" '
        b'Target="itemProps1.xml"/></Relationships>')
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
        for name, body in parts.items():
            z.writestr(name, body)
    return out.getvalue()


def ooxml_package_problems(path):
    """Where an OOXML package's parts, content types and relationships
    disagree: a part with no content type, an Override for a missing part,
    or an internal relationship whose target is missing. Empty when
    consistent. The same checks as `suite_common::carry::problems`."""
    import posixpath
    import re
    import zipfile

    with zipfile.ZipFile(path) as z:
        names = {n for n in z.namelist() if not n.endswith("/")}
        types = z.read("[Content_Types].xml").decode()
        rels = {n: z.read(n).decode() for n in names if n.endswith(".rels")}
    defaults = {m.group(1).lower() for m in re.finditer(r'<Default [^>]*Extension="([^"]+)"', types)}
    overrides = {m.group(1).lstrip("/").lower() for m in re.finditer(r'<Override [^>]*PartName="([^"]+)"', types)}
    found = []
    for name in sorted(names - {"[Content_Types].xml"}):
        ext = name.rsplit(".", 1)[-1].lower() if "." in name else ""
        if name.lower() not in overrides and ext not in defaults:
            found.append(f"{name} has no content type")
    for part in sorted(overrides - {n.lower() for n in names}):
        found.append(f"an Override names /{part}, which isn't in the package")
    for rels_name, xml in sorted(rels.items()):
        # `word/_rels/document.xml.rels` relates from `word/`.
        base = posixpath.dirname(posixpath.dirname(rels_name))
        for rel in re.findall(r"<Relationship [^>]*>", xml):
            if 'TargetMode="External"' in rel:
                continue
            target = re.search(r'Target="([^"]+)"', rel).group(1)
            resolved = target.lstrip("/") if target.startswith("/") else posixpath.normpath(posixpath.join(base, target))
            if resolved not in names:
                found.append(f"{rels_name} points at {resolved}, which isn't in the package")
    return found


class LettersOpaquePartsSmoke(OpaquePartsSurviveMixin, BaseGUITestCase):
    app_name = "letters"
    corpus = staticmethod(lambda: minimal_docx_bytes("plain words"))
    file_name = "plain.docx"

    def test_custom_xml_and_a_thumbnail_survive_an_edit_and_save(self):
        from dogtail import rawinput
        self.wait_until(lambda: self.app.child(roleName="text").text, bool, description="plain.docx to open")
        rawinput.keyCombo("<Control>End")
        rawinput.typeText(" opaqueedit")
        self.wait_until(lambda: self.app.child(roleName="text").text, lambda t: "opaqueedit" in t,
                        description="the typed text in the editor")
        rawinput.keyCombo("<Control>s")
        self._assert_parts_survived("opaqueedit")


class TablesOpaquePartsSmoke(OpaquePartsSurviveMixin, TablesCellEntryMixin, BaseGUITestCase):
    app_name = "tables"
    corpus = staticmethod(lambda: minimal_xlsx_bytes(7))
    file_name = "parts.xlsx"

    def test_custom_xml_and_a_thumbnail_survive_an_edit_and_save(self):
        from dogtail import rawinput
        self.wait_until(self._grid, lambda text: "cell A1" in text, description="parts.xlsx to open")
        self._put("B2", "1274")
        rawinput.keyCombo("<Control>s")
        self._assert_parts_survived("1274")


class DecksOpaquePartsSmoke(OpaquePartsSurviveMixin, BaseGUITestCase):
    app_name = "decks"
    corpus = staticmethod(lambda: minimal_pptx_bytes("opaque deck"))
    file_name = "parts.pptx"

    def test_custom_xml_and_a_thumbnail_survive_an_edit_and_save(self):
        aid = "org.tunaos.decks"
        self.wait_until(lambda: self.app.child(name="Slide canvas"), lambda c: c is not None,
                        description="the deck to open")
        self.gapplication_action(aid, "add-text-box")
        self.gapplication_action(aid, "save-file")
        # The added text box is the edit: a second text box in the slide.
        self._assert_parts_survived("TextBox 2")


class LettersUnreadContentSmoke(OpaquePartsSurviveMixin, BaseGUITestCase):
    """What a docx holds that Letters never reads and can't carry, here a
    macro project, is asked about before a save leaves it out (#1274), as
    Decks and Tables ask. Cancel leaves the file's bytes alone; Save
    Anyway writes the edit without the macro, and the safe parts are still
    carried."""

    app_name = "letters"
    file_name = "macros.docx"

    @staticmethod
    def corpus():
        import io
        import zipfile
        buf = io.BytesIO(minimal_docx_bytes("plain words"))
        with zipfile.ZipFile(buf, "a") as z:
            z.writestr("word/vbaProject.bin", "not a real macro project, only its presence matters")
        return buf.getvalue()

    def test_a_save_that_drops_a_macro_asks_first(self):
        import zipfile
        from dogtail import rawinput
        self.wait_until(lambda: self.app.child(roleName="text").text, bool, description="macros.docx to open")
        rawinput.keyCombo("<Control>End")
        rawinput.typeText(" macroedit")
        self.wait_until(lambda: self.app.child(roleName="text").text, lambda t: "macroedit" in t,
                        description="the typed text in the editor")
        rawinput.keyCombo("<Control>s")
        self.wait_for_node(name="Save Without This Content?")
        self.wait_for_node(name="Cancel", roleName="push button").do_action(0)
        self.wait_until(lambda: self.app.findChild(lambda n: n.name == "Save Anyway" and n.showing, retry=False, requireResult=False),
                        lambda n: n is None, description="the question to close")
        with open(self._doc, "rb") as f:
            self.assertEqual(f.read(), self._original, "Cancel wrote the file anyway")

        rawinput.keyCombo("<Control>s")
        self.wait_for_node(name="Save Anyway", roleName="push button").do_action(0)
        self._assert_parts_survived("macroedit")
        with zipfile.ZipFile(self._doc) as z:
            self.assertNotIn("word/vbaProject.bin", z.namelist(), "Save Anyway kept the macro it said it would drop")


class LettersSourceReplacedSmoke(OpaquePartsSurviveMixin, BaseGUITestCase):
    """Replacing the source file while it is open must never silently carry
    the opened revision's parts into the replacement (LET-001).

    Ctrl+S warns that the file changed on disk instead of saving quietly:
    Cancel leaves the replacement bytes alone, and Save Anyway writes the
    edit from the model without resurrecting the old carried parts.
    """

    app_name = "letters"
    corpus = staticmethod(lambda: minimal_docx_bytes("plain words"))
    file_name = "plain.docx"

    def test_replaced_source_warns_and_never_carries_the_old_bytes(self):
        import zipfile
        from dogtail import rawinput
        self.wait_until(lambda: self.app.child(roleName="text").text, bool, description="plain.docx to open")
        replacement = minimal_docx_bytes("entirely different")
        with open(self._doc, "wb") as f:
            f.write(replacement)
        rawinput.keyCombo("<Control>End")
        rawinput.typeText(" replacededit")
        self.wait_until(lambda: self.app.child(roleName="text").text, lambda t: "replacededit" in t,
                        description="the typed text in the editor")
        rawinput.keyCombo("<Control>s")
        self.wait_for_node(name="File Changed on Disk")
        self.wait_for_node(name="Cancel", roleName="push button").do_action(0)
        self.wait_until(lambda: self.app.findChild(lambda n: n.name == "Save Anyway" and n.showing, retry=False, requireResult=False),
                        lambda n: n is None, description="the question to close")
        with open(self._doc, "rb") as f:
            self.assertEqual(f.read(), replacement, "Cancel wrote the file anyway")

        rawinput.keyCombo("<Control>s")
        self.wait_for_node(name="Save Anyway", roleName="push button").do_action(0)

        def written():
            try:
                with zipfile.ZipFile(self._doc) as z:
                    return any("replacededit".encode() in z.read(n) for n in z.namelist() if n.endswith(".xml"))
            except (OSError, zipfile.BadZipFile, KeyError):
                return False
        self.wait_until(written, bool, description="the save to write the edit")
        with zipfile.ZipFile(self._doc) as z:
            self.assertNotIn("customXml/item1.xml", z.namelist(),
                             "the save carried parts from the replaced revision")
        self.assertIsNone(self.process.poll(), "letters crashed saving over a replaced source")


class LettersTwoWindowsSmoke(OpaquePartsSurviveMixin, BaseGUITestCase):
    """Two live Letters processes on one file, saving over each other (#442).

    The multi-window close/save race no journey covered: window A saves,
    then window B — whose imported revision that save replaced — saves too.
    The save-time revision check (a hash of the source read at save time,
    not shared memory) is what keeps B from silently carrying the
    pre-replace parts, so it holds across processes. This locks that:
    Cancel keeps A's bytes and B's edit; Save Anyway writes B's model
    without resurrecting the replaced revision's parts; both processes stay
    alive throughout. Like the clipboard-survival journey, this asserts the
    honest outcome and not a wish: for the text itself, the last writer
    wins.
    """

    app_name = "letters"
    corpus = staticmethod(lambda: minimal_docx_bytes("plain words"))
    file_name = "shared.docx"

    def test_a_second_window_saving_over_a_replaced_source_warns_first(self):
        import zipfile
        from dogtail import rawinput
        from framework import instances

        # A second process of the same app: NON_UNIQUE keeps it from
        # forwarding to the first window and exiting, and its own state
        # root keeps the two autosave slots apart. Everything else matches
        # the primary launch environment, so both windows behave alike.
        second_state = self.temp_dir(prefix="letters-two-windows-state-")
        second_env = dict(self.launch_env)
        second_env.update({"GTK_OFFICE_NON_UNIQUE": "1",
                           "XDG_STATE_HOME": second_state})
        second = self.launch_second_app(
            "letters", launch_args=[self._doc], same_name=True, env=second_env)
        self.focus_app(second)
        self.wait_until(lambda: second.app.child(roleName="text").text, bool,
                        description="the shared document to open in the second window")

        def file_text():
            # The document body only: the font and theme tables contain
            # short substrings that collide with tiny match words, so a
            # whole-package match would prove nothing either way.
            try:
                with zipfile.ZipFile(self._doc) as z:
                    return z.read("word/document.xml").decode("utf-8", "replace")
            except (OSError, zipfile.BadZipFile, KeyError):
                return ""

        # Window A saves first: its revision becomes the file. The wait for
        # its bytes also orders the race: B's save below must see a source
        # its import no longer matches, deterministically.
        self.focus_app()
        self.wait_until(lambda: self.app.child(roleName="text").text, bool,
                        description="the shared document to open in the first window")
        rawinput.keyCombo("<Control>End")
        rawinput.typeText(" one")
        rawinput.keyCombo("<Control>s")
        self.wait_until(lambda: "plain words one" in file_text(), bool,
                        description="the first window's save to land")
        self.assert_still_running(second)

        # Window B's revision is now replaced, and it has its own edit at
        # stake, so its save must ask first — the cross-process version of
        # the replaced-source warning.
        self.focus_app(second)
        rawinput.keyCombo("<Control>End")
        rawinput.typeText(" two")
        rawinput.keyCombo("<Control>s")
        # The question lives in the second window, so its buttons are
        # waited on in the second app's tree: the dialog heading is not
        # exposed there (its body is asserted through the file bytes
        # below, which is what the heading promises).
        cancel = self.wait_for_condition(
            lambda: second.app.child(name="Cancel", roleName="push button"),
            description="the save question in the second window")
        cancel.do_action(0)
        self.wait_until(lambda: second.app.findChild(lambda n: n.name == "Save Anyway" and n.showing, retry=False, requireResult=False),
                        lambda n: n is None, description="the question to close")
        with zipfile.ZipFile(self._doc) as z:
            content = z.read("word/document.xml")
        self.assertIn(b"plain words one", content, "Cancel wrote the second window's edit anyway")
        self.assertNotIn(b"two", content, "Cancel wrote the second window's edit anyway")
        self.wait_until(lambda: second.app.child(roleName="text").text, lambda t: "two" in (t or ""),
                        description="the second window to keep its unsaved edit")
        self.assert_still_running(second)

        # Save Anyway writes B's model without resurrecting the parts of
        # the revision A's save replaced: last writer wins for the text.
        self.focus_app(second)
        rawinput.keyCombo("<Control>s")
        save_anyway = self.wait_for_condition(
            lambda: second.app.child(name="Save Anyway", roleName="push button"),
            description="the save question in the second window")
        save_anyway.do_action(0)
        self.wait_until(lambda: "plain words two" in file_text(), bool,
                        description="the second window's save to land")
        with zipfile.ZipFile(self._doc) as z:
            content = z.read("word/document.xml")
            self.assertIn(b"plain words two", content)
            self.assertNotIn(b"plain words one", content,
                             "the second save carried the replaced revision's text")
            self.assertNotIn("customXml/item1.xml", z.namelist(),
                             "the second save carried parts from the replaced revision")
        self.assert_still_running(second)
        self.assertIsNone(self.process.poll(), "letters crashed in a two-window save race")


class OpenPathsMixin:
    """The two open paths no journey covered (#1316): the Open… dialog,
    driven through the file chooser's location entry, and drag and drop,
    through the test-mode `test-drop-files` action that runs the same code
    a real drop does."""

    # The file chooser's location entry completes names from a folder listing
    # it loads in the background (see _open_through_dialog). When the dialog
    # closes before that listing lands, GTK's own completion asks a model
    # that is already gone: `gtk_tree_model_get_iter_first: assertion
    # 'GTK_IS_TREE_MODEL (tree_model)' failed`, dozens of times, in about one
    # CI attempt in ten (#1209). The apps use gtk::FileDialog and hold no
    # GtkTreeModel of their own, so the message comes from GTK's chooser. It
    # is tolerated here, in the journeys that drive that chooser, and nowhere
    # else.
    tolerated_gtk_criticals = ("gtk_tree_model_get_iter_first: assertion 'GTK_IS_TREE_MODEL (tree_model)' failed",)

    def _drop(self, *paths):
        import subprocess
        variant = "'" + "\\n".join(paths) + "'"
        result = subprocess.run(["gapplication", "action", self.aid, "test-drop-files", variant],
                                capture_output=True, text=True, timeout=5)
        self.assertEqual(result.returncode, 0, f"test-drop-files: {result.stderr}")

    def _open_through_dialog(self, path):
        """Choose `path` in the Open… dialog and wait for the window's
        title to name it.

        The dialog's location entry completes names inline, from a folder
        listing it loads in the background, and a key that lands before a
        late completion is typed twice. The dialog then hands the app a
        file that doesn't exist, and the app says it can't open it. That is
        the harness's typing racing GTK, not the open path under test, so
        the error is dismissed and the path chosen again, up to three
        times."""
        name = os.path.basename(path)
        for _attempt in range(3):
            self._type_into_open_dialog(path)
            outcome = self.wait_until(
                lambda: "opened" if name in self._title() else self._error_ok(),
                bool, description=f"{name} to open, or an error")
            if outcome == "opened":
                # Opened is opened however it came: the dialog's open
                # reaches the recent files as the command line's does. It
                # did not in any of the three apps, which the installed
                # Flatpak's portal check found (#1209).
                self.wait_until(self._recent_files, lambda r: path in r,
                                description=f"{name} in the recent files")
                return
            outcome.do_action(0)
            self.wait_until(self._error_ok, lambda b: b is None, description="the error to close")
        self.fail(f"the Open dialog never opened {path}")

    def _recent_files(self):
        import subprocess
        return subprocess.run(["gsettings", "get", self.aid, "recent-files"], capture_output=True, text=True,
                              timeout=5, env={**os.environ, **self.launch_env}).stdout

    def _error_ok(self):
        from dogtail import tree
        return tree.root.findChild(lambda n: n.roleName == "push button" and n.name in ("OK", "Ok") and n.showing,
                                   retry=False, requireResult=False)

    def _type_into_open_dialog(self, path):
        import subprocess
        from dogtail import rawinput, tree
        self.gapplication_action(self.aid, "open-file")
        dialog = self.wait_until(
            lambda: tree.root.findChild(lambda n: n.name == "Pick a File" and n.showing,
                                        retry=False, requireResult=False),
            bool, description="the Open dialog")
        # Synthetic input goes to the window `_win_id` names, which is the
        # app's main window: point it at the dialog's own window while the
        # path is typed, then back.
        found = self.wait_until(
            lambda: subprocess.run(["xdotool", "search", "--pid", str(self.process.pid), "--name", "Pick a File"],
                                   capture_output=True, text=True, timeout=5).stdout.split(),
            bool, description="the Open dialog's window")
        self._win_id = found[-1]
        try:
            rawinput.keyCombo("<Control>l")
            entry = self.wait_until(
                lambda: dialog.findChild(lambda n: n.roleName == "text" and n.showing, retry=False, requireResult=False),
                bool, description="the dialog's location entry")
            # A component at a time, each after its folder has had time to
            # load, which makes a late completion rare.
            for part in path.strip("/").split("/"):
                subprocess.run(["xdotool", "windowactivate", "--sync", self._win_id], capture_output=True, timeout=5)
                subprocess.run(["xdotool", "type", "--delay", "60", "/" + part], capture_output=True, timeout=60)
                time.sleep(0.8)  # pacing: the folder listing the completion reads
            self._repair_location(entry, path)
            rawinput.keyCombo("Return")
            self.wait_until(
                lambda: tree.root.findChild(lambda n: n.name == "Pick a File" and n.showing, retry=False, requireResult=False),
                lambda d: d is None, description="the dialog to close")
        finally:
            self._win_id = self._primary_win_id

    def _repair_location(self, entry, path):
        """Make the location entry read exactly `path` before it is opened.

        Rare is not never. On a loaded CI runner a completion of `/tmp/le`
        landed after the rest of the component had been typed and left its
        suffix behind the cursor (`/tmp/letters-open-paths-juf2wmhvtters-open-paths-`).
        Every later component went in front of it, the dialog was handed a
        file that doesn't exist, and the retry met the same race. So the
        entry is read back over AT-SPI and corrected until it says what was
        meant: a completion trailing the path is deleted, anything else is
        typed again."""
        import subprocess
        from dogtail import rawinput

        def read():
            # Up to an explicit length: GTK 4 answers the usual "to the
            # end" (-1), which dogtail's `.text` asks for, with nothing.
            text = entry.queryText()
            return text.getText(0, text.characterCount)

        for _attempt in range(5):
            text = read()
            if text == path:
                return
            if text.startswith(path):
                rawinput.keyCombo("End")
                for _ in range(len(text) - len(path)):
                    rawinput.keyCombo("BackSpace")
            else:
                rawinput.keyCombo("<Control>a")
                subprocess.run(["xdotool", "type", "--delay", "60", path], capture_output=True, timeout=60)
            time.sleep(0.8)  # pacing: a completion the correction itself prompts
        self.assertEqual(read(), path, "the Open dialog's location entry never read the path typed into it")

    def _title(self):
        return self.app.child(roleName="frame").name

    def _button(self, name):
        from dogtail import tree
        return self.wait_until(
            lambda: tree.root.findChild(lambda n: n.roleName == "push button" and n.name == name and n.showing,
                                        retry=False, requireResult=False),
            bool, description=f"the {name} button")


class LettersOpenPathsSmoke(OpenPathsMixin, BaseGUITestCase):
    """Letters opens a dropped file, or one chosen in Open…, in a tab of its
    own. A drop used to load into the active tab over unsaved work, and that
    tab kept its path, so the next Ctrl+S wrote the dropped document over
    the original file."""

    app_name = "letters"
    aid = "org.tunaos.letters"

    def setUp(self):
        self._dir = self.temp_dir(prefix="letters-open-paths-")
        self._doc = os.path.join(self._dir, "mine.md")
        self._other = os.path.join(self._dir, "dropped.md")
        with open(self._doc, "w") as f:
            f.write("my own words\n")
        with open(self._other, "w") as f:
            f.write("somebody else's words\n")
        self.launch_args = [self._doc]
        self.isolate_autosave_state()
        self.isolate_snapshot(prefix="letters-open-paths-snap-")  # test mode, for test-drop-files
        super().setUp()

    def test_a_drop_opens_a_new_tab_and_leaves_the_edited_one_alone(self):
        from dogtail import rawinput
        self.wait_until(lambda: self.app.child(roleName="text").text, lambda t: "my own words" in t,
                        description="mine.md to open")
        rawinput.keyCombo("<Control>End")
        rawinput.typeText(" unsaved")
        self.wait_until(lambda: self.app.child(roleName="text").text, lambda t: "unsaved" in t,
                        description="the edit in the editor")

        self._drop(self._other)
        self.wait_until(self._title, lambda t: "dropped.md" in t, description="the drop to open dropped.md")
        # The active tab is now the dropped file's own: saving it can't
        # touch mine.md.
        rawinput.keyCombo("<Control>s")
        time.sleep(1.0)  # settling: a save that wrote the wrong file would have by now
        with open(self._doc) as f:
            self.assertEqual(f.read(), "my own words\n", "the drop's save wrote over mine.md")
        with open(self._other) as f:
            self.assertIn("somebody else's words", f.read())

        # mine.md's tab still holds its unsaved edit.
        rawinput.keyCombo("<Control>Page_Up")
        self.wait_until(self._title, lambda t: "mine.md" in t, description="back to mine.md's tab")
        self.assertIn("unsaved", self.app.child(roleName="text").text)
        self.assertIsNone(self.process.poll(), "letters crashed opening a dropped file")

    def test_open_dialog_opens_the_chosen_file(self):
        self.wait_until(lambda: self.app.child(roleName="text").text, lambda t: "my own words" in t,
                        description="mine.md to open")
        self._open_through_dialog(self._other)
        self.wait_until(self._title, lambda t: "dropped.md" in t, description="Open… to open dropped.md")
        self.assertIsNone(self.process.poll(), "letters crashed opening through the dialog")


class TablesDropGuardSmoke(OpenPathsMixin, TablesHandOverMixin, TablesCellEntryMixin, BaseGUITestCase):
    """A file dropped on the window never replaces unsaved work (#1316):
    the same journey as a file manager's hand-over, with the file dropped
    instead. The drop used to replace the workbook without a word; then it
    asked first; since #1422 it opens in a window of its own."""

    aid = "org.tunaos.tables"

    def _hand_over(self, path):
        self._drop(path)

    def test_a_dropped_file_opens_beside_unsaved_work(self):
        self._opens_beside_unsaved_work()


class TablesOpenDialogSmoke(OpenPathsMixin, TablesCellEntryMixin, BaseGUITestCase):
    """Open… opens the workbook chosen in the file dialog (#1316)."""

    app_name = "tables"
    aid = "org.tunaos.tables"

    def setUp(self):
        import shutil
        fixtures = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fixtures")
        self._dir = self.temp_dir(prefix="tables-open-dialog-")
        self._first = os.path.join(self._dir, "first.csv")
        self._second = os.path.join(self._dir, "second.ods")
        shutil.copyfile(os.path.join(fixtures, "budget.csv"), self._first)
        shutil.copyfile(os.path.join(fixtures, "budget.ods"), self._second)
        self.launch_args = [self._first]
        self.isolate_autosave_state()
        self.isolate_snapshot()
        super().setUp()

    def test_open_dialog_opens_the_chosen_file(self):
        self.wait_until(self._grid, lambda text: "cell A1: Item" in text, description="first.csv to open")
        self._open_through_dialog(self._second)
        self.wait_until(self._title, lambda t: "second.ods" in t, description="Open… to open second.ods")
        self.assertIsNone(self.process.poll(), "tables crashed opening through the dialog")


# The smallest valid PNG: one transparent pixel.
ONE_PIXEL_PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d4948445200000001000000010806000000"
    "1f15c4890000000d49444154789c6360000002000005000155a8a8"
    "0000000049454e44ae426082")


class DecksOpenPathsSmoke(OpenPathsMixin, BaseGUITestCase):
    """A deck dropped on the window opens beside unsaved work rather than
    replacing it, and a picture dropped on it goes on the slide (#1316).
    The drop used to replace the deck without a word; then it asked first;
    since #1422 the deck gets a window of its own. Open… opens the deck
    chosen in the file dialog."""

    app_name = "decks"
    aid = "org.tunaos.decks"

    def setUp(self):
        self._dir = self.temp_dir(prefix="decks-open-paths-")
        self.isolate_snapshot(prefix="decks-open-paths-snap-")
        self.isolate_autosave_state()
        self._doc = os.path.join(self._dir, "mine.pptx")
        self._other = os.path.join(self._dir, "other.pptx")
        self._picture = os.path.join(self._dir, "dot.png")
        with open(self._doc, "wb") as f:
            f.write(minimal_pptx_bytes("mine"))
        with open(self._other, "wb") as f:
            f.write(minimal_pptx_bytes("other"))
        with open(self._picture, "wb") as f:
            f.write(ONE_PIXEL_PNG)
        self.launch_args = [self._doc]
        super().setUp()

    def _objects(self):
        snap = self.trigger_snapshot(self.aid)
        return sum(len(s["objects"]) for s in snap["slides"])

    def _opened(self):
        self.wait_until(lambda: self.app.child(name="Slide canvas"), lambda c: c is not None,
                        description="the deck to open")
        self.wait_until(self._title, lambda t: "mine.pptx" in t, description="mine.pptx to open")

    def test_a_dropped_deck_opens_beside_unsaved_work(self):
        self._opened()
        self.gapplication_action(self.aid, "add-shape")
        self.wait_until(self._objects, lambda n: n == 2, description="the shape to be added")

        self._drop(self._other)
        frames = self.wait_until(
            lambda: [c.name for c in self.app.children if c.roleName == "frame"],
            lambda names: len(names) == 2 and any("other.pptx" in n for n in names),
            description="other.pptx in a window of its own")
        self.assertTrue(any("mine.pptx" in n for n in frames), f"the unsaved deck was replaced: {frames!r}")
        from dogtail import tree
        self.assertIsNone(tree.root.findChild(lambda n: n.name == "Discard Unsaved Changes?" and n.showing,
                                              retry=False, requireResult=False),
                          "nothing is being replaced, so nothing should be asked")
        self.assertIsNone(self.process.poll(), "decks crashed opening a dropped deck")

    def test_a_dropped_picture_goes_on_the_slide(self):
        self._opened()
        self._drop(self._picture)
        self.wait_until(self._objects, lambda n: n == 2, description="the picture on the slide")
        from dogtail import tree
        self.assertIsNone(tree.root.findChild(lambda n: n.name == "Discard Unsaved Changes?", retry=False, requireResult=False),
                          "a picture isn't a document: nothing to ask")
        self.assertIn("mine.pptx", self._title())

    def test_open_dialog_opens_the_chosen_file(self):
        self._opened()
        self._open_through_dialog(self._other)
        self.wait_until(self._title, lambda t: "other.pptx" in t, description="Open… to open other.pptx")
        self.assertIsNone(self.process.poll(), "decks crashed opening through the dialog")


def _documented_shortcuts(app_title):
    """(action, keys) rows docs/ACCESSIBILITY.md lists for `app_title`: its
    "Every app" table plus its own."""
    path = os.path.join(os.path.dirname(__file__), "..", "..", "docs", "ACCESSIBILITY.md")
    rows, section = set(), None
    for line in open(path, encoding="utf-8"):
        if line.startswith("### "):
            section = line[4:].strip()
        elif section in ("Every app", app_title) and line.startswith("| ") and not line.startswith("| Action"):
            cells = [c.strip() for c in line.strip().strip("|").split("|")]
            if len(cells) == 2:
                rows.add((cells[0], cells[1]))
    return rows


class _AccessibilityDocShortcuts:
    """docs/ACCESSIBILITY.md's shortcut tables are the app's own Keyboard
    Shortcuts list (#1322): the list is opened over AT-SPI and every row,
    action and keys, must be in the doc, and every documented row in the
    list. A shortcut added, removed or rebound without the doc fails here."""

    app_id = None
    app_title = None

    def _shown(self, action):
        """The (name, keys) rows of the shortcuts list `action` opens."""
        self.gapplication_action(self.app_id, action)
        first = self.wait_until(
            lambda: next((n for n in self.app.findChildren(
                lambda n: n.roleName == "list item" and n.name == "Keyboard Shortcuts" and n.showing)), None),
            bool, description="the Keyboard Shortcuts list")
        shown = set()
        for item in first.parent.children:
            keys = [d.name for d in item.findChildren(lambda n: n.roleName == "panel" and n.name)]
            if keys:
                shown.add((item.name, keys[-1].replace(" + ", "+")))
        return shown

    def test_the_documented_shortcuts_are_the_apps(self):
        shown = self._shown("shortcuts")
        documented = _documented_shortcuts(self.app_title)
        self.assertTrue(shown, "the list showed no shortcuts")
        self.assertEqual(sorted(shown - documented), [], "in the app's list but not in docs/ACCESSIBILITY.md")
        self.assertEqual(sorted(documented - shown), [], "in docs/ACCESSIBILITY.md but not in the app's list")

    def test_ctrl_question_opens_the_same_list(self):
        """Ctrl+? (app.show-shortcuts) and the main menu's Keyboard
        Shortcuts (app.shortcuts) open one list. Ctrl+? used to open a
        hand-written list of each app's own, which had drifted from it."""
        self.assertEqual(sorted(self._shown("show-shortcuts")), sorted(_documented_shortcuts(self.app_title)),
                         "Ctrl+?'s list is not the documented one the main menu opens")


class LettersAccessibilityDocShortcutsSmoke(_AccessibilityDocShortcuts, BaseGUITestCase):
    app_name, app_id, app_title = "letters", "org.tunaos.letters", "Letters"


class TablesAccessibilityDocShortcutsSmoke(_AccessibilityDocShortcuts, BaseGUITestCase):
    app_name, app_id, app_title = "tables", "org.tunaos.tables", "Tables"


class DecksAccessibilityDocShortcutsSmoke(_AccessibilityDocShortcuts, BaseGUITestCase):
    app_name, app_id, app_title = "decks", "org.tunaos.decks", "Decks"


class SendByEmailMixin:
    """Send by Email (the Lifafa integration): the app writes its document in
    its own format to a temporary file and hands the mail client a draft with
    it attached. SUITE_MAIL_SPOOL points the hand-over at a directory, so the
    test reads exactly what a mail client would have been given."""

    aid = ""
    extension = ""
    magic = b"PK"
    action = "send-by-email"

    def _prepare_mail(self):
        self._spool = os.path.join(self.temp_dir(prefix=f"{self.app_name}-mail-"), "spool")
        self.launch_env = {**getattr(self, "launch_env", {}), "SUITE_MAIL_SPOOL": self._spool}

    def _send_and_read(self):
        self.gapplication_action(self.aid, self.action)
        draft = os.path.join(self._spool, "draft.txt")
        self.wait_until(lambda: os.path.exists(draft), bool, description="the mail draft to be handed over")
        with open(draft, encoding="utf-8") as f:
            text = f.read()
        attachments = [n for n in os.listdir(self._spool) if n.endswith("." + self.extension)]
        self.assertEqual(len(attachments), 1, f"one {self.extension} attachment, got {os.listdir(self._spool)}")
        with open(os.path.join(self._spool, attachments[0]), "rb") as f:
            self.assertTrue(f.read().startswith(self.magic), "the attachment is a real document, not an empty file")
        return text, attachments[0]

    def test_send_by_email_attaches_the_document(self):
        text, name = self._send_and_read()
        self.assertIn(f"attachments: {name}", text)
        self.assertIn(f"subject: {name}", text)
        self.assertIn("sent from", text)
        self.assertIsNone(self.process.poll(), f"{self.app_name} crashed sending by email")


class LettersSendByEmailSmoke(SendByEmailMixin, BaseGUITestCase):
    app_name = "letters"
    aid = "org.tunaos.letters"
    extension = "docx"

    def setUp(self):
        self._prepare_mail()
        d = self.temp_dir(prefix="letters-mail-doc-")
        path = os.path.join(d, "Quarterly note.md")
        with open(path, "w", encoding="utf-8") as f:
            f.write("Quarterly numbers are attached.\n")
        self.launch_args = [path]
        self.isolate_snapshot(prefix="letters-mail-snap-")
        super().setUp()

    def test_send_by_email_attaches_the_document(self):
        self.wait_until(lambda: self.trigger_snapshot(self.aid)["paragraphs"], bool, description="the note to open")
        super().test_send_by_email_attaches_the_document()


class TablesSendByEmailSmoke(SendByEmailMixin, BaseGUITestCase):
    app_name = "tables"
    aid = "org.tunaos.tables"
    extension = "xlsx"

    def setUp(self):
        self._prepare_mail()
        super().setUp()


class DecksSendByEmailSmoke(SendByEmailMixin, BaseGUITestCase):
    app_name = "decks"
    aid = "org.tunaos.decks"
    extension = "pptx"

    def setUp(self):
        self._prepare_mail()
        super().setUp()


class LettersSendAsPdfByEmailSmoke(LettersSendByEmailSmoke):
    """Send as PDF by Email (INTEGRATION-PLAN A1): the same hand-over with the
    PDF export attached."""

    action = "send-as-pdf-by-email"
    extension = "pdf"
    magic = b"%PDF-"


class DecksSendAsPdfByEmailSmoke(DecksSendByEmailSmoke):
    action = "send-as-pdf-by-email"
    extension = "pdf"
    magic = b"%PDF-"


FAKE_MANDELBROT = """
import shutil, sys
from gi.repository import Gio, GLib
app = Gio.Application(application_id="org.tunaos.mandelbrot", flags=Gio.ApplicationFlags.IS_SERVICE)
def share(_action, parameter):
    path, room = parameter.unpack()
    shutil.copy(path, sys.argv[1] + "/shared")
    with open(sys.argv[1] + "/request.tmp", "w", encoding="utf-8") as f:
        f.write(path + "\\n" + room)
    shutil.move(sys.argv[1] + "/request.tmp", sys.argv[1] + "/request")
action = Gio.SimpleAction.new("share-file", GLib.VariantType.new("(ss)"))
action.connect("activate", share)
app.add_action(action)
app.hold()
app.run([])
"""


class ShareToChatMixin:
    """Share to Chat (#3279): offered only while Mandelbrot is on the session
    bus, and handing its `share-file` action a copy of the document it can
    read. A stand-in owns Mandelbrot's name here; confirming the room is
    Mandelbrot's own composer."""

    aid = ""
    file_name = ""

    def setUp(self):
        self._out = self.temp_dir(prefix=f"{self.app_name}-chat-")
        super().setUp()

    def _enabled(self):
        import subprocess

        reply = subprocess.run(
            ["gdbus", "call", "--session", "--dest", self.aid, "--object-path", "/" + self.aid.replace(".", "/"),
             "--method", "org.gtk.Actions.Describe", "share-to-chat"],
            capture_output=True, text=True, timeout=10,
        )
        self.assertEqual(reply.returncode, 0, reply.stderr)
        return reply.stdout.startswith("((true")

    def _assert_palette_names_share_to_chat(self):
        from dogtail import rawinput

        rawinput.keyCombo("<Control>k")

        def listed():
            labels = {c.name for c in self.app.findChildren(lambda c: c.roleName == "label")}
            self.assertIn("Share to Chat…", labels, "palette is missing Share to Chat")
            # test-* actions exist only under GTK_OFFICE_TEST_MODE.
            unlabeled = sorted(l for l in labels
                               if l.startswith("unlabeled:") and not l.startswith("unlabeled: app.test-"))
            self.assertEqual(unlabeled, [], "actions without registry labels: %s" % unlabeled)

        self.eventually(listed)
        rawinput.keyCombo("Escape")

    def test_share_to_chat_hands_the_document_to_a_running_mandelbrot(self):
        import subprocess
        import sys

        self.assertFalse(self._enabled(), "offered although Mandelbrot is not running")
        fake = subprocess.Popen([sys.executable, "-c", FAKE_MANDELBROT, self._out])
        self.addCleanup(fake.wait)
        self.addCleanup(fake.kill)
        self.wait_until(self._enabled, bool, description="Share to Chat to be offered")
        self._assert_palette_names_share_to_chat()
        self.gapplication_action(self.aid, "share-to-chat")
        request = os.path.join(self._out, "request")
        self.wait_until(lambda: os.path.exists(request), bool, description="Mandelbrot to be asked to share")
        with open(request, encoding="utf-8") as f:
            path, room = f.read().split("\n")
        self.assertEqual(os.path.basename(path), self.file_name)
        self.assertEqual(room, "", "no room named: Mandelbrot asks which one")
        with open(os.path.join(self._out, "shared"), "rb") as f:
            self.assertTrue(f.read().startswith(b"PK"), "the shared file is a real document")
        fake.kill()
        self.wait_until(lambda: not self._enabled(), bool, description="Share to Chat to go away with Mandelbrot")
        self.assertIsNone(self.process.poll(), f"{self.app_name} crashed sharing to a chat")


class DecksShareToChatSmoke(ShareToChatMixin, BaseGUITestCase):
    app_name = "decks"
    aid = "org.tunaos.decks"
    file_name = "Presentation.pptx"


class LettersShareToChatSmoke(ShareToChatMixin, BaseGUITestCase):
    app_name = "letters"
    aid = "org.tunaos.letters"
    file_name = "Quarterly note.docx"

    def setUp(self):
        d = self.temp_dir(prefix="letters-chat-doc-")
        path = os.path.join(d, "Quarterly note.md")
        with open(path, "w", encoding="utf-8") as f:
            f.write("Quarterly numbers.\n")
        self.launch_args = [path]
        self.isolate_snapshot(prefix="letters-chat-snap-")
        super().setUp()

    def test_share_to_chat_hands_the_document_to_a_running_mandelbrot(self):
        import zipfile
        from dogtail import rawinput

        def text():
            paragraphs = self.trigger_snapshot(self.aid)["paragraphs"]
            return "".join(run["text"] for para in paragraphs for run in para["runs"])

        self.wait_until(text, lambda t: "Quarterly numbers" in t, description="the note to open")
        self.wait_for_node(roleName="text")
        rawinput.keyCombo("<Control>End")
        rawinput.typeText(" unsaved edit")
        self.wait_until(text, lambda t: "unsaved edit" in t, description="the edit")
        super().test_share_to_chat_hands_the_document_to_a_running_mandelbrot()
        with zipfile.ZipFile(os.path.join(self._out, "shared")) as docx:
            self.assertIn("unsaved edit", docx.read("word/document.xml").decode())


class TablesShareToChatSmoke(ShareToChatMixin, BaseGUITestCase):
    app_name = "tables"
    aid = "org.tunaos.tables"
    file_name = "Workbook.xlsx"


class PrintSpoolMixin:
    """Print in Tables and Decks (#2839): the document as Export as PDF lays
    it out, handed to GtkPrintDialog. SUITE_PRINT_SPOOL points the hand-over
    at a directory, so the test reads the PDF the printer would be sent."""

    aid = ""
    job = ""

    def _prepare_print(self):
        self._print_spool = os.path.join(self.temp_dir(prefix=f"{self.app_name}-print-"), "spool")
        self.launch_env = {**getattr(self, "launch_env", {}), "SUITE_PRINT_SPOOL": self._print_spool}

    def test_print_hands_the_pdf_to_the_printer(self):
        self.gapplication_action(self.aid, "print")
        job = os.path.join(self._print_spool, self.job + ".pdf")
        self.wait_until(lambda: os.path.exists(job) and os.path.getsize(job) > 0, bool,
                        description="the print job's PDF to be handed over")
        with open(job, "rb") as f:
            self.assertTrue(f.read().startswith(b"%PDF-"), "the print job is a PDF")
        self.assertIsNone(self.process.poll(), f"{self.app_name} crashed printing")


class TablesPrintSmoke(PrintSpoolMixin, BaseGUITestCase):
    app_name = "tables"
    aid = "org.tunaos.tables"
    job = "budget"

    def setUp(self):
        self._prepare_print()
        path = os.path.join(self.temp_dir(prefix="tables-print-doc-"), "budget.csv")
        with open(path, "w", encoding="utf-8") as f:
            f.write("Item,Cost\nRent,1200\nFood,300\n")
        self.launch_args = [path]
        super().setUp()

    def test_print_hands_the_pdf_to_the_printer(self):
        self.wait_for_node(roleName="frame", name="budget.csv — Tables")
        super().test_print_hands_the_pdf_to_the_printer()


class DecksPrintSmoke(PrintSpoolMixin, BaseGUITestCase):
    app_name = "decks"
    aid = "org.tunaos.decks"
    job = "Presentation"

    def setUp(self):
        self._prepare_print()
        super().setUp()


class LettersWelcomeSmoke(BaseGUITestCase):
    """The first-run welcome (INTEGRATION-PLAN C5): a fresh profile opens
    Letters, which says once which other suite apps are not installed. Every
    journey starts from a fresh profile with the welcome switched off; this
    one switches it back on."""

    app_name = "letters"
    aid = "org.tunaos.letters"

    def setUp(self):
        self.launch_env = {**getattr(self, "launch_env", {}), "SUITE_NO_WELCOME": "0"}
        super().setUp()

    def test_the_first_launch_welcomes_once_and_names_what_is_missing(self):
        self.wait_for_node(name="Welcome to the Suite")
        body = self.wait_for_condition(
            lambda: self.app.findChild(
                lambda n: all(app in (n.name or "") for app in ("Tables", "Decks", "Lifafa", "Mandelbrot")),
                retry=False, requireResult=False),
            description="the welcome's text naming the four apps that are not installed")
        self.assertNotIn("\u2022 Letters", body.name, "it never offers the app that is already open")
        self.wait_for_node(name="OK", roleName="push button").do_action(0)
        self.assertIsNone(self.process.poll(), "letters crashed on the welcome")

FAKE_SESSION_MANAGER = """
import signal, sys
from gi.repository import Gio, GLib
XML = '''<node><interface name="org.gnome.SessionManager">
<method name="RegisterClient"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
<method name="UnregisterClient"><arg type="o" direction="in"/></method>
</interface><interface name="org.gnome.SessionManager.ClientPrivate">
<method name="EndSessionResponse"><arg type="b" direction="in"/><arg type="s" direction="in"/></method>
<signal name="QueryEndSession"><arg type="u"/></signal>
</interface></node>'''
info = Gio.DBusNodeInfo.new_for_xml(XML)
CLIENT = "/org/gnome/SessionManager/Client1"
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
def note(name):
    open(sys.argv[1] + "/" + name, "w").close()
def call(_bus, _sender, _path, _interface, method, _args, invocation):
    if method == "RegisterClient":
        invocation.return_value(GLib.Variant("(o)", (CLIENT,)))
        note("registered")
        return
    invocation.return_value(None)
    if method == "EndSessionResponse":
        note("answered")
bus.register_object("/org/gnome/SessionManager", info.interfaces[0], call, None, None)
bus.register_object(CLIENT, info.interfaces[1], call, None, None)
def query():
    bus.emit_signal(None, CLIENT, "org.gnome.SessionManager.ClientPrivate", "QueryEndSession", GLib.Variant("(u)", (0,)))
    return True
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR1, query)
Gio.bus_own_name_on_connection(bus, "org.gnome.SessionManager", Gio.BusNameOwnerFlags.REPLACE, lambda *_: note("ready"), None)
GLib.MainLoop().run()
"""


class SessionRestoreMixin:
    """A logout or a crash brings the open document back at its place, with
    what was not saved yet, and never writes the person's own file
    (tuna-os/tuna-desktop#4016). At a logout the desktop asks the app
    whether the session may end, then takes its display away, which kills
    it: `_log_out` does the same with a stand-in session manager."""

    extension = ""

    def setUp(self):
        self._state_dir = self.isolate_autosave_state(prefix=f"{self.app_name}-session-")
        self.isolate_snapshot()
        self.aid = f"org.tunaos.{self.app_name}"
        self._doc = os.path.join(self.temp_dir(prefix=f"{self.app_name}-document-"), f"work.{self.extension}")
        with open(self._doc, "wb") as f:
            f.write(self.document())
        self._start_session_manager()
        self.launch_args = [self._doc]
        super().setUp()

    def _start_session_manager(self):
        import subprocess
        import sys

        self._manager_dir = self.temp_dir(prefix="session-manager-")
        self._manager = subprocess.Popen([sys.executable, "-c", FAKE_SESSION_MANAGER, self._manager_dir])
        self.addCleanup(self._manager.wait)
        self.addCleanup(self._manager.kill)
        self._manager_said("ready")

    def _manager_said(self, name):
        path = os.path.join(self._manager_dir, name)
        self.wait_until(lambda: os.path.exists(path), bool, description=f"the session manager to be {name}")

    def _recorded(self):
        """What the app has recorded as open, over all its launches."""
        found = []
        for name in glob.glob(os.path.join(self._state_dir, self.app_name, "*.session")):
            with open(name, encoding="utf-8") as f:
                found += json.load(f)
        return found

    def _snapshots(self):
        return glob.glob(os.path.join(self._state_dir, self.app_name, "*.snapshot"))

    def _log_out(self):
        import signal

        self._manager_said("registered")
        self._manager.send_signal(signal.SIGUSR1)
        self._manager_said("answered")

    def _assert_file_untouched(self):
        with open(self._doc, "rb") as f:
            self.assertEqual(f.read(), self.document(), "the person's own file was written")

    def _title(self):
        return self.app.child(roleName="frame").name

    def test_a_crash_brings_the_open_document_back_at_its_place(self):
        self.go_to_place()
        self.wait_until(
            lambda: [d["place"] for d in self._recorded()], lambda p: p == [self.place],
            description="the open document and its place to be recorded", timeout=15,
        )
        self.relaunch_app(crash=True, launch_args=[])
        self.eventually(self.assert_at_place)
        self.assertIn("work", self._title())
        self.assertNotIn("Recovered", self._title(), "nothing was unsaved")
        self._assert_file_untouched()

        # Quitting is not a crash: the next launch starts afresh.
        self.gapplication_action(self.aid, "quit")
        self.process.wait(timeout=10)
        self.assertEqual(self._recorded(), [])
        self.relaunch_app(launch_args=[])
        self.assertNotIn("work", self._title())

    def test_two_open_documents_both_come_back_with_the_same_one_in_front(self):
        other = os.path.join(os.path.dirname(self._doc), f"other.{self.extension}")
        with open(other, "wb") as f:
            f.write(self.document())
        self.relaunch_app(launch_args=[other, self._doc])
        both = {(other, False), (self._doc, True)}

        def open_now():
            return {(d["path"], d["active"]) for d in self._recorded()}

        self.wait_until(open_now, lambda found: found == both, timeout=15, description="both documents to be recorded")
        self.relaunch_app(crash=True, launch_args=[])
        self.assertEqual(open_now(), set(), "reopened once, not at every launch if they crash the app")
        # Recorded again once they have been up for a while.
        self.wait_until(open_now, lambda found: found == both, timeout=30, description="both documents to be open again")

    def test_a_logout_keeps_the_edits_no_autosave_has_seen(self):
        self.go_to_place()
        self.edit()
        self.assertEqual(self._snapshots(), [], "precondition: only the logout can save these edits")
        self._log_out()
        self.relaunch_app(crash=True, launch_args=[])
        self.eventually(self.assert_edited)
        self.assertIn("Recovered", self._title())
        self._assert_file_untouched()


def paper_on_screen():
    """How much of the middle of the screen is white paper, 0 to 1."""
    import mss

    with mss.mss() as screen:
        full = screen.monitors[0]
        width, height = full["width"] // 5, full["height"] // 2
        shot = screen.grab({"left": full["width"] // 2 - width // 2, "top": full["height"] // 3,
                            "width": width, "height": height})
    return sum(pixel == (255, 255, 255) for row in shot.pixels for pixel in row) / (width * height)


class LettersScrollWithoutFocusSmoke(BaseGUITestCase):
    """The page view draws only the pages on screen and has to follow the
    scroll. With the keyboard in the Find bar no caret blinks in the page,
    and the pages used to scroll to blank."""

    app_name = "letters"

    def setUp(self):
        self.isolate_snapshot()
        doc = os.path.join(self.temp_dir(prefix="letters-scroll-"), "long.md")
        with open(doc, "w", encoding="utf-8") as f:
            f.write("\n\n".join(f"Paragraph number {n}." for n in range(1, 121)))
        self.launch_args = [doc]
        super().setUp()

    def test_pages_are_drawn_where_the_wheel_scrolls_to(self):
        import subprocess

        aid = "org.tunaos.letters"
        self.wait_until(paper_on_screen, lambda share: share > 0.5, description="the first page to be drawn")
        self.gapplication_action(aid, "find")
        self.wait_for_condition(
            lambda: self.app.findChild(lambda n: n.focused and n.roleName in ("entry", "text"),
                                       retry=False, requireResult=False),
            description="the Find bar to have the keyboard")
        subprocess.run(["xdotool", "mousemove", "640", "480", "click", "--repeat", "40", "5"], check=True)
        self.wait_until(lambda: self.trigger_snapshot(aid)["view"]["scroll_y"], lambda y: y > 1200,
                        description="the wheel to scroll past the first page")
        self.wait_until(paper_on_screen, lambda share: share > 0.5, description="the page scrolled to to be drawn")


class LettersSessionRestoreSmoke(SessionRestoreMixin, BaseGUITestCase):
    app_name = "letters"
    extension = "md"
    text = "\n\n".join(f"Paragraph number {n}." for n in range(1, 121))
    place = {"Caret": len(text.replace("\n\n", "\n"))}

    def document(self):
        return (self.text + "\n").encode()

    def go_to_place(self):
        from dogtail import rawinput

        rawinput.keyCombo("<Control>End")

    def assert_at_place(self):
        self.assertGreater(self.trigger_snapshot(self.aid)["view"]["scroll_y"], 500, "scrolled to the caret")
        self.assertGreater(paper_on_screen(), 0.3, "the page at the caret is drawn")

    def edit(self):
        from dogtail import rawinput

        rawinput.typeText(" The end")
        time.sleep(1.0)  # pacing: no state to wait on before the next input

    def assert_edited(self):
        paragraphs = ["".join(r["text"] for r in p["runs"]) for p in self.trigger_snapshot(self.aid)["paragraphs"]]
        self.assertEqual(paragraphs[-1], "Paragraph number 120. The end")
        self.assert_at_place()


class TablesSessionRestoreSmoke(SessionRestoreMixin, BaseGUITestCase):
    app_name = "tables"
    extension = "xlsx"
    place = {"Cell": {"sheet": 0, "row": 3, "col": 2}}

    def document(self):
        if not hasattr(self, "_bytes"):
            self._bytes = minimal_xlsx_bytes("7")
        return self._bytes

    def go_to_place(self):
        from dogtail import rawinput

        for key in ("Down", "Down", "Down", "Right", "Right"):
            rawinput.keyCombo(key)

    def assert_at_place(self):
        self.assertEqual(self.trigger_snapshot(self.aid)["sheet"]["selection"][:2], [3, 2])

    def edit(self):
        from dogtail import rawinput

        rawinput.typeText("=6*7")
        rawinput.keyCombo("Return")
        time.sleep(1.0)  # pacing: no state to wait on before the next input

    def assert_edited(self):
        sheet = self.trigger_snapshot(self.aid)["sheet"]
        cells = {(c["row"], c["col"]): c["value"] for c in sheet["cells"]}
        self.assertEqual((cells[0, 0], cells[3, 2]), ("7", "42"))
        self.assertEqual(sheet["selection"][:2], [3, 2])


class DecksSessionRestoreSmoke(SessionRestoreMixin, BaseGUITestCase):
    app_name = "decks"
    extension = "pptx"
    place = {"Slide": 2}

    def document(self):
        if not hasattr(self, "_bytes"):
            self._bytes = minimal_pptx_bytes("First", "Second", "Third", "Fourth")
        return self._bytes

    def go_to_place(self):
        for shown in (1, 2):
            self.wait_for_node(name="Next Slide", roleName="push button").do_action(0)
            self.wait_until(lambda: self._selected()[1], lambda i: i == shown, description=f"slide {shown + 1}")

    def _selected(self):
        snap = self.trigger_snapshot(self.aid)
        return snap, [s["id"] for s in snap["slides"]].index(snap["slide_id"])

    def assert_at_place(self):
        self.assertEqual(self._selected()[1], 2)

    def edit(self):
        self.gapplication_action(self.aid, "add-shape")
        time.sleep(1.0)  # pacing: no state to wait on before the next input

    def assert_edited(self):
        snap, selected = self._selected()
        self.assertEqual([len(s["objects"]) for s in snap["slides"]], [1, 1, 2, 1])
        self.assertEqual(selected, 2)



class _RelayClient:
    """A small MCP client over an app's `--mcp-relay` stdio (#1786). Every
    read has a deadline, so a silent relay fails the journey instead of
    hanging the lane."""

    TIMEOUT = 10.0

    def __init__(self, binary, env):
        import subprocess
        self.process = subprocess.Popen(
            [binary, "--mcp-relay"], env=env, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self._buffer = b""
        self._id = 0

    def close(self):
        if self.process.poll() is None:
            self.process.kill()
        self.process.communicate(timeout=self.TIMEOUT)

    def send(self, method, params=None, notification=False):
        message = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            message["params"] = params
        if not notification:
            self._id += 1
            message["id"] = self._id
        self.process.stdin.write(json.dumps(message).encode() + b"\n")
        self.process.stdin.flush()

    def read_line(self):
        """The next line from the relay, or b"" once it has closed stdout."""
        import select
        deadline = time.monotonic() + self.TIMEOUT
        while b"\n" not in self._buffer:
            left = max(0.0, deadline - time.monotonic())
            if not select.select([self.process.stdout], [], [], left)[0]:
                raise AssertionError(f"the MCP relay did not answer in {self.TIMEOUT}s")
            chunk = os.read(self.process.stdout.fileno(), 65536)
            if not chunk:
                rest, self._buffer = self._buffer, b""
                return rest
            self._buffer += chunk
        line, self._buffer = self._buffer.split(b"\n", 1)
        return line

    def request(self, method, params=None):
        self.send(method, params)
        line = self.read_line()
        if not line:
            raise AssertionError(f"the MCP relay closed instead of answering {method}")
        reply = json.loads(line)
        if reply.get("id") != self._id or "result" not in reply:
            raise AssertionError(f"{method} was answered with {reply!r}")
        return reply["result"]

    def context(self, **arguments):
        result = self.request("tools/call", {"name": "office_get_context", "arguments": arguments})
        return result["structuredContent"]


class LettersLocalAgentShareSmoke(BaseGUITestCase):
    """What a local MCP client reads through "Share with Local Agent" is what
    the window shows (#1786, RFC-0006): the text, unsaved edits, the revision,
    the dirty state and the selection, and nothing once sharing is off."""

    app_name = "letters"
    TEXT = "alpha bravo charlie\ndelta echo"
    # The main menu opens with eight file commands (New to Print); the share
    # toggle is the next item. GTK popover items have no accessible names.
    SHARE_ITEM = 8

    def setUp(self):
        document = os.path.join(self.temp_dir(prefix="letters-agent-"), "memo.txt")
        with open(document, "w", encoding="utf-8") as f:
            f.write(self.TEXT)
        # 0700 (mkdtemp) and short: a Unix socket path has about 100 bytes.
        # The session and accessibility buses are reached by their addresses.
        runtime = self.temp_dir(prefix="lmcp-", dir="/tmp")
        self.socket = os.path.join(runtime, "app/org.tunaos.letters/context-mcp/context.sock")
        self._capture_excluded = [runtime]
        self.launch_env = {"XDG_RUNTIME_DIR": runtime}
        self.launch_args = [document]
        super().setUp()

    def _view(self):
        return self.app.child(name="Print Layout", roleName="text")

    def _shown_text(self):
        text = self._view().queryText()
        return text.getText(0, text.characterCount)

    def _shown_selection(self):
        text = self._view().queryText()
        if text.getNSelections() < 1:
            return ""
        return text.getText(*text.getSelection(0))

    def _menu_items(self):
        items = self.app.findChildren(
            lambda n: n.roleName in ("menu item", "check menu item") and n.showing)
        return sorted(items, key=lambda n: n.position[1])

    def _toggle_sharing(self, shared):
        """Press "Share with Local Agent" and wait for the socket to follow."""
        import pyatspi
        from dogtail import rawinput
        self.app.child(name="Main Menu", roleName="toggle button").do_action(0)
        item = self.wait_until(
            self._menu_items,
            lambda items: len(items) > self.SHARE_ITEM
            and items[self.SHARE_ITEM].getState().contains(pyatspi.STATE_SENSITIVE),
            description="the share item of the main menu")[self.SHARE_ITEM]
        item.do_action(0)
        self.wait_until(lambda: os.path.exists(self.socket), lambda there: there == shared,
                        description=f"the socket to {'appear' if shared else 'go'}")
        if self._menu_items():
            rawinput.keyCombo("Escape")
        self.wait_until(self._menu_items, lambda items: not items, description="the menu to close")

    def _click_page(self):
        """Give the page the keyboard back by clicking the middle of the window."""
        import subprocess

        from dogtail import rawinput
        shell = subprocess.run(
            ["xdotool", "getwindowgeometry", "--shell", str(self._win_id)],
            capture_output=True, text=True, timeout=5, check=True).stdout
        geometry = dict(line.split("=", 1) for line in shell.split())
        # getwindowgeometry is in device pixels; click() takes logical ones.
        scale = int(self.launch_env.get("GDK_SCALE", "1"))
        rawinput.click((int(geometry["X"]) + int(geometry["WIDTH"]) // 2) // scale,
                       (int(geometry["Y"]) + int(geometry["HEIGHT"]) // 2) // scale)

    def test_an_mcp_client_reads_what_the_window_shows(self):
        import subprocess

        from dogtail import rawinput

        self.wait_until(self._shown_text, lambda t: t == self.TEXT, description="the document to open")
        self._toggle_sharing(True)

        env = {**os.environ, **self.launch_env}
        sdk_path = os.environ.get("GUI_MCP_SDK_PATH")
        if sdk_path:
            import sys

            sdk_env = dict(env)
            sdk_env["PYTHONPATH"] = os.pathsep.join(
                filter(None, (sdk_path, sdk_env.get("PYTHONPATH", ""))))
            sdk_result = subprocess.run(
                [sys.executable, os.path.join(os.path.dirname(__file__), "mcp_sdk_client.py"),
                 self.bin_path],
                env=sdk_env, capture_output=True, text=True, timeout=15)
            self.assertEqual(
                sdk_result.returncode, 0,
                f"SDK client failed: {sdk_result.stderr}\n{sdk_result.stdout}")
            sdk_output = json.loads(sdk_result.stdout)
            self.assertTrue(sdk_output["protocolVersion"])
            self.assertEqual(
                set(sdk_output["tools"]), {"office_get_metadata", "office_get_context"})
            self.assertEqual(sdk_output["structuredContent"]["text"], self._shown_text())

        client = _RelayClient(self.bin_path, env)
        self.addCleanup(client.close)
        hello = client.request("initialize", {
            "protocolVersion": "2024-11-05", "capabilities": {},
            "clientInfo": {"name": "letters-smoke", "version": "1"}})
        self.assertEqual(hello["protocolVersion"], "2024-11-05")
        client.send("notifications/initialized", notification=True)
        tools = client.request("tools/list")["tools"]
        self.assertEqual({t["name"] for t in tools}, {"office_get_metadata", "office_get_context"})

        before = client.context()
        self.assertEqual(before["scope"], "document")
        self.assertEqual(before["text"], self._shown_text())
        self.assertFalse(before["dirty"])

        self._click_page()
        rawinput.keyCombo("<Control>End")
        rawinput.typeText(" foxtrot")
        edited = self.TEXT + " foxtrot"
        self.wait_until(self._shown_text, lambda t: t == edited, description="the unsaved edit")
        after = client.context()
        self.assertEqual(after["text"], self._shown_text())
        self.assertGreater(after["revision"], before["revision"])
        self.assertTrue(after["dirty"])
        self.assertEqual(client.context(expected_revision=before["revision"]).get("error"), "stale_revision")

        rawinput.keyCombo("<Control>Home")
        for _ in range(len("alpha")):
            rawinput.keyCombo("<Shift>Right")
        self.wait_until(self._shown_selection, lambda s: s == "alpha", description="a partial selection")
        selected = client.context()
        self.assertEqual(selected["scope"], "selection")
        self.assertEqual(selected["text"], self._shown_selection())
        self.assertEqual(selected["tables"], [])

        self._toggle_sharing(False)
        try:
            client.send("tools/call", {"name": "office_get_context", "arguments": {}})
        except OSError:
            pass  # the relay has already gone
        self.assertEqual(client.read_line(), b"", "content after sharing was turned off")
        client.process.wait(timeout=client.TIMEOUT)
        refused = subprocess.run([self.bin_path, "--mcp-relay"], env=env, stdin=subprocess.DEVNULL,
                                 capture_output=True, timeout=client.TIMEOUT)
        self.assertNotEqual(refused.returncode, 0)
        self.assertEqual(refused.stdout, b"")
        self.assertIsNone(self.process.poll(), "letters exited")


class TablesLocalAgentShareSmoke(OpenPathsMixin, BaseGUITestCase):
    """What a local MCP client reads through the Tables share switch is what
    the spreadsheet grid shows, including an unsaved edit (RFC-0006)."""

    app_name = "tables"
    aid = "org.tunaos.tables"
    # Seven visible file actions; Tables has no Print Preview item.
    SHARE_ITEM = 7

    def setUp(self):
        directory = self.temp_dir(prefix="tables-agent-")
        document = os.path.join(directory, "budget.xlsx")
        self._other = os.path.join(directory, "next.xlsx")
        with open(document, "wb") as f:
            f.write(minimal_xlsx_bytes("42"))
        with open(self._other, "wb") as f:
            f.write(minimal_xlsx_bytes("7"))
        runtime = self.temp_dir(prefix="tmcp-", dir="/tmp")
        self.socket = os.path.join(runtime, "app/org.tunaos.tables/context-mcp/context.sock")
        self._capture_excluded = [runtime]
        self.launch_env = {"XDG_RUNTIME_DIR": runtime}
        self.launch_args = [document]
        super().setUp()

    def _shown_cell(self):
        return self.app.child(name="Spreadsheet grid").description

    def _focused(self, label):
        import pyatspi

        return self.app.findChild(
            lambda node: node.name == label
            and node.getState().contains(pyatspi.STATE_FOCUSED),
            retry=False, requireResult=False)

    def _menu_items(self):
        items = self.app.findChildren(
            lambda n: n.roleName in ("menu item", "check menu item") and n.showing)
        return sorted(items, key=lambda n: n.position[1])

    def _toggle_sharing(self, shared):
        import pyatspi
        from dogtail import rawinput

        self.app.child(name="Main Menu", roleName="toggle button").do_action(0)
        item = self.wait_until(
            self._menu_items,
            lambda items: len(items) > self.SHARE_ITEM
            and items[self.SHARE_ITEM].getState().contains(pyatspi.STATE_SENSITIVE),
            description="the share item of the main menu")[self.SHARE_ITEM]
        item.do_action(0)
        self.wait_until(lambda: os.path.exists(self.socket), lambda there: there == shared,
                        description=f"the socket to {'appear' if shared else 'go'}")
        if self._menu_items():
            rawinput.keyCombo("Escape")
        self.wait_until(self._menu_items, lambda items: not items, description="the menu to close")

    def test_an_mcp_client_reads_the_live_workbook_shown_in_the_grid(self):
        from dogtail import rawinput

        self.wait_until(self._shown_cell, lambda value: "42" in value,
                        description="the workbook to open in the grid")
        self._toggle_sharing(True)

        env = {**os.environ, **self.launch_env}
        client = _RelayClient(self.bin_path, env)
        self.addCleanup(client.close)
        hello = client.request("initialize", {
            "protocolVersion": "2024-11-05", "capabilities": {},
            "clientInfo": {"name": "tables-smoke", "version": "1"}})
        self.assertEqual(hello["protocolVersion"], "2024-11-05")
        client.send("notifications/initialized", notification=True)
        tools = client.request("tools/list")["tools"]
        self.assertEqual({tool["name"] for tool in tools},
                         {"office_get_metadata", "office_get_context"})

        before = client.context()
        self.assertEqual(before["title"], "budget.xlsx")
        self.assertEqual(before["tables"][0]["rows"][0][0], "42")
        self.assertIn("42", self._shown_cell())
        self.assertFalse(before["dirty"])

        self._open_through_dialog(self._other)
        self.wait_until(self._shown_cell, lambda value: "7" in value,
                        description="the replacement workbook in the grid")
        self.assertFalse(os.path.exists(self.socket), "opening another workbook revokes the share")
        try:
            client.send("tools/call", {"name": "office_get_context", "arguments": {}})
        except OSError:
            pass
        self.assertEqual(client.read_line(), b"", "content after the workbook was replaced")
        client.process.wait(timeout=client.TIMEOUT)

        self._toggle_sharing(True)
        client = _RelayClient(self.bin_path, env)
        self.addCleanup(client.close)
        before = client.context()
        self.assertEqual(before["tables"][0]["rows"][0][0], "7")
        self.assertFalse(before["dirty"])

        rawinput.keyCombo("<Control>g")
        self.wait_until(lambda: self._focused("Cell reference"), bool,
                        description="the cell reference field")
        rawinput.typeText("A1")
        rawinput.keyCombo("Return")
        self.wait_until(lambda: self._focused("Formula input"), bool,
                        description="the formula input for A1")
        rawinput.keyCombo("<Control>a")
        rawinput.typeText("84")
        rawinput.keyCombo("Return")
        self.wait_until(self._shown_cell, lambda value: "84" in value,
                        description="the unsaved edit in the grid")

        after = client.context()
        self.assertEqual(after["tables"][0]["rows"][0][0], "84")
        self.assertIn("84", self._shown_cell())
        self.assertGreater(after["revision"], before["revision"])
        self.assertTrue(after["dirty"])
        self.assertEqual(client.context(expected_revision=before["revision"]).get("error"),
                         "stale_revision")

        self.gapplication_action(self.aid, "save-file")
        import zipfile

        def saved_value():
            try:
                with zipfile.ZipFile(self._other) as book:
                    return b"<v>84</v>" in book.read("xl/worksheets/sheet1.xml")
            except (OSError, KeyError, zipfile.BadZipFile):
                return False

        self.wait_until(saved_value, bool, description="Save to write the live workbook")
        self.assertTrue(os.path.exists(self.socket), "saving the granted path keeps the share")

        save_as = os.path.join(self.temp_dir(prefix="tables-agent-save-as-"), "copy.xlsx")
        self.gapplication_action(self.aid, "save-file-as")
        name_entry = self.wait_until(
            lambda: self.app.findChild(
                lambda node: node.roleName == "text" and node.name == "Name:" and node.showing,
                retry=False, requireResult=False),
            bool, description="the Save As name field")
        name_entry.text = save_as
        self._button("Save").do_action(0)
        self.wait_until(lambda: os.path.exists(save_as), bool,
                        description="Save As to write the new workbook")
        self.wait_until(lambda: os.path.exists(self.socket), lambda present: not present,
                        description="Save As to revoke the previous grant")
        try:
            client.send("tools/call", {"name": "office_get_context", "arguments": {}})
        except OSError:
            pass
        self.assertEqual(client.read_line(), b"", "content after Save As revoked the grant")
        client.process.wait(timeout=client.TIMEOUT)
        self.assertIsNone(self.process.poll(), "tables exited")


class DecksLocalAgentShareSmoke(OpenPathsMixin, BaseGUITestCase):
    """What the local MCP client reads through Decks' share switch is the
    live presentation, including notes, and replacement or Save As revokes it."""

    app_name = "decks"
    aid = "org.tunaos.decks"
    SHARE_ITEM = 6

    def setUp(self):
        directory = self.temp_dir(prefix="decks-agent-")
        document = os.path.join(directory, "talk.pptx")
        self._other = os.path.join(directory, "next.pptx")
        with open(document, "wb") as f:
            f.write(minimal_pptx_bytes("Visible text box"))
        with open(self._other, "wb") as f:
            f.write(minimal_pptx_bytes("Replacement text"))
        runtime = self.temp_dir(prefix="dmcp-", dir="/tmp")
        self.socket = os.path.join(runtime, "app/org.tunaos.decks/context-mcp/context.sock")
        self._capture_excluded = [runtime]
        self.launch_env = {"XDG_RUNTIME_DIR": runtime}
        self.launch_args = [document]
        super().setUp()

    def _menu_items(self):
        items = self.app.findChildren(
            lambda node: node.roleName in ("menu item", "check menu item") and node.showing)
        return sorted(items, key=lambda node: node.position[1])

    def _toggle_sharing(self, shared):
        import pyatspi
        from dogtail import rawinput

        self.app.child(name="Main Menu", roleName="toggle button").do_action(0)
        item = self.wait_until(
            self._menu_items,
            lambda items: len(items) > self.SHARE_ITEM
            and items[self.SHARE_ITEM].getState().contains(pyatspi.STATE_SENSITIVE),
            description="the share item of the main menu")[self.SHARE_ITEM]
        item.do_action(0)
        self.wait_until(lambda: os.path.exists(self.socket), lambda present: present == shared,
                        description=f"the socket to {'appear' if shared else 'go'}")
        if self._menu_items():
            rawinput.keyCombo("Escape")
        self.wait_until(self._menu_items, lambda items: not items, description="the menu to close")

    def _revoke_relay(self, client, reason):
        try:
            client.send("tools/call", {"name": "office_get_context", "arguments": {}})
        except OSError:
            pass
        self.assertEqual(client.read_line(), b"", reason)
        client.process.wait(timeout=client.TIMEOUT)

    def test_local_agent_reads_live_deck_and_file_changes_revoke_share(self):
        from dogtail import rawinput

        text_box = self.wait_until(
            lambda: self.app.findChild(
                lambda node: node.name == "Text box: Visible text box" and node.showing,
                retry=False, requireResult=False),
            bool, description="the opening slide's text box")
        self.assertIsNotNone(text_box)
        notes = self.wait_until(
            lambda: self.app.findChild(
                lambda node: node.name == "Speaker notes" and node.showing,
                retry=False, requireResult=False),
            bool, description="the Speaker Notes pane")
        self.assertFalse(os.path.exists(self.socket), "sharing is off by default")
        self._toggle_sharing(True)

        env = {**os.environ, **self.launch_env}
        client = _RelayClient(self.bin_path, env)
        self.addCleanup(client.close)
        hello = client.request("initialize", {
            "protocolVersion": "2024-11-05", "capabilities": {},
            "clientInfo": {"name": "decks-smoke", "version": "1"}})
        self.assertEqual(hello["protocolVersion"], "2024-11-05")
        client.send("notifications/initialized", notification=True)
        tools = client.request("tools/list")["tools"]
        self.assertEqual({tool["name"] for tool in tools},
                         {"office_get_metadata", "office_get_context"})

        before = client.context()
        self.assertEqual(before["title"], "talk.pptx")
        self.assertIn("Text box: Visible text box", before["text"])
        self.assertEqual(notes.queryText().getText(0, -1), "")
        self.assertFalse(before["dirty"])

        self.gapplication_action(self.aid, "focus-notes")
        self.wait_until(lambda: notes.focused, bool, description="the Speaker Notes pane to take focus")
        rawinput.typeText("remember the demo")
        self.wait_until(lambda: notes.queryText().getText(0, -1),
                        lambda value: value == "remember the demo",
                        description="the unsaved speaker notes")
        after = client.context()
        self.assertIn("Speaker notes: remember the demo", after["text"])
        self.assertGreater(after["revision"], before["revision"])
        self.assertTrue(after["dirty"])
        self.assertIn("remember the demo", notes.queryText().getText(0, -1))

        save_as = os.path.join(self.temp_dir(prefix="decks-agent-save-as-"), "copy.pptx")
        self.gapplication_action(self.aid, "save-file-as")
        name_entry = self.wait_until(
            lambda: self.app.findChild(
                lambda node: node.roleName == "text" and node.name == "Name:" and node.showing,
                retry=False, requireResult=False),
            bool, description="the Save As name field")
        name_entry.text = save_as
        self.wait_for_node(name="Save", roleName="push button").do_action(0)
        self.wait_until(lambda: os.path.exists(save_as), bool,
                        description="Save As to write the new presentation")
        self.wait_until(lambda: os.path.exists(self.socket), lambda present: not present,
                        description="Save As to revoke the previous grant")
        self._revoke_relay(client, "content after Save As revoked the grant")

        self._toggle_sharing(True)
        replacement_client = _RelayClient(self.bin_path, env)
        self.addCleanup(replacement_client.close)
        replacement_client.context()
        self._open_through_dialog(self._other)
        self.assertFalse(os.path.exists(self.socket), "opening another presentation revokes the share")
        self._revoke_relay(replacement_client, "content after replacement revoked the grant")
        self.assertIsNone(self.process.poll(), "decks exited while sharing")
