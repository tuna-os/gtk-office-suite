#!/usr/bin/env python3
"""A proxy in front of the homeserver that counts the app's requests (#3505).

Log in with the proxy's address as the homeserver URL. On Ctrl-C or SIGTERM it
prints, as JSON, the number of requests by kind and response status. Requests
still unanswered at that point are not counted. If the homeserver cannot be
reached or drops a request, the app gets a 502, which is counted. Paths, headers
and tokens are not printed. For measurements on a test account only.
"""

import argparse
import collections
import http.client
import json
import re
import signal
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

KINDS = {
    "/messages": r"/rooms/[^/]+/messages$",
    "/members": r"/rooms/[^/]+/members$",
    "/state/m.room.encryption": r"/rooms/[^/]+/state/m\.room\.encryption/?$",
    "/profile": r"/profile/[^/]+$",
    "sliding sync": r"/org\.matrix\.simplified_msc3575/sync$",
    "sync": r"/client/(r0|v3)/sync$",
}

# Headers that belong to one connection, and those this proxy sets itself.
SKIPPED_HEADERS = {
    "connection",
    "keep-alive",
    "transfer-encoding",
    "content-length",
    "accept-encoding",
}


def kind(path):
    path = path.split("?", 1)[0]
    return next((name for name, regex in KINDS.items() if re.search(regex, path)), "other")


def without_well_known(data):
    """The login response without `well_known`, or as it is if it has none."""
    try:
        login = json.loads(data)
    except ValueError:
        return data
    if not isinstance(login, dict) or login.pop("well_known", None) is None:
        return data
    return json.dumps(login).encode()


class Proxy(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    # Otherwise the body waits for the client's delayed ACK of the headers,
    # which adds about 40 ms to a request on a reused connection.
    disable_nagle_algorithm = True

    def forward(self):
        server = self.server
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        time.sleep(server.delay)

        headers = {k: v for k, v in self.headers.items() if k.lower() not in SKIPPED_HEADERS}
        # So that a login response can be read below.
        headers["Accept-Encoding"] = "identity"
        upstream = http.client.HTTPConnection(*server.upstream)
        try:
            upstream.request(self.command, self.path, body or None, headers)
            response = upstream.getresponse()
            status, response_headers = response.status, response.getheaders()
            data = response.read()
        except (OSError, http.client.HTTPException) as error:
            print(f"homeserver request failed: {type(error).__name__}", file=sys.stderr, flush=True)
            status, response_headers, data = 502, [], b""
        finally:
            upstream.close()

        with server.lock:
            server.counts[f"{kind(self.path)} {status}"] += 1

        # The login response can name the homeserver's public address, which
        # the client would then use instead of this proxy.
        if self.command == "POST" and self.path.split("?")[0].endswith("/login") and status == 200:
            data = without_well_known(data)

        self.send_response_only(status)
        for key, value in response_headers:
            if key.lower() not in SKIPPED_HEADERS:
                self.send_header(key, value)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    do_GET = do_POST = do_PUT = do_DELETE = do_OPTIONS = forward

    def log_message(self, *args):
        pass


class Server(ThreadingHTTPServer):
    request_queue_size = 128

    def handle_error(self, request, client_address):
        error = sys.exc_info()[1]
        # The app drops long polls as it likes. Only the type of any other
        # error is printed, as its message can quote a header or a path.
        if not isinstance(error, ConnectionError):
            print(f"request failed: {type(error).__name__}", file=sys.stderr, flush=True)


def address(text):
    host, port = text.rsplit(":", 1)
    return host, int(port)


def stop(*_):
    raise KeyboardInterrupt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--listen", type=address, default="127.0.0.1:8009", metavar="HOST:PORT")
    parser.add_argument("--upstream", type=address, default="127.0.0.1:8008", metavar="HOST:PORT")
    parser.add_argument("--delay-ms", type=int, default=0, help="latency added to each request")
    args = parser.parse_args()

    server = Server(args.listen, Proxy)
    server.upstream = args.upstream
    server.delay = args.delay_ms / 1000
    server.counts = collections.Counter()
    server.lock = threading.Lock()

    signal.signal(signal.SIGTERM, stop)
    print("listening on %s:%d" % server.server_address, flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        with server.lock:
            print(json.dumps(server.counts, indent=2, sort_keys=True), flush=True)


if __name__ == "__main__":
    main()
