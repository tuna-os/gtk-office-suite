#!/bin/sh
# Writes the bridge config on first start, then runs the bridge.
# Tokens and names must match ../synapse/dummybridge-registration.yaml.
set -eu
cd /data
if [ ! -f config.yaml ]; then
    # First run with no config writes the example config and exits.
    /usr/bin/dummybridge -c config.yaml -e >/dev/null 2>&1 || true
    [ -f config.yaml ] || { echo "no example config written" >&2; exit 1; }
    yq -i '
      .homeserver.address = "http://homeserver:8008" |
      .homeserver.domain = "synapse.m.localhost" |
      .appservice.address = "http://dummybridge:29319" |
      .appservice.hostname = "0.0.0.0" |
      .appservice.port = 29319 |
      .appservice.id = "dummybridge" |
      .appservice.as_token = "e2e-dummybridge-as-token" |
      .appservice.hs_token = "e2e-dummybridge-hs-token" |
      .appservice.bot.username = "dummybridgebot" |
      .appservice.username_template = "dummy_{{.}}" |
      .database.type = "sqlite3-fk-wal" |
      .database.uri = "file:/data/bridge.db?_txlock=immediate" |
      .bridge.permissions = {"*": "relay", "synapse.m.localhost": "user"} |
      .provisioning.shared_secret = "disable" |
      .provisioning.allow_matrix_auth = true |
      .encryption.allow = false |
      .encryption.default = false
    ' config.yaml
fi
exec /usr/bin/dummybridge -c config.yaml --no-update
