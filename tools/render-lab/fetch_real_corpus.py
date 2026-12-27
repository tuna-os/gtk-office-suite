#!/usr/bin/env python3
"""Fetch the real-document corpus into a fixtures directory (#1200).

The single-feature fixtures (fixtures.py) find bugs; this corpus shows
whether users would notice. tools/render-lab/real_corpus/manifest.json
lists about 30 published documents per app, each with its source URL,
licence, publisher and sha256. The documents are not committed: the
decks alone are 26 MB of pictures. This downloads each one, refuses a file
whose sha256 has changed (the publisher replaced it, so its verdict would
no longer mean the same thing), and writes the fixtures manifest the rest
of the lab reads. A document that cannot be fetched is left out and
reported; once it has a baseline verdict, compare.py's ratchet reports it
as `missing`, so link rot shows instead of quietly shrinking the corpus.

CI caches the fetched files keyed on the corpus manifest, so a source that
disappears after the first fetch does not take the nightly down with it.

--shard I/N lists only shard I of N in the fixtures manifest (render-real.yml
runs an app's documents in parallel jobs, #3121). Every document is still
fetched, so the cache any one shard saves holds the whole corpus.

Usage: fetch_real_corpus.py <fixtures-dir> [--app APP] [--shard I/N] [--cache DIR]
"""

import argparse
import hashlib
import json
import os
import shutil
import sys
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
CORPUS = os.path.join(HERE, "real_corpus", "manifest.json")
# Beside the fixtures manifest: the corpus documents that could not be
# fetched (compare.py's `ratchet_fixtures`).
SKIPPED = "skipped.json"


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def fetch(entry, dest, cache):
    """Put the document at `dest`, from the cache or its source; True if it
    is there with the recorded sha256."""
    os.makedirs(os.path.dirname(dest), exist_ok=True)
    cached = os.path.join(cache, entry["sha256"]) if cache else None
    if cached and os.path.exists(cached) and sha256(cached) == entry["sha256"]:
        shutil.copy(cached, dest)
        return True
    req = urllib.request.Request(entry["url"], headers={"User-Agent": "gtk-office-suite render lab"})
    with urllib.request.urlopen(req, timeout=120) as r, open(dest + ".part", "wb") as out:
        shutil.copyfileobj(r, out)
    got = sha256(dest + ".part")
    if got != entry["sha256"]:
        os.remove(dest + ".part")
        print(f"real {entry['app']}/{entry['feature']}: sha256 changed at the source ({got[:12]}…), skipped",
              file=sys.stderr)
        return False
    os.replace(dest + ".part", dest)
    if cached:
        os.makedirs(cache, exist_ok=True)
        shutil.copy(dest, cached)
    return True


def parse_shard(text):
    """"I/N" as (I, N), with 1 <= I <= N."""
    index, _, count = text.partition("/")
    index, count = int(index), int(count)
    if not 1 <= index <= count:
        raise ValueError(f"shard {text!r}: expected I/N with 1 <= I <= N")
    return index, count


def shard_of(entries, index, count):
    """Shard `index` (from 1) of `count`, in corpus order. Longest document
    first into the lightest shard, weighted by the pages LibreOffice prints
    (`lo_pages`): a proxy for render time until measured seconds
    (seconds.json in the run's artifact) replace it."""
    weight = [0] * count
    mine = set()
    for i in sorted(range(len(entries)), key=lambda i: (-entries[i]["lo_pages"], i)):
        lightest = weight.index(min(weight))
        weight[lightest] += entries[i]["lo_pages"]
        if lightest == index - 1:
            mine.add(i)
    return [e for i, e in enumerate(entries) if i in mine]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("fixtures")
    ap.add_argument("--app")
    ap.add_argument("--shard", type=parse_shard, help="I/N: list only this shard of the documents")
    ap.add_argument("--cache", help="directory of fetched documents, named by sha256")
    args = ap.parse_args()

    corpus = json.load(open(CORPUS))
    manifest, skipped = [], []
    entries = [e for e in corpus if not args.app or e["app"] == args.app]
    # Split each app on its own, so --app does not change a shard's contents.
    mine = entries
    if args.shard:
        mine = [e for app in dict.fromkeys(e["app"] for e in entries)
                for e in shard_of([x for x in entries if x["app"] == app], *args.shard)]
    listed = {(e["app"], e["feature"]) for e in mine}
    for entry in entries:
        dest = os.path.join(args.fixtures, entry["file"])
        try:
            ok = fetch(entry, dest, args.cache)
        except Exception as e:  # keep going; the ratchet reports what is missing
            ok = False
            print(f"real {entry['app']}/{entry['feature']}: {e}", file=sys.stderr)
        fixture = {k: entry[k] for k in ("app", "feature", "file", "expect", "needs")}
        if (entry["app"], entry["feature"]) in listed:
            (manifest if ok else skipped).append(fixture)
    os.makedirs(args.fixtures, exist_ok=True)
    with open(os.path.join(args.fixtures, "manifest.json"), "w") as f:
        json.dump(manifest, f, indent=2)
    # The documents left out, for the ratchet: compare.py walks them with the
    # rest, so one with a baseline verdict reports `missing` and fails the
    # run instead of dropping out of it (#2900).
    with open(os.path.join(args.fixtures, SKIPPED), "w") as f:
        json.dump(skipped, f, indent=2)
    print(f"{len(manifest)} real documents -> {args.fixtures} ({len(skipped)} not fetched)")


if __name__ == "__main__":
    main()
