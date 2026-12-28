#!/usr/bin/env bash
# RIGOL DHO814 CLI (default oscilloscope). Uses the project-local venv local/venv-scope.
set -eu
root="$(cd "$(dirname "$0")/../.." && pwd)"
py="$root/local/venv-scope/bin/python"
if [ ! -x "$py" ]; then
  echo "Missing $py. Create it: python3 -m venv local/venv-scope && local/venv-scope/bin/pip install -r scripts/rigol/requirements-scope.txt" >&2
  exit 20
fi
# Optional untracked machine settings, e.g. RIGOL_LAN_HOST=192.168.1.50 (see docs/hardware/rigol-dho814.md).
if [ -f "$root/local/dho814.env" ]; then set -a; . "$root/local/dho814.env"; set +a; fi
exec "$py" "$root/scripts/rigol/dho814_cli.py" "$@"
