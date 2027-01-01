#!/usr/bin/env python3
"""A proxy in front of the homeserver that counts the app's requests (#3505).

Log in with the proxy's address as the homeserver URL. On Ctrl-C or SIGTERM it
prints, as JSON, the number of requests by kind and response status. Requests
still unanswered at that point are not counted. If the homeserver cannot be
reached or drops a request, the app gets a 502, which is counted. Paths, headers
and tokens are not printed. For measurements on a test account only.

With --refuse-encryption-state, requests for a room's encryption state are
answered here with a 403, at once, and counted as "refused". With --summary, a
kind of per-room request that is still arriving when the proxy is stopped is
noted in that file: the app was cut off before it was done. With --check it
does not proxy: it reads the counts of the two phases of
run-gui-request-count.sh and fails if they contradict the MANDELBROT_MEASURE_*
switches set in the environment. With --summary it appends to that file
which switch these counts can show nothing about.
"""

import argparse
import collections
import http.client
import json
import os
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

# The app asks for this only while sync has not yet told the SDK the state, so
# even with its switch off there may be no such request.
ENCRYPTION_STATE = "/state/m.room.encryption"
# The kind of request each switch of the app is to remove.
SWITCHES = {
    "MANDELBROT_MEASURE_NO_PRELOAD": "/messages",
    "MANDELBROT_MEASURE_NO_ENCRYPTION_REQUEST": ENCRYPTION_STATE,
    "MANDELBROT_MEASURE_NO_MEMBERS_REQUEST": "/members",
}
# The requests the app makes once per room, one room after another. Preloads
# are 400 ms apart, so a gap of SETTLED_SECONDS means they are over.
PER_ROOM = ("/messages", "/members", ENCRYPTION_STATE)
SETTLED_SECONDS = 10
# seed_rooms.py makes a tenth of the rooms direct chats, and only those have
# their members requested.
MIN_ROOMS_FOR_EVERY_KIND = 10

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


def count(counts, name):
    """The requests of one kind that reached the homeserver."""
    return sum(n for key, n in counts.items() if key.startswith(name))


def switch_problems(first, restart, env, rooms):
    """How the counts contradict the switches.

    A kind that is switched off must not be counted at all: the script opens no
    room, so nothing else asks for it. A kind left on must be counted at first
    login, or a zero with the switch on would show nothing. Not the encryption
    state, whose count depends on timing (see switch_notes).
    """
    problems = []
    for switch, name in SWITCHES.items():
        if env.get(switch) == "1":
            for phase, counts in (("first login", first), ("restart", restart)):
                if found := count(counts, name):
                    problems.append(f"{switch}=1, but {phase} counted {found} {name}")
        elif (
            name != ENCRYPTION_STATE
            and rooms >= MIN_ROOMS_FOR_EVERY_KIND
            and not count(first, name)
        ):
            problems.append(f"{switch} is off, but first login counted no {name}")
    return problems


def switch_notes(first, env):
    """Which switch the counts can show nothing about, for the summary."""
    switch = "MANDELBROT_MEASURE_NO_ENCRYPTION_REQUEST"
    if env.get(switch) == "1" or count(first, ENCRYPTION_STATE):
        return []
    return [
        f"{switch} is off, but first login counted no {ENCRYPTION_STATE}: "
        "a leg with it on shows nothing at this size."
    ]


def late_notes(last, unanswered, now, settled, label):
    """Which per-room requests were still arriving at `now`, for the summary.

    `last` has the time each kind last arrived, `unanswered` how many of each
    still wait for their answer.
    """
    return [
        f"{label}: {name} requests were still arriving when the watch ended (the last one "
        f"{now - last[name]:.0f} s before), so its counts and CPU time are incomplete. "
        "Use a longer WATCH_SECONDS."
        for name in PER_ROOM
        if name in last and (unanswered[name] > 0 or now - last[name] < settled)
    ]


def append_notes(path, notes):
    if path and notes:
        with open(path, "a") as file:
            file.write("".join(f"\n{note}\n" for note in notes))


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
        with server.lock:
            server.last[kind(self.path)] = time.monotonic()
            server.unanswered[kind(self.path)] += 1
        if (
            server.refuse_encryption_state
            and self.command == "GET"
            and kind(self.path) == "/state/m.room.encryption"
        ):
            # No latency: this stands for a request that is not made. Not a
            # 404, which the SDK would store as "not encrypted".
            refusal = {"errcode": "M_FORBIDDEN", "error": "refused by request_counter.py"}
            self.answer(f"refused {kind(self.path)}", 403, [], json.dumps(refusal).encode())
            return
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

        self.answer(kind(self.path), status, response_headers, data)

    def answer(self, counted_as, status, response_headers, data):
        with self.server.lock:
            self.server.counts[f"{counted_as} {status}"] += 1
            self.server.unanswered[kind(self.path)] -= 1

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
    parser.add_argument("--refuse-encryption-state", action="store_true")
    parser.add_argument("--check", nargs=2, metavar=("FIRST", "RESTART"), help="counts files")
    parser.add_argument("--rooms", type=int, default=0, help="rooms seeded, for --check")
    parser.add_argument("--summary", metavar="FILE", help="gets the notes")
    parser.add_argument("--label", default="this run", help="names the run in a note")
    parser.add_argument("--settled-seconds", type=float, default=SETTLED_SECONDS)
    args = parser.parse_args()

    if args.check:
        counts = []
        for path in args.check:
            with open(path) as file:
                counts.append(json.load(file))
        append_notes(args.summary, switch_notes(counts[0], os.environ))
        problems = switch_problems(*counts, os.environ, args.rooms)
        print("\n".join(problems), end="\n" if problems else "")
        sys.exit(1 if problems else 0)

    server = Server(args.listen, Proxy)
    server.upstream = args.upstream
    server.delay = args.delay_ms / 1000
    server.refuse_encryption_state = args.refuse_encryption_state
    server.counts = collections.Counter()
    server.lock = threading.Lock()
    server.last = {}
    server.unanswered = collections.Counter()

    signal.signal(signal.SIGTERM, stop)
    print("listening on %s:%d" % server.server_address, flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        with server.lock:
            notes = late_notes(
                server.last,
                server.unanswered,
                time.monotonic(),
                args.settled_seconds,
                args.label,
            )
            append_notes(args.summary, notes)
            print(json.dumps(server.counts, indent=2, sort_keys=True), flush=True)


if __name__ == "__main__":
    main()
