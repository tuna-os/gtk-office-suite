# MatrixRTC conformance report

Results of running Mandelbrot's native MatrixRTC implementation against a live
stack and against Element Call. Re-run with `run-interop.sh` (client ↔ client)
and `run-interop-ec.sh <scenario> <mode>` (client ↔ Element Call).

Last run: 2026-07-24, against Element Call **v0.22.0** (`ae7ede32`, built
2026-07-20, `ghcr.io/element-hq/element-call:latest`) on synapse + livekit +
lk-jwt-service.

## Summary

Mandelbrot's signalling interoperates with deployed Element Call. Encrypted
media works in both directions when Element Call joins within about 10 seconds
of us; when it joins later, it cannot decrypt our media. See
[Media E2EE: key derivation](#media-e2ee-key-derivation) and
[Our sender stays on key index 0](#our-sender-stays-on-key-index-0).
Membership events are shape-identical, both clients read each other's memberships, calls connect in
both directions, and crash cleanup works across implementations. The future
MSC4354 sticky-event mode is also unsupported, which is a known deferred item,
not a regression.

Re-run on 2026-12-22 with the `livekit` crate 0.15.0, on natively started
Synapse 1.167.1, livekit-server v1.10.1 and lk-jwt-service 0.4.4:
`us-first default` in an encrypted room against Element Call v0.22.0 passed 7/7,
and `ec-first default` against v0.30.2 passed 8/8. These scenarios check
signalling and track subscription, not decrypted media.

## The state-key format question — resolved

Element Call v0.22.0 writes the **same device-keyed slot format we emit**:

```text
type      org.matrix.msc3401.call.member
state_key _{user_id}_{device_id}_m.call
```

The historical user-keyed format (`@user:server` with a `memberships[]` array)
could not be produced at all: even with `matrix_rtc_mode: "legacy"` _and_
`feature_use_device_session_member_events: false` (config verified as served),
EC still wrote the device-keyed key. It is not reachable by configuration in
this release.

**Conclusion:** keep emitting `m.call.member` with `SessionMembershipData` and
the device-keyed state key. Reading that format alone is sufficient for
deployed Element Call today.

## Scenario matrix

| Element Call config | EC writes | we read EC | EC reads us | result |
|---|---|---|---|---|
| default, EC joins first | device-keyed, focus `multi_sfu` | yes | yes | 8/8 pass |
| default, we join first | same | yes | yes | 7/7 pass |
| default, encrypted room, we join first | same | yes | yes | 7/7 pass |
| `legacy` + device-events off | device-keyed, focus `oldest_membership` | yes | yes | 8/8 pass |
| `matrix_2_0` | sticky timeline `org.matrix.msc4143.rtc.member` | **no** | yes | 2 fail / 6 pass |

Delayed-leave (MSC4140) interop passed in every mode: `kill -9` on our client
removed our tile from Element Call within 7–10 s; rejoining restored it; a
graceful SIGINT removed it immediately.

## Wire-level differences

Identical between implementations: `application`, `call_id`, `device_id`,
`foci_preferred[]` (type, alias, service URL), `membershipID`, `scope`, and the
absence of `created_ts`. `expires` differs only by configuration (ours 4 h,
EC's 50 h).

**One content-level divergence:** `focus_active.focus_selection`. We always
send `oldest_membership`; EC's default mode sends `multi_sfu` (its legacy mode
sends `oldest_membership`, matching us). This was harmless in every run —
consider aligning per mode.

## Media E2EE: not proven by this harness (harness limitation)

Our client logged `MissingKey` for every Element Call track, in every config
including an encrypted room. The cause was established directly rather than
inferred: Element Call made **zero `/sendToDevice/` calls**, because
`/keys/query` showed our harness client had published **no device keys** —
the `join_call` example is a bare HTTP client with no Olm stack, so EC found no
Olm-capable device and skipped key distribution entirely. The failure is
upstream of any decryption logic.

Element Call's actual requirement is only that a peer device has published
device keys; no verification or cross-signing step was reached. The Mandelbrot
app satisfies this — matrix-sdk publishes device keys and
`src/session/call/client_api.rs` sends keys with
`encrypt_and_send_raw_to_device(..., CollectStrategy::AllDevices)`. The next
section measures that path.

Element Call rendered our participant correctly (padlock, participant count 2,
audio-only avatar tile — correct, as we publish a silent microphone and no
camera).

## Media E2EE: key derivation

Measured on 2026-12-22 against Element Call v0.30.2 in its default mode, in an
encrypted room, with `livekit` 0.15.0. A temporary client (not in the
repository) joined with this crate, matrix-sdk and the app's own
`client_api.rs`, so the media keys went over Olm. It published a 440 Hz tone and
a green picture; Chromium published its fake microphone and camera. It did not
use the app's UI or its capture and playback code.

| Frame key derivation on our side | Audible audio frames from EC | Video frames from EC | EC plays our tone and video |
|---|---|---|---|
| PBKDF2, as `LivekitCallConnection::connect` did then | 0 | 0 | no |
| HKDF, changed in a copy of the crate | 559 | 1321 | yes |

Keys arrived Olm-encrypted in both runs. With PBKDF2, every frame then failed
with `Failed to perform AES-GCM operation`. PBKDF2 is the default of LiveKit's
`KeyProviderOptions`, in 0.13 as well as 0.15, so the `livekit` update did not
cause this. `LivekitCallConnection::connect` now selects HKDF, and a ring of 256
keys instead of 16. Mandelbrot versions that still use PBKDF2 cannot exchange
media with newer ones.

Repeated on 2026-12-23 with that code unmodified, against Element Call v0.30.2
in its default mode in Chromium 139.0.7258.5, on natively started Synapse
1.167.1, livekit-server v1.10.1 and lk-jwt-service 0.4.4, with `livekit` 0.15.0.
A temporary client of the same kind published a 440 Hz tone and a green picture,
and again did not use the app's UI or its capture and playback code. Element
Call joined about 5 seconds after us. A third user then joined and left the call
20 times, so that both sides kept handing out new keys:

| Direction | Audio | Video |
|---|---|---|
| Element Call to us, whole call | 1319 audible frames of 14216 | 2772 frames |
| Element Call to us, its keys at index 16 to 21 | 500 audible frames of 5300 | 1002 frames |
| Us to Element Call, whole call | 6445048 samples, not silent | 2060 frames |

Chromium's fake microphone only beeps now and then, so most of its frames are
silent. The figures of Element Call are WebRTC statistics of its page: samples
received without the concealed ones, and decoded frames. Its page showed our
green picture.

## Our sender stays on key index 0

The engine hands out a new key when someone joins more than 10 seconds after the
current key was made, or leaves. The new key reaches the key provider, but the
frame cryptors of our own tracks keep encrypting with index 0: neither this crate
nor `livekit` 0.15.0 calls `FrameCryptor::set_key_index`. In the call above, our
cryptors still reported index 0 after 20 rotations. Element Call kept decrypting
us because it had received key 0.

Measured on 2026-12-23 on the same stack, with Element Call joining 20 seconds
after us, so that it only received our key 1:

| Our sender | Video frames Element Call decoded | Audio samples it received |
|---|---|---|
| As in the repository, index 0 | 0 | 0 |
| Temporary client also calls `set_key_index` | 729 | 2328960 |

We decrypted Element Call in both runs. It also follows, though it was not
measured, that a participant who left still holds the key our media is encrypted
with.

## MSC4354 sticky events (`matrix_2_0`) — the real compatibility gap

In this mode EC sends a sticky **timeline** event instead of room state:

```text
PUT /rooms/{room}/send/org.matrix.msc4143.rtc.member/{txn}
    ?org.matrix.msc4140.delay=8000&org.matrix.msc4354.sticky_duration_ms=3600000
{"application":{"type":"m.call"}, "slot_id":"m.call#ROOM",
 "rtc_transports":[{"type":"livekit","livekit_service_url":"..."}],
 "member":{"device_id":"...","user_id":"...","id":"<uuid>"},
 "versions":[], "msc4354_sticky_key":"<uuid>"}
```

It fetches the SFU JWT from `/get_token` only (never `/sfu/get`) and uses
**hashed LiveKit identities**. EC still renders us (it reads legacy state for
back-compat) and we still reach the same SFU room and subscribe to its tracks,
but the hashed identity means our `{user}:{device}` key mapping would not match
even with keys present.

This — not the legacy user-keyed format — is the compatibility work that
matters next. The membership manager is already behind a trait so the sticky
variant can be added alongside.

## Open items

* In the `matrix_2_0` run our membership manager flapped `ProbablyLeft`
  true/false repeatedly. Most likely the 2 s local restart timeout under a
  loaded synapse, but worth confirming it is not a state-machine bug.
* Make our sender use the key index that the engine rotated to (see
  [above](#our-sender-stays-on-key-index-0)). This changes call encryption, so it
  needs a maintainer's decision.
* Repeat the encrypted call with the real app, including its UI and capture code.
* Consider matching `focus_selection` to the peer mode.
