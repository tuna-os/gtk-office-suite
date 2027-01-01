# MatrixRTC interop e2e tests

End-to-end conformance harness for the native MatrixRTC implementation in
[`matrixrtc/`](../../matrixrtc) (see the "MatrixRTC conformance testing"
section of `MANDELBROT.md`). It spins up a real homeserver + SFU stack and
proves, over the wire, that our client produces spec-conformant MatrixRTC
sessions (MSC4143 memberships, MSC4140 delayed leave, MSC4195 SFU auth,
`io.element.call.encryption_keys` key transport, E2EE media).

## Contents

| Path                    | Purpose                                                              |
| ----------------------- | -------------------------------------------------------------------- |
| `compose.yml`           | Minimal single-homeserver stack (synapse, nginx, livekit, lk-jwt)    |
| `compose-federated.yml` | Overlay adding a **second** homeserver, SFU and auth service, federated with the first — the topology element-call uses for its federation specs |
| `synapse/homeserver.yaml` | Synapse config: MSC4140 (`max_event_delay_duration`), MSC4222, MSC4354, open registration |
| `synapse/homeserver-federated.yaml`, `synapse/homeserver-othersite.yaml` | The two sites of the federated stack (mutual `trusted_key_servers`, `federation_verify_certificates: false`) |
| `livekit/livekit.yaml`, `livekit/livekit-othersite.yaml` | LiveKit SFU configs (host networking, dev key `devkey:secret`); site 2 uses ports 17880/17881 and UDP 50300-50400 |
| `nginx/nginx.conf`      | TLS at `synapse.m.localhost` (needed by lk-jwt federation OpenID check) + plain-http client access on host port 8008 |
| `nginx/nginx-federated.conf` | Same, for both sites; site 2 is reachable on host port 18008 (http) and shares host port 8448 (https) routed by SNI |
| `tls/`                  | Self-signed `*.m.localhost` dev certificates, copied verbatim from element-call's `backend/` (TESTING ONLY) |
| `harness-lib.sh`        | Shared helpers (stack lifecycle, registration, PASS/FAIL recording) for the scripts below |
| `run-interop.sh`        | TEST 1: two native clients in the same call, full assertion suite    |
| `run-interop-ec.sh`     | TEST 2: our client ↔ a real Element Call in a browser (manual)       |
| `run-resilience.sh`     | TEST 3: EC's `sfu-reconnect-bug.spec.ts` + `reconnect.spec.ts` + SFU restart |
| `run-restricted-sfu.sh` | TEST 4: EC's `restricted-sfu.spec.ts` — JWT-vs-membership ordering, SFU auth unavailable |
| `run-huddle.sh`         | TEST 5: EC's `widget/huddle-call.test.ts` — a five-participant call  |
| `run-federation.sh`     | TEST 6: EC's `widget/federation-oldest-membership-bug.spec.ts` and `widget/federated-call.test.ts`, across two homeservers |
| `run-gui-call.sh`       | Real Flatpak app in a call, driven through AT-SPI and checked by a native bot |
| `run-gui-call-e2ee.sh`  | Two instances of the real Flatpak app in one encrypted call: each must decrypt the other's media, with keys sent over Olm |
| `run-gui-handoff.sh`    | Real Flatpak app, `open-room` and `share-file` called with `gapplication` the way the other suite apps do |
| `run-gui-url-preview.sh` | Real Flatpak app: a message with a link in an unencrypted room shows the preview made by synapse |
| `run-gui-background-notification.sh` | Real Flatpak app with its window closed (run in background): one notification per message sent to a DM and a group mention, and the target opens the room |
| `run-gui-unifiedpush.sh` | Real Flatpak app and KUnifiedPush's distributor: a message sent while the app is not running makes the distributor start it, with exactly one notification (needs the `kunifiedpush` package) |
| `run-gui-launcher-entry.sh` | Real Flatpak app and a listener on the session bus in the place of a dock: `urgent` while a call rings (declined, timed out) and `progress` while a file is sent (completed, failed) |
| `run-gui-open-file.sh`  | Real Flatpak app and a stub default app on the host: received office files and a script, from an unencrypted and an encrypted room, opened through the portal; the script warns first, and the decrypted copies are removed on quit |
| `upload_proxy.py`       | Proxy between the app and the homeserver for `run-gui-launcher-entry.sh`: slows uploads down, or cuts them |
| `request_counter.py`    | Proxy between the app and the homeserver that counts its requests by kind and status, and can add latency (see below) |
| `run-gui-request-count.sh`, `seed_rooms.py` | Real Flatpak app on an account with many rooms: its requests after login and after a restart (see below) |

