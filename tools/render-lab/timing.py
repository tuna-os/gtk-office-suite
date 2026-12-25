"""Seconds each stage of the render lab spends on each document, in
<out>/seconds.json: {"<app>/<feature>": {stage: seconds}}. What a later shard
split (fetch_real_corpus.py) can balance by (#3121)."""

import contextlib
import json
import os
import time


@contextlib.contextmanager
def timed(out, key, stage):
    start = time.monotonic()
    try:
        yield
    finally:
        path = os.path.join(out, "seconds.json")
        seconds = {}
        if os.path.exists(path):
            with open(path) as f:
                seconds = json.load(f)
        seconds.setdefault(key, {})[stage] = round(time.monotonic() - start, 1)
        os.makedirs(out, exist_ok=True)
        with open(path, "w") as f:
            json.dump(seconds, f, indent=1, sort_keys=True)
