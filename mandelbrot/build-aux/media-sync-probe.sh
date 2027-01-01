#!/bin/sh
# Time 50 cached avatar reads and count their fdatasync() calls, with the media
# database on synchronous=FULL and on NORMAL (#3508). Run it from mandelbrot/,
# after `meson setup` (see AGENTS.md).
set -eu

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

cc -shared -fPIC -O2 -Wall -Wextra -o "$tmp/count.so" build-aux/fdatasync-count.c -ldl

FDATASYNC_LOG="$tmp/syncs" LD_PRELOAD="$tmp/count.so" \
    cargo test "$@" media_sync_probe -- --ignored --nocapture
