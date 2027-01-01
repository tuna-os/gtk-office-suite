#!/usr/bin/env bash
# MatrixRTC e2e: two instances of the real app in one encrypted call.
#
# run-gui-call.sh checks a call against a join_call bot, which has no Olm
# stack and so never gets the app's media key. Here two instances of the
# built Flatpak bundle, logged in as two users, join a call in an encrypted
# room. Each sends its media key Olm-encrypted through matrix-sdk
# (src/session/call/client_api.rs, encrypt_and_send_to_device), and the test
# asserts that:
#   - both apps log in and join through the UI, and both memberships are in
#     room state,
#   - each app's LiveKit frame cryptor reports the state Ok for the *other*
#     app's media, which takes the other's key and a decrypted frame,
#   - leaving through the UI removes both memberships,
#   - neither app log has a panic, CRITICAL or app-logged ERROR.
#
# A join_call bot is in the call first, only to supply the LiveKit focus: the
# apps take their preferred foci from https://<server_name>/.well-known, which
# this loopback stack does not serve. Its keys are sent in the clear, which
# the apps refuse, so MissingKey for the bot is expected.
#
# Each instance is a child process of this script with its own HOME, XDG
# directories, D-Bus session, compositor, keyring and PulseAudio. Only the
# Flatpak installation is shared. The parent tells a child what to do next,
# and the child answers, with files in $SYNC.
#
# Usage: JOIN_CALL_BIN=... ./run-gui-call-e2ee.sh path/to/Mandelbrot.flatpak
# Host:  as for run-gui-call.sh.

set -uo pipefail
# Resolved before the cd: these paths may be relative to the caller's directory.
SELF=$(realpath -e "$0") || exit 2
if [ -z "${E2EE_INSTANCE:-}" ]; then
    JOIN_CALL_BIN=$(realpath -e "${JOIN_CALL_BIN:?set JOIN_CALL_BIN to the prebuilt join_call example}") || exit 2
    BUNDLE=$(realpath -e "${1:?usage: $0 bundle.flatpak}") || exit 2
fi
cd "$(dirname "$SELF")" || exit 2

HARNESS_NAME=gui-call-e2ee${E2EE_INSTANCE:+-$E2EE_INSTANCE}
# shellcheck source=harness-lib.sh
. ./harness-lib.sh
# shellcheck source=../gui/headless-session.sh
. ../gui/headless-session.sh
DRIVE=$PWD/../gui/drive_app.py
ROOM_NAME="gui e2ee call test"

# --- one app instance, inside its own D-Bus session --------------------------
if [ -n "${E2EE_INSTANCE:-}" ]; then
    DIR=$LOG_DIR/$E2EE_INSTANCE

    instance_cleanup() {
        if [ -n "$APP_PID" ]; then
            python3 "$DRIVE" --dump-dir "$DIR/a11y" --timeout 5 dump >/dev/null 2>&1
        fi
        stop_app
        stop_audio
        stop_compositor
    }
    trap instance_cleanup EXIT

    # Wait for the parent to ask for a step; give up if the parent is gone.
    await() { # step
        until [ -e "$SYNC/$E2EE_INSTANCE.do-$1" ]; do
            [ -e "$SYNC/$E2EE_INSTANCE.do-stop" ] && exit 0
            kill -0 "$PARENT_PID" 2>/dev/null || exit 1
            sleep 0.5
        done
    }
    # Run a UI step and tell the parent how it went.
    drive() { # step timeout_s drive_app_args…
        local step=$1 timeout=$2 status=ok
        shift 2
        if ! python3 "$DRIVE" --dump-dir "$DIR/a11y" --timeout "$timeout" "$@" \
            >"$DIR/drive-$step.log" 2>&1; then
            cat "$DIR/drive-$step.log"
            status=fail
        fi
        echo "$status" >"$SYNC/$E2EE_INSTANCE.$step"
    }

    start_compositor "$DIR/mutter.log"
    start_secret_portal
    start_audio "$DIR/pulseaudio.log"
    start_app "$DIR/app.log"
    log "app started (pid $APP_PID)"

    drive login 180 login --homeserver "$HS" --username "$E2EE_USER" \
        --password testpassword --done-names "Main Menu" "$ROOM_NAME"

    await join
    flatpak --user run "$APP_ID" "https://matrix.to/#/$ROOM" >"$DIR/open-room.log" 2>&1
    drive join 90 join-call

    await leave
    drive leave 30 leave-call

    await stop
    exit 0
