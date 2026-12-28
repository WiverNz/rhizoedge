#!/usr/bin/env bash
# Backup, flash and recovery of an ESP32 Node over USB (M13-026).
# Never prints flash contents. A backup holds Wi-Fi and MQTT passwords.
set -euo pipefail
usage() {
    cat >&2 <<USAGE
Usage: $0 backup NAME        whole flash to local/secrets/NAME.bin, compared with the chip
       $0 flash [ELF]        this build with its own bootloader; stored settings stay
       $0 restore FILE       whole flash back from a backup, including settings
       $0 restore-nvs FILE   only the stored settings from a backup
Port: ESPFLASH_PORT, default /dev/ttyUSB0 if it is an ESP32 bridge (esp-usb.sh). Default ELF: the ESP32-C3 release build.
USAGE
    exit 2
}
here=$PWD
cd "$(dirname "$0")/../.."
named=${ESPFLASH_PORT:+1}
export ESPFLASH_PORT="${ESPFLASH_PORT:-/dev/ttyUSB0}" ESPFLASH_SKIP_UPDATE_CHECK=true
# Never a known non-ESP bridge such as the multimeter cable. The default port
# must be recognised as a board; an explicitly named one may be unknown.
. scripts/firmware/esp-usb.sh
IFS=$'\t' read -r role reason _ < <(esp_port_role "$ESPFLASH_PORT")
if [ "$role" = excluded ] || { [ -z "$named" ] && [ "$role" != esp ]; }; then
    echo "$ESPFLASH_PORT is not an ESP32 bridge: $reason. Set ESPFLASH_PORT or ESP_USB_SERIAL." >&2
    exit 1
fi
NVS_AT=0x3d0000 NVS_SIZE=0x30000 FLASH_SIZE=0x400000
stay=(--after no-reset --non-interactive)

# The tool's own output names the board's MAC address, so it goes to a file that
# is shown only on a failure.
log=$(mktemp); part=''
trap 'rm -f "$log" $part' EXIT
tool() {
    espflash "$@" >"$log" 2>&1 && return
    grep -v -i 'mac address' "$log" | tail -n 15 >&2
    # Leave the board running, not in its serial bootloader.
    espflash reset >/dev/null 2>&1 || true
    exit 1
}
# The serial bridge drops a few bytes now and then, so read in pieces and repeat a
# bad one. The checksum of the whole chip decides afterwards.
read_all() {
    local at try step=$((0x20000)) piece=$1.piece
    part="$1 $piece"
    : >"$1"
    for ((at = 0; at < FLASH_SIZE; at += step)); do
        for try in 1 2 3 4 5; do
            if espflash read-flash "${stay[@]}" -B 460800 --max-in-flight 1 "$at" "$step" "$piece" \
                >"$log" 2>&1 && [[ $(stat -c %s "$piece") -eq $step ]]; then break; fi
            [[ $try -lt 5 ]] || tool read-flash "${stay[@]}" "$at" "$step" "$piece"
        done
        cat "$piece" >>"$1"
    done
}
chip_md5() { tool checksum-md5 "${stay[@]}" "$1" "$2"; grep -oiE '\b(0x)?[0-9a-f]{32}\b' "$log" | tail -n 1 | sed 's/^0x//' | tr A-F a-f; }
file_md5() { tail -c "+$(($2 + 1))" "$1" | head -c "$(($3))" | md5sum | cut -d' ' -f1; }
same() { [[ -n $1 && $1 == "$2" ]] || { echo "FAILED: $3" >&2; exit 1; }; echo "OK: $3"; }
whole() { [[ -f $1 && $(stat -c %s "$1") -eq $((FLASH_SIZE)) ]] || { echo "not a 4 MB backup: $1" >&2; exit 1; }; }

case "${1:-}" in
    backup)
        [[ ${2:-} =~ ^[A-Za-z0-9._-]+$ ]] || usage
        file=local/secrets/$2.bin
        git check-ignore -q "$file" || { echo "$file is not ignored by Git" >&2; exit 1; }
        [[ ! -e $file ]] || { echo "$file exists" >&2; exit 1; }
        (umask 077; mkdir -p local/secrets)
        read_all "$file.part"
        whole "$file.part"
        same "$(chip_md5 0 "$FLASH_SIZE")" "$(file_md5 "$file.part" 0 "$FLASH_SIZE")" "backup equals the chip: $file"
        mv "$file.part" "$file"
        tool reset
        ;;
    flash)
        elf=${2:-firmware/esp32-node/target/riscv32imc-esp-espidf/release/esp32-node}
        [[ $elf == /* || -f $elf ]] || elf=$here/$elf
        case "$elf" in
            *riscv32imc-esp-espidf*) chip=esp32c3 ;;
            *riscv32imac-esp-espidf*) chip=esp32c6 ;;
            *) echo "the ELF path must contain the Rust target" >&2; exit 2 ;;
        esac
        boot=$(dirname "$elf")/build/bootloader.bin
        [[ -f $elf && -f $boot ]] || { echo "build first: $elf" >&2; exit 1; }
        python3 scripts/firmware/firmware-size.py "$elf"
        before=$(chip_md5 "$NVS_AT" "$NVS_SIZE")
        # An erased otadata selects ota_0, the slot written here.
        tool flash "${stay[@]}" --chip "$chip" --flash-size 4mb --bootloader "$boot" \
            --partition-table firmware/esp32-node/partitions.csv --partition-table-offset 0x8000 \
            --target-app-partition ota_0 --erase-parts otadata "$elf"
        same "$(chip_md5 "$NVS_AT" "$NVS_SIZE")" "$before" "stored settings are unchanged"
        tool reset
        ;;
    restore)
        whole "${2:-}"
        tool write-bin "${stay[@]}" 0 "$2"
        same "$(chip_md5 0 "$FLASH_SIZE")" "$(file_md5 "$2" 0 "$FLASH_SIZE")" "chip equals the backup"
        tool reset
        ;;
    restore-nvs)
        whole "${2:-}"
        part=$(mktemp -p local/secrets)
        tail -c "+$((NVS_AT + 1))" "$2" | head -c "$((NVS_SIZE))" >"$part"
        tool write-bin "${stay[@]}" "$NVS_AT" "$part"
        same "$(chip_md5 "$NVS_AT" "$NVS_SIZE")" "$(file_md5 "$part" 0 "$NVS_SIZE")" "settings equal the backup"
        tool reset
        ;;
    *) usage ;;
esac
