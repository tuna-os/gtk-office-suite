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
and what the TunaOS desktop can use. The issue numbers are the ones that exist
already; a dash means that nothing tracks the item yet.

### Matrix features that are missing

| Priority | Feature | Notes | Tracking |
|----------|---------|-------|----------|
| P1 | Pinned messages | They cannot be seen or changed. The SDK has a pinned-events timeline. | — |
| P1 | Search in messages | Only room names can be searched. | — |
| P1 | Message previews in the room list | The SDK's `LatestEvents` | #1967 |
| P1 | Writing captions for images and files | Received ones are shown. Also needed for the caption limits of bridges. | — |
| P2 | Custom emoji and sticker packs | Received stickers are shown, none can be sent. matrix-sdk 0.21 adds image packs. | — |
| P2 | Notifications with the app closed | UnifiedPush needs a decision about the gateway. | #1966, #3175 |
| P2 | Widget API and permissions | Widgets open, but cannot talk to the room. | #3054, #3056, #3057 |
| P2 | URL previews | They tell the homeserver about links, so off in encrypted rooms. | — |
| P3 | Presence, live location, jump to date | | — |
| P3 | The caller sees that a call was declined | Declines are sent and synced (MSC4310), but not shown to the caller. | — |

### Desktop and HIG

| Priority | Item | Notes | Tracking |
|----------|------|-------|----------|
| P1 | Reply from a notification | Needs the notification portal v2 here, and an inline reply in the TunaOS desktop's notifications. | — |
| P2 | Spell checking in the composer | libspelling, as GNOME Text Editor does | — |
| P2 | Media keys for voice messages and audio | MPRIS | — |
| P2 | First-run welcome and toasts shared with the suite | | #2848 |

### Dependencies

| Priority | Item | Notes | Tracking |
|----------|------|-------|----------|
| P1 | matrix-sdk 0.21 | Fixes duplicate messages after a slow sync. It has to move together with `collab/` (`tests/test_matrix_sdk_pin.py`). | — |
| P3 | LiveKit 0.15 | We are on 0.13. | — |
