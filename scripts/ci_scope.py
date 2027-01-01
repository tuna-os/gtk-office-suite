#!/usr/bin/env python3
"""What does a pull request's change reach? (ci.yml `test` and `flatpak`, gui-tests.yml `smoke`)

The heavy lanes — the workspace's clippy and nextest run, three Flatpak builds
and the GUI journeys — started on every pull request head, including heads
that change only prose, another product's lane or a workflow they do not run.
The hosted runner pool is the scarce resource (a burst of hive pushes queued
PRs for 30-80 minutes), so those heads now pass the heavy steps in seconds.

The checks still report on every pull request: the caller decides per *step*,
never with a job-level `if:` or a `paths:` filter, which is how
conformance/required_checks.py wants every required check to behave (a skipped
or filtered job leaves a required check pending, or counts as passing).

A path is *inert* — it cannot change anything the heavy lanes judge — when it is:

  - under `lifafa/`, `mandelbrot/`, `collab/`, `tools/collab-spike/` or
    `tools/crdt-spike/`: their own workspaces and lock files, built and tested
    by lifafa.yml, mandelbrot.yml, collab-apps.yml and collab-spike.yml; the
    root workspace excludes them (Cargo.toml `exclude`) and nothing the heavy
    lanes build links them (letters-core's two-instance test runs collabd only
    under the `collab` feature, which the `test` job never enables for
    letters-core). A one-line bump of collab/headless/Cargo.lock (#2633) ran
    the 32-minute GUI journeys, nextest and three Flatpak builds, all giving
    main's result;
  - under `.github/`, except the two workflows that run the heavy lanes
    (a workflow change is tested by the python lane, which stays on);
  - `renovate.json` or `codecov.yml`;
  - under `tools/render-lab/`: the render lab is judged by render-parity.yml
    and render-real.yml, which scope it themselves (real_scope.py), and by
    ci.yml's python lane, which always runs. Nothing the heavy lanes build,
    run or read loads it: tests/gui/test_edit_render.py names
    edit_journeys.py in its docstring only (the lab drives that test, not
    the reverse). Counted as heavy, a baseline-only change built clippy,
    nextest and three Flatpaks and ran the GUI journeys, all giving main's
    result;
  - under `tools/release/`: the release workflows' scripts, which no heavy
    lane runs or reads;
  - under `brain/`, `.agents/` or `.claude/`: the coding agents' notes, skills
    and hooks (AGENTS.md, "Brain"), which no lane builds, runs or reads;
  - prose (`docs/`, `skills/`, `runbooks/`, `changelog.d/`, a top-level `*.md`)
    or a top-level `tests/test_*.py` (ci.yml's python lane runs those, and it
    always runs) that no source the heavy lanes build or run mentions. A
    mention in a comment does not count, and neither does a bare file name
    that the mentioning file's own directory also holds: decks-core's
    `// (docs/RENDER-PARITY-ROADMAP.md)` and a vendored crate's
    `readme = "README.md"` made every roadmap or README edit build clippy,
    nextest, three Flatpaks and the GUI journeys, all giving main's result. A changelog fragment
    is checked by the python lane and read at release time; as an unknown
    top-level directory it made nearly every pull request build all three
    Flatpaks, whichever app its code touched. Derived, not listed: `include_str!`
    of docs/FORMATS.md, the GUI harness's screenshot directory and the like
    keep those files non-inert because their path, a parent directory of it
    or their file name occurs in the sources. `docs/collab-spec/` always counts
    (its schemas are compiled into the collab crates).

Everything else, and anything this cannot classify, is not inert: "unsure"
means run it, never skip it (the rule tests/gui/select_journeys.sh follows).

Flatpak builds `cargo build -p <app>` from the whole repository, so a change
confined to another app's own crates cannot change this app's Flatpak, and a
crate's `tests/`, `benches/` and `examples/` cannot change any (they are not
linked into an app; nextest still runs them). Which
crates an app links comes from the Cargo manifests (real_scope.workspace_crates),
as render-real.yml does. Cargo.lock, Cargo.toml, flatpak/, third_party/, po/,
data/ and anything outside a workspace crate are shared, so they reach every app.

Usage (prints key=value lines for $GITHUB_OUTPUT):
  git diff --no-renames --name-only HEAD^1 HEAD > changed.txt
  python3 scripts/ci_scope.py --changed changed.txt
      heavy=true|false             the workspace lanes (test, smoke) have work
      flatpak=["letters", ...]     the apps whose Flatpak can change
  python3 scripts/ci_scope.py --all                       # not a pull request
  python3 scripts/ci_scope.py --draft                     # a draft without `full-ci`

ci.yml's Flatpak builds and gui-tests.yml's journeys pass `--draft` for a draft
pull request that lacks the `full-ci` label, as the render labs skip drafts
without `render-ci` (#2903). The required check (.tekton/test.yaml) never
does: a draft still gets clippy and nextest.
"""

