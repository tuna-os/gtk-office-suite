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

Both days are counted whole, in UTC. The report is printed before the org
count starts, so a failing org count cannot lose it.

It costs at least one API request per workflow run, about 6,000 for that week
in this repository alone, and a workflow's GITHUB_TOKEN gets 1,000 an hour.
So requests wait for the rate limit instead of failing, a fifth of the limit
is left for the repository's other workflows, and ci-queue-metrics.yml fetches
each day in its own job:

  ... --list-days                      the window's days, as a JSON array
  ... --jobs-out jobs/2026-12-12.json  fetch the window and save it, no report
  ... --jobs-in jobs                   report from saved files; a day none of
                                       them covers is named and fails the run

The API fetching (fetch_jobs, count_org_jobs) is separate from the pure
functions below, which work on parsed job dicts: each job carries the run's
`event` and `workflow_name` (attached by fetch_jobs) next to the API's
`name`, `created_at`, `started_at`, `completed_at`.
"""

import argparse
import http.client
import json
import os
import statistics
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from datetime import date, datetime, timedelta, timezone
from pathlib import Path

WAIT_JOBS = ("test", "Mandelbrot gate")
RENDER_WORKFLOWS = ("render-parity", "render-real")
THRESHOLD_MIN = 10.0
API = "https://api.github.com"
# GitHub returns at most this many runs for a query filtered by `created`,
# and says nothing about the rest.
RUN_CAP = 1000
TRIES = 6
# The share of the hourly rate limit left for the repository's other workflows.
RESERVE = 0.2
JOB_FIELDS = ("name", "workflow_name", "event", "created_at", "started_at", "completed_at")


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


def days(since, until):
    """Every day from since to until, both included, as ISO dates."""
    first, last = date.fromisoformat(since), date.fromisoformat(until)
    if last < first:
        raise ValueError(f"the window ends ({until}) before it starts ({since})")
    return [(first + timedelta(n)).isoformat() for n in range((last - first).days + 1)]


def render_report(jobs, since, until, missing=(), threshold_report=False):
    """This repo's metrics. `missing`: days of the window with no data."""
    lines = [f"Jobs of the workflow runs created {since} to {until} (UTC, both days whole)."]
    if missing:
        lines += ["", f"**Incomplete: no data for {', '.join(missing)}.**"]
    lines += ["", "| Metric | Value |", "| --- | --- |",
              f"| Jobs queued in window (this repo) | {len(jobs)} |"]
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
        if all(s["median"] is None for s in stats.values()):
            verdict = "no data"
        else:
            verdict = "MET" if threshold_met(stats) else "not met"
        lines += ["", f"Adoption rule (median wait of `test` or `Mandelbrot gate` "
                      f"> {THRESHOLD_MIN:g} min): **{verdict}**"]
    return "\n".join(lines)


def render_org(repo_jobs, org_total, skipped):
    """The org share. Skipped repos are named in the row: without them the
    total is too small and this repo's share too large."""
    share = f"{100.0 * repo_jobs / org_total:.1f}%" if org_total else "n/a"
    at_most = "at most " if skipped and org_total else ""
    return "\n".join([
        "| Org queue | Value |", "| --- | --- |",
        f"| Jobs queued in window (org, {skipped} repos unreadable) | {org_total} |",
        f"| Repo share of org | {at_most}{share} |"])


def load_jobs(directory, repo, since, until):
    """(jobs, days no file covers) from the files --jobs-out wrote."""
    wanted, seen, jobs = days(since, until), set(), []
    for path in sorted(Path(directory).glob("*.json")):
        saved = json.loads(path.read_text())
        covers = set(days(saved["since"], saved["until"]))
        if saved["repo"] != repo or not covers <= set(wanted) or covers & seen:
            raise ValueError(f"{path} holds {saved['repo']} {saved['since']}..{saved['until']}: "
                             f"another repo, outside {since}..{until}, or a day counted twice")
        seen |= covers
        jobs += saved["jobs"]
    return jobs, [day for day in wanted if day not in seen]


