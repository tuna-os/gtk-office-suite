#!/usr/bin/env bash
# Dock icon e2e: a dock on the session bus is told about ringing calls and
# uploads and unread mentions, and told when they are over (issues #3291,
# #3401).
#
# Runs the built Flatpak bundle against the local synapse stack (compose.yml)
# and logs in through the UI (tests/gui/drive_app.py). The dock is
# tests/gui/launcher_entry_listener.py: it receives the
# `com.canonical.Unity.LauncherEntry` `Update` broadcast from the sandboxed
# app as a dock does. Nothing is rendered. The cases:
#   0. a bot mentions the app's user: `count-visible` goes on with a count above
#      zero (Synapse's sliding sync gives no count, so the app computes it),
#   a. a bot rings, and the app's user declines from another session: `urgent`
#      goes on, then off before the ring could have timed out,
#   b. a bot rings for a few seconds and nobody reacts: `urgent` goes on, then
#      off, not before the ring's lifetime is over (give or take a clock change),
#   c. a file is sent: `progress-visible` goes on, then off with the file in
#      the room,
#   d. a file cannot be sent: `progress-visible` goes on, then off with no
#      file in the room.
#
# The app reaches the homeserver through upload_proxy.py, which slows uploads
# down and, for case d, cuts their connections.
#
# Usage: ./run-gui-launcher-entry.sh path/to/Mandelbrot.flatpak
# Host:  as for run-gui-handoff.sh, plus python3-gi.

set -uo pipefail
SCRIPT=$(realpath "$0")
if [ -z "${MANDELBROT_TEST_IN_DBUS:-}" ]; then
    BUNDLE=$(realpath "${1:?usage: $0 bundle.flatpak}")
fi
cd "$(dirname "$SCRIPT")" || exit 2

HARNESS_NAME=gui-launcher-entry
MANIFEST=$PWD/../../org.tunaos.mandelbrot.json
# shellcheck source=harness-lib.sh
. ./harness-lib.sh
# shellcheck source=../gui/headless-session.sh
. ../gui/headless-session.sh

# Record what ended the run, so that the last summary says it too.
die() {
    result FAIL fatal "$*"
    exit 2
}
gui_die() { die "$@"; }

DRIVE=$PWD/../gui/drive_app.py
LISTENER=$PWD/../gui/launcher_entry_listener.py
PROXY_ADDRESS=${PROXY_ADDRESS:-127.0.0.1:8018}
RING_ROOM_NAME="ringing room"
UPLOAD_ROOM_NAME="upload room"

if [ -z "${MANDELBROT_TEST_IN_DBUS:-}" ]; then
    LOG_DIR=$PWD/logs/gui-launcher-entry-$(date +%Y%m%d-%H%M%S)
    mkdir -p "$LOG_DIR"

    trap stack_down EXIT
    stack_up

    SUFFIX=$(date +%s)
    GUI_USER=gui-$SUFFIX
    GUI_JSON=$(register "$GUI_USER") || die "registering the app's user"
    BOT_JSON=$(register "bot-$SUFFIX") || die "registering the calling bot"
    # The registration's own session: the "other session" of the app's user.
    GUI_TOKEN=$(jq -r .access_token <<<"$GUI_JSON")
    GUI_MXID=$(jq -r .user_id <<<"$GUI_JSON")
    BOT_TOKEN=$(jq -r .access_token <<<"$BOT_JSON")

    RING_ROOM=$(create_room "$GUI_TOKEN" "{\"name\":\"$RING_ROOM_NAME\"}")
    [ -n "$RING_ROOM" ] && [ "$RING_ROOM" != null ] || die "creating the ringing room"
    join_room "$BOT_TOKEN" "$RING_ROOM" || die "the bot joining the ringing room"
    # Version 11, pinned so the room does not depend on the homeserver's default.
    UPLOAD_ROOM=$(create_room "$GUI_TOKEN" "{\"name\":\"$UPLOAD_ROOM_NAME\",\"room_version\":\"11\"}")
    [ -n "$UPLOAD_ROOM" ] && [ "$UPLOAD_ROOM" != null ] || die "creating the upload room"

    export DOCKER_CONFIG=${DOCKER_CONFIG:-$HOME/.docker}
    isolate_env "$(mktemp -d)"
    install_bundle "$BUNDLE" >"$LOG_DIR/install.log" 2>&1 ||
        { cat "$LOG_DIR/install.log"; die "installing the bundle"; }

    export LOG_DIR GUI_USER GUI_MXID GUI_TOKEN BOT_TOKEN RING_ROOM UPLOAD_ROOM COMPOSE
    trap - EXIT
fi
in_dbus_session "$SCRIPT" "$@"

