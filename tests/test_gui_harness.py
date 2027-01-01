"""The GUI harness may only kill processes it started (#241).

These run in the plain-Python lane with no display, so they import the
ownership module directly rather than `framework.base`, which pulls in GTK,
AT-SPI and imaging dependencies.
"""

import contextlib
import importlib.util
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import types
import unittest
from unittest import mock

# Loaded by path: `framework/__init__.py` imports the AT-SPI harness, and
# the point of keeping ownership in its own module is that this lane needs
# none of that.
_MODULE = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "gui", "framework", "owned_processes.py"
)
_spec = importlib.util.spec_from_file_location("owned_processes", _MODULE)
owned_processes = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(owned_processes)

_INSTANCES = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "gui", "framework", "instances.py"
)
_spec = importlib.util.spec_from_file_location("gui_instances", _INSTANCES)
instances = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(instances)


def _executable(directory, name):
    """A copy of /bin/sleep under `name`, so name-based killing would be
    observable: `pkill -x` matches the executable name exactly."""
    path = os.path.join(directory, name)
    shutil.copy(shutil.which("sleep"), path)
    return path


class ProcessOwnership(unittest.TestCase):
    def setUp(self):
        self._dir = tempfile.mkdtemp(prefix="gui-harness-")
        self.addCleanup(shutil.rmtree, self._dir, ignore_errors=True)
        # The registry is module state shared with any other test in this
        # process; each test works under its own app name and clears up.
        self._app = f"harness-probe-{os.getpid()}"
        # One copy, launched as many times as a test needs: copying over a
        # running executable fails with ETXTBSY.
        self._exe = _executable(self._dir, self._app)
        self.addCleanup(owned_processes.terminate_owned, self._app)

    def _launch(self):
        return self._reap(subprocess.Popen([self._exe, "30"]))

    def _reap(self, process):
        self.addCleanup(process.kill)
        return process

    def test_a_registered_process_is_terminated(self):
        process = self._launch()
        owned_processes.register(self._app, process)

        self.assertEqual(owned_processes.terminate_owned(self._app), 1)
        self.assertIsNotNone(process.poll(), "a process the harness started must be cleaned up")

    def test_an_unregistered_process_of_the_same_name_survives(self):
        """The defect this replaced: `pkill -x letters` killed every process
        named `letters` on the machine, including a developer's own open
        document. Nothing but ownership decides."""
        mine = self._launch()
        owned_processes.register(self._app, mine)
        foreign = self._launch()

        self.assertEqual(owned_processes.terminate_owned(self._app), 1)
        self.assertIsNotNone(mine.poll(), "the owned process should be gone")
        # Give the kernel the same moment the owned one got, so this cannot
        # pass merely because the check ran too soon to notice a kill.
        time.sleep(0.2)
        self.assertIsNone(
            foreign.poll(),
            "a process this harness did not start must not be killed",
        )

    def test_an_already_exited_process_is_not_counted_or_retained(self):
        process = subprocess.Popen([shutil.which("true")])
        process.wait(timeout=5)
        owned_processes.register(self._app, process)

        self.assertEqual(owned_processes.terminate_owned(self._app), 0)
        self.assertEqual(owned_processes.owned(self._app), [])

    def test_terminating_with_nothing_registered_is_a_no_op(self):
        self.assertEqual(owned_processes.terminate_owned("never-launched"), 0)


class NoGlobalKilling(unittest.TestCase):
    """A source check, because the failure is a call that is easy to
    reintroduce and impossible to notice in a passing run: the machine-wide
    kill would have succeeded silently."""

    # How such a call is actually spelled: an argv element in Python, or
    # the bare command in a shell script. Prose and backticked comments
    # explaining why it is gone do not match.
    FORBIDDEN = ('"pkill"', "'pkill'", '"killall"', "'killall'")
    FORBIDDEN_SHELL = ("pkill ", "killall ")

    def test_the_harness_does_not_shell_out_to_a_name_based_killer(self):
        harness = os.path.join(os.path.dirname(os.path.abspath(__file__)), "gui")
        offenders = []
        for root, _dirs, files in os.walk(harness):
            if "__pycache__" in root:
                continue
            for name in files:
                if not name.endswith((".py", ".sh")):
                    continue
                path = os.path.join(root, name)
                with open(path, encoding="utf-8", errors="replace") as handle:
                    for number, line in enumerate(handle, 1):
                        # Comments explaining why it is gone are welcome;
                        # a call is not.
                        code = line.split("#", 1)[0]
                        forbidden = self.FORBIDDEN + (
                            self.FORBIDDEN_SHELL if name.endswith(".sh") else ()
                        )
                        if any(command in code for command in forbidden):
                            offenders.append(f"{os.path.relpath(path)}:{number}: {line.strip()}")
        self.assertEqual(
            offenders,
            [],
            "the GUI harness must clean up only the processes it started:\n"
            + "\n".join(offenders),
        )


class XvfbNeverResets(unittest.TestCase):
    """Every Xvfb the test lanes start keeps serving between clients (#652).

    Without `-noreset` the server resets each time its last client leaves,
    and a client that connects during the reset is refused. nextest opens one
    X connection per widget test process, so the count keeps touching zero
    and a random GTK widget test failed to initialise against a live display.
    A source check, because the flag is easy to drop and a run without it
    still passes most of the time."""

    SCRIPTS = ("scripts/with-display.sh", "tests/gui/run_gui_tests.sh")

    def test_every_xvfb_invocation_passes_noreset(self):
        repo = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
        for rel in self.SCRIPTS:
            with self.subTest(script=rel):
                with open(os.path.join(repo, rel), encoding="utf-8") as handle:
                    code = [line.split("#", 1)[0] for line in handle.read().splitlines()]
                # An invocation can continue over backslash lines; join them.
                joined = "\n".join(code).replace("\\\n", " ")
                calls = [line for line in joined.splitlines()
                         if re.match(r"\s*Xvfb\b", line)]
                self.assertTrue(calls, f"{rel} no longer starts Xvfb; update this test")
                for call in calls:
                    self.assertIn("-noreset", call, f"{rel}: {call.strip()}")


class ReadinessBudget(unittest.TestCase):
    """Setup's waits must be sized for the slowest machine, not the one
    that happened to run them.

    The first version of the display handshake polled 100 times at 0.1s and
    called it a failure after 10s. It passed every run it was written
    against and then failed a cold CI runner, which printed Xvfb's own
    startup banner three seconds *after* setup had given up — a timeout
    just long enough to pass once is indistinguishable from a correct one
    until it blocks somebody's pull request. Each wait breaks as soon as
    its condition holds, so a large budget costs a fast machine nothing;
    only a hardcoded small one costs anything at all.
    """

    MINIMUM_SECONDS = 30
    SCRIPT = os.path.join(
        os.path.dirname(os.path.abspath(__file__)), "gui", "run_gui_tests.sh"
    )

    def _script(self):
        with open(self.SCRIPT, encoding="utf-8") as handle:
            return handle.read()

    BUDGETS = ("GUI_TEST_READY_SECONDS", "GUI_TEST_XVFB_SECONDS")

    def test_every_default_budget_is_not_marginal(self):
        script = self._script()
        for name in self.BUDGETS:
            with self.subTest(budget=name):
                found = re.findall(
                    r'%s="\$\{%s:-(\d+)\}"' % (name, name), script
                )
                self.assertEqual(len(found), 1, f"expected exactly one default for {name}")
                self.assertGreaterEqual(
                    int(found[0]),
                    self.MINIMUM_SECONDS,
                    "a wait that expires in seconds is a flake waiting to happen",
                )

    def test_the_budgets_are_independent(self):
        """Starting a server and probing one are different costs, and a test
        that shortens one must not starve the other — which is exactly how
        `test_a_display_that_never_answers_reaps_the_server_we_started`
        failed on a cold runner while passing everywhere else."""
        script = self._script()
        self.assertNotIn(
            'GUI_TEST_XVFB_SECONDS:-${GUI_TEST_READY_SECONDS',
            script,
            "the server-start budget must not default to the readiness budget",
        )

    def test_no_wait_carries_its_own_hardcoded_count(self):
        offenders = [
            f"{number}: {line.strip()}"
            for number, line in enumerate(self._script().splitlines(), 1)
            if re.search(r"seq 1 \d", line.split("#", 1)[0])
        ]
        self.assertEqual(
            offenders,
            [],
            "every setup wait must share the one configurable budget:\n"
            + "\n".join(offenders),
        )


