#!/usr/bin/env bash
#
# Verifies that the broker actually enforces what deploy/mosquitto/aclfile
# claims (M0-008).
#
# Configuring an ACL and verifying one are different things: a typo in the
# `pattern` line, a missing `allow_anonymous false`, or a passwd file the
# broker could not read all leave a broker that starts cleanly and enforces
# nothing. This script asserts the four properties that matter:
#
#   1. an anonymous client is refused
#   2. a wrong password is refused
#   3. a Node can use its own rhizo/v1/nodes/{node_id}/# subtree
#   4. a Node is DENIED another Node's subtree
#
#   plus: the Hub account can subscribe across the whole fleet
#
# Usage:
#
#     ./scripts/mqtt/gen-mosquitto-passwd.sh
#     ./scripts/mqtt/test-broker.sh ./scripts/mqtt/verify-mosquitto-acls.sh
#
# M2-012 turns this into an automated integration test. Until the simulator
# exists, this script is how the claim is checked.

set -uo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
env_file="${ENV_FILE:-$repo_root/.env}"
host="${MQTT_HOST:-localhost}"
# No default: this publishes test messages, and 1883 may serve a real Hub.
port="${MQTT_PORT:?run it through scripts/mqtt/test-broker.sh}"
image="${MOSQUITTO_IMAGE:-eclipse-mosquitto:2}"

export MSYS_NO_PATHCONV=1

[ -f "$env_file" ] || {
    echo "error: $env_file not found - copy .env.example to .env and fill it in" >&2
    exit 1
}

get() {
    local line value
    line="$(grep -E "^[[:space:]]*$1=" "$env_file" | tail -n 1 || true)"
    [ -n "$line" ] || return 1
    value="${line#*=}"
    value="${value%\"}"; value="${value#\"}"
    printf '%s' "$value"
}

HUB_USER="$(get MQTT_USERNAME)"
HUB_PASS="$(get MQTT_PASSWORD)"
P1="$(get RHIZO_NODE_01_PASSWORD)"

D1=node-01
D2=node-02

passed=0
failed=0

# `--network host` so the client reaches the published broker port the same way
# a Node on the LAN would. `-W`/timeouts keep a refused connection from
# hanging the script.
mq() {
    docker run --rm --network host "$image" "$@" 2>&1
}

# Asserts that a command succeeds.
expect_ok() {
    local what="$1"; shift
    local out rc
    out="$("$@")"; rc=$?
    if [ $rc -eq 0 ]; then
        echo "  PASS  $what"
        passed=$((passed + 1))
    else
        echo "  FAIL  $what"
        echo "        expected success, got exit $rc: $out"
        failed=$((failed + 1))
    fi
}

# Asserts that a command fails. The message is checked too: a failure for the
# wrong reason (broker down, DNS, timeout) would otherwise look like a pass,
# which for a security check is the worst possible false negative.
expect_denied() {
    local what="$1" expect="$2"; shift 2
    local out rc
    out="$("$@")"; rc=$?
    if [ $rc -eq 0 ]; then
        echo "  FAIL  $what"
        echo "        expected refusal, but it SUCCEEDED"
        failed=$((failed + 1))
    elif grep -qiE "$expect" <<<"$out"; then
        echo "  PASS  $what"
        passed=$((passed + 1))
    else
        echo "  FAIL  $what"
        echo "        failed, but not for the expected reason (want /$expect/): $out"
        failed=$((failed + 1))
    fi
}

# A denied PUBLISH needs its own assertion, because exit status does not carry
# the answer.
#
# Under MQTT 3.1.1 a broker that refuses a publish on ACL grounds still sends a
# PUBACK and simply discards the message, so `mosquitto_pub` exits 0 whether it
# was delivered or dropped - asserting on exit status there would pass
# regardless of what the ACL says, which is worse than not testing it.
#
# MQTT v5 carries reason code 0x87 (Not authorized) in the PUBACK. That is the
# broker's actual answer, so `-V 5` is used and the output is what is asserted.
publish_as_node() {
    mq mosquitto_pub -V 5 -h "$host" -p "$port" -u "$D1" -P "$P1" \
        -t "$1" -m '{"v":1}' -q 1
}