# --- inside the private D-Bus session --------------------------------------
LISTENER_PID=""
PROXY_PID=""
FAILED_LOGS=() # of the UI driver, for steps that failed

show_log() { # title command…
    printf '\n===== %s =====\n' "$1"
    shift
    "$@" 2>&1
}

# Why the run failed, for a reader who has only the job log.
report_failure() { # exit_code
    local file newest_dump
    for file in "${FAILED_LOGS[@]}"; do
        show_log "$(basename "$file"), last 40 lines" tail -n 40 "$file"
    done
    show_log "app.log, last 40 lines" tail -n 40 "$LOG_DIR/app.log"
    show_log "launcher-entry.jsonl, last 100 lines" tail -n 100 "$SIGNALS"
    newest_dump=$(find "$LOG_DIR/a11y" -name '*.txt' -printf '%T@ %p\n' 2>/dev/null |
        sort -n | tail -n 1 | cut -d' ' -f2-)
    if [ -n "$newest_dump" ]; then
        show_log "a11y/$(basename "$newest_dump"), first 150 lines" head -n 150 "$newest_dump"
    fi
    printf '\n'
    annotate_failures "Dock icon e2e" "${FAILED_LOGS[@]}"
    log "failed with exit code $1"
    summary
}

cleanup() {
    local status=$?
    python3 "$DRIVE" --dump-dir "$LOG_DIR/a11y" --timeout 5 dump >/dev/null 2>&1
    stop_app
    [ -n "$LISTENER_PID" ] && kill "$LISTENER_PID" 2>/dev/null
    [ -n "$PROXY_PID" ] && kill "$PROXY_PID" 2>/dev/null
    stop_compositor
    stack_down
    [ "$status" -eq 0 ] || report_failure "$status"
    exit "$status"
}
trap cleanup EXIT

SIGNALS=$LOG_DIR/launcher-entry.jsonl
PROXY_LOG=$LOG_DIR/upload-proxy.log
DROP_FILE=$LOG_DIR/drop-uploads

# --- what the dock was told --------------------------------------------------

# The rank of the last signal, to only look at what comes after it.
last_signal() {
    tail -n 1 "$SIGNALS" | jq .seq
}

# Print the first signal after `seq` that matches the jq filter.
wait_signal() { # seq filter timeout_s
    local deadline=$((SECONDS + $3)) found
    while :; do
        found=$(jq -c "select(.seq > $1 and ($2))" "$SIGNALS" 2>/dev/null | head -n 1)
        if [ -n "$found" ]; then
            printf '%s\n' "$found"
            return 0
        fi
        [ "$SECONDS" -lt "$deadline" ] || return 1
        sleep 0.2 # pacing: poll interval
    done
}

# The `monotonic` clock of the listener. The wall clock of a CI runner can be set
# while a call rings, by half a second and more, so don't measure with it.
monotonic_ms() {
    python3 -c 'import time; print(time.monotonic_ns() // 1_000_000)'
}

# How long after `start_ms`, on the monotonic clock, a signal came in.
ms_after() { # start_ms signal
    echo $(($(jq .monotonic <<<"$2") - $1))
}

# By how much a ring may end early. The app works out what is left of the ring
# with the wall clock, so it ends early when that is set forward.
RING_TOLERANCE=1000

# Whether a ring that ended after `elapsed_ms` lasted for its lifetime.
rang_long_enough() { # elapsed_ms lifetime_ms
    [ "$1" -ge $(($2 - RING_TOLERANCE)) ]
}

# --- what other clients do ---------------------------------------------------

send_event() { # access_token room_id type content -> event id
    local response status
    response=$(curl -sS -w '\n%{http_code}' -X PUT \
        "$HS/_matrix/client/v3/rooms/$2/send/$3/txn-$RANDOM-$(date +%s%N)" \
        -H "Authorization: Bearer $1" -H 'Content-Type: application/json' \
        -d "$4") || return 1
    status=${response##*$'\n'}
    response=${response%$'\n'*}
    if [[ $status != 2?? ]]; then
        printf 'sending %s: HTTP %s: %s\n' "$3" "$status" "$response" >&2
        return 1
    fi
    jq -r .event_id <<<"$response"
}

# Ring as Element Call does (MSC4075). The notification must relate to an event
# that the homeserver knows. No call is needed for the app to ring.
send_ring() { # related_event_id sender_ts lifetime_ms -> event id
    send_event "$BOT_TOKEN" "$RING_ROOM" m.rtc.notification "$(
        jq -cn --arg related "$1" --argjson ts "$2" --argjson lifetime "$3" \
            --arg user "$GUI_MXID" '{
            notification_type: "ring",
            sender_ts: $ts,
            lifetime: $lifetime,
            "m.mentions": {user_ids: [$user]},
            "m.relates_to": {rel_type: "m.reference", event_id: $related}
        }'
    )"
}

