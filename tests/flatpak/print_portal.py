#!/usr/bin/env python3
"""Print to PDF from the installed Tables and Decks Flatpaks (#2839).

Each app opens a document in xdg-documents, `app.print` is activated over
D-Bus, and the print portal's own dialog (xdg-desktop-portal-gtk) is told,
over AT-SPI, to Print to File. The PDF the portal writes is then read.

Run it under `xvfb-run` and `dbus-run-session`, with both apps installed,
xdg-desktop-portal, xdg-desktop-portal-gtk, AT-SPI, pyatspi and poppler. It
fails, never skips, when one is missing. SUITE_PRINT_SPOOL, the GUI tests'
hook, must stay unset: it bypasses the dialog.

`--documents DIR` only writes the two documents, and `--verify APP PDF` only
reads a PDF, so both can be tried without Flatpak.

A failure is also printed as a GitHub annotation, and written with its
traceback to print-error.log: the job log needs admin rights to read.
"""

import os
import shutil
import subprocess
import sys
import time
import traceback
import zipfile
from pathlib import Path

TABLES = "org.tunaos.tables"
DECKS = "org.tunaos.decks"
PORTAL_UI = "xdg-desktop-portal-gtk"
TIMEOUT = 90
ERROR_LOG = "print-error.log"

# Wider and longer than one A4 page.
ROWS, COLUMNS = 120, 24
# What Export as PDF makes of that sheet: 3 runs of columns, each 3 pages long.
SHEET_PAGES = 9
SLIDES = ("Aardvark opening", "Bellwether figures", "Cormorant plans", "Dromedary thanks")
# Points: A4, and the deck's own 28cm by 15.75cm slide.
PAGE_SIZE = {TABLES: (595.28, 841.89), DECKS: (793.70, 446.46)}


def sheet_labels():
    """The first row names every column, the first column every row."""
    return [f"c{c}" for c in range(1, COLUMNS + 1)] + [f"r{r}" for r in range(2, ROWS + 1)] + ["end"]


NAMESPACES = " ".join(
    f'xmlns:{prefix}="urn:oasis:names:tc:opendocument:xmlns:{name}:1.0"'
    for prefix, name in (("office", "office"), ("style", "style"), ("draw", "drawing"), ("text", "text"),
                         ("svg", "svg-compatible"), ("fo", "xsl-fo-compatible"), ("table", "table")))


def write_odf(path, kind, parts):
    mimetype = f"application/vnd.oasis.opendocument.{kind}"
    entries = "".join(f'<manifest:file-entry manifest:full-path="{name}" manifest:media-type="text/xml"/>'
                      for name in parts)
    manifest = ('<?xml version="1.0" encoding="UTF-8"?>'
                '<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">'
                f'<manifest:file-entry manifest:full-path="/" manifest:media-type="{mimetype}"/>'
                f"{entries}</manifest:manifest>")
    with zipfile.ZipFile(path, "w") as odf:
        odf.writestr("mimetype", mimetype)
        for name, xml in parts.items():
            odf.writestr(name, xml)
        odf.writestr("META-INF/manifest.xml", manifest)
    return path


def xml_part(root, body):
    return (f'<?xml version="1.0" encoding="UTF-8"?><office:{root} {NAMESPACES} office:version="1.2">'
            f"{body}</office:{root}>")


def write_sheet(directory):
    """An .ods and not a .csv: Tables fits a CSV's columns to their text, so
    the page count would follow the runtime's fonts."""
    rows = [[f"c{c}" for c in range(1, COLUMNS + 1)]]
    rows += [[f"r{r}"] + ["x"] * (COLUMNS - 1) for r in range(2, ROWS + 1)]
    rows[-1][-1] = "end"
    table = "".join(
        "<table:table-row>"
        + "".join(f'<table:table-cell office:value-type="string"><text:p>{cell}</text:p></table:table-cell>'
                  for cell in row)
        + "</table:table-row>" for row in rows)
    body = f'<office:body><office:spreadsheet><table:table table:name="Ledger">{table}</table:table></office:spreadsheet></office:body>'
    return write_odf(directory / "ledger.ods", "spreadsheet", {"content.xml": xml_part("document-content", body)})


