# Mandelbrot Roadmap

**Last updated**: 2026-12-22 | **Maintainer**: tuna-os (hanthor)

---

## Mission

Give the TunaOS ecosystem a first-class Matrix messaging app for GNOME:
secure, modern, and optimized for collaboration in large groups. Mandelbrot
forks [Fractal](https://gitlab.gnome.org/World/fractal/) and pushes further
into the modern Matrix feature set — native MatrixRTC voice/video calling,
simplified sliding sync, QR login, threads, polls — so users who live in
Matrix get a native desktop experience instead of a web app.

---

## Current Status

* **Upstream**: Fractal 14.4, plus the `main` fixes listed in
  [docs/UPSTREAM.md](docs/UPSTREAM.md).
* **Differentiators**: native MatrixRTC calls, sliding sync (MSC4186) with
  classic fallback, QR login (MSC4108), threads, polls, voice messages, the
  space switcher, bridge management, read-only room widgets. What each one
  does is in [docs/FEATURES.md](docs/FEATURES.md).
* **Desktop**: overview search, notifications with actions, background
  running, the unread count on the dock icon, and hand-offs with the other
  suite apps.
* **Releases**: the first `mandelbrot-v*` tag from this repository waits for
  a maintainer decision (#2836).

---

## Gap Review (2026-12-22)

A review of the code against what other Matrix clients offer, the GNOME HIG,
and what the TunaOS desktop can use. Every item is tracked by the issue in its last
column.

### Matrix features that are missing

| Priority | Feature | Notes | Tracking |
|----------|---------|-------|----------|
| P1 | Pinned messages | They cannot be seen or changed. The SDK has a pinned-events timeline. | #3261 |
| P1 | Search in messages | Only room names can be searched. | #3262 |
| P1 | Writing captions for images and files | Received ones are shown. Also needed for the caption limits of bridges. | #3263 |
| P2 | Custom emoji and sticker packs | Received stickers are shown, none can be sent. matrix-sdk 0.21 adds image packs. | #3266 |
| P2 | Notifications with the app closed | UnifiedPush needs a decision about the gateway. | #1966, #3175 |
| P2 | Widget API and permissions | Widgets open, but cannot talk to the room. | #3054, #3056, #3057 |
| P2 | URL previews | They tell the homeserver about links, so off in encrypted rooms. | #3267 |
| P3 | Presence, live location, jump to date | | #3272, #3273, #3271 |
| P3 | The caller sees that a call was declined | Declines are sent and synced (MSC4310), but not shown to the caller. | #3270 |

### Desktop and HIG

| Priority | Item | Notes | Tracking |
|----------|------|-------|----------|
| P1 | Reply from a notification | Needs the notification portal v2 here, and tuna-os/tuna-desktop#1981. | #3264 |
| P2 | Spell checking in the composer | libspelling, as GNOME Text Editor does | #3268 |
| P2 | Media keys for voice messages and audio | MPRIS | #3269 |
| P2 | First-run welcome and toasts shared with the suite | | #2848 |
| P1 | Keep the session awake during calls | The Inhibit portal | #3282 |
| P1 | Open received files in the right app | Files can only be saved. | #3281 |
| P3 | Ringing calls and uploads on the dock icon | | #3291 |
| P3 | Small call window | Needs research in GNOME and tuna-desktop. | #3292 |

### Working with the other suite apps

| Priority | Item | Notes | Tracking |
|----------|------|-------|----------|
| P1 | Share to a chat from Letters, Tables, Decks and Lifafa | The `share-file` action exists, nothing calls it. Needs a room picker and a way through the sandbox. | #3279 |
| P1 | Join Matrix calls from Lifafa's calendar | | #3283 |
| P2 | Schedule a meeting from a room, invitations in chats | Lifafa has to accept `text/calendar` first. | #3284, #3285 |
| P2 | People from the desktop's contacts, moving between mail and chat | Access to contacts is a privacy decision. | #3286, #3287 |
| P2 | Previews of office documents | Made by the sender, never by rendering received files. | #3288 |
| P2 | Share from Files | After the room picker. | #3289 |
| P2 | The suite's notification policy | The setting exists, no app reads it. | #3290 |

### Dependencies

| Priority | Item | Notes | Tracking |
|----------|------|-------|----------|
| P1 | matrix-sdk 0.21 | Fixes duplicate messages after a slow sync. It has to move together with `collab/` (`tests/test_matrix_sdk_pin.py`). | #3265 |
| P3 | LiveKit 0.15 | We are on 0.13. | #3274 |
