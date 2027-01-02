# Decision record: per-room memory

* Status: proposed (issue #3507, which stays open)
* Compared against: `matrix-sdk` 0.21.0, `matrix-sdk-ui` 0.21.0 and `tokio`
  1.54.1, the versions `Cargo.lock` pins. Source paths below without a
  `src/` prefix of the app belong to these crates. App paths are relative to
  `mandelbrot/src/`.

## Marks and units

Each number is one of:

* **(measured)**: from the probe described under [Method](#method).
* **(computed)**: arithmetic on measured sizes or on the source. Not observed
  in the app.
* **(maintainer)**: from the maintainer's comments on #3507, on build
  `a7b14970` (`matrix-sdk` 0.20.1) with 2400 rooms.

MB here is 1,000,000 bytes. The maintainer's heap MB look like MiB
(2,470 × 26,224 bytes is 64.8 MB, or 61.8 MiB, reported as 62 MB), so where
the two are compared, both units are given.

## Decision

1. **Mandelbrot does not carry a vendored copy of `matrix-sdk` or
   `matrix-sdk-ui` for this saving**, which was estimated at about 8%
   (maintainer).
2. **The preferred route is an upstream change.** None has been posted or
   filed.
3. **That change should not be "box the update channel's payload".** The
   measurements below show the large allocation is the future of the send
   queue's task, not the channel. Boxing the payload saves about 1%
   (computed).
4. **The channel capacity stays at 32.**

## What one room's send queue allocates

One `room.send_queue()` call on a room that has no queue yet makes 19
allocations, 32,912 bytes in total (measured). Two of them matter:

| Allocation | Bytes (measured) | At 2400 rooms (computed) |
|---|---|---|
| Buffer of `broadcast::channel(32)` of `RoomSendQueueUpdate` (`send_queue/mod.rs:545`) | 5,632 (5,768 with the channel's other allocations) | 13.8 MB, 13.2 MiB |
| Boxed future of `RoomSendQueue::sending_task` (`send_queue/mod.rs:553`) | 26,272 | 63.1 MB, 60.1 MiB |
| Everything above and the rest | 32,912 | 79.0 MB, 75.3 MiB |

The same probe on `matrix-sdk` 0.20.1 gives 26,256 and 32,896 bytes
(measured).

### Where this differs from the heap figures

* The maintainer attributed about 2,470 allocations of 26,224 bytes, 62 MB, to
  the channel. The channel buffer is 5,632 bytes on both 0.20.1 and 0.21.0. The
  allocation of about 26 KB is the task's future (a backtrace in the probe
  shows `tokio::spawn` boxing it). The probe's figure for 0.20.1 is 32 bytes
  from the maintainer's; the probe is a debug build on another commit of the
  app, and the difference was not traced.
* The maintainer's total for the per-room send queue, 79 MB, agrees with the
  32,912 bytes per room above to within the units (75.3 MiB).
* 2,470 allocations for 2400 rooms is not explained here.
* The estimate of "about 60 MB (8%)" from boxing the payload does not hold.

### Why the task is that large

From the compiler's type layouts (`-Zprint-type-sizes`, measured):

* `sending_task`'s future is 13,080 bytes. Its largest await is
  `QueueStorage::apply_dependent_requests` (11,304), then
  `EventCache::room` (8,560),
  `RoomEventCache::insert_sent_event_from_send_queue` (8,280) and
  `handle_request` (4,872).
* `TaskMonitor::spawn_task_internal` (`matrix-sdk-common`,
  `task_monitor.rs:302`) wraps it in an `async move` block that stores it
  **twice**, once as the captured variable and once as the future being
  awaited: 26,232 bytes. `tracing`'s wrapper adds 40.

### Public types of the update (measured, `size_of` in bytes)

| Type | Bytes |
|---|---|
| `RoomSendQueueUpdate` | 152 |
| `LocalEcho` | 152 |
| `LocalEchoContent` | 136 |
| `SendHandle` | 56 |
| `RoomSendQueue` | 8 |
| `SerializableEventContent` | 40 |
| `Option<QueueWedgeError>` | 32 |
| `Option<MediaSource>` | 24 |
| `MediaSource` | 16 |
| `EncryptedFile` | 96 |
| `AbstractProgress` | 16 |
| `OwnedTransactionId`, `OwnedEventId`, `OwnedMxcUri` | 16 |
| `Arc<matrix_sdk::Error>` | 8 |

There is no `SendReactionHandle` in 0.21.0: `LocalEchoContent::React` holds a
`SendHandle`.

The channel has 32 slots (tokio rounds the capacity up to a power of two and
allocates all of them). A slot is the value plus 24 bytes: 176 bytes, so 5,632
per room (measured).

## Options for the send queue

### (a) Box the large payload

The field is the `LocalEcho` of `RoomSendQueueUpdate::NewLocalEvent`
(`send_queue/mod.rs:2910`): `NewLocalEvent(Box<LocalEcho>)`. A copy of the
enum with that one change is 64 bytes, and its channel buffer 2,816 bytes
(measured). The saving is 2,816 bytes per room, **6.8 MB at 2400 rooms**
(computed), about 1% of the 742 MB process (maintainer).

Code that would change too:

* `matrix-sdk` builds the variant in `send_queue/mod.rs:646`, `:726`, `:3457`,
  `send_queue/upload.rs:362`, `:501` and
  `latest_events/latest_event/mod.rs:707`, and reads it in
  `latest_events/latest_event/builder.rs:203` (a nested pattern, which cannot
  go through a `Box`) and `event_cache/tasks.rs:282`.
* `matrix-sdk-ui` matches it in `timeline/controller/mod.rs:1440` and passes
  the echo on by value.
* The app destructures it in `launcher_entry.rs:193`, also a nested pattern,
  so the app needs a change.

### (b) Lower the capacity

| Capacity | Buffer (measured) | Saving at 2400 rooms (computed) |
|---|---|---|
| 16 | 2,816 | 6.8 MB |
| 8 | 1,408 | 10.1 MB |
| 4 | 704 | 11.8 MB |

Rejected. Neither reader recovers what it misses:

* `room_send_queue_update_task` (`matrix-sdk-ui`, `timeline/tasks.rs:384`)
  logs a warning on `Lagged` and drops the missed updates. A lost
  `NewLocalEvent` means the sent message is not shown until it comes back from
  the server. A lost `SentEvent` or `SendError` leaves its state wrong.
* `watch_send_queue` (`session/room/mod.rs:1951`) rebuilds the list of uploads
  from the queue's content. It does not get the missed update back, so a lost
  recoverable `SendError` means it does not schedule the retry.
* The app turns on upload progress (`session/lifecycle.rs:195`), which sends a
  `MediaUpload` update for each step of an upload into the same channel
  (`send_queue/progress.rs:227`). That is the burst that fills it.

### (c) Leave it until upstream changes it

**Chosen**, as the decision above says. The upstream changes worth proposing
are to the future. These savings are **rough estimates computed from the type
layouts; none was built or measured**:

| Upstream change | Saving per room | At 2400 rooms |
|---|---|---|
| Box the future in `spawn_task_internal` before wrapping it, so it is not stored twice | about 13 KB | about 31 MB |
| Box the `apply_dependent_requests`, `EventCache::room` and `insert_sent_event_from_send_queue` awaits in `sending_task` | about 13 KB | about 31 MB |
| Both | about 19 KB | about 47 MB, about 6% |

The first is the smaller change. It also applies to every other task started
through the task monitor, including the timeline's; what that saves was not
measured. Boxing `NewLocalEvent` could be added to either, for 6.8 MB.

## Lazy timelines

Each room creates its live timeline when it is set up
(`session/room/mod.rs:430`). The maintainer's heap profile puts 150 MB in the
per-room SDK and app timelines.

**A hazard for any lazy design:** `Timeline::matrix_timeline()` panics until
the SDK timeline has been built (`session/room/timeline/mod.rs:385`), and it
is built asynchronously. A getter that creates the timeline on first use is not
enough for callers that use the SDK timeline at once.

### What needs the live timeline of a room that has not been opened

| Need | Where | Replacement |
|---|---|---|
| Read-change trigger: the only thing that calls the unread update for a room | `session/room/mod.rs:1529`; emitted at `session/room/timeline/mod.rs:575` and from the read-receipt stream | The room info subscription (`session/room/imp/info_sync.rs:13`), which already runs for every room |
| Unread state | `session/room/mod.rs:1684`, `session/room/timeline/mod.rs:1254` | `Room::num_unread_messages()` and `is_marked_unread()`. The event cache computes the count (`event_cache/caches/room/state.rs:732`). Its rules may differ from `Event::counts_as_unread` |
| Highlight and notification count | `session/room/mod.rs:1706` | No change to the function: it reads `unread_notification_counts()` and `num_unread_notifications()`. It needs `is_read` from the row above |
| Marked as unread | `session/room/mod.rs:1656` calls the trigger handler, which takes the timeline before it looks at the mark (`:1680`) | Take the timeline only if the room is not marked and the timeline exists |
| Latest activity and message preview | `session/room/mod.rs:519`, `session/room_list/mod.rs:249` | None needed: both use the SDK's latest events and the event cache |
| Notifications | Raised from SDK handlers, not the timeline. Withdrawing read ones uses it (`session/notifications/mod.rs:884`) | Create the timeline and wait for it. Only rooms with a tracked notification get this far |
| Preload | `session/room/mod.rs:470` | Skip it. The first opening of the room then loads its history |
| Marking as read from the sidebar, without opening the room | `session/room/mod.rs:2316` | Create the timeline and wait until it is ready |
| Bridge delivery status and bridge media updates | `session/room/imp/bridge_sync.rs:254`, `session/room/imp/bridge_content.rs:178` | Skip if there is no timeline. The status is stored and read when the event is built |
| Member activity, restored when members load | `session/room/member_list.rs:211` | Skip if there is no timeline. Members are then ordered by less history until the room is opened |
| Redactable events of a member | `session/room/member.rs:307`, used by `components/user_page.rs:587` and `:656` | Create on use. The list holds only loaded events, as it does today |
| Typing row | `session/room/timeline/mod.rs:160` | None needed: connected when the timeline is created |
| Send queue | The timeline subscribes (`matrix-sdk-ui`, `timeline/builder.rs:228`), and so does the app (`session/room/mod.rs:437`, `:1951`) | See the second slice below |
| Opened room, thread or focused view, search result, poll vote, sharing | `session_view/content.rs:274`, `session_view/room_history/mod.rs:1366`, `:1481`, `:1541`, `session_view/room_history/search_panel.rs:405`, `:699`, `session_view/room_history/message_row/poll.rs:323`, `session/room/timeline/mod.rs:1158` | Create on use. Poll votes are cast in an opened room; the sharing paths must wait until the timeline is ready |

### First slice

Behind `MANDELBROT_LAZY_TIMELINES`, **off by default**: do not create the live
timeline when a room is set up.

**Status:** Implemented behind the flag. The 2400-room memory profile and the
unread-parity checks below still need to run.

* Create it on first use, with a way to wait until it is ready, and a second
  getter that returns it only if it exists.
* Without a timeline, set `is_read` from the SDK's count and the marked-unread
  flag whenever the room info changes. Keep the stored value until the first
  room info arrives.
* Skip the preload.
* Leave the send queue as it is.

With the flag off, nothing changes.

**Checking the memory saving:** the maintainer's 2400-room profile, idle,
private memory including swap, flag off and on, at least 3 runs of each,
interleaved. Also record the time until the room list is complete and the time
to first show a room. The 150 MB above is the most this could save; the event
cache still holds each room's state, so the real saving will be less and is
unknown.

**Checking unread behaviour:** tests against the SDK's mock server that run
each case with the flag off and on and compare `is_read`, highlight and
notification count: read up to the last event; a message after the receipt; a
mention; only the user's own message after it; only a reaction or an edit after
it; marked unread; no receipt; a receipt moved by another device; and marking
an unopened room as read from the sidebar. Any difference is to be fixed or
accepted by the maintainer before the flag's default changes.

### Second slice

The app's `watch_send_queue` can move to the client-wide subscription, which
carries `SendError` with the room ID. Then a room that was never opened has no
send queue, and the 32,912 bytes per room above are not allocated (79 MB at
2400 rooms, computed). **Upload progress is not sent on the client-wide
channel** (`send_queue/progress.rs:224`), so rooms with uploads, including
those left from an earlier run, still need their own subscription. Rooms that
`respawn_tasks_for_rooms_with_unsent_requests` starts have a queue anyway.

## Method

The probe was a temporary crate outside the checkout, not committed. It used a
copy of `mandelbrot/Cargo.lock` and the `matrix-sdk`, `matrix-sdk-base`,
`matrix-sdk-ui` and `ruma` entries of `mandelbrot/Cargo.toml`. The resolved
features of those crates and `matrix-sdk-common` matched the app's
(`cargo tree`). It was built with rustc 1.101.0.

* Sizes: `std::mem::size_of`, and a counting global allocator around
  `tokio::sync::broadcast::channel::<T>(n)`.
* Per room: the same allocator around `room.send_queue()` on the second of two
  rooms synced from `MatrixMockServer`, with upload progress on. This added the
  SDK's `testing` feature.
* 0.20.1: the same program with the lockfile of `a7b14970`.
* Layouts: `RUSTC_BOOTSTRAP=1 cargo rustc -p matrix-sdk@0.21.0 --lib --
  -Zprint-type-sizes`.

The app itself was not run, so no figure here is a measurement of the app's
memory.
