# Patched dependencies

Unpacked crates.io releases, patched locally and used through
`[patch.crates-io]` in `../Cargo.toml`. Their licenses remain in each crate
directory.

| Directory | Release archive SHA-256 |
| --- | --- |
| `aperture` (0.12.0, GPL-3.0-or-later) | `1cce6fe96b98907e9f76be93952a32cb5669f6fdf7c751e31fa1289327cd470a` |

Archives are available at
`https://static.crates.io/crates/<crate>/<crate>-<version>.crate`. All archive
files are kept except `Cargo.lock` and `.cargo_vcs_info.json`.

## aperture

The QR code detector (`src/code_detector.rs`) decodes with
[zxing-cpp](https://github.com/zxing-cpp/zxing-cpp) (Apache-2.0, built from the
sources bundled in the `zxing-cpp` crate) instead of `rqrr`:

* `rqrr` found the grid of a Matrix sign-in code on a webcam frame and then
  failed to decode it, mostly with sensor noise or the screen's pixel grid.
* The one second cool down now starts only after a successful decode. It used
  to start after a failed one too, which allowed one attempt per second.
* `decode_qr_code` is public, so that Mandelbrot can test the decoder
  (`../src/components/camera/linux/qr_decode_tests.rs`).
* `src/device_provider.rs` imports GStreamer's `DeviceExt` by name: unlike a
  registry dependency, a path dependency has its warnings reported, and CI's
  clippy denies them.

Drop the patch when an aperture release decodes these.
