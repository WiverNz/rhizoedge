#!/bin/sh
# Sourced in WSL by bash, zsh or sh, from ~/.profile, ~/.zshenv and
# scripts/dev/wsl.py; does nothing on its own. Needs RHIZO_ROOT, the checkout:
#
#     export RHIZO_ROOT=/mnt/d/Projects/rhizoedge
#     [ -f "$RHIZO_ROOT/scripts/dev/wsl-env.sh" ] && . "$RHIZO_ROOT/scripts/dev/wsl-env.sh"
#
# Puts scripts/wsl-bin first in PATH. Its cargo builds this checkout in
# ~/.cache/rhizo-target, so WSL never shares a target folder with Windows and
# builds on the faster ext4 disk.
if [ -n "${RHIZO_ROOT:-}" ] && [ -d "$RHIZO_ROOT/scripts/wsl-bin" ]; then
    case ":$PATH:" in
        *":$RHIZO_ROOT/scripts/wsl-bin:"*) ;;
        *) PATH="$RHIZO_ROOT/scripts/wsl-bin:$PATH" ;;
    esac
    export RHIZO_ROOT PATH
fi