The configs are adapted from element-call's `docker-compose-dev.yml` +
`backend/` dev fixtures, minimized to a single site.

## Architecture notes

* **Clients talk plain HTTP/WS**: our test client uses webpki roots
  (rustls), which cannot trust the self-signed dev CA, so synapse is
  reached at `http://127.0.0.1:8008` (nginx port 80), the JWT service at
  `http://127.0.0.1:6080` and the SFU at `ws://127.0.0.1:7880`. TLS exists
  _only_ inside the compose network because `lk-jwt-service` validates
  MSC4195 OpenID tokens via the Matrix federation API, which
  gomatrixserverlib only speaks over https (hence nginx +
  `LIVEKIT_INSECURE_SKIP_VERIFY_TLS`).

* **LiveKit runs with host networking** so its ICE candidates are
  reachable by clients on the same host. With rootless podman, container
  IPs are not routable from the host and the SFU would advertise
  unreachable candidates.

* Rootless podman works; no ports below 1024 are published.

* **Images are pinned by digest** in the two compose files, because CI runs
  them; Renovate proposes the updates, and a person merges them. Minor, patch
  and digest updates of these images have a group of their own, so that waiting
  for a person holds back no other update. For Renovate to read them,
  `ignorePaths` in the root `renovate.json` replaces the preset's
  `**/tests/**` with `tests/**`. `bridges/stack.sh` uses the synapse pin from
  `compose.yml` (set `SYNAPSE_IMAGE` to try another).

## Running

Prerequisites: `podman-compose` (or `docker compose`), `curl`, `jq`, and a
Rust toolchain able to build the `matrixrtc` crate with the `livekit`
feature (needs a C/C++ toolchain for libwebrtc; on a pkg-config-poor host
use a distrobox).

```sh
# Optionally prebuild the client:
(cd ../../matrixrtc && cargo build --features livekit --example join_call)

JOIN_CALL_BIN=../../target/debug/examples/join_call ./run-interop.sh
```

`KEEP_STACK=1` keeps the containers running afterwards for debugging.
Client and state logs land in `logs/<timestamp>/`.

The GUI call test takes a built Flatpak bundle and needs `mutter`, AT-SPI,
GNOME Keyring with the Secret portal, and PulseAudio on the host:

```sh
JOIN_CALL_BIN=... ./run-gui-call.sh /path/to/Mandelbrot.flatpak
JOIN_CALL_BIN=... ./run-gui-call-e2ee.sh /path/to/Mandelbrot.flatpak
```

The dock icon test needs the same, with PyGObject and without PulseAudio and
`join_call`. The suite's `mandelbrot.yml` workflow runs it on the bundle it
builds:

```sh
./run-gui-launcher-entry.sh /path/to/Mandelbrot.flatpak
```

The open-file test needs the same as the dock icon test, with `gio`
(`libglib2.0-bin`) and `shared-mime-info`. The same workflow runs it:

```sh
./run-gui-open-file.sh /path/to/Mandelbrot.flatpak
```

### What TEST 1 asserts

1. Both clients publish an `org.matrix.msc3401.call.member` state event
   whose content is well-formed `SessionMembershipData`:
   `application: "m.call"`, `call_id: ""`, a `device_id`,
   `focus_active: {type: livekit, focus_selection: oldest_membership}` and
   at least one `foci_preferred` entry with a `livekit_service_url`.

2. Each client sees the other's membership (via room state).

