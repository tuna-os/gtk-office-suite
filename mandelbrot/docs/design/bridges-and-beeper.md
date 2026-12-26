# Spec: bridges and Beeper in Mandelbrot

Status: draft spec, 2026-12-01. Tracking: epic #2577; requirements R1–R20
below are issues #2578–#2597 in order.

## 1. Goal

Mandelbrot is a GNOME-native, fully featured Matrix client that is part of the
office suite. That stays the first goal. The second goal: make it a
first-class client for accounts full of **bridged chats** (WhatsApp, Signal,
Telegram, Instagram, Messenger, Google Messages, Discord, Slack, LinkedIn, IRC,
and so on), in all three setups:

| Setup | Homeserver | Bridges | What's special |
|---|---|---|---|
| **Self-hosted** | Synapse / continuwuity / … | mautrix bridges the user runs | Provisioning URL is per bridge and must be configured; shared-secret or Matrix-auth |
| **Beeper cloud** | `matrix.beeper.com` (hungryserv) | Beeper-run bridges | Login is Beeper's email-code flow; bridge list from `api.beeper.com/whoami` |
| **Beeper + self-hosted bridges** | `matrix.beeper.com` | User runs bridges registered with Beeper (`bbctl`) | Same as cloud, plus registration management |

Everything must fall back to plain Matrix: with no bridges, no UI described
here appears.

### Non-goals

* Running bridges inside Mandelbrot, or installing them on a server. (Phase 4
  helps _register_ a self-hosted bridge with Beeper; it does not run it.)
