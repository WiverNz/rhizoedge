#!/usr/bin/env bash
# Shared by esp-status.sh and esp-flash.sh: decides whether a Linux serial
# device is an ESP32 board's USB bridge. Sourced; running it does nothing.
#
# VID:PID 10c4:ea60 is the whole Silicon Labs CP210x family, also used by the
# PeakTech P 4390 multimeter cable. A bridge is an ESP32 board only when its USB
# serial is listed in ESP_USB_SERIAL (environment, or ESP_USB_SERIAL=a,b in the
# untracked local/esp.env) or, without that list, its product string is the
# CP2102N's (ESP32-C3 DevKitM-1). Same rule as scripts/firmware/esp-wsl-common.ps1.

ESP_DESCRIPTOR='CP2102N USB to UART Bridge Controller'
# USB serial -> what it is; never treated as a board.
declare -A ESP_NON_BRIDGES=([0001]='PeakTech P 4390 multimeter cable (CP2102)')

esp_allowed_serials() {
    local v="${ESP_USB_SERIAL:-}" root
    root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
    if [ -z "$v" ] && [ -f "$root/local/esp.env" ]; then
        v=$(sed -n 's/^[[:space:]]*ESP_USB_SERIAL[[:space:]]*=[[:space:]]*//p' "$root/local/esp.env" | head -n1 | tr -d '"')
    fi
    tr ',[:space:]' '\n\n' <<<"$v" | sed '/^$/d' | tr '[:lower:]' '[:upper:]'
}

# Pure: esp_role SERIAL PRODUCT [ALLOWED...] -> "esp|excluded|unknown<TAB>reason"
esp_role() {
    local serial="${1^^}" product="$2"; shift 2
    if [ -n "$serial" ] && [ -n "${ESP_NON_BRIDGES[$serial]:-}" ]; then
        printf 'excluded\t%s\n' "${ESP_NON_BRIDGES[$serial]}"; return
    fi
    if [ "$#" -gt 0 ]; then
        local a
        for a in "$@"; do [ "$a" = "$serial" ] && { printf 'esp\tlisted in ESP_USB_SERIAL\n'; return; }; done
        printf 'excluded\tnot listed in ESP_USB_SERIAL\n'; return
    fi
    if [ "$product" = "$ESP_DESCRIPTOR" ]; then printf 'esp\tCP2102N descriptor\n'; return; fi
    printf 'unknown\tnot a CP2102N (%s); set ESP_USB_SERIAL to use it\n' "${product:-no descriptor}"
}

# esp_port_usb /dev/ttyUSB0 -> "SERIAL<TAB>PRODUCT" from sysfs, empty if unknown.
esp_port_usb() {
    local d
    d=$(readlink -f "/sys/class/tty/$(basename "$1")/device" 2>/dev/null) || return 0
    while [ -n "$d" ] && [ "$d" != / ]; do
        if [ -f "$d/idVendor" ]; then
            printf '%s\t%s\n' "$(cat "$d/serial" 2>/dev/null)" "$(cat "$d/product" 2>/dev/null)"
            return 0
        fi
        d=$(dirname "$d")
    done
}

# esp_port_role /dev/ttyUSB0 -> "role<TAB>reason<TAB>serial"
esp_port_role() {
    local usb serial product
    usb=$(esp_port_usb "$1")
    serial=${usb%%$'\t'*}; product=${usb#*$'\t'}
    [ -z "$usb" ] && product=''
    mapfile -t _allowed < <(esp_allowed_serials)
    printf '%s\t%s\n' "$(esp_role "$serial" "$product" "${_allowed[@]}")" "$serial"
}
