"""Seconds each stage of the render lab spends on each document, in
<out>/seconds.json: {"<app>/<feature>": {stage: seconds}}. What a later shard
split (fetch_real_corpus.py) can balance by (#3121)."""

import contextlib
import fcntl
import json
import os
import time


@contextlib.contextmanager
def timed(out, key, stage):
    start = time.monotonic()
    try:
        yield
    finally:
        os.makedirs(out, exist_ok=True)
        path = os.path.join(out, "seconds.json")
        # compare.py's workers share this file: one read and rewrite at a
        # time, and never a half-written one.
        with open(path + ".lock", "w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            seconds = {}
            if os.path.exists(path):
                with open(path) as f:
                    seconds = json.load(f)
            seconds.setdefault(key, {})[stage] = round(time.monotonic() - start, 1)
            with open(path + ".tmp", "w") as f:
                json.dump(seconds, f, indent=1, sort_keys=True)
            os.replace(path + ".tmp", path)
