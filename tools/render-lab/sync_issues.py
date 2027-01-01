#!/usr/bin/env python3
"""Keep exactly one GitHub issue per non-green render-parity fixture, and
one tracker per app for the real-document corpus.

This turns the render lab into a work queue that agents (the hive) and
humans can pick from. Each issue has one acceptance criterion that CI
checks: "fixture <app>/<feature> is green". Issues are:

- opened when a fixture is red/amber/missing and has no open issue;
- updated in place when its verdict or metrics change;
- closed automatically when the fixture turns green;
- deduplicated by a hidden marker, never by title, so re-runs and
  concurrent runs can't create duplicates.

Blocked fixtures (manifest "needs") get the `blocked` label and point at
the architecture item they wait on, so they sort after unblocked work.

Usage: sync_issues.py <summary.json> [--repo OWNER/REPO] [--run-url URL] [--dry-run] [--mode render|export|real]
Requires `gh` authenticated with issues:write.
"""

import argparse
import json
import os
import subprocess
import sys

LABEL = "render-parity"
MARK = "<!-- render-parity:{} -->"
LABEL_EXPORT = "export-parity"
MARK_EXPORT = "<!-- export-parity:{} -->"
# The real-document corpus (real_corpus/, #1200): one tracker issue per
# app, a table of its documents that are not green (#3099, tuna-os/.github
# #364). MARK_REAL marks the per-document issues filed before that, which
# the sync closes into the trackers.
LABEL_REAL = "render-real"
MARK_REAL = "<!-- render-real:{} -->"
MARK_REAL_TRACKER = "<!-- render-real-tracker:{} -->"
REAL_CORPUS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "real_corpus", "manifest.json")
RANK = {"missing": 0, "red": 1, "amber": 2, "green": 3}
# Architecture item -> what it is, for fixtures.py NEEDS (empty since
# Phase 1 landed).
NEEDS_TEXT = {}
WHERE = {
    "letters": "`letters/src/bridge.rs` (model to buffer tags), `letters/src/page_container.rs`, `letters/src/layout.rs`",
    "tables": "`tables/src/grid_render.rs` (draw_grid), `tables-core/src/sheet.rs` (model), the xlsx/ods readers in tables-core",
    "decks": "`decks/src/canvas.rs` (draw_slide_multi), `decks-core/src/engine/model.rs`, `decks-core/src/engine/parse.rs`",
}


def gh(*args, input=None):
    r = subprocess.run(["gh", *args], capture_output=True, text=True, input=input)
    if r.returncode != 0:
        raise RuntimeError(f"gh {' '.join(args[:3])}: {r.stderr.strip()}")
    return r.stdout


def worst(verdicts):
    return min(verdicts.values(), key=lambda v: RANK[v]) if verdicts else "missing"


def fmt(v, spec):
    return "–" if v is None else spec.format(v)


def pages_cell(m):
    if m.get("page_count_match", True):
        return "ok"
    lo, ours = m.get("pages_lo"), m.get("pages_ours")
    if lo is None or ours is None:
        return "mismatch"
    return f"{ours}/{lo}"


MAX_LOST_LINES = 10
MAX_MISSED_WORDS = 30
# GitHub rejects an issue body over 65,536 characters.
MAX_TRACKER_CHARS = 60_000
# Mirrors compare.GREEN_WORDS (not imported: compare pulls in numpy and PIL).
GREEN_WORDS = 0.90


def clean(text):
    """Document text made safe for a markdown bullet: no pipes or backticks."""
    return " ".join(str(text).replace("|", " ").replace("`", "").split())


