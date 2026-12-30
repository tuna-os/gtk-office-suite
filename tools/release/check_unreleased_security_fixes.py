#!/usr/bin/env python3
"""Fail when a merged security fix has waited too long for a release.

    check_unreleased_security_fixes.py [--tag-pattern GLOB] [--subject REGEX]
        [--max-age-days N] [--ref REF] [--path PATH ...] [--commit SHA ...]
        [--github-label NAME [--github-repo OWNER/NAME]]

A security fix that is merged and in no release protects nobody who installs
a published build, and nothing else says that a release is due. This check
ties the two together:

1. Find the newest release tag that REF contains. `--tag-pattern` names the
   tag family (`v*` by default; a project in a subdirectory with its own tags
   gives its own, such as `mandelbrot-v*`).
2. List the commits after that tag that are security fixes. A commit is one
   when its subject matches `--subject` (`fix(security)` at the start, by
   default), when its message has a line `Security-Fix: yes`, or when
   `--commit` names it. The last two are for a fix whose title does not say
   what it is: the line at commit time, `--commit` afterwards (a workflow can
   pass the merge commits of the pull requests with a label). `--path` keeps
   only the commits that change those paths. A commit that some other tag of the family
   contains is released and is not listed.
3. Exit 1 when the oldest commit in the list was committed more than
   `--max-age-days` ago (7 by default). The list is printed either way.

`--github-label` asks GitHub for the merged pull requests and also counts the
merge commit of one that has the label, or that closed an issue with it. The
label can be added after the merge. `--path` compares such a commit with its
first parent. The query needs a token in `GH_TOKEN` that can read pull
requests and issues.

Exit 2 is a check that could not run: no tag of the family, a failed query,
or a shallow clone. A shallow clone has no history to read, and a check that passes
because it saw nothing is worse than one that fails (in a workflow, give
actions/checkout `fetch-depth: 0`).

Only the standard library and `git` are needed.
"""

import argparse
import calendar
import json
import os
import re
import subprocess
import sys
import time
import urllib.request

DAY = 24 * 60 * 60


class CannotRun(Exception):
    """The check has nothing sound to read; the caller exits 2."""


# GitHub's squash merge can put the messages of the branch's commits in a list,
# so the line counts anywhere in the message and not only among the trailers.
MARKER = re.compile(r"^\s*Security-Fix:\s*yes\s*$", re.IGNORECASE | re.MULTILINE)


# Most recently updated first, so paging can stop at the age of the range.
QUERY = """
query($owner: String!, $name: String!, $after: String) {
  repository(owner: $owner, name: $name) {
    pullRequests(states: MERGED, first: 100, after: $after, orderBy: {field: UPDATED_AT, direction: DESC}) {
      pageInfo { hasNextPage endCursor }
      nodes {
        updatedAt
        mergeCommit { oid }
        labels(first: 50) { nodes { name } }
        closingIssuesReferences(first: 20) { nodes { labels(first: 50) { nodes { name } } } }
      }
    }
  }
}
"""


def git(*args: str) -> str:
    result = subprocess.run(["git", *args], capture_output=True, text=True)
    if result.returncode != 0:
        raise CannotRun(f"git {' '.join(args)}: {result.stderr.strip()}")
    return result.stdout


