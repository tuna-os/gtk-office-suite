#!/usr/bin/env bash
# Request-count measurement: what the app sends after login and after a
# restart, for an account with many rooms (issue #3505).
#
# Seeds an account on the local synapse stack (compose.yml, seed_rooms.py),
# runs the built Flatpak bundle with request_counter.py between it and synapse,
# logs in through the UI (tests/gui/drive_app.py) and watches for a fixed time.
# Then both are stopped, started again and watched again. The counts of the two
# phases, the time to the first sync and the app's CPU time go to the log
# directory and, in CI, to the job summary. How many requests there are does
# not gate. The run fails if login or sync fails, if nothing was counted, or if
# the counts contradict a switch (request_counter.py --check).
#
# Environment:
#   ROOMS          rooms to seed (default 30)
#   WATCH_SECONDS  how long each phase is watched from app start (default 60);
#                  for a large account see the README, "Counting the app's
#                  requests"
#   DELAY_MS       latency the proxy adds to each request (default 0)
#   MANDELBROT_MEASURE_NO_PRELOAD, MANDELBROT_MEASURE_NO_ENCRYPTION_REQUEST,
#   MANDELBROT_MEASURE_NO_MEMBERS_REQUEST   passed to the app; "1" is on
#
# The SDK also asks for a room's encryption state, whatever the app does, while
# that state is still unknown. So with MANDELBROT_MEASURE_NO_ENCRYPTION_REQUEST=1
# the proxy refuses those requests and the homeserver never gets one.
#
# Usage: ./run-gui-request-count.sh path/to/Mandelbrot.flatpak
# Host:  as for run-gui-handoff.sh.

set -uo pipefail
SCRIPT=$(realpath "$0")
if [ -z "${MANDELBROT_TEST_IN_DBUS:-}" ]; then
    BUNDLE=$(realpath "${1:?usage: $0 bundle.flatpak}")
fi
cd "$(dirname "$SCRIPT")" || exit 2

HARNESS_NAME=gui-request-count
MANIFEST=$PWD/../../org.tunaos.mandelbrot.json
# shellcheck source=harness-lib.sh
. ./harness-lib.sh
# shellcheck source=../gui/headless-session.sh
. ../gui/headless-session.sh
gui_die() { die "$@"; }

DRIVE=$PWD/../gui/drive_app.py
ROOMS=${ROOMS:-30}
WATCH_SECONDS=${WATCH_SECONDS:-60}
DELAY_MS=${DELAY_MS:-0}
PROXY=127.0.0.1:8009
SWITCHES=(MANDELBROT_MEASURE_NO_PRELOAD
    MANDELBROT_MEASURE_NO_ENCRYPTION_REQUEST
    MANDELBROT_MEASURE_NO_MEMBERS_REQUEST)

if [ -z "${MANDELBROT_TEST_IN_DBUS:-}" ]; then
    for value in "$ROOMS" "$WATCH_SECONDS" "$DELAY_MS"; do
        [[ $value =~ ^[0-9]+$ ]] || die "ROOMS, WATCH_SECONDS and DELAY_MS must be numbers"
    done
    LOG_DIR=$PWD/logs/gui-request-count-$(date +%Y%m%d-%H%M%S)
    mkdir -p "$LOG_DIR"

    trap stack_down EXIT
    stack_up

    GUI_USER=gui-$(date +%s)
    SEED_START=$SECONDS
    python3 -I ./seed_rooms.py --homeserver "$HS" --secret "$REG_SECRET" \
        --user "$GUI_USER" --rooms "$ROOMS" || die "seeding the rooms"
    log "seeding took $((SECONDS - SEED_START)) s"

    export DOCKER_CONFIG=${DOCKER_CONFIG:-$HOME/.docker}
    isolate_env "$(mktemp -d)"
    install_bundle "$BUNDLE" >"$LOG_DIR/install.log" 2>&1 ||
        { cat "$LOG_DIR/install.log"; die "installing the bundle"; }

    export LOG_DIR GUI_USER ROOMS WATCH_SECONDS DELAY_MS COMPOSE
    trap - EXIT
fi

# The Rooms section header appears once the section has a room. Seeded rooms
# have equal activity timestamps, so a particular row is not stable.
if [ "$ROOMS" -gt 1 ]; then
    ROOM_LIST_MATCH=("Rooms")
else
    ROOM_LIST_MATCH=("ready room")
fi

in_dbus_session "$SCRIPT" "$@"

# --- inside the private D-Bus session --------------------------------------
PROXY_PID=""
WATCHER_PID=""

stop_proxy() {
    [ -n "$PROXY_PID" ] || return 0
    # SIGTERM makes it print the counts.
    kill -TERM "$PROXY_PID" 2>/dev/null
    wait "$PROXY_PID" 2>/dev/null
    PROXY_PID=""
}

