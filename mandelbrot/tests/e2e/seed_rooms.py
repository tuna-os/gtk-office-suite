#!/usr/bin/env python3
"""Seed an account with many rooms, for run-gui-request-count.sh (#3505).

About a tenth of the rooms are two-person direct chats listed in `m.direct`,
a few are encrypted, the rest are unencrypted. The rate limits of the users
that seed are lifted through Synapse's admin API while they do, and restored
afterwards, so that the app meets the same limits as in the other tests. The
newest room, on top of the room list, is named READY_ROOM. For a throw-away
test server only: the shared secret and the password are the harness's.
"""

import argparse
import concurrent.futures
import hashlib
import hmac
import json
import urllib.error
import urllib.parse
import urllib.request

PASSWORD = "testpassword"
READY_ROOM = "ready room"
ENCRYPTED_ROOMS = 3
PEERS = 10
WORKERS = 4


def plan(rooms):
    """The kinds of the rooms to create, the ready room not included."""
    others = max(rooms - 1, 0)
    direct = min(rooms // 10, others)
    encrypted = min(ENCRYPTED_ROOMS, others - direct)
    plain = others - direct - encrypted
    return ["direct"] * direct + ["encrypted"] * encrypted + ["plain"] * plain


class Homeserver:
    def __init__(self, url, secret):
        self.url = url
        self.secret = secret

    def call(self, method, path, token=None, body=None):
        headers = {"Content-Type": "application/json"}
        if token:
            headers["Authorization"] = f"Bearer {token}"
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(self.url + path, data, headers, method=method)
        try:
            with urllib.request.urlopen(request, timeout=120) as response:
                return json.load(response)
        except urllib.error.HTTPError as error:
            # Neither the path's query nor the headers: no token in a log.
            detail = error.read(300).decode(errors="replace")
            raise SystemExit(f"{method} {path}: {error.code} {detail}") from None

    def register(self, name, admin=False):
        """Register a user and return (user ID, access token)."""
        path = "/_synapse/admin/v1/register"
        nonce = self.call("GET", path)["nonce"]
        parts = [nonce, name, PASSWORD, "admin" if admin else "notadmin"]
        mac = hmac.new(self.secret.encode(), "\0".join(parts).encode(), hashlib.sha1)
        reply = self.call(
            "POST",
            path,
            body={
                "nonce": nonce,
                "username": name,
                "password": PASSWORD,
                "admin": admin,
                "mac": mac.hexdigest(),
            },
        )
        return reply["user_id"], reply["access_token"]


def override_path(user_id):
    return f"/_synapse/admin/v1/users/{urllib.parse.quote(user_id)}/override_ratelimit"


def seed(server, user, rooms):
    _, admin = server.register(f"{user}-admin", admin=True)
    user_id, token = server.register(user)
    peers = [server.register(f"{user}-peer{n}") for n in range(min(PEERS, rooms // 10))]
    seeding = [user_id, *(peer_id for peer_id, _ in peers)]
    for seeder in seeding:
        server.call(
            "POST",
            override_path(seeder),
            admin,
            {"messages_per_second": 0, "burst_count": 0},
        )

    def create(numbered):
        number, kind = numbered
        body = {"preset": "private_chat", "name": f"room {number}"}
        peer = None
        if kind == "direct":
            peer_id, peer_token = peer = peers[number % len(peers)]
            body = {"preset": "trusted_private_chat", "is_direct": True, "invite": [peer_id]}
        elif kind == "encrypted":
            body["initial_state"] = [
                {
                    "type": "m.room.encryption",
                    "state_key": "",
                    "content": {"algorithm": "m.megolm.v1.aes-sha2"},
                }
            ]
        room_id = server.call("POST", "/_matrix/client/v3/createRoom", token, body)["room_id"]
        if peer:
            server.call(
                "POST", f"/_matrix/client/v3/join/{urllib.parse.quote(room_id)}", peer_token, {}
            )
        return (peer[0] if peer else None), room_id

    direct_rooms = {}
    kinds = plan(rooms)
    with concurrent.futures.ThreadPoolExecutor(WORKERS) as pool:
        for done, (peer_id, room_id) in enumerate(pool.map(create, enumerate(kinds)), 1):
            if peer_id:
                direct_rooms.setdefault(peer_id, []).append(room_id)
            if done % 200 == 0:
                print(f"seeded {done} of {len(kinds)} rooms", flush=True)
    server.call(
        "PUT",
        f"/_matrix/client/v3/user/{urllib.parse.quote(user_id)}/account_data/m.direct",
        token,
        direct_rooms,
    )
    server.call(
        "POST",
        "/_matrix/client/v3/createRoom",
        token,
        {"preset": "private_chat", "name": READY_ROOM},
    )
    for seeder in seeding:
        server.call("DELETE", override_path(seeder), admin)
    print(
        f"seeded {len(kinds) + 1} rooms: {kinds.count('direct')} direct, "
        f"{kinds.count('encrypted')} encrypted",
        flush=True,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--homeserver", default="http://127.0.0.1:8008")
    parser.add_argument("--secret", required=True, help="registration_shared_secret")
    parser.add_argument("--user", required=True, help="localpart of the app's user")
    parser.add_argument("--rooms", type=int, required=True)
    args = parser.parse_args()
    seed(Homeserver(args.homeserver, args.secret), args.user, args.rooms)


if __name__ == "__main__":
    main()
