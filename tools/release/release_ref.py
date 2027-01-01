#!/usr/bin/env python3
"""The commit a workflow may release for a tag it was asked for.

    release_ref.py v1.2.3 --main <main's commit>
    release_ref.py mandelbrot-v1.2.3 --prefix mandelbrot-v --main <main's commit>

Every workflow that writes for a release runs the default branch's copy and
is given the tag as data: in a `repository_dispatch` payload
(publish-flatpak.yml, publish-mandelbrot.yml, release-evidence.yml,
overview-videos.yml), or as the branch of the run it follows
(lifafa-release.yml). A tag can name any commit, so the name alone proves
nothing (#1690). The tag is accepted when its commit is on main. A suite tag
(`v*`) is also accepted one commit on top of main that changes only release
metadata, which is what autorelease.yml tags (validate_capabilities.py's
RELEASE_METADATA). `--expect` names the commit the sender meant, and refuses a
tag that has moved off it. Prints `tag=` and `sha=` lines for $GITHUB_OUTPUT;
the later jobs take that commit, never the tag.
"""

import argparse
import os
import re
import subprocess
import sys

sys.path.insert(
    0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "conformance"))

import validate_capabilities as vc  # noqa: E402

SUITE = "v"
PREFIXES = (SUITE, "lifafa-v", "mandelbrot-v")
VERSION = re.compile(r"[0-9][0-9A-Za-z._-]*")


class Refused(Exception):
    pass


def git(*args) -> str:
    done = subprocess.run(["git", *args], capture_output=True, text=True)
    if done.returncode:
        raise Refused(f"git {args[0]} failed: {done.stderr.strip()}")
    return done.stdout.strip()


def resolve(tag: str, main: str, prefix: str = SUITE, expect: str = "") -> str:
    """The commit *tag* names, or Refused when it holds unreviewed code."""
    if not (tag.startswith(prefix) and VERSION.fullmatch(tag[len(prefix):])):
        raise Refused(f"{tag!r} is not a {prefix}* release tag")
    sha = git("rev-parse", "--verify", "--quiet", f"refs/tags/{tag}^{{commit}}")
    if expect and sha != expect:
        raise Refused(f"{tag} names {sha}, not {expect}")
    unmerged = git("rev-list", sha, f"^{main}").split()
    if not unmerged:
        return sha
    if prefix != SUITE:
        raise Refused(f"{tag}'s commit {sha} is not on main")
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
    parser.add_argument("--prefix", choices=PREFIXES, default=SUITE, help="the app's tag prefix")
    parser.add_argument("--expect", default="", help="refuse the tag unless it names this commit")
    args = parser.parse_args()
    try:
        sha = resolve(args.tag, args.main, args.prefix, args.expect)
    except Refused as why:
        print(f"::error::{why}", file=sys.stderr)
        return 1
    print(f"tag={args.tag}")
    print(f"sha={sha}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
