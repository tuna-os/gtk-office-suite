#!/usr/bin/env bash
# Install a Flatpak manifest's SDK, runtime and SDK extensions from Flathub,
# retrying on failure, before flatpak-builder runs (#2737).
#
# flatpak/flatpak-github-actions installs the same dependencies itself, once,
# and fails the job on the first network error from dl.flathub.org ("Unable to
# load summary", "While pulling runtime/...rust-stable"). Installed here
# first, a transient Flathub error is retried instead, and the action finds
# the dependencies already present.
#
# Usage: tools/ci/flatpak-deps.sh <manifest.json> [attempts]
set -uo pipefail

manifest=${1:?usage: flatpak-deps.sh <manifest.json> [attempts]}
attempts=${2:-5}
state=$(mktemp -d)
trap 'rm -rf "$state"' EXIT

flatpak remote-add --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo

for attempt in $(seq 1 "$attempts"); do
    if flatpak-builder --install-deps-from=flathub --install-deps-only \
        --state-dir="$state/state" "$state/build" "$manifest"; then
        exit 0
    fi
    if [ "$attempt" -lt "$attempts" ]; then
        delay=$((attempt * 30))
        echo "Flathub install failed (attempt $attempt of $attempts); retrying in ${delay}s" >&2
        sleep "$delay"
    fi
done
echo "Flathub install failed $attempts times; see #2737" >&2
exit 1