def lost_bullets(metrics):
    """Markdown bullets naming the text each tier lost and any page-count
    mismatch. Empty when nothing was lost or the keys are absent."""
    bullets = []
    for tier, m in sorted((metrics or {}).items()):
        if (m.get("lost_lines") or 0) > 0:
            lines = m.get("lost_line_words") or []
            shown = [
                "[" + " ".join(f"~~{clean(w.get('text'))}~~" if not w.get("found") else clean(w.get("text")) for w in ln) + "]"
                for ln in lines[:MAX_LOST_LINES]
            ]
            if len(lines) > MAX_LOST_LINES:
                shown.append("…")
            words = [clean(w) for w in (m.get("missed_words") or [])]
            missed = ", ".join(words[:MAX_MISSED_WORDS]) + (" …" if len(words) > MAX_MISSED_WORDS else "")
            text = f"- Tier {tier}: lost {m['lost_lines']} line(s)"
            if shown:
                text += ": " + " ".join(shown)
            if missed:
                text += f". Missed words: {missed}"
            bullets.append(text)
        elif m.get("words") is not None and m["words"] < GREEN_WORDS and m.get("missed_words"):
            words = [clean(w) for w in m["missed_words"]]
            missed = ", ".join(words[:MAX_MISSED_WORDS]) + (" …" if len(words) > MAX_MISSED_WORDS else "")
            bullets.append(f"- Tier {tier}: found {m['words']:.0%} of LibreOffice's words. Missed words: {missed}")
        if not m.get("page_count_match", True) and m.get("pages_ours") is not None and m.get("pages_lo") is not None:
            bullets.append(f"- Tier {tier}: ours {m['pages_ours']} slides/pages vs LibreOffice {m['pages_lo']}")
    return bullets


def lost_section(metrics):
    """A short "What was lost" section, so a fixture's issue is actionable
    without the CI artifact. "" when there is nothing to report."""
    bullets = lost_bullets(metrics)
    return "\n### What was lost\n\n" + "\n".join(bullets) + "\n" if bullets else ""


def tracker_lost_section(fixtures, room):
    """What tier A lost in each document, in the order given. Whole entries
    are dropped from the end to keep the section within `room` characters."""
    entries = []
    for fx in fixtures:
        bullets = lost_bullets({"A": fx["metrics"].get("A") or {}})
        if bullets:
            entries.append(f"\n`{fx['feature']}`\n\n" + "\n".join(bullets) + "\n")
    if not entries:
        return ""
    for kept in range(len(entries), -1, -1):
        left_out = len(entries) - kept
        note = f"\n{left_out} more document(s) left out to fit GitHub's issue size limit; the CI report has them.\n" if left_out else ""
        section = "\n### What tier A lost\n" + "".join(entries[:kept]) + note
        if len(section) <= room:
            break
    return section


