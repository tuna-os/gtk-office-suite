#!/usr/bin/env python3
"""Fail when a merged security fix has waited too long for a release.

    check_unreleased_security_fixes.py [--tag-pattern GLOB] [--subject REGEX]
        [--github-label NAME [--github-repo OWNER/NAME]]
        [--max-age-days N] [--ref REF] [--path PATH ...]

A security fix that is merged and in no release protects nobody who installs
a published build, and nothing else says that a release is due. This check
ties the two together:

1. Find the newest release tag that REF contains. `--tag-pattern` names the
   tag family (`v*` by default; a project in a subdirectory with its own tags
   gives its own, such as `mandelbrot-v*`).
2. List the commits after that tag whose subject matches `--subject`
   (`fix(security)` at the start, by default). `--path` keeps only the commits
   that change those paths. With `--github-label`, a merged pull request also
   counts when it carries that label or closes an issue that carries it: a
   title cannot be corrected after the merge, a label can. The label is read
   from GitHub, and the pull request's merge commit is compared with its
   first parent, so a merge commit counts the change it brought to the
   branch. A commit that some other tag of the family contains is released
   and is not listed.
3. Exit 1 when the oldest commit in the list was committed more than
   `--max-age-days` ago (7 by default). The list is printed either way.

Exit 2 is a check that could not run: no tag of the family, a shallow clone,
or a GitHub query that failed. A shallow clone has no history to read, and a
check that passes because it saw nothing is worse than one that fails (in a
workflow, give actions/checkout `fetch-depth: 0`). The same holds for the
label query: a check that passes because it could not ask is the failure the
label option exists for.

Only the standard library and `git` are needed.
"""

import argparse
import json
import os
import re
import subprocess
import sys
import time
import urllib.error
import urllib.request

DAY = 24 * 60 * 60


class CannotRun(Exception):
    """The check has nothing sound to read; the caller exits 2."""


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


def branch_of(ref: str) -> str:
    """The branch REF names, for the pull request query."""
    branch = git("rev-parse", "--abbrev-ref", ref).strip()
    if branch == "HEAD":
        branch = os.environ.get("GITHUB_REF_NAME", "")
    if not branch or branch == "HEAD":
        raise CannotRun(f"cannot tell which branch {ref} is; --github-label needs one")
    return branch


def github_graphql_url() -> str:
    if os.environ.get("GITHUB_GRAPHQL_URL"):
        return os.environ["GITHUB_GRAPHQL_URL"]
    return os.environ.get("GITHUB_API_URL", "https://api.github.com").rstrip("/") + "/graphql"


def github_graphql(query: str, variables: dict) -> dict:
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
    if not token:
        raise CannotRun("--github-label needs GH_TOKEN (or GITHUB_TOKEN) to read pull requests")
    body = json.dumps({"query": query, "variables": variables}).encode()
    request = urllib.request.Request(github_graphql_url(), data=body, method="POST")
    request.add_header("Authorization", f"Bearer {token}")
    request.add_header("Accept", "application/vnd.github+json")
    request.add_header("Content-Type", "application/json")
    request.add_header("User-Agent", "check_unreleased_security_fixes")
    try:
        with urllib.request.urlopen(request, timeout=60) as response:
            payload = json.loads(response.read().decode())
    except (urllib.error.URLError, OSError, ValueError) as error:
        raise CannotRun(f"could not ask GitHub for the merged pull requests: {error}")
    if not isinstance(payload, dict) or payload.get("errors"):
        raise CannotRun(f"GitHub could not answer the merged pull request query: {payload}")
    return payload.get("data") or {}


PULL_REQUESTS = """
query($search: String!, $cursor: String) {
  search(query: $search, type: ISSUE, first: 100, after: $cursor) {
    pageInfo { hasNextPage endCursor }
    nodes {
      ... on PullRequest {
        mergeCommit { oid }
        labels(first: 100) { nodes { name } }
        closingIssuesReferences(first: 50) {
          nodes { labels(first: 100) { nodes { name } } }
        }
      }
    }
  }
}
"""


