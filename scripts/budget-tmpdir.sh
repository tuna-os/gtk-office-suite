#!/usr/bin/env bash
# Give the performance-budget tests a temporary directory in memory (#3234).
#
# nextest runs this before them (.config/nextest.toml) and adds what is
# written to $NEXTEST_ENV to their environment. Saving a document syncs the
# file and its directory, so on /tmp the save budgets time the node's disk
# along with the code. Memory has nothing to sync to.
#
# Where there is no tmpfs with room, TMPDIR is left alone and the budgets run
# against the disk as before. The largest user, Decks' 30-slide deck, peaks at
# 45 MB; a container's /dev/shm is usually 64 MB.
set -euo pipefail

dir="${1:-/dev/shm}"
need_kib=$((48 * 1024))

if [ "$(stat -f -c %T "$dir" 2>/dev/null || true)" != tmpfs ] || [ ! -w "$dir" ]; then
    echo "budget-tmpdir: $dir is not a writable tmpfs; budgets run on the default TMPDIR"
    exit 0
fi
free_kib="$(df -k --output=avail "$dir" | tail -n 1 | tr -d ' ')"
if [ "$free_kib" -lt "$need_kib" ]; then
    echo "budget-tmpdir: $dir has ${free_kib} KiB free, needs ${need_kib}; budgets run on the default TMPDIR"
    exit 0
fi
echo "TMPDIR=$dir" >> "$NEXTEST_ENV"
