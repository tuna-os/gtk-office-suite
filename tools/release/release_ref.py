#!/usr/bin/env python3
"""The commit publish-flatpak.yml may publish for a tag it was asked for.

    release_ref.py v1.2.3 --main <main's commit>

autorelease.yml, or a person (docs/RELEASE.md), asks by
`repository_dispatch`, which runs the default branch's workflow and names the
tag in its payload. A tag can name any
commit, so the name alone proves nothing (#1690). The tag is accepted when
its commit is on main, or is one commit on top of main that changes only
release metadata, which is what autorelease.yml tags
(validate_capabilities.py's RELEASE_METADATA). Prints `tag=` and `sha=`
lines for $GITHUB_OUTPUT; the later jobs build that commit, and the release
job refuses a tag that has moved off it.
"""

import argparse
import os
import re
import subprocess
import sys

sys.path.insert(
    0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "conformance"))

import validate_capabilities as vc  # noqa: E402

TAG = re.compile(r"v[0-9][0-9A-Za-z._-]*")


class Refused(Exception):
    pass


def git(*args) -> str:
    done = subprocess.run(["git", *args], capture_output=True, text=True)
    if done.returncode:
        raise Refused(f"git {args[0]} failed: {done.stderr.strip()}")
    return done.stdout.strip()


def resolve(tag: str, main: str) -> str:
    """The commit *tag* names, or Refused when it holds unreviewed code."""
    if not TAG.fullmatch(tag):
        raise Refused(f"{tag!r} is not a v* release tag")
    sha = git("rev-parse", "--verify", "--quiet", f"refs/tags/{tag}^{{commit}}")
    unmerged = git("rev-list", sha, f"^{main}").split()
    if not unmerged:
        return sha
    if unmerged != [sha]:
        raise Refused(f"{tag} holds {len(unmerged)} commits that are not on main")
    # Its only unmerged commit is its own, so every parent is on main.
    parents = git("rev-list", "--parents", "-n", "1", sha).split()[1:]
    if len(parents) != 1:
        raise Refused(f"{tag}'s commit has {len(parents)} parents, not one on main")
    paths = vc.git_changed_paths(parents[0], sha)
    if paths is None or not vc.only_release_metadata(paths):
        raise Refused(f"{tag} changes more than release metadata on top of main: {paths}")
    return sha


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("tag")
    parser.add_argument("--main", required=True, help="main's commit")
    args = parser.parse_args()
    try:
        sha = resolve(args.tag, args.main)
    except Refused as why:
        print(f"::error::{why}", file=sys.stderr)
        return 1
    print(f"tag={args.tag}")
    print(f"sha={sha}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
