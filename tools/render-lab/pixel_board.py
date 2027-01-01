#!/usr/bin/env python3
"""Keep the pixel scoreboard in one GitHub issue per board.

`pixel_diff.py --scoreboard` ranks the documents a render-lab run compared
by how far our pixels are from LibreOffice's, worst first. On main that
ranking is published here, so there is always one current list to fix
from the top of, and a pull request's run reads it back to show what its
change moved.

  publish  BOARD.md SCORES.json --key KEY --title TITLE [--run-url URL] [--merge]
           Create or update the board's issue (label `pixel-scoreboard`,
           found by a hidden marker, never by title). The scores ride in
           the body as hidden JSON for `previous`. With --merge the run
           rendered only some apps: its documents replace theirs in the
           published board, every other document keeps its last entry, and
           the ranking is rebuilt. With no readable board to merge into,
           nothing is published, so the board is never a partial list. A
           removed fixture stays until a run without --merge.
  previous --key KEY
           Print the scores the board last published (`{}` if none), the
           file `pixel_diff.py --previous` reads.

Both take [--repo OWNER/REPO] and need `gh` (issues:write for publish).
"""

import argparse
import json
import re
import subprocess
import sys

from scoreboard import rows, scoreboard

LABEL = "pixel-scoreboard"
MARK = "<!-- pixel-scoreboard:{} -->"
SCORES = re.compile(r"<!-- pixel-scores\n(.*?)\n-->", re.S)


def gh(*args, input=None):
    r = subprocess.run(["gh", *args], capture_output=True, text=True, input=input)
    if r.returncode != 0:
        raise RuntimeError(f"gh {' '.join(args[:3])}: {r.stderr.strip()}")
    return r.stdout


def find(key, repo):
    """(number, body) of the board's open issue, or None."""
    out = gh("issue", "list", "--label", LABEL, "--state", "open", "--limit", "50",
             "--json", "number,body", *repo)
    for issue in json.loads(out or "[]"):
        if MARK.format(key) in (issue.get("body") or ""):
            return issue["number"], issue["body"]
    return None


def body(board, scores, key, run_url):
    run = f"\n\nMeasured by [this run]({run_url}). " if run_url else "\n\n"
    return (
        f"{MARK.format(key)}\n{board.rstrip()}{run}"
        "Updated by runs on main (one that renders only some apps keeps the other documents' last scores); "
        "a pull request's render comment shows what it moves. "
        "Reproduce locally with `tools/render-lab/pixel_diff.py OUT --scoreboard board.md --overlay` "
        "(red in `pixel-N.png`: ink only LibreOffice has; blue: only ours).\n\n"
        f"<!-- pixel-scores\n{json.dumps(scores, sort_keys=True)}\n-->\n"
    )


def merge(board, scores, published, title):
    """This run's board and scores over the published body's: (board, scores),
    or None when that body does not list every document it has a score for."""
    m = SCORES.search(published)
    if not m:
        return None
    previous = json.loads(m.group(1))
    old, new = rows(published), rows(board)
    if set(previous) - set(old) - set(new):
        return None
    report = {**{k: v for k, v in old.items() if k in previous}, **new}
    merged = {**previous, **scores}
    for name, score in merged.items():
        report[name]["score"] = score
    return scoreboard(report, title, previous), merged


def publish(a, repo):
    with open(a.board) as f:
        board = f.read()
    with open(a.scores) as f:
        scores = json.load(f)
    if not scores:
        print("no pixel scores in this run; keeping the last published board", file=sys.stderr)
        return
    found = find(a.key, repo)
    if a.merge:
        merged = merge(board, scores, found[1], a.title) if found else None
        if merged is None:
            print("no published board to merge this partial run into; leaving it to a full run", file=sys.stderr)
            return
        board, scores = merged
    text = body(board, scores, a.key, a.run_url)
    if found:
        gh("issue", "edit", str(found[0]), "--body-file", "-", *repo, input=text)
        print(f"updated #{found[0]}")
        return
    subprocess.run(["gh", "label", "create", LABEL, "--color", "5319e7", "--force",
                    "--description", "Ranked pixel diffs against LibreOffice", *repo], capture_output=True)
    url = gh("issue", "create", "--title", a.title, "--label", LABEL, "--body-file", "-", *repo, input=text).strip()
    print(f"created {url}")
    # Pinned where it is seen; a repo's pins are limited, so a refusal is fine.
    subprocess.run(["gh", "issue", "pin", url, *repo], capture_output=True)


def previous(a, repo):
    try:
        found = find(a.key, repo)
    except RuntimeError:
        found = None
    m = SCORES.search(found[1]) if found else None
    print(m.group(1) if m else "{}")


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("publish")
    p.add_argument("board")
    p.add_argument("scores")
    p.add_argument("--key", required=True)
    p.add_argument("--title", required=True)
    p.add_argument("--run-url")
    p.add_argument("--repo")
    p.add_argument("--merge", action="store_true", help="the run rendered only some apps")
    q = sub.add_parser("previous")
    q.add_argument("--key", required=True)
    q.add_argument("--repo")
    a = ap.parse_args(argv)
    repo = ["--repo", a.repo] if a.repo else []
    (publish if a.cmd == "publish" else previous)(a, repo)
    return 0


if __name__ == "__main__":
    sys.exit(main())
