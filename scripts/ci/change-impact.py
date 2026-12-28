#!/usr/bin/env python3
"""A read-only change-impact summary for review (modularity audit, MOD-18).

    python scripts/ci/change-impact.py            # working tree against HEAD
    python scripts/ci/change-impact.py BASE       # BASE...HEAD plus the working tree

Counts changed paths by the audit's categories (section 2: the first rule that
applies wins), the packages they touch and the central hotspots among them.
Advisory only: it never fails, and a file count is a question to ask, not a cap.
"""
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]

# Central integration points of the audit (section 4), after the renames.
HOTSPOTS = (
    'ui/rhizo-ui/src/dashboard.rs', 'ui/rhizo-ui/style.css', 'crates/hub/src/api/server.rs',
    'migrations/hub/0001_initial.sql', 'ui/rhizo-ui/Caddyfile', 'crates/storage/src/migrate.rs',
    'crates/node-simulator/src/node.rs', 'ui/rhizo-ui/src/main.rs', 'firmware/esp32-node/src/run.rs',
    'crates/hub/src/main.rs', 'ui/rhizo-ui/src/manage.rs', 'ui/rhizo-ui/src/model.rs',
    'firmware/node-app/src/env.rs', 'crates/hub/src/api/mod.rs', 'ui/rhizo-ui/src/hardware.rs',
)
NAMES = {'L': 'Localization', 'G': 'Lockfiles and SQLx', 'W': 'Bench Wiring', 'D': 'Documentation',
         'T': 'Tests', 'I': 'Implementation', 'O': 'Other'}
TREES = ('crates/', 'tools/', 'firmware/', 'ui/')
CODE = ('.rs', '.css', '.html', '.c', '.h')


def category(path: str) -> str:
    """The audit's category code of one path."""
    name = path.rsplit('/', 1)[-1]
    if '/locales/' in f'/{path}' or (path.startswith('ui/rhizo-ui/src/features/') and path.endswith('/messages.json')):
        return 'L'
    if name == 'Cargo.lock' or path.startswith('.sqlx/') or '/.sqlx/' in path:
        return 'G'
    if path.startswith('docs/wiring/'):
        return 'W'
    if path.startswith('docs/') or name.endswith('.md'):
        return 'D'
    parts = path.split('/')
    if ('tests' in parts[:-1] or 'fixtures' in parts or 'scenarios' in parts
            or 'proptest-regressions' in parts or name.endswith('_tests.rs')
            or name.startswith('test_') or name in ('testsupport.rs', 'fakes.rs')
            or (name == 'isolation.rs' and 'notify' in parts)):
        return 'T'
    if path.startswith('migrations/') or (path.startswith(TREES) and name.endswith(CODE)):
        return 'I'
    return 'O'


def package(path: str) -> str | None:
    """The package tree a path belongs to; the Tauri shell counts on its own."""
    if path.startswith('ui/rhizo-ui/src-tauri/'):
        return 'ui/rhizo-ui/src-tauri'
    parts = path.split('/')
    if path.startswith(TREES) and len(parts) > 2:
        return '/'.join(parts[:2])
    return None


def changed(base: str | None) -> list[str]:
    def git(*args: str) -> list[str]:
        out = subprocess.run(['git', '--no-optional-locks', *args], cwd=ROOT,
                             capture_output=True, text=True, check=True).stdout
        return [p for p in out.splitlines() if p]
    paths = set(git('diff', '--name-only', 'HEAD'))
    paths |= set(git('ls-files', '--others', '--exclude-standard'))
    if base:
        paths |= set(git('diff', '--name-only', f'{base}...HEAD'))
    return sorted(paths)


def summary(paths: list[str]) -> str:
    counts = {code: 0 for code in NAMES}
    for p in paths:
        counts[category(p)] += 1
    packages = sorted({pk for p in paths if (pk := package(p))})
    hot = [p for p in paths if p in HOTSPOTS]
    lines = [f'{"Files changed":<30}{len(paths):>4}']
    lines += [f'{NAMES[c]:<30}{n:>4}' for c, n in counts.items() if n]
    lines += ['', f'{"Packages":<30}{len(packages):>4}', *(f'  {p}' for p in packages)]
    lines += [f'{"Central hotspots touched":<30}{len(hot):>4}', *(f'  {p}' for p in hot)]
    lines += [f'{"Schema changed":<30}{"yes" if any(p.startswith("migrations/") for p in paths) else "no":>4}',
              f'{"Protocol reference changed":<30}'
              f'{"yes" if "docs/protocol/mqtt-v1.md" in paths else "no":>4}']
    return '\n'.join(lines)


def main() -> int:
    print(summary(changed(sys.argv[1] if len(sys.argv) > 1 else None)))
    return 0


if __name__ == '__main__':
    sys.exit(main())