# The number of messages in the upload room for the file with this name.
count_file_events() { # file_name -> count
    curl -sf "$HS/_matrix/client/v3/rooms/$UPLOAD_ROOM/messages?dir=b&limit=50" \
        -H "Authorization: Bearer $GUI_TOKEN" |
        jq --arg name "$1" \
            '[.chunk[] | select(.type == "m.room.message" and .content.body == $name)] | length'
}

# --- the app -----------------------------------------------------------------

python3 -u "$LISTENER" "$APP_ID" >"$SIGNALS" 2>"$LOG_DIR/listener.log" &
LISTENER_PID=$!
wait_log "$SIGNALS" '"listening": true' 15 ||
    { cat "$LOG_DIR/listener.log"; die "the listener did not subscribe to the session bus"; }

python3 -u upload_proxy.py --listen "$PROXY_ADDRESS" --upstream "${HS#http://}" \
    --drop-file "$DROP_FILE" >"$PROXY_LOG" 2>&1 &
PROXY_PID=$!
wait_for "http://$PROXY_ADDRESS/_matrix/client/versions" 15 upload-proxy

start_compositor "$LOG_DIR/mutter.log"
start_secret_portal

APP_LOG=$LOG_DIR/app.log
start_app "$APP_LOG"

if python3 "$DRIVE" --dump-dir "$LOG_DIR/a11y" --timeout 180 login \
    --homeserver "http://$PROXY_ADDRESS" --username "$GUI_USER" --password testpassword \
    --done-names "$RING_ROOM_NAME" >"$LOG_DIR/drive-login.log" 2>&1; then
    result PASS gui-login "logged in and finished session setup through the UI"
else
    FAILED_LOGS+=("$LOG_DIR/drive-login.log")
    result FAIL gui-login "see drive-login.log and the a11y/ tree dumps"
    summary
    exit 1
fi

# Ringing only for what arrives after the first sync: wait for it.
wait_log "$APP_LOG" 'First sliding sync completed' 60 ||
    die "the app did not finish its first sync; see app.log"

# Synapse's sliding sync reports no count, so the app computes it on the client
# (#3401): the mention must reach the dock.
SEQ=$(last_signal)
# The rings relate to this message.
MENTION=$(send_event "$BOT_TOKEN" "$RING_ROOM" m.room.message "$(
    jq -cn --arg user "$GUI_MXID" \
        '{msgtype: "m.text", body: "are you there?", "m.mentions": {user_ids: [$user]}}'
)") || die "sending a mention"
[ -n "$MENTION" ] && [ "$MENTION" != null ] || die "the mention has no event id"
if wait_signal "$SEQ" '."count-visible" and .count > 0' 10 >/dev/null; then
    result PASS unread-count "the dock is told about an unread mention"
else
    result FAIL unread-count "no count for an unread mention; see launcher-entry.jsonl and app.log"
fi

# --- a. ring, then decline ---------------------------------------------------
# The room is not open, and no call is joined.
LIFETIME=60000
SEQ=$(last_signal)
START=$(monotonic_ms)
RING=$(send_ring "$MENTION" "$(date +%s%3N)" "$LIFETIME") || die "sending the ring to decline"
if ON=$(wait_signal "$SEQ" '.urgent' 30); then
    result PASS ring-urgent "urgent $(ms_after "$START" "$ON") ms after the ring"
    # The type ruma gives `SyncRtcDeclineEvent` (MSC4310).
    send_event "$GUI_TOKEN" "$RING_ROOM" org.matrix.msc4310.rtc.decline "$(
        jq -cn --arg ring "$RING" \
            '{"m.relates_to": {rel_type: "m.reference", event_id: $ring}}'
    )" >/dev/null || die "declining the ring"
    if OFF=$(wait_signal "$(jq .seq <<<"$ON")" '.urgent | not' 60) &&
        [ "$(ms_after "$START" "$OFF")" -lt "$LIFETIME" ]; then
        result PASS decline-clears-urgent \
            "not urgent $(ms_after "$START" "$OFF") ms after a ring of $LIFETIME ms"
    else
        result FAIL decline-clears-urgent \
            "still urgent when the ring timed out; see launcher-entry.jsonl"
    fi
else
    result FAIL ring-urgent "never urgent; see launcher-entry.jsonl and app.log"
fi

