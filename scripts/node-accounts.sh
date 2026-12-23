#!/usr/bin/env bash
#
# Shared by the credential scripts. Source it; it does nothing on its own.
#
# The password variable of a Node is RHIZO_<NORMALIZED_NODE_ID>_PASSWORD: the
# full Node ID in upper case, with `-` replaced by `_`.
#
#     node-01          RHIZO_NODE_01_PASSWORD
#     battery-node-01  RHIZO_BATTERY_NODE_01_PASSWORD
#
# Two valid Node IDs never share a variable: the grammar (ADR-012) has no `_`
# and no upper case, so the replacement can be undone. Settings of the programs
# contain `__` right before the last word, which no Node ID can produce because
# it cannot end with `-`. So the check below is the grammar plus duplicates.
#
# `NodeId::password_env_var` in `crates/mqtt-contract` is the Rust side.

# Prints the password variable of one Node ID.
node_password_var() {
    printf 'RHIZO_%s_PASSWORD' "$(printf '%s' "$1" | LC_ALL=C tr 'a-z-' 'A-Z_')"
}

# Prints the IDs of a comma-separated NODE_IDS value, one per line. Fails on an
# ID outside the grammar and on a repeated one.
node_ids_checked() {
    local -a parts
    local id seen=","
    IFS=',' read -r -a parts <<<"$1"
    for id in "${parts[@]}"; do
        id="$(printf '%s' "$id" | tr -d '[:space:]')"
        [ -n "$id" ] || continue
        if ! printf '%s' "$id" | LC_ALL=C grep -Eq '^[a-z0-9][a-z0-9-]{1,30}[a-z0-9]$'; then
            echo "error: NODE_IDS: \`$id\` is not a valid Node ID (3-32 of a-z, 0-9 and -, no - at either end)" >&2
            return 1
        fi
        case "$seen" in
            *",$id,"*)
                echo "error: NODE_IDS: \`$id\` is listed twice" >&2
                return 1
                ;;
        esac
        seen="$seen$id,"
        printf '%s\n' "$id"
    done
}