import argparse
import functools
import json
import subprocess
import sys
from pathlib import Path, PurePosixPath

REPO_ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO_ROOT / "tools" / "render-lab"))
import real_scope  # noqa: E402  (the same manifest walk render-real.yml scopes with)

APPS = real_scope.APPS
OTHER_WORKSPACES = ("lifafa/", "mandelbrot/", "collab/", "tools/collab-spike/", "tools/crdt-spike/")
# The workflows whose heavy lanes this scopes: editing one is not inert.
HEAVY_WORKFLOWS = (".github/workflows/ci.yml", ".github/workflows/gui-tests.yml")
INERT_FILES = ("renovate.json", "codecov.yml")
# Read only by lanes that scope themselves or always run (see the docstring).
INERT_DIRS = ("tools/render-lab/", "tools/release/", "brain/", ".agents/", ".claude/")
PROSE_DIRS = ("docs/", "skills/", "runbooks/", "changelog.d/")
# Never inert even when nothing quotes them.
PROSE_COMPILED = ("docs/collab-spec/",)
# A line that starts with one of these is a comment: a source that only
# talks about a file does not read it.
COMMENT_MARKERS = ("//", "#", "/*", "*", "<!--", "--", ";")
# What a crate builds besides its library and binaries: never linked into an app.
CRATE_TEST_DIRS = ("tests", "benches", "examples")
# Where a prose file's path would be written if a heavy lane read it.
SOURCES = (
    "letters", "letters-core", "tables", "tables-core", "decks", "decks-core",
    "suite-common", "suite-common-core", "suite-export", "suite-collab", "suite-context-mcp",
    "suite-convert",
    "flatpak", "scripts", "tools", "tests/gui", "third_party", "po", "data",
)


def is_prose(path: str) -> bool:
    if path.startswith(PROSE_DIRS):
        return True
    return "/" not in path and path.endswith(".md")


def is_python_test(path: str) -> bool:
    """A top-level `tests/test_*.py`: run by ci.yml's python lane, which
    always runs (tests/gui/ is the GUI harness and stays heavy)."""
    name = path[len("tests/"):] if path.startswith("tests/") else ""
    return bool(name) and "/" not in name and name.startswith("test_") and name.endswith(".py")


@functools.lru_cache(maxsize=None)
def tracked(root: Path) -> frozenset:
    listed = subprocess.run(["git", "ls-files", "-z"], cwd=root, capture_output=True, check=True)
    return frozenset(p for p in listed.stdout.decode().split("\0") if p)


def names_its_own(hit: str, name: str, path: str, root: Path) -> bool:
    """Does the source `hit`, naming a bare `name` that more than one file
    carries, mean the one beside it? `readme = "README.md"` in a vendored
    crate's manifest is that crate's README, not the repository's."""
    sibling = str(PurePosixPath(hit).parent / name)
    return sibling != path and sibling in tracked(root)