3. Each client receives the other's media encryption key (to-device
   `io.element.call.encryption_keys`; **unencrypted** in this harness —
   the example does not carry an Olm stack).

4. Each client subscribes to the other's audio track and receives
   _decrypted_ audio frames (the LiveKit frame cryptor drops frames it
   cannot decrypt, so frame delivery proves the E2EE key exchange).

5. `kill -9` on one client: the homeserver fires the MSC4140 delayed
   leave event and the membership content becomes `{}` within the delay
   window (8 s delay + 5 s keep-alive interval + slack).

6. SIGINT on the other client: graceful leave clears the membership
   immediately.

## CI

`.github/workflows/matrixrtc-e2e.yml` runs this suite nightly, on manual
dispatch, and on pull requests that touch what a call depends on (its
`paths:` filter: `Cargo.toml`, `Cargo.lock`, `matrixrtc/**`,
`src/session/call/**`, `src/session_view/call/**`, `tests/e2e/**`, the
Flatpak manifest, the workflow). With a warm cargo cache the whole job takes
about ten minutes. Every TEST step runs even when an earlier one failed, and
each script saves the stack's container logs (`containers.log`) into its
evidence bundle before tearing the stack down.

* it pulls ~1.5 GB of container images and builds libwebrtc (~10 min cold),
* it needs UDP 50100-50200 (and 50300-50400 for the federated stack) plus
  host networking for LiveKit,
