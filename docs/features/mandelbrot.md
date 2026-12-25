# Mandelbrot

Chat and calls over [Matrix](https://matrix.org). Mandelbrot is
[Fractal](https://gitlab.gnome.org/World/fractal), built from the import in
`mandelbrot/`. It keeps every Fractal feature and adds native voice and video
calls and the newer Matrix features below. Fractal releases are pulled in by
`mandelbrot/build-aux/sync-upstream.sh` ([UPSTREAM.md](../../mandelbrot/docs/UPSTREAM.md)).

The full list, with what each feature needs from the homeserver, is
[mandelbrot/docs/FEATURES.md](../../mandelbrot/docs/FEATURES.md). Calling has
its own guide, [CALLING.md](../../mandelbrot/docs/CALLING.md). Features marked
experimental there are new in Mandelbrot and still being checked against
live homeservers.

> [!NOTE]
> No screenshots of the suite build yet. A chat client's screens need a
> signed-in account and rooms, so they can't be captured by the
> [feature tour](README.md#how-the-screenshots-are-made) the way the office
> apps' are. The images in `mandelbrot/screenshots/` predate the rename. See
> [Screenshots](#screenshots).

## Calls

- **Voice and video calls**, native and without an embedded browser, through
  the `mandelbrot-matrixrtc` engine. They interoperate with Element Call in
  both directions; the two known gaps are in
  [CONFORMANCE.md](../../mandelbrot/tests/e2e/CONFORMANCE.md).
- **A pre-join screen**, a participant grid with speaking highlights, and a
  call bar that keeps the call going while you read the room.
- **Small call window** with the active speaker, mute and leave, to keep a call
  visible next to other apps. Closing it does not leave the call.
- **Incoming-call notifications** with Accept and Decline.
- **End-to-end encrypted** media, with keys rotated when someone leaves, and
  the camera reached through the camera portal.

## Rooms and messages

- **Threads**, in a side panel with their own composer and drafts.
- **Polls**, with results shown as you vote or only when the poll ends.
- **Voice messages**, recorded with a level meter and sent so other clients
  play them as voice messages.
- **Spaces:** a rail of your spaces, a room list per space, unread badges,
  and a space overview for joining its rooms.

## Signing in

- **QR code login** in both directions on OAuth 2.0 homeservers: sign in by
  scanning a code from an existing device, or link a new one from Account
  Settings.
- **Simplified sliding sync** where the homeserver offers it, falling back to
  classic sync where it doesn't.

## With the rest of the suite

Other apps reach Mandelbrot through its application actions, which also
work from `gapplication action org.tunaos.mandelbrot …`:

- **`open-room`** shows a room, user or event from an ID, an alias, a
  `matrix:` URI or a matrix.to link.
- **`share-file`** shows the composer's confirmation for sending a file into
  a room. When no room is named, a **Share to Chat** dialog first asks which
  one: it lists the rooms you can send messages in, the most recent first, and
  searches them by name or address. **Share to Chat…**, in the main menu of
  Letters, Tables and Decks while Mandelbrot is running, uses it with a copy of
  the open document. Lifafa's attachment drawer has the same entry in a
  file's right-click menu, for a copy of that received attachment.
  Choosing a room sends nothing: you still confirm it in the composer.
- **`start-call`** opens a room's call view. Lifafa's **Join Meeting** uses it
  for calendar events with a Matrix room link. In a room you have not joined
  there is no call to show: it opens the invitation, the room you left, or a
  preview that offers to join.
- **`share-screen`** shares a screen or window into the call that is going
  on. Decks' **Present in Call…** uses it (ADR 0016).
- **`new-room`** opens Create Room. It is the launcher's **New Room**
  right-click action.

## Screenshots

Mandelbrot is not in the feature tour yet. Until it is, screenshots are taken
by hand from a Flatpak build of `main`:

1. Build and install it from `mandelbrot/build-aux/` as
   [mandelbrot/docs/DEVELOPMENT.md](../../mandelbrot/docs/DEVELOPMENT.md)
   describes.
2. Sign in to a test account on a test homeserver (the e2e harness in
   `mandelbrot/tests/e2e/` runs one), with the window at its default size and
   the system in light mode.
3. Take each screen with the GNOME screenshot tool's window mode, and save it
   as `docs/features/img/mandelbrot-<feature>.png`.
4. Embed it here under its heading with a one-line caption, and point the
   metainfo screenshots at the same files instead of Fractal's (#2842).

The CI already brings up a homeserver for the bridge end-to-end tests, so a
tour stop that signs in there is the likely way to automate this. That is
tracked in #2846.