# Stop the app and wait until it is gone, so that the next start is a new one.
quit_app() { # phase
    local phase=${1:-cleanup} quit_log _
    quit_log=$LOG_DIR/quit-$phase.log
    pgrep -x fractal >/dev/null || return 0

    if ! flatpak --user run --command=gapplication "$APP_ID" action "$APP_ID" quit \
        >>"$quit_log" 2>&1; then
        printf 'The graceful quit request failed; checking whether the app exited anyway.\n' \
            >>"$quit_log"
    fi
    for _ in $(seq 1 150); do
        pgrep -x fractal >/dev/null || return 0
        sleep 0.2 # pacing: poll interval
    done

    printf 'The app did not exit after 30 s; falling back to flatpak kill.\n' >>"$quit_log"
    if ! flatpak kill "$APP_ID" >>"$quit_log" 2>&1; then
        printf 'flatpak kill failed; continuing with stop_app.\n' >>"$quit_log"
    fi
    printf 'Calling stop_app to stop the flatpak run wrapper.\n' >>"$quit_log"
    stop_app

    local pids pid
    pids=$(pgrep -x fractal) || pids=""
    if [ -n "$pids" ]; then
        printf 'The app is still running; sending SIGKILL to PID(s): %s\n' \
            "${pids//$'\n'/ }" >>"$quit_log"
        while IFS= read -r pid; do
            kill -KILL "$pid" >>"$quit_log" 2>&1 ||
                printf 'Could not send SIGKILL to PID %s.\n' "$pid" >>"$quit_log"
        done <<<"$pids"
    fi
    for _ in $(seq 1 25); do
        pgrep -x fractal >/dev/null || return 0
        sleep 0.2 # pacing: poll interval
    done
    printf 'The app is still running after all quit fallbacks.\n' >>"$quit_log"
    return 1
}

cleanup() {
    local status=$?
    [ -n "$WATCHER_PID" ] && kill "$WATCHER_PID" 2>/dev/null
    quit_app
    stop_proxy
    stop_compositor
    stack_down
    if [ "$status" -ne 0 ]; then
        local file
        for file in "$LOG_DIR"/drive-*.log "$LOG_DIR"/app-*.log "$LOG_DIR"/proxy-*.log; do
            [ -f "$file" ] || continue
            printf '\n===== %s, last 40 lines =====\n' "$(basename "$file")"
            tail -n 40 "$file"
        done
        annotate_failures "Request count" "$LOG_DIR"/drive-*.log
    fi
    exit "$status"
}
trap cleanup EXIT

fail() { # name details
    result FAIL "$1" "$2"
    summary
    exit 1
}

drive() { # phase step args…
    local phase=$1
    shift
    python3 "$DRIVE" --dump-dir "$LOG_DIR/a11y" --timeout 600 "$@" \
        >>"$LOG_DIR/drive-$phase.log" 2>&1
}

