#!/usr/bin/env bash
# Render lab driver. On the host it re-executes itself inside the
# render-lab container; inside, it runs the whole pipeline:
#   fixtures -> LibreOffice reference -> build -> capture (A, B) -> compare
#
#   tools/render-lab/run.sh                      # everything
#   tools/render-lab/run.sh --app decks --tier A # narrower
#   RENDER_LAB_OUT=/tmp/x tools/render-lab/run.sh
#   RENDER_LAB_CORPUS=real tools/render-lab/run.sh --app letters
#   RENDER_LAB_CORPUS=real RENDER_LAB_SHARD=1/2 tools/render-lab/run.sh --app letters
#   RENDER_LAB_SHARD=1/2 tools/render-lab/run.sh --app letters   # half the fixtures
#
# RENDER_LAB_CORPUS=real runs the published real documents of
# tools/render-lab/real_corpus (#1200) instead of the single-feature
# fixtures: fetched by fetch_real_corpus.py into RENDER_LAB_CORPUS_CACHE
# (default .cache/render-lab-corpus), no edit journeys, and ratcheted
# against tools/render-lab/baseline-real.json.
#
# RENDER_LAB_OFFICE_REFS=<refs.json> (from `publisher_pdfs.py --refs-out`)
# also renders those publisher Office PDFs as office-<n>.png and writes
# render-lab-out/office-vs-lo.json, where Office and LibreOffice disagree.
#
# Output: render-lab-out/report.html and render-lab-out/scorecard.json.
# The committed baseline (tools/render-lab/baseline.json, verdicts only) is
# the ratchet; --update-baseline rewrites it after an improvement.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LAB="$REPO/tools/render-lab"
OUT="${RENDER_LAB_OUT:-$REPO/render-lab-out}"

if [ -z "${RENDER_LAB:-}" ]; then
    ENGINE="${CONTAINER_ENGINE:-$(command -v podman || command -v docker)}"
    IMAGE="${RENDER_LAB_IMAGE:-render-lab}"
    mkdir -p "${HOME}/.cache/render-lab-cargo"
    exec "$ENGINE" run --rm -i \
        -v "$REPO:/workspace:Z" \
        -v "${HOME}/.cache/render-lab-cargo:/cargo-home:Z" \
        -e CARGO_HOME=/cargo-home -e PATH=/usr/local/cargo/bin:/usr/local/bin:/usr/bin:/bin \
        -e CARGO_PROFILE_DEV_DEBUG=line-tables-only -e CARGO_PROFILE_TEST_DEBUG=line-tables-only -e CARGO_INCREMENTAL=0 \
        -e RENDER_LAB_OUT="/workspace/$(realpath --relative-to="$REPO" "$OUT")" \
        -e RENDER_LAB_SKIP_BUILD="${RENDER_LAB_SKIP_BUILD:-}" \
        -e RENDER_LAB_CORPUS="${RENDER_LAB_CORPUS:-}" \
        -e RENDER_LAB_SHARD="${RENDER_LAB_SHARD:-}" \
        -e RENDER_LAB_OFFICE_REFS="${RENDER_LAB_OFFICE_REFS:+/workspace/$(realpath --relative-to="$REPO" "${RENDER_LAB_OFFICE_REFS}")}" \
        -e RENDER_LAB_CORPUS_CACHE="${RENDER_LAB_CORPUS_CACHE:+/workspace/$(realpath --relative-to="$REPO" "${RENDER_LAB_CORPUS_CACHE}")}" \
        -e GITHUB_ACTIONS="${GITHUB_ACTIONS:-}" \
        -w /workspace "$IMAGE" tools/render-lab/run.sh "$@"
fi

APP_ARGS=()
TIER_ARGS=()
UPDATE_ARGS=()
while [ $# -gt 0 ]; do
    case "$1" in
        --app) APP_ARGS=(--app "$2"); shift 2 ;;
        --tier) TIER_ARGS+=(--tier "$2"); shift 2 ;;
        --update-baseline) UPDATE_ARGS=(--update-baseline); shift ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

REAL="${RENDER_LAB_CORPUS:-}"
case "$REAL" in
    "") BASELINE="$LAB/baseline.json" ;;
    real) BASELINE="$LAB/baseline-real.json" ;;
    *) echo "unknown RENDER_LAB_CORPUS: $REAL (only 'real')" >&2; exit 2 ;;
esac

