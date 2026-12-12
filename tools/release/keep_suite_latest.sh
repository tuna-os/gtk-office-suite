#!/usr/bin/env bash
# Keep this repository's `releases/latest` on the suite's own release (#2836).
#
#   GH_REPO=tuna-os/gtk-office-suite tools/release/keep_suite_latest.sh
#
# FlatPark's update resolvers for Letters, Tables and Decks read their
# tarballs from `releases/latest` (docs/RELEASE.md), and a `lifafa-v*` or
# `mandelbrot-v*` release carries none of them. GitHub marks every newly
# published release as latest unless told otherwise, and the org's reusable
# publish workflow creates Mandelbrot's release that way, so after a Lifafa or
# Mandelbrot release this moves `latest` back to the newest published `v*`
# release. It does nothing when `latest` already is one.
set -euo pipefail
repo="${GH_REPO:?GH_REPO names the repository}"

latest="$(gh api "repos/$repo/releases/latest" --jq .tag_name 2>/dev/null || true)"
case "$latest" in
  v[0-9]*)
    echo "releases/latest is $latest"
    exit 0
    ;;
esac

# Newest first by creation; the suite releases at least weekly, so its newest
# published release is on the first page.
read -r id tag < <(gh api "repos/$repo/releases?per_page=100" --jq '
  [.[] | select(.draft | not) | select(.prerelease | not)
       | select(.tag_name | test("^v[0-9]"))]
  | sort_by(.published_at) | last // empty | "\(.id) \(.tag_name)"') || true
if [ -z "${tag:-}" ]; then
  echo "::error::no published v* release in $repo to keep as releases/latest"
  exit 1
fi
gh api -X PATCH "repos/$repo/releases/$id" -f make_latest=true --jq .tag_name >/dev/null
echo "releases/latest moved from ${latest:-nothing} back to $tag"
