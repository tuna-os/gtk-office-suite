#!/usr/bin/env python3
"""Plan the next automatic release of an app that keeps its own version.

Lifafa and Mandelbrot are released from this repository with their own tags
(`lifafa-v*`, `mandelbrot-v*`), apart from the suite's `v*` tags that
autorelease.yml cuts for Letters, Tables and Decks. app-autorelease.yml runs
this once a day for each of them and, when it prints a tag, pushes that tag
on the commit it prints and starts the app's publish.

When an app is released:

  lifafa      lifafa/ changed, outside its Markdown, since the last `lifafa-v*` tag. The tag is
              `lifafa-v<version>-tuna<n>`, where <version> is lifafa/Cargo.toml's
              and <n> counts this fork's releases of that version
              (lifafa-release.yml refuses any other shape).
  mandelbrot  mandelbrot/Cargo.toml names a version that has no tag yet and is
              newer than the last one, if there is one. The tag is
              `mandelbrot-v<version>`. Its
              version bump stays a pull request (mandelbrot/RELEASING.md), since
              it needs a metainfo <release> entry, which publish-mandelbrot.yml's
              release job requires; without one nothing is tagged.

Lifafa is not released before it has a tag of its own: its first release is
tagged by hand, once the GHCR package it publishes to accepts pushes from this
repository (docs/CUTOVER-LIFAFA-MANDELBROT.md, step 3). Mandelbrot's first
release is planned like any later one: it ships as downloads on its GitHub
Release and pushes nothing to GHCR.

The publish workflows refuse a commit not on main. The evidence is the app's own
CI, its push run on main:

  lifafa      The tag goes on main's head. The run at the newest commit that
              touched any path it watches must have passed: every file it tested
              is the same at the head.
  mandelbrot  Merges can arrive faster than the run finishes, so the release is
              the newest commit that passed. main's commits that touch what the
              run watches are read newest first, at most MAX_COMMITS of them.
              One whose run is missing, unfinished or cancelled is passed over;
              any other result but success releases nothing, so no older build
              is released past a failure. The walk ends where Cargo.toml no
              longer names the version at the head, and the metainfo <release>
              entry is read at the commit that passed.

              The tag goes on that commit. GITHUB_TOKEN may not tag a commit
              whose workflow files differ from main's, so if they do, it goes
              on the newest later commit where they match and everything the run
              watches is unchanged (main's head, when the newest commit passed).
              With no such commit nothing is released, and the tag is left to be
              pushed by hand (mandelbrot/RELEASING.md).

Prints `tag=…` and `commit=…` lines for $GITHUB_OUTPUT, with an empty tag
when there is nothing to release, and the reason on stderr.
"""

import argparse
import json
import re
import subprocess
import sys
import tomllib

APPS = {
    "lifafa": {
        "prefix": "lifafa-v",
        "cargo": "lifafa/Cargo.toml",
        # What a release ships: a change here is what makes a new one. Its
        # prose is not built into the Flatpak, so editing it releases nothing.
        "changes": ["lifafa/", ":(exclude,glob)lifafa/**/*.md"],
        # lifafa.yml's `on.push.paths`, as pathspecs.
        "ci": "lifafa.yml",
        "ci_paths": [
            "lifafa/",
            "suite-common/",
            "suite-common-core/",
            "deny.toml",
            ".github/workflows/lifafa.yml",
        ],
    },
    "mandelbrot": {
        "prefix": "mandelbrot-v",
        "cargo": "mandelbrot/Cargo.toml",
        "metainfo": "mandelbrot/data/org.tunaos.mandelbrot.metainfo.xml.in.in",
        "ci": "mandelbrot.yml",
        # mandelbrot.yml's `on.push.paths`, as pathspecs.
        "ci_paths": [
            "mandelbrot/",
            "suite-common/",
            "suite-common-core/",
            "Cargo.toml",
            "flatpak/*.metainfo.xml",
            ".github/workflows/mandelbrot.yml",
        ],
    },
}

# How far back a release looks for a commit its CI passed.
MAX_COMMITS = 30
# Run states that say nothing about the commit yet, or ever.
NO_VERDICT = {None, "requested", "waiting", "pending", "queued", "in_progress", "cancelled"}
WORKFLOW_DIR = ".github/workflows"

LIFAFA_TAG = re.compile(r"^lifafa-v(\d+(?:\.\d+)*)-tuna(\d+)$")


class Skip(Exception):
    """Nothing is released, for the reason given. An error is something
    a person has to fix: the run fails so it is seen."""

    def __init__(self, reason: str, error: bool = False):
        super().__init__(reason)
        self.error = error


def git(*args: str) -> str:
    return subprocess.run(["git", *args], check=True, capture_output=True,
                          text=True).stdout.strip()


def version_key(version: str) -> tuple:
    parts = [int(p) for p in re.findall(r"\d+", version)]
    return tuple(parts + [0] * (3 - len(parts)))


def cargo_version(rev: str, path: str) -> str:
    return tomllib.loads(git("show", f"{rev}:{path}"))["package"]["version"]


def tags(prefix: str) -> list:
    return [t for t in git("tag", "--list", f"{prefix}*").splitlines() if t]


def newest_commit(rev: str, paths) -> str:
    return git("log", "-1", "--format=%H", rev, "--", *paths)