mkdir -p "$OUT"
echo "== fixtures"
if [ -n "$REAL" ]; then
    # A single-feature run's list in the same directory is not this corpus's.
    rm -f "$OUT/fixtures/generated.json"
    python3 "$LAB/fetch_real_corpus.py" "$OUT/fixtures" "${APP_ARGS[@]}" \
        ${RENDER_LAB_SHARD:+--shard "$RENDER_LAB_SHARD"} \
        --cache "${RENDER_LAB_CORPUS_CACHE:-$REPO/.cache/render-lab-corpus}"
else
    python3 "$LAB/fixtures.py" "$OUT/fixtures" ${RENDER_LAB_SHARD:+--shard "$RENDER_LAB_SHARD"}
fi
if [ -z "${RENDER_LAB_SKIP_BUILD:-}" ]; then
    echo "== build"
    # Only the app being tested when --app is given: CI runs one job per
    # app, and building the other two would triple each job's build.
    if [ ${#APP_ARGS[@]} -gt 0 ]; then
        cargo build --bin "${APP_ARGS[1]}"
    else
        cargo build --bin letters --bin tables --bin decks
    fi
fi
if [ -z "$REAL" ]; then
    echo "== edit journeys"
    # Edit, save and reopen through the GUI; the saved files join the
    # manifest as <app>/edited-journey (#1201), so the LibreOffice reference
    # and the capture below cover them like any fixture.
    python3 "$LAB/edit_journeys.py" "$OUT/fixtures" "${APP_ARGS[@]}" ${RENDER_LAB_SHARD:+--shard "$RENDER_LAB_SHARD"} || echo "(an edit journey failed; see above)"
fi
echo "== LibreOffice reference"
python3 "$LAB/lo_render.py" "$OUT/fixtures" "$OUT" "${APP_ARGS[@]}" || echo "(some references failed; see above)"
if [ -n "${RENDER_LAB_OFFICE_REFS:-}" ]; then
    # Publisher PDFs made by Microsoft Office (publisher_pdfs.py --refs-out,
    # #1534): rendered beside LibreOffice's pages, and a report of where the
    # two disagree. Informational: it never changes a verdict.
    echo "== Office reference (publisher PDFs)"
    python3 "$LAB/office_render.py" "$RENDER_LAB_OFFICE_REFS" "$OUT" || echo "(office reference failed; see above)"
fi
echo "== capture"
python3 "$LAB/capture.py" "$OUT/fixtures" "$OUT" "${APP_ARGS[@]}" "${TIER_ARGS[@]}"
rm -f "$OUT/ratchet.txt" "$OUT/lost-lines.txt"
echo "== compare"
status=0
python3 "$LAB/compare.py" "$OUT/fixtures" "$OUT" "${APP_ARGS[@]}" --baseline "$BASELINE" "${UPDATE_ARGS[@]}" || status=$?
# The pixel scoreboard (pixel_diff.py): every document ranked by how far
# our pixels are from LibreOffice's, worst first, with each page's overlay
# beside it. Scored whatever the ratchet said; $OUT/pixel-previous.json,
# when the caller put main's scores there, adds a change column.
echo "== pixels"
PREVIOUS=()
[ -s "$OUT/pixel-previous.json" ] && PREVIOUS=(--previous "$OUT/pixel-previous.json")
python3 "$LAB/pixel_diff.py" "$OUT" "${APP_ARGS[@]}" --overlay "${PREVIOUS[@]}" \
    --scoreboard "$OUT/pixel-scoreboard.md" \
    --title "Pixel scoreboard: ${APP_ARGS[1]:-all apps}${REAL:+ real documents}" >/dev/null \
    || echo "(pixel scoring failed; see above)"
# The same scoring against Microsoft Office's own pages (office_render.py),
# for the documents that have a publisher PDF.
if ls "$OUT"/*/*/office-1.png >/dev/null 2>&1; then
    echo "== pixels vs Office"
    python3 "$LAB/pixel_diff.py" "$OUT" "${APP_ARGS[@]}" --ref office \
        --scoreboard "$OUT/pixel-scoreboard-office.md" \
        --title "Pixel scoreboard vs Microsoft Office (publisher PDFs)" >/dev/null \
        || echo "(office pixel scoring failed; see above)"
fi
echo "report: $OUT/report.html"
# Last on purpose: a truncated CI log keeps the end of the step.
echo "== verdict"
if [ -n "$REAL" ] && [ -s "$OUT/lost-lines.txt" ]; then
    cat "$OUT/lost-lines.txt"
fi
if [ -f "$OUT/ratchet.txt" ]; then
    cat "$OUT/ratchet.txt"
elif [ "$status" -ne 0 ]; then
    echo "compare failed with exit status $status before the ratchet; see == compare above"
else
    echo "baseline updated, so there is nothing to ratchet against it"
fi
exit "$status"