def write_deck(directory):
    slides = "".join(
        f'<draw:page draw:name="s{n}" draw:master-page-name="Default">'
        '<draw:frame svg:x="2cm" svg:y="2cm" svg:width="20cm" svg:height="3cm">'
        f"<draw:text-box><text:p>{text}</text:p></draw:text-box></draw:frame></draw:page>"
        for n, text in enumerate(SLIDES))
    content = xml_part("document-content", f"<office:body><office:presentation>{slides}</office:presentation></office:body>")
    styles = xml_part("document-styles",
                      '<office:automatic-styles><style:page-layout style:name="PM1">'
                      '<style:page-layout-properties fo:page-width="28cm" fo:page-height="15.75cm"/>'
                      "</style:page-layout></office:automatic-styles><office:master-styles>"
                      '<style:master-page style:name="Default" style:page-layout-name="PM1"/>'
                      "</office:master-styles>")
    return write_odf(directory / "talk.odp", "presentation", {"content.xml": content, "styles.xml": styles})


DOCUMENTS = {TABLES: write_sheet, DECKS: write_deck}


def expect(what, ok, detail=""):
    if not ok:
        raise AssertionError(f"FAILED: {what} {detail}")
    print(f"ok: {what}", flush=True)


def output(*command):
    return subprocess.run(command, check=True, text=True, timeout=TIMEOUT, stdout=subprocess.PIPE).stdout


def read_pdf(path):
    """((width, height), text) of each page."""
    info = output("pdfinfo", "-f", "1", "-l", "10000", str(path))
    sizes = [(float(words[3]), float(words[5])) for words in map(str.split, info.splitlines())
             if len(words) > 5 and words[0] == "Page" and words[2] == "size:"]
    return [(size, output("pdftotext", "-layout", "-f", str(n), "-l", str(n), str(path), "-"))
            for n, size in enumerate(sizes, 1)]


def verify(app, pages):
    want = SHEET_PAGES if app == TABLES else len(SLIDES)
    expect(f"{app}: {want} pages", len(pages) == want, f"got {len(pages)}")
    width, height = PAGE_SIZE[app]
    sizes = {size for size, _ in pages}
    expect(f"{app}: every page is {width} x {height} pt",
           all(abs(w - width) < 1 and abs(h - height) < 1 for w, h in sizes), sizes)
    if app == TABLES:
        words = {word for _, text in pages for word in text.split()}
        missing = [label for label in sheet_labels() if label not in words]
        expect(f"{app}: every row and column is printed", not missing, missing[:10])
    else:
        for number, (slide, (_, text)) in enumerate(zip(SLIDES, pages), 1):
            expect(f"{app}: page {number} is the slide {slide!r}", slide in " ".join(text.split()), repr(text))


# --- Driving the installed apps ----------------------------------------------

def wait_for(what, probe):
    deadline = time.monotonic() + TIMEOUT
    while time.monotonic() < deadline:
        found = probe()
        if found:
            return found
        time.sleep(1)
    raise AssertionError(f"FAILED: timed out waiting for {what}")


def gdbus(dest, path, method, *args):
    return subprocess.run(["gdbus", "call", "--session", "--timeout", "30", "--dest", dest,
                           "--object-path", path, "--method", method, *args],
                          text=True, timeout=TIMEOUT, capture_output=True)


def descendants(node):
    yield node
    for child in node:
        if child is not None:
            yield from descendants(child)


def portal_nodes():
    """Every showing accessible of the portal's process."""
    import pyatspi

    desktop = pyatspi.Registry.getDesktop(0)
    desktop.clearCache()
    for app in desktop:
        if app is not None and app.name == PORTAL_UI:
            app.clearCache()
            for node in descendants(app):
                if node.getState().contains(pyatspi.STATE_SHOWING):
                    yield node


def print_controls(nodes):
    """The dialog's Print to File row and its Print button; None for a missing one."""
    cell = next((n for n in nodes if n.getRoleName() == "table cell" and n.name == "Print to File"), None)
    button = next((n for n in nodes if n.getRoleName() in ("button", "push button") and n.name == "Print"), None)
    return cell, button


def confirm_print_to_file():
    """Choose Print to File and press Print, if the dialog is up."""
    from gi.repository import GLib

    try:
        cell, button = print_controls(list(portal_nodes()))
        if cell is None or button is None:
            return False
        table = cell.parent.queryTable()
        table.addRowSelection(table.getRowAtIndex(cell.getIndexInParent()))
        time.sleep(1)
        button.queryAction().doAction(0)
        return True
    except (GLib.Error, LookupError, NotImplementedError):
        return False  # the tree changed while it was read