# ---- API fetching ---------------------------------------------------------

def _sleep(seconds, why):
    print(f"{why}; waiting {seconds:.0f} s", file=sys.stderr, flush=True)
    time.sleep(seconds)


def _until_reset(headers):
    """Seconds until the rate limit resets, or None if the headers don't say."""
    reset = headers.get("X-RateLimit-Reset")
    return max(float(reset) - time.time(), 0.0) + 5 if reset else None


def _rate_limited(error):
    """A 403 is also what GitHub answers for no permission: tell them apart."""
    if error.code not in (403, 429):
        return False
    headers = error.headers or {}
    if (error.code == 429 or headers.get("Retry-After")
            or headers.get("X-RateLimit-Remaining") == "0"):
        return True
    try:
        message = json.loads(error.read()).get("message", "")
    except (AttributeError, ValueError):
        message = ""
    return "rate limit" in f"{error.reason} {message}".lower()


def _keep_reserve(headers):
    """Wait for the reset once only the reserve is left."""
    limit, left = headers.get("X-RateLimit-Limit"), headers.get("X-RateLimit-Remaining")
    wait = _until_reset(headers)
    if limit and left and wait and int(left) <= int(limit) * RESERVE:
        _sleep(wait, f"{left} of {limit} API requests left this hour")


def _get(url, token):
    """GET as JSON. Rate limits are waited out, server and network errors
    retried; any other HTTP error is raised as it is."""
    req = urllib.request.Request(url, headers={
        "Authorization": f"Bearer {token}",
        "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
    })
    for attempt in range(TRIES):
        try:
            with urllib.request.urlopen(req, timeout=60) as resp:
                data = json.load(resp)
                headers = resp.headers
        except urllib.error.HTTPError as e:
            if _rate_limited(e):
                error, why = e, "rate limited"
                headers = e.headers or {}
                if headers.get("Retry-After"):
                    wait = float(headers["Retry-After"])
                elif headers.get("X-RateLimit-Remaining") == "0" and _until_reset(headers):
                    wait = _until_reset(headers)
                else:  # a secondary limit, which names no time
                    wait = 60 * 2 ** attempt
            elif e.code >= 500:
                error, why, wait = e, f"HTTP {e.code}", 5 * 2 ** attempt
            else:
                raise
        # URLError and timeouts, then a body cut off in transit.
        except (OSError, http.client.HTTPException, ValueError) as e:
            error, why, wait = e, str(e), 5 * 2 ** attempt
        else:
            _keep_reserve(headers)
            return data
        if attempt < TRIES - 1:
            _sleep(wait, why)
    raise RuntimeError(f"gave up on {url} after {TRIES} tries: {error}") from error


def _pages(path, params, token):
    page = 1
    while True:
        q = urllib.parse.urlencode({**params, "per_page": 100, "page": page})
        data = _get(f"{API}{path}?{q}", token)
        yield data
        if len(next(v for v in data.values() if isinstance(v, list))
               if isinstance(data, dict) else data) < 100:
            return
        page += 1


