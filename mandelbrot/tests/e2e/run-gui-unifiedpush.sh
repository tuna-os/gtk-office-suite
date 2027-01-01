#!/usr/bin/env bash
# UnifiedPush e2e against a real distributor (#3175): a message sent while
# Mandelbrot is not running makes the distributor start it over D-Bus, and it
# raises exactly one notification.
#
# The distributor is KUnifiedPush's, unmodified, from the host's `kunifiedpush`
# package. Its push server is a local ntfy, which is also the Matrix push
# gateway, behind nginx with the test CA (compose-unifiedpush.yml). The app is
# the built Flatpak bundle, against the local synapse. It:
#   1. logs in, then in Account Settings > Notifications chooses the
#      distributor, enters the gateway and turns push on,
#   2. asserts that the homeserver has an `event_id_only` pusher,
#   3. quits the app, so that sync cannot deliver, and has a bot send a DM,
#   4. asserts that the distributor starts the app and delivers the push to it,
#      and that the message raises exactly one notification,
#   5. turns push off and asserts that the pusher is gone.
#
# Tokens and push endpoints are secrets: they are cut out of the logs, and the
# D-Bus log is kept only as its header lines.
#
# Usage: ./run-gui-unifiedpush.sh path/to/Mandelbrot.flatpak
# Host:  as for run-gui-handoff.sh, and the kunifiedpush package.

set -uo pipefail
# Resolved before the cd: these paths may be relative to the caller's directory.
SELF=$(realpath -e "$0") || exit 2
if [ -z "${MANDELBROT_TEST_IN_DBUS:-}" ]; then
    BUNDLE=$(realpath -e "${1:?usage: $0 bundle.flatpak}") || exit 2
fi
cd "$(dirname "$SELF")" || exit 2

HARNESS_NAME=gui-unifiedpush
# shellcheck source=harness-lib.sh
. ./harness-lib.sh
# shellcheck source=../gui/headless-session.sh
. ../gui/headless-session.sh
DRIVE=$PWD/../gui/drive_app.py
PUSH_SERVER=http://127.0.0.1:2586
GATEWAY=https://push.m.localhost/_matrix/push/v1/notify
DISTRIBUTOR=org.unifiedpush.Distributor.kde
COMPOSE_FILES=(-f compose.yml -f compose-unifiedpush.yml)