expect_publish_denied() {
    local what="$1" topic="$2" out
    out="$(publish_as_node "$topic")"
    if grep -qiE "not authoris|not authorized" <<<"$out"; then
        echo "  PASS  $what"
        passed=$((passed + 1))
    else
        echo "  FAIL  $what"
        echo "        the broker did not refuse it: ${out:-<no output>}"
        failed=$((failed + 1))
    fi
}

echo "verifying broker ACLs at $host:$port"
echo

echo "1. authentication"
expect_denied "anonymous subscribe is refused" \
    "not authoris|not authorized|Connection Refused|refused" \
    mq mosquitto_sub -h "$host" -p "$port" -t 'rhizo/v1/#' -C 1 -W 3

expect_denied "a wrong password is refused" \
    "not authoris|not authorized|Connection Refused|refused" \
    mq mosquitto_pub -h "$host" -p "$port" -u "$D1" -P "definitely-not-the-password" \
        -t "rhizo/v1/nodes/$D1/telemetry" -m '{}' -q 1

expect_ok "the hub account connects" \
    mq mosquitto_sub -h "$host" -p "$port" -u "$HUB_USER" -P "$HUB_PASS" \
        -t 'rhizo/v1/nodes/+/#' -C 1 -W 2 -E

echo
echo "2. per-node topic isolation (the %u pattern)"
# The mirror image of the denial check, run the same way: without it, a broker
# that refused *everything* would score a clean pass on the denial tests.
expect_publish_allowed() {
    local what="$1" topic="$2" out
    out="$(publish_as_node "$topic")"
    if grep -qiE "not authoris|not authorized|Error" <<<"$out"; then
        echo "  FAIL  $what"
        echo "        expected acceptance, got: $out"
        failed=$((failed + 1))
    else
        echo "  PASS  $what"
        passed=$((passed + 1))
    fi
}

expect_publish_allowed "$D1 publishes to its OWN telemetry topic" \
    "rhizo/v1/nodes/$D1/telemetry"

expect_ok "$D1 subscribes to its OWN command topic" \
    mq mosquitto_sub -h "$host" -p "$port" -u "$D1" -P "$P1" \
        -t "rhizo/v1/nodes/$D1/commands/water" -C 1 -W 2 -E

expect_publish_denied "$D1 is DENIED publishing into ${D2}'s subtree" \
    "rhizo/v1/nodes/$D2/telemetry"

expect_denied "$D1 is DENIED subscribing to ${D2}'s subtree" \
    "not authoris|not authorized|denied|Timed out|Error" \
    mq mosquitto_sub -h "$host" -p "$port" -u "$D1" -P "$P1" \
        -t "rhizo/v1/nodes/$D2/telemetry" -C 1 -W 3

# Cameras (PRD 200): a Node announces its own pictures and reads its own
# grants and camera settings, and none of another Node's.
expect_publish_allowed "$D1 publishes its OWN camera/captured" \
    "rhizo/v1/nodes/$D1/camera/captured"

expect_ok "$D1 subscribes to its OWN camera/grant" \
    mq mosquitto_sub -h "$host" -p "$port" -u "$D1" -P "$P1" \
        -t "rhizo/v1/nodes/$D1/camera/grant" -C 1 -W 2 -E

expect_publish_denied "$D1 is DENIED publishing ${D2}'s camera/config" \
    "rhizo/v1/nodes/$D2/camera/config"

expect_denied "$D1 is DENIED reading ${D2}'s camera/grant" \
    "not authoris|not authorized|denied|Timed out|Error" \
    mq mosquitto_sub -h "$host" -p "$port" -u "$D1" -P "$P1" \
        -t "rhizo/v1/nodes/$D2/camera/grant" -C 1 -W 3

