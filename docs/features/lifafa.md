# Lifafa

Email. IMAP, POP3 and JMAP, Microsoft 365 over Graph, and Tuta and Proton
Mail accounts without a bridge. Lifafa is [Hylki](https://github.com/hyprlab/hylki)
by hyprlab, built from the soft fork in `lifafa/`: the fork adds the Tuta
and Proton accounts and the suite's name, icon and packaging, and follows
upstream for everything else ([fork README](../../lifafa/fork/README.md)).

Its full feature list is upstream's [FEATURES.md](../../lifafa/docs/FEATURES.md),
and the manual is [DOCUMENTATION.md](../../lifafa/docs/DOCUMENTATION.md).
Both are Hylki's and say "Hylki"; in the suite build the app is called
Lifafa. This page is the overview, plus what Lifafa does with the rest of
the suite.

> [!NOTE]
> No screenshots yet: a mail client's screens need a signed-in account, so
> they can't be captured by the [feature tour](README.md#how-the-screenshots-are-made)
> the way the office apps' are. See [Screenshots](#screenshots) for how they
> are taken.

## Accounts

- **Tuta and Proton Mail**, signed in directly: Tuta through a helper built
  on Tuta's own SDK, Proton through one built on Proton's own libraries,
  with mail to Proton addresses end-to-end encrypted. Lifafa keeps the
  session, never the password. Neither provider endorses third-party
  clients built this way. See [ACCOUNTS.md](../../lifafa/fork/ACCOUNTS.md).
- **IMAP, POP3 and JMAP** (Stalwart, Fastmail), each on its own background
  worker, with one *Inboxes* view across them all.
- **Microsoft and Google** over OAuth 2.0, and any account already set up
  in GNOME Online Accounts.
- **On This Computer:** local Maildir folders for an archive, or for mail
  imported from Evolution, Dovecot or mbox files.

## Mail

- **Whole-mailbox sync and search**, with `from:`, `to:`, `in:` and
  `has:attachment`, and two-way sync of moves, deletions and flags.
- **Conversations across folders**, including your replies from Sent.
- **Filters, tags and smart folders**; snooze, send later, undo send and an
  outbox that retries a failed send.
- **An attachment gallery** for an account or folder, and deleting one
  attachment from the server while keeping the message.

## Writing

- **Rich text, Markdown, HTML or plain text**, per message, with
  signatures, templates and drafts.
- **Spell, grammar and style checking**, run on this computer.
- **Mail merge** from a CSV file or a contact group.
- **Cloud attachments** to Nextcloud, ownCloud, OpenCloud, Seafile,
  OneDrive or Dropbox, as a share link.

## Reading

- **Remote content blocked by default**, with per-sender allow and block
  lists, and **Reader View**, which strips a message down to its text.
- **OpenPGP and S/MIME** through the GnuPG already on the computer, and
  DKIM, SPF and DMARC checked on arrival.
- **Meeting invitations** answered from the message, and events and tasks
  made from mail.

## With the rest of the suite

- **Send by Email** in Letters, Tables and Decks (and **Send as PDF by
  Email** in Letters and Decks) opens a new Lifafa message with the
  document attached, through the desktop's Email portal
  ([INTEGRATION-PLAN A1](../INTEGRATION-PLAN.md)).
- **Join Meeting** on a calendar event with a Matrix room link opens the
  room's call screen in Mandelbrot. Nothing is joined, and the camera stays
  off, until you choose to there.
- **Runs in the background** when asked, through the Background portal,
  so mail keeps arriving with the window closed.
- **The suite's icon and name**, installed as `org.tunaos.lifafa` beside
  upstream Hylki without sharing any of its state.

## Screenshots

Lifafa is not in the feature tour yet. Until it is, screenshots are taken by
hand from a Flatpak build of `main`:

1. Build and install it as the fork README's
   [Building](../../lifafa/fork/README.md#building) section describes.
2. Sign in to a test account (never a personal one), with the window at its
   default size and the system in light mode.
3. Take each screen with the GNOME screenshot tool's window mode, and save it
   as `docs/features/img/lifafa-<feature>.png`.
4. Embed it here under its heading with a one-line caption, and use the same
   files for the metainfo screenshots (#2842).

What blocks automation is the account, not the capture: a tour stop needs a
mailbox in a known state. A local Stalwart server seeded with fixture mail,
as the Tuta and Proton tests already fake their helpers, is the likely way.
That is tracked in #2846.
