#!/usr/bin/env bash
# esp_role: 10c4:ea60 alone never makes a bridge an ESP32 board.
set -euo pipefail
. "$(dirname "$0")/../firmware/esp-usb.sh"
n='CP2102N USB to UART Bridge Controller'
fail=0
check() { local want=$1; shift; local got; got=$(esp_role "$@" | cut -f1)
    [ "$got" = "$want" ] || { echo "FAIL esp_role $*: $got, expected $want"; fail=1; }; }
check excluded 0001 'CP2102 USB to UART Bridge Controller'
check excluded 0001 "$n" 0001
check esp F470D2EADBBEF011B713C17948E9DE0F "$n"
check unknown ABCD 'CP2102 USB to UART Bridge Controller'
check unknown ABCD ''
check esp abcd 'CP2102 USB to UART Bridge Controller' ABCD
check excluded F470D2EADBBEF011B713C17948E9DE0F "$n" ABCD
[ "$(esp_port_role /dev/nonexistent | cut -f1)" = unknown ] || { echo "FAIL missing port"; fail=1; }
[ "$fail" = 0 ] && echo "OK - esp_role cases"
exit "$fail"
