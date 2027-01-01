"""The proxy that counts Mandelbrot's requests to its homeserver (#3505)."""

import http.client
import json
import os
import signal
import subprocess
import sys
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
COUNTER = os.path.join(REPO_ROOT, "mandelbrot", "tests", "e2e", "request_counter.py")

ROOM = "/_matrix/client/v3/rooms/%21a%3Ax"
LOGIN = "/_matrix/client/v3/login"


class Homeserver(BaseHTTPRequestHandler):
    def do_GET(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if self.path == LOGIN:
            body = json.dumps({"user_id": "@a:x", "well_known": {}}).encode()
        self.send_response(404 if "m.room.encryption" in self.path else 200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_POST = do_GET

    def log_message(self, *args):
        pass


class RequestCounter(unittest.TestCase):
    def test_counts_requests_by_kind_and_status(self):
        server = ThreadingHTTPServer(("127.0.0.1", 0), Homeserver)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)

        proxy = subprocess.Popen(
            [sys.executable, COUNTER, "--listen", "127.0.0.1:0",
             "--upstream", "127.0.0.1:%d" % server.server_port, "--delay-ms", "1"],
            stdout=subprocess.PIPE,
            text=True,
        )
        self.addCleanup(proxy.stdout.close)
        self.addCleanup(proxy.kill)
        port = int(proxy.stdout.readline().rsplit(":", 1)[1])

        client = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        self.addCleanup(client.close)

        def request(method, path, body=None):
            client.request(method, path, body)
            response = client.getresponse()
            return response.status, response.read()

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

        proxy.send_signal(signal.SIGTERM)
        report = json.loads(proxy.stdout.read())
        self.assertEqual(proxy.wait(timeout=10), 0)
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


if __name__ == "__main__":
    unittest.main()
