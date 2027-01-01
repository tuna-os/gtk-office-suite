# Security and privacy

What Mandelbrot protects, what it does not, and where your data goes. To report a vulnerability,
follow [SECURITY.md](../SECURITY.md) — do not open a public issue.

Mandelbrot is a Matrix client. Much of what is and is not private is decided by the Matrix
protocol and by the homeservers involved, not by the app; the
[Matrix specification](https://spec.matrix.org/) and the
[Matrix.org security disclosure policy](https://matrix.org/security-disclosure-policy/) cover those
layers.

## End-to-end encryption

Encryption is provided by the [Matrix Rust SDK](https://github.com/matrix-org/matrix-rust-sdk)
(`matrix-sdk` with its `e2e-encryption` feature).

* In an encrypted room, message content — text, replies, edits, polls, files, and voice messages —
  is encrypted on your device. Attachments are encrypted before upload.
* Each of your sessions is a separate device with its own keys. **Account Settings → Encryption**
  manages your crypto identity (cross-signing) and account recovery (server-side key backup with a
  recovery key or passphrase).
* You can verify your other sessions and other users by comparing emoji or scanning a QR code, so
  that you know the keys you encrypt to belong to the right people.
* Messages sent before you joined a room, or before a new session was set up, are only readable if
  the keys reach that session — through key backup, key forwarding from your other sessions, or a
  QR login that transfers encryption.

What end-to-end encryption does **not** hide:

* Room **state**: names, topics, avatars, membership, power levels, and other state events, are
  not encrypted. This includes call memberships (see [Calls](#calls)).
* Unencrypted rooms, which are readable by every homeserver taking part in them.
* Metadata, covered next.

## Metadata your homeserver sees

Your homeserver (and, for federated rooms, the other homeservers in the room) can see:

* which rooms you are in, who else is in them, and when you send events;
* your IP address and the list of your sessions (devices);
* the type and size of encrypted events and uploads, though not their content;
* read receipts and typing notifications, if you send them;
* that you are online, if you share your online status.

**Account Settings → Safety → Privacy** has four switches:

* **Send Read Receipts** — when off, other members cannot track which messages you have seen.
* **Send Typing Notifications** — when off, other members do not see when you are typing.
* **Share Online Status** — off by default. When on, Mandelbrot tells your homeserver that you are
  online, and repeats it while connected if needed, so that others can see it. When off, Mandelbrot
  reports you as offline, but another signed-in client can still show you as online, and your
  activity might still be inferred.
* **Show Link Previews** — when off, Mandelbrot never asks for [link previews](#link-previews).

The same page has **Media Previews** (whether media is previewed in all rooms, only private rooms,
or none) and **Show Avatars for Invites**. Media Previews also covers the preview that a sender can
attach to a file. Mandelbrot never downloads or renders a file that you received to make a preview.

When you send an office document, Mandelbrot can attach a preview image for the people in the room.
It uses the image that the document contains. If there is none, Mandelbrot may render the first page
of the document that you send, on your device, in a sandbox without network access (DOCX, XLSX,
PPTX, ODT, ODS and ODP). Encrypted documents get no preview, and received documents are never
rendered.

The dialog shows the image before you send the document, and you can turn off **Include Preview** to
leave it out. An image from the document can be older than it, and a rendered page can look
different from it. In an encrypted room the image is encrypted like the document. A preview image
that the document contains is still part of the file you send, also when the switch is off.

## Link previews

Mandelbrot never opens a link by itself to preview it. A preview comes from one of two places:

* **The sender** (or their bridge) attached it to the message. It is shown in every room and needs
  no preview request; its image is downloaded from your homeserver.
* **Your homeserver** makes it, when Mandelbrot asks (`preview_url`). This only happens when a
  message with an `http` or `https` link is displayed, in a room that is known not to be encrypted.

Asking your homeserver has a cost:

* It learns which link is in the conversation, and when you displayed the message. In an
  unencrypted room it can already read the link. In an encrypted room it cannot, and asking would
  leak a part of the message. So Mandelbrot **never** asks in an encrypted room, nor while it does
  not know yet whether the room is encrypted. No setting changes this.
* It opens the link, so the website sees a visit from your homeserver. It does not see your IP
  address.

Mandelbrot asks for at most three links per message, and never for links that contain a user name
or a password. Previews are kept in memory until you quit. Turn off **Account Settings → Safety →
Privacy → Show Link Previews** to never ask; previews attached by senders are still shown. The
setting is on by default, and applies to this account on this device. When **Media Previews** hides
media in a room, previews from your homeserver have no image.

## Local storage

For each session, Mandelbrot creates a random passphrase and stores it, together with the session's
homeserver, user ID, and device ID, in your system secret storage:

* inside the Flatpak, through the **Secret portal**;
* outside the Flatpak, through the **D-Bus Secret Service** (for example GNOME Keyring).

The passphrase encrypts the session's local Matrix SDK databases (messages, keys, cached state) and
a `tokens` file holding the session's access tokens. Both live in the session's data directory —
for the Flatpak, `~/.var/app/org.tunaos.mandelbrot/data/fractal/<session>/`. Your account password
is used to log in and is not stored.

Messages this device receives are also indexed for search. The index holds decrypted text, so it is
kept in memory only: Mandelbrot does not write it to disk, and it is gone when the app quits.
Searching the messages of a room reads this index and does not send your search text to your
homeserver.

The secret storage is only as strong as what unlocks it. As the [README](../README.md#security-best-practices)
says: use a strong password for your keyring or user session, and lock your screen when you step
away.

Logging out deletes the session's secret and local data and tells the homeserver to end the
session.

## Sessions and devices

* **Account Settings → General → Sessions** lists every session of your account and lets you log
  out of the ones you do not recognise.
* **Link New Device…** in the same place shows a QR code for another device to scan (MSC4108);
  you confirm with a two-digit check code, and encryption is transferred to the new session.

## Files, images, and location

* Images are decoded with [glycin](https://gitlab.gnome.org/GNOME/glycin), which runs image loaders
  in a sandbox, so a malicious image file has less to attack. (The `disable-glycin-sandbox` Meson
  option exists for development builds only; release builds keep the sandbox.)
* The Flatpak has no access to your files: opening and saving files goes through the file chooser
  portal, so the app only sees the files you pick.
* Your location is only sent when you choose to share it from the composer, and is read through
  the location portal.

## Contacts

**New Direct Chat** can offer the contacts of the desktop's address book that have a Matrix ID. The
Flatpak has no access to the address book unless you give it:

```sh
flatpak override --user --talk-name='org.gnome.evolution.dataserver.*' org.tunaos.mandelbrot
```

Flatpak cannot limit this to reading contacts: it lets Mandelbrot read and change all your address
books and calendars. To take the access back, run:

```sh
flatpak override --user --no-talk-name='org.gnome.evolution.dataserver.*' org.tunaos.mandelbrot
```

Restart Mandelbrot after either command. Outside the Flatpak, no permission is needed.

* Contacts are read the first time you open New Direct Chat, kept in memory until Mandelbrot quits,
  and matched on your computer. They are never uploaded.
* Nothing is requested about a contact that is only suggested, so its row has no avatar. When you
  pick a contact, their Matrix ID is used to start the chat.
* The text you type in the search field is sent to your homeserver, which searches its user
  directory. This does not depend on the contacts.

## Calls

Call media is end-to-end encrypted with per-participant keys, sent as Olm-encrypted to-device
messages and rotated when someone leaves. Details and limits are in
[CALLING.md](CALLING.md#security-and-encryption). What stays visible:

* **Call membership is room state**: your `m.call.member` event, including your device ID and the
  LiveKit service URL, is visible to everyone in the room and to the homeservers, even in an
  encrypted room.
* **The LiveKit SFU** sees your IP address, which call you are in, and the volume and timing of
  your (encrypted) media.
* **The `lk-jwt-service`** receives a Matrix OpenID token to prove your Matrix ID before it issues
  an SFU token.

## Flatpak sandbox

`org.tunaos.mandelbrot.json` grants the app:

| Permission | Why |
| --- | --- |
| `--share=network` | Talking to homeservers, identity and media servers, and the call SFU. |
| `--socket=wayland`, `--socket=fallback-x11`, `--share=ipc` | Displaying windows; X11 only when no Wayland session is available. |
| `--socket=pulseaudio` | Playing audio and recording voice messages and call audio. This socket also gives microphone access without a portal prompt. |
| `--device=dri` | GPU-accelerated rendering. |
| `--talk-name=org.tunaos.lifafa` | Exists so that **Send by Mail** in a message's menu and **Schedule Meeting** in a room's menu show only while Lifafa is installed, and so that **Schedule Meeting** can open its event editor. Mandelbrot reads the session bus name lists (`ListNames`, `ListActivatableNames`) once per run. **Send by Mail** calls nothing on Lifafa: the draft opens through the Email portal, and you send it from the mail app. **Schedule Meeting** calls Lifafa's `new-event` action with the room's name and link, and the display names of the joined members only if you turn on **Include member names**, which is off each time. Nothing is saved or sent until you do it in Lifafa. |
| `--talk-name=org.unifiedpush.Distributor.*` | Registering with the UnifiedPush distributor you select. |
| `--talk-name=org.tunaos.portal.Accounts` | "Use My Online Account" when signing in. Where this portal exists, Mandelbrot asks it for your Matrix ID and homeserver only when you press that button, and the portal asks for your consent. No password or token comes from it. |

It does not get home-directory or device access beyond that, nor access to your
[contacts](#contacts). The camera, location, files, secrets,
notifications, and desktop settings go through XDG portals, which ask you or your desktop for
permission. `flatpak info --show-permissions org.tunaos.mandelbrot` lists the permissions of your
installed copy, and `flatpak override --user --show org.tunaos.mandelbrot` shows any local
overrides you added.

## Security updates

* Fixes ship as a new `mandelbrot-v*`
  [GitHub Release](https://github.com/tuna-os/gtk-office-suite/releases) (see
  [RELEASING.md](../RELEASING.md)). An install from [FlatPark](https://flatpark.org) gets it
  through `flatpak update`, after a FlatPark tester has passed it. An install from a release's
  `.flatpak` file does not update itself: install the new file by hand.
* Dependency updates come from Renovate pull requests. `cargo-deny` checks every pull request
  against the RustSec advisory database.
* Upstream Fractal security fixes are merged through the upstream sync process in
  [UPSTREAM.md](UPSTREAM.md).

## Known limitations

* State events, including call memberships, are not end-to-end encrypted (a Matrix protocol
  property).
* Calling is experimental; see [CALLING.md](CALLING.md#known-limitations).
* The `join_call` development example in `matrixrtc/examples/` takes an access token on its command
  line ([#168](https://github.com/tuna-os/mandelbrot/issues/168)). It is a test tool, not part of
  the app; do not use it with a real account's token.

## Notifications and background running

**Account Settings → Notifications → Run in Background** (off by default) asks the XDG
**Background** portal for permission to keep running with the window closed and to autostart with
`--gapplication-service`, keeping the sync service and notifications active.

### UnifiedPush

UnifiedPush wake-ups are off by default. There is no default or pre-filled gateway; push is enabled
only after you choose a distributor and enter an HTTPS gateway URL. The gateway field starts empty;
a URL you previously entered is kept in this session's local settings and restored. Mandelbrot
registers an `event_id_only` pusher with your homeserver, and the project does not host a gateway.
The gateway you choose and your distributor's push server can learn room and event IDs, when pushes
happen, and network metadata. They can also learn other fields included in an `event_id_only`
notification, including unread counts and device/pusher data, as described by the
[Matrix Push Gateway API](https://spec.matrix.org/latest/push-gateway-api/#post_matrixpushv1notify).
They never receive message content. The homeserver stores the pusher, including the host name of
this device.

Turning push off unregisters the token with the distributor and asks the homeserver to delete its
pusher. If the pusher cannot be deleted, its push key is kept locally and the deletion is retried
when Mandelbrot starts again. UnifiedPush is tested with KUnifiedPush's distributor;
other distributors are untested.

End-to-end encryption limits for notifications:

* A notification for an encrypted room is only readable when the room key is already in the local
  store or arrives within `NotificationClient`'s decryption deadline. Otherwise the SDK reports the
  event without a decrypted body, and Mandelbrot shows "New message" with the room name rather than
  guessing content.
* Room keys are fetched through encryption sync, which requires the device to be online and the
  session verified or backed up. A session that has lost its keys cannot preview older encrypted
  messages.
* UnifiedPush wake-ups register with `event_id_only`. The chosen gateway and distributor may see
  the metadata described above, but not message content.

## For contributors

Before opening a pull request that touches security-relevant code:

* Never log access tokens, passphrases, recovery keys, or message content. Debug logs end up in
  public issues.
* Keep secrets in `Zeroizing` types where the surrounding code does (see `src/secret/`), and do
  not write them anywhere except the secret store and the encrypted tokens file.
* Do not add Flatpak `finish-args` when a portal can do the job; explain any new permission in
  the pull request.
* New dependencies must pass `cargo-deny` (`deny.toml`); the `hooks/checks` crate runs it.
* Calling changes must keep the `matrixrtc/` conformance suite green and must not weaken media
  encryption or key rotation.
* If a change fixes a vulnerability, coordinate through a
  [private advisory](https://github.com/tuna-os/gtk-office-suite/security/advisories/new) before
  opening a public pull request.
