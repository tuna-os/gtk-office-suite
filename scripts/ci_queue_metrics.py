#!/usr/bin/env python3
"""Measure PR render gating from the Actions API (issue #2931).

Prints the three metrics of the one-week measurement as a markdown table:

  1. jobs from this repo that queued in the window (and, with --org, their
     share of the sum over the org's repos);
  2. median and p90 queue wait (started_at - created_at) of the jobs named
     `test` and `Mandelbrot gate`;
  3. summed runner-minutes (completed_at - started_at) of the render-parity
     and render-real workflow jobs on `pull_request`, next to the same sum on
     merge_group/push.

--threshold-report also prints whether the maintainer's rule for adopting a
merge queue is met: median wait of `test` or `Mandelbrot gate` over 10 min.

Usage (token from GITHUB_TOKEN or GH_TOKEN; stdlib only):

  scripts/ci_queue_metrics.py --repo tuna-os/gtk-office-suite \\
      --since 2026-12-12 --until 2026-12-19 --org tuna-os --threshold-report

The API fetching (fetch_jobs, count_org_jobs) is separate from the pure
functions below, which work on parsed job dicts: each job carries the run's
`event` and `workflow_name` (attached by fetch_jobs) next to the API's
`name`, `created_at`, `started_at`, `completed_at`.
"""

import argparse
import json
import os
import statistics
import sys
import urllib.error
import urllib.parse
import urllib.request
from datetime import datetime, timezone

WAIT_JOBS = ("test", "Mandelbrot gate")
RENDER_WORKFLOWS = ("render-parity", "render-real")
THRESHOLD_MIN = 10.0
API = "https://api.github.com"


def parse_ts(value):
    if not value:
        return None
    return datetime.fromisoformat(value.replace("Z", "+00:00"))


def queue_wait_seconds(job):
    """started_at - created_at, or None while queued / never started."""
    created, started = parse_ts(job.get("created_at")), parse_ts(job.get("started_at"))
    if created is None or started is None:
        return None
    return max((started - created).total_seconds(), 0.0)


def run_seconds(job):
    started, done = parse_ts(job.get("started_at")), parse_ts(job.get("completed_at"))
    if started is None or done is None:
        return None
    return max((done - started).total_seconds(), 0.0)


