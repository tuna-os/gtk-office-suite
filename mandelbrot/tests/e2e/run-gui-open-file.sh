#!/usr/bin/env bash
# Open-file e2e: a received file opens in the default app, through the portal,
# from unencrypted and encrypted rooms (issue #3281).
#
# Runs the built Flatpak bundle against the local synapse stack (compose.yml)
# and logs in through the UI (tests/gui/drive_app.py). The app sends the files
# itself (`share-file`), so those in the encrypted room really are encrypted,
# and then opens them. The default app is a stub on the host, in the test's own
# XDG directories: it records what it was given and never runs it. The cases,
# in both rooms:
#   a. a DOCX, XLSX and PPTX: "Open File" hands the default app a read-only
#      copy with the same content, without a warning,
#   b. a shell script: "Open File" warns; Cancel opens nothing and leaves no
#      copy, "Open Anyway" hands it to the default app.
# Then the app quits, and the decrypted copies must be gone.
#
# Usage: ./run-gui-open-file.sh path/to/Mandelbrot.flatpak
# Host:  as for run-gui-handoff.sh, plus gio and shared-mime-info.

set -uo pipefail
SCRIPT=$(realpath "$0")
if [ -z "${MANDELBROT_TEST_IN_DBUS:-}" ]; then
    BUNDLE=$(realpath "${1:?usage: $0 bundle.flatpak}")
fi
cd "$(dirname "$SCRIPT")" || exit 2

HARNESS_NAME=gui-open-file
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
PLAIN_ROOM_NAME="plain room"
SECRET_ROOM_NAME="secret room"
STUB_NAME="Open File Stub"

if [ -z "${MANDELBROT_TEST_IN_DBUS:-}" ]; then
    LOG_DIR=$PWD/logs/gui-open-file-$(date +%Y%m%d-%H%M%S)
    mkdir -p "$LOG_DIR"

    trap stack_down EXIT
    stack_up

    GUI_USER=gui-$(date +%s)
    GUI_JSON=$(register "$GUI_USER") || die "registering the app's user"
    GUI_TOKEN=$(jq -r .access_token <<<"$GUI_JSON")

    PLAIN_ROOM=$(create_room "$GUI_TOKEN" "{\"name\":\"$PLAIN_ROOM_NAME\"}")
    [ -n "$PLAIN_ROOM" ] && [ "$PLAIN_ROOM" != null ] || die "creating the unencrypted room"
    SECRET_ROOM=$(create_room "$GUI_TOKEN" "$(
        jq -cn --arg name "$SECRET_ROOM_NAME" '{name: $name, initial_state: [{
            type: "m.room.encryption", state_key: "",
            content: {algorithm: "m.megolm.v1.aes-sha2"}
        }]}'
    )")
    [ -n "$SECRET_ROOM" ] && [ "$SECRET_ROOM" != null ] || die "creating the encrypted room"

    export DOCKER_CONFIG=${DOCKER_CONFIG:-$HOME/.docker}
    isolate_env "$(mktemp -d)"
    install_bundle "$BUNDLE" >"$LOG_DIR/install.log" 2>&1 ||
        { cat "$LOG_DIR/install.log"; die "installing the bundle"; }

    export LOG_DIR GUI_USER GUI_TOKEN PLAIN_ROOM SECRET_ROOM COMPOSE WORK
    trap - EXIT
fi
in_dbus_session "$SCRIPT" "$@"

# --- inside the private D-Bus session --------------------------------------
FAILED_LOGS=() # of the UI driver, for steps that failed
RECORDS=$LOG_DIR/opened.jsonl
DRIVE_LOG=$LOG_DIR/drive.log
APP_LOG=$LOG_DIR/app.log
: >"$RECORDS"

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
    show_log "app.log, last 40 lines" tail -n 40 "$APP_LOG"
    show_log "opened.jsonl" cat "$RECORDS"
    newest_dump=$(find "$LOG_DIR/a11y" -name '*.txt' -printf '%T@ %p\n' 2>/dev/null |
        sort -n | tail -n 1 | cut -d' ' -f2-)
    if [ -n "$newest_dump" ]; then
        show_log "a11y/$(basename "$newest_dump"), first 150 lines" head -n 150 "$newest_dump"
    fi
    printf '\n'
    annotate_failures "Open-file e2e" "${FAILED_LOGS[@]}"
    log "failed with exit code $1"
    summary
}

cleanup() {
    local status=$?
    # Not after the app has quit: the driver would wait 60 s for it.
    [ -n "$APP_PID" ] && kill -0 "$APP_PID" 2>/dev/null &&
        python3 "$DRIVE" --dump-dir "$LOG_DIR/a11y" --timeout 5 dump >/dev/null 2>&1
    stop_app
    stop_compositor
    stack_down
    [ "$status" -eq 0 ] || report_failure "$status"
    exit "$status"
}
trap cleanup EXIT

