import os
import sys
import time
import json
import subprocess
import unittest

import mss
from PIL import Image
from dogtail import tree, rawinput

from . import instances
from .binary_paths import binary_path
from . import recorder as screen_recorder
from .owned_processes import (
    register as _register_launched,
    terminate_owned as _terminate_owned,
)

_dogtail_click = rawinput.click
_dogtail_double_click = rawinput.doubleClick
_dogtail_key_combo = rawinput.keyCombo
_dogtail_type_text = rawinput.typeText


def describe_exit(code):
    """How the app under test ended, for its app.log: still running when
    the harness stopped it (None), a clean exit status, or the signal that
    killed it (a negative Popen returncode)."""
    if code is None:
        return "still running when the harness stopped it"
    if code < 0:
        import signal
        try:
            name = signal.Signals(-code).name
        except ValueError:
            name = f"signal {-code}"
        return f"killed by {name} before the harness stopped it"
    return f"exited by itself with status {code} before the harness stopped it"

EVIDENCE_SCHEMA_VERSION = 2


def _sha256_file(path: str) -> str:
    import hashlib
    h = hashlib.sha256()
    try:
        with open(path, "rb") as f:
            for chunk in iter(lambda: f.read(1 << 20), b""):
                h.update(chunk)
    except OSError:
        return ""
    return h.hexdigest()


class _SecondApp:
    """A second application running beside the primary one."""

    def __init__(self, name, process, app, win_id):
        self.name = name
        self.process = process
        self.app = app
        self.win_id = win_id
        self._output = None
        self.exit_status = None

    def __repr__(self):
        return f"<_SecondApp {self.name} pid={self.process.pid} win={self.win_id}>"

    def output(self):
        """Stop the process and return its `(stdout, stderr)`, once: the pipes
        can only be drained one time, so the answer is kept (the same
        arrangement as `BaseGUITestCase.app_output`)."""
        if self._output is None:
            self.exit_status = self.process.poll()
            if self.exit_status is None:
                self.process.terminate()
            try:
                self._output = self.process.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self._output = self.process.communicate(timeout=5)
        return self._output