fi

# --- the parent: stack, users, room, bot, assertions -------------------------
[ -x "$JOIN_CALL_BIN" ] || die "join_call binary not found at $JOIN_CALL_BIN"
LOG_DIR=$PWD/logs/gui-call-e2ee-$(date +%Y%m%d-%H%M%S)
mkdir -p "$LOG_DIR/a" "$LOG_DIR/b"

BOT_PID=""
declare -A CHILD_PID=()
SYNC=""
cleanup() {
    local name _
    for name in "${!CHILD_PID[@]}"; do
        touch "$SYNC/$name.do-stop"
    done
    for name in "${!CHILD_PID[@]}"; do
        for _ in $(seq 1 60); do
            kill -0 "${CHILD_PID[$name]}" 2>/dev/null || break
            sleep 0.5
        done
        kill "${CHILD_PID[$name]}" 2>/dev/null
        wait "${CHILD_PID[$name]}" 2>/dev/null
    done
    [ -n "$BOT_PID" ] && kill "$BOT_PID" 2>/dev/null
    stack_down
}
trap cleanup EXIT
stack_up

SUFFIX=$(date +%s)
declare -A APP_USER=() APP_USER_ID=() APP_TOKEN=() APP_REG_DEV=() APP_DEV=() MEMBER=()
BOT_JSON=$(register "bot-$SUFFIX") || die "registering the bot"
BOT_ID=$(jq -r .user_id <<<"$BOT_JSON")
BOT_TOKEN=$(jq -r .access_token <<<"$BOT_JSON")
BOT_DEV=$(jq -r .device_id <<<"$BOT_JSON")

# Encrypted, so that the SDK tracks the members' devices.
ROOM=$(create_room "$BOT_TOKEN" "$(jq -nc --arg name "$ROOM_NAME" '{name: $name,
    initial_state: [{type: "m.room.encryption", state_key: "",
        content: {algorithm: "m.megolm.v1.aes-sha2"}}]}')")
[ -n "$ROOM" ] && [ "$ROOM" != null ] || die "creating the room"

for name in a b; do
    APP_USER[$name]=gui-$name-$SUFFIX
    json=$(register "${APP_USER[$name]}") || die "registering app user $name"
    APP_USER_ID[$name]=$(jq -r .user_id <<<"$json")
    APP_TOKEN[$name]=$(jq -r .access_token <<<"$json")
    APP_REG_DEV[$name]=$(jq -r .device_id <<<"$json")
    join_room "${APP_TOKEN[$name]}" "$ROOM" || die "joining app user $name to the room"
done
log "room $ROOM: bot $BOT_ID, app users ${APP_USER_ID[a]} and ${APP_USER_ID[b]}"

# The compose teardown runs after HOME moves; keep docker's own config.
export DOCKER_CONFIG=${DOCKER_CONFIG:-$HOME/.docker}
WORK_ROOT=$(mktemp -d)
SYNC=$WORK_ROOT/sync
mkdir -p "$SYNC"
isolate_env "$WORK_ROOT/install"
# One installation for both instances; their app data is under their own HOME.
export FLATPAK_USER_DIR=$WORK_ROOT/flatpak
install_bundle "$BUNDLE" >"$LOG_DIR/install.log" 2>&1 ||
    { cat "$LOG_DIR/install.log"; die "installing the bundle"; }

# --- the bot starts the call -------------------------------------------------
BOT_LOG=$LOG_DIR/bot.log
"$JOIN_CALL_BIN" "$HS" "$BOT_ID" "$BOT_DEV" "$ROOM" --focus "$JWT" \
    <<<"$BOT_TOKEN" >"$BOT_LOG" 2>&1 &
BOT_PID=$!
wait_log "$BOT_LOG" "connected as" 60 || die "the bot did not connect to the SFU"
wait_memberships "$BOT_TOKEN" "$ROOM" 1 30 || die "the bot's membership did not appear"

# --- the two instances -------------------------------------------------------
for name in a b; do
    (
        isolate_env "$WORK_ROOT/$name"
        export E2EE_INSTANCE=$name PARENT_PID=$$ SYNC LOG_DIR HS ROOM \
            E2EE_USER="${APP_USER[$name]}"
        exec dbus-run-session -- bash "$SELF"
    ) >"$LOG_DIR/$name/instance.log" 2>&1 &
    CHILD_PID[$name]=$!
