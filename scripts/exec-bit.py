#!/usr/bin/env python3
"""Every shell, Python and PowerShell script under scripts/ is 100755 in Git, as CI checks.

    python scripts/exec-bit.py   exit 1 and list the scripts Git records without the bit

Only the index counts: core.fileMode is false on Windows checkouts, so Git never sees a
chmod. The pre-commit hook in .githooks/ sets the bit on commit; a new script that is not
in Git yet gets it there, or with `git add --chmod=+x <script>`.
"""
from __future__ import annotations

import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PATTERNS = ('scripts/*.sh', 'scripts/*.py', 'scripts/*.ps1')  # the same pathspecs as CI


def without_bit(ls_files: str) -> list[str]:
    """Paths of `git ls-files -s` lines whose mode is not 100755."""
    wrong = []
    for line in ls_files.splitlines():
        info, _, path = line.partition('\t')
        if path and info.split()[0] != '100755':
            wrong.append(path)
    return wrong


def main() -> int:
    out = subprocess.run(['git', 'ls-files', '-s', '--', *PATTERNS], cwd=ROOT,
                         capture_output=True, text=True, check=True).stdout
    wrong = without_bit(out)
    for path in wrong:
        print(f'{path}: 100644 in Git; fix with  git update-index --chmod=+x {path}')
    hooks = subprocess.run(['git', 'config', '--get', 'core.hooksPath'], cwd=ROOT,
                           capture_output=True, text=True).stdout.strip()
    if hooks != '.githooks':
        print('note: the pre-commit hook is off; enable it with  git config core.hooksPath .githooks')
    if not wrong:
        print('all scripts under scripts/ are 100755 in Git')
    return 1 if wrong else 0


if __name__ == '__main__':
    sys.exit(main())
