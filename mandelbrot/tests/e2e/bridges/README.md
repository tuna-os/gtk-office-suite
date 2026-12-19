# Bridge e2e stack

`stack.sh` starts Synapse and [beeper/dummybridge](https://github.com/beeper/dummybridge)
on loopback (`up`, `down`, `clean`), for testing Mandelbrot's bridge support
(epic #2577):

* homeserver `http://127.0.0.1:8008`, user `@tester:localhost` / `tester-password`;
* bridge bot `@dummybridgebot:localhost`, provisioning `http://127.0.0.1:29399`
  (on the homeserver's host, so Mandelbrot authenticates with the access token).

Build the bridge image first (the published one is from 2024 and lacks most
login flows):

```sh
git clone https://github.com/beeper/dummybridge && cd dummybridge
podman build -f cmd/dummybridge/Dockerfile -t localhost/dummybridge:dev .
```

Then `./stack.sh up` and either point Mandelbrot at it (log in to
`http://127.0.0.1:8008`, Account Settings → Bridges → +) or run the crate's
test against it:

```sh
MANDELBROT_BRIDGE_STACK=1 cargo test --manifest-path mandelbrot/bridges/Cargo.toml --test stack
```

CI runs the same in the `bridges-e2e` job of `.github/workflows/mandelbrot.yml`.

## Inbox actions (#2594)

The stack test `inbox_actions_against_dummybridge` makes a portal room, reads
its `com.beeper.room_features`, and round-trips each inbox action with plain
Matrix client-server calls. An action the room features don't advertise is
skipped with a message on stderr.

* archive: `m.lowpriority` tag and `com.beeper.inbox.done` account data, read back (needs
  `archive`);
* mark unread: `m.marked_unread` account data, read back (needs `mark_as_unread`);
* mute: `com.beeper.mute` account data, read back (always);
* accept message request: `com.beeper.accept_message_request`, then looks for the bridge's
  `com.beeper.message_send_status` (needs `message_request.accept_with_button`);
* block: `com.beeper.block_user`, then looks for the send status (needs `block_user`);
* delete chat: `com.beeper.delete_chat` with `delete_for_everyone: false`, then looks for the
  bridge to remove us from the room (needs `delete_chat`).

The test fails when the DM room never appears or when dummybridge sends no room features. A
missing bridge reaction to accept, block or delete chat (no send status, or no removal from the
room) is reported as `sent-no-reaction` and does not fail it. Every wait is bounded by a timeout.
The two stack tests share a lock, so they run one at a time as the same user. At the end the
test prints one line per action: `verified`,
`sent-no-reaction` or `skipped (feature not advertised)`.