redact() {
    sed -uE 's/\b(sy[tr]_|Bearer )[A-Za-z0-9_.+\/=-]+/\1[redacted]/g
        s#(127\.0\.0\.1:2586/)[^" '\'']+#\1[redacted]#g
        s/\bup[A-Za-z0-9_-]{12}\b([?",])/[redacted]\1/g'
}

push_stack_down() {
    save_container_logs "${COMPOSE_FILES[@]}"
    [ -f "$LOG_DIR/containers.log" ] && redact <"$LOG_DIR/containers.log" >"$LOG_DIR/containers.redacted" &&
        mv "$LOG_DIR/containers.redacted" "$LOG_DIR/containers.log"
    if [ "${KEEP_STACK:-0}" = 1 ]; then
        log "KEEP_STACK=1: leaving the stack running"
        return
    fi
    $COMPOSE "${COMPOSE_FILES[@]}" down -v >/dev/null 2>&1 || true
}

if [ -z "${MANDELBROT_TEST_IN_DBUS:-}" ]; then
    LOG_DIR=$PWD/logs/gui-unifiedpush-$(date +%Y%m%d-%H%M%S)
    mkdir -p "$LOG_DIR"

    # Debian and Fedora put it in different places.
    DISTRIBUTOR_BIN=$(command -v kunifiedpush-distributor ||
        dpkg -L kunifiedpush 2>/dev/null | grep -m1 '/kunifiedpush-distributor$') ||
        die "kunifiedpush-distributor is not installed"

    detect_compose
    trap push_stack_down EXIT
    mkdir -p synapse_tmp
    $COMPOSE "${COMPOSE_FILES[@]}" up -d synapse nginx ntfy >"$LOG_DIR/compose-up.log" 2>&1 ||
        { cat "$LOG_DIR/compose-up.log"; die "compose up failed"; }
    wait_for "$HS/_matrix/client/versions" 180 synapse
    wait_for "$PUSH_SERVER/v1/health" 60 ntfy
    curl -sf --cacert tls/dev_tls_local-ca.crt --resolve push.m.localhost:8448:127.0.0.1 \
        "https://push.m.localhost:8448/_matrix/push/v1/notify" | grep -q '"matrix"' ||
        die "the push gateway does not answer over https"

    SUFFIX=$(date +%s)
    GUI_USER=gui-$SUFFIX
    BOT_USER=bot-$SUFFIX
    GUI_JSON=$(register "$GUI_USER") || die "registering the app's user"
    BOT_JSON=$(register "$BOT_USER") || die "registering the sender bot"
    GUI_TOKEN=$(jq -r .access_token <<<"$GUI_JSON")
    GUI_MXID=$(jq -r .user_id <<<"$GUI_JSON")
    BOT_TOKEN=$(jq -r .access_token <<<"$BOT_JSON")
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
    # Where the bus finds the service file that the bundle exports, to start
    # the app from it.
    export XDG_DATA_DIRS="$XDG_DATA_HOME/flatpak/exports/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"

    export LOG_DIR WORK GUI_USER GUI_TOKEN BOT_TOKEN DM_ROOM COMPOSE DISTRIBUTOR_BIN
    trap - EXIT
    # Everything from here on, the app that the bus starts included.
    exec > >(redact | tee "$LOG_DIR/session.log") 2>&1
fi
in_dbus_session "$SELF" "$@"

# --- inside the private D-Bus session --------------------------------------
MONITOR_PID=""
DISTRIBUTOR_PID=""
# Has the token, the endpoint and the payload: never in the evidence bundle.
MONITOR_LOG=$WORK/dbus-monitor.log
START=$(date +%s)

name_has_owner() { # bus name
    dbus-send --session --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus \
        org.freedesktop.DBus.NameHasOwner "string:$1" 2>/dev/null | grep -q 'boolean true'
}

wait_owner() { # bus name, yes|no, timeout_s
    local _
    for _ in $(seq 1 "$3"); do
        if name_has_owner "$1"; then
            [ "$2" = yes ] && return 0
        else
            [ "$2" = no ] && return 0
        fi
        # pacing: poll interval
        sleep 1
    done
    return 1
}

action() {
    flatpak --user run --command=gapplication "$APP_ID" action "$APP_ID" "$@"
}

quit_app() {
    if name_has_owner "$APP_ID"; then action quit >>"$LOG_DIR/quit.log" 2>&1; fi
    wait_owner "$APP_ID" no 30 || return 1
    stop_app
}

cleanup() {
    local status=$?
    if name_has_owner "$APP_ID"; then
        python3 "$DRIVE" --dump-dir "$LOG_DIR/a11y" --timeout 5 dump >/dev/null 2>&1
    fi
    [ -n "$MONITOR_PID" ] && kill "$MONITOR_PID" 2>/dev/null
    grep -aE '^(method|signal|error)' "$MONITOR_LOG" 2>/dev/null | redact >"$LOG_DIR/dbus-headers.log"
    # An app that the bus started may write to the journal.
    journalctl --no-pager --since "@$START" 2>/dev/null |
        grep -aE 'fractal|mandelbrot|kunifiedpush' | redact >"$LOG_DIR/journal.log"
    stop_app
    flatpak kill "$APP_ID" >/dev/null 2>&1
    [ -n "$DISTRIBUTOR_PID" ] && kill "$DISTRIBUTOR_PID" 2>/dev/null
    stop_compositor
    push_stack_down
    # The app and distributor logs are written as they are: redact them now.
    local file
    for file in "$LOG_DIR"/*.log; do
        [ "${file##*/}" = session.log ] && continue
        redact <"$file" >"$file.redacted" && mv "$file.redacted" "$file"
    done
    if [ "$status" != 0 ]; then
        for file in "$LOG_DIR"/drive-*.log "$LOG_DIR"/distributor.log "$LOG_DIR"/app*.log; do
            [ -f "$file" ] || continue
            echo "===== ${file##*/} (last 40 lines) ====="
            tail -n 40 "$file"
        done
        annotate_failures "UnifiedPush e2e" "$LOG_DIR"/drive-*.log "$LOG_DIR"/distributor.log
    fi
}
trap cleanup EXIT

# A FAIL that leaves nothing else to check.
stop_here() { # name details
    result FAIL "$1" "$2"
    summary
    exit 1
}

drive() { # log name, drive_app.py arguments…
    local name=$1
    shift
    python3 "$DRIVE" --dump-dir "$LOG_DIR/a11y" "$@" >"$LOG_DIR/drive-$name.log" 2>&1
}

start_compositor "$LOG_DIR/mutter.log"
start_secret_portal
export RUST_LOG="fractal=debug,warn" RUST_BACKTRACE=1
dbus-update-activation-environment RUST_LOG RUST_BACKTRACE XDG_DATA_DIRS ||
    die "dbus-update-activation-environment failed"

# The distributor's settings: its push server is the local ntfy.
mkdir -p "$XDG_CONFIG_HOME/KDE"
printf '[PushProvider]\nType=Ntfy\n\n[Ntfy]\nUrl=%s/\n' "$PUSH_SERVER" \
    >"$XDG_CONFIG_HOME/KDE/kunifiedpush-distributor.conf"
KDE_DEBUG=1 "$DISTRIBUTOR_BIN" >"$LOG_DIR/distributor.log" 2>&1 &
DISTRIBUTOR_PID=$!
wait_owner "$DISTRIBUTOR" yes 30 || stop_here distributor-runs "$DISTRIBUTOR is not on the bus"
DISTRIBUTOR_OWNER=$(dbus-send --session --print-reply=literal --dest=org.freedesktop.DBus \
    /org/freedesktop/DBus org.freedesktop.DBus.GetNameOwner "string:$DISTRIBUTOR" | tr -d ' ')

dbus-monitor --session \
    "type='method_call',interface='org.freedesktop.Notifications',member='Notify'" \
    "type='method_call',interface='org.freedesktop.portal.Notification',member='AddNotification'" \
    "type='method_call',interface='org.freedesktop.DBus',member='StartServiceByName'" \
    "type='method_call',interface='org.unifiedpush.Connector1',member='Message'" \
    >"$MONITOR_LOG" 2>&1 &
MONITOR_PID=$!

# The app user's pushers of this app.
pushers() {
    curl -sf "$HS/_matrix/client/v3/pushers" -H "Authorization: Bearer $GUI_TOKEN" |
        jq -c --arg app "$APP_ID" '[.pushers[] | select(.app_id == $app)]'
}

wait_pushers() { # jq condition on the array, timeout_s
    local _
    for _ in $(seq 1 "$2"); do
        pushers | jq -e --arg gateway "$GATEWAY" "$1" >/dev/null && return 0
        # pacing: poll interval
        sleep 1
    done
    return 1
}

# The apps that the script starts log to app*.log. The one that the distributor
# starts has the bus's output, which is session.log, or the journal under its
# name if the bus logs there.
check_app_logs() {
    local started=$WORK/started-app.log fatal
    {
        cat "$LOG_DIR/session.log"
        journalctl --no-pager -q --since "@$START" -t "$APP_ID" 2>/dev/null
    } >"$started"
    if ! grep -aq 'fractal::' "$started"; then
        result FAIL app-log-clean "no output of the app that the distributor started: cannot check it"
        return
    fi
    fatal=$(cat "$LOG_DIR"/app*.log | fatal_log_lines -; fatal_app_lines "$started")
    if [ -z "$fatal" ]; then
        result PASS app-log-clean "no panic, CRITICAL or app ERROR from the app"
    else
        result FAIL app-log-clean "$(head -3 <<<"$fatal" | redact | tr '\n' ' ')"
    fi
}

# --- 1. log in and turn push on ---------------------------------------------
start_app "$LOG_DIR/app.log"
drive login --timeout 180 login --homeserver "$HS" --username "$GUI_USER" --password testpassword ||
    stop_here gui-login "see drive-login.log and the a11y/ tree dumps"
result PASS gui-login "logged in through the UI"
drive settings-on --timeout 30 open-notifications ||
    stop_here push-on "could not open the Notifications settings; see drive-settings-on.log"
drive push-on --timeout 30 push on --distributor "$DISTRIBUTOR" --gateway "$GATEWAY" ||
    stop_here push-on "see drive-push-on.log"
result PASS push-on "chose $DISTRIBUTOR, entered the gateway and turned push on"

# --- 2. the pusher ------------------------------------------------------------
# shellcheck disable=SC2016 # $gateway is jq's
wait_pushers 'length == 1 and .[0].kind == "http" and .[0].data.url == $gateway
    and .[0].data.format == "event_id_only"' 60 ||
    stop_here pusher-set "no event_id_only pusher for the gateway on the homeserver"
result PASS pusher-set "the homeserver has one event_id_only pusher for the gateway"

# --- 3. quit, then send -------------------------------------------------------
quit_app || stop_here app-quit "the app is still on the bus after app.quit"
result PASS app-quit "the app left the bus: sync cannot deliver"

NONCE=$(date +%s)
DM_TEXT="pushed dm message $NONCE"
curl -sf -X PUT "$HS/_matrix/client/v3/rooms/$DM_ROOM/send/m.room.message/txn-$NONCE" \
    -H "Authorization: Bearer $BOT_TOKEN" -H 'Content-Type: application/json' \
    -d "{\"msgtype\":\"m.text\",\"body\":\"$DM_TEXT\"}" >/dev/null ||
    stop_here send-dm "the bot could not send"

# --- 4. started by the distributor, one notification --------------------------
# Calls in the monitor log of `member`, from `sender`, with `needle` in them.
count_calls() { # member needle [sender]
    awk -v member="member=$1" -v needle="$2" -v sender="${3:-}" '
        /^(method call|method return|signal|error)/ {
            if (hit && has) n++
            hit = (index($0, member) && (sender == "" || index($0, "sender=" sender " ")))
            has = 0
            next
        }
        hit && index($0, needle) { has = 1 }
        END { if (hit && has) n++; print n + 0 }
    ' "$MONITOR_LOG"
}

# The Flatpak app notifies through the portal, which hands it to the
# notification server; prefer the portal's count.
notification_count() {
    local count
    count=$(count_calls AddNotification "$DM_TEXT")
    [ "$count" -gt 0 ] || count=$(count_calls Notify "$DM_TEXT")
    echo "$count"
}

for _ in $(seq 1 "${NOTIFY_TIMEOUT:-90}"); do
    [ "$(notification_count)" -gt 0 ] && break
    # pacing: poll interval
    sleep 1
done
# settling: grace period so a duplicate notification would show up
sleep 5

if [ "$(count_calls StartServiceByName "\"$APP_ID\"" "$DISTRIBUTOR_OWNER")" -gt 0 ]; then
    result PASS distributor-starts-app "the distributor asked the bus to start $APP_ID"
else
    result FAIL distributor-starts-app "no StartServiceByName for $APP_ID from the distributor"
fi
# Its payload is a byte array, which dbus-monitor prints in hex: look at the
# header only.
if grep -aqE '^method call .*interface=org\.unifiedpush\.Connector1; member=Message' "$MONITOR_LOG"; then
    result PASS push-delivered "the distributor called Connector1.Message"
else
    result FAIL push-delivered "no Connector1.Message call"
fi
COUNT=$(notification_count)
if [ "$COUNT" = 1 ]; then
    result PASS push-notification "exactly one notification with the message"
else
    result FAIL push-notification "$COUNT notifications with the message (want 1)"
fi

# --- 5. turn push off ---------------------------------------------------------
quit_app || stop_here app-quit "the app is still on the bus after app.quit"
start_app "$LOG_DIR/app-again.log"
drive main-view --timeout 120 wait-name "Main Menu" ||
    stop_here push-off "the app did not reopen logged in; see drive-main-view.log"
drive settings-off --timeout 30 open-notifications ||
    stop_here push-off "could not open the Notifications settings; see drive-settings-off.log"
drive push-off --timeout 30 push off || stop_here push-off "see drive-push-off.log"
if wait_pushers 'length == 0' 60; then
    result PASS pusher-removed "push off: the homeserver has no pusher"
else
    result FAIL pusher-removed "the pusher is still on the homeserver"
fi

check_app_logs

summary