def plan_lifafa(head: str) -> str:
    app = APPS["lifafa"]
    known = [(version_key(m[1]), int(m[2]), t)
             for t in tags(app["prefix"]) if (m := LIFAFA_TAG.match(t))]
    if not known:
        raise Skip("no lifafa-v* tag yet: the first release is tagged by hand")
    last = max(known)[2]
    if not git("diff", "--name-only", last, head, "--", *app["changes"]):
        raise Skip(f"lifafa/ has not changed since {last}")
    version = cargo_version(head, app["cargo"])
    n = 1 + max((n for key, n, _ in known if key == version_key(version)), default=0)
    if version_key(version) < max(known)[0]:
        raise Skip(f"lifafa/Cargo.toml names {version}, older than {last}")
    return f"{app['prefix']}{version}-tuna{n}"


def plan_mandelbrot(head: str) -> str:
    app = APPS["mandelbrot"]
    known = tags(app["prefix"])
    version = cargo_version(head, app["cargo"])
    tag = f"{app['prefix']}{version}"
    if tag in known:
        raise Skip(f"{tag} exists: Mandelbrot is released when its version is raised")
    last = max(known, key=lambda t: version_key(t[len(app["prefix"]):]), default=None)
    if last and version_key(version) <= version_key(last[len(app["prefix"]):]):
        raise Skip(f"mandelbrot/Cargo.toml names {version}, not newer than {last}")
    return tag


PLANS = {"lifafa": plan_lifafa, "mandelbrot": plan_mandelbrot}


def ci_conclusion(repo: str, workflow: str, sha: str) -> str | None:
    """The newest push run of `workflow` at `sha`: its conclusion, or None."""
    out = subprocess.run(
        ["gh", "api", f"repos/{repo}/actions/workflows/{workflow}/runs"
         f"?head_sha={sha}&event=push&branch=main&per_page=1"],
        check=True, capture_output=True, text=True).stdout
    runs = json.loads(out)["workflow_runs"]
    if not runs:
        return None
    return runs[0]["conclusion"] or runs[0]["status"]


def lifafa_commit(head: str, tag: str, repo: str, conclusion) -> str:
    app = APPS["lifafa"]
    tested = newest_commit(head, app["ci_paths"])
    result = conclusion(repo, app["ci"], tested)
    if result != "success":
        raise Skip(f"{app['ci']} at {tested[:12]} is {result or 'missing'}: "
                   f"{tag} waits for it to pass")
    return git("rev-parse", head)


def taggable_commit(tested: str, until: str, head: str) -> str | None:
    """`tested` if its workflow files are the head's, else the newest commit
    after it, up to `until`, whose are; or None."""
    later = git("rev-list", "--first-parent", f"{tested}..{until}").split()
    return next((c for c in [tested, *later]
                 if not git("diff", "--name-only", c, head, "--", WORKFLOW_DIR)), None)


def mandelbrot_commit(head: str, tag: str, repo: str, conclusion) -> str:
    app = APPS["mandelbrot"]
    version = tag[len(app["prefix"]):]
    commits = git("log", "--first-parent", f"--max-count={MAX_COMMITS}", "--format=%H",
                  head, "--", *app["ci_paths"]).split()
    seen = []
    for i, sha in enumerate(commits):
        # Before the version bump: an older release, or none of this app.
        if (not git("ls-tree", sha, "--", app["cargo"])
                or cargo_version(sha, app["cargo"]) != version):
            break
        result = conclusion(repo, app["ci"], sha)
        state = f"{app['ci']} at {sha[:12]} is {result or 'missing'}"
        if result == "success":
            metainfo = git("show", f"{sha}:{app['metainfo']}")
            if f'<release version="{version}"' not in metainfo:
                raise Skip(f"{version} has no <release> entry in {app['metainfo']} at "
                           f"{sha[:12]}; publish-mandelbrot.yml would fail to write "
                           "its release", error=True)
            # Up to the next newer change, the files the run tested are the same.
            until = f"{commits[i - 1]}^" if i else head
            commit = taggable_commit(sha, until, head)
            if not commit:
                raise Skip(f"{app['ci']} passed at {sha[:12]}, but its workflow files "
                           "differ from main's, as do those of every later commit with "
                           f"the same Mandelbrot files: GITHUB_TOKEN may not create {tag} "
                           "there; push it by hand (mandelbrot/RELEASING.md)")
            return commit
        if result not in NO_VERDICT:
            raise Skip(f"{state}: {tag} waits for a newer commit to pass")
        seen.append(state)
    raise Skip(f"{'; '.join(seen) or 'no commit to test'}: {tag} waits for it to pass")


COMMITS = {"lifafa": lifafa_commit, "mandelbrot": mandelbrot_commit}


def plan(app_name: str, head: str, repo: str, conclusion=ci_conclusion) -> tuple:
    """(tag, commit) to release, or raise Skip."""
    tag = PLANS[app_name](head)
    if git("tag", "--list", tag):
        raise Skip(f"{tag} already exists", error=True)
    return tag, COMMITS[app_name](head, tag, repo, conclusion)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    parser.add_argument("app", choices=sorted(APPS))
    parser.add_argument("--head", default="HEAD")
    parser.add_argument("--repo", required=True, help="owner/name, for the CI lookup")
    args = parser.parse_args(argv)
    try:
        tag, commit = plan(args.app, args.head, args.repo)
    except Skip as reason:
        print(f"{'::error::' if reason.error else ''}{args.app}: {reason}", file=sys.stderr)
        print("tag=\ncommit=")
        return 1 if reason.error else 0
    print(f"{args.app}: releasing {tag} at {commit[:12]}", file=sys.stderr)
    print(f"tag={tag}\ncommit={commit}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
