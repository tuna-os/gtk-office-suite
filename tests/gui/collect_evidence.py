#!/usr/bin/env python3
"""Turn recorded GUI journeys into a review-ready evidence bundle.

The journeys leave `<Class>.<test>.mp4` plus a small JSON sidecar in the
video directory. This renders each one to a GIF (what a pull request
comment can show inline) and a poster frame, and writes `summary.md` and
`evidence.json` describing what ran, on which revision, and how it went.

Deliberately dependency-free apart from ffmpeg, so CI can run it in the
same container without installing anything else, and a developer can run
it over a local run's output:

    python3 tests/gui/collect_evidence.py tests/gui/videos --out evidence

Exit status is 0 whenever the bundle was produced. Evidence collection
reports on a verdict, it does not issue one — the journey's own exit
status is what gates.
"""

import argparse
import hashlib
import json
import os
import shutil
import sys
import xml.etree.ElementTree as ET

# Import the recorder module directly rather than through the `framework`
# package: framework/__init__.py pulls in the AT-SPI harness (dogtail,
# mss, PIL), and collecting evidence must work anywhere ffmpeg does —
# including a plain PR check with none of the GUI dependencies installed.
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "framework"))
import recorder  # noqa: E402


#: Must match framework/base.py EVIDENCE_SCHEMA_VERSION (pinned by
#: tests/test_gui_evidence.py, which reads both).
EVIDENCE_SCHEMA_VERSION = 2

#: Outcomes the producer can write. Anything else is reported as "unknown".
KNOWN_OUTCOMES = ("passed", "failed", "skipped")

#: Mapping onto the capability ledger's result vocabulary. A recording can
#: never promote a capability: only "passed" maps to a result that could
#: support a claim, and the ledger validator stays the admission authority.
LEDGER_RESULT = {"passed": "pass", "failed": "fail", "skipped": "not-run",
                 "unknown": "unknown", "invalid": "unknown", "flaky": "unknown"}


def human_size(num_bytes: int) -> str:
    for unit in ("B", "KB", "MB", "GB"):
        if num_bytes < 1024 or unit == "GB":
            return f"{num_bytes:.0f} {unit}" if unit == "B" else f"{num_bytes:.1f} {unit}"
        num_bytes /= 1024.0
    return f"{num_bytes:.1f} GB"


def load_metadata(video_path: str) -> dict:
    sidecar = os.path.splitext(video_path)[0] + ".json"
    meta = {}
    if os.path.exists(sidecar):
        try:
            with open(sidecar) as f:
                meta = json.load(f)
        except (OSError, json.JSONDecodeError) as e:
            print(f"Warning: unreadable metadata for {video_path}: {e}")
    name = os.path.splitext(os.path.basename(video_path))[0]
    meta.setdefault("test", name)
    meta.setdefault("app", name.split(".")[0])
    meta.setdefault("outcome", "unknown")
    return meta


def validate_entry(meta: dict, video_path: str) -> list:
    """Reasons this sidecar cannot be trusted as a verdict (empty if fine)."""
    problems = []
    if meta.get("schema_version") != EVIDENCE_SCHEMA_VERSION:
        problems.append(f"schema_version {meta.get('schema_version')!r} "
                        f"(expected {EVIDENCE_SCHEMA_VERSION})")
    if meta.get("outcome") not in KNOWN_OUTCOMES:
        problems.append(f"outcome {meta.get('outcome')!r} is not one of "
                        f"{', '.join(KNOWN_OUTCOMES)}")
    if not meta.get("revision"):
        problems.append("no source revision recorded")
    declared = meta.get("video_sha256")
    if not declared:
        problems.append("no video hash recorded")
    elif declared != _sha256(video_path):
        problems.append("video does not match its recorded hash (stale or replaced clip)")
    return problems