def _runs_between(repo, first, last, token):
    """Every run created from first to last. A slice at the cap is split in
    two, since what GitHub left out of it cannot be seen."""
    stamp = "%Y-%m-%dT%H:%M:%SZ"
    runs = []
    for data in _pages(f"/repos/{repo}/actions/runs",
                       {"created": f"{first:{stamp}}..{last:{stamp}}"}, token):
        runs += data["workflow_runs"]
        if data["total_count"] >= RUN_CAP or len(runs) >= RUN_CAP:
            break
    else:
        return runs
    if first == last:
        raise RuntimeError(f"{repo} has {RUN_CAP} or more runs created at {first:{stamp}}; "
                           "GitHub lists no more than that, so they cannot all be counted")
    middle = first + timedelta(seconds=(last - first) // timedelta(seconds=2))
    return (_runs_between(repo, first, middle, token)
            + _runs_between(repo, middle + timedelta(seconds=1), last, token))


def fetch_jobs(repo, since, until, token):
    """Every job of every run created from since to until, both days whole,
    tagged with its run. A job whose `if:` skipped it never queued."""
    window = days(since, until)
    first = datetime.fromisoformat(window[0]).replace(tzinfo=timezone.utc)
    last = first + timedelta(days=len(window), seconds=-1)
    # By id: a run created while a page is fetched pushes another onto the
    # next page, where it is listed again.
    runs = {run["id"]: run for run in _runs_between(repo, first, last, token)}
    print(f"{repo} {since}..{until}: {len(runs)} runs", file=sys.stderr, flush=True)
    jobs = []
    for run in runs.values():
        for data in _pages(f"/repos/{repo}/actions/runs/{run['id']}/jobs",
                           {"filter": "all"}, token):
            for job in data["jobs"]:
                if job.get("conclusion") == "skipped":
                    continue
                job["event"] = run.get("event")
                job["workflow_name"] = (run.get("path") or "").rsplit("/", 1)[-1] \
                    .rsplit(".", 1)[0] or run.get("name")
                jobs.append(job)
    return jobs


def count_org_jobs(org, since, until, token, counted):
    """(jobs across the org's repos, repos that could not be read).

    `counted` is {repo: jobs} already fetched. A repo the token may not read
    (403, 404) is skipped; any other failure aborts the count."""
    total, skipped = sum(counted.values()), 0
    done = {name.lower() for name in counted}
    for page in _pages(f"/orgs/{org}/repos", {"type": "all"}, token):
        for repo in page:
            if repo["full_name"].lower() in done:
                continue
            try:
                total += len(fetch_jobs(repo["full_name"], since, until, token))
            except urllib.error.HTTPError as e:
                if e.code not in (403, 404):
                    raise
                skipped += 1
    return total, skipped


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--repo", required=True, help="owner/name")
    ap.add_argument("--since", required=True, help="first day, YYYY-MM-DD")
    ap.add_argument("--until", required=True, help="last day, YYYY-MM-DD")
    ap.add_argument("--org", help="also compute the repo's share of this org")
    ap.add_argument("--threshold-report", action="store_true")
    mode = ap.add_mutually_exclusive_group()
    mode.add_argument("--list-days", action="store_true", help="print the days as JSON")
    mode.add_argument("--jobs-out", metavar="FILE", help="save the fetched jobs, no report")
    mode.add_argument("--jobs-in", metavar="DIR", help="report from saved jobs")
    args = ap.parse_args(argv)
    try:
        window = days(args.since, args.until)
    except ValueError as e:
        ap.error(str(e))
    if args.list_days:
        print(json.dumps(window))
        return 0
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if not token and (args.org or not args.jobs_in):
        print("set GITHUB_TOKEN or GH_TOKEN", file=sys.stderr)
        return 2
    missing = []
    if args.jobs_in:
        jobs, missing = load_jobs(args.jobs_in, args.repo, args.since, args.until)
    else:
        jobs = fetch_jobs(args.repo, args.since, args.until, token)
    if args.jobs_out:
        slim = [{key: job.get(key) for key in JOB_FIELDS} for job in jobs]
        Path(args.jobs_out).write_text(json.dumps(
            {"repo": args.repo, "since": args.since, "until": args.until, "jobs": slim}))
        return 0
    # Flushed before the org count, which can take hours and can fail.
    print(render_report(jobs, args.since, args.until, missing, args.threshold_report), flush=True)
    if missing:
        return 1
    if args.org:
        try:
            org = render_org(len(jobs), *count_org_jobs(
                args.org, args.since, args.until, token, {args.repo: len(jobs)}))
        except (RuntimeError, urllib.error.HTTPError) as e:
            org = f"Org share: not collected ({e})."
        print(f"\n{org}", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
