"""The proxy that counts Mandelbrot's requests to its homeserver (#3505)."""

import http.client
import json
import os
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
COUNTER = os.path.join(REPO_ROOT, "mandelbrot", "tests", "e2e", "request_counter.py")

ROOM = "/_matrix/client/v3/rooms/%21a%3Ax"
LOGIN = "/_matrix/client/v3/login"
HANG_UP = "/_matrix/client/v3/hang_up"


class Homeserver(BaseHTTPRequestHandler):
    def do_GET(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.server.accept_encodings.append(self.headers.get_all("Accept-Encoding"))
        status = 404 if "m.room.encryption" in self.path else 200
        if self.path == LOGIN:
            status, body = self.server.login
        if self.path == HANG_UP:
            return
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_POST = do_PUT = do_GET

    def log_message(self, *args):
        pass


class RequestCounter(unittest.TestCase):
    def setUp(self):
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Homeserver)
        self.server.accept_encodings = []
        self.server.login = (200, json.dumps({"user_id": "@a:x", "well_known": {}}).encode())
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.start_proxy(self.server.server_port, delay_ms=0)

    def start_proxy(self, upstream_port, delay_ms, *options):
        self.proxy = subprocess.Popen(
            [sys.executable, COUNTER, "--listen", "127.0.0.1:0",
             "--upstream", "127.0.0.1:%d" % upstream_port, "--delay-ms", str(delay_ms),
             *options],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        self.addCleanup(self.proxy.stderr.close)
        self.addCleanup(self.proxy.stdout.close)
        self.addCleanup(self.proxy.wait)
        self.addCleanup(self.proxy.kill)
        port = int(self.proxy.stdout.readline().rsplit(":", 1)[1])

        self.client = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        self.addCleanup(self.client.close)

    def request(self, method, path, body=None, headers={}):
        self.client.request(method, path, body, headers)
        response = self.client.getresponse()
        return response.status, response.read()

    def stop_proxy(self):
        """Returns the report and what the proxy wrote to stderr."""
        self.proxy.send_signal(signal.SIGTERM)
        output, errors = self.proxy.communicate(timeout=10)
        self.assertEqual(self.proxy.returncode, 0)
        return json.loads(output), errors

    def test_counts_requests_by_kind_and_status(self):
        request = self.request
        sliding = "/_matrix/client/unstable/org.matrix.simplified_msc3575/sync?pos=1"
        self.assertEqual(request("POST", sliding, b"{}"), (200, b"{}"))
        request("GET", "/_matrix/client/v3/sync?since=1")
        request("GET", ROOM + "/messages?dir=b")
        request("GET", ROOM + "/members")
        self.assertEqual(request("GET", ROOM + "/state/m.room.encryption/")[0], 404)
        request("GET", "/_matrix/client/v3/profile/%40b%3Ax")
        request("GET", "/_matrix/client/versions")
        # Synapse's `well_known` would send the client around the proxy.
        self.assertEqual(json.loads(request("POST", LOGIN, b"{}")[1]), {"user_id": "@a:x"})

        report, errors = self.stop_proxy()
        self.assertEqual(errors, "")
        self.assertEqual(
            report,
            {
                "/members 200": 1,
                "/messages 200": 1,
                "/profile 200": 1,
                "/state/m.room.encryption 404": 1,
                "other 200": 2,
                "sliding sync 200": 1,
                "sync 200": 1,
            },
        )

    def test_adds_no_latency_of_its_own_on_a_reused_connection(self):
        times = []
        for _ in range(20):
            started = time.perf_counter()
            # The stub echoes the body, so the answer has one.
            self.request("GET", "/_matrix/client/versions", b"{}")
            times.append(time.perf_counter() - started)
        # Waiting for the client's delayed ACK costs about 40 ms.
        self.assertLess(statistics.median(times), 0.02)

    def test_asks_the_homeserver_for_an_uncompressed_answer_only(self):
        # reqwest sends the name in lowercase.
        self.request("POST", LOGIN, b"{}", {"accept-encoding": "gzip, br"})
        self.assertEqual(self.server.accept_encodings, [["identity"]])

    def test_forwards_a_login_answer_it_cannot_rewrite(self):
        answers = [
            (502, b"<html>Bad Gateway</html>"),
            (403, b'{"errcode": "M_FORBIDDEN", "well_known": {}}'),
            (200, b"<html>not the homeserver</html>"),
            (200, b"[]"),
        ]
        for answer in answers:
            with self.subTest(answer=answer):
                self.server.login = answer
                self.assertEqual(self.request("POST", LOGIN, b"{}"), answer)

    def test_answers_502_and_says_so_when_the_homeserver_hangs_up(self):
        self.assertEqual(self.request("GET", HANG_UP)[0], 502)
        report, errors = self.stop_proxy()
        self.assertEqual(report, {"other 502": 1})
        self.assertEqual(errors, "homeserver request failed: RemoteDisconnected\n")

    def test_can_refuse_encryption_state_requests_without_forwarding_them(self):
        self.start_proxy(self.server.server_port, 0, "--refuse-encryption-state")
        state = ROOM + "/state/m.room.encryption/"
        status, body = self.request("GET", state)
        # Not a 404, which the SDK would store as "not encrypted".
        self.assertEqual((status, json.loads(body)["errcode"]), (403, "M_FORBIDDEN"))
        self.assertEqual(self.server.accept_encodings, [])
        # Turning encryption on still reaches the homeserver.
        # The stub answers 404 to anything about encryption.
        self.assertEqual(self.request("PUT", state, b"{}")[0], 404)
        report, _ = self.stop_proxy()
        self.assertEqual(
            report,
            {"refused /state/m.room.encryption 403": 1, "/state/m.room.encryption 404": 1},
        )

    def notes_after(self, *requests, settled="60", delay_ms=0, wait=0.0):
        """What the proxy adds to the summary when stopped after `requests`."""
        with tempfile.TemporaryDirectory() as directory:
            summary = os.path.join(directory, "notes.md")
            self.start_proxy(self.server.server_port, delay_ms, "--summary", summary,
                             "--label", "first login", "--settled-seconds", settled)
            for path in requests:
                if delay_ms:
                    # Still unanswered when the proxy is stopped.
                    self.client.request("GET", path)
                else:
                    self.request("GET", path)
            time.sleep(wait)
            self.stop_proxy()
            if not os.path.exists(summary):
                return ""
            with open(summary) as file:
                return file.read()

    def test_notes_per_room_requests_still_arriving_when_stopped(self):
        for suffix, name in (("/messages", "/messages"), ("/members", "/members"),
                             ("/state/m.room.encryption/", "/state/m.room.encryption")):
            with self.subTest(name=name):
                notes = self.notes_after(ROOM + suffix)
                self.assertIn(f"first login: {name} requests were still arriving", notes)
                self.assertIn("WATCH_SECONDS", notes)

    def test_notes_a_per_room_request_still_unanswered_when_stopped(self):
        notes = self.notes_after(ROOM + "/messages", settled="0", delay_ms=30000, wait=0.5)
        self.assertIn("/messages requests were still arriving", notes)

    def test_notes_nothing_once_the_per_room_requests_have_stopped(self):
        self.assertEqual(self.notes_after(ROOM + "/messages", settled="0.2", wait=0.4), "")

    def test_notes_nothing_for_requests_that_are_not_per_room(self):
        self.assertEqual(self.notes_after("/_matrix/client/v3/sync"), "")


class SwitchCheck(unittest.TestCase):
    """Whether the counts show that each switch did what it says."""

    OFF = {
        "/messages 200": 30,
        "/state/m.room.encryption 404": 26,
        "/members 200": 3,
    }
    ON = {"refused /state/m.room.encryption 403": 26, "sliding sync 200": 5}
    SWITCHES = [
        "MANDELBROT_MEASURE_NO_PRELOAD",
        "MANDELBROT_MEASURE_NO_ENCRYPTION_REQUEST",
        "MANDELBROT_MEASURE_NO_MEMBERS_REQUEST",
    ]

    def check(self, first, restart, env, rooms=30):
        with tempfile.TemporaryDirectory() as directory:
            paths = []
            for name, counts in (("first", first), ("restart", restart)):
                paths.append(os.path.join(directory, name))
                with open(paths[-1], "w") as file:
                    json.dump(counts, file)
            summary = os.path.join(directory, "summary.md")
            with open(summary, "w") as file:
                file.write("counts\n")
            result = subprocess.run(
                [sys.executable, COUNTER, "--rooms", str(rooms), "--summary", summary,
                 "--check", *paths],
                env=env,
                capture_output=True,
                text=True,
            )
            with open(summary) as file:
                result.summary = file.read()
            return result

    def test_passes_when_every_switch_did_what_it_says(self):
        all_on = dict.fromkeys(self.SWITCHES, "1")
        self.assertEqual(self.check(self.ON, self.ON, all_on).returncode, 0)
        all_off = dict.fromkeys(self.SWITCHES, "0")
        self.assertEqual(self.check(self.OFF, {}, all_off).returncode, 0)

    def test_fails_when_a_switched_off_kind_is_still_counted_in_either_phase(self):
        for switch, key in zip(self.SWITCHES, self.OFF):
            env = dict.fromkeys(self.SWITCHES, "1")
            for phases in (({**self.ON, key: 1}, self.ON), (self.ON, {**self.ON, key: 1})):
                with self.subTest(switch=switch, phases=phases):
                    result = self.check(*phases, env)
                    self.assertEqual(result.returncode, 1)
                    self.assertIn(switch, result.stdout)

    def test_fails_when_the_first_login_counts_none_of_a_kind_left_on(self):
        for switch, key in zip(self.SWITCHES, self.OFF):
            if "encryption" in key:
                continue
            first = {k: v for k, v in self.OFF.items() if k != key}
            with self.subTest(switch=switch):
                result = self.check(first, self.OFF, {})
                self.assertEqual(result.returncode, 1)
                self.assertIn(switch, result.stdout)

    def test_only_notes_a_first_login_without_an_encryption_state_request(self):
        # The SDK asks only while sync has not yet told it the state.
        first = {k: v for k, v in self.OFF.items() if "encryption" not in k}
        result = self.check(first, self.OFF, {})
        self.assertEqual((result.returncode, result.stdout), (0, ""))
        self.assertTrue(result.summary.startswith("counts\n"), result.summary)
        self.assertIn("no /state/m.room.encryption", result.summary)
        self.assertIn("shows nothing at this size", result.summary)

    def test_notes_nothing_when_the_counts_can_be_compared(self):
        all_on = dict.fromkeys(self.SWITCHES, "1")
        for first, env in ((self.OFF, {}), (self.ON, all_on)):
            with self.subTest(env=env):
                self.assertEqual(self.check(first, first, env).summary, "counts\n")

    def test_expects_no_kind_of_an_account_too_small_for_a_direct_chat(self):
        self.assertEqual(self.check({}, {}, {}, rooms=5).returncode, 0)


if __name__ == "__main__":
    unittest.main()