* being path-filtered, it cannot be a required check, so the updates it covers
  never automerge: a person merges them once it is green (see the repository
  root's `renovate.json`).

A GitHub-hosted `ubuntu-latest` runner is sufficient: the job owns the VM's
network namespace, so host networking and arbitrary UDP ranges work, and
Docker is preinstalled so `docker compose` satisfies the compose-provider
probe. The evidence bundles in `logs/` are uploaded as an artifact.

The `Mandelbrot GUI call journey` job (`gui-call`) in the repository's
`.github/workflows/mandelbrot.yml` runs `run-gui-call.sh` and then
`run-gui-call-e2ee.sh` against the same local stack, on the app bundle that
workflow builds. It runs on pull requests that touch the call code,
`matrixrtc/`, `tests/e2e/`, `tests/gui/`, `Cargo.toml`, `Cargo.lock`, the
Flatpak manifest or the workflow, on pushes to `main` that touch Mandelbrot,
and on manual dispatch. It is not part of the `Mandelbrot gate` yet. Both
scripts register isolated test accounts. The first checks that the app joins,
publishes a media track, moves the call to its small window and back without
rejoining, and leaves through the UI; its bot has no Olm stack. The second
joins two instances of the app to a call in an encrypted room, and checks that
each one's frame cryptor reports `Ok` for the other's media, which takes the
Olm-encrypted key exchange and decrypted frames, and that both leave.

The one part that stays manual is `run-interop-ec.sh` (Element Call in a
headless Chromium): a further ~1 GB image plus Playwright browsers, and its
value is a conformance report rather than a gate.

### Running one script

```sh
JOIN_CALL_BIN=../../target/debug/examples/join_call ./run-resilience.sh
JOIN_CALL_BIN=... ./run-restricted-sfu.sh
JOIN_CALL_BIN=... ./run-huddle.sh 5
JOIN_CALL_BIN=... ./run-federation.sh remote-first   # needs compose-federated.yml
```

Each records `RESULT PASS|FAIL|INFO <name> <details>` lines and exits 1 if
any FAIL was recorded. `KEEP_STACK=1` keeps the containers up between runs,
which is much faster when running several scripts in a row.

Note the harness scripts poll; keep expensive commands out of poll loops
(`docker logs` on a busy container reads the whole log every call and will
overload a small host).

## Phase 2 (planned): Element Call interop

Join the _same_ call with a headless Element Call to prove interop with
the reference client, modeled on element-call's Playwright setup:

* add the `ghcr.io/element-hq/element-call` container (config pointing at
  `http://127.0.0.1:8008` + `livekit_service_url` `http://127.0.0.1:6080`;
  Chromium treats `localhost` as a secure context, so plain http/ws works),

* drive it with Playwright Chromium (`--use-fake-device-for-media-stream`),
  log in as bob, open the room call,

* assert mutual membership (state API), media both ways, and EC-side
  reception of _our_ keys. NOTE: Element Call sends its keys via
  **Olm-encrypted** to-device messages when the room is encrypted; the
  plain harness client can only interop in unencrypted rooms, and phase 2
  must verify which key-transport mode EC uses there (it may still refuse
  unencrypted transport — in that case the harness needs an Olm stack via
  matrix-sdk-crypto).

## Counting the app's requests

`request_counter.py` measures what the app sends after login and restart
([#3505](https://github.com/tuna-os/gtk-office-suite/issues/3505)). With the stack up:

```sh
./request_counter.py --delay-ms 50   # listens on 127.0.0.1:8009, forwards to :8008
```

Log in to a test account with `http://127.0.0.1:8009` as the homeserver URL (Auto-Discovery off).
When the app is quiet, press Ctrl-C to print the counts. For a restart, start the proxy again
before the app. It does not create rooms: the account must already have them.

`run-gui-request-count.sh` does all of that by itself: it seeds an account with `ROOMS` rooms
(about a tenth two-person direct chats, three encrypted), logs in through the proxy, watches for
`WATCH_SECONDS`, restarts the proxy and the app and watches again. It writes the counts, the time to
the first sync and the app's CPU time to its log directory. It needs the same as the hand-off test.
It opens no room. It fails if a kind of request that is switched off is still counted, or if
`/messages` or `/members`, left on, is not counted at first login (with 10 rooms or more). A first
login without an encryption-state request does not fail: the summary notes that a leg with that switch
shows nothing at this size.

```sh
ROOMS=2400 WATCH_SECONDS=1800 DELAY_MS=100 ./run-gui-request-count.sh /path/to/Mandelbrot.flatpak
```

The app preloads one room at a time, 400 ms apart, so make `WATCH_SECONDS` more than
`ROOMS × (0.4 s + DELAY_MS + the time of a request)` plus the login. A shorter watch cuts the first
login off: its counts and CPU time are too low, and the remaining requests land in the restart. The
summary notes a phase in which `/messages`, `/members` or encryption-state requests were still
arriving in the last 10 s, or were still unanswered. Do not compare such a leg.

For A/B runs, these variables, off unless `1`, remove one kind of request. They are for
measurements only:

| Variable | What the app no longer does |
| -------- | --------------------------- |
| `MANDELBROT_MEASURE_NO_PRELOAD` | preload room timelines in the background (opened rooms still load) |
| `MANDELBROT_MEASURE_NO_ENCRYPTION_REQUEST` | itself ask for a room's unknown encryption state (the SDK still does, see below) |
| `MANDELBROT_MEASURE_NO_MEMBERS_REQUEST` | request the members of direct chats (it uses those it knows) |

The SDK also asks for a room's encryption state when it builds the room's timeline, if the state is
still unknown, and has no option not to. Sliding sync makes the state known, for unencrypted rooms
too, once the batch that brought the room is saved. So only a timeline built (or a room the app
reads) before then leads to a request: the number depends on timing and batch size, not on one
request per room, and can be zero on a small account. Compare the legs with that in mind. So with
`MANDELBROT_MEASURE_NO_ENCRYPTION_REQUEST=1` the script also starts the proxy with
`--refuse-encryption-state`: it answers these requests itself, at once, with a 403, and counts them
as `refused`. Such a leg measures a homeserver that is never asked and adds no latency. It still
includes the app sending each request to the local proxy and handling the refusal. A refused room's
state stays unknown, and sending into it fails, until sync makes the state known. Without the proxy
option, the variable alone removes no request.

In CI, the `Mandelbrot request count smoke` job of `mandelbrot.yml` runs it with 30 rooms. For the
measurement, run that workflow by hand with `request_count_rooms` set (for example 2400).
