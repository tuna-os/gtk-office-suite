#!/usr/bin/env bash
# Background-notification e2e: a message sent to a closed (backgrounded)
# Mandelbrot raises exactly one notification with the right text, and the
# notification's target opens the right room (issue #1966).
#
# Runs the built Flatpak bundle against the local synapse stack (compose.yml)
# and logs in through the UI (tests/gui/drive_app.py). It then:
#   1. sets run-in-background and closes the main window; the app must stay
#      alive and on the bus (the window is hidden, sync keeps running),
#   2. has a sender bot post a plain message in a DM and an @mention in a
#      group room, while dbus-monitor watches org.freedesktop.Notifications
#      Notify and the portal's org.freedesktop.portal.Notification
#      AddNotification,
#   3. asserts each message produced exactly one notification whose body
#      contains the sent text (a second one for the same event is a FAIL),
#   4. calls `open-room` with the room, as the notification's default action
#      does, and checks through AT-SPI that the window shows that room.
#
# Not covered (documented limit): an encrypted room. The bot has no crypto
# stack, so E2EE previews are exercised by the unit tests only; see
# docs/BACKGROUND-NOTIFICATIONS.md and docs/PRIVACY.md.
#
# Usage: ./run-gui-background-notification.sh path/to/Mandelbrot.flatpak
# Host:  as for run-gui-handoff.sh.

set -uo pipefail
# Resolved before the cd: these paths may be relative to the caller's directory.
SELF=$(realpath -e "$0") || exit 2
if [ -z "${MANDELBROT_TEST_IN_DBUS:-}" ]; then
    BUNDLE=$(realpath -e "${1:?usage: $0 bundle.flatpak}") || exit 2
fi
cd "$(dirname "$SELF")" || exit 2

HARNESS_NAME=gui-background-notification
# shellcheck source=harness-lib.sh
. ./harness-lib.sh
# shellcheck source=../gui/headless-session.sh
. ../gui/headless-session.sh
DRIVE=$PWD/../gui/drive_app.py
GROUP_NAME="background group room"
NOTIFY_TIMEOUT=${NOTIFY_TIMEOUT:-60}

if [ -z "${MANDELBROT_TEST_IN_DBUS:-}" ]; then
    LOG_DIR=$PWD/logs/gui-background-notification-$(date +%Y%m%d-%H%M%S)
    mkdir -p "$LOG_DIR"

    trap stack_down EXIT
    stack_up

    SUFFIX=$(date +%s)
    GUI_USER=gui-$SUFFIX
    BOT_USER=bot-$SUFFIX
    GUI_JSON=$(register "$GUI_USER") || die "registering the app's user"
    BOT_JSON=$(register "$BOT_USER") || die "registering the sender bot"
    GUI_TOKEN=$(jq -r .access_token <<<"$GUI_JSON")
    GUI_MXID=$(jq -r .user_id <<<"$GUI_JSON")
    BOT_TOKEN=$(jq -r .access_token <<<"$BOT_JSON")

    # The group room is the app user's; the bot joins it.
    GROUP_ROOM=$(create_room "$GUI_TOKEN" "{\"name\":\"$GROUP_NAME\"}")
    [ -n "$GROUP_ROOM" ] && [ "$GROUP_ROOM" != null ] || die "creating the group room"
    join_room "$BOT_TOKEN" "$GROUP_ROOM" || die "the bot joining the group room"
    # The DM is the bot's, with the app user invited and joined.
    DM_ROOM=$(curl -sf -X POST "$HS/_matrix/client/v3/createRoom" \
        -H "Authorization: Bearer $BOT_TOKEN" -H 'Content-Type: application/json' \
        -d "{\"invite\":[\"$GUI_MXID\"],\"is_direct\":true,\"preset\":\"trusted_private_chat\"}" |
        jq -r .room_id)
    [ -n "$DM_ROOM" ] && [ "$DM_ROOM" != null ] || die "creating the DM"
    join_room "$GUI_TOKEN" "$DM_ROOM" || die "the app user joining the DM"

    export DOCKER_CONFIG=${DOCKER_CONFIG:-$HOME/.docker}
    isolate_env "$(mktemp -d)"
    install_bundle "$BUNDLE" >"$LOG_DIR/install.log" 2>&1 ||
        { cat "$LOG_DIR/install.log"; die "installing the bundle"; }

    export LOG_DIR GUI_USER GUI_MXID BOT_USER BOT_TOKEN GROUP_ROOM DM_ROOM COMPOSE
    trap - EXIT
