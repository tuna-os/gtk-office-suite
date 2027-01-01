#!/usr/bin/env bash
# Link preview e2e: a message with a link in an unencrypted room, in the real
# Mandelbrot app.
#
# Runs the built Flatpak bundle against the local synapse stack (compose.yml),
# which previews a page served by nginx. Logs in through the UI
# (tests/gui/drive_app.py), opens the room, and checks in the accessibility
# tree that the preview card is shown.
#
# That no preview is requested in encrypted rooms, or when the setting is off,
# is covered by src/session_view/room_history/message_row/url_preview_tests.rs.
#
# Usage: ./run-gui-url-preview.sh path/to/Mandelbrot.flatpak
# Host:  as for run-gui-handoff.sh.

set -uo pipefail
# Resolved before the cd: these paths may be relative to the caller's directory.
SELF=$(realpath -e "$0") || exit 2
if [ -z "${MANDELBROT_TEST_IN_DBUS:-}" ]; then
    BUNDLE=$(realpath -e "${1:?usage: $0 bundle.flatpak}") || exit 2
fi
cd "$(dirname "$SELF")" || exit 2

HARNESS_NAME=gui-url-preview
# shellcheck source=harness-lib.sh
. ./harness-lib.sh
# shellcheck source=../gui/headless-session.sh
. ../gui/headless-session.sh
DRIVE=$PWD/../gui/drive_app.py
ROOM_NAME="link preview room"
# As synapse reaches it, on the compose network.
PAGE_URL=http://nginx/url-preview-page

if [ -z "${MANDELBROT_TEST_IN_DBUS:-}" ]; then
    LOG_DIR=$PWD/logs/gui-url-preview-$(date +%Y%m%d-%H%M%S)
    mkdir -p "$LOG_DIR"

    trap stack_down EXIT
    stack_up

    GUI_USER=gui-$(date +%s)
    GUI_JSON=$(register "$GUI_USER") || die "registering the app's user"
    GUI_TOKEN=$(jq -r .access_token <<<"$GUI_JSON")
    ROOM=$(create_room "$GUI_TOKEN" "{\"name\":\"$ROOM_NAME\"}")
    [ -n "$ROOM" ] && [ "$ROOM" != null ] || die "creating the room"
    curl -sf -X PUT "$HS/_matrix/client/v3/rooms/$ROOM/send/m.room.message/link" \
        -H "Authorization: Bearer $GUI_TOKEN" -H 'Content-Type: application/json' \
        -d "{\"msgtype\":\"m.text\",\"body\":\"See $PAGE_URL\"}" >/dev/null ||
        die "sending the link"

    export DOCKER_CONFIG=${DOCKER_CONFIG:-$HOME/.docker}
    isolate_env "$(mktemp -d)"
    install_bundle "$BUNDLE" >"$LOG_DIR/install.log" 2>&1 ||
        { cat "$LOG_DIR/install.log"; die "installing the bundle"; }

    export LOG_DIR GUI_USER ROOM COMPOSE
    trap - EXIT
fi
in_dbus_session "$SELF" "$@"

# --- inside the private D-Bus session --------------------------------------
cleanup() {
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
    --done-names "Main Menu" "$ROOM_NAME" >"$LOG_DIR/drive-login.log" 2>&1; then
    result PASS gui-login "logged in and finished session setup through the UI"
else
    cat "$LOG_DIR/drive-login.log"
    result FAIL gui-login "see drive-login.log and the a11y/ tree dumps"
    summary
    exit 1
fi

if flatpak --user run --command=gapplication "$APP_ID" action "$APP_ID" open-room "'$ROOM'" \
    >"$LOG_DIR/open-room.log" 2>&1 &&
    python3 "$DRIVE" --dump-dir "$LOG_DIR/a11y" --timeout 60 wait-name "Open Preview page" \
        >"$LOG_DIR/drive-preview.log" 2>&1; then
    result PASS url-preview "the preview card of the link is shown"
else
    result FAIL url-preview "see open-room.log and drive-preview.log"
fi

FATAL=$(fatal_log_lines "$APP_LOG")
if [ -z "$FATAL" ]; then
    result PASS app-log-clean "no panic, CRITICAL or app ERROR in the app log"
else
    result FAIL app-log-clean "$(head -3 <<<"$FATAL" | tr '\n' ' ')"
fi

summary
