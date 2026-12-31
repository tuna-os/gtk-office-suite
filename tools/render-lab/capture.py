#!/usr/bin/env python3
"""Capture what our apps draw for each fixture.

Tier A  app under Xvfb; its test-render-dump action writes A-<n>.png from
        GTK's own render nodes (suite_common::render_dump).
Tier B  app under gtk4-broadwayd; headless Chromium screenshots the
        Broadway page and the document area is cropped using geom.json.

Usage: capture.py <fixtures-dir> <out-dir> [--app APP] [--tier A|B]...
Needs the binaries in target/debug (or $RENDER_LAB_BIN) and compiled
GSettings schemas (made on the fly from flatpak/*.gschema.xml).
"""

import argparse
import glob
import json
import math
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from timing import timed  # noqa: E402

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
BIN = os.environ.get("RENDER_LAB_BIN", os.path.join(REPO, "target", "debug"))
APP_IDS = {"letters": "org.tunaos.letters", "tables": "org.tunaos.tables", "decks": "org.tunaos.decks"}
# Big enough that a whole A4/Letter page at the app's fit-width scale and a
# 16:9 slide are fully on screen.
WINDOW = (1100, 1700)
# Decks is landscape: in the portrait window its slide came out 681 px wide
# on screen (Tier B) against Tier A's 1280 px render, so 10-11 pt text was
# ~6 px tall and OCR could not read it (decks/table B words 0.33-0.67 on
# text drawn correctly). A landscape window shows the slide at about the
# size Tier A renders it.
# Tables is taller: Tier A dumps the printed range only as far as the window
# shows it, and a sheet of 87 rows (bics-sectoral-consumption-estimates,
# #2724: 1621 px of grid against ~1520 in the 1700 px window) lost its last
# rows and their words, where Calc prints them all.
WINDOWS = {"decks": (1760, 1100), "tables": (1100, 2000)}


# The least space the page view leaves beside a page, each side, in Letters.
PAGE_GUTTER = 24


def window(app, dest=None):
    """The browser viewport (and so the maximized window) for `app`. A
    Letters page wider than the window, landscape A4 in the portrait window,
    runs off its right edge and no part of the screenshot can match it
    (two real-corpus documents lost Tier B to it, #1200): the window is
    widened to the widest page Tier A drew. A page that fits keeps the
    window it had."""
    w, h = WINDOWS.get(app, WINDOW)
    if app == "letters" and dest:
        from PIL import Image

        widest = max((Image.open(p).width for p in glob.glob(os.path.join(dest, "A-*.png"))), default=0)
        w = max(w, widest + 2 * PAGE_GUTTER)
    return w, h
TIMEOUT = 60
# View preferences that must match how LibreOffice prints the reference.
# Tables fixtures print without gridlines (fixtures.py says why), so the
# grid is captured with the user's "Show gridlines" preference off.
VIEW_SETTINGS = {"tables": "show-gridlines=false\n"}
SOLID_CSD_BORDER = 5  # px per side, GTK 4.14 on X11 without compositing
# Tier B's crop must match the app's own render (A-1.png from the same
# process) this closely, in mean absolute grey levels, or it is rejected.
# The same page drawn on screen and into the dump differs only in how the
# glyphs are rasterised: nothing with the Liberation fonts (0.03), but up
# to 4.9 for a fallback font standing in for a document's Palatino or Arial
# (explanatory-note, #1211). A page that is cut off, covered or not drawn
# is far above this (test_render_lab_locate).
MAX_LOCATE_DIFF = 6.0


def schemas_dir():
    d = os.path.join(tempfile.gettempdir(), "render-lab-schemas")
    os.makedirs(d, exist_ok=True)
    for f in glob.glob(os.path.join(REPO, "flatpak", "*.gschema.xml")):
        shutil.copy(f, d)
    subprocess.run(["glib-compile-schemas", d], check=True)
    return d


