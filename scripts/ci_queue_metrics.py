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

--cost-report prints another report instead (issue #3135): what each workflow
costs per event over the window (both days included), for a before/after
comparison. Run numbers come from the run list; jobs are fetched for at most
--max-job-requests requests, and the job-minutes are scaled from that sample.
.github/workflows/ci-metrics.yml runs it.

--job-durations-report prints how long each job of each workflow runs over the
window, from the same sample, to set timeout-minutes by (issue #3199).

--artifact-report reports how many artifacts were created per UTC day and
their size and retention. It fetches at most --max-artifact-requests pages.
The report is not printed if that request cap or the API rate limit is hit.

  scripts/ci_queue_metrics.py --repo tuna-os/gtk-office-suite \\
      --since 2026-12-12 --until 2026-12-18 --artifact-report

--cache-report reports the Actions cache as it is now: total size and count,
both grouped by ref kind and by key family, and how many entries were never
accessed again. It reads only the cache usage and cache list endpoints, and
ignores --since and --until (issue #3117).

--cache-hit-report counts the cache restores (exact hit, restore-key hit, miss)
per workflow and action in the logs of the jobs of the same sample of runs,
reading at most --max-log-requests logs (issue #3117).

The API fetching is separate from the pure report functions. Cost metrics work
on parsed job dicts: each job carries the run's `event` and `workflow_name`
(attached by fetch_jobs) next to the API's `name`, `created_at`, `started_at`,
`completed_at`.
"""

import argparse
import http.client
import json
import math
import os
import re
import statistics
import sys
import time as _time
import urllib.error
import urllib.parse
import urllib.request
from datetime import datetime, time, timedelta, timezone

WAIT_JOBS = ("test", "Mandelbrot gate")
RENDER_WORKFLOWS = ("render-parity", "render-real")
THRESHOLD_MIN = 10.0
API = "https://api.github.com"
RETRY_STATUSES = (500, 502, 503, 504)
MAX_ATTEMPTS = 4  # in total, the first request included
BACKOFF_START = 2  # seconds; doubles after each failed attempt
REF_KINDS = ("main", "pull request", "tag", "other")
# A run of 7 or more hex digits with at least one decimal digit, so that a word
# such as "defaced" stays; a "sha256:" prefix goes with it.
KEY_HASH = re.compile(r"(?<![0-9A-Za-z])(?:sha256:)?(?=[a-f]*[0-9])[0-9a-f]{7,}(?![0-9A-Za-z])")
SEARCH_LIMIT = 1000  # a run list with a `created` filter returns no more
PROVISIONAL_BELOW = 10  # measured jobs under which a duration row is provisional


class RateLimited(Exception):
    """The API refused a request because the token's budget is spent."""


class ApiUnavailable(Exception):
    """A request kept failing with a transient error (5xx, timeout, connection)."""


class ArtifactRequestLimit(Exception):
    """The artifact report needs more API pages than its configured budget."""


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


# ---- Cost report (issue #3135) --------------------------------------------

def workflow_name(run):
    path = (run.get("path") or "").split("@")[0]
    return path.rsplit("/", 1)[-1].rsplit(".", 1)[0] or run.get("name")


def run_group(run):
    return workflow_name(run), run["event"]


def run_interval(run, now):
    """(start, end) of the run's latest attempt; one still running ends now."""
    start = parse_ts(run.get("run_started_at") or run["created_at"])
    end = parse_ts(run["updated_at"]) if run["status"] == "completed" else now
    return start, max(start, end)


def run_intervals(runs, now):
    return [run_interval(r, now) for r in runs]


def outcomes(runs):
    """Counts by conclusion. A cancelled or skipped run gave no verdict, so
    neither is in the failure rate's numerator or denominator."""
    done = [r["conclusion"] for r in runs if r["status"] == "completed"]
    cancelled, skipped = done.count("cancelled"), done.count("skipped")
    failed = done.count("failure") + done.count("timed_out")
    counted = len(done) - cancelled - skipped
    return {"failed": failed, "counted": counted, "cancelled": cancelled, "skipped": skipped,
            "unfinished": len(runs) - len(done), "failure_rate": failed / counted if counted else None}


def run_walls(runs):
    """Seconds from start to end of every run that ran to a verdict."""
    return [(end - start).total_seconds()
            for r in runs if r["status"] == "completed" and r["conclusion"] not in ("cancelled", "skipped")
            for start, end in [run_interval(r, None)]]


def critical_paths(runs):
    """{pull-request head SHA: seconds from its first run's creation to its
    last run's completion}, without SHAs that still have a run going."""
    by_sha = {}
    for r in runs:
        if r["event"] == "pull_request":
            by_sha.setdefault(r["head_sha"], []).append(r)
    return {sha: (max(parse_ts(r["updated_at"]) for r in group)
                  - min(parse_ts(r["created_at"]) for r in group)).total_seconds()
            for sha, group in by_sha.items() if all(r["status"] == "completed" for r in group)}


def peak_overlap(intervals):
    """Most intervals open at one instant; one ending as another starts do not overlap."""
    edges = sorted(edge for start, end in intervals if end > start
                   for edge in ((start, 1), (end, -1)))
    peak = level = 0
    for _, step in edges:
        level += step
        peak = max(peak, level)
    return peak


def grouped(runs):
    groups = {}
    for r in runs:
        groups.setdefault(run_group(r), []).append(r)
    return groups


def sample_runs(runs, budget):
    """At most `budget` runs, the same ones for the same input: one per
    (workflow, event) first, largest groups first, the rest in proportion to
    the group's size, and evenly spaced in time within each group."""
    groups = sorted(grouped(runs).items(), key=lambda kv: (-len(kv[1]), kv[0]))
    budget = min(budget, len(runs))
    quota = {key: int(i < budget) for i, (key, _) in enumerate(groups)}
    left, more = budget - sum(quota.values()), len(runs) - len(groups)
    if left:
        shares = {key: divmod(left * (len(group) - 1), more) for key, group in groups}
        for key, (whole, _) in shares.items():
            quota[key] += whole
        short = budget - sum(quota.values())
        for key in sorted(shares, key=lambda k: (-shares[k][1], k))[:short]:
            quota[key] += 1
    picked = []
    for key, group in groups:
        ordered = sorted(group, key=lambda r: (r["created_at"], r["id"]))
        picked += [ordered[(2 * i + 1) * len(ordered) // (2 * quota[key])] for i in range(quota[key])]
    return picked


def used_runner(job):
    """Skipped jobs, and jobs cancelled while queued, never held a runner."""
    return job.get("conclusion") != "skipped" and not (
        job.get("conclusion") == "cancelled" and not job.get("runner_id"))


def cost_summary(runs, jobs_by_run, days, now):
    """The report's numbers for `runs`. `jobs_by_run` is what
    fetch_sampled_jobs returned. Job numbers are scaled within each
    (workflow, event) group, and None when a group has no sampled run."""
    minutes = job_count = 0.0
    sampled, intervals, scalable, whole = 0, [], True, True
    for group in grouped(runs).values():
        fetched = [jobs_by_run[r["id"]] for r in group if r["id"] in jobs_by_run]
        sampled += len(fetched)
        whole = whole and len(fetched) == len(group)
        if not fetched:
            scalable = False
            continue
        for item in fetched:
            whole = whole and len(item["jobs"]) >= item["total"]
            ran = [j for j in item["jobs"] if used_runner(j)]
            scale = len(group) / len(fetched) * max(item["total"] / max(len(item["jobs"]), 1), 1)
            minutes += scale * sum(run_seconds(j) or 0 for j in ran) / 60
            job_count += scale * len(ran)
            intervals += [(parse_ts(j["started_at"]), parse_ts(j.get("completed_at")) or now)
                          for j in ran if j.get("started_at")]
    walls = run_walls(runs)
    return {**outcomes(runs), "runs": len(runs), "sampled": sampled,
            "minutes_per_day": minutes / days if scalable else None,
            "jobs_per_run": job_count / len(runs) if scalable and runs else None,
            "wall_median": statistics.median(walls) if walls else None, "wall_p90": percentile(walls, 90),
            "peak_runs": peak_overlap(run_intervals(runs, now)),
            "peak_jobs": peak_overlap(intervals) if whole else None}


def _fmt_num(value):
    return "n/a" if value is None else f"{value:.1f}"


def _cost_row(workflow, event, s):
    rate = "n/a" if s["failure_rate"] is None else f"{100 * s['failure_rate']:.1f}%"
    peak_jobs = "n/a (sampled)" if s["peak_jobs"] is None else s["peak_jobs"]
    cells = (workflow, event, s["runs"], _fmt_num(s["minutes_per_day"]), _fmt_num(s["jobs_per_run"]),
             f"{rate} ({s['failed']}/{s['counted']})", s["cancelled"], s["skipped"], s["unfinished"],
             f"{_fmt_min(s['wall_median'])} / {_fmt_min(s['wall_p90'])}", s["peak_runs"], peak_jobs,
             f"{s['sampled']}/{s['runs']}")
    return "| " + " | ".join(str(c) for c in cells) + " |"


def render_cost_report(runs, jobs_by_run, since, until, now):
    days = (until - since).days + 1
    header = ("Workflow", "Event", "Runs", "Job-min/day", "Jobs/run", "Failure rate", "Cancelled", "Skipped",
              "Unfinished", "Wall median / p90 (min)", "Peak runs", "Peak jobs", "Runs sampled for jobs")
    lines = [f"## CI cost, {since} to {until} ({days} days, UTC, both included)", "",
             "| " + " | ".join(header) + " |", "|" + " --- |" * len(header)]

    def add(workflow, event, chosen):
        lines.append(_cost_row(workflow, event, cost_summary(chosen, jobs_by_run, days, now)))

    by_workflow = {}
    for (workflow, event), group in sorted(grouped(runs).items()):
        by_workflow.setdefault(workflow, {})[event] = group
    for workflow, events in by_workflow.items():
        for event, group in events.items():
            add(f"`{workflow}`", event, group)
        if len(events) > 1:
            add(f"`{workflow}`", "**all**", [r for group in events.values() for r in group])
    for event in sorted({r["event"] for r in runs}):
        add("**all**", event, [r for r in runs if r["event"] == event])
    add("**all**", "**all**", runs)

    lines += ["", "| Pull-request head SHAs | SHAs | Critical path median / p90 (min) |", "| --- | --- | --- |"]
    paths = critical_paths(runs)
    cut = {r["head_sha"] for r in runs if r["event"] == "pull_request" and r["conclusion"] == "cancelled"}
    for label, values in (("every run completed", list(paths.values())),
                          ("of these, no run cancelled", [v for sha, v in paths.items() if sha not in cut])):
        median = statistics.median(values) if values else None
        lines.append(f"| {label} | {len(values)} | {_fmt_min(median)} / {_fmt_min(percentile(values, 90))} |")

    sampled = sum(r["id"] in jobs_by_run for r in runs)
    share = f" ({100 * sampled / len(runs):.1f}%)" if runs else ""
    lines += ["",
              f"- Jobs were fetched for {sampled} of {len(runs)} runs{share}. Job-min/day and jobs/run are scaled "
              "from that sample per workflow and event; n/a means a group had no sampled run.",
              "- Pipelines-as-Code checks (`.tekton/`) are not Actions runs and are not included.",
              "- Failure rate: failure and timed_out over completed runs, without cancelled and skipped ones. "
              "Wall time leaves out the same two.",
              "- A run lasts from the start of its latest attempt to its last update, time in the queue included. "
              "Peak runs counts overlapping runs created in the window.",
              "- Critical path: first run created to last run completed for one SHA, so a later re-run, or a draft "
              "marked ready on the same SHA, lengthens it.",
              "- Jobs that never held a runner (skipped, or cancelled while queued) are not counted."]
    if until >= now.date():
        lines.append("- **The window ends on a day that is not over**, so the per-day numbers are too low.")
    return "\n".join(lines)


def suggested_cap(p95_seconds):
    """1.5 x p95 in minutes, rounded up to 5 minutes, at least 10."""
    return max(10, 5 * math.ceil(p95_seconds * 1.5 / 300))


def render_job_durations_report(runs, jobs_by_run, since, until, now):
    """One row per (workflow, job name) over the sampled runs' jobs."""
    seconds, cut_off = {}, {}
    for r in runs:
        for job in jobs_by_run.get(r["id"], {}).get("jobs", []):
            conclusion = job.get("conclusion")
            if job.get("status") != "completed" or not used_runner(job):
                continue
            key = workflow_name(r), job["name"]
            if conclusion in ("success", "failure") and run_seconds(job) is not None:
                seconds.setdefault(key, []).append(run_seconds(job))
            elif conclusion in ("cancelled", "timed_out"):
                cut_off[key] = cut_off.get(key, 0) + 1

    header = ("Workflow", "Job", "Measured jobs", "Median (min)", "p95 (min)", "Max (min)",
              "1.5x p95 cap (min)", "Cancelled / timed out", "Note")
    lines = [f"## CI job durations, {since} to {until} (UTC, both included)", "",
             f"These figures come from a sample: jobs were fetched for {len(jobs_by_run)} of {len(runs)} runs.", "",
             "| " + " | ".join(header) + " |", "|" + " --- |" * len(header)]
    for key in sorted(seconds.keys() | cut_off.keys()):
        workflow, name = key
        values = seconds.get(key, [])
        p95 = percentile(values, 95)
        cells = (f"`{workflow}`", name.replace("|", r"\|"), len(values),
                 _fmt_min(statistics.median(values) if values else None), _fmt_min(p95),
                 _fmt_min(max(values, default=None)), "n/a" if p95 is None else suggested_cap(p95),
                 cut_off.get(key, 0), "provisional" if len(values) < PROVISIONAL_BELOW else "")
        lines.append("| " + " | ".join(str(c) for c in cells) + " |")

    lines += ["", "- Measured: completed jobs that concluded success or failure. Cancelled and timed_out jobs that "
                  "held a runner are only counted; some may have been stopped by their cap.",
              f"- Provisional: fewer than {PROVISIONAL_BELOW} measured jobs."]
    if any(len(item["jobs"]) < item["total"] for item in jobs_by_run.values()):
        lines.append("- Some runs' job lists were cut off by the request budget.")
    if until >= now.date():
        lines.append("- **The window ends on a day that is not over.**")
    return "\n".join(lines)


def render_artifact_report(artifacts, total_count, since, until, now):
    """Render artifact counts and bytes for each UTC day in an inclusive window."""
    days = {since + timedelta(days=n): {"count": 0, "bytes": 0, "expired": 0}
            for n in range((until - since).days + 1)}
    retention = {}
    window_artifacts = []
    for artifact in artifacts:
        created_at = parse_ts(artifact["created_at"])
        stats = days.get(created_at.astimezone(timezone.utc).date())
        if stats is None:
            continue
        window_artifacts.append(artifact)
        size = artifact["size_in_bytes"]
        stats["count"] += 1
        stats["bytes"] += size
        stats["expired"] += bool(artifact.get("expired"))
        expires = parse_ts(artifact.get("expires_at"))
        retention_days = round((expires - created_at).total_seconds() / 86400) if expires else None
        group = retention.setdefault(retention_days, {"count": 0, "bytes": 0})
        group["count"] += 1
        group["bytes"] += size

    lines = [
        f"# Artifact report: {since} to {until} (UTC)",
        f"- Repository-wide artifacts: **{total_count:,}**",
        f"- Generated: {now:%Y-%m-%d %H:%M UTC}",
        "",
        "| Created (UTC) | Artifacts | Size (bytes) | Expired |",
        "|---|---:|---:|---:|",
    ]
    for day, stats in days.items():
        lines.append(f"| {day} | {stats['count']} | {stats['bytes']} | {stats['expired']} |")
    lines.extend(["", "## Retention", "", "| Retention (days) | Artifacts | Size (bytes) |",
                  "|---:|---:|---:|"])
    for retention_days, stats in sorted(retention.items(), key=lambda item: (
            item[0] is None, item[0] if item[0] is not None else 0)):
        days_label = "unknown" if retention_days is None else str(retention_days)
        lines.append(f"| {days_label} | {stats['count']} | {stats['bytes']} |")
    lines.extend(["", "## Largest artifacts", "", "| Name | Size (bytes) |", "|---|---:|"])
    for artifact in sorted(window_artifacts, key=lambda item: item["size_in_bytes"], reverse=True)[:20]:
        name = artifact["name"].replace("|", r"\|")
        lines.append(f"| {name} | {artifact['size_in_bytes']} |")
    if until >= now.date():
        lines.append("\n- **The window ends on a day that is not over**, so the per-day numbers are incomplete.")
    return "\n".join(lines)


# ---- Cache report (issue #3117) -------------------------------------------

def ref_kind(ref):
    if ref == "refs/heads/main":
        return "main"
    if ref.startswith("refs/pull/"):
        return "pull request"
    return "tag" if ref.startswith("refs/tags/") else "other"


def key_family(key):
    """The cache key with its hashes and SHAs replaced by `*`."""
    return KEY_HASH.sub("*", key)


def never_accessed(cache):
    """Last access is the creation time, to the second."""
    age = parse_ts(cache["last_accessed_at"]) - parse_ts(cache["created_at"])
    return abs(age.total_seconds()) < 1


def _gib(size):
    return f"{size / 1024 ** 3:.2f}"


def render_cache_report(usage, caches, now):
    """`usage` is the cache usage endpoint's answer, `caches` the listed entries."""
    kinds = {kind: [] for kind in REF_KINDS}
    families = {}
    for cache in caches:
        kinds[ref_kind(cache["ref"])].append(cache["size_in_bytes"])
        families.setdefault(key_family(cache["key"]), []).append(cache["size_in_bytes"])
    lines = [
        "# Actions cache report",
        f"- Generated: {now:%Y-%m-%d %H:%M UTC}. A snapshot: `since` and `until` are ignored.",
        f"- Total: **{_gib(usage['active_caches_size_in_bytes'])} GB** in "
        f"**{usage['active_caches_count']}** caches (GB is 2^30 bytes)",
        f"- Not accessed since created: **{sum(map(never_accessed, caches))}** of {len(caches)} listed",
        "",
        "| Ref kind | GB | Caches |",
        "|---|---:|---:|",
    ]
    lines += [f"| {kind} | {_gib(sum(sizes))} | {len(sizes)} |" for kind, sizes in kinds.items()]
    lines += ["", "| Key family | GB | Caches |", "|---|---:|---:|"]
    for family, sizes in sorted(families.items(), key=lambda kv: (-sum(kv[1]), kv[0])):
        name = family.replace("|", r"\|")
        lines.append(f"| `{name}` | {_gib(sum(sizes))} | {len(sizes)} |")
    return "\n".join(lines)


# ---- Cache hit report (issue #3117) ---------------------------------------

LOG_LINE = re.compile(r"\ufeff?\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z (.*)")
ACTION_STEP = re.compile(r"([\w.-]+/[\w./-]+)@\S+")
RUST_HIT = re.compile(r'Restored from cache key ".*" full match: (true|false)\.?')
RESTORE_OUTCOMES = ("exact", "partial", "miss")


def restore_outcomes(log):
    """[(cache action, outcome)] for every restore a job log reports. Only the
    output of a `uses:` step counts; the header a step echoes (its script or
    inputs) is read for the step's `key` input and nothing else."""
    found, action, key, section, in_header, restore_key = [], None, None, None, False, False
    for line in log.splitlines():
        match = LOG_LINE.fullmatch(line)
        if not match:
            continue
        text = match[1]
        if text.startswith("##[group]Run "):
            step = ACTION_STEP.fullmatch(text.removeprefix("##[group]Run "))
            action, key, section, in_header, restore_key = step and step[1], None, None, True, False
        elif in_header:
            if text == "##[endgroup]":
                in_header = False
            elif not text.startswith(" "):
                section = text
            elif section == "with:" and text.startswith("  key: "):
                key = text.removeprefix("  key: ")
        elif not action:
            continue
        elif hit := RUST_HIT.fullmatch(text):
            found.append(("Swatinem/rust-cache", "exact" if hit[1] == "true" else "partial"))
        elif text == "No cache found.":
            found.append(("Swatinem/rust-cache", "miss"))
        elif text.startswith("Cache hit for restore-key: "):
            restore_key = True
        elif text.startswith("Cache restored from key: "):
            restored = text.removeprefix("Cache restored from key: ")
            partial = restore_key or (key is not None and restored.casefold() != key.casefold())
            found.append((action, "partial" if partial else "exact"))
        elif text.startswith("Cache not found for input keys: "):
            found.append((action, "miss"))
    return found


def sample_jobs(runs, jobs_by_run, budget):
    """(jobs that ran in the sampled runs, at most `budget` of them), picked
    as sample_runs picks runs: spread over every workflow and event."""
    ran = [{"id": job["id"], "created_at": job["created_at"], "path": run.get("path"),
            "name": run.get("name"), "event": run["event"]}
           for run in runs
           for job in jobs_by_run.get(run["id"], {}).get("jobs", [])
           if job.get("status") == "completed" and used_runner(job)]
    return ran, sample_runs(ran, budget)


def render_cache_hit_report(runs, jobs_by_run, ran, logs, since, until, now):
    """`logs` is [(job, its log, or None when the API no longer has it)]."""
    counts = {}
    for job, log in logs:
        for action, outcome in restore_outcomes(log or ""):
            for workflow in (f"`{workflow_name(job)}`", "**all**"):
                row = counts.setdefault((workflow, action), dict.fromkeys(RESTORE_OUTCOMES, 0))
                row[outcome] += 1
    missing = sum(log is None for _, log in logs)
    lines = [f"## Actions cache restores, {since} to {until} (UTC, both included)", "",
             f"These figures come from a sample: jobs were fetched for {len(jobs_by_run)} of {len(runs)} runs, "
             f"and logs were read for {len(logs) - missing} of {len(ran)} jobs that ran in those runs "
             f"({missing} missing or expired logs skipped).", ""]
    if counts:
        header = ("Workflow", "Cache action", "Exact hit", "Restore-key hit", "Miss", "Exact hit rate",
                  "Any hit rate")
        lines += ["| " + " | ".join(header) + " |", "|" + " --- |" * len(header)]
        for (workflow, action), row in sorted(counts.items(), key=lambda kv: (kv[0][0] == "**all**", kv[0])):
            total = sum(row.values())
            lines.append(f"| {workflow} | {action} | {row['exact']} | {row['partial']} | {row['miss']} | "
                         f"{100 * row['exact'] / total:.1f}% | {100 * (total - row['miss']) / total:.1f}% |")
    else:
        lines.append("**No data:** the logs read have no cache restore lines.")
    lines += ["", "- Counted: restores that Swatinem/rust-cache, actions/cache and actions/cache/restore (and other "
                  "actions that log the same lines) report. The counts are those of the sample, not scaled.",
              "- Buildx `type=gha` is not measured."]
    if any(len(item["jobs"]) < item["total"] for item in jobs_by_run.values()):
        lines.append("- Some runs' job lists were cut off by the request budget.")
    if until >= now.date():
        lines.append("- **The window ends on a day that is not over.**")
    return "\n".join(lines)


def day_slices(since, until):
    """[(first second, last second)] of each day, both dates included."""
    return [(start, start + timedelta(days=1, seconds=-1))
            for n in range((until - since).days + 1)
            for start in [datetime.combine(since + timedelta(days=n), time(), timezone.utc)]]


def split_window(start, end):
    """Two halves of an inclusive window, to the second."""
    seconds = int((end - start).total_seconds())
    if seconds < 1:
        raise ValueError(f"{SEARCH_LIMIT} or more runs created in one second ({start}); cannot list them all")
    middle = start + timedelta(seconds=seconds // 2)
    return (start, middle), (middle + timedelta(seconds=1), end)


def list_runs(slices, get_page):
    """Every run created in the slices, once each. `get_page(start, end, page)`
    returns the API's answer; a slice at the search limit is split."""
    runs, todo = {}, list(slices)
    while todo:
        start, end = todo.pop()
        data, page = get_page(start, end, 1), 1
        if data["total_count"] >= SEARCH_LIMIT:
            todo += split_window(start, end)
            continue
        while data["workflow_runs"]:
            runs.update((r["id"], r) for r in data["workflow_runs"])
            if page * 100 >= data["total_count"]:
                break
            page += 1
            data = get_page(start, end, page)
    return sorted(runs.values(), key=lambda r: (r["created_at"], r["id"]))


def fetch_sampled_jobs(sample, get_page, max_requests):
    """{run id: {"jobs": [...], "total": n}} in at most max_requests requests
    (the sample is no larger). A run with over 100 jobs takes its further
    pages from the requests to spare; `total` tells when they ran out."""
    spare, out = max_requests - len(sample), {}
    for run in sample:
        data, page = get_page(run["id"], 1), 1
        jobs = list(data["jobs"])
        while len(jobs) < data["total_count"] and spare > 0:
            page, spare = page + 1, spare - 1
            more = get_page(run["id"], page)["jobs"]
            if not more:
                break
            jobs += more
        out[run["id"]] = {"jobs": jobs, "total": data["total_count"]}
    return out


# ---- API fetching ---------------------------------------------------------

def _is_rate_limit(error):
    if error.code not in (403, 429):
        return False
    if error.code == 429 or error.headers.get("x-ratelimit-remaining") == "0" or error.headers.get("retry-after"):
        return True
    return b"rate limit" in error.read().lower()


def _sleep(seconds):
    _time.sleep(seconds)


def _get(url, token, read=json.load):
    """GET one API page, or whatever else `read` makes of the response. Transient failures (HTTP 500/502/503/504, timeouts,
    connection errors) are retried with exponential backoff, MAX_ATTEMPTS in
    total; 4xx and rate limits are not."""
    req = urllib.request.Request(url, headers={
        "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
    })
    # Job logs redirect to blob storage, which must not see the token.
    req.add_unredirected_header("Authorization", f"Bearer {token}")
    for attempt in range(1, MAX_ATTEMPTS + 1):
        try:
            with urllib.request.urlopen(req, timeout=60) as resp:
                return read(resp)
        except urllib.error.HTTPError as error:
            if _is_rate_limit(error):
                raise RateLimited(f"HTTP {error.code} from {url}") from error
            if error.code not in RETRY_STATUSES:
                raise
            failure, cause = f"HTTP {error.code}", error
        except (urllib.error.URLError, http.client.HTTPException, ConnectionError, TimeoutError) as error:
            # urllib wraps only connect-time failures in URLError; a reset or a
            # truncated body while reading the response arrives unwrapped.
            failure, cause = f"{type(error).__name__}: {error}", error
        if attempt == MAX_ATTEMPTS:
            raise ApiUnavailable(f"{failure} from {url} after {attempt} attempts") from cause
        _sleep(BACKOFF_START * 2 ** (attempt - 1))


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
            job["workflow_name"] = workflow_name(run)
            jobs.append(job)
    return jobs


def count_org_jobs(org, since, until, token):
    total = 0
    for repo in _paginate(f"/orgs/{org}/repos", {"type": "all"}, None, token):
        total += len(fetch_jobs(repo["full_name"], since, until, token))
    return total


def fetch_log(repo, job_id, token):
    """A job's log, or None when it is missing or has expired."""
    try:
        return _get(f"{API}/repos/{repo}/actions/jobs/{job_id}/logs", token,
                    lambda resp: resp.read().decode("utf-8", "replace"))
    except urllib.error.HTTPError as error:
        if error.code not in (404, 410):
            raise
        return None


def cache_hit_report(repo, since, until, max_job_requests, max_log_requests, token):
    def render(runs, jobs_by_run, since, until, now):
        ran, picked = sample_jobs(runs, jobs_by_run, max_log_requests)
        logs = [(job, fetch_log(repo, job["id"], token)) for job in picked]
        return render_cache_hit_report(runs, jobs_by_run, ran, logs, since, until, now)

    return jobs_report(render, repo, since, until, max_job_requests, token)


def jobs_report(render, repo, since, until, max_job_requests, token):
    """`render` over the window's runs and the jobs of a sample of them."""
    def runs_page(start, end, page):
        window = f"{start:%Y-%m-%dT%H:%M:%SZ}..{end:%Y-%m-%dT%H:%M:%SZ}"
        q = urllib.parse.urlencode({"created": window, "per_page": 100, "page": page})
        return _get(f"{API}/repos/{repo}/actions/runs?{q}", token)

    def jobs_page(run_id, page):
        # filter=all: a re-run's earlier attempts cost minutes too.
        q = urllib.parse.urlencode({"filter": "all", "per_page": 100, "page": page})
        return _get(f"{API}/repos/{repo}/actions/runs/{run_id}/jobs?{q}", token)

    runs = list_runs(day_slices(since, until), runs_page)
    jobs = fetch_sampled_jobs(sample_runs(runs, max_job_requests), jobs_page, max_job_requests)
    return render(runs, jobs, since, until, datetime.now(timezone.utc))


def fetch_artifacts(since, until, get_page, max_requests):
    """Return all artifacts created in the inclusive UTC date window and its total_count.

    GitHub sorts artifacts newest first. A full page before `since` proves that
    older pages cannot contribute; hitting the page budget before that proof
    raises instead of returning a report from incomplete data.
    """
    artifacts = []
    seen_ids = set()
    total_count = 0
    page = 1
    while True:
        if page > max_requests:
            raise ArtifactRequestLimit(f"needed more than {max_requests} artifact API requests")
        data = get_page(page)
        page_artifacts = data["artifacts"]
        if page == 1:
            total_count = data["total_count"]
        if not page_artifacts:
            break
        created_days = [parse_ts(item["created_at"]).astimezone(timezone.utc).date()
                        for item in page_artifacts]
        for item, day in zip(page_artifacts, created_days):
            artifact_id = item.get("id")
            if since <= day <= until and (artifact_id is None or artifact_id not in seen_ids):
                artifacts.append(item)
                if artifact_id is not None:
                    seen_ids.add(artifact_id)
        if all(day < since for day in created_days):
            break
        if len(page_artifacts) < 100 or page * 100 >= data["total_count"]:
            break
        if page == max_requests:
            raise ArtifactRequestLimit(f"needed more than {max_requests} artifact API requests")
        page += 1
    return artifacts, total_count


def artifact_report(repo, since, until, max_requests, token):
    def artifacts_page(page):
        q = urllib.parse.urlencode({"per_page": 100, "page": page})
        return _get(f"{API}/repos/{repo}/actions/artifacts?{q}", token)

    artifacts, total_count = fetch_artifacts(since, until, artifacts_page, max_requests)
    return render_artifact_report(artifacts, total_count, since, until, datetime.now(timezone.utc))


def cache_report(repo, token):
    usage = _get(f"{API}/repos/{repo}/actions/cache/usage", token)
    # Oldest first, so a restore during the listing does not reorder the pages;
    # by id, so an entry that moves between pages still counts once.
    caches = {c["id"]: c for c in _paginate(f"/repos/{repo}/actions/caches",
                                            {"sort": "created_at", "direction": "asc"},
                                            "actions_caches", token)}
    return render_cache_report(usage, list(caches.values()), datetime.now(timezone.utc))


def parse_day(value):
    return datetime.strptime(value, "%Y-%m-%d").date()


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--repo", required=True, help="owner/name")
    ap.add_argument("--since", required=True, help="YYYY-MM-DD")
    ap.add_argument("--until", required=True, help="YYYY-MM-DD")
    ap.add_argument("--org", help="also compute the repo's share of this org")
    ap.add_argument("--threshold-report", action="store_true")
    reports = ap.add_mutually_exclusive_group()
    reports.add_argument("--cost-report", action="store_true",
                         help="print cost, failure rate and wall time per workflow and event instead")
    reports.add_argument("--artifact-report", action="store_true",
                         help="report created artifacts, size and retention instead")
    reports.add_argument("--cache-report", action="store_true",
                         help="report the Actions cache as it is now instead; ignores --since and --until")
    reports.add_argument("--cache-hit-report", action="store_true",
                         help="count cache restore hits and misses in sampled job logs instead")
    reports.add_argument("--job-durations-report", action="store_true",
                         help="print run minutes and a suggested timeout per workflow job instead")
    ap.add_argument("--max-job-requests", type=int, default=500,
                    help="job requests --cost-report, --job-durations-report or --cache-hit-report may spend "
                         "(default %(default)s)")
    ap.add_argument("--max-log-requests", type=int, default=300,
                    help="job logs --cache-hit-report may download (default %(default)s)")
    ap.add_argument("--max-artifact-requests", type=int, default=600,
                    help="artifact pages --artifact-report may request (default %(default)s)")
    args = ap.parse_args(argv)
    sampled_render = render_cost_report if args.cost_report else \
        render_job_durations_report if args.job_durations_report else None
    sampled = sampled_render or args.cache_hit_report
    if sampled or args.artifact_report:
        try:
            since, until = parse_day(args.since), parse_day(args.until)
        except ValueError as error:
            ap.error(str(error))
        if since > until:
            ap.error("--since is after --until")
        if sampled and args.max_job_requests < 0:
            ap.error("--max-job-requests is negative")
        if args.cache_hit_report and args.max_log_requests < 0:
            ap.error("--max-log-requests is negative")
        if args.artifact_report and args.max_artifact_requests < 1:
            ap.error("--max-artifact-requests must be positive")
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if not token:
        print("set GITHUB_TOKEN or GH_TOKEN", file=sys.stderr)
        return 2
    try:
        if sampled_render:
            report = jobs_report(sampled_render, args.repo, since, until, args.max_job_requests, token)
        elif args.cache_hit_report:
            report = cache_hit_report(args.repo, since, until, args.max_job_requests, args.max_log_requests,
                                      token)
        elif args.artifact_report:
            report = artifact_report(args.repo, since, until, args.max_artifact_requests, token)
        elif args.cache_report:
            report = cache_report(args.repo, token)
        else:
            jobs = fetch_jobs(args.repo, args.since, args.until, token)
            org_total = count_org_jobs(args.org, args.since, args.until, token) \
                if args.org else None
            report = render_report(jobs, org_total, args.threshold_report)
    except RateLimited as error:
        print(f"stopped by the API rate limit, no report: {error}. Wait for the hourly reset; "
              "lower --max-job-requests, --max-log-requests or --max-artifact-requests for the selected report "
              "also helps.",
              file=sys.stderr)
        return 3
    except ApiUnavailable as error:
        print(f"the API kept failing, no report: {error}", file=sys.stderr)
        return 5
    except ArtifactRequestLimit as error:
        print(f"stopped at the artifact request cap, no report: {error}", file=sys.stderr)
        return 4
    print(report)
    return 0


if __name__ == "__main__":
    sys.exit(main())
