# Lifafa changelog

The fork's own changes, newest first. Everything else comes from upstream
through the daily merge and is in Hylki's [CHANGELOG.md](../CHANGELOG.md);
a release's notes list the upstream version merged plus the entries here
since the last tag ([MAINTAINING.md](MAINTAINING.md#releases)).

## Unreleased

- **Fixed: Tuta messages took a minute or more to open.** Opening a
  message the account had not loaded since Lifafa started listed its whole
  folder page first, a request per header, and the background index held
  the account for a minute at a time listing 200 headers per folder just to
  learn its mail ids. Both now ask for one header, which brings the
  folder's ids in seconds, and the index fetches missing mail 25 headers a
  step, so a click waits seconds rather than minutes.

- **Security: Proton mail that should be encrypted is no longer sent in
  cleartext** (#3027). This happened when a contact card pinned the
  recipient's key and said not to encrypt to untrusted keys, and Proton
  offered that same key. The mail is now encrypted and signed. If the card
  asks for encryption and Proton offers only other keys, the send is refused.
  The Proton helper also builds with Go 1.27.5, now the oldest it accepts,
  which fixes three `net/http` advisories.

- **Changed: update alerts are for the Flatpak only** (#3387). Upstream's new
  updater also looks for AppImage, RPM and DEB builds on Hylki's own servers.
  Lifafa has no such builds, so there it offers nothing; an update from them
  would replace Lifafa with Hylki. The Flatpak asks the Flatpak portal, which
  watches the remote Lifafa was installed from.

- **Added: use a Tuta account from GNOME Online Accounts** (#3428). When GNOME
  Online Accounts exports `org.gnome.OnlineAccounts.TunaTuta`, Lifafa offers
  the account for import and forwards its mail operations through `goa-daemon`
  over D-Bus without reading credentials or a keyring session. Streaming
  `watch` is not exposed on that interface, so GOA-backed Tuta accounts fall
  back to the existing polling cadence. One D-Bus connection serves the
  account's requests, and a call `goa-daemon` never answers fails with
  `timeout` after the helper's 100 s limit. Tuta accounts added directly in
  Lifafa and environments without the interface behave unchanged.

- **Fix: a message clicked while many are being tagged** opens ahead of the
  queued chunks, and a Tuta account takes each chunk's labels in batches of
  50, with one notice if the helper refuses.

- **Changed: how a PDF signature is made** (#3397). A signed PDF now has an
  `ETSI.CAdES.detached` signature that names its certificate in a signed
  attribute. gpgsm still picks and checks the certificate, and gpg-agent
  still holds the key. Each PDF is signed twice, so a smartcard that asks
  for its PIN every time asks twice.

- **Added: join a Matrix call from the calendar** (#3283). An event with a
  link to a Matrix room (`matrix:` or matrix.to) has **Join Meeting**. It
  opens the room's call screen in Mandelbrot, where you choose the camera
  and microphone before joining. If you are only invited to the room, it
  opens the invitation instead. Without Mandelbrot the link opens as any
  other. An event that also links to Zoom, Meet or a similar service still
  joins there.

- **Added: dictate a quick reply** (#3040). With **Dictate quick replies**
  on in Settings → Privacy (it is off by default), the Quick Reply window
  has a microphone button. The recording goes to an OpenAI-compatible
  transcription server, on this computer unless you allow a remote one,
  and the text lands in the reply for you to edit. It is never sent for
  you. On Tuna, with the Dictation input source enabled, the button is not
  shown, because the text field already takes dictation. Building Lifafa now
  needs the GStreamer headers
  ([BUILDING.md](../docs/BUILDING.md)).

- **Fixed: a Tuta or Proton account could look added when it was not.**
  Sign In only checks the password and opens a session; Save is what adds
  the account. After a sign-in the editor said "signed in" and nothing
  more, so closing it lost the account and its session. It now says to
  press Save.

- **Fixed: a message could leave a Tuta or Proton account without the
  signature or encryption you asked for.** OpenPGP signing and encryption
  and S/MIME signing do not work on these accounts, because the provider
  builds the mail itself. Send refused an OpenPGP message, but its copy
  stayed in the Outbox and went out the next time the Outbox was sent:
  the text with the signature as a loose file, or an empty message with
  the encrypted text attached. Send Later and quitting during Undo Send
  queued such a message with no refusal, and an S/MIME signature was
  dropped on every send. All of these are now refused. The message stays
  in the Outbox with the reason until you open it and turn signing or
  encryption off.
- **Fixed: Proton mail went to a key other than the one you pinned.** When
  a Proton contact pins a key and Proton's key server offers only another
  key for that address, the helper encrypted to the server's key and
  reported the mail as sent. It did the same with a pinned key its owner
  had retired. Both sends are now refused and shown as failed, until the
  contact pins a key that is in use. A message whose HTML has a `head`
  start tag and no end tag also no longer reaches a plain-text recipient
  empty. The helper is proton-unofficial-sdk 0.1.4, built with Go 1.26.11.
- **Changed: D-Bus through zbus 6** (#2027). zbus 6 drops its blocking
  API; the calls Lifafa makes from plain threads (GNOME Online Accounts,
  Evolution Data Server contacts, the settings portal, logind, the
  launcher badge) now run zbus's async calls to completion on the same
  thread, and the signal watchers wait on async streams. Nothing a user
  does changes.
- **Fixed: confidential Tuta mail sent from the Outbox went out as
  ordinary mail.** A message with **Confidential** on that waited in the
  Outbox (Send Later, a send that failed, quitting during Undo Send) lost
  that choice, and reached addresses outside Tuta unencrypted, without
  the password. The Outbox now keeps the choice and sends by it. A message
  that an older build queued has no choice recorded: if it goes outside
  Tuta it stays in the Outbox with an error until you open it and choose
  how it goes. Mail to Tuta addresses only was always encrypted.
- **Fixed: AI agents could read end-to-end encrypted Tuta and Proton
  mail.** Settings says agents cannot read encrypted mail, which held for
  OpenPGP mail only. In a shared Tuta or Proton account an agent got the
  text, the preview and the files of mail that arrived end-to-end
  encrypted, and saw into a composer with Confidential on. Such mail is
  now kept from agents as OpenPGP mail is, and so is that composer: see
  [AI agents and end-to-end encrypted mail](ACCOUNTS.md#ai-agents-and-end-to-end-encrypted-mail).
- **Fixed: Proton mail to a contact who must get encrypted mail.** A
  Proton contact can demand encryption to a key you pinned. The helper
  skipped that setting when the contact spelled the address in another
  case than the message, or when the contact's signature did not verify,
  and the mail went out unencrypted. It now applies the setting in the
  first case and refuses to send in the second. The helper is
  proton-unofficial-sdk 0.1.3, built with Go 1.26.11.
- **Added: updates through `flatpak update`.** Lifafa is published as a
  signed Flatpak repository on GitHub Pages; install it with
  `flatpak install --user https://tuna-os.github.io/lifafa/org.tunaos.lifafa.flatpakref`.
  The release bundles now update from that repository too. An install made
  from a v1.47.1-tuna5 or earlier bundle never updates: switch it over as
  [Updates](README.md#updates) shows, keeping its accounts and settings.
- **Changed: the repository is now tuna-os/lifafa.** The About window's
  source link points at [tuna-os/lifafa](https://github.com/tuna-os/lifafa),
  and its bug tracker, the welcome page and the metainfo send problems to
  [its issues](https://github.com/tuna-os/lifafa/issues) instead of the
  office suite's tracker.
- **Added: confidential Tuta mail to anyone.** A Tuta account's composer
  has a **Confidential** toggle, on by default as in Tuta (Settings →
  Accounts → **Send confidential by default**). Confidential mail to an
  address outside Tuta is end-to-end encrypted behind a password, read in
  Tuta's web app: each recipient's pill shows its password state, and
  **Passwords** lists them with Tuta's strength check. Passwords are kept
  in your Tuta contacts, never in the Outbox or a draft. With Confidential
  off, sending outside Tuta asks first. See
  [Confidential mail and passwords](ACCOUNTS.md#confidential-mail-and-passwords).
- **Added: Tuta accounts.** Tuta has no IMAP, so a Tuta account goes through
  `hylki-tuta`, a helper built on Tuta's own SDK. Choose **Tuta** in the
  Provider list and sign in with the address and password; an account with
  an authenticator app is asked for its code next. Hylki keeps the session in
  the keyring, never the password. Folders, reading, read state, moving and
  sending work, and mail between Tuta accounts is end-to-end encrypted as in
  Tuta's own app. Folders are made, renamed, moved and deleted on the server, drafts
  and templates are Tuta drafts, tags are Tuta labels, mail is deleted for
  good from the Trash and Spam, snoozing and undoing a move work, new mail
  is pushed, mail moved or copied in from another account is imported as
  Tuta's own app imports a mail file, and a reply or forward joins the
  conversation it answers in Tuta's own app. Stars stay on this computer, and
  security keys are not supported. See [Tuta](ACCOUNTS.md#tuta).
- **Added: Proton Mail accounts without Bridge.** Choose **Proton Mail** in
  the Provider list and sign in with the address and password; Hylki goes
  through `hylki-proton`, a helper built on Proton's own libraries, so Proton
  Mail Bridge is not needed. An account with an authenticator app is asked
  for its code next, a two-password account for its mailbox password, and
  when Proton wants a CAPTCHA solved its own verification page opens in a
  private window and the sign-in carries on once it is solved. Hylki keeps
  the session in the keyring, never a password. Folders, labels, reading,
  read state, stars, moving and sending work; mail to Proton addresses is
  end-to-end encrypted. New mail is polled for, search runs on this computer,
  and security keys are not supported. The **Proton Mail (Bridge)** provider
  is unchanged. See [Proton Mail](ACCOUNTS.md#proton-mail).