def github_label_merges(repo: str, branch: str, label: str, since: str) -> set[str]:
    """Merge commits of merged pull requests of BRANCH that carry LABEL, or close an issue that does."""
    wanted = label.lower()
    merges = set()
    cursor = None
    while True:
        search = f"repo:{repo} is:pr is:merged base:{branch} merged:>={since}"
        data = github_graphql(PULL_REQUESTS, {"search": search, "cursor": cursor})
        result = data.get("search")
        if not isinstance(result, dict):
            raise CannotRun(f"GitHub's answer has no pull request search: {data}")
        for node in result.get("nodes") or []:
            if not isinstance(node, dict):
                continue
            labels = {n.get("name", "").lower() for n in (node.get("labels") or {}).get("nodes") or []}
            for issue in (node.get("closingIssuesReferences") or {}).get("nodes") or []:
                labels |= {n.get("name", "").lower() for n in (issue.get("labels") or {}).get("nodes") or []}
            oid = (node.get("mergeCommit") or {}).get("oid")
            if wanted in labels and oid:
                merges.add(oid)
        page = result.get("pageInfo") or {}
        if not page.get("hasNextPage"):
            return merges
        cursor = page.get("endCursor")
        if not cursor:
            raise CannotRun("GitHub's pull request search says there is a next page but names none")


def range_commits(ref: str, tag: str) -> dict[str, tuple[str, int, str]]:
    """(sha, commit time, subject) of every commit in tag..ref, oldest first."""
    log = git("log", "--reverse", "--format=%H%x09%ct%x09%s", f"{tag}..{ref}")
    commits = {}
    for line in log.splitlines():
        sha, committed, title = line.split("\t", 2)
        commits[sha] = (sha, int(committed), title)
    return commits


def touches_paths(sha: str, paths: list[str]) -> bool:
    """Whether SHA changes the paths when a merge commit is read against its first parent."""
    if not paths:
        return True
    try:
        return bool(git("diff", "--name-only", f"{sha}^1", sha, "--", *paths).strip())
    except CannotRun:
        # A root commit has no first parent.
        return bool(git("diff-tree", "--root", "--no-commit-id", "--name-only", "-r", sha, "--", *paths).strip())


def unreleased(
    ref: str,
    tag: str,
    pattern: str,
    subject: re.Pattern,
    paths: list[str],
    label_merges: set[str] | frozenset[str] = frozenset(),
) -> list[tuple[str, int, str]]:
    """(sha, commit time, subject) of each matching commit in no tag of the family, oldest first."""
    log = git("log", "--reverse", "--format=%H%x09%ct%x09%s", f"{tag}..{ref}", "--", *paths)
    found = {}
    for line in log.splitlines():
        sha, committed, title = line.split("\t", 2)
        if not subject.search(title):
            continue
        found[sha] = (sha, int(committed), title)
    if label_merges:
        commits = range_commits(ref, tag)
        for sha in label_merges:
            if sha in found or sha not in commits:
                continue
            if not touches_paths(sha, paths):
                continue
            found[sha] = commits[sha]
    waiting = [item for item in found.values() if not git("tag", "--list", pattern, "--contains", item[0]).strip()]
    waiting.sort(key=lambda item: item[1])
    return waiting


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.strip().splitlines()[0])
    parser.add_argument("--tag-pattern", default="v*", help="glob of the release tags (default: v*)")
    parser.add_argument(
        "--subject", default=r"^fix\(security\)", help="regular expression for a security fix's subject"
    )
    parser.add_argument(
        "--github-label",
        metavar="NAME",
        help="also count merge commits of pull requests that carry NAME or close an issue that does",
    )
    parser.add_argument(
        "--github-repo",
        default=os.environ.get("GITHUB_REPOSITORY"),
        metavar="OWNER/NAME",
        help="repository to ask about (default: $GITHUB_REPOSITORY)",
    )
    parser.add_argument(
        "--max-age-days", type=int, default=7, help="days a merged fix may wait for a release (default: 7)"
    )
    parser.add_argument("--ref", default="HEAD", help="branch to read (default: HEAD)")
    parser.add_argument("--path", action="append", default=[], help="only commits that change this path (repeatable)")
    args = parser.parse_args(argv[1:])

    try:
        subject = re.compile(args.subject, re.IGNORECASE)
    except re.error as error:
        print(f"check_unreleased_security_fixes: --subject is not a regular expression: {error}", file=sys.stderr)
        return 2
    try:
        tag = newest_tag(args.ref, args.tag_pattern)
        label_merges = set()
        if args.github_label:
            if not args.github_repo or len(args.github_repo.split("/")) != 2:
                raise CannotRun("--github-label needs --github-repo OWNER/NAME or the GITHUB_REPOSITORY variable")
            since = time.strftime("%Y-%m-%d", time.gmtime(int(git("log", "-1", "--format=%ct", tag)) - DAY))
            label_merges = github_label_merges(args.github_repo, branch_of(args.ref), args.github_label, since)
        waiting = unreleased(args.ref, tag, args.tag_pattern, subject, args.path, label_merges)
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
