#!/usr/bin/env bash
# Checks the Node ID to password variable rule in `node-accounts.sh`.
set -euo pipefail
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/node-accounts.sh"

fail() { echo "FAIL: $*" >&2; exit 1; }
is() { [ "$1" = "$2" ] || fail "expected \`$2\`, got \`$1\`"; }

is "$(node_password_var node-01)" RHIZO_NODE_01_PASSWORD
is "$(node_password_var battery-node-01)" RHIZO_BATTERY_NODE_01_PASSWORD
is "$(node_password_var fern--a2)" RHIZO_FERN__A2_PASSWORD

is "$(node_ids_checked 'node-01, node-02,' | paste -sd' ' -)" "node-01 node-02"
is "$(node_ids_checked '')" ""

# Each of these would share a variable with a valid ID or with a setting.
for bad in node_01 NODE-01 'hub--mqtt-' -node-01 ab 'node-01,node-01' "node-01,$(printf 'a%.0s' {1..33})"; do
    if node_ids_checked "$bad" >/dev/null 2>&1; then fail "\`$bad\` was accepted"; fi
done
echo "node account rules: ok"