# --- b. ring, then timeout ---------------------------------------------------
LIFETIME=10000
SEQ=$(last_signal)
START=$(monotonic_ms)
send_ring "$MENTION" "$(date +%s%3N)" "$LIFETIME" >/dev/null || die "sending the ring to miss"
if ON=$(wait_signal "$SEQ" '.urgent' 30); then
    result PASS short-ring-urgent "urgent $(ms_after "$START" "$ON") ms after the ring"
    if OFF=$(wait_signal "$(jq .seq <<<"$ON")" '.urgent | not' 30) &&
        rang_long_enough "$(ms_after "$START" "$OFF")" "$LIFETIME"; then
        result PASS timeout-clears-urgent \
            "not urgent $(ms_after "$START" "$OFF") ms after a ring of $LIFETIME ms"
    else
        result FAIL timeout-clears-urgent \
            "still urgent long after the ring, or not until its end: ${OFF:-no signal}"
    fi
else
    result FAIL short-ring-urgent "never urgent; see launcher-entry.jsonl and app.log"
fi

# --- c, d. uploads -----------------------------------------------------------
# The sandbox has no access to the host's files, except for the app's own
# directory. Below nginx's default limit of 1 MiB, and for some seconds at the
# rate of the proxy.
UPLOAD_DIR=$HOME/.var/app/$APP_ID/data
make_file() { # file_name
    head -c 800000 /dev/urandom >"$UPLOAD_DIR/$1" || die "writing $1"
    flatpak --user run --command=test "$APP_ID" -r "$UPLOAD_DIR/$1" ||
        die "$1 cannot be read from the sandbox"
}

# Send a file to the upload room, as another suite app and then the user do.
share_file() { # file_name
    flatpak --user run --command=gapplication "$APP_ID" action "$APP_ID" \
        share-file "('$UPLOAD_DIR/$1', '$UPLOAD_ROOM')" >"$LOG_DIR/share-$1.log" 2>&1 &&
        python3 "$DRIVE" --dump-dir "$LOG_DIR/a11y" --timeout 30 send-attachment \
            >>"$LOG_DIR/share-$1.log" 2>&1
}

# Send a file, and wait for its progress to show and then to go away.
check_progress() { # case_name file_name
    local seq on off
    make_file "$2"
    seq=$(last_signal)
    if ! share_file "$2"; then
        FAILED_LOGS+=("$LOG_DIR/share-$2.log")
        result FAIL "$1-progress-shows" "the file was not sent; see share-$2.log"
        return 1
    fi
    if ! on=$(wait_signal "$seq" '."progress-visible"' 30); then
        result FAIL "$1-progress-shows" "progress never visible; see launcher-entry.jsonl"
        return 1
    fi
    result PASS "$1-progress-shows" "visible, at $(jq .progress <<<"$on")"
    if ! off=$(wait_signal "$(jq .seq <<<"$on")" '."progress-visible" | not' 90); then
        result FAIL "$1-progress-clears" "still visible; see launcher-entry.jsonl"
        return 1
    fi
    result PASS "$1-progress-clears" \
        "gone after $(ms_after "$(jq .monotonic <<<"$on")" "$off") ms"
}

if check_progress upload dock-upload.bin; then
    # The progress goes away once the homeserver has the message.
    if [ "$(count_file_events dock-upload.bin)" = 1 ]; then
        result PASS upload-sent "the file was in the room when its progress went away"
    else
        result FAIL upload-sent "the progress went away with no file in the room"
    fi
fi

touch "$DROP_FILE"
if check_progress failed-upload dock-failure.bin; then
    # Otherwise it is not a failure that made the progress go away.
    if [ "$(count_file_events dock-failure.bin)" = 0 ] &&
        [ "$(count_log "$PROXY_LOG" '^upload dropped')" -gt 0 ]; then
        result PASS upload-failed "the connection was cut and the file is not in the room"
    else
        result FAIL upload-failed "the upload did not fail; see upload-proxy.log"
    fi
fi

# Not from the dock icon: the app can ask for the power levels of a room before
# its first sync has stored them.
KNOWN="Could not load room power levels: Local cache doesn't contain all necessary data"
if [ "$(count_log "$APP_LOG" "$KNOWN")" -gt 0 ]; then
    result INFO power-levels-error "ignored in app-log-clean: $KNOWN"
fi
# Case d causes this one: the proxy cuts its upload. No other send error is
# expected. The colour codes of the log end before the message.
CUT="Could not send message: error sending request for url (http://$PROXY_ADDRESS/_matrix/media/v3/upload)"
if grep -qF "$CUT" "$APP_LOG"; then
    result INFO cut-upload-error "ignored in app-log-clean: $CUT"
fi
FATAL=$(fatal_log_lines "$APP_LOG" | grep -vF -e "$KNOWN" -e "$CUT")
if [ -z "$FATAL" ]; then
    result PASS app-log-clean "no panic, CRITICAL or app ERROR in the app log"
else
    result FAIL app-log-clean "$(head -3 <<<"$FATAL" | tr '\n' ' ')"
fi

summary