class BaseGUITestCase(unittest.TestCase):
    app_name = None  # to be overridden by subclasses

    @classmethod
    def setUpClass(cls):
        if not cls.app_name:
            raise unittest.SkipTest("app_name not set")

    # ── Shared test-isolation helpers (#104) ────────────────────────────
    # Call these from a subclass's setUp() *before* calling super().setUp()
    # (launch_env has to be in place before the app process launches).
    # Cleanup is registered via addCleanup, which unittest runs after
    # tearDown regardless of pass/fail — subclasses using these don't need
    # their own tearDown just to remove a temp dir.

    def temp_dir(self, prefix="gtk-office-test-"):
        """A fresh temp directory, auto-removed after the test.

        Also recorded, so a failure can retain whatever the journey wrote
        there. The removal is registered here and the capture is registered
        later in `setUp`; cleanups run last-registered-first, so the capture
        gets to read these directories before they are deleted. That holds
        because every journey calls this *before* `super().setUp()`, which
        is the documented order above — a directory created after it would
        be gone by capture time, and the manifest says so rather than
        guessing.
        """
        import tempfile
        import shutil
        d = tempfile.mkdtemp(prefix=prefix)
        if not hasattr(self, "_owned_temp_dirs"):
            self._owned_temp_dirs = []
        self._owned_temp_dirs.append(d)
        self.addCleanup(shutil.rmtree, d, ignore_errors=True)
        return d

    def isolate_autosave_state(self, prefix="autosave-state-"):
        """Points XDG_STATE_HOME at a fresh temp dir so crash-recovery
        snapshot tests don't collide with each other or a real session."""
        d = self.temp_dir(prefix)
        self.launch_env = {**getattr(self, "launch_env", {}), "XDG_STATE_HOME": d}
        return d

    def isolate_xdg(self, prefix="xdg-"):
        """Put all user XDG stores in one disposable per-test directory."""
        d = self.temp_dir(prefix)
        self.launch_env = {
            **getattr(self, "launch_env", {}),
            "XDG_CONFIG_HOME": os.path.join(d, "config"),
            "XDG_DATA_HOME": os.path.join(d, "data"),
            "XDG_CACHE_HOME": os.path.join(d, "cache"),
            "XDG_STATE_HOME": os.path.join(d, "state"),
        }
        for child in ("config", "data", "cache", "state"):
            os.makedirs(os.path.join(d, child), exist_ok=True)
        # Excluded from failure-artifact capture for the same reason as the
        # cache in configure_deterministic_environment — see there.
        if not hasattr(self, "_capture_excluded"):
            self._capture_excluded = []
        self._capture_excluded.append(os.path.join(d, "cache"))
        return d

    def isolate_snapshot(self, prefix="snapshot-"):
        """Sets up the #104 test-only state-snapshot interface: registers
        the app's GTK_OFFICE_TEST_MODE-gated snapshot action and points it
        at a fresh temp file, auto-removed after the test. Returns the
        path — trigger the action with `gapplication action <id>
        test-snapshot`, then read/json.load() the path afterward."""
        d = self.temp_dir(prefix)
        path = os.path.join(d, "snapshot.json")
        self.launch_env = {
            **getattr(self, "launch_env", {}),
            "GTK_OFFICE_TEST_MODE": "1",
            "GTK_OFFICE_SNAPSHOT_PATH": path,
        }
        return path

    def isolate_gsettings(self, prefix="gsettings-cfg-"):
        """The default GSettings backend is dconf, a shared per-user D-Bus
        daemon whose storage isn't controlled by env vars — the keyfile
        backend plus a fresh XDG_CONFIG_HOME is what actually isolates a
        test's settings from a real session or other tests."""
        d = self.temp_dir(prefix)
        self.launch_env = {
            **getattr(self, "launch_env", {}),
            "GSETTINGS_BACKEND": "keyfile",
            "XDG_CONFIG_HOME": d,
        }
        return d

    def setUp(self):
        # Resolve directories
        self.framework_dir = os.path.dirname(os.path.abspath(__file__))
        self.gui_dir = os.path.dirname(self.framework_dir)
        self.workspace_dir = os.path.dirname(os.path.dirname(self.gui_dir))

        # Keep rendering and locale-sensitive output stable across developer
        # desktops and CI runners. Individual tests may override a value by
        # populating launch_env before calling super().setUp().
        self.configure_deterministic_environment()

        # Path to compiled binary. CARGO_TARGET_DIR is honoured so a run
        # inside the test container can keep its artifacts out of a host
        # checkout's target/ (different toolchain, different glibc).
        target_dir = os.environ.get("CARGO_TARGET_DIR") or os.path.join(
            self.workspace_dir, "target")
        self.bin_path = binary_path(target_dir, self.app_name)
        if not os.path.exists(self.bin_path):
            raise RuntimeError(f"Binary not found at {self.bin_path}. Run 'cargo build' first.")

        # Clear leftovers this harness itself launched. Never `pkill -x`:
        # that matched by name across the whole machine, so a journey could
        # kill a developer's own running copy of the app — unsaved work and
        # all — or another run's process on a different display (#241).
        _terminate_owned(self.app_name)

        # No verdict yet. `_callTestMethod` sets this True or False; it
        # stays None if setUp never finishes, which is the case the cleanup
        # below exists for — a run with no verdict is a failure, not a pass.
        self._test_failed = None
        self._input_trace = []
        if not hasattr(self, "_owned_temp_dirs"):
            self._owned_temp_dirs = []

        # Let the app dump core if it segfaults. Raised on this process so
        # the app inherits it, rather than through Popen's preexec_fn, which
        # the standard library warns is unsafe once threads exist — and
        # dogtail brings threads. The harness is Python and will not be
        # dumping cores of its own.
        #
        # Where the core lands is the kernel's decision, not ours:
        # `/proc/sys/kernel/core_pattern` may name a relative file (it lands
        # in the dumping process's cwd, which the app inherits from the
        # runner) or may pipe to a handler such as apport, in which case no
        # file appears and a container cannot change that. The capture reads
        # the pattern so a missing core is explained rather than silent.
        self._core_dir = os.getcwd()
        self._core_before = self._core_files()
        try:
            import resource
            soft, hard = resource.getrlimit(resource.RLIMIT_CORE)
            if soft != hard:
                resource.setrlimit(resource.RLIMIT_CORE, (hard, hard))
        except Exception as e:  # a hardened container may refuse
            print(f"Warning: could not raise the core dump limit: {e}")

        # Start recording before the app launches: a startup crash or a
        # window that never appears is exactly the failure whose video is
        # worth having, and it happens in the first second.
        self._start_recording()

        # Same reasoning as the recorder's own cleanup, for the other six
        # artifacts: unittest skips tearDown when setUp raises, so a
        # capture called only from tearDown retains nothing for a startup
        # failure. Measured before this existed — a binary that panicked on
        # launch left exactly one file, journey.mp4, and its stderr (a
        # panic with a file and line) reached neither the artifacts nor the
        # run log, because the harness reads the process pipes only inside
        # the capture that never ran. The failure a reader saw was "Timed
        # out waiting for application 'letters'" over a silent video.
        #
        # Registered after the recorder's cleanup so it runs *before* it
        # (cleanups are LIFO): the app log is read by terminating the
        # process, and the clip should still be rolling while that happens.
        self.addCleanup(self._capture_failure_artifacts_if_unresolved)

        # Launch app under GDK_BACKEND=x11
        env = os.environ.copy()
        env["GDK_BACKEND"] = "x11"
        env.update(getattr(self, "launch_env", {}))
        self.process = subprocess.Popen(
            [self.bin_path] + list(getattr(self, "launch_args", [])),
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True
        )
        _register_launched(self.app_name, self.process)

        # Wait for application node in AT-SPI tree
        self.app = self.wait_for_app(self.app_name, pid=self.process.pid)
        self._activate_window()
        self.last_screenshot = None

    def relaunch_app(self, crash=False, launch_args=None):
        """Close the running app and start it again, returning the new
        AT-SPI application node.

        Journeys that restart the app used to inline this, and every inline
        copy shared one gap: the replacement process was never handed to
        `owned_processes.register`. `tearDown` terminates `self.process`,
        which is whichever copy is current, so a journey that restarted
        twice left the middle one running — unregistered, so the pre-launch
        sweep would not reap it either. One surviving copy owns the
        GApplication bus name, and every later journey's window then belongs
        to a process from an earlier test.

        `crash=True` kills instead of asking politely, which is what the
        recovery journeys want: a polite stop makes the app quit
        through its main loop (SIGTERM calls `app.quit()` since #2793, so
        the process exits normally and flushes coverage). `quit` does not
        run the window close guard; do not rely on this path to clear
        autosave snapshots that the recovery journeys exist to find.
        """
        previous = getattr(self, "process", None)
        if previous is not None:
            if crash:
                previous.kill()
            else:
                previous.terminate()
            try:
                previous.wait(timeout=5)
            except subprocess.TimeoutExpired:
                previous.kill()
                previous.wait(timeout=5)

        env = os.environ.copy()
        env["GDK_BACKEND"] = "x11"
        env.update(getattr(self, "launch_env", {}))
        self.process = subprocess.Popen(
            [self.bin_path] + list(
                getattr(self, "launch_args", ()) if launch_args is None else launch_args
            ),
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        _register_launched(self.app_name, self.process)
        self._app_output = None
        self.app = self.wait_for_app(self.app_name, pid=self.process.pid)
        self._activate_window()
        return self.app

    def app_output(self):
        """Stop the app under test and return its `(stdout, stderr)`.

        A journey that asserts on a diagnostic the app writes to stderr has
        to read that pipe, and the pipe can only be drained once — the
        artifact capture drains it too, at the end of every failing test.
        So the drain lives here and the result is cached: whichever of the
        two asks first does the read and the other gets the same text,
        rather than a `communicate()` on a process that has been reaped.

        Draining ends the process, so call it after the journey's last
        interaction with the app.
        """
        if getattr(self, "_app_output", None) is None:
            process = getattr(self, "process", None)
            if process is None:
                return None
            # How the app ended, if it ended before we stopped it: a journey
            # that lost its app ("the application no longer exists") needs
            # to know a signal from a clean exit.
            self._app_exit = process.poll()
            if self._app_exit is None:
                process.terminate()
            try:
                self._app_output = process.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                self._app_output = process.communicate(timeout=5)
        return self._app_output

    def configure_deterministic_environment(self):
        """Set shared, test-only launch defaults for reproducible journeys.

        This is deliberately environment-only: production binaries do not
        gain a test mode or a diagnostic action merely because the harness
        exists.

        Isolation is among the defaults, not something a journey opts into.
        Only 2 of 38 journey classes called `isolate_gsettings`, so the
        rest launched against the real XDG stores — and GSettings' dconf
        backend keeps its storage in `$XDG_CONFIG_HOME/dconf/user`, which
        a private D-Bus session does not redirect. Measured with three
        probe journeys in one run:

            A: before = false     <- left over from a *previous run*
            A: after  = false
            B: sees   = false     <- A's change leaked into B
            C: sees   = true      <- the one journey that isolated

        So a journey that touched a preference rewrote the machine's real
        settings, every later journey in the run inherited it, and the next
        run started from whatever the last one left. CI's fresh runners are
        why this stayed invisible; the stress campaign's randomised order
        would surface it as a flake with no visible cause (#354).

        A journey that calls `isolate_gsettings`, `isolate_autosave_state`
        or `isolate_xdg` still works unchanged: those set `launch_env`
        before `setUp` runs, and explicit `launch_env` wins over these
        defaults.
        """
        # One disposable root per test, removed with the test.
        xdg_root = self.temp_dir("xdg-")
        xdg = {name: os.path.join(xdg_root, name)
               for name in ("config", "data", "cache", "state")}
        for path in xdg.values():
            os.makedirs(path, exist_ok=True)
        self._xdg_root = xdg_root
        self._xdg = xdg
        # XDG_CACHE_HOME is excluded from failure-artifact capture, for every
        # journey: a cache is by definition reproducible, and the GL stack
        # fills this one with a mesa shader cache — measured at 100 files and
        # 1.6 MB for a single journey, which would bury the one saved document
        # that is actually evidence. Recorded as an exact path rather than
        # matched by name, so this excludes what we created and nothing else.
        if not hasattr(self, "_capture_excluded"):
            self._capture_excluded = []
        self._capture_excluded.append(xdg["cache"])
        defaults = {
            "LANG": "C.UTF-8",
            "LC_ALL": "C.UTF-8",
            "TZ": "UTC",
            "GTK_THEME": "Adwaita",
            # A display matrix's scale (tests/gui/stress.py, the visual
            # matrix) arrives through the environment; fixing it at 1 here
            # made every scale-2 config render at scale 1.
            "GDK_SCALE": os.environ.get("GDK_SCALE", "1"),
            "GDK_DPI_SCALE": "1",
            "GTK_ENABLE_ANIMATIONS": "0",
            "SOURCE_DATE_EPOCH": "0",
            # A native crash prints its signal and backtrace to stderr,
            # which lands in the failure's app.log
            # (suite-common/src/crash_report.rs, #1192): the runners' cores
            # go to systemd-coredump, out of the container's reach.
            "GTK_OFFICE_CRASH_BACKTRACE": "1",
            # Decks' pointer gestures say what they saw (canvas_input.rs),
            # in the app.log a failed journey keeps.
            "DECKS_TRACE_INPUT": "1",
            "TABLES_TRACE_INPUT": "1",
            # No first-run welcome dialog (INTEGRATION-PLAN C5) in a journey that
            # is not about it: every journey starts from a fresh profile.
            "SUITE_NO_WELCOME": "1",
            # Nor the desktop's address book (INTEGRATION-PLAN A7): a journey's
            # "@" suggestions must not depend on what the runner's EDS holds.
            "SUITE_NO_CONTACTS": "1",
            "XDG_CONFIG_HOME": xdg["config"],
            "XDG_DATA_HOME": xdg["data"],
            "XDG_CACHE_HOME": xdg["cache"],
            "XDG_STATE_HOME": xdg["state"],
            # dconf's store is not redirected by the private bus; the
            # keyfile backend under an isolated XDG_CONFIG_HOME is what
            # actually contains a journey's settings.
            "GSETTINGS_BACKEND": "keyfile",
        }
        font_config = os.path.join(self.framework_dir, "fonts.conf")
        if os.path.exists(font_config):
            defaults["FONTCONFIG_FILE"] = font_config
        self.launch_env = {**defaults, **getattr(self, "launch_env", {})}
        self._apply_display_preferences()

    def _apply_display_preferences(self):
        """Hand a display matrix's colour scheme and high contrast to the
        app (tests/gui/stress.py, the visual matrix).

        run_gui_tests.sh's `gsettings set` lands in the session's default
        backend, which a journey's isolated keyfile backend never reads,
        and libadwaita ignores the colour scheme altogether while GTK_THEME
        is set, so every dark config used to render light. libadwaita's
        ADW_DEBUG_COLOR_SCHEME / ADW_DEBUG_HIGH_CONTRAST set the system
        preference directly; GTK_THEME is dropped for those configs only
        (libadwaita draws its own Adwaita stylesheet without it)."""
        scheme = os.environ.get("GUI_TEST_COLOR_SCHEME", "default")
        contrast = os.environ.get("GUI_TEST_HIGH_CONTRAST") == "1"
        if scheme == "default" and not contrast:
            return
        if scheme != "default":
            self.launch_env["ADW_DEBUG_COLOR_SCHEME"] = scheme
        if contrast:
            self.launch_env["ADW_DEBUG_HIGH_CONTRAST"] = "1"
        self.launch_env.pop("GTK_THEME", None)

    # ── Video evidence ─────────────────────────────────────────────────
    # A journey asserts what the app did; the recording shows it. CI keeps
    # the video for failures (what went wrong) and, when asked, for passes
    # (feature-verification evidence attached to a pull request).
    #
    #   GUI_TEST_VIDEO=off|failures|all   default: off, or all when
    #                                     GUI_TEST_VIDEO_DIR is set
    #   GUI_TEST_VIDEO_DIR=<dir>          default: tests/gui/videos
    #
    # Recording never affects a verdict: a missing ffmpeg or a recorder
    # that fails to start prints a warning and the journey runs unchanged.

    def _video_mode(self) -> str:
        mode = os.environ.get("GUI_TEST_VIDEO", "").strip().lower()
        if not mode:
            return "all" if os.environ.get("GUI_TEST_VIDEO_DIR") else "off"
        if mode in ("1", "true", "yes", "on"):
            return "all"
        if mode in ("0", "false", "no", "none"):
            return "off"
        if mode not in ("off", "failures", "all"):
            print(f"Warning: unknown GUI_TEST_VIDEO={mode!r}; recording disabled")
            return "off"
        return mode

    def _video_dir(self) -> str:
        return os.environ.get("GUI_TEST_VIDEO_DIR",
                              os.path.join(self.gui_dir, "videos"))

    def _start_recording(self):
        self._recorder = None
        self._recording_started = None
        if self._video_mode() == "off":
            return
        name = f"{type(self).__name__}.{self._testMethodName}"
        path = os.path.join(self._video_dir(), f"{name}.mp4")
        rec = screen_recorder.ScreenRecorder(path)
        if not rec.start():
            print(f"Warning: screen recording unavailable ({rec.error})")
            return
        self._recorder = rec
        self._recording_started = time.monotonic()
        # unittest skips tearDown when setUp raises, but still runs
        # cleanups — without this, an app that never reaches the AT-SPI
        # tree would leave ffmpeg running and lose the very recording
        # that shows why.
        self.addCleanup(self._finish_recording_if_running)

    def _finish_recording_if_running(self):
        """Setup-failure path: keep the clip, the run never got a verdict."""
        if getattr(self, "_recorder", None) is not None:
            self._finish_recording("failed")

    def _finish_recording(self, outcome: str):
        """Stop the recorder and write the sidecar with the FINAL outcome.

        `outcome` is one of passed / failed / skipped. Callers must pass the
        verdict only after the test body, tearDown diagnostics and cleanups
        are known (#1809): a sidecar written earlier can say "passed" for a
        journey whose teardown then failed.
        """
        rec = getattr(self, "_recorder", None)
        if rec is None:
            return
        self._recorder = None
        failed = outcome == "failed"
        keep = failed or self._video_mode() == "all"
        path = rec.stop(keep=keep)
        if not path:
            if keep and rec.error:
                print(f"Warning: no video retained ({rec.error})")
            return

        # Sidecar metadata so the evidence collector can label each clip
        # with its journey and outcome without re-running anything.
        meta = {
            "test": f"{type(self).__name__}.{self._testMethodName}",
            "app": self.app_name,
            "schema_version": EVIDENCE_SCHEMA_VERSION,
            "outcome": outcome,
            "video": os.path.basename(path),
            "video_sha256": _sha256_file(path),
            "wall_seconds": round(time.monotonic() - (self._recording_started or time.monotonic()), 2),
            "revision": os.environ.get("GITHUB_SHA", ""),
            "run_id": os.environ.get("GITHUB_RUN_ID", ""),
            "attempt": os.environ.get("GITHUB_RUN_ATTEMPT", ""),
            "trust": "self-reported-unauthenticated",
        }
        try:
            with open(os.path.splitext(path)[0] + ".json", "w") as f:
                json.dump(meta, f, indent=2)
        except OSError as e:
            print(f"Warning: could not write video metadata: {e}")
        print(f"Recorded {meta['outcome']} journey to {path}")

        if failed:
            artifacts_dir = os.path.join(
                self.gui_dir, "failure_artifacts",
                f"{type(self).__name__}.{self._testMethodName}")
            try:
                import shutil
                os.makedirs(artifacts_dir, exist_ok=True)
                shutil.copy(path, os.path.join(artifacts_dir, "journey.mp4"))
            except OSError as e:
                print(f"Warning: could not copy failure video: {e}")

    def wait_for_condition(self, predicate, timeout=10.0, interval=0.05,
                           description="condition"):
        """Poll an observable readiness condition and return its value."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                value = predicate()
                if value:
                    return value
            except Exception:
                pass
            time.sleep(min(interval, max(0.0, deadline - time.monotonic())))
        self.fail(f"Timed out after {timeout}s waiting for {description}")

    def wait_until(self, observe, matches, timeout=10.0, interval=0.05,
                   description="state"):
        """Poll `observe()` until `matches(value)`, then return that value.

        Unlike `wait_for_condition`, a timeout here reports the **last
        value actually observed** (#354). That is the difference between
        "Timed out waiting for the recalculated sum" and knowing it was
        still showing `Sum 50 · Count 2` — one sends you looking at the
        formula engine, the other tells you the third cell had not
        committed yet.

        Prefer this over `time.sleep(n); assertIn(...)`. A fixed wait is a
        bet on the app being finished, and a bet that pays off on an idle
        laptop loses on a loaded runner: measured with
        `GUI_TEST_SLEEP_SCALE=0.25`, three journeys failed purely because
        their waits were too short, each with a message that read like a
        product defect.
        """
        deadline = time.monotonic() + timeout
        last = None
        while True:
            try:
                last = observe()
                if matches(last):
                    return last
            except Exception as exc:
                last = f"<{type(exc).__name__}: {exc}>"
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                break
            time.sleep(min(interval, remaining))
        self.fail(f"Timed out after {timeout}s waiting for {description}; "
                  f"last observed: {last!r}")

    def eventually(self, check, timeout=10.0, interval=0.05, description=None):
        """Run `check()` until it stops raising, and return what it returns.

        For the shape a fixed wait used to guard, `time.sleep(n)` then a
        few reads and assertions: those lines become `check`, and each
        retry re-reads the app. Like `wait_until`, a timeout reports what
        was last seen: here the last assertion message (or error), which
        names the value that never arrived (#1271)."""
        deadline = time.monotonic() + timeout
        while True:
            try:
                return check()
            except Exception as exc:  # assertion or a transient AT-SPI error
                last = exc
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                break
            time.sleep(min(interval, remaining))
        what = f" for {description}" if description else ""
        raise AssertionError(f"Not settled after {timeout}s{what}: {type(last).__name__}: {last}") from last

    def wait_for_node(self, **criteria):
        """Wait until an AT-SPI child matching criteria is exposed."""
        return self.wait_for_condition(
            lambda: self.app.child(**criteria),
            description=f"AT-SPI node {criteria!r}",
        )

    def new_letters_document(self, app=None, timeout=20.0):
        """Start a new Letters document from the welcome page and return its
        page view once it has the keyboard.

        Never sleep and type instead: on the first launch of a run the new
        tab can take seconds, and keys that arrive while the welcome page is
        up are captured by the window's find bar, not the document.
        """
        app = app or self.app
        app.child(name="New Document", roleName="push button").do_action(0)
        page = self.wait_for_condition(
            lambda: app.findChild(lambda n: n.name == "Print Layout" and n.roleName == "text", retry=False, requireResult=False),
            timeout=timeout, description="the new document's page")
        self.wait_for_condition(lambda: page.focused or None, timeout=timeout,
                                description="the new page to take the keyboard")
        return page

    def wait_for_file(self, path, timeout=5.0):
        """Wait for a file to be created by a save/portal/recovery action."""
        return self.wait_for_condition(
            lambda: path if os.path.isfile(path) else None,
            timeout=timeout,
            description=f"file {path}",
        )

    def gapplication_action(self, action_id, action, timeout=5.0):
        """Run an app action and wait for its observable effect when needed."""
        result = subprocess.run(
            ["gapplication", "action", action_id, action],
            check=True, capture_output=True, text=True, timeout=timeout,
        )
        return result

    def trigger_snapshot(self, action_id, timeout=5.0):
        """Trigger the test-only snapshot action and return normalized JSON."""
        snapshot_path = getattr(self, "launch_env", {}).get(
            "GTK_OFFICE_SNAPSHOT_PATH",
            os.environ.get("GTK_OFFICE_SNAPSHOT_PATH"),
        )
        if not snapshot_path:
            self.fail("GTK_OFFICE_SNAPSHOT_PATH is not configured")
        try:
            os.remove(snapshot_path)
        except FileNotFoundError:
            pass
        subprocess.run(
            ["gapplication", "action", action_id, "test-snapshot"],
            check=True, capture_output=True, text=True,
        )

        def read_snapshot():
            if not os.path.exists(snapshot_path) or os.path.getsize(snapshot_path) == 0:
                return None
            try:
                with open(snapshot_path) as f:
                    return json.load(f)
            except (OSError, json.JSONDecodeError):
                return None

        return self.wait_for_condition(
            read_snapshot, timeout=timeout,
            description=f"snapshot at {snapshot_path}",
        )

    def _callTestMethod(self, method):
        # unittest.TestCase.run() calls setUp -> _callTestMethod -> tearDown
        # as one synchronous sequence with no pytest hook in between (unlike
        # plain pytest tests, unittest tests don't split into separate
        # setup/call/teardown pytest phases) — so tearDown must learn
        # whether the test failed from inside this same call, not from a
        # pytest_runtest_makereport hook, which fires too late to matter.
        try:
            method()
            self._test_failed = False
            self._test_outcome = "passed"
        except unittest.SkipTest:
            # A skip is neither a pass nor a failure, but for evidence it
            # behaves like a pass: there is nothing to debug. `SkipTest`
            # derives from `Exception`, so the handler below used to catch
            # it and record the journey as failed — which labelled the clip
            # `"outcome": "failed"` and, once capture became a cleanup,
            # would have collected a full artifact set for every skipped
            # journey. `skipTest("GEMINI_API_KEY not set")` in the VLM
            # helpers is the live case.
            self._test_failed = False
            self._test_outcome = "skipped"
            raise
        except Exception:
            self._test_failed = True
            self._test_outcome = "failed"
            raise

    def tearDown(self):
        failed = getattr(self, "_test_failed", None) is not False
        if failed:
            self._capture_failure_artifacts()
        rawinput.click = _dogtail_click
        rawinput.doubleClick = _dogtail_double_click
        rawinput.keyCombo = _dogtail_key_combo
        rawinput.typeText = _dogtail_type_text
        outcome = getattr(self, "_test_outcome", None) or "failed"
        try:
            if hasattr(self, "process") and self.process:
                self.process.terminate()
                try:
                    self.process.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    self.process.kill()
                self._check_gtk_diagnostics()
        except BaseException:
            # A teardown failure (e.g. the GTK CRITICAL check) overrides a
            # body pass or skip: the sidecar must match the final verdict.
            outcome = "failed"
            raise
        finally:
            self._finish_recording(outcome)

    # CRITICAL messages (substrings) a journey knows come from inside GTK
    # rather than from the app, and tolerates. Empty by default: a CRITICAL
    # fails the journey. A subclass names the exact message and why.
    tolerated_gtk_criticals: tuple = ()

    def _check_gtk_diagnostics(self):
        """Fail the journey on a GLib/GTK CRITICAL its app logged (#1209).

        A CRITICAL is a programming error GLib caught and carried on from,
        so the journey passes straight over it unless someone reads the
        log. Every diagnostic, warnings included, is also appended to
        `$GUI_TEST_DIAGNOSTICS_LOG` when that is set.
        See framework/gtk_diagnostics.py for what was measured.
        """
        from . import gtk_diagnostics
        try:
            output = self.app_output()
        except Exception as e:  # a reaped or unreadable pipe is not a verdict
            print(f"Warning: could not read the app's stderr: {e}")
            return
        found = gtk_diagnostics.parse((output or ("", ""))[1])
        log = os.environ.get("GUI_TEST_DIAGNOSTICS_LOG")
        if found and log:
            import json
            os.makedirs(os.path.dirname(log) or ".", exist_ok=True)
            with open(log, "a") as f:
                for d in found:
                    f.write(json.dumps({"test": self.id(), **d}) + "\n")
        critical = [d for d in gtk_diagnostics.criticals(found)
                    if not any(t in d["message"] for t in self.tolerated_gtk_criticals)]
        if critical and getattr(self, "_test_failed", None) is False:
            self.fail("the app logged GLib/GTK CRITICALs:\n  " + "\n  ".join(
                f"{d['domain']}: {d['message']}" for d in critical))

    def _core_files(self) -> set:
        """Core dumps present in the directory the app would dump into.

        Matched by name rather than by reading the pattern's placeholders:
        the kernel expands %p and friends, so `core`, `core.1234` and
        `core.letters.1234` are all plausible and all start with `core`.
        Compared before and after the run so a core left behind by an
        earlier attempt is never reported as this journey's.
        """
        directory = getattr(self, "_core_dir", None) or os.getcwd()
        try:
            return {name for name in os.listdir(directory)
                    if name == "core" or name.startswith("core.")}
        except OSError:
            return set()

    def _capture_failure_artifacts_if_unresolved(self):
        """Cleanup path: capture unless the test actually passed.

        `_test_failed` is None when setUp never finished, which is the whole
        reason this runs as a cleanup rather than from tearDown. Only an
        explicit False — a test method that returned — means there is
        nothing to retain.
        """
        if getattr(self, "_test_failed", None) is False:
            return
        self._capture_failure_artifacts()

    def _capture_failure_artifacts(self):
        """Retain enough to debug a failure without re-running it:
        screenshot, app stdout/stderr, AT-SPI tree dump, the input trace
        (every synthetic click/key/type call this test made), and the
        state snapshot file if the test used GTK_OFFICE_SNAPSHOT_PATH.

        Every capture below is individually guarded, because a screenshot
        that cannot be taken must not cost us the app log. That guarding is
        also how a capture can quietly retain nothing, so each one records
        whether it produced a file, and `captured.json` says so in a form
        something other than a human reading scrollback can check.

        Safe to call twice: tearDown calls it on a failing test and the
        cleanup calls it when setUp failed, and on a test that fails inside
        the method both paths are live.
        """
        if getattr(self, "_artifacts_captured", False):
            return
        self._artifacts_captured = True

        artifacts_dir = os.path.join(self.gui_dir, "failure_artifacts",
                                      f"{type(self).__name__}.{self._testMethodName}")
        try:
            os.makedirs(artifacts_dir, exist_ok=True)
        except OSError as e:
            print(f"Warning: could not create artifacts dir: {e}")
            return

        captured = {}

        def record(name, filename, why=None):
            """Whether one artifact landed, and if not, why not."""
            path = os.path.join(artifacts_dir, filename)
            present = os.path.exists(path) and os.path.getsize(path) > 0
            captured[name] = {"file": filename, "captured": present}
            if not present:
                captured[name]["reason"] = why or "produced no file"

        try:
            self.take_screenshot("failure", crop=False)
            if self.last_screenshot and os.path.exists(self.last_screenshot):
                import shutil
                shutil.copy(self.last_screenshot, os.path.join(artifacts_dir, "screenshot.png"))
            failure = None
        except Exception as e:
            failure = str(e)
            print(f"Warning: failure screenshot capture failed: {e}")
        record("screenshot", "screenshot.png", failure)

        try:
            with open(os.path.join(artifacts_dir, "atspi_tree.txt"), "w") as f:
                f.write(self._dump_atspi_tree())
            failure = None
        except Exception as e:
            failure = str(e)
            print(f"Warning: AT-SPI tree dump failed: {e}")
        record("atspi_tree", "atspi_tree.txt", failure)

        try:
            with open(os.path.join(artifacts_dir, "input_trace.json"), "w") as f:
                json.dump(getattr(self, "_input_trace", []), f, indent=2)
            failure = None
        except Exception as e:
            failure = str(e)
            print(f"Warning: input trace dump failed: {e}")
        record("input_trace", "input_trace.json", failure)

        # The app's own stdout/stderr, which is where a startup panic with a
        # file and line number lives. It is read by terminating the process
        # and draining its pipes, which can only be done once — so it goes
        # through `app_output`, which caches the drain and is also what a
        # journey asserting on a stderr diagnostic calls. An app that never
        # reached the AT-SPI tree still has this.
        try:
            drained = self.app_output()
            if drained is not None:
                out, err = drained
                with open(os.path.join(artifacts_dir, "app.log"), "w") as f:
                    f.write("--- stdout ---\n")
                    f.write(out or "")
                    f.write("\n--- stderr ---\n")
                    f.write(err or "")
                    f.write("\n--- exit ---\n")
                    f.write(describe_exit(getattr(self, "_app_exit", None)) + "\n")
                failure = None
            else:
                failure = "no app process was launched"
        except Exception as e:
            failure = str(e)
            print(f"Warning: app log capture failed: {e}")
        record("app_log", "app.log", failure)

        # Every further instance a journey launched (`launch_second_app`):
        # a collaboration failure is as often in the other person's window as
        # in the primary's, and a journey that has only the primary's log and
        # tree cannot say which side did not converge.
        for other in getattr(self, "_second_apps", []):
            tag = f"{other.name}_{other.process.pid}"
            try:
                with open(os.path.join(artifacts_dir, f"atspi_tree_{tag}.txt"), "w") as f:
                    f.write(self._dump_atspi_tree(app=other.app))
                failure = None
            except Exception as e:
                failure = str(e)
                print(f"Warning: AT-SPI tree dump of {other} failed: {e}")
            record(f"atspi_tree_{tag}", f"atspi_tree_{tag}.txt", failure)
            try:
                out, err = other.output()
                with open(os.path.join(artifacts_dir, f"app_{tag}.log"), "w") as f:
                    f.write("--- stdout ---\n")
                    f.write(out or "")
                    f.write("\n--- stderr ---\n")
                    f.write(err or "")
                    f.write("\n--- exit ---\n")
                    f.write(describe_exit(other.exit_status) + "\n")
                failure = None
            except Exception as e:
                failure = str(e)
                print(f"Warning: app log capture of {other} failed: {e}")
            record(f"app_log_{tag}", f"app_{tag}.log", failure)

        snapshot_path = os.environ.get("GTK_OFFICE_SNAPSHOT_PATH")
        if not snapshot_path:
            captured["state_snapshot"] = {
                "captured": False,
                "reason": "this journey does not use GTK_OFFICE_SNAPSHOT_PATH",
                "applicable": False,
            }
        elif not os.path.exists(snapshot_path):
            captured["state_snapshot"] = {
                "captured": False,
                "reason": f"{snapshot_path} does not exist",
            }
        else:
            try:
                import shutil
                shutil.copy(snapshot_path, os.path.join(artifacts_dir, "state_snapshot.json"))
                failure = None
            except Exception as e:
                failure = str(e)
                print(f"Warning: snapshot artifact copy failed: {e}")
            record("state_snapshot", "state_snapshot.json", failure)

        # Whatever the journey wrote. A save round trip that produced the
        # wrong bytes is not debuggable from a screenshot — the file is the
        # evidence, and it is about to be deleted by the temp-dir cleanups
        # that run after this one.
        owned = [d for d in getattr(self, "_owned_temp_dirs", []) if os.path.isdir(d)]
        missing_dirs = [d for d in getattr(self, "_owned_temp_dirs", [])
                        if not os.path.isdir(d)]
        if not getattr(self, "_owned_temp_dirs", []):
            captured["output_fixtures"] = {
                "captured": False,
                "reason": "this journey created no temporary directories",
                "applicable": False,
            }
        else:
            files = 0
            total = 0
            try:
                import shutil
                excluded = {os.path.abspath(path)
                            for path in getattr(self, "_capture_excluded", [])}

                def skip(directory, names):
                    return {name for name in names
                            if os.path.abspath(os.path.join(directory, name)) in excluded}

                destination = os.path.join(artifacts_dir, "output")
                for source in owned:
                    target = os.path.join(destination, os.path.basename(source))
                    if os.path.isdir(target):
                        shutil.rmtree(target)
                    shutil.copytree(source, target, symlinks=True, ignore=skip)
                for root, _dirs, names in os.walk(destination):
                    for name in names:
                        files += 1
                        try:
                            total += os.path.getsize(os.path.join(root, name))
                        except OSError:
                            pass
                failure = None
            except Exception as e:
                failure = str(e)
                print(f"Warning: output fixture capture failed: {e}")
            captured["output_fixtures"] = {
                "captured": bool(files),
                "files": files,
                "bytes": total,
                "directories": [os.path.basename(d) for d in owned],
            }
            if getattr(self, "_capture_excluded", []):
                # Named relative to the directory they sit in, so the entry
                # reads as "xdg-ab12cd/cache" rather than a temp path nobody
                # can look up after the run.
                captured["output_fixtures"]["excluded"] = [
                    os.path.join(os.path.basename(os.path.dirname(path)),
                                 os.path.basename(path))
                    for path in self._capture_excluded
                ]
            if not files:
                # Nothing to copy is not a gap. A journey that failed before
                # it wrote anything — every startup crash, for instance —
                # legitimately has no output, and reporting that as a missing
                # artifact is the noise that makes a real gap unreadable. A
                # copy that *threw* is a different matter and stays missing.
                captured["output_fixtures"]["reason"] = (
                    failure or "the journey wrote nothing before it failed")
                captured["output_fixtures"]["applicable"] = failure is not None
            if missing_dirs:
                # Created after the capture was armed, so its removal ran
                # first. Worth naming: the fix is to create it before
                # `super().setUp()`, as every other journey does.
                captured["output_fixtures"]["already_deleted"] = [
                    os.path.basename(d) for d in missing_dirs
                ]

        # A core dump, where the kernel allows one. `core_pattern` decides,
        # and a pipe handler such as apport means there is no file to keep —
        # recorded with the pattern itself so the gap is explained rather
        # than looking like a capture that failed.
        pattern = "unreadable"
        try:
            with open("/proc/sys/kernel/core_pattern") as handle:
                pattern = handle.read().strip()
        except OSError:
            pass
        produced = sorted(self._core_files() - getattr(self, "_core_before", set()))
        if not produced:
            captured["core_dump"] = {
                "captured": False,
                "core_pattern": pattern,
                "reason": ("the app did not dump core — it was terminated rather "
                           "than killed by a signal, or the kernel routed the dump"
                           if not pattern.startswith("|") else
                           f"core_pattern pipes to a handler ({pattern}), so no "
                           "file is written where a container can reach it"),
                # Not a gap to chase on a normal failure: most journeys fail
                # by assertion, and an assertion does not dump core.
                "applicable": False,
            }
        else:
            cap_mb = int(os.environ.get("GUI_TEST_CORE_MAX_MB", "256"))
            kept = []
            dropped = []
            for name in produced:
                source = os.path.join(self._core_dir, name)
                try:
                    size = os.path.getsize(source)
                except OSError:
                    size = 0
                try:
                    if size <= cap_mb * 1024 * 1024:
                        import shutil
                        shutil.move(source, os.path.join(artifacts_dir, name))
                        kept.append({"file": name, "bytes": size})
                    else:
                        # Removed either way: a core left in the launch
                        # directory would be picked up as the next attempt's.
                        # Saying so beats a silent drop.
                        os.unlink(source)
                        dropped.append({"file": name, "bytes": size})
                except OSError as e:
                    print(f"Warning: could not retain core dump {name}: {e}")
            captured["core_dump"] = {
                "captured": bool(kept),
                "core_pattern": pattern,
                "kept": kept,
            }
            if dropped:
                captured["core_dump"]["dropped_over_cap"] = dropped
                captured["core_dump"]["reason"] = (
                    f"larger than GUI_TEST_CORE_MAX_MB={cap_mb}; raise it to keep them")

        # What was and was not retained, in a file rather than in warnings
        # scrolled past. Without it a capture where every step threw leaves
        # an almost-empty directory that reads like a failure with nothing
        # to show, instead of a harness that failed to show it.
        missing = sorted(name for name, row in captured.items()
                         if not row["captured"] and row.get("applicable", True))
        try:
            with open(os.path.join(artifacts_dir, "captured.json"), "w") as f:
                json.dump({"artifacts": captured, "missing": missing}, f,
                          indent=2, sort_keys=True)
        except OSError as e:
            print(f"Warning: could not write captured.json: {e}")

        if missing:
            print(f"Warning: failure artifacts incomplete, missing: {', '.join(missing)}")
        print(f"Failure artifacts retained at {artifacts_dir}")

    def _dump_atspi_tree(self, max_depth: int = 12, app=None) -> str:
        lines = []

        def walk(node, depth):
            if depth > max_depth:
                return
            try:
                pos = node.position
                size = node.size
            except Exception:
                pos = size = None
            lines.append(f"{'  ' * depth}{node.roleName} {node.name!r} {pos} {size}")
            try:
                for child in node.children:
                    walk(child, depth + 1)
            except Exception:
                pass

        try:
            walk(app if app is not None else self.app, 0)
        except Exception as e:
            lines.append(f"(tree dump failed: {e})")
        return "\n".join(lines)

    def wait_for_process_exit(self, timeout: float = 5.0) -> "int | None":
        """Poll self.process until it exits or the timeout elapses. A fixed
        sleep before checking poll() is a common source of flaky failures
        under load (Xvfb/AT-SPI daemon contention slows real exits down);
        this waits only as long as actually needed."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            code = self.process.poll()
            if code is not None:
                return code
            time.sleep(0.1)
        return self.process.poll()

    def _activate_window(self):
        """dogtail.rawinput's keyboard/mouse synthesis goes through AT-SPI's
        DeviceEventController (Registry.generateKeyboardEvent/
        generateMouseEvent), which is a D-Bus call asking the AT-SPI
        registry daemon to synthesize XTEST events on the caller's behalf.
        In this harness that call succeeds without error but the events
        never arrive at the app — confirmed by direct probing: xdotool's
        own XTest calls (which bypass the AT-SPI registry entirely) work
        correctly against the exact same window in the exact same
        session. So this replaces the 3 rawinput entry points test_smoke
        actually uses (click/keyCombo/typeText) with xdotool-backed
        equivalents scoped to this test's window, rather than trying to
        fix the AT-SPI daemon's XTest bridge itself.

        Re-activating the window before every call (not just once here)
        matters too: a test that clicks "New Document" or opens a dialog
        after setUp can end up with a widget that never got real X focus,
        since GTK's internal focus-follows-widget-creation doesn't
        re-assert top-level X focus on its own."""
        win_id = None
        try:
            result = subprocess.run(
                ["xdotool", "search", "--pid", str(self.process.pid)],
                capture_output=True, text=True, timeout=5,
            )
            win_ids = [w for w in result.stdout.split() if w]
            if win_ids:
                win_id = win_ids[-1]
                subprocess.run(["xdotool", "windowactivate", "--sync", win_id],
                                capture_output=True, timeout=5)
        except (FileNotFoundError, subprocess.TimeoutExpired) as e:
            print(f"Warning: window activation failed ({e}); rawinput tests may not receive input")
            return
        if win_id is None:
            return
        # `_win_id` is the *current* input target, not a constant: a
        # cross-application journey moves it between two running apps with
        # `focus_app`. The closures below read the attribute on every call
        # rather than capturing it, so switching focus needs no re-patching.
        self._win_id = win_id
        self._primary_win_id = win_id

        def reactivate():
            try:
                subprocess.run(
                    ["xdotool", "windowactivate", "--sync", self._win_id],
                    capture_output=True, timeout=2)
            except (FileNotFoundError, subprocess.TimeoutExpired):
                pass

        def trace(kind, **fields):
            trace_list = getattr(self, "_input_trace", None)
            if trace_list is not None:
                trace_list.append({"time": time.monotonic(), "type": kind, **fields})

        def click(x, y, button=1, check=True):
            trace("click", x=x, y=y, button=button)
            reactivate()
            self.move_pointer(*self.to_device(x, y))
            subprocess.run(["xdotool", "click", str(button)], capture_output=True, timeout=5)

        # Dogtail's own doubleClick moves the pointer in logical pixels too,
        # so at GDK_SCALE=2 the Decks journeys opened no slide text editor:
        # their double-clicks landed up and left of the text box.
        def double_click(x, y, button=1, check=True):
            trace("double_click", x=x, y=y, button=button)
            reactivate()
            self.move_pointer(*self.to_device(x, y))
            subprocess.run(["xdotool", "click", "--repeat", "2", "--delay", "80", str(button)],
                           capture_output=True, timeout=5)

        def key_combo(combo_string):
            trace("key_combo", combo=combo_string)
            # Dogtail's own syntax: '<Control>k' -> tokens ['Control', 'k'].
            # Reuse its alias table (control -> Control_L etc.) so the
            # tokens are valid X keysym names, then join for xdotool.
            tokens = []
            for s in combo_string.split('<'):
                if s:
                    for tok in s.split('>'):
                        if tok:
                            tokens.append(rawinput.keyNameAliases.get(tok.lower(), tok))
            reactivate()
            subprocess.run(
                ["xdotool", "key", "--window", self._win_id, "+".join(tokens)],
                capture_output=True, timeout=5,
            )
            # Release every key of the combo at the X server, through XTEST
            # (no --window). A combo that opens a window between its press and
            # its release (Ctrl+Shift+P opening Print Preview) has its release
            # sent to the old window instead, so the server keeps the key down,
            # and the next time any journey in the session types that letter
            # it is taken as a repeat and lost: the release soak lost one "p"
            # per attempt, always in the first journey after
            # LettersPrintPreviewSmoke that typed one ("apple" -> "aple"). A
            # release of a key that is already up changes nothing.
            # GUI_TEST_RELEASE_KEYS=0 turns this off, to show the loss.
            if os.environ.get("GUI_TEST_RELEASE_KEYS", "1").strip() != "0":
                subprocess.run(
                    ["xdotool", "keyup", *reversed(tokens)],
                    capture_output=True, timeout=5,
                )

        def type_text(text):
            # Keystroke spacing is load-bearing: a doubled letter ("apple")
            # lost one of the pair at xdotool's default 12ms gap, in CI and
            # locally (#1209), and conftest.py measured sub-0.1s typing as
            # lossy in CI-like containers. Honor the same knob here, in the
            # same seconds unit; unset keeps main's 40ms so ordinary runs
            # neither slow down nor speed back up.
            try:
                delay_s = float(os.environ.get("GUI_TEST_TYPING_DELAY", "0.04"))
            except ValueError:
                delay_s = 0.04
            delay_ms = max(1, int(delay_s * 1000))
            trace("type_text", text=text, delay_ms=delay_ms)
            reactivate()
            subprocess.run(
                ["xdotool", "type", "--delay", str(delay_ms),
                 "--window", self._win_id, "--", text],
                capture_output=True, timeout=30,
            )
            if os.environ.get("GUI_TEST_VERIFY_TYPING", "").strip().lower() in (
                    "1", "true", "yes", "on"):
                entries = getattr(self, "_input_trace", None)
                if entries:
                    delivered, observed = self._typing_delivered(text)
                    entries[-1]["delivered"] = delivered
                    entries[-1]["observed"] = observed

        rawinput.click = click
        rawinput.doubleClick = double_click
        rawinput.keyCombo = key_combo
        rawinput.typeText = type_text

    def _typing_delivered(self, text, deadline_s=1.0):
        """Whether the focused text widget now holds `text`.

        Read-only evidence for the campaign, sampled only when
        GUI_TEST_VERIFY_TYPING is set: when a journey later fails on text
        that never arrived, its input trace shows whether the keystrokes
        landed, so the stress classifier can separate undelivered input
        from a product assertion mismatch (#442, #1951). Returns
        (delivered, observed_excerpt). Never raises and never decides a
        verdict; journeys assert through their own waits.
        """
        import time as _time
        deadline = _time.monotonic() + deadline_s
        observed = None
        while True:
            try:
                node = self.app.findChild(
                    lambda n: n.focused and n.roleName in ("text", "entry"),
                    retry=False, requireResult=False)
                observed = node.text if node is not None else None
            except Exception:
                observed = None
            if observed is not None and text in observed:
                return True, observed[:200]
            if _time.monotonic() >= deadline:
                return False, observed[:200] if observed is not None else None
            _time.sleep(0.05)

    # ── A second application (#442 cross-app clipboard) ────────────────
    # The X11 clipboard is a negotiation between two live processes: one
    # owns the selection, the other asks it for a format. Nothing about
    # that is exercised by one app copying and pasting to itself, which is
    # what every clipboard journey did before this. The fragment
    # *conversions* are pure functions with their own unit tests; what
    # needed a second process was the transfer.

    def launch_second_app(self, app_name: str, launch_args=(), env=None,
                          same_name: bool = False):
        """Launch another suite application beside the primary one.

        Returns a handle with `.name`, `.process`, `.app` (AT-SPI node) and
        `.win_id`. Registered for cleanup, so a failing journey does not
        leave a window on the display for the next test to type into.

        `env` is merged over the primary's `launch_env`, so one entry
        (`XDG_DATA_HOME`, `COLLABD_DATA_DIR`, ...) is enough to give this
        process its own store; whatever it does not name it shares with the
        primary, which is why a pair of instances is built with
        `prepare_instance_pair`, where every store is named.

        `same_name=True` is for a second instance of the *same* app: the
        pre-launch sweep (`_terminate_owned(app_name)`) is the one that
        terminates every process the harness launched under that name, the
        primary included, so it is skipped. The process is still registered,
        so the next journey's sweep and this one's cleanup both reap it.
        `wait_for_app(name, pid=...)` is what tells the two apart in the
        AT-SPI registry.
        """
        target_dir = os.environ.get("CARGO_TARGET_DIR") or os.path.join(
            self.workspace_dir, "target")
        bin_path = binary_path(target_dir, app_name)
        if not os.path.exists(bin_path):
            raise RuntimeError(f"Binary not found at {bin_path}. Run 'cargo build' first.")

        if not same_name:
            _terminate_owned(app_name)

        process_env = os.environ.copy()
        process_env["GDK_BACKEND"] = "x11"
        process_env.update(getattr(self, "launch_env", {}))
        process_env.update(env or {})
        process = subprocess.Popen(
            [bin_path] + list(launch_args), env=process_env,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        _register_launched(app_name, process)

        def terminate():
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    process.kill()
        self.addCleanup(terminate)

        app = self.wait_for_app(app_name, timeout=30.0, pid=process.pid)
        win_id = self.wait_for_condition(
            lambda: self._window_for_pid(process.pid),
            description=f"an X window for {app_name}",
        )

        handle = _SecondApp(app_name, process, app, win_id)
        self._second_apps = getattr(self, "_second_apps", [])
        self._second_apps.append(handle)
        return handle

    def _window_for_pid(self, pid: int):
        try:
            result = subprocess.run(
                ["xdotool", "search", "--pid", str(pid)],
                capture_output=True, text=True, timeout=5,
            )
        except (FileNotFoundError, subprocess.TimeoutExpired):
            return None
        ids = [w for w in result.stdout.split() if w]
        return ids[-1] if ids else None

    def toplevel_window(self, pid: int):
        """The application window of process `pid`: the largest visible X
        window it owns. `_window_for_pid` takes the last window the process
        owns, which is the window when it is alone and may be one of GTK's
        small helper windows when it is not; tiling and input for two
        instances need the real one."""
        try:
            found = subprocess.run(
                ["xdotool", "search", "--onlyvisible", "--pid", str(pid)],
                capture_output=True, text=True, timeout=5,
            ).stdout.split()
        except (FileNotFoundError, subprocess.TimeoutExpired):
            return None
        best, best_area = None, 0
        for window in found:
            geometry = self._window_geometry(window)
            if geometry is None:
                continue
            area = geometry[2] * geometry[3]
            if area > best_area:
                best, best_area = window, area
        return best

    @staticmethod
    def _window_geometry(window):
        """(x, y, width, height) of an X window on the screen, or None."""
        try:
            out = subprocess.run(
                ["xdotool", "getwindowgeometry", "--shell", str(window)],
                capture_output=True, text=True, timeout=5,
            ).stdout
            return instances.parse_shell_geometry(out)
        except (FileNotFoundError, subprocess.TimeoutExpired, ValueError):
            return None

    # ── Two instances of one app (collaboration journeys) ──────────────
    # Two people editing one document are two processes, each with its own
    # settings, data, autosave state and sidecar identity, on one display
    # and one session bus (so one AT-SPI tree). The primary instance goes
    # through the ordinary `setUp`, which reads `launch_env` before it
    # launches, so its half is `prepare_instance_pair()` *before*
    # `super().setUp()`; the second is `launch_instance_pair()` after it.
    # The apps start side by side only when asked for by the window manager
    # (`GUI_TEST_WINDOW_MANAGER=openbox`, tests/gui/run_gui_tests.sh):
    # matchbox gives every window the whole screen.

    def prepare_instance_pair(self, labels=("a", "b")):
        """Give each instance its own environment (`instances.instance_env`)
        and make the first one this test's `launch_env`. Call before
        `super().setUp()`, as with the other `isolate_*` helpers; the
        directories are removed with the test and retained on failure."""
        collabd = instances.resolve_collabd(
            os.environ,
            os.path.dirname(os.path.dirname(os.path.dirname(
                os.path.dirname(os.path.abspath(__file__))))))
        if not hasattr(self, "_capture_excluded"):
            self._capture_excluded = []
        envs = {}
        for label in labels:
            root = self.temp_dir(f"instance-{label}-")
            envs[label] = instances.instance_env(root, collabd)
            self._capture_excluded.append(envs[label]["XDG_CACHE_HOME"])
        self._pair_labels = tuple(labels)
        self._pair_envs = envs
        self._collabd_bin = collabd
        self.launch_env = {**getattr(self, "launch_env", {}), **envs[labels[0]]}
        return envs

    def launch_instance_pair(self):
        """Start the second instance (the first is the one `setUp`
        launched), find each one's own window and, when the window manager
        lets windows be placed, put them side by side so one screen
        recording shows both. Returns `(first, second)`, handles for
        `focus_app`; `self.windows_tiled` says whether they are side by side.
        """
        if not os.path.isfile(self._collabd_bin):
            self.fail(f"the sidecar is not built at {self._collabd_bin}: run "
                      "`cargo build -p collabd --locked` in collab/, or set COLLABD_BIN")
        first = self.primary_instance()
        second = self.launch_second_app(
            self.app_name, env=self._pair_envs[self._pair_labels[1]], same_name=True)
        for handle in (first, second):
            handle.win_id = self.wait_for_condition(
                lambda h=handle: self.toplevel_window(h.process.pid),
                description=f"the window of {handle}")
        # `focus_app()` with no argument and the input shims read these.
        self._primary_win_id = first.win_id
        self._win_id = first.win_id
        self.windows_tiled = None
        if os.environ.get("GUI_TEST_WINDOW_MANAGER", "matchbox") != "matchbox":
            self.windows_tiled = self.tile_windows(first, second)
        return first, second

    def primary_instance(self):
        """The primary app as a `focus_app` handle, like a second app's."""
        return _SecondApp(self.app_name, self.process, self.app,
                          getattr(self, "_primary_win_id", None))

    def tile_windows(self, *handles, timeout: float = 10.0) -> bool:
        """Place the handles' windows in equal columns across the screen and
        report whether the window manager did it. Placement is evidence (one
        recording shows both people), not an assertion, so a window manager
        that refuses (matchbox) is an answer of False, not a failure; the
        caller decides whether it needed True."""
        width, height = (int(n) for n in os.environ.get(
            "GUI_TEST_SCREEN_SIZE", "1920x1080").split("x"))
        cells = instances.side_by_side(width, height, len(handles))
        slack = 64  # window decorations and borders, in pixels

        def placed():
            for handle, (x, y, w, h) in zip(handles, cells):
                subprocess.run(["xdotool", "windowsize", handle.win_id, str(w), str(h)],
                               capture_output=True, timeout=5)
                subprocess.run(["xdotool", "windowmove", handle.win_id, str(x), str(y)],
                               capture_output=True, timeout=5)
            now = [self._window_geometry(handle.win_id) for handle in handles]
            if None in now:
                return False
            return instances.rects_disjoint(now) and all(
                got[0] >= x - slack and got[0] + got[2] <= x + w + slack
                for got, (x, _y, w, _h) in zip(now, cells))

        try:
            self.wait_for_condition(placed, timeout=timeout, interval=0.25,
                                    description="the windows to sit side by side")
        except AssertionError:
            return False
        return True

    def focus_app(self, target=None):
        """Point synthetic input at `target` (a `launch_second_app` handle),
        or back at the primary app when called with no argument.

        Returns the AT-SPI node for the focused app, so a journey reads as
        `editor = self.focus_app(letters).child(roleName="text")`.
        """
        win_id = target.win_id if target is not None else getattr(
            self, "_primary_win_id", getattr(self, "_win_id", None))
        if win_id is None:
            self.fail("no window to focus: input was never bound to one")
        self._win_id = win_id
        subprocess.run(["xdotool", "windowactivate", "--sync", win_id],
                        capture_output=True, timeout=5)
        return target.app if target is not None else self.app

    def assert_still_running(self, *targets):
        """Every app involved is still alive. A clipboard transfer that
        crashes the *owner* is as much a failure as one that loses data,
        and the receiving app's assertion would not notice."""
        crashed = []
        if self.process.poll() is not None:
            crashed.append(f"{self.app_name} (exit {self.process.poll()})")
        for t in targets:
            if t.process.poll() is not None:
                crashed.append(f"{t.name} (exit {t.process.poll()})")
        self.assertFalse(crashed, f"process(es) died: {', '.join(crashed)}")

    def to_device(self, x: float, y: float) -> tuple:
        """Screen pixels for a point in the app's logical pixels. What the
        journeys aim at comes from the app (AT-SPI extents, `canvas_at`)
        in logical pixels, but xdotool moves the pointer in device pixels,
        which at the display matrix's GDK_SCALE=2 are half the size: every
        click and drag landed up and left of its target."""
        scale = int(self.launch_env.get("GDK_SCALE", "1") or 1)
        return int(x * scale), int(y * scale)

    def logical_screen(self) -> tuple:
        """The screen in the app's logical pixels, which is also the
        window: the harness's window manager sizes every window to it."""
        width, height = (int(n) for n in os.environ.get("GUI_TEST_SCREEN_SIZE", "1920x1080").split("x"))
        scale = int(self.launch_env.get("GDK_SCALE", "1") or 1)
        return width // scale, height // scale

    def panels_overlay(self) -> bool:
        """Whether the window is narrow enough for side panels to slide
        over the view rather than take width from it: suite-common's
        medium breakpoint, 800 logical pixels (MEDIUM_WIDTH_SP)."""
        return self.logical_screen()[0] <= 800

    @staticmethod
    def move_pointer(dx: int, dy: int):
        """Put the pointer at device pixel (dx, dy) and wait until it is
        there. `mousemove --sync` waits for the pointer to move, so with
        the pointer already there it hung until the timeout and whatever
        followed never happened: a second click on one spot failed. Not
        moving at all is no better: a window opened under a pointer left
        there by the journey before saw no motion, and a drag starting at
        that spot did not move the object. So step off and back."""
        here = subprocess.run(["xdotool", "getmouselocation", "--shell"],
                              capture_output=True, text=True, timeout=5).stdout
        if f"X={dx}\nY={dy}\n" in here:
            subprocess.run(["xdotool", "mousemove", "--sync", str(dx + 1), str(dy)],
                           capture_output=True, timeout=5)
        subprocess.run(["xdotool", "mousemove", "--sync", str(dx), str(dy)],
                       capture_output=True, timeout=5)

    def drag(self, x1: float, y1: float, x2: float, y2: float, button: int = 1):
        """Press-move-release from (x1, y1) to (x2, y2), window-local
        coordinates — same xdotool-backed approach as the click/keyCombo/
        typeText replacements in _activate_window (AT-SPI's own synthetic
        input doesn't reach the app here, see #129). No rawinput
        equivalent exists to shadow, so this is a plain method rather
        than another monkey-patched rawinput entry point."""
        win_id = getattr(self, "_win_id", None)
        if win_id is None:
            return
        trace_list = getattr(self, "_input_trace", None)
        if trace_list is not None:
            trace_list.append({
                "time": time.monotonic(), "type": "drag",
                "x1": x1, "y1": y1, "x2": x2, "y2": y2,
            })
        subprocess.run(["xdotool", "windowactivate", "--sync", win_id],
                        capture_output=True, timeout=2)
        self.move_pointer(*self.to_device(x1, y1))
        subprocess.run(["xdotool", "mousedown", str(button)], capture_output=True, timeout=20)
        # A couple of intermediate points so GTK's GestureDrag sees real
        # motion, not a single jump — matches how a human drag arrives.
        for frac in (0.34, 0.67, 1.0):
            mx = x1 + (x2 - x1) * frac
            my = y1 + (y2 - y1) * frac
            dmx, dmy = self.to_device(mx, my)
            subprocess.run(
                ["xdotool", "mousemove", "--sync", str(dmx), str(dmy)],
                capture_output=True, timeout=20,
            )
            time.sleep(0.05)
        subprocess.run(["xdotool", "mouseup", str(button)], capture_output=True, timeout=20)

    def wait_for_app(self, name: str, timeout: float = 15.0, pid: int | None = None) -> "tree.Node":
        """The application `name` in the AT-SPI registry; with `pid`, the
        one that process registered.

        By name alone this returned the first `name` the registry listed,
        and the registry can still list the previous journey's app after
        its process ended. A journey then read that app's nodes: the
        Insert Link journey waited for "the last word selected" and saw
        the previous journey's selection, so the dialog opened before its
        own selection existed and the link went in at the caret (a display
        matrix run at 400x800, once in a full suite; never alone).
        """
        def find():
            if pid is None:
                return tree.root.application(name)
            for app in tree.root.children:
                try:
                    if app.name == name and app.get_process_id() == pid:
                        return app
                except Exception:  # a registry entry whose app has gone
                    continue
            return None
        return self.wait_for_condition(
            find,
            timeout=timeout,
            description=f"application '{name}'" + (f" (pid {pid})" if pid else "") + " in the AT-SPI registry",
        )

    def get_window_geometry(self) -> tuple[int, int, int, int]:
        """Locates the main frame window of the app and returns (x, y, w, h)."""
        try:
            frame = self.app.child(roleName='frame')
            if frame:
                return frame.position[0], frame.position[1], frame.size[0], frame.size[1]
        except Exception as e:
            print(f"Warning: Failed to get frame geometry via Dogtail: {e}")
        return 0, 0, 1920, 1080

    # ── Screenshot helpers ─────────────────────────────────────────────────

    def take_screenshot(self, suffix: str, crop: bool = True) -> str | None:
        """Takes a screenshot, stores path in self.last_screenshot, returns it."""
        output_filename = f"{self.app_name}_screenshot"
        if suffix:
            output_filename += f"_{suffix}"
        output_filename += ".png"

        output_path = os.path.join(self.gui_dir, output_filename)

        display = os.environ.get("DISPLAY")
        if not display:
            print("Warning: DISPLAY not set, skipping screenshot.")
            return None

        try:
            with mss.mss() as sct:
                sct.shot(output=output_path)

            if crop:
                x, y, w, h = self.get_window_geometry()
                if w > 0 and h > 0:
                    img = Image.open(output_path)
                    cropped_img = img.crop((x, y, x + w, y + h))
                    cropped_img.save(output_path)
                    print(f"Saved window-cropped screenshot to {output_path}")
                else:
                    print(f"Saved full-screen screenshot to {output_path} (invalid geometry: {x},{y},{w},{h})")
            else:
                print(f"Saved full-screen screenshot to {output_path}")
            self.last_screenshot = output_path
            return output_path
        except Exception as e:
            print(f"Failed to capture screenshot: {e}")
            return None
