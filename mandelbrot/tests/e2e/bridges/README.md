# Bridge e2e stack

`stack.sh` starts Synapse and [beeper/dummybridge](https://github.com/beeper/dummybridge)
on loopback (`up`, `down`, `clean`), for testing Mandelbrot's bridge support
(epic #2577):

- homeserver `http://127.0.0.1:8008`, user `@tester:localhost` / `tester-password`;
- bridge bot `@dummybridgebot:localhost`, provisioning `http://127.0.0.1:29399`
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