* `client_http` / `webauthn` / websocket login steps (bridges only send them
  to clients that advertise the capability; we don't, at first).
* Beeper's proprietary on-device bridges (iMessage via Mac, etc.).

## 2. Principles

* **P1. Standard first, vendor second.** Anything a self-hosted mautrix bridge
  exposes works on any homeserver. Beeper specifics layer on top.
* **P2. The bot chat always works.** Every bridge, mautrix or not, can be
  driven by talking to its bot. Native UI is an upgrade, never a replacement.
* **P3. No access-token sprawl.** The bridgev2 provisioning API accepts Matrix
  OpenID tokens (`Authorization: Bearer openid:<token>`, verified by the
  bridge over federation). Mandelbrot sends those. The access token goes only
  to the homeserver's own origin (same scheme, host and port), or to one bridge
  the user explicitly marked as trusted in its settings (#2586).
* **P4. Protocol logic is GTK-free.** Wire types and HTTP clients live in the
  `mandelbrot-bridges` crate (`bridges/`), like `matrixrtc/`: unit-tested on
  the host, no GTK, no matrix-sdk `Client`. The app injects the HTTP client
  (`matrix_sdk::reqwest`) and tokens.
* **P5. Don't promise what the network can't do.** If room features say the
  network drops edits, the edit action isn't offered.
* **P6. Play nice with Beeper.** Beeper runs the service Beeper accounts
  depend on. Mandelbrot says plainly that it is not made by Beeper, points
  Beeper users to Beeper's own apps and Beeper Plus for what only those have
  (Bridges page, sign-in page), doesn't recreate paid Beeper Plus features
  against Beeper's service, and doesn't work around account or bridge limits.

## 3. Protocol surface

### 3.1 In-room metadata (any bridge, read from sync)

| Event | Kind | Used for |
|---|---|---|
| `m.bridge`, `uk.half-shot.bridge` (MSC2346) | state | Network name and icon, bridge bot, remote chat, `com.beeper.room_type{,.v2}`, message-request and blocked flags |
| `com.beeper.room_features` | state | Network capabilities: formatting, files per msgtype/MIME with max size, reply, edit (+max age/count), delete, reaction (+count, allowed set), thread, poll, location, read receipts, typing, archive, mark unread, delete chat |
| `com.beeper.message_send_status` | message | Delivery of our own events: `SUCCESS` / `PENDING` / `FAIL_RETRIABLE` / `FAIL_PERMANENT` + reason, `delivered_to_users` |
| `com.beeper.disappearing_timer` | state + content | Disappearing messages (`after_read` / `after_send`, ms) |
| `com.beeper.per_message_profile` | content | Per-message name/avatar (relay mode, webhooks) |
| `com.beeper.linkpreviews` (MSC4095) | content | Bundled link previews |
| `com.beeper.delete_chat`, `.accept_message_request`, `.block_user` | message | Room actions forwarded to the network |
| `m.marked_unread`, `com.beeper.mute` | account data | Inbox state |
| `com.beeper.bridge.*` profile fields (MSC4133) | profile | Identify ghosts and bridge bots (`is_bridge_bot`, `network`, `identifiers`) |

MSS `error` / `internal_error` are for bug reports and must not be shown
(mautrix guidance); only `message` and our own text for `reason`.

### 3.2 bridgev2 provisioning API

Base: `<endpoint>/_matrix/provision/v3`, query `user_id=<mxid>` on every call.

| Call | Purpose |
|---|---|
| `GET whoami` | Network (name, icon, URL, id), login flows, bot, command prefix, management room, logins (id, name, remote profile, live `BridgeState`, space room) |
| `GET login/flows` | Flows (id, name, description) |
| `POST login/start/{flow}` (`?login_id=` to re-login) | Starts a process → first step |
| `POST login/step/{process}/{step}/{type}?txn_id=` | Submits a step. `user_input`/`cookies`: JSON map of field id → string; `display_and_wait`: empty (long poll) |
| `POST login/step/{process}/{step}/cancel` | Go back from a cancellable step |
| `POST login/cancel/{process}` | Abort |
| `POST logout/{login}` | Log out a login |
| `GET logins` | Login IDs |
| `GET contacts`, `POST search_users` | Contacts / search → `{id, name, avatar_url, identifiers, mxid, dm_room_mxid}` |
| `GET resolve_identifier/{id}`, `POST create_dm/{id}` | Phone number, username… → contact / DM room |
| `POST create_group/{type}` | Create a remote group |
| `GET capabilities` | Provisioning capabilities (group types, …) |

Steps: `user_input` (fields: username, password, phone_number, email,
2fa_code, token, url, domain, select, captcha_code; with name, description,
placeholder, default, pattern, optional, options, autofill domain;
attachments), `display_and_wait` (qr / emoji / code / nothing, `image_url`,
`can_cancel`), `cookies` (url, user_agent, initial_cookies, fields with sources
`cookie` / `local_storage` / `request_header` / `request_body` /
`redirect_url` / `special`, `extract_js`, `wait_for_url_pattern`), `complete`
(`user_login_id`).

v4 sends text as `{key,text,params}` objects; v3 as strings. We call v3
(every deployed bridgev2 has it) and parse both.

`BridgeState.state_event`: `CONNECTED`, `CONNECTING`, `BACKFILLING`,
`TRANSIENT_DISCONNECT`, `BAD_CREDENTIALS`, `LOGGED_OUT`, `UNKNOWN_ERROR`
(+ global `STARTING`, `UNCONFIGURED`, `RUNNING`, `BRIDGE_UNREACHABLE`), with
`user_action` `RELOGIN` / `RESTART` / `OPEN_NATIVE`.

Error codes worth special handling: `FI.MAU.BRIDGE.TOO_MANY_LOGINS`,
`FI.MAU.BRIDGE.LOGIN_LOST` (bridge restarted mid-login → restart flow),
`FI.MAU.BRIDGE.LOGIN_ALREADY_FINISHED`, `M_FORBIDDEN` "matrix auth is
disabled" (→ tell the user to set `provisioning.allow_matrix_auth: true` or
use bot mode).

### 3.3 Bot commands

Management room = DM with the bridge bot (`whoami.management_room` when
known). bridgev2 commands (`bridges/src/commands.rs`): `help`, `login [flow]`,
`relogin`, `logout <id>`, `list-logins`, `search <query>`, `start-chat <id>`,
`resolve-identifier`, `create-group`, `sync-portal`, `set-relay` /
`unset-relay`, `login-matrix` / `ping-matrix` / `logout-matrix` (double
puppet), `delete-portal`, `version`, `cancel`. Legacy bridges and non-mautrix bridges have their
own sets; the palette shows `help` output for those.

### 3.4 Beeper account API (`api.<domain>`, default `beeper.com`)

| Call | Auth | Purpose |
|---|---|---|
| `POST /user/login` `{}` | private-API bearer | → `{request, type[], expires}` |
| `POST /user/login/email` `{request, email}` | private-API bearer | Sends the code |
| `POST /user/login/response` `{request, response: code}` | private-API bearer | → `{token (JWT), whoami}`; 403 + `retries` on wrong code |
| Matrix `POST /login` `{type: "org.matrix.login.jwt", token}` on `matrix.<domain>` | — | Normal Matrix session |
| `GET /whoami` | Matrix access token | `user.bridges{name → {version, bridgeState, remoteState{login → BridgeState}}}`, `user.hungryserv`, `userInfo{username, email, supportRoomId, hungryUrl, isUserBridgeChangesLocked, …}` |
| `DELETE /bridge/{name}` | access token | Remove a self-hosted bridge |
| hungryserv `…/_matrix/asmux/mxauth/appservice/{user}/{bridge}` PUT/GET/DELETE | access token | Register / read / remove a self-hosted bridge appservice (`bbctl register`). PUT takes `{push, receive_ephemeral, self_hosted}`; POST `api.<domain>/bridgebox/{user}/bridge/{bridge}/bridge_state` with the AS token reports state |

**This is a private Beeper API.** Beeper's own open-source `bbctl` uses it
with the bearer `BEEPER-PRIVATE-API-PLEASE-DONT-USE`. Decision (2026-12-01):
use it, because it is the only way a Beeper account signs in from a
third-party client; label the login "unofficial"; keep it in one module
(`bridges/src/beeper.rs`) so a change on Beeper's side is contained.

## 4. Requirements

IDs are referenced by the epic's child issues.

### Phase 1: bridge awareness (any homeserver)

* **R1 crate.** `mandelbrot-bridges` with the wire types of §3, provisioning
  and Beeper clients, endpoint validation, and tests against mautrix-shaped
  fixtures and a local mock server. Built and tested in CI like `matrixrtc/`.
* **R2 room bridge info.** `Room` exposes `bridge-info` (§3.1, `m.bridge`
  preferred over `uk.half-shot.bridge`, updated from state). Sidebar rows
  show the network icon; room details has a "Bridge" group (network,
  remote chat, bot, receiver account, open external URL, message request /
  blocked state).
* **R3 network filters.** The room list can be filtered by network; bridge
  bot management rooms can be grouped under "Bridges" rather than mixed into
  DMs.
* **R4 room features.** When `com.beeper.room_features` is present, the
  composer and message menus hide or disable reply, edit (respecting max
  age/count), delete, react (and restrict the picker to `allowed_reactions`),
  thread, poll, location, attachments by type/MIME, and warn on file size or
  text length over limit. No event → no limits.
* **R5 delivery status.** Own messages show bridge delivery from MSS events:
  sending / delivered to `<network>` / failed with reason, plus retry for
  `FAIL_RETRIABLE`. Hidden in rooms without a bridge.
* **R6 bridged content.** Per-message profiles (sender name/avatar override,
  with the real sender in a tooltip), bundled link previews (no client fetch,
  respects encrypted images), Beeper action messages for calls.
* **R7 disappearing messages.** Room details show and (if allowed) set the
  timer; messages show a countdown icon.

### Phase 2: bridge management (self-hosted and Beeper)

* **R8 bridges page.** Account settings → Bridges: one row per bridge, found
  from (a) bridge bots in `m.bridge` events, (b) configured endpoints, (c)
  Beeper whoami. Each row: network icon/name, overall state, logins with
  per-login state and remote profile, actions (add login, re-login on
  `BAD_CREDENTIALS`/`RELOGIN`, log out, open bot chat, configure endpoint).
* **R9 endpoint config + auth.** Per-bridge provisioning URL in account data
  `org.tunaos.mandelbrot.bridges` (`{bridges: {<bot mxid>: {provisioning_url}}}`),
  validated (https or loopback, no credentials). Requests use a fresh OpenID
  token (`openid:` scheme), cached until expiry. The access token is sent only
  when the endpoint has the homeserver's exact origin, or when the user turned
  on "Send My Account Token" for that bridge (`access_token: true` in its
  account-data entry; off by default).
  Shared-secret auth is out of scope.
* **R10 login wizard.** AdwDialog + NavigationView: flow picker → steps.
  `user_input` → entry/password/combo rows with patterns, optional, defaults;
  `display_and_wait` → QR (local render from `data`, or `image_url` via the
  media path), emoji, code, with spinner, long-poll loop, and cancel;
  errors mapped per §3.2; `complete` → refresh the bridge row.
* **R11 cookie login.** WebKitGTK 6 sign-in window with an ephemeral
  `NetworkSession`, `initial_cookies` (secure unless the bridge sends
  `secure: false`; `http_only` as given), custom user agent (ignored with the
  `native` hint), and `init_js` at the start of every main-frame document.
  Values come from cookies, local storage, `extract_js`, request headers and
  redirect URLs. A `Cookie` request header is built from the session's own
  cookies for that URL when the request doesn't show it. `request_body` is
  not implemented yet: a required field with no other source is logged.
  The session data is destroyed afterwards. Adds `webkit6` to the build and
  manifests (it's in the GNOME runtime).
  * Every value must match its field's `pattern`, whatever its source. An
    invalid `pattern` or `request_url_regex` matches nothing; an invalid
    `wait_for_url_pattern` fails the login.
  * `extract_js` runs once per main-frame document, after it loaded. Its
    promise may stay pending: cookies, local storage (looked at every second)
    and URLs are still checked. With `js_required`, a script that fails ends
    the login with an error.
  * The window closes when all required fields are found and the page matches
    `wait_for_url_pattern`, if there is one. Without required fields, it also
    waits for `extract_js`.
  * A `hidden` step shows a spinner in the login dialog instead of the window,
    and fails after 60 seconds. Closing the dialog cancels it.
* **R12 start chats through bridges.** New-chat dialog gets a network picker;
  for a bridge it offers contacts, search, and resolve identifier (phone,
  username) → `create_dm`, and "new group" → `create_group`. Opens the
  resulting room.
* **R13 bot-command mode.** In a management room, a command palette above
  the composer with the known commands for the bridge, `help` on first open,
  and the bot's replies rendered normally. Used for bridges without a
  provisioning endpoint.
* **R14 e2e stack.** `tests/e2e/bridges/`: compose file with Synapse + a
  mautrix-go dummy bridge (`bridgev2` example connector) with
  `allow_matrix_auth`; a test drives the crate's client through whoami, a
  user_input login, a display_and_wait login, contacts and create_dm. Runs
  in CI.

### Phase 3: Beeper account

* **R15 Beeper sign-in.** Login page option "Sign in with Beeper
  (unofficial)": email → code → JWT → Matrix login. Shows remaining retries;
  handles expiry by restarting.
* **R16 Beeper bridges.** For sessions on a Beeper homeserver, the Bridges
  page uses `/whoami` for the bridge list and states (cloud and self-hosted),
  links the support room, and respects `isUserBridgeChangesLocked`. Find and
  document how a third-party client reaches Beeper bridges' provisioning
  (hungryserv-routed or bot-only); implement it or fall back to bot mode.
* **R17 inbox.** Archive (low priority + `com.beeper.inbox` semantics if
  present), mark unread, mute (`com.beeper.mute`), message requests
  (accept / block / delete), delete chat (`com.beeper.delete_chat`), each
  shown only when room features allow it.
* **R18 Beeper compatibility audit.** On a real Beeper account, check
  sliding sync, encryption/backup, key requests, media (authenticated media),
  receipts and typing, and file one issue per gap. The first pass and what it
  left unchecked are recorded in §8.

### Phase 4: self-hoster tools

* **R19 self-hosted bridge registration (Beeper).** `bbctl register`
  equivalent: pick bridge type and name, call hungryserv appservice
  registration (`push`, `receive_ephemeral` and `self_hosted`), report the
  bridge state with `bridgeType` (`RUNNING` for untyped/heisenbridge bridges,
  `STARTING` otherwise), show the registration/config values to copy; list,
  read and delete registrations.
* **R20 bridge admin helpers.** Bridge health (`version`, state timestamps,
  `list-logins`), relay mode (`set-relay`), double puppeting (`login-matrix`),
  via provisioning where possible, otherwise bot commands.

## 5. Security

* Provisioning URLs are user input: https or loopback only, no userinfo, no
  redirects followed with auth headers (reqwest client with redirects off).
* OpenID tokens only (P3). If a bridge only accepts the shared secret,
  bot mode.
* Cookie login runs third-party sites: ephemeral website data per login,
  no access to the app's network session, cookies passed only to the bridge
  that asked, and memory cleared afterwards.
* Beeper JWT and codes are never logged; the JWT is used once.
* MSS `error` / `internal_error` are never shown (may leak internals).
* What only a bridge can say in an event is believed only from the room's
  bridge: per-message profiles, call notices, unresolved and view-once media,
  transcripts, view-once updates, delivery statuses and
  `com.beeper.exclude_from_timeline`. Any member of a room can send these, so
  they count only in a room with bridge info, from a sender on the bridge
  bot's server (the bot and its ghosts), and on the user's own events. Bundled
  link previews are the sender's own (MSC4095) and stay.
* A room's bridge info is room state, so the room's admin can write it. Its
  word that a chat is one to one (`com.beeper.room_type`) stands in for
  `m.direct` only when the bot it names sent it and that bot is a managed
  bridge of the account (provisioning address set by the user, or listed by
  Beeper). Otherwise a room's admin could make the room the user's direct
  chat with another member (#2803).
* The Bridges page lists every bot that the bridge info of some room names,
  so a listed bridge can be anybody's account. A bot command that carries a
  secret (`login-matrix` with an access token of the account) is sent only
  to a managed bridge of the account, and only such a bridge has the
  _Double Puppeting…_ row (`commands::may_send`, #2864).
* Room features are room state too, so whoever may send state in a room can
  write them. What they take away from the room's power levels (changing the
  name, picture or topic, and inviting, removing or banning a member) counts
  only when a managed bridge of the account sent the room's bridge info and
  one of that bridge's users sent the features
  (`BridgeInfo::limits_room_powers`). Otherwise a moderator could hide Kick
  and Ban from the room's admins (#2969). The limits on what the user sends
  are still read from any bridged room's features.
* A room can carry several features events, and a member with state power
  can add one. The event of one of the room's bridge's own users wins over
  anybody else's, whatever its state key (`BridgeInfo::select_features`), so
  a member cannot replace the features of a bridge that is really there.
* Every place in the app that reads a room's bridge info or features is
  listed in `bridges/tests/room_state_trust.ledger`, with what it does with
  the room's word: it shows it, it limits what the user sends in that room,
  it takes a member for one of the bridge's accounts, or it applies one of
  the own-bridge rules above. `bridges/tests/room_state_trust.rs` fails when
  a place is missing from the ledger, and when a place that has to apply a
  rule calls none (#2969). What is believed from the room on purpose is
  written there too: the limits on what the user sends, who counts as a user
  of the room's bridge, and the bots on the Bridges page.

## 6. Testing

* Crate: unit tests with fixtures shaped like mautrix-go's JSON, and HTTP
  tests against an in-process mock server.
* Crate: the ledger of what the app believes from a room's bridge state
  (section 5), checked against `mandelbrot/src` with the crate's tests.
* App: room-features gating and MSS mapping as model tests; UI flows
  covered in the existing GUI test approach where possible.
* Live: the R14 stack in CI; R18 by hand against a Beeper account.

## 7. Open questions

* Q1. How do Beeper clients reach cloud bridges' provisioning API? (R16)
  _Finding (2026-12-01, from Beeper Desktop 4.3's shipped code):_ through the
  homeserver, at
  `{homeserver}/_matrix/client/unstable/com.beeper.bridge/{bridge}/_matrix/provision/...`
  with `user_id` in the query. The legacy path authenticates with a separate
  "legacy login token"; bridgev2 bridges are called by the native SDK. Beeper's
  homeserver authenticates before routing, so an unauthenticated probe can't
  confirm the route.
  *Confirmed (2026-12-01, Beeper Desktop 4.3.366 traffic through a local
  proxy, values redacted):* `GET https://matrix.beeper.com/_matrix/client/unstable/com.beeper.bridge/{bridge}/_matrix/provision/v3/{capabilities,contacts}`
  with `?user_id=` (and `login_id` for contacts), authenticated with the
  account's Matrix access token as `Authorization: Bearer`, answered 200 for
  `whatsapp`, `signal`, `telegram`, `facebookgo`, `gvoice`, `linkedin`,
  `muse`; a self-hosted `sh-*` bridge that isn't running answers 410. This
  is what `ProvisioningClient::beeper` sends.
* Q2. Should configured endpoints be discoverable via a `.well-known`
  extension so admins can publish them once for all users? Proposal later
  as an MSC-style note if R9 proves the need.

## 8. R18 live audit log

First pass: 2026-12-02, on a Beeper account with Mandelbrot Devel built from
PR #2618 (matrix-sdk 0.19 at the time). The account data, room contents and
keys used during the pass are not recorded here. The code has moved to
matrix-sdk 0.20 since (#2752), so the gaps below need a fresh look before
assuming they still reproduce unchanged.

| Area | Result of the first pass | Follow-up |
|---|---|---|
| Sign in with Beeper | Works: email code, then `org.matrix.login.jwt` on `matrix.beeper.com`. | Restarting an expired login request is fixed in #2825. |
| Sliding sync and fallback | The first reading was wrong. Anonymous `/versions` advertises `org.matrix.simplified_msc3575`, `com.beeper.msc4169` and `com.beeper.msc4446`; a signed-in `supported_versions()` does not advertise MSC4186, so classic `/sync` is the right mode. Beeper's client libraries expose two opt-in sync parameters: `com.beeper.streaming` (Beeper's gapless, globally ordered streaming sync mode) and `beeper_previews` (a `com.beeper.inbox.preview` on rooms with timeline events). See §8.1 for what each does and the SDK gap. matrix-sdk 0.20 cannot send either through `SyncSettings`. | #2855: source-level behaviour documented; no Mandelbrot change yet. Live response shapes still need a test Beeper account. |
| Encryption, key backup and recovery | Recovery and key backup restore work. | #2854: some downloaded backup keys fail to deserialize, leaving their messages undecryptable. |
| Key requests and UTDs | No explicit live result in the first pass. The app has the SDK UTD hook and a reason per cause (#1968), but that is not proof of Beeper behaviour. | Still to check on a live account: automatic key requests, late decryption, and what the user sees while a key is missing. |
| Authenticated media | Not exercised, so no live verdict. The SDK media path chooses authenticated media when the server supports it, but that was not checked against Beeper. | Still to check on a live account: images, files, thumbnails and encrypted attachments in bridged rooms. |
| Read receipts and typing | Not exercised, so no live verdict. | Still to check on a live account, in both directions and on bridged rooms. |
| Notifications | Not exercised, so no live verdict. | Still to check on a live account: foreground sync notifications and a room that is open or muted. Background notifications are a separate open issue (#1966). |
| Threads, edits and reactions on bridged rooms | Not exercised, so no live verdict. Room-features gating and the thread UI exist, but they were not checked on Beeper's bridges. | Still to check on a live account, including whether each network accepts the action. |
| Beeper bridge list and state | Works: `/whoami` lists the account's bridges, and each one's live logins and state come through the Beeper provisioning route for WhatsApp, Signal, Telegram, Messenger, LinkedIn, Google Voice and Muse. | None. |
| Network badges | Works on bridged chats, read from `m.bridge`. | None. |
| Stopped self-hosted bridges | A stopped `sh-*` bridge answers 410 `COM.BEEPER.BRIDGE_UNAVAILABLE` or times out, which used to hold up the Bridges page. | Fixed in #2618: parallel queries with a timeout and "The bridge is not running". |
| Bridge list with classic sync | The list arrived too late on classic sync. | Fixed in #2618. |
| Startup rate limiting | The first pass found 18 × 429 and 9 failed timeline loads from background timeline preloads. | Fixed in 0267562d: one background preload at a time. Measured on the same account: 0 rate-limit errors and 0 failed loads over the first two minutes. |
| Fully-read marker | `com.beeper.msc4446` suggests Beeper lets the fully-read marker move backward. Mandelbrot's current room-level unread flag is a different thing. | #2856: investigate "mark unread from here". |

A public, unauthenticated re-check of `/_matrix/client/versions` on
2026-12-10 still showed `org.matrix.simplified_msc3575`,
`com.beeper.msc4169` and `com.beeper.msc4446` advertised. The
signed-in feature set can differ, so this is only evidence about the
anonymous response, not a replacement for the live checks above.

### 8.1 Beeper sync parameters (#2855)

Source-level investigation, 2026-12-12, against the pinned Matrix stack
(`matrix-sdk` 0.20.0, `matrix-sdk-ui` 0.20.0, `ruma-client-api` 0.26.0) and
Beeper's public client/server source. No test Beeper account credentials were
available in this environment, so no new authenticated `/sync` captures were
made. The response shapes below come from Beeper's public code and tests, not
from this account's wire traffic; the live check remains open.

#### `beeper_previews`

**What it does.** `beeper/synapse` (the Beeper fork of Synapse, branch
`beeper`) parses `beeper_previews` as a boolean on `/sync`, defaulting to
`false` (`synapse/rest/client/sync.py:177`). It applies to the initial sync
and to incremental syncs, and is part of the sync response-cache key. When it
is true, every joined room whose timeline batch is non-empty gets a
`com.beeper.inbox.preview` member:

```json
"com.beeper.inbox.preview": {
  "event_id": "$event",
  "origin_server_ts": 1700000000000,
  "event": { "...": "the preview event, if it is not already in the timeline" }
}
```

The preview is independent of the room's timeline limit and can therefore name
a newer event than the returned timeline. It is only emitted for rooms with
new timeline events in that response (`synapse/handlers/sync.py:3622`), so an
idle incremental sync has no preview member; Beeper's tests also show that a
state-only event (a join) re-emits the unchanged preview because the timeline
was non-empty.

`beeper_preview_event_for_room_id_and_user_id`
(`synapse/storage/databases/main/beeper.py`) picks the newest event at or before
the sync position among `m.room.message`, `m.room.encrypted`, `m.reaction` and
`m.sticker` that is neither redacted nor an edit (`m.replace`). A reaction
counts only when it targets the requesting user's own message. If the selected
event has edits, `event_id` points at the latest replacement but
`origin_server_ts` stays the original event's timestamp. Edits themselves never
become the preview. Beeper's tests cover initial sync, incremental updates,
encrypted events, redactions, reactions and edits
(`tests/rest/client/test_sync.py`, `BeeperRoomPreviewTestCase`). The anonymous
`/versions` response advertises no preview feature flag; Beeper clients know
to send the parameter.

**Can Mandelbrot send and read it?** Not through matrix-sdk 0.20's sync path:

* `matrix_sdk::config::SyncSettings` has a fixed set of fields (`filter`,
  `timeout`, `ignore_timeout_on_first_sync`, `token`, `full_state`,
  `set_presence`, `throttle_sync_loop`) and no way to add a query parameter.
  `Client::sync_once` builds the ruma `sync_events::v3::Request` from those
  fields only, so `sync_stream` cannot carry `beeper_previews`.
* The extra room member would be discarded, not rejected:
  `ruma_client_api::sync::sync_events::v3::JoinedRoom` has a custom
  deserializer (`response_serde.rs`, `JoinedRoomDeHelper`) that copies the
  known fields out of the raw JSON and ignores unknown ones.
  `matrix_sdk::sync::SyncResponse` exposes no raw room JSON either.
* There is no supported raw-sync escape hatch in the app: `HttpClient::send_raw`
  is public, but `Client::base_client` and `Client::process_sync` are
  `pub(crate)`, so an application cannot send its own `/sync` request and feed
  the response through the SDK's state store and event cache.

An implementation therefore needs an upstream matrix-rust-sdk change (with a
ruma change if the field is to be typed) for extra classic-sync query
parameters and access to vendor response fields. No such support exists in
matrix-rust-sdk `main` as of 2026-12-12.

**Is it useful to Mandelbrot?** Not today: the sidebar room row shows avatar,
name and unread state only, with no message-preview text. #1967 was narrowed
to ordering from `LatestEvents`; previews were split into a separate issue
that has not been filed. For that future preview UI, `beeper_previews` is the
useful Beeper-specific source: the server supplies the latest displayable
event even when the room's timeline has not been loaded, and handles edits,
redactions and reactions. Non-Beeper servers would keep using the SDK's
`LatestEvents`. If it is ever used for ordering, note that an edited event
keeps the original `origin_server_ts`.

#### `com.beeper.streaming`

**What it does.** `mautrix/go`'s `ReqSync.BeeperStreaming` adds
`com.beeper.streaming=true` to the normal `/v3/sync` query (`client.go:1012`).
Beeper's TypeScript SDK (`beeper/pickle`) passes its `beeper` client option as
`beeperStreaming` to both `startSync` and `syncOnce` (`src/client.ts:380,413`);
the option is optional and defaults to false. So the flag is an opt-in Beeper
client convention, not something every Beeper request carries.

Beeper's public server code implements "streaming sync" as a distinct mode.
`beeper/babbleserv` registers
`GET /_matrix/client/unstable/com.beeper.streaming/sync`, described as
"Beeper's streaming sync, no gaps, firehose style"
(`internal/routes/client/client.go:80-81`), and selects `SyncModeStreaming`.
On incremental syncs that mode (`internal/databases/rooms/sync.go`):

1. reads each room's timeline oldest first (`reverse = false`) up to the
   timeline limit, with no `+1` overfetch and no state-gap handling;
2. merges the events and receipts of all rooms, sorts them by version, and
   keeps the oldest `timeline_limit` events and `receipts_limit` receipts
   globally;
3. when the limits truncate the result, advances `next_batch` only to the last
   selected version, so the next call continues the same ordered stream
   instead of skipping events.

Initial syncs still use the normal initial-sync logic. The result is a bounded,
globally ordered cursor over all rooms, not "the latest N events per room".

The public Beeper Synapse fork does not read `com.beeper.streaming` at all;
only `beeper_previews` is handled there. Babbleserv implements the streaming
mode on the separate route above, while `mautrix-go` sends the flag on
`/v3/sync`. `hungryserv` is not public, so whether it rewrites
`matrix.beeper.com/_matrix/client/v3/sync?com.beeper.streaming=true` to that
streaming route is not established here. Comparing that request with and
without the flag, on initial and incremental syncs, still needs a test
account.

**Can Mandelbrot send it?** No, for the same `SyncSettings` reason as
`beeper_previews`. Using it as a different sync mode would also need a
client-side sync loop around a server-specific cursor, not just one extra
query parameter.

**Is it useful to Mandelbrot?** No measured need exists today. Classic sync
worked in the R18 pass, the startup 429s were caused by parallel timeline
preloads and were fixed in 0267562d, and Beeper's own SDK leaves streaming
opt-in. A global firehose cursor is a different model from Mandelbrot's
lazy-loaded per-room timelines and cannot be fed through matrix-sdk's
supported sync API. Do not adopt it unless Beeper documents it for
third-party clients, a live capture shows a concrete benefit, and matrix-sdk
gains an extension point.

#### Follow-ups

* #2975 tracks `beeper_previews` for the future room-list preview UI; it
  depends on that UI being scoped and on upstream Matrix SDK support.
* No implementation issue for `com.beeper.streaming`: no current Mandelbrot
  need, no public third-party contract, and no way to drive it through
  matrix-sdk 0.20.
* Live redacted response shapes for both parameters still require a test
  Beeper account.
