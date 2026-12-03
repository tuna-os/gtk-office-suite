#!/usr/bin/env bash
# Brings up Synapse + the mautrix-go dummy bridge, runs the bridges crate's
# live test against them, and tears the stack down. Needs docker compose or
# podman-compose, and a Rust toolchain.
#
#   KEEP=1 run.sh   leave the stack running afterwards
set -euo pipefail
cd "$(dirname "$0")"

if docker compose version >/dev/null 2>&1; then
    COMPOSE=(docker compose)
elif command -v podman-compose >/dev/null; then
    COMPOSE=(podman-compose)
else
    echo "need docker compose or podman-compose" >&2
    exit 2
fi

HS=${BRIDGES_E2E_HS:-http://127.0.0.1:8018}
BRIDGE=${BRIDGES_E2E_BRIDGE:-http://127.0.0.1:29319}

cleanup() {
    status=$?
    if [ $status -ne 0 ]; then
        "${COMPOSE[@]}" -f compose.yml logs --tail=200 || true
    fi
    if [ -z "${KEEP:-}" ]; then
        "${COMPOSE[@]}" -f compose.yml down -v || true
        rm -rf synapse_tmp bridge_tmp
    fi
    exit $status
}
trap cleanup EXIT

mkdir -p synapse_tmp bridge_tmp
"${COMPOSE[@]}" -f compose.yml up -d --build

wait_for() { # url seconds name
    local i
    for ((i = 0; i < $2; i++)); do
        if curl -sf -o /dev/null "$1"; then return 0; fi
        sleep 1
    done
    echo "timed out waiting for $3 at $1" >&2
    return 1
}
wait_for "$HS/_matrix/client/versions" 180 synapse
# Any answer from the provisioning router (401 without credentials) means the
# bridge is up and has registered with Synapse.
for ((i = 0; i < 120; i++)); do
    code=$(curl -s -o /dev/null -w '%{http_code}' "$BRIDGE/_matrix/provision/v3/whoami" || true)
    case $code in 000 | 502 | 503) sleep 1 ;; *) break ;; esac
done
[ "$i" -lt 120 ] || { echo "bridge never answered at $BRIDGE" >&2; exit 1; }

export BRIDGES_E2E_HS=$HS BRIDGES_E2E_BRIDGE=$BRIDGE
cargo test --manifest-path ../../../bridges/Cargo.toml --features e2e --test e2e -- --nocapture
