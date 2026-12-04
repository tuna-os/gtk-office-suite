# Bridges e2e stack

Live test of [`mandelbrot-bridges`](../../../bridges)' provisioning client
(epic #2577, spec R14 in `docs/design/bridges-and-beeper.md`).

| Path | Purpose |
| --- | --- |
| `compose.yml` | Synapse, nginx (https for OpenID validation), the dummy bridge, a stub for its display-and-wait rendezvous |
| `bridge/` | Image build of [beeper/dummybridge](https://github.com/beeper/dummybridge) at a pinned commit (a mautrix-go bridgev2 connector), plus a contact-list overlay |
| `synapse/` | Synapse config and the bridge's appservice registration (fixed test tokens) |
| `daw-stub/` | Answers the bridge's `display_and_wait` long poll, which upstream sends to `random.mau.fi` |
| `run.sh` | Up, wait, `cargo test --features e2e --test e2e`, down |

The bridge runs with `provisioning.allow_matrix_auth: true`. The test registers
a user, requests an OpenID token and drives `ProvisioningClient` through
whoami, a `user_input` login, a `display_and_wait` login, logins, contacts,
`create_dm` and logout.

Why nginx and a CA file: with `openid:` auth the bridge validates the token
by calling the user's homeserver over https federation, so Synapse is served
at `synapse.m.localhost` with the dev certificate in `../tls/`, and the bridge
trusts that CA through `SSL_CERT_FILE`.

Host ports: 8018 (Synapse), 29319 (bridge). CI: the `bridges-e2e` job in
`.github/workflows/mandelbrot.yml` runs nightly and on pull requests touching
`mandelbrot/bridges/` or this directory.