drive() { # step args…
    python3 "$DRIVE" --dump-dir "$LOG_DIR/a11y" --timeout 60 "$@" >>"$DRIVE_LOG" 2>&1
}

# --- the default app ---------------------------------------------------------

# A desktop app that records what it is given. It never runs it.
register_stub() {
    local stub=$WORK/open-file-stub types type info
    cat >"$stub" <<STUB
#!/bin/sh
writable=false
[ -w "\$1" ] && writable=true
jq -cn --arg path "\$1" --arg name "\$(basename -- "\$1")" \\
    --arg sha256 "\$(sha256sum <"\$1" | cut -d' ' -f1)" --argjson writable "\$writable" \\
    '{path: \$path, name: \$name, sha256: \$sha256, writable: \$writable}' >>"$RECORDS"
STUB
    chmod +x "$stub"
    types=(
        application/vnd.openxmlformats-officedocument.wordprocessingml.document
        application/vnd.openxmlformats-officedocument.spreadsheetml.sheet
        application/vnd.openxmlformats-officedocument.presentationml.presentation
        application/x-shellscript
        text/x-sh
    )
    mkdir -p "$XDG_DATA_HOME/applications" "$XDG_CONFIG_HOME"
    {
        printf '[Desktop Entry]\nType=Application\nName=%s\n' "$STUB_NAME"
        printf 'Exec=%s %%f\n' "$stub"
        printf 'MimeType=%s;\n' "$(IFS=';'; echo "${types[*]}")"
    } >"$XDG_DATA_HOME/applications/open-file-stub.desktop"
    # Default, and associated: GIO does not read the desktop file's MimeType
    # without a cache, and the portal's chooser offers only associated apps.
    {
        printf '[Default Applications]\n'
        for type in "${types[@]}"; do
            printf '%s=open-file-stub.desktop\n' "$type"
        done
        printf '[Added Associations]\n'
        for type in "${types[@]}"; do
            printf '%s=open-file-stub.desktop;\n' "$type"
        done
    } >"$XDG_CONFIG_HOME/mimeapps.list"
    for type in "${types[@]:0:4}"; do
        # All of the output first: `gio` writes it in pieces, and a reader that
        # stops early kills it with SIGPIPE.
        info=$(LC_ALL=C XDG_CURRENT_DESKTOP=GNOME gio mime "$type")
        [[ ${info%%$'\n'*} == *open-file-stub.desktop* ]] ||
            die "the stub is not the default app for $type"
        [[ $info == *"Recommended applications:"*open-file-stub.desktop* ]] ||
            die "the stub is not a recommended app for $type"
    done
}

# Wait until the default app was given the file called `name`, choosing it in
# the portal's app chooser if that shows first.
wait_opened() { # name timeout_s
    local deadline=$((SECONDS + $2))
    while :; do
        jq -es --arg name "$1" 'any(.name == $name)' "$RECORDS" >/dev/null 2>&1 && return 0
        [ "$SECONDS" -lt "$deadline" ] || return 1
        if drive choose-app "$STUB_NAME"; then
            result INFO app-chooser "the portal asked which app opens $1"
        fi
        sleep 0.5 # pacing: poll interval
    done
}

# --- sending -----------------------------------------------------------------