def base_env(home):
    env = dict(os.environ)
    env.update(
        GSETTINGS_SCHEMA_DIR=schemas_dir(),
        GSETTINGS_BACKEND="keyfile",
        GTK_OFFICE_TEST_MODE="1",
        HOME=home,
        XDG_CONFIG_HOME=os.path.join(home, "config"),
        XDG_DATA_HOME=os.path.join(home, "data"),
        XDG_CACHE_HOME=os.path.join(home, "cache"),
        XDG_STATE_HOME=os.path.join(home, "state"),
        GTK_A11Y="none",
        ADW_DISABLE_PORTAL="1",
        NO_AT_BRIDGE="1",
        LANG="C.UTF-8",
        # No first-run welcome (suite-common/src/welcome.rs): every capture
        # starts from a fresh home, so the dialog was due on every launch
        # and covered the page in each Broadway screenshot. Tier B found
        # no page under it ("no good match") and scored nothing, for every
        # fixture and real document, from #2161 on.
        SUITE_NO_WELCOME="1",
    )
    return env


def seed_settings(home, maximized=False, extra=0):
    """Window size comes from each app's GSettings. Seed a window tall
    enough for a whole A4/Letter page at the apps' fit-width scale, so the
    capture is never cut off by the viewport.

    Broadway (Tier B) needs `maximized`: GDK's Broadway backend starts with
    a hard-coded 1024x768 monitor and the app presents its window before
    broadwayd's real screen size arrives, so a plain default size is clamped
    to 1024x768 and never grows back. Maximized toplevels are the one case
    GDK resizes when the screen size arrives (gdkdisplay-broadway.c,
    _gdk_broadway_display_size_changed), and the browser viewport is exactly
    WINDOW, so both tiers lay the document out in the same 1100x1700."""
    d = os.path.join(home, "config", "glib-2.0", "settings")
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, "keyfile"), "w") as f:
        for name, app in APP_IDS.items():
            path = "/".join(app.split("."))
            w, h = window(name)
            f.write(
                f"[{path}]\nwindow-width={w + extra}\nwindow-height={h + extra}\n"
                f"window-maximized={'true' if maximized else 'false'}\n{VIEW_SETTINGS.get(name, '')}\n"
            )