def written_pdfs():
    """PDFs under the home directory, but not the apps' own job files or Flatpak's."""
    home = Path.home()
    return {p for p in home.rglob("*.pdf") if p.relative_to(home).parts[0] not in (".var", ".local")}


def complete(path):
    return subprocess.run(["pdfinfo", str(path)], capture_output=True, timeout=TIMEOUT).returncode == 0


def note_accessibles(error):
    """Add what the portal shows to `error`, without ever replacing it."""
    try:
        found = [(n.getRoleName(), n.name) for n in portal_nodes() if n.name]
        error.add_note(f"portal accessibles: {found}")
    except Exception as unreadable:
        error.add_note(f"portal accessibles unreadable: {unreadable!r}")


def stop(app, process):
    """End the app; a cleanup that hangs must not replace the first error."""
    try:
        subprocess.run(["flatpak", "kill", app], check=False, timeout=TIMEOUT)
        process.wait(timeout=TIMEOUT)
    except subprocess.TimeoutExpired as hung:
        print(f"stopping {app}: {hung}", file=sys.stderr)
        process.kill()
        process.wait()


def print_from(app, documents):
    document = DOCUMENTS[app](documents)
    before = written_pdfs()
    log = Path(f"{app}.log").open("w")
    process = subprocess.Popen(["flatpak", "run", "--env=SUITE_NO_WELCOME=1", app, str(document)],
                               stdout=log, stderr=subprocess.STDOUT)
    object_path = "/" + app.replace(".", "/")
    try:
        def ready():
            if process.poll() is not None:
                raise AssertionError(f"FAILED: {app} exited with {process.returncode}")
            owned = gdbus("org.freedesktop.DBus", "/org/freedesktop/DBus",
                          "org.freedesktop.DBus.NameHasOwner", app).stdout.startswith("(true")
            return owned and gdbus(app, object_path, "org.gtk.Actions.Describe", "print").returncode == 0

        wait_for(f"{app} to offer app.print", ready)
        done = gdbus(app, object_path, "org.gtk.Actions.Activate", "print", "[]", "{}")
        expect(f"{app}: app.print activated", done.returncode == 0, done.stderr)
        wait_for(f"{app}: Print to File in the portal's print dialog", confirm_print_to_file)
        printed = wait_for(f"{app}: the printed PDF",
                           lambda: [p for p in written_pdfs() - before if complete(p)])
        expect(f"{app}: the portal wrote one PDF", len(printed) == 1, printed)
        # Moved before it is read: the job's artifact then has a bad one too,
        # and it is out of the next app's way.
        pdf = shutil.move(printed[0], f"{app}.pdf")
        verify(app, read_pdf(pdf))
    except BaseException as error:
        note_accessibles(error)  # while the app still holds its dialog open
        raise
    finally:
        stop(app, process)
        log.close()
        print(Path(log.name).read_text(), file=sys.stderr)


def report(error, app):
    """One `::error::` line and ERROR_LOG, with the end of `app`'s log."""
    if not getattr(error, "__notes__", None):
        note_accessibles(error)
    Path(ERROR_LOG).write_text("".join(traceback.format_exception(error)))
    message = f"{type(error).__name__}: {error}"
    log = Path(f"{app}.log")
    if app and log.exists():
        tail = "\n".join(log.read_text(errors="replace").splitlines()[-30:])
        message += f"\n--- end of {log} ---\n{tail[-3000:]}"
    escaped = message.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
    print(f"::error title=Print check::{escaped}", flush=True)


def drive():
    app = None
    try:
        expect("SUITE_PRINT_SPOOL is unset", "SUITE_PRINT_SPOOL" not in os.environ)
        # Starts the portal with its print backend, or fails here.
        version = gdbus("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop",
                        "org.freedesktop.DBus.Properties.Get", "org.freedesktop.portal.Print", "version")
        expect("the print portal is there", version.returncode == 0, version.stderr)
        documents = Path.home() / "Documents"
        documents.mkdir(exist_ok=True)
        for app in DOCUMENTS:
            print_from(app, documents)
    except BaseException as error:
        report(error, app)
        raise


if __name__ == "__main__":
    args = sys.argv[1:]
    if not args:
        drive()
    elif args[0] == "--documents":
        for write in DOCUMENTS.values():
            print(write(Path(args[1])))
    elif args[0] == "--verify":
        verify(args[1], read_pdf(args[2]))
    else:
        sys.exit(__doc__)
