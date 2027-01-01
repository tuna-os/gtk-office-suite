#!/usr/bin/env python3
"""Check that an app's render-real shards covered its corpus, and join them.

render-real.yml renders an app's real documents in parallel shard jobs
(#3121). This reads each shard's downloaded artifact from <in>/<i>/ and fails
unless every shard is there, every document of the app's corpus manifest is
in exactly one of them (scored or skipped) and was judged, and every shard ran
the same tiers. It then writes <out>/ as one unsharded run would have: the
summary, scorecard, pixel scores and scoreboard, images and logs, from what
the shards measured, with run-ok only if every shard passed. Nothing is
rendered or read by OCR again. When a check fails, only images and logs are
kept, so `publish` never posts part of a corpus.

Usage: check_shards.py --app APP --shards N <in-dir> <out-dir>
"""

import argparse
import json
import os
import shutil
import sys
from collections import Counter

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from compare_report import summary_markdown  # noqa: E402
from scoreboard import scoreboard  # noqa: E402

CORPUS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "real_corpus", "manifest.json")
REQUIRED = ("fixtures/manifest.json", "fixtures/skipped.json", "summary.json", "scorecard.json")


def load(path, default=None):
    if default is not None and not os.path.exists(path):
        return default
    with open(path) as f:
        return json.load(f)


def dump(out, name, value):
    path = os.path.join(out, name)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        json.dump(value, f, indent=2, sort_keys=True)


def check(app, dirs):
    """(errors, shards): what is wrong with the shards' coverage, and each
    complete shard's loaded files."""
    errors, shards, seen = [], [], Counter()
    for index, d in enumerate(dirs, 1):
        absent = [name for name in REQUIRED if not os.path.exists(os.path.join(d, name))]
        if absent:
            errors.append(f"shard {index}: no {', '.join(absent)}")
            continue
        s = {name: load(os.path.join(d, name)) for name in REQUIRED}
        s["index"], s["dir"] = index, d
        listed = [f"{fx['app']}/{fx['feature']}"
                  for name in ("fixtures/manifest.json", "fixtures/skipped.json") for fx in s[name]]
        judged = [fx["fixture"] for fx in s["summary.json"]["fixtures"]]
        if sorted(listed) != sorted(judged):
            errors.append(f"shard {index}: summary.json does not judge the documents the shard lists")
        seen.update(listed)
        shards.append(s)
    corpus = {f"{e['app']}/{e['feature']}" for e in load(CORPUS) if e["app"] == app}
    for what, keys in (("not in any shard", corpus - set(seen)),
                       ("not in the corpus", set(seen) - corpus),
                       ("in the shards more than once", {k for k, n in seen.items() if n > 1})):
        if keys:
            errors.append(f"documents {what}: {', '.join(sorted(keys))}")
    # The ratchet skips a tier nobody ran, so a tier lost by one whole shard
    # would pass there; unsharded, the other documents would have caught it.
    ran = {s["index"]: set(s["summary.json"]["counts"]) for s in shards if s["fixtures/manifest.json"]}
    every = set().union(*ran.values()) if ran else set()
    for index, tiers in ran.items():
        if every - tiers:
            errors.append(f"shard {index}: did not run tier {', '.join(sorted(every - tiers))}")
    return errors, shards


def merge_summaries(app, shards):
    order = {f"{e['app']}/{e['feature']}": i for i, e in enumerate(load(CORPUS))}
    parts = [s["summary.json"] for s in shards]
    counts = {}
    for part in parts:
        for tier, verdicts in part["counts"].items():
            total = counts.setdefault(tier, dict.fromkeys(verdicts, 0))
            for verdict, n in verdicts.items():
                total[verdict] += n
    merged = {"counts": counts}
    for key in ("regressed", "improved"):
        merged[key] = sorted((r for p in parts for r in p[key]), key=lambda r: (order[r["fixture"]], r["tier"]))
    for key in ("tier_disagreements", "print_disagreements"):
        merged[key] = sorted(k for p in parts for k in p[key])
    merged["fixtures"] = sorted((fx for p in parts for fx in p["fixtures"]), key=lambda fx: order[fx["fixture"]])
    return merged


def write_merged(app, shards, out):
    summary = merge_summaries(app, shards)
    dump(out, "summary.json", summary)
    agreement = {fx["fixture"]: fx["tier_agreement"] for fx in summary["fixtures"]}
    with open(os.path.join(out, "summary.md"), "w") as f:
        f.write(summary_markdown(summary, agreement))
    for name in ("fixtures/manifest.json", "fixtures/skipped.json"):
        dump(out, name, [fx for s in shards for fx in s[name]])
    dump(out, "scorecard.json", {k: v for s in shards for k, v in s["scorecard.json"].items()})
    seconds = {}
    for s in shards:
        seconds.update(load(os.path.join(s["dir"], "seconds.json"), {}))
    dump(out, "seconds.json", seconds)

    # A shard whose pixel scoring failed leaves no board rather than part of one.
    names = (f"pixel-{app}-A.json", "pixel-scores.json")
    if all(os.path.exists(os.path.join(s["dir"], n)) for s in shards for n in names):
        report, scores = ({k: v for s in shards for k, v in load(os.path.join(s["dir"], n)).items()}
                          for n in names)
        dump(out, names[0], report)
        dump(out, names[1], scores)
        previous = load(os.path.join(shards[0]["dir"], "pixel-previous.json"), {}) or None
        with open(os.path.join(out, "pixel-scoreboard.md"), "w") as f:
            f.write(scoreboard(report, f"Pixel scoreboard: {app} real documents", previous))

    links = []
    for s in shards:
        report = os.path.join(s["dir"], "report.html")
        if os.path.exists(report):
            name = f"report-{s['index']}.html"
            shutil.copy(report, os.path.join(out, name))
            links.append(f'<li><a href="{name}">Shard {s["index"]}</a></li>')
    with open(os.path.join(out, "report.html"), "w") as f:
        f.write(f"<!doctype html><title>Real documents: {app}</title><ul>{''.join(links)}</ul>\n")
    if all(os.path.exists(os.path.join(s["dir"], "run-ok")) for s in shards):
        open(os.path.join(out, "run-ok"), "w").close()


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("indir")
    ap.add_argument("out")
    ap.add_argument("--app", required=True)
    ap.add_argument("--shards", type=int, required=True)
    a = ap.parse_args(argv)
    dirs = [os.path.join(a.indir, str(i)) for i in range(1, a.shards + 1)]
    os.makedirs(a.out, exist_ok=True)
    for d in dirs:
        images = os.path.join(d, a.app)
        if os.path.isdir(images):
            shutil.copytree(images, os.path.join(a.out, a.app), dirs_exist_ok=True)
    errors, shards = check(a.app, dirs)
    if errors:
        for error in errors:
            print(f"::error title=Render shard coverage::{error}")
        return 1
    write_merged(a.app, shards, a.out)
    print(f"{a.app}: {len(shards)} shards cover the corpus")
    return 0


if __name__ == "__main__":
    sys.exit(main())
