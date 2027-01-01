# Porting Mandelbrot to Rune

Mandelbrot is moving from GTK 4 and libadwaita to the [Rune](https://github.com/anomalyco/rune) UI
framework, through [rune-adwaita](https://github.com/hanthor/rune-adwaita). The GTK app keeps
building, keeps its releases, and stays the daily app until the Rune one can replace it.

## How much hangs on GObject

Surveyed in `src/` (about 147,000 lines of Rust and 170 Blueprint files):

| Measure | Count |
| --- | --- |
| Files with `ObjectSubclass` | 281 |
| Files with `glib::Properties` | 250 |
| Files that use `ListModel` | 63 |
| Uses of `spawn_tokio!` (GLib main loop handing work to tokio) | 329 |

The model is not beneath the UI: it *is* GObject. `Session`, `Room`, `Timeline`, `Member`, the room
list and the sidebar are GObject subclasses whose properties the Blueprint files bind to, and whose
lists are `GListModel`s. 71 of the 93 files in `src/session/` use GTK, GLib or GIO, as do 132 of the
140 in `src/session_view/`. So there is no layer to lift out whole. The Rune app cannot reuse the
model; it needs one of plain data, and the logic moves into it a piece at a time.

What is already free of GTK:

* `matrixrtc/` (calls) and `bridges/` (bridge and Beeper protocols): whole crates.
* The Matrix SDK itself, which does the sync, crypto, timeline and room list work.
* Scattered files with real logic in them: the space graph, message previews, search, the timeline
  diff minimizer, inline HTML parsing, document previews, spell checking, filters for received
  files. Some still name GObject types through `crate::` paths, so each move needs a look.

## The shared core

`core/` (`mandelbrot-core`) has no GTK, GLib or Rune in it. A front end starts an `Engine`, sends it
`Command`s and draws the plain data in its `Event`s; the engine owns its own threads. `rune/`
(`mandelbrot-rune`) is the first front end, in its own workspace so that the GTK app's lockfile and
minimum Rust don't change.

Rules for the move:

* A feature goes into the core with unit tests, then into the Rune view.
* The GTK app adopts core code only when that is a small, safe change on its own, never as part of
  a porting change. Until it does, the two have separate copies of that logic.
* Widgets are not translated file by file. rune-adwaita can read Blueprint files, but it covers
  neither list factories nor this app's custom widget classes, which is most of what is here.

## The two apps side by side

The Rune app has its own application ID (`org.tunaos.mandelbrot.Rune`), its own directories
(`mandelbrot-rune` under the XDG data and cache directories) and its own login, so it is a separate
device on the account. It never opens or migrates the GTK app's stores or secrets, and a lock keeps
two Rune processes off one store.

Taking over the GTK app's sessions is the last stage, and needs its own design: a one-way import,
with the GTK app closed, that copies rather than moves.

## Stages

1. **First slice (this change).** Password login, restoring the session, sliding sync with a `/sync`
   fallback, room list with pinned chats first, recent messages, older messages on request, sending
   text, logout. Not yet in it: read receipts (opening a room leaves it unread), and
   focus or scroll handling beyond following the newest message.
2. **Trust.** Secrets in the Secret Service instead of a file; device verification and recovery key
   entry, without which older encrypted messages stay unreadable. Then it can hold a real account.
   Signing in with OAuth (MAS) or single sign-on, and by showing a QR code, is done.
3. **Reading.** Room list and timeline virtualised (done: `ListView`); pictures for avatars; images, files, audio and
   video; formatted text, links, replies, reactions, edits, redactions; read receipts and unread
   markers; the pinned-chat grid with large round avatars.
4. **Writing and reach.** Composer (multiline, mentions, attachments, voice messages, drafts, spell
   check); notifications; running in the background; UnifiedPush.
5. **Structure.** Threads, spaces, search, room details and members, invitations and joining,
   explore, account settings.
6. **Bridges and calls.** Bridge info, badges (and the setting to hide them), Beeper login, bridge
   login wizards; calls and video on `matrixrtc/`.
7. **Replace.** Flatpak, translations, accessibility pass, session import, then switch the default.

Screens are ported in the order of those stages: login, room list, timeline, verification,
composer, room details, settings, and the call window last.

## Parity list

State in the Rune app: **yes**, **partly**, or empty for not started.

| Feature | Rune | Stage |
| --- | --- | --- |
| Password login, session restore, logout | yes | 1 |
| SSO and OAuth login, in the system browser | yes | 2 |
| Login by showing a QR code to a signed-in device (MSC4108) | yes | 2 |
| Login by scanning the other device's code (needs camera frames) | | 6 |
| Linking a new device from this one (it can show the code, so needs no camera) | | 5 |
| Beeper login | | 6 |
| Several accounts | | 5 |
| Verification with another of your devices (emoji), recovery key, setting recovery up | yes | 2 |
| Verifying other people, verification by QR code | | 5 |
| Sliding sync with classic fallback | yes | 1 |
| Room list with avatars, unread counts, search by name | yes | 1, 3 |
| Pinned chats as a grid of large round avatars, pin and unpin (six from here) | yes | 3 |
| Pinned grid: drag and drop, message previews, typing, call mark | | 3 |
| Timeline: text, send state | yes | 1 |
| Virtualised lists; older messages load as you scroll up | yes | 3 |
| Formatted text, links, quotes, code, lists (spoilers are withheld, with no way to reveal) | partly | 3 |
| Replies, reactions, editing, deleting, copying | yes | 3 |
| Pictures shown; any file sent and saved | yes | 3 |
| Video and audio playback, drag and drop, paste to send | | 3 |
| Emoji picker (five reactions in a menu for now) | | 3 |
| Polls, stickers, edit history | | 3 |
| Read receipts (sent only while the window is focused), unread marker | yes | 3 |
| Typing, presence | | 3 |
| Sending text (Markdown) | yes | 1 |
| Multiline composer, mentions, attachments, voice messages | | 4 |
| Spell checking | | 4 |
| Notifications as the push rules say, opening the room when clicked | partly | 4 |
| Notification pictures and actions, per-room settings | | 4 |
| Background running, UnifiedPush, launcher badge | | 4 |
| Threads: summary on the first message, reading and replying | yes | 5 |
| A room's list of threads, per-thread unread marks, opening a thread from its notification | | 5 |
| Pinned messages | | 5 |
| Spaces | | 5 |
| Message search | | 5 |
| Room details, members, moderation, invites, explore | | 5 |
| Account and app settings | | 5 |
| Widgets | | 5 |
| Bridges: which network a chat is on | yes | 6 |
| Bridges: status, features, management, login wizards (cookie logins need a web view) | | 6 |
| Network badges on bridged chats, and a setting to hide them | yes | 6 |
| Beeper's archive (done) state | | 6 |
| Calls: which chats have one going on, notification when one rings | yes | 6 |
| Calls and video: joining, ringing screen, screen sharing | | 6 |
| Desktop contacts, open-room and share-file hand-off | | 7 |
| Translations, accessibility audit, Flatpak | | 7 |

## Risks

* **Rune is young** and has no releases. It and rune-adwaita are pinned by revision, and gaps are
  fixed in rune-adwaita, so expect work there alongside this.
* **Widgets the GTK app gets for free**: a virtualised list that keeps its place while older
  messages are added, rich and selectable text, a multiline input with input method support,
  popovers, drag and drop, emoji chooser, source view. Each needs checking early; the timeline and
  composer are the riskiest.
* **Video**: calls and media need frames drawn into Rune surfaces, GStreamer without GTK sinks, and
  camera and screen capture portals. Prototype before stage 6.
* **Web views**: bridge cookie login uses WebKitGTK, which has no Rune equivalent. It may have to
  open a helper process or stay in the GTK app.
* **Toolchain**: Rune needs Rust 1.99, newer than the GNOME SDK extension the Flatpak builds with
  may offer. Check before stage 7.
* **Two apps drifting** while both exist: every feature added to the GTK app adds to the list above.
* **Secrets**: the session token and store passphrase are in the Secret Service (or, in a sandbox,
  the keyring the secret portal unlocks); `session.json` holds neither. Without a keyring, login is
  refused. `MANDELBROT_RUNE_INSECURE_SECRETS=1` keeps them in a file, for throwaway accounts only.
* **Keys**: logging out without a recovery key asks first. Requests to verify are only taken from
  the account's own devices.

## What calls still need

The toolkit is not what is missing. At the pinned revision Rune has, on Linux, microphone streaming
(`AudioInputStream`), audio output (`AudioOutput`), camera capture (V4L2 through GStreamer), screen
capture (portal) and video surfaces that take raw frames. None of these has been tried here. Joining
a call needs:

1. The media engine: `matrixrtc/` with its `livekit` feature, which builds against libwebrtc.
2. Its `RtcClientApi` on top of matrix-sdk: delayed events, OpenID token, and Olm-encrypted
   to-device key transport. The GTK app's version is inside its GObject session, and the crate's
   `join_call` example sends keys unencrypted, so neither can be used as it is.
3. Audio between Rune and LiveKit, then video, then the camera (which also needs the frame access
   above).
4. A throwaway LiveKit server and JWT service to test against.

## Gaps found in Rune and rune-adwaita

| Gap | Effect on the port |
| --- | --- |
| No web view (WebKitGTK is unsupported) | Bridge cookie login needs the system browser or a helper process |
| No map widget | Locations can only be linked to |
| No emoji picker | Reactions and the composer need one made here |
| No HTML-to-rich-text conversion | Formatted messages need their own converter |
| Camera frames are only readable by apps when capture falls back to CPU (`Frame::bytes()`), not on the DMABuf path | Scanning a QR code needs that added upstream |
| `rune::media::Voice` (duplex audio with echo cancellation) is not supported on Linux | Calls must take echo cancellation from WebRTC |
| No CSS | Styling is done in code; the GTK app's stylesheet is not reused |
| `ListView` rows have GtkListView's padding, with no way to change it | Grouped messages sit further apart than in the GTK app |
| `ListView` rows can't open popovers | A message's actions are a context menu |

## Trying it

Needs Rust 1.99, and at run time the Adwaita icons and the Adwaita Sans font.

```sh
cd mandelbrot/rune
# A throwaway account: its own directory, secrets in a file instead of the keyring.
MANDELBROT_RUNE_DIR=/tmp/mb-rune MANDELBROT_RUNE_INSECURE_SECRETS=1 cargo run
cargo test                                      # the window, without a display
cargo run -- --scene room --snap room.png --settle --size 900x640 --scale 2

cd .. && cargo test -p mandelbrot-core          # the core
```

`core/tests/live.rs` logs in to a real, throwaway homeserver, and `core/tests/signin.rs` signs in
through one with Matrix Authentication Service; how to run each is at the top of the file.
