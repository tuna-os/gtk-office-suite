#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Bring upstream Hylki's changes into lifafa/ (docs/CUTOVER-LIFAFA-MANDELBROT.md,
# step 5).
#
#   lifafa/fork/sync-upstream.sh [upstream-ref]      (default: main)
#
# Lifafa was imported into gtk-office-suite as a squashed tree (#1957), so
# upstream's history is not this repository's and a `git merge` of
# hyprlab/hylki has no common base. Instead fork/UPSTREAM_BASE records the
# upstream commit lifafa/ is built on, and this applies upstream's own diff
# from that commit to the new one under lifafa/, three-way: where the fork
# changed the same lines, the file is left with conflict markers to resolve,
# never silently overwritten. On success UPSTREAM_BASE names the new commit.
#
# Upstream's own CI (.github/workflows/) is never applied: Lifafa has its own
# workflows in the suite's root .github/workflows/, a push that changes a
# workflow file needs a token with the `workflow` scope (UPSTREAM_SYNC_TOKEN),
# and nothing under lifafa/.github would run anyway. Those paths are left out
# and listed, like the files the fork deleted.
#
# Exit status: 0 when it applied cleanly (or there was nothing new), 1 when
# files were left with conflicts (listed on stderr), 2 on any other failure.
# It changes the working tree only; committing is the caller's job.
set -euo pipefail

UPSTREAM_URL=${UPSTREAM_URL:-https://github.com/hyprlab/hylki.git}
target_ref=${1:-main}

root=$(git rev-parse --show-toplevel)
cd "$root"
base_file=lifafa/fork/UPSTREAM_BASE
base=$(sed -n '/^[0-9a-f]\{40\}$/p' "$base_file" | head -1)
if [ -z "$base" ]; then
    echo "sync-upstream: $base_file holds no commit" >&2
    exit 2
fi
if ! git diff --quiet HEAD -- lifafa/ || ! git diff --cached --quiet -- lifafa/; then
    echo "sync-upstream: lifafa/ has uncommitted changes; commit or stash them first" >&2
    exit 2
fi

# Both ends, with their trees: the patch's index lines name the base's blobs,
# which the three-way apply reads.
git fetch --quiet --no-tags --depth=1 "$UPSTREAM_URL" "$base"
git fetch --quiet --no-tags --depth=1 "$UPSTREAM_URL" "$target_ref"
target=$(git rev-parse FETCH_HEAD)

if [ "$target" = "$base" ]; then
    echo "sync-upstream: lifafa/ is already on $UPSTREAM_URL $target_ref (${base:0:12})"
    exit 0
fi

# Upstream edits to files the fork deleted or renamed have nothing here to
# apply to, and `git apply` is all or nothing: one such file would abort the
# whole sync. They are left out and listed, to carry over by hand where they
# still matter. Renames are off so an upstream rename is a deletion plus an
# addition.
excluded=()
while IFS= read -r path; do
    [ -n "$path" ] || continue
    if ! git cat-file -e "HEAD:lifafa/$path" 2>/dev/null; then
        excluded+=("$path")
    fi
done < <(git diff --no-renames --name-only --diff-filter=MD "$base" "$target")

# Upstream's workflow files (also the ones a past import left under
# lifafa/.github/workflows/) are never part of the sync.
skip_workflows=':(exclude).github/workflows'
workflow_changes=$(git diff --no-renames --name-only "$base" "$target" -- .github/workflows)

patch=$(mktemp)
trap 'rm -f "$patch"' EXIT
git diff --no-renames --binary --full-index "$base" "$target" -- . \
    "$skip_workflows" "${excluded[@]/#/:(exclude)}" > "$patch"
if [ -n "$workflow_changes" ]; then
    echo "sync-upstream: left out, upstream CI workflows (not synced):" >&2
    printf '  %s\n' $workflow_changes >&2
fi
if [ ${#excluded[@]} -gt 0 ]; then
    echo "sync-upstream: left out, not in lifafa/ (deleted or renamed here):" >&2
    printf '  %s\n' "${excluded[@]}" >&2
fi
if [ ! -s "$patch" ]; then
    echo "${target}" > "$base_file"
    echo "sync-upstream: no changes between ${base:0:12} and ${target:0:12}"
    exit 0
fi

status=0
if ! git apply --3way --whitespace=nowarn --directory=lifafa "$patch"; then
    status=1
fi
conflicts=$(git diff --name-only --diff-filter=U -- lifafa/)
if [ -n "$conflicts" ]; then
    status=1
fi

printf '%s\n' "$target" > "$base_file"
git add -- "$base_file"

if [ "$status" -ne 0 ]; then
    if [ -z "$conflicts" ]; then
        echo "sync-upstream: git apply failed before applying anything; see its errors above" >&2
        git checkout HEAD -- "$base_file" 2>/dev/null || true
        exit 2
    fi
    echo "sync-upstream: applied ${base:0:12}..${target:0:12} with conflicts in:" >&2
    printf '  %s\n' $conflicts >&2
    exit 1
fi
echo "sync-upstream: applied ${base:0:12}..${target:0:12} cleanly"
