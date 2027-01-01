"""The proxy that counts Mandelbrot's requests to its homeserver (#3505)."""

import http.client
import json
import os
import signal
import statistics
import subprocess
import sys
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

    do_POST = do_GET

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

    def start_proxy(self, upstream_port, delay_ms):
        self.proxy = subprocess.Popen(
            [sys.executable, COUNTER, "--listen", "127.0.0.1:0",
             "--upstream", "127.0.0.1:%d" % upstream_port, "--delay-ms", str(delay_ms)],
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


if __name__ == "__main__":
    unittest.main()