def body(fx, run_url, mode="render"):
    key = fx["fixture"]
    rows = "\n".join(
        f"| {t} | {m['verdict']} | {fmt(m.get('ink'), '{:.2f}')} | {fmt(m.get('words'), '{:.0%}')} | "
        f"{fmt(m.get('disp_pt'), '{:.1f}pt')} | {fmt(m.get('colors'), '{:.0%}')} | {fmt(m.get('ssim'), '{:.2f}')} | "
        f"{fmt(m.get('scale'), '{:.2f}×')} | {fmt(m.get('lost_lines'), '{:d}')} | {pages_cell(m)} |"
        for t, m in sorted(fx["metrics"].items())
    ) or "| – | missing | | | | | | | | |"
    blocked = ""
    if fx.get("needs"):
        blocked = (
            f"\n> [!IMPORTANT]\n> **Blocked by:** {NEEDS_TEXT.get(fx['needs'], fx['needs'])}. "
            "Don't work around it in widget code. Build the architecture item first "
            "(docs/RENDER-PARITY-ROADMAP.md, Phase 1).\n"
        )
    run = f"\nLatest CI run with the side-by-side report: {run_url}\n" if run_url else ""
    rows += lost_section(fx["metrics"]) and "\n" + lost_section(fx["metrics"])
    if mode == "real":
        return real_body(fx, rows, run)
    if mode == "export":
        return f"""{MARK_EXPORT.format(key)}
Our editor's PDF export of the `{key}` fixture does not match LibreOffice's PDF of the same file.
{blocked}
**Must be visible:** {fx['expect']}

| tier | verdict | ink | words found | Δ position | colours | SSIM | scale | lost lines | pages |
|---|---|---|---|---|---|---|---|---|---|
{rows}
{run}
### Acceptance (checked by CI, not by hand)

- The `Render parity` workflow's export job reports `{key}` as **green** for the export tier.
- `tools/render-lab/baseline-export.json` is updated in the same PR (`tools/render-lab/run-export.sh --app {fx['app']} --update-baseline`).
- No other export fixture regresses (the export ratchet fails the PR otherwise).

This issue closes itself when the fixture's export turns green on `main`.

### Reproduce

```bash
podman build -t gui-test tests/gui/container && podman build -t render-lab tools/render-lab
tools/render-lab/run-export.sh --app {fx['app']}
xdg-open render-lab-out/export-report.html   # look at {key}
```

Fixture source: `tools/render-lab/fixtures.py` (`{fx['file']}`). Likely code: {WHERE.get(fx['app'], '')}.
"""
    return f"""{MARK.format(key)}
Our editor's on-screen rendering of the `{key}` fixture does not match LibreOffice's rendering of the same file.
{blocked}
**Must be visible:** {fx['expect']}

| tier | verdict | ink | words found | Δ position | colours | SSIM | scale | lost lines | pages |
|---|---|---|---|---|---|---|---|---|---|
{rows}
{run}
### Acceptance (checked by CI, not by hand)

- The `Render parity` workflow reports `{key}` as **green** for tiers A and B.
- `tools/render-lab/baseline.json` is updated in the same PR (`tools/render-lab/run.sh --app {fx['app']} --update-baseline`).
- No other fixture regresses (the ratchet fails the PR otherwise).

This issue closes itself when the fixture turns green on `main`.

### Reproduce

```bash
podman build -t gui-test tests/gui/container && podman build -t render-lab tools/render-lab
tools/render-lab/run.sh --app {fx['app']}
xdg-open render-lab-out/report.html   # look at {key}
```

Fixture source: `tools/render-lab/fixtures.py` (`{fx['file']}`). Likely code: {WHERE.get(fx['app'], '')}.
"""


def real_source(fx):
    """The corpus entry (source, licence, publisher) for a real document."""
    try:
        corpus = json.load(open(REAL_CORPUS))
    except OSError:
        return {}
    return next((e for e in corpus if e["app"] == fx["app"] and e["feature"] == fx["feature"]), {})


def real_body(fx, rows, run):
    key, src = fx["fixture"], real_source(fx)
    origin = (
        f"[{src.get('expect', fx['expect'])}]({src['page']}) ({src.get('source')}, {src.get('license')}"
        + (f", {src['publisher'].split(' | ')[0]}" if src.get("publisher") else "")
        + f"; [file]({src['url']}))"
        if src.get("page") else f"`{fx['file']}`"
    )
    return f"""{MARK_REAL.format(key)}
A published document from the real-document corpus does not render like LibreOffice in our editor.

**Document:** {origin}

| tier | verdict | ink | words found | Δ position | colours | SSIM | scale | lost lines | pages |
|---|---|---|---|---|---|---|---|---|---|
{rows}
{run}
A real document mixes many features, so first find which one is wrong in the side-by-side report and
reduce it to a single-feature fixture in `tools/render-lab/fixtures.py`: that fixture gets its own
`render-parity` issue, and fixing it is how this document moves.

### Acceptance (checked by CI, not by hand)

- The `Render parity (real documents)` workflow reports `{key}` as **green** for tiers A and B.
- `tools/render-lab/baseline-real.json` is updated in the same PR
  (`RENDER_LAB_CORPUS=real tools/render-lab/run.sh --app {fx['app']} --update-baseline`).
- No other real document regresses (the ratchet fails the PR otherwise).

This issue closes itself when the document turns green on `main`.

### Reproduce

```bash
podman build -t gui-test tests/gui/container && podman build -t render-lab tools/render-lab
RENDER_LAB_CORPUS=real tools/render-lab/run.sh --app {fx['app']}
xdg-open render-lab-out/report.html   # look at {key}
```
"""