fi
in_dbus_session "$SELF" "$@"

# --- inside the private D-Bus session --------------------------------------
MONITOR_PID=""
MONITOR_LOG=$LOG_DIR/dbus-monitor.log
# The logs of the failed steps, for show_failure.
FAILED_LOGS=()
NOTIFICATION_FAILED=0

redact() {
    sed -E 's/\b(sy[tr]_|Bearer )[A-Za-z0-9_.+\/=-]+/\1[redacted]/g'
}

# One ::error:: annotation with the text on stdin, which arrives whole where
# the job log may be cut. Kept to 3000 characters: the end of a log, where the
# reason is, or the start of a tree. Redacted before the cut, which could
# otherwise take the prefix off a token.
annotate() { # title head|tail
    local text
    text=$(redact)
    [ -n "$text" ] || return 0
    if [ "${#text}" -gt 3000 ]; then
        if [ "$2" = tail ]; then text=${text: -3000}; else text=${text:0:3000}; fi
    fi
    text="$1:"$'\n'"$text"
    text=${text//'%'/%25}
    text=${text//$'\r'/%0D}
    text=${text//$'\n'/%0A}
    printf '::error::%s\n' "$text"
}

# The named controls and texts of a tree dump, what is on screen first.
tree_outline() { # file
    local named
    named=$(sed -nE "/^ *\[(((push|toggle) )?button|label|heading|switch|text)\] ('[^']|\"[^\"])/{
        s/^ +//; s/ actions=\[.*//; p; }" "$1")
    { grep -F '(showing)' <<<"$named"; grep -vF '(showing)' <<<"$named"; } | head -n 40
}

annotate_failure() { # newest tree dump, or nothing
    local file lines
    for file in "${FAILED_LOGS[@]}" "$LOG_DIR/app.log"; do
        [ -f "$file" ] || continue
        lines=""
        # The app's own lines (its crate is `fractal`), which matrix_sdk's
        # errors would otherwise push out.
        if [ "$file" = "$LOG_DIR/app.log" ]; then lines=$(grep -aF fractal "$file" | tail -n 15); fi
        [ -n "$lines" ] || lines=$(tail -n 15 "$file")
        annotate "${file##*/} (last 15 lines)" tail <<<"$lines"
    done
    if [ -n "$1" ]; then
        tree_outline "$1" | annotate "a11y/${1##*/} (named controls)" head
    fi
}

# Print what a red run needs to be understood from the job log alone, without
# the uploaded evidence bundle. Access tokens are cut out of the logs.
show_failure() {
    local file tree=""
    for file in "$LOG_DIR"/a11y/*; do
        if [ -f "$file" ] && { [ -z "$tree" ] || [ "$file" -nt "$tree" ]; }; then tree=$file; fi
    done
    if [ "${GITHUB_ACTIONS:-}" = true ]; then annotate_failure "$tree"; fi
    {
        for file in "${FAILED_LOGS[@]}"; do
            [ -f "$file" ] || continue
            echo "===== ${file##*/} ====="
            cat "$file"
        done
        if [ "$NOTIFICATION_FAILED" = 1 ]; then
            echo "===== ${MONITOR_LOG##*/} (last 80 lines) ====="
            tail -n 80 "$MONITOR_LOG"
        fi
        if [ -f "$LOG_DIR/app.log" ]; then
            echo "===== app.log (last 60 lines) ====="
            tail -n 60 "$LOG_DIR/app.log"
        fi
        if [ -n "$tree" ]; then
            echo "===== a11y/${tree##*/} (first 200 lines) ====="
            head -n 200 "$tree"
        fi
    } | redact
}

cleanup() {
    local status=$?
    [ "$status" = 0 ] || show_failure
    [ -n "$MONITOR_PID" ] && kill "$MONITOR_PID" 2>/dev/null
    python3 "$DRIVE" --dump-dir "$LOG_DIR/a11y" --timeout 5 dump >/dev/null 2>&1
    stop_app
    stop_compositor
    stack_down
}
trap cleanup EXIT

start_compositor "$LOG_DIR/mutter.log"
start_secret_portal

APP_LOG=$LOG_DIR/app.log
start_app "$APP_LOG"

if python3 "$DRIVE" --dump-dir "$LOG_DIR/a11y" --timeout 180 login \
    --homeserver "$HS" --username "$GUI_USER" --password testpassword \
    --done-names "Main Menu" "$GROUP_NAME" >"$LOG_DIR/drive-login.log" 2>&1; then
    result PASS gui-login "logged in and finished session setup through the UI"
else
    FAILED_LOGS+=("$LOG_DIR/drive-login.log")
    result FAIL gui-login "see drive-login.log and the a11y/ tree dumps"
    summary
    exit 1
fi

# --- 1. background running --------------------------------------------------
# Headless runs have no Background portal UI to answer, so the
# run-in-background key is set directly, which is what the portal-approved
# switch in Account Settings stores. The running app picks the change up.
if flatpak --user run --command=gsettings "$APP_ID" set "$APP_ID" run-in-background true \
    >"$LOG_DIR/gsettings.log" 2>&1; then
    result PASS set-run-in-background "run-in-background set to true"
else
    FAILED_LOGS+=("$LOG_DIR/gsettings.log")
    result FAIL set-run-in-background "see gsettings.log"
fi

python3 "$DRIVE" --dump-dir "$LOG_DIR/a11y" --timeout 30 close-window \
    >"$LOG_DIR/drive-close.log" 2>&1 ||
    {
        FAILED_LOGS+=("$LOG_DIR/drive-close.log")
        result FAIL close-window "could not close the main window; see drive-close.log"
        summary
        exit 1
    }
# settling: give the window time to hide before checking the app survived
sleep 3

bus_has_app() {
    dbus-send --session --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus \
        org.freedesktop.DBus.ListNames 2>/dev/null | grep -q "\"$APP_ID\""
}
if kill -0 "$APP_PID" 2>/dev/null && bus_has_app; then
    result PASS app-stays-alive "window closed, app still running and on the bus"
else
    FAILED_LOGS+=("$LOG_DIR/drive-close.log")
    result FAIL app-stays-alive "app exited or left the bus when its window was closed"
    summary
    exit 1
fi

# --- 2. send while "closed" --------------------------------------------------
dbus-monitor --session \
    "type='method_call',interface='org.freedesktop.Notifications',member='Notify'" \
    "type='method_call',interface='org.freedesktop.portal.Notification',member='AddNotification'" \
    >"$MONITOR_LOG" 2>&1 &
MONITOR_PID=$!
# pacing: let dbus-monitor attach before the first message is sent
sleep 2

send_message() { # room body_json_content -> event id
    curl -sf -X PUT \
        "$HS/_matrix/client/v3/rooms/$1/send/m.room.message/txn-$RANDOM-$(date +%s%N)" \
        -H "Authorization: Bearer $BOT_TOKEN" -H 'Content-Type: application/json' \
        -d "$2" | jq -r .event_id
}

# Notifications in the monitor log: each message starts with a header line
# (method call/return/signal/error); count call blocks for the member whose
# text contains the needle.
count_notifications() { # member needle
    awk -v member="$1" -v needle="$2" '
        /^(method call|method return|signal|error)/ {
            if (hit && has) n++
            hit = ($0 ~ ("member=" member "$") || $0 ~ ("member=" member " "))
            has = 0
            next
        }
        hit && index($0, needle) { has = 1 }
        END { if (hit && has) n++; print n + 0 }
    ' "$MONITOR_LOG"
}

# The Flatpak app notifies through the portal, which hands it to the
# notification server; outside Flatpak the app calls the server directly.
# Prefer the portal count and fall back to the server one.
notification_count() { # needle
    local portal server
    portal=$(count_notifications AddNotification "$1")
    server=$(count_notifications Notify "$1")
    if [ "$portal" -gt 0 ]; then echo "$portal"; else echo "$server"; fi
}

# Wait for the first notification, then a grace period so a duplicate shows.
check_notification() { # name room_id needle
    local name=$1 needle=$3 count=0 _
    for _ in $(seq 1 "$NOTIFY_TIMEOUT"); do
        count=$(notification_count "$needle")
        [ "$count" -gt 0 ] && break
        # pacing: poll interval, no state to wait on between checks
        sleep 1
    done
    # settling: grace period so a duplicate notification would show up
    sleep 5
    count=$(notification_count "$needle")
    if [ "$count" = 1 ]; then
        result PASS "$name-notification" "exactly one notification with '$needle'"
    else
        NOTIFICATION_FAILED=1
        result FAIL "$name-notification" "$count notifications with '$needle' (want 1); see dbus-monitor.log"
    fi
}

NONCE=$(date +%s)
DM_TEXT="plain dm message $NONCE"
GROUP_TEXT="mention in group $NONCE"
DM_EVENT=$(send_message "$DM_ROOM" "{\"msgtype\":\"m.text\",\"body\":\"$DM_TEXT\"}")
check_notification dm "$DM_ROOM" "$DM_TEXT"
GROUP_EVENT=$(send_message "$GROUP_ROOM" \
    "{\"msgtype\":\"m.text\",\"body\":\"$GUI_MXID $GROUP_TEXT\",\"m.mentions\":{\"user_ids\":[\"$GUI_MXID\"]}}")
check_notification group "$GROUP_ROOM" "$GROUP_TEXT"
log "sent events dm=$DM_EVENT group=$GROUP_EVENT"

# --- 4. the notification's target opens the room ----------------------------
# The default action of a notification is `app.show-matrix-id` with a
# session-scoped target; `open-room` takes the same room ID without needing
# the session ID, as the handoff test does.
action() {
    flatpak --user run --command=gapplication "$APP_ID" action "$APP_ID" "$@"
}
open_and_check() { # name room_id room_name message_text
    # The sidebar already lists the room by name, so also wait for the
    # message text, which only the opened room's timeline shows. By substring:
    # the group message starts with a mention, which the timeline may draw as a
    # pill, so its label is not exactly the text.
    if action open-room "'$2'" >"$LOG_DIR/open-$1.log" 2>&1 &&
        python3 "$DRIVE" --dump-dir "$LOG_DIR/a11y" --timeout 30 wait-name "$3" \
            >"$LOG_DIR/drive-open-$1.log" 2>&1 &&
        python3 "$DRIVE" --dump-dir "$LOG_DIR/a11y" --timeout 30 wait-name --contains "$4" \
            >>"$LOG_DIR/drive-open-$1.log" 2>&1; then
        result PASS "$1-opens-room" "the window now shows '$3'"
    else
        FAILED_LOGS+=("$LOG_DIR/open-$1.log" "$LOG_DIR/drive-open-$1.log")
        result FAIL "$1-opens-room" "see open-$1.log and drive-open-$1.log"
    fi
}
open_and_check group "$GROUP_ROOM" "$GROUP_NAME" "$GROUP_TEXT"
open_and_check dm "$DM_ROOM" "$BOT_USER" "$DM_TEXT"

FATAL=$(fatal_log_lines "$APP_LOG")
if [ -z "$FATAL" ]; then
    result PASS app-log-clean "no panic, CRITICAL or app ERROR in the app log"
else
    result FAIL app-log-clean "$(head -3 <<<"$FATAL" | tr '\n' ' ')"
fi

summary