def _sha256(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def _attempt_number(entry: dict):
    try:
        return int(entry.get("attempt", ""))
    except (TypeError, ValueError):
        return None


def retry_groups(entries: list) -> dict:
    """Journeys recorded more than once in one run as numbered attempts
    (a diagnostic rerun): {test: [entries, oldest attempt first]}.

    Only a clean history counts: every clip of the test from the same
    revision and run, each with its own attempt number. Anything else is a
    plain duplicate (`bundle_problems`)."""
    by_test = {}
    for e in entries:
        by_test.setdefault(e["test"], []).append(e)
    groups = {}
    for test, clips in by_test.items():
        if len(clips) < 2:
            continue
        numbers = [_attempt_number(e) for e in clips]
        same_run = len({(e.get("revision", ""), e.get("run_id", "")) for e in clips}) == 1
        if same_run and None not in numbers and len(set(numbers)) == len(numbers):
            groups[test] = sorted(clips, key=_attempt_number)
    return groups


def apply_retries(entries: list, groups: dict) -> None:
    """Keep every attempt of a retried journey (#1809). A failure followed
    by a pass is `flaky`: the history is kept and the latest attempt is
    reported as flaky, never passed. A retry is a diagnosis, not a verdict:
    there is no retry-until-green."""
    for clips in groups.values():
        history = [{"attempt": e.get("attempt", ""), "outcome": e["outcome"]} for e in clips]
        for e in clips:
            e["attempts"] = history
        latest = clips[-1]
        if latest["outcome"] == "passed" and any(e["outcome"] == "failed" for e in clips[:-1]):
            latest["outcome"] = "flaky"
            latest["ledger_result"] = LEDGER_RESULT["flaky"]
            latest["problems"].append(
                "passed only on attempt " + str(latest.get("attempt", "")) + " after a failed attempt")


def bundle_problems(entries: list) -> list:
    """Cross-entry problems: duplicate ids, mixed revisions or attempts.

    A journey's numbered attempts within one run (`retry_groups`) are its
    history, not duplicates, and their differing attempt numbers are not a
    mix."""
    problems = []
    groups = retry_groups(entries)
    seen = {}
    for e in entries:
        seen[e["test"]] = seen.get(e["test"], 0) + 1
    problems += [f"duplicate journey id {t!r}" for t, n in sorted(seen.items())
                 if n > 1 and t not in groups]
    for key in ("revision", "run_id"):
        values = {e.get(key, "") for e in entries}
        if len(values) > 1:
            problems.append(f"mixed {key}s across clips: {sorted(values)}")
    # Attempts must agree once each retried journey counts by its first.
    first = [e for e in entries if e["test"] not in groups] + [c[0] for c in groups.values()]
    values = {e.get("attempt", "") for e in first}
    if len(values) > 1:
        problems.append(f"mixed attempts across clips: {sorted(values)}")
    return problems


def load_junit(path: str):
    """Final per-test results from a JUnit file: ({id: outcome}, problems).

    The id is `<Class>.<test>` (last classname segment), the same shape the
    producer writes. A repeated id is a conflict, not a last-one-wins.
    """
    results, problems, dupes = {}, [], set()
    try:
        root = ET.parse(path).getroot()
    except (OSError, ET.ParseError) as e:
        return {}, [f"junit {path!r} unreadable: {e}"]
    for case in root.iter("testcase"):
        key = f"{(case.get('classname') or '').rsplit('.', 1)[-1]}.{case.get('name', '')}"
        if case.find("failure") is not None or case.find("error") is not None:
            outcome = "failed"
        elif case.find("skipped") is not None:
            outcome = "skipped"
        else:
            outcome = "passed"
        if key in results:
            dupes.add(key)
        results[key] = outcome
    for key in sorted(dupes):
        results.pop(key)
        problems.append(f"junit has conflicting duplicate results for {key!r}")
    return results, problems


def apply_junit(entries: list, results: dict) -> None:
    """JUnit is the authoritative final verdict; a clip may not contradict it.

    A failure on either side stays a failure. Any other disagreement, or a
    clip with no JUnit result at all, is unverified and never a pass.
    """
    for e in entries:
        final = results.get(e["test"])
        e["junit_outcome"] = final or "missing"
        if final is None:
            problem = "no final JUnit result for this journey"
        elif final == e["outcome"]:
            continue
        elif e["outcome"] == "flaky" and final == "passed":
            # The final result is the retry's; the history says it failed first.
            continue
        else:
            problem = (f"clip says {e['outcome']!r} but final JUnit result is {final!r}")
        e["problems"].append(problem)
        e["outcome"] = "failed" if "failed" in (final, e["outcome"]) else "invalid"
        e["ledger_result"] = LEDGER_RESULT[e["outcome"]]


def collect(video_dir: str, out_dir: str, title: str, gif: bool = True,
            junit: str = "") -> dict:
    os.makedirs(out_dir, exist_ok=True)
    videos = sorted(
        os.path.join(video_dir, f)
        for f in os.listdir(video_dir) if f.endswith(".mp4")
    ) if os.path.isdir(video_dir) else []

    entries = []
    for video in videos:
        meta = load_metadata(video)
        base = os.path.splitext(os.path.basename(video))[0]
        dest_video = os.path.join(out_dir, base + ".mp4")
        if os.path.abspath(video) != os.path.abspath(dest_video):
            shutil.copy(video, dest_video)

        problems = validate_entry(meta, video)
        outcome = meta["outcome"]
        if problems and outcome in ("passed", "skipped"):
            # An untrustworthy sidecar can never carry a passing verdict.
            outcome = "invalid"
        elif outcome not in KNOWN_OUTCOMES and outcome != "invalid":
            outcome = "unknown"
        entry = {
            "test": meta["test"],
            "app": meta["app"],
            "outcome": outcome,
            "declared_outcome": meta["outcome"],
            "ledger_result": LEDGER_RESULT.get(outcome, "unknown"),
            "problems": problems,
            "revision": meta.get("revision", ""),
            "run_id": meta.get("run_id", ""),
            "attempt": meta.get("attempt", ""),
            "video_sha256": meta.get("video_sha256", ""),
            "trust": meta.get("trust", "unknown"),
            "video": os.path.basename(dest_video),
            "video_bytes": os.path.getsize(dest_video),
            "duration_seconds": recorder.duration_seconds(dest_video),
        }
        poster = recorder.to_poster(dest_video)
        if poster:
            entry["poster"] = os.path.basename(poster)
        if gif:
            gif_path = recorder.to_gif(dest_video)
            if gif_path:
                entry["gif"] = os.path.basename(gif_path)
                entry["gif_bytes"] = os.path.getsize(gif_path)
        entries.append(entry)

    problems = bundle_problems(entries)
    apply_retries(entries, retry_groups(entries))
    if junit:
        results, junit_problems = load_junit(junit)
        problems += junit_problems
        apply_junit(entries, results)
    # The revision is what the clips themselves say, never the collector's
    # environment. Mixed revisions leave it empty and are listed as a problem.
    revisions = {e["revision"] for e in entries if e["revision"]}
    bundle = {
        "title": title,
        "schema_version": EVIDENCE_SCHEMA_VERSION,
        "revision": revisions.pop() if len(revisions) == 1 else "",
        "run_url": run_url(),
        "recorded": len(entries),
        "failed": sum(1 for e in entries if e["outcome"] == "failed"),
        "passed": sum(1 for e in entries if e["outcome"] == "passed"),
        "skipped": sum(1 for e in entries if e["outcome"] == "skipped"),
        "flaky": sum(1 for e in entries if e["outcome"] == "flaky"),
        "unverified": sum(1 for e in entries if e["outcome"] in ("unknown", "invalid")),
        "bundle_problems": problems,
        "all_passed": bool(entries) and not problems
                      and all(e["outcome"] == "passed" for e in entries),
        "entries": entries,
        "ffmpeg": bool(recorder.available()),
    }
    with open(os.path.join(out_dir, "evidence.json"), "w") as f:
        json.dump(bundle, f, indent=2)
    with open(os.path.join(out_dir, "summary.md"), "w") as f:
        f.write(render_markdown(bundle))
    return bundle


def run_url() -> str:
    server = os.environ.get("GITHUB_SERVER_URL", "https://github.com")
    repo = os.environ.get("GITHUB_REPOSITORY")
    run_id = os.environ.get("GITHUB_RUN_ID")
    return f"{server}/{repo}/actions/runs/{run_id}" if repo and run_id else ""


def render_markdown(bundle: dict) -> str:
    lines = [f"## {bundle['title']}", ""]
    if not bundle["entries"]:
        lines += [
            "No journey recordings were produced.",
            "",
            ("`ffmpeg` was not available in this environment, so nothing could be "
             "recorded." if not bundle["ffmpeg"] else
             "The run finished without recording a journey — check the job log; "
             "this is a harness problem, not a verdict about the feature."),
            "",
        ]
        return "\n".join(lines)

    if bundle.get("all_passed"):
        status = "all recorded journeys passed"
    elif bundle["failed"]:
        status = f"{bundle['failed']} of {bundle['recorded']} recorded journeys failed"
    else:
        status = (f"not every recorded journey passed: "
                  f"{bundle.get('passed', 0)} passed, {bundle.get('flaky', 0)} flaky, "
                  f"{bundle.get('skipped', 0)} skipped, "
                  f"{bundle.get('unverified', 0)} unverified of {bundle['recorded']}")
    lines += [f"{status}.", ""]
    for p in bundle.get("bundle_problems", []):
        lines.append(f"- ⚠️ {p}")
    if bundle.get("bundle_problems"):
        lines.append("")
    lines += ["| Journey | App | Result | Length | Video |",
              "|---|---|---|---|---|"]
    for e in bundle["entries"]:
        mark = {"passed": "✅ passed", "failed": "❌ failed",
                "skipped": "⏭ skipped", "flaky": "⚠️ flaky (passed on a retry)",
                "invalid": "⚠️ unverified",
                "unknown": "⚠️ unverified"}.get(e["outcome"], "⚠️ unverified")
        length = f"{e['duration_seconds']:.0f}s" if e.get("duration_seconds") else "—"
        lines.append(f"| `{e['test']}` | {e['app']} | {mark} | {length} | "
                     f"{e['video']} ({human_size(e['video_bytes'])}) |")
    lines.append("")
    if bundle["revision"]:
        lines.append(f"Recorded from the real applications at `{bundle['revision'][:12]}`.")
    if bundle["run_url"]:
        lines.append(f"Full videos: [workflow run artifacts]({bundle['run_url']}).")
    lines.append("")
    return "\n".join(lines)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("video_dir", help="directory containing recorded .mp4 journeys")
    parser.add_argument("--out", default="evidence", help="output directory")
    parser.add_argument("--title", default="Feature verification", help="report heading")
    parser.add_argument("--no-gif", action="store_true",
                        help="skip GIF rendering (faster; no inline preview)")
    parser.add_argument("--junit", default="",
                        help="final JUnit XML; clips must agree with it")
    args = parser.parse_args(argv)

    if not recorder.available():
        print("Warning: ffmpeg not found; GIFs and poster frames will be skipped")
    bundle = collect(args.video_dir, args.out, args.title, gif=not args.no_gif, junit=args.junit)
    print(f"{bundle['recorded']} recording(s) collected into {args.out}")
    if not shutil.which("ffprobe"):
        print("Note: ffprobe not found; durations omitted")
    return 0


if __name__ == "__main__":
    sys.exit(main())