def newest_tag(ref: str, pattern: str) -> str:
    if git("rev-parse", "--is-shallow-repository").strip() == "true":
        raise CannotRun("this is a shallow clone; the check needs the full history and the tags")
    result = subprocess.run(
        ["git", "describe", "--tags", "--abbrev=0", "--match", pattern, ref],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        raise CannotRun(f"{ref} contains no tag that matches {pattern!r}")
    return result.stdout.strip()


def labelled_commits(repository: str, label: str, since: int) -> set[str]:
    """Merge commits of the pull requests that have the label or closed an issue with it."""
    token = os.environ.get("GH_TOKEN", "").strip()
    owner, _, name = repository.partition("/")
    if not (token and owner and name):
        raise CannotRun("the GitHub query needs GH_TOKEN and --github-repo OWNER/NAME")
    url = os.environ.get("GITHUB_GRAPHQL_URL", "https://api.github.com/graphql")
    found, after = set(), None
    while True:
        body = {"query": QUERY, "variables": {"owner": owner, "name": name, "after": after}}
        try:
            request = urllib.request.Request(url, json.dumps(body).encode(), {"Authorization": f"bearer {token}"})
            with urllib.request.urlopen(request, timeout=60) as response:
                answer = json.load(response)
            if answer.get("errors"):
                raise CannotRun(f"GitHub query: {answer['errors']}")
            pulls = answer["data"]["repository"]["pullRequests"]
            for pull in pulls["nodes"]:
                # A merge updates its pull request, so no later one is in the range.
                if calendar.timegm(time.strptime(pull["updatedAt"], "%Y-%m-%dT%H:%M:%SZ")) < since - DAY:
                    return found
                marked = [pull, *pull["closingIssuesReferences"]["nodes"]]
                names = {item["name"].lower() for one in marked for item in one["labels"]["nodes"]}
                if label.lower() in names and pull["mergeCommit"]:
                    found.add(pull["mergeCommit"]["oid"])
            if not pulls["pageInfo"]["hasNextPage"]:
                return found
            after = pulls["pageInfo"]["endCursor"]
        except CannotRun:
            raise
        # Every other failure too: an uncaught exception exits 1, which says that a release is due.
        except Exception as error:
            raise CannotRun(f"GitHub query failed: {error!r}") from error


def unreleased(
    ref: str,
    tag: str,
    pattern: str,
    subject: re.Pattern,
    paths: list[str],
    commits: list[str],
    labelled: set[str],
) -> list[tuple[str, int, str]]:
    """(sha, commit time, subject) of each security fix in no tag of the family, oldest first."""
    fields = ("log", "-z", "--format=%H%x09%ct%x09%s%n%b")
    records = git(*fields, "--reverse", f"{tag}..{ref}", "--", *paths).split("\0")
    # A path limit can drop a merge commit from the log, so add back the labelled ones
    # that change the paths against their first parent. Everything in `records` then does.
    listed = {record.split("\t", 1)[0] for record in records}
    for sha in git("rev-list", f"{tag}..{ref}").split():
        if sha in labelled and sha not in listed and git("diff", "--name-only", f"{sha}^1", sha, "--", *paths):
            records += git(*fields, "-1", sha).split("\0")
    named = {sha.lower() for sha in commits}
    found = []
    for record in filter(None, records):
        sha, committed, rest = record.split("\t", 2)
        title, message = rest.split("\n", 1) if "\n" in rest else (rest, "")
        if not (subject.search(title) or MARKER.search(message) or sha in named or sha in labelled):
            continue
        if git("tag", "--list", pattern, "--contains", sha).strip():
            continue
        found.append((sha, int(committed), title))
    # Added-back merge commits are at the end of the list; without them the log order stands.
    return sorted(found, key=lambda fix: fix[1]) if labelled else found


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.strip().splitlines()[0])
    parser.add_argument("--tag-pattern", default="v*", help="glob of the release tags (default: v*)")
    parser.add_argument(
        "--subject", default=r"^fix\(security\)", help="regular expression for a security fix's subject"
    )
    parser.add_argument(
        "--max-age-days", type=int, default=7, help="days a merged fix may wait for a release (default: 7)"
    )
    parser.add_argument("--ref", default="HEAD", help="branch to read (default: HEAD)")
    parser.add_argument("--path", action="append", default=[], help="only commits that change this path (repeatable)")
    parser.add_argument(
        "--commit",
        action="append",
        default=[],
        metavar="SHA",
        help="full hash of a commit that is a security fix whatever its subject (repeatable)",
    )
    parser.add_argument("--github-label", metavar="NAME", help="also count pull requests with this label")
    parser.add_argument(
        "--github-repo",
        default=os.environ.get("GITHUB_REPOSITORY", ""),
        metavar="OWNER/NAME",
        help="repository to ask (default: GITHUB_REPOSITORY)",
    )
    args = parser.parse_args(argv[1:])
    for sha in args.commit:
        if not re.fullmatch(r"[0-9a-fA-F]{40}", sha):
            print(f"check_unreleased_security_fixes: --commit {sha!r} is not a full commit hash", file=sys.stderr)
            return 2

    try:
        subject = re.compile(args.subject, re.IGNORECASE)
    except re.error as error:
        print(f"check_unreleased_security_fixes: --subject is not a regular expression: {error}", file=sys.stderr)
        return 2
    try:
        tag = newest_tag(args.ref, args.tag_pattern)
        labelled = set()
        if args.github_label:
            times = git("log", "--format=%ct", f"{tag}..{args.ref}").split()
            if times:
                labelled = labelled_commits(args.github_repo, args.github_label, min(map(int, times)))
        waiting = unreleased(args.ref, tag, args.tag_pattern, subject, args.path, args.commit, labelled)
    except CannotRun as error:
        print(f"check_unreleased_security_fixes: {error}", file=sys.stderr)
        return 2

    if not waiting:
        print(f"no security fix is waiting for a release after {tag}")
        return 0

    now = time.time()
    print(f"security fixes merged after {tag} and in no {args.tag_pattern} tag:")
    for sha, committed, title in waiting:
        days = int((now - committed) // DAY)
        print(f"  {sha[:10]}  {time.strftime('%Y-%m-%d', time.gmtime(committed))}  {days:>3} d  {title}")
    oldest = int((now - waiting[0][1]) // DAY)
    if now - waiting[0][1] > args.max_age_days * DAY:
        print(
            f"check_unreleased_security_fixes: the oldest has waited {oldest} days; "
            f"the limit is {args.max_age_days}. A release is due.",
            file=sys.stderr,
        )
        return 1
    print(f"the oldest has waited {oldest} days; the limit is {args.max_age_days}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
