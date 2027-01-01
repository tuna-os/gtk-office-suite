# Notifications while Mandelbrot is closed

Design note for #1966 (part of #1962; feeds B4/B5 in
`docs/INTEGRATION-PLAN.md`). It records the "check first" comparison, what
`NotificationClient` gives us, the E2EE limits, and what a UnifiedPush wake-up
path needs. Steps 1–3 below are implemented, and so is the core of UnifiedPush
(step 4, #3175), including its account settings controls.

## Today

`Session::init_notifications` (`src/session/mod.rs`) calls
`Client::register_notification_handler`. The SDK runs its push rules over
events that arrive through sync and calls the handler only for events whose
actions say "notify". So notifications exist only while the app runs and
syncs. `Notifications::show_push` (`src/session/notifications/mod.rs`) then
draws the notification.

## Check first: does `NotificationClient` decide the same thing?

`show_push` makes no mention/DM decision of its own. It reads
`room.direct_member().is_some()` only to choose the body text (show the sender
name in group rooms). Whether to notify at all was already decided by the SDK's
push rules before the handler ran.

`NotificationClient::get_notification` (matrix-sdk-ui 0.19) evaluates the same
push rules and returns:

| `NotificationStatus` | What the app does |
|---|---|
| `Event(item)` | Show it. `item.actions`, `is_noisy`, `has_mention`, `is_direct_message_room`, `room_computed_display_name` replace the room lookups `show_push` does today. |
| `EventFilteredOut` | Push rules or an ignored sender said no. Show nothing. |
| `EventRedacted` | Show nothing. |
| `EventNotFound` | Show nothing, log it. |

So the two paths agree on _whether_ to notify, because both use push rules.
Differences to handle when switching the closed-app path over:

* **No double notification.** While the app runs, the sync handler fires and
  a push may also arrive. Both must map to the same notification id. `show_push`
  already uses `{session_id}//{matrix uri incl. event id}` as the id, and GIO
  replaces a notification with the same id, so the rule is: always build the id
  from the event id, never from the source.
* **Invites and calls.** `show_push` also handles invites and call
  notifications through `AnySyncOrStrippedTimelineEvent`. `NotificationItem`
  carries `NotificationEvent::Invite` and `Timeline`, so the same body builders
  (`message_notification_body`, `incoming_call_notification_body`,
  `own_invite_notification_body`) can take the item's event unchanged.
* **Window-active suppression** (no notification for the open room) stays in
  the app; the SDK knows nothing about the UI.

Implementation plan: split `show_push` into a resolve step (room, sender, icon)
and a draw step that takes plain data (title, body, room uri, event id,
is_call). Both the sync handler and the `NotificationClient` path call the draw
step. The body builders are already GTK-free and have tests.

## Reply from a notification

A notification about a message has a **Reply** button, unless our own user cannot send messages in
the room (`src/session/notifications/reply.rs`, #3264). A reply to an edit goes to the edited
message, and there is no Reply button if that message cannot be loaded.

* **With a reply field.** When background running is on (`run-in-background`) and the shell lists
  the button purpose `im.reply-with-text` in the `SupportedOptions` of the notification portal
  (version 2), the notification goes through the portal directly, because `GNotification` cannot set
  a purpose. `suite_common::notification_portal` asks the shell once at startup, for Lifafa too. The
  typed text comes back with `ActionInvoked` and is sent without opening a window, as a reply to the
  message, in its thread if it has one.
* **Without it**, also when background running is off, which is the default. The button activates
  `app.reply-to-message`, which shows the room, or the thread, with the composer focused.
* **When it cannot be sent**, the text goes to the composer of that conversation, after any draft
  that is already there, and a notification with the whole text says so.

The text is never only in memory while the reply is being sent. It is first written to the store of
the session (`src/session/notifications/unsent_replies.rs`), and it is removed from there when the
reply was sent, or when the draft of the composer that has it was saved. A composer takes the unsent
replies of its conversation when it is opened and when a new one fails, but not while its text is
about to be replaced: it waits until its draft is restored, its message is sent, and the edit in
progress is done or cancelled.

Closing the last window does not end Mandelbrot while a reply is being sent. Quitting does; then the
"Could not send reply" notification is shown for the replies that were on their way. If the server
got such a reply after all, sending the text in the composer would duplicate it.

The portal emits `ActionInvoked` to every application, so a reply only counts when the notification
has an ID that starts with the ID of one of our sessions.

A reply typed after Mandelbrot has quit would be lost. The portal also does not say which
notifications the user dismissed, and posting a dismissed one again shows it again. So there is only
a reply field while background running is on, and closing the window does not end Mandelbrot. Without
it, quitting posts nothing.

With background running on, an explicit Quit, or turning it off and then closing the window, can
still leave reply fields behind. Quitting then replaces each of them with a notification with the
same ID and a plain Reply button, which opens Mandelbrot at the conversation. Known limit: this also
shows again the ones that were dismissed.

`fallback_focuses_the_composer` tests the fallback in the real widgets, and
`application_waits_for_the_reply` the end of the application. Each runs itself again in a process of
its own, with our GSettings schemas, which it compiles, and without the session bus. Like other
widget tests, they need the resources that Meson builds.

## Shared notification policy

`notification-policy` in the suite's shared GSettings schema, `org.tunaos.suite`, is one choice for
every app of the suite. Mandelbrot reads it in `src/session/notifications/notification_policy.rs`,
for both paths above. The "Notify About" row of the Notifications page in the account settings sets
it, for the whole app rather than for one account, and it can also be set from a terminal:

```sh
gsettings set org.tunaos.suite notification-policy mentions
```

The choice is shared with the other apps of the suite only where the settings are in dconf. The
Flatpak has no dconf access, so GLib keeps the value in a keyfile private to Mandelbrot: the choice
applies to Mandelbrot only, and the other apps keep their own. The row's subtitle says which of the
two applies. The row is insensitive while the key is not writable, and hidden when the schema is not
installed.

It can only silence. It is asked after the push rules and the account and session switches said yes,
so it never adds a notification.

| Notification | `all` (default) | `mentions` | `none` |
|---|---|---|---|
| Message in a direct chat | shown | shown | silenced |
| Message that mentions you, or matches a keyword | shown | shown | silenced |
| Reply to one of your messages | shown | shown | silenced |
| Any other message | shown | silenced | silenced |
| Invite for you | shown | shown | silenced |
| Incoming call | shown | shown | shown |

* **Calls ring under every policy.** A message can be read later; a call that does not ring is
  missed. To silence calls too, turn notifications off for the account or the session, or use the
  desktop's Do Not Disturb.
* Identity verification requests do not ask the policy either: they are part of account security.
* A mention is what the push rules highlight, so keywords count. A message that could not be
  decrypted cannot be recognised as a mention, nor can one whose push actions the SDK could not
  determine: outside direct chats, `mentions` silences them, unless they reply to you.
* A change applies without a restart, to every notification that is not on screen yet: the policy is
  asked last, right before a notification is shown. Notifications already on screen stay.
* Unread and highlight counts come from the SDK and do not depend on the policy.

## Keeping keys current

`NotificationProcessSetup::SingleProcess { sync_service }` is the right mode:
a pushed event wakes the same process that owns the `SyncService`, whose
`EncryptionSyncService` keeps room keys current. `MultipleProcesses` (a
separate notification process) needs a cross-process store lock and is only
worth it if the wake-up runs as its own binary. Do not choose it for a
`--gapplication-service` background instance.

## E2EE limits

* A notification for an encrypted room is only readable when the room key is
  already in the store or arrives within the client's decryption deadline
  (`NotificationClientTimeouts`). Otherwise the SDK reports the event without
  a body; show "New message" with the room name, never a placeholder that looks
  like content.
* Keys are fetched through the encryption sync, which needs the device to be
  online and the session verified/backed up. A session that has lost its keys
  cannot preview old messages.
* The Matrix Push Gateway API requires an `event_id_only` notification to
  include `event_id`, `room_id`, `counts`, and `devices`. It does not include
  event content. Gateways and distributor push servers can still learn those
  fields, push timing, and network metadata.

## Background portal (B5)

`ashpd` 0.14 is already a dependency (`src/session/call/screen.rs` uses the
screencast portal). `ashpd::desktop::background::Background::request()` asks
the portal for permission to run with no window and optionally autostart.
Proposed behaviour:

1. A "Run in background" switch in preferences, off by default, matching
   Lifafa's setting (`lifafa/src/ui/preferences`).
2. Turning it on calls the portal; if denied, the switch returns to off with a
   toast. The result is stored in GSettings.
3. Closing the last window with the switch on hides rather than quits, and
   `Application::hold()` keeps the process (and the sync service) alive.
4. Autostart is requested with `--gapplication-service` so no window opens at
   login.

The Flatpak needs no extra permission for the portal. Verification needs a
real session (portal dialogs, GNOME's background-apps list); it cannot be
checked in CI.

## UnifiedPush: a wake-up path with no polling

### Decision: no default gateway

Mandelbrot ships **no default push gateway**, and names no public one as a
default or pre-filled value. Push is off until the user chooses a distributor
and enters a gateway URL (`https` only). Registration always uses
`event_id_only`. The project hosts no gateway.

### The parts

1. **A distributor on the device**, which speaks the UnifiedPush D-Bus API. The
   app registers a token and receives an endpoint URL.
2. **A push gateway.** Homeservers do not talk to UnifiedPush endpoints
   directly. They POST the Matrix Push Gateway API to the URL set on the
   pusher, and the gateway forwards it to the endpoint. The path is normally
   `/_matrix/push/v1/notify`, and homeservers may refuse any other.
3. **A pusher** on the homeserver: `kind: http`, `event_id_only`, the gateway
   URL, and the endpoint as `pushkey`.
4. **Wake-up.** The distributor activates Mandelbrot over D-Bus, and the app
   resolves the event ID through `NotificationClient`. No polling.

### What is built

`src/unified_push/` exports the connector `org.unifiedpush.Connector1` at
`/org/unifiedpush/Connector`. A `Message` with a known token and a payload that
names an event activates `app.push-notification`. It also has the calls to a
distributor (`org.unifiedpush.Distributor1`), the validation of the gateway URL
and the pusher.

The registration lifecycle (`src/unified_push/lifecycle.rs`) enables and
disables push for a session. **Account Settings → Notifications → Push
Notifications** lists the distributors available on the session bus, keeps
the gateway empty by default, and only enables the switch for a selected
distributor and a valid HTTPS gateway. While enabled, the distributor and
gateway controls are locked; turn push off before changing either. The page
restores the saved distributor, gateway, and enabled state when reopened. The
user's distributor and gateway choices are kept in the session settings even
when push is off.

* The token and endpoint of an enabled registration are saved in `push.json`
  in its data directory, readable only by its owner (0600), and removed with
  that directory on logout. The token and endpoint are capabilities, so they
  are in neither GSettings nor the logs.
* The saved registrations are loaded before the connector is exported, so a
  distributor that starts the app finds its token. Each is registered again with
  the same token at every start. With none, nothing is called.
* `NewEndpoint` sets the pusher, after deleting the one of a previous endpoint.
  An endpoint over 512 bytes, the longest `pushkey`, is refused, and the pusher
  of the previous one is deleted. What arrives before the session is ready is
  handled once it is, within 60 seconds; a pusher missed that way is set after
  the next start.
* Disabling, `Unregistered`, a failed registration and logout delete the pusher.
  A delete that cannot be done (no ready session, or a failed request) stays in
  `push.json` with the push key, and is tried again after the next start. The
  saved state is removed once no pusher is left.
* Logout deletes the pusher while the access token is still valid, waits for it
  at most 10 seconds, and then removes the saved state with the data of the
  session. A pusher that could not be deleted by then is left to the homeserver,
  which drops the pushers of a logged out device.

`data/meson.build` installs `org.tunaos.mandelbrot.service` under
`datadir/dbus-1/services`, with the same application ID used by the app. This
is the standard D-Bus service location included in the Flatpak export, so the
distributor can activate Mandelbrot without another service-file change.

The Flatpak grants only `--talk-name=org.unifiedpush.Distributor.*` so the app
can call the selected distributor's D-Bus API. The Matrix Push Gateway API
specifies that `event_id_only` requests include `event_id`, `room_id`, `counts`,
and `devices`; no event content is required or sent by this format.

This is version 1 of the interfaces, with the signatures of the introspection
files of `KUnifiedPush`. The current specification also has version 2
(`Connector2`, `Distributor2`), which is not implemented. Neither side was
tried against a real distributor.

Version 2 is deferred, on purpose: version 1 stays until a trial with a real
distributor, or a distributor that users need, shows that version 2 is
required.

### End-to-end test against a real distributor

`tests/e2e/run-gui-unifiedpush.sh` runs the Flatpak bundle with KUnifiedPush's
distributor, unmodified, from the host's `kunifiedpush` package. A local ntfy
is its push server and the Matrix gateway, behind nginx with the test CA, which
only the test stack's Synapse trusts (`tests/e2e/compose-unifiedpush.yml`). It
turns push on in Account Settings, checks the `event_id_only` pusher, quits the
app, has a bot send a DM, checks that the distributor starts the app and that
there is exactly one notification, then turns push off and checks that the
pusher is gone. The non-gating `gui-unifiedpush` job in `mandelbrot.yml` runs
it.

```sh
cd tests/e2e
./run-gui-unifiedpush.sh path/to/Mandelbrot.flatpak
```

The whole script has not passed yet. Without the app (no Flatpak bundle could
be built), the rest was tried once: KUnifiedPush's distributor 26.12 from
Fedora, ntfy 2.41.0 and Synapse 1.167.1, with a small D-Bus connector in the
app's place. The distributor registered it, Synapse pushed to ntfy over https,
and the distributor started the stopped connector over D-Bus and delivered the
`event_id_only` payload. That says nothing about the app's side.

### What remains

* A passing run of `run-gui-unifiedpush.sh`: the app has not yet been tried
  against a real distributor.
* Version 2, only once a trial or a needed distributor shows it is required.

## Status and manual verification

1. Done: `show_push` is split into `resolve_push_notification` (unit-tested) and
   `present_resolved_notification`.
2. Done: **Account Settings → Notifications → Run in Background** calls the
   Background portal (`ashpd::desktop::background::Background::request()` with
   `--gapplication-service`), stores the result in `run-in-background`, hides
   on window close, and holds the `Application`.
3. Done: `Notifications::show_push_for_event` (wired via `app.push-notification`)
   resolves `(room_id, event_id)` through `NotificationClient` with
   `NotificationProcessSetup::SingleProcess { sync_service }` and the
   event-ID deduplication rule above. E2EE limits are documented in `PRIVACY.md`.
4. Done for version 1: the core, registration lifecycle, and settings controls
   of UnifiedPush (see above). The real-distributor e2e exists but has not
   passed yet. Version 2 is deferred until a trial or a needed distributor
   shows it is required.

Step 2 and the sync-driven notification path (which shares the
resolve/dedup rule with step 3, but does not call `app.push-notification`) are checked end to end by
`tests/e2e/run-gui-background-notification.sh`. It runs the Flatpak bundle
headlessly against the local synapse stack, sets `run-in-background` directly
(there is no portal UI to answer), closes the window, then has a bot send a DM
message and a group @mention. It asserts that each raises exactly one
notification containing the text (watched with `dbus-monitor` on the portal's
`AddNotification` and `org.freedesktop.Notifications.Notify`), and that opening
the room shows it:

```sh
cd tests/e2e
./run-gui-background-notification.sh path/to/Mandelbrot.flatpak
```

It needs the host packages listed in `tests/gui/headless-session.sh`. The
non-gating `gui-background-notification` job in `mandelbrot.yml` runs it
against the bundle that workflow builds. Its earlier CI runs failed first in
the UI driver's login step and then at opening the room, because `open-room`
refused room version 12 IDs, which have no server name.
`gui-background-notification` passed on commit e69cb4b0: the backgrounded app
raised one notification each for a direct message and a group mention, and
`open-room` showed the right room. The job is non-gating. The test sets the
GSetting directly instead of going through the portal dialog, and opens the
room through `open-room` instead of clicking the notification. An encrypted
room is not covered (the bot has no crypto stack); see the E2EE limits in
`PRIVACY.md`.
