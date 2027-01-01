#!/usr/bin/env python3
"""Select and validate the Lifafa build that may be published."""

import json
import os
import re
import subprocess
import sys


TAG = re.compile(r"^lifafa-v([0-9]+(?:\.[0-9]+)*)-tuna([0-9]+)$")
BUILD_JOBS = ("Lifafa Flatpak (x86_64)", "Lifafa Flatpak (aarch64)")
ALLOWED_EVENTS = {"push", "workflow_dispatch"}


class ReleaseError(Exception):
    """The release cannot safely proceed."""


class SkipRelease(Exception):
    """The candidate is not ready or is already superseded."""


def tag_key(tag):
    """Return a numeric version/suffix key, or None for a non-release tag."""
    match = TAG.fullmatch(tag)
    if not match:
        return None
    version = [int(component) for component in match.group(1).split(".")]
    while len(version) > 1 and version[-1] == 0:
        version.pop()
    return tuple(version), int(match.group(2))


def _tag_names(refs):
    names = []
    for ref in refs:
        name = ref.get("ref", "") if isinstance(ref, dict) else ref
        if isinstance(name, str):
            names.append(name.removeprefix("refs/tags/"))
    return names


def newest_tag(refs):
    candidates = [name for name in _tag_names(refs) if tag_key(name) is not None]
    if not candidates:
        raise ReleaseError("no lifafa-v<version>-tuna<n> tags were found")
    return max(candidates, key=tag_key)


def _published_releases(releases):
    return [
        release["tag_name"]
        for release in releases
        if not release.get("draft") and tag_key(release.get("tag_name", "")) is not None
    ]


def candidate_tag(mode, repository, tags, releases, event=None):
    if mode == "schedule":
        tag = newest_tag(tags)
    elif mode == "workflow_run":
        if not isinstance(event, dict):
            raise ReleaseError("workflow_run did not include a run")
        tag = event.get("head_branch", "")
        if tag_key(tag) is None:
            raise ReleaseError(f"{tag!r} is not a lifafa-v<version>-tuna<n> tag")
        if event.get("event") not in ALLOWED_EVENTS:
            raise ReleaseError(f"run {event.get('id')} has unsupported event {event.get('event')!r}")
        if (event.get("head_repository") or {}).get("full_name") != repository:
            raise ReleaseError(f"run {event.get('id')} did not originate in {repository}")
    else:
        raise ReleaseError(f"unsupported release trigger {mode!r}")

    key = tag_key(tag)
    published = _published_releases(releases)
    if tag in published:
        raise SkipRelease(f"{tag} already has a published release")
    newer_published = [name for name in published if tag_key(name) > key]
    if newer_published:
        newest = max(newer_published, key=tag_key)
        raise SkipRelease(f"{tag} is older than published release {newest}")

    latest = newest_tag(tags)
    if tag_key(tag) < tag_key(latest):
        raise SkipRelease(f"{tag} is older than the newest Lifafa tag {latest}")
    return tag


def newest_build_run(runs, tag, repository):
    candidates = [
        run for run in runs
        if run.get("head_branch") == tag
        and run.get("event") in ALLOWED_EVENTS
        and (run.get("head_repository") or {}).get("full_name") == repository
    ]
    if not candidates:
        raise ReleaseError(f"no Lifafa Flatpak run was found for {tag} in {repository}")
    run = max(
        candidates,
        key=lambda item: (
            int(item.get("run_number", 0)),
            int(item.get("run_attempt", 0)),
            int(item.get("id", 0)),
        ),
    )
    if run.get("status") != "completed":
        raise SkipRelease(f"the Lifafa Flatpak run {run.get('id')} for {tag} is still running")
    if run.get("conclusion") != "success":
        raise ReleaseError(
            f"the newest Lifafa Flatpak run {run.get('id')} for {tag} "
            f"completed with {run.get('conclusion') or 'no conclusion'}"
        )
    return run


