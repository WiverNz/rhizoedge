#!/usr/bin/env bash
# Run a command against a throwaway Mosquitto, never the one a real Hub uses.
#
#     ./scripts/mqtt/test-broker.sh cargo test -p rhizo-hub --test integration
#
# The broker has the repository's accounts and ACLs, its own container and a
# random loopback port, and is removed afterwards. Needs .env and
# deploy/mosquitto/passwd (see gen-dev-env.sh and gen-mosquitto-passwd.sh).
set -euo pipefail
[[ $# -gt 0 ]] || { echo "Usage: $0 command [argument...]" >&2; exit 2; }
repo=$(cd "$(dirname "$0")/../.." && pwd)
config=$repo/deploy/mosquitto
# MOSQUITTO_PASSWD_FILE: a throwaway passwd with extra test accounts, so a
# check never needs them in .env or the real file.
passwd=${MOSQUITTO_PASSWD_FILE:-$config/passwd}
[[ -f $passwd ]] || { echo "Run scripts/mqtt/gen-mosquitto-passwd.sh first" >&2; exit 1; }
name=rhizo-test-broker-$$
docker run -d --name "$name" -p 127.0.0.1::1883 \
    -v "$config/mosquitto.conf:/mosquitto/config/mosquitto.conf:ro" \
    -v "$passwd:/mosquitto/config/passwd:ro" \
    -v "$config/aclfile:/mosquitto/config/aclfile:ro" \
    "${MOSQUITTO_IMAGE:-eclipse-mosquitto:2}" >/dev/null
trap 'docker rm -f -v "$name" >/dev/null' EXIT
# A restart keeps the address only when the port is fixed, so read it once here
# and publish the same one again.
address=$(docker port "$name" 1883/tcp | head -n 1)
docker rm -f -v "$name" >/dev/null
docker run -d --name "$name" -p "$address:1883" \
    -v "$config/mosquitto.conf:/mosquitto/config/mosquitto.conf:ro" \
    -v "$passwd:/mosquitto/config/passwd:ro" \
    -v "$config/aclfile:/mosquitto/config/aclfile:ro" \
    "${MOSQUITTO_IMAGE:-eclipse-mosquitto:2}" >/dev/null
for _ in $(seq 50); do
    if grep -q "mosquitto version .* running" <<<"$(docker logs "$name" 2>&1)"; then break; fi
    sleep 0.1
done
export MQTT_HOST=${address%:*} MQTT_PORT=${address##*:}
RHIZO_REQUIRE_BROKER=1 RHIZO_TEST_BROKER="mqtt://$address" RHIZO_TEST_BROKER_CONTAINER="$name" "$@"
