#!/usr/bin/env bash
# The same as `python3 scripts/disk.py`, which works on Windows too: what builds
# and tests occupy, with limits. See that file.
#
#   scripts/disk.sh           report, with a warning above the limits
#   scripts/disk.sh --auto    trim only what is above a limit
#   scripts/disk.sh --clean   also drop incremental data and old images
set -euo pipefail
exec python3 "$(dirname "${BASH_SOURCE[0]}")/disk.py" "$@"