def _is_serving(display):
    """Whether anything answers X requests on `display`.

    Asked of the display rather than of the process table on purpose: the
    harness is forbidden from identifying processes by name (#241), and so
    is its own test. A missing xdpyinfo is reported rather than read as "no
    display", because that would turn every assertion here into a
    tautology.
    """
    try:
        finished = subprocess.run(
            ["xdpyinfo", "-display", display],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=30,
        )
    except FileNotFoundError as missing:
        raise AssertionError(
            "xdpyinfo is needed to tell a live display from a dead one "
            "(Debian/Ubuntu: x11-utils)"
        ) from missing
    return finished.returncode == 0


def _a_display_nobody_is_serving():
    """A display number nothing answers on, so connecting to it must fail."""
    for number in range(90, 120):
        if not _is_serving(f":{number}"):
            return f":{number}"
    raise AssertionError("no free display number between :90 and :119")


class InjectedSetupFailures(unittest.TestCase):
    """Setup must fail visibly and clean up after itself (#354).

    The failure this guards against is not a crash — it is setup deciding
    everything is fine and handing the journeys a display that is not
    there. That used to be a blind `sleep 1`, after which an Xvfb that
    never started left DISPLAY pointing at nothing and the journeys failed
    minutes later with timeouts that said nothing about the cause.

    Each case breaks one specific part of setup and asserts three things:
    the runner exits nonzero, its message names the actual cause, and the
    EXIT trap still ran — the roadmap asks for cleanup on setup failure
    specifically, which is the path most likely to leak because it is the
    path nobody exercises on purpose.
    """

    RUNNER = os.path.join(
        os.path.dirname(os.path.abspath(__file__)), "gui", "run_gui_tests.sh"
    )

    def setUp(self):
        # The runner's temporary schema directory and display-number file
        # are both mktemp'd into TMPDIR, so a private TMPDIR turns "did the
        # trap run?" into a directory listing instead of a hunt for
        # process names.
        self.tmp = tempfile.mkdtemp(prefix="setup-failure-")
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.helpers = os.path.join(self.tmp, "bin")
        os.mkdir(self.helpers)

    def _stub(self, name, script):
        """Put an executable earlier on PATH than the real one."""
        path = os.path.join(self.helpers, name)
        with open(path, "w", encoding="utf-8") as handle:
            handle.write(script)
        os.chmod(path, 0o755)

    def _run_setup(self, **overrides):
        env = dict(os.environ)
        env["TMPDIR"] = self.tmp
        env["PATH"] = self.helpers + os.pathsep + env["PATH"]
        # One second for the readiness probes, because every one of these
        # runs is *supposed* to exhaust that budget: the point is the
        # report, not the wait. The server-start budget is left alone —
        # shortening it too made this suite fail on a cold runner at the
        # -displayfd handshake instead of at the gate under test, which is
        # the same marginal-timeout mistake these tests exist to catch.
        env["GUI_TEST_READY_SECONDS"] = "1"
        env.update(overrides)
        # A file rather than a pipe: a leaked child inherits the runner's
        # stdout, and a pipe is not closed until every holder of it exits —
        # so the one case where setup leaks its Xvfb would look like a
        # runner that never finished, and the assertion that names the leak
        # would never get to run. The log says what happened either way.
        log = os.path.join(self.tmp, "runner.log")
        with open(log, "w", encoding="utf-8") as handle:
            finished = subprocess.run(
                [self.RUNNER, "test_smoke.py"],
                env=env,
                stdout=handle,
                stderr=subprocess.STDOUT,
                timeout=180,
            )
        with open(log, encoding="utf-8", errors="replace") as handle:
            finished.output = handle.read()
        return finished

    # Ours, not setup's: the stub directory and the files we ask it to
    # write. Anything else in TMPDIR is something setup failed to remove.
    OURS = ("bin", "runner.log", "probed-display")

    def _leftovers(self):
        """What setup left in TMPDIR, ignoring what we put there."""
        return sorted(name for name in os.listdir(self.tmp) if name not in self.OURS)

    def test_an_inherited_display_that_answers_nothing_is_reported(self):
        dead = _a_display_nobody_is_serving()
        finished = self._run_setup(GUI_TEST_REUSE_DISPLAY="1", DISPLAY=dead)
        self.assertNotEqual(finished.returncode, 0, finished.output)
        self.assertIn(f"no X display at {dead}", finished.output)
        # Naming which of the two paths was taken is the whole value of the
        # message: "DISPLAY was inherited" versus "Xvfb did not come up"
        # point at different machines' worth of debugging.
        self.assertIn("GUI_TEST_REUSE_DISPLAY is set", finished.output)
        self.assertEqual(self._leftovers(), [])

    def test_a_requested_display_number_already_in_use_is_reported(self):
        taken = _a_display_nobody_is_serving()
        occupant = subprocess.Popen(
            ["Xvfb", taken, "-screen", "0", "320x240x24"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.addCleanup(occupant.wait)
        self.addCleanup(occupant.terminate)
        deadline = time.time() + 60
        while not _is_serving(taken):
            self.assertLess(time.time(), deadline, "the occupying Xvfb never started")
            time.sleep(0.1)

        finished = self._run_setup(GUI_TEST_DISPLAY_NUM=taken.lstrip(":"))

        self.assertNotEqual(finished.returncode, 0, finished.output)
        # Before -displayfd this case did not fail at all: the second run
        # joined the first run's display and the two runs' windows shared a
        # screen, with one run's keystrokes landing in the other's editor.
        self.assertIn("our Xvfb exited before it was ready", finished.output)
        self.assertIn("is it already in use?", finished.output)
        self.assertEqual(self._leftovers(), [])

    def test_a_display_that_never_answers_reaps_the_server_we_started(self):
        # Break the readiness probe rather than the server: setup gets as
        # far as starting its own Xvfb and allocating a number, then fails.
        # That is the one failure path with something of ours left running
        # to leak.
        record = os.path.join(self.tmp, "probed-display")
        self._stub(
            "xdpyinfo",
            '#!/bin/sh\nprintf "%s\\n" "$DISPLAY" >> "{record}"\nexit 1\n'.format(record=record),
        )

        finished = self._run_setup()

        self.assertNotEqual(finished.returncode, 0, finished.output)
        self.assertIn("no X display at", finished.output)
        self.assertIn("Xvfb did not come up", finished.output)
        self.assertTrue(os.path.exists(record), "setup never probed the display")
        with open(record, encoding="utf-8") as handle:
            allocated = handle.readline().strip()
        self.assertTrue(allocated.startswith(":"), f"unexpected display {allocated!r}")

        # The server setup started must not outlive it.
        deadline = time.time() + 30
        while _is_serving(allocated):
            self.assertLess(
                time.time(),
                deadline,
                f"setup left its own Xvfb serving {allocated} after failing",
            )
            time.sleep(0.1)
        self.assertEqual(self._leftovers(), [])


    def test_an_unknown_window_manager_is_reported(self):
        """GUI_TEST_WINDOW_MANAGER picks the window manager the journeys run
        under (openbox for two windows side by side). A name the runner does
        not know is a typo, and falling back to matchbox would put the
        journey on a window manager that cannot do what it asked for."""
        finished = self._run_setup(GUI_TEST_WINDOW_MANAGER="no-such-wm")
        self.assertNotEqual(finished.returncode, 0, finished.output)
        self.assertIn("GUI_TEST_WINDOW_MANAGER=no-such-wm is not one of", finished.output)
        self.assertEqual(self._leftovers(), [])


ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
GUI_DIR = os.path.join(ROOT, "tests", "gui")


class InstanceEnvironment(unittest.TestCase):
    """Two instances of one app share the display and the session bus and
    nothing else (framework/instances.py)."""

    def setUp(self):
        self.root = tempfile.mkdtemp(prefix="instances-")
        self.addCleanup(shutil.rmtree, self.root, True)

    def _env(self, label, **kwargs):
        return instances.instance_env(os.path.join(self.root, label), "/opt/collabd", **kwargs)

    def test_no_store_is_shared(self):
        a, b = self._env("a"), self._env("b")
        stores = [k for k in a if k.startswith("XDG_") or k == "COLLABD_DATA_DIR"]
        self.assertEqual(
            sorted(stores),
            ["COLLABD_DATA_DIR", "XDG_CACHE_HOME", "XDG_CONFIG_HOME",
             "XDG_DATA_HOME", "XDG_STATE_HOME"])
        for key in stores:
            self.assertNotEqual(a[key], b[key], key)
            self.assertTrue(a[key].startswith(os.path.join(self.root, "a")), a[key])
            self.assertTrue(b[key].startswith(os.path.join(self.root, "b")), b[key])
            self.assertTrue(os.path.isdir(a[key]), f"{key} was not created")

    def test_the_sidecar_identity_lives_in_the_instances_own_directory(self):
        env = self._env("a")
        self.assertEqual(env["COLLABD_DATA_DIR"], os.path.join(self.root, "a", "collabd"))
        self.assertEqual(env["COLLABD_BIN"], "/opt/collabd")

    def test_both_variables_that_allow_a_second_process_are_set(self):
        """suite-common adds NON_UNIQUE only when both are set."""
        env = self._env("a")
        self.assertEqual(env["GTK_OFFICE_TEST_MODE"], "1")
        self.assertEqual(env["GTK_OFFICE_NON_UNIQUE"], "1")

    def test_settings_do_not_go_to_the_shared_dconf_store(self):
        self.assertEqual(self._env("a")["GSETTINGS_BACKEND"], "keyfile")

    def test_nothing_is_created_when_not_asked_to(self):
        env = self._env("lazy", create=False)
        self.assertFalse(os.path.exists(env["XDG_DATA_HOME"]))

    def test_the_sidecar_binary_is_the_environments_or_the_collab_workspaces(self):
        self.assertEqual(instances.resolve_collabd({"COLLABD_BIN": "/x/collabd"}, "/repo"), "/x/collabd")
        self.assertEqual(
            instances.resolve_collabd({}, "/repo"), "/repo/collab/target/debug/collabd")


class ProcessTree(unittest.TestCase):
    """`descendants` reads /proc, so it is checked against real processes and
    against a fabricated /proc whose names hold what a real one can."""

    def test_a_grandchild_is_found_and_an_unrelated_process_is_not(self):
        sleeper = shutil.which("sleep")
        parent = subprocess.Popen(
            ["sh", "-c", f"{sleeper} 30 & {sleeper} 31 & wait"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.addCleanup(parent.wait)
        self.addCleanup(parent.kill)
        unrelated = subprocess.Popen([sleeper, "32"])
        self.addCleanup(unrelated.wait)
        self.addCleanup(unrelated.kill)
        deadline = time.time() + 30
        found = []
        while time.time() < deadline:
            found = instances.descendants(parent.pid)
            if len(found) >= 2:
                break
            time.sleep(0.05)
        self.assertEqual(sorted(row["cmdline"].split()[-1] for row in found), ["30", "31"], found)
        self.assertTrue(all(row["ppid"] == parent.pid for row in found))
        self.assertNotIn(unrelated.pid, [row["pid"] for row in found])

    def _fake_proc(self, processes):
        root = tempfile.mkdtemp(prefix="fake-proc-")
        self.addCleanup(shutil.rmtree, root, True)
        for pid, comm, ppid, cmdline in processes:
            os.mkdir(os.path.join(root, str(pid)))
            with open(os.path.join(root, str(pid), "stat"), "w", encoding="utf-8") as handle:
                handle.write(f"{pid} ({comm}) S {ppid} 1 1 0 -1 0\n")
            with open(os.path.join(root, str(pid), "cmdline"), "wb") as handle:
                handle.write(cmdline.replace(" ", "\0").encode())
        os.mkdir(os.path.join(root, "self"))  # not a pid
        return root

    def test_a_name_with_spaces_and_parentheses_does_not_confuse_the_parse(self):
        root = self._fake_proc([
            (10, "letters", 1, "/bin/letters"),
            (11, "my (odd) name", 10, "/x/collabd --stdio"),
            (12, "child", 11, "/x/helper"),
            (13, "other", 99, "/bin/other"),
        ])
        found = instances.descendants(10, proc_root=root)
        self.assertEqual([(r["pid"], r["comm"]) for r in found],
                         [(11, "my (odd) name"), (12, "child")])
        self.assertEqual(found[0]["cmdline"], "/x/collabd --stdio")

    def test_a_process_with_no_children_has_no_descendants(self):
        root = self._fake_proc([(10, "letters", 1, "/bin/letters")])
        self.assertEqual(instances.descendants(10, proc_root=root), [])


class WindowPlacement(unittest.TestCase):
    def test_columns_cover_the_screen_side_by_side(self):
        self.assertEqual(instances.side_by_side(1920, 1080, 2),
                         [(0, 0, 960, 1080), (960, 0, 960, 1080)])
        self.assertEqual(instances.side_by_side(1000, 600, 3),
                         [(0, 0, 333, 600), (333, 0, 333, 600), (666, 0, 333, 600)])

    def test_there_is_no_zero_columns(self):
        with self.assertRaises(ValueError):
            instances.side_by_side(1920, 1080, 0)

    def test_overlapping_windows_are_not_side_by_side(self):
        full = (0, 0, 1920, 1080)
        self.assertFalse(instances.rects_disjoint([full, full]))
        self.assertFalse(instances.rects_disjoint([(0, 0, 1000, 1080), (960, 0, 960, 1080)]))

    def test_touching_windows_are_side_by_side(self):
        self.assertTrue(instances.rects_disjoint([(0, 0, 960, 1080), (960, 0, 960, 1080)]))
        self.assertTrue(instances.rects_disjoint([(0, 0, 960, 500), (0, 500, 960, 500)]))

    def test_xdotool_shell_geometry_is_parsed(self):
        out = "WINDOW=94371847\nX=960\nY=0\nWIDTH=958\nHEIGHT=1077\nSCREEN=0\n"
        self.assertEqual(instances.parse_shell_geometry(out), (960, 0, 958, 1077))

    def test_geometry_without_a_size_is_an_error_not_a_guess(self):
        with self.assertRaises(ValueError):
            instances.parse_shell_geometry("WINDOW=1\nX=0\nY=0\n")


class TextAttributes(unittest.TestCase):
    """What a journey concludes about formatting from AT-SPI text attributes."""

    def test_a_mapping_is_kept(self):
        self.assertEqual(instances.attributes_dict({"weight": "700", "style": "italic"}),
                         {"weight": "700", "style": "italic"})

    def test_the_string_form_is_split_and_unescaped(self):
        self.assertEqual(
            instances.attributes_dict("weight:700;family-name:Foo\\; Bar;uri:http\\://x;"),
            {"weight": "700", "family-name": "Foo; Bar", "uri": "http://x"})

    def test_nothing_is_an_empty_set_of_attributes(self):
        self.assertEqual(instances.attributes_dict(""), {})
        self.assertEqual(instances.attributes_dict(None), {})

    def test_runs_cover_the_text_and_are_clipped_to_it(self):
        answers = {0: ({"weight": "400"}, 0, 7), 7: ({"weight": "700"}, 7, 99)}
        runs = instances.text_runs(lambda offset: answers[offset], 12)
        self.assertEqual(runs, [(0, 7, {"weight": "400"}), (7, 12, {"weight": "700"})])

    def test_a_run_that_does_not_advance_cannot_loop(self):
        asked = []

        def stuck(offset):
            asked.append(offset)
            return {}, offset, offset

        runs = instances.text_runs(stuck, 3)
        self.assertEqual(asked, [0, 1, 2])
        self.assertEqual([(s, e) for s, e, _ in runs], [(0, 1), (1, 2), (2, 3)])

    def test_no_text_has_no_runs(self):
        self.assertEqual(instances.text_runs(lambda offset: ({}, 0, 0), 0), [])


class SecondInstanceContracts(unittest.TestCase):
    """Source checks on what a journey cannot see go wrong: the base class
    imports dogtail, so it is read, not imported."""

    def _tree(self, *parts):
        import ast
        with open(os.path.join(GUI_DIR, *parts), encoding="utf-8") as handle:
            return ast.parse(handle.read())

    @staticmethod
    def _function(tree, name, cls=None):
        import ast
        scope = tree
        if cls:
            scope = [n for n in ast.walk(tree)
                     if isinstance(n, ast.ClassDef) and n.name == cls][0]
        return [n for n in ast.walk(scope)
                if isinstance(n, ast.FunctionDef) and n.name == name][0]

    @staticmethod
    def _calls(node, name):
        import ast
        return [c for c in ast.walk(node) if isinstance(c, ast.Call)
                and ((isinstance(c.func, ast.Name) and c.func.id == name)
                     or (isinstance(c.func, ast.Attribute) and c.func.attr == name))]

    def test_the_sweep_that_kills_the_first_instance_is_skipped_for_the_same_name(self):
        import ast
        function = self._function(self._tree("framework", "base.py"), "launch_second_app")
        arguments = [a.arg for a in function.args.args] + [a.arg for a in function.args.kwonlyargs]
        self.assertEqual(arguments, ["self", "app_name", "launch_args", "env", "same_name"])
        sweeps = self._calls(function, "_terminate_owned")
        self.assertEqual(len(sweeps), 1)
        guards = [ast.unparse(n.test) for n in ast.walk(function)
                  if isinstance(n, ast.If) and sweeps[0] in list(ast.walk(n))]
        self.assertEqual(guards, ["not same_name"], "the only sweep must sit under `if not same_name`")

    def test_a_second_instance_is_registered_for_the_sweep_and_for_cleanup(self):
        function = self._function(self._tree("framework", "base.py"), "launch_second_app")
        self.assertTrue(self._calls(function, "_register_launched"))
        self.assertTrue(self._calls(function, "addCleanup"))

    def test_the_collab_journey_fails_without_a_server_and_skips_only_when_told_to(self):
        import ast
        tree = self._tree("test_collab_letters.py")
        # Every journey that needs the server asks the one check first, before it
        # launches anything; the check is what fails and what skips.
        for cls in ("LettersCollabStreams", "LettersCollabTwoHeads"):
            journey_setup = self._function(tree, "setUp", cls=cls)
            first = journey_setup.body[0]
            self.assertEqual(ast.unparse(first), "self._require_streams()",
                             f"{cls}.setUp must open with the server check")
        setup = self._function(tree, "_require_streams", cls="_LettersAtspi")
        skips = self._calls(setup, "skipTest")
        fails = self._calls(setup, "fail")
        self.assertEqual(len(skips), 1)
        self.assertEqual(len(fails), 1)
        self.assertIn("DCP_SKIP_STREAMS=1", ast.unparse(skips[0]), "the skip must say why")
        # The skip sits inside the DCP_SKIP_STREAMS test and the failure does
        # not, so an unset server variable cannot fall through to a pass.
        guard = [n for n in ast.walk(setup)
                 if isinstance(n, ast.If) and "DCP_SKIP_STREAMS" in ast.unparse(n.test)]
        self.assertEqual(len(guard), 1)
        self.assertIn(skips[0], list(ast.walk(guard[0])))
        self.assertNotIn(fails[0], list(ast.walk(guard[0])))

    def test_both_collab_journeys_exist_under_the_agreed_names(self):
        import ast
        tree = self._tree("test_collab_letters.py")
        methods = {(c.name, f.name) for c in ast.walk(tree) if isinstance(c, ast.ClassDef)
                   for f in c.body if isinstance(f, ast.FunctionDef)}
        self.assertIn(("LettersCollabStreams", "test_two_instances_converge"), methods)
        self.assertIn(("LettersCollabDefaultOff", "test_default_off"), methods)
        for name in ("test_keep_mine_collapses_the_heads", "test_keep_theirs_takes_the_other_version_in",
                     "test_open_both_leaves_the_shared_session_alone"):
            self.assertIn(("LettersCollabTwoHeads", name), methods)


class DecksCanvasCoordinates(unittest.TestCase):
    """Exercise the real coordinate helper without importing dogtail/GTK."""

    def _journey(self, frames):
        import ast
        from types import SimpleNamespace

        source = os.path.join(os.path.dirname(__file__), "gui", "test_smoke.py")
        with open(source) as handle:
            tree = ast.parse(handle.read())
        helper = next(n for n in tree.body
                      if isinstance(n, ast.ClassDef) and n.name == "DecksCanvasGeometry")
        clock = SimpleNamespace(now=0.0)
        namespace = {"time": SimpleNamespace(monotonic=lambda: clock.now)}
        exec(compile(ast.Module(body=[helper], type_ignores=[]), source, "exec"), namespace)
        journey = namespace["DecksCanvasGeometry"]()
        canvas = SimpleNamespace(size=(0, 0), description="", showing=False)
        journey.app = SimpleNamespace(child=lambda **kwargs: canvas)

        def wait_until(observe, matches, **kwargs):
            for now, size, origin, showing in frames:
                clock.now = now
                canvas.size, canvas.description, canvas.showing = size, origin, showing
                value = observe()
                if matches(value):
                    return value
            raise AssertionError(kwargs["description"])

        journey.wait_until = wait_until
        return journey

    def test_resize_and_late_draw_origin_settle_together(self):
        journey = self._journey([
            (0.0, (0, 0), "", False),
            (0.1, (1600, 900), "canvas_at=260,50", True),
            (0.2, (1650, 880), "canvas_at=260,50", True),
            (0.3, (1650, 880), "canvas_at=265,95", True),
            (0.4, (1650, 880), "canvas_at=265,95", True),
            (0.5, (1650, 880), "canvas_at=265,95", True),
            (0.6, (1650, 880), "canvas_at=265,95", True),
        ])
        # The slide centre maps to the centre of the final canvas, even
        # when size and draw-published origin arrive on different polls.
        self.assertEqual(journey._slide_to_window()(480, 270), (1090, 535))

    def test_hidden_or_changing_canvas_never_supplies_click_coordinates(self):
        for frames in (
            [(i / 10, (1650, 880), "canvas_at=265,95", False) for i in range(10)],
            [(i / 10, (1650, 880), f"canvas_at=265,{i}", True) for i in range(10)],
        ):
            with self.subTest(frames=frames), self.assertRaisesRegex(AssertionError, "stable slide canvas"):
                self._journey(frames)._slide_to_window()


class MandelbrotHeadlessSession(unittest.TestCase):
    def test_the_default_manifest_is_the_one_the_bundle_is_built_from(self):
        # install_bundle reads the runtime to install from MANIFEST. Mandelbrot
        # is a subdirectory of this repository, so the repository's top level
        # is not where its manifest is (#1966).
        mandelbrot = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "mandelbrot")
        env = {k: v for k, v in os.environ.items() if k != "MANIFEST"}
        # Sourced by the relative path the e2e scripts use, from their directory.
        manifest = subprocess.run(
            ["bash", "-c", '. ../gui/headless-session.sh && printf %s "$MANIFEST"'],
            cwd=os.path.join(mandelbrot, "tests", "e2e"), env=env, check=True, capture_output=True, text=True,
        ).stdout
        self.assertEqual(os.path.realpath(manifest), os.path.join(os.path.realpath(mandelbrot), "org.tunaos.mandelbrot.json"))
        self.assertTrue(os.path.isfile(manifest), manifest)


class MandelbrotGuiScripts(unittest.TestCase):
    """Runs Mandelbrot's e2e scripts in a copy of the checkout, on stubs."""

    # Stubs for the commands the e2e scripts call before they enter the private
    # D-Bus session. Some record their arguments; the session is not entered.
    STUBS = {
        "curl": 'echo "$*" >>"$RECORD/curl"; echo "{}"',
        "docker": 'echo "$*" >>"$RECORD/docker"',
        "jq": "cat >/dev/null; echo stub",
        "flatpak": 'echo "$*" >>"$RECORD/flatpak"',
        "dbus-run-session": 'printf "%s\\n" "$@" >"$RECORD/session"',
    }

    def _run(self, command, **env):
        """Run `command` from the top of a copy of the checkout, as a workflow
        step does; return (the finished process, that directory, the recorded
        calls by stub)."""
        temp = os.path.realpath(tempfile.mkdtemp(prefix="gui-e2e-"))
        self.addCleanup(shutil.rmtree, temp, ignore_errors=True)
        workspace, stubs, record = (os.path.join(temp, d) for d in ("workspace", "bin", "record"))
        shutil.copytree(os.path.join(ROOT, "mandelbrot", "tests"), os.path.join(workspace, "mandelbrot", "tests"),
                        ignore=shutil.ignore_patterns("logs", "synapse_tmp"))
        shutil.copy(os.path.join(ROOT, "mandelbrot", "org.tunaos.mandelbrot.json"),
                    os.path.join(workspace, "mandelbrot"))
        os.mkdir(stubs)
        os.mkdir(record)
        for name, body in self.STUBS.items():
            path = os.path.join(stubs, name)
            with open(path, "w", encoding="utf-8") as handle:
                handle.write(f"#!/bin/sh\n{body}\n")
            os.chmod(path, 0o755)
        for name in ("Mandelbrot-CI.flatpak", "join_call"):
            path = os.path.join(workspace, name)
            open(path, "w", encoding="utf-8").close()
            os.chmod(path, 0o755)
        base = {k: v for k, v in os.environ.items() if k not in ("MANIFEST", "MANDELBROT_TEST_IN_DBUS")}
        run = subprocess.run(
            ["bash", "-e", "-c", command], cwd=workspace, stdin=subprocess.DEVNULL,
            env={**base, "PATH": f"{stubs}:{base['PATH']}", "RECORD": record, "TMPDIR": temp, "HOME": temp,
                 "GITHUB_WORKSPACE": workspace, "COMPOSE": "docker compose", "ENGINE": "docker", **env},
            capture_output=True, text=True, timeout=60)
        calls = {}
        for name in os.listdir(record):
            with open(os.path.join(record, name), encoding="utf-8") as handle:
                calls[name] = handle.read().splitlines()
        return run, workspace, calls


class MandelbrotGuiScriptPaths(MandelbrotGuiScripts):
    def _assert_enters_the_session(self, script, command, **env):
        run, workspace, calls = self._run(command, **env)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertEqual(calls["session"][:3], ["--", "bash", os.path.join(workspace, "mandelbrot/tests/e2e", script)])
        installs = [call for call in calls["flatpak"] if "--bundle" in call]
        self.assertEqual([call.split()[-1] for call in installs], [os.path.join(workspace, "Mandelbrot-CI.flatpak")])

    def test_the_workflow_command_reaches_the_private_session(self):
        # The scripts cd to their own directory, so a relative $0 has to be
        # resolved first (#1966).
        script = "run-gui-background-notification.sh"
        with open(os.path.join(ROOT, ".github", "workflows", "mandelbrot.yml"), encoding="utf-8") as handle:
            commands = re.findall(rf"^\s+run: (.*{re.escape(script)}.*)$", handle.read(), re.M)
        self.assertEqual(len(commands), 1, commands)
        self._assert_enters_the_session(script, commands[0])

    def test_every_gui_e2e_script_takes_paths_relative_to_the_caller(self):
        for script in ("run-gui-background-notification.sh", "run-gui-call.sh", "run-gui-handoff.sh",
                       "run-gui-url-preview.sh"):
            with self.subTest(script=script):
                self._assert_enters_the_session(
                    script, f"mandelbrot/tests/e2e/{script} Mandelbrot-CI.flatpak", JOIN_CALL_BIN="./join_call")

    def test_a_missing_bundle_stops_the_script_before_anything_starts(self):
        for script in ("e2e/run-gui-background-notification.sh", "e2e/run-gui-call.sh", "e2e/run-gui-handoff.sh",
                       "e2e/run-gui-url-preview.sh", "gui/run-flatpak-smoke.sh"):
            for argument in ("", "no-such.flatpak"):
                with self.subTest(script=script, argument=argument):
                    run, _workspace, calls = self._run(
                        f"mandelbrot/tests/{script} {argument}", JOIN_CALL_BIN="./join_call")
                    self.assertEqual(run.returncode, 2, run.stdout + run.stderr)
                    self.assertEqual(calls, {}, "nothing may start without a bundle")


class MandelbrotFailureOutput(MandelbrotGuiScripts):
    """A red background-notification run explains itself in the job log."""

    SCRIPT = "mandelbrot/tests/e2e/run-gui-background-notification.sh"
    TOKEN = "syt_Z3Vp_abcdefghijklmnopqrst_0a1b2c"
    # What the script calls inside the D-Bus session. `python3` is the UI
    # driver: DRIVER_FAILS names the step that fails and leaves a tree dump.
    STUBS = {
        **MandelbrotGuiScripts.STUBS,
        "sleep": f"exec {shutil.which('sleep')} 0.05",
        "mutter": f"exec {sys.executable} -c 'import os, socket, time\n"
                  's = socket.socket(socket.AF_UNIX)\n'
                  's.bind(os.environ["XDG_RUNTIME_DIR"] + "/" + os.environ["WAYLAND_DISPLAY"])\n'
                  "time.sleep(60)'",
        "gnome-keyring-daemon": "cat >/dev/null; echo GNOME_KEYRING_CONTROL=stub",
        "dbus-update-activation-environment": ":",
        "secret-tool": "cat >/dev/null; printf probe",
        "gdbus": "echo interface org.freedesktop.portal.Secret",
        "dbus-send": "echo 'string \"org.tunaos.mandelbrot\"'",
        "dbus-monitor": "for i in $(seq 100); do echo \"signal monitor-line-$i.\"; done",
        "flatpak": 'case "$*" in *RUST_LOG*) for i in $(seq 100); do echo "app-line-$i."; done; '
                   'if [ -n "$APP_WARNS" ]; then echo "WARN fractal::application: app-says-why"; '
                   'for i in $(seq 20); do echo "ERROR matrix_sdk::http_client: sdk-line-$i."; done; fi; '
                   f'echo "Bearer {TOKEN}"; exec {shutil.which("sleep")} 60;; esac',
        "python3": 'case " $* " in *" $DRIVER_FAILS "*) mkdir -p "$3"; '
                   '{ echo "[panel] \'a-panel\' (showing)"; echo "[label] \'\' (showing)"; '
                   'echo "  [button] \'off-screen-button\'"; '
                   'for i in $(seq 300); do echo "  [label] \'tree-line-$i.\' (showing) actions=[\'menu.popup\']"; '
                   'done; } >"$3/01-missing.txt"; '
                   f'echo "driver-first-line syt_{"x" * 5000}"; echo "{TOKEN}"; '
                   'seq -f "%05g $(printf %0400d 0)" 9; '
                   'printf "driver-says-why at 100%%\\r\\n"; exit 1;; esac',
    }

    def _in_session(self, driver_fails, actions="true", app_warns=""):
        run, _workspace, _calls = self._run(
            'export LOG_DIR="$PWD/logs" XDG_RUNTIME_DIR="$TMPDIR" XDG_CONFIG_HOME="$TMPDIR"; '
            f'mkdir "$LOG_DIR"; {self.SCRIPT}',
            MANDELBROT_TEST_IN_DBUS="1", DRIVER_FAILS=driver_fails, NOTIFY_TIMEOUT="1", GITHUB_ACTIONS=actions,
            APP_WARNS=app_warns,
            GUI_USER="gui", GUI_MXID="@gui:s", BOT_USER="bot", BOT_TOKEN=self.TOKEN, GROUP_ROOM="!g", DM_ROOM="!d")
        self.assertEqual(run.returncode, 1, run.stdout + run.stderr)
        self.assertNotIn(self.TOKEN, run.stdout + run.stderr)
        return run.stdout

    def test_a_failed_login_prints_the_driver_log_the_app_log_and_the_tree(self):
        out = self._in_session("login")
        self.assertIn("\n::error::gui-login ", out)
        plain = "\n".join(line for line in out.splitlines() if not line.startswith("::error::"))
        self.assertEqual(plain.count("driver-says-why"), 1)
        self.assertIn("app-line-100.", out)
        self.assertNotIn("app-line-40.", out, "only the end of the app log")
        self.assertIn("tree-line-197.", out)
        self.assertNotIn("tree-line-198.", out)
        self.assertNotIn("monitor-line", out)

    def _annotation(self, out, title):
        found = [line for line in out.splitlines() if line.startswith(f"::error::{title} ")]
        self.assertEqual(len(found), 1, f"{title}: {found}")
        return found[0]

    def test_a_failed_login_puts_its_reason_in_the_annotations(self):
        out = self._in_session("login")
        driver = self._annotation(out, "drive-login.log")
        self.assertTrue(driver.endswith("%0Adriver-says-why at 100%25%0D"), driver)
        self.assertNotIn("driver-first-line", driver, "only the end of a long log")
        self.assertLess(len(driver), 3200)
        app = self._annotation(out, "app.log")
        self.assertIn("%0Aapp-line-100.%0A", app)
        self.assertIn("Bearer [redacted]", app)
        self.assertNotIn("app-line-80.", app)
        tree = self._annotation(out, "a11y/01-missing.txt")
        self.assertIn("%0A[label] 'tree-line-40.' (showing)", tree)
        for left_out in ("tree-line-41.", "a-panel", "[label] ''", "off-screen-button", "menu.popup"):
            self.assertNotIn(left_out, tree)

    def test_the_apps_own_warning_is_annotated_behind_sdk_errors(self):
        # matrix_sdk's 404 errors filled the last lines and hid the reason
        # the app gave (#1966).
        out = self._in_session("login", app_warns="1")
        app = self._annotation(out, "app.log")
        self.assertIn("fractal::application: app-says-why", app)
        self.assertNotIn("sdk-line-", app)

    def test_a_run_outside_github_prints_no_annotation(self):
        out = self._in_session("login", actions="")
        self.assertNotIn("::error::", out)
        self.assertIn("driver-says-why", out)

    def test_a_missing_notification_prints_the_end_of_the_bus_log(self):
        out = self._in_session("nothing")
        self.assertIn("\n::error::dm-notification 0 notifications", out)
        self.assertEqual(out.count("monitor-line-100."), 1)
        self.assertNotIn("monitor-line-20.", out)
        self.assertIn("app-line-100.", out)

    def test_only_a_failure_on_github_is_an_annotation(self):
        for status, actions, expected in (("FAIL", "true", 1), ("PASS", "true", 0), ("INFO", "true", 0),
                                          ("FAIL", "", 0)):
            with self.subTest(status=status, actions=actions):
                run, _workspace, _calls = self._run(
                    f". mandelbrot/tests/e2e/harness-lib.sh; result {status} name details", GITHUB_ACTIONS=actions)
                self.assertEqual(run.returncode, 0)
                self.assertEqual(run.stdout.splitlines().count("::error::name details"), expected)


class MandelbrotStackImages(MandelbrotGuiScripts):
    """CI starts these containers, two of them on the host's network, so a tag
    its owner re-pushes must not change what runs here (#1966)."""

    PINNED = r"^[a-z0-9./-]+:v?[0-9]+(\.[0-9]+)+@sha256:[0-9a-f]{64}$"

    def _compose_images(self):
        e2e = os.path.join(ROOT, "mandelbrot", "tests", "e2e")
        found = []
        for name in sorted(os.listdir(e2e)):
            if name.startswith("compose") and name.endswith(".yml"):
                with open(os.path.join(e2e, name), encoding="utf-8") as handle:
                    found += [(name, image) for image in re.findall(r"^\s*image:\s*(\S+)", handle.read(), re.M)]
        self.assertEqual({name for name, _ in found},
                         {"compose.yml", "compose-federated.yml", "compose-unifiedpush.yml"})
        return found

    def test_every_compose_image_names_a_version_and_its_digest(self):
        for name, image in self._compose_images():
            with self.subTest(file=name, image=image):
                self.assertRegex(image, self.PINNED)

    def test_renovate_reads_the_pins_it_is_to_update(self):
        # The org preset's config:recommended ignores "**/tests/**", where the
        # compose files are. An `ignorePaths` here replaces that list.
        with open(os.path.join(ROOT, "renovate.json"), encoding="utf-8") as handle:
            ignored = json.load(handle).get("ignorePaths")
        self.assertIsNotNone(ignored, "renovate.json keeps the preset's ignorePaths")

        def is_ignored(path):
            # Renovate takes an entry as part of the path or as a glob.
            for entry in ignored:
                glob = re.escape(entry).replace(r"\*\*/", "(?:.*/)?").replace(r"\*\*", ".*").replace(r"\*", "[^/]*")
                if entry in path or re.fullmatch(glob, path):
                    return True
            return False

        for name, _ in self._compose_images():
            path = f"mandelbrot/tests/e2e/{name}"
            with self.subTest(read=path):
                self.assertFalse(is_ignored(path))
        # What the preset kept Renovate away from stays ignored.
        for path in ("tests/gui/container/Containerfile", "tests/gui/requirements-capture.txt",
                     "third_party/x/examples/Cargo.toml", "web/node_modules/x/package.json",
                     "lifafa/vendor/x/Cargo.toml"):
            with self.subTest(ignored=path):
                self.assertTrue(is_ignored(path))

    def test_pending_stack_image_updates_hold_back_no_other_update(self):
        # The org's throttle preset groups every non-major update, and Renovate
        # automerges a group only if each update in it allows that. These do
        # not, so they need a group to themselves.
        with open(os.path.join(ROOT, "renovate.json"), encoding="utf-8") as handle:
            rules = json.load(handle)["packageRules"]

        def settings(manager, path, update):
            result = {"groupName": "all non-major dependencies" if update != "major" else None}
            for rule in rules:
                files = rule.get("matchFileNames")
                if (manager in rule.get("matchManagers", [manager])
                        and update in rule.get("matchUpdateTypes", [update])
                        and (files is None or any(
                            path.startswith(f[:-2]) if f.endswith("/**") else path == f for f in files))):
                    result.update({key: rule[key] for key in ("groupName", "automerge") if key in rule})
            return result

        for name, _ in self._compose_images():
            for update in ("minor", "patch", "pin", "pinDigest", "digest", "major"):
                with self.subTest(file=name, update=update):
                    got = settings("docker-compose", f"mandelbrot/tests/e2e/{name}", update)
                    self.assertIs(got["automerge"], False)
                    # A major update keeps a pull request of its own.
                    self.assertEqual(got["groupName"], None if update == "major" else "mandelbrot e2e images")
        # Updates elsewhere stay where they were.
        for manager, path in (("docker-compose", "compose.yml"), ("github-actions", ".github/workflows/mandelbrot.yml")):
            with self.subTest(unmoved=path):
                self.assertEqual(settings(manager, path, "digest")["groupName"], "all non-major dependencies")

    def test_both_sites_of_the_federated_stack_run_the_same_images(self):
        versions = {}
        for _, image in self._compose_images():
            versions.setdefault(re.split(r"[:@]", image)[0], set()).add(image)
        self.assertEqual({name: len(images) for name, images in versions.items() if len(images) > 1}, {})

    def test_the_bridge_stack_runs_the_synapse_that_compose_pins(self):
        # From another directory, as the workflow calls it, and with its
        # configuration already there, so that `up` only starts the containers.
        command = ("mkdir -p data/bridge data/synapse && touch data/bridge/config.yaml data/synapse/homeserver.yaml && "
                   'DATA="$PWD/data" mandelbrot/tests/e2e/bridges/stack.sh up')
        synapse = next(image for name, image in self._compose_images() if name == "compose.yml" and "/synapse:" in image)
        for override, expected in (({}, synapse), ({"SYNAPSE_IMAGE": "localhost/synapse:dev"}, "localhost/synapse:dev")):
            with self.subTest(override=override):
                run, _workspace, calls = self._run(command, **override)
                self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
                started = [call.split()[-1] for call in calls["docker"] if "--name mb-synapse" in call]
                self.assertEqual(started, [expected])


class _Node:
    """An AT-SPI accessible, as far as mandelbrot/tests/gui/drive_app.py looks.

    As in PyGObject, an interface getter returns the accessible itself, so
    `get_name` is always the accessible's own and takes no index."""

    def __init__(self, role, name="", children=(), on_press=None, actions=("click",), checked=False, editable=False):
        self.role, self.name, self.children, self.on_press = role, name, list(children), on_press
        self.actions = actions if on_press else ()
        self.checked, self.editable = checked, editable
        self.showing, self.parent = True, None
        self.done, self.text = [], None
        for child in self.children:
            child.parent = self

    def get_name(self):
        return self.name

    def get_parent(self):
        return self.parent

    def get_description(self):
        return ""

    def get_role_name(self):
        return self.role

    def get_child_count(self):
        return len(self.children)

    def get_child_at_index(self, index):
        return self.children[index]

    def get_state_set(self):
        states = {"checked"} if self.checked else set()
        if self._on_screen():
            states |= {"showing", "visible"}
        return types.SimpleNamespace(contains=lambda state: state in states)

    def _on_screen(self):
        return self.showing and (self.parent is None or self.parent._on_screen())

    def get_action_iface(self):
        return self if self.actions else None

    def get_n_actions(self):
        return len(self.actions)

    def get_action_name(self, index):
        return self.actions[index]

    def do_action(self, index):
        self.done.append(self.actions[index])
        self.on_press()

    def get_editable_text_iface(self):
        return self if self.editable else None

    def set_text_contents(self, text):
        self.text = text

    def get_component_iface(self):
        return types.SimpleNamespace(grab_focus=lambda: True)

    @staticmethod
    def nested(depth, node):
        for _ in range(depth):
            node = _Node("panel", children=[node])
        return node


class MandelbrotDriver(unittest.TestCase):
    """drive_app.py's own decisions, on a made-up accessible tree: this lane
    has no AT-SPI, so `gi` is a stub."""

    def setUp(self):
        self.keys = []
        atspi = types.SimpleNamespace(
            StateType=types.SimpleNamespace(SHOWING="showing", VISIBLE="visible", CHECKED="checked"),
            KeySynthType=types.SimpleNamespace(PRESS="press", RELEASE="release"),
            generate_keyboard_event=lambda *event: self.keys.append(event), init=lambda: None)
        repository = types.ModuleType("gi.repository")
        repository.Atspi, repository.GLib = atspi, types.SimpleNamespace(Error=RuntimeError)
        gi = types.ModuleType("gi")
        gi.require_version, gi.repository = lambda *_: None, repository
        spec = importlib.util.spec_from_file_location(
            "mandelbrot_drive_app", os.path.join(ROOT, "mandelbrot", "tests", "gui", "drive_app.py"))
        self.drive_app = importlib.util.module_from_spec(spec)
        with mock.patch.dict(sys.modules, {"gi": gi, "gi.repository": repository}):
            spec.loader.exec_module(self.drive_app)
        # No real waiting: the clock advances only when the driver sleeps.
        self.now = 0.0
        self.drive_app.time = types.SimpleNamespace(monotonic=lambda: self.now, sleep=self._sleep)
        self.dumps = tempfile.mkdtemp(prefix="gui-dumps-")
        self.addCleanup(shutil.rmtree, self.dumps, ignore_errors=True)

    def _sleep(self, seconds):
        self.now += seconds

    def _drive(self, app, *step):
        argv = ["drive_app.py", "--dump-dir", self.dumps, "--timeout", "30", *step]
        with mock.patch.object(self.drive_app, "find_app", lambda timeout: app), \
                mock.patch.object(sys, "argv", argv), contextlib.redirect_stdout(io.StringIO()):
            return self.drive_app.main()

    def test_wait_name_contains_finds_a_message_that_starts_with_a_mention(self):
        # The timeline shows the whole body, or U+FFFC where a pill replaced the
        # mention, so the text after the mention is never the whole name (#1966).
        text = "mention in group 1766"
        for body in (f"@gui-1:synapse.m.localhost {text}", f"\ufffc {text}"):
            with self.subTest(body=body):
                app = _Node("application", "fractal", [_Node("frame", children=[_Node("label", body)])])
                self.assertEqual(self._drive(app, "wait-name", "--contains", text), 0)
                with self.assertRaises(SystemExit):
                    self._drive(app, "wait-name", text)

    def test_wait_name_contains_still_fails_when_the_text_is_not_showing(self):
        label = _Node("label", "@gui-1:s mention in group 1766")
        app = _Node("application", "fractal", [_Node("frame", children=[label])])
        with self.assertRaises(SystemExit):
            self._drive(app, "wait-name", "--contains", "mention in group 1767")
        label.showing = False
        with self.assertRaises(SystemExit):
            self._drive(app, "wait-name", "--contains", "mention in group 1766")

    def test_the_background_script_looks_for_message_text_by_substring(self):
        path = os.path.join(ROOT, "mandelbrot", "tests", "e2e", "run-gui-background-notification.sh")
        with open(path, encoding="utf-8") as handle:
            waits = re.findall(r'wait-name .*"\$4"', handle.read())
        self.assertEqual(waits, ['wait-name --contains "$4"'])

    def _window(self, *buttons):
        frame = _Node("frame", "Mandelbrot", buttons)
        return _Node("application", "fractal", [frame]), frame

    def test_close_window_finds_the_close_button_of_the_content_header_bar(self):
        # Its depth in a GTK window built like Mandelbrot's (toast overlay, stacks,
        # split view, toolbar view, header bar, window controls) is 23.
        app, frame = self._window(_Node.nested(22, _Node(
            "button", "Close", on_press=lambda: setattr(frame, "showing", False))))
        self.assertEqual(self._drive(app, "close-window"), 0)
        self.assertFalse(frame.showing)
        self.assertEqual(self.keys, [], "the button hid the window, so no key is needed")

    def test_close_window_goes_on_past_a_close_button_that_is_not_the_windows(self):
        banner = _Node("button", "Close", on_press=lambda: setattr(banner, "showing", False))
        app, frame = self._window(banner, _Node.nested(22, _Node(
            "button", "Close", on_press=lambda: setattr(frame, "showing", False))))
        self.assertEqual(self._drive(app, "close-window"), 0)
        self.assertFalse(frame.showing)

    def test_close_window_fails_when_the_window_stays(self):
        app, _frame = self._window(_Node("button", "Close", on_press=lambda: None))
        with self.assertRaises(SystemExit):
            self._drive(app, "close-window")
        self.assertTrue(self.keys, "Ctrl+W is the fallback")

    def _login(self, with_switch=True, switch_works=True, close_works=True, dialog_close=True,
               last_page="opens"):
        """Log in to a window laid out like Mandelbrot's, with the Advanced
        dialog open; return the nodes the tests look at. `last_page` is what
        Start Chatting does: it "opens" the main view, "stays", or "vanishes"."""
        def toggle():
            switch.checked = switch.checked and not switch_works

        def close_dialog():
            dialog.showing = not close_works

        # GTK gives a label its clipboard and menu actions, and puts it before
        # the switch of the same name.
        label = _Node("label", "Auto-Discovery", on_press=lambda: None,
                      actions=("clipboard.copy", "selection.delete", "menu.popup"))
        switch = _Node("switch", "Auto-Discovery", on_press=toggle, actions=("menu.popup", "toggle"), checked=True)
        row = _Node("list item", "Auto-Discovery", [label, switch] if with_switch else [label])
        dialog_button = _Node("button", "Close", on_press=close_dialog)
        header = _Node("panel", children=[dialog_button] if dialog_close else [])
        dialog = _Node("dialog", "Homeserver Discovery", [header, _Node.nested(6, row)])
        window_button = _Node("button", "Close", on_press=lambda: setattr(frame, "showing", False))
        homeserver = _Node("text", "Homeserver", editable=True)

        # Session setup: each page's button leads to the next page only.
        main_menu = _Node("button", "Main Menu")
        main_menu.showing = False

        def leads_to(name, following):
            def press():
                button.showing, following.showing = False, True
            button = _Node("button", name, on_press=press)
            button.showing = False
            return button

        start = leads_to("Start Chatting", main_menu)
        if last_page != "opens":
            start.on_press = lambda: setattr(start, "showing", last_page == "stays")
        done = leads_to("Done", start)
        set_up = leads_to("Set Up", done)
        # Both pages show while the transition between them runs.
        homeserver_next = _Node("button", "Next", on_press=lambda: None)
        password_next = _Node("button", "Next", on_press=lambda: setattr(set_up, "showing", True))
        homeserver_page = _Node("panel", children=[homeserver, homeserver_next])
        password_page = _Node("panel", children=[
            _Node("panel", children=[_Node("text", "Matrix Username", editable=True),
                                     _Node("text", "Password", editable=True)]),
            password_next])
        frame = _Node("frame", "Mandelbrot", [
            _Node.nested(3, window_button),
            *(_Node("button", name, on_press=lambda: None) for name in ("Log In", "Advanced…")),
            homeserver_page, password_page, set_up, done, start, main_menu, dialog])
        nodes = types.SimpleNamespace(label=label, switch=switch, dialog_button=dialog_button,
                                      window_button=window_button, homeserver=homeserver, main_menu=main_menu,
                                      homeserver_next=homeserver_next, password_next=password_next, start=start,
                                      error=None)
        try:
            self._drive(_Node("application", "fractal", [frame]), "login",
                        "--homeserver", "http://hs", "--username", "gui", "--password", "secret")
        except SystemExit as error:
            nodes.error = str(error)
        return nodes

    def test_login_toggles_the_switch_and_not_the_label_of_the_same_name(self):
        nodes = self._login()
        self.assertIsNone(nodes.error)
        self.assertEqual((nodes.label.done, nodes.switch.done), ([], ["toggle"]))
        self.assertFalse(nodes.switch.checked)
        self.assertEqual(nodes.homeserver.text, "http://hs")

    def test_login_closes_the_dialog_and_not_the_main_window(self):
        nodes = self._login()
        self.assertEqual((nodes.window_button.done, nodes.dialog_button.done), ([], ["click"]))

    def test_login_goes_through_every_setup_page_to_the_main_view(self):
        nodes = self._login()
        self.assertIsNone(nodes.error)
        self.assertEqual(nodes.start.done, ["click"])
        self.assertTrue(nodes.main_menu.showing)

    def test_login_presses_the_next_button_of_the_password_page(self):
        nodes = self._login()
        self.assertEqual((nodes.homeserver_next.done, nodes.password_next.done), (["click"], ["click"]))

    def test_login_names_the_last_button_when_the_main_view_never_shows(self):
        for last_page in ("stays", "vanishes"):
            with self.subTest(last_page=last_page):
                before = len(os.listdir(self.dumps))
                nodes = self._login(last_page=last_page)
                self.assertIn("did not reach the main view (last pressed: start-chatting)", nodes.error or "")
                self.assertGreater(len(os.listdir(self.dumps)), before, "a failure dumps the tree")

    def test_login_never_falls_back_to_the_main_windows_close_button(self):
        nodes = self._login(dialog_close=False)
        self.assertIn("Close button", nodes.error or "")
        self.assertEqual(nodes.window_button.done, [])

    def test_login_fails_when_auto_discovery_cannot_be_turned_off(self):
        for case, error in (({"with_switch": False}, "waiting for auto-discovery"),
                            ({"switch_works": False}, "could not turn auto-discovery off"),
                            ({"close_works": False}, "did not close")):
            with self.subTest(**case):
                nodes = self._login(**case)
                self.assertIn(error, nodes.error or "")
                self.assertIsNone(nodes.homeserver.text)
                self.assertTrue(os.listdir(self.dumps), "a failure dumps the tree")


    def _small_window(self, small_close=True):
        """A call in the main window, which the small window can take over."""
        def show(shown, hidden=()):
            def press():
                for node in shown:
                    node.showing = True
                for node in hidden:
                    node.showing = False
            return press

        dialog = _Node("dialog", "Call")
        small = _Node("frame", "Call")
        call_bar = _Node("panel")
        to_small = _Node("button", "Move to Small Window", on_press=show([small], [dialog]))
        to_main = _Node("button", "Back to Main Window", on_press=show([dialog], [small]))
        small_button = _Node("button", "Close", on_press=show([call_bar], [small]))
        return_button = _Node("button", "Return to Call", on_press=show([dialog], [call_bar]))
        main_button = _Node("button", "Close", on_press=lambda: None)
        for parent, nodes in ((dialog, [to_small]),
                              (small, [to_main, small_button] if small_close else [to_main]),
                              (call_bar, [return_button, _Node("button", "Leave Call")])):
            parent.children = nodes
            for node in nodes:
                node.parent = parent
        small.showing = call_bar.showing = False
        main = _Node("frame", "Mandelbrot", [main_button, call_bar, dialog])
        nodes = types.SimpleNamespace(main_close=main_button, small_close=small_button, to_small=to_small,
                                      to_main=to_main, call_return=return_button)
        return _Node("application", "fractal", [main, small]), nodes

    def test_small_window_goes_there_and_back_and_closes_only_the_small_window(self):
        app, nodes = self._small_window()
        self.assertEqual(self._drive(app, "small-window"), 0)
        self.assertEqual((nodes.to_small.done, nodes.to_main.done), (["click", "click"], ["click"]))
        self.assertEqual((nodes.small_close.done, nodes.main_close.done), (["click"], []))
        self.assertEqual(nodes.call_return.done, ["click"])

    def test_small_window_never_falls_back_to_the_main_windows_close_button(self):
        app, nodes = self._small_window(small_close=False)
        with self.assertRaisesRegex(SystemExit, "no Close button"):
            self._drive(app, "small-window")
        self.assertEqual(nodes.main_close.done, [])


if __name__ == "__main__":
    unittest.main()