def mentioned(path: str, root: Path = REPO_ROOT) -> bool:
    """Does a source the heavy lanes build or run name this file, a directory
    above it (depth 2 and up: `docs/features`, not `docs`) or its file name,
    other than in a comment? A Python module also counts by its import name."""
    parts = PurePosixPath(path).parts
    name = parts[-1]
    needles = {path, name}
    needles.update("/".join(parts[:n]) for n in range(2, len(parts)))
    if name.endswith(".py"):
        needles.add(name[:-3])
    existing = [s for s in SOURCES if (root / s).exists()]
    # What the inert directories name is not read by the heavy lanes either:
    # the render lab quotes README.md and docs/ files it checks itself.
    # Nor what the other workspaces name (the heavy lanes do not build them),
    # nor this script, which names the files it classifies.
    skip = [d for d in INERT_DIRS + OTHER_WORKSPACES if (root / d).exists()]
    excluded = [f":(exclude){d.rstrip('/')}" for d in skip] + [":(exclude)scripts/ci_scope.py"]
    for needle in needles:
        found = subprocess.run(
            ["git", "grep", "-n", "-F", "-e", needle, "--", *existing, *excluded],
            cwd=root, capture_output=True,
        )
        if found.returncode not in (0, 1):
            raise RuntimeError(f"git grep failed for {needle!r}: {found.stderr.decode()}")
        for line in found.stdout.decode(errors="replace").splitlines():
            hit, _, rest = line.partition(":")
            text = rest.partition(":")[2]
            if text.lstrip().startswith(COMMENT_MARKERS):
                continue
            if needle == name and names_its_own(hit, name, path, root):
                continue
            return True
    return False


def is_inert(path: str, root: Path = REPO_ROOT) -> bool:
    if path.startswith(OTHER_WORKSPACES):
        return True
    if path.startswith(".github/"):
        return path not in HEAVY_WORKFLOWS
    if path in INERT_FILES or path.startswith(INERT_DIRS):
        return True
    if path.startswith(PROSE_COMPILED):
        return False
    if is_prose(path) or is_python_test(path):
        return not mentioned(path, root)
    return False


def apps_reached(changed: list, root: Path = REPO_ROOT) -> list:
    """The apps whose Flatpak can change: the crates each links, plus whatever
    is not a crate of this workspace at all, minus the inert paths."""
    crates = {app: real_scope.workspace_crates(app, root) for app in APPS}
    members = {c for linked in crates.values() for c in linked}
    # A path outside every crate an app links (shared files, tools/, a crate
    # no app links such as suite-convert) reaches every app: unsure means build.
    reached = set()
    for path in changed:
        if is_inert(path, root):
            continue
        owner, _, rest = path.partition("/") if "/" in path else (None, "", "")
        if owner in members and rest.startswith(tuple(f"{d}/" for d in CRATE_TEST_DIRS)):
            continue  # tests, benches and examples are not in the app's binary
        if owner in members:
            reached.update(app for app in APPS if owner in crates[app])
        else:
            return list(APPS)
    return [app for app in APPS if app in reached]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--changed", help="file listing the changed paths, one per line")
    source.add_argument("--all", action="store_true", help="not a pull request: everything runs")
    source.add_argument("--draft", action="store_true",
                        help="a draft pull request without the `full-ci` label: nothing runs")
    args = parser.parse_args()
    if args.all:
        heavy, flatpak = True, list(APPS)
    elif args.draft:
        heavy, flatpak = False, []
    else:
        changed = [line.strip() for line in Path(args.changed).read_text().splitlines() if line.strip()]
        heavy = not all(is_inert(path) for path in changed)
        flatpak = apps_reached(changed) if heavy else []
    print(f"heavy={json.dumps(heavy)}")
    print(f"flatpak={json.dumps(flatpak, separators=(',', ':'))}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
