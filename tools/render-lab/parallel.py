"""Per-document work in a process pool, with a serial run's output: results
and whatever each call printed come back in the order of the items (#3121).
RENDER_LAB_JOBS overrides the worker count; 1 runs in this process."""

import contextlib
import functools
import io
import os
import sys
from concurrent.futures import ProcessPoolExecutor


def worker_count():
    return int(os.environ.get("RENDER_LAB_JOBS") or len(os.sched_getaffinity(0)))


def _one_thread_each():
    # tesseract starts a thread per CPU; one per worker already fills them.
    os.environ["OMP_THREAD_LIMIT"] = "1"


def _captured(fn, item):
    out, err = io.StringIO(), io.StringIO()
    value = error = None
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        try:
            value = fn(item)
        except Exception as e:  # raised again by the parent, after the output
            error = e
    return out.getvalue(), err.getvalue(), value, error


def ordered_map(fn, items, jobs=None):
    """map(fn, items); `fn` and the items must pickle when jobs > 1."""
    items = list(items)
    jobs = min(jobs or worker_count(), len(items))
    if jobs <= 1:
        yield from map(fn, items)
        return
    with ProcessPoolExecutor(jobs, initializer=_one_thread_each) as pool:
        for out, err, value, error in pool.map(functools.partial(_captured, fn), items):
            sys.stdout.write(out)
            sys.stdout.flush()
            sys.stderr.write(err)
            if error:
                raise error
            yield value