done

# Wait for an instance to finish a step; fails if the step did, if the
# instance is gone, or after the timeout.
finished() { # name step timeout_s
    local i
    for i in $(seq 1 "$3"); do
        [ -s "$SYNC/$1.$2" ] && break
        kill -0 "${CHILD_PID[$1]}" 2>/dev/null || break
        sleep 1
    done
    [ "$(cat "$SYNC/$1.$2" 2>/dev/null)" = ok ]
}
# Record an instance's step; a failed one ends the run.
require() { # name step timeout_s description
    if finished "$1" "$2" "$3"; then
        result PASS "app-$1-$2" "$4"
    else
        tail -n 30 "$LOG_DIR/$1/instance.log"
        result FAIL "app-$1-$2" "see $1/instance.log, $1/drive-$2.log and the $1/a11y/ tree dumps"
        annotate_failures "app $1: $2" "$LOG_DIR/$1/instance.log"
        summary
        exit 1
    fi
}

# Both log in before either joins, so each knows the other's device.
for name in a b; do
    require "$name" login 300 "logged in and finished session setup through the UI"
    # The app's own device: the one that is not the registration device.
    APP_DEV[$name]=$(curl -sf "$HS/_matrix/client/v3/devices" \
        -H "Authorization: Bearer ${APP_TOKEN[$name]}" |
        jq -r --arg reg "${APP_REG_DEV[$name]}" \
            '[.devices[] | select(.device_id != $reg)][0].device_id // empty')
    [ -n "${APP_DEV[$name]}" ] || die "cannot find the device app $name logged in with"
    # Also the app's LiveKit participant identity.
    MEMBER[$name]="${APP_USER_ID[$name]}:${APP_DEV[$name]}"
    log "app $name device: ${MEMBER[$name]}"
done

for name in a b; do
    touch "$SYNC/$name.do-join"
    require "$name" join 150 "pressed Join Call twice; the call view shows Leave Call"
done

# The number of the apps' devices with an active call membership.
app_memberships() {
    member_events "$BOT_TOKEN" "$ROOM" |
        jq --arg a "${APP_DEV[a]}" --arg b "${APP_DEV[b]}" '[.[] | .content |
            select(.application == "m.call" and (.device_id == $a or .device_id == $b))] | length'
}
wait_app_memberships() { # count timeout_s
    local _
    for _ in $(seq 1 "$2"); do
        [ "$(app_memberships)" = "$1" ] && return 0
        sleep 1
    done
    return 1
}

if wait_app_memberships 2 90; then
    result PASS app-memberships "both apps' memberships are in room state"
else
    member_events "$BOT_TOKEN" "$ROOM" >"$LOG_DIR/member-state.json"
    result FAIL app-memberships "expected both apps in the call; see member-state.json"
fi

# --- each app decrypts the other's media -------------------------------------
decrypts() { # name peer
    local log=$LOG_DIR/$1/app.log line="Media encryption state of ${MEMBER[$2]}: "
    if wait_log "$log" "${line}Ok\b" 90; then
        result PASS "app-$1-decrypts-$2" "state Ok for ${MEMBER[$2]}"
    else
        grep -E "Media encryption state|call keys" "$log" | tail -n 20
        result FAIL "app-$1-decrypts-$2" "no state Ok for ${MEMBER[$2]}; last: $(grep -F "$line" "$log" | tail -n 1)"
    fi
}
decrypts a b
decrypts b a

# --- both leave through the UI -----------------------------------------------
for name in a b; do
    touch "$SYNC/$name.do-leave"
    require "$name" leave 120 "pressed Leave Call"
done
if wait_app_memberships 0 30; then
    result PASS app-memberships-removed "Leave Call removed both apps' memberships"
else
    result FAIL app-memberships-removed "$(app_memberships) app membership(s) still there"
fi

for name in a b; do
    FATAL=$(fatal_log_lines "$LOG_DIR/$name/app.log")
    if [ -z "$FATAL" ]; then
        result PASS "app-$name-log-clean" "no panic, CRITICAL or app ERROR in the app log"
    else
        result FAIL "app-$name-log-clean" "$(head -3 <<<"$FATAL" | tr '\n' ' ')"
    fi
done

summary
