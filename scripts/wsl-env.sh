#!/usr/bin/env bash
# Sourced in WSL, from ~/.profile and by scripts/wsl.py; does nothing on its own.
#
# Windows and WSL share this checkout but not their builds: cargo in WSL builds
# in target/wsl of the repository, Windows in target/. Otherwise each side would
# rebuild everything after the other. The ESP32 image keeps
# firmware/esp32-node/target, which esp-flash.sh flashes; Windows builds it in a
# short folder outside the repository (esp-flash.py). A CARGO_TARGET_DIR that is
# already set wins.
#
#     . /mnt/d/Projects/rhizoedge/scripts/wsl-env.sh
RHIZO_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
export RHIZO_ROOT
cargo() {
    if [[ -z ${CARGO_TARGET_DIR:-} && $PWD/ == "$RHIZO_ROOT"/* && $PWD/ != "$RHIZO_ROOT"/firmware/esp32-node/* ]]; then
        CARGO_TARGET_DIR=$RHIZO_ROOT/target/wsl command cargo "$@"
    else
        command cargo "$@"
    fi
}
# Scripts started from this shell call cargo through the same function.
export -f cargo