def doc_link(fx):
    """The document's name, linked to its publisher's page when the corpus
    records one."""
    src = real_source(fx)
    name = clean(src.get("expect", fx.get("expect", fx["feature"])))[:80]
    return f"[{name}]({src['page']})" if src.get("page") else name


def tracker_title(app, n):
    return f"[{LABEL_REAL}] {app}: {n} real document{'s' if n != 1 else ''} not green"


def tracker_body(app, fixtures, run_url):
    """One app's tracker: a row per real document that is not green, worst
    first, with what each tier measured, then the text tier A lost."""
    fixtures = sorted(fixtures, key=lambda f: (RANK[worst(f["verdicts"])], f["feature"]))

    def cell(fx, tier, key, spec):
        return fmt((fx["metrics"].get(tier) or {}).get(key), spec)

    rows = "\n".join(
        f"| `{fx['feature']}` | {doc_link(fx)} | **{worst(fx['verdicts'])}** | "
        f"{fx['verdicts'].get('A', '–')} | {fx['verdicts'].get('B', '–')} | "
        f"{cell(fx, 'A', 'words', '{:.0%}')} | {cell(fx, 'A', 'ssim', '{:.2f}')} | "
        f"{cell(fx, 'A', 'scale', '{:.2f}×')} | {pages_cell(fx['metrics'].get('A') or {})} |"
        for fx in fixtures
    )
    run = f"\nLatest CI run with the side-by-side report: {run_url}\n" if run_url else ""
    head = f"""{MARK_REAL_TRACKER.format(app)}
Published documents from the real-document corpus that {app.capitalize()} does not yet render like
LibreOffice. This issue is kept up to date by `Render parity (real documents)` on `main`: rows leave
the table as documents turn green, and it closes when none is left.

| document | source | worst | A | B | words (A) | SSIM (A) | scale (A) | pages (A) |
|---|---|---|---|---|---|---|---|---|
{rows}
{run}"""
    tail = f"""
### How to move a document

A real document mixes many features, so first find which one is wrong in the side-by-side report and
reduce it to a single-feature fixture in `tools/render-lab/fixtures.py`: that fixture gets its own
`render-parity` issue, and fixing it is how the document moves. Record the improvement in
`tools/render-lab/baseline-real.json` from a measured `Render parity (real documents)` run.

### Reproduce

```bash
podman build -t gui-test tests/gui/container && podman build -t render-lab tools/render-lab
RENDER_LAB_CORPUS=real tools/render-lab/run.sh --app {app}
xdg-open render-lab-out/report.html
```
"""
    return head + tracker_lost_section(fixtures, MAX_TRACKER_CHARS - len(head) - len(tail)) + tail


