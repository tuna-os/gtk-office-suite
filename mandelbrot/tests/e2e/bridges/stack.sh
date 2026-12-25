#!/bin/sh
# A local self-hosted bridge stack for testing Mandelbrot's bridge support
# (epic #2577, e2e issue #2591): Synapse + beeper/dummybridge, both bound to
# 127.0.0.1 with host networking.
#
#   stack.sh up      create (once) and start the stack, register @tester
#   stack.sh down    stop it
#   stack.sh clean   stop it and delete its data
#
# Homeserver: http://127.0.0.1:8008 (server name "localhost"), user
# @tester:localhost / password "tester-password". The bridge bot is
# @dummybridgebot:localhost; its provisioning API is
# http://127.0.0.1:29399/_matrix/provision. Point Mandelbrot's Bridges page at
# http://127.0.0.1:29399: being on the homeserver's host, it authenticates
# with the access token (`provisioning.allow_matrix_auth`).
set -eu

ENGINE=${ENGINE:-$(command -v podman || command -v docker)}
DATA=${DATA:-${XDG_DATA_HOME:-$HOME/.local/share}/mandelbrot-bridge-stack}
# The image the MatrixRTC stack pins by digest, so there is one pin to update.
PINS=$(dirname "$0")/../compose.yml
SYNAPSE_IMAGE=${SYNAPSE_IMAGE:-$(sed -n 's|^ *image: *\([^ ]*/synapse:[^ ]*\).*|\1|p' "$PINS")}
: "${SYNAPSE_IMAGE:?no synapse image in $PINS}"
# The published dummybridge image is from 2024 and only has the password
# flow; build a current one from https://github.com/beeper/dummybridge with
#   podman build -f cmd/dummybridge/Dockerfile -t localhost/dummybridge:dev .
BRIDGE_IMAGE=${BRIDGE_IMAGE:-localhost/dummybridge:dev}
REG_SECRET=mandelbrot-e2e-registration-secret
# Run Synapse as the user who owns $DATA: container root under rootless
# podman (it maps to the invoking user), the invoking user under docker.
case "$ENGINE" in
*podman) RUN_AS="-e UID=0 -e GID=0" ;;
*) RUN_AS="-e UID=$(id -u) -e GID=$(id -g)" ;;
esac
PROV_SECRET=mandelbrot-e2e-provisioning-secret

setup() {
	mkdir -p "$DATA/synapse" "$DATA/bridge"

	if [ ! -f "$DATA/bridge/config.yaml" ]; then
		"$ENGINE" run --rm -v "$DATA/bridge:/data:Z" "$BRIDGE_IMAGE" \
			dummybridge -e -c /data/config.yaml
		"$ENGINE" run --rm -v "$DATA/bridge:/data:Z" "$BRIDGE_IMAGE" sh -c '
			set -e
			c=/data/config.yaml
			yq -i ".homeserver.address = \"http://127.0.0.1:8008\"" $c
			yq -i ".homeserver.domain = \"localhost\"" $c
			yq -i ".appservice.address = \"http://127.0.0.1:29399\"" $c
			yq -i ".appservice.hostname = \"127.0.0.1\"" $c
			yq -i ".appservice.port = 29399" $c
			yq -i ".appservice.bot.username = \"dummybridgebot\"" $c
			yq -i ".database.type = \"sqlite3-fk-wal\"" $c
			yq -i ".database.uri = \"file:/data/dummybridge.db?_txlock=immediate\"" $c
			yq -i ".bridge.permissions = {\"*\": \"relay\", \"localhost\": \"admin\"}" $c
			yq -i ".provisioning.shared_secret = \"'"$PROV_SECRET"'\"" $c
			yq -i ".provisioning.allow_matrix_auth = true" $c
			yq -i ".encryption.allow = true" $c
			yq -i ".encryption.default = false" $c
			dummybridge -g -c $c -r /data/registration.yaml
			# The bridge writes it 0600 as the container user; the host copies
			# it for Synapse, so let other users read it (test secrets only).
			chmod a+r /data/registration.yaml /data/config.yaml
		'
	fi

	if [ ! -f "$DATA/synapse/homeserver.yaml" ]; then
		# shellcheck disable=SC2086
		"$ENGINE" run --rm -v "$DATA/synapse:/data:Z" $RUN_AS \
			-e SYNAPSE_SERVER_NAME=localhost -e SYNAPSE_REPORT_STATS=no \
			"$SYNAPSE_IMAGE" generate
		cp "$DATA/bridge/registration.yaml" "$DATA/synapse/dummybridge-registration.yaml"
		# Replace the generated registration secret with ours, listen on
		# loopback only, and end the file with a newline before appending.
		sed -i -e '/^registration_shared_secret:/d' \
			-e "s/^  - port: 8008\$/  - port: 8008\n    bind_addresses: ['127.0.0.1']/" \
			"$DATA/synapse/homeserver.yaml"
		echo >>"$DATA/synapse/homeserver.yaml"
		cat >>"$DATA/synapse/homeserver.yaml" <<-EOF
			registration_shared_secret: "$REG_SECRET"
			app_service_config_files:
			  - /data/dummybridge-registration.yaml
			rc_message: {per_second: 100, burst_count: 200}
			rc_login:
			  address: {per_second: 100, burst_count: 200}
			  account: {per_second: 100, burst_count: 200}
			  failed_attempts: {per_second: 100, burst_count: 200}
			experimental_features:
			  msc3266_enabled: true
		EOF
	fi
}

up() {
	setup
	"$ENGINE" rm -f mb-synapse mb-dummybridge >/dev/null 2>&1 || true
	# shellcheck disable=SC2086
	"$ENGINE" run -d --name mb-synapse --network host $RUN_AS \
		-v "$DATA/synapse:/data:Z" "$SYNAPSE_IMAGE" >/dev/null
	printf 'Waiting for Synapse'
	i=0
	until curl -sf http://127.0.0.1:8008/_matrix/client/versions >/dev/null; do
		i=$((i + 1))
		[ $i -gt 90 ] && { echo; echo "Synapse did not start" >&2; exit 1; }
		printf .
		sleep 1
	done
	echo
	"$ENGINE" exec mb-synapse register_new_matrix_user \
		-u tester -p tester-password -a -k "$REG_SECRET" http://127.0.0.1:8008 \
		2>/dev/null || true
	"$ENGINE" run -d --name mb-dummybridge --network host \
		-v "$DATA/bridge:/data:Z" "$BRIDGE_IMAGE" \
		dummybridge -c /data/config.yaml >/dev/null
	i=0
	until curl -s -o /dev/null http://127.0.0.1:29399/_matrix/provision/v3/whoami; do
		i=$((i + 1))
		[ $i -gt 60 ] && { echo "dummybridge did not start" >&2; exit 1; }
		sleep 1
	done
	echo "Stack up: homeserver http://127.0.0.1:8008, bridge http://127.0.0.1:29399"
}

down() {
	"$ENGINE" rm -f mb-synapse mb-dummybridge >/dev/null 2>&1 || true
}

case "${1:-up}" in
up) up ;;
down) down ;;
clean) down; rm -rf "$DATA" ;;
*) echo "usage: $0 up|down|clean" >&2; exit 2 ;;
esac
