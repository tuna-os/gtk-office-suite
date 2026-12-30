"""One fixture's raw scores, saved in its directory by compare.py and
pixel_diff.py. render-parity.yml's lab shards upload them, and its report job
(`--reuse-scores`) reads them instead of scoring every fixture again (#3121)."""

import json
import os


def save(d, name, record):
    if os.path.isdir(d):
        with open(os.path.join(d, name), "w") as f:
            json.dump(record, f)


def load(d, name, keys):
    """The saved record, or None when it is missing, unreadable or lacks one
    of `keys`: the caller then scores the fixture itself."""
    try:
        with open(os.path.join(d, name)) as f:
            record = json.load(f)
    except (OSError, ValueError):
        return None
    return record if isinstance(record, dict) and set(keys) <= set(record) else None


def drop(d, name):
    """Remove an earlier run's record, so a scoring that fails leaves none."""
    try:
        os.remove(os.path.join(d, name))
    except FileNotFoundError:
        pass