expect_denied "$D1 is DENIED the fleet-wide wildcard" \
    "not authoris|not authorized|denied|Timed out|Error" \
    mq mosquitto_sub -h "$host" -p "$port" -u "$D1" -P "$P1" \
        -t 'rhizo/v1/#' -C 1 -W 3

# Home Assistant (ADR-034): read only. Runs when the account exists, e.g.
#   MOSQUITTO_PASSWD_FILE=<passwd with homeassistant> HOMEASSISTANT_MQTT_PASSWORD=...
#   ./scripts/mqtt/test-broker.sh ./scripts/mqtt/verify-mosquitto-acls.sh
HA_PASS="${HOMEASSISTANT_MQTT_PASSWORD:-$(get HOMEASSISTANT_MQTT_PASSWORD || true)}"
if [ -n "$HA_PASS" ]; then
    echo
    echo "3. Home Assistant (read only)"
    publish_as() {
        mq mosquitto_pub -V 5 -h "$host" -p "$port" -u "$1" -P "$2" -t "$3" -m '{"v":1}' -q 1
    }
    expect_as() {
        local verdict="$1" what="$2" out; shift 2
        out="$(publish_as "$@")"
        if grep -qiE "not authoris|not authorized" <<<"$out"; then got=denied; else got=allowed; fi
        if [ "$got" = "$verdict" ]; then
            echo "  PASS  $what"; passed=$((passed + 1))
        else
            echo "  FAIL  $what (was $got): ${out:-<no output>}"; failed=$((failed + 1))
        fi
    }
    # Retained messages from allowed publishers, so that a subscription that
    # is allowed must receive one and a refused one cannot: a timeout alone
    # cannot tell a refusal from silence.
    for topic in "rhizo/v1/ha/test/status" "homeassistant/sensor/rhizo_test/config"; do
        mq mosquitto_pub -h "$host" -p "$port" -u "$HUB_USER" -P "$HUB_PASS" -t "$topic" -m online -r -q 1 >/dev/null
    done
    mq mosquitto_pub -h "$host" -p "$port" -u "$D1" -P "$P1" -t "rhizo/v1/nodes/$D1/telemetry" -m '{"v":1}' -r -q 1 >/dev/null
    expect_ok "homeassistant reads the Hub's states" \
        mq mosquitto_sub -h "$host" -p "$port" -u homeassistant -P "$HA_PASS" \
            -t "rhizo/v1/ha/#" -C 1 -W 3
    expect_ok "homeassistant reads discovery configs" \
        mq mosquitto_sub -h "$host" -p "$port" -u homeassistant -P "$HA_PASS" \
            -t "homeassistant/#" -C 1 -W 3
    expect_as allowed "homeassistant publishes its birth message" homeassistant "$HA_PASS" "homeassistant/status"
    for topic in "rhizo/v1/nodes/$D1/commands/water" "rhizo/v1/nodes/$D1/commands/tare" \
                 "rhizo/v1/nodes/$D1/config" "rhizo/v1/nodes/$D1/policy" \
                 "rhizo/v1/ha/test/status" "homeassistant/sensor/forged/config"; do
        expect_as denied "homeassistant is DENIED publishing $topic" homeassistant "$HA_PASS" "$topic"
    done
    # The retained telemetry above exists: receiving nothing is the refusal.
    expect_denied "homeassistant is DENIED reading Node telemetry" \
        "not authoris|not authorized|denied|Timed out|Error" \
        mq mosquitto_sub -h "$host" -p "$port" -u homeassistant -P "$HA_PASS" \
            -t "rhizo/v1/nodes/$D1/telemetry" -C 1 -W 3
    expect_as allowed "the Hub publishes a discovery config" "$HUB_USER" "$HUB_PASS" "homeassistant/sensor/rhizo_test/config"
fi

echo
echo "$passed passed, $failed failed"
[ "$failed" -eq 0 ]