def sync_real(summary, existing, repo, run_url, dry_run):
    """One tracker per app (#3099); per-document issues are closed into it."""
    trackers, per_doc = {}, []
    for issue in existing:
        text = issue["body"] or ""
        app = next((a for a in ("letters", "tables", "decks") if MARK_REAL_TRACKER.format(a) in text), None)
        if app:
            trackers[app] = issue["number"]
        elif "<!-- render-real:" in text:
            per_doc.append(issue["number"])
    apps = sorted({fx["app"] for fx in summary["fixtures"]})
    for app in apps:
        open_docs = [fx for fx in summary["fixtures"] if fx["app"] == app and worst(fx["verdicts"]) != "green"]
        num = trackers.get(app)
        if not open_docs:
            if num:
                print(f"close tracker #{num} {app}")
                if not dry_run:
                    gh("issue", "close", str(num), *repo, "--comment", f"Every real {app} document is green on main. {run_url or ''}")
                trackers.pop(app)
            continue
        title, text = tracker_title(app, len(open_docs)), tracker_body(app, open_docs, run_url)
        if num:
            print(f"update tracker #{num} {app} ({len(open_docs)})")
            if not dry_run:
                gh("issue", "edit", str(num), *repo, "--title", title, "--body-file", "-", input=text)
        else:
            print(f"open tracker {app} ({len(open_docs)})")
            if not dry_run:
                url = gh("issue", "create", *repo, "--title", title, "--label", f"{LABEL_REAL},app:{app}", "--body-file", "-", input=text)
                trackers[app] = int(url.strip().rsplit("/", 1)[-1])
    for num in per_doc:
        where = ", ".join(f"#{n}" for _, n in sorted(trackers.items())) or "nothing: every document is green"
        print(f"close per-document #{num}")
        if not dry_run:
            gh("issue", "close", str(num), *repo, "--comment", f"Real documents are now tracked in one issue per app (#3099): {where}.")
    print(f"{LABEL_REAL}: {len(trackers)} tracker(s), {len(per_doc)} per-document issue(s) closed")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("summary")
    ap.add_argument("--repo")
    ap.add_argument("--run-url")
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--mode", choices=("render", "export", "real"), default="render")
    args = ap.parse_args()
    repo = ["--repo", args.repo] if args.repo else []
    label = {"export": LABEL_EXPORT, "real": LABEL_REAL}.get(args.mode, LABEL)
    mark = {"export": MARK_EXPORT, "real": MARK_REAL}.get(args.mode, MARK)

    summary = json.load(open(args.summary))
    if not args.dry_run:
        for name, color in ((label, "d93f0b"), ("blocked", "cccccc"), ("app:letters", "1d76db"), ("app:tables", "0e8a16"), ("app:decks", "fbca04")):
            subprocess.run(["gh", "label", "create", name, "--color", color, "--force", *repo], capture_output=True)
        existing = json.loads(gh("issue", "list", *repo, "--label", label, "--state", "open", "--limit", "500", "--json", "number,body"))
    else:
        existing = []
    if args.mode == "real":
        sync_real(summary, existing, repo, args.run_url, args.dry_run)
        return
    by_key = {}
    for issue in existing:
        for fx in summary["fixtures"]:
            if mark.format(fx["fixture"]) in (issue["body"] or ""):
                by_key[fx["fixture"]] = issue["number"]

    opened = updated = closed = 0
    for fx in summary["fixtures"]:
        key, v = fx["fixture"], worst(fx["verdicts"])
        num = by_key.get(key)
        if v == "green":
            if num:
                print(f"close #{num} {key}")
                if not args.dry_run:
                    gh("issue", "close", str(num), *repo, "--comment", f"`{key}` is green on main. Closing. {args.run_url or ''}")
                closed += 1
            continue
        title = f"[{label}] {key} is {v}: {fx['expect'][:70]}"
        labels = [label, f"app:{fx['app']}"] + (["blocked"] if fx.get("needs") else [])
        text = body(fx, args.run_url, args.mode)
        if num:
            print(f"update #{num} {key} ({v})")
            if not args.dry_run:
                gh("issue", "edit", str(num), *repo, "--title", title, "--body-file", "-", input=text)
            updated += 1
        else:
            print(f"open {key} ({v})")
            if not args.dry_run:
                gh("issue", "create", *repo, "--title", title, "--label", ",".join(labels), "--body-file", "-", input=text)
            opened += 1
    print(f"{label} issues: {opened} opened, {updated} updated, {closed} closed")


if __name__ == "__main__":
    try:
        main()
    except RuntimeError as e:
        sys.exit(str(e))
