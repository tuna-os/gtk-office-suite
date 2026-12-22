#!/usr/bin/env bash
# Run the cross-suite appearance journey (#2840) in a nested Wayland session
# inside Xvfb, with xdg-desktop-portal-gtk and gnome-keyring active.
#
# Usage:
#   tests/gui/run_appearance_tests.sh [extra pytest args...]
set -euo pipefail

cd "$(dirname "$0")"
REPO_ROOT="$(cd ../.. && pwd)"

WORK="$(mktemp -d -t gtk-office-appearance-XXXXXXXX)"
DISPLAY_NUM_FILE="$WORK/xvfb-display"
XVFB_PID=""

cleanup() {
    if [ -n "$XVFB_PID" ]; then
        kill "$XVFB_PID" 2>/dev/null || true
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT INT TERM

mkdir -p "$WORK"/{schemas,home,config/gtk-4.0,config/xdg-desktop-portal,data,cache,state,run}
chmod 700 "$WORK/run"

if [ -d /usr/share/glib-2.0/schemas ]; then
    cp /usr/share/glib-2.0/schemas/*.xml /usr/share/glib-2.0/schemas/*.override "$WORK/schemas/" 2>/dev/null || true
fi
cp "$REPO_ROOT"/flatpak/*.gschema.xml "$WORK/schemas/"
if [ -n "${MANDELBROT_SCHEMA_DIR:-}" ] && [ -d "$MANDELBROT_SCHEMA_DIR" ]; then
    cp "$MANDELBROT_SCHEMA_DIR"/*.gschema.xml "$WORK/schemas/" 2>/dev/null || true
fi
glib-compile-schemas "$WORK/schemas"

cat >"$WORK/config/gtk-4.0/settings.ini" <<'EOF'
[Settings]
gtk-cursor-blink=false
gtk-enable-animations=false
EOF

cat >"$WORK/config/xdg-desktop-portal/portals.conf" <<'EOF'
[preferred]
default=gtk
org.freedesktop.impl.portal.Secret=gnome-keyring
EOF

export HOME="$WORK/home"
export XDG_CONFIG_HOME="$WORK/config"
export XDG_DATA_HOME="$WORK/data"
export XDG_CACHE_HOME="$WORK/cache"
export XDG_STATE_HOME="$WORK/state"
export XDG_RUNTIME_DIR="$WORK/run"
export XDG_CURRENT_DESKTOP=GNOME
export GSETTINGS_BACKEND=keyfile
export GSETTINGS_SCHEMA_DIR="$WORK/schemas"
export GTK_A11Y=atspi
export GTK_ENABLE_ANIMATIONS=0
export LIBGL_ALWAYS_SOFTWARE=1
unset GTK_THEME

Xvfb -displayfd 3 -noreset -screen 0 1280x800x24 3>"$DISPLAY_NUM_FILE" &
XVFB_PID=$!

XVFB_DISPLAY_NUM=""
for _ in $(seq 1 100); do
    XVFB_DISPLAY_NUM="$(tr -d '[:space:]' < "$DISPLAY_NUM_FILE" 2>/dev/null || true)"
    [ -n "$XVFB_DISPLAY_NUM" ] && break
    kill -0 "$XVFB_PID" 2>/dev/null || { echo "Xvfb exited early" >&2; exit 1; }
    sleep 0.1
done
[ -n "$XVFB_DISPLAY_NUM" ] || { echo "Xvfb did not report display" >&2; exit 1; }
export DISPLAY=":$XVFB_DISPLAY_NUM"

for _ in $(seq 1 100); do
    xdpyinfo -display "$DISPLAY" >/dev/null 2>&1 && break
    sleep 0.1
done
xdpyinfo -display "$DISPLAY" >/dev/null 2>&1 || { echo "X display $DISPLAY not ready" >&2; exit 1; }

PYTHON_BIN="${GUI_TEST_PYTHON:-/usr/bin/python3}"
[ -x "$PYTHON_BIN" ] || PYTHON_BIN="python3"
export WORK

status=0
dbus-run-session -- bash -c '
    set -euo pipefail
    COMP_PID=""
    KEYRING_PID=""
    session_cleanup() {
        [ -n "$COMP_PID" ] && kill "$COMP_PID" 2>/dev/null || true
        [ -n "$KEYRING_PID" ] && kill "$KEYRING_PID" 2>/dev/null || true
    }
    trap session_cleanup EXIT

    export WAYLAND_DISPLAY=wayland-appearance
    if command -v weston >/dev/null 2>&1; then
        renderer_flag="--use-pixman"
        if weston --help 2>&1 | grep -q -- "--renderer"; then
            renderer_flag="--renderer=pixman"
        fi
        weston --backend=x11 "$renderer_flag" --width=1280 --height=800 \
            --shell=kiosk --no-config --socket="$WAYLAND_DISPLAY" \
            >"$WORK/compositor.log" 2>&1 &
        COMP_PID=$!
    elif command -v mutter >/dev/null 2>&1; then
        mutter --nested --wayland --wayland-display="$WAYLAND_DISPLAY" \
            >"$WORK/compositor.log" 2>&1 &
        COMP_PID=$!
    else
        echo "No nested Wayland compositor (weston or mutter) found" >&2
        exit 1
    fi

    for _ in $(seq 1 100); do
        [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ] && break
        kill -0 "$COMP_PID" 2>/dev/null || { cat "$WORK/compositor.log" >&2; exit 1; }
        sleep 0.1
    done
    [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ] || { cat "$WORK/compositor.log" >&2; exit 1; }
    export GDK_BACKEND=wayland

    if command -v gnome-keyring-daemon >/dev/null 2>&1; then
        keyring_env=$(printf "appearance-test" | gnome-keyring-daemon --unlock --components=secrets)
        eval "$keyring_env"
        keyring_env=$(gnome-keyring-daemon --start --components=secrets)
        eval "$keyring_env"
        export GNOME_KEYRING_CONTROL
        KEYRING_PID="${GNOME_KEYRING_PID:-}"
    fi

    dbus-update-activation-environment WAYLAND_DISPLAY DISPLAY GDK_BACKEND \
        XDG_CURRENT_DESKTOP XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME \
        XDG_CACHE_HOME XDG_STATE_HOME HOME GSETTINGS_BACKEND GSETTINGS_SCHEMA_DIR \
        ${GNOME_KEYRING_CONTROL:+GNOME_KEYRING_CONTROL}

    for _ in $(seq 1 40); do
        if gdbus introspect --session --dest org.freedesktop.portal.Desktop \
            --object-path /org/freedesktop/portal/desktop 2>/dev/null |
            grep -q "interface org.freedesktop.portal.Settings"; then
            break
        fi
        sleep 0.25
    done
    gdbus introspect --session --dest org.freedesktop.portal.Desktop \
        --object-path /org/freedesktop/portal/desktop 2>/dev/null |
        grep -q "interface org.freedesktop.portal.Settings" || {
        echo "xdg-desktop-portal Settings interface unavailable" >&2
        exit 1
    }

    gsettings set org.gnome.desktop.interface toolkit-accessibility true
    gsettings set org.gnome.desktop.interface color-scheme default
    if gsettings list-keys org.gnome.desktop.interface 2>/dev/null | grep -qx accent-color; then
        gsettings set org.gnome.desktop.interface accent-color blue
    fi
    gsettings set org.gnome.desktop.interface text-scaling-factor 1.0
    if gsettings list-keys org.gnome.desktop.a11y.interface 2>/dev/null | grep -qx high-contrast; then
        gsettings set org.gnome.desktop.a11y.interface high-contrast false
    fi

    "$0" -m pytest test_appearance.py -v --tb=short "$@"
' "$PYTHON_BIN" "$@" || status=$?
exit "$status"