def locate(template_path, screen_path, size=None, hint=None):
    """Top-left of `template` inside `screen` and its mean absolute error
    in grey levels, or None if the template doesn't fit.

    Tier B uses the app's own render (written by the same Broadway process)
    as the template. `hint` is where geom.json says the page is: the window
    is maximized at the browser's origin, so that is normally exact, and
    it is tried first (with a few px of slack). Otherwise the page is
    searched for by FFT cross-correlation of zero-mean grayscale at half
    resolution, refined at full resolution. Correlation alone is unreliable
    for near-uniform templates (a plain dark slide matched 73 px off), so
    whichever candidate has the lower pixel error wins."""
    import numpy as np
    from PIL import Image

    def gray(p, k, centre=True):
        g = Image.open(p).convert("L")
        if size and p == template_path and (abs(g.width - size[0]) > 1 or abs(g.height - size[1]) > 1):
            # Match at on-screen size (a no-op when the template is S-1).
            # geom.json's size is fractional (A4 is 1122.5 px tall) and the
            # template was rendered at whole pixels (1123): within a pixel
            # it is already on-screen size. Resizing it anyway resampled
            # every glyph, and on a page dense with text that alone came to
            # 4.8 grey levels, over MAX_LOCATE_DIFF: twenty real documents
            # lost Tier B to it (#1200).
            g = g.resize((round(size[0]), round(size[1])))
        g = g.resize((max(1, g.width // k), max(1, g.height // k)))
        a = np.asarray(g, dtype=np.float64)
        return a - a.mean() if centre else a

    # Score on raw grey levels: zero-mean images from different crops have
    # different means, which would add a constant to the score.
    tf, sf = gray(template_path, 1, False), gray(screen_path, 1, False)
    if tf.shape[0] > sf.shape[0] or tf.shape[1] > sf.shape[1]:
        return None
    best = [None, None]

    def around(x, y, r):
        for dy in range(-r, r + 1):
            for dx in range(-r, r + 1):
                X, Y = x + dx, y + dy
                if X < 0 or Y < 0 or Y + tf.shape[0] > sf.shape[0] or X + tf.shape[1] > sf.shape[1]:
                    continue
                d = np.abs(sf[Y : Y + tf.shape[0], X : X + tf.shape[1]] - tf).mean()
                if best[0] is None or d < best[0]:
                    best[0], best[1] = d, (X, Y)

    if hint is not None:
        around(round(hint[0]), round(hint[1]), 3)
        if best[0] is not None and best[0] < 1.0:
            return best[1], best[0]

    k = 2
    t, sc = gray(template_path, k), gray(screen_path, k)
    shape = (sc.shape[0] + t.shape[0], sc.shape[1] + t.shape[1])
    corr = np.fft.irfft2(np.fft.rfft2(sc, shape) * np.conj(np.fft.rfft2(t, shape)), shape)
    corr = corr[: sc.shape[0] - t.shape[0] + 1, : sc.shape[1] - t.shape[1] + 1]
    y, x = np.unravel_index(np.argmax(corr), corr.shape)
    around(x * k, y * k, k)
    return best[1], best[0]


# GTK 4.14's icon theme cache can hand a lookup an icon that a loader
# thread is finalizing (#1648): a CSS change at startup re-looks icons up
# while the first wave of icon loads is still finishing. GLib logs this
# critical and the app dies before its first frame. It is a race in GTK,
# not in what the app draws, and it hits a random fixture now and then.
GTK_ICON_RACE = "object_ref: assertion '!object_already_finalized' failed"


# The fix for that race: the GUI test image (the render lab's base) carries
# a GTK built with tests/gui/container/gtk-icon-cache-race.patch and writes
# its name here (#2226, #2237). Every Decks `green -> missing` on main
# (#1673: runs 39006881687, 39011012669, 39014086725, 39395587288) predates
# it; with it, no capture has come back empty since.
GTK_PATCHES = "/etc/gtk-office-suite/gtk-patches"
GTK_ICON_RACE_PATCH = "gtk-icon-cache-race"


def check_gtk_patched(path=GTK_PATCHES, required=None):
    """Whether the GTK the apps load carries the icon cache race fix.
    Without it a random fixture loses its capture now and then (#1673), so
    under CI (GITHUB_ACTIONS, passed in by run.sh) that is an error before
    anything is captured, not a flake to retry. A local image without the
    patch only gets a warning: its captures are still worth having."""
    if required is None:
        required = os.environ.get("GITHUB_ACTIONS") == "true"
    try:
        with open(path) as f:
            if GTK_ICON_RACE_PATCH in f.read():
                return True
    except OSError:
        pass
    msg = (
        f"this image's GTK lacks {GTK_ICON_RACE_PATCH}.patch ({path}); captures will be lost "
        "to GTK's icon cache race (#2226, #1673). Build on the GUI test image (tests/gui/container)."
    )
    if required:
        print(f"::error::render-lab: {msg}")
        sys.exit(2)
    print(f"render-lab: warning: {msg}", file=sys.stderr)
    return False


# A capture that produced nothing is run again, up to this many extra times.
# The icon cache race above was the cause; the retry is the safety net
# behind the patched GTK, not the fix. Every empty attempt is announced
# (a GitHub warning, with the app's exit and the end of its log) so a
# capture the net catches is visible in the run, not absorbed silently.
# The ratchet still fails a fixture that stays empty, and every attempt's
# log is kept.
EMPTY_CAPTURE_RETRIES = 2
# How much of an empty attempt's log goes into the job log. The artifacts
# that hold the whole log expire after 14 days; #1673's first losses could
# not be diagnosed afterwards because the job log said only "A=0".
LOG_TAIL_LINES = 15
# Empty attempts this process has seen: [retried, stayed empty].
EMPTY_CAPTURES = [0, 0]


def describe_exit(returncode, timed_out=False):
    """How the app's process ended, for its capture log."""
    if timed_out:
        return f"did not quit within {TIMEOUT}s"
    if returncode is None:
        return "was still running"
    if returncode < 0:
        try:
            return f"was killed by {signal.Signals(-returncode).name}"
        except ValueError:
            return f"was killed by signal {-returncode}"
    return f"exited with status {returncode}"


def log_tail(text, lines=LOG_TAIL_LINES):
    return "\n".join(f"    | {line}" for line in text.rstrip("\n").splitlines()[-lines:])


def retry_gtk_icon_race(run, log_path):
    """`run()`, a capture or export returning its page count, run again (up
    to EMPTY_CAPTURE_RETRIES more times) while it produces nothing. Each
    empty attempt's log is kept as <log>.attempt<N>; one showing GTK's icon
    cache race (#1648) is also kept as <log>.race. A capture that stays empty
    still counts as missing."""
    n = run()
    for attempt in range(1, EMPTY_CAPTURE_RETRIES + 2):
        if n:
            return n
        try:
            with open(log_path, errors="replace") as f:
                text = f.read()
        except OSError:
            return n
        raced = GTK_ICON_RACE in text
        why = "GTK icon cache race (#1648)" if raced else "no capture"
        if attempt > EMPTY_CAPTURE_RETRIES:
            EMPTY_CAPTURES[1] += 1
            print(f"render-lab: {log_path}: {why}; still empty after {EMPTY_CAPTURE_RETRIES} retries\n{log_tail(text)}", file=sys.stderr)
            return n
        EMPTY_CAPTURES[0] += 1
        if raced:
            shutil.copyfile(log_path, log_path + ".race")
        os.replace(log_path, f"{log_path}.attempt{attempt}")
        # A workflow command on stdout: the run's summary lists it.
        print(f"::warning::render-lab: {log_path}: {why}; running it again ({attempt}/{EMPTY_CAPTURE_RETRIES})", flush=True)
        print(f"render-lab: {log_path}.attempt{attempt} ends:\n{log_tail(text)}", file=sys.stderr, flush=True)
        n = run()
    return n


def start(argv, env, log):
    return subprocess.Popen(argv, env=env, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)


def start_xvfb(display, size, env):
    """Start Xvfb on `display` (":71") at `size` ("WxH") and return once it
    accepts connections. A fixed one-second sleep raced a cold CI runner:
    the app started first, printed "Failed to open display" and exited, and
    the fixture was reported as an export with no PDF."""
    xvfb = start(["Xvfb", display, "-screen", "0", f"{size}x24", "-nolisten", "tcp"], env, subprocess.DEVNULL)
    sock = f"/tmp/.X11-unix/X{display.lstrip(':')}"
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        if xvfb.poll() is not None:
            raise RuntimeError(f"Xvfb {display} exited with {xvfb.returncode}")
        try:
            with socket.socket(socket.AF_UNIX) as s:
                s.connect(sock)
            return xvfb
        except OSError:
            time.sleep(0.1)
    stop(xvfb)
    raise RuntimeError(f"Xvfb {display} did not accept connections within 30s")


def stop(proc):
    if proc and proc.poll() is None:
        os.killpg(proc.pid, signal.SIGTERM)
        try:
            proc.wait(5)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)


def app_argv(app, doc):
    return [os.path.join(BIN, app), doc]


# Fixtures whose Tier A dump is split into one image per printed page
# (GTK_OFFICE_RENDER_PAGES). Tables pages every visible sheet, in workbook
# order, as LibreOffice prints them (tables/paginated-sheets).
# An ODS row marked use-optimal-row-height stores the height Calc last fitted
# (hampshire: 15.76 pt, 21 px), not the one it prints with. The loader fits
# its one-line rows to Calc's rule (SheetModel::fit_unwrapped_rows, called
# from load_ods_workbook), so paginate::pages sees 18.4 px rows for 11 pt
# text and breaks after 50 rows as Calc does, not after 44; the grid fits
# wrapped rows on open (fit_rows_to_content). Fixture:
# tables/paginated-ods-optimal-height.
# ukhsa is paged and in baseline-real.json. hampshire stays on the single
# image: tried paged with Calc's ODS refit limit
# (tables/paginated-ods-optimal-height-long), its Tier A verdict still fell
# from green to amber in render-real run 52430465733.
# norfolk stays on the single image: the 4 pages match Calc's 4, but row
# heights and column widths still differ (words 0.725, 16 lost lines). It
# goes back once the page model matches Calc's breaks for it and a
# render-real run shows no verdict worse than baseline-real.json. hmt and
# insolvency also stay on the single image. So does schedule-of-musts: its
# print titles are now modelled (paginate::title_rows), but lo_render.py
# prints the reference without the file's scale or fit to page
# (unscaled_copy: 28 pages; 9 with them), while paginate::pages keeps them.
# Single-sheet real documents tried paged and left on the single image
# (#2922). Page count matches LibreOffice's, but the Tier A verdict falls
# from green to amber (green needs SSIM 0.75 and scale 1.0 +/- 0.10) because
# some pages score badly once aligned. Local run, LibreOffice 26.2.7, no
# render-real run id:
# - all-reservoir: 5/5 pages, SSIM 0.639
# - avian-influenza: 78/78, SSIM 0.742
# - bics: 6/6, scale 1.276
# - service-reservoir: 6/6, SSIM 0.580, scale 1.245
# Page count differs: fruit-and-vegetable (16 pages against 12) and
# supervising (2 against 42). Both are already amber in baseline-real.json,
# so the ratchet would not report the mismatch.
# Multi-sheet real documents tried paged and left on the single image
# (#2922): none passed. Pages are ours/LibreOffice's; scores are paged Tier A
# verdict, SSIM and scale, then the single-image verdict. Local run,
# LibreOffice 26.2.7, no render-real run id.
# Page count matches, verdict worse than baseline-real.json (green):
# - menb: 19/19, amber .728 1.049; single green
# - july-2026: 10/10, amber .216 1.369; single red
# - otsi: 13/13, amber .413 .973; single green
# - record-of-non-lethal-actions: 11/11, red .283 1.391; single green
# - safeguarding: 10/10, amber .243 1.193; single green
# Page count differs:
# - draft-schedule-4: 7/8, amber .278 2.261; single green
# - exceptional-learning-support: 3/13, red .147 11.62; single green
# - planning-inspectorate: 5/8, red .448 3.919; single green
# - nbs-chis: 6/19, red .265 10.988; single green
# - june-2026: 4/5, red .132 1.198; single amber
# - competition: 10/15, red .332 2.433; single amber
# - sfi26: 13/14, amber .533 1.090; single green
# - available-data: 14/7, red .352 1.610; single green
# Paged run not scored (time limit): air-safety 15/20, dpas 16/39,
# ewco 17/87, 2020-deep-sea 18/37, mining 19/36; single green except
# dpas (amber).
# The commonest cause of a different page count: the file sets a print scale
# or fit to page (all but planning, draft-schedule-4, sfi26 and
# available-data), which only the reference drops.
PAGED_DUMP = {
    "tables/paginated",
    "tables/paginated-columns",
    "tables/paginated-margins",
    "tables/paginated-letter",
    "tables/paginated-default-col-width",
    "tables/paginated-manual-breaks",
    "tables/paginated-sheets",
    "tables/paginated-ods-header-margin",
    "tables/paginated-ods-optimal-height",
    "tables/paginated-ods-optimal-height-long",
    "tables/real-ukhsa-government-procurement-card-gpc-transactio",
}


def tier_a(app, doc, dest, env, paged=False):
    # Under Xvfb with no window manager GTK draws "solid CSD": a 5 px
    # resize border *inside* the requested window size (a WM doesn't remove
    # it; neither does GTK_CSD=0). Ask for that much more, so the window's
    # content is WINDOW exactly, as in Tier B. Otherwise a landscape Letters
    # page, fitted to width, differs by 1% in scale between the tiers. The
    # A-vs-B agreement metric catches it if this ever stops being true.
    seed_settings(env["HOME"], extra=2 * SOLID_CSD_BORDER)
    for old in (
        glob.glob(os.path.join(dest, "A-*.png"))
        + glob.glob(os.path.join(dest, "S-*.png"))
        + glob.glob(os.path.join(dest, "P-*.png"))
        + glob.glob(os.path.join(dest, "print.pdf"))
    ):
        os.remove(old)
    w, h = window(app)
    xvfb = start_xvfb(":71", f"{w + 100}x{h + 100}", env)
    e = dict(env, DISPLAY=":71", GDK_BACKEND="x11", GSK_RENDERER="cairo", GTK_OFFICE_RENDER_DUMP=dest)
    if paged:
        e["GTK_OFFICE_RENDER_PAGES"] = "1"
    with open(os.path.join(dest, "A.log"), "w") as log:
        p = start(app_argv(app, doc), e, log)
        timed_out = False
        try:
            p.wait(TIMEOUT)
        except subprocess.TimeoutExpired:
            timed_out = True
            log.write("render-lab: timed out\n")
        finally:
            stop(p)
            stop(xvfb)
    n = len(glob.glob(os.path.join(dest, "A-*.png")))
    if not n:
        # Say how the app ended: a crash (a signal), a quit without a
        # dump, or a hang read the same from "A=0" alone.
        with open(os.path.join(dest, "A.log"), "a") as log:
            log.write(f"render-lab: no A-*.png; the app {describe_exit(p.returncode, timed_out)}\n")
    rasterize_print(dest)
    return n


def rasterize_print(dest):
    """An app that also wrote its PDF export of the captured pages
    (`print.pdf`, Letters) gets it rasterised like LibreOffice's reference,
    as P-<n>.png, so compare.py can check that paper and screen agree."""
    pdf = os.path.join(dest, "print.pdf")
    if not os.path.exists(pdf):
        return
    subprocess.run(["pdftoppm", "-r", "96", "-png", pdf, os.path.join(dest, "P")], check=False, capture_output=True)
    pages = sorted(glob.glob(os.path.join(dest, "P-*.png")), key=lambda p: int(p.rsplit("-", 1)[1][:-4]))
    for i, p in enumerate(pages, start=1):
        os.rename(p, os.path.join(dest, f"P-{i}.tmp"))
    for i in range(1, len(pages) + 1):
        os.rename(os.path.join(dest, f"P-{i}.tmp"), os.path.join(dest, f"P-{i}.png"))


def tier_b(app, doc, dest, env, browser):
    from PIL import Image

    seed_settings(env["HOME"], maximized=True)
    for old in glob.glob(os.path.join(dest, "B-*.png")):  # includes B-template.png
        os.remove(old)
    gdir = tempfile.mkdtemp()
    port = 8080 + 5
    broadwayd = shutil.which("gtk4-broadwayd") or "broadwayd"
    bw = start([broadwayd, "--port", str(port), ":5"], env, subprocess.DEVNULL)
    time.sleep(1)
    e = dict(env, GDK_BACKEND="broadway", BROADWAY_DISPLAY=":5", GTK_OFFICE_RENDER_DUMP=gdir, GTK_OFFICE_RENDER_HOLD="1")
    shots = 0
    p = None
    with open(os.path.join(dest, "B.log"), "w") as log:
        # Connect the browser *before* the app starts: until a client is
        # attached, broadwayd reports a 1024x768 screen and GTK clamps the
        # window to it, so the page would be cut off at the bottom.
        w, h = window(app, dest)
        page = browser.new_page(viewport={"width": w, "height": h})
        try:
            page.goto(f"http://127.0.0.1:{port}/")
            page.wait_for_load_state("networkidle")
            time.sleep(0.5)
            p = start(app_argv(app, doc), e, log)
            geom_path = os.path.join(gdir, "geom.json")
            deadline = time.time() + TIMEOUT
            # An app that died is not waited on for the rest of TIMEOUT.
            while not os.path.exists(geom_path) and time.time() < deadline and p.poll() is None:
                time.sleep(0.5)
            if not os.path.exists(geom_path):
                log.write(f"render-lab: app never wrote geom.json; it {describe_exit(p.poll())}\n")
                return 0
            time.sleep(1.5)  # let the last frame reach the browser
            full = os.path.join(dest, "B-full.png")
            page.screenshot(path=full, full_page=True)
            geoms = json.load(open(geom_path))
            # The on-screen template (S-1, Decks) or, where the app's Tier A
            # is already the on-screen region (Letters, Tables), A-1.
            screen, template = os.path.join(gdir, "S-1.png"), os.path.join(gdir, "A-1.png")
            deadline = time.time() + 10
            while not os.path.exists(template) and time.time() < deadline:
                time.sleep(0.5)
            if os.path.exists(screen):
                template = screen
            found = locate(template, full, geoms[0][2:], geoms[0][:2]) if os.path.exists(template) else None
            if found is None:
                log.write("render-lab: could not locate the page in the Broadway screenshot\n")
                return 0
            found, mad = found
            log.write(f"render-lab: page found at {found}, mean abs diff {mad:.2f} grey levels\n")
            if mad > MAX_LOCATE_DIFF:
                # The best match is not the page (it is cut off, covered, or
                # never drawn); cropping there would score the wrong pixels.
                log.write("render-lab: no good match for the page; Tier B not captured (template kept as B-template.png)\n")
                shutil.copy(template, os.path.join(dest, "B-template.png"))
                return 0
            img = Image.open(full)
            x0, y0, w0, h0 = geoms[0]
            if found[0] + w0 > img.width + 1 or found[1] + h0 > img.height + 1:
                log.write(f"render-lab: page {geoms[0]} does not fit the screenshot {img.size}\n")
                return 0
            for i, (x, y, w, h) in enumerate(geoms, start=1):
                left, top = found[0] + (x - x0), found[1] + (y - y0)
                # The page's whole-pixel size, as the app's own render
                # (A-<n>.png) has it, wherever it sits: rounding each edge
                # rounds a half pixel to even, so a 1122.5 px page came out
                # 1122 or 1123 tall by where the screen put it, and the
                # resample onto LibreOffice's 1123 cost OCR a table header.
                pw, ph = math.ceil(w - 1e-6), math.ceil(h - 1e-6)
                box = (round(left), round(top), round(left) + pw, round(top) + ph)
                if box[2] > img.width + 1 or box[3] > img.height + 1:
                    # Scrolled out of view: a browser shows only what is on
                    # screen, so Tier B scores the visible pages and Tier A
                    # judges the rest (and the page count).
                    log.write(f"render-lab: pages {i}-{len(geoms)} are below the viewport; not captured\n")
                    break
                img.crop(box).save(os.path.join(dest, f"B-{i}.png"))
                shots += 1
        finally:
            page.close()
            stop(p)
            stop(bw)
            shutil.rmtree(gdir, ignore_errors=True)
    return shots


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("fixtures")
    ap.add_argument("out")
    ap.add_argument("--app")
    ap.add_argument("--tier", action="append", choices=["A", "B"])
    args = ap.parse_args()
    tiers = args.tier or ["A", "B"]
    check_gtk_patched()

    manifest = json.load(open(os.path.join(args.fixtures, "manifest.json")))
    home = tempfile.mkdtemp(prefix="render-lab-home-")
    env = base_env(home)

    pw = browser = None
    if "B" in tiers:
        try:
            from playwright.sync_api import sync_playwright

            pw = sync_playwright().start()
            browser = pw.chromium.launch()
        except Exception as e:
            print(f"Tier B unavailable ({e}); skipping", file=sys.stderr)
            tiers = [t for t in tiers if t != "B"]

    for fx in manifest:
        if args.app and fx["app"] != args.app:
            continue
        doc = os.path.abspath(os.path.join(args.fixtures, fx["file"]))
        dest = os.path.abspath(os.path.join(args.out, fx["app"], fx["feature"]))
        os.makedirs(dest, exist_ok=True)
        res = []
        key = fx["app"] + "/" + fx["feature"]
        paged = key in PAGED_DUMP
        with timed(args.out, key, "capture"):
            if "A" in tiers:
                res.append(f"A={retry_gtk_icon_race(lambda: tier_a(fx['app'], doc, dest, env, paged), os.path.join(dest, 'A.log'))}")
            if "B" in tiers:
                res.append(f"B={retry_gtk_icon_race(lambda: tier_b(fx['app'], doc, dest, env, browser), os.path.join(dest, 'B.log'))}")
        print(f"cap {fx['app']}/{fx['feature']}: {' '.join(res)} page(s)", flush=True)

    retried, lost = EMPTY_CAPTURES
    print(f"render-lab: {retried} empty capture attempt(s) run again, {lost} capture(s) still empty")

    if browser:
        browser.close()
        pw.stop()
    shutil.rmtree(home, ignore_errors=True)


if __name__ == "__main__":
    main()