# One phase: the proxy and the app from their start, for WATCH_SECONDS.
run_phase() { # first|restart
    local phase=$1 app_log=$LOG_DIR/app-$1.log proxy_log=$LOG_DIR/proxy-$1.log
    local name env=() started ready_file=$LOG_DIR/ready-$1 ready cpu left watched
    local label="first login"
    [ "$phase" = first ] || label=restart

    local proxy_args=(--listen "$PROXY" --delay-ms "$DELAY_MS"
        --summary "$LOG_DIR/notes-$phase.md" --label "$label")
    [ "${MANDELBROT_MEASURE_NO_ENCRYPTION_REQUEST:-0}" != 1 ] ||
        proxy_args+=(--refuse-encryption-state)
    ./request_counter.py "${proxy_args[@]}" >"$proxy_log" 2>"$LOG_DIR/proxy-$phase-errors.log" &
    PROXY_PID=$!
    wait_log "$proxy_log" '^listening on' 10 || fail "$phase-proxy" "the proxy did not start"

    for name in "${SWITCHES[@]}"; do
        env+=("--env=$name=${!name:-0}")
    done
    started=$(date +%s.%N)
    # Only the line that says the sync is done, to add little to the CPU time.
    APP_RUST_LOG=fractal::session::sync=debug,warn start_app "$app_log" "${env[@]}"
    (
        until grep -q 'First sliding sync completed' "$app_log"; do
            sleep 0.2 # pacing: poll interval
        done
        date +%s.%N >"$ready_file"
    ) &
    WATCHER_PID=$!

    if [ "$phase" = first ]; then
        drive "$phase" login --homeserver "http://$PROXY" --username "$GUI_USER" \
            --password testpassword --done-names "Main Menu" ||
            fail "$phase-login" "the main view did not appear; see drive-first.log and the a11y/ tree dumps"
        drive "$phase" wait-name "${ROOM_LIST_MATCH[@]}" ||
            fail "$phase-room-list" "the room list did not show; see drive-first.log and the a11y/ tree dumps"
    else
        drive "$phase" wait-name "${ROOM_LIST_MATCH[@]}" ||
            fail "$phase-room-list" "the room list did not show; see drive-restart.log and the a11y/ tree dumps"
    fi

    left=$(awk -v s="$started" -v now="$(date +%s.%N)" -v w="$WATCH_SECONDS" \
        'BEGIN { l = w - (now - s); print (l > 0 ? l : 0) }')
    sleep "$left" # pacing: the fixed time the app is watched
    kill -0 "$APP_PID" 2>/dev/null || fail "$phase-app" "the app exited while watched"
    # Longer than WATCH_SECONDS if the room list showed only after that.
    watched=$(awk -v s="$started" -v now="$(date +%s.%N)" 'BEGIN { printf "%.0f", now - s }')
    # The app's own processes, not the sandbox's helpers.
    cpu=$(ps -C fractal -o cputimes= | awk '{ s += $1 } END { if (NR) print s }')

    kill "$WATCHER_PID" 2>/dev/null
    wait "$WATCHER_PID" 2>/dev/null
    WATCHER_PID=""
    stop_proxy
    quit_app "$phase" || fail "$phase-quit" "the app did not stop; see quit-$phase.log"

    [ -s "$ready_file" ] ||
        fail "$phase-sync" "no first sync in $WATCH_SECONDS s; see app-$phase.log"
    ready=$(awk -v s="$started" '{ printf "%.1f", $1 - s }' "$ready_file")
    # The counts follow the "listening on" line.
    sed -n '/^{/,$p' "$proxy_log" >"$LOG_DIR/counts-$phase.json"
    jq -e 'add > 0' "$LOG_DIR/counts-$phase.json" >/dev/null ||
        fail "$phase-counts" "the proxy counted nothing"
    # With the proxy refusing, only this shows whether the app itself still
    # asks: it logs the refusal.
    if [ "${MANDELBROT_MEASURE_NO_ENCRYPTION_REQUEST:-0}" = 1 ] &&
        grep -q 'Could not load room encryption state' "$app_log"; then
        fail "$phase-switch" "the app still asked for an encryption state; see app-$phase.log"
    fi
    jq -n --arg ready "$ready" --arg cpu "${cpu:-unknown}" --arg watched "$watched" \
        '{ready_s: $ready, cpu_s: $cpu, watched_s: $watched}' >"$LOG_DIR/times-$phase.json"
    result PASS "$phase-measured" "ready after $ready s, ${cpu:-unknown} CPU s"
}

write_summary() {
    local name
    printf '### Requests: %s rooms, watched %s s, %s ms added\n\n' \
        "$ROOMS" "$WATCH_SECONDS" "$DELAY_MS"
    for name in "${SWITCHES[@]}"; do
        # shellcheck disable=SC2016 # the backticks are Markdown
        printf -- '- `%s=%s`\n' "$name" "${!name:-0}"
    done
    printf '\n| | first login | restart |\n|---|---|---|\n'
    jq -rn --slurpfile first "$LOG_DIR/times-first.json" \
        --slurpfile restart "$LOG_DIR/times-restart.json" '
        "| time to first sync, s | \($first[0].ready_s) | \($restart[0].ready_s) |",
        "| app CPU time, s | \($first[0].cpu_s) | \($restart[0].cpu_s) |",
        "| watched, s | \($first[0].watched_s) | \($restart[0].watched_s) |"'
    jq -rn --slurpfile first "$LOG_DIR/counts-first.json" \
        --slurpfile restart "$LOG_DIR/counts-restart.json" '
        ($first[0] + $restart[0] | keys[]) as $key |
        "| \($key) | \($first[0][$key] // 0) | \($restart[0][$key] // 0) |"'
    # The first login's time includes the driver typing the credentials.
    printf '\nTime to first sync is from app start; at first login it includes typing.\n'
    # The proxy's notes on a phase that was cut off.
    local notes
    for notes in "$LOG_DIR"/notes-first.md "$LOG_DIR"/notes-restart.md; do
        [ ! -f "$notes" ] || cat "$notes"
    done
}

start_compositor "$LOG_DIR/mutter.log"
start_secret_portal
run_phase first
run_phase restart

write_summary >"$LOG_DIR/summary.md"
# The check may add a note to the summary.
checked=0
problems=$(./request_counter.py --rooms "$ROOMS" --summary "$LOG_DIR/summary.md" \
    --check "$LOG_DIR/counts-first.json" "$LOG_DIR/counts-restart.json") || checked=$?
cat "$LOG_DIR/summary.md"
[ -z "${GITHUB_STEP_SUMMARY:-}" ] || cat "$LOG_DIR/summary.md" >>"$GITHUB_STEP_SUMMARY"
# After the summary, so that the counts of a failed check can be read.
[ "$checked" -eq 0 ] || fail switches "${problems//$'\n'/; }"
summary
