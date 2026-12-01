"""Stands in for random.mau.fi's display_and_wait rendezvous.

The dummy bridge long-polls POST /daw_wait/<code> and treats the JSON body
of the reply as the login form to submit. Answer after a short delay so the
client's `wait_step` really has to wait.
"""

import http.server
import json
import time


class Handler(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        if not self.path.startswith("/daw_wait/"):
            self.send_error(404)
            return
        time.sleep(2)
        body = json.dumps({"username": "dawuser", "password": "hunter2"}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"ok")


http.server.ThreadingHTTPServer(("0.0.0.0", 8080), Handler).serve_forever()
