#!/usr/bin/env python3
"""Give files a fresh checkout did not change the modification time they had before.

Cargo rebuilds a crate when a source file is newer than its last build. A CI
run clones into an empty directory, so every file is new and a warm target
directory still recompiled and relinked every workspace crate: most of what
the `test` run on the cluster wrote to its node's disk (#3295).

The target directory therefore keeps a record of the sources it was last built
from: each path's content digest and modification time.

    scripts/restore_checkout_mtimes.py --previous OLD.json --record NEW.json

A path whose content is the same as in the previous record gets its recorded
time back. Every other path gets the current time, so a crate whose sources
differ from the last build is always rebuilt, including when a file returns to
content that an older build had. A directory's content is the names in it, as
`cargo:rerun-if-changed=<directory>` looks at the directory's own time too.

This holds only while every build into the target directory goes through this
script. A caller must delete the old record before it builds without one.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import sys
import time
from pathlib import Path

# At the top of the checkout only: not sources, and `target` is the build itself.
SKIPPED = {".git", "target"}


def digest(path: Path) -> str:
    if path.is_symlink():
        return "link:" + os.readlink(path)
    with path.open("rb") as f:
        return "file:" + hashlib.file_digest(f, "sha256").hexdigest()


def scan(root: Path) -> dict[str, str]:
    """Every path under root (relative, "." for root itself) and its digest."""
    found = {}
    for directory, subdirs, files in os.walk(root):
        here = Path(directory)
        if here == root:
            subdirs[:] = [d for d in subdirs if d not in SKIPPED]
            files = [f for f in files if f not in SKIPPED]
        names = json.dumps(sorted(subdirs + files))
        found[str(here.relative_to(root))] = "dir:" + hashlib.sha256(names.encode()).hexdigest()
        # os.walk lists a link to a directory among the directories.
        links = [d for d in subdirs if (here / d).is_symlink()]
        for name in files + links:
            path = here / name
            found[str(path.relative_to(root))] = digest(path)
    return found


def is_entry(entry: object, now: int) -> bool:
    """Whether entry is a [content digest, modification time] pair."""
    # type() and not isinstance(): a JSON true is an int to Python.
    return (
        isinstance(entry, list)
        and [type(field) for field in entry] == [str, int]
        and 0 <= entry[1] <= now
    )


def load(record: Path, now: int) -> dict[str, list]:
    """The previous record; empty when there is none or it cannot be used.

    Without a record every path is new, which only costs a rebuild, so no
    fault in the record may fail the run.
    """
    try:
        previous = json.loads(record.read_text())
    except FileNotFoundError:
        return {}
    except (OSError, ValueError, RecursionError) as error:
        print(f"ignoring the previous record: {error}", file=sys.stderr)
        return {}
    if not isinstance(previous, dict) or not all(is_entry(e, now) for e in previous.values()):
        print("ignoring the previous record: not a record of this script", file=sys.stderr)
        return {}
    return previous


def restore(root: Path, previous: dict[str, list], now: int) -> dict[str, list]:
    """Set the times under root and return the new record."""
    record = {}
    for name, content in scan(root).items():
        old_content, old_mtime = previous.get(name, (None, None))
        mtime = old_mtime if old_content == content else now
        os.utime(root / name, ns=(mtime, mtime), follow_symlinks=False)
        record[name] = [content, mtime]
    return record


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", type=Path, default=Path("."))
    parser.add_argument("--previous", type=Path, required=True)
    parser.add_argument("--record", type=Path, required=True)
    args = parser.parse_args()

    now = time.time_ns()
    record = restore(args.root, load(args.previous, now), now)
    # Written whole or not at all: half a record must not pass for one.
    args.record.parent.mkdir(parents=True, exist_ok=True)
    partial = args.record.with_suffix(".partial")
    partial.write_text(json.dumps(record))
    partial.replace(args.record)
    kept = sum(mtime != now for _, mtime in record.values())
    print(f"{kept} of {len(record)} paths are unchanged since this target directory's last build")
    return 0


if __name__ == "__main__":
    sys.exit(main())
