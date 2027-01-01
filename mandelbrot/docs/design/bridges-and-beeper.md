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
  Values come from cookies, local storage, `extract_js`, request headers,
  request bodies and redirect URLs. A `Cookie` request header is built from
  the session's own cookies for that URL when the request doesn't show it.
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
  * **`request_body` (#3486).** `WebKitURIRequest` has no accessor for a
    request's body, so a user script (`bridges_page/request_body.js`, main
    frame, document start, before `init_js`) wraps `fetch` and
    `XMLHttpRequest`. It parses JSON and URL-encoded bodies, and posts only
    requested fields, re-encoded as JSON, to the app over a script-message
    handler. A request stream is read from a clone only when its URL matches,
    and only up to 64 KiB or 256 chunks; it is cancelled when either cap is
    exceeded. The page's request is unchanged, also when the wrapper fails.
    * It runs in the page's own JavaScript world: the page can see it, replace
      it and post to the handler itself.
    * Only the asked fields and URLs: the script filters sources by their
      requested URLs and field names before posting; the app
      (`CookieCollector::accept_request_body`) filters again using Rust
      `regex` semantics, reads the named fields, applies their `pattern` and
      drops the rest. The page-side URL filter uses JavaScript `RegExp`
      semantics. To keep those semantics compatible and matching bounded,
      only ASCII patterns up to 256 bytes with literals, escaped metacharacters,
      anchors, dot and at most one simple quantifier are used; a quantified
      pattern must start with `^`. Other patterns are ignored, so another
      source must provide any required field they would have supplied.
    * Size: the script bounds bodies before encoding and reads request streams
      only up to 64 KiB; the app bounds strings before conversion and checks
      body bytes again.
    * No logging: neither side logs a URL, body or value.
    * Sign-in view only: the script and handler are added to that web view, and
      only when the step has a `request_body` source.
    * Not seen: requests from subframes and workers, form submissions that
      navigate, `sendBeacon`, WebSockets, and other body types (`Blob`,
      buffers, multipart and `text/plain` bodies).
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
| Sliding sync and fallback | The first reading was wrong. Anonymous `/versions` advertises `org.matrix.simplified_msc3575`, `com.beeper.msc4169` and `com.beeper.msc4446`; a signed-in `supported_versions()` does not advertise MSC4186, so classic `/sync` is the right mode, and Beeper's own SDKs use it. | §8.1 (#2855): what Beeper's public code says about `com.beeper.streaming` and `beeper_previews`. matrix-sdk 0.21 can't send either. Previews are left to #2975. The live comparison is deferred (§8.1, "Deferred live comparison"). |
| Encryption, key backup and recovery | Recovery and key backup restore work. | #2854: some downloaded backup keys fail to deserialize, leaving their messages undecryptable. See the decision below. |
| Timeline deserialization | Some `m.room.message` events failed with `missing field 'hashes'` and were dropped by `.add_failed_to_parse(false)`. | #2853: `EncryptedFile.hashes` is still required in `ruma-events` 0.36 (`matrix-sdk` 0.21) and `matrix-sdk-crypto` requires `sha256` to decrypt. Apart from FLOE media (below), Mandelbrot enables `.add_failed_to_parse(true)`, hides non-message/edit/hidden failed items, recovers messages when only `info.thumbnail_file` is invalid, and renders an explicit fallback otherwise. Both count as unread (except notices) and can be removed and pinned; recovered ones can also be saved, opened and listed in the history viewer. The SDK limits of FLOE media (below) apply to them too (fixtures in `src/utils/matrix/failed_message.rs` and `message_row/failed_message_tests.rs`). Still to check on a live account: capture the redacted JSON shape of the failing Beeper event to confirm whether an upstream Ruma change is also warranted. |
| Key requests and UTDs | No explicit live result in the first pass. The app has the SDK UTD hook and a reason per cause (#1968), but that is not proof of Beeper behaviour. | Still to check on a live account: automatic key requests, late decryption, and what the user sees while a key is missing. |
| Authenticated media | Not exercised, so no live verdict. The SDK media path chooses authenticated media when the server supports it, but that was not checked against Beeper. | Still to check on a live account: images, files, thumbnails and encrypted attachments in bridged rooms. |
| Bridge media encryption (FLOE, MSC4571) | Added after the pass: the bridges may leave media on the network and serve it encrypted while it is downloaded, as `file.v` = `com.beeper.floe.v1` with no `hashes`. Ruma rejects such a message and matrix-sdk cannot decrypt the file, so Mandelbrot reads and decrypts both itself (`mandelbrot_bridges::floe`, tested against files made with mautrix-go). Replies, reactions, the room list preview and notifications still don't see these messages: the SDK doesn't. | Still to check on a live account. The SDK gap belongs upstream. |
| Read receipts and typing | Not exercised, so no live verdict. | Still to check on a live account, in both directions and on bridged rooms. |
| Notifications | Not exercised, so no live verdict. | Still to check on a live account: foreground sync notifications and a room that is open or muted. Background notifications are a separate open issue (#1966). |
| Threads, edits and reactions on bridged rooms | Not exercised, so no live verdict. Room-features gating and the thread UI exist, but they were not checked on Beeper's bridges. | Still to check on a live account, including whether each network accepts the action. |
| Beeper bridge list and state | Works: `/whoami` lists the account's bridges, and each one's live logins and state come through the Beeper provisioning route for WhatsApp, Signal, Telegram, Messenger, LinkedIn, Google Voice and Muse. | None. |
| Network badges | Works on bridged chats, read from `m.bridge`. Since then they can be turned off (Account Settings, Bridges), and are hidden when the bridge gives no icon (`components::NetworkBadge`). | None. |
| Stopped self-hosted bridges | A stopped `sh-*` bridge answers 410 `COM.BEEPER.BRIDGE_UNAVAILABLE` or times out, which used to hold up the Bridges page. | Fixed in #2618: parallel queries with a timeout and "The bridge is not running". |
| Bridge list with classic sync | The list arrived too late on classic sync. | Fixed in #2618. |
| Startup rate limiting | The first pass found 18 × 429 and 9 failed timeline loads from background timeline preloads. | Fixed in 0267562d: one background preload at a time. Measured on the same account: 0 rate-limit errors and 0 failed loads over the first two minutes. |
| Fully-read marker | `com.beeper.msc4446` advertises that the marker can be moved backward. matrix-sdk 0.21 cannot ask for that, so Mandelbrot has an opt-in "mark unread from here" prototype with its own request. It has not been checked against Beeper. | #2856: see "Moving the fully-read marker backward" below. |

**Backed-up room keys that do not import (#2854).** The first pass did not
capture the whole error or the failing entry, and it ran on matrix-sdk 0.19,
so the affected field is not confirmed. The suspect is
`forwarding_curve25519_key_chain: null`. matrix-sdk 0.21 accepts a missing or
empty chain but rejects `null`, and skips the whole key. The evidence:

* The truncated log, `Json(Error("i…`, is consistent with
  `invalid type: null, expected a sequence`, though other errors also start
  with "i".
* According to
  [matrix-org/matrix-rust-sdk#7629](https://github.com/matrix-org/matrix-rust-sdk/issues/7629),
  mautrix-go wrote `null` for sessions that were never forwarded until
  2025-05-06, and gomuks has uploaded such keys to backups since 2024-10-27.

Decision: no workaround in Mandelbrot. The SDK decrypts and deserializes
backup entries itself, so a workaround would mean patching the SDK or
replacing its backup download, which is too much for an unconfirmed cause.
The SDK fix is tracked in matrix-rust-sdk#7629, which proposes it in
`deserialize_curve_key_vec`. The synthetic entries in
`src/utils/matrix/backed_up_room_key.rs` pin what the SDK accepts. Still open:
the live check. With a current build, confirm that this is the field Beeper's
entries fail on, and follow up on matrix-rust-sdk#7629 with the result.

A public, unauthenticated re-check of `/_matrix/client/versions` on
2026-12-10 still showed `org.matrix.simplified_msc3575`,
`com.beeper.msc4169` and `com.beeper.msc4446` advertised. The
signed-in feature set can differ, so this is only evidence about the
anonymous response, not a replacement for the live checks above.

### 8.1 Beeper sync parameters (#2855)

Checked on 2026-12-31 against Beeper's public source and the pinned
`matrix-sdk` 0.21.0 and `ruma-client-api` 0.26.0. No test Beeper account was
available, so **no authenticated `/sync` response was captured**. What follows
says what the public code does, not what `matrix.beeper.com` was seen to do.

**Decision:** Mandelbrot implements neither parameter. Revisit the decision
when one of the triggers under "Deferred live comparison" occurs.

#### `beeper_previews`

`beeper/synapse` (branch `beeper`) reads it from `/sync` as a boolean, `false`
by default. It applies to initial and incremental syncs. A joined room whose
timeline batch in that response has events gets:

```json
"com.beeper.inbox.preview": {
  "event_id": "$event",
  "origin_server_ts": 1700000000000,
  "event": { "...": "only if the event is not in the timeline batch" }
}
```

A room with no new timeline events gets no preview, which means "unchanged",
not "none". The server picks the newest `m.room.message`, `m.room.encrypted`,
`m.reaction` or `m.sticker` that is not redacted and is not an edit; a
reaction counts only on the user's own message. If the picked event was
edited, `event_id` is the latest edit's and `origin_server_ts` is still the
original's.

Mandelbrot's sidebar already shows previews, made from the SDK's latest event
(`session/room/message_preview.rs`). The parameter would let the server supply
one when the events the client has hold nothing to show. No such gap was
measured. #2975 is the follow-up.

#### `com.beeper.streaming`

`mautrix-go` sends `com.beeper.streaming=true` on `/v3/sync` when
`ReqSync.BeeperStreaming` is set, and `beeper/pickle` sets it from its optional
`beeper` client option. It is opt-in.

`beeper/babbleserv` has a "streaming sync" mode ("no gaps, firehose style") on
its own route, `/_matrix/client/unstable/com.beeper.streaming/sync`. An
initial sync works as usual. In an incremental sync:

* A room that was already joined at the `since` token is read oldest first, up
  to the timeline limit, and is not marked `limited`.
* A room joined since then is handled as in an initial sync: it is read newest
  first, and is marked `limited` if its create event is not in the timeline.
* The timeline and receipt limits also apply across all rooms together. When
  that cuts something off, `next_batch` moves only as far as what was kept, and
  the next request continues from there.

The mode's "no gaps" aim has an exception in the code as read (not run). If one
already-joined room has more new events than the timeline limit, and no other
room has any, the combined count does not exceed the limit. `next_batch` then
moves to the latest position, which skips the rest without marking the room
`limited`.

`beeper/synapse`'s `/sync` handler does not read the parameter, and the server
behind `matrix.beeper.com` (hungryserv) is not public. Whether the parameter on
`/v3/sync` selects the same mode there is not known.

Mandelbrot has shown no need for it: classic sync worked in the first pass and
the startup rate limiting had another cause. No implementation issue is filed.

#### What matrix-sdk can do

It can do neither, in 0.21.0 and in its `main` branch as of this check:

* `SyncSettings` has no field for extra query parameters.
* `ruma`'s joined-room type drops unknown members, so
  `com.beeper.inbox.preview` would be lost after parsing.
* An application can send a request of its own (`HttpClient::send_raw`), but
  can't feed the response into the SDK's state store and event cache:
  `Client::process_sync` is private.

Either parameter needs an upstream change first. Mandelbrot does not parse
sync responses itself.

#### Deferred live comparison

No authenticated `/sync` response from `matrix.beeper.com` was captured, and the
findings above rest on public source only. Run the comparison, with a test
account on `matrix.beeper.com`, if either:

* matrix-sdk gains a way to send these parameters (and, for previews, to read
  `com.beeper.inbox.preview`), or
* #2975 is taken up with a test account available.

The checklist for that run:

* Compare initial and incremental syncs with and without each parameter, and
  record the redacted response shapes.
* Establish what `com.beeper.streaming=true` changes on `/v3/sync`, and whether
  it is needed on initial syncs, incremental syncs or both.
* Revisit the decision with the result.

### Moving the fully-read marker backward (MSC4446, #2856)

[MSC4446](https://github.com/matrix-org/matrix-spec-proposals/pull/4446) adds
`allow_backward` to `/receipt` (for `m.fully_read` only) and `/read_markers`.
The unstable name is `com.beeper.allow_backward`, and servers advertise
`com.beeper.msc4446`. Without the flag, the proposal says a server should
answer 200 and drop a backward move, so success does not show that the marker
moved.

Checked on 2026-12-31 against `Cargo.lock` (matrix-sdk and matrix-sdk-ui
0.21.0, ruma-client-api 0.26.0). The typed SDK path cannot do this:

* **No flag.** Neither ruma request has the field, so
  `Room::send_single_receipt` and `Room::send_multiple_receipts` cannot send it.
* **The timeline drops it.** `TimelineController::should_send_receipt` returns
  `DoNotSend` when the target is not newer than the stored marker. This covers
  `Timeline::send_single_receipt`, which `Room::send_receipt` in Mandelbrot
  uses, and `Timeline::send_multiple_receipts`.
* **It clears the unread flag.** The unthreaded send paths call
  `set_unread_flag(false)`, including when the timeline sends no receipt. An
  action that also sets `m.marked_unread` must set it afterwards.
* **The line stays put.** `TimelineMetadata::update_read_marker` does not move
  an existing read marker item backward, so an open timeline keeps the old line.

Upstream, the MSC was still open and labelled `needs-implementation`, and the
`main` branches of
[ruma](https://github.com/ruma/ruma/tree/main/crates/ruma-client-api/src) and
[matrix-rust-sdk](https://github.com/matrix-org/matrix-rust-sdk/blob/main/crates/matrix-sdk/src/room/mod.rs)
had no `allow_backward` in the receipt requests or `Room`.

**Prototype.** "Mark Unread From Here" in the message menu is off by default.
It is offered only when `MANDELBROT_EXPERIMENTAL_MARK_UNREAD=1` is set and the
server advertises `com.beeper.msc4446`, in the live history of a room (not in
threads, pinned messages or the history around one event). It:

1. sends `/read_markers` with `m.fully_read` and
   `com.beeper.allow_backward: true`, in a request of our own through
   `Client::send` (`src/session/room/mark_unread.rs`);
2. if that succeeds, sets `m.marked_unread`;
3. holds back the automatic read receipt and `m.fully_read` updates until the
   user leaves the room or marks it as read.

The marker goes to the loaded event just before the selected one, so that the
selected message is the first unread one. **That target is our assumption**, not
something we saw Beeper do. The read-marker line is not redrawn, which is out of
scope for the prototype. The public read receipt is not moved.

It has not been checked against Beeper. Still open, on a test Beeper account:

* record what Beeper's own clients send for "mark unread from here", and compare
  it with the above;
* confirm that Beeper's apps agree after Mandelbrot's action.