# A small office file that is a valid ZIP archive, holding `text`.
make_office_file() { # path docx|xlsx|pptx text
    python3 -I - "$@" <<'PY'
import sys
import zipfile

path, kind, text = sys.argv[1:]
xml = '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
pkg = "http://schemas.openxmlformats.org/package/2006"
office = "http://schemas.openxmlformats.org/officeDocument/2006"
ooxml = "application/vnd.openxmlformats-officedocument"
w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
s = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"
p = "http://schemas.openxmlformats.org/presentationml/2006/main"


def rels(*targets):
    body = "".join(
        f'<Relationship Id="rId{i}" Type="{office}/relationships/{kind_}" Target="{target}"/>'
        for i, (kind_, target) in enumerate(targets, 1)
    )
    return f'{xml}<Relationships xmlns="{pkg}/relationships">{body}</Relationships>'


if kind == "docx":
    main, main_type = "word/document.xml", "wordprocessingml.document.main"
    parts = {main: f'<w:document xmlns:w="{w}"><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>'}
    overrides = []
elif kind == "xlsx":
    main, main_type = "xl/workbook.xml", "spreadsheetml.sheet.main"
    parts = {
        main: f'<workbook xmlns="{s}" xmlns:r="{office}/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>',
        "xl/_rels/workbook.xml.rels": rels(("worksheet", "worksheets/sheet1.xml")),
        "xl/worksheets/sheet1.xml": f'<worksheet xmlns="{s}"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>{text}</t></is></c></row></sheetData></worksheet>',
    }
    overrides = [("xl/worksheets/sheet1.xml", "spreadsheetml.worksheet")]
else:
    main, main_type = "ppt/presentation.xml", "presentationml.presentation.main"
    parts = {main: f'<p:presentation xmlns:p="{p}"><p:sldSz cx="9144000" cy="6858000"/><p:notesSz cx="6858000" cy="9144000"/><!-- {text} --></p:presentation>'}
    overrides = []

types = "".join(
    f'<Override PartName="/{name}" ContentType="{ooxml}.{content}+xml"/>'
    for name, content in [(main, main_type), *overrides]
)
with zipfile.ZipFile(path, "w") as archive:
    archive.writestr(
        "[Content_Types].xml",
        f'{xml}<Types xmlns="{pkg}/content-types">'
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        f'<Default Extension="xml" ContentType="application/xml"/>{types}</Types>',
    )
    archive.writestr("_rels/.rels", rels(("officeDocument", main)))
    for name, content in parts.items():
        archive.writestr(name, xml + content)
PY
}

room_events() { # room_id -> the last events
    curl -sf "$HS/_matrix/client/v3/rooms/$1/messages?dir=b&limit=100" \
        -H "Authorization: Bearer $GUI_TOKEN"
}

# The number of events in the room that are the sent file: by name, or, where
# the server cannot read it, every encrypted one.
count_sent() { # plain|secret room_id name
    local filter='.type == "m.room.message" and .content.body == $name'
    [ "$1" = secret ] && filter='.type == "m.room.encrypted"'
    room_events "$2" | jq --arg name "$3" "[.chunk[] | select($filter)] | length"
}

# Send a file as another suite app and then the user do, and wait until the
# homeserver has it.
send_file() { # plain|secret room_id path
    local name before deadline
    name=$(basename "$3")
    before=$(count_sent "$1" "$2" "$name") || return 1
    flatpak --user run --command=test "$APP_ID" -r "$3" || return 1
    flatpak --user run --command=gapplication "$APP_ID" action "$APP_ID" \
        share-file "('$3', '$2')" >>"$DRIVE_LOG" 2>&1 &&
        drive send-attachment || return 1
    deadline=$((SECONDS + 60))
    until [ "$(count_sent "$1" "$2" "$name")" -gt "$before" ]; do
        [ "$SECONDS" -lt "$deadline" ] || return 1
        sleep 0.5 # pacing: poll interval
    done
}

# --- the cases ---------------------------------------------------------------

# The default app was given a read-only copy with the content of `path`.
check_opened() { # case path
    local name sha record
    name=$(basename "$2")
    sha=$(sha256sum <"$2" | cut -d' ' -f1)
    if ! wait_opened "$name" 45; then
        FAILED_LOGS+=("$DRIVE_LOG")
        drive dump
        result FAIL "$1" "the default app was not given $name"
        return 1
    fi
    record=$(jq -cs --arg name "$name" 'map(select(.name == $name)) | last' "$RECORDS")
    if [ "$(jq -r .sha256 <<<"$record")" != "$sha" ]; then
        result FAIL "$1" "the content of $name differs: $record"
    elif [ "$(jq -r .writable <<<"$record")" != false ]; then
        result FAIL "$1" "the copy of $name is writable: $record"
    else
        result PASS "$1" "the default app got a read-only copy of $name"
    fi
}

office_case() { # plain|secret room_id docx|xlsx|pptx
    local path=$FILES/$1-report.$3
    make_office_file "$path" "$3" "$1 $3" || die "writing $path"
    if ! send_file "$1" "$2" "$path" || ! drive open-file "$(basename "$path")"; then
        FAILED_LOGS+=("$DRIVE_LOG")
        result FAIL "$1-$3-open" "could not send or open it; see drive.log"
        return
    fi
    check_opened "$1-$3-open" "$path" || return
    if drive absent "Open Anyway"; then
        result PASS "$1-$3-no-warning" "no warning dialog"
    else
        result FAIL "$1-$3-no-warning" "a warning dialog is showing"
    fi
}