def release_plan(mode, repository, tags, releases, runs, event=None):
    tag = candidate_tag(mode, repository, tags, releases, event)
    run = event if mode == "workflow_run" else newest_build_run(runs, tag, repository)
    if run.get("status") != "completed":
        raise SkipRelease(f"the Lifafa Flatpak run {run.get('id')} for {tag} is still running")
    if run.get("conclusion") != "success":
        raise ReleaseError(
            f"the Lifafa Flatpak run {run.get('id')} for {tag} "
            f"completed with {run.get('conclusion') or 'no conclusion'}"
        )
    sha = run.get("head_sha", "")
    run_id = run.get("id")
    if not sha or not run_id:
        raise ReleaseError(f"the Lifafa Flatpak run for {tag} has no id or head SHA")
    return {"tag": tag, "run_id": str(run_id), "sha": sha}


def require_both_builds(jobs, run_id):
    for expected in BUILD_JOBS:
        found = [job for job in jobs if job.get("name") == expected]
        if len(found) != 1:
            result = f"found {len(found)} matching jobs"
        elif found[0].get("conclusion") != "success":
            result = found[0].get("conclusion") or "no conclusion"
        else:
            continue
        raise ReleaseError(
            f"run {run_id} did not build both architecture builds successfully; "
            f"{expected}: {result}"
        )


def _api_pages(endpoint):
    result = subprocess.run(
        ["gh", "api", "--paginate", "--slurp", endpoint],
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode:
        raise ReleaseError(f"gh api {endpoint} failed: {result.stderr.strip()}")
    try:
        pages = json.loads(result.stdout)
    except json.JSONDecodeError as error:
        raise ReleaseError(f"gh api {endpoint} returned invalid JSON: {error}") from error
    if not isinstance(pages, list):
        raise ReleaseError(f"gh api {endpoint} returned an unexpected response")
    return pages


def _items(pages, key=None):
    items = []
    for page in pages:
        values = page.get(key, []) if key else page
        if isinstance(values, list):
            items.extend(values)
    return items


def _event_from_env():
    return {
        "id": os.environ.get("EVENT_RUN_ID", ""),
        "run_number": os.environ.get("EVENT_RUN_NUMBER", "0"),
        "event": os.environ.get("EVENT_TYPE", ""),
        "status": os.environ.get("EVENT_STATUS", ""),
        "conclusion": os.environ.get("EVENT_CONCLUSION", ""),
        "head_branch": os.environ.get("EVENT_TAG", ""),
        "head_sha": os.environ.get("EVENT_SHA", ""),
        "head_repository": {"full_name": os.environ.get("EVENT_REPOSITORY", "")},
    }


def _write_output(values):
    output = os.environ.get("GITHUB_OUTPUT")
    lines = [f"{key}={value}" for key, value in values.items()]
    if output:
        with open(output, "a", encoding="utf-8") as handle:
            handle.write("\n".join(lines) + "\n")
    else:
        print("\n".join(lines))


def main():
    repository = os.environ["GH_REPO"]
    mode = os.environ["GITHUB_EVENT_NAME"]
    event = _event_from_env() if mode == "workflow_run" else None
    try:
        tags = _items(_api_pages(f"repos/{repository}/git/matching-refs/tags/lifafa-v"))
        releases = _items(_api_pages(f"repos/{repository}/releases?per_page=100"))
        tag = candidate_tag(mode, repository, tags, releases, event)
        if mode == "workflow_run":
            runs = [event]
        else:
            runs = _items(_api_pages(
                f"repos/{repository}/actions/workflows/lifafa-flatpak.yml/runs"
                "?per_page=100",
            ), "workflow_runs")
        plan = release_plan(mode, repository, tags, releases, runs, event)
        jobs = _items(_api_pages(
            f"repos/{repository}/actions/runs/{plan['run_id']}/jobs"
            "?filter=latest&per_page=100",
        ), "jobs")
        require_both_builds(jobs, plan["run_id"])
    except SkipRelease as skip:
        _write_output({"proceed": "false", "skip_reason": str(skip)})
        return 0
    except (ReleaseError, KeyError) as error:
        print(f"::error::{error}", file=sys.stderr)
        return 1

    _write_output({
        "proceed": "true",
        "tag": plan["tag"],
        "run_id": plan["run_id"],
        "head_sha": plan["sha"],
    })
    return 0


if __name__ == "__main__":
    sys.exit(main())