def percentile(values, pct):
    """Nearest-rank percentile; None for no data."""
    if not values:
        return None
    ordered = sorted(values)
    rank = max(1, -(-len(ordered) * pct // 100))
    return ordered[int(rank) - 1]


def wait_stats(jobs, names=WAIT_JOBS):
    """{name: {n, median, p90}} in seconds over jobs that have started."""
    out = {}
    for name in names:
        waits = [w for j in jobs if j.get("name") == name
                 for w in [queue_wait_seconds(j)] if w is not None]
        out[name] = {
            "n": len(waits),
            "median": statistics.median(waits) if waits else None,
            "p90": percentile(waits, 90),
        }
    return out


def runner_minutes(jobs, event, workflows=RENDER_WORKFLOWS):
    """{workflow: minutes} summed over finished jobs of the given event(s)."""
    events = (event,) if isinstance(event, str) else tuple(event)
    out = {}
    for wf in workflows:
        secs = [s for j in jobs
                if j.get("workflow_name") == wf and j.get("event") in events
                for s in [run_seconds(j)] if s is not None]
        out[wf] = sum(secs) / 60.0
    return out


def threshold_met(stats, limit_min=THRESHOLD_MIN):
    """Rule: median wait of any gated job over limit_min minutes."""
    return any(s["median"] is not None and s["median"] / 60.0 > limit_min
               for s in stats.values())


def _fmt_min(seconds):
    return "n/a" if seconds is None else f"{seconds / 60.0:.1f}"


def render_report(jobs, org_total=None, threshold_report=False):
    lines = ["| Metric | Value |", "| --- | --- |"]
    lines.append(f"| Jobs queued in window (this repo) | {len(jobs)} |")
    if org_total:
        lines.append(f"| Jobs queued in window (org) | {org_total} |")
        lines.append(f"| Repo share of org | {100.0 * len(jobs) / org_total:.1f}% |")
    stats = wait_stats(jobs)
    for name, s in stats.items():
        lines.append(f"| `{name}` queue wait median / p90 (min), n={s['n']} | "
                     f"{_fmt_min(s['median'])} / {_fmt_min(s['p90'])} |")
    lines += ["", "| Workflow | pull_request min | merge_group/push min |",
              "| --- | --- | --- |"]
    pr = runner_minutes(jobs, "pull_request")
    other = runner_minutes(jobs, ("merge_group", "push"))
    for wf in RENDER_WORKFLOWS:
        lines.append(f"| {wf} | {pr[wf]:.1f} | {other[wf]:.1f} |")
    if threshold_report:
        met = threshold_met(stats)
        lines += ["", f"Adoption rule (median wait of `test` or `Mandelbrot gate` "
                      f"> {THRESHOLD_MIN:g} min): "
                      f"**{'MET' if met else 'not met'}**"]
    return "\n".join(lines)


# ---- API fetching ---------------------------------------------------------

def _get(url, token):
    req = urllib.request.Request(url, headers={
        "Authorization": f"Bearer {token}",
        "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
    })
    with urllib.request.urlopen(req, timeout=60) as resp:
        return json.load(resp)


def _paginate(path, params, key, token):
    page = 1
    while True:
        q = urllib.parse.urlencode({**params, "per_page": 100, "page": page})
        data = _get(f"{API}{path}?{q}", token)
        items = data[key] if isinstance(data, dict) else data
        yield from items
        if len(items) < 100:
            return
        page += 1


def fetch_jobs(repo, since, until, token):
    """Every job of every run created in [since, until), tagged with its run."""
    jobs = []
    window = f"{since}..{until}"
    for run in _paginate(f"/repos/{repo}/actions/runs", {"created": window},
                         "workflow_runs", token):
        for job in _paginate(f"/repos/{repo}/actions/runs/{run['id']}/jobs",
                             {"filter": "all"}, "jobs", token):
            job["event"] = run.get("event")
            job["workflow_name"] = (run.get("path") or "").rsplit("/", 1)[-1] \
                .rsplit(".", 1)[0] or run.get("name")
            jobs.append(job)
    return jobs


def _is_rate_limit_error(error):
    headers = error.headers or {}
    if (headers.get("Retry-After")
            or headers.get("X-RateLimit-Remaining") == "0"):
        return True
    try:
        message = json.loads(error.read()).get("message", "")
    except (AttributeError, UnicodeDecodeError, json.JSONDecodeError):
        message = ""
    return "rate limit" in f"{error.reason} {message}".lower()


def count_org_jobs(org, since, until, token):
    """Jobs across the org's repos; unreadable repos (permission 403/404)
    are skipped and counted on stderr. Rate limiting aborts the count."""
    total = 0
    skipped = 0
    for repo in _paginate(f"/orgs/{org}/repos", {"type": "all"}, None, token):
        try:
            total += len(fetch_jobs(repo["full_name"], since, until, token))
        except urllib.error.HTTPError as e:
            if e.code == 403 and _is_rate_limit_error(e):
                raise
            if e.code not in (403, 404):
                raise
            skipped += 1
    if skipped:
        print(f"skipped {skipped} org repo(s) the token cannot read",
              file=sys.stderr)
    return total


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--repo", required=True, help="owner/name")
    ap.add_argument("--since", required=True, help="YYYY-MM-DD")
    ap.add_argument("--until", required=True, help="YYYY-MM-DD")
    ap.add_argument("--org", help="also compute the repo's share of this org")
    ap.add_argument("--threshold-report", action="store_true")
    args = ap.parse_args(argv)
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if not token:
        print("set GITHUB_TOKEN or GH_TOKEN", file=sys.stderr)
        return 2
    jobs = fetch_jobs(args.repo, args.since, args.until, token)
    org_total = count_org_jobs(args.org, args.since, args.until, token) \
        if args.org else None
    print(render_report(jobs, org_total, args.threshold_report))
    return 0


if __name__ == "__main__":
    sys.exit(main())
