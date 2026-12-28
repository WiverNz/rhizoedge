#!/usr/bin/env python3
"""Runs a Linux-only command of this repository in WSL, from Windows.

    python scripts/dev/wsl.py scripts/mqtt/test-broker.sh cargo test -p rhizo-hub --test integration
    python scripts/dev/wsl.py scripts/ci/run-scenarios.sh
    python scripts/dev/wsl.py scripts/dev/disk.sh

The command starts in the repository root inside WSL, in a login shell, so the
Rust, Docker and Python set-up of WSL applies, and cargo builds in
~/.cache/rhizo-target (scripts/dev/wsl-env.sh). Arguments that are Windows paths
(C:\\..., D:/...) are translated with wslpath. Distribution: RHIZO_WSL_DISTRO,
default Ubuntu, like the docker wrapper. On Linux the command simply runs here.
"""
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def main(argv):
    if not argv or argv[0] in ('-h', '--help'):
        print(__doc__.strip())
        return 0 if argv else 2
    if os.name != 'nt':
        return subprocess.run(argv, cwd=ROOT).returncode
    wsl = ['wsl.exe', '-d', os.environ.get('RHIZO_WSL_DISTRO', 'Ubuntu')]

    def linux(path):
        return subprocess.run([*wsl, '-e', 'wslpath', '-u', path], capture_output=True, text=True,
                              check=True).stdout.strip()

    args = [linux(a) if re.match(r'[A-Za-z]:[\\/]', a) else a for a in argv]
    script = 'export RHIZO_ROOT="$PWD" && . scripts/dev/wsl-env.sh && "$@"'
    return subprocess.run([*wsl, '--cd', linux(str(ROOT)), '-e', 'bash', '-lc', script, 'bash', *args]).returncode


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
