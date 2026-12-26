# Investigation: `com.beeper.streaming` and `beeper_previews` sync parameters

## Summary

Neither `com.beeper.streaming` nor `beeper_previews` is a standard Matrix `/sync` query parameter, and neither is supported by `matrix-sdk` 0.20's `SyncSettings`. No code changes are needed for Mandelbrot.

## Parameter Details

### `com.beeper.streaming`

- **Not a standard Matrix `/sync` query parameter.**
- A Beeper-specific extension used by Beeper's own Go SDK clients when running classic `/sync` with `?com.beeper.streaming=true`.
- Enables a streaming-like mode *without* using sliding sync (MSC4186).
- Documented in Beeper's blog ("How Beeper Android Works", 2024-04-09) as part of their Go SDK architecture concept — "Streaming Sync" is their internal architecture, not a standard param.
- Anonymous `/versions` does not advertise this param; signed-in `supported_versions()` also does not include it.

### `beeper_previews`

- **No documentation found** as a Matrix `/sync` query parameter.
- No references in `matrix-js-sdk` ISyncParams, `matrix-rust-sdk` SyncSettings, or `mautrix-go` sync code.
- Web searches return only generic link-preview documentation, not sync-specific usage.

## matrix-sdk 0.20 `SyncSettings` API

The `SyncSettings` struct in `matrix-sdk` 0.20 supports only these configured fields:

```rust
SyncSettings::new()
    .timeout(Duration::from_secs(30))
    .ignore_timeout_on_first_sync(true)
    .filter(filter.into())
```

There is **no method or field** to add arbitrary/custom query parameters to the `/sync` request. Adding `com.beeper.streaming` or `beeper_previews` would require:

1. An upstream change to `matrix-sdk` to add custom query param support to `SyncSettings`, OR
2. Hand-patching the sync request construction (explicitly discouraged per issue instructions)

## Mandelbrot Current Sync Path

Mandelbrot uses the classic `/sync` path via `matrix-sdk` 0.20's `client.sync_stream(sync_settings)`, with no custom query parameters. The session setup (sync.rs lines 499-502) configures only timeout, ignore_timeout_on_first_sync, and a room filter.

## Conclusion

Neither parameter is useful to Mandelbrot:

- `com.beeper.streaming` is Beeper's Go SDK internal architecture concept, not a standard `/sync` param that Mandelbrot can pass through matrix-sdk 0.20.
- `beeper_previews` is undocumented as a sync query parameter entirely.
- matrix-sdk 0.20 offers no supported way to add custom query params to `/sync`.
- Mandelbrot's correct sync mode is classic `/sync` (as confirmed by `/versions` and `supported_versions()`), without these params.

**Resolution:** Close investigation. No code changes needed. Record findings per issue instructions.