script_case() { # plain|secret room_id
    local path=$FILES/$1-script.sh name
    name=$(basename "$path")
    printf '#!/bin/sh\n# %s room\ntouch "%s"\n' "$1" "$LOG_DIR/script-was-run" >"$path"
    if ! send_file "$1" "$2" "$path" || ! drive open-file "$name" ||
        ! drive answer-warning cancel; then
        FAILED_LOGS+=("$DRIVE_LOG")
        result FAIL "$1-script-warns" "no warning to cancel; see drive.log"
        return
    fi
    result PASS "$1-script-warns" "warned before opening"
    # Time for an app that wrongly goes on to reach the default app.
    sleep 5
    if jq -es --arg name "$name" 'any(.name == $name)' "$RECORDS" >/dev/null; then
        result FAIL "$1-script-cancel" "opened although cancelled"
    elif [ -n "$(find "$OPENED_DIR" -name "$name" 2>/dev/null)" ]; then
        result FAIL "$1-script-cancel" "a copy was left although cancelled"
    else
        result PASS "$1-script-cancel" "not opened, no copy"
    fi
    if ! drive open-file "$name" || ! drive answer-warning open; then
        FAILED_LOGS+=("$DRIVE_LOG")
        result FAIL "$1-script-open-anyway" "could not choose Open Anyway; see drive.log"
        return
    fi
    check_opened "$1-script-open-anyway" "$path"
}

# --- the app -----------------------------------------------------------------

register_stub
start_compositor "$LOG_DIR/mutter.log"
start_secret_portal
start_app "$APP_LOG"

if python3 "$DRIVE" --dump-dir "$LOG_DIR/a11y" --timeout 180 login \
    --homeserver "$HS" --username "$GUI_USER" --password testpassword \
    --done-names "$PLAIN_ROOM_NAME" "$SECRET_ROOM_NAME" >"$LOG_DIR/drive-login.log" 2>&1; then
    result PASS gui-login "logged in and finished session setup through the UI"
else
    FAILED_LOGS+=("$LOG_DIR/drive-login.log")
    result FAIL gui-login "see drive-login.log and the a11y/ tree dumps"
    summary
    exit 1
fi
wait_log "$APP_LOG" 'First sliding sync completed' 60 ||
    die "the app did not finish its first sync; see app.log"

# The sandbox has no access to the host's files, except for the app's own
# directory.
FILES=$HOME/.var/app/$APP_ID/data
OPENED_DIR=$XDG_RUNTIME_DIR/app/$APP_ID/opened

for KIND in plain secret; do
    ROOM=$PLAIN_ROOM
    [ "$KIND" = secret ] && ROOM=$SECRET_ROOM
    for EXTENSION in docx xlsx pptx; do
        office_case "$KIND" "$ROOM" "$EXTENSION"
    done
    script_case "$KIND" "$ROOM"
done

# Otherwise the files of the encrypted room did not test encryption.
SENT=$(room_events "$SECRET_ROOM" | jq -c '[.chunk[].type]')
if [ "$(jq '[.[] | select(. == "m.room.encrypted")] | length' <<<"$SENT")" = 4 ] &&
    [ "$(jq '[.[] | select(. == "m.room.message")] | length' <<<"$SENT")" = 0 ]; then
    result PASS secret-encrypted "the four files are m.room.encrypted events"
else
    result FAIL secret-encrypted "unexpected events in the encrypted room: $SENT"
fi

if [ -e "$LOG_DIR/script-was-run" ]; then
    result FAIL script-not-run "a received script was executed"
else
    result PASS script-not-run "no received script was executed"
fi

# --- the copies are removed on quit ------------------------------------------
# There must be copies, or their absence afterwards says nothing.
if [ -z "$(find "$OPENED_DIR" -type f 2>/dev/null)" ]; then
    result FAIL copies-removed "no copy in $OPENED_DIR before quitting"
else
    flatpak --user run --command=gapplication "$APP_ID" action "$APP_ID" quit >>"$DRIVE_LOG" 2>&1
    DEADLINE=$((SECONDS + 30))
    while kill -0 "$APP_PID" 2>/dev/null && [ "$SECONDS" -lt "$DEADLINE" ]; do
        sleep 0.5 # pacing: poll interval
    done
    if kill -0 "$APP_PID" 2>/dev/null; then
        result FAIL copies-removed "the app did not quit"
    elif [ -e "$OPENED_DIR" ]; then
        result FAIL copies-removed "$OPENED_DIR is still there after quitting"
    else
        result PASS copies-removed "$OPENED_DIR is gone after quitting"
    fi
fi

KNOWN="Could not load room power levels: Local cache doesn't contain all necessary data"
FATAL=$(fatal_log_lines "$APP_LOG" | grep -vF -e "$KNOWN")
if [ -z "$FATAL" ]; then
    result PASS app-log-clean "no panic, CRITICAL or app ERROR in the app log"
else
    result FAIL app-log-clean "$(head -3 <<<"$FATAL" | tr '\n' ' ')"
fi

summary
